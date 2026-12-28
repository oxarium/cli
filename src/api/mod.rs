//! Client for the control plane API (`contract/openapi.yaml`, iterations 1–4).
//!
//! One method per endpoint a token may call. Each returns the typed value and
//! the raw JSON (`--json` prints the latter unchanged). Changes that the API
//! may hold for approval return [`Change`].

pub mod addons;
pub mod app_backups;
pub mod apps;
pub mod billing;
mod client;
pub mod compute;
mod data_api;
pub mod databases;
pub mod exec;
pub mod imports;
pub mod models;
pub mod sandboxes;
pub mod url;

use serde::de::DeserializeOwned;
use serde_json::{Value, json};

pub use client::{Client, Method, RequestOptions, Response, Secret};
use models::{Alert, Approval, AuditEvent, Environment, List, Member, Page, Project, TokenInfo, Variable, Workspace};
use url::{id_segment, query_string};

use crate::error::{Error, Result};

/// A typed value together with the JSON it was parsed from.
#[derive(Clone, Debug)]
pub struct Json<T> {
    pub value: T,
    pub raw: Value,
}

impl<T: DeserializeOwned> Json<T> {
    fn parse(raw: Value) -> Result<Self> {
        let value = serde_json::from_value(raw.clone())
            .map_err(|e| Error::invalid_response(format!("unexpected response shape: {e}")))?;
        Ok(Self { value, raw })
    }
}

/// Result of a change that the API may hold for approval (`202`).
#[derive(Clone, Debug)]
pub enum Change<T> {
    Applied(T),
    Held(Box<Json<Approval>>),
}

/// Filters of `GET /v1/workspaces/{id}/audit`.
#[derive(Clone, Debug, Default)]
pub struct AuditFilter {
    pub action: Option<String>,
    pub actor_type: Option<String>,
    pub project_id: Option<String>,
}

/// Maximum `limit` the API accepts per page.
pub const MAX_PAGE_SIZE: u32 = 100;

impl Client {
    fn get<T: DeserializeOwned>(&self, path: &str) -> Result<Json<T>> {
        let response = self.send(Method::Get, path, None, None)?;
        Json::parse(response.body.ok_or_else(|| Error::invalid_response("empty response body"))?)
    }

    fn write<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: &Value,
        reason: Option<&str>,
    ) -> Result<Json<T>> {
        let response = self.send(method, path, Some(body), reason)?;
        Json::parse(response.body.ok_or_else(|| Error::invalid_response("empty response body"))?)
    }

    fn change<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        reason: Option<&str>,
    ) -> Result<Change<Option<Json<T>>>> {
        let Response { status, body, .. } = self.send(method, path, body, reason)?;
        match (status, body) {
            (202, Some(raw)) => Ok(Change::Held(Box::new(Json::parse(raw)?))),
            (202, None) => Err(Error::invalid_response("202 without an approval")),
            (_, Some(raw)) => Ok(Change::Applied(Some(Json::parse(raw)?))),
            (_, None) => Ok(Change::Applied(None)),
        }
    }

    // ------------------------------------------------------------ workspaces

    /// The calling token and its workspace. `None` when the API predates this
    /// endpoint (404); callers then fall back to [`Self::workspaces`].
    pub fn token_info(&self) -> Result<Option<Json<TokenInfo>>> {
        match self.get("/v1/auth/token") {
            Ok(info) => Ok(Some(info)),
            Err(Error::Api(api)) if api.status == 404 => Ok(None),
            Err(err) => Err(err),
        }
    }

    pub fn workspaces(&self) -> Result<Json<List<Workspace>>> {
        self.get("/v1/workspaces")
    }

    pub fn workspace(&self, workspace_id: &str) -> Result<Json<Workspace>> {
        self.get(&format!("/v1/workspaces/{}", id_segment("workspace", workspace_id)?))
    }

    pub fn members(&self, workspace_id: &str) -> Result<Json<List<Member>>> {
        self.get(&format!("/v1/workspaces/{}/members", id_segment("workspace", workspace_id)?))
    }

    // ------------------------------------------------------------ projects

    pub fn projects_page(
        &self,
        workspace_id: &str,
        limit: Option<u32>,
        cursor: Option<&str>,
    ) -> Result<Json<Page<Project>>> {
        let limit = limit.map(|l| l.to_string());
        let query = query_string(&[("limit", limit.as_deref()), ("cursor", cursor)]);
        self.get(&format!("/v1/workspaces/{}/projects{query}", id_segment("workspace", workspace_id)?))
    }

    pub fn create_project(&self, workspace_id: &str, name: &str, reason: Option<&str>) -> Result<Json<Project>> {
        let path = format!("/v1/workspaces/{}/projects", id_segment("workspace", workspace_id)?);
        self.write(Method::Post, &path, &json!({ "name": name }), reason)
    }

    pub fn project(&self, project_id: &str) -> Result<Json<Project>> {
        self.get(&format!("/v1/projects/{}", id_segment("project", project_id)?))
    }

    /// `GET /v1/projects/{id}/agents.md`: the project's agent guide (markdown).
    pub fn agents_md(&self, project_id: &str, environment_id: Option<&str>) -> Result<String> {
        let query = query_string(&[("environment_id", environment_id)]);
        let path = format!("/v1/projects/{}/agents.md{query}", id_segment("project", project_id)?);
        let response =
            self.send_with(Method::Get, &path, None, &RequestOptions { text: true, ..RequestOptions::default() })?;
        String::from_utf8(response.bytes).map_err(|_| Error::usage("the API answered agents.md that is not UTF-8"))
    }

    pub fn rename_project(&self, project_id: &str, name: &str, reason: Option<&str>) -> Result<Json<Project>> {
        let path = format!("/v1/projects/{}", id_segment("project", project_id)?);
        self.write(Method::Patch, &path, &json!({ "name": name }), reason)
    }

    pub fn delete_project(&self, project_id: &str, confirm_name: &str, reason: Option<&str>) -> Result<()> {
        let path = format!("/v1/projects/{}", id_segment("project", project_id)?);
        self.send(Method::Delete, &path, Some(&json!({ "confirm_name": confirm_name })), reason).map(drop)
    }

    // ------------------------------------------------------------ environments

    pub fn environments(&self, project_id: &str) -> Result<Json<List<Environment>>> {
        self.get(&format!("/v1/projects/{}/environments", id_segment("project", project_id)?))
    }

    pub fn create_environment(&self, project_id: &str, name: &str, reason: Option<&str>) -> Result<Json<Environment>> {
        let path = format!("/v1/projects/{}/environments", id_segment("project", project_id)?);
        self.write(Method::Post, &path, &json!({ "name": name }), reason)
    }

    pub fn delete_environment(&self, environment_id: &str, reason: Option<&str>) -> Result<()> {
        let path = format!("/v1/environments/{}", id_segment("environment", environment_id)?);
        self.send(Method::Delete, &path, None, reason).map(drop)
    }

    // ------------------------------------------------------------ variables

    pub fn variables(&self, environment_id: &str) -> Result<Json<List<Variable>>> {
        self.get(&format!("/v1/environments/{}/variables", id_segment("environment", environment_id)?))
    }

    /// `200` applied, `202` held for approval (token on production).
    pub fn set_variable(
        &self,
        environment_id: &str,
        key: &str,
        value: &str,
        reason: Option<&str>,
    ) -> Result<Change<Json<Variable>>> {
        self.put_variable(environment_id, key, &json!({ "value": value }), reason)
    }

    /// Whether builds see it too. Its value stays.
    pub fn show_variable_to_builds(
        &self,
        environment_id: &str,
        key: &str,
        shown: bool,
        reason: Option<&str>,
    ) -> Result<Change<Json<Variable>>> {
        self.put_variable(environment_id, key, &json!({ "build": shown }), reason)
    }

    /// What `change` has of it: `value`, `build` or both.
    pub fn put_variable(
        &self,
        environment_id: &str,
        key: &str,
        change: &Value,
        reason: Option<&str>,
    ) -> Result<Change<Json<Variable>>> {
        let path = variable_path(environment_id, key)?;
        match self.change::<Variable>(Method::Put, &path, Some(change), reason)? {
            Change::Applied(Some(variable)) => Ok(Change::Applied(variable)),
            Change::Applied(None) => Err(Error::invalid_response("empty response body")),
            Change::Held(approval) => Ok(Change::Held(approval)),
        }
    }

    /// `204` deleted, `202` held for approval (token on production).
    pub fn delete_variable(&self, environment_id: &str, key: &str, reason: Option<&str>) -> Result<Change<()>> {
        let path = variable_path(environment_id, key)?;
        Ok(match self.change::<Value>(Method::Delete, &path, None, reason)? {
            Change::Applied(_) => Change::Applied(()),
            Change::Held(approval) => Change::Held(approval),
        })
    }

    // ------------------------------------------------------------ alerts, approvals and audit

    /// Those that are firing first, then the newest.
    pub fn alerts_page(
        &self,
        workspace_id: &str,
        status: Option<&str>,
        project_id: Option<&str>,
        limit: Option<u32>,
        cursor: Option<&str>,
    ) -> Result<Json<Page<Alert>>> {
        let limit = limit.map(|l| l.to_string());
        let query = query_string(&[
            ("status", status),
            ("project_id", project_id),
            ("limit", limit.as_deref()),
            ("cursor", cursor),
        ]);
        self.get(&format!("/v1/workspaces/{}/alerts{query}", id_segment("workspace", workspace_id)?))
    }

    pub fn approvals_page(
        &self,
        workspace_id: &str,
        status: Option<&str>,
        limit: Option<u32>,
        cursor: Option<&str>,
    ) -> Result<Json<Page<Approval>>> {
        let limit = limit.map(|l| l.to_string());
        let query = query_string(&[("status", status), ("limit", limit.as_deref()), ("cursor", cursor)]);
        self.get(&format!("/v1/workspaces/{}/approvals{query}", id_segment("workspace", workspace_id)?))
    }

    pub fn approval(&self, approval_id: &str) -> Result<Json<Approval>> {
        self.get(&format!("/v1/approvals/{}", id_segment("approval", approval_id)?))
    }

    pub fn audit_page(
        &self,
        workspace_id: &str,
        filter: &AuditFilter,
        limit: Option<u32>,
        cursor: Option<&str>,
    ) -> Result<Json<Page<AuditEvent>>> {
        let limit = limit.map(|l| l.to_string());
        let query = query_string(&[
            ("limit", limit.as_deref()),
            ("cursor", cursor),
            ("action", filter.action.as_deref()),
            ("actor_type", filter.actor_type.as_deref()),
            ("project_id", filter.project_id.as_deref()),
        ]);
        self.get(&format!("/v1/workspaces/{}/audit{query}", id_segment("workspace", workspace_id)?))
    }
}

fn variable_path(environment_id: &str, key: &str) -> Result<String> {
    if !url::is_valid_key(key) {
        return Err(Error::invalid(format!("invalid variable key {key:?}: {}", url::KEY_RULE)));
    }
    Ok(format!("/v1/environments/{}/variables/{key}", id_segment("environment", environment_id)?))
}

/// How many items of a paginated listing to fetch.
#[derive(Clone, Debug, Default)]
pub struct PageRequest {
    /// Total items wanted (pages are fetched until reached). `None`: one page.
    pub limit: Option<u32>,
    /// Fetch every page.
    pub all: bool,
    pub cursor: Option<String>,
}

/// Safety stop for `--all` against a misbehaving server.
const MAX_PAGES: usize = 10_000;

/// Fetches pages according to `request` and merges them into one page whose
/// `next_cursor` continues after the last item returned. A single page keeps
/// the server's JSON exactly.
pub fn collect_pages<T: DeserializeOwned>(
    request: &PageRequest,
    mut fetch: impl FnMut(Option<u32>, Option<&str>) -> Result<Json<Page<T>>>,
) -> Result<Json<Page<T>>> {
    if !request.all && request.limit.is_none_or(|l| l <= MAX_PAGE_SIZE) {
        return fetch(request.limit, request.cursor.as_deref());
    }
    let mut items: Vec<T> = Vec::new();
    let mut raw_items: Vec<Value> = Vec::new();
    let mut cursor = request.cursor.clone();
    for _ in 0..MAX_PAGES {
        let remaining = request.limit.map(|l| l.saturating_sub(u32::try_from(items.len()).unwrap_or(u32::MAX)));
        let size = remaining.map_or(MAX_PAGE_SIZE, |r| r.min(MAX_PAGE_SIZE));
        let page = fetch(Some(size), cursor.as_deref())?;
        let got = page.value.data.len();
        items.extend(page.value.data);
        if let Value::Object(mut map) = page.raw
            && let Some(Value::Array(data)) = map.remove("data")
        {
            raw_items.extend(data);
        }
        let next = page.value.next_cursor;
        if next.is_some() && next == cursor {
            return Err(Error::invalid_response("the API returned the same cursor twice"));
        }
        cursor = next;
        let reached = request.limit.is_some_and(|l| items.len() >= l as usize);
        if cursor.is_none() || got == 0 || reached {
            break;
        }
    }
    let raw = json!({ "data": raw_items, "next_cursor": cursor });
    Ok(Json { value: Page { data: items, next_cursor: cursor }, raw })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(range: std::ops::Range<u32>, next: Option<&str>) -> Json<Page<u32>> {
        let data: Vec<u32> = range.collect();
        let raw = json!({ "data": data, "next_cursor": next });
        Json { value: Page { data, next_cursor: next.map(str::to_owned) }, raw }
    }

    /// A fake API with 250 items, cursors are offsets.
    fn fake(
        calls: &mut Vec<(Option<u32>, Option<String>)>,
    ) -> impl FnMut(Option<u32>, Option<&str>) -> Result<Json<Page<u32>>> + '_ {
        move |limit, cursor| {
            calls.push((limit, cursor.map(str::to_owned)));
            let start: u32 = cursor.map_or(0, |c| c.parse().unwrap_or(0));
            let end = (start + limit.unwrap_or(50)).min(250);
            let next = (end < 250).then(|| end.to_string());
            Ok(page(start..end, next.as_deref()))
        }
    }

    #[test]
    fn single_page_by_default() {
        let mut calls = Vec::new();
        let result = collect_pages(&PageRequest::default(), fake(&mut calls)).unwrap();
        assert_eq!(result.value.data.len(), 50);
        assert_eq!(result.raw["next_cursor"], "50");
        assert_eq!(calls, vec![(None, None)]);
    }

    #[test]
    fn limit_over_page_size_fetches_until_reached() {
        let mut calls = Vec::new();
        let result = collect_pages(&PageRequest { limit: Some(130), ..Default::default() }, fake(&mut calls)).unwrap();
        assert_eq!(result.value.data.len(), 130);
        assert_eq!(result.raw["data"].as_array().map(Vec::len), Some(130));
        assert_eq!(result.raw["next_cursor"], "130");
        assert_eq!(calls, vec![(Some(100), None), (Some(30), Some("100".into()))]);
    }

    #[test]
    fn all_fetches_every_page() {
        let mut calls = Vec::new();
        let result = collect_pages(
            &PageRequest { all: true, cursor: Some("20".into()), ..Default::default() },
            fake(&mut calls),
        )
        .unwrap();
        assert_eq!(result.value.data.first(), Some(&20));
        assert_eq!(result.value.data.len(), 230);
        assert!(result.raw["next_cursor"].is_null());
        assert_eq!(calls.len(), 3);
    }

    #[test]
    fn repeated_cursor_is_an_error() {
        let result =
            collect_pages(&PageRequest { all: true, ..Default::default() }, |_, _| Ok(page(0..1, Some("same"))));
        assert!(result.is_err());
    }

    #[test]
    fn invalid_keys_never_reach_the_url() {
        assert!(variable_path("0193b5e0-7c1a-7d2e-9f00-0123456789ab", "../x").is_err());
        assert!(variable_path("0193b5e0-7c1a-7d2e-9f00-0123456789ab", "API_KEY").is_ok());
        assert!(variable_path("nope", "API_KEY").is_err());
    }
}
