//! `oxa import` and the MCP migration tools against a scripted API (no
//! backend): what is sent, what is printed, the exit codes, and that the
//! source secrets appear nowhere but in the request body.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{McpClient, Mock, PROJECT, Reply, TOKEN, ok, problem, structured};
use serde_json::{Value, json};

const IMPORT: &str = "0193b5e0-7c1a-7d2e-9f00-000000000060";
const PREVIEW: &str = "0193b5e0-7c1a-7d2e-9f00-000000000061";
const APPROVAL: &str = "0193b5e0-7c1a-7d2e-9f00-00000000000d";
const DB_URL: &str = "postgresql://postgres:SECRET-pw-77@db.abcd.supabase.co:5432/postgres?sslmode=require";
const VERCEL_TOKEN: &str = "vercel_SECRET_token_123";

fn report() -> Value {
    json!({
        "database": {
            "schemas": ["public"], "restored": true, "truncated": false, "objects": {"indexes": 1},
            "tables": [
                {"schema": "public", "name": "notes", "status": "imported", "rows_read": 3, "rows_written": 3},
                {"schema": "public", "name": "scores", "status": "failed", "error": "type \"positive\" does not exist"}
            ],
            "extensions": [{"name": "pgcrypto", "status": "installed"}, {"name": "uuid-ossp", "status": "not_allowed"}],
            "rls": {"tables": ["public.profiles"], "policies": [
                {"schema": "public", "table": "profiles", "name": "own_profile", "command": "SELECT",
                 "permissive": true, "roles": ["authenticated"], "using": "(id = auth.uid())", "with_check": null}]},
            "roles": [{"source": "authenticated", "mapped_to": "app", "grants": 1}],
            "skipped": [{"kind": "constraint", "name": "profiles_id_fkey", "reason": "references auth"}],
            "failed": []
        },
        "auth": {"users": 5, "importable": 4, "with_password": 1, "providers": {"google": 1},
                 "logins": {"google": 1}, "skipped": {"duplicate_email": 1}, "not_imported": 1, "unsupported_hash": 1,
                 "providers_to_set_up": [{"provider": "google", "callback": "https://acme.example.com/callback"}],
                 "sessions": {"users": 2, "importable": 3, "left": {}, "unread": false}},
        "vercel": {
            "project": {}, "service": {"status": "created", "config": {"builder": "nextjs"}},
            "variables": [{"key": "API_KEY", "targets": ["production", "preview"], "status": ["preview", "staged"]},
                          {"key": "SENSITIVE", "targets": ["production"], "status": ["unreadable"]}],
            "domains": [{"name": "app.example.com", "redirect": null, "status": "staged"},
                        {"name": "my-app.vercel.app", "redirect": null, "status": "platform"}]
        },
        "verification": {"passed": false, "checks": [
            {"name": "rows", "status": "failed", "detail": "2 tables, 3 rows; 1 tables differ or failed"},
            {"name": "rls", "status": "warning", "detail": "1 policies on 1 tables not carried over"},
            {"name": "users", "status": "warning",
             "detail": "4 of 5 users, 1 with a password. skipped: duplicate_email 1."}]}
    })
}

fn import(state: &str, extra: Value) -> Value {
    let mut raw = json!({
        "id": IMPORT, "project_id": PROJECT, "preview_environment_id": PREVIEW, "sources": ["supabase", "vercel"],
        "state": state, "request_cutover": false, "approval_id": null, "error": null, "report": {},
        "created_by": {"type": "token", "id": null, "name": "agent"}, "created_at": "2026-12-13T09:00:00Z",
        "updated_at": "2026-12-13T09:00:00Z", "finished_at": null, "expires_at": null
    });
    raw.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    raw
}

fn created(body: Value) -> Reply {
    (201, vec![], body.to_string())
}

fn held_cutover() -> Reply {
    let approval = json!({"id": APPROVAL, "workspace_id": "w", "status": "pending", "action": "migration.cutover",
        "resource": {"project_id": PROJECT, "project_name": "shop", "environment_id": "e",
                     "environment_name": "production", "environment_kind": "production", "key": null,
                     "detail": "Import cutover: restore 2 tables (3 rows) into production, import 4 users"},
        "requested_by": {"type": "token", "id": null, "name": "agent"},
        "requested_at": "2026-12-13T09:00:00Z", "expires_at": "2026-12-20T09:00:00Z",
        "decided_by": null, "decided_at": null, "note": null, "reason": null});
    (202, vec![], approval.to_string())
}

fn body(request: &common::Request) -> Value {
    serde_json::from_str(&request.body).unwrap()
}

#[track_caller]
fn no_secrets(text: &str) {
    for secret in ["SECRET", TOKEN] {
        assert!(!text.contains(secret), "a secret was printed: {text}");
    }
}

#[test]
fn supabase_import_reads_the_url_from_stdin_follows_it_and_prints_the_report() {
    let mock = Mock::start(vec![
        created(import("queued", json!({"sources": ["supabase"]}))),
        ok(import("importing", json!({"sources": ["supabase"]}))),
        ok(import(
            "ready",
            json!({"sources": ["supabase"], "report": report(),
                                  "expires_at": "2026-12-20T09:00:00Z"}),
        )),
    ]);
    let sb = mock.sandbox();
    let out = sb.run(
        &["--project", PROJECT, "--reason", "move off supabase", "import", "supabase", "--wait", "--interval", "10ms"],
        &format!("{DB_URL}\n"),
    );
    out.expect(0);
    let reqs = mock.requests();
    assert_eq!(reqs.len(), 3);
    assert!(reqs[0].line.starts_with(&format!("POST /v1/projects/{PROJECT}/imports ")), "{}", reqs[0].line);
    assert_eq!(reqs[0].header("x-change-reason"), Some("move off supabase"));
    assert_eq!(body(&reqs[0]), json!({"supabase": {"database_url": DB_URL}, "request_cutover": false}));
    assert!(reqs[1].line.starts_with(&format!("GET /v1/imports/{IMPORT} ")));
    let all = out.all_output();
    for want in [
        "state        ready",
        "Database (restored): 1 of 2 tables imported, 3 rows",
        "table public.scores failed: type \"positive\" does not exist",
        "Extensions: pgcrypto installed, uuid-ossp not allowed",
        "RLS: 1 policies on 1 tables NOT carried over",
        "public.profiles own_profile (SELECT to authenticated) using (id = auth.uid())",
        "Users: 5 at the source, 4 come along, 1 with a password, 3 sessions",
        "switch on sign-in with google before the cutover, callback https://acme.example.com/callback",
        "4 of 5 users, 1 with a password. skipped: duplicate_email 1.",
        "API_KEY",
        "preview, staged",
        "app.example.com",
        "Service web: created (builder nextjs)",
        "Verification: FAILED",
        "Production is unchanged",
        &format!("import cutover {IMPORT}"),
    ] {
        assert!(all.contains(want), "{want:?} missing:\n{all}");
    }
    no_secrets(&all);
}

#[test]
fn agent_mode_vercel_import_stops_held_for_approval_with_exit_10() {
    let held = import(
        "awaiting_approval",
        json!({"sources": ["vercel"], "request_cutover": true,
                                                   "approval_id": APPROVAL, "report": report()}),
    );
    let mock = Mock::start(vec![created(import("queued", json!({"sources": ["vercel"]}))), ok(held.clone())]);
    let sb = mock.sandbox().with("OXA_VERCEL_TOKEN", VERCEL_TOKEN);
    let out = sb.run(
        &[
            "--project",
            PROJECT,
            "import",
            "vercel",
            "my-app",
            "--team",
            "team_1",
            "--request-cutover",
            "--wait",
            "--interval",
            "10ms",
        ],
        "",
    );
    out.expect(10);
    let reqs = mock.requests();
    assert_eq!(
        body(&reqs[0]),
        json!({"vercel": {"token": VERCEL_TOKEN, "project": "my-app", "team_id": "team_1"}, "request_cutover": true})
    );
    let all = out.all_output();
    assert!(all.contains("NOT cut over yet") && all.contains(APPROVAL), "{all}");
    assert!(all.contains("approvals wait"), "{all}");
    no_secrets(&all);

    // --json: the import on stdout, still exit 10.
    let mock = Mock::start(vec![created(import("queued", json!({}))), ok(held)]);
    let sb = mock.sandbox().with("OXA_VERCEL_TOKEN", VERCEL_TOKEN);
    let out =
        sb.run(&["--json", "--project", PROJECT, "import", "vercel", "my-app", "--wait", "--interval", "10ms"], "");
    out.expect(10);
    assert_eq!(out.json()["approval_id"], APPROVAL);
    no_secrets(&out.all_output());
}

#[test]
fn secrets_are_never_arguments_and_bad_ones_are_not_echoed() {
    let mock = Mock::start(vec![]);
    let sb = mock.sandbox();
    // There is no flag for the secret itself.
    let out = sb.run(&["--project", PROJECT, "import", "supabase", "--database-url", DB_URL], "");
    out.expect(2);
    let out = sb.run(&["--project", PROJECT, "import", "vercel", "my-app", "--token", VERCEL_TOKEN], "");
    out.expect(2);
    // Two secrets cannot both come from stdin.
    let out = sb.run(&["--project", PROJECT, "import", "supabase", "--vercel", "my-app", "--no-wait"], DB_URL);
    out.expect(2);
    assert!(out.stderr.contains("OXA_VERCEL_TOKEN"), "{}", out.stderr);
    no_secrets(&out.all_output());
    // A malformed connection string or token is refused without showing it.
    let out = sb.run(&["--project", PROJECT, "import", "supabase", "--no-wait"], "mysql://u:SECRET@h/db\n");
    out.expect(5);
    assert!(out.stderr.contains("postgresql://"), "{}", out.stderr);
    no_secrets(&out.all_output());
    let sb = sb.with("OXA_VERCEL_TOKEN", "SECRET with spaces");
    let out = sb.run(&["--project", PROJECT, "import", "vercel", "my-app", "--no-wait"], "");
    out.expect(5);
    no_secrets(&out.all_output());
    let out = sb.run(&["--project", PROJECT, "import", "vercel", "my app", "--no-wait"], "");
    out.expect(5);
    assert_eq!(mock.requests().len(), 0, "nothing was sent");
}

#[test]
fn status_shows_the_newest_import_and_its_report() {
    let page = json!({"data": [import("ready", json!({"report": report(), "request_cutover": true}))],
                      "next_cursor": null});
    let mock = Mock::start(vec![ok(page), ok(import("cutting_over", json!({"report": report()})))]);
    let sb = mock.sandbox();
    let out = sb.run(&["--project", PROJECT, "import", "status"], "");
    out.expect(0);
    let reqs = mock.requests();
    assert!(reqs[0].line.starts_with(&format!("GET /v1/projects/{PROJECT}/imports?limit=1 ")), "{}", reqs[0].line);
    let all = out.all_output();
    for want in [
        "Users: 5 at the source",
        "RLS: 1 policies",
        "Variables: 2",
        "Domains: 2",
        "Extensions: ",
        "Agent mode did not ask for the cutover: the verification failed",
    ] {
        assert!(all.contains(want), "{want:?} missing:\n{all}");
    }
    let out = sb.run(&["import", "status", IMPORT], "");
    out.expect(0);
    assert!(out.all_output().contains("writing production"), "{}", out.all_output());
}

#[test]
fn cutover_is_held_for_approval_never_done() {
    let mock = Mock::start(vec![held_cutover(), problem(409, "import_not_ready")]);
    let sb = mock.sandbox();
    let out = sb.run(&["--reason", "go live", "import", "cutover", IMPORT], "");
    out.expect(10);
    let reqs = mock.requests();
    assert!(reqs[0].line.starts_with(&format!("POST /v1/imports/{IMPORT}/cutover ")), "{}", reqs[0].line);
    assert_eq!(reqs[0].header("x-change-reason"), Some("go live"));
    assert_eq!(reqs[0].body, "", "the sessions come along when nothing is said");
    let all = out.all_output();
    for want in [
        "held cutover of import",
        APPROVAL,
        "Nothing was written to production yet",
        "approvals wait",
        "restore 2 tables",
    ] {
        assert!(all.contains(want), "{want:?} missing:\n{all}");
    }
    assert!(!all.contains("ok ") && !all.contains("completed"), "{all}");
    let out = sb.run(&["import", "cutover", IMPORT], "");
    out.expect(5);
    assert!(out.stderr.contains("import status"), "{}", out.stderr);

    let mock = Mock::start(vec![held_cutover()]);
    let out = mock.sandbox().run(&["--json", "import", "cutover", IMPORT, "--no-sessions"], "");
    out.expect(10);
    assert_eq!(out.json()["action"], "migration.cutover");
    assert_eq!(body(&mock.requests()[0]), json!({"sessions": false}));
}

#[test]
fn a_connection_that_is_kept_for_the_sessions_is_shown_and_can_be_erased() {
    let completed = |kept: Value, erased: Value, by: Value| {
        let looks = json!({"source_kept_until": kept, "source_erased_at": erased, "ended_by": by,
                           "silent_since": null, "renewed": 2, "ended": 1});
        let sessions = json!({"wanted": true, "users": 2, "written": 3, "left": {}, "looks": looks});
        import("completed", json!({"report": {"cutover": {"sessions": sessions}}}))
    };
    let kept = completed(json!("2026-12-26T09:00:00Z"), Value::Null, Value::Null);
    let erased = completed(Value::Null, json!("2026-12-25T10:00:00Z"), json!("admin"));
    let mock = Mock::start(vec![
        ok(kept.clone()),
        ok(kept.clone()),
        ok(kept),
        (204, vec![], String::new()),
        ok(erased),
        ok(import("ready", json!({}))),
        problem(409, "conflict"),
    ]);
    let sb = mock.sandbox();
    let out = sb.run(&["import", "status", IMPORT], "");
    out.expect(0);
    let all = out.all_output();
    for want in ["sessions   3 of 2 users", "read once a minute until", &format!("import disconnect {IMPORT}")] {
        assert!(all.contains(want), "{want:?} missing:\n{all}");
    }

    // Without a terminal it asks for --yes, and sends nothing but the question what there is.
    let out = sb.run(&["import", "disconnect", IMPORT], "");
    out.expect(2);
    assert_eq!(mock.requests().len(), 2);
    let out = sb.run(&["--reason", "all moved", "import", "disconnect", IMPORT, "--yes"], "");
    out.expect(0);
    assert!(out.all_output().contains("keeps no connection to its source"), "{}", out.all_output());
    let reqs = mock.requests();
    assert!(reqs[3].line.starts_with(&format!("DELETE /v1/imports/{IMPORT}/source ")), "{}", reqs[3].line);
    assert_eq!(reqs[3].header("x-change-reason"), Some("all moved"));

    let out = sb.run(&["import", "disconnect", IMPORT, "--yes"], "");
    out.expect(5);
    assert!(out.stderr.contains("import cancel"), "{}", out.stderr);
}

#[test]
fn mcp_migration_tools_hold_the_cutover_and_never_return_secrets() {
    let mock = Mock::start(vec![
        created(import("queued", json!({}))),
        ok(import("awaiting_approval", json!({"approval_id": APPROVAL, "report": report(), "request_cutover": true}))),
        held_cutover(),
    ]);
    let sb = mock.sandbox().with("OXA_SUPABASE_DATABASE_URL", DB_URL);
    let mut client = McpClient::start(&sb);
    client.initialize("2025-06-18");
    let tools = client.request("tools/list", json!({}));
    let names: Vec<&str> =
        tools["result"]["tools"].as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
    for name in ["migration_import", "migration_status", "migration_cutover"] {
        assert!(names.contains(&name), "{name}: {names:?}");
    }

    let result = client.call(
        "migration_import",
        json!({"sources": ["supabase", "vercel"], "vercel_project": "my-app", "vercel_token": VERCEL_TOKEN,
               "project": PROJECT, "wait_seconds": 0, "reason": "agent import"}),
    );
    let value = structured(&result);
    assert_eq!(value["status"], "in_progress", "{value}");
    assert!(value["message"].as_str().unwrap().contains("migration_status"));

    let result = client.call("migration_status", json!({"import": IMPORT}));
    let value = structured(&result);
    assert_eq!(value["status"], "held_for_approval", "{value}");
    assert_eq!(value["applied_to_production"], false);
    assert_eq!(value["approval_id"], APPROVAL);
    assert!(value["summary"].to_string().contains("RLS: 1 policies"));

    let result = client.call("migration_cutover", json!({"import": IMPORT, "sessions": false}));
    let value = structured(&result);
    assert_eq!(value["status"], "held_for_approval");
    assert_eq!(value["applied"], false);
    assert!(value["message"].as_str().unwrap().contains("NOT cut over yet"));

    let (_, transcript) = client.close();
    no_secrets(&transcript);
    let reqs = mock.requests();
    assert_eq!(reqs.len(), 3);
    let sent = body(&reqs[0]);
    assert_eq!(sent["supabase"]["database_url"], DB_URL, "the URL came from the server's environment");
    assert_eq!(sent["vercel"]["token"], VERCEL_TOKEN);
    assert_eq!(sent["request_cutover"], true, "agent mode by default");
    assert_eq!(reqs[0].header("x-change-reason"), Some("agent import"));
    assert!(reqs[2].line.starts_with(&format!("POST /v1/imports/{IMPORT}/cutover ")));
    assert_eq!(body(&reqs[2]), json!({"sessions": false}));
}

#[test]
fn biome_import_sends_the_app_and_ledger_and_reads_the_url_from_the_environment() {
    let mock = Mock::start(vec![created(import("queued", json!({"sources": ["biome"]})))]);
    let sb = mock.sandbox().with("OXA_BIOME_DATABASE_URL", DB_URL);
    let out =
        sb.run(&["--project", PROJECT, "import", "biome", "--app", "SHOP", "--ledger", "credits", "--no-wait"], "");
    out.expect(0);
    let reqs = mock.requests();
    assert_eq!(
        body(&reqs[0]),
        json!({"biome": {"database_url": DB_URL, "app": "SHOP", "ledger": "credits"}, "request_cutover": false})
    );
    no_secrets(&out.all_output());
    // Checked before any request.
    let bad = sb.run(&["--project", PROJECT, "import", "biome", "--app", "shop"], "");
    bad.expect(2);
    assert_eq!(mock.requests().len(), 1);
}
