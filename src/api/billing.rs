//! End users, attributes, balances, payments and reports (`contract/auth.md`,
//! `billing.md`, `insights.md`): what the MCP tools of the PRD's table need.
//! Results stay JSON (`Json<Value>`): the tools hand them to the agent as
//! the API answered them.

use serde_json::Value;

use super::url::{id_segment, query_string};
use super::{Change, Client, Json, Method, RequestOptions};
use crate::error::Result;

/// Where a list or a definition lives: one project, or the whole workspace.
#[derive(Clone, Copy, Debug)]
pub enum Scope<'a> {
    Project(&'a str),
    Workspace(&'a str),
}

impl Scope<'_> {
    fn prefix(&self) -> Result<String> {
        Ok(match self {
            Scope::Project(id) => format!("/v1/projects/{}", id_segment("project", id)?),
            Scope::Workspace(id) => format!("/v1/workspaces/{}", id_segment("workspace", id)?),
        })
    }
}

/// Filters of the users lists.
#[derive(Clone, Debug, Default)]
pub struct UserFilter<'a> {
    pub search: Option<&'a str>,
    pub status: Option<&'a str>,
    pub attribute: Option<&'a str>,
    pub value: Option<&'a str>,
}

/// Filters of `GET /v1/projects/{id}/payments`.
#[derive(Clone, Debug, Default)]
pub struct PaymentFilter<'a> {
    pub environment_id: Option<&'a str>,
    pub status: Option<&'a str>,
    pub user_id: Option<&'a str>,
    pub search: Option<&'a str>,
}

fn limit_text(limit: Option<u32>) -> Option<String> {
    limit.map(|l| l.to_string())
}

impl Client {
    /// `GET …/users`: a page of end users.
    pub fn end_users_page(
        &self,
        scope: Scope<'_>,
        filter: &UserFilter<'_>,
        limit: Option<u32>,
        cursor: Option<&str>,
    ) -> Result<Json<Value>> {
        let limit = limit_text(limit);
        let query = query_string(&[
            ("search", filter.search),
            ("status", filter.status),
            ("attribute", filter.attribute),
            ("value", filter.value),
            ("limit", limit.as_deref()),
            ("cursor", cursor),
        ]);
        self.get(&format!("{}/users{query}", scope.prefix()?))
    }

    /// `POST …/attributes`: define an attribute in the scope of the path.
    pub fn define_attribute(&self, scope: Scope<'_>, body: &Value, reason: Option<&str>) -> Result<Json<Value>> {
        self.write(Method::Post, &format!("{}/attributes", scope.prefix()?), body, reason)
    }

    /// `GET /v1/workspaces/{id}/ledgers/{ledger}/balances`, largest first.
    pub fn ledger_balances(
        &self,
        workspace_id: &str,
        ledger: &str,
        user_id: Option<&str>,
        limit: Option<u32>,
        cursor: Option<&str>,
    ) -> Result<Json<Value>> {
        let limit = limit_text(limit);
        let query = query_string(&[("user_id", user_id), ("limit", limit.as_deref()), ("cursor", cursor)]);
        self.get(&format!(
            "/v1/workspaces/{}/ledgers/{}/balances{query}",
            id_segment("workspace", workspace_id)?,
            ledger_segment(ledger)?
        ))
    }

    /// `GET /v1/workspaces/{id}/users/{user_id}/balances`: one user in every ledger.
    pub fn user_balances(&self, workspace_id: &str, user_id: &str) -> Result<Json<Value>> {
        self.get(&format!(
            "/v1/workspaces/{}/users/{}/balances",
            id_segment("workspace", workspace_id)?,
            id_segment("user", user_id)?
        ))
    }

    /// `POST …/ledgers/{ledger}/adjust`: applied (or replayed) or held for approval.
    pub fn adjust_balance(
        &self,
        workspace_id: &str,
        ledger: &str,
        body: &Value,
        idempotency_key: &str,
        reason: Option<&str>,
    ) -> Result<Change<Json<Value>>> {
        let path = format!(
            "/v1/workspaces/{}/ledgers/{}/adjust",
            id_segment("workspace", workspace_id)?,
            ledger_segment(ledger)?
        );
        let options = RequestOptions { reason, idempotency_key: Some(idempotency_key), ..RequestOptions::default() };
        self.change_json(Method::Post, &path, Some(body), &options)
    }

    /// `PUT …/billing/connections/{provider}/{mode}`: applied or held for approval.
    pub fn configure_connection(
        &self,
        scope: Scope<'_>,
        provider: &str,
        mode: &str,
        body: &Value,
        reason: Option<&str>,
    ) -> Result<Change<Json<Value>>> {
        let path = format!("{}/billing/connections/{provider}/{mode}", scope.prefix()?);
        self.change_json(Method::Put, &path, Some(body), &RequestOptions { reason, ..RequestOptions::default() })
    }

    /// `GET /v1/projects/{id}/products`: every product, archived ones included.
    pub fn products(&self, project_id: &str) -> Result<Json<Value>> {
        self.get(&format!("/v1/projects/{}/products", id_segment("project", project_id)?))
    }

    /// `POST /v1/projects/{id}/products`.
    pub fn create_product(&self, project_id: &str, body: &Value, reason: Option<&str>) -> Result<Change<Json<Value>>> {
        let path = format!("/v1/projects/{}/products", id_segment("project", project_id)?);
        self.change_json(Method::Post, &path, Some(body), &RequestOptions { reason, ..RequestOptions::default() })
    }

    /// `PATCH /v1/products/{id}`.
    pub fn update_product(&self, product_id: &str, body: &Value, reason: Option<&str>) -> Result<Change<Json<Value>>> {
        let path = format!("/v1/products/{}", id_segment("product", product_id)?);
        self.change_json(Method::Patch, &path, Some(body), &RequestOptions { reason, ..RequestOptions::default() })
    }

    /// `GET /v1/projects/{id}/payments`, newest first.
    pub fn payments_page(
        &self,
        project_id: &str,
        filter: &PaymentFilter<'_>,
        limit: Option<u32>,
        cursor: Option<&str>,
    ) -> Result<Json<Value>> {
        let limit = limit_text(limit);
        let query = query_string(&[
            ("environment_id", filter.environment_id),
            ("status", filter.status),
            ("user_id", filter.user_id),
            ("search", filter.search),
            ("limit", limit.as_deref()),
            ("cursor", cursor),
        ]);
        self.get(&format!("/v1/projects/{}/payments{query}", id_segment("project", project_id)?))
    }

    /// `POST /v1/webhook-deliveries/{id}/redeliver`: the same event again (`202`, queued).
    pub fn redeliver(&self, delivery_id: &str, reason: Option<&str>) -> Result<Json<Value>> {
        let path = format!("/v1/webhook-deliveries/{}/redeliver", id_segment("delivery", delivery_id)?);
        let response = self.send(Method::Post, &path, None, reason)?;
        Ok(Json { value: response.body.clone().unwrap_or(Value::Null), raw: response.body.unwrap_or(Value::Null) })
    }

    /// `GET /v1/projects/{id}/analytics`: web analytics with the auth and billing numbers.
    pub fn project_analytics(
        &self,
        project_id: &str,
        range: Option<&str>,
        environment_id: Option<&str>,
    ) -> Result<Json<Value>> {
        let query = query_string(&[("range", range), ("environment_id", environment_id)]);
        self.get(&format!("/v1/projects/{}/analytics{query}", id_segment("project", project_id)?))
    }

    /// `GET /v1/workspaces/{id}/summary`: the workspace across its projects.
    pub fn workspace_summary(&self, workspace_id: &str) -> Result<Json<Value>> {
        self.get(&format!("/v1/workspaces/{}/summary", id_segment("workspace", workspace_id)?))
    }
}

/// A ledger name (`^[a-z][a-z0-9_]{0,29}$`).
pub fn is_ledger_name(name: &str) -> bool {
    name.len() <= 30
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// A ledger name as a path segment.
fn ledger_segment(name: &str) -> Result<&str> {
    if is_ledger_name(name) {
        Ok(name)
    } else {
        Err(crate::error::Error::invalid(format!("invalid ledger name {name:?}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ledger_names_are_checked_before_they_reach_a_path() {
        assert!(ledger_segment("credits").is_ok());
        assert!(ledger_segment("saldo_2").is_ok());
        for bad in ["", "Credits", "../x", "a/b", "2x", &"a".repeat(31)] {
            assert!(ledger_segment(bad).is_err(), "{bad}");
        }
    }
}
