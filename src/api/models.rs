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
    /// Iteration 4: immutable; names hostnames and registry repositories.
    #[serde(rename = "ref", default)]
    pub project_ref: Option<String>,
    /// The app that the project was installed as.
    #[serde(default)]
    pub app: Option<AppRef>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct AppRef {
    /// `None`: from a compose file of somebody's own.
    pub slug: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Environment {
    pub id: String,
    pub name: String,
    pub kind: String,
    #[serde(default)]
    pub variables_count: i64,
    /// Iteration 4: the branch a preview follows.
    #[serde(default)]
    pub git_branch: Option<String>,
    #[serde(default)]
    pub created_at: String,
}

impl Environment {
    /// Every project has one. All others are previews.
    pub fn is_production(&self) -> bool {
        self.kind == "production"
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct Variable {
    pub key: String,
    /// Written by the platform (e.g. `DATABASE_URL`); users cannot set or delete it.
    #[serde(default)]
    pub managed: bool,
    /// The add-on that gives it.
    #[serde(default)]
    pub addon: Option<AddonRef>,
    /// Builds see it too, not only the running app.
    #[serde(default)]
    pub build: bool,
    #[serde(default)]
    pub updated_at: String,
    pub updated_by: Option<Actor>,
}

/// The add-on that something belongs to (`contract/addons.md`).
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct AddonRef {
    /// Its name in the project.
    pub name: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ApprovalResource {
    /// Empty for a workspace-level `ledger.adjust` or `billing.connection` (null in the API).
    #[serde(default, deserialize_with = "null_as_empty")]
    pub project_name: String,
    #[serde(default, deserialize_with = "null_as_empty")]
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
    /// `deployment.release` only.
    #[serde(default)]
    pub deployment_id: Option<String>,
    /// `service.*` only.
    #[serde(default)]
    pub service_id: Option<String>,
    /// `data_api.update` only: every setting as it was asked for.
    #[serde(default)]
    pub data_api: Option<Value>,
    /// `database.*`, `deployment.*`, `service.*` and `data_api.*`: what will happen (at most 300 characters).
    #[serde(default)]
    pub detail: Option<String>,
    /// `service.exec`: all of the command. Only in the answer for one approval.
    #[serde(default)]
    pub exec: Option<ApprovalExec>,
}

/// A command that waits for its approval, without what nobody is shown.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct ApprovalExec {
    pub command: Vec<String>,
    /// The names of its variables.
    pub env: Vec<String>,
    /// How long its input is, when it has one.
    pub stdin_bytes: Option<u64>,
    pub timeout_s: u64,
}

/// `null` reads as an empty string.
fn null_as_empty<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(d)?.unwrap_or_default())
}

impl ApprovalResource {
    /// Where it applies: `project/environment`, or `workspace` when it has no project.
    pub fn place(&self) -> String {
        if self.project_name.is_empty() {
            "workspace".to_owned()
        } else {
            format!("{}/{}", self.project_name, self.environment_name)
        }
    }

    /// What the approval is about: the variable key, the database ref, the
    /// deployment or the service.
    pub fn subject(&self) -> String {
        if let Some(key) = &self.key {
            return key.clone();
        }
        if let Some(r) = self.database_ref.as_ref().or(self.database_id.as_ref()) {
            return format!("database {r}");
        }
        if let Some(id) = &self.deployment_id {
            return format!("deployment {id}");
        }
        if let Some(id) = &self.service_id {
            return format!("service {id}");
        }
        if self.data_api.is_some() {
            return "the Data API".to_owned();
        }
        // Money writes (billing.*, ledger.adjust): what the API says will happen.
        self.detail.clone().unwrap_or_default()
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
    /// query result, what a command prints): approving runs nothing; the
    /// requester retries with `X-Approval-Id`.
    pub fn needs_retry(&self) -> bool {
        matches!(self.action.as_str(), "database.session" | "database.query" | "service.exec")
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

/// Something that needs somebody, or did until `resolved_at`.
#[derive(Clone, Debug, Deserialize)]
pub struct Alert {
    pub rule: String,
    /// `firing` or `resolved`.
    pub status: String,
    #[serde(default)]
    pub summary: String,
    pub started_at: String,
    #[serde(default)]
    pub resolved_at: Option<String>,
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
    /// Days back a restore to a time may go; `None`: a `daily` database
    /// restores to a backup only (database.md "Retention by plan").
    pub pitr_days: Option<i64>,
    pub earliest_restore_at: Option<String>,
    pub latest_restore_at: Option<String>,
    pub last_backup_at: Option<String>,
    pub healthy: bool,
}

impl DatabaseBackup {
    /// Restores to a time are refused: a `daily` database without a window
    /// (the cloud's free tier with billing off). Self-hosted and planned
    /// databases have `pitr_days`.
    pub fn backup_only(&self) -> bool {
        self.mode == "daily" && self.pitr_days.is_none()
    }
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

// ---------------------------------------------------------------- compute and deploy (iteration 4)

/// `GET /v1/meta`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Meta {
    pub version: String,
    pub features: Vec<String>,
    /// Host of the instance's image registry (`REGISTRY_HOST`). Not in the
    /// contract yet: read when the server sends it.
    pub registry_host: Option<String>,
    /// Where the console is, e.g. `https://console.example.com`. A server older than 0.1.0-rc.4 does not say.
    pub console_url: Option<String>,
}

impl Meta {
    pub fn has(&self, feature: &str) -> bool {
        self.features.iter().any(|f| f == feature)
    }

    /// A server older than 0.1.0-rc.4 that signs people in. Every build of 0.1.0 answers the version `0.1.0`; what
    /// came with that release tells it apart: `auth_accounts`, which goes with `auth` since then.
    pub fn sign_in_before_rc4(&self) -> bool {
        self.has("auth") && !self.has("auth_accounts")
    }
}

/// The Git repository that a project is linked to.
#[derive(Clone, Debug, Deserialize)]
pub struct RepositoryLink {
    /// `github`: one that GitHub's app reads. `git`: any other, by its address.
    pub provider: String,
    pub repository: String,
    /// `None`: the repository's default one, which its first build finds out.
    #[serde(default)]
    pub production_branch: Option<String>,
    #[serde(default)]
    pub previews: String,
    #[serde(default)]
    pub git: Option<GitLink>,
    #[serde(default)]
    pub linked_by: Option<Actor>,
    #[serde(default)]
    pub linked_at: String,
}

/// What a link by address has besides.
#[derive(Clone, Debug, Deserialize)]
pub struct GitLink {
    pub url: String,
    #[serde(default)]
    pub auth: String,
    /// The line that lets this project's builds in, for the repository's deploy keys.
    #[serde(default)]
    pub public_key: Option<String>,
    #[serde(default)]
    pub host_key: Option<GitHostKey>,
    #[serde(default)]
    pub webhook: GitWebhook,
}

#[derive(Clone, Debug, Deserialize)]
pub struct GitHostKey {
    #[serde(rename = "type", default)]
    pub kind: String,
    pub fingerprint: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct GitWebhook {
    pub url: String,
    pub last_at: Option<String>,
    pub last_result: Option<String>,
}

/// A service definition (project level).
#[derive(Clone, Debug, Deserialize)]
pub struct Service {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub root: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(default)]
pub struct ServiceResources {
    pub cpu_millis: u64,
    pub memory_bytes: u64,
}

/// Tenant view of an instance (no node or address).
#[derive(Clone, Debug, Deserialize)]
pub struct ServiceInstance {
    pub id: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub healthy: Option<bool>,
    #[serde(default)]
    pub restarts: i64,
    #[serde(default)]
    pub started_at: Option<String>,
    #[serde(default)]
    pub memory_bytes: Option<u64>,
    #[serde(default)]
    pub last_exit: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct CronRun {
    #[serde(default)]
    pub scheduled_for: String,
    #[serde(default)]
    pub started_at: Option<String>,
    #[serde(default)]
    pub finished_at: Option<String>,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub exit_code: Option<i64>,
    #[serde(default)]
    pub trigger: String,
}

/// A disk of one of the project's own services, also one that none uses any more.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Disk {
    /// `<service>/<name>`, as in its backups.
    pub name: String,
    /// Its folder in the container that serves. `None`: none has it.
    pub path: Option<String>,
    /// `None` until its server has said it.
    pub bytes_used: Option<u64>,
    /// By what serves, or by the settings that the next deployment takes.
    pub in_use: bool,
    pub backed_up: bool,
    /// Since when its server is gone, and what was on it.
    pub lost_at: Option<String>,
}

/// What one environment runs of one service.
#[derive(Clone, Debug, Deserialize)]
pub struct ServiceRuntime {
    pub service_id: String,
    pub service_name: String,
    #[serde(default)]
    pub addon: Option<AddonRef>,
    #[serde(default)]
    pub kind: String,
    /// `container` or `static`.
    #[serde(default)]
    pub runtime: Option<String>,
    #[serde(default)]
    pub tier: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub status_message: Option<String>,
    #[serde(default)]
    pub deployment_id: Option<String>,
    #[serde(default)]
    pub image: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    /// It was only there to do its work, and that is done.
    #[serde(default)]
    pub ended: bool,
    #[serde(default)]
    pub internal_host: Option<String>,
    #[serde(default)]
    pub replicas: u32,
    #[serde(default)]
    pub resources: ServiceResources,
    #[serde(default)]
    pub sleep_after_s: Option<u64>,
    #[serde(default)]
    pub public: bool,
    #[serde(default)]
    pub config_stale: bool,
    #[serde(default)]
    pub instances: Vec<ServiceInstance>,
    #[serde(default)]
    pub last_request_at: Option<String>,
    #[serde(default)]
    pub schedule: Option<String>,
    #[serde(default)]
    pub next_run_at: Option<String>,
    #[serde(default)]
    pub last_run: Option<CronRun>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct DeploymentSource {
    /// `git`, `upload`, `images` or `deployment`.
    #[serde(rename = "type")]
    pub kind: String,
    /// `deployment`: the one whose images are reused.
    pub deployment_id: Option<String>,
    /// `deployment`: `promote`, `rollback` or `restart`.
    #[serde(rename = "kind")]
    pub reuse: Option<String>,
    /// `git` and `upload`: the compose file of the repository that it builds and runs (0.3.0).
    pub compose_file: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct DeploymentGit {
    pub repository: Option<String>,
    pub sha: Option<String>,
    pub branch: Option<String>,
    pub message: Option<String>,
    pub author: Option<String>,
    pub pull_request: Option<u64>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct DeploymentBuild {
    #[serde(default)]
    pub service_name: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub location: String,
    #[serde(default)]
    pub builder: Option<String>,
    #[serde(default)]
    pub image: Option<String>,
    #[serde(default)]
    pub image_bytes: Option<u64>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub reused: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct MigrationFinding {
    #[serde(default)]
    pub line: u64,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub statement: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct PlannedMigration {
    pub name: String,
    #[serde(default)]
    pub destructive: bool,
    #[serde(default = "yes")]
    pub transactional: bool,
    #[serde(default)]
    pub findings: Vec<MigrationFinding>,
}

fn yes() -> bool {
    true
}

/// Which migration files are pending and which statements are destructive.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct MigrationPlan {
    /// `None`: the environment has no database, so nothing will run.
    pub database_id: Option<String>,
    pub pending: Vec<PlannedMigration>,
    pub applied_count: u64,
    pub destructive: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ReleaseCommand {
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub service_name: String,
    #[serde(default)]
    pub state: String,
}

/// What a build found that the project needs beside its code, and what came of it.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct DeploymentNeeds {
    /// Variables that this deployment made.
    pub made: Vec<String>,
    /// PostgreSQL: `made` by it, or `there` already.
    pub database: Option<String>,
    pub disks: Vec<NeededDisk>,
    pub addons: Vec<NeededAddon>,
    pub variables: Vec<NeededVariable>,
    /// Of a build that failed: variables that builds do not see.
    pub build: Vec<String>,
}

/// A service that keeps its data in a file beside its code.
#[derive(Clone, Debug, Deserialize)]
pub struct NeededDisk {
    pub service_name: String,
    /// `None`: only the code knows where the file lies.
    #[serde(default)]
    pub path: Option<String>,
    /// What says where the file lies, name to value.
    #[serde(default)]
    pub variables: BTreeMap<String, String>,
    /// The deployment has given the service the disk.
    #[serde(default)]
    pub made: bool,
    /// The repository brings the file, and nothing in the code writes to it, as far as the build could see.
    #[serde(default)]
    pub only_read: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct NeededAddon {
    pub slug: String,
    /// The project's names, each with the part of the address that it takes.
    #[serde(default)]
    pub variables: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct NeededVariable {
    pub key: String,
}

/// Several apps where a build looked for the one of a service (0.3.0).
#[derive(Clone, Debug, Deserialize)]
pub struct DeploymentChoice {
    #[serde(default)]
    pub apps: Vec<FoundApp>,
    /// What can run in place of them.
    #[serde(default)]
    pub compose: Option<FoundCompose>,
}

/// A compose file that a build has found in the repository.
#[derive(Clone, Debug, Deserialize)]
pub struct FoundCompose {
    /// Its path there.
    pub file: String,
    #[serde(default)]
    pub services: Vec<FoundService>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct FoundService {
    pub name: String,
    /// `false`: behind a profile that is off, or only for developing.
    #[serde(default = "yes")]
    pub started: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct FoundApp {
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub root: String,
    #[serde(default)]
    pub framework: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Deployment {
    pub id: String,
    #[serde(default)]
    pub number: u64,
    /// The add-on that it is of, and not of the project's own services.
    #[serde(default)]
    pub addon: Option<AddonRef>,
    /// Of a preview's first one: the add-ons that it waits for, and then those that it went on without.
    #[serde(default)]
    pub awaited_addons: Option<Vec<AddonRef>>,
    /// `None`: nothing, not known yet, or a server older than 0.2.0.
    #[serde(default)]
    pub needs: Option<DeploymentNeeds>,
    #[serde(default)]
    pub choice: Option<DeploymentChoice>,
    #[serde(default)]
    pub project_id: String,
    #[serde(default)]
    pub environment_id: String,
    pub status: String,
    #[serde(default)]
    pub status_message: Option<String>,
    #[serde(default)]
    pub status_detail: Option<String>,
    #[serde(default)]
    pub source: DeploymentSource,
    #[serde(default)]
    pub trigger: String,
    #[serde(default)]
    pub git: Option<DeploymentGit>,
    #[serde(default)]
    pub builds: Vec<DeploymentBuild>,
    /// The plan; `None` until the deployment is planned.
    #[serde(default)]
    pub migrations: Option<MigrationPlan>,
    #[serde(default)]
    pub release_command: Option<ReleaseCommand>,
    #[serde(default)]
    pub approval_id: Option<String>,
    #[serde(default)]
    pub schema_newer: bool,
    #[serde(default)]
    pub created_by: Option<Actor>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub finished_at: Option<String>,
}

/// Where to `PUT` the source archive of an upload deployment.
#[derive(Clone, Deserialize)]
pub struct Upload {
    pub url: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub max_bytes: Option<u64>,
}

impl std::fmt::Debug for Upload {
    /// The URL is presigned: whoever has it can write the archive.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Upload").field("url", &"[redacted]").field("max_bytes", &self.max_bytes).finish_non_exhaustive()
    }
}

/// `201` of `POST /v1/environments/{id}/deployments`.
#[derive(Clone, Debug, Deserialize)]
pub struct DeploymentCreated {
    #[serde(flatten)]
    pub deployment: Deployment,
    #[serde(default)]
    pub upload: Option<Upload>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct MigrationResult {
    #[serde(default)]
    pub applied: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct AppliedMigration {
    pub name: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub applied_at: String,
    #[serde(default)]
    pub deployment_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct LogLine {
    #[serde(default)]
    pub ts: String,
    #[serde(default)]
    pub stream: String,
    #[serde(default)]
    pub service_name: Option<String>,
    #[serde(default)]
    pub deployment_id: Option<String>,
    #[serde(default)]
    pub line: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct LogPage {
    pub data: Vec<LogLine>,
    #[serde(default)]
    pub next_cursor: Option<String>,
    /// `false` when the scan budget ended before the whole time range was read.
    #[serde(default = "yes")]
    pub complete: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct DnsRecord {
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub purpose: String,
    #[serde(default)]
    pub found: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Domain {
    pub id: String,
    #[serde(default)]
    pub service_id: String,
    pub hostname: String,
    /// `default` (generated, cannot be deleted) or `custom`.
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub status_message: Option<String>,
    #[serde(default)]
    pub redirect_to: Option<String>,
    #[serde(default)]
    pub dns_records: Vec<DnsRecord>,
    #[serde(default)]
    pub certificate_expires_at: Option<String>,
    #[serde(default)]
    pub checked_at: Option<String>,
    #[serde(default)]
    pub created_at: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_daily_database_with_a_window_restores_to_a_time() {
        let backup = |v: serde_json::Value| serde_json::from_value::<DatabaseBackup>(v).unwrap();
        assert!(backup(json!({"mode": "daily", "pitr_days": null})).backup_only());
        assert!(backup(json!({"mode": "daily"})).backup_only(), "an older server sends no window");
        assert!(!backup(json!({"mode": "daily", "pitr_days": 7})).backup_only(), "self-hosted, cloud plans");
        assert!(!backup(json!({"mode": "pitr", "pitr_days": null})).backup_only());
    }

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

    #[test]
    fn deployment_parses_contract_shape() {
        let raw = json!({
            "id": "d", "number": 12, "project_id": "p", "environment_id": "e", "status": "awaiting_approval",
            "status_message": null, "status_detail": null,
            "source": {"type": "deployment", "deployment_id": "d0", "kind": "promote"},
            "trigger": "api", "git": {"repository": "acme/shop", "sha": null, "branch": "main",
                                      "message": null, "author": null, "pull_request": 7},
            "builds": [{"service_id": "s", "service_name": "web", "state": "succeeded", "location": "external",
                        "builder": "nextjs", "runtime": "container", "start": null,
                        "image": "r/p/web@sha256:aa", "image_bytes": 1048576, "duration_ms": 42000,
                        "reused": true, "strategy": null}],
            "migrations": {"database_id": "db", "applied_count": 3, "destructive": true, "pending": [
                {"name": "0004_drop.sql", "sha256": "x", "destructive": true, "transactional": false,
                 "findings": [{"line": 3, "kind": "drop", "statement": "DROP TABLE legacy"}]}]},
            "release_command": {"command": "npx prisma migrate deploy", "service_name": "api", "state": "pending"},
            "approval_id": "a", "schema_newer": false, "created_by": {"type": "token", "name": "ci"},
            "created_at": "2026-12-12T09:00:00Z", "started_at": null, "finished_at": null,
            "upload": {"url": "https://s3.example/put?sig=secret", "headers": {"content-type": "application/zstd"},
                       "max_bytes": 104857600, "expires_at": "2026-12-12T09:15:00Z"}
        });
        let created: DeploymentCreated = serde_json::from_value(raw).unwrap_or_else(|e| panic!("{e}"));
        let d = &created.deployment;
        assert_eq!((d.number, d.source.kind.as_str(), d.source.reuse.as_deref()), (12, "deployment", Some("promote")));
        assert_eq!(d.git.as_ref().and_then(|g| g.pull_request), Some(7));
        assert!(d.builds[0].reused);
        let plan = d.migrations.as_ref().unwrap();
        assert!(plan.destructive && !plan.pending[0].transactional);
        assert_eq!(plan.pending[0].findings[0].line, 3);
        let upload = created.upload.unwrap();
        assert_eq!(upload.max_bytes, Some(104_857_600));
        assert!(!format!("{upload:?}").contains("sig=secret"), "the presigned URL is not logged");
    }

    #[test]
    fn approval_subjects_for_compute() {
        let resource = |extra: Value| -> ApprovalResource {
            let mut raw = json!({"project_id": "p", "project_name": "shop", "environment_id": "e",
                                 "environment_name": "production", "environment_kind": "production"});
            raw.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            serde_json::from_value(raw).unwrap()
        };
        assert_eq!(resource(json!({"deployment_id": "d1"})).subject(), "deployment d1");
        assert_eq!(resource(json!({"service_id": "s1", "detail": "replicas 1 -> 3"})).subject(), "service s1");
        assert_eq!(resource(json!({"database_id": "db", "database_ref": "k3x9"})).subject(), "database k3x9");
    }

    #[test]
    fn a_workspace_money_approval_has_no_project() {
        let r: ApprovalResource = serde_json::from_value(json!({
            "project_id": null, "project_name": null, "environment_id": null, "environment_name": null,
            "environment_kind": null, "key": null, "detail": "credit 500 credit to user u1: goodwill"}))
        .unwrap();
        assert_eq!(r.place(), "workspace");
        assert_eq!(r.subject(), "credit 500 credit to user u1: goodwill");
    }

    #[test]
    fn runtime_and_meta_defaults() {
        let rt: ServiceRuntime =
            serde_json::from_value(json!({"service_id": "s", "service_name": "web"})).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((rt.replicas, rt.sleep_after_s, rt.url), (0, None, None));
        let meta: Meta = serde_json::from_value(json!({"version": "1", "setup_required": false,
            "features": ["projects", "compute"]}))
        .unwrap_or_else(|e| panic!("{e}"));
        assert!(meta.has("compute") && !meta.has("builds") && meta.registry_host.is_none());
        let page: LogPage = serde_json::from_value(json!({"data": [{"ts": "t", "stream": "stdout", "line": "x"}]}))
            .unwrap_or_else(|e| panic!("{e}"));
        assert!(page.complete && page.next_cursor.is_none());
    }
}
