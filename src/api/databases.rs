//! Database endpoints (iteration 3, `contract/database.md`). Only what a token
//! may call; deleting a database, its settings and the Workspace DB's creation
//! and access grants are human-only and not here.

use std::time::Duration;

use serde_json::{Value, json};

use super::models::{
    BackupList, Database, DatabaseSchema, DbSession, DbSessionCreated, Extension, Items, QueryResult,
    WorkspaceDatabaseAccess,
};
use super::url::id_segment;
use super::{Change, Client, Json, Method, RequestOptions, Response};
use crate::error::{Error, Result};

/// The console's limits (`QueryRequest`).
pub const MAX_SQL_CHARS: usize = 102_400;
pub const MAX_ROWS: u32 = 5000;
pub const MIN_TIMEOUT_MS: u32 = 100;
pub const MAX_TIMEOUT_MS: u32 = 60_000;
const DEFAULT_TIMEOUT_MS: u32 = 10_000;
/// Added to the statement timeout for the HTTP request (waking a database,
/// routing, sending up to 4 MiB of results).
const QUERY_HTTP_MARGIN: Duration = Duration::from_secs(25);

/// `POST /v1/databases/{id}/query`.
#[derive(Clone, Copy, Debug)]
pub struct QueryRequest<'a> {
    pub sql: &'a str,
    pub read_only: bool,
    pub max_rows: Option<u32>,
    pub timeout_ms: Option<u32>,
}

impl QueryRequest<'_> {
    fn body(&self) -> Value {
        let mut body = json!({ "sql": self.sql, "read_only": self.read_only });
        if let Some(max_rows) = self.max_rows {
            body["max_rows"] = json!(max_rows);
        }
        if let Some(timeout_ms) = self.timeout_ms {
            body["timeout_ms"] = json!(timeout_ms);
        }
        body
    }

    /// Checked before sending, so a bad request costs no approval.
    pub fn validate(&self) -> Result<()> {
        if self.sql.trim().is_empty() {
            return Err(Error::usage("the SQL statement is empty"));
        }
        if self.sql.chars().count() > MAX_SQL_CHARS {
            return Err(Error::invalid(format!("the SQL statement is longer than {MAX_SQL_CHARS} characters")));
        }
        if self.max_rows.is_some_and(|n| n == 0 || n > MAX_ROWS) {
            return Err(Error::invalid(format!("max rows must be between 1 and {MAX_ROWS}")));
        }
        if self.timeout_ms.is_some_and(|t| !(MIN_TIMEOUT_MS..=MAX_TIMEOUT_MS).contains(&t)) {
            return Err(Error::invalid(format!(
                "the statement timeout must be between {MIN_TIMEOUT_MS} ms and {} s",
                MAX_TIMEOUT_MS / 1000
            )));
        }
        Ok(())
    }
}

/// A query result together with the response body exactly as received.
#[derive(Debug)]
pub struct QueryOutput {
    pub result: Json<QueryResult>,
    pub bytes: Vec<u8>,
}

/// What `restore` rebuilds the database from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RestoreTarget {
    /// RFC 3339, UTC.
    Time(String),
    Backup(String),
}

/// Extension names are an enum in the contract; this keeps any name URL-safe
/// and leaves the allow-list to the server.
pub fn is_valid_extension_name(name: &str) -> bool {
    let b = name.as_bytes();
    !b.is_empty()
        && b.len() <= 63
        && b[0].is_ascii_lowercase()
        && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_')
}

fn db_path(database_id: &str, rest: &str) -> Result<String> {
    Ok(format!("/v1/databases/{}{rest}", id_segment("database", database_id)?))
}

pub(super) fn parse<T: serde::de::DeserializeOwned>(response: Response) -> Result<Json<T>> {
    Json::parse(response.body.ok_or_else(|| Error::invalid_response("empty response body"))?)
}

impl Client {
    /// A change that may be held: `202` with an approval, otherwise the response.
    pub(super) fn change_with(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        options: &RequestOptions<'_>,
    ) -> Result<Change<Response>> {
        let response = self.send_with(method, path, body, options)?;
        if response.status == 202 {
            let raw = response.body.ok_or_else(|| Error::invalid_response("202 without an approval"))?;
            return Ok(Change::Held(Box::new(Json::parse(raw)?)));
        }
        Ok(Change::Applied(response))
    }

    pub(super) fn change_json<T: serde::de::DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        options: &RequestOptions<'_>,
    ) -> Result<Change<Json<T>>> {
        Ok(match self.change_with(method, path, body, options)? {
            Change::Applied(response) => Change::Applied(parse(response)?),
            Change::Held(approval) => Change::Held(approval),
        })
    }

    pub(super) fn change_empty(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        reason: Option<&str>,
    ) -> Result<Change<()>> {
        let options = RequestOptions { reason, ..RequestOptions::default() };
        Ok(match self.change_with(method, path, body, &options)? {
            Change::Applied(_) => Change::Applied(()),
            Change::Held(approval) => Change::Held(approval),
        })
    }

    pub fn project_databases(&self, project_id: &str) -> Result<Json<Items<Database>>> {
        self.get(&format!("/v1/projects/{}/databases", id_segment("project", project_id)?))
    }

    /// The database of an environment, if it has one. The contract has no
    /// per-environment read, so this filters the project's list.
    pub fn environment_database(&self, project_id: &str, environment_id: &str) -> Result<Option<Json<Database>>> {
        let list = self.project_databases(project_id)?;
        let Some(index) = list.value.data.iter().position(|d| d.environment_id.as_deref() == Some(environment_id))
        else {
            return Ok(None);
        };
        let raw = list.raw.get("data").and_then(|data| data.get(index)).cloned().unwrap_or(Value::Null);
        Ok(list.value.data.into_iter().nth(index).map(|value| Json { value, raw }))
    }

    /// The Workspace DB (`404` when there is none).
    pub fn workspace_database(&self, workspace_id: &str) -> Result<Json<Database>> {
        self.get(&format!("/v1/workspaces/{}/database", id_segment("workspace", workspace_id)?))
    }

    pub fn workspace_database_access(&self, workspace_id: &str) -> Result<Json<Items<WorkspaceDatabaseAccess>>> {
        self.get(&format!("/v1/workspaces/{}/database/access", id_segment("workspace", workspace_id)?))
    }

    /// `201` created (provisioning), `202` held (token on production).
    pub fn create_database(&self, environment_id: &str, reason: Option<&str>) -> Result<Change<Json<Database>>> {
        let path = format!("/v1/environments/{}/database", id_segment("environment", environment_id)?);
        self.change_json(Method::Post, &path, None, &RequestOptions { reason, ..RequestOptions::default() })
    }

    pub fn backups(&self, database_id: &str) -> Result<Json<BackupList>> {
        self.get(&db_path(database_id, "/backups")?)
    }

    /// `204` requested, `202` held.
    pub fn request_backup(&self, database_id: &str, reason: Option<&str>) -> Result<Change<()>> {
        self.change_empty(Method::Post, &db_path(database_id, "/backups")?, None, reason)
    }

    /// `200` restoring, `202` held. `confirm_ref` must be the database's ref.
    pub fn restore(
        &self,
        database_id: &str,
        target: &RestoreTarget,
        confirm_ref: &str,
        reason: Option<&str>,
    ) -> Result<Change<Json<Database>>> {
        let target = match target {
            RestoreTarget::Time(time) => json!({ "time": time }),
            RestoreTarget::Backup(name) => json!({ "backup": name }),
        };
        let body = json!({ "target": target, "confirm_name": confirm_ref });
        let options = RequestOptions { reason, ..RequestOptions::default() };
        self.change_json(Method::Post, &db_path(database_id, "/restore")?, Some(&body), &options)
    }

    /// `204` rotated, `202` held. `role` is `app` or `migration`.
    pub fn rotate_credentials(&self, database_id: &str, role: &str, reason: Option<&str>) -> Result<Change<()>> {
        let body = json!({ "role": role });
        self.change_empty(Method::Post, &db_path(database_id, "/credentials/rotate")?, Some(&body), reason)
    }

    pub fn extensions(&self, database_id: &str) -> Result<Json<Items<Extension>>> {
        self.get(&db_path(database_id, "/extensions")?)
    }

    fn extension_path(database_id: &str, name: &str) -> Result<String> {
        if !is_valid_extension_name(name) {
            return Err(Error::invalid(format!("invalid extension name {name:?}")));
        }
        db_path(database_id, &format!("/extensions/{name}"))
    }

    /// `200` installing or installed, `202` held.
    pub fn add_extension(
        &self,
        database_id: &str,
        name: &str,
        reason: Option<&str>,
    ) -> Result<Change<Json<Extension>>> {
        let path = Self::extension_path(database_id, name)?;
        self.change_json(Method::Put, &path, None, &RequestOptions { reason, ..RequestOptions::default() })
    }

    /// `204` dropping, `202` held.
    pub fn remove_extension(&self, database_id: &str, name: &str, reason: Option<&str>) -> Result<Change<()>> {
        self.change_empty(Method::Delete, &Self::extension_path(database_id, name)?, None, reason)
    }

    pub fn schema(&self, database_id: &str) -> Result<Json<DatabaseSchema>> {
        self.get(&db_path(database_id, "/schema")?)
    }

    /// One statement. `200` result, `202` held (a write on production by a
    /// token); repeat with `approval_id` once a human approved it.
    pub fn query(
        &self,
        database_id: &str,
        request: &QueryRequest<'_>,
        reason: Option<&str>,
        approval_id: Option<&str>,
    ) -> Result<Change<QueryOutput>> {
        request.validate()?;
        let statement = Duration::from_millis(u64::from(request.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS)));
        let options = RequestOptions {
            reason,
            approval_id,
            timeout: Some(statement + QUERY_HTTP_MARGIN),
            ..RequestOptions::default()
        };
        Ok(match self.change_with(Method::Post, &db_path(database_id, "/query")?, Some(&request.body()), &options)? {
            Change::Applied(Response { body, bytes, .. }) => {
                let raw = body.ok_or_else(|| Error::invalid_response("empty response body"))?;
                Change::Applied(QueryOutput { result: Json::parse(raw)?, bytes })
            }
            Change::Held(approval) => Change::Held(approval),
        })
    }

    pub fn db_sessions(&self, database_id: &str) -> Result<Json<Items<DbSession>>> {
        self.get(&db_path(database_id, "/sessions")?)
    }

    /// A temporary login: `201` with its password (shown once), `202` held.
    pub fn create_db_session(
        &self,
        database_id: &str,
        role: &str,
        ttl_s: Option<u64>,
        reason: Option<&str>,
        approval_id: Option<&str>,
    ) -> Result<Change<Json<DbSessionCreated>>> {
        let mut body = json!({ "role": role });
        if let Some(ttl) = ttl_s {
            body["ttl_s"] = json!(ttl);
        }
        let options = RequestOptions { reason, approval_id, ..RequestOptions::default() };
        self.change_json(Method::Post, &db_path(database_id, "/sessions")?, Some(&body), &options)
    }

    /// Revokes a temporary login and ends its connections.
    pub fn revoke_db_session(&self, database_id: &str, session_id: &str, reason: Option<&str>) -> Result<()> {
        let path = db_path(database_id, &format!("/sessions/{}", id_segment("session", session_id)?))?;
        self.send(Method::Delete, &path, None, reason).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_request_limits() {
        let ok = QueryRequest { sql: "select 1", read_only: true, max_rows: Some(5000), timeout_ms: Some(100) };
        assert!(ok.validate().is_ok());
        assert_eq!(ok.body(), json!({"sql": "select 1", "read_only": true, "max_rows": 5000, "timeout_ms": 100}));
        let plain = QueryRequest { max_rows: None, timeout_ms: None, ..ok };
        assert_eq!(plain.body(), json!({"sql": "select 1", "read_only": true}));
        for bad in [
            QueryRequest { sql: "  ", ..ok },
            QueryRequest { max_rows: Some(0), ..ok },
            QueryRequest { max_rows: Some(5001), ..ok },
            QueryRequest { timeout_ms: Some(99), ..ok },
            QueryRequest { timeout_ms: Some(60_001), ..ok },
        ] {
            assert!(bad.validate().is_err(), "{bad:?}");
        }
        let long = "x".repeat(MAX_SQL_CHARS + 1);
        assert!(QueryRequest { sql: &long, ..ok }.validate().is_err());
    }

    #[test]
    fn extension_names_stay_in_their_path_segment() {
        for ok in ["vector", "pg_trgm", "pg_stat_statements"] {
            assert!(is_valid_extension_name(ok), "{ok}");
        }
        for bad in ["", "Vector", "../x", "a/b", "1x", "x y", &"a".repeat(64)] {
            assert!(!is_valid_extension_name(bad), "{bad}");
        }
        assert!(Client::extension_path("0193b5e0-7c1a-7d2e-9f00-0123456789ab", "../../x").is_err());
    }
}
