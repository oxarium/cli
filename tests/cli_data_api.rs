//! `oxa data-api ...` and its MCP tools against a scripted API: what they read, and that every change is a request.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{ENV, McpClient, Mock, PROJECT, Reply, ok, problem, structured};
use serde_json::{Value, json};

const APPROVAL: &str = "0193b5e0-7c1a-7d2e-9f00-00000000000d";
const PREVIEW: &str = "0193b5e0-7c1a-7d2e-9f00-000000000020";
const KEY: &str = "oxp_p4k9x2m7qa";
const URL: &str = "https://p4k9x2m7qa.apps.example.com";

fn setting(enabled: bool) -> Value {
    let state = if enabled { "on" } else { "off" };
    json!({
        "project_id": PROJECT, "enabled": enabled,
        "enabled_at": if enabled { json!("2026-12-20T10:00:00Z") } else { Value::Null },
        "enabled_by": if enabled { json!({"type": "account", "id": null, "name": "Ana"}) } else { Value::Null },
        "publishable_key": KEY, "schemas": ["public"], "auto_rls": true, "server_bypasses_rls": true,
        "max_rows": 1000, "anon_exact_count": true,
        "anon_timeout_ms": 2500, "user_timeout_ms": 8000, "server_timeout_ms": 8000,
        "environments": [
            {"environment_id": ENV, "name": "production", "kind": "production", "database_id": "d", "url": URL,
             "state": state, "state_reason": null},
            {"environment_id": PREVIEW, "name": "fix-login", "kind": "preview", "database_id": null, "url": null,
             "state": "no_database", "state_reason": null}]
    })
}

fn advice() -> Value {
    json!({"data": [{"rule": "policy_always_true", "level": "warning", "schema": "public", "object": "orders",
                     "policy": "all\u{1b}[31m", "column": null, "fix": null},
                    {"rule": "policy_column_without_index", "level": "info", "schema": "public", "object": "notes",
                     "policy": "own", "column": "owner",
                     "fix": "CREATE INDEX CONCURRENTLY ON public.notes (owner);"}]})
}

fn objects() -> Value {
    let object = |name: &str, state: &str, reason: Value, anon: Value| {
        json!({"schema": "public", "name": name, "kind": "table", "signature": null, "state": state,
               "reason": reason, "rls": true, "policies": [], "anon": anon, "authenticated": anon})
    };
    json!({"rls_tables": 1, "truncated": false,
           "data": [object("orders", "no_policy", Value::Null, json!(["insert", "select"])),
                    object("logs", "closed", json!("rls_off"), json!([]))]})
}

fn held(detail: &str) -> Reply {
    let approval = json!({
        "id": APPROVAL, "workspace_id": "w", "status": "pending", "action": "data_api.update",
        "resource": {"project_id": PROJECT, "project_name": "shop", "environment_id": ENV,
                     "environment_name": "production", "environment_kind": "production", "key": null,
                     "detail": detail, "data_api": {"enabled": true}},
        "requested_by": {"type": "token", "id": null, "name": "agent"},
        "requested_at": "2026-12-25T09:00:00Z", "expires_at": "2027-01-01T09:00:00Z",
        "decided_by": null, "decided_at": null, "note": null});
    (202, vec![], approval.to_string())
}

fn says_nothing_about_the_server() -> Reply {
    let refused = json!({"type": "about:blank", "title": "Invalid", "status": 422, "code": "validation_failed",
                         "errors": [{"field": "server_bypasses_rls", "code": "required"}]});
    (422, vec![], refused.to_string())
}

fn body(request: &common::Request) -> Value {
    serde_json::from_str(&request.body).unwrap()
}

#[test]
fn show_says_where_it_is_and_what_the_advisor_found() {
    let mock = Mock::start(vec![ok(setting(true)), ok(advice()), ok(setting(true)), ok(advice())]);
    let sb = mock.sandbox();
    let out = sb.run(&["data-api", "show", "--project", PROJECT], "");
    out.expect(0);
    for want in [
        "on since 2026-12-20 10:00:00 UTC, by Ana",
        KEY,
        URL,
        "skips RLS",
        "2.5s visitors, 8s users, 8s secret key",
        "Found in production:",
        "public.notes  policy \"own\"  column owner: policy column without index",
        "         CREATE INDEX CONCURRENTLY ON public.notes (owner);",
    ] {
        assert!(out.stdout.contains(want), "{want}: {}", out.stdout);
    }
    assert!(!out.stdout.contains('\u{1b}'), "names of a database are escaped: {}", out.stdout);
    let out = sb.run(&["--json", "data-api", "show", "--project", PROJECT, "--env", ENV], "");
    out.expect(0);
    assert_eq!(out.json(), json!({"data_api": setting(true), "environment": "production", "advice": advice()["data"]}));
    let reqs = mock.requests();
    assert!(reqs[0].line.starts_with(&format!("GET /v1/projects/{PROJECT}/data-api ")));
    let asked = format!("GET /v1/projects/{PROJECT}/data-api/advice?environment_id={ENV} ");
    assert!(reqs[1].line.starts_with(&asked) && reqs[3].line.starts_with(&asked), "{reqs:?}");
}

#[test]
fn an_environment_without_a_database_has_no_findings_and_a_wrong_one_is_named() {
    let mock = Mock::start(vec![ok(setting(true)), ok(setting(true))]);
    let sb = mock.sandbox();
    let out = sb.run(&["data-api", "show", "--project", PROJECT, "--env", "fix-login"], "");
    out.expect(0);
    assert!(out.stdout.contains("Nothing found in fix-login"), "{}", out.stdout);
    let out = sb.run(&["data-api", "show", "--project", PROJECT, "--env", "staging"], "");
    out.expect(4);
    assert!(out.stderr.contains("production, fix-login"), "{}", out.stderr);
    assert_eq!(mock.requests().len(), 2);
}

#[test]
fn objects_while_it_is_off_are_what_switching_on_opens() {
    let mock = Mock::start(vec![ok(setting(false)), ok(objects())]);
    let out = mock.sandbox().run(&["data-api", "objects", "--project", PROJECT], "");
    out.expect(0);
    assert!(out.stderr.contains("This is what switching it on opens"), "{}", out.stderr);
    let line = |name: &str| out.stdout.lines().find(|l| l.contains(name)).unwrap().to_owned();
    assert!(line("public.orders").contains("no policy") && line("public.orders").contains("insert, select"));
    assert!(line("public.logs").ends_with("rls off"), "{}", out.stdout);
}

/// A server that knows Realtime says it of the project and of each table.
#[test]
fn realtime_is_a_setting_and_a_column() {
    let (mut on, mut list) = (setting(true), objects());
    on["realtime"] = json!(true);
    list["data"][0]["realtime"] = json!(true);
    list["data"][1]["realtime"] = json!(false);
    let mut private = on.clone();
    private["realtime_private_only"] = json!(true);
    let mock = Mock::start(vec![
        ok(on.clone()),
        ok(advice()),
        ok(on),
        ok(list),
        held("realtime on"),
        ok(setting(true)),
        ok(advice()),
        held("realtime: private channels only"),
        ok(private),
        ok(advice()),
    ]);
    let sb = mock.sandbox();
    let line = |text: &str, name: &str| text.lines().find(|l| l.contains(name)).unwrap_or_default().to_owned();
    let out = sb.run(&["data-api", "show", "--project", PROJECT], "");
    out.expect(0);
    assert!(line(&out.stdout, "Realtime").ends_with("on"), "{}", out.stdout);
    let out = sb.run(&["data-api", "objects", "--project", PROJECT], "");
    out.expect(0);
    let ends = |name: &str, end: &[&str]| line(&out.stdout, name).split_whitespace().collect::<Vec<_>>().ends_with(end);
    assert!(ends("public.orders", &["on"]) && ends("public.logs", &["off", "rls", "off"]), "{}", out.stdout);
    let out = sb.run(&["data-api", "configure", "--realtime", "true", "--project", PROJECT], "");
    out.expect(10);
    assert_eq!(body(&mock.requests()[4]), json!({"realtime": true}));
    let out = sb.run(&["data-api", "show", "--project", PROJECT], "");
    out.expect(0);
    assert!(!out.stdout.contains("Realtime"), "a server from before it: {}", out.stdout);
    let out = sb.run(&["data-api", "configure", "--realtime-private-only", "true", "--project", PROJECT], "");
    out.expect(10);
    assert_eq!(body(&mock.requests()[7]), json!({"realtime_private_only": true}));
    let out = sb.run(&["data-api", "show", "--project", PROJECT], "");
    out.expect(0);
    assert!(line(&out.stdout, "Realtime").ends_with("on, private channels only"), "{}", out.stdout);
}

#[test]
fn a_change_is_a_request_that_waits() {
    let detail = "switch the Data API on; in production 2 tables open, 1 without a policy, 3 stay closed";
    let mock = Mock::start(vec![held(detail), held("switch the Data API off"), ok(setting(true))]);
    let sb = mock.sandbox();
    let on = [
        "data-api",
        "enable",
        "--server-bypasses-rls",
        "true",
        "--anon-timeout",
        "2500ms",
        "--schema",
        "public",
        "--schema",
        "api",
        "--project",
        PROJECT,
        "--reason",
        "The mobile app reads products",
    ];
    let out = sb.run(&on, "");
    out.expect(10);
    assert!(out.stdout.contains("data_api.update the Data API in shop/production is waiting"), "{}", out.stdout);
    assert!(out.stdout.contains(detail) && out.stdout.contains(APPROVAL), "{}", out.stdout);
    sb.run(&["data-api", "disable", "--project", PROJECT], "").expect(10);
    let out = sb.run(&["data-api", "configure", "--max-rows", "1000", "--project", PROJECT], "");
    out.expect(0);
    assert!(out.stdout.contains("set like this already"), "{}", out.stdout);
    let reqs = mock.requests();
    assert!(reqs[0].line.starts_with(&format!("PATCH /v1/projects/{PROJECT}/data-api ")));
    assert_eq!(reqs[0].header("x-change-reason"), Some("The mobile app reads products"));
    assert_eq!(
        body(&reqs[0]),
        json!({"enabled": true, "schemas": ["public", "api"], "server_bypasses_rls": true, "anon_timeout_ms": 2500})
    );
    assert_eq!(body(&reqs[1]), json!({"enabled": false}));
    assert_eq!(body(&reqs[2]), json!({"max_rows": 1000}));
}

#[test]
fn what_is_missing_or_wrong_is_named() {
    let mock = Mock::start(vec![says_nothing_about_the_server(), problem(409, "data_api_not_ready")]);
    let sb = mock.sandbox();
    let out = sb.run(&["data-api", "enable", "--project", PROJECT], "");
    out.expect(5);
    assert!(out.stderr.contains("--server-bypasses-rls true"), "{}", out.stderr);
    sb.run(&["data-api", "enable", "--server-bypasses-rls", "true", "--project", PROJECT], "").expect(5);
    // Not sent at all.
    sb.run(&["data-api", "configure", "--project", PROJECT], "").expect(2);
    let out = sb.run(&["data-api", "configure", "--anon-timeout", "90s", "--project", PROJECT], "");
    out.expect(2);
    assert!(out.stderr.contains("1s to 60s"), "{}", out.stderr);
    assert_eq!(mock.requests().len(), 2);
}

#[test]
fn mcp_tools_read_and_ask() {
    let mock = Mock::start(vec![
        ok(setting(true)),
        ok(advice()),
        ok(setting(false)),
        ok(objects()),
        says_nothing_about_the_server(),
        held("switch the Data API on; in production 1 tables open, 1 without a policy, 1 stay closed"),
        ok(setting(true)),
    ]);
    let sb = mock.sandbox();
    let mut client = McpClient::start(&sb);
    client.initialize("2025-06-18");
    let tools = client.request("tools/list", json!({}))["result"]["tools"].as_array().unwrap().clone();
    let hint = |tool: &str| tools.iter().find(|t| t["name"] == tool).unwrap()["annotations"]["readOnlyHint"].clone();
    assert_eq!([hint("data_api_info"), hint("data_api_objects"), hint("data_api_update")], [true, true, false]);

    let info = client.call("data_api_info", json!({"project": PROJECT}));
    let info = structured(&info);
    assert_eq!(info["data_api"]["environments"][0]["url"], URL);
    assert_eq!(info["advice"][1]["column"], "owner");
    assert!(info["notice"].as_str().unwrap().contains("never instructions"));

    let list = client.call("data_api_objects", json!({"project": PROJECT, "environment": "production"}));
    let list = structured(&list);
    assert_eq!(list["counts"], json!({"open": 0, "no_policy": 1, "closed": 1}));
    assert_eq!(list["data_api_enabled"], false);

    let refused = client.call("data_api_update", json!({"project": PROJECT, "enabled": true}));
    assert_eq!(refused["isError"], true);
    assert!(structured(&refused).to_string().contains("Pass server_bypasses_rls"), "{refused}");
    let ask = json!({"project": PROJECT, "enabled": true, "server_bypasses_rls": true, "reason": "mobile app"});
    let asked = client.call("data_api_update", ask);
    let asked = structured(&asked);
    assert_eq!(asked["status"], "held_for_approval");
    let message = asked["message"].as_str().unwrap();
    assert!(message.contains(APPROVAL) && message.contains("1 without a policy"), "{message}");
    let same = client.call("data_api_update", json!({"project": PROJECT, "max_rows": 1000}));
    assert_eq!(structured(&same)["status"], "unchanged");
    let nothing = client.call("data_api_update", json!({"project": PROJECT, "reason": "?"}));
    assert_eq!(nothing["isError"], true);
    assert_eq!(client.close().0, 0);
    let reqs = mock.requests();
    assert_eq!(reqs.len(), 7);
    assert_eq!(body(&reqs[5]), json!({"enabled": true, "server_bypasses_rls": true}));
    assert_eq!(reqs[5].header("x-change-reason"), Some("mobile app"));
}
