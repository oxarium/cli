//! Imports from Biome, Supabase and Vercel (iteration 8, `contract/migration.md`):
//! start one into a preview, follow it, ask for the cutover, cancel it.
//!
//! The request carries the source secrets (the Supabase connection string,
//! the Vercel token). [`ImportRequest`] keeps them in [`Secret`]s, so a
//! `Debug` of it never shows them; they exist as plain text only in the
//! request body the client sends.

use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::models::{Approval, Page};
use super::url::{id_segment, query_string};
use super::{Change, Client, Json, Method, Secret};
use crate::error::{Error, Result};

/// `POST /v1/projects/{id}/imports`.
#[derive(Debug, Default)]
pub struct ImportRequest {
    /// MG-01: Biome's database; never together with `supabase`.
    pub biome: Option<BiomeSource>,
    pub supabase: Option<SupabaseSource>,
    pub vercel: Option<VercelSource>,
    /// Agent mode (MG-04): ask for the cutover approval when the verification passes.
    pub request_cutover: bool,
}

#[derive(Debug)]
pub struct SupabaseSource {
    pub database_url: Secret,
    /// PEM of the CA that signed the source's certificate (not a secret).
    pub ca_certificate: Option<String>,
}

#[derive(Debug)]
pub struct BiomeSource {
    pub database_url: Secret,
    pub ca_certificate: Option<String>,
    /// The Aplikasi's reference prefix (`gateway_clients.ref_prefix`).
    pub app: String,
    /// The workspace ledger that receives the balances (the API's default: `saldo`).
    pub ledger: Option<String>,
}

#[derive(Debug)]
pub struct VercelSource {
    pub token: Secret,
    pub project: String,
    pub team_id: Option<String>,
}

impl ImportRequest {
    /// The JSON body; the only place the secrets appear in plain text.
    fn body(&self) -> Value {
        let mut body = Map::new();
        if let Some(b) = &self.biome {
            let mut biome = json!({ "database_url": b.database_url.expose(), "app": b.app });
            if let Some(ca) = &b.ca_certificate {
                biome["ca_certificate"] = json!(ca);
            }
            if let Some(ledger) = &b.ledger {
                biome["ledger"] = json!(ledger);
            }
            body.insert("biome".to_owned(), biome);
        }
        if let Some(s) = &self.supabase {
            let mut supabase = json!({ "database_url": s.database_url.expose() });
            if let Some(ca) = &s.ca_certificate {
                supabase["ca_certificate"] = json!(ca);
            }
            body.insert("supabase".to_owned(), supabase);
        }
        if let Some(v) = &self.vercel {
            let mut vercel = json!({ "token": v.token.expose(), "project": v.project });
            if let Some(team) = &v.team_id {
                vercel["team_id"] = json!(team);
            }
            body.insert("vercel".to_owned(), vercel);
        }
        body.insert("request_cutover".to_owned(), json!(self.request_cutover));
        Value::Object(body)
    }
}

/// What the CLI reads of an `Import`; the report stays JSON (`raw`).
#[derive(Clone, Debug, Deserialize)]
pub struct Import {
    pub id: String,
    #[serde(default)]
    pub preview_environment_id: Option<String>,
    #[serde(default)]
    pub sources: Vec<String>,
    pub state: String,
    #[serde(default)]
    pub request_cutover: bool,
    #[serde(default)]
    pub approval_id: Option<String>,
    #[serde(default)]
    pub error: Option<ImportError>,
    #[serde(default)]
    pub report: Value,
    #[serde(default)]
    pub expires_at: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ImportError {
    pub code: String,
    #[serde(default)]
    pub message: String,
}

impl Import {
    /// The import waits for nothing but a person (or has ended): following it stops here.
    pub fn is_settled(&self) -> bool {
        matches!(self.state.as_str(), "ready" | "awaiting_approval" | "completed" | "failed" | "canceled" | "expired")
    }

    /// `completed`, `failed`, `canceled`, `expired`.
    pub fn has_ended(&self) -> bool {
        matches!(self.state.as_str(), "completed" | "failed" | "canceled" | "expired")
    }

    /// Whether the verification in the report passed (`None`: not verified yet).
    pub fn verification_passed(&self) -> Option<bool> {
        self.report.get("verification").and_then(|v| v.get("passed")).and_then(Value::as_bool)
    }

    /// Until when the server keeps the connection to the source after the cutover, for the users' sessions. `None`:
    /// it keeps none.
    pub fn source_kept_until(&self) -> Option<&str> {
        self.report.pointer("/cutover/sessions/looks/source_kept_until").and_then(Value::as_str)
    }
}

fn import_path(import_id: &str, suffix: &str) -> Result<String> {
    Ok(format!("/v1/imports/{}{suffix}", id_segment("import", import_id)?))
}

impl Client {
    /// Starts an import. Never retried (a write): a second call would answer
    /// `409 import_in_progress` anyway.
    pub fn create_import(
        &self,
        project_id: &str,
        request: &ImportRequest,
        reason: Option<&str>,
    ) -> Result<Json<Import>> {
        let path = format!("/v1/projects/{}/imports", id_segment("project", project_id)?);
        self.write(Method::Post, &path, &request.body(), reason)
    }

    pub fn import(&self, import_id: &str) -> Result<Json<Import>> {
        self.get(&import_path(import_id, "")?)
    }

    pub fn imports_page(
        &self,
        project_id: &str,
        limit: Option<u32>,
        cursor: Option<&str>,
    ) -> Result<Json<Page<Import>>> {
        let limit = limit.map(|l| l.to_string());
        let query = query_string(&[("limit", limit.as_deref()), ("cursor", cursor)]);
        self.get(&format!("/v1/projects/{}/imports{query}", id_segment("project", project_id)?))
    }

    /// The project's newest import.
    pub fn latest_import(&self, project_id: &str) -> Result<Json<Import>> {
        let page = self.imports_page(project_id, Some(1), None)?;
        let raw = page.raw.get("data").and_then(Value::as_array).and_then(|d| d.first()).cloned();
        match (page.value.data.into_iter().next(), raw) {
            (Some(value), Some(raw)) => Ok(Json { value, raw }),
            _ => Err(Error::not_found("the project has no imports")),
        }
    }

    /// `POST /v1/imports/{id}/cutover`: always held for approval (`202`). Without `sessions` the source's users sign
    /// in again.
    pub fn request_cutover(&self, import_id: &str, sessions: bool, reason: Option<&str>) -> Result<Json<Approval>> {
        let body = (!sessions).then(|| json!({ "sessions": false }));
        match self.change::<Value>(Method::Post, &import_path(import_id, "/cutover")?, body.as_ref(), reason)? {
            Change::Held(approval) => Ok(*approval),
            Change::Applied(_) => {
                Err(Error::invalid_response("the API answered the cutover without an approval (expected 202)"))
            }
        }
    }

    pub fn cancel_import(&self, import_id: &str, reason: Option<&str>) -> Result<Json<Import>> {
        self.write(Method::Post, &import_path(import_id, "/cancel")?, &json!({}), reason)
    }

    /// Ends the looks at the source after a cutover, and erases the connection to it.
    pub fn erase_source(&self, import_id: &str, reason: Option<&str>) -> Result<()> {
        self.send(Method::Delete, &import_path(import_id, "/source")?, None, reason).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_never_shows_the_secrets() {
        let request = ImportRequest {
            biome: None,
            supabase: Some(SupabaseSource {
                database_url: Secret::new("postgresql://u:pw-SECRET@db.example.co/postgres".into()),
                ca_certificate: None,
            }),
            vercel: Some(VercelSource {
                token: Secret::new("vercel-SECRET-token".into()),
                project: "my-app".into(),
                team_id: Some("team_1".into()),
            }),
            request_cutover: true,
        };
        let debug = format!("{request:?}");
        assert!(!debug.contains("SECRET"), "{debug}");
        let body = request.body();
        assert_eq!(body["supabase"]["database_url"], "postgresql://u:pw-SECRET@db.example.co/postgres");
        assert_eq!(body["vercel"], json!({"token": "vercel-SECRET-token", "project": "my-app", "team_id": "team_1"}));
        assert_eq!(body["request_cutover"], true);
        assert!(body["supabase"].get("ca_certificate").is_none());
    }

    #[test]
    fn settled_states() {
        let import = |state: &str| -> Import {
            serde_json::from_value(json!({"id": "i", "project_id": "p", "state": state})).unwrap()
        };
        for state in ["ready", "awaiting_approval", "completed", "failed", "canceled", "expired"] {
            assert!(import(state).is_settled(), "{state}");
        }
        for state in ["queued", "importing", "verifying", "cutover_queued", "cutting_over"] {
            assert!(!import(state).is_settled(), "{state}");
        }
        assert!(import("expired").has_ended() && !import("ready").has_ended());
    }
}
