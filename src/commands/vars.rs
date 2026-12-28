//! `vars list|set|build|unset|import`.
//!
//! Values are write-only: they are read from stdin, a hidden prompt, a file or
//! a `.env` file, sent once, and never printed, logged or kept.
//!
//! Managed variables (`DATABASE_URL`, `DATABASE_MIGRATION_URL` of a managed
//! database, and what an add-on gives) are listed but read-only: the API answers 409 `variable_managed`
//! to a write, which is shown with a hint and never retried. `import` checks
//! for managed keys before it sends anything.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Value, json};

use super::Ctx;
use crate::api::models::Variable;
use crate::api::url::{KEY_RULE, is_valid_key};
use crate::api::{Change, Json};
use crate::brand::BIN_NAME;
use crate::cli::VarsCmd;
use crate::dotenv;
use crate::error::{Error, Exit, Result};
use crate::output::short_time;
use crate::prompt;
use crate::sanitize::display;

/// The contract's maximum value size.
const MAX_VALUE_BYTES: usize = 32 * 1024;
const MAX_DOTENV_BYTES: usize = 1024 * 1024;

pub fn run(ctx: &Ctx, cmd: VarsCmd) -> Result<Exit> {
    // Validate local input before any request.
    match &cmd {
        VarsCmd::Set { key, .. } | VarsCmd::Unset { key, .. } => check_key(key)?,
        VarsCmd::Build { keys, .. } => keys.iter().try_for_each(|key| check_key(key))?,
        VarsCmd::List | VarsCmd::Import { .. } => {}
    }
    let import = match &cmd {
        VarsCmd::Import { file } => Some(read_dotenv(ctx, file)?),
        _ => None,
    };

    let session = ctx.session()?;
    let resolver = session.resolver();
    let client = &session.client;
    let project = resolver.project(ctx.global.project.as_deref(), ctx.global.workspace.as_deref())?;
    let env = resolver.environment(&project, ctx.global.env.as_deref())?;
    let target = format!("{}/{}", display(project.name.as_deref().unwrap_or(&project.id)), display(&env.name));

    match cmd {
        VarsCmd::List => {
            let vars = client.variables(&env.id)?;
            ctx.show(&vars, |list| {
                let rows: Vec<Vec<String>> = list
                    .data
                    .iter()
                    .map(|v| {
                        let by = v.updated_by.as_ref().map(|a| a.label()).unwrap_or_default();
                        let managed = match &v.addon {
                            Some(addon) => format!("add-on {}", addon.name),
                            None if v.managed => "database".to_owned(),
                            None => String::new(),
                        };
                        let builds = if v.build { "see it" } else { "" };
                        vec![v.key.clone(), managed, builds.to_owned(), short_time(&v.updated_at), by]
                    })
                    .collect();
                ctx.out.table(&["key", "managed", "builds", "updated", "updated by"], &rows);
                let some = |of_addon: bool| list.data.iter().any(|v| v.managed && v.addon.is_some() == of_addon);
                if some(false) {
                    ctx.out.note(&format!(
                        "Managed variables are written by the platform; `{BIN_NAME} db rotate` changes their password."
                    ));
                }
                if some(true) {
                    ctx.out.note(&format!(
                        "Those of an add-on belong to it: `{BIN_NAME} addons rename` gives them other names."
                    ));
                }
            });
            Ok(Exit::Ok)
        }
        VarsCmd::Set { key, value, from_file } => {
            let value = read_value(ctx, &key, value, from_file.as_deref())?;
            match client.set_variable(&env.id, &key, &value, ctx.reason())? {
                Change::Applied(var) => {
                    ctx.show(&var, |v| ctx.out.success(&format!("Set {} in {target}", display(&v.key))));
                    Ok(Exit::Ok)
                }
                Change::Held(approval) => {
                    ctx.out.held(&approval);
                    Ok(Exit::HeldForApproval)
                }
            }
        }
        VarsCmd::Build { keys, off } => {
            let title = if off { "Builds no longer see" } else { "Builds see" };
            let keys = keys.into_iter().map(|key| (key, ())).collect();
            change_each(ctx, &format!("{title} in {target}:"), "done", keys, |key, ()| {
                client.show_variable_to_builds(&env.id, key, !off, ctx.reason())
            })
        }
        VarsCmd::Unset { key, yes } => {
            if !yes {
                if !prompt::interactive() {
                    return Err(Error::usage("pass --yes to delete without a prompt"));
                }
                if !prompt::confirm(&format!("Delete {key} from {target}?"))? {
                    return Err(Error::usage("cancelled; nothing was deleted"));
                }
            }
            match client.delete_variable(&env.id, &key, ctx.reason())? {
                Change::Applied(()) => {
                    if !ctx.out.is_json() {
                        ctx.out.success(&format!("Deleted {key} from {target}"));
                    }
                    Ok(Exit::Ok)
                }
                Change::Held(approval) => {
                    ctx.out.held(&approval);
                    Ok(Exit::HeldForApproval)
                }
            }
        }
        VarsCmd::Import { .. } => {
            let entries = import.unwrap_or_default();
            // A managed key would fail halfway through; refuse before any change.
            let managed: Vec<String> = client
                .variables(&env.id)?
                .value
                .data
                .into_iter()
                .filter(|v| v.managed && entries.iter().any(|(k, _)| *k == v.key))
                .map(|v| v.key)
                .collect();
            if !managed.is_empty() {
                return Err(Error::invalid(format!(
                    "{} {} managed by the platform in {target} and cannot be set; remove {} from the file. \
                     Nothing was imported.",
                    managed.join(", "),
                    if managed.len() == 1 { "is" } else { "are" },
                    if managed.len() == 1 { "it" } else { "them" },
                )));
            }
            change_each(ctx, &format!("Import into {target}:"), "set", entries, |key, value| {
                client.set_variable(&env.id, key, value, ctx.reason())
            })
        }
    }
}

fn check_key(key: &str) -> Result<()> {
    if is_valid_key(key) { Ok(()) } else { Err(Error::invalid(format!("invalid variable key {key:?}: {KEY_RULE}"))) }
}

fn check_value_size(key: &str, value: &str) -> Result<()> {
    if value.len() > MAX_VALUE_BYTES {
        return Err(Error::invalid(format!("the value of {key} is larger than {MAX_VALUE_BYTES} bytes")));
    }
    Ok(())
}

/// The value from `--value`, `--from-file`, a hidden prompt or stdin.
fn read_value(ctx: &Ctx, key: &str, flag: Option<String>, file: Option<&Path>) -> Result<String> {
    let value = if let Some(value) = flag {
        ctx.out.warn("--value is visible in shell history and the process list; pipe the value on stdin instead");
        value
    } else if let Some(path) = file {
        let f = std::fs::File::open(path).map_err(|e| Error::io(&format!("cannot open {}", path.display()), &e))?;
        prompt::read_limited(f, MAX_VALUE_BYTES, &path.display().to_string())?
    } else if prompt::stdin_is_tty() {
        prompt::secret(&format!("Value for {key} (input hidden): "))?
    } else {
        prompt::strip_one_newline(prompt::read_stdin(MAX_VALUE_BYTES + 2)?)
    };
    check_value_size(key, &value)?;
    Ok(value)
}

/// Parses and validates the whole file before anything is sent.
fn read_dotenv(ctx: &Ctx, file: &Path) -> Result<Vec<(String, String)>> {
    let text = if file == Path::new("-") {
        prompt::read_stdin(MAX_DOTENV_BYTES)?
    } else {
        let f = std::fs::File::open(file).map_err(|e| Error::io(&format!("cannot open {}", file.display()), &e))?;
        prompt::read_limited(f, MAX_DOTENV_BYTES, &file.display().to_string())?
    };
    let mut values: BTreeMap<String, String> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    for entry in dotenv::parse(&text)? {
        check_key(&entry.key).map_err(|e| Error::invalid(format!(".env line {}: {e}", entry.line)))?;
        check_value_size(&entry.key, &entry.value)?;
        if values.insert(entry.key.clone(), entry.value).is_some() {
            ctx.out.warn(&format!("{} appears more than once; the last value is used", entry.key));
        } else {
            order.push(entry.key);
        }
    }
    if order.is_empty() {
        return Err(Error::invalid(format!("{} contains no variables", file.display())));
    }
    Ok(order.into_iter().filter_map(|k| values.remove(&k).map(|v| (k, v))).collect())
}

/// One change after the other, up to the first that fails, and what became of them. `done`: the word for one that is
/// applied.
fn change_each<T>(
    ctx: &Ctx,
    title: &str,
    done: &str,
    entries: Vec<(String, T)>,
    change: impl Fn(&str, &T) -> Result<Change<Json<Variable>>>,
) -> Result<Exit> {
    let mut results: Vec<Value> = Vec::new();
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut held = false;
    let mut failure = None;
    for (key, value) in entries {
        match change(&key, &value) {
            Ok(Change::Applied(var)) => {
                rows.push(vec![key.clone(), done.into(), String::new()]);
                results.push(json!({ "key": key, "status": "applied", "variable": var.raw }));
            }
            Ok(Change::Held(approval)) => {
                held = true;
                rows.push(vec![key.clone(), "waiting for approval".into(), approval.value.id.clone()]);
                results.push(json!({ "key": key, "status": "held_for_approval", "approval": approval.raw }));
            }
            Err(err) => {
                rows.push(vec![key.clone(), format!("failed: {}", err.code()), String::new()]);
                failure = Some(err);
                break;
            }
        }
    }
    if ctx.out.is_json() {
        ctx.out.json_value(&json!({ "data": results }));
    } else {
        ctx.out.line(title);
        ctx.out.table(&["key", "result", "approval id"], &rows);
        if held {
            ctx.out
                .note("Held changes are not applied until a workspace owner or admin approves them in the dashboard.");
        }
    }
    match failure {
        Some(err) => Err(err),
        None if held => Ok(Exit::HeldForApproval),
        None => Ok(Exit::Ok),
    }
}
