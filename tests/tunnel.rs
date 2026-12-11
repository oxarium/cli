//! `oxa db tunnel` against a scripted API that also speaks WebSocket: the
//! upgrade request (auth, subprotocol), bytes both ways on concurrent
//! connections, close codes, the idle timeout, loopback-only listening and
//! revoking the temporary login on exit.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use common::{ENV, PROJECT, Sandbox, TOKEN, environments};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Role};
use tokio_tungstenite::tungstenite::{Message, WebSocket};

const DB: &str = "0193b5e0-7c1a-7d2e-9f00-000000000010";
const DB_REF: &str = "k3x9p2m7q4r8tz";
const SESSION: &str = "0193b5e0-7c1a-7d2e-9f00-000000000011";
const APPROVAL: &str = "0193b5e0-7c1a-7d2e-9f00-00000000000d";
const USERNAME: &str = "s_7hq2m4xk.k3x9p2m7q4r8tz";
const PASSWORD: &str = "p@ss/w:rd 1";

/// What the API does with one tunnel connection.
#[derive(Clone, Debug)]
enum Mode {
    /// Accept and echo every binary message.
    Echo,
    /// Accept, read the startup message, close with this code.
    Close(u16),
    /// Refuse the upgrade with this HTTP status.
    Refuse(u16),
}

#[derive(Debug, Default)]
struct Upgrade {
    headers: Vec<(String, String)>,
    /// Binary messages received.
    received: Vec<Vec<u8>>,
    /// The close frame the client sent, if any.
    client_close: Option<(u16, String)>,
}

/// `METHOD path`, headers and body of a plain HTTP request.
type HttpRequest = (String, Vec<(String, String)>, String);

#[derive(Default)]
struct State {
    http: Vec<HttpRequest>,
    upgrades: Vec<Arc<Mutex<Upgrade>>>,
    modes: VecDeque<Mode>,
    /// The session POST answers 202 (held) instead of 201.
    hold_session: bool,
}

struct Api {
    url: String,
    state: Arc<Mutex<State>>,
}

impl Api {
    fn start(modes: Vec<Mode>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(Mutex::new(State { modes: modes.into(), ..State::default() }));
        let shared = Arc::clone(&state);
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { break };
                let state = Arc::clone(&shared);
                thread::spawn(move || handle(stream, &state));
            }
        });
        Self { url, state }
    }

    fn sandbox(&self) -> Sandbox {
        Sandbox::new().with("OXA_API_URL", &self.url).with("OXA_TOKEN", TOKEN)
    }

    fn http(&self) -> Vec<String> {
        self.state.lock().unwrap().http.iter().map(|(line, _, _)| line.clone()).collect()
    }

    fn upgrades(&self) -> Vec<Arc<Mutex<Upgrade>>> {
        self.state.lock().unwrap().upgrades.clone()
    }
}

/// Reads the request head byte by byte, so nothing after it is consumed.
fn read_head(stream: &mut TcpStream) -> Option<(String, Vec<(String, String)>)> {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if stream.read(&mut byte).ok()? == 0 {
            return None;
        }
        head.push(byte[0]);
    }
    let text = String::from_utf8(head).ok()?;
    let mut lines = text.split("\r\n");
    let line = lines.next()?.to_owned();
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
        .collect();
    Some((line, headers))
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

fn respond(stream: &mut TcpStream, status: u16, body: &Value) {
    let body = if body.is_null() { String::new() } else { body.to_string() };
    let response = format!(
        "HTTP/1.1 {status} X\r\nconnection: close\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
}

fn database() -> Value {
    json!({"id": DB, "ref": DB_REF, "kind": "project", "workspace_id": "w", "project_id": PROJECT,
           "environment_id": ENV, "tier": "free", "status": "ready", "postgres_version": "18",
           "connection": {"host": "db.internal", "port": 5432, "database": "main", "users": {}, "variables": []},
           "backup": {"mode": "daily", "retention_days": 7, "healthy": true},
           "created_at": "2026-12-01T09:00:00Z"})
}

fn handle(mut stream: TcpStream, state: &Mutex<State>) {
    let Some((line, headers)) = read_head(&mut stream) else { return };
    let mut parts = line.split(' ');
    let (method, path) = (parts.next().unwrap_or("").to_owned(), parts.next().unwrap_or("").to_owned());
    if path.ends_with("/tunnel") {
        return tunnel(stream, line, headers, state);
    }
    let len: usize = header(&headers, "content-length").map_or(0, |v| v.parse().unwrap());
    let mut body = vec![0u8; len];
    stream.read_exact(&mut body).unwrap();
    let body = String::from_utf8(body).unwrap();
    let hold = {
        let mut s = state.lock().unwrap();
        s.http.push((format!("{method} {path}"), headers, body));
        s.hold_session
    };
    let sessions = format!("/v1/databases/{DB}/sessions");
    match (method.as_str(), path.as_str()) {
        ("GET", p) if p == format!("/v1/projects/{PROJECT}/environments") => respond(&mut stream, 200, &environments()),
        ("GET", p) if p == format!("/v1/projects/{PROJECT}/databases") => {
            respond(&mut stream, 200, &json!({"data": [database()]}));
        }
        ("POST", p) if p == sessions && hold => {
            let approval = json!({"id": APPROVAL, "workspace_id": "w", "status": "pending", "action": "database.session",
                "resource": {"project_id": PROJECT, "project_name": "shop", "environment_id": ENV,
                             "environment_name": "production", "environment_kind": "production",
                             "key": null, "database_id": DB,
                             "database_ref": DB_REF, "detail": "migration login for 1h"},
                "requested_at": "2026-12-11T09:00:00Z", "expires_at": "2026-12-18T09:00:00Z"});
            respond(&mut stream, 202, &approval);
        }
        ("POST", p) if p == sessions => respond(
            &mut stream,
            201,
            &json!({"id": SESSION, "username": USERNAME, "role": "readonly",
                    "created_by": {"type": "token", "id": null, "name": "ci"},
                    "created_at": "2026-12-11T09:00:00Z", "expires_at": "2026-12-11T10:00:00Z",
                    "password": PASSWORD}),
        ),
        ("DELETE", p) if p == format!("{sessions}/{SESSION}") => respond(&mut stream, 204, &Value::Null),
        _ => respond(&mut stream, 404, &json!({"status": 404, "code": "not_found", "title": "Not found"})),
    }
}

fn tunnel(mut stream: TcpStream, line: String, headers: Vec<(String, String)>, state: &Mutex<State>) {
    assert!(line.starts_with(&format!("GET /v1/databases/{DB}/tunnel ")), "{line}");
    let upgrade = Arc::new(Mutex::new(Upgrade { headers: headers.clone(), ..Upgrade::default() }));
    let mode = {
        let mut s = state.lock().unwrap();
        s.upgrades.push(Arc::clone(&upgrade));
        s.modes.pop_front().unwrap_or(Mode::Echo)
    };
    if let Mode::Refuse(status) = mode {
        let code = if status == 429 { "rate_limited" } else { "unauthenticated" };
        return respond(&mut stream, status, &json!({"status": status, "code": code, "title": "No"}));
    }
    let key = header(&headers, "sec-websocket-key").unwrap();
    let response = format!(
        "HTTP/1.1 101 Switching Protocols\r\nupgrade: websocket\r\nconnection: Upgrade\r\n\
         sec-websocket-accept: {}\r\nsec-websocket-protocol: oxarium-tunnel.v1\r\n\r\n",
        derive_accept_key(key.as_bytes())
    );
    stream.write_all(response.as_bytes()).unwrap();
    let mut ws = WebSocket::from_raw_socket(stream, Role::Server, None);
    loop {
        match ws.read() {
            Ok(Message::Binary(data)) => {
                upgrade.lock().unwrap().received.push(data.to_vec());
                match mode {
                    Mode::Close(code) => {
                        let frame = CloseFrame { code: CloseCode::from(code), reason: "test".into() };
                        let _ = ws.close(Some(frame));
                    }
                    _ => {
                        if ws.send(Message::Binary(data)).is_err() {
                            return;
                        }
                    }
                }
            }
            Ok(Message::Close(frame)) => {
                upgrade.lock().unwrap().client_close = frame.map(|f| (u16::from(f.code), f.reason.to_string()));
            }
            Ok(_) => {}
            Err(_) => return,
        }
    }
}

/// A running `oxa db tunnel`.
struct Tunnel {
    child: Child,
    port: u16,
    url: String,
    stderr: Arc<Mutex<String>>,
}

impl Tunnel {
    fn start(sb: &Sandbox, extra: &[&str]) -> Self {
        let (mut child, lines) = spawn(sb, extra);
        let url = lines.recv_timeout(Duration::from_secs(20)).expect("the tunnel prints its URL");
        let port = url.split("@127.0.0.1:").nth(1).unwrap().split('/').next().unwrap().parse().unwrap();
        let stderr = Arc::new(Mutex::new(String::new()));
        let sink = Arc::clone(&stderr);
        let mut pipe = child.stderr.take().unwrap();
        thread::spawn(move || {
            let mut buf = [0u8; 1024];
            while let Ok(n) = pipe.read(&mut buf) {
                if n == 0 {
                    break;
                }
                sink.lock().unwrap().push_str(&String::from_utf8_lossy(&buf[..n]));
            }
        });
        // Nothing else is printed on stdout.
        thread::spawn(move || while lines.recv().is_ok() {});
        Self { child, port, url, stderr }
    }

    fn connect(&self) -> TcpStream {
        let stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        stream
    }

    fn signal(&self, name: &str) {
        let status =
            std::process::Command::new("kill").args([&format!("-{name}"), &self.child.id().to_string()]).status();
        assert!(status.unwrap().success());
    }

    fn wait(mut self) -> (i32, String) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                thread::sleep(Duration::from_millis(100));
                return (status.code().unwrap_or(-1), self.stderr.lock().unwrap().clone());
            }
            assert!(Instant::now() < deadline, "the tunnel did not exit: {}", self.stderr.lock().unwrap());
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn stderr_contains(&self, text: &str) -> bool {
        wait_until(|| self.stderr.lock().unwrap().contains(text))
    }
}

fn spawn(sb: &Sandbox, extra: &[&str]) -> (Child, Receiver<String>) {
    let mut args = vec!["db", "tunnel", "--port", "0", "--project", PROJECT, "--env", "production"];
    args.extend(extra);
    let mut child = sb
        .command(&sb.work(), &args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = channel();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    (child, rx)
}

fn wait_until(mut check: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if check() {
            return true;
        }
        thread::sleep(Duration::from_millis(20));
    }
    false
}

/// A PostgreSQL 3.0 StartupMessage.
fn startup(user: &str) -> Vec<u8> {
    let payload = format!("user\0{user}\0database\0main\0\0");
    let len = u32::try_from(8 + payload.len()).unwrap();
    [len.to_be_bytes().as_slice(), &(3u32 << 16).to_be_bytes(), payload.as_bytes()].concat()
}

fn read_n(stream: &mut TcpStream, n: usize) -> Vec<u8> {
    let mut buf = vec![0u8; n];
    stream.read_exact(&mut buf).unwrap();
    buf
}

/// True when the tunnel closed the local connection.
fn closed(stream: &mut TcpStream) -> bool {
    let mut buf = [0u8; 16];
    matches!(stream.read(&mut buf), Ok(0) | Err(_))
}

#[test]
fn pipes_concurrent_connections_and_revokes_on_interrupt() {
    let api = Api::start(vec![]);
    let sb = api.sandbox();
    let tunnel = Tunnel::start(&sb, &["--ttl", "30m", "--reason", "debug orders"]);
    assert_eq!(
        tunnel.url,
        format!("postgres://{USERNAME}:p%40ss%2Fw%3Ard%201@127.0.0.1:{}/main?sslmode=disable", tunnel.port)
    );

    // Loopback only: another loopback address is not listening.
    #[cfg(target_os = "linux")]
    assert!(TcpStream::connect(("127.0.0.2", tunnel.port)).is_err(), "listens beyond 127.0.0.1");

    // Something that is not a PostgreSQL client gets no WebSocket.
    let mut browser = tunnel.connect();
    browser.write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
    assert!(closed(&mut browser));

    // Two connections at once, each with its own WebSocket.
    let mut a = tunnel.connect();
    let mut b = tunnel.connect();
    // An SSLRequest is answered N locally.
    a.write_all(&[0, 0, 0, 8, 0x04, 0xd2, 0x16, 0x2f]).unwrap();
    assert_eq!(read_n(&mut a, 1), b"N");
    let (sa, sb_) = (startup("alice"), startup("bob"));
    a.write_all(&sa).unwrap();
    b.write_all(&sb_).unwrap();
    assert_eq!(read_n(&mut a, sa.len()), sa);
    assert_eq!(read_n(&mut b, sb_.len()), sb_);
    b.write_all(b"from-b").unwrap();
    a.write_all(b"from-a").unwrap();
    assert_eq!(read_n(&mut b, 6), b"from-b");
    assert_eq!(read_n(&mut a, 6), b"from-a");
    let big: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
    a.write_all(&big).unwrap();
    assert_eq!(read_n(&mut a, big.len()), big);
    drop(a);
    drop(b);

    let upgrades = api.upgrades();
    assert_eq!(upgrades.len(), 2, "one WebSocket per PostgreSQL connection, none for the browser");
    let mut users = Vec::new();
    for upgrade in &upgrades {
        let u = upgrade.lock().unwrap();
        assert_eq!(header(&u.headers, "authorization"), Some(format!("Bearer {TOKEN}").as_str()));
        assert_eq!(header(&u.headers, "sec-websocket-protocol"), Some("oxarium-tunnel.v1"));
        assert!(header(&u.headers, "user-agent").is_some_and(|ua| ua.starts_with("oxa-cli/")));
        users.push(u.received[0].clone());
    }
    users.sort();
    let mut expected = vec![startup("alice"), startup("bob")];
    expected.sort();
    assert_eq!(users, expected, "the startup message is the first frame");

    tunnel.signal("INT");
    let (code, stderr) = tunnel.wait();
    assert_eq!(code, 0, "{stderr}");
    assert!(stderr.contains("Revoked the temporary login"), "{stderr}");
    assert!(!stderr.contains(PASSWORD) && !stderr.contains("p%40ss"), "the password is printed once, on stdout");
    let http = api.http();
    assert_eq!(http.last().unwrap(), &format!("DELETE /v1/databases/{DB}/sessions/{SESSION}"));
    let state = api.state.lock().unwrap();
    let (_, headers, body) = state.http.iter().find(|(l, _, _)| l.starts_with("POST ")).unwrap();
    assert_eq!(serde_json::from_str::<Value>(body).unwrap(), json!({"role": "readonly", "ttl_s": 1800}));
    assert_eq!(header(headers, "x-change-reason"), Some("debug orders"));
}

#[test]
fn close_codes_are_mapped() {
    let api = Api::start(vec![Mode::Close(1013), Mode::Refuse(429), Mode::Echo, Mode::Close(1008)]);
    let tunnel = Tunnel::start(&api.sandbox(), &[]);

    let mut c = tunnel.connect();
    c.write_all(&startup("u")).unwrap();
    assert!(closed(&mut c));
    assert!(tunnel.stderr_contains("not available right now"), "1013");

    let mut c = tunnel.connect();
    c.write_all(&startup("u")).unwrap();
    assert!(closed(&mut c));
    assert!(tunnel.stderr_contains("4 tunnel connections"), "429");

    // Still listening after both.
    let mut c = tunnel.connect();
    let s = startup("u");
    c.write_all(&s).unwrap();
    assert_eq!(read_n(&mut c, s.len()), s);
    drop(c);

    let mut c = tunnel.connect();
    c.write_all(&startup("u")).unwrap();
    let (code, stderr) = tunnel.wait();
    assert_eq!(code, 3, "1008 ends the tunnel: {stderr}");
    assert!(stderr.contains("1008") && stderr.contains("expired"), "{stderr}");
    assert!(stderr.contains("Revoked the temporary login"), "{stderr}");
    assert!(api.http().last().unwrap().starts_with("DELETE "));
}

#[test]
fn refused_token_ends_the_tunnel() {
    let api = Api::start(vec![Mode::Refuse(401)]);
    let tunnel = Tunnel::start(&api.sandbox(), &[]);
    let mut c = tunnel.connect();
    c.write_all(&startup("u")).unwrap();
    let (code, stderr) = tunnel.wait();
    assert_eq!(code, 3, "{stderr}");
    assert!(api.http().last().unwrap().starts_with("DELETE "));
}

#[test]
fn idle_connections_close_and_keep_skips_the_revoke() {
    let api = Api::start(vec![]);
    let tunnel = Tunnel::start(&api.sandbox(), &["--idle-timeout", "1s", "--keep"]);
    let mut c = tunnel.connect();
    let s = startup("u");
    c.write_all(&s).unwrap();
    assert_eq!(read_n(&mut c, s.len()), s);
    let started = Instant::now();
    assert!(closed(&mut c), "closed when idle");
    assert!(started.elapsed() >= Duration::from_millis(900));
    let upgrade = Arc::clone(&api.upgrades()[0]);
    assert!(wait_until(|| upgrade.lock().unwrap().client_close.is_some()));
    assert_eq!(upgrade.lock().unwrap().client_close, Some((1000, "idle".to_owned())));
    assert!(tunnel.stderr_contains("without traffic"));

    tunnel.signal("TERM");
    let (code, stderr) = tunnel.wait();
    assert_eq!(code, 0, "{stderr}");
    assert!(stderr.contains("Kept the temporary login"), "{stderr}");
    assert!(api.http().iter().all(|l| !l.starts_with("DELETE ")), "--keep does not revoke");
}

#[test]
fn held_login_exits_10_and_approval_is_sent_on_retry() {
    let api = Api::start(vec![]);
    api.state.lock().unwrap().hold_session = true;
    let sb = api.sandbox();
    let out = sb
        .run(&["db", "tunnel", "--port", "0", "--role", "migration", "--project", PROJECT, "--env", "production"], "");
    out.expect(10);
    assert!(out.stdout.contains(APPROVAL), "{}", out.stdout);
    assert!(out.all_output().contains("--approval"), "{}", out.all_output());

    api.state.lock().unwrap().hold_session = false;
    let tunnel = Tunnel::start(&sb, &["--approval", APPROVAL]);
    tunnel.signal("INT");
    assert_eq!(tunnel.wait().0, 0);
    let state = api.state.lock().unwrap();
    let posts: Vec<_> = state.http.iter().filter(|(l, _, _)| l.starts_with("POST ")).collect();
    assert_eq!(posts.len(), 2);
    assert!(header(&posts[0].1, "x-approval-id").is_none());
    assert_eq!(header(&posts[1].1, "x-approval-id"), Some(APPROVAL));
    assert_eq!(state.http.iter().filter(|(l, _, _)| l.starts_with("DELETE ")).count(), 1, "the held run made no login");
}

#[test]
fn busy_port_creates_no_login() {
    let api = Api::start(vec![]);
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port().to_string();
    let out = api.sandbox().run(&["db", "tunnel", "--port", &port, "--project", PROJECT, "--env", "production"], "");
    assert_ne!(out.code, 0);
    assert!(out.stderr.contains("in use") && out.stderr.contains("--port"), "{}", out.stderr);
    assert!(api.http().iter().all(|l| !l.starts_with("POST ")), "no login was created");
}
