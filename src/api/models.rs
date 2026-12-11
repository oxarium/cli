//! Typed views of the contract's schemas (`contract/openapi.yaml`).
//!
//! Only what the CLI and MCP server read. Unknown fields are ignored and
//! optional fields default, so newer servers stay compatible. `--json` output
//! never goes through these types: it prints the server's JSON as received.

use serde::Deserialize;
use serde_json::Value;

#[derive(Clone, Debug, Deserialize)]
pub struct List<T> {
    pub data: Vec<T>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Page<T> {
    pub data: Vec<T>,
    #[serde(default)]
    pub next_cursor: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Actor {
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub name: String,
}

impl Actor {
    /// `token:ci-agent`, `account:Ana`, `system`.
    pub fn label(&self) -> String {
        if self.name.is_empty() { self.kind.clone() } else { format!("{}:{}", self.kind, self.name) }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct Workspace {
    pub id: String,
    pub name: String,
    pub slug: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub created_at: String,
}

/// An API token as the API describes it (never the secret itself).
#[derive(Clone, Debug, Deserialize)]
pub struct ApiToken {
    pub name: String,
    #[serde(default)]
    pub prefix: String,
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub expires_at: Option<String>,
    #[serde(default)]
    pub last_used_at: Option<String>,
}

/// `GET /v1/auth/token`: the calling token and its workspace.
#[derive(Clone, Debug, Deserialize)]
pub struct TokenInfo {
    pub token: ApiToken,
    pub workspace: Workspace,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Member {
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub joined_at: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Project {
    pub id: String,
    pub workspace_id: String,
    pub name: String,
    pub slug: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Environment {
    pub id: String,
    pub name: String,
    pub kind: String,
    #[serde(default)]
    pub variables_count: i64,
    #[serde(default)]
    pub created_at: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Variable {
    pub key: String,
    #[serde(default)]
    pub updated_at: String,
    pub updated_by: Option<Actor>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ApprovalResource {
    #[serde(default)]
    pub project_name: String,
    #[serde(default)]
    pub environment_name: String,
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub replaces_existing: Option<bool>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Approval {
    pub id: String,
    pub status: String,
    pub action: String,
    pub resource: ApprovalResource,
    pub requested_by: Option<Actor>,
    #[serde(default)]
    pub requested_at: String,
    #[serde(default)]
    pub expires_at: String,
    #[serde(default)]
    pub decided_by: Option<Actor>,
    #[serde(default)]
    pub decided_at: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    /// `X-Change-Reason` of the request (iteration 2).
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct AuditResource {
    #[serde(rename = "type", default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct AuditEvent {
    #[serde(default)]
    pub occurred_at: String,
    pub actor: Option<Actor>,
    pub action: String,
    #[serde(default)]
    pub resource: Option<AuditResource>,
    #[serde(default)]
    pub metadata: Value,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn approval_parses_contract_example() {
        let raw = json!({
            "id": "0193b5e0-7c1a-7d2e-9f00-0123456789ab",
            "workspace_id": "0193b5e0-7c1a-7d2e-9f00-0123456789ac",
            "status": "pending", "action": "variable.set",
            "resource": {"project_id": "p", "project_name": "shop", "environment_id": "e",
                         "environment_name": "production", "key": "API_KEY", "replaces_existing": false},
            "requested_by": {"type": "token", "id": null, "name": "agent"},
            "requested_at": "2026-12-11T09:00:00Z", "expires_at": "2026-12-18T09:00:00Z",
            "decided_by": null, "decided_at": null, "note": null, "unknown_future_field": true
        });
        let approval: Approval = serde_json::from_value(raw).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(approval.resource.key, "API_KEY");
        assert_eq!(approval.requested_by.map(|a| a.label()).as_deref(), Some("token:agent"));
        assert!(approval.decided_by.is_none());
    }

    #[test]
    fn page_without_cursor_field() {
        let page: Page<Project> = serde_json::from_value(json!({"data": []})).unwrap_or_else(|e| panic!("{e}"));
        assert!(page.next_cursor.is_none());
    }
}
