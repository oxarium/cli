//! End-to-end tests against a real backend. Run with `scripts/e2e.sh`, which
//! starts an isolated stack (127.0.0.1:8482) and sets PAAS_E2E_*; without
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
        let api = std::env::var("PAAS_E2E_API_URL").ok()?;
        let setup_token = std::env::var("PAAS_E2E_SETUP_TOKEN").ok()?;
        let origin = std::env::var("PAAS_E2E_ORIGIN").unwrap_or_else(|_| "http://127.0.0.1:5182".into());
        let human = Human::sign_in(&api, &origin, &setup_token);
        let token = human.create_token("e2e-agent", &ALL_SCOPES);
        let read_only_token = human.create_token("e2e-read-only", &["projects:read"]);
        Some(Boot { api, human, token, read_only_token })
    })
    .as_ref()
    .or_else(|| {
        eprintln!("skipped: run scripts/e2e.sh (PAAS_E2E_API_URL is not set)");
        None
    })
}

fn unique(prefix: &str) -> String {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().subsec_nanos();
    format!("{prefix}-{nanos:x}")
}

fn sandbox(boot: &Boot, token: &str) -> Sandbox {
    Sandbox::new().with("PAAS_API_URL", &boot.api).with("PAAS_TOKEN", token)
}

/// Runs the CLI, records its output for the leak check.
fn paas(sb: &Sandbox, args: &[&str], stdin: &str) -> Out {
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

    let who = paas(&sb, &["--json", "whoami"], "");
    who.expect(0);
    let who = who.json();
    assert_eq!(who["workspace"]["id"], boot.human.workspace_id.as_str());
    assert_eq!(who["token_source"], "env");
    assert!(who["token_prefix"].as_str().unwrap().starts_with("plt_"));

    let created = paas(&sb, &["--json", "projects", "create", &name, "--reason", "e2e: create"], "");
    created.expect(0);
    let project_id = created.json()["id"].as_str().unwrap().to_owned();

    // Link, then work without --project.
    let linked = paas(&sb, &["link", &name], "");
    linked.expect(0);
    assert!(sb.work().join(".paas/project.json").is_file());
    assert!(sb.work().join(".paas/.gitignore").is_file());
    let link: Value =
        serde_json::from_str(&std::fs::read_to_string(sb.work().join(".paas/project.json")).unwrap()).unwrap();
    assert_eq!(link["project_id"], project_id.as_str());
    let sub = sb.work().join("src/deep");
    std::fs::create_dir_all(&sub).unwrap();
    let envs = sb.run_in(&sub, &["--json", "envs", "list"], "");
    envs.expect(0);
    assert_eq!(envs.json()["data"][0]["kind"], "production", "link is found from a subdirectory");

    paas(&sb, &["envs", "create", "preview-1", "--reason", "e2e"], "").expect(0);
    let envs = paas(&sb, &["--json", "envs", "list"], "");
    let names: Vec<String> =
        envs.json()["data"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap().to_owned()).collect();
    assert_eq!(names, ["production", "preview-1"]);
    let table = paas(&sb, &["envs", "list"], "");
    table.expect(0);
    assert!(table.stdout.starts_with("NAME"), "{}", table.stdout);

    // Set from stdin, import a .env, list keys only.
    let set = paas(&sb, &["vars", "set", "API_KEY", "--env", "preview-1"], &format!("{secret}\n"));
    set.expect(0);
    assert!(set.stdout.contains("Set API_KEY"));
    std::fs::write(
        sb.work().join(".env"),
        "# comment\nDATABASE_URL=\"postgres://u:pw-in-dotenv@db/x\"\nexport MULTI='line1\nline2'\nEMPTY=\n",
    )
    .unwrap();
    let import = paas(&sb, &["--json", "vars", "import", ".env", "--env", "preview-1"], "");
    import.expect(0);
    assert_eq!(import.json()["data"].as_array().unwrap().len(), 3);
    let vars = paas(&sb, &["--json", "vars", "list", "--env", "preview-1"], "");
    vars.expect(0);
    let vars = vars.json();
    let keys: Vec<&str> = vars["data"].as_array().unwrap().iter().map(|v| v["key"].as_str().unwrap()).collect();
    assert_eq!(keys, ["API_KEY", "DATABASE_URL", "EMPTY", "MULTI"]);

    // Unset needs --yes without a terminal.
    paas(&sb, &["vars", "unset", "EMPTY", "--env", "preview-1"], "").expect(2);
    paas(&sb, &["vars", "unset", "EMPTY", "--env", "preview-1", "--yes"], "").expect(0);

    paas(&sb, &["projects", "rename", &format!("{name}-renamed")], "").expect(0);
    let got = paas(&sb, &["--json", "projects", "get"], "");
    got.expect(0);
    assert_eq!(got.json()["name"], format!("{name}-renamed"));

    paas(&sb, &["envs", "delete", "preview-1", "--yes"], "").expect(0);
    let prod = paas(&sb, &["--json", "envs", "delete", "production", "--yes"], "");
    prod.expect(5); // 409 production_protected
    assert_eq!(prod.problem()["code"], "production_protected");

    paas(&sb, &["unlink"], "").expect(0);
    assert!(!sb.work().join(".paas").exists());
    assert_no_leaks(boot, &[secret, "pw-in-dotenv", "line1\nline2"]);
}

#[test]
fn cli_production_changes_wait_for_approval() {
    let Some(boot) = boot() else { return };
    let sb = sandbox(boot, &boot.token);
    let name = unique("cli-approval");
    let secret = "prod-db-secret-value";
    paas(&sb, &["projects", "create", &name], "").expect(0);

    let held = paas(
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
    let vars = paas(&sb, &["--json", "vars", "list", "--project", &name, "--env", "production"], "");
    assert_eq!(vars.json()["data"].as_array().unwrap().len(), 0);

    let pending = paas(&sb, &["--json", "approvals", "list", "--status", "pending", "--all"], "");
    pending.expect(0);
    assert!(pending.json()["data"].as_array().unwrap().iter().any(|a| a["id"] == approval_id.as_str()));
    let shown = paas(&sb, &["approvals", "get", &approval_id], "");
    shown.expect(0);
    assert!(shown.stdout.contains("DB_PASSWORD") && shown.stdout.contains("pending"));

    boot.human.approve(&approval_id);
    let vars = paas(&sb, &["--json", "vars", "list", "--project", &name, "--env", "production"], "");
    assert_eq!(vars.json()["data"][0]["key"], "DB_PASSWORD");

    // A delete is held too; human output explains it.
    let held = paas(&sb, &["vars", "unset", "DB_PASSWORD", "--project", &name, "--env", "production", "--yes"], "");
    held.expect(10);
    assert!(held.stdout.contains("waiting for approval"), "{}", held.stdout);
    let approval_id = held.stdout.lines().find_map(|l| l.strip_prefix("approval id")).unwrap().trim().to_owned();
    boot.human.reject(&approval_id);
    let after = paas(&sb, &["--json", "approvals", "get", &approval_id], "");
    assert_eq!(after.json()["status"], "rejected");
    let vars = paas(&sb, &["--json", "vars", "list", "--project", &name, "--env", "production"], "");
    assert_eq!(vars.json()["data"].as_array().unwrap().len(), 1, "rejected delete changed nothing");

    // The reason is stored when the backend supports X-Change-Reason (contract, iteration 2).
    let audit = paas(&sb, &["--json", "audit", "list", "--project", &name, "--all"], "");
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
    paas(&sb, &["projects", "create", &name], "").expect(0);

    let missing = paas(&sb, &["--json", "projects", "get", "--project", "does-not-exist"], "");
    missing.expect(4);
    assert_eq!(missing.problem()["code"], "not_found");
    paas(&sb, &["--json", "projects", "get", "--project", "0193b5e0-7c1a-7d2e-9f00-0123456789ab"], "").expect(4);

    paas(&sb, &["envs", "create", "dup", "--project", &name], "").expect(0);
    let dup = paas(&sb, &["--json", "envs", "create", "dup", "--project", &name], "");
    dup.expect(5);
    assert!(dup.stdout.is_empty());
    let invalid = paas(&sb, &["--json", "envs", "create", "Not Valid", "--project", &name], "");
    invalid.expect(5);
    assert_eq!(invalid.problem()["code"], "validation_failed");

    // Human-only actions are forbidden to tokens.
    paas(&sb, &["members", "list"], "").expect(3);
    let delete = paas(&sb, &["--json", "projects", "delete", &name, "--confirm", &name], "");
    delete.expect(3);
    assert_eq!(delete.problem()["code"], "forbidden");
    paas(&sb, &["projects", "delete", &name], "").expect(2);

    // Scopes: a read-only token can list but not write.
    let ro = sandbox(boot, &boot.read_only_token);
    paas(&ro, &["projects", "list"], "").expect(0);
    let denied = paas(&ro, &["--json", "projects", "create", &unique("ro")], "");
    denied.expect(3);
    assert_eq!(denied.problem()["code"], "forbidden");
    paas(&ro, &["vars", "list", "--project", &name, "--env", "production"], "").expect(3);

    // A wrong token.
    let bad = sandbox(boot, "plt_00000000000000000000000000000000000000000000");
    let out = paas(&bad, &["--json", "whoami"], "");
    out.expect(3);
    assert_eq!(out.problem()["code"], "unauthenticated");
    assert_no_leaks(boot, &[]);
}

#[test]
fn cli_token_details_and_members() {
    let Some(boot) = boot() else { return };
    let sb = sandbox(boot, &boot.token);
    let mut secrets = Vec::new();

    let who = paas(&sb, &["--json", "whoami"], "");
    who.expect(0);
    let who = who.json();
    assert_eq!(who["workspace"]["id"], boot.human.workspace_id.as_str());
    if who["token"].is_null() {
        // Older API without GET /v1/auth/token: whoami falls back to the workspace list.
        eprintln!("note: GET /v1/auth/token is not available; token details not checked");
        let human = paas(&sb, &["whoami"], "");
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
        let human = paas(&sb, &["whoami"], "");
        human.expect(0);
        assert!(human.stdout.contains("e2e-agent") && human.stdout.contains("all projects"), "{}", human.stdout);

        // A project-pinned token shows its pin.
        let name = unique("pinned");
        let created = paas(&sb, &["--json", "projects", "create", &name], "");
        created.expect(0);
        let project_id = created.json()["id"].as_str().unwrap().to_owned();
        let pinned = boot.human.try_create_token(&unique("e2e-pinned"), &["projects:read"], Some(&project_id)).unwrap();
        let out = paas(&sandbox(boot, &pinned), &["whoami"], "");
        out.expect(0);
        assert!(out.stdout.contains(&format!("{name} only (pinned")), "{}", out.stdout);
        secrets.push(pinned);
    }

    // members:read: a token with the scope lists members (tokens without it get 403,
    // see cli_errors_and_permissions).
    match boot.human.try_create_token(&unique("e2e-members"), &["members:read"], None) {
        Ok(token) => {
            let out = paas(&sandbox(boot, &token), &["--json", "members", "list"], "");
            out.expect(0);
            assert!(out.json()["data"].as_array().unwrap().iter().any(|m| m["email"] == EMAIL));
            let table = paas(&sandbox(boot, &token), &["members", "list"], "");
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
        paas(&sb, &["projects", "create", &unique(&format!("page-{i}"))], "").expect(0);
    }
    let first = paas(&sb, &["--json", "projects", "list", "--limit", "2"], "");
    first.expect(0);
    let first = first.json();
    assert_eq!(first["data"].as_array().unwrap().len(), 2);
    let cursor = first["next_cursor"].as_str().expect("more pages").to_owned();
    let next = paas(&sb, &["--json", "projects", "list", "--limit", "2", "--cursor", &cursor], "");
    next.expect(0);
    assert_ne!(next.json()["data"][0]["id"], first["data"][0]["id"]);
    let all = paas(&sb, &["--json", "projects", "list", "--all"], "");
    let total = all.json()["data"].as_array().unwrap().len();
    assert!(total >= 3);
    assert!(all.json()["next_cursor"].is_null());
    let human = paas(&sb, &["projects", "list", "--limit", "1"], "");
    human.expect(0);
    assert!(human.stderr.contains("--cursor"), "{}", human.stderr);

    let audit =
        paas(&sb, &["--json", "audit", "list", "--limit", "3", "--action", "project.", "--actor-type", "token"], "");
    audit.expect(0);
    let events = audit.json()["data"].as_array().unwrap().clone();
    assert_eq!(events.len(), 3);
    assert!(
        events.iter().all(|e| e["action"].as_str().unwrap().starts_with("project.") && e["actor"]["type"] == "token")
    );
    let audit = paas(&sb, &["audit", "list", "--limit", "120"], "");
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
    let bad = paas(&sb, &["login", "--api-url", &boot.api], "plt_invalid_token_value_000000000000000000000\n");
    bad.expect(3);
    assert!(!path.exists());

    let login = paas(&sb, &["login", "--api-url", &boot.api], &format!("{}\n", boot.token));
    login.expect(0);
    assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(std::fs::metadata(path.parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);

    let who = paas(&sb, &["--json", "whoami"], "");
    who.expect(0);
    assert_eq!(who.json()["token_source"], "credentials_file");

    // The stored token is only sent to the URL it was stored for.
    sb.set("PAAS_API_URL", &boot.api.replace("127.0.0.1", "localhost"));
    let redirected = paas(&sb, &["whoami"], "");
    redirected.expect(1);
    assert!(redirected.stderr.contains("belongs to"), "{}", redirected.stderr);
    sb.unset("PAAS_API_URL");

    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
    paas(&sb, &["whoami"], "").expect(1);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();

    paas(&sb, &["logout"], "").expect(0);
    assert!(!path.exists());
    let out = paas(&sb, &["--json", "whoami"], "");
    out.expect(3);
    assert_eq!(out.problem()["code"], "not_logged_in");
    assert_no_leaks(boot, &[]);
}

// ---------------------------------------------------------------- MCP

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
    assert_eq!(info["serverInfo"]["name"], "paas");
    assert!(info["capabilities"]["tools"].is_object());
    assert!(info["instructions"].as_str().unwrap().contains("held_for_approval"));

    let tools = mcp.request("tools/list", json!({}))["result"]["tools"].as_array().unwrap().clone();
    assert_eq!(tools.len(), 11);
    let annotation = |tool: &str, hint: &str| {
        tools.iter().find(|t| t["name"] == tool).unwrap_or_else(|| panic!("{tool}"))["annotations"][hint].clone()
    };
    for read in ["whoami", "project_list", "env_list", "envvar_list", "approvals_list", "audit_list"] {
        assert_eq!(annotation(read, "readOnlyHint"), true, "{read}");
    }
    for (tool, destructive, idempotent) in [
        ("project_create", false, false),
        ("env_create_preview", false, false),
        ("env_delete", true, true),
        ("envvar_set", true, false),
        ("envvar_delete", true, false),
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
    assert!(error["hint"].as_str().unwrap().contains("PAAS_TOKEN"));
    assert_eq!(finish(mcp), 0);
}

fn result_is_error(result: &Value) -> bool {
    result["isError"] == true
}
