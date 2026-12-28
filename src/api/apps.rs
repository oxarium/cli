//! The app store (`contract/apps.md`): the catalogue, and compose files that run as projects of their own.

use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::databases::parse;
use super::models::{DeploymentCreated, Project};
use super::url::{app_slug, id_segment};
use super::{Client, Json, Method, RequestOptions};
use crate::brand;
use crate::error::{Error, Result};

/// The server asks the registries about the images of a file before it answers.
pub(super) const LOOKUP_TIMEOUT: Duration = Duration::from_secs(90);

/// An app of the catalogue, as the list has it.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct AppSummary {
    pub slug: String,
    pub name: String,
    pub description: String,
    pub category: String,
    pub tags: Vec<String>,
    /// What the whole app takes in normal use, without what Oxarium provides.
    pub memory_mb: Option<u64>,
    /// What Oxarium provides itself, such as `postgres`.
    pub managed: Vec<String>,
    /// The variables that a project gets when this is added to it. Empty: it cannot be added to one.
    pub gives: Vec<String>,
    /// It can be a project of its own. An older server does not say so: then every app can.
    pub alone: Option<bool>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct AppList {
    pub data: Vec<AppSummary>,
}

/// One app with everything about it. Its compose file stays in the raw JSON.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct App {
    #[serde(flatten)]
    pub summary: AppSummary,
    pub website: Option<String>,
    pub docs: Option<String>,
    pub source: Option<String>,
    pub updated_at: String,
    /// Its `oxarium.json`.
    pub settings: Value,
    /// Its images together, compressed.
    pub download_bytes: Option<u64>,
    pub questions: Vec<Question>,
}

/// Something the app asks before it is installed.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Question {
    /// The `${NAME}` of the compose file.
    pub name: String,
    pub label: String,
    /// `text`, `email`, `url`, `number`, `secret` or `choice`.
    #[serde(rename = "type")]
    pub kind: String,
    pub choices: Vec<String>,
    pub default: Option<String>,
    /// It may stay empty.
    pub optional: bool,
    /// Left empty, one is made.
    pub generated: bool,
}

/// A name that the file mentions with a default and that nobody has set.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct AppVariable {
    pub name: String,
    pub default: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct AppPort {
    /// Its name in the compose file.
    pub service: String,
    pub port: u16,
}

/// A note about the file, or what stands in the way of an install.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Finding {
    pub service: Option<String>,
    pub key: Option<String>,
    pub line: Option<u64>,
    pub column: Option<u64>,
    pub code: String,
    pub message: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct CheckedService {
    /// Its name in the project.
    pub name: String,
    pub compose_name: String,
    /// Of a built one the name that the file gives it, or nothing.
    pub image: String,
    /// It comes out of the project's repository.
    pub built: bool,
    /// It runs once to its end, and others wait for it.
    pub job: bool,
}

/// What runs once before a new version of a service starts, such as its migrations.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct AppRelease {
    /// Its name in the compose file.
    pub service: String,
    pub command: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct CheckedVolume {
    pub name: String,
    pub services: Vec<String>,
}

/// A Postgres of the file.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct AppDatabase {
    /// Its name in the compose file.
    pub service: String,
    /// A database on the Postgres that the workspace's apps share; otherwise the container of the file.
    pub shared: bool,
    /// Why it is not shared.
    pub reason: Option<String>,
}

/// A variable that something of the catalogue gives to the project that it was added to.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct GivenVariable {
    /// Its name in the catalogue.
    pub name: String,
    /// Its name in the project.
    pub key: String,
    /// Its value, with dots for every password in it.
    pub text: String,
}

/// A name that the project has for a part of the address of what was added to it: a variable beside those of the
/// catalogue.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct OwnName {
    pub key: String,
    /// `host`, `password`, `type:mysql` and the like.
    pub part: String,
    /// Its value, with dots for every password in it.
    pub text: String,
}

/// What an install would create, or adding something to a project.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct AppCheck {
    /// What it would be called in the project that it is added to. Empty: it is an app of its own.
    pub name: String,
    pub gives: Vec<GivenVariable>,
    pub names: Vec<OwnName>,
    pub services: Vec<CheckedService>,
    pub volumes: Vec<CheckedVolume>,
    pub databases: Vec<AppDatabase>,
    pub release: Vec<AppRelease>,
    /// The first is the app's address.
    pub web: Vec<AppPort>,
    /// What the web page of somebody's own file could be.
    pub web_choices: Vec<AppPort>,
    pub questions: Vec<Question>,
    pub variables: Vec<AppVariable>,
    pub notes: Vec<Finding>,
    pub errors: Vec<Finding>,
    pub memory_mb: Option<u64>,
    /// What the servers for apps have left.
    pub memory_free_mb: Option<u64>,
    pub download_bytes: Option<u64>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct AppInstalled {
    pub project: Project,
    pub deployment_id: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct AppDeployment {
    pub deployment_id: String,
}

/// A newer revision in the catalogue.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct AppUpdate {
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct AppAddress {
    pub service_name: String,
    /// `None` until the first deployment runs.
    pub url: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct AppVolume {
    pub name: String,
    pub service_names: Vec<String>,
    pub bytes_used: Option<u64>,
    /// False: the newest file no longer names it.
    pub in_use: bool,
}

/// The app that a project was installed from.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct ProjectApp {
    /// `None`: somebody's own file.
    pub slug: Option<String>,
    pub name: String,
    /// Where its file is in the project's repository.
    pub file: Option<String>,
    pub update: Option<AppUpdate>,
    pub installed_at: String,
    pub web: Vec<AppAddress>,
    pub volumes: Vec<AppVolume>,
    pub databases: Vec<AppDatabase>,
    pub variables: Vec<AppVariable>,
    pub notes: Vec<Finding>,
}

/// What an app is made from: one of the catalogue or somebody's own compose file, and what a person answered.
#[derive(Clone, Default)]
pub struct AppSource {
    pub slug: Option<String>,
    pub compose: Option<String>,
    /// The path of a compose file in the repository that is deployed.
    pub compose_file: Option<String>,
    /// The content of `oxarium.json`, for somebody's own file.
    pub settings: Option<Map<String, Value>>,
    /// `${NAME}` of the file → what stands for it.
    pub values: BTreeMap<String, String>,
    /// Compose service → whether Oxarium provides it.
    pub managed: BTreeMap<String, bool>,
}

impl fmt::Debug for AppSource {
    /// People keep passwords in compose files, and answers are secrets anyway.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&String> = self.values.keys().collect();
        let mut shown = f.debug_struct("AppSource");
        shown.field("slug", &self.slug).field("compose_file", &self.compose_file).field("values", &names);
        shown.finish_non_exhaustive()
    }
}

impl AppSource {
    /// The request with what is there.
    pub fn body(&self) -> Map<String, Value> {
        let mut body = Map::new();
        let mut put = |key: &str, value: Option<Value>| {
            if let Some(value) = value {
                body.insert(key.to_owned(), value);
            }
        };
        put("slug", self.slug.as_ref().map(|slug| json!(slug)));
        put("compose", self.compose.as_ref().map(|text| json!(text)));
        put("compose_file", self.compose_file.as_ref().map(|path| json!(path)));
        put("settings", self.settings.as_ref().map(|settings| json!(settings)));
        put("values", (!self.values.is_empty()).then(|| json!(self.values)));
        put("managed", (!self.managed.is_empty()).then(|| json!(self.managed)));
        body
    }
}

fn app_path(slug: &str) -> Result<String> {
    Ok(format!("/v1/apps/{}", app_slug(slug)?))
}

fn workspace_path(workspace_id: &str, rest: &str) -> Result<String> {
    Ok(format!("/v1/workspaces/{}/apps{rest}", id_segment("workspace", workspace_id)?))
}

pub(super) fn project_path(project_id: &str, rest: &str) -> Result<String> {
    Ok(format!("/v1/projects/{}/app{rest}", id_segment("project", project_id)?))
}

/// A project without an app answers `404` to everything about it.
pub(super) fn not_an_app(error: Error) -> Error {
    error.with_hint_for(
        "not_found",
        format!("This project was not installed as an app. `{} apps` lists what can be.", brand::BIN_NAME),
    )
}

/// What an update does about the app's disks.
#[derive(Clone, Copy, Debug, Default)]
pub struct UpdateDisks {
    /// They are not backed up first.
    pub without_backup: bool,
    /// Those that went with a lost server begin empty.
    pub empty: bool,
}

impl UpdateDisks {
    /// The request with what was asked for.
    pub(super) fn body(self) -> Map<String, Value> {
        let wanted = [("without_backup", self.without_backup), ("empty_disks", self.empty)];
        wanted.into_iter().filter(|(_, wanted)| *wanted).map(|(name, _)| (name.to_owned(), json!(true))).collect()
    }
}

impl Client {
    /// The catalogue. A server without an app store does not know the address.
    pub fn apps(&self) -> Result<Json<AppList>> {
        self.get("/v1/apps").map_err(|e| {
            e.with_hint_for(
                "not_found",
                "This server is older than the app store. It comes with an update of the server.",
            )
        })
    }

    pub fn app(&self, slug: &str) -> Result<Json<App>> {
        self.get(&app_path(slug)?)
    }

    /// What an install would create, or with a project an update of it. Creates nothing.
    pub fn check_app(
        &self,
        workspace_id: &str,
        source: &AppSource,
        project_id: Option<&str>,
    ) -> Result<Json<AppCheck>> {
        let mut body = source.body();
        if let Some(id) = project_id {
            body.insert("project_id".to_owned(), json!(id_segment("project", id)?));
        }
        self.post_slowly(&workspace_path(workspace_id, "/check")?, body, None)
    }

    /// The same for the compose file that the build of a deployment has found in its repository.
    pub fn check_found(&self, workspace_id: &str, deployment_id: &str, source: &AppSource) -> Result<Json<AppCheck>> {
        let mut body = source.body();
        // The deployment says which one it is.
        body.remove("compose_file");
        body.insert("deployment_id".to_owned(), json!(id_segment("deployment", deployment_id)?));
        self.post_slowly(&workspace_path(workspace_id, "/check")?, body, None)
    }

    /// Creates the project and its first deployment.
    pub fn install_app(
        &self,
        workspace_id: &str,
        source: &AppSource,
        name: &str,
        reason: Option<&str>,
    ) -> Result<Json<AppInstalled>> {
        let mut body = source.body();
        body.insert("name".to_owned(), json!(name));
        self.post_slowly(&workspace_path(workspace_id, "")?, body, reason)
    }

    /// The app that the project was installed from; `404` for every other project.
    pub fn project_app(&self, project_id: &str) -> Result<Json<ProjectApp>> {
        self.get(&project_path(project_id, "")?).map_err(not_an_app)
    }

    /// The catalogue's newest revision, or a changed file. Without either it is the same once more.
    pub fn update_app(
        &self,
        project_id: &str,
        source: &AppSource,
        disks: UpdateDisks,
        reason: Option<&str>,
    ) -> Result<Json<AppDeployment>> {
        let mut body = source.body();
        body.extend(disks.body());
        self.post_slowly(&project_path(project_id, "/update")?, body, reason)
    }

    /// A deployment whose source is a compose file, in a project that exists.
    pub fn deploy_compose(
        &self,
        environment_id: &str,
        request: Map<String, Value>,
        reason: Option<&str>,
    ) -> Result<Json<DeploymentCreated>> {
        let path = format!("/v1/environments/{}/deployments", id_segment("environment", environment_id)?);
        self.post_slowly(&path, request, reason)
    }

    fn post_slowly<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        body: Map<String, Value>,
        reason: Option<&str>,
    ) -> Result<Json<T>> {
        let options = RequestOptions { reason, timeout: Some(LOOKUP_TIMEOUT), ..RequestOptions::default() };
        parse(self.send_with(Method::Post, path, Some(&Value::Object(body)), &options)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_has_only_what_was_given() {
        assert_eq!(Value::Object(AppSource::default().body()), json!({}));
        let source = AppSource { slug: Some("umami".into()), ..AppSource::default() };
        assert_eq!(Value::Object(source.body()), json!({"slug": "umami"}));
        let own = AppSource {
            compose: Some("services: {}\n".into()),
            settings: json!({"web": []}).as_object().cloned(),
            values: [("DB_PASSWORD".to_owned(), "hunter2".to_owned())].into(),
            managed: [("db".to_owned(), false)].into(),
            ..AppSource::default()
        };
        assert_eq!(
            Value::Object(own.body()),
            json!({"compose": "services: {}\n", "settings": {"web": []}, "values": {"DB_PASSWORD": "hunter2"},
                   "managed": {"db": false}})
        );
        let shown = format!("{own:?}");
        assert!(shown.contains("DB_PASSWORD") && !shown.contains("hunter2") && !shown.contains("services:"), "{shown}");
    }

    #[test]
    fn answers_of_the_contract_are_read() {
        let app: App = serde_json::from_value(json!({
            "slug": "umami", "name": "Umami", "description": "Website statistics without cookies.",
            "category": "analytics", "tags": ["statistics"], "memory_mb": 300, "managed": ["postgres"],
            "logo_url": "/v1/apps/umami/logo?v=9c41d7e0a2b6", "revision": "3f2a", "translations": {},
            "website": "https://umami.is", "docs": null, "source": null, "updated_at": "2026-12-26T14:11:02Z",
            "compose": "services: {}\n", "settings": {"login": {"user": "admin"}}, "download_bytes": 191_000_000,
            "questions": [{"name": "TZ", "label": "Time zone", "type": "text", "choices": [], "default": "UTC",
                           "optional": false, "generated": false}]
        }))
        .unwrap();
        assert_eq!((app.summary.slug.as_str(), app.summary.memory_mb), ("umami", Some(300)));
        assert_eq!((app.questions[0].kind.as_str(), app.questions[0].default.as_deref()), ("text", Some("UTC")));
        assert_eq!(app.settings["login"]["user"], "admin");

        let check: AppCheck = serde_json::from_value(json!({
            "services": [{"name": "app", "compose_name": "app", "kind": "web", "image": "a/b:1", "job": false,
                          "waits_for": ["db"]}],
            "volumes": [{"name": "data", "services": ["app"]}],
            "databases": [{"service": "db", "type": "postgres", "shared": false, "reason": "databases_off"}],
            "web": [{"service": "app", "port": 3000}], "web_choices": [], "questions": [], "variables": [],
            "notes": [], "errors": [{"service": null, "key": "values.ADMIN_EMAIL", "line": null, "column": null,
                                     "code": "needs_answer", "message": "This needs an answer"}],
            "memory_mb": null, "memory_free_mb": 1204, "download_bytes": null
        }))
        .unwrap();
        assert_eq!((check.web[0].port, check.memory_mb, check.memory_free_mb), (3000, None, Some(1204)));
        assert_eq!(check.errors[0].key.as_deref(), Some("values.ADMIN_EMAIL"));
    }

    #[test]
    fn paths_take_ids_and_slugs_only() {
        assert_eq!(app_path("uptime-kuma").unwrap(), "/v1/apps/uptime-kuma");
        assert!(app_path("../projects").is_err() && app_path("Umami").is_err());
        assert!(workspace_path("acme", "/check").is_err() && project_path("shop", "").is_err());
        let id = "0193b5e0-7c1a-7d2e-9f00-0123456789ab";
        assert_eq!(workspace_path(id, "/check").unwrap(), format!("/v1/workspaces/{id}/apps/check"));
        assert_eq!(project_path(id, "/update").unwrap(), format!("/v1/projects/{id}/app/update"));
    }
}
