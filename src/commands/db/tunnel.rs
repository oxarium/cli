//! `db tunnel`: a local port that reaches the database through the API.
//!
//! ```text
//! psql ──TCP──> 127.0.0.1:<port> ──WebSocket (TLS)──> API ──> DB router (relay) ──> Postgres
//! ```
//!
//! 1. Binds 127.0.0.1:<port> (loopback only, never another interface), so a
//!    port in use costs no login.
//! 2. Creates a temporary login (`POST .../sessions`, approval when required)
//!    and prints `postgres://s_….<ref>:<password>@127.0.0.1:<port>/main?sslmode=disable`
//!    once.
//! 3. Per local TCP connection: waits for the client's PostgreSQL startup
//!    message (answering an SSL or GSS encryption request with `N`: the local
//!    hop is loopback, the tunnel itself is TLS), then opens one WebSocket
//!    (`GET /v1/databases/{id}/tunnel`, subprotocol `oxarium-tunnel.v1`,
//!    `Authorization: Bearer`, the CLI's TLS settings) and pipes bytes in
//!    binary frames. Anything else that connects (a browser, a port scanner)
//!    is closed without opening a WebSocket.
//! 4. Stops on Ctrl-C, SIGTERM or SIGHUP (exit 0), when the login expires or
//!    the API closes a connection with 1008 (exit 3), or when the API refuses
//!    the token or the database is gone. Then revokes the login unless `--keep`.
//!
//! Close codes per connection: 1000 normal, 1001 going away, 1011 upstream
//! failure and 1013 "try again later" (e.g. restoring) close that connection
//! only; the tunnel keeps listening. A connection idle for `--idle-timeout`
//! (default 30 min, the API's limit) is closed by the CLI.

use std::net::{Ipv4Addr, TcpListener as StdListener};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::{Sink, SinkExt, Stream, StreamExt};
use serde_json::json;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep, sleep_until, timeout};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::{HeaderValue, header};
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, WebSocketConfig};
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use tokio_tungstenite::{WebSocketStream, client_async_with_config};

use super::Target;
use crate::api::{Change, Client};
use crate::brand;
use crate::cli::TunnelArgs;
use crate::commands::Ctx;
use crate::error::{ClientCode, Error, Exit, Result};
use crate::output::{Output, format_bytes, short_time};
use crate::sanitize::display;
use crate::timeutil::{format_duration, parse_rfc3339};

/// The WebSocket subprotocol of the tunnel (contract README, "Databases").
pub const SUBPROTOCOL: &str = "oxarium-tunnel.v1";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// TCP, TLS and the upgrade together.
const OPEN_TIMEOUT: Duration = Duration::from_secs(20);
/// How long a local client may take to send its startup message.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(30);
/// PostgreSQL's own limit for a startup packet.
const MAX_STARTUP_LEN: usize = 10_000;
/// Largest WebSocket frame and message accepted from the API.
const MAX_FRAME: usize = 4 << 20;
const BUFFER: usize = 32 << 10;
const DEFAULT_TTL_S: u64 = 3600;

const SSL_REQUEST: u32 = 80_877_103;
const GSSENC_REQUEST: u32 = 80_877_104;
const CANCEL_REQUEST: u32 = 80_877_102;

pub fn run(ctx: &Ctx, client: &Client, target: &Target, args: TunnelArgs) -> Result<Exit> {
    let db = &target.database.value;
    if args.idle_timeout < Duration::from_secs(1) {
        return Err(Error::usage("--idle-timeout must be at least 1s"));
    }
    let endpoint = Endpoint::new(client, &db.id, args.idle_timeout)?;
    // Loopback only. Bound before the login exists, so a busy port costs nothing.
    let listener = StdListener::bind((Ipv4Addr::LOCALHOST, args.port)).map_err(|e| {
        let why = if e.kind() == std::io::ErrorKind::AddrInUse { "it is in use" } else { "it cannot be opened" };
        Error::client(
            ClientCode::Io,
            format!("cannot listen on 127.0.0.1:{}: {why} ({e}); pass --port <n> (0 picks a free port)", args.port),
        )
    })?;
    listener.set_nonblocking(true).map_err(|e| Error::io("cannot set up the listener", &e))?;
    let port = listener.local_addr().map_err(|e| Error::io("cannot read the listener address", &e))?.port();

    let created = match client.create_db_session(
        &db.id,
        args.role.as_str(),
        args.ttl.map(|t| t.as_secs()),
        ctx.reason(),
        args.approval.as_deref(),
    )? {
        Change::Applied(created) => created,
        Change::Held(approval) => {
            ctx.out.held(&approval);
            return Ok(Exit::HeldForApproval);
        }
    };
    // From here on the login exists: every way out below revokes it (unless --keep).
    let login = &created.value.session;
    let lifetime = lifetime(&login.created_at, &login.expires_at, args.ttl.map(|t| t.as_secs()));
    let database = if db.connection.database.is_empty() { "main" } else { db.connection.database.as_str() };
    let url = connection_url(&login.username, &created.value.password, port, database);

    let out = ctx.out;
    let ready = || {
        if out.is_json() {
            out.json_value(&json!({
                "url": url, "host": "127.0.0.1", "port": port, "database": database, "sslmode": "disable",
                "username": login.username, "password": created.value.password,
                "session_id": login.id, "role": login.role, "expires_at": login.expires_at,
            }));
        } else {
            out.line(&url);
        }
        out.note(&format!(
            "Tunnel to {} ({}) as {}, through {}. The login expires in {} ({} UTC).\n\
             Connect with psql \"<the URL above>\", or in a GUI tool: host 127.0.0.1, port {port}, database {}, \
             user {}, SSL off, the password from the URL.\n\
             Ctrl-C stops the tunnel{}.",
            display(&db.db_ref),
            display(&target.label),
            display(&login.role),
            display(client.base().as_str()),
            format_duration(lifetime),
            short_time(&login.expires_at),
            display(database),
            display(&login.username),
            if args.keep { "" } else { " and revokes the login" },
        ));
    };
    let stop = serve(listener, Arc::new(endpoint), lifetime, out, ready);

    let mut exit = match &stop {
        Ok(Stop::Signal(name)) => {
            out.note(&format!("Stopping ({name})."));
            Exit::Ok
        }
        Ok(Stop::Expired) => {
            out.warn(&format!(
                "the temporary login expired; run `{} db tunnel` again for a new one (--ttl, up to 8h)",
                brand::BIN_NAME
            ));
            Exit::Auth
        }
        Ok(Stop::Policy(reason)) => {
            out.warn(&format!(
                "the API closed the tunnel by policy (1008{}): the temporary login expired or the token lost \
                 access; run `{} db tunnel` again",
                if reason.is_empty() { String::new() } else { format!(": {}", display(reason)) },
                brand::BIN_NAME
            ));
            Exit::Auth
        }
        Ok(Stop::Refused(err)) | Err(err) => {
            out.error(err);
            err.exit()
        }
    };
    if args.keep {
        out.note(&format!(
            "Kept the temporary login {} until {} UTC; revoke it with `{} db sessions revoke {}`.",
            display(&login.username),
            short_time(&login.expires_at),
            brand::BIN_NAME,
            display(&login.id)
        ));
    } else {
        match client.revoke_db_session(&db.id, &login.id, ctx.reason()) {
            Ok(()) => out.note(&format!("Revoked the temporary login {}.", display(&login.username))),
            Err(Error::Api(api)) if api.status == 404 => out.note("The temporary login had already ended."),
            Err(err) => {
                out.warn(&format!(
                    "could not revoke the temporary login {} ({}); it stays valid until {} UTC. Revoke it with \
                     `{} db sessions revoke {}`",
                    display(&login.username),
                    display(&err.to_string()),
                    short_time(&login.expires_at),
                    brand::BIN_NAME,
                    display(&login.id)
                ));
                if exit == Exit::Ok {
                    exit = Exit::Error;
                }
            }
        }
    }
    Ok(exit)
}

/// How long the login lives: `expires_at - created_at` (both server clock, so
/// local clock skew does not matter), else the requested TTL, else 1 h.
fn lifetime(created_at: &str, expires_at: &str, ttl_s: Option<u64>) -> Duration {
    match (parse_rfc3339(created_at), parse_rfc3339(expires_at)) {
        (Ok((c, _)), Ok((e, _))) if e > c => Duration::from_secs(u64::try_from(e - c).unwrap_or(DEFAULT_TTL_S)),
        _ => Duration::from_secs(ttl_s.unwrap_or(DEFAULT_TTL_S)),
    }
}

/// `postgres://user:password@127.0.0.1:port/db?sslmode=disable`, with the
/// user and password percent-encoded.
pub fn connection_url(username: &str, password: &str, port: u16, database: &str) -> String {
    format!(
        "postgres://{}:{}@127.0.0.1:{port}/{}?sslmode=disable",
        encode(username),
        encode(password),
        encode(database)
    )
}

fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Where and how WebSockets are opened.
struct Endpoint {
    /// `ws(s)://host[:port][/prefix]/v1/databases/{id}/tunnel`.
    url: String,
    host: String,
    port: u16,
    tls: Option<(tokio_rustls::TlsConnector, rustls::pki_types::ServerName<'static>)>,
    authorization: HeaderValue,
    idle_timeout: Duration,
}

impl Endpoint {
    fn new(client: &Client, database_id: &str, idle_timeout: Duration) -> Result<Self> {
        let id = crate::api::url::id_segment("database", database_id)?;
        let base = client.base().as_str();
        let (scheme, rest) = base.split_once("://").ok_or_else(|| Error::config("invalid API URL"))?;
        let secure = scheme == "https";
        let authority = rest.split('/').next().unwrap_or(rest);
        let (host, port) = split_authority(authority, if secure { 443 } else { 80 })
            .ok_or_else(|| Error::config(format!("invalid API URL {base:?}")))?;
        let url = format!("{}://{rest}/v1/databases/{id}/tunnel", if secure { "wss" } else { "ws" });
        let tls = if secure {
            let name = rustls::pki_types::ServerName::try_from(host.clone())
                .map_err(|_| Error::config(format!("invalid API host {host:?}")))?;
            Some((tokio_rustls::TlsConnector::from(crate::tls::websocket_client_config()?), name))
        } else {
            None
        };
        Ok(Self { url, host, port, tls, authorization: client.authorization()?.clone(), idle_timeout })
    }
}

/// `host`, `host:port`, `[v6]` or `[v6]:port` (the API URL was validated).
fn split_authority(authority: &str, default_port: u16) -> Option<(String, u16)> {
    if let Some(rest) = authority.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        let port = match after.strip_prefix(':') {
            Some(p) => p.parse().ok()?,
            None if after.is_empty() => default_port,
            None => return None,
        };
        return Some((host.to_owned(), port));
    }
    match authority.rsplit_once(':') {
        Some((host, port)) => Some((host.to_owned(), port.parse().ok()?)),
        None => Some((authority.to_owned(), default_port)),
    }
}

/// Why the tunnel stopped.
enum Stop {
    Signal(&'static str),
    /// The login's lifetime ended.
    Expired,
    /// A connection was closed with 1008.
    Policy(String),
    /// The API refused the token or the database (401, 403, 404 on upgrade).
    Refused(Error),
}

/// How one connection ended.
enum Ended {
    Done,
    Stop(Stop),
}

fn serve(
    listener: StdListener,
    endpoint: Arc<Endpoint>,
    lifetime: Duration,
    out: Output,
    ready: impl FnOnce(),
) -> Result<Stop> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| Error::io("cannot start the async runtime", &e))?;
    let stop = runtime.block_on(async move {
        let listener = TcpListener::from_std(listener).map_err(|e| Error::io("cannot set up the listener", &e))?;
        // Signal handlers are in place before the URL is printed.
        let mut signals = Signals::new().map_err(|e| Error::io("cannot handle signals", &e))?;
        ready();
        let deadline = sleep(lifetime);
        let mut deadline = std::pin::pin!(deadline);
        let mut connections = JoinSet::new();
        let mut next_id: u64 = 1;
        loop {
            tokio::select! {
                name = signals.recv() => return Ok(Stop::Signal(name)),
                () = &mut deadline => return Ok(Stop::Expired),
                accepted = listener.accept() => match accepted {
                    Ok((stream, _)) => {
                        connections.spawn(connection(next_id, stream, Arc::clone(&endpoint), out));
                        next_id += 1;
                    }
                    Err(e) => {
                        // e.g. too many open files: keep serving the others.
                        out.warn(&format!("cannot accept a connection: {e}"));
                        sleep(Duration::from_millis(200)).await;
                    }
                },
                Some(joined) = connections.join_next() => {
                    if let Ok(Ended::Stop(stop)) = joined {
                        return Ok(stop);
                    }
                }
            }
        }
    });
    // Open connections are dropped here, closing their sockets.
    runtime.shutdown_timeout(Duration::from_secs(1));
    stop
}

#[cfg(unix)]
struct Signals {
    interrupt: tokio::signal::unix::Signal,
    terminate: tokio::signal::unix::Signal,
    hangup: tokio::signal::unix::Signal,
}

#[cfg(unix)]
impl Signals {
    fn new() -> std::io::Result<Self> {
        use tokio::signal::unix::{SignalKind, signal};
        Ok(Self {
            interrupt: signal(SignalKind::interrupt())?,
            terminate: signal(SignalKind::terminate())?,
            hangup: signal(SignalKind::hangup())?,
        })
    }

    async fn recv(&mut self) -> &'static str {
        tokio::select! {
            _ = self.interrupt.recv() => "interrupted",
            _ = self.terminate.recv() => "terminated",
            _ = self.hangup.recv() => "hangup",
        }
    }
}

#[cfg(not(unix))]
struct Signals;

#[cfg(not(unix))]
impl Signals {
    fn new() -> std::io::Result<Self> {
        Ok(Self)
    }

    async fn recv(&mut self) -> &'static str {
        let _ = tokio::signal::ctrl_c().await;
        "interrupted"
    }
}

async fn connection(id: u64, mut local: TcpStream, endpoint: Arc<Endpoint>, out: Output) -> Ended {
    let note = |text: &str| out.note(&format!("[{id}] {text}"));
    let _ = local.set_nodelay(true);
    let first = match timeout(STARTUP_TIMEOUT, startup(&mut local)).await {
        Ok(Ok(first)) => first,
        Ok(Err(why)) => {
            note(&why);
            return Ended::Done;
        }
        Err(_) => {
            note("no PostgreSQL startup message within 30s; closed");
            return Ended::Done;
        }
    };
    let ws = match timeout(OPEN_TIMEOUT, open(&endpoint)).await {
        Ok(Ok(ws)) => ws,
        Ok(Err(err)) => {
            let fatal = matches!(&err, Error::Api(api) if matches!(api.status, 401 | 403 | 404));
            if fatal {
                return Ended::Stop(Stop::Refused(err));
            }
            let hint = match &err {
                Error::Api(api) if api.status == 429 => {
                    " (the API allows 4 tunnel connections per account; close another client)".to_owned()
                }
                _ => err.hint().map(|h| format!(" ({h})")).unwrap_or_default(),
            };
            note(&format!("cannot open the tunnel: {}{}", display(&err.to_string()), display(&hint)));
            return Ended::Done;
        }
        Err(_) => {
            note("the API did not answer in time; closed");
            return Ended::Done;
        }
    };
    note("connected");
    pipe(local, ws, first, endpoint.idle_timeout, &note).await
}

/// Reads the client's first message. `SSLRequest` and `GSSENCRequest` are
/// answered `N` here; returns the `StartupMessage` (protocol 3.x) or
/// `CancelRequest` to forward. Anything else is not a PostgreSQL client.
async fn startup(local: &mut TcpStream) -> std::result::Result<Vec<u8>, String> {
    const NOT_POSTGRES: &str = "not a PostgreSQL client (the first bytes are not a startup message); closed";
    for _ in 0..3 {
        let mut header = [0u8; 8];
        local.read_exact(&mut header).await.map_err(|_| "closed before sending a startup message".to_owned())?;
        let len = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
        let code = u32::from_be_bytes([header[4], header[5], header[6], header[7]]);
        let valid = match code {
            SSL_REQUEST | GSSENC_REQUEST if len == 8 => {
                local.write_all(b"N").await.map_err(|_| "the client went away".to_owned())?;
                continue;
            }
            CANCEL_REQUEST => (16..=12 + 256).contains(&len),
            c if c >> 16 == 3 => (9..=MAX_STARTUP_LEN).contains(&len),
            _ => false,
        };
        if !valid {
            return Err(NOT_POSTGRES.to_owned());
        }
        let mut message = vec![0u8; len];
        message[..8].copy_from_slice(&header);
        local.read_exact(&mut message[8..]).await.map_err(|_| "the client went away".to_owned())?;
        return Ok(message);
    }
    Err(NOT_POSTGRES.to_owned())
}

trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

type Ws = WebSocketStream<Box<dyn Io>>;

/// TCP, TLS (the CLI's rustls settings) and the WebSocket upgrade.
async fn open(endpoint: &Endpoint) -> Result<Ws> {
    let host = &endpoint.host;
    let tcp = timeout(CONNECT_TIMEOUT, TcpStream::connect((host.as_str(), endpoint.port)))
        .await
        .map_err(|_| Error::client(ClientCode::Timeout, format!("connecting to {host} timed out")))?
        .map_err(|e| Error::client(ClientCode::Network, format!("cannot connect to {host}: {e}")))?;
    let _ = tcp.set_nodelay(true);
    let stream: Box<dyn Io> = match &endpoint.tls {
        Some((connector, name)) => {
            Box::new(connector.connect(name.clone(), tcp).await.map_err(|e| tls_error(&e, host))?)
        }
        None => Box::new(tcp),
    };
    let mut request =
        endpoint.url.as_str().into_client_request().map_err(|e| Error::config(format!("invalid tunnel URL: {e}")))?;
    let headers = request.headers_mut();
    headers.insert(header::AUTHORIZATION, endpoint.authorization.clone());
    headers.insert(header::SEC_WEBSOCKET_PROTOCOL, HeaderValue::from_static(SUBPROTOCOL));
    if let Ok(agent) = HeaderValue::from_str(&brand::user_agent()) {
        headers.insert(header::USER_AGENT, agent);
    }
    let config = WebSocketConfig::default().max_frame_size(Some(MAX_FRAME)).max_message_size(Some(MAX_FRAME));
    let (ws, response) =
        client_async_with_config(request, stream, Some(config)).await.map_err(|e| upgrade_error(e, host))?;
    // tungstenite checks that the API chose a subprotocol we offered; there is only one.
    if response.headers().get(header::SEC_WEBSOCKET_PROTOCOL).and_then(|v| v.to_str().ok()) != Some(SUBPROTOCOL) {
        return Err(Error::invalid_response(format!("the API did not accept the {SUBPROTOCOL} subprotocol")));
    }
    Ok(ws)
}

fn tls_error(err: &std::io::Error, host: &str) -> Error {
    let message = match err.get_ref().and_then(|e| e.downcast_ref::<rustls::Error>()) {
        Some(rustls::Error::InvalidCertificate(cert)) => {
            format!("the TLS certificate of {host} was rejected ({cert:?})")
        }
        Some(other) => format!("TLS connection to {host} failed: {other}"),
        None => format!("TLS connection to {host} failed: {err}"),
    };
    Error::client(ClientCode::Network, message)
}

fn upgrade_error(err: WsError, host: &str) -> Error {
    match err {
        WsError::Http(response) => {
            let status = response.status().as_u16();
            let retry_after = response
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse().ok());
            let body = response.body().as_deref().and_then(|b| serde_json::from_slice(b).ok());
            Error::from_response(status, body, retry_after)
        }
        WsError::Protocol(p) => Error::invalid_response(format!("the tunnel upgrade failed: {p}")),
        WsError::Io(e) => Error::client(ClientCode::Network, format!("tunnel connection to {host} failed: {e}")),
        other => Error::client(ClientCode::Network, format!("tunnel connection to {host} failed: {other}")),
    }
}

/// Why a connection is over.
enum End {
    /// Its client has closed it, or takes nothing more.
    Client,
    Idle,
    Api(Option<CloseFrame>),
    /// The API sent something else than bytes.
    Text,
    /// Without a word from the API.
    Lost(Option<WsError>),
}

/// When something last went through a connection, whichever way.
struct Moved(Mutex<Instant>);

impl Moved {
    fn now(&self) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
    }

    /// Returns once nothing has for `idle`.
    async fn rests(&self, idle: Duration) -> End {
        loop {
            let until = *self.0.lock().unwrap_or_else(PoisonError::into_inner) + idle;
            if Instant::now() >= until {
                return End::Idle;
            }
            sleep_until(until).await;
        }
    }
}

/// From the client to the API.
async fn up(
    mut client: impl AsyncRead + Unpin,
    api: &mut (impl Sink<Message> + Unpin),
    bytes: &mut u64,
    moved: &Moved,
) -> End {
    let mut buf = vec![0u8; BUFFER];
    loop {
        let Ok(n @ 1..) = client.read(&mut buf).await else { return End::Client };
        moved.now();
        if api.send(Message::binary(buf[..n].to_vec())).await.is_err() {
            // The other way has the API's last words, and the end.
            return std::future::pending().await;
        }
        *bytes += n as u64;
        moved.now();
    }
}

/// From the API to the client.
async fn down(
    mut api: impl Stream<Item = std::result::Result<Message, WsError>> + Unpin,
    client: &mut (impl AsyncWrite + Unpin),
    bytes: &mut u64,
    moved: &Moved,
) -> End {
    loop {
        match api.next().await {
            Some(Ok(Message::Binary(data))) => {
                moved.now();
                if client.write_all(&data).await.is_err() {
                    return End::Client;
                }
                *bytes += data.len() as u64;
                moved.now();
            }
            Some(Ok(Message::Close(frame))) => return End::Api(frame),
            Some(Ok(Message::Text(_))) => return End::Text,
            // Pings are answered by tungstenite while reading.
            Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_))) => {}
            Some(Err(err)) => return End::Lost(Some(err)),
            None => return End::Lost(None),
        }
    }
}

/// Neither way waits for the other: a database that nobody takes the answers from reads no more questions, and then
/// both would wait for ever.
async fn pipe(
    local: impl AsyncRead + AsyncWrite,
    ws: Ws,
    first: Vec<u8>,
    idle: Duration,
    note: &impl Fn(&str),
) -> Ended {
    let (mut sent, mut received) = (first.len() as u64, 0u64);
    let (mut to_api, from_api) = ws.split();
    if to_api.send(Message::binary(first)).await.is_err() {
        note("the tunnel connection failed");
        return Ended::Done;
    }
    let (from_client, mut to_client) = tokio::io::split(local);
    let moved = Moved(Mutex::new(Instant::now()));
    let end = tokio::select! {
        end = down(from_api, &mut to_client, &mut received, &moved) => end,
        end = up(from_client, &mut to_api, &mut sent, &moved) => end,
        end = moved.rests(idle) => end,
    };
    let last = match end {
        End::Client => Some(close_frame(CloseCode::Normal, "client closed")),
        End::Idle => Some(close_frame(CloseCode::Normal, "idle")),
        End::Text => Some(close_frame(CloseCode::Unsupported, "binary frames only")),
        // Completes the closing handshake, if there is still anybody.
        End::Api(_) | End::Lost(_) => None,
    };
    let _ = timeout(Duration::from_secs(2), to_api.send(Message::Close(last))).await;
    let totals = format!("{} sent, {} received", format_bytes(sent), format_bytes(received));
    match end {
        End::Client => note(&format!("closed by the client ({totals})")),
        End::Idle => note(&format!(
            "closed after {} without traffic (--idle-timeout); connect again to continue",
            format_duration(idle)
        )),
        End::Text => note("the API sent a text frame (the tunnel carries binary frames only); closed"),
        End::Api(frame) => return closed_by_api(frame, &totals, note),
        End::Lost(Some(err)) => {
            note(&format!("the tunnel connection was lost: {} ({totals})", display(&err.to_string())));
        }
        End::Lost(None) => note(&format!("the tunnel connection ended ({totals})")),
    }
    Ended::Done
}

fn close_frame(code: CloseCode, reason: &'static str) -> CloseFrame {
    CloseFrame { code, reason: reason.into() }
}

/// Maps the API's close code (contract README, "Tunnel").
fn closed_by_api(frame: Option<CloseFrame>, totals: &str, note: &impl Fn(&str)) -> Ended {
    let (code, reason) = frame.map_or((1005, String::new()), |f| (u16::from(f.code), f.reason.to_string()));
    let reason_text = if reason.is_empty() { String::new() } else { format!(": {}", display(&reason)) };
    match code {
        1008 => return Ended::Stop(Stop::Policy(reason)),
        1000 | 1005 => note(&format!("closed by the API{reason_text} ({totals})")),
        1001 => note(&format!("the API is going away (restart){reason_text}; connect again ({totals})")),
        1011 => note(&format!("the database connection failed (1011){reason_text}; connect again to retry")),
        1013 => note(&format!(
            "the database is not available right now, e.g. restoring or starting (1013){reason_text}; try again shortly"
        )),
        other => note(&format!("closed by the API ({other}{reason_text}) ({totals})")),
    }
    Ended::Done
}

#[cfg(test)]
mod tests {
    use tokio::io::{DuplexStream, duplex};
    use tokio_tungstenite::tungstenite::protocol::Role;

    use super::*;

    #[test]
    fn url_is_percent_encoded_and_local() {
        assert_eq!(
            connection_url("s_7hq2m4xk.k3x9p2m7q4r8tz", "aB3:/@?#%", 54329, "main"),
            "postgres://s_7hq2m4xk.k3x9p2m7q4r8tz:aB3%3A%2F%40%3F%23%25@127.0.0.1:54329/main?sslmode=disable"
        );
    }

    #[test]
    fn authorities() {
        assert_eq!(split_authority("api.example.com", 443), Some(("api.example.com".into(), 443)));
        assert_eq!(split_authority("127.0.0.1:8482", 80), Some(("127.0.0.1".into(), 8482)));
        assert_eq!(split_authority("[::1]:8080", 80), Some(("::1".into(), 8080)));
        assert_eq!(split_authority("[::1]", 443), Some(("::1".into(), 443)));
        assert_eq!(split_authority("[::1]x", 443), None);
    }

    #[test]
    fn lifetime_uses_server_times() {
        assert_eq!(lifetime("2026-12-11T15:00:00Z", "2026-12-11T16:00:00Z", Some(60)), Duration::from_secs(3600));
        assert_eq!(lifetime("x", "y", Some(120)), Duration::from_secs(120));
        assert_eq!(lifetime("x", "y", None), Duration::from_secs(DEFAULT_TTL_S));
    }

    async fn startup_of(bytes: Vec<u8>) -> (std::result::Result<Vec<u8>, String>, Vec<u8>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let client = tokio::spawn(async move {
            let mut s = TcpStream::connect(addr).await.unwrap();
            s.write_all(&bytes).await.unwrap();
            s.shutdown().await.unwrap();
            let mut answer = Vec::new();
            let _ = s.read_to_end(&mut answer).await;
            answer
        });
        let (mut server, _) = listener.accept().await.unwrap();
        let result = startup(&mut server).await;
        drop(server);
        (result, client.await.unwrap())
    }

    fn message(code: u32, payload: &[u8]) -> Vec<u8> {
        let len = u32::try_from(8 + payload.len()).unwrap();
        [len.to_be_bytes().as_slice(), code.to_be_bytes().as_slice(), payload].concat()
    }

    #[test]
    fn startup_messages() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let startup_msg = message(3 << 16, b"user\0u\0database\0main\0\0");
            let (got, answer) = startup_of(startup_msg.clone()).await;
            assert_eq!(got.unwrap(), startup_msg);
            assert!(answer.is_empty());

            // SSLRequest is answered N, then the startup message is forwarded.
            let mut bytes = message(SSL_REQUEST, b"");
            bytes.extend(&startup_msg);
            let (got, answer) = startup_of(bytes).await;
            assert_eq!(got.unwrap(), startup_msg);
            assert_eq!(answer, b"N");

            // Protocol 3.2 (PostgreSQL 18) and a cancel request pass.
            assert!(startup_of(message((3 << 16) | 2, b"user\0u\0\0")).await.0.is_ok());
            assert!(startup_of(message(CANCEL_REQUEST, &[0; 8])).await.0.is_ok());

            // An HTTP request (a browser) or TLS ClientHello does not open a tunnel.
            assert!(startup_of(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n".to_vec()).await.0.is_err());
            assert!(startup_of(vec![0x16, 0x03, 0x01, 0x00, 0x2f, 0x01, 0, 0, 0x2b]).await.0.is_err());
            assert!(startup_of(message(2 << 16, b"x")).await.0.is_err());
            // Oversized and endless SSL requests are refused.
            let mut big = message(3 << 16, b"");
            big[..4].copy_from_slice(&20_000u32.to_be_bytes());
            assert!(startup_of(big).await.0.is_err());
            let ssl = message(SSL_REQUEST, b"");
            assert!(startup_of([ssl.clone(), ssl.clone(), ssl.clone(), ssl].concat()).await.0.is_err());
        });
    }

    const SOON: Duration = Duration::from_secs(20);

    async fn socket(io: impl Io + 'static, role: Role) -> Ws {
        WebSocketStream::from_raw_socket(Box::new(io) as Box<dyn Io>, role, None).await
    }

    /// Two ends of a WebSocket that holds next to nothing: the tunnel's and the API's.
    async fn sockets() -> (Ws, Ws) {
        let (here, there) = duplex(1024);
        (socket(here, Role::Client).await, socket(there, Role::Server).await)
    }

    /// Pipes a connection to its end, and returns what the user was told.
    async fn piped(local: DuplexStream, ws: Ws, idle: Duration) -> Vec<String> {
        let told = Mutex::new(Vec::new());
        let note = |text: &str| told.lock().unwrap().push(text.to_owned());
        let ended = timeout(SOON, pipe(local, ws, b"hello".to_vec(), idle, &note)).await.unwrap();
        assert!(matches!(ended, Ended::Done));
        told.into_inner().unwrap()
    }

    #[tokio::test]
    async fn long_answers_come_while_the_client_still_asks() {
        const ASKED: usize = 256 << 10;
        let (ws, mut api) = sockets().await;
        // Answers each question with twice as much, and reads the next one when that is taken.
        let api = async move {
            let mut have = 0;
            while have < 5 + ASKED {
                let Some(Ok(Message::Binary(question))) = api.next().await else { panic!("the tunnel has ended") };
                have += question.len();
                for _ in 0..2 {
                    api.send(Message::Binary(question.clone())).await.unwrap();
                }
            }
            api.close(None).await.unwrap();
        };
        let (local, client) = duplex(1024);
        let (mut answers, mut questions) = tokio::io::split(client);
        let asks = async move {
            for n in 0..64 {
                questions.write_all(&[n; ASKED / 64]).await.unwrap();
            }
        };
        let reads = async move {
            let mut all = Vec::new();
            answers.read_to_end(&mut all).await.unwrap();
            all
        };
        let (told, (), (), answers) = tokio::join!(piped(local, ws, SOON), api, asks, reads);
        assert_eq!(answers[..10], *b"hellohello");
        assert_eq!(answers.len(), 2 * (5 + ASKED));
        assert!(answers[10..].is_sorted(), "in the order of the questions");
        assert!(told[0].starts_with("closed by the API"), "{told:?}");
    }

    #[tokio::test]
    async fn a_connection_in_which_nothing_moves_ends_also_when_it_is_full() {
        for asked in [0, 8192] {
            let (ws, _api) = sockets().await;
            let (local, mut client) = duplex(1024);
            let asks = async {
                // Nobody takes so much. It ends when the tunnel does.
                let _ = client.write_all(&vec![7; asked]).await;
                client
            };
            let (told, _client) = tokio::join!(piped(local, ws, Duration::from_millis(100)), asks);
            assert!(told[0].starts_with("closed after"), "{told:?}");
        }
    }

    #[tokio::test]
    async fn the_last_words_of_an_api_that_takes_nothing_more_arrive() {
        let ((hears, mut says), (tells, mut takes)) = (duplex(1024), duplex(1024));
        let ws = socket(tokio::io::join(hears, tells), Role::Client).await;
        let (local, mut client) = duplex(8);
        let talk = async move {
            // The first message with its head and its mask.
            takes.read_exact(&mut [0; 11]).await.unwrap();
            drop(takes);
            // Not all of this has room before the tunnel has tried to send the first eight.
            client.write_all(&[7; 12]).await.unwrap();
            says.write_all(b"\x82\x0alast words\x88\x02\x03\xf3").await.unwrap();
            let mut heard = Vec::new();
            client.read_to_end(&mut heard).await.unwrap();
            (heard, says)
        };
        let (told, (heard, _says)) = tokio::join!(piped(local, ws, SOON), talk);
        assert_eq!(heard, b"last words");
        assert_eq!(told, ["the database connection failed (1011); connect again to retry"]);
    }
}
