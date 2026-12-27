//! Helpers shared by the integration tests: run the `oxa` binary in an
//! isolated environment (no inherited `OXA_*`, private HOME and config dir).

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::WebSocket;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::Role;

pub const BIN: &str = env!("CARGO_BIN_EXE_oxa");

/// A private HOME / XDG_CONFIG_HOME / working directory for one test.
pub struct Sandbox {
    pub dir: tempfile::TempDir,
    pub env: Vec<(String, String)>,
}

impl Sandbox {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("home")).unwrap();
        std::fs::create_dir_all(dir.path().join("work")).unwrap();
        Self { dir, env: Vec::new() }
    }

    pub fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    pub fn work(&self) -> PathBuf {
        self.dir.path().join("work")
    }

    pub fn config_dir(&self) -> PathBuf {
        self.home().join(".config")
    }

    pub fn credentials_path(&self) -> PathBuf {
        self.config_dir().join("oxa").join("credentials.toml")
    }

    pub fn with(mut self, key: &str, value: &str) -> Self {
        self.set(key, value);
        self
    }

    pub fn set(&mut self, key: &str, value: &str) {
        self.env.retain(|(k, _)| k != key);
        self.env.push((key.to_owned(), value.to_owned()));
    }

    pub fn unset(&mut self, key: &str) {
        self.env.retain(|(k, _)| k != key);
    }

    pub fn command(&self, cwd: &Path, args: &[&str]) -> Command {
        let mut cmd = Command::new(BIN);
        cmd.env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", self.home())
            .env("XDG_CONFIG_HOME", self.config_dir())
            .env("NO_COLOR", "1")
            .current_dir(cwd)
            .args(args);
        for (k, v) in &self.env {
            cmd.env(k, v);
        }
        cmd
    }

    /// Runs in the work directory with `stdin` piped in.
    pub fn run(&self, args: &[&str], stdin: &str) -> Out {
        self.run_in(&self.work(), args, stdin)
    }

    pub fn run_in(&self, cwd: &Path, args: &[&str], stdin: &str) -> Out {
        let mut child = self
            .command(cwd, args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
        let output = child.wait_with_output().unwrap();
        Out {
            args: args.iter().map(|s| (*s).to_owned()).collect(),
            code: output.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        }
    }
}

/// A terminal: the side of the one who types, and the side of the program.
#[cfg(unix)]
pub fn terminal() -> (std::fs::File, std::fs::File) {
    use std::os::unix::fs::OpenOptionsExt;

    use rustix::fs::OFlags;
    use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};

    let here = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).unwrap();
    grantpt(&here).unwrap();
    unlockpt(&here).unwrap();
    let name = ptsname(&here, Vec::new()).unwrap().into_string().unwrap();
    let no_control = i32::try_from(OFlags::NOCTTY.bits()).unwrap();
    let there = std::fs::OpenOptions::new().read(true).write(true).custom_flags(no_control).open(name).unwrap();
    (std::fs::File::from(here), there)
}

#[derive(Debug)]
pub struct Out {
    pub args: Vec<String>,
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Out {
    #[track_caller]
    pub fn expect(&self, code: i32) -> &Self {
        assert_eq!(self.code, code, "oxa {:?}\nstdout: {}\nstderr: {}", self.args, self.stdout, self.stderr);
        self
    }

    #[track_caller]
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.stdout)
            .unwrap_or_else(|e| panic!("stdout of {:?} is not JSON ({e}): {}", self.args, self.stdout))
    }

    #[track_caller]
    pub fn problem(&self) -> Value {
        serde_json::from_str(self.stderr.trim())
            .unwrap_or_else(|e| panic!("stderr of {:?} is not JSON ({e}): {}", self.args, self.stderr))
    }

    pub fn all_output(&self) -> String {
        format!("{}\n{}", self.stdout, self.stderr)
    }
}

/// A minimal MCP client speaking JSON-RPC over the stdio of `oxa mcp`.
pub struct McpClient {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    next_id: u64,
    /// Every line the server wrote on stdout.
    pub transcript: String,
}

impl McpClient {
    pub fn start(sb: &Sandbox) -> Self {
        let mut child = sb
            .command(&sb.work(), &["mcp"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let stdin = child.stdin.take();
        Self { child, stdin, lines, next_id: 1, transcript: String::new() }
    }

    pub fn send(&mut self, message: &Value) {
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{message}").unwrap();
        stdin.flush().unwrap();
    }

    pub fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let line = self.lines.recv_timeout(Duration::from_secs(30)).expect("MCP server answered in time");
            self.transcript.push_str(&line);
            self.transcript.push('\n');
            let message: Value = serde_json::from_str(&line).expect("stdout carries only JSON-RPC");
            if message["id"] == id {
                return message;
            }
        }
    }

    pub fn call(&mut self, tool: &str, arguments: Value) -> Value {
        let response = self.request("tools/call", json!({"name": tool, "arguments": arguments}));
        assert!(response.get("error").is_none(), "{tool}: {response}");
        response["result"].clone()
    }

    /// Sends `initialize` and `notifications/initialized`; returns the server's result.
    pub fn initialize(&mut self, protocol_version: &str) -> Value {
        let init = self.request(
            "initialize",
            json!({"protocolVersion": protocol_version, "capabilities": {},
                   "clientInfo": {"name": "oxa-tests", "version": "1"}}),
        );
        self.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        init["result"].clone()
    }

    /// Closes stdin (the server exits) and returns its exit code and transcript.
    pub fn close(mut self) -> (i32, String) {
        drop(self.stdin.take());
        let status = self.child.wait().unwrap();
        (status.code().unwrap_or(-1), self.transcript)
    }
}

/// The structured content of a tool result (checked against its text mirror).
pub fn structured(result: &Value) -> &Value {
    let content = &result["structuredContent"];
    // The text content mirrors the structured content.
    let text = result["content"][0]["text"].as_str().unwrap();
    assert_eq!(&serde_json::from_str::<Value>(text).unwrap(), content);
    content
}

// ---------------------------------------------------------------- scripted API

pub const PROJECT: &str = "0193b5e0-7c1a-7d2e-9f00-00000000000a";
pub const ENV: &str = "0193b5e0-7c1a-7d2e-9f00-00000000000b";
pub const TOKEN: &str = "oxt_TestTokenValue1234567890";

/// A recorded request: request line, lowercase headers, body.
#[derive(Clone, Debug)]
pub struct Request {
    pub line: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
}

/// A scripted response: status, extra headers, body.
pub type Reply = (u16, Vec<(&'static str, String)>, String);

pub struct Mock {
    pub url: String,
    requests: Arc<Mutex<Vec<Request>>>,
}

impl Mock {
    /// Serves `responses` in order (status, extra headers, body), then 500s.
    pub fn start(responses: Vec<Reply>) -> Self {
        Self::on(TcpListener::bind("127.0.0.1:0").unwrap(), responses)
    }

    /// The same on a listener the caller bound (its address is part of a reply).
    pub fn on(listener: TcpListener, responses: Vec<Reply>) -> Self {
        let url = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&requests);
        thread::spawn(move || {
            let mut responses = responses.into_iter();
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    continue;
                }
                let mut headers = Vec::new();
                loop {
                    let mut h = String::new();
                    reader.read_line(&mut h).unwrap();
                    let h = h.trim_end();
                    if h.is_empty() {
                        break;
                    }
                    if let Some((k, v)) = h.split_once(':') {
                        headers.push((k.trim().to_ascii_lowercase(), v.trim().to_owned()));
                    }
                }
                let len: usize =
                    headers.iter().find(|(k, _)| k == "content-length").map_or(0, |(_, v)| v.parse().unwrap());
                let mut body = vec![0; len];
                reader.read_exact(&mut body).unwrap();
                recorded.lock().unwrap().push(Request {
                    line: line.trim_end().to_owned(),
                    headers,
                    body: String::from_utf8_lossy(&body).into_owned(),
                });
                let (status, extra, body) =
                    responses.next().unwrap_or((500, vec![], r#"{"code":"internal","status":500}"#.to_owned()));
                let mut response =
                    format!("HTTP/1.1 {status} X\r\nconnection: close\r\ncontent-length: {}\r\n", body.len());
                if !body.is_empty() {
                    response.push_str("content-type: application/json\r\n");
                }
                for (k, v) in extra {
                    response.push_str(&format!("{k}: {v}\r\n"));
                }
                response.push_str("\r\n");
                response.push_str(&body);
                let _ = stream.write_all(response.as_bytes());
            }
        });
        Self { url, requests }
    }

    pub fn requests(&self) -> Vec<Request> {
        self.requests.lock().unwrap().clone()
    }

    pub fn sandbox(&self) -> Sandbox {
        Sandbox::new().with("OXA_API_URL", &self.url).with("OXA_TOKEN", TOKEN)
    }
}

/// Reads the request head byte by byte, so nothing after it is consumed.
pub fn read_head(stream: &mut TcpStream) -> Option<(String, Vec<(String, String)>)> {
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

pub fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

pub fn respond(stream: &mut TcpStream, status: u16, body: &Value) {
    let body = if body.is_null() { String::new() } else { body.to_string() };
    let response = format!(
        "HTTP/1.1 {status} X\r\nconnection: close\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
}

/// Answers the upgrade to a WebSocket.
pub fn websocket(mut stream: TcpStream, headers: &[(String, String)], subprotocol: &str) -> WebSocket<TcpStream> {
    let key = header(headers, "sec-websocket-key").unwrap();
    let response = format!(
        "HTTP/1.1 101 Switching Protocols\r\nupgrade: websocket\r\nconnection: Upgrade\r\n\
         sec-websocket-accept: {}\r\nsec-websocket-protocol: {subprotocol}\r\n\r\n",
        derive_accept_key(key.as_bytes())
    );
    stream.write_all(response.as_bytes()).unwrap();
    WebSocket::from_raw_socket(stream, Role::Server, None)
}

pub fn ok(body: Value) -> Reply {
    (200, vec![], body.to_string())
}

pub fn problem(status: u16, code: &str) -> Reply {
    (
        status,
        vec![],
        json!({"type": "about:blank", "title": "x", "status": status, "code": code, "request_id": "r1"}).to_string(),
    )
}

pub fn environments() -> Value {
    json!({"data": [{"id": ENV, "project_id": PROJECT, "name": "production", "kind": "production",
                     "variables_count": 0, "created_at": "2026-12-11T09:00:00Z"}]})
}

pub fn workspaces() -> Value {
    json!({"data": [{"id": "0193b5e0-7c1a-7d2e-9f00-00000000000c", "name": "Acme", "slug": "acme",
                     "role": "developer", "created_at": "2026-12-11T09:00:00Z"}]})
}

pub fn token_info(project_id: Option<&str>) -> Value {
    json!({"token": {"id": "0193b5e0-7c1a-7d2e-9f00-00000000000e", "name": "ci-deploy", "prefix": "oxt_Test",
                     "scopes": ["projects:read", "variables:write"], "project_id": project_id,
                     "expires_at": "2027-01-31T00:00:00Z", "last_used_at": "2026-12-11T09:30:00Z",
                     "created_by": {"type": "account", "id": "0193b5e0-7c1a-7d2e-9f00-00000000000f", "name": "Ana"},
                     "created_at": "2026-12-01T09:00:00Z"},
           "workspace": workspaces()["data"][0].clone()})
}

pub fn approval() -> Value {
    json!({"id": "0193b5e0-7c1a-7d2e-9f00-00000000000d", "workspace_id": "w", "status": "pending",
           "action": "variable.set",
           "resource": {"project_id": PROJECT, "project_name": "shop", "environment_id": ENV,
                        "environment_name": "production", "environment_kind": "production",
                        "key": "API_KEY", "replaces_existing": false},
           "requested_by": {"type": "token", "id": null, "name": "agent"},
           "requested_at": "2026-12-11T09:00:00Z", "expires_at": "2026-12-18T09:00:00Z",
           "decided_by": null, "decided_at": null, "note": null})
}
