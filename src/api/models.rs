//! Typed views of the contract's schemas (`contract/openapi.yaml`).
//!
//! Only what the CLI and MCP server read. Unknown fields are ignored and
//! optional fields default, so newer servers stay compatible. `--json` output
//! never goes through these types: it prints the server's JSON as received.

use std::collections::BTreeMap;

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
    /// Written by the platform (e.g. `DATABASE_URL`); users cannot set or delete it.
    #[serde(default)]
    pub managed: bool,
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
    /// `production` or `preview` (iteration 3; on every approval).
    #[serde(default)]
    pub environment_kind: Option<String>,
    /// `variable.*` only (nullable since iteration 3).
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub replaces_existing: Option<bool>,
    #[serde(default)]
    pub database_id: Option<String>,
    #[serde(default)]
    pub database_ref: Option<String>,
    /// `database.*` only: what will happen (at most 300 characters).
    #[serde(default)]
    pub detail: Option<String>,
}

impl ApprovalResource {
    /// What the approval is about: the variable key or the database ref.
    pub fn subject(&self) -> String {
        match (&self.key, &self.database_ref, &self.database_id) {
            (Some(key), _, _) => key.clone(),
            (None, Some(r), _) | (None, None, Some(r)) => format!("database {r}"),
            (None, None, None) => String::new(),
        }
    }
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

impl Approval {
    /// Approvals whose result is meant for the requester (a login's password, a
    /// query result): approving runs nothing; the requester retries with
    /// `X-Approval-Id`.
    pub fn needs_retry(&self) -> bool {
        matches!(self.action.as_str(), "database.session" | "database.query")
    }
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

// ---------------------------------------------------------------- databases (iteration 3)

/// `{ "data": [...] }` lists of the database endpoints (not paginated).
#[derive(Clone, Debug, Deserialize)]
pub struct Items<T> {
    pub data: Vec<T>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct DatabaseConnection {
    pub host: String,
    pub port: u16,
    pub database: String,
    /// Router user name per role, e.g. `app` -> `app.k3x9p2m7q4r8tz`.
    pub users: BTreeMap<String, String>,
    /// Managed variables that hold the URLs.
    pub variables: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct DatabaseBackup {
    pub mode: String,
    pub retention_days: i64,
    pub earliest_restore_at: Option<String>,
    pub latest_restore_at: Option<String>,
    pub last_backup_at: Option<String>,
    pub healthy: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Database {
    pub id: String,
    #[serde(rename = "ref")]
    pub db_ref: String,
    /// `project` (one per environment) or `workspace` (the Workspace DB).
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub environment_id: Option<String>,
    #[serde(default)]
    pub tier: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub status_message: Option<String>,
    #[serde(default)]
    pub postgres_version: String,
    #[serde(default)]
    pub size_bytes: Option<u64>,
    #[serde(default)]
    pub quota_bytes: Option<u64>,
    #[serde(default)]
    pub connections: Option<i64>,
    #[serde(default)]
    pub last_active_at: Option<String>,
    #[serde(default)]
    pub sleep_after_s: Option<u64>,
    #[serde(default)]
    pub statement_timeout_ms: Option<u64>,
    #[serde(default)]
    pub extensions: Vec<String>,
    #[serde(default)]
    pub connection: DatabaseConnection,
    #[serde(default)]
    pub backup: DatabaseBackup,
    #[serde(default)]
    pub created_at: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Backup {
    pub name: String,
    #[serde(default)]
    pub started_at: String,
    #[serde(default)]
    pub finished_at: String,
    #[serde(default)]
    pub size_bytes: Option<u64>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct BackupList {
    pub data: Vec<Backup>,
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub earliest_restore_at: Option<String>,
    #[serde(default)]
    pub latest_restore_at: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Extension {
    pub name: String,
    #[serde(default)]
    pub installed: bool,
    #[serde(default)]
    pub version: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct SchemaColumn {
    pub name: String,
    #[serde(rename = "type", default)]
    pub column_type: String,
    #[serde(default)]
    pub nullable: bool,
    #[serde(default)]
    pub primary_key: bool,
    #[serde(default)]
    pub default: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct SchemaTable {
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub rows_estimate: Option<i64>,
    #[serde(default)]
    pub size_bytes: Option<u64>,
    #[serde(default)]
    pub columns: Vec<SchemaColumn>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Schema {
    pub name: String,
    #[serde(default)]
    pub locked: bool,
    #[serde(default)]
    pub tables: Vec<SchemaTable>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct DatabaseSchema {
    pub schemas: Vec<Schema>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct QueryColumn {
    pub name: String,
    #[serde(rename = "type", default)]
    pub column_type: String,
}

/// `POST /v1/databases/{id}/query`. Values are JSON strings, numbers that fit
/// an IEEE double, booleans or null.
#[derive(Clone, Debug, Deserialize)]
pub struct QueryResult {
    pub columns: Vec<QueryColumn>,
    pub rows: Vec<Vec<Value>>,
    #[serde(default)]
    pub row_count: i64,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub command_tag: String,
    #[serde(default)]
    pub duration_ms: i64,
}

/// A temporary login (never its password, except right after creation).
#[derive(Clone, Debug, Deserialize)]
pub struct DbSession {
    pub id: String,
    pub username: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub created_by: Option<Actor>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub expires_at: String,
}

/// `201` of `POST /v1/databases/{id}/sessions`: the password is shown once.
#[derive(Clone, Deserialize)]
pub struct DbSessionCreated {
    #[serde(flatten)]
    pub session: DbSession,
    pub password: String,
}

impl std::fmt::Debug for DbSessionCreated {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DbSessionCreated").field("session", &self.session).field("password", &"[redacted]").finish()
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct WorkspaceDatabaseGrant {
    #[serde(default)]
    pub schema: Option<String>,
    pub table: String,
    #[serde(default)]
    pub privileges: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct WorkspaceDatabaseAccess {
    #[serde(default)]
    pub project_name: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub grants: Vec<WorkspaceDatabaseGrant>,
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
        assert_eq!(approval.resource.key.as_deref(), Some("API_KEY"));
        assert_eq!(approval.resource.subject(), "API_KEY");
        assert!(!approval.needs_retry());
        assert_eq!(approval.requested_by.map(|a| a.label()).as_deref(), Some("token:agent"));
        assert!(approval.decided_by.is_none());
    }

    #[test]
    fn database_approval_has_no_key() {
        let raw = json!({
            "id": "a", "workspace_id": "w", "status": "pending", "action": "database.query",
            "resource": {"project_id": "p", "project_name": "shop", "environment_id": "e",
                         "environment_name": "production", "key": null, "database_id": "d",
                         "database_ref": "k3x9p2m7q4r8tz", "detail": "DELETE FROM carts"},
            "requested_by": {"type": "token", "id": null, "name": "agent"},
            "requested_at": "2026-12-11T09:00:00Z", "expires_at": "2026-12-18T09:00:00Z"
        });
        let approval: Approval = serde_json::from_value(raw).unwrap_or_else(|e| panic!("{e}"));
        assert!(approval.resource.key.is_none());
        assert_eq!(approval.resource.subject(), "database k3x9p2m7q4r8tz");
        assert_eq!(approval.resource.detail.as_deref(), Some("DELETE FROM carts"));
        assert!(approval.needs_retry());
    }

    #[test]
    fn database_parses_contract_example() {
        let raw = json!({
            "id": "d", "ref": "k3x9p2m7q4r8tz", "kind": "project", "workspace_id": "w", "project_id": "p",
            "environment_id": "e", "tier": "free", "status": "ready", "status_message": null,
            "postgres_version": "18", "size_bytes": null, "quota_bytes": 1073741824, "connections": null,
            "last_active_at": null, "sleep_after_s": 600, "statement_timeout_ms": 30000, "extensions": [],
            "connection": {"host": "db.oxarium.internal", "port": 5432, "database": "main",
                           "users": {"app": "app.k3x9p2m7q4r8tz"}, "variables": ["DATABASE_URL"]},
            "backup": {"mode": "daily", "retention_days": 7, "earliest_restore_at": null,
                       "latest_restore_at": null, "last_backup_at": null, "healthy": true},
            "created_at": "2026-12-11T09:00:00Z"
        });
        let db: Database = serde_json::from_value(raw).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(db.db_ref, "k3x9p2m7q4r8tz");
        assert_eq!(db.connection.users["app"], "app.k3x9p2m7q4r8tz");
        assert_eq!(db.quota_bytes, Some(1_073_741_824));
    }

    #[test]
    fn session_password_is_redacted_in_debug() {
        let created: DbSessionCreated = serde_json::from_value(json!({
            "id": "s", "username": "s_7hq2m4xk.k3x9p2m7q4r8tz", "role": "readonly",
            "created_by": {"type": "token", "name": "agent"}, "created_at": "x", "expires_at": "y",
            "password": "hunter2-password"
        }))
        .unwrap_or_else(|e| panic!("{e}"));
        assert!(!format!("{created:?}").contains("hunter2"));
        assert_eq!(created.session.username, "s_7hq2m4xk.k3x9p2m7q4r8tz");
    }

    #[test]
    fn page_without_cursor_field() {
        let page: Page<Project> = serde_json::from_value(json!({"data": []})).unwrap_or_else(|e| panic!("{e}"));
        assert!(page.next_cursor.is_none());
    }
}
