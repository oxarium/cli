//! What the commands and the MCP tools of add-ons share: which one somebody means, and the words for how it is.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::api::Json;
use crate::api::addons::{Addon, AddonWish};
use crate::api::apps::{App, GivenVariable, OwnName, Question};
use crate::api::models::Items;
use crate::api::url::{KEY_RULE, is_valid_key};
use crate::brand::BIN_NAME;
use crate::error::{Error, Result};
use crate::output::{format_bytes, short_time};
use crate::sanitize::display;

/// The one that is called so in the project, or that has this id. A name is free again when its add-on was removed:
/// `removed` says which of the two somebody means when both are there.
pub fn find(list: Json<Items<Addon>>, name: &str, removed: bool) -> Result<Json<Addon>> {
    let name = name.trim();
    let Json { value: Items { data }, mut raw } = list;
    let meant = |addon: &Addon| addon.name == name || addon.id.eq_ignore_ascii_case(name);
    // Of several that were removed, the last one.
    let rank = |addon: &Addon| (addon.removed_at.is_some() == removed, addon.removed_at.clone());
    let found = (0..data.len()).filter(|n| meant(&data[*n])).max_by_key(|n| rank(&data[*n]));
    let Some(at) = found else {
        let names: Vec<&str> = data.iter().filter(|a| a.removed_at.is_none()).map(|a| a.name.as_str()).collect();
        let names = if names.is_empty() { "none".to_owned() } else { display(&names.join(", ")) };
        return Err(Error::not_found(format!("add-on {name:?} not found in this environment (add-ons: {names})")));
    };
    let raw = raw.get_mut("data").and_then(|data| data.get_mut(at)).map(Value::take).unwrap_or_default();
    let value = data.into_iter().nth(at).unwrap_or_default();
    Ok(Json { value, raw })
}

/// The name of a variable, and what `fits` beside it, as `argument` takes them.
fn pairs(
    argument: &str,
    form: &str,
    arguments: &[String],
    fits: impl Fn(&str) -> bool,
) -> Result<BTreeMap<String, String>> {
    let pair = |(n, text): (usize, &String)| {
        let pair = text.split_once('=').map(|(variable, other)| (variable.trim(), other.trim()));
        match pair.filter(|(variable, other)| is_valid_key(variable) && fits(other)) {
            Some((variable, other)) => Ok((variable.to_owned(), other.to_owned())),
            None => Err(Error::usage(format!("{argument} takes {form}, and number {} is none: {KEY_RULE}", n + 1))),
        }
    };
    arguments.iter().enumerate().map(pair).collect()
}

/// Other names for variables: `REDIS_URL=CACHE_URL`.
pub fn names(argument: &str, arguments: &[String]) -> Result<BTreeMap<String, String>> {
    pairs(argument, "VARIABLE=NAME, such as REDIS_URL=CACHE_URL", arguments, is_valid_key)
}

/// Names of the project's own for parts of the address: `CACHE_HOST=host`. Which parts there are is said by the server.
pub fn parts(argument: &str, arguments: &[String]) -> Result<BTreeMap<String, String>> {
    let word = |part: &str| !part.is_empty() && !part.contains(char::is_whitespace);
    pairs(argument, "NAME=PART, such as CACHE_HOST=host", arguments, word)
}

/// Other names for what it gives, by the name in the catalogue or by the one that somebody reads in this project.
/// `names`: all of the project's own, when they were said.
pub fn renamed(
    addon: &Addon,
    wished: BTreeMap<String, String>,
    names: Option<BTreeMap<String, String>>,
) -> Result<AddonWish> {
    let mut wish = AddonWish { names, ..AddonWish::default() };
    let mut own = BTreeMap::new();
    for (said, name) in wished {
        let variables = || addon.variables.iter();
        let known = variables().find(|v| v.name == said).or_else(|| variables().find(|v| v.key == said));
        if let Some(variable) = known {
            wish.variables.insert(variable.name.clone(), name);
        } else if !addon.names.iter().any(|one| one.key == said) {
            let (called, gives) = (display(&addon.name), keys_text(addon));
            return Err(Error::invalid(format!("{called} gives no variable {said}, only {gives}")));
        } else if wish.names.is_some() {
            return Err(Error::invalid(format!(
                "{said} is one of the project's own names, and all of those were said: name it there"
            )));
        } else {
            own.insert(said, name);
        }
    }
    if !own.is_empty() {
        // The server takes all of them at once.
        let names = addon.names.iter().map(|one| (own.get(&one.key).unwrap_or(&one.key).clone(), one.part.clone()));
        wish.names = Some(names.collect());
    }
    Ok(wish)
}

/// Whether an app of the catalogue can be a project of its own. What has no page of its own is there for others.
pub fn installable(app: &App) -> Result<()> {
    if app.summary.alone != Some(false) {
        return Ok(());
    }
    let slug = display(&app.summary.slug);
    Err(Error::invalid(format!(
        "{slug} has no page of its own. It goes into a project that exists: `{BIN_NAME} addons add {slug}`"
    )))
}

/// Whether one can be added to a project.
pub fn addable(app: &App) -> Result<()> {
    if !app.summary.gives.is_empty() {
        return Ok(());
    }
    let slug = display(&app.summary.slug);
    Err(Error::invalid(format!(
        "{slug} is an app of its own, and gives a project nothing: `{BIN_NAME} apps install {slug}`"
    )))
}

/// Every variable that the project has from it: `REDIS_URL, CACHE_HOST`.
pub fn keys_text(addon: &Addon) -> String {
    let variables = addon.variables.iter().map(|variable| variable.key.as_str());
    display(&variables.chain(addon.names.iter().map(|name| name.key.as_str())).collect::<Vec<_>>().join(", "))
}

/// `REDIS_URL  redis://default:••••••••@redis:6379`.
fn given_text(variable: &GivenVariable) -> String {
    let of = if variable.key == variable.name { String::new() } else { format!(" (its {})", variable.name) };
    display(&format!("{}{of}  {}", variable.key, variable.text))
}

/// `CACHE_HOST (its host)  redis`.
fn own_text(name: &OwnName) -> String {
    let part = name.part.split(':').next().unwrap_or_default();
    display(&format!("{} (its {part})  {}", name.key, name.text))
}

/// All that it gives, a line for each: the variables of the catalogue, and the names that the project has.
pub fn given_lines(variables: &[GivenVariable], names: &[OwnName]) -> Vec<String> {
    let all = variables.iter().map(given_text).chain(names.iter().map(own_text));
    all.map(|text| format!("gives      {text}")).collect()
}

/// The project's services read their variables when they start.
pub fn from_the_next_start(addon: &Addon) -> String {
    format!(
        "The project's services have {} from their next start on: `{BIN_NAME} services restart`, or the next \
         deployment.",
        keys_text(addon)
    )
}

/// `runs`, `not running yet; deployment #1: releasing`.
pub fn state_text(addon: &Addon) -> String {
    if addon.removed_at.is_some() {
        return "removed".to_owned();
    }
    let state = if addon.deployment_id.is_some() { "runs" } else { "not running yet" };
    let Some(newest) = &addon.latest_deployment else { return state.to_owned() };
    let message = newest.status_message.as_deref().map(|message| format!(" ({message})")).unwrap_or_default();
    format!("{state}; deployment #{}: {}{message}", newest.number, newest.status)
}

pub const COLUMNS: [&str; 6] = ["add-on", "app", "gives", "memory", "newer version", "state"];

pub fn row(addon: &Addon) -> Vec<String> {
    vec![
        addon.name.clone(),
        addon.title.clone(),
        keys_text(addon),
        memory_text(addon),
        addon.update.as_ref().map(|update| short_time(&update.updated_at)).unwrap_or_default(),
        state_text(addon),
    ]
}

fn memory_text(addon: &Addon) -> String {
    addon.memory_mb.map(|mb| format!("{mb} MB")).unwrap_or_default()
}

/// An update has nothing to bring. One that was removed is not up to date: the server says what it is.
pub fn up_to_date(addon: &Addon) -> bool {
    addon.update.is_none() && addon.removed_at.is_none()
}

/// The deployment that a change has made. What it has already is no change, and what only previews get or another name
/// for a variable restarts nothing.
pub fn new_deployment(before: &Addon, after: &Addon) -> Option<String> {
    let id = |addon: &Addon| addon.latest_deployment.as_ref().map(|newest| newest.id.clone());
    id(after).filter(|new| id(before).as_ref() != Some(new))
}

/// Those that can come back, a line for each.
pub fn removed_notes(addons: &[Addon]) -> Vec<String> {
    let gone = addons.iter().filter_map(|addon| Some((addon, addon.purge_at.as_deref()?)));
    gone.map(|(addon, until)| {
        let name = display(&addon.name);
        format!("{name} was removed, and its disks are deleted at {} (UTC): {}", short_time(until), bring_back(&name))
    })
    .collect()
}

fn bring_back(name: &str) -> String {
    format!("`{BIN_NAME} addons recover {name}` brings it back.")
}

pub fn fields(addon: &Addon) -> Vec<(&'static str, String)> {
    let mut fields = vec![
        ("Add-on", format!("{} ({})", addon.name, addon.title)),
        ("Id", addon.id.clone()),
        ("State", state_text(addon)),
    ];
    fields.extend(addon.variables.iter().map(|variable| ("Gives", given_text(variable))));
    fields.extend(addon.names.iter().map(|name| ("Gives", own_text(name))));
    fields.extend(addon.services.iter().map(|service| ("Service", service.service_name.clone())));
    for volume in &addon.volumes {
        let used = volume.bytes_used.map(|bytes| format!(", {}", format_bytes(bytes))).unwrap_or_default();
        fields.push(("Disk", format!("{}  {}{used}", volume.name, volume.service_names.join(", "))));
    }
    if addon.memory_mb.is_some() {
        fields.push(("Memory", memory_text(addon)));
    }
    // Not in the list of the environment's deployments, so its number names nothing there.
    let deployment = addon.latest_deployment.as_ref().map(|newest| &newest.id).or(addon.deployment_id.as_ref());
    fields.extend(deployment.map(|id| ("Deployment", id.clone())));
    let by = addon.added_by.as_ref().map(|by| format!(" by {}", by.label())).unwrap_or_default();
    fields.push(("Added", format!("{}{by}", short_time(&addon.added_at))));
    if let Some(until) = &addon.purge_at {
        let until = short_time(until);
        fields.push(("Removed", format!("its disks are deleted at {until} (UTC). {}", bring_back(&addon.name))));
        return fields;
    }
    let newer = addon.update.as_ref().map(|update| short_time(&update.updated_at));
    let newer = newer.map(|at| format!("one from {at}: `{BIN_NAME} addons update {}`", addon.name));
    fields.push(("Update", newer.unwrap_or_else(|| "none, this is the newest".to_owned())));
    let previews = if addon.previews == "none" { "a new one gets none" } else { "every new one gets its own, empty" };
    fields.push(("Previews", previews.to_owned()));
    fields
}

/// What can be answered again, each with what it has now.
pub fn setting_lines(questions: &[Question]) -> Vec<String> {
    questions.iter().map(|question| format!("setting    {}", super::question_with(question, "now"))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn addon(name: &str, more: Value) -> Value {
        let mut one = json!({
            "id": "0193b5e0-7c1a-7d2e-9f00-0000000000c1", "project_id": "p", "environment_id": "e", "slug": "redis",
            "name": name, "title": "Redis", "logo_url": "/v1/apps/redis/logo", "revision": "3f2a", "update": null,
            "variables": [{"name": "REDIS_URL", "key": "REDIS_URL", "text": "redis://default:••••••••@redis:6379"}],
            "previews": "own", "questions": [], "services": [], "volumes": [], "memory_mb": 20,
            "deployment_id": "d1", "latest_deployment": null, "added_at": "2026-12-27T08:00:00Z",
            "added_by": {"type": "account", "name": "Ana"}, "removed_at": null, "purge_at": null});
        one.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        one
    }

    fn list(data: Value) -> Json<Items<Addon>> {
        let raw = json!({ "data": data });
        Json { value: serde_json::from_value(raw.clone()).unwrap(), raw }
    }

    fn read(raw: Value) -> Addon {
        serde_json::from_value(raw).unwrap()
    }

    #[test]
    fn which_one_somebody_means() {
        let gone = |id: &str, at: &str| addon("redis", json!({"id": id, "removed_at": at, "purge_at": at}));
        let all = || {
            list(json!([
                addon("mysql", json!({"id": "a"})),
                gone("b", "2026-12-27T08:00:00Z"),
                addon("redis", json!({"id": "c"})),
                gone("d", "2026-12-27T09:00:00Z")
            ]))
        };
        let id = |name: &str, removed: bool| {
            let found = find(all(), name, removed).unwrap();
            assert_eq!(found.raw["id"], found.value.id.as_str());
            found.value.id
        };
        assert_eq!((id("redis", false), id(" redis ", true), id("B", false)), ("c".into(), "d".into(), "b".into()));
        // Nothing else is called so.
        assert_eq!(id("mysql", true), "a");
        let refused = find(all(), "cache", false).unwrap_err();
        assert_eq!(refused.to_string(), "add-on \"cache\" not found in this environment (add-ons: mysql, redis)");
        assert!(find(list(json!([])), "redis", false).unwrap_err().to_string().contains("(add-ons: none)"));
    }

    #[test]
    fn other_names_for_its_variables() {
        let say = |text: &str| names("--var", &[text.to_owned()]);
        assert_eq!(say("REDIS_URL=CACHE_URL").unwrap()["REDIS_URL"], "CACHE_URL");
        for bad in ["REDIS_URL", "REDIS_URL=", "=CACHE_URL", "REDIS_URL=CACHE-URL", "REDIS_URL=9"] {
            assert!(say(bad).unwrap_err().to_string().starts_with("--var takes VARIABLE=NAME"), "{bad}");
        }
        assert_eq!(parts("--part", &["DB_CONNECTION = type:mysql".to_owned()]).unwrap()["DB_CONNECTION"], "type:mysql");
        for bad in ["CACHE_HOST", "CACHE_HOST=", "9=host", "CACHE_HOST=the host"] {
            let refused = parts("--part", &[bad.to_owned()]).unwrap_err().to_string();
            assert!(refused.starts_with("--part takes NAME=PART, such as CACHE_HOST=host"), "{refused}");
        }

        let map = |pairs: &[(&str, &str)]| -> BTreeMap<String, String> {
            pairs.iter().map(|(name, other)| ((*name).to_owned(), (*other).to_owned())).collect()
        };
        let cache = read(addon(
            "cache",
            json!({"variables": [{"name": "REDIS_URL", "key": "CACHE_URL", "text": "x"}],
                   "names": [{"key": "KV_HOST", "part": "host", "text": "cache"},
                             {"key": "KV_WORD", "part": "password", "text": "••••••••"}]}),
        ));
        // By its name in the catalogue, or by the one that it has here.
        for said in ["REDIS_URL", "CACHE_URL"] {
            let wish = renamed(&cache, map(&[(said, "KV_URL")]), None).unwrap();
            assert_eq!((wish.variables, wish.names), (map(&[("REDIS_URL", "KV_URL")]), None));
        }
        // Of the project's own names the others stay as they are, also when two change places.
        for (wished, names) in [
            (map(&[("KV_HOST", "HOST")]), map(&[("HOST", "host"), ("KV_WORD", "password")])),
            (
                map(&[("KV_HOST", "KV_WORD"), ("KV_WORD", "KV_HOST")]),
                map(&[("KV_WORD", "host"), ("KV_HOST", "password")]),
            ),
        ] {
            let wish = renamed(&cache, wished, None).unwrap();
            assert_eq!((wish.variables, wish.names), (BTreeMap::new(), Some(names)));
        }
        let none = renamed(&cache, map(&[("REDIS_URL", "KV_URL")]), Some(BTreeMap::new())).unwrap();
        assert_eq!((none.variables.len(), none.names), (1, Some(BTreeMap::new())));
        let refused = |wished: BTreeMap<String, String>, names| renamed(&cache, wished, names).unwrap_err().to_string();
        assert_eq!(
            refused(map(&[("MYSQL_URL", "X")]), None),
            "cache gives no variable MYSQL_URL, only CACHE_URL, KV_HOST, KV_WORD"
        );
        let twice = refused(map(&[("KV_HOST", "HOST")]), Some(map(&[("HOST", "host")])));
        assert!(twice.starts_with("KV_HOST is one of the project's own names"), "{twice}");
    }

    #[test]
    fn how_it_is_in_words() {
        let state = |more: Value| state_text(&read(addon("redis", more)));
        let newest = |status: &str, message: Value| -> Value {
            json!({"id": "d2", "number": 2, "status": status, "status_message": message})
        };
        assert_eq!(state(json!({})), "runs");
        assert_eq!(
            state(json!({"latest_deployment": newest("failed", json!("unhealthy"))})),
            "runs; deployment #2: failed (unhealthy)"
        );
        assert_eq!(
            state(json!({"deployment_id": null, "latest_deployment": newest("releasing", Value::Null)})),
            "not running yet; deployment #2: releasing"
        );
        let gone = json!({"removed_at": "2026-12-27T09:00:00Z", "purge_at": "2026-12-28T09:00:00Z", "variables": []});
        assert_eq!(state(gone.clone()), "removed");
        let gone = read(addon("redis", gone));
        assert_eq!(
            removed_notes(&[read(addon("mysql", json!({}))), gone.clone()]),
            ["redis was removed, and its disks are deleted at 2026-12-28 09:00:00 (UTC): `oxa addons recover redis` \
              brings it back."]
        );
        let last = fields(&gone).pop().unwrap();
        assert!(last.0 == "Removed" && last.1.contains("addons recover redis"), "{last:?}");
    }

    #[test]
    fn everything_about_one() {
        let question = json!({"name": "MEMORY", "label": "Memory for the data, at most", "type": "choice",
                              "choices": ["64mb", "1gb"], "default": "64mb", "optional": false, "generated": false});
        let one = read(addon(
            "cache",
            json!({"questions": [question], "previews": "none", "services": [{"service_name": "cache"}],
                   "variables": [{"name": "REDIS_URL", "key": "CACHE_URL", "text": "redis://cache:6379\u{1b}[2J"}],
                   "names": [{"key": "CACHE_KIND", "part": "type:redis", "text": "redis"}],
                   "volumes": [{"name": "data", "service_names": ["cache"], "bytes_used": 12_582_912}],
                   "update": {"revision": "77b0", "updated_at": "2026-12-27T07:00:00Z"}}),
        ));
        let fields = fields(&one);
        let has = |label: &str| fields.iter().find(|(l, _)| *l == label).map(|(_, text)| text.as_str());
        assert_eq!(has("Add-on"), Some("cache (Redis)"));
        assert_eq!(has("Gives"), Some("CACHE_URL (its REDIS_URL)  redis://cache:6379\\u{1b}[2J"));
        assert!(fields.contains(&("Gives", "CACHE_KIND (its type)  redis".to_owned())), "{fields:?}");
        assert_eq!(has("Disk"), Some("data  cache, 12.0 MiB"));
        assert_eq!(has("Update"), Some("one from 2026-12-27 07:00:00: `oxa addons update cache`"));
        assert_eq!(has("Previews"), Some("a new one gets none"));
        assert_eq!(has("Added"), Some("2026-12-27 08:00:00 by account:Ana"));
        assert_eq!(
            setting_lines(&one.questions),
            ["setting    MEMORY: Memory for the data, at most (one of 64mb, 1gb; now 64mb)"]
        );
        assert_eq!(row(&one), ["cache", "Redis", "CACHE_URL, CACHE_KIND", "20 MB", "2026-12-27 07:00:00", "runs"]);
        assert!(from_the_next_start(&one).starts_with("The project's services have CACHE_URL, CACHE_KIND from"));
    }
}
