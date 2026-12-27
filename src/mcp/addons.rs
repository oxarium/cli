//! MCP tools for add-ons, on the same checks and words as `addons`. None of them removes one: its data goes with it,
//! and only its name typed by a person confirms that.

use std::collections::BTreeMap;
use std::fmt;

use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use super::apps::{check_value, env_path, not_yet, pick};
use super::tools::{Backend, held};
use crate::api::addons::{Addon, AddonWish};
use crate::api::app_backups::Of;
use crate::api::apps::UpdateDisks;
use crate::api::{Change, Client, Json};
use crate::apps::source::Asked;
use crate::apps::{self, addons, backups};
use crate::error::{Error, Result};

const PRODUCTION: &str = "production";

/// What an agent gets of one.
const ADDON: [&str; 18] = [
    "id",
    "slug",
    "name",
    "title",
    "update",
    "variables",
    "names",
    "previews",
    "questions",
    "services",
    "volumes",
    "memory_mb",
    "deployment_id",
    "latest_deployment",
    "added_at",
    "added_by",
    "removed_at",
    "purge_at",
];

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct AddonsListArgs {
    /// Project id, slug or name. Default: the linked project.
    pub project: Option<String>,
    /// Environment name or id. Default: production.
    pub environment: Option<String>,
}

/// What every new preview gets.
#[derive(Clone, Copy, Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Previews {
    /// One like it, empty and with passwords of its own.
    Own,
    None,
}

/// The answers to what an add-on asks for, and what the project sees of it.
#[derive(Default, Deserialize, JsonSchema)]
pub struct WishArgs {
    /// Answers by name, e.g. {"MEMORY": "1gb"}. Only what the user said, never made up.
    pub values: Option<BTreeMap<String, String>>,
    /// Path of a .env file with answers: the way for secrets, which you then do not see.
    pub env_file: Option<String>,
    /// Other names for its variables in the project, e.g. {"REDIS_URL": "CACHE_URL"}.
    pub variables: Option<BTreeMap<String, String>>,
    /// Names that the project's code has for parts of its address, all of them, e.g. {"CACHE_HOST": "host"}. A part is
    /// host, port, user, password, name, url, direct_url or type:<word>. Default when adding: those that the code of
    /// the newest deployment reads. {} is none.
    pub names: Option<BTreeMap<String, String>>,
    /// What every new preview gets: "own", an empty one with passwords of its own (the default), or "none".
    pub previews: Option<Previews>,
}

impl fmt::Debug for WishArgs {
    /// Answers are secrets.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&String> = self.values.iter().flat_map(BTreeMap::keys).collect();
        f.debug_struct("WishArgs")
            .field("values", &names)
            .field("env_file", &self.env_file)
            .field("variables", &self.variables)
            .field("names", &self.names)
            .field("previews", &self.previews)
            .finish()
    }
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct AddonsAddArgs {
    /// Slug of an app of the store that has `gives` (apps_search with addons true), e.g. "redis".
    pub app: String,
    /// Its name in the project, which is the host where the services find it. Default: the slug, or e.g. redis-2.
    pub name: Option<String>,
    #[serde(flatten)]
    pub wish: WishArgs,
    /// Project id, slug or name. Default: the linked project.
    pub project: Option<String>,
    /// Environment name or id. Default: production. Previews get theirs when they are made.
    pub environment: Option<String>,
    /// Add nothing: only say what it would create, what it gives and what it needs. Default false.
    pub check: Option<bool>,
    /// Wait up to this many seconds (max 120) for it to run. Default 0.
    #[schemars(range(min = 0, max = 120))]
    pub wait_seconds: Option<u64>,
    /// Why this change is made; stored in the audit log.
    pub reason: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct AddonsUpdateArgs {
    /// Its name in the project, or its id, from addons_list.
    pub addon: String,
    #[serde(flatten)]
    pub wish: WishArgs,
    /// Deploy it once more, also when there is nothing newer. Default false.
    pub again: Option<bool>,
    /// Do not back up its disks before the update. Only when that backup fails and the user agrees. Default false.
    pub without_backup: Option<bool>,
    /// Start one whose disks went with a lost server with empty ones. Only when the user says so. Default false.
    pub empty_disks: Option<bool>,
    /// Project id, slug or name. Default: the linked project.
    pub project: Option<String>,
    /// Environment name or id. Default: production.
    pub environment: Option<String>,
    /// Wait up to this many seconds (max 120) for the deployment to finish or to be held. Default 0.
    #[schemars(range(min = 0, max = 120))]
    pub wait_seconds: Option<u64>,
    /// Why this change is made; stored in the audit log.
    pub reason: Option<String>,
}

impl WishArgs {
    /// Something is to be another way than it is.
    fn changes(&self) -> bool {
        let some = |given: &Option<BTreeMap<String, String>>| given.as_ref().is_some_and(|given| !given.is_empty());
        some(&self.values)
            || self.env_file.is_some()
            || some(&self.variables)
            || self.names.is_some()
            || self.previews.is_some()
    }

    fn answer(&self, asked: &mut Asked) -> Result<()> {
        let by_hand = self.values.iter().flatten().map(|(name, value)| (name.clone(), value.clone()));
        asked.answer(self.env_file.as_deref().map(env_path).transpose()?, by_hand)
    }

    fn wish(&self, name: Option<String>) -> AddonWish {
        let previews = self.previews.map(|previews| match previews {
            Previews::Own => "own".to_owned(),
            Previews::None => "none".to_owned(),
        });
        AddonWish { name, variables: self.variables.clone().unwrap_or_default(), names: self.names.clone(), previews }
    }
}

/// One of them for an agent, with how it is in words.
fn addon_value(addon: &Addon, raw: &Value) -> Value {
    let mut value = pick(raw, &ADDON);
    if let Some(object) = value.as_object_mut() {
        object.insert("state".to_owned(), json!(addons::state_text(addon)));
    }
    value
}

impl Backend {
    /// The id of the environment that somebody means: production, unless something else is said.
    fn environment_of_addons(&self, project: Option<&str>, environment: Option<&str>) -> Result<String> {
        Ok(self.target(project, environment.unwrap_or(PRODUCTION))?.1.id)
    }

    pub fn addons_list(&self, args: &AddonsListArgs) -> Result<Value> {
        let environment = self.environment_of_addons(args.project.as_deref(), args.environment.as_deref())?;
        let list = self.client()?.addons(&environment)?;
        let raws = list.raw.get("data").and_then(Value::as_array).into_iter().flatten();
        let data: Vec<Value> = list.value.data.iter().zip(raws).map(|(addon, raw)| addon_value(addon, raw)).collect();
        Ok(json!({ "data": data }))
    }

    pub fn addons_add(&self, args: &AddonsAddArgs) -> Result<Value> {
        let mut asked = Asked::app(&args.app);
        args.wish.answer(&mut asked)?;
        let wish = args.wish.wish(args.name.clone());
        let client = self.client()?;
        let environment = self.environment_of_addons(args.project.as_deref(), args.environment.as_deref())?;
        addons::addable(&apps::find(client, asked.source.slug.as_deref().unwrap_or_default())?.value)?;
        let check = client.check_addon(&environment, &asked.source, &wish)?;
        if args.check.unwrap_or(false) {
            let mut value = check_value(&check, &asked);
            value.insert("check".to_owned(), check.raw);
            return Ok(Value::Object(value));
        }
        if !check.value.errors.is_empty() {
            return Ok(not_yet(&check, &asked));
        }
        let added = asked.send(|source| client.add_addon(&environment, source, &wish, args.reason.as_deref()))?;
        match added {
            Change::Held(approval) => Ok(held(&approval)),
            Change::Applied(added) => {
                let newest = added.value.latest_deployment.as_ref().map(|newest| newest.id.clone());
                let mut value = self.addon_changed(client, &added, newest, args.wait_seconds, &asked.unused)?;
                value["next"] = json!(format!(
                    "The project's services have {} from their next start on: a deployment, or a restart by the user.",
                    addons::keys_text(&added.value)
                ));
                Ok(value)
            }
        }
    }

    pub fn addons_update(&self, args: &AddonsUpdateArgs) -> Result<Value> {
        let disks = UpdateDisks {
            without_backup: args.without_backup.unwrap_or(false),
            empty: args.empty_disks.unwrap_or(false),
        };
        let again = args.again.unwrap_or(false) || disks.empty;
        if args.wish.changes() && (again || disks.without_backup) {
            return Err(Error::invalid(
                "again, without_backup and empty_disks go with an update; changing values, variables, names or \
                 previews is a call of its own",
            ));
        }
        let mut asked = Asked::installed();
        args.wish.answer(&mut asked)?;
        let client = self.client()?;
        let environment = self.environment_of_addons(args.project.as_deref(), args.environment.as_deref())?;
        let addon = addons::find(client.addons(&environment)?, &args.addon, false)?;
        let reason = args.reason.as_deref();
        if args.wish.changes() {
            let AddonWish { variables, names, previews, .. } = args.wish.wish(None);
            let wish = AddonWish { previews, ..addons::renamed(&addon.value, variables, names)? };
            return match asked.send(|source| client.change_addon(&addon.value.id, source, &wish, reason))? {
                Change::Held(approval) => Ok(held(&approval)),
                Change::Applied(changed) => {
                    let newest = addons::new_deployment(&addon.value, &changed.value);
                    self.addon_changed(client, &changed, newest, args.wait_seconds, &asked.unused)
                }
            };
        }
        if addons::up_to_date(&addon.value) && !again {
            return Ok(json!({
                "status": "up_to_date",
                "applied": false,
                "message": "Nothing newer is known. `again` deploys it once more.",
                "addon": addon_value(&addon.value, &addon.raw),
            }));
        }
        let of = Of::Addon { id: addon.value.id.clone(), name: addon.value.name.clone() };
        let updated = client.update_addon(&addon.value.id, disks, reason).map_err(|e| backups::update_error(&of, e))?;
        self.settle(client, client.deployment(&updated.value.deployment_id)?, args.wait_seconds)
    }

    /// `newest`: the deployment that starts it with the change. Without one nothing restarts.
    fn addon_changed(
        &self,
        client: &Client,
        addon: &Json<Addon>,
        newest: Option<String>,
        wait_seconds: Option<u64>,
        unused: &[String],
    ) -> Result<Value> {
        let mut value = match newest {
            Some(id) => self.settle(client, client.deployment(&id)?, wait_seconds)?,
            None => json!({ "status": "ok", "applied": true, "message": "Nothing restarts." }),
        };
        value["addon"] = addon_value(&addon.value, &addon.raw);
        value["not_used"] = json!(unused);
        Ok(value)
    }
}
