//! What `whoami` reports, shared by the CLI command and the MCP tool: the API,
//! where the token came from, the token as the API describes it
//! (`GET /v1/auth/token`: name, scopes, project pin, expiry, last use) and its
//! workspace. Never the token's secret.
//!
//! An API without the token endpoint (404) is still supported: the workspace
//! then comes from `GET /v1/workspaces` and `token` is `null`.

use serde_json::{Value, json};

use crate::api::Client;
use crate::api::models::{TokenInfo, Workspace};
use crate::config::link::Linked;
use crate::config::{Settings, TokenSource};
use crate::error::Result;

pub struct Identity {
    /// `None` when the API has no token endpoint.
    pub token: Option<TokenInfo>,
    /// The token's workspace (a token belongs to exactly one).
    pub workspace: Option<Workspace>,
    /// The document printed by `whoami --json` and returned by the MCP tool.
    pub json: Value,
}

pub fn identify(settings: &Settings, client: &Client, linked: Option<&Linked>) -> Result<Identity> {
    let (token, token_raw, workspace, workspace_raw) = match client.token_info()? {
        Some(info) => {
            let token_raw = info.raw.get("token").cloned().unwrap_or(Value::Null);
            let workspace_raw = info.raw.get("workspace").cloned().unwrap_or(Value::Null);
            let workspace = info.value.workspace.clone();
            (Some(info.value), token_raw, Some(workspace), workspace_raw)
        }
        None => {
            let list = client.workspaces()?;
            let workspace = match list.value.data.as_slice() {
                [only] => Some(only.clone()),
                _ => None,
            };
            let workspace_raw = match list.raw.get("data").and_then(Value::as_array).map(Vec::as_slice) {
                Some([only]) => only.clone(),
                _ => Value::Null,
            };
            (None, Value::Null, workspace, workspace_raw)
        }
    };
    let json = json!({
        "api_url": settings.api_url.as_str(),
        "token_source": source_name(&settings.token_source),
        "token_prefix": settings.token.display_prefix(),
        "token": token_raw,
        "workspace": workspace_raw,
        "link": linked.map(|l| json!({ "path": l.path, "link": l.link })),
    });
    Ok(Identity { token, workspace, json })
}

fn source_name(source: &TokenSource) -> &'static str {
    match source {
        TokenSource::Env => "env",
        TokenSource::File(_) => "credentials_file",
    }
}
