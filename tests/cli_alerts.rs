//! `oxa alerts` and the tool `alerts_list` against a scripted API: what they ask for and what they
//! show.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{McpClient, Mock, PROJECT, ok, structured, workspaces};
use serde_json::{Value, json};

const WS: &str = "0193b5e0-7c1a-7d2e-9f00-00000000000c";

fn alerts() -> Value {
    let alert = |status: &str, rule: &str, summary: &str, until: Value| {
        json!({"id": "0193b5e0-7c1a-7d2e-9f00-000000000071", "workspace_id": WS, "rule": rule, "status": status,
               "target": {"type": "deployment", "id": "x", "name": "shop #42", "project_id": PROJECT,
                          "environment_id": null},
               "summary": summary, "details": {}, "started_at": "2026-12-26T17:40:00Z", "resolved_at": until})
    };
    json!({"data": [alert("firing", "deploy_failed", "Deployment #42 of shop failed", Value::Null),
                    alert("resolved", "cron_failed", "The cron job nightly failed with exit code 3",
                          json!("2026-12-26T18:00:00Z"))],
           "next_cursor": "c2"})
}

#[test]
fn alerts_list_shows_what_fires() {
    let mock = Mock::start(vec![ok(alerts()), ok(alerts())]);
    let sb = mock.sandbox();
    let out = sb.run(&["alerts", "list", "--workspace", WS, "--status", "firing", "--limit", "2"], "");
    out.expect(0);
    assert!(out.stdout.contains("Deployment #42 of shop failed"), "{}", out.stdout);
    assert!(out.stdout.contains("2026-12-26 18:00:00"), "{}", out.stdout);
    assert!(out.stderr.contains("--cursor c2"), "{}", out.stderr);
    let again = sb.run(&["alert", "ls", "--workspace", WS, "--cursor", "c2", "--json"], "");
    again.expect(0);
    assert_eq!(again.json()["data"], alerts()["data"]);
    let lines: Vec<String> = mock.requests().iter().map(|r| r.line.clone()).collect();
    assert_eq!(
        lines,
        [
            format!("GET /v1/workspaces/{WS}/alerts?status=firing&limit=2 HTTP/1.1"),
            format!("GET /v1/workspaces/{WS}/alerts?cursor=c2 HTTP/1.1"),
        ]
    );
}

#[test]
fn an_agent_asks_what_fires() {
    let mock = Mock::start(vec![ok(workspaces()), ok(alerts())]);
    let mut mcp = McpClient::start(&mock.sandbox());
    mcp.initialize("2025-06-18");
    let said = mcp.call("alerts_list", json!({"status": "firing", "project": PROJECT, "limit": 2}));
    assert_eq!(structured(&said)["data"][0]["rule"], "deploy_failed", "{said}");
    let asked = mock.requests().last().unwrap().line.clone();
    assert!(asked.ends_with(&format!("/alerts?status=firing&project_id={PROJECT}&limit=2 HTTP/1.1")), "{asked}");
}
