//! MCP tool implementations: plain synchronous functions over the same API
//! client and resolver the CLI uses. `server.rs` exposes them over rmcp.
//!
//! Results are the API's JSON (lists as `{data, next_cursor}`); changes add a
//! `status`. Nothing here returns a variable value or the token.

use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::api::models::Approval;
use crate::api::{AuditFilter, Change, Client, Json, MAX_PAGE_SIZE, PageRequest, collect_pages};
use crate::config::Settings;
use crate::config::link::Linked;
use crate::context::{ProjectRef, Resolver};
use crate::error::{Error, Result};
use crate::identity;

/// What the tools work with: a client (or why there is none) and the link.
pub struct Backend {
    client: Result<(Settings, Client)>,
    linked: Option<Linked>,
}

impl Backend {
    pub fn new(client: Result<(Settings, Client)>, linked: Option<Linked>) -> Self {
        Self { client, linked }
    }

    fn client(&self) -> Result<&Client> {
        self.client.as_ref().map(|(_, c)| c).map_err(Clone::clone)
    }

    fn resolver(&self) -> Result<Resolver<'_>> {
        Ok(Resolver::new(self.client()?, self.linked.as_ref().map(|l| &l.link)))
    }

    fn project(&self, selector: Option<&str>) -> Result<ProjectRef> {
        self.resolver()?.project(selector, None)
    }
}

// ---------------------------------------------------------------- arguments

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct PageArgs {
    /// Maximum items to return (1-100, default 50).
    #[schemars(range(min = 1, max = 100))]
    pub limit: Option<u32>,
    /// `next_cursor` from a previous call.
    pub cursor: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ProjectCreateArgs {
    /// Project name (1-64 characters).
    pub name: String,
    /// Why this change is made; stored in the audit log.
    pub reason: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct ProjectArgs {
    /// Project id, slug or name. Default: the linked project.
    pub project: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct EnvCreateArgs {
    /// Preview name: lowercase letters, digits, dashes (max 40).
    pub name: String,
    /// Project id, slug or name. Default: the linked project.
    pub project: Option<String>,
    /// Why this change is made; stored in the audit log.
    pub reason: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct EnvDeleteArgs {
    /// Environment name or id.
    pub environment: String,
    /// Project id, slug or name. Default: the linked project.
    pub project: Option<String>,
    /// Why this change is made; stored in the audit log.
    pub reason: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct EnvvarListArgs {
    /// Environment name or id, e.g. "production".
    pub environment: String,
    /// Project id, slug or name. Default: the linked project.
    pub project: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct EnvvarSetArgs {
    /// Variable key: A-Z, 0-9, _; not starting with a digit.
    pub key: String,
    /// Value (max 32 KiB). Write-only: it is never returned.
    pub value: String,
    /// Environment name or id, e.g. "production".
    pub environment: String,
    /// Project id, slug or name. Default: the linked project.
    pub project: Option<String>,
    /// Why this change is made; stored in the audit log.
    pub reason: Option<String>,
}

impl std::fmt::Debug for EnvvarSetArgs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EnvvarSetArgs").field("key", &self.key).field("value", &"[redacted]").finish_non_exhaustive()
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct EnvvarDeleteArgs {
    /// Variable key.
    pub key: String,
    /// Environment name or id.
    pub environment: String,
    /// Project id, slug or name. Default: the linked project.
    pub project: Option<String>,
    /// Why this change is made; stored in the audit log.
    pub reason: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ApprovalStatus {
    Pending,
    Approved,
    Rejected,
    Expired,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct ApprovalsListArgs {
    /// Only approvals with this status.
    pub status: Option<ApprovalStatus>,
    #[serde(flatten)]
    pub page: PageArgs,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ActorType {
    Account,
    Token,
    System,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct AuditListArgs {
    /// Action prefix, e.g. "variable." or "project.created".
    pub action: Option<String>,
    /// Only events by this kind of actor.
    pub actor_type: Option<ActorType>,
    /// Only events of this project (id, slug or name). Not defaulted to the link.
    pub project: Option<String>,
    #[serde(flatten)]
    pub page: PageArgs,
}

fn page_request(page: &PageArgs) -> PageRequest {
    PageRequest { limit: page.limit.map(|l| l.clamp(1, MAX_PAGE_SIZE)), all: false, cursor: page.cursor.clone() }
}

/// The result of a change held for approval, worded for the agent to relay.
pub fn held(approval: &Json<Approval>) -> Value {
    let a = &approval.value;
    json!({
        "status": "held_for_approval",
        "applied": false,
        "approval_id": a.id,
        "message": format!(
            "NOT applied yet. Changes to production made with an API token wait for human approval. \
             Tell the user that approval {} ({} {} in {}/{}) must be approved by a workspace owner or admin \
             in the dashboard; it expires at {}.",
            a.id, a.action, a.resource.key, a.resource.project_name, a.resource.environment_name, a.expires_at
        ),
        "approval": approval.raw,
    })
}

// ---------------------------------------------------------------- tools

impl Backend {
    pub fn whoami(&self) -> Result<Value> {
        let (settings, client) = self.client.as_ref().map_err(Clone::clone)?;
        Ok(identity::identify(settings, client, self.linked.as_ref())?.json)
    }

    pub fn project_list(&self, args: &PageArgs) -> Result<Value> {
        let client = self.client()?;
        let ws = self.resolver()?.workspace(None)?;
        Ok(collect_pages(&page_request(args), |limit, cursor| client.projects_page(&ws.id, limit, cursor))?.raw)
    }

    pub fn project_create(&self, args: &ProjectCreateArgs) -> Result<Value> {
        let ws = self.resolver()?.workspace(None)?;
        let project = self.client()?.create_project(&ws.id, &args.name, args.reason.as_deref())?;
        Ok(json!({ "status": "created", "project": project.raw }))
    }

    pub fn env_list(&self, args: &ProjectArgs) -> Result<Value> {
        let project = self.project(args.project.as_deref())?;
        Ok(self.client()?.environments(&project.id)?.raw)
    }

    pub fn env_create_preview(&self, args: &EnvCreateArgs) -> Result<Value> {
        let project = self.project(args.project.as_deref())?;
        let env = self.client()?.create_environment(&project.id, &args.name, args.reason.as_deref())?;
        Ok(json!({ "status": "created", "environment": env.raw }))
    }

    pub fn env_delete(&self, args: &EnvDeleteArgs) -> Result<Value> {
        let project = self.project(args.project.as_deref())?;
        let env = self.resolver()?.environment(&project, Some(&args.environment))?;
        self.client()?.delete_environment(&env.id, args.reason.as_deref())?;
        Ok(json!({ "status": "deleted", "environment": { "id": env.id, "name": env.name } }))
    }

    pub fn envvar_list(&self, args: &EnvvarListArgs) -> Result<Value> {
        let project = self.project(args.project.as_deref())?;
        let env = self.resolver()?.environment(&project, Some(&args.environment))?;
        Ok(self.client()?.variables(&env.id)?.raw)
    }

    pub fn envvar_set(&self, args: &EnvvarSetArgs) -> Result<Value> {
        if !crate::api::url::is_valid_key(&args.key) {
            return Err(Error::invalid("invalid key: use A-Z, 0-9 and _, not starting with a digit (max 128)"));
        }
        let project = self.project(args.project.as_deref())?;
        let env = self.resolver()?.environment(&project, Some(&args.environment))?;
        Ok(match self.client()?.set_variable(&env.id, &args.key, &args.value, args.reason.as_deref())? {
            Change::Applied(var) => json!({ "status": "applied", "variable": var.raw }),
            Change::Held(approval) => held(&approval),
        })
    }

    pub fn envvar_delete(&self, args: &EnvvarDeleteArgs) -> Result<Value> {
        let project = self.project(args.project.as_deref())?;
        let env = self.resolver()?.environment(&project, Some(&args.environment))?;
        Ok(match self.client()?.delete_variable(&env.id, &args.key, args.reason.as_deref())? {
            Change::Applied(()) => json!({ "status": "deleted", "key": args.key, "environment": env.name }),
            Change::Held(approval) => held(&approval),
        })
    }

    pub fn approvals_list(&self, args: &ApprovalsListArgs) -> Result<Value> {
        let client = self.client()?;
        let ws = self.resolver()?.workspace(None)?;
        let status = args.status.map(|s| match s {
            ApprovalStatus::Pending => "pending",
            ApprovalStatus::Approved => "approved",
            ApprovalStatus::Rejected => "rejected",
            ApprovalStatus::Expired => "expired",
        });
        Ok(collect_pages(&page_request(&args.page), |limit, cursor| {
            client.approvals_page(&ws.id, status, limit, cursor)
        })?
        .raw)
    }

    pub fn audit_list(&self, args: &AuditListArgs) -> Result<Value> {
        let client = self.client()?;
        let resolver = self.resolver()?;
        let ws = resolver.workspace(None)?;
        let project_id = match args.project.as_deref() {
            Some(sel) => Some(resolver.project(Some(sel), Some(&ws.id))?.id),
            None => None,
        };
        let actor_type = args.actor_type.map(|a| match a {
            ActorType::Account => "account",
            ActorType::Token => "token",
            ActorType::System => "system",
        });
        let filter = AuditFilter { action: args.action.clone(), actor_type: actor_type.map(str::to_owned), project_id };
        Ok(collect_pages(&page_request(&args.page), |limit, cursor| client.audit_page(&ws.id, &filter, limit, cursor))?
            .raw)
    }
}

/// The tool error object: the problem (API or client) plus a hint.
pub fn error_value(err: &Error) -> Value {
    json!({ "error": crate::error::with_hint(err.to_problem_json(), err.hint()) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ClientCode;

    #[test]
    fn held_message_names_the_approval() {
        let raw = json!({
            "id": "0193b5e0-7c1a-7d2e-9f00-0123456789ab", "workspace_id": "w", "status": "pending",
            "action": "variable.set",
            "resource": {"project_id": "p", "project_name": "shop", "environment_id": "e",
                         "environment_name": "production", "key": "API_KEY"},
            "requested_by": {"type": "token", "name": "agent"},
            "requested_at": "2026-12-11T09:00:00Z", "expires_at": "2026-12-18T09:00:00Z"
        });
        let approval = Json { value: serde_json::from_value(raw.clone()).unwrap(), raw };
        let v = held(&approval);
        assert_eq!(v["status"], "held_for_approval");
        assert_eq!(v["applied"], false);
        assert_eq!(v["approval_id"], "0193b5e0-7c1a-7d2e-9f00-0123456789ab");
        let msg = v["message"].as_str().unwrap();
        assert!(msg.starts_with("NOT applied"));
        assert!(msg.contains("0193b5e0-7c1a-7d2e-9f00-0123456789ab") && msg.contains("API_KEY"));
    }

    #[test]
    fn set_args_debug_hides_value() {
        let args: EnvvarSetArgs =
            serde_json::from_value(json!({"key": "K", "value": "hunter2", "environment": "production"})).unwrap();
        assert!(!format!("{args:?}").contains("hunter2"));
    }

    #[test]
    fn tools_report_missing_login() {
        let backend = Backend::new(Err(Error::client(ClientCode::NotLoggedIn, "not logged in")), None);
        let err = backend.project_list(&PageArgs::default()).unwrap_err();
        assert_eq!(err.code(), "not_logged_in");
        let value = error_value(&err);
        assert_eq!(value["error"]["code"], "not_logged_in");
        assert!(value["error"]["hint"].as_str().is_some());
    }

    #[test]
    fn page_args_are_clamped() {
        let req = page_request(&PageArgs { limit: Some(5000), cursor: None });
        assert_eq!(req.limit, Some(MAX_PAGE_SIZE));
        assert!(!req.all);
    }
}
