//! `oxa addons` against a scripted API (no backend): what is sent, what is printed, and the exit codes.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{ENV, McpClient, Mock, PROJECT, Reply, Sandbox, environments, ok, problem, structured};
use serde_json::{Value, json};

const DEPLOYMENT: &str = "0193b5e0-7c1a-7d2e-9f00-000000000020";
const OLDER: &str = "0193b5e0-7c1a-7d2e-9f00-000000000019";
const APPROVAL: &str = "0193b5e0-7c1a-7d2e-9f00-00000000000d";
const ADDON: &str = "0193b5e0-7c1a-7d2e-9f00-0000000000c1";
const GONE: &str = "0193b5e0-7c1a-7d2e-9f00-0000000000c2";
const BACKUP: &str = "0193b5e0-7c1a-7d2e-9f00-0000000000b1";
const HERE: [&str; 4] = ["--project", PROJECT, "--env", "production"];

fn merged(mut one: Value, more: Value) -> Value {
    one.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    one
}

fn memory() -> Value {
    json!({"name": "MEMORY", "label": "Memory for the data, at most", "type": "choice", "choices": ["64mb", "1gb"],
           "default": "64mb", "optional": false, "generated": false})
}

fn gives(key: &str) -> Value {
    json!([{"name": "REDIS_URL", "key": key, "text": "redis://default:••••••••@redis:6379"}])
}

fn addon(more: Value) -> Value {
    let one = json!({
        "id": ADDON, "project_id": PROJECT, "environment_id": ENV, "slug": "redis", "name": "redis", "title": "Redis",
        "logo_url": "/v1/apps/redis/logo?v=9c41d7e0a2b6", "revision": "3f2a", "update": null,
        "variables": gives("REDIS_URL"), "names": [], "previews": "own", "questions": [memory()],
        "services": [{"service_id": "s", "service_name": "redis", "compose_name": "redis"}],
        "volumes": [{"id": "v", "name": "data", "service_names": ["redis"], "bytes_used": 12_582_912}],
        "memory_mb": 20, "deployment_id": OLDER, "latest_deployment": null, "added_at": "2026-12-27T08:00:00Z",
        "added_by": {"type": "account", "id": null, "name": "Ana"}, "removed_at": null, "purge_at": null});
    merged(one, more)
}

/// Its deployment that starts it, or starts it again.
fn newest() -> Value {
    json!({"latest_deployment": {"id": DEPLOYMENT, "number": 2, "status": "releasing", "status_message": null,
                                 "created_at": "2026-12-27T08:00:00Z", "git_sha": null, "git_message": null}})
}

fn gone() -> Value {
    addon(json!({"id": GONE, "deployment_id": null, "variables": [], "names": [], "questions": [], "services": [],
                 "removed_at": "2026-12-27T09:00:00Z", "purge_at": "2026-12-28T09:00:00Z"}))
}

fn list(data: Value) -> Reply {
    ok(json!({ "data": data }))
}

fn created(body: Value) -> Reply {
    (201, vec![], body.to_string())
}

fn held(action: &str) -> Reply {
    let mut approval = common::approval();
    approval["action"] = json!(action);
    approval["resource"]["key"] = Value::Null;
    approval["resource"]["detail"] = json!("Redis as redis");
    (202, vec![], approval.to_string())
}

fn redis(more: Value) -> Reply {
    ok(merged(
        json!({"slug": "redis", "name": "Redis", "description": "A fast cache.", "category": "database", "tags": [],
               "memory_mb": 20, "managed": [], "gives": ["REDIS_URL"], "alone": false,
               "logo_url": "/v1/apps/redis/logo", "revision": "3f2a", "translations": {}, "website": null,
               "docs": null, "source": null,
               "updated_at": "2026-12-27T07:00:00Z", "compose": "services: {}\n", "settings": {},
               "download_bytes": null, "questions": [memory()]}),
        more,
    ))
}

fn check(more: Value) -> Reply {
    ok(merged(
        json!({"name": "redis-2", "gives": gives("REDIS_2_REDIS_URL"), "names": [],
               "services": [{"name": "redis-2", "compose_name": "redis", "kind": "worker",
                             "image": "redis:8.12.2-alpine", "job": false, "waits_for": []}],
               "volumes": [{"name": "data", "services": ["redis"]}], "databases": [], "web": [], "web_choices": [],
               "questions": [memory()], "variables": [], "notes": [], "errors": [], "memory_mb": 20,
               "memory_free_mb": 1204, "download_bytes": null}),
        more,
    ))
}

fn deployment(status: &str) -> Reply {
    ok(json!({"id": DEPLOYMENT, "number": 2, "project_id": PROJECT, "environment_id": ENV, "status": status,
              "status_message": null, "status_detail": null, "source": {"type": "compose"}, "trigger": "api",
              "git": null, "builds": [], "migrations": null, "release_command": null, "approval_id": null,
              "schema_newer": false, "created_by": {"type": "token", "id": null, "name": "agent"},
              "created_at": "2026-12-27T08:00:00Z", "started_at": null, "finished_at": null}))
}

/// The requests without those that look for the environment, with what was sent.
fn sent(mock: &Mock) -> Vec<(String, Value)> {
    let requests = mock.requests();
    let line = |line: &str| {
        let line = line.trim_end_matches(" HTTP/1.1").replace(ENV, "E").replace(ADDON, "A").replace(GONE, "G");
        line.replace("/v1/environments/E", "")
    };
    let seen = requests.iter().filter(|r| !r.line.contains("/environments HTTP"));
    seen.map(|r| (line(&r.line), serde_json::from_str(&r.body).unwrap_or(Value::Null))).collect()
}

fn get(path: &str) -> (String, Value) {
    (format!("GET {path}"), Value::Null)
}

fn run(sb: &Sandbox, args: &[&str]) -> common::Out {
    sb.run(&[args, &HERE].concat(), "")
}

#[test]
fn what_was_added() {
    let newer = json!({"update": {"revision": "77b0", "updated_at": "2026-12-27T10:00:00Z"}});
    let replies = vec![
        ok(environments()),
        list(json!([addon(newer), gone()])),
        ok(environments()),
        list(json!([])),
        ok(environments()),
        list(json!([addon(json!({}))])),
        ok(environments()),
        problem(404, "not_found"),
    ];
    let mock = Mock::start(replies);
    let sb = mock.sandbox();
    let out = run(&sb, &["addons"]);
    out.expect(0);
    for want in ["redis   Redis  REDIS_URL  20 MB   2026-12-27 10:00:00  runs", "removed"] {
        assert!(out.stdout.contains(want), "{want}: {}", out.stdout);
    }
    let back = "deleted at 2026-12-28 09:00:00 (UTC): `oxa addons recover redis` brings it back.";
    assert!(out.stderr.contains(back), "{}", out.stderr);
    let out = run(&sb, &["addons", "list"]);
    out.expect(0);
    assert!(out.stdout.is_empty() && out.stderr.contains("Nothing was added"), "{}", out.all_output());
    let out = run(&sb, &["--json", "addons"]);
    out.expect(0);
    assert_eq!((&out.json()["data"][0]["revision"], out.stderr.as_str()), (&json!("3f2a"), ""));
    let out = run(&sb, &["addons"]);
    out.expect(4);
    assert!(out.stderr.contains("older than add-ons"), "{}", out.stderr);
    assert_eq!(sent(&mock), vec![get("/addons"); 4]);
}

#[test]
fn one_of_them() {
    let both = || list(json!([gone(), addon(json!({}))]));
    let mock = Mock::start(vec![ok(environments()), both(), ok(environments()), both(), ok(environments()), both()]);
    let sb = mock.sandbox();
    let out = run(&sb, &["addons", "show", "redis"]);
    out.expect(0);
    for want in [
        "redis://default:••••••••@redis:6379",
        "data  redis, 12.0 MiB",
        "none, this is the newest",
        "setting    MEMORY: Memory for the data, at most (one of 64mb, 1gb; now 64mb)",
    ] {
        assert!(out.stdout.contains(want), "{want}: {}", out.stdout);
    }
    // That one alone, as the server has it.
    let out = run(&sb, &["--json", "addons", "show", GONE]);
    out.expect(0);
    assert_eq!(out.json()["removed_at"], "2026-12-27T09:00:00Z");
    let out = run(&sb, &["addons", "show", "mysql"]);
    out.expect(4);
    assert!(out.stderr.contains("(add-ons: redis)"), "{}", out.stderr);
}

#[test]
fn adding_says_what_it_gives_first() {
    let added =
        addon(merged(newest(), json!({"name": "redis-2", "variables": gives("CACHE_URL"), "deployment_id": null})));
    let replies = vec![ok(environments()), redis(json!({})), check(json!({})), created(added), deployment("releasing")];
    let mock = Mock::start(replies);
    let args = ["addons", "add", "Redis", "--set", "MEMORY=1gb", "--var", "REDIS_URL=CACHE_URL", "--previews", "none"];
    let out = run(&mock.sandbox(), &[&args[..], &["--reason", "a cache"]].concat());
    out.expect(0);
    for want in [
        "service    redis-2  redis:8.12.2-alpine",
        "gives      REDIS_2_REDIS_URL (its REDIS_URL)  redis://default:••••••••@redis:6379",
        "disk       data  redis",
        "memory     20 MB; the server has 1204 MB free",
        "Added redis-2 to",
        "deployment #2 created",
    ] {
        assert!(out.stdout.contains(want), "{want}: {}", out.stdout);
    }
    let next = "The project's services have CACHE_URL from their next start on: `oxa services restart`";
    assert!(out.stderr.contains(next), "{}", out.stderr);
    let wanted = json!({"slug": "redis", "values": {"MEMORY": "1gb"}, "variables": {"REDIS_URL": "CACHE_URL"},
                        "previews": "none"});
    assert_eq!(
        sent(&mock),
        [
            get("/v1/apps/redis"),
            ("POST /addons/check".to_owned(), wanted.clone()),
            ("POST /addons".to_owned(), wanted),
            get(&format!("/v1/deployments/{DEPLOYMENT}")),
        ]
    );
    assert_eq!(mock.requests()[3].header("x-change-reason"), Some("a cache"));
}

/// Two names that a project has for parts of the address.
fn own(host: &str) -> Value {
    json!({"names": [{"key": host, "part": "host", "text": "redis"},
                     {"key": "CACHE_PASSWORD", "part": "password", "text": "••••••••"}]})
}

#[test]
fn the_names_that_the_code_has_for_it() {
    let refused = json!({"type": "about:blank", "title": "Unprocessable Entity", "status": 422,
                         "code": "validation_failed", "errors": [
        {"field": "names.PORT", "code": "taken"}, {"field": "names.DB", "code": "unknown"},
        {"field": "names.CACHE_HOST", "code": "invalid_value"}]});
    let there = || list(json!([addon(own("CACHE_HOST"))]));
    let replies = vec![
        // Nobody has to say them: the server finds them in the code.
        ok(environments()),
        redis(json!({})),
        check(own("CACHE_HOST")),
        created(addon(merged(newest(), own("CACHE_HOST")))),
        deployment("releasing"),
        ok(environments()),
        redis(json!({})),
        (422, vec![], refused.to_string()),
        ok(environments()),
        redis(json!({})),
        check(json!({})),
        ok(environments()),
        there(),
        ok(environments()),
        there(),
        ok(addon(own("KV_HOST"))),
        ok(environments()),
        there(),
        ok(addon(json!({}))),
        ok(environments()),
        there(),
    ];
    let mock = Mock::start(replies);
    let sb = mock.sandbox();
    let out = run(&sb, &["addons", "add", "redis"]);
    out.expect(0);
    for want in ["gives      CACHE_HOST (its host)  redis\n", "gives      CACHE_PASSWORD (its password)  ••••••••\n"]
    {
        assert!(out.stdout.contains(want), "{want}: {}", out.stdout);
    }
    let next = "services have REDIS_URL, CACHE_HOST, CACHE_PASSWORD from their next start on";
    assert!(out.stderr.contains(next), "{}", out.stderr);
    let said = ["--part", "CACHE_HOST=hots", "--part", "PORT=port", "--part", "DB=name"];
    let out = run(&sb, &[&["addons", "add", "redis"][..], &said].concat());
    out.expect(5);
    for want in [
        "PORT: another variable of the environment has this name",
        "DB: its address has no such part",
        "CACHE_HOST: a part is host, port, user,",
    ] {
        assert!(out.stderr.contains(want), "{want}: {}", out.stderr);
    }
    run(&sb, &["addons", "add", "redis", "--no-parts", "--check"]).expect(0);

    let out = run(&sb, &["addons", "show", "redis"]);
    out.expect(0);
    assert!(out.stdout.contains("CACHE_PASSWORD (its password)  ••••••••"), "{}", out.stdout);
    let out = run(&sb, &["addons", "rename", "redis", "CACHE_HOST=KV_HOST", "REDIS_URL=KV_URL"]);
    out.expect(0);
    assert!(out.stdout.contains("gives      KV_HOST (its host)  redis"), "{}", out.stdout);
    run(&sb, &["addons", "rename", "redis", "--no-parts"]).expect(0);
    let out = run(&sb, &["addons", "rename", "redis", "CACHE_HOST=KV_HOST", "--part", "KV_HOST=host"]);
    out.expect(5);
    assert!(out.stderr.contains("CACHE_HOST is one of the project's own names"), "{}", out.stderr);
    let bodies: Vec<Value> =
        sent(&mock).into_iter().filter(|(line, _)| !line.starts_with("GET")).map(|(_, body)| body).collect();
    let names = json!({"CACHE_HOST": "hots", "PORT": "port", "DB": "name"});
    assert_eq!(
        bodies,
        [
            json!({"slug": "redis"}),
            json!({"slug": "redis"}),
            json!({"slug": "redis", "names": names}),
            json!({"slug": "redis", "names": {}}),
            json!({"variables": {"REDIS_URL": "KV_URL"},
                   "names": {"KV_HOST": "host", "CACHE_PASSWORD": "password"}}),
            json!({"names": {}}),
        ]
    );
    // Not even looked for.
    let before = mock.requests().len();
    for args in [
        vec!["addons", "rename", "redis"],
        vec!["addons", "rename", "redis", "--part", "CACHE_HOST"],
        vec!["addons", "add", "redis", "--no-parts", "--part", "CACHE_HOST=host"],
    ] {
        run(&sb, &args).expect(2);
    }
    assert_eq!(mock.requests().len(), before);
}

#[test]
fn what_an_agent_adds_to_production_waits() {
    let added = addon(newest());
    let replies = vec![
        ok(environments()),
        redis(json!({})),
        held("addon.add"),
        ok(environments()),
        redis(json!({})),
        created(added),
    ];
    let mock = Mock::start(replies);
    let sb = mock.sandbox();
    let out = run(&sb, &["--json", "addons", "add", "redis", "--name", "cache"]);
    out.expect(10);
    assert_eq!(out.json()["id"], APPROVAL);
    assert_eq!(sent(&mock)[1], ("POST /addons".to_owned(), json!({"slug": "redis", "name": "cache"})));
    // On a server of one's own it is there at once.
    let out = run(&sb, &["--json", "addons", "add", "redis"]);
    out.expect(0);
    assert_eq!((&out.json()["name"], out.stderr.as_str()), (&json!("redis"), ""));
}

/// What only a person can say.
fn licence() -> Value {
    json!({"errors": [{"service": null, "key": "values.LICENCE", "line": null, "column": null, "code": "needs_answer",
                       "message": "This needs an answer"}],
           "questions": [{"name": "LICENCE", "label": "Licence key", "type": "secret", "choices": [], "default": null,
                          "optional": false, "generated": false}]})
}

#[test]
fn what_cannot_be_added_is_not_asked_for() {
    let other = json!({"errors": [{"service": null, "key": null, "line": null, "column": null, "code": "not_allowed",
                                   "message": "Another service here is called `web` already, as one of this app is"}]});
    let taken = json!({"type": "about:blank", "title": "Unprocessable Entity", "status": 422,
                       "code": "validation_failed", "errors": [{"field": "variables.REDIS_URL", "code": "taken"}]});
    let replies = vec![
        ok(environments()),
        redis(json!({"slug": "umami", "gives": []})),
        ok(environments()),
        redis(json!({})),
        check(licence()),
        ok(environments()),
        redis(json!({})),
        check(other),
        ok(environments()),
        redis(json!({})),
        (422, vec![], taken.to_string()),
    ];
    let mock = Mock::start(replies);
    let sb = mock.sandbox();
    let out = run(&sb, &["addons", "add", "umami"]);
    out.expect(5);
    assert!(out.stderr.contains("`oxa apps install umami`"), "{}", out.stderr);
    let out = run(&sb, &["addons", "add", "redis"]);
    out.expect(5);
    assert!(out.stdout.contains("needed     LICENCE: Licence key (secret)."), "{}", out.stdout);
    assert!(out.stderr.contains("--env-file FILE") && !out.stderr.contains("--web"), "{}", out.stderr);
    let out = run(&sb, &["addons", "add", "redis", "--check"]);
    out.expect(5);
    assert!(out.stdout.contains("error      Another service here is called `web`"), "{}", out.stdout);
    assert!(out.stderr.contains("cannot be added like this"), "{}", out.stderr);
    let out = run(&sb, &["addons", "add", "redis", "--var", "REDIS_URL=DATABASE_URL"]);
    out.expect(5);
    assert!(out.stderr.contains("REDIS_URL: another variable of the environment has this name"), "{}", out.stderr);
    // Not even looked for.
    let before = mock.requests().len();
    for (args, why) in [
        (vec!["addons", "add", "redis", "--name", "Cache"], "--name takes"),
        (vec!["addons", "add", "redis", "--var", "REDIS_URL"], "--var takes VARIABLE=NAME"),
        (vec!["addons", "add", "redis", "--set", "hunter2"], "--set takes NAME=VALUE"),
        (vec!["addons", "set", "redis", "hunter2"], "addons set takes NAME=VALUE"),
        (vec!["addons", "rename", "redis", "REDIS_URL=9"], "addons rename takes VARIABLE=NAME"),
        (vec!["addons", "remove", "redis"], "--yes"),
    ] {
        let out = run(&sb, &args);
        out.expect(2);
        assert!(out.stderr.contains(why) && !out.stderr.contains("hunter2"), "{args:?}: {}", out.stderr);
    }
    assert_eq!(mock.requests().len(), before);
}

#[test]
fn a_new_answer_restarts_it_and_a_new_name_does_not() {
    let there = || list(json!([addon(json!({}))]));
    let replies = vec![
        ok(environments()),
        there(),
        ok(addon(newest())),
        deployment("releasing"),
        ok(environments()),
        there(),
        ok(addon(json!({"previews": "none"}))),
        ok(environments()),
        there(),
        ok(addon(json!({"variables": gives("CACHE_URL")}))),
        ok(environments()),
        there(),
        held("addon.change"),
        ok(environments()),
        there(),
    ];
    let mock = Mock::start(replies);
    let sb = mock.sandbox();
    let out = run(&sb, &["addons", "set", "redis", "MEMORY=1gb"]);
    out.expect(0);
    assert!(out.stdout.contains("It restarts, and nothing else"), "{}", out.stdout);
    assert!(out.stdout.contains("deployment #2 created"), "{}", out.stdout);
    let out = run(&sb, &["addons", "set", "redis", "--previews", "none"]);
    out.expect(0);
    assert!(out.stdout.contains("Nothing restarts"), "{}", out.stdout);
    let out = run(&sb, &["addons", "rename", "redis", "REDIS_URL=CACHE_URL"]);
    out.expect(0);
    assert!(out.stdout.contains("gives      CACHE_URL (its REDIS_URL)"), "{}", out.stdout);
    assert!(out.stderr.contains("have CACHE_URL from their next start on"), "{}", out.stderr);
    let out = run(&sb, &["addons", "set", "redis", "MEMORY=1gb"]);
    out.expect(10);
    let out = run(&sb, &["addons", "rename", "redis", "MYSQL_URL=CACHE_URL"]);
    out.expect(5);
    assert!(out.stderr.contains("redis gives no variable MYSQL_URL, only REDIS_URL"), "{}", out.stderr);
    let patches: Vec<Value> =
        sent(&mock).into_iter().filter(|(line, _)| line == "PATCH /v1/addons/A").map(|(_, body)| body).collect();
    let memory = json!({"values": {"MEMORY": "1gb"}});
    let renamed = json!({"variables": {"REDIS_URL": "CACHE_URL"}});
    assert_eq!(patches, [memory.clone(), json!({"previews": "none"}), renamed, memory]);
}

#[test]
fn an_update_takes_what_is_newer() {
    let failed = json!({"latest_deployment": {"id": DEPLOYMENT, "number": 2, "status": "failed",
                                              "status_message": "unhealthy", "created_at": "2026-12-27T08:00:00Z",
                                              "git_sha": null, "git_message": null}});
    let newer = json!({"update": {"revision": "77b0", "updated_at": "2026-12-27T10:00:00Z"}});
    let started = || created(json!({"deployment_id": DEPLOYMENT}));
    let replies = vec![
        ok(environments()),
        list(json!([addon(failed)])),
        ok(environments()),
        list(json!([addon(newer)])),
        started(),
        deployment("planned"),
        ok(environments()),
        list(json!([addon(json!({}))])),
        started(),
        ok(environments()),
        list(json!([gone()])),
        problem(409, "conflict"),
    ];
    let mock = Mock::start(replies);
    let sb = mock.sandbox();
    let out = run(&sb, &["addons", "update", "redis"]);
    out.expect(0);
    assert!(out.stdout.contains("redis is up to date"), "{}", out.stdout);
    let again = "runs; deployment #2: failed (unhealthy). `oxa addons update redis --again`";
    assert!(out.stderr.contains(again), "{}", out.stderr);
    let out = run(&sb, &["addons", "update", "redis"]);
    out.expect(0);
    assert!(out.stdout.contains("deployment #2 created"), "{}", out.stdout);
    let out = run(&sb, &["--json", "addons", "update", "redis", "--without-backup", "--empty-disks"]);
    out.expect(0);
    assert_eq!(out.json()["deployment_id"], DEPLOYMENT);
    let posts: Vec<Value> =
        sent(&mock).into_iter().filter(|(line, _)| line == "POST /v1/addons/A/update").map(|(_, body)| body).collect();
    assert_eq!(posts, [json!({}), json!({"without_backup": true, "empty_disks": true})]);
    // One that was removed is not up to date.
    run(&sb, &["addons", "update", "redis"]).expect(5);
}

#[test]
fn what_belongs_to_one_is_said_elsewhere_too() {
    let id = |n: u8| format!("0193b5e0-7c1a-7d2e-9f00-0000000000d{n}");
    let service = |n: u8, name: &str, addon: Value| {
        json!({"service_id": id(n), "service_name": name, "kind": "worker", "tier": "free", "status": "running",
               "replicas": 1, "resources": {"cpu_millis": 250, "memory_bytes": 268_435_456}, "public": false,
               "instances": [], "addon": addon})
    };
    let redis = || json!({"id": ADDON, "name": "redis"});
    let services = || {
        list(json!([service(1, "web", Value::Null), service(2, "redis", redis()), service(3, "redis-worker", redis())]))
    };
    let variable = |key: &str, managed: bool, addon: Value| -> Value {
        json!({"key": key, "managed": managed, "addon": addon, "updated_at": "2026-12-27T08:00:00Z",
               "updated_by": null})
    };
    let variables = |all: &[Value]| list(json!(all));
    let mock = Mock::start(vec![
        ok(environments()),
        services(),
        ok(environments()),
        services(),
        ok(environments()),
        services(),
        (202, vec![], json!({"id": DEPLOYMENT}).to_string()),
        ok(environments()),
        variables(&[variable("REDIS_URL", true, redis()), variable("API_KEY", false, Value::Null)]),
        ok(environments()),
        variables(&[variable("DATABASE_URL", true, Value::Null)]),
    ]);
    let sb = mock.sandbox();
    let out = run(&sb, &["services", "list"]);
    out.expect(0);
    assert!(out.stdout.contains("ADD-ON") && out.stdout.contains("redis-worker  redis   worker"), "{}", out.stdout);
    let out = run(&sb, &["services", "restart", "web", "redis"]);
    out.expect(2);
    assert!(out.stderr.contains("an add-on restarts alone"), "{}", out.stderr);
    run(&sb, &["services", "restart", "redis", "redis-worker"]).expect(0);
    let restart = ("POST /restart".to_owned(), json!({"service_ids": [id(2), id(3)]}));
    assert!(sent(&mock).contains(&restart), "{:?}", sent(&mock));
    let out = run(&sb, &["vars", "list"]);
    out.expect(0);
    assert!(out.stdout.contains("REDIS_URL  add-on redis"), "{}", out.stdout);
    assert!(out.stderr.contains("`oxa addons rename`") && !out.stderr.contains("db rotate"), "{}", out.stderr);
    let out = run(&sb, &["vars", "list"]);
    out.expect(0);
    assert!(out.stderr.contains("`oxa db rotate`") && !out.stderr.contains("addons"), "{}", out.stderr);
}

#[test]
fn its_backups_are_those_of_an_app() {
    let backup = json!({
        "id": BACKUP, "why": "night", "state": "done", "deployment_id": null, "created_at": "2026-12-26T03:10:00Z",
        "started_at": null, "finished_at": null, "moment": "2026-12-26T03:10:04Z", "whole": true,
        "stood_still_ms": 210, "disks": [], "files": 12, "bytes": 4096, "new_bytes": 4096, "progress": null,
        "delete_after": null, "problem": null, "problem_detail": null, "databases": []});
    let page = |more: Value| {
        ok(merged(
            json!({"data": [backup.clone()], "reason": null, "next_at": "2026-12-27T03:10:00Z", "key_saved": true,
                   "bytes_stored": 4096, "on_this_server": true, "databases": [],
                   "check": {"on": true, "last_at": null, "ok": null, "bytes": null}, "stop_app": false, "disks": [],
                   "restore": null, "undo_until": null}),
            more,
        ))
    };
    let there = || list(json!([addon(json!({}))]));
    let started = json!({"deployment_id": DEPLOYMENT, "restore": {}, "kept_disks": [], "empty_disks": []});
    let lost = json!({"type": "about:blank", "title": "Conflict", "status": 409, "code": "disks_lost"});
    let mut replies = vec![];
    for reply in [
        vec![page(json!({"undo_until": "2026-12-27T10:00:00Z"}))],
        vec![page(json!({})), created(backup.clone())],
        vec![page(json!({})), created(started), deployment("releasing")],
        vec![page(json!({"reason": "no_storage"}))],
        vec![problem(404, "not_found")],
        vec![(409, vec![], lost.to_string())],
    ] {
        replies.extend([ok(environments()), there()]);
        replies.extend(reply);
    }
    let mock = Mock::start(replies);
    let sb = mock.sandbox();
    let out = run(&sb, &["addons", "backups", "redis"]);
    out.expect(0);
    assert!(out.stdout.contains(BACKUP), "{}", out.stdout);
    for want in ["on the add-on's own server", "`oxa addons restore redis --undo` goes back to it"] {
        assert!(out.stderr.contains(want), "{want}: {}", out.stderr);
    }
    let out = run(&sb, &["addons", "backup", "redis"]);
    out.expect(0);
    assert!(out.stderr.contains("the add-on goes on. `oxa addons backups redis` shows it."), "{}", out.stderr);
    let out = run(&sb, &["addons", "restore", "redis", BACKUP, "--yes"]);
    out.expect(0);
    assert!(out.stdout.contains("deployment #2 created"), "{}", out.stdout);
    let out = run(&sb, &["addons", "backup", "redis"]);
    out.expect(5);
    // One of a preview has none.
    let out = run(&sb, &["addons", "backups", "redis"]);
    out.expect(4);
    assert!(out.stderr.contains("What a preview has is not backed up"), "{}", out.stderr);
    let out = run(&sb, &["addons", "update", "redis", "--again"]);
    out.expect(5);
    assert!(out.stderr.contains("`oxa addons update redis --empty-disks` starts it with empty ones"), "{}", out.stderr);
    let sent = sent(&mock);
    let changes: Vec<&(String, Value)> = sent.iter().filter(|(line, _)| !line.starts_with("GET")).collect();
    assert_eq!(
        changes,
        [
            &("POST /v1/addons/A/backups".to_owned(), Value::Null),
            &("POST /v1/addons/A/restore".to_owned(), json!({"backup_id": BACKUP, "version": "then"})),
            &("POST /v1/addons/A/update".to_owned(), json!({})),
        ]
    );
}

#[test]
fn removed_and_brought_back() {
    let replies = vec![
        ok(environments()),
        list(json!([addon(json!({}))])),
        (204, vec![], String::new()),
        ok(environments()),
        list(json!([addon(json!({}))])),
        held("addon.remove"),
        // Somebody has added another one meanwhile, which has the name now.
        ok(environments()),
        list(json!([addon(json!({})), gone()])),
        created(addon(merged(newest(), json!({"id": GONE, "name": "redis-2", "deployment_id": null})))),
        deployment("releasing"),
    ];
    let mock = Mock::start(replies);
    let sb = mock.sandbox();
    let out = run(&sb, &["addons", "remove", "redis", "--yes"]);
    out.expect(0);
    assert!(out.stdout.contains("Removed redis from"), "{}", out.stdout);
    assert!(out.stderr.contains("`oxa addons recover redis` brings it back"), "{}", out.stderr);
    run(&sb, &["addons", "rm", "redis", "-y"]).expect(10);
    let out = run(&sb, &["addons", "recover", "redis"]);
    out.expect(0);
    assert!(out.stdout.contains("redis is back in") && out.stdout.contains(", now as redis-2"), "{}", out.stdout);
    let remove = ("DELETE /v1/addons/A".to_owned(), json!({"confirm_name": "redis"}));
    let recover = ("POST /v1/addons/G/recover".to_owned(), Value::Null);
    let changes: Vec<(String, Value)> = sent(&mock).into_iter().filter(|(line, _)| !line.starts_with("GET")).collect();
    assert_eq!(changes, [remove.clone(), remove, recover]);
}

// ---------------------------------------------------------------- MCP

fn mcp(sb: &Sandbox) -> McpClient {
    let mut client = McpClient::start(sb);
    client.initialize("2025-06-18");
    client
}

#[test]
fn an_agent_adds_one() {
    let unknown = json!({"type": "about:blank", "title": "Unprocessable Entity", "status": 422,
                         "code": "validation_failed", "errors": [{"field": "values.EDITOR", "code": "unknown"}]});
    let looks = |found: Value| [ok(environments()), redis(json!({})), check(found)];
    let mut replies = vec![];
    replies.extend(looks(json!({})));
    replies.extend(looks(licence()));
    replies.extend(looks(json!({})));
    replies.extend([(422, vec![], unknown.to_string()), held("addon.add")]);
    replies.extend(looks(json!({})));
    replies.extend([created(addon(newest())), deployment("ready")]);
    let mock = Mock::start(replies);
    let sb = mock.sandbox();
    std::fs::write(sb.work().join(".env"), "LICENCE=hunter2\nEDITOR=vi\n").unwrap();
    let mut client = mcp(&sb);
    let here = |more: Value| merged(json!({"project": PROJECT, "app": "redis"}), more);

    let looked = client.call("addons_add", here(json!({"check": true})));
    let looked = structured(&looked);
    assert_eq!((&looked["installable"], &looked["check"]["name"]), (&json!(true), &json!("redis-2")));
    let gives = "gives      REDIS_2_REDIS_URL (its REDIS_URL)  redis://default:••••••••@redis:6379";
    assert!(looked["summary"].as_array().unwrap().contains(&json!(gives)), "{looked}");

    // Nothing is added while the user has not answered.
    let open = client.call("addons_add", here(json!({})));
    let open = structured(&open);
    assert_eq!((&open["status"], &open["needs"][0]["name"]), (&json!("needs_answers"), &json!("LICENCE")));

    let wish = json!({"name": "cache", "env_file": ".env", "variables": {"REDIS_URL": "CACHE_URL"},
                      "names": {"CACHE_HOST": "host"}, "previews": "none", "reason": "a cache"});
    let waits = client.call("addons_add", here(wish));
    let waits = structured(&waits);
    assert_eq!((&waits["status"], &waits["approval_id"]), (&json!("held_for_approval"), &json!(APPROVAL)));

    let done = client.call("addons_add", here(json!({"values": {"MEMORY": "1gb"}, "wait_seconds": 5})));
    let done = structured(&done);
    assert_eq!((&done["status"], &done["addon"]["name"]), (&json!("ready"), &json!("redis")));
    assert!(done["next"].as_str().unwrap().contains("have REDIS_URL from their next start on"), "{done}");
    assert!(done["addon"].get("logo_url").is_none(), "{done}");
    let (_, transcript) = client.close();
    assert!(!transcript.contains("hunter2"));

    let wished = json!({"slug": "redis", "name": "cache", "values": {"LICENCE": "hunter2"},
                        "variables": {"REDIS_URL": "CACHE_URL"}, "names": {"CACHE_HOST": "host"},
                        "previews": "none"});
    let posts: Vec<Value> =
        sent(&mock).into_iter().filter(|(line, _)| line == "POST /addons").map(|(_, body)| body).collect();
    assert_eq!(posts[1..], [wished, json!({"slug": "redis", "values": {"MEMORY": "1gb"}})]);
    assert_eq!(posts[0]["values"]["EDITOR"], "vi", "the server says which names nobody asked for");
}

#[test]
fn an_agent_looks_after_them() {
    let there = || list(json!([addon(json!({})), gone()]));
    let newer = json!({"update": {"revision": "77b0", "updated_at": "2026-12-27T10:00:00Z"}});
    let replies = vec![
        ok(environments()),
        there(),
        ok(environments()),
        there(),
        ok(environments()),
        list(json!([addon(newer)])),
        created(json!({"deployment_id": DEPLOYMENT})),
        deployment("failed"),
        ok(environments()),
        there(),
        ok(addon(json!({"variables": gives("CACHE_URL")}))),
        ok(environments()),
        there(),
        ok(addon(own("CACHE_HOST"))),
        ok(environments()),
        there(),
        ok(addon(newest())),
        deployment("releasing"),
    ];
    let mock = Mock::start(replies);
    let sb = mock.sandbox();
    let mut client = mcp(&sb);
    let one = |more: Value| merged(json!({"project": PROJECT, "addon": "redis"}), more);

    let found = client.call("addons_list", json!({"project": PROJECT}));
    let found = structured(&found);
    assert_eq!((&found["data"][0]["state"], &found["data"][1]["state"]), (&json!("runs"), &json!("removed")));
    assert_eq!(found["data"][0]["questions"][0]["default"], "64mb");

    let nothing = client.call("addons_update", one(json!({"values": {}})));
    assert_eq!(structured(&nothing)["status"], "up_to_date");
    let updated = client.call("addons_update", one(json!({"without_backup": true})));
    assert_eq!(structured(&updated)["status"], "failed");
    let renamed = client.call("addons_update", one(json!({"variables": {"REDIS_URL": "CACHE_URL"}})));
    let renamed = structured(&renamed);
    assert_eq!((&renamed["applied"], &renamed["message"]), (&json!(true), &json!("Nothing restarts.")));
    let own = json!({"CACHE_HOST": "host", "CACHE_PASSWORD": "password"});
    let named = client.call("addons_update", one(json!({ "names": own })));
    assert_eq!(structured(&named)["addon"]["names"][0]["text"], "redis");
    let changed = client.call("addons_update", one(json!({"values": {"MEMORY": "1gb"}})));
    let changed = structured(&changed);
    assert_eq!((&changed["status"], &changed["addon"]["name"]), (&json!("in_progress"), &json!("redis")));
    let both = client.call("addons_update", one(json!({"values": {"MEMORY": "1gb"}, "again": true})));
    assert_eq!(both["isError"], true);
    client.close();

    let changes: Vec<(String, Value)> = sent(&mock).into_iter().filter(|(line, _)| !line.starts_with("GET")).collect();
    assert_eq!(
        changes,
        [
            ("POST /v1/addons/A/update".to_owned(), json!({"without_backup": true})),
            ("PATCH /v1/addons/A".to_owned(), json!({"variables": {"REDIS_URL": "CACHE_URL"}})),
            ("PATCH /v1/addons/A".to_owned(), json!({ "names": own })),
            ("PATCH /v1/addons/A".to_owned(), json!({"values": {"MEMORY": "1gb"}})),
        ]
    );
}
