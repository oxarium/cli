//! `users list|show|ban|unban|sign-out|export|delete|set`: the people who sign
//! in to the workspace's apps (`contract/auth.md`, AU-06).
//!
//! A user is given by id or email; an email is looked up with the workspace
//! list's `search`. Ban and unban from a token wait for approval (exit 10).
//! Names, emails and attribute values are data entered by people: every one
//! goes through `display()` in human output.

use std::io::Write;
use std::path::Path;

use serde_json::{Map, Value};

use super::{Ctx, confirm_or_yes, page_request, value_page};
use crate::api::billing::{Scope, UserFilter};
use crate::api::url::is_uuid;
use crate::api::{Change, Client, collect_pages};
use crate::cli::UsersCmd;
use crate::error::{Error, Exit, Result};
use crate::output::{short_time, value_text};
use crate::sanitize::display;

pub fn run(ctx: &Ctx, cmd: UsersCmd) -> Result<Exit> {
    // Local input first: nothing is sent for a malformed pair.
    let values = match &cmd {
        UsersCmd::Set { values, .. } => Some(parse_assignments(values)?),
        _ => None,
    };
    let session = ctx.session()?;
    let client = &session.client;
    let resolver = session.resolver();
    match cmd {
        UsersCmd::List { workspace_wide, search, status, attribute, value, page } => {
            let filter = UserFilter {
                search: search.as_deref(),
                status: status.map(|s| s.as_str()),
                attribute: attribute.as_deref(),
                value: value.as_deref(),
            };
            let scope_id = if workspace_wide {
                resolver.workspace(ctx.global.workspace.as_deref())?.id
            } else {
                resolver.project(ctx.global.project.as_deref(), ctx.global.workspace.as_deref())?.id
            };
            let scope = if workspace_wide { Scope::Workspace(&scope_id) } else { Scope::Project(&scope_id) };
            let users = collect_pages(&page_request(&page), |limit, cursor| {
                value_page(client.end_users_page(scope, &filter, limit, cursor)?)
            })?;
            ctx.show(&users, |page| {
                let rows: Vec<Vec<String>> = page
                    .data
                    .iter()
                    .map(|u| {
                        vec![
                            value_text(&u["email"]),
                            value_text(&u["name"]),
                            value_text(&u["status"]),
                            value_text(&u["methods"]),
                            short_time(u["last_seen_at"].as_str().unwrap_or("")),
                            value_text(&u["id"]),
                        ]
                    })
                    .collect();
                ctx.out.table(&["email", "name", "status", "methods", "last seen", "id"], &rows);
            });
            ctx.more_hint(users.value.next_cursor.as_deref());
            Ok(Exit::Ok)
        }
        UsersCmd::Show { user } => {
            let ws = resolver.workspace(ctx.global.workspace.as_deref())?;
            let found = find_user(client, &ws.id, &user)?;
            let project = session.optional_project(&ctx.global)?;
            let mut detail = client.end_user(&ws.id, &found.id)?;
            if let Some(project) = project {
                match client.account(&project.id, &found.id) {
                    Ok(account) => {
                        for person in [&mut detail.value, &mut detail.raw] {
                            if let Some(person) = person.as_object_mut() {
                                person.insert("attributes".to_owned(), account.raw["attributes"].clone());
                            }
                        }
                    }
                    // They have no account there.
                    Err(error) if error.exit() == Exit::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
            ctx.show(&detail, |u| show_user(ctx, u));
            Ok(Exit::Ok)
        }
        UsersCmd::Ban { user } => {
            let reason = ctx
                .reason()
                .map(str::trim)
                .filter(|r| !r.is_empty())
                .ok_or_else(|| Error::usage("pass --reason: why the person is banned (1-200 characters)"))?;
            if reason.chars().count() > 200 {
                return Err(Error::invalid("--reason needs 1-200 characters"));
            }
            let ws = resolver.workspace(ctx.global.workspace.as_deref())?;
            let found = find_user(client, &ws.id, &user)?;
            changed(ctx, client.ban_user(&ws.id, &found.id, reason)?, "Banned")
        }
        UsersCmd::Unban { user } => {
            let ws = resolver.workspace(ctx.global.workspace.as_deref())?;
            let found = find_user(client, &ws.id, &user)?;
            changed(ctx, client.unban_user(&ws.id, &found.id, ctx.reason())?, "Lifted the ban of")
        }
        UsersCmd::SignOut { user } => {
            let ws = resolver.workspace(ctx.global.workspace.as_deref())?;
            let found = find_user(client, &ws.id, &user)?;
            client.revoke_user_sessions(&ws.id, &found.id, ctx.reason())?;
            if !ctx.out.is_json() {
                ctx.out.success(&format!("Signed {} out everywhere", display(found.label())));
            }
            Ok(Exit::Ok)
        }
        UsersCmd::Export { user, out } => {
            let ws = resolver.workspace(ctx.global.workspace.as_deref())?;
            let found = find_user(client, &ws.id, &user)?;
            let export = client.export_user(&ws.id, &found.id)?;
            match out {
                Some(path) => {
                    write_private(&path, &export.raw)?;
                    if !ctx.out.is_json() {
                        ctx.out.success(&format!(
                            "Wrote everything stored about {} to {}",
                            display(found.label()),
                            path.display()
                        ));
                    }
                }
                None => ctx.out.json_value(&export.raw),
            }
            Ok(Exit::Ok)
        }
        UsersCmd::Delete { user, yes } => {
            let ws = resolver.workspace(ctx.global.workspace.as_deref())?;
            let found = find_user(client, &ws.id, &user)?;
            let email = match found.email {
                Some(email) => email,
                None => client.end_user(&ws.id, &found.id)?.raw["email"]
                    .as_str()
                    .ok_or_else(|| Error::invalid_response("the user has no email"))?
                    .to_owned(),
            };
            confirm_or_yes(
                yes,
                &format!("Erase {} from the whole workspace? This cannot be undone.", display(&email)),
                "nothing was deleted",
            )?;
            client.delete_user(&ws.id, &found.id, &email, ctx.reason())?;
            if !ctx.out.is_json() {
                ctx.out.success(&format!("Erased {}", display(&email)));
            }
            Ok(Exit::Ok)
        }
        UsersCmd::Set { user, project_scope, .. } => {
            let values = values.unwrap_or_default();
            let ws = resolver.workspace(ctx.global.workspace.as_deref())?;
            let project = if project_scope {
                Some(resolver.project(ctx.global.project.as_deref(), ctx.global.workspace.as_deref())?)
            } else {
                None
            };
            let found = find_user(client, &ws.id, &user)?;
            let detail = client.set_user_attributes(
                &ws.id,
                &found.id,
                project.as_ref().map(|p| p.id.as_str()),
                &Value::Object(values),
                ctx.reason(),
            )?;
            ctx.show(&detail, |u| {
                ctx.out.success(&format!("Updated the attributes of {}", display(u["email"].as_str().unwrap_or(""))));
            });
            Ok(Exit::Ok)
        }
    }
}

/// A user found by id or email.
pub struct FoundUser {
    pub id: String,
    pub email: Option<String>,
}

impl FoundUser {
    fn label(&self) -> &str {
        self.email.as_deref().unwrap_or(&self.id)
    }
}

/// An id as is; an email through the workspace list's `search` (exact match, any case).
pub fn find_user(client: &Client, workspace_id: &str, selector: &str) -> Result<FoundUser> {
    if is_uuid(selector) {
        return Ok(FoundUser { id: selector.to_owned(), email: None });
    }
    if !selector.contains('@') {
        return Err(Error::usage(format!("{selector:?} is neither a user id nor an email")));
    }
    let filter = UserFilter { search: Some(selector), ..UserFilter::default() };
    let page = client.end_users_page(Scope::Workspace(workspace_id), &filter, Some(100), None)?;
    let matches: Vec<&Value> = page
        .raw
        .get("data")
        .and_then(Value::as_array)
        .map(|users| {
            users.iter().filter(|u| u["email"].as_str().is_some_and(|e| e.eq_ignore_ascii_case(selector))).collect()
        })
        .unwrap_or_default();
    match matches.as_slice() {
        [one] => Ok(FoundUser {
            id: one["id"].as_str().ok_or_else(|| Error::invalid_response("a user without an id"))?.to_owned(),
            email: one["email"].as_str().map(str::to_owned),
        }),
        [] => Err(Error::not_found(format!("no user with the email {selector:?} in this workspace"))),
        _ => Err(Error::usage(format!("several users match {selector:?}: use the user id"))),
    }
}

/// The applied user or the held change.
fn changed(ctx: &Ctx, change: Change<crate::api::Json<Value>>, what: &str) -> Result<Exit> {
    match change {
        Change::Applied(user) => {
            ctx.show(&user, |u| {
                ctx.out.success(&format!("{what} {}", display(u["email"].as_str().unwrap_or(""))));
            });
            Ok(Exit::Ok)
        }
        Change::Held(approval) => {
            ctx.out.held(&approval);
            Ok(Exit::HeldForApproval)
        }
    }
}

fn show_user(ctx: &Ctx, u: &Value) {
    let time = |k: &str| short_time(u[k].as_str().unwrap_or(""));
    let mut fields = vec![
        ("Id", value_text(&u["id"])),
        ("Email", value_text(&u["email"])),
        ("Verified", value_text(&u["email_verified"])),
        ("Name", value_text(&u["name"])),
        ("Status", value_text(&u["status"])),
    ];
    if let Some(reason) = u["banned_reason"].as_str() {
        fields.push(("Ban reason", reason.to_owned()));
    }
    fields.push(("Methods", value_text(&u["methods"])));
    fields.push(("Sessions", value_text(&u["sessions"])));
    fields.push(("Created", time("created_at")));
    fields.push(("Last seen", time("last_seen_at")));
    ctx.out.fields(&fields);
    if let Some(projects) = u["used_projects"].as_array().filter(|p| !p.is_empty()) {
        let rows: Vec<Vec<String>> = projects
            .iter()
            .map(|p| {
                vec![
                    value_text(&p["name"]),
                    short_time(p["joined_at"].as_str().unwrap_or("")),
                    short_time(p["last_seen_at"].as_str().unwrap_or("")),
                ]
            })
            .collect();
        ctx.out.line("");
        ctx.out.table(&["project", "joined", "last seen"], &rows);
    }
    if let Some(attributes) = u["attributes"].as_object().filter(|a| !a.is_empty()) {
        let rows: Vec<Vec<String>> = attributes.iter().map(|(k, v)| vec![k.clone(), v.to_string()]).collect();
        ctx.out.line("");
        ctx.out.table(&["attribute", "value"], &rows);
    }
}

/// `name=value` pairs: the value as JSON when it parses, otherwise as text; `name=` is null (clears).
pub fn parse_assignments(pairs: &[String]) -> Result<Map<String, Value>> {
    let mut out = Map::new();
    for pair in pairs {
        let Some((name, raw)) = pair.split_once('=') else {
            return Err(Error::usage(format!("{pair:?} is not name=value (use `name=` to clear a value)")));
        };
        if !is_attribute_name(name) {
            return Err(Error::invalid(format!(
                "invalid attribute name {name:?}: a-z, 0-9 and _, starting with a letter (max 40)"
            )));
        }
        let value = if raw.is_empty() {
            Value::Null
        } else {
            serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.to_owned()))
        };
        if out.insert(name.to_owned(), value).is_some() {
            return Err(Error::usage(format!("{name} is given more than once")));
        }
    }
    Ok(out)
}

/// `^[a-z][a-z0-9_]{0,39}$`.
pub fn is_attribute_name(name: &str) -> bool {
    name.len() <= 40
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// Writes personal data to a new or truncated file readable by its owner only.
fn write_private(path: &Path, value: &Value) -> Result<()> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|e| Error::invalid_response(format!("cannot encode the export: {e}")))?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path).map_err(|e| Error::io(&format!("cannot write {}", path.display()), &e))?;
    file.write_all(format!("{text}\n").as_bytes())
        .map_err(|e| Error::io(&format!("cannot write {}", path.display()), &e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn assignments_parse_json_or_text_and_empty_clears() {
        let pairs: Vec<String> =
            ["a=1", "b=hello", "c=", "d=true", "e={\"x\":1}", "f=a=b"].iter().map(|s| (*s).to_owned()).collect();
        let m = parse_assignments(&pairs).unwrap();
        assert_eq!(Value::Object(m), json!({"a": 1, "b": "hello", "c": null, "d": true, "e": {"x": 1}, "f": "a=b"}));
        for bad in ["novalue", "=x", "Bad=1", "a-b=1"] {
            assert!(parse_assignments(&[bad.to_owned()]).is_err(), "{bad}");
        }
        assert!(parse_assignments(&["a=1".to_owned(), "a=2".to_owned()]).is_err());
    }
}
