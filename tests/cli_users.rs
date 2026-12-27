//! `oxa users`, `attributes`, `auth`, `ledger`, `billing` and `analytics`
//! against a scripted API: the requests they send, held changes printed as
//! held (exit 10), the derived idempotency key, and secrets that come from the
//! environment and reach only the request body. Every secret here is fake.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{Mock, PROJECT, Reply, Request, TOKEN, ok, problem};
use serde_json::{Value, json};

const WS: &str = "0193b5e0-7c1a-7d2e-9f00-00000000000c";
const USER: &str = "0193b5e0-7c1a-7d2e-9f00-000000000070";
const OTHER: &str = "0193b5e0-7c1a-7d2e-9f00-000000000073";
const ATTRIBUTE: &str = "0193b5e0-7c1a-7d2e-9f00-000000000074";
const PAYMENT: &str = "0193b5e0-7c1a-7d2e-9f00-000000000075";
const DELIVERY: &str = "0193b5e0-7c1a-7d2e-9f00-000000000072";
const DELIVERED: &str = "0193b5e0-7c1a-7d2e-9f00-000000000076";
const APPROVAL: &str = "0193b5e0-7c1a-7d2e-9f00-00000000000d";
const FAKE_SMTP_PASSWORD: &str = "fake-smtp-password-123";
const FAKE_SERVER_KEY: &str = "SB-Mid-server-FAKE-42";

fn reply(status: u16, body: Value) -> Reply {
    (status, vec![], body.to_string())
}

fn no_content() -> Reply {
    (204, vec![], String::new())
}

fn body(request: &Request) -> Value {
    serde_json::from_str(&request.body).unwrap()
}

#[track_caller]
fn starts(request: &Request, prefix: &str) {
    assert!(request.line.starts_with(&format!("{prefix} ")), "expected {prefix}, got {}", request.line);
}

fn user(id: &str, email: &str) -> Value {
    json!({"id": id, "email": email, "email_verified": true, "name": "Ana", "picture_url": null,
           "status": "active", "banned_reason": null, "methods": ["google"], "projects": 1,
           "joined_at": null, "created_at": "2026-12-01T09:00:00Z", "last_seen_at": "2026-12-13T09:00:00Z"})
}

fn held(action: &str, detail: &str) -> Reply {
    reply(
        202,
        json!({"id": APPROVAL, "workspace_id": WS, "status": "pending", "action": action,
               "resource": {"project_id": null, "project_name": null, "environment_id": null,
                            "environment_name": null, "key": null, "detail": detail},
               "requested_by": {"type": "token", "id": null, "name": "agent"},
               "requested_at": "2026-12-14T09:00:00Z", "expires_at": "2026-12-21T09:00:00Z",
               "decided_by": null, "decided_at": null, "note": null}),
    )
}

#[test]
fn users_list_sends_the_filters_and_page_size() {
    let page = json!({"data": [user(USER, "ana@example.com")], "next_cursor": "c2"});
    let mock = Mock::start(vec![ok(page.clone()), ok(page)]);
    let sb = mock.sandbox();
    let out = sb.run(
        &[
            "users",
            "list",
            "--project",
            PROJECT,
            "--search",
            "ana",
            "--status",
            "banned",
            "--attribute",
            "plan",
            "--value",
            "pro plus",
            "--limit",
            "5",
        ],
        "",
    );
    out.expect(0);
    assert!(out.stdout.contains("ana@example.com"), "{}", out.stdout);
    assert!(out.stderr.contains("--cursor c2"), "{}", out.stderr);
    sb.run(&["users", "ls", "--workspace-wide", "--workspace", WS, "--cursor", "c2", "--json"], "").expect(0);
    let reqs = mock.requests();
    starts(
        &reqs[0],
        &format!("GET /v1/projects/{PROJECT}/users?search=ana&status=banned&attribute=plan&value=pro%20plus&limit=5"),
    );
    starts(&reqs[1], &format!("GET /v1/workspaces/{WS}/users?cursor=c2"));
    assert_eq!(reqs.len(), 2);
    // --attribute needs --value.
    sb.run(&["users", "list", "--attribute", "plan"], "").expect(2);
}

#[test]
fn users_show_by_email_looks_the_id_up_first() {
    let mock = Mock::start(vec![
        ok(json!({"data": [user(OTHER, "ana.b@example.com"), user(USER, "Ana@Example.com")], "next_cursor": null})),
        ok({
            let mut detail = user(USER, "Ana@Example.com");
            detail["used_projects"] = json!([{"id": PROJECT, "name": "shop", "joined_at": "2026-12-01T09:00:00Z",
                                               "last_seen_at": null}]);
            detail["attributes"] = json!({"plan": "pro"});
            detail["sessions"] = json!(2);
            detail
        }),
    ]);
    let out = mock.sandbox().run(&["users", "show", "ana@example.com", "--workspace", WS], "");
    out.expect(0);
    assert!(
        out.stdout.contains(USER) && out.stdout.contains("shop") && out.stdout.contains("\"pro\""),
        "{}",
        out.stdout
    );
    let reqs = mock.requests();
    starts(&reqs[0], &format!("GET /v1/workspaces/{WS}/users?search=ana%40example.com&limit=100"));
    starts(&reqs[1], &format!("GET /v1/workspaces/{WS}/users/{USER}"));
    assert_eq!(reqs.len(), 2);
}

/// A person's page has the attributes that the projects share; a project's own are on the page of their account there.
#[test]
fn users_show_has_the_attributes_of_the_project_too() {
    let mut person = user(USER, "ana@example.com");
    person["attributes"] = json!({"plan": "pro"});
    let mut account = user(USER, "ana@shop.test");
    account["attributes"] = json!({"plan": "pro", "score": 3});
    let mock = Mock::start(vec![ok(person.clone()), ok(account), ok(person), problem(404, "not_found")]);
    let sb = mock.sandbox();
    let args = ["users", "show", USER, "--workspace", WS, "--project", PROJECT, "--json"];
    for attributes in [json!({"plan": "pro", "score": 3}), json!({"plan": "pro"})] {
        let out = sb.run(&args, "");
        out.expect(0);
        let shown = out.json();
        assert_eq!((&shown["email"], &shown["attributes"]), (&json!("ana@example.com"), &attributes));
    }
    let reqs = mock.requests();
    for asked in reqs.chunks(2) {
        starts(&asked[0], &format!("GET /v1/workspaces/{WS}/users/{USER}"));
        starts(&asked[1], &format!("GET /v1/projects/{PROJECT}/users/{USER}"));
    }
    assert_eq!(reqs.len(), 4);
}

#[test]
fn users_ban_needs_a_reason_and_a_held_ban_exits_10() {
    let mock = Mock::start(vec![held("user.ban", "ban ana@example.com")]);
    let sb = mock.sandbox();
    sb.run(&["users", "ban", USER, "--workspace", WS], "").expect(2);
    assert!(mock.requests().is_empty(), "nothing sent without a reason");

    let out = sb.run(&["users", "ban", USER, "--workspace", WS, "--reason", "spam"], "");
    out.expect(10);
    assert!(out.stdout.contains("held") && out.stdout.contains("waiting for approval"), "{}", out.stdout);
    assert!(out.stdout.contains(APPROVAL) && out.stdout.contains("in workspace"), "{}", out.stdout);
    let reqs = mock.requests();
    starts(&reqs[0], &format!("POST /v1/workspaces/{WS}/users/{USER}/ban"));
    assert_eq!(body(&reqs[0]), json!({"reason": "spam"}));
    assert_eq!(reqs[0].header("x-change-reason"), Some("spam"));
}

#[test]
fn the_agent_and_its_prompt_go_with_writes_only() {
    let mock = Mock::start(vec![ok(user(USER, "ana@example.com")), held("user.ban", "ban ana@example.com")]);
    let sb = mock.sandbox().with("OXA_AGENT_NAME", "claude-code/2.1").with("OXA_AGENT_PROMPT", "ban the spammer\u{7}");
    sb.run(&["users", "show", USER, "--workspace", WS], "").expect(0);
    sb.run(&["users", "ban", USER, "--workspace", WS, "--reason", "spam"], "").expect(10);
    let reqs = mock.requests();
    assert_eq!((reqs[0].header("x-agent-name"), reqs[0].header("x-agent-prompt")), (None, None), "not on a read");
    assert_eq!(reqs[1].header("x-agent-name"), Some("claude-code/2.1"));
    assert_eq!(reqs[1].header("x-agent-prompt"), Some("ban the spammer"), "control characters dropped");
}

#[test]
fn users_set_parses_values_and_sends_the_project_only_when_asked() {
    let detail = user(USER, "ana@example.com");
    let mock = Mock::start(vec![ok(detail.clone()), ok(detail)]);
    let sb = mock.sandbox();
    sb.run(&["users", "set", USER, "a=1", "b=hello", "c=", "--workspace", WS], "").expect(0);
    sb.run(&["users", "set", USER, "d=true", "--project-scope", "--project", PROJECT, "--workspace", WS], "").expect(0);
    sb.run(&["users", "set", USER, "Bad=1", "--workspace", WS], "").expect(5);
    let reqs = mock.requests();
    starts(&reqs[0], &format!("PATCH /v1/workspaces/{WS}/users/{USER}/attributes"));
    assert_eq!(body(&reqs[0]), json!({"a": 1, "b": "hello", "c": null}));
    starts(&reqs[1], &format!("PATCH /v1/workspaces/{WS}/users/{USER}/attributes?project_id={PROJECT}"));
    assert_eq!(body(&reqs[1]), json!({"d": true}));
    assert_eq!(reqs.len(), 2, "an invalid name is refused before any request");
}

#[test]
fn users_delete_needs_yes_without_a_terminal_and_confirms_with_the_email() {
    let mock = Mock::start(vec![
        ok(json!({"data": [user(USER, "ana@example.com")], "next_cursor": null})),
        ok(json!({"data": [user(USER, "ana@example.com")], "next_cursor": null})),
        no_content(),
    ]);
    let sb = mock.sandbox();
    sb.run(&["users", "delete", "ana@example.com", "--workspace", WS], "").expect(2);
    sb.run(&["users", "rm", "ana@example.com", "--workspace", WS, "--yes"], "").expect(0);
    let reqs = mock.requests();
    assert_eq!(reqs.len(), 3);
    starts(&reqs[2], &format!("DELETE /v1/workspaces/{WS}/users/{USER}"));
    assert_eq!(body(&reqs[2]), json!({"confirm_email": "ana@example.com"}));
}

#[test]
fn attributes_define_and_delete() {
    let attribute = json!({"id": ATTRIBUTE, "name": "plan", "type": "enum", "scope": "project",
                           "project_id": PROJECT, "writable_by": "backend", "include_in_session": true,
                           "default": "free", "validation": {"options": ["free", "pro"]},
                           "created_at": "2026-12-14T09:00:00Z"});
    let mut workspace_attribute = attribute.clone();
    workspace_attribute["scope"] = json!("workspace");
    let list = json!({"data": [attribute.clone()]});
    let mock = Mock::start(vec![reply(201, workspace_attribute), ok(list.clone()), ok(list), no_content()]);
    let sb = mock.sandbox();
    let out = sb.run(
        &[
            "attributes",
            "define",
            "plan",
            "--type",
            "enum",
            "--workspace-wide",
            "--workspace",
            WS,
            "--in-session",
            "--default",
            "\"free\"",
            "--rules",
            r#"{"options":["free","pro"]}"#,
            "--reason",
            "plans",
        ],
        "",
    );
    out.expect(0);
    assert!(out.stdout.contains("Defined plan"), "{}", out.stdout);
    sb.run(&["attributes", "define", "plan", "--type", "enum", "--rules", "[1]", "--project", PROJECT], "").expect(5);
    sb.run(&["attributes", "delete", "plan", "--project", PROJECT], "").expect(2);
    sb.run(&["attributes", "delete", "plan", "--project", PROJECT, "--yes"], "").expect(0);

    let reqs = mock.requests();
    starts(&reqs[0], &format!("POST /v1/workspaces/{WS}/attributes"));
    assert_eq!(
        body(&reqs[0]),
        json!({"name": "plan", "type": "enum", "include_in_session": true, "default": "free",
               "validation": {"options": ["free", "pro"]}})
    );
    assert_eq!(reqs[0].header("x-change-reason"), Some("plans"));
    starts(&reqs[1], &format!("GET /v1/projects/{PROJECT}/attributes"));
    starts(&reqs[2], &format!("GET /v1/projects/{PROJECT}/attributes"));
    starts(&reqs[3], &format!("DELETE /v1/attributes/{ATTRIBUTE}"));
    assert_eq!(body(&reqs[3]), json!({"confirm_name": "plan"}));
    assert_eq!(reqs.len(), 4, "no DELETE without --yes");
}

/// Every build of 0.1.0 answers the same version: `features` says what the server can do.
fn meta(features: &[&str]) -> Reply {
    ok(json!({"version": "0.1.0", "setup_required": false, "registry_host": null, "features": features}))
}

const WRITERS_DEFINE: &[&str] =
    &["attributes", "define", "plan", "--type", "string", "--workspace-wide", "--workspace", WS, "--writer", "shop"];
const WRITERS_CLEAR: &[&str] =
    &["attributes", "update", "plan", "--workspace-wide", "--workspace", WS, "--no-writers", "--json"];

/// Such a server drops `writers` and answers 201: the command must not report it as stored.
#[test]
fn attribute_writers_are_refused_by_a_server_that_would_drop_them() {
    let mock = Mock::start(vec![meta(&["auth"]), meta(&["auth"])]);
    let sb = mock.sandbox();
    for args in [WRITERS_DEFINE, WRITERS_CLEAR] {
        let out = sb.run(args, "");
        out.expect(5);
        for want in ["older than 0.1.0-rc.4", "nothing was changed"] {
            assert!(out.stderr.contains(want), "{want}: {}", out.stderr);
        }
    }
    let reqs = mock.requests();
    assert_eq!(reqs.len(), 2);
    for request in &reqs {
        starts(request, "GET /v1/meta");
    }
}

#[test]
fn attribute_writers_are_sent_as_ids_and_listed_as_slugs() {
    let shared = json!({"id": ATTRIBUTE, "name": "plan", "type": "string", "scope": "workspace", "project_id": null,
                        "writable_by": "backend", "writers": [PROJECT], "include_in_session": false,
                        "default": null, "validation": {}, "created_at": "2026-12-14T09:00:00Z"});
    let list = json!({"data": [shared.clone()]});
    let projects = json!({"data": [{"id": PROJECT, "workspace_id": WS, "name": "Shop", "slug": "shop",
                                    "ref": "k3x9p2m7q4", "created_at": "2026-12-01T09:00:00Z",
                                    "updated_at": "2026-12-01T09:00:00Z"}], "next_cursor": null});
    let new = || meta(&["auth", "auth_accounts"]);
    let mock = Mock::start(vec![
        new(),
        ok(projects.clone()),
        reply(201, shared.clone()),
        new(),
        ok(list.clone()),
        ok(shared),
        ok(list),
        ok(projects),
    ]);
    let sb = mock.sandbox();
    sb.run(WRITERS_DEFINE, "").expect(0);
    sb.run(WRITERS_CLEAR, "").expect(0);
    let out = sb.run(&["attributes", "list", "--workspace-wide", "--workspace", WS], "");
    out.expect(0);
    assert!(out.stdout.contains("WRITERS") && out.stdout.contains("shop"), "{}", out.stdout);

    let reqs = mock.requests();
    starts(&reqs[2], &format!("POST /v1/workspaces/{WS}/attributes"));
    assert_eq!(body(&reqs[2]), json!({"name": "plan", "type": "string", "writers": [PROJECT]}));
    starts(&reqs[5], &format!("PATCH /v1/attributes/{ATTRIBUTE}"));
    assert_eq!(body(&reqs[5]), json!({"writers": []}));
    assert_eq!(reqs.len(), 8);
}

fn auth_document(enabled: bool) -> Value {
    json!({"workspace_id": WS, "enabled": enabled, "slug": "acme", "issuer": null, "login_url": null,
           "custom_domain": null, "signup": "invite_only",
           "methods": {"google": true, "email_code": true, "password": false},
           "google": {"client_id": "google-client-id", "has_client_secret": true, "redirect_uri": "https://x/cb"},
           "sender": {"source": "workspace", "from": "Acme <login@acme.test>", "smtp_host": "smtp.acme.test",
                      "smtp_port": 587, "smtp_username": "login", "has_smtp_password": true},
           "users": {"total": 0, "new_7d": 0, "active_7d": 0, "banned": 0}})
}

#[test]
fn auth_enable_sends_the_document_back_without_secrets() {
    let mut on = auth_document(true);
    on["login_url"] = json!("https://acme.login.test");
    let mock = Mock::start(vec![ok(auth_document(false)), ok(on.clone()), ok(auth_document(true)), ok(on)]);
    let mut sb = mock.sandbox();
    let out = sb.run(&["auth", "enable", "--workspace", WS], "");
    out.expect(0);
    assert!(out.stdout.contains("sign-in is on") && out.stdout.contains("https://acme.login.test"), "{}", out.stdout);

    // configure --smtp-password: the password from the environment, nothing else secret.
    sb.set("OXA_SMTP_PASSWORD", FAKE_SMTP_PASSWORD);
    sb.set("OXA_GOOGLE_CLIENT_SECRET", "fake-google-secret-not-asked-for");
    let out = sb.run(&["auth", "configure", "--smtp-password", "--signup", "open", "--workspace", WS], "");
    out.expect(0);
    assert!(!out.all_output().contains(FAKE_SMTP_PASSWORD));

    let reqs = mock.requests();
    starts(&reqs[0], &format!("GET /v1/workspaces/{WS}/auth"));
    starts(&reqs[1], &format!("PUT /v1/workspaces/{WS}/auth"));
    assert_eq!(
        body(&reqs[1]),
        json!({"enabled": true, "slug": "acme", "custom_domain": null, "signup": "invite_only",
               "methods": {"google": true, "email_code": true, "password": false},
               "google": {"client_id": "google-client-id"},
               "sender": {"from": "Acme <login@acme.test>", "smtp_host": "smtp.acme.test", "smtp_port": 587,
                          "smtp_username": "login"}})
    );
    starts(&reqs[3], &format!("PUT /v1/workspaces/{WS}/auth"));
    let sent = body(&reqs[3]);
    assert_eq!(sent["sender"]["smtp_password"], FAKE_SMTP_PASSWORD);
    assert_eq!(sent["signup"], "open");
    assert_eq!(sent["enabled"], true);
    assert_eq!(sent["google"], json!({"client_id": "google-client-id"}), "a secret not asked for is not sent");
    assert_eq!(reqs.len(), 4);
}

#[test]
fn auth_project_patches_only_what_changes() {
    let current = json!({"project_id": PROJECT, "enabled": true, "login_url": null,
                         "methods": {"google": true, "email_code": true, "password": false},
                         "disabled_methods": ["password"],
                         "branding": {"app_name": "Shop", "accent": "#000000", "logo_url": null,
                                      "terms_url": null, "privacy_url": null},
                         "oidc": {"issuer": "https://k3x9.apps.test/auth/v1", "client_id": "shop",
                                  "redirect_uris": ["https://a.test/cb"],
                                  "automatic_redirect_uris": [], "post_logout_redirect_uris": []},
                         "users": {"total": 0, "new_7d": 0, "active_7d": 0, "banned": 0}});
    let mock = Mock::start(vec![ok(current.clone()), ok(current)]);
    let sb = mock.sandbox();
    let out = sb.run(
        &[
            "auth",
            "project",
            "--project",
            PROJECT,
            "--disable-method",
            "google",
            "--enable-method",
            "password",
            "--add-redirect-uri",
            "https://b.test/cb",
            "--accent",
            "#ff8800",
        ],
        "",
    );
    out.expect(0);
    assert!(
        out.stdout.contains("https://k3x9.apps.test/auth/v1"),
        "what an OpenID Connect library needs: {}",
        out.stdout
    );
    sb.run(&["auth", "project", "--project", PROJECT, "--accent", "orange"], "").expect(5);
    let reqs = mock.requests();
    starts(&reqs[1], &format!("PATCH /v1/projects/{PROJECT}/auth"));
    assert_eq!(
        body(&reqs[1]),
        json!({"disabled_methods": ["google"], "branding": {"accent": "#ff8800"},
               "redirect_uris": ["https://a.test/cb", "https://b.test/cb"]})
    );
    assert_eq!(reqs.len(), 2);
}

#[test]
fn ledger_adjust_derives_a_stable_key_and_prints_held() {
    let entry = json!({"id": "e1", "ledger": "credits", "user_id": USER, "email": "ana@example.com",
                       "direction": "credit", "amount": 500, "balance_after": 1500, "reason": "goodwill",
                       "replayed": true, "created_at": "2026-12-14T09:00:00Z"});
    let mock = Mock::start(vec![held("ledger.adjust", "credit 500 credits to ana@example.com"), ok(entry)]);
    let sb = mock.sandbox();
    let args = [
        "ledger",
        "adjust",
        "credits",
        USER,
        "--credit",
        "500",
        "--reason",
        "goodwill",
        "--reference",
        "T-1",
        "--workspace",
        WS,
    ];
    let out = sb.run(&args, "");
    out.expect(10);
    assert!(out.stdout.contains("held") && out.stdout.contains("credit 500 credits"), "{}", out.stdout);
    let out = sb.run(&args, "");
    out.expect(0);
    assert!(out.stdout.contains("Credited 500") && out.stdout.contains("not moved again"), "{}", out.stdout);
    // Refused before any request.
    sb.run(&["ledger", "adjust", "credits", USER, "--credit", "5", "--workspace", WS], "").expect(2);
    sb.run(&["ledger", "adjust", "credits", USER, "--credit", "5", "--debit", "5", "--reason", "x"], "").expect(2);
    sb.run(&["ledger", "adjust", "Credits", USER, "--credit", "5", "--reason", "x", "--workspace", WS], "").expect(5);

    let reqs = mock.requests();
    assert_eq!(reqs.len(), 2);
    starts(&reqs[0], &format!("POST /v1/workspaces/{WS}/ledgers/credits/adjust"));
    let key = reqs[0].header("idempotency-key").unwrap();
    assert!(key.starts_with("cli-") && (8..=100).contains(&key.len()), "{key}");
    assert_eq!(reqs[1].header("idempotency-key"), Some(key), "the same command, the same key");
    assert_eq!(
        body(&reqs[0]),
        json!({"user_id": USER, "direction": "credit", "amount": 500, "reason": "goodwill", "reference": "T-1"})
    );
    assert_eq!(reqs[0].header("x-change-reason"), Some("goodwill"));
}

#[test]
fn ledger_adjust_with_an_explicit_key() {
    let mock = Mock::start(vec![ok(json!({"amount": 5, "balance_after": 0, "user_id": USER}))]);
    mock.sandbox()
        .run(
            &[
                "ledger",
                "adjust",
                "credits",
                USER,
                "--debit",
                "5",
                "--reason",
                "fix",
                "--key",
                "my-key-0001",
                "--workspace",
                WS,
            ],
            "",
        )
        .expect(0);
    let reqs = mock.requests();
    assert_eq!(reqs[0].header("idempotency-key"), Some("my-key-0001"));
    assert_eq!(body(&reqs[0])["direction"], "debit");
}

#[test]
fn billing_connect_reads_credentials_from_the_environment() {
    let connection = json!({"id": "c1", "scope": "project", "provider": "midtrans", "mode": "live",
                            "methods": ["qris"], "status": "connected", "status_message": null, "bank": null,
                            "notification_url": "https://api.test/hooks/midtrans", "has_credentials": true,
                            "credentials": {"server_key": FAKE_SERVER_KEY}, "updated_at": "2026-12-14T09:00:00Z"});
    let mock = Mock::start(vec![ok(connection.clone()), ok(connection)]);
    let sb = mock.sandbox().with("OXA_MIDTRANS_SERVER_KEY", FAKE_SERVER_KEY);
    let out = sb.run(
        &[
            "billing",
            "connect",
            "midtrans",
            "live",
            "--methods",
            "qris,ewallet",
            "--project",
            PROJECT,
            "--reason",
            "go live",
        ],
        "",
    );
    out.expect(0);
    assert!(out.stdout.contains("connected") && out.stdout.contains("hooks/midtrans"), "{}", out.stdout);
    assert!(!out.all_output().contains(FAKE_SERVER_KEY));
    let out = sb.run(&["billing", "connect", "midtrans", "live", "--project", PROJECT, "--json"], "");
    out.expect(0);
    assert!(out.json().get("credentials").is_none(), "credentials never printed: {}", out.stdout);
    assert!(!out.all_output().contains(FAKE_SERVER_KEY) && !out.all_output().contains(TOKEN));
    sb.run(
        &["billing", "connect", "stripe", "test", "--bank-name", "BCA", "--bank-account", "1", "--bank-holder", "A"],
        "",
    )
    .expect(2);

    let reqs = mock.requests();
    starts(&reqs[0], &format!("PUT /v1/projects/{PROJECT}/billing/connections/midtrans/live"));
    assert_eq!(body(&reqs[0]), json!({"methods": ["qris", "ewallet"], "credentials": {"server_key": FAKE_SERVER_KEY}}));
    assert_eq!(reqs[0].header("x-change-reason"), Some("go live"));
    assert_eq!(reqs.len(), 2);
}

#[test]
fn billing_redeliver_resends_the_failed_deliveries_of_a_payment() {
    let delivery = |id: &str, status: &str| {
        json!({"id": id, "webhook_id": "w", "event_id": "evt_1", "event": "payment.paid", "status": status,
               "attempts": 3, "response_status": 500, "duration_ms": 10, "created_at": "2026-12-14T09:00:00Z",
               "last_attempt_at": null, "next_attempt_at": null})
    };
    let mock = Mock::start(vec![
        ok(json!({"data": [{"id": PAYMENT, "reference": "SHOP-000123"}], "next_cursor": null})),
        ok(json!({"id": PAYMENT, "reference": "SHOP-000123",
                  "deliveries": [delivery(DELIVERY, "failed"), delivery(DELIVERED, "delivered")]})),
        reply(202, delivery(DELIVERY, "retrying")),
    ]);
    let out = mock.sandbox().run(&["billing", "redeliver", "SHOP-000123", "--project", PROJECT], "");
    out.expect(0);
    assert!(out.stdout.contains("queued"), "{}", out.stdout);
    let reqs = mock.requests();
    starts(&reqs[0], &format!("GET /v1/projects/{PROJECT}/payments?search=SHOP-000123&limit=100"));
    starts(&reqs[1], &format!("GET /v1/projects/{PROJECT}/payments/{PAYMENT}"));
    starts(&reqs[2], &format!("POST /v1/webhook-deliveries/{DELIVERY}/redeliver"));
    assert_eq!(reqs.len(), 3, "the delivered one is not sent again");
}

#[test]
fn billing_products_update_and_analytics() {
    let product = json!({"id": ATTRIBUTE, "key": "pro_monthly", "kind": "subscription", "name": "Pro",
                         "price_version": 2});
    let mock = Mock::start(vec![
        ok(json!({"data": [product.clone()]})),
        ok(product),
        ok(json!({"projects": 2, "members": 3, "pending_approvals": 0, "active_tokens": 1, "range": "7d"})),
        ok(json!({"range": "30d", "totals": {"visitors": 120, "pageviews": 300, "visits": 150, "new_users": null,
                                             "active_users": null, "revenue": null, "signup_conversion": null,
                                             "purchase_conversion": null},
                  "previous": {"visitors": 100}})),
    ]);
    let sb = mock.sandbox();
    sb.run(
        &["billing", "products", "update", "pro_monthly", "--amount", "99000", "--archive", "--project", PROJECT],
        "",
    )
    .expect(0);
    sb.run(&["analytics", "--workspace-wide", "--range", "7d", "--workspace", WS], "").expect(0);
    let out = sb.run(&["analytics", "--range", "30d", "--project", PROJECT], "");
    out.expect(0);
    assert!(out.stdout.contains("120 (previous 100)"), "{}", out.stdout);
    sb.run(&["analytics", "--workspace-wide", "--range", "90d"], "").expect(2);
    let reqs = mock.requests();
    starts(&reqs[1], &format!("PATCH /v1/products/{ATTRIBUTE}"));
    assert_eq!(body(&reqs[1]), json!({"amount": 99000, "active": false}));
    starts(&reqs[2], &format!("GET /v1/workspaces/{WS}/summary?range=7d"));
    starts(&reqs[3], &format!("GET /v1/projects/{PROJECT}/analytics?range=30d"));
    assert_eq!(reqs.len(), 4);
}
