//! `login`, `logout`, `whoami`.

use serde_json::json;

use super::{Ctx, find_link};
use crate::api::url::ApiUrl;
use crate::api::{Client, Secret};
use crate::brand;
use crate::config;
use crate::config::credentials::{self, Credentials};
use crate::error::{Error, Exit, Result};
use crate::identity;
use crate::output::short_time;
use crate::prompt;
use crate::sanitize::display;

/// Longest token accepted from stdin (tokens are ~50 characters).
const MAX_TOKEN_BYTES: usize = 4096;
/// What `deploy` needs, and what most tokens are made for.
const DEPLOY_SCOPE: &str = "deployments:write";

pub fn login(ctx: &Ctx) -> Result<Exit> {
    let path = credentials::default_path()?;
    // An unreadable or insecure old file is about to be replaced: ignore it.
    let stored_url = credentials::load(&path).ok().flatten().map(|c| c.api_url);
    let url = ctx
        .global
        .api_url
        .clone()
        .or_else(|| brand::env_value("API_URL"))
        .or(stored_url)
        .or_else(|| brand::DEFAULT_API_URL.map(str::to_owned));
    let url = match url {
        Some(url) => url,
        None if prompt::interactive() => prompt::line("API URL: ")?,
        None => return Err(Error::usage(format!("no API URL: pass --api-url or set {}", brand::env_var("API_URL")))),
    };
    let api_url = ApiUrl::parse(&url)?;

    let token = if prompt::stdin_is_tty() {
        prompt::secret("API token (input hidden): ")?
    } else {
        prompt::read_stdin(MAX_TOKEN_BYTES)?
    };
    let token = token.trim().to_owned();
    if token.is_empty() {
        return Err(Error::usage("no token given: pipe it on stdin or paste it at the prompt"));
    }
    if !token.starts_with(brand::TOKEN_PREFIX) {
        ctx.out.warn(&format!("API tokens start with {}; check that you pasted the right value", brand::TOKEN_PREFIX));
    }

    // Verify before storing: a rejected token is never written to disk.
    let client = Client::new(api_url.clone(), Secret::new(token.clone()))?;
    let workspaces = client.workspaces()?;
    credentials::save(&path, &Credentials { api_url: api_url.to_string(), token })?;

    if ctx.out.is_json() {
        ctx.out.json_value(&workspaces.raw);
    } else {
        let names: Vec<String> =
            workspaces.value.data.iter().map(|w| format!("{} ({})", display(&w.name), display(&w.role))).collect();
        ctx.out.success(&format!("Logged in to {api_url}: workspace {}", names.join(", ")));
        ctx.out.note(&format!("Token stored in {}", path.display()));
        // Said here, not at the end of the first deploy. Best effort: the login itself is done.
        if let Ok(Some(info)) = client.token_info()
            && !info.value.token.scopes.iter().any(|s| s == DEPLOY_SCOPE)
        {
            ctx.out.warn(&format!(
                "this token cannot deploy: it lacks the scope {DEPLOY_SCOPE}. For `{} deploy`, make one with it in the \
                 console (Settings, API tokens)",
                brand::BIN_NAME
            ));
        }
    }
    if brand::env_value("TOKEN").is_some() {
        ctx.out.warn(&format!("{} is set and takes precedence over the stored token", brand::env_var("TOKEN")));
    }
    Ok(Exit::Ok)
}

pub fn logout(ctx: &Ctx) -> Result<Exit> {
    let path = credentials::default_path()?;
    let removed = credentials::remove(&path)?;
    if ctx.out.is_json() {
        ctx.out.json_value(&json!({ "logged_out": removed }));
    } else if removed {
        ctx.out.success(&format!("Deleted {}", path.display()));
        ctx.out.note("The token itself stays valid until it is revoked in the dashboard.");
    } else {
        ctx.out.line("Not logged in.");
    }
    if brand::env_value("TOKEN").is_some() {
        ctx.out.warn(&format!("{} is still set in the environment", brand::env_var("TOKEN")));
    }
    Ok(Exit::Ok)
}

pub fn whoami(ctx: &Ctx) -> Result<Exit> {
    let settings = config::resolve(ctx.global.api_url.as_deref())?;
    let client = settings.client()?;
    let linked = find_link()?;
    let me = identity::identify(&settings, &client, linked.as_ref())?;
    if ctx.out.is_json() {
        ctx.out.json_value(&me.json);
        return Ok(Exit::Ok);
    }
    let mut fields = vec![("API", settings.api_url.to_string())];
    match &me.token {
        Some(info) => {
            let t = &info.token;
            fields.push(("Token", format!("{} ({}…), from {}", t.name, t.prefix, settings.token_source)));
            fields.push(("Scopes", if t.scopes.is_empty() { "none".to_owned() } else { t.scopes.join(", ") }));
            let project = match &t.project_id {
                // Best effort: the name makes the pin readable; the id is enough.
                Some(id) => match client.project(id) {
                    Ok(p) => format!("{} only (pinned, id {id})", p.value.name),
                    Err(_) => format!("{id} only (pinned)"),
                },
                None => "all projects in the workspace".to_owned(),
            };
            fields.push(("Projects", project));
            fields.push(("Expires", t.expires_at.as_deref().map_or_else(|| "never".to_owned(), short_time)));
            fields.push(("Last used", t.last_used_at.as_deref().map_or_else(|| "never".to_owned(), short_time)));
        }
        None => fields.push(("Token", format!("{} (from {})", settings.token.display_prefix(), settings.token_source))),
    }
    if let Some(w) = &me.workspace {
        fields.push(("Workspace", format!("{} ({}), role {}, id {}", w.name, w.slug, w.role, w.id)));
    }
    if let Some(l) = &linked {
        let project = l.link.project_name.clone().unwrap_or_else(|| l.link.project_id.clone());
        let env = l.link.environment.as_deref().map(|e| format!(", env {e}")).unwrap_or_default();
        fields.push(("Linked", format!("{project}{env} ({})", l.path.display())));
    }
    ctx.out.fields(&fields);
    if me.token.is_none() {
        ctx.out.note("This API does not report token details (name, scopes, expiry).");
    }
    Ok(Exit::Ok)
}
