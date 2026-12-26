//! `oxa apps backups`, `apps backup`, `apps restore` and their MCP tools against a scripted API (no backend): what is
//! sent, what is printed, and the exit codes.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{ENV, McpClient, Mock, PROJECT, Reply, Request, ok, problem, structured};
use serde_json::{Value, json};

const DEPLOYMENT: &str = "0193b5e0-7c1a-7d2e-9f00-000000000020";
const APPROVAL: &str = "0193b5e0-7c1a-7d2e-9f00-00000000000d";
const GOOD: &str = "0193b5e0-7c1a-7d2e-9f00-0000000000b1";
const BAD: &str = "0193b5e0-7c1a-7d2e-9f00-0000000000b2";

fn backup(id: &str, more: Value) -> Value {
    let mut one = json!({
        "id": id, "why": "night", "state": "done", "deployment_id": DEPLOYMENT, "created_at": "2026-12-26T03:10:00Z",
        "started_at": "2026-12-26T03:10:01Z", "finished_at": "2026-12-26T03:11:00Z", "moment": "2026-12-26T03:10:04Z",
        "whole": true, "stood_still_ms": 210, "disks": [{"key": "data", "name": "data"}], "files": 12,
        "bytes": 1_288_490_188_u64, "new_bytes": 4096, "progress": null, "delete_after": null, "problem": null,
        "problem_detail": null});
    one.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    one
}

fn page(more: Value) -> Reply {
    let failed = json!({"why": "update", "state": "failed", "moment": null, "bytes": null, "problem": "no_room",
                        "problem_detail": "no space left on device"});
    let mut page = json!({
        "data": [backup(BAD, failed), backup(GOOD, json!({}))], "reason": null, "next_at": "2026-12-27T03:10:00Z",
        "key_saved": true, "bytes_stored": 5_242_880, "on_this_server": false,
        "check": {"on": true, "last_at": null, "ok": null, "bytes": null}, "stop_app": false,
        "disks": [{"id": GOOD, "key": "data", "name": "data", "backed_up": true}], "restore": null,
        "undo_until": null});
    page.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    ok(page)
}

fn held(action: &str) -> Reply {
    let mut approval = common::approval();
    approval["action"] = json!(action);
    approval["resource"]["key"] = Value::Null;
    approval["resource"]["detail"] = json!("the disks of Umami");
    (202, vec![], approval.to_string())
}

fn started() -> Reply {
    let body =
        json!({"deployment_id": DEPLOYMENT, "kept_disks": ["cache"], "empty_disks": [], "kept_databases": ["db"]});
    (201, vec![], body.to_string())
}

fn deployment(status: &str, message: Value) -> Reply {
    ok(json!({"id": DEPLOYMENT, "number": 4, "project_id": PROJECT, "environment_id": ENV, "status": status,
              "status_message": message, "status_detail": null, "source": {"type": "compose"}, "trigger": "api",
              "git": null, "builds": [], "migrations": null, "release_command": null, "approval_id": null,
              "schema_newer": false, "created_by": {"type": "token", "id": null, "name": "agent"},
              "created_at": "2026-12-26T15:00:00Z", "started_at": null, "finished_at": null}))
}

/// The requests as `GET /app/backups`, with what was sent.
fn sent(requests: &[Request]) -> Vec<(String, Value)> {
    let base = format!("/v1/projects/{PROJECT}");
    let line = |r: &Request| r.line.trim_end_matches(" HTTP/1.1").replace(&base, "");
    requests.iter().map(|r| (line(r), serde_json::from_str(&r.body).unwrap_or(Value::Null))).collect()
}

fn get() -> (String, Value) {
    ("GET /app/backups".to_owned(), Value::Null)
}

const HERE: [&str; 2] = ["--project", PROJECT];

#[test]
fn the_backups_of_an_app() {
    let undone = json!({"undo_until": "2026-12-27T10:00:00Z", "on_this_server": true});
    let mock = Mock::start(vec![page(json!({})), page(undone), problem(404, "not_found")]);
    let sb = mock.sandbox();
    let out = sb.run(&[&["apps", "backups"][..], &HERE].concat(), "");
    out.expect(0);
    for want in [
        &format!("{GOOD}  2026-12-26 03:10:04  every night       1.2 GiB  done"),
        &format!("{BAD}  2026-12-26 03:10:00  before an update           failed: there was no room left for it"),
    ] {
        assert!(out.stdout.contains(want), "{want}: {}", out.stdout);
    }
    assert!(out.stderr.contains("The next one is made at 2026-12-27 03:10:00 (UTC)."), "{}", out.stderr);
    let out = sb.run(&[&["--json", "apps", "backups"][..], &HERE].concat(), "");
    out.expect(0);
    assert_eq!((&out.json()["undo_until"], out.stderr.as_str()), (&json!("2026-12-27T10:00:00Z"), ""));
    let out = sb.run(&[&["apps", "backups"][..], &HERE].concat(), "");
    out.expect(4);
    assert!(out.stderr.contains("not installed as an app"), "{}", out.stderr);
}

#[test]
fn a_backup_now() {
    let replies = vec![
        page(json!({})),
        held("app.backup"),
        page(json!({"reason": "no_disks", "data": []})),
        page(json!({})),
        (201, vec![], backup(GOOD, json!({"why": "asked", "state": "waiting"})).to_string()),
    ];
    let mock = Mock::start(replies);
    let sb = mock.sandbox();
    let out = sb.run(&[&["apps", "backup", "--reason", "before the import"][..], &HERE].concat(), "");
    out.expect(10);
    assert!(out.stdout.contains(&format!("approval id  {APPROVAL}")), "{}", out.stdout);
    // What the server cannot do is not asked of it, and of nobody who approves.
    let out = sb.run(&[&["apps", "backup"][..], &HERE].concat(), "");
    out.expect(5);
    assert!(out.stderr.contains("nothing to back up"), "{}", out.stderr);
    let out = sb.run(&[&["apps", "backup"][..], &HERE].concat(), "");
    out.expect(0);
    assert!(out.stdout.contains(&format!("Backup {GOOD} is asked for")), "{}", out.stdout);
    let requests = mock.requests();
    let post = ("POST /app/backups".to_owned(), Value::Null);
    assert_eq!(sent(&requests), [get(), post.clone(), get(), get(), post]);
    assert_eq!(requests[1].header("x-change-reason"), Some("before the import"));
}

#[test]
fn a_restore_brings_the_version_of_that_time_along() {
    let gone = problem(409, "no_rollback_target");
    let database = json!({"databases": [{"service": "db", "backed_up": false, "reason": "elsewhere"}]});
    let replies = vec![
        page(json!({})),
        held("app.restore"),
        page(json!({})),
        gone,
        page(database),
        started(),
        deployment("planned", Value::Null),
    ];
    let mock = Mock::start(replies);
    let sb = mock.sandbox();
    let out = sb.run(&[&["apps", "restore", GOOD, "--yes"][..], &HERE].concat(), "");
    out.expect(10);
    assert!(!out.stderr.contains("brings back"), "{}", out.stderr);
    let out = sb.run(&[&["apps", "restore", GOOD, "--yes"][..], &HERE].concat(), "");
    out.expect(5);
    assert!(out.stderr.contains("--keep-version"), "{}", out.stderr);
    let out = sb.run(&[&["apps", "restore", GOOD, "--yes", "--keep-version"][..], &HERE].concat(), "");
    out.expect(0);
    for want in [
        "disk       cache  not in this backup, and stays as it is",
        "database   db  not in this backup, and stays as it is",
        "deployment #4 created",
    ] {
        assert!(out.stdout.contains(want), "{want}: {}", out.stdout);
    }
    let said = "This brings back the files. The app's database stays as it is now.";
    assert!(out.stderr.contains(said), "{}", out.stderr);
    let post = |version: &str| ("POST /app/restore".to_owned(), json!({"backup_id": GOOD, "version": version}));
    let requests = mock.requests();
    assert_eq!(sent(&requests)[..6], [get(), post("then"), get(), post("then"), get(), post("now")]);
}

#[test]
fn what_cannot_be_restored_is_not_asked_for() {
    let mock = Mock::start(vec![page(json!({})), page(json!({})), page(json!({})), page(json!({}))]);
    let sb = mock.sandbox();
    for (args, code, why) in [
        (vec!["apps", "restore", "latest", "--yes"], 4, "no backup latest"),
        (vec!["apps", "restore", BAD, "--yes"], 5, "no room left"),
        (vec!["apps", "restore", GOOD], 2, "--yes"),
        (vec!["apps", "restore", "--undo", "--yes"], 5, "no restore of the last 24 hours"),
        (vec!["apps", "restore"], 2, "BACKUP"),
        (vec!["apps", "restore", GOOD, "--undo"], 2, "--undo"),
        (vec!["apps", "restore", "--undo", "--keep-version"], 2, "--keep-version"),
        (vec!["apps", "restore", GOOD, "--env", "staging"], 2, "production"),
    ] {
        let out = sb.run(&[&args[..], &HERE].concat(), "");
        out.expect(code);
        assert!(out.stderr.contains(why), "{args:?}: {}", out.stderr);
    }
    assert_eq!(sent(&mock.requests()), [get(), get(), get(), get()]);
}

#[test]
fn a_restore_is_taken_back() {
    let restore = json!({"backup_id": GOOD, "undo": false, "state": "done", "deployment_id": DEPLOYMENT,
                         "disks": ["data"], "databases": ["db"], "created_at": "2026-12-26T10:00:00Z",
                         "finished_at": "2026-12-26T10:01:00Z", "progress": null, "problem": null,
                         "problem_detail": null});
    let undo = json!({"undo_until": "2026-12-27T10:00:00Z", "restore": restore,
                      "databases": [{"service": "db", "backed_up": true, "reason": null}]});
    let mock = Mock::start(vec![page(undo.clone()), started(), page(undo), held("app.restore")]);
    let sb = mock.sandbox();
    let out = sb.run(&[&["--json", "apps", "restore", "--undo", "--yes"][..], &HERE].concat(), "");
    out.expect(0);
    assert_eq!((&out.json()["deployment_id"], out.stderr.as_str()), (&json!(DEPLOYMENT), ""));
    let out = sb.run(&[&["apps", "restore", "--undo", "--yes"][..], &HERE].concat(), "");
    out.expect(10);
    assert!(out.stderr.contains("This brings back the files and the database of that time."), "{}", out.stderr);
    let delete = ("DELETE /app/restore".to_owned(), Value::Null);
    assert_eq!(sent(&mock.requests()), [get(), delete.clone(), get(), delete]);
}

#[test]
fn an_update_whose_backup_fails_and_disks_that_are_lost() {
    let app = || {
        ok(json!({"slug": null, "name": "Shop", "revision": null, "update": null,
                  "installed_at": "2026-12-20T09:00:00Z", "web": [], "volumes": [], "databases": [], "variables": [],
                  "notes": [], "login": null}))
    };
    let created: Reply = (201, vec![], json!({"deployment_id": DEPLOYMENT}).to_string());
    let replies = vec![
        app(),
        created.clone(),
        deployment("failed", json!("backup_failed")),
        app(),
        created.clone(),
        deployment("queued", Value::Null),
        app(),
        problem(409, "disks_lost"),
        app(),
        created,
        deployment("queued", Value::Null),
    ];
    let mock = Mock::start(replies);
    let sb = mock.sandbox();
    let out = sb.run(&[&["apps", "update", "--again", "--wait"][..], &HERE].concat(), "");
    out.expect(1);
    assert!(out.all_output().contains("--without-backup"), "{}", out.all_output());
    sb.run(&[&["apps", "update", "--again", "--without-backup"][..], &HERE].concat(), "").expect(0);
    let out = sb.run(&[&["apps", "update", "--again"][..], &HERE].concat(), "");
    out.expect(5);
    assert!(out.stderr.contains("apps update --empty-disks"), "{}", out.stderr);
    sb.run(&[&["apps", "update", "--empty-disks"][..], &HERE].concat(), "").expect(0);
    let bodies: Vec<Value> = sent(&mock.requests())
        .into_iter()
        .filter(|(line, _)| line == "POST /app/update")
        .map(|(_, body)| body)
        .collect();
    assert_eq!(bodies, [json!({}), json!({"without_backup": true}), json!({}), json!({"empty_disks": true})]);
}

#[test]
fn an_agent_backs_up_and_restores() {
    let undo = json!({"undo_until": "2026-12-27T10:00:00Z"});
    let replies = vec![
        page(json!({})),
        page(json!({})),
        held("app.backup"),
        page(json!({})),
        started(),
        deployment("ready", Value::Null),
        page(undo),
        held("app.restore"),
    ];
    let mock = Mock::start(replies);
    let sb = mock.sandbox();
    let mut client = McpClient::start(&sb);
    client.initialize("2025-06-18");

    let listed = client.call("apps_backups", json!({"project": PROJECT, "limit": 1}));
    let listed = structured(&listed);
    assert_eq!((&listed["total"], listed["data"].as_array().unwrap().len()), (&json!(2), 1));
    assert_eq!(listed["data"][0]["problem_detail"], "no space left on device");
    assert!(listed["data"][0].get("deployment_id").is_none());
    let notes = json!(["The next one is made at 2026-12-27 03:10:00 (UTC).", "They take 5.0 MiB in the storage."]);
    assert_eq!(listed["notes"], notes);

    let asked = client.call("apps_backup", json!({"project": PROJECT, "reason": "before the import"}));
    assert_eq!(structured(&asked)["status"], "held_for_approval");

    let restored = client.call("apps_restore", json!({"project": PROJECT, "backup": GOOD}));
    let restored = structured(&restored);
    assert_eq!((&restored["status"], &restored["kept_disks"]), (&json!("ready"), &json!(["cache"])));
    assert_eq!(restored["kept_databases"], json!(["db"]));

    let back = client.call("apps_restore", json!({"project": PROJECT, "undo": true}));
    assert_eq!(structured(&back)["approval_id"], APPROVAL);
    for bad in [json!({"project": PROJECT}), json!({"project": PROJECT, "backup": GOOD, "undo": true})] {
        assert_eq!(client.call("apps_restore", bad)["isError"], true);
    }
    client.close();
    assert_eq!(mock.requests().len(), 8);
}
