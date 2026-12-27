//! MCP tools of the app store, on the same files, answers and checks as the command `apps`.
//!
//! No result has a secret in it: neither an answer that was sent, nor how to sign in to an app the first time, which only
//! the console shows to a person. An answer can come from a `.env` file, so that the agent never sees it.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;

use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::tools::Backend;
use crate::api::app_backups::Of;
use crate::api::apps::{AppCheck, ProjectApp, UpdateDisks};
use crate::api::{Client, Json};
use crate::apps::source::Asked;
use crate::apps::{self, Update, addons, backups};
use crate::context::project_page;
use crate::error::{Error, Result};

/// Apps that `apps_search` returns by default, and at most.
const SEARCH_DEFAULT: u32 = 20;
const SEARCH_MAX: u32 = 50;

/// What an agent gets of an app: without its compose file, its logo and its other languages.
const IN_A_LIST: [&str; 9] =
    ["slug", "name", "description", "category", "tags", "memory_mb", "managed", "gives", "alone"];
const IN_FULL: [&str; 16] = [
    "slug",
    "name",
    "description",
    "category",
    "tags",
    "memory_mb",
    "managed",
    "gives",
    "alone",
    "website",
    "docs",
    "source",
    "download_bytes",
    "revision",
    "updated_at",
    "questions",
];
const INSTALLED: [&str; 10] =
    ["slug", "name", "revision", "update", "installed_at", "web", "volumes", "databases", "variables", "notes"];

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct AppsSearchArgs {
    /// Words to look for in names, descriptions and tags. Default: every app.
    pub query: Option<String>,
    /// Only this category, one of `categories` in the result.
    pub category: Option<String>,
    /// Only what can be added to a project that exists (addons_add), such as Redis or MySQL. Default false.
    pub addons: Option<bool>,
    /// The slug of one app: returns that app with the questions it asks.
    pub app: Option<String>,
    /// Maximum apps to return (1-50, default 20).
    #[schemars(range(min = 1, max = 50))]
    pub limit: Option<u32>,
}

/// A compose file, and the answers to what an app asks for.
#[derive(Default, Deserialize, JsonSchema)]
pub struct FileArgs {
    /// Text of a compose file. Prefer compose_file when the file is on this machine.
    pub compose: Option<String>,
    /// Path of a compose file (.yml, .yaml) or of its directory. An oxarium.json beside it is used too.
    pub compose_file: Option<String>,
    /// With a compose file: the content of its oxarium.json, instead of the one beside it.
    pub settings: Option<Map<String, Value>>,
    /// With a compose file: service and port of the web page, e.g. "app:3000", when `needs` asks for it.
    pub web: Option<String>,
    /// Answers by name, e.g. {"ADMIN_EMAIL": "ana@example.com"}. Only what the user said, never made up.
    pub values: Option<BTreeMap<String, String>>,
    /// Path of a .env file with answers: the way for secrets, which you then do not see.
    pub env_file: Option<String>,
}

impl fmt::Debug for FileArgs {
    /// Answers are secrets, and compose files have them inside.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&String> = self.values.iter().flat_map(BTreeMap::keys).collect();
        f.debug_struct("FileArgs")
            .field("compose_file", &self.compose_file)
            .field("web", &self.web)
            .field("values", &names)
            .field("env_file", &self.env_file)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct AppsCheckArgs {
    /// Slug of an app of the store. Leave it out with a compose file.
    pub app: Option<String>,
    #[serde(flatten)]
    pub file: FileArgs,
    /// Postgres services to run as containers of their own instead of on the one that the apps share.
    pub own_databases: Option<Vec<String>>,
    /// Look at an update of this project's app instead: id, slug or name. With nothing else: the linked project.
    pub project: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct AppsInstallArgs {
    /// Slug of an app of the store. Leave it out with a compose file.
    pub app: Option<String>,
    #[serde(flatten)]
    pub file: FileArgs,
    /// Postgres services to run as containers of their own instead of on the one that the apps share.
    pub own_databases: Option<Vec<String>>,
    /// Name of the new project (1-60 characters). Default: the app's name.
    pub name: Option<String>,
    /// Wait up to this many seconds (max 120) for the deployment to finish or to be held. Default 0.
    #[schemars(range(min = 0, max = 120))]
    pub wait_seconds: Option<u64>,
    /// Why this change is made; stored in the audit log.
    pub reason: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct AppsUpdateArgs {
    /// Project id, slug or name. Default: the linked project.
    pub project: Option<String>,
    #[serde(flatten)]
    pub file: FileArgs,
    /// Deploy it once more, also when there is nothing newer (e.g. after a failed install). Default false.
    pub again: Option<bool>,
    /// Do not back up the app first. Only when that backup fails and the user agrees. Default false.
    pub without_backup: Option<bool>,
    /// Start an app whose disks went with a lost server with empty ones. Only when the user says so. Default false.
    pub empty_disks: Option<bool>,
    /// Wait up to this many seconds (max 120) for the deployment to finish or to be held. Default 0.
    #[schemars(range(min = 0, max = 120))]
    pub wait_seconds: Option<u64>,
    /// Why this change is made; stored in the audit log.
    pub reason: Option<String>,
}

impl FileArgs {
    fn asked(&self, app: Option<&str>, own_databases: Option<&[String]>) -> Result<Asked> {
        let mut asked = match (app, &self.compose, &self.compose_file) {
            (Some(app), None, None) => Asked::app(app),
            (None, Some(text), None) => Asked::text(text.clone())?,
            (None, None, Some(path)) => Asked::file(compose_path(path)?, None)?,
            (None, None, None) => Asked::installed(),
            _ => return Err(Error::invalid("pass one of app, compose and compose_file")),
        };
        if asked.source.compose.is_none() && (self.settings.is_some() || self.web.is_some()) {
            return Err(Error::invalid("settings and web go with a compose file"));
        }
        if let Some(settings) = &self.settings {
            asked.source.settings = Some(settings.clone());
        }
        if let Some(web) = &self.web {
            asked.web(web)?;
        }
        let by_hand = self.values.iter().flatten().map(|(name, value)| (name.clone(), value.clone()));
        asked.answer(self.env_file.as_deref().map(env_path).transpose()?, by_hand)?;
        for service in own_databases.unwrap_or_default() {
            asked.own_database(service);
        }
        Ok(asked)
    }
}

/// An agent may name any file of this machine. Only what looks like a compose file is read and sent; stdin is the
/// protocol's.
fn compose_path(path: &str) -> Result<&Path> {
    let file = Path::new(path);
    let extension = file.extension().and_then(|e| e.to_str()).unwrap_or_default();
    if path != "-" && (file.is_dir() || extension.eq_ignore_ascii_case("yml") || extension.eq_ignore_ascii_case("yaml"))
    {
        return Ok(file);
    }
    Err(Error::invalid("compose_file takes a .yml or .yaml file, or a directory that has one"))
}

pub(super) fn env_path(path: &str) -> Result<&Path> {
    let file = Path::new(path);
    let name = file.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    if name.starts_with(".env") || name.ends_with(".env") {
        return Ok(file);
    }
    Err(Error::invalid("env_file takes a file whose name begins or ends with .env"))
}

/// The object with these keys only.
pub(super) fn pick(raw: &Value, keys: &[&str]) -> Value {
    let of = |key: &&str| raw.get(*key).map(|value| ((*key).to_owned(), value.clone()));
    Value::Object(keys.iter().filter_map(of).collect())
}

/// What a check found: `summary` is for the user, and `needs` has what only the user can say.
pub(super) fn check_value(check: &Json<AppCheck>, asked: &Asked) -> Map<String, Value> {
    let found = &check.value;
    let mut needs: Vec<Value> = apps::needed(found)
        .into_iter()
        .map(|needed| {
            let question = needed.question;
            json!({ "name": question.name, "label": question.label, "type": question.kind,
                    "choices": question.choices, "message": needed.message })
        })
        .collect();
    if let Some(choices) = apps::web_open(found) {
        let choices: Vec<String> = choices.iter().map(|c| format!("{}:{}", c.service, c.port)).collect();
        needs.push(
            json!({ "name": "web", "choices": choices, "message": "Which service is the web page? Pass `web`." }),
        );
    }
    let mut summary = apps::plan_lines(found, &asked.file);
    summary.extend(apps::open_lines(found, &asked.file));
    let mut value = Map::new();
    value.insert("installable".to_owned(), json!(found.errors.is_empty()));
    value.insert("summary".to_owned(), json!(summary));
    if !needs.is_empty() {
        value.insert("needs".to_owned(), json!(needs));
        value.insert(
            "message".to_owned(),
            json!(
                "Ask the user for everything in `needs` and make nothing up. Secrets: have them written into a .env \
                   file by the user and pass env_file."
            ),
        );
    }
    value
}

/// Nothing was made, because something stands in the way.
pub(super) fn not_yet(check: &Json<AppCheck>, asked: &Asked) -> Value {
    let status = if apps::only_answers_missing(&check.value) { "needs_answers" } else { "refused" };
    let mut value = check_value(check, asked);
    value.insert("status".to_owned(), json!(status));
    value.insert("applied".to_owned(), json!(false));
    Value::Object(value)
}

impl Backend {
    pub fn apps_search(&self, args: &AppsSearchArgs) -> Result<Value> {
        let client = self.client()?;
        if let Some(slug) = &args.app {
            let app = apps::find(client, &slug.trim().to_ascii_lowercase())?;
            return Ok(pick(&app.raw, &IN_FULL));
        }
        let all = client.apps()?;
        let categories: BTreeSet<String> = all.value.data.iter().map(|app| app.category.clone()).collect();
        let words: Vec<String> = args.query.iter().cloned().collect();
        let found = apps::search(all, &words, args.category.as_deref(), args.addons.unwrap_or(false));
        let limit = args.limit.unwrap_or(SEARCH_DEFAULT).clamp(1, SEARCH_MAX);
        let raws = found.raw.get("data").and_then(Value::as_array).into_iter().flatten();
        let data: Vec<Value> = raws.take(limit as usize).map(|app| pick(app, &IN_A_LIST)).collect();
        Ok(json!({ "total": found.value.data.len(), "data": data, "categories": categories }))
    }

    pub fn apps_check(&self, args: &AppsCheckArgs) -> Result<Value> {
        let asked = args.file.asked(args.app.as_deref(), args.own_databases.as_deref())?;
        let client = self.client()?;
        let new = asked.source.slug.is_some() || asked.source.compose.is_some();
        if new && args.project.is_none() {
            let workspace = self.resolver()?.workspace(None)?;
            let check = client.check_app(&workspace.id, &asked.source, None)?;
            let mut value = check_value(&check, &asked);
            value.insert("check".to_owned(), check.raw);
            return Ok(Value::Object(value));
        }
        if args.app.is_some() {
            return Err(Error::invalid("a project keeps its app: pass either app or project"));
        }
        let project = self.project(args.project.as_deref())?;
        let current = client.project_app(&project.id)?;
        let installed = pick(&current.raw, &INSTALLED);
        // For an own file without its text there is nothing to compare: the app itself is the answer.
        let update = match apps::update(&current.value, &asked, false) {
            Ok(Update::UpToDate) => return Ok(json!({ "app": installed, "message": "It is up to date." })),
            Ok(update) => update,
            Err(e) => return Ok(json!({ "app": installed, "message": e.to_string() })),
        };
        let mut value = Map::new();
        if let Some(check) = check_update(client, &project.id, &update, &asked)? {
            value = check_value(&check, &asked);
            value.insert("check".to_owned(), check.raw);
        }
        value.insert("app".to_owned(), installed);
        Ok(Value::Object(value))
    }

    pub fn apps_install(&self, args: &AppsInstallArgs) -> Result<Value> {
        let mut asked = args.file.asked(args.app.as_deref(), args.own_databases.as_deref())?;
        if asked.source.slug.is_none() && asked.source.compose.is_none() {
            return Err(Error::invalid("pass app, compose or compose_file"));
        }
        let client = self.client()?;
        let app = asked.source.slug.as_deref().map(|slug| apps::find(client, slug)).transpose()?;
        if let Some(app) = &app {
            addons::installable(&app.value)?;
        }
        let name = args.name.clone().or_else(|| app.map(|app| app.value.summary.name)).or_else(|| asked.project_name());
        let name = name.ok_or_else(|| Error::invalid("pass `name`: nothing says how the project is called"))?;
        let workspace = self.resolver()?.workspace(None)?;
        let check = client.check_app(&workspace.id, &asked.source, None)?;
        if !check.value.errors.is_empty() {
            return Ok(not_yet(&check, &asked));
        }
        let created = asked.send(|source| client.install_app(&workspace.id, source, &name, args.reason.as_deref()))?;
        let deployment = client.deployment(&created.value.deployment_id)?;
        let mut value = self.settle(client, deployment, args.wait_seconds)?;
        if let Some(object) = value.as_object_mut() {
            object.insert("project".to_owned(), created.raw.get("project").cloned().unwrap_or_default());
            object.insert("app_page".to_owned(), json!(project_page(client, &created.value.project)));
            object.insert("not_used".to_owned(), json!(asked.unused));
        }
        Ok(value)
    }

    pub fn apps_update(&self, args: &AppsUpdateArgs) -> Result<Value> {
        let mut asked = args.file.asked(None, None)?;
        let project = self.project(args.project.as_deref())?;
        let client = self.client()?;
        let current: Json<ProjectApp> = client.project_app(&project.id)?;
        let disks = UpdateDisks {
            without_backup: args.without_backup.unwrap_or(false),
            empty: args.empty_disks.unwrap_or(false),
        };
        let update = apps::update(&current.value, &asked, args.again.unwrap_or(false) || disks.empty)?;
        if update == Update::UpToDate {
            return Ok(json!({
                "status": "up_to_date",
                "applied": false,
                "message": "Nothing newer is known. `again` deploys it once more.",
                "app": pick(&current.raw, &INSTALLED),
            }));
        }
        if let Some(check) = check_update(client, &project.id, &update, &asked)?
            && !check.value.errors.is_empty()
        {
            return Ok(not_yet(&check, &asked));
        }
        let updated = asked
            .send(|source| client.update_app(&project.id, source, disks, args.reason.as_deref()))
            .map_err(|e| backups::update_error(&Of::App { project_id: project.id.clone() }, e))?;
        let deployment = client.deployment(&updated.value.deployment_id)?;
        let mut value = self.settle(client, deployment, args.wait_seconds)?;
        if let Some(object) = value.as_object_mut() {
            object.insert("not_used".to_owned(), json!(asked.unused));
        }
        Ok(value)
    }
}

/// What the update would create. `None`: only the server has the text of the file.
fn check_update(client: &Client, project_id: &str, update: &Update, asked: &Asked) -> Result<Option<Json<AppCheck>>> {
    if *update == Update::Same {
        return Ok(None);
    }
    let workspace_id = client.project(project_id)?.value.workspace_id;
    client.check_app(&workspace_id, &update.source(&asked.source), Some(project_id)).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_never_show_an_answer() {
        let args: AppsInstallArgs = serde_json::from_value(json!({
            "compose": "services: {a: {environment: {P: hunter1}}}", "values": {"DB_PASSWORD": "hunter2"},
            "settings": {"login": {"password": "hunter3"}}, "name": "Shop", "wait_seconds": 5
        }))
        .unwrap();
        let shown = format!("{args:?}");
        assert!(shown.contains("DB_PASSWORD") && !shown.contains("hunter"), "{shown}");
        let asked = args.file.asked(None, None).unwrap();
        assert_eq!(asked.source.values["DB_PASSWORD"], "hunter2");
        assert_eq!((args.name.as_deref(), args.wait_seconds), (Some("Shop"), Some(5)));
    }

    #[test]
    fn only_files_that_belong_to_an_app_are_read() {
        let dir = tempfile::tempdir().unwrap();
        for ok in ["docker-compose.yml", "/srv/x/compose.YAML", dir.path().to_str().unwrap()] {
            assert!(compose_path(ok).is_ok(), "{ok}");
        }
        for bad in ["-", "", "/home/ana/.ssh/id_ed25519", "notes.txt"] {
            assert!(compose_path(bad).is_err(), "{bad}");
        }
        for ok in [".env", ".env.production", "/srv/umami.env"] {
            assert!(env_path(ok).is_ok(), "{ok}");
        }
        for bad in ["-", "", "/home/ana/.aws/credentials", "/etc/environment", ".."] {
            assert!(env_path(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn one_source_at_a_time() {
        let args = |value: Value| -> AppsCheckArgs { serde_json::from_value(value).unwrap() };
        for bad in [
            json!({"app": "umami", "compose": "services: {}"}),
            json!({"compose": "services: {}", "compose_file": "compose.yml"}),
            json!({"app": "umami", "web": "app:3000"}),
            json!({"settings": {}}),
        ] {
            let args = args(bad.clone());
            assert!(args.file.asked(args.app.as_deref(), None).is_err(), "{bad}");
        }
        let args = args(json!({"app": "Umami", "own_databases": ["db"]}));
        let asked = args.file.asked(args.app.as_deref(), args.own_databases.as_deref()).unwrap();
        assert_eq!(Value::Object(asked.source.body()), json!({"slug": "umami", "managed": {"db": false}}));
    }

    #[test]
    fn a_check_says_what_only_the_user_knows() {
        let raw = json!({
            "services": [{"compose_name": "app", "image": "a/b:1", "job": false}],
            "questions": [{"name": "ADMIN_EMAIL", "label": "First account", "type": "email"}],
            "web_choices": [{"service": "app", "port": 80}, {"service": "app", "port": 81}],
            "errors": [{"key": "values.ADMIN_EMAIL", "code": "needs_answer", "message": "This needs an answer"},
                       {"key": "web", "code": "needs_answer", "message": "Which one?"}]
        });
        let check = Json { value: serde_json::from_value(raw.clone()).unwrap(), raw };
        let value = not_yet(&check, &Asked::installed());
        assert_eq!((&value["status"], &value["applied"]), (&json!("needs_answers"), &json!(false)));
        assert_eq!(value["needs"][0]["name"], "ADMIN_EMAIL");
        assert_eq!(value["needs"][1]["choices"], json!(["app:80", "app:81"]));
        assert_eq!(value["installable"], false);
    }
}
