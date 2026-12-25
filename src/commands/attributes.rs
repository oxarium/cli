//! `attributes list|define|update|delete`: what can be stored about an end
//! user (`contract/auth.md`, AT-01..05). A name is turned into the
//! definition's id through the list of the same scope.

use serde_json::{Map, Value, json};

use super::users::is_attribute_name;
use super::{Ctx, Session, confirm_or_yes};
use crate::api::Client;
use crate::api::billing::Scope;
use crate::cli::AttributesCmd;
use crate::error::{Error, Exit, Result};
use crate::output::{short_time, value_text};
use crate::sanitize::display;

pub fn run(ctx: &Ctx, cmd: AttributesCmd) -> Result<Exit> {
    // Local input first.
    match &cmd {
        AttributesCmd::Define { name, default, rules, .. } => {
            check_name(name)?;
            parse_json("--default", default.as_deref())?;
            parse_rules(rules.as_deref())?;
        }
        AttributesCmd::Update { name, default, rules, .. } => {
            check_name(name)?;
            parse_json("--default", default.as_deref())?;
            parse_rules(rules.as_deref())?;
        }
        AttributesCmd::Delete { name, .. } => check_name(name)?,
        AttributesCmd::List { .. } => {}
    }
    let session = ctx.session()?;
    let client = &session.client;
    match cmd {
        AttributesCmd::List { workspace_wide } => {
            let id = scope_id(ctx, &session, workspace_wide)?;
            let list = client.attributes(scope(&id, workspace_wide))?;
            let names = writer_names(ctx, &session, items(&list.raw))?;
            ctx.show(&list, |l| {
                let rows: Vec<Vec<String>> = items(l)
                    .iter()
                    .map(|a| {
                        vec![
                            value_text(&a["name"]),
                            value_text(&a["type"]),
                            value_text(&a["scope"]),
                            value_text(&a["writable_by"]),
                            writers_text(&a["writers"], &names),
                            if a["include_in_session"] == true { "yes".into() } else { String::new() },
                            if a["default"].is_null() { String::new() } else { a["default"].to_string() },
                            short_time(a["created_at"].as_str().unwrap_or("")),
                        ]
                    })
                    .collect();
                ctx.out.table(
                    &["name", "type", "scope", "writable by", "writers", "in session", "default", "created"],
                    &rows,
                );
            });
        }
        AttributesCmd::Define { name, kind, workspace_wide, writable_by, writers, in_session, default, rules } => {
            let mut body = json!({ "name": name, "type": kind.as_str() });
            if let Some(w) = writable_by {
                body["writable_by"] = json!(w.as_str());
            }
            if !writers.is_empty() {
                knows_writers(client)?;
                body["writers"] = json!(writer_ids(ctx, &session, &writers)?);
            }
            if in_session {
                body["include_in_session"] = json!(true);
            }
            if let Some(d) = parse_json("--default", default.as_deref())? {
                body["default"] = d;
            }
            if let Some(r) = parse_rules(rules.as_deref())? {
                body["validation"] = r;
            }
            let id = scope_id(ctx, &session, workspace_wide)?;
            let created = client.define_attribute(scope(&id, workspace_wide), &body, ctx.reason())?;
            ctx.show(&created, |a| {
                ctx.out.success(&format!(
                    "Defined {} ({}, {} scope)",
                    display(a["name"].as_str().unwrap_or(&name)),
                    display(&value_text(&a["type"])),
                    display(&value_text(&a["scope"]))
                ));
            });
        }
        AttributesCmd::Update {
            name,
            workspace_wide,
            writable_by,
            writers,
            no_writers,
            in_session,
            not_in_session,
            default,
            rules,
        } => {
            let mut body = Map::new();
            if let Some(w) = writable_by {
                body.insert("writable_by".into(), json!(w.as_str()));
            }
            if no_writers || !writers.is_empty() {
                knows_writers(client)?;
                body.insert("writers".into(), json!(writer_ids(ctx, &session, &writers)?));
            }
            if in_session || not_in_session {
                body.insert("include_in_session".into(), json!(in_session));
            }
            if let Some(d) = parse_json("--default", default.as_deref())? {
                body.insert("default".into(), d);
            }
            if let Some(r) = parse_rules(rules.as_deref())? {
                body.insert("validation".into(), r);
            }
            if body.is_empty() {
                return Err(Error::usage(
                    "nothing to change: pass --writable-by, --writer, --no-writers, --in-session, --not-in-session, \
                     --default or --rules",
                ));
            }
            let (id, _) = find(ctx, &session, &name, workspace_wide)?;
            let updated = client.update_attribute(&id, &Value::Object(body), ctx.reason())?;
            ctx.show(&updated, |_| ctx.out.success(&format!("Updated {}", display(&name))));
        }
        AttributesCmd::Delete { name, workspace_wide, yes } => {
            let (id, attribute_scope) = find(ctx, &session, &name, workspace_wide)?;
            confirm_or_yes(
                yes,
                &format!(
                    "Delete the {} attribute {} and every value stored in it?",
                    display(&attribute_scope),
                    display(&name)
                ),
                "nothing was deleted",
            )?;
            client.delete_attribute(&id, &name, ctx.reason())?;
            if !ctx.out.is_json() {
                ctx.out.success(&format!("Deleted {} and its values", display(&name)));
            }
        }
    }
    Ok(Exit::Ok)
}

fn scope(id: &str, workspace_wide: bool) -> Scope<'_> {
    if workspace_wide { Scope::Workspace(id) } else { Scope::Project(id) }
}

/// The workspace id with `--workspace-wide`, otherwise the selected project's.
fn scope_id(ctx: &Ctx, session: &Session, workspace_wide: bool) -> Result<String> {
    let resolver = session.resolver();
    Ok(if workspace_wide {
        resolver.workspace(ctx.global.workspace.as_deref())?.id
    } else {
        resolver.project(ctx.global.project.as_deref(), ctx.global.workspace.as_deref())?.id
    })
}

/// An older server reads the fields it knows and answers 2xx: the projects would be left out without a word.
fn knows_writers(client: &Client) -> Result<()> {
    if client.meta()?.value.sign_in_before_rc4() {
        return Err(Error::invalid(
            "this server is older than 0.1.0-rc.4 and cannot keep which projects write a shared attribute: update it, \
             then run this again (nothing was changed)",
        ));
    }
    Ok(())
}

/// The ids of the projects `--writer` names (id, slug or name), in order.
fn writer_ids(ctx: &Ctx, session: &Session, writers: &[String]) -> Result<Vec<String>> {
    let resolver = session.resolver();
    let mut ids = Vec::with_capacity(writers.len());
    for writer in writers {
        let id = resolver.project(Some(writer), ctx.global.workspace.as_deref())?.id;
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    Ok(ids)
}

/// Project ids to slugs, looked up only when a listed attribute names writers.
fn writer_names(ctx: &Ctx, session: &Session, attributes: &[Value]) -> Result<Vec<(String, String)>> {
    let named = attributes.iter().any(|a| a["writers"].as_array().is_some_and(|w| !w.is_empty()));
    if !named || ctx.out.is_json() {
        return Ok(Vec::new());
    }
    let resolver = session.resolver();
    let ws = resolver.workspace(ctx.global.workspace.as_deref())?;
    Ok(resolver.projects(&ws)?.into_iter().map(|p| (p.id, p.slug)).collect())
}

/// `writers` for the table: the projects' slugs (their id when unknown), `none`, or empty for a project's own.
fn writers_text(writers: &Value, names: &[(String, String)]) -> String {
    let Some(list) = writers.as_array() else { return String::new() };
    if list.is_empty() {
        return "none".into();
    }
    let shown: Vec<String> = list
        .iter()
        .map(|w| {
            let id = value_text(w);
            let slug = names.iter().find(|(pid, _)| *pid == id).map(|(_, slug)| slug.clone());
            display(&slug.unwrap_or(id))
        })
        .collect();
    shown.join(", ")
}

fn items(list: &Value) -> &[Value] {
    list.get("data").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default()
}

/// The id and scope of the definition named `name`.
fn find(ctx: &Ctx, session: &Session, name: &str, workspace_wide: bool) -> Result<(String, String)> {
    let id = scope_id(ctx, session, workspace_wide)?;
    let list = session.client.attributes(scope(&id, workspace_wide))?;
    let matches: Vec<&Value> = items(&list.raw).iter().filter(|a| a["name"] == name).collect();
    match matches.as_slice() {
        [one] => Ok((
            one["id"].as_str().ok_or_else(|| Error::invalid_response("an attribute without an id"))?.to_owned(),
            value_text(&one["scope"]),
        )),
        [] => Err(Error::not_found(format!("no attribute named {name:?}"))),
        _ => Err(Error::usage(format!(
            "{name:?} is defined both for the workspace and the project; pass --workspace-wide for the workspace's"
        ))),
    }
}

fn check_name(name: &str) -> Result<()> {
    if is_attribute_name(name) {
        Ok(())
    } else {
        Err(Error::invalid(format!("invalid attribute name {name:?}: a-z, 0-9 and _, starting with a letter (max 40)")))
    }
}

fn parse_json(flag: &str, text: Option<&str>) -> Result<Option<Value>> {
    text.map(|t| serde_json::from_str(t).map_err(|e| Error::invalid(format!("{flag} is not valid JSON: {e}"))))
        .transpose()
}

fn parse_rules(text: Option<&str>) -> Result<Option<Value>> {
    match parse_json("--rules", text)? {
        Some(v) if !v.is_object() => Err(Error::invalid("--rules must be a JSON object")),
        other => Ok(other),
    }
}
