//! `auth show|enable|disable|configure|project|rotate-key`: end-user sign-in
//! settings (`contract/auth.md`, "Control-plane API").
//!
//! `PUT /v1/workspaces/{id}/auth` replaces the whole document (a field left
//! out returns to its default), so every workspace change reads the document,
//! changes only what was asked and sends the rest back as it was. The
//! write-only secrets (Google client secret, SMTP password) are sent only when
//! asked for, and then never taken as an argument: they come from
//! `OXA_GOOGLE_CLIENT_SECRET` / `OXA_SMTP_PASSWORD`, a hidden prompt, or stdin.

use serde_json::{Map, Value, json};

use super::{Ctx, confirm_or_yes};
use crate::brand;
use crate::cli::{AuthCmd, AuthConfigureArgs, ProjectAuthArgs, SignInMethod};
use crate::error::{Error, Exit, Result};
use crate::output::{short_time, value_text};
use crate::prompt;
use crate::sanitize::display;

const GOOGLE_SECRET_ENV: &str = "GOOGLE_CLIENT_SECRET";
const SMTP_PASSWORD_ENV: &str = "SMTP_PASSWORD";
/// The contract's limits of the two secrets.
const GOOGLE_SECRET_MAX: usize = 200;
const SMTP_PASSWORD_MAX: usize = 500;

pub fn run(ctx: &Ctx, cmd: AuthCmd) -> Result<Exit> {
    match &cmd {
        AuthCmd::Configure(args) => check_configure(args)?,
        AuthCmd::Project(args) => check_project(args)?,
        _ => {}
    }
    let session = ctx.session()?;
    let client = &session.client;
    let resolver = session.resolver();
    match cmd {
        AuthCmd::Show => {
            let ws = resolver.workspace(ctx.global.workspace.as_deref())?;
            let workspace = client.workspace_auth(&ws.id)?;
            let project = match session.optional_project(&ctx.global)? {
                Some(p) => Some(client.project_auth(&p.id)?),
                None => None,
            };
            if ctx.out.is_json() {
                let mut v = json!({ "workspace": workspace.raw });
                if let Some(p) = &project {
                    v["project"] = p.raw.clone();
                }
                ctx.out.json_value(&v);
            } else {
                ctx.out.fields(&workspace_fields(&workspace.raw));
                if let Some(p) = &project {
                    ctx.out.line("");
                    ctx.out.fields(&project_fields(&p.raw));
                }
            }
        }
        AuthCmd::Enable | AuthCmd::Disable => {
            let enabled = matches!(cmd, AuthCmd::Enable);
            let ws = resolver.workspace(ctx.global.workspace.as_deref())?;
            let current = client.workspace_auth(&ws.id)?;
            let mut body = put_body(&current.raw);
            body["enabled"] = json!(enabled);
            let updated = client.put_workspace_auth(&ws.id, &body, ctx.reason())?;
            ctx.show(&updated, |v| {
                let word = if enabled { "on" } else { "off" };
                ctx.out.success(&format!("End-user sign-in is {word}"));
                if let (true, Some(url)) = (enabled, v["login_url"].as_str()) {
                    ctx.out.line(&format!("login url  {}", display(url)));
                }
            });
        }
        AuthCmd::Configure(args) => {
            let ws = resolver.workspace(ctx.global.workspace.as_deref())?;
            let current = client.workspace_auth(&ws.id)?;
            let mut body = put_body(&current.raw);
            apply_configure(&mut body, &args)?;
            add_secrets(&mut body, &args)?;
            let updated = client.put_workspace_auth(&ws.id, &body, ctx.reason())?;
            drop(body);
            ctx.show(&updated, |v| {
                ctx.out.success("Updated the workspace's sign-in settings");
                ctx.out.fields(&workspace_fields(v));
            });
        }
        AuthCmd::Project(args) => {
            let project = resolver.project(ctx.global.project.as_deref(), ctx.global.workspace.as_deref())?;
            let current = client.project_auth(&project.id)?;
            let body = project_patch(&current.raw, &args);
            let updated = client.patch_project_auth(&project.id, &body, ctx.reason())?;
            ctx.show(&updated, |v| {
                ctx.out.success("Updated the project's sign-in settings");
                ctx.out.fields(&project_fields(v));
            });
        }
        AuthCmd::RotateKey { yes } => {
            let project = resolver.project(ctx.global.project.as_deref(), ctx.global.workspace.as_deref())?;
            let env = resolver.environment(&project, ctx.global.env.as_deref())?;
            let target = format!("{}/{}", display(project.name.as_deref().unwrap_or(&project.id)), display(&env.name));
            confirm_or_yes(
                yes,
                &format!("Rotate the secret key of {target}? The current key stays valid for 24 hours."),
                "the key was not rotated",
            )?;
            let rotated = client.rotate_secret_key(&env.id, ctx.reason())?;
            ctx.show(&rotated, |v| {
                // The key alone on stdout, so it can be piped; it is not shown again.
                ctx.out.line(&display(v["secret_key"].as_str().unwrap_or("")));
                let until = v["previous_valid_until"].as_str().map(short_time);
                ctx.out.note(&format!(
                    "New secret key of {target}, shown once; OXARIUM_SECRET_KEY in the environment was updated.{}",
                    until.map(|u| format!(" The previous key works until {u} UTC.")).unwrap_or_default()
                ));
            });
        }
    }
    Ok(Exit::Ok)
}

/// The `WorkspaceAuthUpdate` that leaves everything as `current` has it.
/// Read-only fields are dropped; secrets are never in a GET, so never in this.
pub fn put_body(current: &Value) -> Value {
    let mut body = Map::new();
    body.insert("enabled".into(), json!(current["enabled"] == true));
    if let Some(slug) = current["slug"].as_str() {
        body.insert("slug".into(), json!(slug));
    }
    body.insert(
        "custom_domain".into(),
        current["custom_domain"]["hostname"].as_str().map_or(Value::Null, |h| json!(h)),
    );
    if let Some(signup) = current["signup"].as_str() {
        body.insert("signup".into(), json!(signup));
    }
    if let Some(methods) = current["methods"].as_object() {
        body.insert("methods".into(), Value::Object(methods.clone()));
    }
    if let Some(id) = current["google"]["client_id"].as_str() {
        body.insert("google".into(), json!({ "client_id": id }));
    }
    let sender = &current["sender"];
    if sender["source"] == "workspace" {
        let mut s = Map::new();
        for key in ["from", "smtp_host", "smtp_port", "smtp_username"] {
            if !sender[key].is_null() {
                s.insert(key.into(), sender[key].clone());
            }
        }
        body.insert("sender".into(), Value::Object(s));
    } else {
        body.insert("sender".into(), Value::Null);
    }
    Value::Object(body)
}

fn check_configure(args: &AuthConfigureArgs) -> Result<()> {
    if let Some(m) = args.enable_method.iter().find(|m| args.disable_method.contains(m)) {
        return Err(Error::usage(format!("{} is both enabled and disabled", m.as_str())));
    }
    let nothing = args.signup.is_none()
        && args.slug.is_none()
        && args.custom_domain.is_none()
        && !args.remove_custom_domain
        && args.enable_method.is_empty()
        && args.disable_method.is_empty()
        && args.google_client_id.is_none()
        && !args.google_client_secret
        && args.sender_from.is_none()
        && args.smtp_host.is_none()
        && args.smtp_port.is_none()
        && args.smtp_username.is_none()
        && !args.smtp_password
        && !args.instance_sender;
    if nothing {
        return Err(Error::usage("nothing to change; see `auth configure --help`"));
    }
    Ok(())
}

/// The asked changes on top of the current document (secrets aside).
fn apply_configure(body: &mut Value, args: &AuthConfigureArgs) -> Result<()> {
    if let Some(signup) = args.signup {
        body["signup"] = json!(signup.as_str());
    }
    if let Some(slug) = &args.slug {
        body["slug"] = json!(slug);
    }
    if let Some(domain) = &args.custom_domain {
        body["custom_domain"] = json!(domain);
    }
    if args.remove_custom_domain {
        body["custom_domain"] = Value::Null;
    }
    if !args.enable_method.is_empty() || !args.disable_method.is_empty() {
        if !body["methods"].is_object() {
            body["methods"] = json!({});
        }
        for (list, on) in [(&args.enable_method, true), (&args.disable_method, false)] {
            for m in list {
                body["methods"][m.as_str()] = json!(on);
            }
        }
    }
    if let Some(id) = &args.google_client_id {
        if !body["google"].is_object() {
            body["google"] = json!({});
        }
        body["google"]["client_id"] = json!(id);
    }
    if args.instance_sender {
        body["sender"] = Value::Null;
    }
    let sender_fields = [
        ("from", args.sender_from.as_ref().map(|v| json!(v))),
        ("smtp_host", args.smtp_host.as_ref().map(|v| json!(v))),
        ("smtp_port", args.smtp_port.map(|v| json!(v))),
        ("smtp_username", args.smtp_username.as_ref().map(|v| json!(v))),
    ];
    if sender_fields.iter().any(|(_, v)| v.is_some()) || args.smtp_password {
        if !body["sender"].is_object() {
            body["sender"] = json!({});
        }
        for (key, value) in sender_fields {
            if let Some(value) = value {
                body["sender"][key] = value;
            }
        }
        let missing: Vec<&str> =
            [("from", "--sender-from"), ("smtp_host", "--smtp-host"), ("smtp_port", "--smtp-port")]
                .into_iter()
                .filter(|(k, _)| body["sender"][*k].is_null())
                .map(|(_, flag)| flag)
                .collect();
        if !missing.is_empty() {
            return Err(Error::usage(format!(
                "the workspace has no sender of its own yet: pass {} as well",
                missing.join(", ")
            )));
        }
    }
    Ok(())
}

/// The secrets asked for, read from the environment, a hidden prompt or stdin.
fn add_secrets(body: &mut Value, args: &AuthConfigureArgs) -> Result<()> {
    let mut stdin_free = true;
    if args.google_client_secret {
        let secret = read_secret(GOOGLE_SECRET_ENV, "Google client secret", GOOGLE_SECRET_MAX, &mut stdin_free)?;
        if !body["google"].is_object() {
            body["google"] = json!({});
        }
        body["google"]["client_secret"] = Value::String(secret);
    }
    if args.smtp_password {
        let secret = read_secret(SMTP_PASSWORD_ENV, "SMTP password", SMTP_PASSWORD_MAX, &mut stdin_free)?;
        body["sender"]["smtp_password"] = Value::String(secret);
    }
    Ok(())
}

fn read_secret(env: &str, what: &str, max: usize, stdin_free: &mut bool) -> Result<String> {
    let value = if let Some(value) = brand::env_value(env) {
        value
    } else if prompt::stdin_is_tty() {
        prompt::secret(&format!("{what} (input hidden): "))?
    } else if *stdin_free {
        *stdin_free = false;
        prompt::strip_one_newline(prompt::read_stdin(max + 2)?)
    } else {
        return Err(Error::usage(format!(
            "stdin already carried the other secret; set {} for the {what}",
            brand::env_var(env)
        )));
    };
    let value = value.trim().to_owned();
    if value.is_empty() {
        return Err(Error::usage(format!("the {what} is empty")));
    }
    if value.len() > max {
        return Err(Error::invalid(format!("the {what} is longer than {max} characters")));
    }
    Ok(value)
}

fn check_project(args: &ProjectAuthArgs) -> Result<()> {
    if let Some(m) = args.enable_method.iter().find(|m| args.disable_method.contains(m)) {
        return Err(Error::usage(format!("{} is both enabled and disabled", m.as_str())));
    }
    if let Some(accent) = &args.accent {
        let ok = accent.len() == 7 && accent.starts_with('#') && accent.bytes().skip(1).all(|b| b.is_ascii_hexdigit());
        if !ok {
            return Err(Error::invalid(format!("--accent {accent:?} is not a #rrggbb color")));
        }
    }
    if let Some(name) = &args.app_name
        && (name.trim().is_empty() || name.chars().count() > 60)
    {
        return Err(Error::invalid("--app-name needs 1-60 characters"));
    }
    let nothing = args.enable_method.is_empty()
        && args.disable_method.is_empty()
        && args.app_name.is_none()
        && args.accent.is_none()
        && args.add_redirect_uri.is_empty()
        && args.remove_redirect_uri.is_empty();
    if nothing {
        return Err(Error::usage("nothing to change; see `auth project --help`"));
    }
    Ok(())
}

/// The `ProjectAuthUpdate` of the asked changes; lists are computed from `current`.
fn project_patch(current: &Value, args: &ProjectAuthArgs) -> Value {
    let mut body = Map::new();
    if !args.enable_method.is_empty() || !args.disable_method.is_empty() {
        let mut disabled: Vec<String> = current["disabled_methods"]
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default();
        disabled.retain(|m| !args.enable_method.iter().any(|e| e.as_str() == m));
        for m in &args.disable_method {
            if !disabled.iter().any(|d| d == m.as_str()) {
                disabled.push(m.as_str().to_owned());
            }
        }
        body.insert("disabled_methods".into(), json!(disabled));
    }
    let mut branding = Map::new();
    if let Some(name) = &args.app_name {
        branding.insert("app_name".into(), json!(name.trim()));
    }
    if let Some(accent) = &args.accent {
        branding.insert("accent".into(), json!(accent));
    }
    if !branding.is_empty() {
        body.insert("branding".into(), Value::Object(branding));
    }
    if !args.add_redirect_uri.is_empty() || !args.remove_redirect_uri.is_empty() {
        let mut uris: Vec<String> = current["oidc"]["redirect_uris"]
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default();
        uris.retain(|u| !args.remove_redirect_uri.contains(u));
        for u in &args.add_redirect_uri {
            if !uris.contains(u) {
                uris.push(u.clone());
            }
        }
        body.insert("redirect_uris".into(), json!(uris));
    }
    Value::Object(body)
}

fn enabled_methods(methods: &Value) -> String {
    let on: Vec<&str> = [SignInMethod::Google, SignInMethod::EmailCode, SignInMethod::Password]
        .iter()
        .map(|m| m.as_str())
        .filter(|m| methods[*m] == true)
        .collect();
    if on.is_empty() { "none".to_owned() } else { on.join(", ") }
}

fn users_text(users: &Value) -> String {
    format!(
        "{} total, {} new in 7 days, {} active in 7 days, {} banned",
        value_text(&users["total"]),
        value_text(&users["new_7d"]),
        value_text(&users["active_7d"]),
        value_text(&users["banned"])
    )
}

fn workspace_fields(v: &Value) -> Vec<(&'static str, String)> {
    let mut fields = vec![
        ("Workspace sign-in", if v["enabled"] == true { "on".to_owned() } else { "off".to_owned() }),
        ("Slug", value_text(&v["slug"])),
        ("Login URL", value_text(&v["login_url"])),
        ("Sign-up", value_text(&v["signup"])),
        ("Methods", enabled_methods(&v["methods"])),
    ];
    if let Some(domain) = v["custom_domain"].as_object() {
        fields.push((
            "Custom domain",
            format!("{} ({})", value_text(&domain["hostname"]), value_text(&domain["status"])),
        ));
    }
    let google = &v["google"];
    if !google["client_id"].is_null() {
        let secret = if google["has_client_secret"] == true { "secret set" } else { "no secret" };
        fields.push(("Google client", format!("{} ({secret})", value_text(&google["client_id"]))));
    }
    if let Some(uri) = google["redirect_uri"].as_str() {
        fields.push(("Google redirect", uri.to_owned()));
    }
    let sender = &v["sender"];
    let sender_text = match sender["source"].as_str() {
        Some("workspace") => format!(
            "{} via {}:{}",
            value_text(&sender["from"]),
            value_text(&sender["smtp_host"]),
            value_text(&sender["smtp_port"])
        ),
        Some("instance") => "the instance's sender".to_owned(),
        Some("none") => "none (no mail can be sent)".to_owned(),
        _ => value_text(&sender["source"]),
    };
    fields.push(("Sender", sender_text));
    if !v["users"].is_null() {
        fields.push(("Users", users_text(&v["users"])));
    }
    fields
}

fn project_fields(v: &Value) -> Vec<(&'static str, String)> {
    let mut fields = vec![
        ("Project sign-in", if v["enabled"] == true { "on".to_owned() } else { "off".to_owned() }),
        ("Login URL", value_text(&v["login_url"])),
        ("Methods", enabled_methods(&v["methods"])),
        ("Turned off", value_text(&v["disabled_methods"])),
        ("App name", value_text(&v["branding"]["app_name"])),
        ("Accent", value_text(&v["branding"]["accent"])),
        ("Issuer", value_text(&v["oidc"]["issuer"])),
        ("Client id", value_text(&v["oidc"]["client_id"])),
        ("Redirect URIs", value_text(&v["oidc"]["redirect_uris"])),
    ];
    if !v["oidc"]["automatic_redirect_uris"].is_null() {
        fields.push(("Automatic URIs", value_text(&v["oidc"]["automatic_redirect_uris"])));
    }
    if !v["users"].is_null() {
        fields.push(("Users", users_text(&v["users"])));
    }
    fields
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document() -> Value {
        json!({
            "workspace_id": "w", "enabled": false, "slug": "acme", "issuer": null, "login_url": null,
            "custom_domain": {"hostname": "login.acme.test", "status": "active"},
            "signup": "invite_only",
            "methods": {"google": true, "email_code": true, "password": false},
            "google": {"client_id": "cid", "has_client_secret": true, "redirect_uri": "https://x/cb"},
            "sender": {"source": "workspace", "from": "Acme <a@acme.test>", "smtp_host": "smtp.acme.test",
                       "smtp_port": 587, "smtp_username": "a", "has_smtp_password": true},
            "users": {"total": 3, "new_7d": 1, "active_7d": 2, "banned": 0}
        })
    }

    #[test]
    fn put_body_keeps_everything_and_carries_no_secret_or_read_only_field() {
        let body = put_body(&document());
        assert_eq!(
            body,
            json!({"enabled": false, "slug": "acme", "custom_domain": "login.acme.test", "signup": "invite_only",
                   "methods": {"google": true, "email_code": true, "password": false},
                   "google": {"client_id": "cid"},
                   "sender": {"from": "Acme <a@acme.test>", "smtp_host": "smtp.acme.test", "smtp_port": 587,
                              "smtp_username": "a"}})
        );
        let mut instance = document();
        instance["sender"] = json!({"source": "instance", "from": null, "smtp_host": null, "smtp_port": null,
                                    "smtp_username": null, "has_smtp_password": false});
        instance["custom_domain"] = Value::Null;
        instance["google"]["client_id"] = Value::Null;
        let body = put_body(&instance);
        assert!(body["sender"].is_null() && body["custom_domain"].is_null() && body.get("google").is_none());
    }

    #[test]
    fn configure_changes_only_what_is_given() {
        let mut body = put_body(&document());
        let args = AuthConfigureArgs {
            disable_method: vec![SignInMethod::Google],
            enable_method: vec![SignInMethod::Password],
            smtp_port: Some(465),
            ..AuthConfigureArgs::default()
        };
        apply_configure(&mut body, &args).unwrap();
        assert_eq!(body["methods"], json!({"google": false, "email_code": true, "password": true}));
        assert_eq!(body["sender"]["smtp_port"], 465);
        assert_eq!(body["sender"]["smtp_host"], "smtp.acme.test");
        assert_eq!(body["signup"], "invite_only");

        let mut none = put_body(&json!({"enabled": true, "sender": {"source": "instance"}}));
        let args = AuthConfigureArgs { smtp_host: Some("h".into()), ..AuthConfigureArgs::default() };
        assert!(apply_configure(&mut none, &args).is_err(), "a new sender needs from and port");
    }

    #[test]
    fn project_patch_computes_the_lists() {
        let current = json!({"disabled_methods": ["password"],
                             "oidc": {"redirect_uris": ["https://a/cb", "https://b/cb"]}});
        let args = ProjectAuthArgs {
            enable_method: vec![SignInMethod::Password],
            disable_method: vec![SignInMethod::Google],
            add_redirect_uri: vec!["https://c/cb".into()],
            remove_redirect_uri: vec!["https://a/cb".into()],
            accent: Some("#112233".into()),
            ..ProjectAuthArgs::default()
        };
        assert_eq!(
            project_patch(&current, &args),
            json!({"disabled_methods": ["google"], "branding": {"accent": "#112233"},
                   "redirect_uris": ["https://b/cb", "https://c/cb"]})
        );
    }
}
