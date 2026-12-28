//! Blocking HTTP client for the control plane API.
//!
//! - rustls (aws-lc-rs, post-quantum hybrid key exchange preferred) with Mozilla's
//!   roots; plain HTTP only to loopback (see `url.rs`).
//! - Timeouts: 10 s to connect, 30 s per request.
//! - Redirects are never followed, so the bearer token cannot leak to another host.
//! - A session client (`settings`, operator routes that refuse API tokens) signs in as a person
//!   and sends the session cookie instead, with `Sec-Fetch-Site: same-origin` for the CSRF check
//!   (a cookie session's writes need it; this client is not a browser that another site drives).
//! - Retries with exponential backoff only for safe methods (GET), on 429/503
//!   (honouring `Retry-After`) and on connection failures. PUT and DELETE are not
//!   retried: on production they create approval requests, so repeating them is
//!   not free of side effects.

use std::collections::BTreeMap;
use std::fmt;
use std::fs::File;
use std::io::Read;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;
use ureq::http::{self, HeaderValue};

use super::url::ApiUrl;
use crate::brand;
use crate::error::{ClientCode, Error, Result};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// The largest is what one command in a sandbox brings back: 8 MB of files as base64, and what it has printed.
const MAX_BODY_BYTES: u64 = 16 * 1024 * 1024;
const MAX_RETRIES: u32 = 3;
const BASE_BACKOFF: Duration = Duration::from_millis(300);
/// A `Retry-After` longer than this is not waited for; the 429/503 is returned.
const MAX_RETRY_AFTER_SECS: u64 = 20;
/// 100 MiB, for object storage or a sandbox: on a slow uplink that takes a while.
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(1800);
/// The live tail pings every 15 s: this long without a byte means the connection is dead.
const STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(45);
/// How much of an error body from object storage (XML) is kept for the message.
const STORAGE_ERROR_BYTES: u64 = 4096;
const OCTETS: &str = "application/octet-stream";
const CHANGE_REASON: &str = "x-change-reason";
/// The contract's limit for `X-Change-Reason`.
pub const MAX_REASON_CHARS: usize = 500;

/// A secret string whose `Debug` output is redacted.
#[derive(Clone)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: String) -> Self {
        Self(value)
    }

    pub fn expose(&self) -> &str {
        &self.0
    }

    /// The identifying prefix the dashboard shows, e.g. `oxt_3fK9`.
    pub fn display_prefix(&self) -> String {
        let shown: String = self.0.chars().take(brand::TOKEN_PREFIX.len() + 4).collect();
        format!("{shown}…")
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret([redacted])")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Put,
    Patch,
    Delete,
}

impl Method {
    fn as_http(self) -> http::Method {
        match self {
            Self::Get => http::Method::GET,
            Self::Post => http::Method::POST,
            Self::Put => http::Method::PUT,
            Self::Patch => http::Method::PATCH,
            Self::Delete => http::Method::DELETE,
        }
    }

    /// Safe methods may be retried automatically.
    pub fn is_retryable(self) -> bool {
        self == Self::Get
    }
}

/// A successful (2xx) response.
#[derive(Debug)]
pub struct Response {
    pub status: u16,
    pub body: Option<Value>,
    /// The body exactly as received (`db query --json` prints it unchanged).
    pub bytes: Vec<u8>,
}

/// Per-request additions to [`Client::send_with`].
#[derive(Clone, Copy, Debug, Default)]
pub struct RequestOptions<'a> {
    /// `X-Change-Reason`.
    pub reason: Option<&'a str>,
    /// `X-Approval-Id`: the retry of a request a human approved (a UUID).
    pub approval_id: Option<&'a str>,
    /// Replaces the 30 s request timeout (long-running SQL statements).
    pub timeout: Option<Duration>,
    /// `Idempotency-Key`: the same key and body apply once (ledger moves).
    pub idempotency_key: Option<&'a str>,
    /// A text answer (`agents.md`): accepted as is, not parsed as JSON. Errors still are.
    pub text: bool,
}

/// How a client proves who it is.
#[derive(Clone)]
enum Credential {
    /// `Bearer <token>`, marked sensitive.
    Bearer(HeaderValue),
    /// A signed-in person's session cookie (`name=value`, marked sensitive); none before sign-in.
    Session(Option<HeaderValue>),
}

#[derive(Clone)]
pub struct Client {
    agent: ureq::Agent,
    base: ApiUrl,
    token: Secret,
    credential: Credential,
    /// `X-Agent-Name` / `X-Agent-Prompt` (AG-05), sent on writes only.
    note: Arc<AgentNote>,
}

/// Who the agent is and what asked for the change. The name comes from
/// `OXA_AGENT_NAME`, else the MCP client's own name once it is known; the
/// prompt only from `OXA_AGENT_PROMPT`, never guessed.
#[derive(Debug, Default)]
struct AgentNote {
    name: OnceLock<HeaderValue>,
    prompt: Option<HeaderValue>,
}

/// Limits of the contract (characters; ASCII-safe header values).
const AGENT_NAME_MAX: usize = 100;
const AGENT_PROMPT_MAX: usize = 2000;

/// A note's header value: control characters dropped, trimmed, cut to `max`
/// characters; `None` when empty or not sendable.
fn note_value(text: &str, max: usize) -> Option<HeaderValue> {
    let cleaned: String = text.chars().filter(|c| !c.is_control()).collect();
    let cut: String = cleaned.trim().chars().take(max).collect();
    if cut.is_empty() { None } else { HeaderValue::from_bytes(cut.as_bytes()).ok() }
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client").field("base", &self.base).field("token", &self.token).finish_non_exhaustive()
    }
}

impl Client {
    pub fn new(base: ApiUrl, token: Secret) -> Result<Self> {
        let mut authorization = HeaderValue::try_from(format!("Bearer {}", token.expose()))
            .map_err(|_| Error::config("the API token contains characters that are not allowed in an HTTP header"))?;
        authorization.set_sensitive(true);
        Self::build(base, token, Credential::Bearer(authorization))
    }

    /// A client that signs in as a person ([`Self::sign_in`]) instead of using an API token.
    pub fn session(base: ApiUrl) -> Result<Self> {
        Self::build(base, Secret::new(String::new()), Credential::Session(None))
    }

    fn build(base: ApiUrl, token: Secret, credential: Credential) -> Result<Self> {
        // A self-hosted server's own CA (`OXA_CA_FILE`) instead of the compiled-in roots.
        let roots = match crate::tls::ca_file()? {
            None => ureq::tls::RootCerts::WebPki,
            Some(certs) => {
                let certs: Vec<ureq::tls::Certificate<'static>> =
                    certs.iter().map(|c| ureq::tls::Certificate::from_der(c.as_ref()).to_owned()).collect();
                ureq::tls::RootCerts::new_with_certs(&certs)
            }
        };
        let tls = ureq::tls::TlsConfig::builder()
            .provider(ureq::tls::TlsProvider::Rustls)
            .root_certs(roots)
            .unversioned_rustls_crypto_provider(crate::tls::crypto_provider())
            .build();
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .user_agent(brand::user_agent())
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .timeout_global(Some(REQUEST_TIMEOUT))
            .tls_config(tls)
            .build();
        let note = AgentNote {
            name: OnceLock::new(),
            prompt: brand::env_value("AGENT_PROMPT").and_then(|p| note_value(&p, AGENT_PROMPT_MAX)),
        };
        if let Some(name) = brand::env_value("AGENT_NAME").and_then(|n| note_value(&n, AGENT_NAME_MAX)) {
            let _ = note.name.set(name);
        }
        Ok(Self { agent: config.into(), base, token, credential, note: Arc::new(note) })
    }

    /// `POST`s a sign-in step (`/v1/auth/login`, `/v1/auth/login/mfa`) and keeps the session
    /// cookie it sets. Returns the answer; never retried (a password attempt counts).
    pub fn sign_in(&mut self, path: &str, body: &Value) -> Result<Response> {
        if !matches!(self.credential, Credential::Session(_)) {
            return Err(Error::config("an API-token client does not sign in"));
        }
        let url = format!("{}{path}", self.base);
        let bytes =
            serde_json::to_vec(body).map_err(|e| Error::usage(format!("cannot encode the request body: {e}")))?;
        let extra = Extra { reason: None, approval: None, idempotency: None, timeout: None, text: false };
        let raw =
            self.send_once(Method::Post, &url, Some(&bytes), &extra).map_err(|e| map_transport_error(&e, &url))?;
        let cookie = raw.session_cookie.clone();
        let response = into_response(raw, false)?;
        if let Some(cookie) = cookie {
            let mut value = HeaderValue::try_from(cookie)
                .map_err(|_| Error::invalid_response("the session cookie has characters not allowed in a header"))?;
            value.set_sensitive(true);
            self.credential = Credential::Session(Some(value));
        }
        Ok(response)
    }

    /// Whether a session client holds a session (after [`Self::sign_in`]).
    pub fn signed_in(&self) -> bool {
        matches!(self.credential, Credential::Session(Some(_)))
    }

    /// The headers that say who is asking.
    fn credential_headers(&self, mut builder: http::request::Builder) -> http::request::Builder {
        match &self.credential {
            Credential::Bearer(authorization) => builder.header(http::header::AUTHORIZATION, authorization.clone()),
            Credential::Session(cookie) => {
                if let Some(cookie) = cookie {
                    builder = builder.header(http::header::COOKIE, cookie.clone());
                }
                builder.header("sec-fetch-site", "same-origin")
            }
        }
    }

    /// The agent's name when `OXA_AGENT_NAME` did not give one (the MCP
    /// client's `clientInfo`). Shared by every clone of this client.
    pub fn set_agent_name(&self, name: &str) {
        if let Some(value) = note_value(name, AGENT_NAME_MAX) {
            let _ = self.note.name.set(value);
        }
    }

    /// The API base URL.
    pub fn base(&self) -> &ApiUrl {
        &self.base
    }

    /// `Bearer <token>`, marked sensitive, for the tunnel's WebSocket upgrade (API-token
    /// clients only).
    pub fn authorization(&self) -> Result<&HeaderValue> {
        match &self.credential {
            Credential::Bearer(authorization) => Ok(authorization),
            Credential::Session(_) => Err(Error::config("a signed-in session cannot open a tunnel")),
        }
    }

    /// Sends a request; `path_and_query` starts with `/v1/`. Non-2xx answers
    /// become [`Error::Api`].
    pub fn send(
        &self,
        method: Method,
        path_and_query: &str,
        body: Option<&Value>,
        reason: Option<&str>,
    ) -> Result<Response> {
        self.send_with(method, path_and_query, body, &RequestOptions { reason, ..RequestOptions::default() })
    }

    /// [`Self::send`] with an approval id and a timeout of its own.
    pub fn send_with(
        &self,
        method: Method,
        path_and_query: &str,
        body: Option<&Value>,
        options: &RequestOptions<'_>,
    ) -> Result<Response> {
        let url = format!("{}{path_and_query}", self.base);
        let body = body
            .map(serde_json::to_vec)
            .transpose()
            .map_err(|e| Error::usage(format!("cannot encode the request body: {e}")))?;
        let reason = reason_header(options.reason)?;
        let approval = match options.approval_id {
            Some(id) if super::url::is_uuid(id) => {
                Some(HeaderValue::from_str(id).map_err(|_| Error::usage("invalid approval id"))?)
            }
            Some(id) => return Err(Error::usage(format!("invalid approval id {id:?}: expected a UUID"))),
            None => None,
        };
        let idempotency = options.idempotency_key.map(HeaderValue::from_str).transpose().map_err(|_| {
            Error::usage("the idempotency key contains characters that are not allowed in an HTTP header")
        })?;
        let extra = Extra {
            reason: reason.as_ref(),
            approval: approval.as_ref(),
            idempotency: idempotency.as_ref(),
            timeout: options.timeout,
            text: options.text,
        };
        let mut attempt = 0;
        loop {
            let outcome = self.send_once(method, &url, body.as_deref(), &extra);
            if attempt < MAX_RETRIES && method.is_retryable() {
                let wait = match &outcome {
                    Ok(raw) if raw.status == 429 || raw.status == 503 => retry_delay(raw.retry_after, attempt),
                    Err(err) if is_transient(err) => Some(backoff(attempt)),
                    _ => None,
                };
                if let Some(wait) = wait {
                    std::thread::sleep(wait);
                    attempt += 1;
                    continue;
                }
            }
            return outcome.map_err(|e| map_transport_error(&e, &url)).and_then(|raw| into_response(raw, extra.text));
        }
    }

    fn send_once(
        &self,
        method: Method,
        url: &str,
        body: Option<&[u8]>,
        extra: &Extra<'_>,
    ) -> Result<RawResponse, ureq::Error> {
        let builder = self.credential_headers(http::Request::builder().method(method.as_http()).uri(url));
        let mut builder = builder
            .header(http::header::ACCEPT, if extra.text { "text/*, application/json" } else { "application/json" });
        if let Some(reason) = extra.reason {
            // Sent as UTF-8 bytes, as the contract allows; control characters were removed.
            builder = builder.header(CHANGE_REASON, reason.clone());
        }
        if let Some(approval) = extra.approval {
            builder = builder.header("x-approval-id", approval.clone());
        }
        if let Some(key) = extra.idempotency {
            builder = builder.header("idempotency-key", key.clone());
        }
        if !matches!(method, Method::Get) {
            if let Some(name) = self.note.name.get() {
                builder = builder.header("x-agent-name", name.clone());
            }
            if let Some(prompt) = &self.note.prompt {
                builder = builder.header("x-agent-prompt", prompt.clone());
            }
        }
        let response = match body {
            Some(bytes) => {
                let request = builder.header(http::header::CONTENT_TYPE, "application/json").body(bytes)?;
                self.agent.run(self.with_timeout(request, extra.timeout))?
            }
            None if matches!(method, Method::Get) => {
                self.agent.run(self.with_timeout(builder.body(())?, extra.timeout))?
            }
            // A write without a body says `Content-Length: 0`: ureq would otherwise send an empty
            // chunked body, which the CSRF check of a cookie session reads as a non-JSON body.
            None => {
                let empty: &[u8] = &[];
                self.agent.run(self.with_timeout(builder.body(empty)?, extra.timeout))?
            }
        };
        RawResponse::read(response)
    }

    /// Opens `GET path` as a stream (Server-Sent Events). There is no overall
    /// timeout; a read fails after [`STREAM_IDLE_TIMEOUT`] of silence. Non-2xx
    /// answers become [`Error::Api`].
    pub fn open_stream(&self, path_and_query: &str) -> Result<Box<dyn Read>> {
        let url = format!("{}{path_and_query}", self.base);
        let request = self
            .credential_headers(http::Request::builder().method(http::Method::GET).uri(&url))
            .header(http::header::ACCEPT, "text/event-stream")
            .body(())
            .map_err(|e| Error::config(format!("invalid request URL: {e}")))?;
        let request = self
            .agent
            .configure_request(request)
            .timeout_global(None)
            .timeout_recv_response(Some(REQUEST_TIMEOUT))
            .timeout_per_read(Some(STREAM_IDLE_TIMEOUT))
            .build();
        let mut response = self.agent.run(request).map_err(|e| map_transport_error(&e, &url))?;
        let status = response.status().as_u16();
        if (200..300).contains(&status) {
            return Ok(Box::new(response.into_body().into_reader()));
        }
        let retry_after =
            response.headers().get("retry-after").and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse().ok());
        let body = response.body_mut().with_config().limit(MAX_BODY_BYTES).read_to_vec().unwrap_or_default();
        Err(Error::from_response(status, serde_json::from_slice(&body).ok(), retry_after))
    }

    /// `GET path` with HTTP Basic (`username`, the API token as the password)
    /// instead of the bearer header: the registry token service
    /// (`/v1/registry/token`), which docker and BuildKit call the same way.
    pub fn get_basic(&self, path_and_query: &str, username: &str) -> Result<Response> {
        use base64::Engine as _;
        let url = format!("{}{path_and_query}", self.base);
        let credentials =
            base64::engine::general_purpose::STANDARD.encode(format!("{username}:{}", self.token.expose()));
        let mut authorization = HeaderValue::try_from(format!("Basic {credentials}"))
            .map_err(|_| Error::config("the API token cannot be sent as HTTP Basic credentials"))?;
        authorization.set_sensitive(true);
        let request = http::Request::builder()
            .method(http::Method::GET)
            .uri(&url)
            .header(http::header::AUTHORIZATION, authorization)
            .header(http::header::ACCEPT, "application/json")
            .body(())
            .map_err(|e| Error::config(format!("invalid request URL: {e}")))?;
        let raw = self.agent.run(request).and_then(RawResponse::read).map_err(|e| map_transport_error(&e, &url))?;
        into_response(raw, false)
    }

    /// `PUT` of a file as it is. It is never sent a second time by itself.
    pub fn put_bytes(&self, path_and_query: &str, file: impl ureq::AsSendBody, reason: Option<&str>) -> Result<()> {
        let url = format!("{}{path_and_query}", self.base);
        let mut builder = self
            .credential_headers(http::Request::builder().method(http::Method::PUT).uri(&url))
            .header(http::header::ACCEPT, "application/json")
            .header(http::header::CONTENT_TYPE, OCTETS);
        if let Some(reason) = reason_header(reason)? {
            builder = builder.header(CHANGE_REASON, reason);
        }
        let request = builder.body(file).map_err(|e| Error::config(format!("invalid request URL: {e}")))?;
        let request = self
            .agent
            .configure_request(request)
            .timeout_global(Some(UPLOAD_TIMEOUT))
            .timeout_per_write(Some(REQUEST_TIMEOUT))
            .build();
        let raw = self.agent.run(request).and_then(RawResponse::read).map_err(|e| map_transport_error(&e, &url))?;
        into_response(raw, false).map(drop)
    }

    /// `GET` of a file of at most `most` bytes, and whether the API has answered with JSON in its place.
    pub fn get_bytes(&self, path_and_query: &str, most: u64) -> Result<(bool, Vec<u8>)> {
        let url = format!("{}{path_and_query}", self.base);
        let request = self
            .credential_headers(http::Request::builder().method(http::Method::GET).uri(&url))
            .header(http::header::ACCEPT, format!("{OCTETS}, application/json"))
            .body(())
            .map_err(|e| Error::config(format!("invalid request URL: {e}")))?;
        let request = self.with_timeout(request, Some(UPLOAD_TIMEOUT));
        let mut response = self.agent.run(request).map_err(|e| map_transport_error(&e, &url))?;
        if !response.status().is_success() {
            let raw = RawResponse::read(response).map_err(|e| map_transport_error(&e, &url))?;
            return into_response(raw, false).map(|_| (true, Vec::new()));
        }
        let kind = response.headers().get(http::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
        let json = kind.starts_with("application/json");
        match response.body_mut().with_config().limit(most).read_to_vec() {
            Ok(bytes) => Ok((json, bytes)),
            Err(ureq::Error::BodyExceedsLimit(_)) => Err(Error::invalid(format!(
                "the file is larger than {}: read a part of it with a command, `head` for example",
                crate::output::format_bytes(most)
            ))),
            Err(e) => Err(map_transport_error(&e, &url)),
        }
    }

    /// The API token, for `docker login --password-stdin` only.
    pub fn token(&self) -> &Secret {
        &self.token
    }

    /// `PUT`s a file to a presigned object-storage URL with the headers the API
    /// asked for. The bearer token is **not** sent: the URL is another host and
    /// carries its own signature. `https` only, or `http` to loopback.
    pub fn put_presigned(&self, url: &str, headers: &BTreeMap<String, String>, file: File) -> Result<()> {
        let target = ApiUrl::parse_upload(url)?;
        let host = target.host().to_owned();
        let mut builder = http::Request::builder().method(http::Method::PUT).uri(url);
        for (name, value) in headers {
            if name.eq_ignore_ascii_case("authorization") || name.eq_ignore_ascii_case("host") {
                continue;
            }
            let value = HeaderValue::try_from(value.as_str())
                .map_err(|_| Error::invalid_response(format!("the upload header {name:?} has an invalid value")))?;
            builder = builder.header(name.as_str(), value);
        }
        let request = builder
            .body(file)
            .map_err(|_| Error::invalid_response("the API returned an invalid upload URL or header name"))?;
        let request = self
            .agent
            .configure_request(request)
            .timeout_global(Some(UPLOAD_TIMEOUT))
            .timeout_per_write(Some(REQUEST_TIMEOUT))
            .build();
        let mut response = self.agent.run(request).map_err(|e| map_transport_error(&e, &format!("https://{host}/")))?;
        let status = response.status().as_u16();
        if (200..300).contains(&status) {
            return Ok(());
        }
        let body = response.body_mut().with_config().limit(STORAGE_ERROR_BYTES).read_to_vec().unwrap_or_default();
        let text = String::from_utf8_lossy(&body);
        if status == 413 || text.contains("EntityTooLarge") {
            // The contract's `413 source_too_large` comes from storage, as XML.
            return Err(Error::from_response(
                413,
                Some(serde_json::json!({
                    "type": "about:blank", "title": "Payload Too Large", "status": 413, "code": "source_too_large",
                    "detail": "The source archive is larger than the storage accepts.",
                })),
                None,
            ));
        }
        Err(Error::client(
            ClientCode::Network,
            format!(
                "object storage at {host} refused the source archive (HTTP {status}); the upload URL may have expired"
            ),
        ))
    }

    fn with_timeout<B: ureq::AsSendBody>(
        &self,
        request: http::Request<B>,
        timeout: Option<Duration>,
    ) -> http::Request<B> {
        match timeout {
            Some(t) => self.agent.configure_request(request).timeout_global(Some(t)).build(),
            None => request,
        }
    }
}

/// Headers and settings added to one request (validated once, reused on retries).
struct Extra<'a> {
    reason: Option<&'a HeaderValue>,
    approval: Option<&'a HeaderValue>,
    idempotency: Option<&'a HeaderValue>,
    timeout: Option<Duration>,
    text: bool,
}

/// A response with its body read, before status handling.
struct RawResponse {
    status: u16,
    retry_after: Option<u64>,
    location: Option<String>,
    /// `name=value` of the session cookie the answer sets, if any.
    session_cookie: Option<String>,
    body: Vec<u8>,
}

/// The session cookie's names (`__Host-sid` over HTTPS, `sid` on local HTTP).
const SESSION_COOKIES: [&str; 2] = ["__Host-sid", "sid"];

/// `name=value` of a session cookie in a `Set-Cookie` value (an empty value clears it: none).
fn session_cookie(set_cookie: &str) -> Option<String> {
    let pair = set_cookie.split(';').next()?.trim();
    let (name, value) = pair.split_once('=')?;
    (SESSION_COOKIES.contains(&name) && !value.is_empty()).then(|| pair.to_owned())
}

impl RawResponse {
    fn read(mut response: http::Response<ureq::Body>) -> Result<Self, ureq::Error> {
        let header = |name: &str| response.headers().get(name).and_then(|v| v.to_str().ok()).map(str::to_owned);
        let retry_after = header("retry-after").and_then(|v| v.trim().parse::<u64>().ok());
        let location = header("location");
        let session_cookie = response
            .headers()
            .get_all(http::header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find_map(session_cookie);
        let status = response.status().as_u16();
        let body = response.body_mut().with_config().limit(MAX_BODY_BYTES).read_to_vec()?;
        Ok(Self { status, retry_after, location, session_cookie, body })
    }
}

fn into_response(raw: RawResponse, text: bool) -> Result<Response> {
    let body = if raw.body.iter().all(u8::is_ascii_whitespace) || (text && (200..300).contains(&raw.status)) {
        None
    } else {
        match serde_json::from_slice::<Value>(&raw.body) {
            Ok(value) => Some(value),
            Err(_) if !(200..300).contains(&raw.status) => None,
            Err(e) => return Err(Error::invalid_response(format!("response is not JSON ({} {e})", raw.status))),
        }
    };
    match raw.status {
        200..=299 => Ok(Response { status: raw.status, body, bytes: raw.body }),
        300..=399 => Err(Error::invalid_response(format!(
            "unexpected redirect ({}) to {}; check the API URL (redirects are not followed)",
            raw.status,
            raw.location.as_deref().unwrap_or("?")
        ))),
        status => Err(Error::from_response(status, body, raw.retry_after)),
    }
}

/// Trims, strips control characters and enforces the 500-character limit.
pub fn normalize_reason(reason: Option<&str>) -> Result<Option<String>> {
    let Some(reason) = reason else { return Ok(None) };
    let cleaned: String = reason.chars().filter(|c| !c.is_control()).collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        return Ok(None);
    }
    if cleaned.chars().count() > MAX_REASON_CHARS {
        return Err(Error::usage(format!("the reason is longer than {MAX_REASON_CHARS} characters")));
    }
    Ok(Some(cleaned.to_owned()))
}

fn reason_header(reason: Option<&str>) -> Result<Option<HeaderValue>> {
    normalize_reason(reason)?
        .map(|r| HeaderValue::from_bytes(r.as_bytes()))
        .transpose()
        .map_err(|_| Error::usage("the reason contains characters that are not allowed in an HTTP header"))
}

fn retry_delay(retry_after: Option<u64>, attempt: u32) -> Option<Duration> {
    match retry_after {
        Some(secs) if secs > MAX_RETRY_AFTER_SECS => None,
        Some(secs) if secs > 0 => Some(Duration::from_secs(secs)),
        _ => Some(backoff(attempt)),
    }
}

/// 300 ms, 600 ms, 1.2 s, ... plus up to 25 % jitter.
fn backoff(attempt: u32) -> Duration {
    let base = BASE_BACKOFF.saturating_mul(1 << attempt.min(6));
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
    let jitter = base.mul_f64(f64::from(nanos % 1000) / 4000.0);
    base + jitter
}

fn is_transient(err: &ureq::Error) -> bool {
    match err {
        ureq::Error::ConnectionFailed => true,
        ureq::Error::Io(io) => matches!(
            io.kind(),
            std::io::ErrorKind::ConnectionRefused
                | std::io::ErrorKind::ConnectionReset
                | std::io::ErrorKind::ConnectionAborted
                | std::io::ErrorKind::BrokenPipe
                | std::io::ErrorKind::UnexpectedEof
        ),
        _ => false,
    }
}

fn map_transport_error(err: &ureq::Error, url: &str) -> Error {
    let host = url.split("://").nth(1).and_then(|r| r.split('/').next()).unwrap_or(url);
    match err {
        ureq::Error::Timeout(_) => Error::client(ClientCode::Timeout, format!("request to {host} timed out")),
        ureq::Error::HostNotFound => Error::client(ClientCode::Network, format!("host not found: {host}")),
        ureq::Error::ConnectionFailed => Error::client(ClientCode::Network, format!("cannot connect to {host}")),
        ureq::Error::BodyExceedsLimit(_) => Error::invalid_response("response body is too large"),
        ureq::Error::BadUri(msg) => Error::config(format!("invalid request URL: {msg}")),
        ureq::Error::Rustls(tls) => tls_error(tls, host),
        ureq::Error::Io(io) => match io.get_ref().and_then(|e| e.downcast_ref::<rustls::Error>()) {
            Some(tls) => tls_error(tls, host),
            None => Error::client(ClientCode::Network, format!("request to {host} failed: {io}")),
        },
        other => Error::client(ClientCode::Network, format!("request to {host} failed: {other}")),
    }
}

fn tls_error(err: &rustls::Error, host: &str) -> Error {
    let message = match err {
        rustls::Error::InvalidCertificate(cert) => {
            let why = match cert {
                rustls::CertificateError::Expired | rustls::CertificateError::ExpiredContext { .. } => "it has expired",
                rustls::CertificateError::NotValidForName | rustls::CertificateError::NotValidForNameContext { .. } => {
                    "it is not valid for this host name"
                }
                rustls::CertificateError::UnknownIssuer => "it is not signed by a trusted authority",
                _ => "it is not trusted",
            };
            // A self-hosted server with a certificate of its own CA (oxarium-install --tls self-signed).
            let hint = if matches!(cert, rustls::CertificateError::UnknownIssuer) {
                format!(
                    "; for a server with a certificate of its own CA set {}=<its CA file>",
                    brand::env_var("CA_FILE")
                )
            } else {
                String::new()
            };
            format!("the TLS certificate of {host} was rejected: {why} ({cert:?}){hint}")
        }
        other => format!("TLS connection to {host} failed: {other}"),
    };
    Error::client(ClientCode::Network, message)
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_a_set_session_cookie_is_kept() {
        assert_eq!(session_cookie("__Host-sid=abc; Path=/; Secure; HttpOnly"), Some("__Host-sid=abc".to_owned()));
        assert_eq!(session_cookie("sid=xyz; Path=/"), Some("sid=xyz".to_owned()));
        assert_eq!(session_cookie("__Host-sid=; Max-Age=0"), None, "a clearing cookie is no session");
        assert_eq!(session_cookie("theme=dark"), None);
        assert_eq!(session_cookie("xsid=1"), None);
    }

    use super::*;

    #[test]
    fn secret_is_redacted() {
        let secret = Secret::new("oxt_abcdEFGHijkl".into());
        assert_eq!(format!("{secret:?}"), "Secret([redacted])");
        assert_eq!(secret.display_prefix(), "oxt_abcd…");
        let client = Client::new(ApiUrl::parse("https://api.example.com").unwrap(), secret).unwrap();
        assert!(!format!("{client:?}").contains("abcdEFGH"));
        assert!(Client::new(ApiUrl::parse("https://api.example.com").unwrap(), Secret::new("a\nb".into())).is_err());
    }

    #[test]
    fn reason_normalization() {
        assert_eq!(normalize_reason(None).ok().flatten(), None);
        assert_eq!(normalize_reason(Some("  \n ")).ok().flatten(), None);
        assert_eq!(normalize_reason(Some(" fix\r\n login\u{1b} ")).ok().flatten().as_deref(), Some("fix login"));
        assert_eq!(normalize_reason(Some(&"é".repeat(500))).ok().flatten().map(|r| r.chars().count()), Some(500));
        assert!(normalize_reason(Some(&"x".repeat(501))).is_err());
    }

    #[test]
    fn retry_policy() {
        assert!(Method::Get.is_retryable());
        for m in [Method::Post, Method::Put, Method::Patch, Method::Delete] {
            assert!(!m.is_retryable());
        }
        assert_eq!(retry_delay(Some(2), 0), Some(Duration::from_secs(2)));
        assert!(retry_delay(Some(0), 0).is_some_and(|d| d < Duration::from_secs(1)));
        assert_eq!(retry_delay(Some(3600), 0), None);
        let first = backoff(0);
        assert!(first >= BASE_BACKOFF && first <= BASE_BACKOFF.mul_f64(1.25));
        assert!(backoff(2) >= BASE_BACKOFF * 4);
    }

    #[test]
    fn response_mapping() {
        let raw = |status, body: &str| RawResponse {
            status,
            retry_after: Some(3),
            location: None,
            session_cookie: None,
            body: body.as_bytes().to_vec(),
        };
        assert!(into_response(raw(204, ""), false).is_ok_and(|r| r.body.is_none()));
        assert_eq!(note_value("  claude\tcode ", 100).unwrap(), "claudecode");
        assert_eq!(note_value(&"é".repeat(150), 100).unwrap().as_bytes().len(), 200, "cut by characters");
        assert!(note_value(" \n ", 100).is_none());
        assert!(into_response(raw(200, "{\"a\":1}"), false).is_ok_and(|r| r.body.is_some()));
        assert!(into_response(raw(200, "<html>"), false).is_err_and(|e| e.code() == "invalid_response"));
        assert!(into_response(raw(200, "# guide"), true).is_ok_and(|r| r.body.is_none() && r.bytes == b"# guide"));
        assert!(
            into_response(raw(404, "{\"code\":\"not_found\",\"status\":404}"), true)
                .is_err_and(|e| e.code() == "not_found"),
            "a text request's error is still a problem"
        );
        assert!(into_response(raw(302, ""), false).is_err_and(|e| e.code() == "invalid_response"));
        let err = into_response(
            raw(429, "{\"code\":\"rate_limited\",\"title\":\"Too Many Requests\",\"status\":429}"),
            false,
        );
        assert!(
            err.is_err_and(
                |e| matches!(&e, Error::Api(api) if api.retry_after == Some(3)) && e.code() == "rate_limited"
            )
        );
        assert!(
            into_response(raw(502, "Bad gateway"), false)
                .is_err_and(|e| matches!(&e, Error::Api(api) if api.status == 502))
        );
    }
}
