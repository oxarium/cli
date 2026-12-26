//! `oxa apps` and `oxa deploy --compose` against a scripted API (no backend): what is sent, what is printed, and the exit
//! codes.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{ENV, Mock, PROJECT, Reply, Sandbox, environments, ok, problem, workspaces};
use serde_json::{Value, json};

const WORKSPACE: &str = "0193b5e0-7c1a-7d2e-9f00-00000000000c";
const DEPLOYMENT: &str = "0193b5e0-7c1a-7d2e-9f00-000000000020";
const APPROVAL: &str = "0193b5e0-7c1a-7d2e-9f00-00000000000d";
const COMPOSE: &str = "services:\n  app:\n    image: ghcr.io/acme/shop:1\n    environment:\n      KEY: ${API_KEY}\n";

fn summary(slug: &str, name: &str, description: &str, category: &str) -> Value {
    json!({"slug": slug, "name": name, "description": description, "category": category, "tags": ["self-hosted"],
           "memory_mb": 300, "managed": ["postgres"], "logo_url": format!("/v1/apps/{slug}/logo?v=9c41d7e0a2b6"),
           "revision": "3f2a", "translations": {"id": {"description": "Statistik situs"}}})
}

fn catalogue() -> Reply {
    ok(json!({"generated_at": "2026-12-26T14:11:02Z", "data": [
        summary("n8n", "n8n", "Workflows that connect your apps.", "automation"),
        summary("umami", "Umami", "Website statistics without cookies.", "analytics")]}))
}

fn umami() -> Reply {
    let mut app = summary("umami", "Umami", "Website statistics without cookies.", "analytics");
    let more = json!({"website": "https://umami.is", "docs": null, "source": null, "updated_at": "2026-12-26T14:11:02Z",
                      "compose": "services: {}\n", "settings": {"login": {"user": "admin", "password": "umami"}},
                      "download_bytes": 191_260_262, "questions": [email()]});
    app.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    ok(app)
}

fn email() -> Value {
    json!({"name": "ADMIN_EMAIL", "label": "First account", "type": "email", "choices": [], "default": null,
           "optional": false, "generated": false})
}

/// A check that finds nothing in the way, with `more` on top.
fn check(more: Value) -> Reply {
    let mut check = json!({
        "services": [{"name": "umami", "compose_name": "umami", "kind": "web", "image": "ghcr.io/umami/umami:3",
                      "job": false, "waits_for": ["db"]}],
        "volumes": [], "databases": [{"service": "db", "type": "postgres", "shared": true, "reason": null, "bytes_used": null}],
        "web": [{"service": "umami", "port": 3000}], "web_choices": [], "questions": [email()],
        "variables": [{"name": "TZ", "default": "UTC"}], "notes": [], "errors": [],
        "memory_mb": 300, "memory_free_mb": 1204, "download_bytes": 191_260_262});
    check.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    ok(check)
}

fn unanswered() -> Value {
    json!({"errors": [{"service": null, "key": "values.ADMIN_EMAIL", "line": null, "column": null,
                       "code": "needs_answer", "message": "This needs an answer"}]})
}

fn project() -> Value {
    json!({"id": PROJECT, "workspace_id": WORKSPACE, "name": "Umami", "slug": "umami", "ref": "k3x9p2m7q4",
           "app": {"slug": "umami", "name": "Umami", "logo_url": "/v1/apps/umami/logo?v=9c41d7e0a2b6"},
           "created_at": "2026-12-26T15:00:00Z", "updated_at": "2026-12-26T15:00:00Z"})
}

fn installed() -> Reply {
    (201, vec![], json!({"project": project(), "deployment_id": DEPLOYMENT}).to_string())
}

fn deployment(status: &str) -> Reply {
    ok(json!({"id": DEPLOYMENT, "number": 1, "project_id": PROJECT, "environment_id": ENV, "status": status,
              "status_message": null, "status_detail": null, "source": {"type": "compose"}, "trigger": "api",
              "git": null, "builds": [], "migrations": null, "release_command": null,
              "approval_id": if status == "awaiting_approval" { json!(APPROVAL) } else { Value::Null },
              "schema_newer": false, "created_by": {"type": "token", "id": null, "name": "agent"},
              "created_at": "2026-12-26T15:00:00Z", "started_at": null, "finished_at": null}))
}

fn app_of_the_project(slug: Value, update: Value) -> Reply {
    ok(json!({"slug": slug, "name": "Umami", "revision": "3f2a", "update": update,
              "installed_at": "2026-12-20T09:00:00Z",
              "web": [{"service_id": "s", "service_name": "umami", "url": "https://umami-k3x9.apps.example/"}],
              "volumes": [{"id": "v", "name": "data", "service_names": ["umami"], "bytes_used": 12_582_912, "in_use": true}],
              "databases": [], "variables": [], "notes": [], "login": null,
              "translations": {"id": {"description": "Statistik situs"}}}))
}

fn newer() -> Value {
    json!({"revision": "77b0", "updated_at": "2026-12-26T14:11:02Z"})
}

fn console() -> Reply {
    ok(json!({"version": "0.2.0", "features": ["apps"], "console_url": "https://console.example.com"}))
}

fn refused(errors: Value) -> Reply {
    let body = json!({"type": "about:blank", "title": "Unprocessable Entity", "status": 422,
                      "code": "validation_failed", "errors": errors});
    (422, vec![], body.to_string())
}

fn body(request: &common::Request) -> Value {
    serde_json::from_str(&request.body).unwrap()
}

/// The requests as `GET /v1/apps`.
fn lines(mock: &Mock) -> Vec<String> {
    mock.requests()
        .iter()
        .map(|r| r.line.trim_end_matches(" HTTP/1.1").replace(WORKSPACE, "W").replace(PROJECT, "P"))
        .collect()
}

/// `shop/docker-compose.yml` in the working directory.
fn shop(sb: &Sandbox) {
    std::fs::create_dir(sb.work().join("shop")).unwrap();
    std::fs::write(sb.work().join("shop/docker-compose.yml"), COMPOSE).unwrap();
}

#[test]
fn the_store_is_searched_here() {
    let mock = Mock::start(vec![catalogue(), catalogue(), catalogue()]);
    let sb = mock.sandbox();
    let out = sb.run(&["apps", "statistics"], "");
    out.expect(0);
    assert!(
        out.stdout.contains("umami") && out.stdout.contains("300 MB") && !out.stdout.contains("n8n"),
        "{}",
        out.stdout
    );
    let out = sb.run(&["apps", "--json", "--category", "automation"], "");
    out.expect(0);
    assert_eq!(out.json()["data"][0]["logo_url"], "/v1/apps/n8n/logo?v=9c41d7e0a2b6");
    assert_eq!(out.json()["data"].as_array().unwrap().len(), 1);
    let out = sb.run(&["apps", "wordpress"], "");
    out.expect(0);
    assert!(out.stdout.is_empty() && out.stderr.contains("No app matches"), "{}", out.all_output());
    assert_eq!(lines(&mock), ["GET /v1/apps"; 3]);
}

#[test]
fn one_app_and_a_name_that_is_not_there() {
    let mock = Mock::start(vec![umami(), problem(404, "not_found"), catalogue(), problem(404, "not_found")]);
    let sb = mock.sandbox();
    let out = sb.run(&["apps", "show", "Umami"], "");
    out.expect(0);
    for want in ["Website statistics", "182.4 MiB", "https://umami.is", "needed     ADMIN_EMAIL: First account (email)"]
    {
        assert!(out.stdout.contains(want), "{want}: {}", out.stdout);
    }
    let out = sb.run(&["apps", "show", "umami-stats"], "");
    out.expect(4);
    assert!(out.stderr.contains("Did you mean umami?"), "{}", out.stderr);
    let out = sb.run(&["apps"], "");
    out.expect(4);
    assert!(out.stderr.contains("older than the app store"), "{}", out.stderr);
}

#[test]
fn an_install_shows_what_will_be_there_first() {
    let replies = vec![
        ok(workspaces()),
        umami(),
        check(json!({})),
        installed(),
        deployment("queued"),
        console(),
        ok(workspaces()),
    ];
    let mock = Mock::start(replies);
    let args = [
        "apps",
        "install",
        "umami",
        "--set",
        "ADMIN_EMAIL=ana@example.com",
        "--own-database",
        "db",
        "--reason",
        "stats",
    ];
    let out = mock.sandbox().run(&args, "");
    out.expect(0);
    for want in [
        "service    umami  ghcr.io/umami/umami:3 (the web page, port 3000)",
        "memory     300 MB; the server has 1204 MB free",
        "Created project Umami (umami)",
        "deployment #1 created",
    ] {
        assert!(out.stdout.contains(want), "{want}: {}", out.stdout);
    }
    assert!(out.stderr.contains("https://console.example.com/w/acme/p/umami"), "{}", out.stderr);
    assert!(!out.all_output().contains("ana@example.com"));
    assert_eq!(
        lines(&mock)[..5],
        [
            "GET /v1/workspaces",
            "GET /v1/apps/umami",
            "POST /v1/workspaces/W/apps/check",
            "POST /v1/workspaces/W/apps",
            &format!("GET /v1/deployments/{DEPLOYMENT}"),
        ]
    );
    let requests = mock.requests();
    let asked = json!({"slug": "umami", "values": {"ADMIN_EMAIL": "ana@example.com"}, "managed": {"db": false}});
    assert_eq!(body(&requests[2]), asked);
    let mut wanted = asked;
    wanted["name"] = json!("Umami");
    assert_eq!(body(&requests[3]), wanted);
    assert_eq!(requests[3].header("x-change-reason"), Some("stats"));
}

#[test]
fn json_is_what_the_server_said() {
    let mock = Mock::start(vec![ok(workspaces()), umami(), installed()]);
    let out = mock.sandbox().run(&["--json", "apps", "install", "umami", "--name", "Stats"], "");
    out.expect(0);
    assert_eq!((&out.json()["deployment_id"], &out.json()["project"]["slug"]), (&json!(DEPLOYMENT), &json!("umami")));
    assert_eq!(body(&mock.requests()[2]), json!({"slug": "umami", "name": "Stats"}));

    // Waiting, it is the deployment as it ended: a token's waits for a person.
    let replies =
        vec![ok(workspaces()), umami(), installed(), deployment("awaiting_approval"), console(), ok(workspaces())];
    let mock = Mock::start(replies);
    let out = mock.sandbox().run(&["--json", "apps", "install", "umami", "--wait"], "");
    out.expect(10);
    assert_eq!(out.json()["approval_url"], "https://console.example.com/w/acme/approvals");

    // Its refusal is the server's too.
    let mock = Mock::start(vec![
        ok(workspaces()),
        umami(),
        refused(json!([{"field": "values.ADMIN_EMAIL", "code": "required"}])),
    ]);
    let out = mock.sandbox().run(&["--json", "apps", "install", "umami"], "");
    out.expect(5);
    assert_eq!(out.problem()["errors"][0]["field"], "values.ADMIN_EMAIL");
}

#[test]
fn without_an_answer_nothing_is_installed() {
    let mock = Mock::start(vec![ok(workspaces()), umami(), check(unanswered())]);
    let out = mock.sandbox().run(&["apps", "install", "umami"], "");
    out.expect(5);
    assert!(
        out.stdout.contains("needed     ADMIN_EMAIL: First account (email). This needs an answer"),
        "{}",
        out.stdout
    );
    assert!(out.stderr.contains("--set NAME=VALUE"), "{}", out.stderr);
    assert_eq!(mock.requests().len(), 3);

    let mock =
        Mock::start(vec![ok(workspaces()), umami(), check(unanswered()), ok(workspaces()), umami(), check(json!({}))]);
    let sb = mock.sandbox();
    let out = sb.run(&["--json", "apps", "install", "umami", "--check"], "");
    out.expect(5);
    assert_eq!(out.json()["errors"][0]["code"], "needs_answer");
    let out = sb.run(&["apps", "install", "umami", "--check", "--set", "ADMIN_EMAIL=ana@example.com"], "");
    out.expect(0);
    assert!(
        out.stdout.contains("answered   ADMIN_EMAIL") && out.stdout.contains("default    TZ: UTC"),
        "{}",
        out.stdout
    );
    assert_eq!(mock.requests().len(), 6, "a look creates nothing");
}

#[test]
fn names_of_an_env_file_that_the_app_does_not_use_stay_here() {
    let unknown =
        refused(json!([{"field": "values.EDITOR", "code": "unknown"}, {"field": "values.PAGER", "code": "unknown"}]));
    let replies = vec![
        ok(workspaces()),
        umami(),
        check(json!({})),
        unknown,
        installed(),
        deployment("queued"),
        console(),
        ok(workspaces()),
    ];
    let mock = Mock::start(replies);
    let sb = mock.sandbox();
    std::fs::write(sb.work().join(".env"), "ADMIN_EMAIL=ana@example.com\nEDITOR=vi\nPAGER=less\n").unwrap();
    let out = sb.run(&["apps", "install", "umami", "--env-file", ".env"], "");
    out.expect(0);
    assert!(out.stderr.contains("not sent to it: EDITOR, PAGER"), "{}", out.stderr);
    assert_eq!(body(&mock.requests()[4])["values"], json!({"ADMIN_EMAIL": "ana@example.com"}));

    // A name that somebody typed is a mistake to be told.
    let unknown = refused(json!([{"field": "values.ADMIN_MAIL", "code": "unknown"}]));
    let mock = Mock::start(vec![ok(workspaces()), umami(), check(json!({})), unknown]);
    let out = mock.sandbox().run(&["apps", "install", "umami", "--set", "ADMIN_MAIL=ana@example.com"], "");
    out.expect(5);
    assert!(out.stderr.contains("ADMIN_MAIL: the compose file has no such name"), "{}", out.stderr);
}

#[test]
fn a_compose_file_of_ones_own() {
    let web = json!({"errors": [{"service": null, "key": "web", "line": null, "column": null, "code": "needs_answer",
                                 "message": "Which one?"}],
                     "web": [], "web_choices": [{"service": "app", "port": 80}, {"service": "app", "port": 81}]});
    let replies =
        vec![ok(workspaces()), check(web), ok(workspaces()), check(json!({})), installed(), deployment("queued")];
    let mock = Mock::start(replies);
    let sb = mock.sandbox();
    shop(&sb);
    let out = sb.run(&["apps", "install", "-f", "shop"], "");
    out.expect(5);
    assert!(out.stdout.contains("needed     the web page: app:80, app:81"), "{}", out.stdout);

    std::fs::write(sb.work().join("shop/oxarium.json"), r#"{"memory": 200}"#).unwrap();
    let out = sb.run(&["apps", "install", "-f", "shop", "--web", "app:81"], "");
    out.expect(0);
    assert!(out.stderr.contains("With the settings of shop/oxarium.json"), "{}", out.stderr);
    let settings = json!({"memory": 200, "web": [{"service": "app", "port": 81}]});
    assert_eq!(body(&mock.requests()[4]), json!({"compose": COMPOSE, "settings": settings, "name": "shop"}));
}

#[test]
fn a_refused_file_is_told_with_its_lines() {
    let finding = json!({"service": "app", "key": "privileged", "line": 4, "column": 5, "code": "privileged",
                         "message": "No container of an app gets the server's rights"});
    let privileged = json!({"errors": [finding.clone()]});
    let refusal = json!({"type": "about:blank", "title": "Unprocessable Entity", "status": 422,
                         "code": "compose_invalid", "findings": [finding]});
    let refusal = || -> Reply { (422, vec![], refusal.to_string()) };
    let mock = Mock::start(vec![
        ok(workspaces()),
        check(privileged),
        ok(workspaces()),
        refusal(),
        ok(environments()),
        refusal(),
    ]);
    let sb = mock.sandbox();
    shop(&sb);
    let told = "shop/docker-compose.yml:4:5  app.privileged: No container of an app gets the server's rights";
    let out = sb.run(&["apps", "install", "-f", "shop"], "");
    out.expect(5);
    assert!(out.stdout.contains(&format!("error      {told}")), "{}", out.stdout);
    assert!(out.stderr.contains("cannot be installed like this"), "{}", out.stderr);
    let out = sb.run(&["apps", "install", "-f", "shop"], "");
    out.expect(5);
    assert!(out.stderr.contains(told), "{}", out.stderr);
    let out = sb.run(&["deploy", "--compose", "shop", "--project", PROJECT, "--env", "production"], "");
    out.expect(5);
    assert!(out.stderr.contains(told), "{}", out.stderr);
}

#[test]
fn what_cannot_be_right_is_not_sent() {
    let mock = Mock::start(vec![]);
    let sb = mock.sandbox();
    shop(&sb);
    for (args, code) in [
        (vec!["apps", "install", "umami", "--web", "app:3000"], 2),
        (vec!["apps", "install", "umami", "--project", "shop"], 2),
        (vec!["apps", "install", "umami", "--env", "staging"], 2),
        (vec!["apps", "update", "--project", PROJECT, "--env", "staging"], 2),
        (vec!["apps", "install", "umami", "--set", "hunter2"], 2),
        (vec!["apps", "install", "umami", "--set", "MAIL-HOST=hunter2"], 5),
        (vec!["apps", "install", "umami", "--name", " "], 2),
        (vec!["apps", "install", "-f", "missing.yml"], 1),
        (vec!["apps", "install", "-f", "-", "--env-file", "-"], 2),
        (vec!["apps", "install", "-f", "-"], 2),
        (vec!["apps", "--category", "x", "show", "umami"], 2),
        (vec!["deploy", "--set", "A=b"], 2),
    ] {
        let out = sb.run(&args, COMPOSE);
        out.expect(code);
        assert!(!out.all_output().contains("hunter2"), "{args:?}: {}", out.all_output());
    }
    assert!(mock.requests().is_empty(), "{:?}", lines(&mock));
}

#[test]
fn an_update_when_there_is_one() {
    // Nothing newer: no deployment, and no error.
    let mock = Mock::start(vec![app_of_the_project(json!("umami"), Value::Null)]);
    let out = mock.sandbox().run(&["apps", "update", "--project", PROJECT], "");
    out.expect(0);
    assert!(out.stdout.contains("Umami is up to date"), "{}", out.stdout);

    let updated: Reply = (201, vec![], json!({"deployment_id": DEPLOYMENT}).to_string());
    let replies = vec![
        app_of_the_project(json!("umami"), newer()),
        ok(project()),
        check(json!({})),
        updated.clone(),
        deployment("queued"),
    ];
    let mock = Mock::start(replies);
    let out = mock.sandbox().run(&["apps", "update", "--project", PROJECT], "");
    out.expect(0);
    assert_eq!(
        lines(&mock)[..4],
        [
            "GET /v1/projects/P/app",
            "GET /v1/projects/P",
            "POST /v1/workspaces/W/apps/check",
            "POST /v1/projects/P/app/update"
        ]
    );
    let requests = mock.requests();
    assert_eq!(body(&requests[2]), json!({"slug": "umami", "project_id": PROJECT}));
    assert_eq!(body(&requests[3]), json!({}));

    // An own file: nothing newer can be known, and the same one goes without a look at it.
    let own = || app_of_the_project(Value::Null, Value::Null);
    let mock = Mock::start(vec![own(), own(), updated, deployment("queued")]);
    let sb = mock.sandbox();
    let out = sb.run(&["apps", "update", "--project", PROJECT], "");
    out.expect(2);
    assert!(out.stderr.contains("from a compose file"), "{}", out.stderr);
    sb.run(&["apps", "update", "--project", PROJECT, "--again"], "").expect(0);
    assert_eq!(lines(&mock)[2], "POST /v1/projects/P/app/update");
}

#[test]
fn the_app_of_a_project() {
    let mock = Mock::start(vec![app_of_the_project(json!("umami"), newer()), problem(404, "not_found")]);
    let sb = mock.sandbox();
    let out = sb.run(&["apps", "show", "--project", PROJECT], "");
    out.expect(0);
    for want in ["Umami (umami)", "`oxa apps update`", "https://umami-k3x9.apps.example/", "umami, 12.0 MiB"] {
        assert!(out.stdout.contains(want), "{want}: {}", out.stdout);
    }
    let out = sb.run(&["apps", "show", "--project", PROJECT], "");
    out.expect(4);
    assert!(out.stderr.contains("not installed as an app"), "{}", out.stderr);
}

#[test]
fn projects_say_which_app_they_are() {
    let mut plain = project();
    plain["app"] = Value::Null;
    let list = |projects: Vec<Value>| ok(json!({"data": projects, "next_cursor": null}));
    let mock =
        Mock::start(vec![ok(workspaces()), list(vec![project(), plain.clone()]), ok(workspaces()), list(vec![plain])]);
    let sb = mock.sandbox();
    let out = sb.run(&["projects", "list"], "");
    out.expect(0);
    assert!(out.stdout.lines().next().unwrap().ends_with("APP"), "{}", out.stdout);
    let out = sb.run(&["projects", "list"], "");
    out.expect(0);
    assert!(out.stdout.lines().next().unwrap().ends_with("CREATED"), "{}", out.stdout);
}

#[test]
fn a_compose_file_in_a_project_that_exists() {
    let created: Reply = (201, vec![], deployment("queued").2);
    let mock = Mock::start(vec![ok(environments()), created]);
    let sb = mock.sandbox();
    shop(&sb);
    let args = [
        "--json",
        "deploy",
        "--compose",
        "shop",
        "--set",
        "API_KEY=x",
        "--own-database",
        "db",
        "--preview",
        "new-shop",
    ];
    let out = sb.run(&[&args[..], &["--project", PROJECT]].concat(), "");
    out.expect(0);
    assert_eq!(out.json()["id"], DEPLOYMENT);
    let sent = body(&mock.requests()[1]);
    assert_eq!(
        sent["source"],
        json!({"type": "compose", "compose": COMPOSE, "values": {"API_KEY": "x"}, "managed": {"db": false}})
    );
    assert_eq!((&sent["preview"]["branch"], &sent["git"]["branch"]), (&json!("new-shop"), &json!("new-shop")));
}
