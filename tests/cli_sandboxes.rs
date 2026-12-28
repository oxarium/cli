//! `oxa sandbox` and its MCP tools against a scripted API (no backend): what is sent, what is printed, which files are
//! written, and the exit codes.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{ENV, McpClient, Mock, PROJECT, Reply, environments, ok, problem, structured};
use serde_json::{Value, json};

const BOX: &str = "0193b5e0-7c1a-7d2e-9f00-0000000000c1";
const COMMAND: &str = "0193b5e0-7c1a-7d2e-9f00-0000000000c2";
const UNTIL: &str = "2026-12-28T14:15:00Z";
/// The first bytes of a PNG.
const PNG: &str = "iVBORw0KGgo=";

fn merged(mut one: Value, more: Value) -> Value {
    one.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    one
}

fn ran(more: Value) -> Reply {
    let run = json!({
        "sandbox_id": BOX, "ends_at": null, "exit_code": 0, "problem": null, "detail": null, "disk_full": false,
        "stdout": "", "stderr": "", "truncated": false, "files": [], "files_truncated": false});
    // The API sends blanks while the command runs.
    (200, vec![], format!("   {}", merged(run, more)))
}

fn sandbox(state: &str, more: Value) -> Reply {
    let one = json!({
        "id": BOX, "environment_id": ENV, "image": "node:24-slim", "state": state, "end": null, "detail": null,
        "memory_mb": 512, "created_by": {"type": "token", "id": BOX, "name": "claude"},
        "created_at": "2026-12-28T14:00:00Z", "ends_at": if state == "running" { Some(UNTIL) } else { None }});
    ok(merged(one, more))
}

fn command(state: &str, more: Value) -> Reply {
    let one = json!({
        "id": COMMAND, "sandbox_id": BOX, "detached": true, "state": state, "exit_code": null, "problem": null,
        "disk_full": false, "stdout": "", "stderr": "", "truncated": false});
    ok(merged(one, more))
}

fn done() -> Reply {
    (204, vec![], String::new())
}

fn port() -> Reply {
    ok(
        json!({"port": 8000, "url": "https://sbx-1.apps.example.com/?key=k", "address": "https://sbx-1.apps.example.com",
              "key": "k"}),
    )
}

fn args<'a>(what: &[&'a str]) -> Vec<&'a str> {
    [&["--project", PROJECT, "--env", "production"], what].concat()
}

/// The requests without those that look for the environment.
fn sent(mock: &Mock) -> Vec<String> {
    let requests = mock.requests();
    let seen = requests.iter().filter(|r| !r.line.contains("/environments HTTP"));
    let short = |line: &str| line.replace(ENV, "E").replace(BOX, "B").replace(COMMAND, "C");
    seen.map(|r| short(r.line.trim_end_matches(" HTTP/1.1"))).collect()
}

fn body(mock: &Mock, nth: usize) -> Value {
    serde_json::from_str(&mock.requests()[nth].body).unwrap()
}

#[test]
fn one_call_takes_files_in_and_brings_files_out() {
    let mock = Mock::start(vec![
        ok(environments()),
        ran(json!({
            "exit_code": 3, "stdout": "two\n", "stderr": "careful\n", "disk_full": true,
            "files": [{"path": "out/a.png", "bytes": 8, "text": null, "base64": PNG, "left_out": null},
                      {"path": "../../.bashrc", "bytes": 2, "text": "hi", "base64": null, "left_out": null},
                      {"path": "big.bin", "bytes": 9_000_000, "text": null, "base64": null, "left_out": "too_large"}]})),
    ]);
    let sb = mock.sandbox().with("SECRET", "hunter2");
    std::fs::create_dir_all(sb.work().join("src")).unwrap();
    std::fs::write(sb.work().join("src/main.py"), "print(2)").unwrap();
    std::fs::write(sb.work().join("in.bin"), [0u8, 255]).unwrap();
    let what = [
        "sandbox",
        "run",
        "--image",
        "python:3.14-slim",
        "-f",
        "src/main.py",
        "-f",
        "in.bin:/data/in.bin",
        "-e",
        "SECRET",
        "-i",
        "--internet",
        "--memory",
        "256",
        "--timeout",
        "90s",
        "--collect",
        "out/*.png",
        "--label",
        "user=42",
        "--",
        "python",
        "src/main.py",
    ];
    let out = sb.run(&args(&what), "typed");
    out.expect(3);
    assert_eq!(out.stdout, "two\n");
    for want in ["careful", "disk is full", "1 file in sandbox-files", "its name leads somewhere else", "too large"] {
        assert!(out.stderr.contains(want), "{want}: {}", out.stderr);
    }
    assert_eq!(std::fs::read(sb.work().join("sandbox-files/out/a.png")).unwrap(), b"\x89PNG\r\n\x1a\n");
    assert!(!out.all_output().contains("hunter2"), "{}", out.all_output());
    assert_eq!(sent(&mock), ["POST /v1/environments/E/sandboxes/run"]);
    assert_eq!(
        body(&mock, 1),
        json!({
            "image": "python:3.14-slim", "memory_mb": 256, "labels": {"user": "42"}, "internet": true,
            "command": ["python", "src/main.py"], "env": {"SECRET": "hunter2"}, "timeout_s": 90, "stdin": "typed",
            "files": {"src/main.py": "print(2)", "/data/in.bin": {"base64": "AP8="}}, "collect": ["out/*.png"]
        })
    );
}

#[test]
fn how_a_command_ends_is_the_exit_code() {
    let mock = Mock::start(vec![
        ok(environments()),
        ran(json!({"exit_code": null, "problem": "out_of_memory"})),
        ok(environments()),
        ran(json!({"exit_code": null, "problem": "not_started", "detail": "There is no such image."})),
        ok(environments()),
        ran(json!({"ends_at": UNTIL})),
        ok(environments()),
        ran(json!({"exit_code": null, "problem": "timed_out", "stdout": "half"})),
        ok(environments()),
        problem(403, "forbidden"),
        ok(environments()),
        problem(409, "no_room"),
    ]);
    let sb = mock.sandbox();
    let out = sb.run(&args(&["sandbox", "run", "--", "a"]), "");
    out.expect(137);
    assert!(out.stderr.contains("--memory gives it more"), "{}", out.stderr);
    let out = sb.run(&args(&["sandbox", "run", "--", "a"]), "");
    out.expect(1);
    assert!(out.stderr.contains("There is no such image."), "{}", out.stderr);
    let out = sb.run(&args(&["sandbox", "run", "--keep", "10m", "--", "a"]), "");
    out.expect(0);
    assert!(out.stderr.contains(&format!("sandbox run --in {BOX} -- <command>")), "{}", out.stderr);
    let out = sb.run(&args(&["--json", "sandbox", "run", "--in", BOX, "--", "a"]), "");
    out.expect(124);
    assert_eq!((&out.json()["stdout"], out.stderr.as_str()), (&json!("half"), ""));
    let out = sb.run(&args(&["sandbox", "run", "--", "a"]), "");
    out.expect(3);
    assert!(out.stderr.contains("sandboxes:run"), "{}", out.stderr);
    sb.run(&args(&["sandbox", "run", "--", "a"]), "").expect(5);
    assert_eq!(body(&mock, 5)["keep_s"], 600);
    let there = json!({"sandbox_id": BOX, "command": ["a"], "timeout_s": 60});
    assert_eq!(body(&mock, 7), there, "one that is there has its sizes");
}

#[test]
fn a_directory_goes_in_as_one_archive_and_the_sandbox_ends_with_the_command() {
    let mock = Mock::start(vec![
        ok(environments()),
        sandbox("starting", json!({})),
        sandbox("running", json!({})),
        done(),
        ran(json!({"ends_at": UNTIL})),
        ran(json!({"ends_at": UNTIL, "stdout": "ok\n"})),
        done(),
    ]);
    let sb = mock.sandbox();
    std::fs::create_dir_all(sb.work().join("app/node_modules")).unwrap();
    std::fs::write(sb.work().join("app/a.txt"), "one line").unwrap();
    std::fs::write(sb.work().join("app/.env"), "KEY=hunter2").unwrap();
    std::fs::write(sb.work().join("app/node_modules/b.txt"), "left here").unwrap();
    let out = sb.run(&args(&["sandbox", "run", "--source", "app", "--folder", "/app", "--", "cat", "a.txt"]), "");
    out.expect(0);
    assert_eq!((out.stdout.as_str(), out.stderr.as_str()), ("ok\n", ""), "nothing lives on");
    assert_eq!(
        sent(&mock),
        [
            "POST /v1/environments/E/sandboxes",
            "GET /v1/sandboxes/B",
            "PUT /v1/sandboxes/B/files?path=%2Ftmp%2Foxa-source.tar",
            "POST /v1/environments/E/sandboxes/run",
            "POST /v1/environments/E/sandboxes/run",
            "DELETE /v1/sandboxes/B",
        ]
    );
    let requests = mock.requests();
    let archive = &requests[3];
    assert_eq!(archive.header("content-type"), Some("application/octet-stream"));
    assert!(archive.body.contains("one line") && archive.body.contains("ustar"), "a plain tar");
    assert!(!archive.body.contains("hunter2") && !archive.body.contains("left here"), "what deploy leaves out");
    assert_eq!(body(&mock, 4)["command"][2], "tar -xf /tmp/oxa-source.tar && rm /tmp/oxa-source.tar");
    assert_eq!((&body(&mock, 4)["folder"], &body(&mock, 5)["folder"]), (&json!("/app"), &json!("/app")));
    assert_eq!((&body(&mock, 1)["internet"], &body(&mock, 1)["timeout_s"]), (&json!(false), &json!(960)));
}

#[test]
fn a_sandbox_that_did_not_fill_is_ended() {
    let mock = Mock::start(vec![
        ok(environments()),
        sandbox("running", json!({})),
        done(),
        ran(json!({"exit_code": 127, "ends_at": UNTIL})),
        done(),
        ok(environments()),
        sandbox("ended", json!({"end": "failed", "detail": "The image cannot be loaded."})),
    ]);
    let sb = mock.sandbox();
    let out = sb.run(&args(&["sandbox", "run", "--source", ".", "--", "a"]), "");
    out.expect(5);
    assert!(out.stderr.contains("no `sh` or no `tar`"), "{}", out.stderr);
    assert_eq!(sent(&mock).last().unwrap(), "DELETE /v1/sandboxes/B");
    let out = sb.run(&args(&["sandbox", "run", "--port", "80", "--", "a"]), "");
    out.expect(1);
    assert!(out.stderr.contains("The image cannot be loaded."), "{}", out.stderr);
}

#[test]
fn a_port_gets_an_address_and_the_command_runs_on() {
    let start = |after: Reply| {
        vec![ok(environments()), sandbox("running", json!({})), done(), command("running", json!({})), port(), after]
    };
    let crashed = command("ended", json!({"exit_code": 0, "stderr": "port in use\n"}));
    let mock = Mock::start([start(command("running", json!({}))), start(crashed), vec![done()]].concat());
    let sb = mock.sandbox();
    std::fs::write(sb.work().join("a.html"), "hi").unwrap();
    let what = ["sandbox", "run", "--port", "8000", "--as-localhost", "-f", "a.html", "--", "serve"];
    let out = sb.run(&args(&what), "");
    out.expect(0);
    assert_eq!(out.stdout, "https://sbx-1.apps.example.com/?key=k\n");
    assert!(out.stderr.contains(&format!("sandbox logs {BOX} {COMMAND}")), "{}", out.stderr);
    assert!(out.stderr.contains(&format!("sandbox end {BOX}")), "{}", out.stderr);
    assert_eq!(body(&mock, 1), json!({"internet": false, "timeout_s": 900, "wait_s": 25}));
    assert_eq!(mock.requests()[2].body, "hi");
    assert_eq!(body(&mock, 3), json!({"command": ["serve"], "detach": true, "wait_s": 25}));
    assert_eq!(body(&mock, 4), json!({"port": 8000, "as_localhost": true}));
    // One that ends at once serves nobody.
    let out = sb.run(&args(&what), "");
    out.expect(1);
    assert!(
        out.stderr.contains("port in use") && out.stderr.contains("nothing answers at port 8000"),
        "{}",
        out.stderr
    );
    assert_eq!(out.stdout, "");
    assert_eq!(sent(&mock).last().unwrap(), "DELETE /v1/sandboxes/B");
}

#[test]
fn the_first_address_waits_for_its_certificate() {
    let later = |wait: &str| {
        let why =
            json!({"status": 409, "code": "no_address", "title": "Conflict", "detail": "Its certificate is made."});
        (409, vec![("Retry-After", wait.to_owned())], why.to_string())
    };
    let start = || vec![ok(environments()), sandbox("running", json!({})), command("running", json!({}))];
    let soon = [start(), vec![later("0"), later("0"), port(), command("running", json!({}))]].concat();
    let mock = Mock::start([soon, start(), vec![later("900"), done()]].concat());
    let sb = mock.sandbox();
    let what = ["sandbox", "run", "--port", "8000", "--", "serve"];
    let out = sb.run(&args(&what), "");
    out.expect(0);
    assert_eq!(out.stdout, "https://sbx-1.apps.example.com/?key=k\n");
    // A quarter of an hour is no wait, and the sandbox is not left behind.
    let out = sb.run(&args(&what), "");
    out.expect(5);
    assert!(out.stderr.contains("Its certificate is made."), "{}", out.stderr);
    assert_eq!(sent(&mock).last().unwrap(), "DELETE /v1/sandboxes/B");
}

#[test]
fn what_lives_what_it_prints_and_its_end() {
    let list = json!({"data": [
        {"id": BOX, "image": "node:24-slim", "state": "running", "memory_mb": 512, "created_at": "2026-12-28T14:00:00Z",
         "created_by": {"type": "app", "id": null, "name": null}, "ends_at": UNTIL},
        {"id": COMMAND, "image": "a\u{1b}[2J", "state": "ended", "end": "time_over", "memory_mb": 1024,
         "created_at": "2026-12-28T13:00:00Z", "created_by": {"type": "token", "name": "claude"}, "ends_at": UNTIL}],
        "next_cursor": null});
    let mock = Mock::start(vec![
        ok(environments()),
        ok(list),
        command("ended", json!({"exit_code": 2, "stdout": "listening\n"})),
        done(),
        done(),
        ok(environments()),
        ok(json!({"data": [], "next_cursor": null})),
    ]);
    let sb = mock.sandbox();
    let out = sb.run(&args(&["sandbox", "ls"]), "");
    out.expect(0);
    for want in ["running", "time over", "512.0 MiB", "app", "claude", "a\\u{1b}[2J"] {
        assert!(out.stdout.contains(want), "{want}: {}", out.stdout);
    }
    let out = sb.run(&args(&["sandbox", "logs", BOX, COMMAND]), "");
    out.expect(0);
    assert_eq!(out.stdout, "listening\n");
    assert!(out.stderr.contains("exit code 2"), "{}", out.stderr);
    sb.run(&args(&["sandbox", "end", BOX, COMMAND]), "").expect(0);
    let out = sb.run(&args(&["sandbox", "ls"]), "");
    assert!(out.stderr.contains("sandbox run -- <command>"), "{}", out.stderr);
    assert_eq!(
        sent(&mock)[..4],
        [
            "GET /v1/environments/E/sandboxes",
            "GET /v1/sandboxes/B/commands/C",
            "DELETE /v1/sandboxes/B",
            "DELETE /v1/sandboxes/C"
        ]
    );
}

#[test]
fn mistakes_cost_no_call() {
    let mock = Mock::start(vec![]);
    let sb = mock.sandbox();
    for (what, code) in [
        (vec!["run"], 2),
        (vec!["run", "--in", BOX, "--image", "a", "--", "b"], 2),
        (vec!["run", "--port", "80", "--collect", "*", "--", "b"], 2),
        (vec!["run", "--as-localhost", "--", "b"], 2),
        (vec!["run", "-f", "missing.txt", "--", "b"], 1),
        (vec!["run", "-f", ".", "--", "b"], 2),
        (vec!["run", "--source", "missing", "--", "b"], 1),
        (vec!["run", "--label", "x", "--", "b"], 2),
        (vec!["end"], 2),
        (vec!["end", "not-an-id"], 2),
    ] {
        sb.run(&args(&[&["sandbox"], &what[..]].concat()), "").expect(code);
    }
    assert!(mock.requests().is_empty());
}

#[test]
fn an_agent_runs_code_and_sees_what_it_has_drawn() {
    let mock = Mock::start(vec![
        ok(environments()),
        ran(json!({"stdout": "drawn\n", "ends_at": UNTIL,
                   "files": [{"path": "a.png", "bytes": 8, "text": null, "base64": PNG, "left_out": null}]})),
        done(),
        ok(json!({"path": "out", "entries": [{"name": "a.png", "kind": "file", "bytes": 8, "modified_at": null}],
                  "truncated": false})),
        command("running", json!({"stdout": "listening\n"})),
        done(),
    ]);
    let mut mcp = McpClient::start(&mock.sandbox());
    mcp.initialize("2025-06-18");
    let result = mcp.call(
        "sandbox_run",
        json!({"project": PROJECT, "command": ["python", "plot.py"], "files": {"plot.py": "plot()"}, "collect": ["*.png"],
               "keep_seconds": 60, "reason": "try the plot"}),
    );
    let value = structured(&result);
    assert_eq!((&value["exit_code"], &value["stdout"]), (&json!(0), &json!("drawn\n")));
    assert_eq!((&value["sandbox_id"], &value["files"][0]["picture"]), (&json!(BOX), &json!(1)));
    let pictures: Vec<&Value> =
        result["content"].as_array().unwrap().iter().filter(|part| part["type"] == "image").collect();
    assert_eq!(pictures.len(), 1, "{result}");
    assert_eq!((&pictures[0]["data"], &pictures[0]["mimeType"]), (&json!(PNG), &json!("image/png")));
    let asked = body(&mock, 1);
    assert_eq!(asked["files"], json!({"plot.py": "plot()"}));
    assert_eq!((&asked["keep_s"], &asked["internet"]), (&json!(60), &json!(false)));
    assert_eq!(mock.requests()[1].header("x-change-reason"), Some("try the plot"));

    let write = json!({"sandbox_id": BOX, "path": "b.txt", "content": "text", "reason": "one more try"});
    assert_eq!(structured(&mcp.call("sandbox_file", write))["status"], "written");
    let written = &mock.requests()[2];
    assert_eq!((written.body.as_str(), written.header("x-change-reason")), ("text", Some("one more try")));
    let result = mcp.call("sandbox_file", json!({"sandbox_id": BOX, "path": "out"}));
    assert_eq!(structured(&result)["entries"][0]["name"], "a.png");
    let result = mcp.call("sandbox_run", json!({"sandbox_id": BOX, "command_id": COMMAND}));
    assert_eq!(
        (&structured(&result)["status"], &structured(&result)["stdout"]),
        (&json!("running"), &json!("listening\n"))
    );
    let result = mcp.call("sandbox_end", json!({"sandbox_id": BOX}));
    assert_eq!(structured(&result)["status"], "ended");
    let result = mcp.call("sandbox_run", json!({"command_id": COMMAND}));
    assert_eq!(result["isError"], true, "{result}");
    assert_eq!(
        sent(&mock)[1..],
        [
            "PUT /v1/sandboxes/B/files?path=b.txt",
            "GET /v1/sandboxes/B/files?path=out",
            "GET /v1/sandboxes/B/commands/C",
            "DELETE /v1/sandboxes/B"
        ]
    );
}
