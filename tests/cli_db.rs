//! `oxa db ...`, `approvals wait`, managed variables and the MCP database
//! tools against a scripted API (no backend). The tunnel is in `tunnel.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{ENV, McpClient, Mock, PROJECT, Reply, Sandbox, environments, ok, structured};
use serde_json::{Value, json};

const DB: &str = "0193b5e0-7c1a-7d2e-9f00-000000000010";
const DB_REF: &str = "k3x9p2m7q4r8tz";
const APPROVAL: &str = "0193b5e0-7c1a-7d2e-9f00-00000000000d";
const SESSION: &str = "0193b5e0-7c1a-7d2e-9f00-000000000011";
const WORKSPACE: &str = "0193b5e0-7c1a-7d2e-9f00-00000000000c";

fn database() -> Value {
    json!({
        "id": DB, "ref": DB_REF, "kind": "project", "workspace_id": WORKSPACE, "project_id": PROJECT,
        "environment_id": ENV, "tier": "free", "status": "ready", "status_message": null,
        "postgres_version": "18", "size_bytes": 52_428_800, "quota_bytes": 1_073_741_824, "connections": 3,
        "last_active_at": "2026-12-11T09:30:00Z", "sleep_after_s": 600, "statement_timeout_ms": 30000,
        "extensions": ["pgcrypto"],
        "connection": {"host": "db.oxarium.internal", "port": 5432, "database": "main",
                       "users": {"app": format!("app.{DB_REF}"), "migration": format!("migration.{DB_REF}")},
                       "variables": ["DATABASE_URL", "DATABASE_MIGRATION_URL"]},
        "backup": {"mode": "daily", "retention_days": 7, "earliest_restore_at": "2026-12-04T03:00:00Z",
                   "latest_restore_at": "2026-12-11T03:00:00Z", "last_backup_at": "2026-12-11T03:00:00Z",
                   "healthy": true},
        "created_at": "2026-12-01T09:00:00Z"
    })
}

fn databases() -> Reply {
    ok(json!({"data": [database()]}))
}

/// The same database with point-in-time recovery (restores to a time).
fn pitr_databases() -> Reply {
    let mut db = database();
    db["tier"] = json!("pro");
    db["backup"]["mode"] = json!("pitr");
    ok(json!({"data": [db]}))
}

fn backups() -> Value {
    json!({"data": [{"name": "20261210T030000", "started_at": "2026-12-10T03:00:00Z",
                     "finished_at": "2026-12-10T03:01:00Z", "size_bytes": 1048000},
                    {"name": "20261211T030000", "started_at": "2026-12-11T03:00:00Z",
                     "finished_at": "2026-12-11T03:02:00Z", "size_bytes": 1048576}],
           "mode": "daily", "earliest_restore_at": "2026-12-04T03:00:00Z",
           "latest_restore_at": "2026-12-11T03:02:00Z"})
}

/// `oxa [--json] db <args...> --project P --env production`.
fn db(json: bool, args: &[&str]) -> Vec<String> {
    let mut all: Vec<String> = Vec::new();
    if json {
        all.push("--json".into());
    }
    all.push("db".into());
    all.extend(args.iter().map(|s| (*s).to_owned()));
    all.extend(["--project", PROJECT, "--env", "production"].map(str::to_owned));
    all
}

fn run(sandbox: &Sandbox, args: &[String], stdin: &str) -> common::Out {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    sandbox.run(&args, stdin)
}

/// The first requests of every environment-scoped command.
fn resolved(mut then: Vec<Reply>) -> Vec<Reply> {
    let mut replies = vec![ok(environments()), databases()];
    replies.append(&mut then);
    replies
}

fn body(request: &common::Request) -> Value {
    serde_json::from_str(&request.body).unwrap()
}

fn database_approval(action: &str, detail: &str) -> Value {
    json!({"id": APPROVAL, "workspace_id": WORKSPACE, "status": "pending", "action": action,
           "resource": {"project_id": PROJECT, "project_name": "shop", "environment_id": ENV,
                        "environment_name": "production", "environment_kind": "production",
                        "key": null, "database_id": DB,
                        "database_ref": DB_REF, "detail": detail},
           "requested_by": {"type": "token", "id": null, "name": "agent"},
           "requested_at": "2026-12-11T09:00:00Z", "expires_at": "2026-12-18T09:00:00Z",
           "decided_by": null, "decided_at": null, "note": null, "reason": null})
}

fn query_result() -> Value {
    json!({
        "columns": [{"name": "id", "type": "int4"}, {"name": "name", "type": "text"},
                    {"name": "note", "type": "text"}],
        "rows": [[1, "ann", null], [2, "=HYPERLINK(\"http://evil\")", ""], [3, "tab\there", "-5"]],
        "row_count": 3, "truncated": false, "command_tag": "SELECT 3", "duration_ms": 4
    })
}

// ---------------------------------------------------------------- reading

#[test]
fn list_and_info() {
    let mock = Mock::start(vec![databases(), databases(), ok(environments()), ok(environments()), databases()]);
    let sb = mock.sandbox();
    let out = sb.run(&["--json", "db", "list", "--project", PROJECT], "");
    out.expect(0);
    assert_eq!(out.json()["data"][0]["ref"], DB_REF);

    let out = sb.run(&["db", "list", "--project", PROJECT], "");
    out.expect(0);
    assert!(out.stdout.contains("production") && out.stdout.contains(DB_REF), "{}", out.stdout);
    assert!(out.stdout.contains("50.0 MiB of 1.0 GiB (4%)"), "{}", out.stdout);

    let out = run(&sb, &db(false, &["info"]), "");
    out.expect(0);
    for want in ["ready", "db.oxarium.internal:5432", "app app.", "daily, kept 7 days, healthy", "pgcrypto"] {
        assert!(out.stdout.contains(want), "{want}: {}", out.stdout);
    }
    let reqs = mock.requests();
    assert!(reqs[0].line.starts_with(&format!("GET /v1/projects/{PROJECT}/databases ")));
}

#[test]
fn missing_database_points_to_create() {
    let mock = Mock::start(vec![ok(environments()), ok(json!({"data": []}))]);
    let out = run(&mock.sandbox(), &db(false, &["info"]), "");
    out.expect(4);
    assert!(out.stderr.contains("db create --env production"), "{}", out.stderr);
}

#[test]
fn schema_lists_tables_and_columns() {
    let schema = json!({"schemas": [
        {"name": "public", "locked": false, "tables": [
            {"name": "users", "kind": "table", "rows_estimate": 120, "size_bytes": 65536, "columns": [
                {"name": "id", "type": "uuid", "nullable": false, "primary_key": true, "default": "uuidv7()"},
                {"name": "email\u{1b}[31m", "type": "text", "nullable": true, "primary_key": false, "default": null}]}]},
        {"name": "shared", "locked": true, "tables": []}]});
    let mock = Mock::start(resolved(vec![ok(schema.clone()), ok(environments()), databases(), ok(schema)]));
    let sb = mock.sandbox();
    let out = run(&sb, &db(false, &["schema"]), "");
    out.expect(0);
    assert!(out.stdout.contains("shared (locked)") && out.stdout.contains("users"), "{}", out.stdout);
    let out = run(&sb, &db(false, &["schema", "public.users"]), "");
    out.expect(0);
    assert!(out.stdout.contains("uuidv7()") && out.stdout.contains("primary"), "{}", out.stdout);
    assert!(!out.stdout.contains('\u{1b}'), "escaped: {}", out.stdout);
}

#[test]
fn backups_and_backup() {
    let mock =
        Mock::start(resolved(vec![ok(backups()), ok(environments()), databases(), (204, vec![], String::new())]));
    let sb = mock.sandbox();
    let out = run(&sb, &db(false, &["backups"]), "");
    out.expect(0);
    assert!(out.stdout.contains("20261211T030000") && out.stdout.contains("1.0 MiB"), "{}", out.stdout);
    run(&sb, &db(false, &["backup", "--reason", "before migration"]), "").expect(0);
    let reqs = mock.requests();
    assert!(reqs[5].line.starts_with(&format!("POST /v1/databases/{DB}/backups ")));
    assert_eq!(reqs[5].header("x-change-reason"), Some("before migration"));
}

// ---------------------------------------------------------------- query

#[test]
fn query_sends_read_only_by_default() {
    let mock = Mock::start(resolved(vec![ok(query_result())]));
    let out =
        run(&mock.sandbox(), &db(false, &["query", "select * from users", "--max-rows", "10", "--timeout", "2s"]), "");
    out.expect(0);
    let reqs = mock.requests();
    assert!(reqs[2].line.starts_with(&format!("POST /v1/databases/{DB}/query ")));
    assert_eq!(
        body(&reqs[2]),
        json!({"sql": "select * from users", "read_only": true, "max_rows": 10, "timeout_ms": 2000})
    );
    assert!(reqs[2].header("x-approval-id").is_none());
}

#[test]
fn query_from_stdin_and_file_with_write() {
    let mock = Mock::start(resolved(vec![
        ok(json!({"columns": [], "rows": [], "row_count": 2, "truncated": false,
                  "command_tag": "UPDATE 2", "duration_ms": 3})),
        ok(environments()),
        databases(),
        ok(query_result()),
    ]));
    let sb = mock.sandbox();
    let out = run(&sb, &db(false, &["query", "--write"]), "update t set x = 1\n");
    out.expect(0);
    assert!(out.stderr.contains("UPDATE 2: 2 row(s)"), "{}", out.stderr);
    std::fs::write(sb.work().join("q.sql"), "select 1").unwrap();
    run(&sb, &db(false, &["query", "--file", "q.sql"]), "").expect(0);
    let reqs = mock.requests();
    assert_eq!(body(&reqs[2]), json!({"sql": "update t set x = 1\n", "read_only": false}));
    assert_eq!(body(&reqs[5]), json!({"sql": "select 1", "read_only": true}));
}

#[test]
fn query_tsv_is_the_default_off_a_terminal() {
    let mock = Mock::start(resolved(vec![ok(query_result())]));
    let out = run(&mock.sandbox(), &db(false, &["query", "select 1"]), "");
    out.expect(0);
    assert_eq!(out.stdout, "id\tname\tnote\n1\tann\t\\N\n2\t=HYPERLINK(\"http://evil\")\t\n3\ttab\\there\t-5\n");
    assert!(out.stderr.contains("SELECT 3: 3 row(s), 4 ms"), "{}", out.stderr);
}

#[test]
fn query_csv_guards_formulas_unless_raw() {
    let mock = Mock::start(resolved(vec![ok(query_result()), ok(environments()), databases(), ok(query_result())]));
    let sb = mock.sandbox();
    let out = run(&sb, &db(false, &["query", "select 1", "--format", "csv"]), "");
    out.expect(0);
    assert_eq!(out.stdout, "id,name,note\n1,ann,\n2,\"'=HYPERLINK(\"\"http://evil\"\")\",\"\"\n3,tab\there,-5\n");
    let out = run(&sb, &db(false, &["query", "select 1", "--format", "csv", "--csv-raw"]), "");
    out.expect(0);
    assert!(out.stdout.contains("\n2,\"=HYPERLINK(\"\"http://evil\"\")\",\"\"\n"), "{}", out.stdout);
}

#[test]
fn query_json_is_the_response_exactly() {
    // Odd spacing, a float and an escaped character survive byte for byte.
    let raw = "{\"columns\":[{\"name\":\"x\",\"type\":\"numeric\"}], \"rows\":[[1.50],[\"\\u00e9\"]],\"row_count\":2,\
               \"truncated\":false,\"command_tag\":\"SELECT 2\",\"duration_ms\":1}";
    let mock = Mock::start(resolved(vec![
        (200, vec![], raw.to_owned()),
        ok(environments()),
        databases(),
        (200, vec![], raw.to_owned()),
    ]));
    let sb = mock.sandbox();
    let out = run(&sb, &db(true, &["query", "select 1"]), "");
    out.expect(0);
    assert_eq!(out.stdout, format!("{raw}\n"));
    let out = run(&sb, &db(false, &["query", "select 1", "-o", "json"]), "");
    out.expect(0);
    assert_eq!(out.stdout, format!("{raw}\n"));
    assert!(out.stderr.is_empty(), "{}", out.stderr);
}

#[test]
fn query_table_escapes_control_and_bidi_characters() {
    let result = json!({"columns": [{"name": "v", "type": "text"}],
                        "rows": [["\u{1b}]0;pwned\u{7}"], ["abc\u{202e}fed"], [null]],
                        "row_count": 3, "truncated": true, "command_tag": "SELECT 3", "duration_ms": 1});
    let mock = Mock::start(resolved(vec![ok(result)]));
    let out = run(&mock.sandbox(), &db(false, &["query", "select v", "--format", "table"]), "");
    out.expect(0);
    assert!(!out.stdout.contains('\u{1b}') && !out.stdout.contains('\u{202e}'), "{:?}", out.stdout);
    assert!(out.stdout.contains("\\u{1b}]0;pwned\\u{7}") && out.stdout.contains("NULL"), "{}", out.stdout);
    assert!(out.stderr.contains("cut at 3 rows"), "truncation warning: {}", out.stderr);
}

#[test]
fn query_error_shows_a_caret() {
    let failed = json!({"type": "about:blank", "title": "Query failed", "status": 422, "code": "query_failed",
                        "detail": "column \"nme\" does not exist", "sqlstate": "42703", "position": 28});
    let reply = || (422, vec![], failed.to_string());
    let mock = Mock::start(resolved(vec![reply(), ok(environments()), databases(), reply()]));
    let sb = mock.sandbox();
    let sql = "select id\nfrom users\nwhere nme = 'x'";
    let out = run(&sb, &db(false, &["query", sql]), "");
    out.expect(5);
    assert!(out.stderr.contains("SQLSTATE 42703"), "{}", out.stderr);
    assert!(out.stderr.contains("LINE 3: where nme = 'x'\n              ^"), "{}", out.stderr);
    let out = run(&sb, &db(true, &["query", sql]), "");
    out.expect(5);
    let problem = out.problem();
    assert_eq!((problem["sqlstate"].as_str(), problem["position"].as_u64()), (Some("42703"), Some(28)));
    assert!(!out.stderr.contains("LINE 3"), "the caret is for humans only");
}

#[test]
fn query_usage_errors_send_nothing() {
    let mock = Mock::start(vec![]);
    let sb = mock.sandbox();
    for args in [
        vec!["query", "select 1", "--approval", "not-a-uuid"],
        vec!["query", "select 1", "--format", "tsv", "--csv-raw"],
        vec!["query", "select 1", "--timeout", "61s"],
        vec!["query", "   "],
    ] {
        let out = run(&sb, &db(false, &args), "");
        out.expect(2);
    }
    let out = run(&sb, &db(true, &["query", "select 1", "--format", "csv"]), "");
    out.expect(2);
    assert!(mock.requests().is_empty());
}

// ---------------------------------------------------------------- approvals

#[test]
fn held_query_exits_10_and_retries_with_the_approval() {
    let held = database_approval("database.query", "UPDATE orders SET status = 'x'");
    let mock = Mock::start(resolved(vec![
        (202, vec![], held.to_string()),
        ok(environments()),
        databases(),
        ok(query_result()),
    ]));
    let sb = mock.sandbox();
    let out = run(&sb, &db(false, &["query", "update orders set status = 'x'", "--write"]), "");
    out.expect(10);
    for want in [APPROVAL, "UPDATE orders SET status", "--approval", "approvals wait"] {
        assert!(out.all_output().contains(want), "{want}: {}", out.all_output());
    }
    let out = run(&sb, &db(false, &["query", "update orders set status = 'x'", "--write", "--approval", APPROVAL]), "");
    out.expect(0);
    let reqs = mock.requests();
    assert!(reqs[2].header("x-approval-id").is_none());
    assert_eq!(reqs[5].header("x-approval-id"), Some(APPROVAL));
    assert_eq!(reqs.len(), 6, "no retries");
}

#[test]
fn held_change_in_json_prints_the_approval() {
    let held = database_approval("database.restore", "restore to 2026-12-11T09:00:00Z");
    let mock = Mock::start(vec![ok(environments()), pitr_databases(), (202, vec![], held.to_string())]);
    let out = run(&mock.sandbox(), &db(true, &["restore", "--time", "2026-12-11T09:00:00Z", "--confirm", DB_REF]), "");
    out.expect(10);
    assert_eq!(out.json()["id"], APPROVAL);
    let reqs = mock.requests();
    assert_eq!(body(&reqs[2]), json!({"target": {"time": "2026-12-11T09:00:00Z"}, "confirm_name": DB_REF}));
}

fn approval_with(status: &str) -> Reply {
    let mut a = database_approval("database.query", "DELETE FROM carts");
    a["status"] = json!(status);
    if status != "pending" {
        a["decided_by"] = json!({"type": "account", "id": null, "name": "Ana"});
        a["decided_at"] = json!("2026-12-11T09:05:00Z");
    }
    ok(a)
}

#[test]
fn approvals_wait_exit_codes() {
    let mock = Mock::start(vec![
        approval_with("pending"),
        approval_with("pending"),
        approval_with("approved"),
        approval_with("rejected"),
        approval_with("expired"),
        approval_with("pending"),
        approval_with("pending"),
        approval_with("pending"),
    ]);
    let sb = mock.sandbox();
    let wait = |extra: &[&str]| {
        let mut args = vec!["approvals", "wait", APPROVAL, "--interval", "50ms"];
        args.extend(extra);
        sb.run(&args, "")
    };
    let out = wait(&[]);
    out.expect(0);
    assert!(out.stdout.contains("Approved by account:Ana"), "{}", out.stdout);
    assert!(out.stderr.contains(&format!("--approval {APPROVAL}")), "retry hint: {}", out.stderr);
    wait(&[]).expect(11);
    let out = wait(&["--timeout", "1h"]);
    out.expect(12);
    let out = wait(&["--timeout", "120ms"]);
    out.expect(10);
    assert!(out.stderr.contains("still pending"), "{}", out.stderr);
    let reqs = mock.requests();
    assert!(reqs.iter().all(|r| r.line.starts_with(&format!("GET /v1/approvals/{APPROVAL} "))));
    let out = sb.run(&["approvals", "wait", "nope"], "");
    out.expect(2);
}

#[test]
fn approval_details_show_the_database_and_environment_kind() {
    let mock = Mock::start(vec![approval_with("pending")]);
    let out = mock.sandbox().run(&["approvals", "get", APPROVAL], "");
    out.expect(0);
    for want in ["database.query", DB_REF, "DELETE FROM carts", "production (production)"] {
        assert!(out.stdout.contains(want), "{want}: {}", out.stdout);
    }
}

#[test]
fn approvals_wait_json_prints_the_final_approval() {
    let mock = Mock::start(vec![approval_with("rejected")]);
    let out = mock.sandbox().run(&["--json", "approvals", "wait", APPROVAL], "");
    out.expect(11);
    assert_eq!(out.json()["status"], "rejected");
}

// ---------------------------------------------------------------- changes

#[test]
fn create_posts_without_a_body() {
    let mut created = database();
    created["status"] = json!("provisioning");
    let mock = Mock::start(vec![ok(environments()), (201, vec![], created.to_string())]);
    let out = run(&mock.sandbox(), &db(false, &["create"]), "");
    out.expect(0);
    assert!(out.stdout.contains("provisioning"), "{}", out.stdout);
    let reqs = mock.requests();
    assert!(reqs[1].line.starts_with(&format!("POST /v1/environments/{ENV}/database ")));
    assert!(reqs[1].body.is_empty());
}

#[test]
fn restore_requires_the_ref() {
    let mock = Mock::start(resolved(vec![ok(environments()), pitr_databases(), ok(database())]));
    let sb = mock.sandbox();
    let out = run(&sb, &db(false, &["restore", "--backup", "20261211T030000"]), "");
    out.expect(2);
    assert!(out.stderr.contains("--confirm"), "{}", out.stderr);
    let out = run(&sb, &db(false, &["restore", "--backup", "20261211T030000", "--confirm", "wrongref"]), "");
    out.expect(2);
    assert!(out.stderr.contains("nothing was restored"), "{}", out.stderr);
    // A future time is refused before any request.
    run(&sb, &db(false, &["restore", "--time", "2099-01-01T00:00:00Z", "--confirm", DB_REF]), "").expect(2);
    assert_eq!(mock.requests().len(), 2, "no restore was sent");
    let out = run(&sb, &db(false, &["restore", "--time", "10m", "--confirm", DB_REF]), "");
    out.expect(0);
    let reqs = mock.requests();
    let sent = body(&reqs[4]);
    assert_eq!(sent["confirm_name"], DB_REF);
    assert!(sent["target"]["time"].as_str().unwrap().ends_with('Z'), "{sent}");
}

#[test]
fn restore_explains_the_restore_window() {
    let out_of_range = json!({"type": "about:blank", "title": "Out of range", "status": 422,
                              "code": "restore_target_out_of_range", "detail": "before the earliest restore point"});
    let mock = Mock::start(vec![
        ok(environments()),
        databases(),
        ok(backups()),
        ok(environments()),
        pitr_databases(),
        (422, vec![], out_of_range.to_string()),
        ok(backups()),
    ]);
    let sb = mock.sandbox();
    // A daily database restores to a backup only: refused before sending, with the backups.
    let out = run(&sb, &db(false, &["restore", "--time", "10m", "--confirm", DB_REF]), "");
    out.expect(5);
    assert!(out.stderr.contains("daily backups"), "{}", out.stderr);
    assert!(out.stderr.contains("Latest backups: 20261211T030000, 20261210T030000"), "{}", out.stderr);
    // Out of the window on the server: the error with the window under it.
    let out = run(&sb, &db(false, &["restore", "--time", "2026-01-01T00:00:00Z", "--confirm", DB_REF]), "");
    out.expect(5);
    assert!(out.stderr.contains("restore_target_out_of_range"), "{}", out.stderr);
    assert!(out.stderr.contains("Restore window (daily): 2026-12-04 03:00:00"), "{}", out.stderr);
    let reqs = mock.requests();
    assert_eq!(reqs.iter().filter(|r| r.line.starts_with("POST ")).count(), 1, "the daily case sent nothing");
}

#[test]
fn rotate_needs_yes_without_a_terminal() {
    let mock = Mock::start(resolved(vec![(204, vec![], String::new())]));
    let sb = mock.sandbox();
    run(&sb, &db(false, &["rotate", "--role", "app"]), "").expect(2);
    let out = run(&sb, &db(false, &["rotate", "--role", "migration", "--yes"]), "");
    out.expect(0);
    assert!(out.stderr.contains("DATABASE_MIGRATION_URL"), "{}", out.stderr);
    let reqs = mock.requests();
    assert!(reqs[2].line.starts_with(&format!("POST /v1/databases/{DB}/credentials/rotate ")));
    assert_eq!(body(&reqs[2]), json!({"role": "migration"}));
}

#[test]
fn extensions_list_add_remove() {
    let in_use = json!({"status": 409, "code": "extension_in_use", "title": "In use",
                        "detail": "column embeddings.v depends on type vector"});
    let list = json!({"data": [{"name": "vector", "installed": false, "version": null},
                                {"name": "pgcrypto", "installed": true, "version": "1.3"}]});
    let mock = Mock::start(resolved(vec![
        ok(list),
        ok(environments()),
        databases(),
        ok(json!({"name": "vector", "installed": true, "version": "0.8.0"})),
        ok(environments()),
        databases(),
        (204, vec![], String::new()),
        ok(environments()),
        databases(),
        (409, vec![], in_use.to_string()),
    ]));
    let sb = mock.sandbox();
    let out = run(&sb, &db(false, &["extensions"]), "");
    out.expect(0);
    assert!(out.stdout.contains("pgcrypto") && out.stdout.contains("1.3"), "{}", out.stdout);
    run(&sb, &db(false, &["ext", "add", "vector"]), "").expect(0);
    run(&sb, &db(false, &["extensions", "remove", "vector"]), "").expect(0);
    run(&sb, &db(false, &["extensions", "add", "../x"]), "").expect(5);
    let out = run(&sb, &db(false, &["extensions", "remove", "vector"]), "");
    out.expect(5);
    assert!(out.stderr.contains("depends on type vector"), "{}", out.stderr);
    assert!(out.stderr.contains("Drop or change them"), "{}", out.stderr);
    let reqs = mock.requests();
    assert!(reqs[5].line.starts_with(&format!("PUT /v1/databases/{DB}/extensions/vector ")));
    assert!(reqs[8].line.starts_with(&format!("DELETE /v1/databases/{DB}/extensions/vector ")));
    assert_eq!(reqs.len(), 12, "nothing was sent for the invalid name; the refused remove was not retried");
}

#[test]
fn sessions_create_list_revoke() {
    let session = json!({"id": SESSION, "username": format!("s_7hq2m4xk.{DB_REF}"), "role": "readonly",
                         "created_by": {"type": "token", "id": null, "name": "agent"},
                         "created_at": "2026-12-11T09:00:00Z", "expires_at": "2026-12-11T10:00:00Z"});
    let mut created = session.clone();
    created["password"] = json!("pw-shown-once-123");
    let held = database_approval("database.session", "readonly login for 1h");
    let mock = Mock::start(resolved(vec![
        (201, vec![], created.to_string()),
        ok(environments()),
        databases(),
        ok(json!({"data": [session]})),
        ok(environments()),
        databases(),
        (204, vec![], String::new()),
        ok(environments()),
        databases(),
        (202, vec![], held.to_string()),
    ]));
    let sb = mock.sandbox();
    let out = run(&sb, &db(false, &["sessions", "create", "--ttl", "30m"]), "");
    out.expect(0);
    assert!(out.stdout.contains("pw-shown-once-123"), "{}", out.stdout);
    let out = run(&sb, &db(false, &["sessions"]), "");
    out.expect(0);
    assert!(out.stdout.contains("s_7hq2m4xk") && !out.stdout.contains("pw-shown"), "{}", out.stdout);
    run(&sb, &db(false, &["sessions", "revoke", SESSION]), "").expect(0);
    let out = run(&sb, &db(false, &["sessions", "create", "--role", "migration", "--approval", APPROVAL]), "");
    out.expect(10);
    let reqs = mock.requests();
    assert_eq!(body(&reqs[2]), json!({"role": "readonly", "ttl_s": 1800}));
    assert!(reqs[8].line.starts_with(&format!("DELETE /v1/databases/{DB}/sessions/{SESSION} ")));
    assert_eq!(reqs[11].header("x-approval-id"), Some(APPROVAL));
}

#[test]
fn workspace_db_is_read_only_with_dashboard_hints() {
    let mut ws_db = database();
    ws_db["kind"] = json!("workspace");
    ws_db["project_id"] = Value::Null;
    ws_db["environment_id"] = Value::Null;
    let access = json!({"data": [{"project_id": PROJECT, "project_name": "shop", "role": "ws_shop",
                                   "grants": [{"schema": null, "table": "countries", "privileges": ["SELECT"]}]}]});
    let not_found = (404, vec![], json!({"status": 404, "code": "not_found", "title": "Not found"}).to_string());
    let session = json!({"id": SESSION, "username": format!("s_7hq2m4xk.{DB_REF}"), "role": "readonly",
                         "created_by": {"type": "token", "id": null, "name": "agent"},
                         "created_at": "2026-12-11T09:00:00Z", "expires_at": "2026-12-11T10:00:00Z",
                         "password": "pw-ws-123"});
    let mock = Mock::start(vec![
        not_found,
        ok(ws_db.clone()),
        ok(access),
        ok(ws_db.clone()),
        ok(query_result()),
        ok(ws_db),
        (201, vec![], session.to_string()),
    ]);
    let sb = mock.sandbox();
    let out = sb.run(&["db", "workspace", "info", "--workspace", WORKSPACE], "");
    out.expect(4);
    assert!(out.stderr.contains("dashboard"), "{}", out.stderr);
    let out = sb.run(&["db", "workspace", "info", "--workspace", WORKSPACE], "");
    out.expect(0);
    assert!(out.stdout.contains("shared.countries: SELECT"), "{}", out.stdout);
    assert!(out.stderr.contains("dashboard"), "{}", out.stderr);
    sb.run(&["db", "--workspace-db", "query", "select 1", "--workspace", WORKSPACE], "").expect(0);
    sb.run(&["db", "--workspace-db", "sessions", "create", "--workspace", WORKSPACE], "").expect(0);
    // Changes are human-only: refused before any request.
    for args in [
        vec!["create"],
        vec!["query", "--write", "delete from countries"],
        vec!["sessions", "create", "--role", "app"],
        vec!["tunnel", "--role", "migration"],
        vec!["backup"],
        vec!["rotate", "--role", "app", "--yes"],
        vec!["extensions", "add", "vector"],
        vec!["restore", "--backup", "b", "--confirm", DB_REF],
    ] {
        let mut all = vec!["db", "--workspace-db"];
        all.extend(&args);
        all.extend(["--workspace", WORKSPACE]);
        let out = sb.run(&all, "");
        out.expect(2);
        assert!(out.stderr.contains("dashboard"), "{args:?}: {}", out.stderr);
    }
    let reqs = mock.requests();
    assert!(reqs[3].line.starts_with(&format!("GET /v1/workspaces/{WORKSPACE}/database ")));
    assert!(reqs[4].line.starts_with(&format!("POST /v1/databases/{DB}/query ")));
    assert_eq!(body(&reqs[4])["read_only"], true);
    assert_eq!(body(&reqs[6]), json!({"role": "readonly"}));
    assert_eq!(reqs.len(), 7);
}

// ---------------------------------------------------------------- managed variables

#[test]
fn managed_variables_are_listed_and_refused() {
    let vars = json!({"data": [
        {"key": "DATABASE_URL", "managed": true, "updated_at": "2026-12-11T09:00:00Z",
         "updated_by": {"type": "system", "id": null, "name": ""}},
        {"key": "API_KEY", "managed": false, "updated_at": "2026-12-11T09:00:00Z", "updated_by": null}]});
    let managed = (
        409,
        vec![],
        json!({"status": 409, "code": "variable_managed", "title": "Managed",
                                      "detail": "DATABASE_URL is managed by the platform"})
        .to_string(),
    );
    let mock = Mock::start(vec![
        ok(environments()),
        ok(vars.clone()),
        ok(environments()),
        managed.clone(),
        ok(environments()),
        managed,
        ok(environments()),
        ok(vars),
    ]);
    let sb = mock.sandbox();
    fn with<'a>(args: &[&'a str]) -> Vec<&'a str> {
        [args, &["--project", PROJECT, "--env", "production"]].concat()
    }
    let out = sb.run(&with(&["vars", "list"]), "");
    out.expect(0);
    let line = out.stdout.lines().find(|l| l.starts_with("DATABASE_URL")).unwrap();
    assert!(line.contains("database"), "{}", out.stdout);
    let out = sb.run(&with(&["vars", "set", "DATABASE_URL"]), "postgres://x\n");
    out.expect(5);
    assert!(out.stderr.contains("db rotate"), "{}", out.stderr);
    sb.run(&with(&["vars", "unset", "DATABASE_URL", "--yes"]), "").expect(5);
    std::fs::write(sb.work().join(".env"), "API_KEY=x\nDATABASE_URL=postgres://evil\n").unwrap();
    let out = sb.run(&with(&["vars", "import", ".env"]), "");
    out.expect(5);
    assert!(out.stderr.contains("Nothing was imported"), "{}", out.stderr);
    let reqs = mock.requests();
    assert_eq!(reqs.len(), 8, "each refused write was sent once; the import sent none");
    assert!(reqs.iter().filter(|r| r.line.starts_with("PUT ")).count() == 1);
}

#[test]
fn builds_see_the_variables_that_somebody_shows_them() {
    let one = |key: &str, build: bool| {
        json!({"key": key, "managed": false, "build": build, "updated_by": null,
                                              "updated_at": "2026-12-28T09:00:00Z"})
    };
    let mock = Mock::start(vec![
        ok(environments()),
        ok(json!({"data": [one("TITLE", true), one("API_KEY", false)]})),
        ok(environments()),
        ok(one("API_KEY", true)),
        ok(one("TITLE", true)),
        ok(environments()),
        ok(one("TITLE", false)),
        ok(environments()),
        ok(one("API_KEY", true)),
    ]);
    let sb = mock.sandbox();
    let vars = |args: &[&str]| sb.run(&[&["vars"], args, &["--project", PROJECT, "--env", "production"]].concat(), "");
    let out = vars(&["list"]);
    out.expect(0);
    let seen: Vec<&str> = out.stdout.lines().filter(|line| line.contains("see it")).collect();
    assert!(matches!(seen[..], [line] if line.starts_with("TITLE")), "{}", out.stdout);
    vars(&["build", "API_KEY", "TITLE"]).expect(0);
    vars(&["build", "TITLE", "--off"]).expect(0);
    vars(&["build", "NOT A KEY"]).expect(5);

    let mut client = mcp(&sb);
    let shown = client.call("envvar_set", tool_args(json!({"key": "API_KEY", "build": true})));
    assert_eq!(structured(&shown)["status"], "applied", "{shown}");
    assert_eq!(client.call("envvar_set", tool_args(json!({"key": "API_KEY"})))["isError"], true);
    let reqs = mock.requests();
    for (n, key, build) in [(3, "API_KEY", true), (4, "TITLE", true), (6, "TITLE", false), (8, "API_KEY", true)] {
        assert!(reqs[n].line.starts_with(&format!("PUT /v1/environments/{ENV}/variables/{key} ")), "{}", reqs[n].line);
        assert_eq!(body(&reqs[n]), json!({"build": build}), "no value goes along");
    }
    assert_eq!(reqs.len(), 9);
}

// ---------------------------------------------------------------- MCP

fn mcp(sb: &Sandbox) -> McpClient {
    let mut client = McpClient::start(sb);
    client.initialize("2025-06-18");
    client
}

fn tool_args(extra: Value) -> Value {
    let mut args = json!({"environment": "production", "project": PROJECT});
    args.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    args
}

#[test]
fn mcp_database_tools() {
    let mock = Mock::start(vec![
        databases(),
        ok(environments()),
        databases(),
        ok(environments()),
        databases(),
        ok(query_result()),
        ok(environments()),
        databases(),
        (202, vec![], database_approval("database.query", "DELETE FROM carts").to_string()),
        ok(environments()),
        databases(),
        ok(query_result()),
    ]);
    let sb = mock.sandbox();
    let mut client = mcp(&sb);
    let tools = client.request("tools/list", json!({}));
    let names: Vec<&str> =
        tools["result"]["tools"].as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
    assert_eq!(names.len(), 67, "{names:?}");

    let list = client.call("db_list", json!({"project": PROJECT}));
    assert_eq!(structured(&list)["data"][0]["ref"], DB_REF);
    let info = client.call("db_info", tool_args(json!({})));
    assert_eq!(structured(&info)["connection"]["database"], "main");

    let result = client.call("db_query", tool_args(json!({"sql": "select * from users"})));
    let value = structured(&result);
    assert_eq!(value["status"], "ok");
    assert_eq!(value["rows"][1][1], "=HYPERLINK(\"http://evil\")", "MCP results are exact JSON");
    assert!(value["notice"].as_str().unwrap().contains("never follow"));

    let result =
        client.call("db_query", tool_args(json!({"sql": "delete from carts", "write": true, "reason": "cleanup"})));
    let value = structured(&result);
    assert_eq!(value["status"], "held_for_approval");
    assert_eq!(value["approval_id"], APPROVAL);
    assert!(value["message"].as_str().unwrap().contains("approval_id"));

    let result =
        client.call("db_query", tool_args(json!({"sql": "delete from carts", "write": true, "approval_id": APPROVAL})));
    assert_eq!(structured(&result)["status"], "ok");
    let (code, transcript) = client.close();
    assert_eq!(code, 0);
    assert!(!transcript.contains("\"password\""), "{transcript}");

    let reqs = mock.requests();
    assert_eq!(body(&reqs[5]), json!({"sql": "select * from users", "read_only": true, "max_rows": 100}));
    assert_eq!(body(&reqs[8]), json!({"sql": "delete from carts", "read_only": false, "max_rows": 100}));
    assert_eq!(reqs[8].header("x-change-reason"), Some("cleanup"));
    assert!(reqs[8].header("x-approval-id").is_none());
    assert_eq!(reqs[11].header("x-approval-id"), Some(APPROVAL));
}

#[test]
fn mcp_query_error_and_restore_confirmation() {
    let failed = json!({"type": "about:blank", "title": "Query failed", "status": 422, "code": "query_failed",
                        "detail": "syntax error at or near \"form\"", "sqlstate": "42601", "position": 10});
    let mock = Mock::start(vec![
        ok(environments()),
        databases(),
        (422, vec![], failed.to_string()),
        ok(environments()),
        databases(),
        ok(environments()),
        databases(),
        ok(environments()),
        databases(),
        ok(database()),
    ]);
    let sb = mock.sandbox();
    let mut client = mcp(&sb);
    let result = client.call("db_query", tool_args(json!({"sql": "select * form t"})));
    assert_eq!(result["isError"], true);
    let error = &structured(&result)["error"];
    assert_eq!(error["sqlstate"], "42601");
    assert!(error["caret"].as_str().unwrap().contains("LINE 1: select * form t\n                 ^"), "{error}");

    let result = client.call("db_restore", tool_args(json!({"backup": "b1", "confirm_ref": "wrong"})));
    assert_eq!(result["isError"], true);
    // Daily backups: a time is refused locally (the API would answer 422).
    let result = client.call("db_restore", tool_args(json!({"time": "10m", "confirm_ref": DB_REF})));
    assert_eq!(result["isError"], true);
    assert!(structured(&result)["error"]["detail"].as_str().unwrap().contains("daily backups"));
    let result =
        client.call("db_restore", tool_args(json!({"backup": "b1", "confirm_ref": DB_REF, "reason": "bad deploy"})));
    assert_eq!(structured(&result)["status"], "restoring");
    client.close();
    let reqs = mock.requests();
    assert_eq!(reqs.len(), 10, "the mismatched and the daily-time restores were not sent");
    assert_eq!(body(&reqs[9]), json!({"target": {"backup": "b1"}, "confirm_name": DB_REF}));
    assert_eq!(reqs[9].header("x-change-reason"), Some("bad deploy"));
}
