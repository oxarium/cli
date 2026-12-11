//! Integration tests of the binary that need no backend: a scripted HTTP
//! server checks headers, retries, redirects, exit codes and output channels.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;

use common::{McpClient, Sandbox, structured};
use serde_json::{Value, json};

const PROJECT: &str = "0193b5e0-7c1a-7d2e-9f00-00000000000a";
const ENV: &str = "0193b5e0-7c1a-7d2e-9f00-00000000000b";
const TOKEN: &str = "plt_TestTokenValue1234567890";

/// A recorded request: request line, lowercase headers, body.
#[derive(Clone, Debug)]
struct Request {
    line: String,
    headers: Vec<(String, String)>,
    body: String,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
}

/// A scripted response: status, extra headers, body.
type Reply = (u16, Vec<(&'static str, String)>, String);

struct Mock {
    url: String,
    requests: Arc<Mutex<Vec<Request>>>,
}

impl Mock {
    /// Serves `responses` in order (status, extra headers, body), then 500s.
    fn start(responses: Vec<Reply>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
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

    fn requests(&self) -> Vec<Request> {
        self.requests.lock().unwrap().clone()
    }

    fn sandbox(&self) -> Sandbox {
        Sandbox::new().with("PAAS_API_URL", &self.url).with("PAAS_TOKEN", TOKEN)
    }
}

fn ok(body: Value) -> Reply {
    (200, vec![], body.to_string())
}

fn problem(status: u16, code: &str) -> Reply {
    (
        status,
        vec![],
        json!({"type": "about:blank", "title": "x", "status": status, "code": code, "request_id": "r1"}).to_string(),
    )
}

fn environments() -> Value {
    json!({"data": [{"id": ENV, "project_id": PROJECT, "name": "production", "kind": "production",
                     "variables_count": 0, "created_at": "2026-12-11T09:00:00Z"}]})
}

fn workspaces() -> Value {
    json!({"data": [{"id": "0193b5e0-7c1a-7d2e-9f00-00000000000c", "name": "Acme", "slug": "acme",
                     "role": "developer", "created_at": "2026-12-11T09:00:00Z"}]})
}

fn token_info(project_id: Option<&str>) -> Value {
    json!({"token": {"id": "0193b5e0-7c1a-7d2e-9f00-00000000000e", "name": "ci-deploy", "prefix": "plt_Test",
                     "scopes": ["projects:read", "variables:write"], "project_id": project_id,
                     "expires_at": "2027-01-31T00:00:00Z", "last_used_at": "2026-12-11T09:30:00Z",
                     "created_by": {"type": "account", "id": "0193b5e0-7c1a-7d2e-9f00-00000000000f", "name": "Ana"},
                     "created_at": "2026-12-01T09:00:00Z"},
           "workspace": workspaces()["data"][0].clone()})
}

fn approval() -> Value {
    json!({"id": "0193b5e0-7c1a-7d2e-9f00-00000000000d", "workspace_id": "w", "status": "pending",
           "action": "variable.set",
           "resource": {"project_id": PROJECT, "project_name": "shop", "environment_id": ENV,
                        "environment_name": "production", "key": "API_KEY", "replaces_existing": false},
           "requested_by": {"type": "token", "id": null, "name": "agent"},
           "requested_at": "2026-12-11T09:00:00Z", "expires_at": "2026-12-18T09:00:00Z",
           "decided_by": null, "decided_at": null, "note": null})
}

#[test]
fn sends_auth_user_agent_and_reason_headers() {
    let project = json!({"id": PROJECT, "workspace_id": "w", "name": "shop", "slug": "shop",
                         "created_at": "2026-12-11T09:00:00Z", "updated_at": "2026-12-11T09:00:00Z"});
    let mock = Mock::start(vec![ok(workspaces()), (201, vec![], project.to_string())]);
    let out = mock.sandbox().run(&["--json", "projects", "create", "shop", "--reason", "  ünï\tcode change\n "], "");
    out.expect(0);
    assert_eq!(out.json()["slug"], "shop");
    let reqs = mock.requests();
    assert_eq!(reqs.len(), 2);
    let create = &reqs[1];
    assert!(create.line.starts_with("POST /v1/workspaces/0193b5e0-7c1a-7d2e-9f00-00000000000c/projects "));
    assert_eq!(create.header("authorization"), Some(format!("Bearer {TOKEN}").as_str()));
    assert_eq!(create.header("user-agent"), Some(format!("paas-cli/{}", env!("CARGO_PKG_VERSION")).as_str()));
    assert_eq!(create.header("content-type"), Some("application/json"));
    assert_eq!(create.header("x-change-reason"), Some("ünïcode change"));
    assert_eq!(serde_json::from_str::<Value>(&create.body).unwrap(), json!({"name": "shop"}));
    assert!(reqs[0].header("x-change-reason").is_none(), "reads carry no reason");
}

#[test]
fn get_is_retried_on_503_and_429() {
    let mock = Mock::start(vec![
        (503, vec![], String::new()),
        (429, vec![("retry-after", "1".to_owned())], problem(429, "rate_limited").2),
        ok(workspaces()),
    ]);
    let out = mock.sandbox().run(&["--json", "workspaces", "list"], "");
    out.expect(0);
    assert_eq!(out.json()["data"][0]["slug"], "acme");
    assert_eq!(mock.requests().len(), 3);
}

#[test]
fn rate_limit_gives_up_with_exit_6() {
    let limited = || (429, vec![("retry-after", "0".to_owned())], problem(429, "rate_limited").2);
    let mock = Mock::start(vec![limited(), limited(), limited(), limited(), limited()]);
    let out = mock.sandbox().run(&["--json", "workspaces", "list"], "");
    out.expect(6);
    assert_eq!(out.problem()["code"], "rate_limited");
    assert!(out.stdout.is_empty());
    assert_eq!(mock.requests().len(), 4, "1 try + 3 retries");
}

#[test]
fn long_retry_after_is_not_waited_for() {
    let mock = Mock::start(vec![(429, vec![("retry-after", "3600".to_owned())], problem(429, "rate_limited").2)]);
    let out = mock.sandbox().run(&["workspaces", "list"], "");
    out.expect(6);
    assert!(out.stderr.contains("retry after 3600s"), "{}", out.stderr);
    assert_eq!(mock.requests().len(), 1);
}

#[test]
fn writes_are_never_retried() {
    let mock = Mock::start(vec![ok(environments()), (503, vec![], String::new())]);
    let out = mock.sandbox().run(&["vars", "set", "API_KEY", "--project", PROJECT, "--env", "production"], "value\n");
    out.expect(1);
    let reqs = mock.requests();
    assert_eq!(reqs.len(), 2);
    assert!(reqs[1].line.starts_with(&format!("PUT /v1/environments/{ENV}/variables/API_KEY ")));
}

#[test]
fn held_for_approval_exits_10() {
    let held = || (202, vec![], approval().to_string());
    let mock = Mock::start(vec![ok(environments()), held(), ok(environments()), held()]);
    let sandbox = mock.sandbox();
    let args = ["vars", "set", "API_KEY", "--project", PROJECT, "--env", "production"];
    let out = sandbox.run(&args, "super-secret-value\n");
    out.expect(10);
    assert!(out.stdout.contains("waiting for approval"), "{}", out.stdout);
    assert!(out.stdout.contains("0193b5e0-7c1a-7d2e-9f00-00000000000d"));
    let reqs = mock.requests();
    assert_eq!(serde_json::from_str::<Value>(&reqs[1].body).unwrap(), json!({"value": "super-secret-value"}));

    let mut json_args = vec!["--json"];
    json_args.extend(args);
    let out = sandbox.run(&json_args, "super-secret-value");
    out.expect(10);
    assert_eq!(out.json()["status"], "pending");
    assert!(!out.all_output().contains("super-secret-value"));
}

#[test]
fn value_is_never_printed() {
    let var = json!({"key": "API_KEY", "updated_at": "2026-12-11T09:00:00Z",
                     "updated_by": {"type": "token", "id": null, "name": "agent"}});
    let mock = Mock::start(vec![ok(environments()), ok(var.clone()), ok(environments()), ok(var)]);
    let sandbox = mock.sandbox();
    let out = sandbox.run(&["vars", "set", "API_KEY", "--project", PROJECT, "--env", "production"], "hunter2-value");
    out.expect(0);
    assert!(out.stdout.contains("Set API_KEY"));
    assert!(!out.all_output().contains("hunter2"));
    let out = sandbox
        .run(&["vars", "set", "API_KEY", "--project", PROJECT, "--env", "production", "--value", "hunter2-flag"], "");
    out.expect(0);
    assert!(out.stderr.contains("shell history"), "{}", out.stderr);
    assert!(!out.all_output().contains("hunter2"));
}

#[test]
fn api_errors_map_to_exit_codes_and_problem_json() {
    for (status, code, exit) in [
        (401, "unauthenticated", 3),
        (403, "forbidden", 3),
        (404, "not_found", 4),
        (409, "name_taken", 5),
        (422, "validation_failed", 5),
        (500, "internal", 1),
    ] {
        let mock = Mock::start(vec![problem(status, code)]);
        let out = mock.sandbox().run(&["--json", "projects", "get", PROJECT], "");
        out.expect(exit);
        assert!(out.stdout.is_empty());
        let p = out.problem();
        assert_eq!(p["code"], code);
        assert_eq!(p["request_id"], "r1");
        // Human mode: one line on stderr, never the token.
        let mock = Mock::start(vec![problem(status, code)]);
        let out = mock.sandbox().run(&["projects", "get", PROJECT], "");
        out.expect(exit);
        assert!(out.stderr.starts_with("error: "), "{}", out.stderr);
        assert!(!out.all_output().contains(TOKEN));
    }
}

#[test]
fn redirects_are_not_followed() {
    let mock = Mock::start(vec![(302, vec![("location", "http://127.0.0.1:9/steal".to_owned())], String::new())]);
    let out = mock.sandbox().run(&["workspaces", "list"], "");
    out.expect(1);
    assert!(out.stderr.contains("redirect"), "{}", out.stderr);
    assert_eq!(mock.requests().len(), 1);
}

#[test]
fn server_text_is_sanitized_in_human_output() {
    let evil = json!({"data": [{"id": "0193b5e0-7c1a-7d2e-9f00-00000000000c", "name": "Acme\u{1b}]0;pwned\u{7}\u{1b}[2J",
                                "slug": "acme", "role": "admin", "created_at": "2026-12-11T09:00:00Z"}]});
    let mock = Mock::start(vec![ok(evil.clone()), ok(evil)]);
    let sandbox = mock.sandbox();
    let out = sandbox.run(&["workspaces", "list"], "");
    out.expect(0);
    assert!(!out.stdout.contains('\u{1b}'), "{:?}", out.stdout);
    assert!(out.stdout.contains("Acme\\u{1b}]0;pwned"));
    // JSON output is escaped by the serializer.
    let out = sandbox.run(&["--json", "workspaces", "list"], "");
    assert!(!out.stdout.contains('\u{1b}'));
    assert_eq!(out.json()["data"][0]["name"], "Acme\u{1b}]0;pwned\u{7}\u{1b}[2J");
}

#[test]
fn usage_errors_exit_2() {
    let sandbox = Sandbox::new();
    sandbox.run(&[], "").expect(2);
    let out = sandbox.run(&["--json", "vars", "set"], "");
    out.expect(2);
    assert_eq!(out.problem()["code"], "usage");
    sandbox.run(&["--version"], "").expect(0);
    sandbox.run(&["vars", "--help"], "").expect(0);
    // A bad key is rejected before any request or login is needed.
    let out = sandbox.run(&["--json", "vars", "set", "lower-case"], "v");
    out.expect(5);
    assert_eq!(out.problem()["code"], "validation_failed");
    // Destructive commands need --yes without a terminal (checked after resolution).
    let mock = Mock::start(vec![ok(environments())]);
    let out = mock.sandbox().run(&["vars", "unset", "API_KEY", "--project", PROJECT, "--env", "production"], "");
    out.expect(2);
    assert!(out.stderr.contains("--yes"));
}

#[test]
fn not_logged_in_exits_3() {
    let out = Sandbox::new().run(&["--json", "whoami"], "");
    out.expect(3);
    let p = out.problem();
    assert_eq!(p["code"], "not_logged_in");
    assert!(p["hint"].as_str().unwrap().contains("login"));
}

#[test]
fn plain_http_to_remote_host_is_refused() {
    let sandbox = Sandbox::new().with("PAAS_API_URL", "http://api.example.com").with("PAAS_TOKEN", TOKEN);
    let out = sandbox.run(&["whoami"], "");
    out.expect(1);
    assert!(out.stderr.contains("plain http"), "{}", out.stderr);
}

#[cfg(unix)]
#[test]
fn insecure_credentials_file_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let mock = Mock::start(vec![ok(token_info(None))]);
    let sandbox = Sandbox::new();
    let path = sandbox.credentials_path();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, format!("api_url = \"{}\"\ntoken = \"{TOKEN}\"\n", mock.url)).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    let out = sandbox.run(&["whoami"], "");
    out.expect(1);
    assert!(out.stderr.contains("chmod 600"), "{}", out.stderr);
    assert!(!out.all_output().contains(TOKEN));
    assert!(mock.requests().is_empty(), "nothing is sent with an insecure file");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let out = sandbox.run(&["whoami"], "");
    out.expect(0);
    assert!(out.stdout.contains("credentials.toml"));
    assert!(!out.all_output().contains(TOKEN), "only the prefix is shown");
}

#[test]
fn whoami_shows_token_details() {
    let project = json!({"id": PROJECT, "workspace_id": "w", "name": "shop", "slug": "shop",
                         "created_at": "2026-12-11T09:00:00Z", "updated_at": "2026-12-11T09:00:00Z"});
    let mock = Mock::start(vec![ok(token_info(Some(PROJECT))), ok(project)]);
    let out = mock.sandbox().run(&["whoami"], "");
    out.expect(0);
    for expected in [
        "ci-deploy (plt_Test…), from PAAS_TOKEN",
        "projects:read, variables:write",
        &format!("shop only (pinned, id {PROJECT})"),
        "2027-01-31 00:00:00",
        "2026-12-11 09:30:00",
        "Acme (acme), role developer",
    ] {
        assert!(out.stdout.contains(expected), "missing {expected:?} in\n{}", out.stdout);
    }
    let reqs = mock.requests();
    assert!(reqs[0].line.starts_with("GET /v1/auth/token "));
    assert!(reqs[1].line.starts_with(&format!("GET /v1/projects/{PROJECT} ")));
    assert_eq!(reqs.len(), 2);

    let mock = Mock::start(vec![ok(token_info(None))]);
    let out = mock.sandbox().run(&["--json", "whoami"], "");
    out.expect(0);
    let who = out.json();
    assert_eq!(who["token"]["name"], "ci-deploy");
    assert_eq!(who["token"]["scopes"], json!(["projects:read", "variables:write"]));
    assert_eq!(who["workspace"]["slug"], "acme");
    assert_eq!(who["token_source"], "env");
    assert!(who["link"].is_null());
    assert!(!out.all_output().contains(TOKEN));
    assert_eq!(mock.requests().len(), 1, "no fallback and no project lookup");
}

#[test]
fn whoami_falls_back_on_older_api() {
    let mock = Mock::start(vec![problem(404, "not_found"), ok(workspaces())]);
    let out = mock.sandbox().run(&["--json", "whoami"], "");
    out.expect(0);
    let who = out.json();
    assert!(who["token"].is_null());
    assert_eq!(who["workspace"]["slug"], "acme");
    let reqs = mock.requests();
    assert!(reqs[0].line.starts_with("GET /v1/auth/token "));
    assert!(reqs[1].line.starts_with("GET /v1/workspaces "));

    let mock = Mock::start(vec![problem(404, "not_found"), ok(workspaces())]);
    let out = mock.sandbox().run(&["whoami"], "");
    out.expect(0);
    assert!(out.stdout.contains("plt_Test…"), "{}", out.stdout);
    assert!(out.stderr.contains("does not report token details"), "{}", out.stderr);

    // Only a 404 falls back: an invalid token is an error.
    let mock = Mock::start(vec![problem(401, "unauthenticated")]);
    let out = mock.sandbox().run(&["--json", "whoami"], "");
    out.expect(3);
    assert_eq!(out.problem()["code"], "unauthenticated");
    assert_eq!(mock.requests().len(), 1);
}

#[test]
fn mcp_whoami_returns_token_details() {
    let mock = Mock::start(vec![ok(token_info(Some(PROJECT))), problem(404, "not_found"), ok(workspaces())]);
    let mut mcp = McpClient::start(&mock.sandbox());
    mcp.initialize("2025-06-18");
    let result = mcp.call("whoami", json!({}));
    let who = structured(&result);
    assert_eq!(who["token"]["name"], "ci-deploy");
    assert_eq!(who["token"]["project_id"], PROJECT);
    assert_eq!(who["token"]["expires_at"], "2027-01-31T00:00:00Z");
    assert_eq!(who["workspace"]["role"], "developer");
    assert_eq!(who["api_url"], mock.url.as_str());
    // An older API: same document, token null.
    let result = mcp.call("whoami", json!({}));
    let who = structured(&result);
    assert!(who["token"].is_null());
    assert_eq!(who["workspace"]["slug"], "acme");
    let (code, transcript) = mcp.close();
    assert_eq!(code, 0);
    assert!(!transcript.contains(TOKEN));
    assert!(mock.requests().iter().all(|r| r.header("authorization") == Some(format!("Bearer {TOKEN}").as_str())));
}

#[test]
fn mcp_print_config_has_no_secrets() {
    let sandbox = Sandbox::new().with("PAAS_TOKEN", TOKEN);
    for client in ["claude-code", "cursor"] {
        let out = sandbox.run(&["--json", "mcp", "--print-config", "--client", client], "");
        out.expect(0);
        let config = out.json();
        let server = &config["mcpServers"]["paas"];
        assert_eq!(server["args"], json!(["mcp"]));
        assert!(server["command"].as_str().unwrap().ends_with("paas"));
        assert!(server["env"]["PAAS_TOKEN"].as_str().unwrap().starts_with("${"));
        assert!(!out.all_output().contains(TOKEN));
    }
}
