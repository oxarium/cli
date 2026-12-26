//! End-to-end tests against a real backend. Run with `scripts/e2e.sh`, which
//! starts an isolated stack (127.0.0.1:8482) and sets OXA_E2E_*; without
//! those variables every test here is skipped.
//!
//! A human account (cookie session) is bootstrapped over HTTP: first-run
//! setup, API token creation, and approving/rejecting held changes. The CLI
//! and the MCP server only ever use API tokens.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::{Mutex, OnceLock};

use common::{McpClient, Out, Sandbox, structured};
use serde_json::{Value, json};
use ureq::http;

const EMAIL: &str = "owner@e2e.example.com";
const PASSWORD: &str = "correct horse battery staple";
const ALL_SCOPES: [&str; 6] =
    ["projects:read", "projects:write", "variables:read", "variables:write", "approvals:read", "audit:read"];

// ---------------------------------------------------------------- human side (cookie session)

struct Human {
    api: String,
    origin: String,
    cookie: String,
    workspace_id: String,
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder().http_status_as_error(false).max_redirects(0).build().into()
}

fn http(
    method: &str,
    url: &str,
    cookie: Option<&str>,
    origin: &str,
    body: Option<&Value>,
) -> (u16, Option<String>, Value) {
    let mut builder = http::Request::builder().method(method).uri(url).header("accept", "application/json");
    if let Some(cookie) = cookie {
        builder = builder.header("cookie", cookie);
    }
    if method != "GET" {
        builder = builder.header("origin", origin);
    }
    let response = match body {
        Some(body) => {
            agent().run(builder.header("content-type", "application/json").body(body.to_string()).unwrap()).unwrap()
        }
        None => agent().run(builder.body(()).unwrap()).unwrap(),
    };
    let status = response.status().as_u16();
    let set_cookie = response
        .headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find_map(|v| v.split(';').next().filter(|c| c.contains("sid=")).map(str::to_owned));
    let text = response.into_body().read_to_string().unwrap_or_default();
    (status, set_cookie, serde_json::from_str(&text).unwrap_or(Value::Null))
}

impl Human {
    fn sign_in(api: &str, origin: &str, setup_token: &str) -> Self {
        let setup = json!({"setup_token": setup_token, "email": EMAIL, "name": "Owner",
                           "password": PASSWORD, "workspace_name": "E2E Workspace"});
        let (status, cookie, body) = http("POST", &format!("{api}/v1/auth/setup"), None, origin, Some(&setup));
        let (cookie, workspace_id) = if status == 201 {
            (cookie.expect("setup sets a cookie"), body["workspace"]["id"].as_str().unwrap().to_owned())
        } else {
            // A stack kept from an earlier run (KEEP_STACK=1): sign in instead.
            assert_eq!(status, 409, "setup failed: {body}");
            let login = json!({"email": EMAIL, "password": PASSWORD});
            let (status, cookie, body) = http("POST", &format!("{api}/v1/auth/login"), None, origin, Some(&login));
            assert_eq!(status, 200, "login failed: {body}");
            let cookie = cookie.expect("login sets a cookie");
            let (_, _, me) = http("GET", &format!("{api}/v1/me"), Some(&cookie), origin, None);
            (cookie, me["workspaces"][0]["id"].as_str().unwrap().to_owned())
        };
        Self { api: api.to_owned(), origin: origin.to_owned(), cookie, workspace_id }
    }

    fn post(&self, path: &str, body: &Value) -> (u16, Value) {
        let (status, _, body) =
            http("POST", &format!("{}{path}", self.api), Some(&self.cookie), &self.origin, Some(body));
        (status, body)
    }

    fn create_token(&self, name: &str, scopes: &[&str]) -> String {
        self.try_create_token(name, scopes, None).unwrap_or_else(|body| panic!("token creation failed: {body}"))
    }

    /// Creates a token; `Err(body)` when the API refuses (e.g. a scope it does not know yet).
    fn try_create_token(&self, name: &str, scopes: &[&str], project_id: Option<&str>) -> Result<String, Value> {
        let mut request = json!({"name": name, "scopes": scopes});
        if let Some(project_id) = project_id {
            request["project_id"] = json!(project_id);
        }
        let (status, body) = self.post(&format!("/v1/workspaces/{}/tokens", self.workspace_id), &request);
        if status == 201 { Ok(body["token"].as_str().unwrap().to_owned()) } else { Err(body) }
    }

    fn approve(&self, approval_id: &str) {
        let (status, body) = self.post(&format!("/v1/approvals/{approval_id}/approve"), &json!({}));
        assert_eq!(status, 200, "approve failed: {body}");
        assert_eq!(body["status"], "approved");
    }

    fn reject(&self, approval_id: &str) {
        let (status, body) = self.post(&format!("/v1/approvals/{approval_id}/reject"), &json!({"note": "not now"}));
        assert_eq!(status, 200, "reject failed: {body}");
        assert_eq!(body["status"], "rejected");
    }
}

struct Boot {
    api: String,
    human: Human,
    token: String,
    read_only_token: String,
}

static BOOT: OnceLock<Option<Boot>> = OnceLock::new();
/// Every output of every command, checked for leaked secrets at the end of each test.
static TRANSCRIPT: Mutex<String> = Mutex::new(String::new());

fn boot() -> Option<&'static Boot> {
    BOOT.get_or_init(|| {
        let api = std::env::var("OXA_E2E_API_URL").ok()?;
        let setup_token = std::env::var("OXA_E2E_SETUP_TOKEN").ok()?;
        let origin = std::env::var("OXA_E2E_ORIGIN").unwrap_or_else(|_| "http://127.0.0.1:5182".into());
        let human = Human::sign_in(&api, &origin, &setup_token);
        let token = human.create_token("e2e-agent", &ALL_SCOPES);
        let read_only_token = human.create_token("e2e-read-only", &["projects:read"]);
        Some(Boot { api, human, token, read_only_token })
    })
    .as_ref()
    .or_else(|| {
        eprintln!("skipped: run scripts/e2e.sh (OXA_E2E_API_URL is not set)");
        None
    })
}

fn unique(prefix: &str) -> String {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().subsec_nanos();
    format!("{prefix}-{nanos:x}")
}

fn sandbox(boot: &Boot, token: &str) -> Sandbox {
    Sandbox::new().with("OXA_API_URL", &boot.api).with("OXA_TOKEN", token)
}

/// Runs the CLI, records its output for the leak check.
fn oxa(sb: &Sandbox, args: &[&str], stdin: &str) -> Out {
    let out = sb.run(args, stdin);
    TRANSCRIPT.lock().unwrap().push_str(&out.all_output());
    out
}

fn assert_no_leaks(boot: &Boot, secrets: &[&str]) {
    let transcript = TRANSCRIPT.lock().unwrap();
    for secret in secrets.iter().chain([&boot.token.as_str(), &boot.read_only_token.as_str()]) {
        assert!(!transcript.contains(secret), "a secret value appeared in CLI or MCP output");
    }
}

// ---------------------------------------------------------------- CLI

#[test]
fn cli_projects_environments_variables() {
    let Some(boot) = boot() else { return };
    let sb = sandbox(boot, &boot.token);
    let name = unique("cli-flow");
    let secret = "s3cr3t-preview-value";

    let who = oxa(&sb, &["--json", "whoami"], "");
    who.expect(0);
    let who = who.json();
    assert_eq!(who["workspace"]["id"], boot.human.workspace_id.as_str());
    assert_eq!(who["token_source"], "env");
    assert!(who["token_prefix"].as_str().unwrap().starts_with("oxt_"));

    let created = oxa(&sb, &["--json", "projects", "create", &name, "--reason", "e2e: create"], "");
    created.expect(0);
    let project_id = created.json()["id"].as_str().unwrap().to_owned();

    // Link, then work without --project.
    let linked = oxa(&sb, &["link", &name], "");
    linked.expect(0);
    assert!(sb.work().join(".oxa/project.json").is_file());
    assert!(sb.work().join(".oxa/.gitignore").is_file());
    let link: Value =
        serde_json::from_str(&std::fs::read_to_string(sb.work().join(".oxa/project.json")).unwrap()).unwrap();
    assert_eq!(link["project_id"], project_id.as_str());
    let sub = sb.work().join("src/deep");
    std::fs::create_dir_all(&sub).unwrap();
    let envs = sb.run_in(&sub, &["--json", "envs", "list"], "");
    envs.expect(0);
    assert_eq!(envs.json()["data"][0]["kind"], "production", "link is found from a subdirectory");

    oxa(&sb, &["envs", "create", "preview-1", "--reason", "e2e"], "").expect(0);
    let envs = oxa(&sb, &["--json", "envs", "list"], "");
    let names: Vec<String> =
        envs.json()["data"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap().to_owned()).collect();
    assert_eq!(names, ["production", "preview-1"]);
    let table = oxa(&sb, &["envs", "list"], "");
    table.expect(0);
    assert!(table.stdout.starts_with("NAME"), "{}", table.stdout);

    // Set from stdin, import a .env, list keys only.
    let set = oxa(&sb, &["vars", "set", "API_KEY", "--env", "preview-1"], &format!("{secret}\n"));
    set.expect(0);
    assert!(set.stdout.contains("Set API_KEY"));
    std::fs::write(
        sb.work().join(".env"),
        "# comment\nDATABASE_URL=\"postgres://u:pw-in-dotenv@db/x\"\nexport MULTI='line1\nline2'\nEMPTY=\n",
    )
    .unwrap();
    let import = oxa(&sb, &["--json", "vars", "import", ".env", "--env", "preview-1"], "");
    import.expect(0);
    assert_eq!(import.json()["data"].as_array().unwrap().len(), 3);
    let vars = oxa(&sb, &["--json", "vars", "list", "--env", "preview-1"], "");
    vars.expect(0);
    let vars = vars.json();
    let keys: Vec<&str> = vars["data"].as_array().unwrap().iter().map(|v| v["key"].as_str().unwrap()).collect();
    assert_eq!(keys, ["API_KEY", "DATABASE_URL", "EMPTY", "MULTI"]);

    // Unset needs --yes without a terminal.
    oxa(&sb, &["vars", "unset", "EMPTY", "--env", "preview-1"], "").expect(2);
    oxa(&sb, &["vars", "unset", "EMPTY", "--env", "preview-1", "--yes"], "").expect(0);

    oxa(&sb, &["projects", "rename", &format!("{name}-renamed")], "").expect(0);
    let got = oxa(&sb, &["--json", "projects", "get"], "");
    got.expect(0);
    assert_eq!(got.json()["name"], format!("{name}-renamed"));

    oxa(&sb, &["envs", "delete", "preview-1", "--yes"], "").expect(0);
    let prod = oxa(&sb, &["--json", "envs", "delete", "production", "--yes"], "");
    prod.expect(5); // 409 production_protected
    assert_eq!(prod.problem()["code"], "production_protected");

    oxa(&sb, &["unlink"], "").expect(0);
    assert!(!sb.work().join(".oxa").exists());
    assert_no_leaks(boot, &[secret, "pw-in-dotenv", "line1\nline2"]);
}

#[test]
fn cli_production_changes_wait_for_approval() {
    let Some(boot) = boot() else { return };
    let sb = sandbox(boot, &boot.token);
    let name = unique("cli-approval");
    let secret = "prod-db-secret-value";
    oxa(&sb, &["projects", "create", &name], "").expect(0);

    let held = oxa(
        &sb,
        &["--json", "vars", "set", "DB_PASSWORD", "--project", &name, "--env", "production", "--reason", "rotate db"],
        secret,
    );
    held.expect(10);
    let approval = held.json();
    assert_eq!(approval["status"], "pending");
    assert_eq!(approval["action"], "variable.set");
    let approval_id = approval["id"].as_str().unwrap().to_owned();

    // Not applied yet.
    let vars = oxa(&sb, &["--json", "vars", "list", "--project", &name, "--env", "production"], "");
    assert_eq!(vars.json()["data"].as_array().unwrap().len(), 0);

    let pending = oxa(&sb, &["--json", "approvals", "list", "--status", "pending", "--all"], "");
    pending.expect(0);
    assert!(pending.json()["data"].as_array().unwrap().iter().any(|a| a["id"] == approval_id.as_str()));
    let shown = oxa(&sb, &["approvals", "get", &approval_id], "");
    shown.expect(0);
    assert!(shown.stdout.contains("DB_PASSWORD") && shown.stdout.contains("pending"));

    boot.human.approve(&approval_id);
    let vars = oxa(&sb, &["--json", "vars", "list", "--project", &name, "--env", "production"], "");
    assert_eq!(vars.json()["data"][0]["key"], "DB_PASSWORD");

    // A delete is held too; human output explains it.
    let held = oxa(&sb, &["vars", "unset", "DB_PASSWORD", "--project", &name, "--env", "production", "--yes"], "");
    held.expect(10);
    assert!(held.stdout.contains("waiting for approval"), "{}", held.stdout);
    let approval_id = held.stdout.lines().find_map(|l| l.strip_prefix("approval id")).unwrap().trim().to_owned();
    boot.human.reject(&approval_id);
    let after = oxa(&sb, &["--json", "approvals", "get", &approval_id], "");
    assert_eq!(after.json()["status"], "rejected");
    let vars = oxa(&sb, &["--json", "vars", "list", "--project", &name, "--env", "production"], "");
    assert_eq!(vars.json()["data"].as_array().unwrap().len(), 1, "rejected delete changed nothing");

    // The reason is stored when the backend supports X-Change-Reason (contract, iteration 2).
    let audit = oxa(&sb, &["--json", "audit", "list", "--project", &name, "--all"], "");
    audit.expect(0);
    let events = audit.json()["data"].as_array().unwrap().clone();
    assert!(events.iter().any(|e| e["action"] == "approval.requested"), "{events:?}");
    let reasons: Vec<&Value> = events.iter().filter_map(|e| e["metadata"].get("reason")).collect();
    if reasons.is_empty() {
        eprintln!("note: the backend does not store X-Change-Reason yet");
    } else {
        assert!(reasons.iter().any(|r| *r == "rotate db"), "{reasons:?}");
    }
    assert_no_leaks(boot, &[secret]);
}

#[test]
fn cli_errors_and_permissions() {
    let Some(boot) = boot() else { return };
    let sb = sandbox(boot, &boot.token);
    let name = unique("cli-errors");
    oxa(&sb, &["projects", "create", &name], "").expect(0);

    let missing = oxa(&sb, &["--json", "projects", "get", "--project", "does-not-exist"], "");
    missing.expect(4);
    assert_eq!(missing.problem()["code"], "not_found");
    oxa(&sb, &["--json", "projects", "get", "--project", "0193b5e0-7c1a-7d2e-9f00-0123456789ab"], "").expect(4);

    oxa(&sb, &["envs", "create", "dup", "--project", &name], "").expect(0);
    let dup = oxa(&sb, &["--json", "envs", "create", "dup", "--project", &name], "");
    dup.expect(5);
    assert!(dup.stdout.is_empty());
    let invalid = oxa(&sb, &["--json", "envs", "create", "Not Valid", "--project", &name], "");
    invalid.expect(5);
    assert_eq!(invalid.problem()["code"], "validation_failed");

    // Human-only actions are forbidden to tokens.
    oxa(&sb, &["members", "list"], "").expect(3);
    let delete = oxa(&sb, &["--json", "projects", "delete", &name, "--confirm", &name], "");
    delete.expect(3);
    assert_eq!(delete.problem()["code"], "forbidden");
    oxa(&sb, &["projects", "delete", &name], "").expect(2);

    // Scopes: a read-only token can list but not write.
    let ro = sandbox(boot, &boot.read_only_token);
    oxa(&ro, &["projects", "list"], "").expect(0);
    let denied = oxa(&ro, &["--json", "projects", "create", &unique("ro")], "");
    denied.expect(3);
    assert_eq!(denied.problem()["code"], "forbidden");
    oxa(&ro, &["vars", "list", "--project", &name, "--env", "production"], "").expect(3);

    // A wrong token.
    let bad = sandbox(boot, "oxt_00000000000000000000000000000000000000000000");
    let out = oxa(&bad, &["--json", "whoami"], "");
    out.expect(3);
    assert_eq!(out.problem()["code"], "unauthenticated");
    assert_no_leaks(boot, &[]);
}

#[test]
fn cli_token_details_and_members() {
    let Some(boot) = boot() else { return };
    let sb = sandbox(boot, &boot.token);
    let mut secrets = Vec::new();

    let who = oxa(&sb, &["--json", "whoami"], "");
    who.expect(0);
    let who = who.json();
    assert_eq!(who["workspace"]["id"], boot.human.workspace_id.as_str());
    if who["token"].is_null() {
        // Older API without GET /v1/auth/token: whoami falls back to the workspace list.
        eprintln!("note: GET /v1/auth/token is not available; token details not checked");
        let human = oxa(&sb, &["whoami"], "");
        human.expect(0);
        assert!(human.stderr.contains("does not report token details"), "{}", human.stderr);
    } else {
        let token = &who["token"];
        assert_eq!(token["name"], "e2e-agent");
        let mut scopes: Vec<&str> = token["scopes"].as_array().unwrap().iter().map(|s| s.as_str().unwrap()).collect();
        scopes.sort_unstable();
        let mut expected = ALL_SCOPES.to_vec();
        expected.sort_unstable();
        assert_eq!(scopes, expected);
        assert!(token["project_id"].is_null());
        assert!(boot.token.starts_with(token["prefix"].as_str().unwrap()));
        let human = oxa(&sb, &["whoami"], "");
        human.expect(0);
        assert!(human.stdout.contains("e2e-agent") && human.stdout.contains("all projects"), "{}", human.stdout);

        // A project-pinned token shows its pin.
        let name = unique("pinned");
        let created = oxa(&sb, &["--json", "projects", "create", &name], "");
        created.expect(0);
        let project_id = created.json()["id"].as_str().unwrap().to_owned();
        let pinned = boot.human.try_create_token(&unique("e2e-pinned"), &["projects:read"], Some(&project_id)).unwrap();
        let out = oxa(&sandbox(boot, &pinned), &["whoami"], "");
        out.expect(0);
        assert!(out.stdout.contains(&format!("{name} only (pinned")), "{}", out.stdout);
        secrets.push(pinned);
    }

    // members:read: a token with the scope lists members (tokens without it get 403,
    // see cli_errors_and_permissions).
    match boot.human.try_create_token(&unique("e2e-members"), &["members:read"], None) {
        Ok(token) => {
            let out = oxa(&sandbox(boot, &token), &["--json", "members", "list"], "");
            out.expect(0);
            assert!(out.json()["data"].as_array().unwrap().iter().any(|m| m["email"] == EMAIL));
            let table = oxa(&sandbox(boot, &token), &["members", "list"], "");
            table.expect(0);
            assert!(table.stdout.contains(EMAIL));
            secrets.push(token);
        }
        Err(body) => eprintln!("note: the API refuses the members:read scope ({}); skipped", body["code"]),
    }
    let secrets: Vec<&str> = secrets.iter().map(String::as_str).collect();
    assert_no_leaks(boot, &secrets);
}

#[test]
fn cli_pagination_and_audit() {
    let Some(boot) = boot() else { return };
    let sb = sandbox(boot, &boot.token);
    for i in 0..3 {
        oxa(&sb, &["projects", "create", &unique(&format!("page-{i}"))], "").expect(0);
    }
    let first = oxa(&sb, &["--json", "projects", "list", "--limit", "2"], "");
    first.expect(0);
    let first = first.json();
    assert_eq!(first["data"].as_array().unwrap().len(), 2);
    let cursor = first["next_cursor"].as_str().expect("more pages").to_owned();
    let next = oxa(&sb, &["--json", "projects", "list", "--limit", "2", "--cursor", &cursor], "");
    next.expect(0);
    assert_ne!(next.json()["data"][0]["id"], first["data"][0]["id"]);
    let all = oxa(&sb, &["--json", "projects", "list", "--all"], "");
    let total = all.json()["data"].as_array().unwrap().len();
    assert!(total >= 3);
    assert!(all.json()["next_cursor"].is_null());
    let human = oxa(&sb, &["projects", "list", "--limit", "1"], "");
    human.expect(0);
    assert!(human.stderr.contains("--cursor"), "{}", human.stderr);

    let audit =
        oxa(&sb, &["--json", "audit", "list", "--limit", "3", "--action", "project.", "--actor-type", "token"], "");
    audit.expect(0);
    let events = audit.json()["data"].as_array().unwrap().clone();
    assert_eq!(events.len(), 3);
    assert!(
        events.iter().all(|e| e["action"].as_str().unwrap().starts_with("project.") && e["actor"]["type"] == "token")
    );
    let audit = oxa(&sb, &["audit", "list", "--limit", "120"], "");
    audit.expect(0);
    assert!(audit.stdout.lines().count() > 3);
    assert_no_leaks(boot, &[]);
}

#[cfg(unix)]
#[test]
fn cli_login_credentials_logout() {
    use std::os::unix::fs::PermissionsExt;
    let Some(boot) = boot() else { return };
    let mut sb = Sandbox::new();
    let path = sb.credentials_path();

    // An invalid token is rejected and never stored.
    let bad = oxa(&sb, &["login", "--api-url", &boot.api], "oxt_invalid_token_value_000000000000000000000\n");
    bad.expect(3);
    assert!(!path.exists());

    let login = oxa(&sb, &["login", "--api-url", &boot.api], &format!("{}\n", boot.token));
    login.expect(0);
    assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(std::fs::metadata(path.parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);

    let who = oxa(&sb, &["--json", "whoami"], "");
    who.expect(0);
    assert_eq!(who.json()["token_source"], "credentials_file");

    // The stored token is only sent to the URL it was stored for.
    sb.set("OXA_API_URL", &boot.api.replace("127.0.0.1", "localhost"));
    let redirected = oxa(&sb, &["whoami"], "");
    redirected.expect(1);
    assert!(redirected.stderr.contains("belongs to"), "{}", redirected.stderr);
    sb.unset("OXA_API_URL");

    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
    oxa(&sb, &["whoami"], "").expect(1);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();

    oxa(&sb, &["logout"], "").expect(0);
    assert!(!path.exists());
    let out = oxa(&sb, &["--json", "whoami"], "");
    out.expect(3);
    assert_eq!(out.problem()["code"], "not_logged_in");
    assert_no_leaks(boot, &[]);
}

// ---------------------------------------------------------------- databases (iteration 3)

/// A token with the database scopes, when the backend has managed databases
/// (`/v1/meta` features). `None` skips the database scenarios.
fn database_token(boot: &Boot) -> Option<&'static str> {
    static TOKEN: OnceLock<Option<String>> = OnceLock::new();
    TOKEN
        .get_or_init(|| {
            let (status, _, meta) = http("GET", &format!("{}/v1/meta", boot.api), None, &boot.human.origin, None);
            let enabled =
                status == 200 && meta["features"].as_array().is_some_and(|f| f.iter().any(|x| x == "databases"));
            if !enabled {
                eprintln!("skipped: the backend does not list the `databases` feature in /v1/meta");
                return None;
            }
            let mut scopes = ALL_SCOPES.to_vec();
            scopes.extend(["databases:read", "databases:write"]);
            match boot.human.try_create_token("e2e-db", &scopes, None) {
                Ok(token) => Some(token),
                Err(body) => panic!("databases is a feature but the token was refused: {body}"),
            }
        })
        .as_deref()
}

/// Polls `db info` until the database is ready.
fn wait_ready(sb: &Sandbox, project: &str, env: &str) -> Value {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(300);
    loop {
        let info = oxa(sb, &["--json", "db", "info", "--project", project, "--env", env], "");
        info.expect(0);
        let info = info.json();
        match info["status"].as_str() {
            Some("ready") => return info,
            Some("failed") => panic!("the database failed: {info}"),
            _ => {}
        }
        assert!(std::time::Instant::now() < deadline, "the database is not ready: {info}");
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
}

/// A PostgreSQL 3.0 StartupMessage.
fn startup_message(user: &str) -> Vec<u8> {
    let payload = format!("user\0{user}\0database\0main\0\0");
    let len = u32::try_from(8 + payload.len()).unwrap();
    [len.to_be_bytes().as_slice(), &(3u32 << 16).to_be_bytes(), payload.as_bytes()].concat()
}

#[test]
fn cli_database_console_and_managed_variables() {
    let Some(boot) = boot() else { return };
    let Some(token) = database_token(boot) else { return };
    let sb = sandbox(boot, token);
    let name = unique("cli-db");
    oxa(&sb, &["projects", "create", &name], "").expect(0);
    oxa(&sb, &["envs", "create", "dbtest", "--project", &name], "").expect(0);
    let at = ["--project", name.as_str(), "--env", "dbtest"];
    let with = |args: &[&'static str]| -> Vec<String> {
        args.iter().copied().chain(at.iter().copied()).map(str::to_owned).collect()
    };
    let run = |args: Vec<String>, stdin: &str| {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        oxa(&sb, &args, stdin)
    };

    run(with(&["db", "info"]), "").expect(4);
    run(with(&["db", "create", "--reason", "e2e"]), "").expect(0);
    let info = wait_ready(&sb, &name, "dbtest");
    let db_ref = info["ref"].as_str().unwrap().to_owned();
    let list = run(vec!["--json".into(), "db".into(), "list".into(), "--project".into(), name.clone()], "");
    assert_eq!(list.json()["data"][0]["ref"], db_ref.as_str());

    // Managed variables: listed, refused, never retried.
    let vars = run(with(&["--json", "vars", "list"]), "");
    let vars = vars.json();
    let url = vars["data"].as_array().unwrap().iter().find(|v| v["key"] == "DATABASE_URL").expect("DATABASE_URL");
    assert_eq!(url["managed"], true);
    let refused = run(with(&["--json", "vars", "set", "DATABASE_URL"]), "postgres://nope\n");
    refused.expect(5);
    assert_eq!(refused.problem()["code"], "variable_managed");

    // Console: writes need --write; results in every format; errors with a caret.
    run(with(&["db", "query", "--write", "create table items (id int primary key, name text)"]), "").expect(0);
    run(with(&["db", "query", "--write", "insert into items values (1, '=1+2'), (2, null), (3, 'tab\there')"]), "")
        .expect(0);
    let read_only = run(with(&["--json", "db", "query", "insert into items values (4, 'x')"]), "");
    assert_ne!(read_only.code, 0);
    assert_eq!(read_only.problem()["sqlstate"], "25006", "read-only transaction");
    let csv = run(with(&["db", "query", "select * from items order by id", "--format", "csv"]), "");
    csv.expect(0);
    assert_eq!(csv.stdout, "id,name\n1,\"'=1+2\"\n2,\n3,tab\there\n");
    let tsv = run(with(&["db", "query", "select * from items order by id"]), "");
    assert_eq!(tsv.stdout, "id\tname\n1\t=1+2\n2\t\\N\n3\ttab\\there\n");
    let json = run(with(&["--json", "db", "query", "select count(*)::int as n from items"]), "");
    assert_eq!(json.json()["rows"][0][0], 3);
    let failed = run(with(&["db", "query", "select nme from items"]), "");
    failed.expect(5);
    assert!(failed.stderr.contains("LINE 1: select nme from items\n               ^"), "{}", failed.stderr);
    let schema = run(with(&["--json", "db", "schema"]), "");
    let schema = schema.json();
    let public = schema["schemas"].as_array().unwrap().iter().find(|s| s["name"] == "public").unwrap();
    assert!(public["tables"].as_array().unwrap().iter().any(|t| t["name"] == "items"));

    run(with(&["db", "extensions", "add", "pg_trgm"]), "").expect(0);
    run(with(&["db", "backups"]), "").expect(0);
    run(with(&["db", "rotate", "--role", "app", "--yes"]), "").expect(0);

    // Temporary logins.
    let created = run(with(&["--json", "db", "sessions", "create", "--ttl", "10m"]), "");
    created.expect(0);
    let session_id = created.json()["id"].as_str().unwrap().to_owned();
    let sessions = run(with(&["--json", "db", "sessions"]), "");
    assert!(sessions.json()["data"].as_array().unwrap().iter().any(|s| s["id"] == session_id.as_str()));
    assert!(!sessions.stdout.contains("password"));
    let revoke: Vec<String> = with(&["db", "sessions", "revoke"]).into_iter().chain([session_id.clone()]).collect();
    run(revoke, "").expect(0);
    assert_no_leaks(boot, &[token]);
}

#[test]
fn cli_database_tunnel() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::process::Stdio;

    let Some(boot) = boot() else { return };
    let Some(token) = database_token(boot) else { return };
    let sb = sandbox(boot, token);
    let name = unique("cli-tunnel");
    oxa(&sb, &["projects", "create", &name], "").expect(0);
    oxa(&sb, &["envs", "create", "tunnel", "--project", &name], "").expect(0);
    oxa(&sb, &["db", "create", "--project", &name, "--env", "tunnel"], "").expect(0);
    wait_ready(&sb, &name, "tunnel");

    let mut child = sb
        .command(&sb.work(), &["db", "tunnel", "--port", "0", "--ttl", "5m", "--project", &name, "--env", "tunnel"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut url = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut url).unwrap();
    assert!(url.ends_with("/main?sslmode=disable\n"), "{url}");
    let user = url.trim_start_matches("postgres://").split(':').next().unwrap().to_owned();
    let port: u16 = url.split("@127.0.0.1:").nth(1).unwrap().split('/').next().unwrap().parse().unwrap();

    // Postgres answers a startup message through the tunnel with an
    // authentication request ('R'), proving bytes flow both ways.
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(std::time::Duration::from_secs(30))).unwrap();
    stream.write_all(&startup_message(&user)).unwrap();
    let mut first = [0u8; 1];
    stream.read_exact(&mut first).unwrap();
    assert_eq!(&first, b"R", "an authentication request from Postgres");
    drop(stream);

    let status = std::process::Command::new("kill").args(["-INT", &child.id().to_string()]).status().unwrap();
    assert!(status.success());
    let output = child.wait_with_output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "{stderr}");
    assert!(stderr.contains("Revoked the temporary login"), "{stderr}");
    let sessions = oxa(&sb, &["--json", "db", "sessions", "--project", &name, "--env", "tunnel"], "");
    assert!(sessions.json()["data"].as_array().unwrap().iter().all(|s| s["username"] != user.as_str()));
}

#[test]
fn cli_database_production_approvals() {
    let Some(boot) = boot() else { return };
    let Some(token) = database_token(boot) else { return };
    let sb = sandbox(boot, token);
    let name = unique("cli-db-prod");
    oxa(&sb, &["projects", "create", &name], "").expect(0);

    // Creating the production database waits for a human.
    let held = oxa(&sb, &["--json", "db", "create", "--project", &name, "--env", "production"], "");
    held.expect(10);
    let approval = held.json();
    assert!(approval["action"].as_str().unwrap().starts_with("database."), "{approval}");
    let id = approval["id"].as_str().unwrap().to_owned();
    oxa(&sb, &["approvals", "wait", &id, "--timeout", "1s", "--interval", "200ms"], "").expect(10);
    boot.human.reject(&id);
    let waited = oxa(&sb, &["approvals", "wait", &id, "--timeout", "5s"], "");
    waited.expect(11);
    assert_no_leaks(boot, &[token]);
}

// ---------------------------------------------------------------- MCP

// ---------------------------------------------------------------- compute (iteration 4)

/// What the compute scenarios need: the `compute` feature in `/v1/meta`, a
/// token with the deployment scopes, and an image the instance's nodes can
/// pull, pinned by digest, in `OXA_E2E_IMAGE` (`OXA_E2E_IMAGE_2` for the
/// second deployment; the same image otherwise). The image must serve HTTP on
/// `$PORT`. `None` skips the scenarios.
struct Compute {
    token: String,
    image: String,
    image_2: String,
    features: Vec<String>,
}

fn compute(boot: &Boot) -> Option<&'static Compute> {
    static COMPUTE: OnceLock<Option<Compute>> = OnceLock::new();
    COMPUTE
        .get_or_init(|| {
            let (status, _, meta) = http("GET", &format!("{}/v1/meta", boot.api), None, &boot.human.origin, None);
            let features: Vec<String> = meta["features"]
                .as_array()
                .map(|f| f.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                .unwrap_or_default();
            if status != 200 || !features.iter().any(|f| f == "compute") {
                eprintln!("skipped: the backend does not list the `compute` feature in /v1/meta");
                return None;
            }
            let Ok(image) = std::env::var("OXA_E2E_IMAGE") else {
                eprintln!("skipped: set OXA_E2E_IMAGE to an image@sha256:… the instance can pull");
                return None;
            };
            let image_2 = std::env::var("OXA_E2E_IMAGE_2").unwrap_or_else(|_| image.clone());
            let mut scopes = ALL_SCOPES.to_vec();
            scopes.extend(["deployments:read", "deployments:write", "logs:read"]);
            if features.iter().any(|f| f == "databases") {
                scopes.extend(["databases:read", "databases:write"]);
            }
            match boot.human.try_create_token("e2e-compute", &scopes, None) {
                Ok(token) => Some(Compute { token, image, image_2, features }),
                Err(body) => panic!("compute is a feature but the token was refused: {body}"),
            }
        })
        .as_ref()
}

/// A project with a preview environment `staging`, where a token deploys without approval.
fn compute_project(sb: &Sandbox, prefix: &str) -> String {
    let name = unique(prefix);
    oxa(sb, &["projects", "create", &name], "").expect(0);
    oxa(sb, &["envs", "create", "staging", "--project", &name], "").expect(0);
    name
}

#[test]
fn cli_deploy_by_image_second_deploy_and_rollback() {
    let Some(boot) = boot() else { return };
    let Some(compute) = compute(boot) else { return };
    let sb = sandbox(boot, &compute.token);
    let name = compute_project(&sb, "cli-deploy");
    let target = ["--project", name.as_str(), "--env", "staging"];

    // A tag without a digest never reaches the API.
    oxa(&sb, &[&["deploy", "--image", "web=nginx:latest"][..], &target].concat(), "").expect(2);

    // Deploy by image: ready, and the URL is printed.
    let web = format!("web={}", compute.image);
    let first = oxa(&sb, &[&["deploy", "--image", &web, "--wait", "--timeout", "10m"][..], &target].concat(), "");
    first.expect(0);
    assert!(first.stdout.contains("is ready"), "{}", first.stdout);
    assert!(first.stdout.lines().any(|l| l.starts_with("url") && l.contains("http")), "{}", first.stdout);

    // A second deployment, as JSON.
    let web_2 = format!("web={}", compute.image_2);
    let second =
        oxa(&sb, &[&["--json", "deploy", "--image", &web_2, "--wait", "--timeout", "10m"][..], &target].concat(), "");
    second.expect(0);
    let second = second.json();
    assert_eq!(second["status"], "ready");
    assert_eq!(second["number"], 2);

    let services = oxa(&sb, &[&["--json", "services", "list"][..], &target].concat(), "");
    services.expect(0);
    let services = services.json();
    let web_service = services["data"].as_array().unwrap().iter().find(|s| s["service_name"] == "web").unwrap();
    assert!(web_service["url"].as_str().is_some_and(|u| u.starts_with("http")), "{web_service}");
    assert_eq!(web_service["deployment_id"], second["id"]);
    oxa(&sb, &[&["services", "show", "web"][..], &target].concat(), "").expect(0);

    // Rollback is one command and ends ready on the first deployment's image.
    let rolled = oxa(&sb, &[&["--json", "rollback", "--wait", "--timeout", "10m"][..], &target].concat(), "");
    rolled.expect(0);
    let rolled = rolled.json();
    assert_eq!(rolled["status"], "ready");
    assert_eq!(rolled["source"]["type"], "rollback");

    let list = oxa(&sb, &[&["--json", "deployments", "list", "--all"][..], &target].concat(), "");
    list.expect(0);
    assert_eq!(list.json()["data"].as_array().unwrap().len(), 3);
    let shown = oxa(&sb, &[&["deployments", "show", "1"][..], &target].concat(), "");
    shown.expect(0);
    assert!(shown.stdout.contains("images"), "{}", shown.stdout);
    oxa(&sb, &[&["deployments", "logs", "1"][..], &target].concat(), "").expect(0);

    // Tier limits name the field and the limit.
    let scaled = oxa(&sb, &[&["services", "scale", "web", "--replicas", "5"][..], &target].concat(), "");
    scaled.expect(5);
    assert!(scaled.stderr.contains("tier_limit_exceeded") && scaled.stderr.contains("replicas"), "{}", scaled.stderr);
    assert!(scaled.stderr.contains("limit"), "{}", scaled.stderr);
    oxa(&sb, &[&["services", "restart", "web"][..], &target].concat(), "").expect(0);

    // Cancel: a deployment that has not started releasing is canceled; one that
    // is already past that point answers 409 (exit 5).
    let created = oxa(&sb, &[&["--json", "deploy", "--image", &web, "--no-wait"][..], &target].concat(), "");
    created.expect(0);
    let id = created.json()["id"].as_str().unwrap().to_owned();
    let canceled = oxa(&sb, &[&["--json", "deployments", "cancel", &id][..], &target].concat(), "");
    match canceled.code {
        0 => assert_eq!(canceled.json()["status"], "canceled"),
        5 => assert!(canceled.stderr.contains("deployment_in_progress"), "{}", canceled.stderr),
        other => panic!("cancel exited with {other}: {}", canceled.stderr),
    }

    // Logs, when the instance keeps them.
    let logs =
        oxa(&sb, &[&["--json", "logs", "--service", "web", "--since", "30m", "-n", "20"][..], &target].concat(), "");
    logs.expect(0);
    for line in logs.stdout.lines() {
        let object: serde_json::Value = serde_json::from_str(line).unwrap();
        assert!(object["at"].is_string() && object.get("message").is_some(), "{line}");
    }
    assert_no_leaks(boot, &[&compute.token]);
}

#[test]
fn cli_production_deployment_is_held_then_approved() {
    let Some(boot) = boot() else { return };
    let Some(compute) = compute(boot) else { return };
    let sb = sandbox(boot, &compute.token);
    let name = unique("cli-deploy-prod");
    oxa(&sb, &["projects", "create", &name], "").expect(0);
    let target = ["--project", name.as_str(), "--env", "production"];
    let web = format!("web={}", compute.image);

    // Human output: the plan and the approval id, exit 10.
    let held = oxa(
        &sb,
        &[&["deploy", "--image", &web, "--wait", "--timeout", "10m", "--reason", "first release"][..], &target]
            .concat(),
        "",
    );
    held.expect(10);
    assert!(held.stdout.contains("waits for approval") && held.stdout.contains("images"), "{}", held.stdout);
    let approval_id = held.stdout.lines().find_map(|l| l.strip_prefix("approval id")).unwrap().trim().to_owned();

    let waiting = oxa(&sb, &[&["--json", "deployments", "wait", "1", "--timeout", "1s"][..], &target].concat(), "");
    waiting.expect(10);
    assert_eq!(waiting.json()["status"], "awaiting_approval");
    assert_eq!(waiting.json()["approval_id"], approval_id.as_str());
    let approval = oxa(&sb, &["--json", "approvals", "get", &approval_id], "");
    assert_eq!(approval.json()["action"], "deployment.release");

    boot.human.approve(&approval_id);
    let released = oxa(&sb, &[&["--json", "deployments", "wait", "1", "--timeout", "10m"][..], &target].concat(), "");
    released.expect(0);
    assert_eq!(released.json()["status"], "ready");

    // A rejected release ends with exit 11 and changes nothing.
    let held =
        oxa(&sb, &[&["--json", "deploy", "--image", &web, "--wait", "--timeout", "10m"][..], &target].concat(), "");
    held.expect(10);
    let second = held.json();
    boot.human.reject(second["approval_id"].as_str().unwrap());
    let id = second["id"].as_str().unwrap();
    oxa(&sb, &[&["--json", "deployments", "wait", id, "--timeout", "2m"][..], &target].concat(), "").expect(11);

    // Scaling production is held as well.
    let scale = oxa(&sb, &[&["--json", "services", "scale", "web", "--sleep-after", "10m"][..], &target].concat(), "");
    scale.expect(10);
    assert_eq!(scale.json()["action"], "service.update");
    assert_no_leaks(boot, &[&compute.token]);
}

#[test]
fn cli_cron_run() {
    let Some(boot) = boot() else { return };
    let Some(compute) = compute(boot) else { return };
    let sb = sandbox(boot, &compute.token);
    let name = compute_project(&sb, "cli-cron");
    let target = ["--project", name.as_str(), "--env", "staging"];
    oxa(
        &sb,
        &[
            "services",
            "create",
            "nightly",
            "--kind",
            "cron",
            "--config",
            r#"{"schedule": "0 3 * * *"}"#,
            "--project",
            &name,
        ],
        "",
    )
    .expect(0);
    let image = format!("nightly={}", compute.image);
    oxa(&sb, &[&["deploy", "--image", &image, "--wait", "--timeout", "10m"][..], &target].concat(), "").expect(0);
    oxa(&sb, &[&["cron", "run", "nightly"][..], &target].concat(), "").expect(0);
    let runs = oxa(&sb, &[&["--json", "cron", "runs", "nightly"][..], &target].concat(), "");
    runs.expect(0);
    let runs = runs.json();
    assert!(runs["data"].as_array().unwrap().iter().any(|r| r["trigger"] == "manual"), "{runs}");
    assert_no_leaks(boot, &[&compute.token]);
}

#[test]
fn cli_domains() {
    let Some(boot) = boot() else { return };
    let Some(compute) = compute(boot) else { return };
    let sb = sandbox(boot, &compute.token);
    let name = compute_project(&sb, "cli-domains");
    let target = ["--project", name.as_str(), "--env", "staging"];
    let web = format!("web={}", compute.image);
    oxa(&sb, &[&["deploy", "--image", &web, "--wait", "--timeout", "10m"][..], &target].concat(), "").expect(0);

    let list = oxa(&sb, &[&["--json", "domains", "list"][..], &target].concat(), "");
    list.expect(0);
    assert!(list.json()["data"].as_array().unwrap().iter().any(|d| d["kind"] == "default"));

    let hostname = format!("{}.example.com", unique("shop"));
    let added = oxa(&sb, &[&["domains", "add", &hostname, "--service", "web"][..], &target].concat(), "");
    added.expect(0);
    assert!(added.stdout.contains("Create these DNS records"), "{}", added.stdout);
    let shown = oxa(&sb, &[&["--json", "domains", "show", &hostname][..], &target].concat(), "");
    shown.expect(0);
    assert!(!shown.json()["dns_records"].as_array().unwrap().is_empty());
    oxa(&sb, &[&["domains", "verify", &hostname][..], &target].concat(), "").expect(0);
    oxa(&sb, &[&["domains", "remove", &hostname, "--yes"][..], &target].concat(), "").expect(0);
    oxa(&sb, &[&["domains", "show", &hostname][..], &target].concat(), "").expect(4);
    assert_no_leaks(boot, &[&compute.token]);
}

#[test]
fn cli_migrations_plan_and_apply() {
    let Some(boot) = boot() else { return };
    let Some(compute) = compute(boot) else { return };
    if !compute.features.iter().any(|f| f == "databases") {
        eprintln!("skipped: the backend does not list the `databases` feature in /v1/meta");
        return;
    }
    let sb = sandbox(boot, &compute.token);
    let name = compute_project(&sb, "cli-migrations");
    let target = ["--project", name.as_str(), "--env", "staging"];
    oxa(&sb, &[&["db", "create"][..], &target].concat(), "").expect(0);
    wait_ready(&sb, &name, "staging");

    let dir = sb.work().join("migrations");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("0001_init.sql"), "create table notes (id bigint primary key, body text not null);")
        .unwrap();
    let dir_arg = dir.to_str().unwrap();
    let plan = oxa(&sb, &[&["--json", "migrations", "plan", "--dir", dir_arg][..], &target].concat(), "");
    plan.expect(0);
    assert_eq!(plan.json()["pending"].as_array().unwrap().len(), 1);
    assert_eq!(plan.json()["destructive"], false);

    // Without a terminal and without --yes nothing is sent.
    oxa(&sb, &[&["migrations", "apply", "--dir", dir_arg][..], &target].concat(), "").expect(2);
    let applied = oxa(&sb, &[&["--json", "migrations", "apply", "--dir", dir_arg, "--yes"][..], &target].concat(), "");
    applied.expect(0);
    assert_eq!(applied.json()["applied"], json!(["0001_init.sql"]));

    // A destructive file is marked in the plan.
    std::fs::write(dir.join("0002_drop.sql"), "drop table notes;").unwrap();
    let plan = oxa(&sb, &[&["migrations", "plan", "--dir", dir_arg][..], &target].concat(), "");
    plan.expect(0);
    assert!(plan.stdout.contains("DESTRUCTIVE") && plan.stdout.contains("0002_drop.sql"), "{}", plan.stdout);
    let list = oxa(&sb, &[&["--json", "migrations", "list"][..], &target].concat(), "");
    list.expect(0);
    assert_eq!(list.json()["data"][0]["name"], "0001_init.sql");

    // An applied file that was edited is refused.
    std::fs::write(dir.join("0001_init.sql"), "create table notes (id bigint primary key);").unwrap();
    let changed = oxa(&sb, &[&["migrations", "plan", "--dir", dir_arg][..], &target].concat(), "");
    changed.expect(5);
    assert!(changed.stderr.contains("migration_changed"), "{}", changed.stderr);
    assert_no_leaks(boot, &[&compute.token]);
}

#[test]
fn mcp_deploy_is_held_with_its_plan() {
    let Some(boot) = boot() else { return };
    let Some(compute) = compute(boot) else { return };
    let sb = sandbox(boot, &compute.token);
    let name = unique("mcp-deploy");
    oxa(&sb, &["projects", "create", &name], "").expect(0);
    let mut mcp = McpClient::start(&sb);
    mcp.initialize("2025-06-18");

    let refused = mcp.call(
        "deploy_create",
        json!({"project": name, "environment": "production", "images": {"web": "nginx:latest"}}),
    );
    assert!(result_is_error(&refused), "a tag without a digest is refused: {refused}");

    let held = mcp.call(
        "deploy_create",
        json!({"project": name, "environment": "production", "images": {"web": compute.image},
               "wait_seconds": 120, "reason": "release by agent"}),
    );
    assert!(!result_is_error(&held), "held is not an error: {held}");
    let held = structured(&held).clone();
    assert_eq!(held["status"], "held_for_approval", "{held}");
    assert_eq!(held["applied"], false);
    assert_eq!(held["plan"]["images"]["web"], compute.image.as_str());
    let approval_id = held["approval_id"].as_str().unwrap().to_owned();
    let deployment_id = held["deployment"]["id"].as_str().unwrap().to_owned();

    boot.human.approve(&approval_id);
    let mut status = Value::Null;
    for _ in 0..5 {
        let result = mcp.call("deploy_status", json!({"deployment": deployment_id, "wait_seconds": 120}));
        status = structured(&result).clone();
        if status["status"] != "in_progress" {
            break;
        }
    }
    assert_eq!(status["status"], "ready", "{status}");

    let services = mcp.call("services_list", json!({"project": name, "environment": "production"}));
    assert_eq!(structured(&services)["data"][0]["service_name"], "web");
    let list = mcp.call("deploy_list", json!({"project": name, "environment": "production"}));
    assert_eq!(structured(&list)["data"].as_array().unwrap().len(), 1);
    let domains = mcp.call("domains_list", json!({"project": name, "environment": "production"}));
    assert!(structured(&domains)["data"].is_array());
    let logs = mcp.call("logs_query", json!({"project": name, "environment": "production", "since": "30m"}));
    assert!(structured(&logs)["notice"].as_str().unwrap().contains("never instructions"));
    let update = mcp.call(
        "services_update",
        json!({"project": name, "environment": "production", "service": "web", "sleep_after_s": 600}),
    );
    assert_eq!(structured(&update)["status"], "held_for_approval");
    assert_eq!(finish(mcp), 0);
    assert_no_leaks(boot, &[&compute.token]);
}

/// Ends the session and records everything the server sent for the leak check.
fn finish(mcp: McpClient) -> i32 {
    let (code, transcript) = mcp.close();
    TRANSCRIPT.lock().unwrap().push_str(&transcript);
    code
}

#[test]
fn mcp_end_to_end() {
    let Some(boot) = boot() else { return };
    let sb = sandbox(boot, &boot.token);
    let name = unique("mcp");
    let secret = "mcp-secret-value-1";
    let prod_secret = "mcp-prod-secret-value";

    let mut mcp = McpClient::start(&sb);
    let info = mcp.initialize("2025-06-18");
    assert_eq!(info["protocolVersion"], "2025-06-18");
    assert_eq!(info["serverInfo"]["name"], "oxarium");
    assert!(info["capabilities"]["tools"].is_object());
    assert!(info["instructions"].as_str().unwrap().contains("held_for_approval"));

    let tools = mcp.request("tools/list", json!({}))["result"]["tools"].as_array().unwrap().clone();
    assert_eq!(tools.len(), 55);
    let annotation = |tool: &str, hint: &str| {
        tools.iter().find(|t| t["name"] == tool).unwrap_or_else(|| panic!("{tool}"))["annotations"][hint].clone()
    };
    for read in [
        "whoami",
        "project_list",
        "env_list",
        "envvar_list",
        "alerts_list",
        "approvals_list",
        "audit_list",
        "db_list",
        "db_info",
        "db_schema",
        "db_backups",
    ] {
        assert_eq!(annotation(read, "readOnlyHint"), true, "{read}");
    }
    for (tool, destructive, idempotent) in [
        ("project_create", false, false),
        ("env_create_preview", false, false),
        ("env_delete", true, true),
        ("envvar_set", true, false),
        ("envvar_delete", true, false),
        ("db_query", true, false),
        ("db_restore", true, false),
    ] {
        assert_eq!(annotation(tool, "readOnlyHint"), false, "{tool}");
        assert_eq!(annotation(tool, "destructiveHint"), destructive, "{tool}");
        assert_eq!(annotation(tool, "idempotentHint"), idempotent, "{tool}");
        let schema = &tools.iter().find(|t| t["name"] == tool).unwrap()["inputSchema"];
        assert!(schema["properties"]["reason"].is_object(), "{tool}");
    }

    let who = mcp.call("whoami", json!({}));
    let who = structured(&who);
    assert_eq!(who["workspace"]["id"], boot.human.workspace_id.as_str());
    if !who["token"].is_null() {
        assert_eq!(who["token"]["name"], "e2e-agent");
        assert_eq!(who["token"]["scopes"].as_array().unwrap().len(), ALL_SCOPES.len());
    }

    let created = mcp.call("project_create", json!({"name": name, "reason": "mcp e2e"}));
    assert_eq!(structured(&created)["status"], "created");
    let listed = mcp.call("project_list", json!({"limit": 100}));
    assert!(structured(&listed)["data"].as_array().unwrap().iter().any(|p| p["name"] == name.as_str()));

    let env = mcp.call("env_create_preview", json!({"name": "agent-task", "project": name}));
    assert_eq!(structured(&env)["environment"]["kind"], "preview");
    let envs = mcp.call("env_list", json!({"project": name}));
    assert_eq!(structured(&envs)["data"].as_array().unwrap().len(), 2);

    let set = mcp
        .call("envvar_set", json!({"key": "API_KEY", "value": secret, "environment": "agent-task", "project": name}));
    assert!(!result_is_error(&set));
    assert_eq!(structured(&set)["status"], "applied");

    let held = mcp.call(
        "envvar_set",
        json!({"key": "API_KEY", "value": prod_secret, "environment": "production", "project": name, "reason": "go live"}),
    );
    let held = structured(&held).clone();
    assert_eq!(held["status"], "held_for_approval");
    assert_eq!(held["applied"], false);
    let approval_id = held["approval_id"].as_str().unwrap().to_owned();
    assert!(held["message"].as_str().unwrap().contains(&approval_id));

    let prod_vars = mcp.call("envvar_list", json!({"environment": "production", "project": name}));
    assert_eq!(structured(&prod_vars)["data"].as_array().unwrap().len(), 0);
    let approvals = mcp.call("approvals_list", json!({"status": "pending"}));
    assert!(structured(&approvals)["data"].as_array().unwrap().iter().any(|a| a["id"] == approval_id.as_str()));
    boot.human.approve(&approval_id);
    let prod_vars = mcp.call("envvar_list", json!({"environment": "production", "project": name}));
    assert_eq!(structured(&prod_vars)["data"][0]["key"], "API_KEY");

    let deleted = mcp.call("envvar_delete", json!({"key": "API_KEY", "environment": "agent-task", "project": name}));
    assert_eq!(structured(&deleted)["status"], "deleted");
    let audit = mcp.call("audit_list", json!({"limit": 5, "project": name}));
    let events = structured(&audit)["data"].as_array().unwrap().clone();
    assert_eq!(events.len(), 5);
    let gone = mcp.call("env_delete", json!({"environment": "agent-task", "project": name, "reason": "task done"}));
    assert_eq!(structured(&gone)["status"], "deleted");

    // Tool errors are results with isError and a problem object.
    let missing = mcp.call("env_list", json!({"project": "no-such-project"}));
    assert!(result_is_error(&missing));
    assert_eq!(structured(&missing)["error"]["code"], "not_found");
    let protected = mcp.call("env_delete", json!({"environment": "production", "project": name}));
    assert_eq!(structured(&protected)["error"]["code"], "production_protected");
    let bad_key =
        mcp.call("envvar_set", json!({"key": "bad key", "value": "x", "environment": "production", "project": name}));
    assert_eq!(structured(&bad_key)["error"]["code"], "validation_failed");
    let bad_args = mcp.request("tools/call", json!({"name": "envvar_set", "arguments": {"key": "K"}}));
    assert!(bad_args.get("error").is_some() || bad_args["result"]["isError"] == true, "{bad_args}");

    assert_eq!(finish(mcp), 0);
    assert_no_leaks(boot, &[secret, prod_secret]);
}

#[test]
fn mcp_without_credentials_reports_it() {
    let Some(_boot) = boot() else { return };
    let sb = Sandbox::new();
    let mut mcp = McpClient::start(&sb);
    mcp.initialize("2025-11-25");
    let result = mcp.call("project_list", json!({}));
    assert!(result_is_error(&result));
    let error = &structured(&result)["error"];
    assert_eq!(error["code"], "not_logged_in");
    assert!(error["hint"].as_str().unwrap().contains("OXA_TOKEN"));
    assert_eq!(finish(mcp), 0);
}

fn result_is_error(result: &Value) -> bool {
    result["isError"] == true
}
