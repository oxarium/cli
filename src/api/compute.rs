//! Compute and deploy endpoints (iteration 4, `contract/compute.md`): services,
//! deployments, logs, domains, cron runs, standalone migrations and the
//! registry token service. Only what a token may call.

use std::io::Read;
use std::time::Duration;

use serde_json::{Map, Value, json};

use super::models::{
    AppliedMigration, CronRun, Deployment, DeploymentCreated, Disk, Domain, Items, LogPage, Meta, MigrationPlan,
    MigrationResult, Page, RepositoryLink, Service, ServiceRuntime,
};
use super::url::{id_segment, query_string};
use super::{Change, Client, Json, Method, RequestOptions};
use crate::brand::BIN_NAME;
use crate::error::{Error, Result};

/// Applying migrations runs SQL before the answer comes back.
const MIGRATION_APPLY_TIMEOUT: Duration = Duration::from_secs(900);
const MIGRATION_PLAN_TIMEOUT: Duration = Duration::from_secs(120);
/// Most lines one log request returns.
pub const MAX_LOG_LIMIT: u32 = 1000;

/// Filters of `GET /v1/environments/{id}/logs`.
#[derive(Clone, Debug, Default)]
pub struct LogQuery {
    pub service_id: Option<String>,
    pub deployment_id: Option<String>,
    pub instance_id: Option<String>,
    pub stream: Option<String>,
    /// RFC 3339. The API's default is one hour ago.
    pub since: Option<String>,
    pub until: Option<String>,
    /// Case-insensitive substring (at most 200 characters).
    pub q: Option<String>,
    /// `backward` (newest first, the API's default) or `forward`.
    pub direction: Option<String>,
    pub limit: Option<u32>,
    pub cursor: Option<String>,
}

/// `PATCH /v1/environments/{id}/services/{id}`: only the fields that are set.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RuntimeUpdate {
    pub replicas: Option<u32>,
    pub cpu_millis: Option<u64>,
    pub memory_bytes: Option<u64>,
    /// `Some(None)`: never sleep.
    pub sleep_after_s: Option<Option<u64>>,
    pub public: Option<bool>,
}

impl RuntimeUpdate {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// The request body. `resources` needs both values, so the one that is
    /// not changed is taken from `current`.
    pub fn body(&self, current: Option<(u64, u64)>) -> Result<Value> {
        let mut body = Map::new();
        if let Some(replicas) = self.replicas {
            body.insert("replicas".into(), json!(replicas));
        }
        if self.cpu_millis.is_some() || self.memory_bytes.is_some() {
            let (cpu, memory) = match (self.cpu_millis, self.memory_bytes, current) {
                (Some(cpu), Some(memory), _) => (cpu, memory),
                (Some(cpu), None, Some((_, memory))) => (cpu, memory),
                (None, Some(memory), Some((cpu, _))) => (cpu, memory),
                _ => return Err(Error::usage("pass both the CPU and the memory limit")),
            };
            body.insert("resources".into(), json!({ "cpu_millis": cpu, "memory_bytes": memory }));
        }
        if let Some(sleep) = self.sleep_after_s {
            body.insert("sleep_after_s".into(), json!(sleep));
        }
        if let Some(public) = self.public {
            body.insert("public".into(), json!(public));
        }
        Ok(Value::Object(body))
    }
}

fn env_path(environment_id: &str, rest: &str) -> Result<String> {
    Ok(format!("/v1/environments/{}{rest}", id_segment("environment", environment_id)?))
}

fn deployment_path(deployment_id: &str, rest: &str) -> Result<String> {
    Ok(format!("/v1/deployments/{}{rest}", id_segment("deployment", deployment_id)?))
}

pub(super) fn runtime_path(environment_id: &str, service_id: &str, rest: &str) -> Result<String> {
    env_path(environment_id, &format!("/services/{}{rest}", id_segment("service", service_id)?))
}

fn migrations_path(database_id: &str, rest: &str) -> Result<String> {
    Ok(format!("/v1/databases/{}/migrations{rest}", id_segment("database", database_id)?))
}

fn reason_only(reason: Option<&str>) -> RequestOptions<'_> {
    RequestOptions { reason, ..RequestOptions::default() }
}

impl Client {
    /// `GET /v1/meta`: version and feature flags (`compute`, `builds`, ...).
    pub fn meta(&self) -> Result<Json<Meta>> {
        self.get("/v1/meta")
    }

    /// The Git repository that a project is linked to; `404` without one.
    pub fn repository(&self, project_id: &str) -> Result<Json<RepositoryLink>> {
        self.get(&format!("/v1/projects/{}/repository", id_segment("project", project_id)?))
    }

    // ------------------------------------------------------------ services

    pub fn project_services(&self, project_id: &str) -> Result<Json<Items<Service>>> {
        self.get(&format!("/v1/projects/{}/services", id_segment("project", project_id)?))
    }

    /// `201` made, `202` held (token): production is built with it from the next deployment on.
    pub fn create_service(
        &self,
        project_id: &str,
        body: &Value,
        reason: Option<&str>,
    ) -> Result<Change<Json<Service>>> {
        let path = format!("/v1/projects/{}/services", id_segment("project", project_id)?);
        self.change_json(Method::Post, &path, Some(body), &reason_only(reason))
    }

    /// `200` changed, `202` held (token).
    pub fn update_service(
        &self,
        service_id: &str,
        body: &Value,
        reason: Option<&str>,
    ) -> Result<Change<Json<Service>>> {
        let path = format!("/v1/services/{}", id_segment("service", service_id)?);
        self.change_json(Method::Patch, &path, Some(body), &reason_only(reason))
    }

    /// Human-only in the API (tokens get 403).
    pub fn delete_service(&self, service_id: &str, confirm_name: &str, reason: Option<&str>) -> Result<()> {
        let path = format!("/v1/services/{}", id_segment("service", service_id)?);
        self.send(Method::Delete, &path, Some(&json!({ "confirm_name": confirm_name })), reason).map(drop)
    }

    /// What the environment runs of each service.
    pub fn environment_services(&self, environment_id: &str) -> Result<Json<Items<ServiceRuntime>>> {
        self.get(&env_path(environment_id, "/services")?)
    }

    /// What the project's own services keep from one version to the next. `404` where the project is an app.
    pub fn disks(&self, environment_id: &str) -> Result<Json<Items<Disk>>> {
        self.get(&env_path(environment_id, "/disks")?).map_err(|error| {
            let hint = format!(
                "`{BIN_NAME} apps show` lists the disks of a project that is an app, and `{BIN_NAME} apps backups` \
                 their backups. Those of a project's own services need a server of 0.2.0 or newer."
            );
            error.with_hint_for("not_found", hint)
        })
    }

    /// `200` changed, `202` held (token on production).
    pub fn update_service_runtime(
        &self,
        environment_id: &str,
        service_id: &str,
        body: &Value,
        reason: Option<&str>,
    ) -> Result<Change<Json<ServiceRuntime>>> {
        let path = runtime_path(environment_id, service_id, "")?;
        self.change_json(Method::Patch, &path, Some(body), &reason_only(reason))
    }

    /// Stops running the service in the environment: `204`, or `202` held.
    pub fn remove_service(&self, environment_id: &str, service_id: &str, reason: Option<&str>) -> Result<Change<()>> {
        self.change_empty(Method::Delete, &runtime_path(environment_id, service_id, "")?, None, reason)
    }

    pub fn cron_runs(&self, environment_id: &str, service_id: &str) -> Result<Json<Items<CronRun>>> {
        self.get(&runtime_path(environment_id, service_id, "/runs")?)
    }

    /// Runs a cron service now: `204`, or `202` held (token on production).
    pub fn run_cron(&self, environment_id: &str, service_id: &str, reason: Option<&str>) -> Result<Change<()>> {
        self.change_empty(Method::Post, &runtime_path(environment_id, service_id, "/runs")?, None, reason)
    }

    /// Rolling restart with the same images; every service when `service_ids` is empty. `empty_disks`: those that went
    /// with a lost server begin empty.
    pub fn restart(
        &self,
        environment_id: &str,
        service_ids: &[String],
        empty_disks: bool,
        reason: Option<&str>,
    ) -> Result<()> {
        for id in service_ids {
            id_segment("service", id)?;
        }
        let mut body = Map::new();
        if !service_ids.is_empty() {
            body.insert("service_ids".to_owned(), json!(service_ids));
        }
        if empty_disks {
            body.insert("empty_disks".to_owned(), json!(true));
        }
        self.send(Method::Post, &env_path(environment_id, "/restart")?, Some(&Value::Object(body)), reason).map(drop)
    }

    // ------------------------------------------------------------ deployments

    pub fn deployments_page(
        &self,
        environment_id: &str,
        status: Option<&str>,
        limit: Option<u32>,
        cursor: Option<&str>,
    ) -> Result<Json<Page<Deployment>>> {
        let limit = limit.map(|l| l.to_string());
        let query = query_string(&[("status", status), ("limit", limit.as_deref()), ("cursor", cursor)]);
        self.get(&env_path(environment_id, &format!("/deployments{query}"))?)
    }

    /// Always `201` with the deployment; one that needs approval stops later
    /// at `awaiting_approval`.
    pub fn create_deployment(
        &self,
        environment_id: &str,
        body: &Value,
        reason: Option<&str>,
    ) -> Result<Json<DeploymentCreated>> {
        self.write(Method::Post, &env_path(environment_id, "/deployments")?, body, reason)
    }

    pub fn deployment(&self, deployment_id: &str) -> Result<Json<Deployment>> {
        self.get(&deployment_path(deployment_id, "")?)
    }

    /// The source archive is uploaded; queue the deployment.
    pub fn start_deployment(&self, deployment_id: &str) -> Result<Json<Deployment>> {
        self.write(Method::Post, &deployment_path(deployment_id, "/start")?, &json!({}), None)
    }

    pub fn cancel_deployment(&self, deployment_id: &str, reason: Option<&str>) -> Result<Json<Deployment>> {
        self.write(Method::Post, &deployment_path(deployment_id, "/cancel")?, &json!({}), reason)
    }

    /// Releases a ready deployment to another environment (`None`: production).
    pub fn promote(
        &self,
        deployment_id: &str,
        environment_id: Option<&str>,
        reason: Option<&str>,
    ) -> Result<Json<Deployment>> {
        if let Some(id) = environment_id {
            id_segment("environment", id)?;
        }
        let body = json!({ "environment_id": environment_id });
        self.write(Method::Post, &deployment_path(deployment_id, "/promote")?, &body, reason)
    }

    /// A new deployment from an earlier ready one (`None`: the previous one).
    pub fn rollback(
        &self,
        environment_id: &str,
        deployment_id: Option<&str>,
        reason: Option<&str>,
    ) -> Result<Json<Deployment>> {
        if let Some(id) = deployment_id {
            id_segment("deployment", id)?;
        }
        let body = json!({ "deployment_id": deployment_id });
        self.write(Method::Post, &env_path(environment_id, "/rollback")?, &body, reason)
    }

    // ------------------------------------------------------------ logs

    /// Build, migration and release-command output of a deployment, oldest first.
    pub fn deployment_logs(
        &self,
        deployment_id: &str,
        limit: Option<u32>,
        cursor: Option<&str>,
    ) -> Result<Json<LogPage>> {
        let limit = limit.map(|l| l.clamp(1, MAX_LOG_LIMIT).to_string());
        let query = query_string(&[("limit", limit.as_deref()), ("cursor", cursor)]);
        self.get(&deployment_path(deployment_id, &format!("/logs{query}"))?)
    }

    /// One bounded scan of the runtime logs; follow `next_cursor` for more.
    pub fn logs(&self, environment_id: &str, query: &LogQuery) -> Result<Json<LogPage>> {
        for (what, id) in
            [("service", &query.service_id), ("deployment", &query.deployment_id), ("instance", &query.instance_id)]
        {
            if let Some(id) = id {
                id_segment(what, id)?;
            }
        }
        let limit = query.limit.map(|l| l.clamp(1, MAX_LOG_LIMIT).to_string());
        let query = query_string(&[
            ("service_id", query.service_id.as_deref()),
            ("deployment_id", query.deployment_id.as_deref()),
            ("instance_id", query.instance_id.as_deref()),
            ("stream", query.stream.as_deref()),
            ("since", query.since.as_deref()),
            ("until", query.until.as_deref()),
            ("q", query.q.as_deref()),
            ("direction", query.direction.as_deref()),
            ("limit", limit.as_deref()),
            ("cursor", query.cursor.as_deref()),
        ]);
        self.get(&env_path(environment_id, &format!("/logs{query}"))?)
    }

    /// The live tail (Server-Sent Events: `line` carries a `LogLine`, `ping` every 15 s).
    pub fn log_stream(
        &self,
        environment_id: &str,
        service_id: Option<&str>,
        instance_id: Option<&str>,
    ) -> Result<Box<dyn Read>> {
        for (what, id) in [("service", service_id), ("instance", instance_id)] {
            if let Some(id) = id {
                id_segment(what, id)?;
            }
        }
        let query = query_string(&[("service_id", service_id), ("instance_id", instance_id)]);
        self.open_stream(&env_path(environment_id, &format!("/logs/stream{query}"))?)
    }

    // ------------------------------------------------------------ domains

    pub fn domains(&self, environment_id: &str) -> Result<Json<Items<Domain>>> {
        self.get(&env_path(environment_id, "/domains")?)
    }

    pub fn create_domain(
        &self,
        environment_id: &str,
        hostname: &str,
        service_id: &str,
        redirect_to: Option<&str>,
        reason: Option<&str>,
    ) -> Result<Json<Domain>> {
        let mut body = json!({ "hostname": hostname, "service_id": id_segment("service", service_id)? });
        if let Some(target) = redirect_to {
            body["redirect_to"] = json!(target);
        }
        self.write(Method::Post, &env_path(environment_id, "/domains")?, &body, reason)
    }

    pub fn delete_domain(&self, domain_id: &str, reason: Option<&str>) -> Result<()> {
        let path = format!("/v1/domains/{}", id_segment("domain", domain_id)?);
        self.send(Method::Delete, &path, None, reason).map(drop)
    }

    /// Checks the DNS records now.
    pub fn verify_domain(&self, domain_id: &str) -> Result<Json<Domain>> {
        let path = format!("/v1/domains/{}/verify", id_segment("domain", domain_id)?);
        self.write(Method::Post, &path, &json!({}), None)
    }

    // ------------------------------------------------------------ migrations

    pub fn applied_migrations(&self, database_id: &str) -> Result<Json<Items<AppliedMigration>>> {
        self.get(&migrations_path(database_id, "")?)
    }

    /// Which of `files` are pending and which statements are destructive. Changes nothing.
    pub fn plan_migrations(&self, database_id: &str, files: &Value) -> Result<Json<MigrationPlan>> {
        let options = RequestOptions { timeout: Some(MIGRATION_PLAN_TIMEOUT), ..RequestOptions::default() };
        let body = json!({ "files": files });
        let response = self.send_with(Method::Post, &migrations_path(database_id, "/plan")?, Some(&body), &options)?;
        super::databases::parse(response)
    }

    /// Applies the pending files: `200`, or `202` held (token on production).
    pub fn apply_migrations(
        &self,
        database_id: &str,
        files: &Value,
        reason: Option<&str>,
    ) -> Result<Change<Json<MigrationResult>>> {
        let options = RequestOptions { reason, timeout: Some(MIGRATION_APPLY_TIMEOUT), ..RequestOptions::default() };
        let body = json!({ "files": files });
        self.change_json(Method::Post, &migrations_path(database_id, "")?, Some(&body), &options)
    }

    // ------------------------------------------------------------ registry

    /// Asks the registry token service for a push token, as docker will with
    /// the same credentials (user `oxa`, the API token). Only checks that the
    /// token may push to `repository`; the answer is not kept.
    ///
    /// Docker's protocol has no "no": a token that may not push gets `200` and
    /// an answer that grants nothing, and docker says only "denied" once the
    /// image is built. So the grants are read here: `403 forbidden` then.
    pub fn check_registry_access(&self, registry_host: &str, repository: &str) -> Result<()> {
        let scope = format!("repository:{repository}:pull,push");
        let query = query_string(&[("service", Some(registry_host)), ("scope", Some(&scope))]);
        let answer = self.get_basic(&format!("/v1/registry/token{query}"), crate::brand::REGISTRY_USER)?;
        let token = answer.body.as_ref().and_then(|b| b["token"].as_str()).unwrap_or_default();
        if grants_push(token, repository) == Some(false) {
            let refused = json!({
                "type": "about:blank",
                "title": "Forbidden",
                "status": 403,
                "code": "forbidden",
                "detail": "This token may not push images to this project",
            });
            return Err(Error::from_response(403, Some(refused), None));
        }
        Ok(())
    }
}

/// Whether a registry token (a JWT) grants pushing to `repository`; `None`
/// when it cannot be read. Checking its signature is the registry's business.
fn grants_push(token: &str, repository: &str) -> Option<bool> {
    use base64::Engine as _;
    let payload = token.split('.').nth(1)?;
    let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(payload).ok()?;
    let claims: Value = serde_json::from_slice(&payload).ok()?;
    let access = claims.get("access")?;
    // No list at all (`null`): nothing is granted.
    let granted = access.as_array().map(Vec::as_slice).unwrap_or_default();
    Some(granted.iter().any(|g| {
        g["name"] == repository && g["actions"].as_array().is_some_and(|a| a.iter().any(|action| action == "push"))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_registry_token_says_what_it_grants() {
        use base64::Engine as _;
        let token = |claims: Value| {
            let part = |v: &str| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(v);
            format!("{}.{}.{}", part("{}"), part(&claims.to_string()), part("signature"))
        };
        let web = |actions: Value| json!({"access": [{"type": "repository", "name": "k3x9/web", "actions": actions}]});
        assert_eq!(grants_push(&token(web(json!(["pull", "push"]))), "k3x9/web"), Some(true));
        assert_eq!(grants_push(&token(web(json!(["pull"]))), "k3x9/web"), Some(false));
        assert_eq!(grants_push(&token(web(json!(["pull", "push"]))), "other/web"), Some(false));
        assert_eq!(grants_push(&token(json!({"access": []})), "k3x9/web"), Some(false));
        assert_eq!(grants_push(&token(json!({"access": null})), "k3x9/web"), Some(false));
        // Not ours to judge: docker asks the registry itself.
        assert_eq!(grants_push(&token(json!({"sub": "x"})), "k3x9/web"), None);
        assert_eq!(grants_push("registry-jwt", "k3x9/web"), None);
        assert_eq!(grants_push("", "k3x9/web"), None);
    }

    #[test]
    fn runtime_update_bodies() {
        let none = RuntimeUpdate::default();
        assert!(none.is_empty());
        assert_eq!(none.body(None).unwrap(), json!({}));
        let scale = RuntimeUpdate { replicas: Some(3), ..RuntimeUpdate::default() };
        assert_eq!(scale.body(None).unwrap(), json!({"replicas": 3}));
        let never = RuntimeUpdate { sleep_after_s: Some(None), public: Some(false), ..RuntimeUpdate::default() };
        assert_eq!(never.body(None).unwrap(), json!({"sleep_after_s": null, "public": false}));
        let memory = RuntimeUpdate { memory_bytes: Some(536_870_912), ..RuntimeUpdate::default() };
        assert!(memory.body(None).is_err(), "resources need both values");
        assert_eq!(
            memory.body(Some((250, 268_435_456))).unwrap(),
            json!({"resources": {"cpu_millis": 250, "memory_bytes": 536_870_912}})
        );
        let both = RuntimeUpdate { cpu_millis: Some(500), memory_bytes: Some(1 << 30), ..RuntimeUpdate::default() };
        assert_eq!(both.body(None).unwrap(), json!({"resources": {"cpu_millis": 500, "memory_bytes": 1 << 30}}));
    }

    #[test]
    fn ids_never_reach_a_path_unchecked() {
        assert!(env_path("../x", "/logs").is_err());
        assert!(runtime_path("0193b5e0-7c1a-7d2e-9f00-0123456789ab", "web", "").is_err());
        assert!(deployment_path("12", "/cancel").is_err());
        assert!(migrations_path("0193b5e0-7c1a-7d2e-9f00-0123456789ab", "/plan").is_ok());
    }
}
