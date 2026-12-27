//! End users, attributes, balances, payments and reports (`contract/auth.md`,
//! `billing.md`, `insights.md`): what the MCP tools of the PRD's table need.
//! Results stay JSON (`Json<Value>`): the tools hand them to the agent as
//! the API answered them.

use serde_json::{Value, json};

use super::url::{encode, id_segment, query_string};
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

    /// Analytics v2 (`insights.md` "Web analytics v2"): `POST
    /// /v1/environments/{id}/analytics/v2/{kind}` (`query`, `overview`,
    /// `funnel`, `retention`, `paths`), or `GET …/realtime` (`body` unused).
    pub fn analytics_v2(&self, environment_id: &str, kind: &str, body: &Value) -> Result<Json<Value>> {
        let path = format!("/v1/environments/{}/analytics/v2/{kind}", id_segment("environment", environment_id)?);
        if kind == "realtime" { self.get(&path) } else { self.write(Method::Post, &path, body, None) }
    }

    /// `GET …/analytics/v2/users` (identified users), or `…/users/{user_id}` (one user's timeline).
    pub fn analytics_users(
        &self,
        environment_id: &str,
        user_id: Option<&str>,
        params: &[(&str, Option<&str>)],
    ) -> Result<Json<Value>> {
        let mut path = format!("/v1/environments/{}/analytics/v2/users", id_segment("environment", environment_id)?);
        if let Some(user_id) = user_id {
            path.push('/');
            path.push_str(&encode(user_id));
        }
        self.get(&format!("{path}{}", query_string(params)))
    }

    /// `GET /v1/workspaces/{id}/summary`: the workspace across its projects (`range` 7d or 30d).
    pub fn workspace_summary(&self, workspace_id: &str, range: Option<&str>) -> Result<Json<Value>> {
        let query = query_string(&[("range", range)]);
        self.get(&format!("/v1/workspaces/{}/summary{query}", id_segment("workspace", workspace_id)?))
    }

    // ------------------------------------------------------------ end users

    /// `GET /v1/workspaces/{id}/users/{user_id}`: one person, with the attributes that the projects share.
    pub fn end_user(&self, workspace_id: &str, user_id: &str) -> Result<Json<Value>> {
        self.get(&user_path(workspace_id, user_id)?)
    }

    /// `GET /v1/projects/{id}/users/{user_id}`: an account, with the project's own attributes besides the shared ones.
    pub fn account(&self, project_id: &str, user_id: &str) -> Result<Json<Value>> {
        let (project, user) = (id_segment("project", project_id)?, id_segment("user", user_id)?);
        self.get(&format!("/v1/projects/{project}/users/{user}"))
    }

    /// `POST …/users/{user_id}/ban` `{ reason }`: applied or held for approval (`user.ban`).
    pub fn ban_user(&self, workspace_id: &str, user_id: &str, reason: &str) -> Result<Change<Json<Value>>> {
        let path = format!("{}/ban", user_path(workspace_id, user_id)?);
        let options = RequestOptions { reason: Some(reason), ..RequestOptions::default() };
        self.change_json(Method::Post, &path, Some(&json!({ "reason": reason })), &options)
    }

    /// `POST …/users/{user_id}/unban`: applied or held for approval (`user.unban`).
    pub fn unban_user(&self, workspace_id: &str, user_id: &str, reason: Option<&str>) -> Result<Change<Json<Value>>> {
        let path = format!("{}/unban", user_path(workspace_id, user_id)?);
        self.change_json(Method::Post, &path, None, &RequestOptions { reason, ..RequestOptions::default() })
    }

    /// `POST …/users/{user_id}/sessions/revoke` (`204`): signed out everywhere.
    pub fn revoke_user_sessions(&self, workspace_id: &str, user_id: &str, reason: Option<&str>) -> Result<()> {
        let path = format!("{}/sessions/revoke", user_path(workspace_id, user_id)?);
        self.send(Method::Post, &path, None, reason).map(drop)
    }

    /// `GET …/users/{user_id}/export`: everything stored about the person.
    pub fn export_user(&self, workspace_id: &str, user_id: &str) -> Result<Json<Value>> {
        self.get(&format!("{}/export", user_path(workspace_id, user_id)?))
    }

    /// `DELETE …/users/{user_id}` `{ confirm_email }` (`204`).
    pub fn delete_user(
        &self,
        workspace_id: &str,
        user_id: &str,
        confirm_email: &str,
        reason: Option<&str>,
    ) -> Result<()> {
        let path = user_path(workspace_id, user_id)?;
        self.send(Method::Delete, &path, Some(&json!({ "confirm_email": confirm_email })), reason).map(drop)
    }

    /// `PATCH …/users/{user_id}/attributes`: set values, `null` clears one.
    pub fn set_user_attributes(
        &self,
        workspace_id: &str,
        user_id: &str,
        project_id: Option<&str>,
        values: &Value,
        reason: Option<&str>,
    ) -> Result<Json<Value>> {
        let query = query_string(&[("project_id", project_id)]);
        let path = format!("{}/attributes{query}", user_path(workspace_id, user_id)?);
        self.write(Method::Patch, &path, values, reason)
    }

    // ------------------------------------------------------------ attributes

    /// `GET …/attributes`: a project sees its own and the workspace's.
    pub fn attributes(&self, scope: Scope<'_>) -> Result<Json<Value>> {
        self.get(&format!("{}/attributes", scope.prefix()?))
    }

    /// `PATCH /v1/attributes/{id}`.
    pub fn update_attribute(&self, attribute_id: &str, body: &Value, reason: Option<&str>) -> Result<Json<Value>> {
        let path = format!("/v1/attributes/{}", id_segment("attribute", attribute_id)?);
        self.write(Method::Patch, &path, body, reason)
    }

    /// `DELETE /v1/attributes/{id}` `{ confirm_name }` (`204`): the definition and every value.
    pub fn delete_attribute(&self, attribute_id: &str, confirm_name: &str, reason: Option<&str>) -> Result<()> {
        let path = format!("/v1/attributes/{}", id_segment("attribute", attribute_id)?);
        self.send(Method::Delete, &path, Some(&json!({ "confirm_name": confirm_name })), reason).map(drop)
    }

    // ------------------------------------------------------------ sign-in settings

    /// `GET /v1/workspaces/{id}/auth`.
    pub fn workspace_auth(&self, workspace_id: &str) -> Result<Json<Value>> {
        self.get(&format!("/v1/workspaces/{}/auth", id_segment("workspace", workspace_id)?))
    }

    /// `PUT /v1/workspaces/{id}/auth`: the whole document (secrets left out are kept).
    pub fn put_workspace_auth(&self, workspace_id: &str, body: &Value, reason: Option<&str>) -> Result<Json<Value>> {
        let path = format!("/v1/workspaces/{}/auth", id_segment("workspace", workspace_id)?);
        self.write(Method::Put, &path, body, reason)
    }

    /// `GET /v1/projects/{id}/auth`.
    pub fn project_auth(&self, project_id: &str) -> Result<Json<Value>> {
        self.get(&format!("/v1/projects/{}/auth", id_segment("project", project_id)?))
    }

    /// `PATCH /v1/projects/{id}/auth`.
    pub fn patch_project_auth(&self, project_id: &str, body: &Value, reason: Option<&str>) -> Result<Json<Value>> {
        let path = format!("/v1/projects/{}/auth", id_segment("project", project_id)?);
        self.write(Method::Patch, &path, body, reason)
    }

    /// `POST /v1/environments/{id}/auth/secret-key/rotate`: the new key, shown once.
    pub fn rotate_secret_key(&self, environment_id: &str, reason: Option<&str>) -> Result<Json<Value>> {
        let path = format!("/v1/environments/{}/auth/secret-key/rotate", id_segment("environment", environment_id)?);
        let response = self.send(Method::Post, &path, None, reason)?;
        let raw = response.body.ok_or_else(|| crate::error::Error::invalid_response("empty response body"))?;
        Ok(Json { value: raw.clone(), raw })
    }

    // ------------------------------------------------------------ ledgers, connections, payments

    /// `GET /v1/workspaces/{id}/ledgers`: definitions with totals.
    pub fn ledgers(&self, workspace_id: &str) -> Result<Json<Value>> {
        self.get(&format!("/v1/workspaces/{}/ledgers", id_segment("workspace", workspace_id)?))
    }

    /// `GET …/billing/connections` (never with credentials).
    pub fn connections(&self, scope: Scope<'_>) -> Result<Json<Value>> {
        self.get(&format!("{}/billing/connections", scope.prefix()?))
    }

    /// `GET /v1/projects/{id}/payments/{payment_id}`: with its events and webhook deliveries.
    pub fn payment(&self, project_id: &str, payment_id: &str) -> Result<Json<Value>> {
        self.get(&format!(
            "/v1/projects/{}/payments/{}",
            id_segment("project", project_id)?,
            id_segment("payment", payment_id)?
        ))
    }
}

fn user_path(workspace_id: &str, user_id: &str) -> Result<String> {
    Ok(format!("/v1/workspaces/{}/users/{}", id_segment("workspace", workspace_id)?, id_segment("user", user_id)?))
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
