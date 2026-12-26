//! `oxa exec` against a scripted API: the stream of a preview (output, input, the exit code, a real terminal, how it
//! ends), and the commands of production, which wait for an approval.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::OpenOptionsExt;
use std::process::{Child, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use common::{
    ENV, McpClient, Mock, Out, PROJECT, Reply, Sandbox, TOKEN, environments, ok, problem, read_head, respond,
    structured, websocket,
};
use rustix::fs::OFlags;
use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use rustix::termios::{LocalModes, Winsize, tcgetattr, tcsetwinsize};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::{Message, WebSocket};

const WEB: &str = "0193b5e0-7c1a-7d2e-9f00-000000000020";
const COMMAND: &str = "0193b5e0-7c1a-7d2e-9f00-000000000021";
const APPROVAL: &str = "0193b5e0-7c1a-7d2e-9f00-00000000000d";
const SOON: Duration = Duration::from_secs(20);

// ---------------------------------------------------------------- the API

type Stream = WebSocket<TcpStream>;
type Script = Box<dyn FnOnce(&mut Stream) + Send>;

/// A preview with one service.
struct Api {
    url: String,
    /// The first message of the stream.
    start: Arc<Mutex<Option<Value>>>,
}

impl Api {
    /// `script` is what the API does with the stream, after its first message.
    fn start(script: impl FnOnce(&mut Stream) + Send + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let start = Arc::new(Mutex::new(None));
        let seen = Arc::clone(&start);
        let script: Mutex<Option<Script>> = Mutex::new(Some(Box::new(script)));
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let Some((line, headers)) = read_head(&mut stream) else { continue };
                match line.split(' ').nth(1).unwrap_or("") {
                    path if path.ends_with("/environments") => respond(&mut stream, 200, &preview()),
                    path if path == format!("/v1/environments/{ENV}/services") => {
                        respond(&mut stream, 200, &json!({"data": [service(WEB, "web", "web")]}));
                    }
                    path if path == format!("/v1/environments/{ENV}/services/{WEB}/terminal") => {
                        assert_eq!(common::header(&headers, "authorization"), Some(format!("Bearer {TOKEN}").as_str()));
                        let mut ws = websocket(stream, &headers, "oxarium-exec.v1");
                        *seen.lock().unwrap() = Some(word(&mut ws));
                        script.lock().unwrap().take().expect("one stream")(&mut ws);
                    }
                    path => panic!("{path}"),
                }
            }
        });
        Self { url, start }
    }

    fn sandbox(&self) -> Sandbox {
        Sandbox::new().with("OXA_API_URL", &self.url).with("OXA_TOKEN", TOKEN)
    }

    /// `oxa exec` in the preview, with `stdin` piped in.
    fn exec(&self, args: &[&str], stdin: &str) -> Out {
        self.sandbox().run(&in_preview(args), stdin)
    }

    fn started_with(&self) -> Value {
        self.start.lock().unwrap().take().expect("a stream was opened")["start"].take()
    }
}

fn in_preview<'a>(args: &[&'a str]) -> Vec<&'a str> {
    [&["exec", "--project", PROJECT, "--env", "pr-12"][..], args].concat()
}

fn preview() -> Value {
    json!({"data": [{"id": ENV, "project_id": PROJECT, "name": "pr-12", "kind": "preview",
                     "variables_count": 0, "created_at": "2026-12-11T09:00:00Z"}]})
}

fn service(id: &str, name: &str, kind: &str) -> Value {
    json!({"service_id": id, "service_name": name, "kind": kind, "runtime": "container",
           "status": "running", "deployment_id": "0193b5e0-7c1a-7d2e-9f00-000000000030"})
}

/// The next text of the client.
fn word(ws: &mut Stream) -> Value {
    match ws.read().unwrap() {
        Message::Text(text) => serde_json::from_str(&text).unwrap(),
        other => panic!("{other:?}"),
    }
}

/// The next piece of the command's input.
fn input(ws: &mut Stream) -> Vec<u8> {
    match ws.read().unwrap() {
        Message::Binary(piece) => {
            assert!(piece.len() <= 32 << 10 && piece[0] == 0, "{} bytes for {}", piece.len(), piece[0]);
            piece[1..].to_vec()
        }
        other => panic!("{other:?}"),
    }
}

fn say(ws: &mut Stream, value: &Value) {
    ws.send(Message::text(value.to_string())).unwrap();
}

fn started(ws: &mut Stream) {
    say(ws, &json!({"started": {"instance_id": "0193b5e0-7c1a-7d2e-9f00-000000000050"}}));
}

fn print(ws: &mut Stream, channel: u8, text: &str) {
    ws.send(Message::binary([&[channel][..], text.as_bytes()].concat())).unwrap();
}

/// The last word, and the goodbye.
fn ended(ws: &mut Stream, exit_code: Option<i64>, problem: Option<&str>) {
    say(ws, &json!({"ended": {"exit_code": exit_code, "problem": problem}}));
    ws.close(None).unwrap();
    while ws.read().is_ok() {}
}

/// The code of the client's goodbye.
fn goodbye(ws: &mut Stream) -> CloseCode {
    loop {
        if let Message::Close(frame) = ws.read().unwrap() {
            return frame.unwrap().code;
        }
    }
}

// ---------------------------------------------------------------- a stream

#[test]
fn the_output_and_the_exit_code_are_the_ones_of_the_command() {
    let api = Api::start(|ws| {
        started(ws);
        assert_eq!(word(ws), json!({"eof": true}), "without -i the command has no input");
        print(ws, 1, "one\n");
        print(ws, 2, "careful\n");
        print(ws, 1, "two");
        ended(ws, Some(3), None);
    });
    let out = api.exec(&["-e", "A=b=c", "web", "--", "sh", "-c", "exit 3"], "not for the command");
    out.expect(3);
    assert_eq!((out.stdout.as_str(), out.stderr.as_str()), ("one\ntwo", "careful\n"));
    let start = json!({"command": ["sh", "-c", "exit 3"], "env": {"A": "b=c"}, "terminal": null, "instance_id": null});
    assert_eq!(api.started_with(), start);
}

#[test]
fn input_goes_through_whole() {
    let api = Api::start(|ws| {
        started(ws);
        while let Message::Binary(piece) = ws.read().unwrap() {
            assert!(piece.len() <= 32 << 10 && piece[0] == 0, "{} bytes for {}", piece.len(), piece[0]);
            ws.send(Message::binary([&[1][..], &piece[1..]].concat())).unwrap();
        }
        ended(ws, Some(0), None);
    });
    let text: String = (0..100_000).map(|n| format!("{n:09}\n")).collect();
    let out = api.exec(&["-i", "--", "cat"], &text);
    out.expect(0);
    assert!(out.stdout == text, "{} of {} bytes", out.stdout.len(), text.len());
}

#[test]
fn a_command_that_the_api_refuses() {
    let api = Api::start(|ws| {
        say(
            ws,
            &json!({"refused": {"status": 409, "code": "too_many_commands", "title": "Too many commands",
                                    "detail": "8 commands run in this instance already."}}),
        );
        ws.close(None).unwrap();
        while ws.read().is_ok() {}
    });
    let out = api.exec(&["web", "--", "ls"], "");
    out.expect(5);
    assert!(out.stderr.contains("8 commands run in this instance already. (409 too_many_commands)"), "{}", out.stderr);
}

#[test]
fn a_command_that_does_not_end_by_itself() {
    let run = |problem: &'static str, args: &[&str]| {
        let api = Api::start(move |ws| {
            if problem != "not_found" {
                started(ws);
            }
            ended(ws, None, Some(problem));
        });
        api.exec(args, "")
    };
    let out = run("not_found", &["web", "--", "artisan"]);
    out.expect(127);
    assert!(out.stderr.contains("no program \"artisan\""), "{}", out.stderr);
    let out = run("container_ended", &["web", "--", "ls"]);
    out.expect(1);
    assert!(out.stderr.contains("oxa services show web"), "{}", out.stderr);
    run("access_ended", &["web", "--", "ls"]).expect(3);
}

#[test]
fn a_connection_that_breaks_is_no_success() {
    let api = Api::start(started);
    let out = api.exec(&["web", "--", "ls"], "");
    out.expect(1);
    assert!(out.stderr.contains("the connection was lost"), "{}", out.stderr);
}

#[test]
fn the_time_limit_ends_the_command() {
    let (code, said) = channel();
    let api = Api::start(move |ws| {
        started(ws);
        code.send(goodbye(ws)).unwrap();
    });
    let out = api.exec(&["--timeout", "1s", "web", "--", "sleep", "60"], "");
    out.expect(124);
    assert!(out.stderr.contains("stopped after 1s"), "{}", out.stderr);
    assert_eq!(said.recv_timeout(SOON).unwrap(), CloseCode::Away);
}

/// `oxa exec` that goes on until something ends it.
fn spawn(sb: &Sandbox, args: &[&str]) -> Child {
    let mut command = sb.command(&sb.work(), &in_preview(args));
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap()
}

fn kill(child: &Child, signal: &str) {
    let kill = std::process::Command::new("kill").args([signal, &child.id().to_string()]).status();
    assert!(kill.unwrap().success());
}

fn exit_code(mut child: Child) -> Option<i32> {
    let deadline = Instant::now() + SOON;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status.code();
        }
        assert!(Instant::now() < deadline, "it has not ended");
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_signal_ends_the_command_and_this_program() {
    let (code, said) = channel();
    let api = Api::start(move |ws| {
        started(ws);
        print(ws, 1, "ready\n");
        code.send(goodbye(ws)).unwrap();
    });
    let sb = api.sandbox();
    let mut child = spawn(&sb, &["web", "--", "sleep", "60"]);
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
    assert_eq!(line, "ready\n");
    kill(&child, "-INT");
    assert_eq!(exit_code(child), Some(130));
    assert_eq!(said.recv_timeout(SOON).unwrap(), CloseCode::Away);
}

#[test]
fn a_reader_that_has_enough_ends_the_command() {
    let api = Api::start(|ws| {
        started(ws);
        while ws.send(Message::binary([&[1][..], b"a line\n"].concat())).is_ok() {
            thread::sleep(Duration::from_millis(1));
        }
    });
    let sb = api.sandbox();
    let mut child = spawn(&sb, &["web", "--", "yes"]);
    let mut line = String::new();
    // Read, and dropped: `oxa exec … | head -1`.
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
    assert_eq!(line, "a line\n");
    assert_eq!(exit_code(child), Some(141));
}

// ---------------------------------------------------------------- a terminal

/// A terminal: the side of the one who types, and the side of the program.
fn terminal() -> (File, File) {
    let here = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).unwrap();
    grantpt(&here).unwrap();
    unlockpt(&here).unwrap();
    let name = ptsname(&here, Vec::new()).unwrap().into_string().unwrap();
    let no_control = i32::try_from(OFlags::NOCTTY.bits()).unwrap();
    let there = OpenOptions::new().read(true).write(true).custom_flags(no_control).open(name).unwrap();
    (File::from(here), there)
}

fn resize(terminal: &File, cols: u16, rows: u16) {
    tcsetwinsize(terminal, Winsize { ws_row: rows, ws_col: cols, ws_xpixel: 0, ws_ypixel: 0 }).unwrap();
}

/// Whether it waits for whole lines, as a shell's terminal does.
fn takes_lines(terminal: &File) -> bool {
    tcgetattr(terminal).unwrap().local_modes.contains(LocalModes::ICANON)
}

/// What comes out of the terminal, until `end` has come.
fn screen(mut terminal: File) -> Receiver<Vec<u8>> {
    let (pieces, screen) = channel();
    thread::spawn(move || {
        let mut piece = [0; 1024];
        while let Ok(n @ 1..) = terminal.read(&mut piece) {
            if pieces.send(piece[..n].to_vec()).is_err() {
                return;
            }
        }
    });
    screen
}

fn wait_until(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + SOON;
    while !check() {
        assert!(Instant::now() < deadline, "{what}");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_terminal_is_lent_and_given_back() {
    let (typed, arrived) = channel();
    let api = Api::start(move |ws| {
        started(ws);
        let mut keys = Vec::new();
        while !keys.ends_with(b"\x03") {
            keys.extend(input(ws));
        }
        typed.send(keys).unwrap();
        assert_eq!(word(ws), json!({"resize": {"cols": 100, "rows": 30}}));
        print(ws, 1, "bye\r\n");
        ended(ws, Some(5), None);
    });
    let (mut here, there) = terminal();
    resize(&there, 120, 40);
    let sb = api.sandbox();
    let mut child = sb
        .command(&sb.work(), &in_preview(&["web"]))
        .stdin(there.try_clone().unwrap())
        .stdout(there.try_clone().unwrap())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let screen = screen(here.try_clone().unwrap());
    wait_until("each key goes out as it is pressed", || !takes_lines(&there));
    let size = json!({"cols": 120, "rows": 40});
    assert_eq!(api.started_with(), json!({"command": null, "env": {}, "terminal": size, "instance_id": null}));

    here.write_all(b"ls\r\x03").unwrap();
    assert_eq!(arrived.recv_timeout(SOON).unwrap(), b"ls\r\x03", "Ctrl-C is a key like any other");
    resize(&there, 100, 30);
    kill(&child, "-WINCH");

    let mut shown = Vec::new();
    while !shown.ends_with(b"bye\r\n") {
        shown.extend(screen.recv_timeout(SOON).unwrap());
    }
    assert_eq!(shown, b"bye\r\n", "nothing that was typed is shown by this side");
    let mut said = String::new();
    child.stderr.take().unwrap().read_to_string(&mut said).unwrap();
    assert_eq!(said, "Connected to web in 0193b5e0-7c1a-7d2e-9f00-00000000000a/pr-12.\n");
    assert_eq!(exit_code(child), Some(5));
    assert!(takes_lines(&there), "the terminal is as it was before");
}

// ---------------------------------------------------------------- which service

#[test]
fn the_only_service_needs_no_name() {
    let services = |names: &[(&str, &str)]| -> Reply {
        ok(json!({"data": names.iter().map(|(name, kind)| service(WEB, name, kind)).collect::<Vec<_>>()}))
    };
    let run = |services: Reply, args: &[&str]| {
        let mock = Mock::start(vec![ok(preview()), services, problem(403, "forbidden")]);
        (mock.sandbox().run(&in_preview(args), ""), mock.requests())
    };
    let (out, requests) = run(services(&[("nightly", "cron"), ("web", "web")]), &["--", "ls"]);
    out.expect(3);
    assert!(out.stderr.contains("scope services:exec"), "{}", out.stderr);
    assert_eq!(requests[2].line, format!("GET /v1/environments/{ENV}/services/{WEB}/terminal HTTP/1.1"));

    let (out, _) = run(services(&[("api", "web"), ("web", "web")]), &["--", "ls"]);
    out.expect(2);
    assert!(out.stderr.contains("oxa exec <service> (api, web)"), "{}", out.stderr);

    let (out, _) = run(services(&[("web", "web")]), &["ls", "--", "-l"]);
    out.expect(4);
    assert!(out.stderr.contains("\"ls\" not found") && out.stderr.contains("comes after --"), "{}", out.stderr);
}

#[test]
fn what_is_missing_is_said_before_any_request() {
    let sb = Sandbox::new();
    let out = sb.run(&in_preview(&["web"]), "");
    out.expect(2);
    assert!(out.stderr.contains("oxa exec <service> -- <command>"), "{}", out.stderr);
    sb.run(&in_preview(&["-e", "NOT_SET_HERE", "web", "--", "ls"]), "").expect(2);
    let out = sb.run(&in_preview(&["-e", "not a name=hunter2", "web", "--", "ls"]), "");
    out.expect(2);
    assert!(!out.all_output().contains("hunter2"), "{}", out.all_output());
}

// ---------------------------------------------------------------- production

fn on_production<'a>(args: &[&'a str]) -> Vec<&'a str> {
    [&["exec", "--project", PROJECT, "--env", "production"][..], args].concat()
}

fn web() -> Reply {
    ok(json!({"data": [service(WEB, "web", "web")]}))
}

fn command(state: &str, exit_code: Option<i64>, stdout: &str) -> Reply {
    let body = json!({"id": COMMAND, "service_id": WEB, "instance_id": "0193b5e0-7c1a-7d2e-9f00-000000000050",
        "command": ["php", "artisan", "migrate"], "state": state, "exit_code": exit_code, "problem": null,
        "stdout": stdout, "stderr": "", "truncated": false, "created_at": "2026-12-27T09:00:00Z",
        "started_at": "2026-12-27T09:00:01Z", "ended_at": null});
    (201, vec![], body.to_string())
}

fn approval(status: &str) -> Reply {
    let body = json!({"id": APPROVAL, "workspace_id": "w", "status": status, "action": "service.exec",
        "resource": {"project_id": PROJECT, "project_name": "shop", "environment_id": ENV,
                     "environment_name": "production", "environment_kind": "production", "key": null, "service_id": WEB,
                     "detail": "web: php artisan migrate",
                     "exec": {"command": ["php", "artisan", "migrate"], "env": ["OC_PASS"], "stdin_bytes": 7,
                              "timeout_s": 90}},
        "requested_by": {"type": "token", "id": null, "name": "agent"},
        "requested_at": "2026-12-27T09:00:00Z", "expires_at": "2027-01-03T09:00:00Z",
        "decided_by": null, "decided_at": null, "note": null, "reason": null});
    (if status == "pending" { 202 } else { 200 }, vec![], body.to_string())
}

#[test]
fn production_waits_for_an_approval_and_runs_once() {
    let mock = Mock::start(vec![
        ok(environments()),
        web(),
        approval("pending"),
        approval("approved"),
        command("running", None, ""),
        command("ended", Some(4), "1 migration\n"),
    ]);
    let args = ["-i", "-e", "OC_PASS=s3cret", "--timeout", "90s", "--wait", "web", "--", "php", "artisan", "migrate"];
    let out = mock.sandbox().run(&on_production(&args), "hello\u{e9}");
    out.expect(4);
    assert_eq!(out.stdout, "1 migration\n");
    assert!(out.stderr.contains("still running"), "{}", out.stderr);
    assert!(!out.all_output().contains("s3cret"));

    let requests = mock.requests();
    let line = |n: usize| requests[n].line.trim_end_matches(" HTTP/1.1");
    let commands = format!("/v1/environments/{ENV}/services/{WEB}/commands");
    assert_eq!(line(2), format!("POST {commands}"));
    assert_eq!(line(3), format!("GET /v1/approvals/{APPROVAL}"));
    assert_eq!(line(4), format!("POST {commands}"));
    assert_eq!(line(5), format!("GET {commands}/{COMMAND}?wait_s=20"));
    assert_eq!(requests[2].body, requests[4].body, "an approval fits the same call only");
    assert_eq!((requests[2].header("x-approval-id"), requests[4].header("x-approval-id")), (None, Some(APPROVAL)));
    let body: Value = serde_json::from_str(&requests[2].body).unwrap();
    assert_eq!(
        body,
        json!({"command": ["php", "artisan", "migrate"], "env": {"OC_PASS": "s3cret"}, "stdin": "hello\u{e9}",
               "timeout_s": 90, "instance_id": null, "wait_s": 20})
    );
}

#[test]
fn a_script_hears_of_the_approval_at_once_and_comes_again() {
    let mock = Mock::start(vec![ok(environments()), web(), approval("pending")]);
    let out = mock.sandbox().run(&on_production(&["web", "--", "php", "artisan", "migrate"]), "");
    out.expect(10);
    assert!(out.stdout.contains("waiting for approval") && out.stdout.contains("web: php artisan migrate"));
    assert!(out.stderr.contains(&format!("--approval {APPROVAL}")), "{}", out.stderr);

    let mock = Mock::start(vec![ok(environments()), web(), command("ended", Some(0), "done\n")]);
    let args = ["--json", "--approval", APPROVAL, "web", "--", "php", "artisan", "migrate"];
    let out = mock.sandbox().run(&on_production(&args), "");
    out.expect(0);
    assert_eq!((&out.json()["id"], &out.json()["stdout"]), (&json!(COMMAND), &json!("done\n")));
    assert_eq!(out.stderr, "");
    assert_eq!(mock.requests()[2].header("x-approval-id"), Some(APPROVAL));
}

#[test]
fn a_rejected_command_does_not_run() {
    let mock = Mock::start(vec![ok(environments()), web(), approval("pending"), approval("rejected")]);
    let out = mock.sandbox().run(&on_production(&["--wait", "web", "--", "php", "artisan", "migrate"]), "");
    out.expect(11);
    assert!(out.stderr.contains("rejected"), "{}", out.stderr);
    assert_eq!(mock.requests().len(), 4);
}

#[test]
fn whoever_approves_sees_all_of_the_command() {
    let mock = Mock::start(vec![approval("approved")]);
    let out = mock.sandbox().run(&["approvals", "get", APPROVAL], "");
    out.expect(0);
    for line in [
        "Command       php artisan migrate\n",
        "Variables     OC_PASS\n",
        "Input         7 bytes, which nobody is shown\n",
        "Time limit    1m 30s\n",
    ] {
        assert!(out.stdout.contains(line), "{line:?} is not in {}", out.stdout);
    }
}

#[test]
fn production_has_no_terminal_for_a_token() {
    let project = json!({"id": PROJECT, "workspace_id": "0193b5e0-7c1a-7d2e-9f00-00000000000c", "name": "Shop",
                         "slug": "shop", "created_at": "2026-12-11T09:00:00Z", "updated_at": "2026-12-11T09:00:00Z"});
    let meta = json!({"version": "0.2.0", "setup_required": false, "features": [],
                      "console_url": "https://console.example.com"});
    let mock = Mock::start(vec![ok(environments()), web(), ok(project), ok(meta), ok(common::workspaces())]);
    let out = mock.sandbox().run(&on_production(&["-i", "web"]), "");
    out.expect(2);
    let page = "https://console.example.com/w/acme/p/shop/env/production/compute/terminal?service=web";
    assert!(out.stderr.contains(page), "{}", out.stderr);
}

// ---------------------------------------------------------------- the tool for agents

#[test]
fn an_agent_runs_a_command_after_its_approval() {
    let mock = Mock::start(vec![
        ok(environments()),
        web(),
        approval("pending"),
        ok(environments()),
        web(),
        command("running", None, ""),
        command("ended", Some(4), "1 migration\n"),
    ]);
    let mut client = McpClient::start(&mock.sandbox());
    client.initialize("2025-06-18");
    let refused = client.call("services_exec", json!({"environment": "production", "service": "web"}));
    assert_eq!(structured(&refused)["error"]["code"], "validation_failed");

    let mut args = json!({"project": PROJECT, "environment": "production", "service": "web", "timeout_seconds": 90,
        "command": ["php", "artisan", "migrate"], "env": {"OC_PASS": "s3cret"}, "stdin": "hello"});
    let held = client.call("services_exec", args.clone());
    let held = structured(&held);
    assert_eq!((&held["status"], &held["approval_id"]), (&json!("held_for_approval"), &json!(APPROVAL)));
    assert!(held["message"].as_str().unwrap().contains("call this tool again"), "{held}");

    args["approval_id"] = json!(APPROVAL);
    let ended = client.call("services_exec", args);
    let ended = structured(&ended);
    assert_eq!((&ended["status"], &ended["exit_code"]), (&json!("ended"), &json!(4)));
    assert_eq!((&ended["stdout"], &ended["truncated"]), (&json!("1 migration\n"), &json!(false)));

    let requests = mock.requests();
    assert_eq!(requests[2].body, requests[5].body, "an approval fits the same call only");
    assert_eq!(requests[5].header("x-approval-id"), Some(APPROVAL));
    let again = format!("GET /v1/environments/{ENV}/services/{WEB}/commands/{COMMAND}?wait_s=");
    assert!(requests[6].line.starts_with(&again), "{}", requests[6].line);
    let (code, transcript) = client.close();
    assert_eq!(code, 0);
    assert!(!transcript.contains("s3cret"));
}
