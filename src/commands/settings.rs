//! `settings`: what a self-hosted server's install skipped, set later (self-host.md "Settings
//! after install"): mail, object storage, console sign-in, Telegram, analytics.
//!
//! These routes refuse API tokens: the command signs in as a person (email, password, then the
//! TOTP or a recovery code), keeps that session only in memory for the one command, and signs out
//! at the end. Secrets are write-only: read from a file or a hidden prompt, sent once, never
//! printed or kept. A set starts from the stored values, so one flag changes one field.

use std::fs::File;
use std::path::Path;

use serde_json::{Map, Value, json};

use super::Ctx;
use crate::api::url::ApiUrl;
use crate::api::{Client, Method, Response};
use crate::brand;
use crate::cli::{AnalyticsMode, SettingsArgs, SettingsCmd, SettingsGroup};
use crate::config::credentials;
use crate::error::{Error, Exit, Result};
use crate::output::{short_time, value_text};
use crate::prompt;
use crate::sanitize::display;

/// Longest secret read from a file or the prompt (the contract's largest is 1024).
const MAX_SECRET_BYTES: usize = 4096;

/// The non-secret fields of a group: the ones a set starts from.
fn plain_fields(group: SettingsGroup) -> &'static [&'static str] {
    match group {
        SettingsGroup::Smtp => &["from"],
        SettingsGroup::Storage => &["endpoint", "region", "bucket", "prefix", "force_path_style", "access_key_id"],
        SettingsGroup::Oauth => &["github_client_id", "google_client_id"],
        SettingsGroup::Telegram => &["bot_username"],
        SettingsGroup::Analytics => &["mode", "shard_url", "shard_tls_sha256"],
    }
}

pub fn run(ctx: &Ctx, args: SettingsArgs) -> Result<Exit> {
    let cmd = args.cmd.unwrap_or(SettingsCmd::List);
    // Local input first: nothing is asked or sent for a command that cannot work.
    let secrets = read_secret_files(&cmd)?;
    if let SettingsCmd::Forget { group, yes } = &cmd {
        super::confirm_or_yes(
            *yes,
            &format!("Forget the stored {} settings? The server restarts without them.", group.as_str()),
            "nothing was changed",
        )?;
    }
    let mut client = sign_in(ctx, args.email.as_deref())?;
    let outcome = act(ctx, &mut client, cmd, secrets);
    if let Err(err) = client.send(Method::Post, "/v1/auth/logout", None, None) {
        ctx.out.warn(&format!("could not sign out ({}); the session ends on its own", err.code()));
    }
    outcome.map_err(hints)
}

fn act(ctx: &Ctx, client: &mut Client, cmd: SettingsCmd, files: FileSecrets) -> Result<Exit> {
    match cmd {
        SettingsCmd::List => {
            let all = client.send(Method::Get, "/v1/instance/settings", None, None)?;
            if ctx.out.is_json() {
                ctx.out.json_value(&all.body.unwrap_or(Value::Null));
                return Ok(Exit::Ok);
            }
            let data =
                all.body.as_ref().and_then(|b| b.get("data")).and_then(Value::as_array).cloned().unwrap_or_default();
            let rows: Vec<Vec<String>> = data
                .iter()
                .map(|g| {
                    let text = |k: &str| g.get(k).map(value_text).unwrap_or_default();
                    let applied =
                        if g.get("applied").and_then(Value::as_bool).unwrap_or(true) { "yes" } else { "restarting" };
                    let updated = g.get("updated_at").and_then(Value::as_str).map(short_time).unwrap_or_default();
                    vec![display(&text("group")), display(&text("source")), applied.to_owned(), updated]
                })
                .collect();
            ctx.out.table(&["group", "source", "applied", "updated"], &rows);
            ctx.out.note(&format!("`{} settings show <group>` for the values.", brand::BIN_NAME));
            Ok(Exit::Ok)
        }
        SettingsCmd::Show { group } => {
            let current = get_group(client, group)?;
            show(ctx, &current);
            Ok(Exit::Ok)
        }
        SettingsCmd::Test { group } => {
            let path = format!("/v1/instance/settings/{}/test", group.as_str());
            let answer = client.send(Method::Post, &path, None, None)?;
            if ctx.out.is_json() {
                ctx.out.json_value(&answer.body.unwrap_or(Value::Null));
            } else {
                let detail = answer.body.as_ref().and_then(|b| b.get("detail")).and_then(Value::as_str).unwrap_or("ok");
                ctx.out.success(&format!("{}: {}", group.as_str(), display(detail)));
            }
            Ok(Exit::Ok)
        }
        SettingsCmd::Forget { group, .. } => {
            client.send(Method::Delete, &format!("/v1/instance/settings/{}", group.as_str()), None, None)?;
            if ctx.out.is_json() {
                ctx.out.json_value(&json!({ "group": group.as_str(), "forgotten": true }));
            } else {
                ctx.out.success(&format!(
                    "Forgot the stored {} settings; the server restarts without them",
                    group.as_str()
                ));
            }
            Ok(Exit::Ok)
        }
        set => {
            let group = set_group(&set).ok_or_else(|| Error::usage("not a settings group"))?;
            let current = get_group(client, group)?;
            if current.get("source").and_then(Value::as_str) == Some("environment") {
                return Err(Error::usage(format!(
                    "the {} settings come from the server's environment and are read-only here: {}",
                    group.as_str(),
                    ENVIRONMENT_HINT
                )));
            }
            let body = build_body(set, &current, files)?;
            let path = format!("/v1/instance/settings/{}", group.as_str());
            let stored = client.send(Method::Put, &path, Some(&body), None)?;
            if ctx.out.is_json() {
                ctx.out.json_value(&stored.body.unwrap_or(Value::Null));
            } else {
                ctx.out.success(&format!(
                    "Checked and stored the {} settings; the server restarts to apply them (a few seconds)",
                    group.as_str()
                ));
            }
            Ok(Exit::Ok)
        }
    }
}

const ENVIRONMENT_HINT: &str =
    "remove its variables from /etc/oxarium/backend.env and restart oxarium-backend to manage it here";

fn hints(err: Error) -> Error {
    err.with_hint_for("set_in_environment", ENVIRONMENT_HINT)
        .with_hint_for("forbidden", "only the server's operators change its settings")
        .with_hint_for("not_found", "instance settings exist on self-hosted servers only")
        .with_hint_for("connection_check_failed", "nothing was stored; the detail says what the other side answered")
}

fn set_group(cmd: &SettingsCmd) -> Option<SettingsGroup> {
    Some(match cmd {
        SettingsCmd::Smtp { .. } => SettingsGroup::Smtp,
        SettingsCmd::Storage { .. } => SettingsGroup::Storage,
        SettingsCmd::Oauth { .. } => SettingsGroup::Oauth,
        SettingsCmd::Telegram { .. } => SettingsGroup::Telegram,
        SettingsCmd::Analytics { .. } => SettingsGroup::Analytics,
        _ => return None,
    })
}

fn get_group(client: &Client, group: SettingsGroup) -> Result<Value> {
    let Response { body, .. } =
        client.send(Method::Get, &format!("/v1/instance/settings/{}", group.as_str()), None, None)?;
    body.ok_or_else(|| Error::invalid_response("the settings answer has no body"))
}

fn show(ctx: &Ctx, g: &Value) {
    if ctx.out.is_json() {
        ctx.out.json_value(g);
        return;
    }
    let text = |k: &str| g.get(k).map(value_text).unwrap_or_default();
    let mut fields = vec![("group", display(&text("group"))), ("source", display(&text("source")))];
    let applied = g.get("applied").and_then(Value::as_bool).unwrap_or(true);
    fields.push(("applied", if applied { "yes".to_owned() } else { "not yet (restarting)".to_owned() }));
    let values = g.get("values").and_then(Value::as_object).cloned().unwrap_or_default();
    let secrets = g.get("secrets").and_then(Value::as_object).cloned().unwrap_or_default();
    let mut rows: Vec<(String, String)> = values.iter().map(|(k, v)| (k.clone(), display(&value_text(v)))).collect();
    rows.extend(secrets.iter().map(|(k, v)| (k.clone(), format!("({})", display(&value_text(v))))));
    if let Some(at) = g.get("updated_at").and_then(Value::as_str) {
        let by = g.get("updated_by").and_then(Value::as_str).map(|b| format!(" by {}", display(b))).unwrap_or_default();
        rows.push(("updated".to_owned(), format!("{}{by}", short_time(at))));
    }
    let mut pairs: Vec<(&str, String)> = fields;
    pairs.extend(rows.iter().map(|(k, v)| (k.as_str(), v.clone())));
    ctx.out.fields(&pairs);
}

// --- signing in ------------------------------------------------------------------------------

/// The API URL as `login` finds it: the flag, the environment, the stored one, the default.
fn api_url(ctx: &Ctx) -> Result<ApiUrl> {
    let stored = credentials::default_path().ok().and_then(|p| credentials::load(&p).ok().flatten()).map(|c| c.api_url);
    let url = ctx
        .global
        .api_url
        .clone()
        .or_else(|| brand::env_value("API_URL"))
        .or(stored)
        .or_else(|| brand::DEFAULT_API_URL.map(str::to_owned));
    match url {
        Some(url) => ApiUrl::parse(&url),
        None => ApiUrl::parse(&prompt::line("Server URL (https://console.<domain>): ")?),
    }
}

fn sign_in(ctx: &Ctx, email: Option<&str>) -> Result<Client> {
    if !prompt::interactive() {
        return Err(Error::usage(
            "settings signs in as an operator with a password and a second factor: run it in a terminal",
        ));
    }
    let mut client = Client::session(api_url(ctx)?)?;
    let email = match email {
        Some(email) => email.trim().to_owned(),
        None => prompt::line("Operator email: ")?,
    };
    if email.is_empty() {
        return Err(Error::usage("no email given"));
    }
    let password = prompt::secret("Password (hidden): ")?;
    let answer = client.sign_in("/v1/auth/login", &json!({ "email": email, "password": password }))?;
    drop(password);
    let body = answer.body.unwrap_or(Value::Null);
    if body.get("status").and_then(Value::as_str) == Some("mfa_required") {
        let ticket = body
            .get("mfa_ticket")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::invalid_response("a second factor is required but no ticket came back"))?;
        let code = prompt::secret("Code from your authenticator app, or a recovery code (hidden): ")?;
        client.sign_in("/v1/auth/login/mfa", &json!({ "mfa_ticket": ticket, "code": code.trim() }))?;
    }
    if !client.signed_in() {
        return Err(Error::invalid_response("signed in, but the server set no session cookie"));
    }
    Ok(client)
}

// --- the request body ------------------------------------------------------------------------

/// Secrets read from `--…-file` before anything is sent, by contract field name.
type FileSecrets = Vec<(&'static str, String)>;

fn read_secret_files(cmd: &SettingsCmd) -> Result<FileSecrets> {
    let files: Vec<(&'static str, Option<&Path>)> = match cmd {
        SettingsCmd::Smtp { url_file, .. } => vec![("url", url_file.as_deref())],
        SettingsCmd::Storage { secret_file, .. } => vec![("secret_access_key", secret_file.as_deref())],
        SettingsCmd::Oauth { github_secret_file, google_secret_file, .. } => vec![
            ("github_client_secret", github_secret_file.as_deref()),
            ("google_client_secret", google_secret_file.as_deref()),
        ],
        SettingsCmd::Telegram { token_file, webhook_secret_file, .. } => {
            vec![("bot_token", token_file.as_deref()), ("webhook_secret", webhook_secret_file.as_deref())]
        }
        SettingsCmd::Analytics { shard_token_file, .. } => vec![("shard_token", shard_token_file.as_deref())],
        _ => vec![],
    };
    let mut out = Vec::new();
    for (field, path) in files {
        if let Some(path) = path {
            let file = File::open(path).map_err(|e| Error::io(&format!("cannot open {}", path.display()), &e))?;
            let value =
                prompt::strip_one_newline(prompt::read_limited(file, MAX_SECRET_BYTES, &path.display().to_string())?);
            if value.trim().is_empty() {
                return Err(Error::usage(format!("{} is empty", path.display())));
            }
            out.push((field, value));
        }
    }
    Ok(out)
}

/// The stored non-secret values, then the flags, then the secrets (files, else a hidden prompt
/// where one is needed; empty keeps the stored one).
fn build_body(cmd: SettingsCmd, current: &Value, files: FileSecrets) -> Result<Value> {
    let group = set_group(&cmd).ok_or_else(|| Error::usage("not a settings group"))?;
    let values = current.get("values").and_then(Value::as_object);
    let stored_secret =
        |field: &str| current.get("secrets").and_then(|s| s.get(field)).and_then(Value::as_str) == Some("set");
    let mut body = Map::new();
    for field in plain_fields(group) {
        if let Some(v) = values.and_then(|v| v.get(*field)).filter(|v| !v.is_null()) {
            body.insert((*field).to_owned(), v.clone());
        }
    }
    let mut set = |k: &str, v: Option<Value>| {
        if let Some(v) = v {
            body.insert(k.to_owned(), v);
        }
    };
    // The secrets this set asks for at the prompt when no file gave them.
    let mut ask: Vec<(&'static str, &'static str)> = Vec::new();
    match cmd {
        SettingsCmd::Smtp { from, .. } => {
            set("from", from.map(Value::String));
            ask.push(("url", "SMTP URL, smtps://user:pass@host:465 or smtp://user:pass@host:587"));
        }
        SettingsCmd::Storage { endpoint, region, bucket, prefix, path_style, access_key_id, .. } => {
            set("endpoint", endpoint.map(Value::String));
            set("region", region.map(Value::String));
            set("bucket", bucket.map(Value::String));
            set("prefix", prefix.map(Value::String));
            set("force_path_style", path_style.map(Value::Bool));
            set("access_key_id", access_key_id.map(Value::String));
            if !body.contains_key("region") {
                body.insert("region".to_owned(), Value::String("auto".to_owned()));
            }
            ask.push(("secret_access_key", "Secret access key"));
        }
        SettingsCmd::Oauth { github_client_id, no_github, google_client_id, no_google, .. } => {
            set("github_client_id", github_client_id.map(Value::String));
            set("google_client_id", google_client_id.map(Value::String));
            if no_github {
                body.insert("github_client_id".to_owned(), Value::Null);
            }
            if no_google {
                body.insert("google_client_id".to_owned(), Value::Null);
            }
            let on = |k: &str| body.get(k).is_some_and(|v| !v.is_null());
            if on("github_client_id") {
                ask.push(("github_client_secret", "GitHub client secret"));
            }
            if on("google_client_id") {
                ask.push(("google_client_secret", "Google client secret"));
            }
        }
        SettingsCmd::Telegram { bot_username, .. } => {
            set("bot_username", bot_username.map(|u| Value::String(u.trim_start_matches('@').to_owned())));
            ask.push(("bot_token", "Bot token from @BotFather"));
        }
        SettingsCmd::Analytics { mode, shard_url, shard_tls_sha256, .. } => {
            let mode = mode.map(|m| match m {
                AnalyticsMode::Embedded => "embedded",
                AnalyticsMode::Shard => "shard",
                AnalyticsMode::Off => "off",
            });
            set("mode", mode.map(|m| Value::String(m.to_owned())));
            set("shard_url", shard_url.map(Value::String));
            set("shard_tls_sha256", shard_tls_sha256.map(Value::String));
        }
        _ => {}
    }
    let required: &[&str] = match group {
        SettingsGroup::Smtp => &["from"],
        SettingsGroup::Storage => &["endpoint", "bucket", "access_key_id"],
        SettingsGroup::Telegram => &["bot_username"],
        SettingsGroup::Analytics => &["mode"],
        SettingsGroup::Oauth => &[],
    };
    let missing: Vec<String> =
        required.iter().filter(|k| !body.contains_key(**k)).map(|k| format!("--{}", k.replace('_', "-"))).collect();
    if !missing.is_empty() {
        return Err(Error::usage(format!("give {} (nothing is stored for it yet)", missing.join(", "))));
    }
    for (field, value) in files {
        body.insert(field.to_owned(), Value::String(value));
    }
    for (field, label) in ask {
        if body.contains_key(field) {
            continue;
        }
        let keep = if stored_secret(field) { "; empty keeps the stored one" } else { "; empty leaves it unset" };
        let value = prompt::secret(&format!("{label} (hidden{keep}): "))?;
        if value.len() > MAX_SECRET_BYTES {
            return Err(Error::usage(format!("the {label} is longer than {MAX_SECRET_BYTES} bytes")));
        }
        if !value.trim().is_empty() {
            body.insert(field.to_owned(), Value::String(value.trim().to_owned()));
        }
    }
    Ok(Value::Object(body))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn storage(endpoint: Option<&str>, bucket: Option<&str>) -> SettingsCmd {
        SettingsCmd::Storage {
            endpoint: endpoint.map(str::to_owned),
            region: None,
            bucket: bucket.map(str::to_owned),
            prefix: None,
            path_style: None,
            access_key_id: None,
            secret_file: None,
        }
    }

    #[test]
    fn a_set_starts_from_the_stored_values_and_never_sends_a_secret_it_did_not_get() {
        let current = json!({
            "group": "storage", "source": "api", "applied": true,
            "values": { "endpoint": "https://a.example", "region": "eu", "bucket": "old", "prefix": "", "force_path_style": false, "access_key_id": "AK" },
            "secrets": { "secret_access_key": "set" }
        });
        let body =
            build_body(storage(None, Some("new")), &current, vec![("secret_access_key", "S3CRET".to_owned())]).unwrap();
        assert_eq!(body["bucket"], "new");
        assert_eq!(body["endpoint"], "https://a.example");
        assert_eq!(body["region"], "eu");
        assert_eq!(body["secret_access_key"], "S3CRET");
        // Secrets of the answer ("set") never become values of the request.
        let body = build_body(
            SettingsCmd::Smtp { from: Some("A <a@b.example>".into()), url_file: None },
            &json!({ "values": {}, "secrets": { "url": "set" } }),
            vec![("url", "smtps://u:p@h:465".into())],
        )
        .unwrap();
        assert_eq!(body, json!({ "from": "A <a@b.example>", "url": "smtps://u:p@h:465" }));
    }

    #[test]
    fn required_fields_are_named_before_anything_is_sent() {
        let err = build_body(storage(Some("https://a.example"), None), &json!({ "values": {} }), vec![]).unwrap_err();
        assert!(err.to_string().contains("--bucket") && err.to_string().contains("--access-key-id"), "{err}");
    }

    #[test]
    fn oauth_off_sends_null_and_asks_no_secret() {
        let cmd = SettingsCmd::Oauth {
            github_client_id: None,
            github_secret_file: None,
            no_github: true,
            google_client_id: None,
            google_secret_file: None,
            no_google: false,
        };
        let body =
            build_body(cmd, &json!({ "values": { "github_client_id": "Iv1", "google_client_id": null } }), vec![])
                .unwrap();
        assert_eq!(body, json!({ "github_client_id": null }));
    }

    #[test]
    fn every_group_has_its_plain_fields() {
        use SettingsGroup::*;
        for g in [Smtp, Storage, Oauth, Telegram, Analytics] {
            assert!(!plain_fields(g).is_empty(), "{}", g.as_str());
        }
    }
}
