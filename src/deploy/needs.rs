//! What a project's code needs beside itself (`compute.md`, "What a project needs beside its code"): what a deployment
//! made of it, and what is left for somebody to decide, each with what helps.

use std::collections::{BTreeMap, BTreeSet};

use crate::api::Json;
use crate::api::models::{Deployment, DeploymentNeeds, List, NeededAddon, NeededDisk, Variable};
use crate::brand::{BIN_NAME, CONFIG_FILE};
use crate::error::Result;
use crate::sanitize::display;

/// Names that a line at a terminal has at most: an example of a .env can have fifty.
const NAMES_MAX: usize = 8;

/// Who reads it, and so what they have at hand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reader {
    /// Somebody at a terminal.
    Person,
    /// An AI agent with the MCP tools.
    Agent,
}

/// What the deployment made by itself: `a PostgreSQL database, APP_KEY`.
pub fn made(d: &Deployment) -> Option<String> {
    let needs = d.needs.as_ref()?;
    let mut made = names(needs.made.iter());
    if needs.database.as_deref() == Some("made") {
        made.insert(0, "a PostgreSQL database".to_owned());
    }
    (!made.is_empty()).then(|| made.join(", "))
}

/// What the code works with and does not have, a sentence for each. `variables` are those of the environment by now:
/// somebody may have seen to it since.
pub fn missing(
    d: &Deployment,
    reader: Reader,
    variables: impl FnOnce() -> Result<Json<List<Variable>>>,
) -> Vec<String> {
    let Some(needs) = &d.needs else { return Vec::new() };
    let mut lines: Vec<String> = needs.disks.iter().map(|disk| disk_text(disk, reader)).collect();
    if !needs.build.is_empty() {
        lines.push(build_text(d, needs));
    }
    if needs.addons.is_empty() && needs.variables.is_empty() {
        return lines;
    }
    // Who may not read the names is told what the deployment lists.
    let there: BTreeSet<String> =
        variables().map(|list| list.value.data.into_iter().map(|one| one.key).collect()).unwrap_or_default();
    for addon in needs.addons.iter().filter(|addon| !leads_to(&addon.variables, &there)) {
        // It runs with the PostgreSQL that it has; whoever needs MySQL finds out when it fails.
        let instead = addon.slug == "mysql" && needs.database.is_some();
        if !(instead && d.status == "ready") {
            lines.push(addon_text(addon, instead, reader));
        }
    }
    let unset: Vec<&String> = needs.variables.iter().map(|one| &one.key).filter(|key| !there.contains(*key)).collect();
    if !unset.is_empty() {
        lines.push(variables_text(&unset, reader));
    }
    lines
}

/// Whether a variable says where it is. Its port or its user alone leads nowhere.
fn leads_to(parts: &BTreeMap<String, String>, there: &BTreeSet<String>) -> bool {
    parts.iter().any(|(name, part)| matches!(part.as_str(), "host" | "url" | "direct_url") && there.contains(name))
}

fn names<'a>(all: impl Iterator<Item = &'a String>) -> Vec<String> {
    all.map(|name| display(name)).collect()
}

fn addon_text(addon: &NeededAddon, instead: bool, reader: Reader) -> String {
    let slug = display(&addon.slug);
    let title = match addon.slug.as_str() {
        "redis" => "Redis",
        "mysql" => "MySQL",
        "mongodb" => "MongoDB",
        _ => slug.as_str(),
    };
    let why = if instead { "which its code names; it has PostgreSQL now" } else { "which its code works with" };
    let sets = names(addon.variables.keys()).join(", ");
    let sets = if sets.is_empty() { sets } else { format!(" and sets {sets}") };
    match reader {
        Reader::Person => format!("{title}, {why}: `{BIN_NAME} addons add {slug}` adds it{sets}"),
        Reader::Agent => format!(
            "{title}, {why}: addons_add with slug \"{slug}\" adds it{sets}. It takes memory of its own, so ask the \
             user first."
        ),
    }
}

fn disk_text(disk: &NeededDisk, reader: Reader) -> String {
    let service = display(&disk.service_name);
    let folder = disk.path.as_deref().map_or_else(|| "<its folder>".to_owned(), display);
    let mut text = format!(
        "a disk for {service}: it keeps data in a file beside its code, and the next deployment begins without that \
         file. `disks = {{ data = \"{folder}\" }}` under [services.{service}] in {CONFIG_FILE} keeps it"
    );
    for (name, value) in &disk.variables {
        let (name, value) = (display(name), display(value));
        text.push_str(&match reader {
            Reader::Person => format!(", with `{BIN_NAME} vars set {name} --value {value}`"),
            Reader::Agent => format!(", with the variable {name} set to {value} (envvar_set)"),
        });
    }
    match reader {
        Reader::Person => text,
        Reader::Agent => text + ". Tell the user: the data is lost otherwise.",
    }
}

fn build_text(d: &Deployment, needs: &DeploymentNeeds) -> String {
    let failed = d.builds.iter().find(|build| build.state == "failed").or(d.builds.first());
    let service = failed.map_or_else(|| "<service>".to_owned(), |build| display(&build.service_name));
    let hidden = names(needs.build.iter());
    let list: Vec<String> = hidden.iter().map(|name| format!("\"{name}\"")).collect();
    format!(
        "for the build: {}. It names what builds do not see; `build_env = [{}]` under [services.{service}] in \
         {CONFIG_FILE} shows it to them",
        hidden.join(", "),
        list.join(", ")
    )
}

fn variables_text(unset: &[&String], reader: Reader) -> String {
    let all = names(unset.iter().copied());
    match reader {
        Reader::Person => {
            let more = all.len().saturating_sub(NAMES_MAX);
            let some = all[..all.len() - more].join(", ");
            let more = if more == 0 { String::new() } else { format!(" and {more} more") };
            format!("{some}{more}: its example of a .env or its code names them. `{BIN_NAME} vars set <KEY>` sets one")
        }
        Reader::Agent => format!(
            "{}: its example of a .env or its code names them, and nobody has set them. Ask the user for the values \
             that it needs, never make one up, then call envvar_set.",
            all.join(", ")
        ),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::error::Error;

    fn deployment(status: &str, needs: Value) -> Deployment {
        serde_json::from_value(json!({
            "id": "d", "status": status, "needs": needs,
            "builds": [{"service_name": "api", "state": "succeeded"},
                       {"service_name": "web", "state": if status == "failed" { "failed" } else { "succeeded" }}]
        }))
        .unwrap()
    }

    fn needs(more: Value) -> Value {
        let mut all = json!({"made": [], "database": null, "disks": [], "addons": [], "variables": [], "build": []});
        all.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        all
    }

    fn redis() -> Value {
        json!([{"slug": "redis", "variables": {"REDIS_HOST": "host", "REDIS_PORT": "port"}}])
    }

    /// The environment's variables by now.
    fn has(keys: &[&str]) -> Result<Json<List<Variable>>> {
        let raw = json!({"data": keys.iter().map(|key| json!({"key": key, "updated_by": null})).collect::<Vec<_>>()});
        Ok(Json { value: serde_json::from_value(raw.clone()).unwrap(), raw })
    }

    fn asked(d: &Deployment, reader: Reader, keys: &[&str]) -> Vec<String> {
        missing(d, reader, || has(keys))
    }

    #[test]
    fn what_was_made_is_said_once_it_is_made() {
        for nothing in [Value::Null, needs(json!({})), needs(json!({"database": "there"}))] {
            assert_eq!(made(&deployment("ready", nothing.clone())), None, "{nothing}");
        }
        let all = needs(json!({"database": "made", "made": ["APP_KEY", "DB_HOST"]}));
        assert_eq!(made(&deployment("migrating", all)).as_deref(), Some("a PostgreSQL database, APP_KEY, DB_HOST"));
        let names = needs(json!({"database": "there", "made": ["REDIS_HOST"]}));
        assert_eq!(made(&deployment("ready", names)).as_deref(), Some("REDIS_HOST"));
    }

    #[test]
    fn an_add_on_is_missing_until_something_leads_to_it() {
        let d = deployment("ready", needs(json!({"addons": redis()})));
        let line = "Redis, which its code works with: `oxa addons add redis` adds it and sets REDIS_HOST, REDIS_PORT";
        assert_eq!(asked(&d, Reader::Person, &[]), [line]);
        assert_eq!(asked(&d, Reader::Person, &["REDIS_PORT"]), [line], "a port leads nowhere");
        assert!(asked(&d, Reader::Person, &["REDIS_HOST"]).is_empty(), "somebody has added it since");
        let agent = asked(&d, Reader::Agent, &[]).remove(0);
        assert!(agent.contains("addons_add with slug \"redis\"") && agent.contains("ask the user first"), "{agent}");
        assert!(!agent.contains("oxa "), "{agent}");
        // Without the right to read the names, what the deployment lists counts.
        let refused = missing(&d, Reader::Person, || Err(Error::invalid("no scope")));
        assert_eq!(refused, [line]);
    }

    #[test]
    fn mysql_beside_our_postgres_is_said_only_when_it_failed() {
        let mysql = json!([{"slug": "mysql", "variables": {"DB_HOST": "host"}}]);
        for database in ["made", "there"] {
            let both = needs(json!({"database": database, "addons": mysql}));
            assert!(asked(&deployment("ready", both.clone()), Reader::Person, &[]).is_empty());
            let failed = asked(&deployment("failed", both), Reader::Person, &[]).remove(0);
            assert!(failed.starts_with("MySQL, which its code names; it has PostgreSQL now: "), "{failed}");
        }
        let alone = asked(&deployment("ready", needs(json!({"addons": mysql}))), Reader::Person, &[]);
        assert_eq!(alone, ["MySQL, which its code works with: `oxa addons add mysql` adds it and sets DB_HOST"]);
    }

    #[test]
    fn a_line_names_a_few_variables_and_counts_the_others() {
        let of = |n: usize| {
            let all: Vec<Value> = (0..n).map(|i| json!({"key": format!("KEY_{i}"), "example": "x"})).collect();
            deployment("ready", needs(json!({"variables": all})))
        };
        let line = asked(&of(8), Reader::Person, &["KEY_0", "OTHER"]).remove(0);
        assert!(line.starts_with("KEY_1, KEY_2, ") && line.contains(", KEY_7: its example"), "{line}");
        assert!(line.contains("`oxa vars set <KEY>`"), "{line}");
        let line = asked(&of(11), Reader::Person, &[]).remove(0);
        assert!(line.contains("KEY_7 and 3 more: ") && !line.contains("KEY_8"), "{line}");
        let line = asked(&of(11), Reader::Agent, &[]).remove(0);
        assert!(line.contains("KEY_10: ") && line.contains("never make one up"), "{line}");
        assert!(asked(&of(2), Reader::Person, &["KEY_0", "KEY_1"]).is_empty());
    }

    /// The most that is lost when nobody reads it: said first, and with every deployment.
    #[test]
    fn a_file_beside_the_code_needs_a_disk() {
        let disks = json!([{"service_name": "web", "path": "/data", "variables": {"SQLITE_FILE": "/data/app.db"}},
                           {"service_name": "api", "path": null, "variables": {}}]);
        let d = deployment("ready", needs(json!({"disks": disks, "addons": redis()})));
        let lines = asked(&d, Reader::Person, &[]);
        assert_eq!(lines.len(), 3);
        assert_eq!(
            lines[0],
            "a disk for web: it keeps data in a file beside its code, and the next deployment begins without that \
             file. `disks = { data = \"/data\" }` under [services.web] in oxarium.toml keeps it, with \
             `oxa vars set SQLITE_FILE --value /data/app.db`"
        );
        assert!(
            lines[1].ends_with("`disks = { data = \"<its folder>\" }` under [services.api] in oxarium.toml keeps it")
        );
        assert!(lines[2].starts_with("Redis"), "{lines:?}");
        let agent = asked(&d, Reader::Agent, &[]).remove(0);
        assert!(agent.contains("the variable SQLITE_FILE set to /data/app.db (envvar_set). Tell the user"), "{agent}");
    }

    #[test]
    fn a_build_that_failed_names_what_it_did_not_see() {
        let d = deployment("failed", needs(json!({"build": ["SENTRY_AUTH_TOKEN", "STRIPE_KEY"]})));
        let line = missing(&d, Reader::Person, || panic!("nothing to look up")).remove(0);
        assert!(line.starts_with("for the build: SENTRY_AUTH_TOKEN, STRIPE_KEY. "), "{line}");
        assert!(line.contains("`build_env = [\"SENTRY_AUTH_TOKEN\", \"STRIPE_KEY\"]` under [services.web]"), "{line}");
    }

    /// Names and paths come from somebody's repository.
    #[test]
    fn nothing_of_it_controls_the_terminal() {
        let bad = "A\u{1b}[2J";
        let d = deployment(
            "failed",
            needs(json!({"made": [bad], "build": [bad], "variables": [{"key": bad, "example": bad}],
                         "addons": [{"slug": bad, "variables": {bad: "host"}}],
                         "disks": [{"service_name": bad, "path": bad, "variables": {bad: bad}}]})),
        );
        for reader in [Reader::Person, Reader::Agent] {
            let lines = asked(&d, reader, &[]);
            assert_eq!(lines.len(), 4);
            assert!(lines.iter().chain(&made(&d)).all(|line| !line.contains('\u{1b}')), "{lines:?}");
        }
    }

    #[test]
    fn an_older_server_says_nothing_of_it() {
        let d: Deployment = serde_json::from_value(json!({"id": "d", "status": "ready"})).unwrap();
        assert_eq!(made(&d), None);
        assert!(missing(&d, Reader::Person, || panic!("nothing to look up")).is_empty());
        // One that has some of the lists only.
        let d: Deployment =
            serde_json::from_value(json!({"id": "d", "status": "ready", "needs": {"made": ["A"], "disk": true}}))
                .unwrap();
        assert_eq!(made(&d).as_deref(), Some("A"));
        assert!(missing(&d, Reader::Person, || panic!("nothing to look up")).is_empty());
    }
}
