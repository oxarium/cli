//! `oxa deploy` and the MCP tools where a repository has a compose file that builds its services, against a scripted API
//! (no backend): what is sent, what is printed, and the exit codes.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{ENV, McpClient, Mock, PROJECT, Reply, Sandbox, environments, ok, problem, structured, workspaces};
use serde_json::{Value, json};

const WORKSPACE: &str = "0193b5e0-7c1a-7d2e-9f00-00000000000c";
const DEPLOYMENT: &str = "0193b5e0-7c1a-7d2e-9f00-000000000020";
const FILE: &str = "docker-compose.yml";
const HERE: [&str; 4] = ["--project", PROJECT, "--env", "production"];

fn deployment(status: &str, more: Value) -> Value {
    let mut raw = json!({
        "id": DEPLOYMENT, "number": 3, "project_id": PROJECT, "environment_id": ENV, "status": status,
        "status_message": null, "status_detail": null, "source": {"type": "git"}, "trigger": "api", "git": null,
        "builds": [], "migrations": null, "release_command": null, "approval_id": null, "schema_newer": false,
        "created_by": {"type": "account", "id": null, "name": "Ana"}, "created_at": "2026-12-28T09:00:00Z",
        "started_at": null, "finished_at": null});
    raw.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    raw
}

fn queued() -> Reply {
    (201, vec![], deployment("queued", json!({})).to_string())
}

/// A build that has found a compose file, beside these apps.
fn found(names: &[&str]) -> Reply {
    let app = |name: &&str| json!({"name": name, "kind": "web", "root": name, "framework": "Express", "build": null});
    let apps: Vec<Value> = names.iter().map(app).collect();
    let services = json!([{"name": "vote", "built": true, "image": null, "started": true},
                          {"name": "seed", "built": true, "image": null, "started": false},
                          {"name": "redis", "built": false, "image": "redis:8", "started": true}]);
    ok(deployment(
        "failed",
        json!({"status_message": "detection_failed", "status_detail": "service web: there is a compose file",
               "choice": {"service_name": "web", "apps": apps, "compose": {"file": FILE, "services": services}}}),
    ))
}

/// One of a project that runs the file already, which asks for something new.
fn lacks_a_title() -> Reply {
    let needs = json!({"made": [], "database": null, "build": [], "disks": [], "addons": [],
                       "variables": [{"key": "TITLE", "example": ""}]});
    ok(deployment(
        "failed",
        json!({"source": {"type": "git", "compose_file": FILE}, "status_message": "config_invalid",
               "status_detail": "`docker-compose.yml` needs a value for TITLE", "needs": needs}),
    ))
}

/// What the file creates. `asks`: it has no value for TITLE yet.
fn check(asks: bool) -> Reply {
    let service = |name: &str, kind: &str, built: bool| {
        json!({"name": name, "compose_name": name, "kind": kind, "image": if built { "" } else { "redis:8" },
               "built": built, "job": false, "waits_for": []})
    };
    let question = json!({"name": "TITLE", "label": "", "type": "text", "choices": [], "default": null,
                          "optional": false, "generated": false});
    let open = json!({"service": null, "key": "values.TITLE", "line": 4, "column": 14, "code": "needs_answer",
                      "message": "the question that is voted on"});
    ok(json!({
        "services": [service("vote", "web", true), service("redis", "worker", false)], "volumes": [], "databases": [],
        "web": [{"service": "vote", "port": 80}], "web_choices": [], "variables": [], "notes": [],
        "questions": if asks { json!([question]) } else { json!([]) }, "errors": if asks { json!([open]) } else { json!([]) },
        "release": [{"service": "vote", "command": "flask db upgrade"}],
        "memory_mb": null, "memory_free_mb": 1204, "download_bytes": null}))
}

fn refusal(code: &str, message: &str) -> Reply {
    let finding = json!({"service": "vote", "key": "build", "line": 3, "column": 5, "code": code, "message": message});
    let body = json!({"type": "about:blank", "title": "Unprocessable Entity", "status": 422, "code": "compose_invalid",
                      "findings": [finding]});
    (422, vec![], body.to_string())
}

fn nothing_is_built_here() -> Reply {
    refusal("build_not_here", "Nothing is built here. Put the image into a registry and name it with `image`")
}

fn meta(features: &[&str]) -> Reply {
    ok(json!({"version": "0.3.0", "setup_required": false, "registry_host": null, "features": features}))
}

fn project() -> Reply {
    ok(json!({"id": PROJECT, "workspace_id": WORKSPACE, "name": "Voting", "slug": "voting", "ref": "k3x9p2m7q4",
              "created_at": "2026-12-28T08:00:00Z", "updated_at": "2026-12-28T08:00:00Z"}))
}

fn body(request: &common::Request) -> Value {
    serde_json::from_str(&request.body).unwrap()
}

/// The requests as `GET /v1/meta`.
fn lines(mock: &Mock) -> Vec<String> {
    let line = |r: &common::Request| r.line.trim_end_matches(" HTTP/1.1").to_owned();
    mock.requests().iter().map(|r| line(r).replace(WORKSPACE, "W").replace(PROJECT, "P").replace(ENV, "E")).collect()
}

/// `voting/`, a repository whose file is one folder down.
fn voting(sb: &Sandbox) {
    let at = |path: &str| sb.work().join("voting").join(path);
    for dir in [".git", "deploy", "vote"] {
        std::fs::create_dir_all(at(dir)).unwrap();
    }
    std::fs::write(at("deploy").join(FILE), "services: {vote: {build: ../vote}}\n").unwrap();
    std::fs::write(at("vote/Dockerfile"), "FROM scratch\n").unwrap();
}

#[test]
fn deploy_says_that_there_is_a_compose_file_and_takes_it() {
    let mock = Mock::start(vec![
        ok(environments()),
        queued(),
        found(&["admin", "web"]),
        meta(&["compute", "git", "compose_builds"]),
        ok(environments()),
        queued(),
        meta(&["compute", "git", "builds"]),
    ]);
    let sb = mock.sandbox();
    let from_git = |more: &[&str]| sb.run(&[&["deploy", "--from-git"], more, &HERE].concat(), "");
    let out = from_git(&["--wait", "--interval", "10ms"]);
    out.expect(1);
    let listed = "found      docker-compose.yml (vote, redis)\nfound      admin (Express, admin)";
    assert!(out.stdout.contains(listed), "{}", out.stdout);
    let hint = "`oxa deploy --from-git --compose docker-compose.yml` runs everything in that file";
    assert!(out.stderr.contains(hint) && out.stderr.contains("--app <name>"), "{}", out.stderr);

    let said = ["--set", "TITLE=Cats", "--own-database", "db", "--web", "vote:80", "--without-backup", "--no-wait"];
    let release = ["--release", "vote=flask db upgrade", "--release", "worker="];
    from_git(&[&["--compose", "./docker-compose.yml"], &said[..], &release].concat()).expect(0);
    let settings = json!({"web": [{"service": "vote", "port": 80}], "release": {"vote": "flask db upgrade"}});
    let source = json!({"type": "git", "compose_file": FILE, "values": {"TITLE": "Cats"}, "managed": {"db": false},
                        "settings": settings});
    assert_eq!(body(&mock.requests()[5]), json!({"source": source, "without_backup": true}));

    // An older server would look for an app in the code instead.
    let out = from_git(&["--compose", FILE, "--no-wait"]);
    out.expect(5);
    assert!(out.stderr.contains("does not build what a compose file of a repository lists"), "{}", out.stderr);
    // The repository's file, and not one of this machine.
    for elsewhere in ["../docker-compose.yml", "/srv/docker-compose.yml", "-", "."] {
        from_git(&["--compose", elsewhere]).expect(2);
    }
    assert_eq!(mock.requests().len(), 7);
}

/// Somebody at a terminal says what runs, answers what the file asks for, and the next deployment begins with it.
#[cfg(unix)]
#[test]
fn deploy_asks_what_runs_and_for_the_values_of_its_file() {
    use std::io::{Read, Write};
    use std::process::Stdio;

    let answered = || {
        let ready = deployment("ready", json!({"source": {"type": "git", "compose_file": FILE}}));
        vec![meta(&["git", "compose_builds"]), ok(environments()), queued(), ok(ready), ok(json!({"data": []}))]
    };
    let first = |failed: Reply| vec![ok(environments()), queued(), failed, project(), check(true)];
    let mut replies = first(found(&["admin", "web"]));
    replies.push(check(false));
    replies.extend(answered());
    replies.extend(first(lacks_a_title()));
    replies.push(check(false));
    replies.extend(answered());
    replies.extend([ok(environments()), queued(), found(&[])]);
    let mock = Mock::start(replies);
    let sb = mock.sandbox();
    // What is typed waits in the terminal until it is asked for.
    let deploy = |typed: &[u8]| {
        let (mut here, there) = common::terminal();
        let args = [&["deploy", "--from-git", "--wait", "--interval", "10ms"][..], &HERE].concat();
        let mut command = sb.command(&sb.work(), &args);
        here.write_all(typed).unwrap();
        let child = command.stdin(there.try_clone().unwrap()).stderr(there).stdout(Stdio::piped()).spawn().unwrap();
        drop(command);
        // It ends with an error once the program has let go of the terminal.
        let mut shown = Vec::new();
        let _ = here.read_to_end(&mut shown);
        let out = child.wait_with_output().unwrap();
        let shown = format!("{}\n{}", String::from_utf8_lossy(&shown), String::from_utf8_lossy(&out.stdout));
        (out.status.code(), shown)
    };

    // Enter takes the whole file, which has a question of its own.
    let (code, shown) = deploy(b"\nCats or dogs\n");
    assert_eq!(code, Some(0), "{shown}");
    assert!(shown.contains("Which of them should run? [docker-compose.yml] "), "{shown}");
    assert!(shown.contains("service    vote  built from its code (the web page, port 80)"), "{shown}");
    assert!(shown.contains("release    vote  flask db upgrade (once, before vote starts)"), "{shown}");
    assert!(shown.contains("the question that is voted on") && shown.contains("TITLE: TITLE: "), "{shown}");
    let reqs = mock.requests();
    assert_eq!(
        lines(&mock)[3..6],
        ["GET /v1/projects/P", "POST /v1/workspaces/W/apps/check", "POST /v1/workspaces/W/apps/check"]
    );
    assert_eq!(body(&reqs[4]), json!({"deployment_id": DEPLOYMENT}));
    assert_eq!(body(&reqs[5]), json!({"deployment_id": DEPLOYMENT, "values": {"TITLE": "Cats or dogs"}}));
    let sent = json!({"source": {"type": "git", "compose_file": FILE, "values": {"TITLE": "Cats or dogs"}}});
    assert_eq!(body(&reqs[8]), sent);

    // The project runs the file, and a push brought a new name. Nobody has to say once more what runs.
    let (code, shown) = deploy(b"Tea or coffee\n");
    assert_eq!(code, Some(0), "{shown}");
    assert!(!shown.contains("should run?") && !shown.contains("--set NAME=VALUE"), "{shown}");
    let sent = json!({"source": {"type": "git", "compose_file": FILE, "values": {"TITLE": "Tea or coffee"}}});
    assert_eq!(body(&mock.requests()[19]), sent);

    // There is no app beside the file, and nobody wants it.
    let (code, shown) = deploy(b"n\n");
    assert_eq!(code, Some(1), "{shown}");
    assert!(shown.contains("Run everything in docker-compose.yml? [Y/n] "), "{shown}");
    assert_eq!(mock.requests().len(), 25, "{shown}");
}

/// The text of a compose file goes first. What it builds lies beside it, so the repository follows.
#[test]
fn deploy_sends_the_code_around_a_file_that_builds() {
    let runs_one = ok(json!({"name": "Voting", "slug": null, "file": "deploy/docker-compose.yml",
                             "installed_at": "2026-12-28T08:00:00Z", "web": [], "volumes": [], "databases": [],
                             "variables": [], "notes": []}));
    for (refusal, why) in [(nothing_is_built_here(), meta(&["compose_builds"])), (problem(409, "conflict"), runs_one)] {
        // The address of the upload is part of a reply.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let upload = json!({"url": format!("http://{address}/bucket/3.tar.zst"), "headers": {},
                            "max_bytes": 104_857_600, "expires_at": "2026-12-28T09:15:00Z"});
        let waiting = deployment("awaiting_upload", json!({"source": {"type": "upload"}, "upload": upload}));
        let mock = Mock::on(
            listener,
            vec![
                ok(environments()),
                refusal,
                why,
                ok(environments()),
                meta(&["builds", "compose_builds"]),
                (201, vec![], waiting.to_string()),
                (200, vec![], String::new()),
                ok(deployment("queued", json!({"source": {"type": "upload"}}))),
            ],
        );
        let sb = mock.sandbox();
        voting(&sb);
        std::fs::write(sb.work().join("voting/deploy/oxarium.json"), r#"{"name": "Voting"}"#).unwrap();
        let args = ["deploy", "--compose", "voting/deploy", "--set", "TITLE=Cats", "--release", "vote=", "--no-wait"];
        let out = sb.run(&[&args[..], &HERE].concat(), "");
        out.expect(0);
        let said = "voting/deploy/docker-compose.yml needs the code around it, so that goes along";
        assert!(out.stderr.contains(said), "{}", out.stderr);
        let reqs = mock.requests();
        assert_eq!(body(&reqs[1])["source"]["type"], "compose");
        assert_eq!(body(&reqs[1])["source"]["settings"], json!({"name": "Voting", "release": {}}));
        let mut source = body(&reqs[5])["source"].clone();
        for of_the_archive in ["sha256", "size_bytes"] {
            assert!(!source.as_object_mut().unwrap().remove(of_the_archive).unwrap().is_null());
        }
        // The settings beside the file are in the archive, and not what somebody has said beside them.
        let sent = json!({"type": "upload", "compose_file": "deploy/docker-compose.yml", "values": {"TITLE": "Cats"},
                          "settings": {"release": {}}});
        assert_eq!(source, sent);
        assert!(reqs[6].line.starts_with("PUT /bucket/3.tar.zst "), "{}", reqs[6].line);
        assert_eq!(reqs.len(), 8);
    }
}

#[test]
fn a_file_that_builds_says_where_it_can_run() {
    let mock = Mock::start(vec![
        // A server that builds the linked repository, and has no place for code that is sent to it.
        ok(environments()),
        nothing_is_built_here(),
        meta(&["git", "compose_builds"]),
        ok(environments()),
        meta(&["git", "compose_builds"]),
        // One that builds no compose file: its own words.
        ok(environments()),
        nothing_is_built_here(),
        meta(&["git", "builds"]),
        // As a project of its own.
        ok(workspaces()),
        nothing_is_built_here(),
    ]);
    let sb = mock.sandbox();
    voting(&sb);
    let deploy = || sb.run(&[&["deploy", "--compose", "voting/deploy"][..], &HERE].concat(), "");
    let out = deploy();
    out.expect(5);
    assert!(out.stderr.contains("has no place for code that is sent to it"), "{}", out.stderr);
    assert!(out.stderr.contains("`oxa deploy --from-git --compose <file>`"), "{}", out.stderr);
    let out = deploy();
    out.expect(5);
    assert!(out.stderr.contains("Nothing is built here. Put the image into a registry"), "{}", out.stderr);
    let out = sb.run(&["apps", "install", "-f", "voting/deploy"], "");
    out.expect(5);
    assert!(out.stderr.contains("Nothing is built here"), "{}", out.stderr);
    assert_eq!(mock.requests().len(), 10);
}

fn mcp(sb: &Sandbox) -> McpClient {
    let mut client = McpClient::start(sb);
    client.initialize("2025-06-18");
    client
}

fn in_production(more: Value) -> Value {
    let mut args = json!({"environment": "production", "project": PROJECT});
    args.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    args
}

#[test]
fn an_agent_looks_at_the_file_asks_and_deploys_it() {
    let mock = Mock::start(vec![
        found(&["admin", "web"]),
        found(&["admin", "web"]),
        project(),
        check(true),
        ok(environments()),
        meta(&["git", "compose_builds"]),
        queued(),
        ok(workspaces()),
        ok(json!({"services": [], "volumes": [], "databases": [], "web": [], "web_choices": [], "questions": [],
                  "variables": [], "notes": [], "memory_mb": null, "memory_free_mb": null, "download_bytes": null,
                  "errors": [{"service": "vote", "key": "build", "line": 1, "column": 1, "code": "build_not_here",
                              "message": "Nothing is built here"}]})),
        meta(&["git", "compose_builds"]),
    ]);
    let sb = mock.sandbox();
    voting(&sb);
    std::fs::write(sb.work().join(".env"), "KEY=hunter2\n").unwrap();
    let mut client = mcp(&sb);
    let failed = client.call("deploy_status", json!({"deployment": DEPLOYMENT}));
    let hint = structured(&failed)["hint"].as_str().unwrap().to_owned();
    assert!(hint.contains("`compose_file` \"docker-compose.yml\" to run everything in that file"), "{hint}");
    assert!(hint.contains("apps_check with `deployment`") && hint.contains("`apps`, the names"), "{hint}");

    let looked = client.call("apps_check", json!({"deployment": DEPLOYMENT}));
    let looked = structured(&looked);
    assert_eq!((&looked["installable"], &looked["needs"][0]["name"]), (&json!(false), &json!("TITLE")), "{looked}");
    assert_eq!(looked["summary"][0], "service    vote  built from its code (the web page, port 80)");

    let file = json!({"from_git": true, "compose_file": FILE, "values": {"TITLE": "Cats"}, "env_file": ".env"});
    let sent = client.call("deploy_create", in_production(file));
    assert_eq!(structured(&sent)["status"], "in_progress", "{sent}");
    let reqs = mock.requests();
    assert_eq!(body(&reqs[3]), json!({"deployment_id": DEPLOYMENT}));
    let source = json!({"type": "git", "compose_file": FILE, "values": {"KEY": "hunter2", "TITLE": "Cats"}});
    assert_eq!(body(&reqs[6]), json!({"source": source}));

    // As a project of its own it lacks its code.
    let refused = client.call("apps_install", json!({"compose_file": "voting/deploy"}));
    let refused = structured(&refused);
    assert_eq!(refused["status"], "refused");
    assert!(refused["hint"].as_str().unwrap().contains("deploy_create runs it from there"), "{refused}");

    // What does not fit together is refused before anything is sent.
    for wrong in [
        json!({"from_git": true, "compose_file": FILE, "apps": ["web"]}),
        json!({"compose_file": FILE, "images": {"web": "a@sha256:b"}}),
        json!({"from_git": true, "compose_file": "../docker-compose.yml"}),
        json!({"from_git": true, "values": {"TITLE": "Cats"}}),
        json!({"from_git": true, "own_databases": ["db"]}),
        json!({"from_git": true, "compose_file": FILE, "env_file": "/etc/passwd"}),
    ] {
        assert_eq!(client.call("deploy_create", in_production(wrong.clone()))["isError"], true, "{wrong}");
    }
    for wrong in [json!({"app": "umami"}), json!({"project": PROJECT}), json!({"compose_file": "voting/deploy"})] {
        let mut args = wrong;
        args["deployment"] = json!(DEPLOYMENT);
        assert_eq!(client.call("apps_check", args.clone())["isError"], true, "{args}");
    }
    assert_eq!(mock.requests().len(), 10);
    let (_, transcript) = client.close();
    assert!(!transcript.contains("hunter2"), "an answer is never told");
}
