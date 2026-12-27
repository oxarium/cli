//! `oxa disks`, the backups of what it lists, and its MCP tool against a scripted API (no backend): what is sent, what
//! is printed, and the exit codes.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{ENV, McpClient, Mock, PROJECT, Reply, environments, ok, problem, structured};
use serde_json::{Value, json};

const DEPLOYMENT: &str = "0193b5e0-7c1a-7d2e-9f00-000000000020";
const BACKUP: &str = "0193b5e0-7c1a-7d2e-9f00-0000000000b1";
const HERE: [&str; 2] = ["--project", PROJECT];

fn merged(mut one: Value, more: Value) -> Value {
    one.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    one
}

fn disk(name: &str, more: Value) -> Value {
    let one = json!({
        "id": BACKUP, "name": name, "service_name": "web", "path": "/data", "bytes_used": 1_288_490_188, "in_use": true,
        "backed_up": true, "lost_at": null, "created_at": "2026-12-27T08:00:00Z"});
    merged(one, more)
}

fn with_a_preview() -> Reply {
    let mut all = environments();
    let preview = json!({"id": BACKUP, "project_id": PROJECT, "name": "preview-1", "kind": "preview",
                         "variables_count": 0, "created_at": "2026-12-27T08:00:00Z"});
    all["data"].as_array_mut().unwrap().push(preview);
    ok(all)
}

fn list(data: Value) -> Reply {
    ok(json!({ "data": data }))
}

fn backups(more: Value) -> Reply {
    let backup = json!({
        "id": BACKUP, "why": "night", "state": "done", "deployment_id": DEPLOYMENT,
        "created_at": "2026-12-26T03:10:00Z", "started_at": null, "finished_at": null,
        "moment": "2026-12-26T03:10:04Z", "whole": true, "stood_still_ms": 210,
        "disks": [{"key": "web/data", "name": "web/data"}], "databases": [], "files": 12, "bytes": 1_288_490_188_u64,
        "new_bytes": 4096, "progress": null, "delete_after": null, "problem": null, "problem_detail": null});
    let page = json!({
        "data": [backup], "reason": null, "next_at": "2026-12-27T03:10:00Z", "key_saved": true,
        "bytes_stored": 5_242_880, "on_this_server": false,
        "check": {"on": true, "last_at": null, "ok": null, "bytes": null}, "stop_app": false,
        "disks": [{"id": BACKUP, "key": "web/data", "name": "web/data", "backed_up": true}], "databases": [],
        "restore": null, "undo_until": null});
    ok(merged(page, more))
}

/// The requests without those that look for the environment.
fn sent(mock: &Mock) -> Vec<String> {
    let requests = mock.requests();
    let seen = requests.iter().filter(|r| !r.line.contains("/environments HTTP"));
    seen.map(|r| r.line.trim_end_matches(" HTTP/1.1").replace(ENV, "E").replace(PROJECT, "P")).collect()
}

fn args<'a>(what: &[&'a str]) -> Vec<&'a str> {
    [what, &HERE].concat()
}

#[test]
fn the_disks_of_an_environment() {
    let old = disk("web/old", json!({"path": null, "in_use": false, "bytes_used": 4_194_304}));
    let mock = Mock::start(vec![
        ok(environments()),
        list(json!([disk("web/data", json!({})), old])),
        ok(environments()),
        list(json!([])),
        ok(environments()),
        list(json!([disk("web/data", json!({}))])),
        ok(environments()),
        problem(404, "not_found"),
    ]);
    let sb = mock.sandbox();
    let out = sb.run(&args(&["disks", "--env", "production"]), "");
    out.expect(0);
    for want in ["web/data  /data   1.2 GiB  yes        in use", "web/old           4.0 MiB  yes        no longer used"]
    {
        assert!(out.stdout.contains(want), "{want}: {}", out.stdout);
    }
    assert!(out.stderr.contains("until an admin deletes it in the dashboard"), "{}", out.stderr);
    let out = sb.run(&args(&["disks", "list", "--env", "production"]), "");
    out.expect(0);
    assert!(out.stderr.contains("`disks = { data = \"/data\" }` under the service in oxarium.toml"), "{}", out.stderr);
    let out = sb.run(&args(&["--json", "disks", "--env", "production"]), "");
    out.expect(0);
    assert_eq!((&out.json()["data"][0]["name"], out.stderr.as_str()), (&json!("web/data"), ""));
    let out = sb.run(&args(&["disks", "--env", "production"]), "");
    out.expect(4);
    assert!(out.stderr.contains("`oxa apps show` lists the disks of a project that is an app"), "{}", out.stderr);
    assert_eq!(sent(&mock), ["GET /v1/environments/E/disks"; 4]);
}

#[test]
fn their_backups_are_those_of_production() {
    let there = || list(json!([disk("web/data", json!({}))]));
    let asked = json!({"id": BACKUP, "why": "asked", "state": "waiting", "created_at": "2026-12-27T08:00:00Z"});
    let mock = Mock::start(vec![
        ok(environments()),
        there(),
        backups(json!({})),
        ok(environments()),
        there(),
        backups(json!({})),
        (201, vec![], asked.to_string()),
        with_a_preview(),
        ok(environments()),
        problem(404, "not_found"),
    ]);
    let sb = mock.sandbox();
    let out = sb.run(&args(&["disks", "backups"]), "");
    out.expect(0);
    assert!(
        out.stdout.contains(&format!("{BACKUP}  2026-12-26 03:10:04  every night  1.2 GiB  done")),
        "{}",
        out.stdout
    );
    assert!(out.stderr.contains("not in them: `oxa db backups` lists its own"), "{}", out.stderr);
    let out = sb.run(&args(&["disks", "backup", "--env", "production"]), "");
    out.expect(0);
    assert!(out.stderr.contains("the project goes on. `oxa disks backups` shows it."), "{}", out.stderr);
    // A preview has none, and an app has more in its own.
    let out = sb.run(&args(&["disks", "backups", "--env", "preview-1"]), "");
    out.expect(2);
    assert!(out.stderr.contains("they end with it"), "{}", out.stderr);
    let out = sb.run(&args(&["disks", "restore", BACKUP, "--yes"]), "");
    out.expect(4);
    assert!(out.stderr.contains("`oxa apps backups`"), "{}", out.stderr);
    let (disks, page) = ("GET /v1/environments/E/disks", "GET /v1/projects/P/app/backups");
    assert_eq!(sent(&mock), [disks, page, disks, page, "POST /v1/projects/P/app/backups", disks]);
}

#[test]
fn a_restore_says_that_the_database_stays() {
    let started =
        json!({"deployment_id": DEPLOYMENT, "kept_disks": ["web/cache"], "empty_disks": [], "kept_databases": []});
    let mock = Mock::start(vec![
        ok(environments()),
        list(json!([disk("web/data", json!({}))])),
        backups(json!({})),
        (201, vec![], started.to_string()),
        ok(json!({"id": DEPLOYMENT, "number": 7, "project_id": PROJECT, "environment_id": ENV, "status": "planned"})),
    ]);
    let sb = mock.sandbox();
    let out = sb.run(&args(&["disks", "restore", BACKUP, "--yes", "--no-wait"]), "");
    out.expect(0);
    assert!(out.stderr.contains("A database of the project stays as it is now."), "{}", out.stderr);
    assert!(out.stdout.contains("web/cache  not in this backup, and stays as it is"), "{}", out.stdout);
    let requests = mock.requests();
    let body: Value = serde_json::from_str(&requests[3].body).unwrap();
    assert_eq!(body, json!({"backup_id": BACKUP, "version": "then"}));
}

#[test]
fn what_an_agent_is_told() {
    let gone = disk("web/data", json!({"lost_at": "2026-12-27T14:00:00Z"}));
    let mock = Mock::start(vec![ok(environments()), list(json!([gone])), ok(environments()), list(json!([]))]);
    let sb = mock.sandbox();
    let mut client = McpClient::start(&sb);
    client.initialize("2025-06-18");
    let result = client.call("disks_list", json!({"project": PROJECT, "environment": "production"}));
    let value = structured(&result);
    assert_eq!(value["data"][0]["name"], "web/data");
    let notes: Vec<&str> = value["notes"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert_eq!(notes.len(), 2, "{notes:?}");
    assert!(notes[0].contains("apps_backups shows how far it is"), "{notes:?}");
    assert!(notes[1].contains("The project's database is not in them."), "{notes:?}");
    let result = client.call("disks_list", json!({"project": PROJECT, "environment": "production"}));
    assert!(structured(&result)["notes"][0].as_str().unwrap().starts_with("No service of production has a disk."));
}
