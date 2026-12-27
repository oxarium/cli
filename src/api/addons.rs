//! Add-ons (`contract/addons.md`): what was added to an environment of a project from the catalogue, such as Redis or
//! MySQL, and what it gives to the project's own services.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::apps::{
    AppCheck, AppDeployment, AppSource, AppUpdate, AppVolume, GivenVariable, LOOKUP_TIMEOUT, OwnName, Question,
    UpdateDisks,
};
use super::databases::parse;
use super::models::{Actor, Items};
use super::url::id_segment;
use super::{Change, Client, Json, Method, RequestOptions};
use crate::error::{Error, Result};

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct AddonService {
    /// Its name in the project, and the host where the others reach it.
    pub service_name: String,
}

/// Its newest deployment, while that is not the one that serves.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct NewestDeployment {
    pub id: String,
    pub number: u64,
    pub status: String,
    pub status_message: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Addon {
    pub id: String,
    /// The app of the catalogue that it is.
    pub slug: String,
    /// Its name in the project.
    pub name: String,
    /// Its name in the catalogue.
    pub title: String,
    pub update: Option<AppUpdate>,
    pub variables: Vec<GivenVariable>,
    /// Beside them.
    pub names: Vec<OwnName>,
    /// `own`: every new preview gets one like it. `none`: it gets none.
    pub previews: String,
    /// What can be answered again. The default is what it has now.
    pub questions: Vec<Question>,
    pub services: Vec<AddonService>,
    pub volumes: Vec<AppVolume>,
    pub memory_mb: Option<u64>,
    /// The one that serves.
    pub deployment_id: Option<String>,
    pub latest_deployment: Option<NewestDeployment>,
    pub added_at: String,
    pub added_by: Option<Actor>,
    pub removed_at: Option<String>,
    /// Removed: until then it can come back.
    pub purge_at: Option<String>,
}

/// What somebody wants of it besides the answers.
#[derive(Clone, Debug, Default)]
pub struct AddonWish {
    /// Its name in the project. `None`: the first one that is free.
    pub name: Option<String>,
    /// What its variables are called in the project, by their names in the catalogue.
    pub variables: BTreeMap<String, String>,
    /// All the names that the project has for parts of its address, each with its part. `None`: those that the code of
    /// the newest deployment reads, or as they are.
    pub names: Option<BTreeMap<String, String>>,
    /// `own` or `none`.
    pub previews: Option<String>,
}

impl AddonWish {
    /// The request with what is there, and with the answers.
    pub fn body(&self, source: &AppSource) -> Map<String, Value> {
        let mut body = source.body();
        let variables = (!self.variables.is_empty()).then(|| json!(self.variables));
        for (key, value) in [
            ("name", self.name.as_ref().map(|name| json!(name))),
            ("variables", variables),
            ("names", self.names.as_ref().map(|names| json!(names))),
            ("previews", self.previews.as_ref().map(|previews| json!(previews))),
        ] {
            body.extend(value.map(|value| (key.to_owned(), value)));
        }
        body
    }
}

fn environment_path(environment_id: &str, rest: &str) -> Result<String> {
    Ok(format!("/v1/environments/{}/addons{rest}", id_segment("environment", environment_id)?))
}

pub(super) fn addon_path(addon_id: &str, rest: &str) -> Result<String> {
    Ok(format!("/v1/addons/{}{rest}", id_segment("add-on", addon_id)?))
}

/// The refusals that somebody meets who adds something, with what helps then.
fn not_added(error: Error) -> Error {
    error
        .with_hint_for("not_in_preview", "A new preview gets what production has: add it there.")
        .with_hint_for("addon_limit_reached", "Remove one that nobody needs, or give what is left to a new project.")
        .with_hint_for("name_taken", "Another name helps: --name (in a tool call: name).")
}

/// The server asks the registries about its images before it answers.
fn slowly(reason: Option<&str>) -> RequestOptions<'_> {
    RequestOptions { reason, timeout: Some(LOOKUP_TIMEOUT), ..RequestOptions::default() }
}

impl Client {
    /// What was added, by name. One that was removed is in it until its disks are deleted.
    pub fn addons(&self, environment_id: &str) -> Result<Json<Items<Addon>>> {
        self.get(&environment_path(environment_id, "")?).map_err(|e| {
            e.with_hint_for("not_found", "This server is older than add-ons. They come with an update of the server.")
        })
    }

    /// What adding it would create, and what it would give. Creates nothing.
    pub fn check_addon(&self, environment_id: &str, source: &AppSource, wish: &AddonWish) -> Result<Json<AppCheck>> {
        let body = Value::Object(wish.body(source));
        let path = environment_path(environment_id, "/check")?;
        parse(self.send_with(Method::Post, &path, Some(&body), &slowly(None)).map_err(not_added)?)
    }

    pub fn add_addon(
        &self,
        environment_id: &str,
        source: &AppSource,
        wish: &AddonWish,
        reason: Option<&str>,
    ) -> Result<Change<Json<Addon>>> {
        let body = Value::Object(wish.body(source));
        let path = environment_path(environment_id, "")?;
        self.change_json(Method::Post, &path, Some(&body), &slowly(reason)).map_err(not_added)
    }

    /// New answers restart it. Another name for a variable restarts nothing.
    pub fn change_addon(
        &self,
        addon_id: &str,
        source: &AppSource,
        wish: &AddonWish,
        reason: Option<&str>,
    ) -> Result<Change<Json<Addon>>> {
        let body = Value::Object(wish.body(source));
        self.change_json(Method::Patch, &addon_path(addon_id, "")?, Some(&body), &slowly(reason))
            .map_err(|e| e.with_hint_for("not_in_preview", "What previews get is said at the add-on of production."))
    }

    /// The catalogue's newest version. With nothing newer it is the same once more.
    pub fn update_addon(
        &self,
        addon_id: &str,
        disks: UpdateDisks,
        reason: Option<&str>,
    ) -> Result<Json<AppDeployment>> {
        let body = Value::Object(disks.body());
        parse(self.send_with(Method::Post, &addon_path(addon_id, "/update")?, Some(&body), &slowly(reason))?)
    }

    /// `name`: its own, as somebody has typed it.
    pub fn remove_addon(&self, addon_id: &str, name: &str, reason: Option<&str>) -> Result<Change<()>> {
        let body = json!({ "confirm_name": name });
        self.change_empty(Method::Delete, &addon_path(addon_id, "")?, Some(&body), reason)
    }

    pub fn recover_addon(&self, addon_id: &str, reason: Option<&str>) -> Result<Change<Json<Addon>>> {
        self.change_json(Method::Post, &addon_path(addon_id, "/recover")?, None, &slowly(reason))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_has_only_what_was_given() {
        let source = AppSource { slug: Some("redis".into()), ..AppSource::default() };
        assert_eq!(Value::Object(AddonWish::default().body(&source)), json!({"slug": "redis"}));
        let wish = AddonWish {
            name: Some("cache".into()),
            variables: [("REDIS_URL".to_owned(), "CACHE_URL".to_owned())].into(),
            names: Some([("CACHE_HOST".to_owned(), "host".to_owned())].into()),
            previews: Some("none".into()),
        };
        let source = AppSource { values: [("MEMORY".to_owned(), "1gb".to_owned())].into(), ..source };
        assert_eq!(
            Value::Object(wish.body(&source)),
            json!({"slug": "redis", "values": {"MEMORY": "1gb"}, "name": "cache", "previews": "none",
                   "variables": {"REDIS_URL": "CACHE_URL"}, "names": {"CACHE_HOST": "host"}})
        );
        // None of them is something else than not said.
        let none = AddonWish { names: Some(BTreeMap::new()), ..AddonWish::default() };
        assert_eq!(Value::Object(none.body(&AppSource::default())), json!({"names": {}}));
        assert_eq!(Value::Object(AddonWish::default().body(&AppSource::default())), json!({}));
        assert_eq!(
            Value::Object(UpdateDisks { empty: true, ..UpdateDisks::default() }.body()),
            json!({"empty_disks": true})
        );
    }

    #[test]
    fn paths_take_ids_only() {
        assert!(environment_path("production", "").is_err() && addon_path("redis", "/update").is_err());
        let id = "0193b5e0-7c1a-7d2e-9f00-0123456789ab";
        assert_eq!(environment_path(id, "/check").unwrap(), format!("/v1/environments/{id}/addons/check"));
        assert_eq!(addon_path(id, "/recover").unwrap(), format!("/v1/addons/{id}/recover"));
    }
}
