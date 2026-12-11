//! `db ...`: managed Postgres (iteration 3, `contract/database.md`).
//!
//! Every command acts on the database of the selected environment (`--env` or
//! the link), or on the workspace's Workspace DB with `--workspace-db`.
//! Changes a token makes on production are held for approval (exit 10).

mod query;
pub mod render;
mod tunnel;

use serde_json::{Value, json};

use super::{Ctx, Session};
use crate::api::databases::{RestoreTarget, is_valid_extension_name};
use crate::api::models::{Database, Schema, SchemaTable};
use crate::api::{Change, Json};
use crate::brand;
use crate::cli::{DbArgs, DbCmd, DbRole, DbWorkspaceCmd, ExtensionsCmd, SessionsCmd};
use crate::error::{Error, Exit, Result};
use crate::output::{format_bytes, short_time};
use crate::prompt;
use crate::sanitize::display;
use crate::timeutil;

/// Shown when a token meets the human-only side of the Workspace DB.
pub const WORKSPACE_DB_DASHBOARD_HINT: &str = "The Workspace DB is created, and projects are given access to it, by \
     workspace owners and admins in the dashboard; API tokens can only read it (scope databases:read).";

/// Lifetime of a temporary login (`ttl_s` 60-28800).
const MIN_TTL: std::time::Duration = std::time::Duration::from_secs(60);
const MAX_TTL: std::time::Duration = std::time::Duration::from_secs(28_800);

/// The database a command acts on.
pub struct Target {
    pub database: Json<Database>,
    /// `shop/production`, or `Workspace DB of acme`.
    pub label: String,
}

pub fn run(ctx: &Ctx, args: DbArgs) -> Result<Exit> {
    let DbArgs { workspace_db, command } = args;
    // Local checks first: nothing is sent for a bad argument.
    match &command {
        DbCmd::List if workspace_db => {
            return Err(Error::usage(format!(
                "`db list` lists the project's databases; use `{} db workspace info` for the Workspace DB",
                brand::BIN_NAME
            )));
        }
        c if workspace_db && is_write(c) => {
            return Err(Error::usage(format!(
                "the Workspace DB counts as production and only workspace owners and admins change it, in the \
                 dashboard. Tokens can read it: info, schema, backups, read-only queries, readonly logins and \
                 `{} db --workspace-db tunnel`.",
                brand::BIN_NAME
            )));
        }
        DbCmd::Restore(r) if r.confirm.is_none() && !prompt::interactive() => {
            return Err(Error::usage("pass --confirm <database ref> to restore without a prompt"));
        }
        DbCmd::Rotate { yes: false, .. } if !prompt::interactive() => {
            return Err(Error::usage("pass --yes to rotate without a prompt"));
        }
        DbCmd::Sessions { command: Some(SessionsCmd::Create { ttl: Some(ttl), .. }) }
        | DbCmd::Tunnel(crate::cli::TunnelArgs { ttl: Some(ttl), .. })
            if !(MIN_TTL..=MAX_TTL).contains(ttl) =>
        {
            return Err(Error::usage("--ttl must be between 1m and 8h"));
        }
        DbCmd::Extensions { command: Some(ExtensionsCmd::Add { name } | ExtensionsCmd::Remove { name }) }
            if !is_valid_extension_name(name) =>
        {
            return Err(Error::invalid(format!(
                "invalid extension name {name:?}; `{} db extensions` lists the allowed ones",
                brand::BIN_NAME
            )));
        }
        _ => {}
    }
    if let DbCmd::Query(args) = command {
        let q = query::prepare(ctx, args)?;
        let session = ctx.session()?;
        let target = resolve(ctx, &session, workspace_db)?;
        return query::run(ctx, &session.client, &target.database.value.id, &q);
    }
    let restore_target = match &command {
        DbCmd::Restore(r) => Some(restore_target(r.time.as_deref(), r.backup.as_deref())?),
        _ => None,
    };

    let session = ctx.session()?;
    match command {
        DbCmd::List => list(ctx, &session),
        DbCmd::Create => create(ctx, &session),
        DbCmd::Workspace(DbWorkspaceCmd::Info) => workspace_info(ctx, &session),
        DbCmd::Tunnel(args) => {
            let target = resolve(ctx, &session, workspace_db)?;
            tunnel::run(ctx, &session.client, &target, args)
        }
        other => {
            let target = resolve(ctx, &session, workspace_db)?;
            on_database(ctx, &session, &target, other, restore_target)
        }
    }
}

fn restore_target(time: Option<&str>, backup: Option<&str>) -> Result<RestoreTarget> {
    match (time, backup) {
        (Some(time), None) => {
            timeutil::point_in_time(time, timeutil::now_unix()).map(RestoreTarget::Time).map_err(Error::usage)
        }
        (None, Some(name)) if !name.trim().is_empty() && name.len() <= 128 => {
            Ok(RestoreTarget::Backup(name.to_owned()))
        }
        (None, Some(_)) => Err(Error::usage("the backup name must be 1-128 characters (see `db backups`)")),
        _ => Err(Error::usage("pass either --time or --backup")),
    }
}

/// Finds the database of the selected environment, or the Workspace DB.
pub fn resolve(ctx: &Ctx, session: &Session, workspace_db: bool) -> Result<Target> {
    let resolver = session.resolver();
    let client = &session.client;
    if workspace_db {
        let ws = resolver.workspace(ctx.global.workspace.as_deref())?;
        let database = client.workspace_database(&ws.id).map_err(workspace_db_hint)?;
        let label = format!("Workspace DB of {}", ws.slug.as_deref().unwrap_or(&ws.id));
        return Ok(Target { database, label });
    }
    let project = resolver.project(ctx.global.project.as_deref(), ctx.global.workspace.as_deref())?;
    let env = resolver.environment(&project, ctx.global.env.as_deref())?;
    let label = format!("{}/{}", project.name.as_deref().unwrap_or(&project.id), env.name);
    match client.environment_database(&project.id, &env.id)? {
        Some(database) => Ok(Target { database, label }),
        None => Err(Error::not_found(format!(
            "{} has no database; create one with `{} db create --env {}`",
            display(&label),
            brand::BIN_NAME,
            display(&env.name)
        ))),
    }
}

fn workspace_db_hint(err: Error) -> Error {
    err.with_hint_for("forbidden", WORKSPACE_DB_DASHBOARD_HINT).with_hint_for(
        "not_found",
        "This workspace has no Workspace DB. Workspace owners and admins create it in the dashboard; API tokens \
         cannot.",
    )
}

fn list(ctx: &Ctx, session: &Session) -> Result<Exit> {
    let resolver = session.resolver();
    let client = &session.client;
    let project = resolver.project(ctx.global.project.as_deref(), ctx.global.workspace.as_deref())?;
    let databases = client.project_databases(&project.id)?;
    if ctx.out.is_json() {
        ctx.out.json_value(&databases.raw);
        return Ok(Exit::Ok);
    }
    let environments = client.environments(&project.id)?.value.data;
    let env_name = |id: Option<&str>| {
        environments
            .iter()
            .find(|e| Some(e.id.as_str()) == id)
            .map_or_else(|| id.unwrap_or("").to_owned(), |e| e.name.clone())
    };
    let rows: Vec<Vec<String>> = databases
        .value
        .data
        .iter()
        .map(|d| {
            vec![
                env_name(d.environment_id.as_deref()),
                d.db_ref.clone(),
                status_text(d),
                d.tier.clone(),
                size_text(d),
                d.connections.map(|c| c.to_string()).unwrap_or_default(),
                d.id.clone(),
            ]
        })
        .collect();
    if rows.is_empty() {
        ctx.out.note(&format!("No databases yet; create one with `{} db create --env <name>`.", brand::BIN_NAME));
    } else {
        ctx.out.table(&["environment", "ref", "status", "tier", "size", "connections", "id"], &rows);
    }
    Ok(Exit::Ok)
}

fn create(ctx: &Ctx, session: &Session) -> Result<Exit> {
    let resolver = session.resolver();
    let project = resolver.project(ctx.global.project.as_deref(), ctx.global.workspace.as_deref())?;
    let env = resolver.environment(&project, ctx.global.env.as_deref())?;
    let label = format!("{}/{}", project.name.as_deref().unwrap_or(&project.id), env.name);
    match session.client.create_database(&env.id, ctx.reason())? {
        Change::Applied(db) => {
            ctx.show(&db, |d| {
                ctx.out.success(&format!(
                    "Creating database {} for {} (status {})",
                    display(&d.db_ref),
                    display(&label),
                    display(&d.status)
                ));
                ctx.out.note(&format!(
                    "The platform writes {} into the environment. `{} db info` shows when it is ready.",
                    display(&managed_variables(d)),
                    brand::BIN_NAME
                ));
            });
            Ok(Exit::Ok)
        }
        Change::Held(approval) => {
            ctx.out.held(&approval);
            Ok(Exit::HeldForApproval)
        }
    }
}

fn managed_variables(d: &Database) -> String {
    if d.connection.variables.is_empty() {
        "DATABASE_URL and DATABASE_MIGRATION_URL".to_owned()
    } else {
        d.connection.variables.join(", ")
    }
}

fn held(ctx: &Ctx, approval: &Json<crate::api::models::Approval>) -> Exit {
    ctx.out.held(approval);
    Exit::HeldForApproval
}

fn on_database(
    ctx: &Ctx,
    session: &Session,
    target: &Target,
    command: DbCmd,
    restore: Option<RestoreTarget>,
) -> Result<Exit> {
    let client = &session.client;
    let db = &target.database.value;
    let id = db.id.as_str();
    let what = format!("{} ({})", display(&db.db_ref), display(&target.label));
    match command {
        DbCmd::Info => ctx.show(&target.database, |d| ctx.out.fields(&database_fields(d, &target.label))),
        DbCmd::Backups => {
            let backups = client.backups(id)?;
            ctx.show(&backups, |b| {
                ctx.out.fields(&[
                    ("Mode", b.mode.clone()),
                    ("Restore window", window(b.earliest_restore_at.as_deref(), b.latest_restore_at.as_deref())),
                ]);
                let rows: Vec<Vec<String>> = b
                    .data
                    .iter()
                    .map(|x| {
                        vec![
                            x.name.clone(),
                            short_time(&x.started_at),
                            short_time(&x.finished_at),
                            x.size_bytes.map(format_bytes).unwrap_or_default(),
                        ]
                    })
                    .collect();
                ctx.out.line("");
                ctx.out.table(&["name", "started", "finished", "size"], &rows);
            });
        }
        DbCmd::Backup => match client.request_backup(id, ctx.reason())? {
            Change::Applied(()) => {
                if !ctx.out.is_json() {
                    ctx.out.success(&format!(
                        "Backup of {what} requested; `{} db backups` lists it when done",
                        brand::BIN_NAME
                    ));
                }
            }
            Change::Held(approval) => return Ok(held(ctx, &approval)),
        },
        DbCmd::Restore(args) => {
            let restore = restore.ok_or_else(|| Error::usage("pass either --time or --backup"))?;
            let to = match &restore {
                RestoreTarget::Time(t) => format!("its state at {t}"),
                RestoreTarget::Backup(b) => format!("backup {}", display(b)),
            };
            if matches!(restore, RestoreTarget::Time(_)) && db.backup.mode == "daily" {
                // The API answers 422 restore_target_out_of_range; say why, with the backups.
                let window = restore_window(client, id).map(|w| format!(" {w}")).unwrap_or_default();
                return Err(Error::invalid(format!(
                    "{what} keeps daily backups, so it can be restored to a backup, not to a time.{window} Pass \
                     --backup NAME."
                )));
            }
            let typed = match args.confirm {
                Some(r) => r,
                None if prompt::interactive() => {
                    ctx.out.warn(&format!(
                        "This replaces every table of database {what} with {to}. Changes made after that are lost; \
                         clients reconnect once."
                    ));
                    prompt::line("Type the database ref to confirm: ")?
                }
                None => return Err(Error::usage("pass --confirm <database ref> to restore without a prompt")),
            };
            if typed != db.db_ref {
                return Err(Error::usage("the ref does not match the database; nothing was restored"));
            }
            let restored = client.restore(id, &restore, &typed, ctx.reason()).map_err(|err| {
                let out_of_range = matches!(&err, Error::Api(api) if api.problem.code == "restore_target_out_of_range");
                let window = if out_of_range { restore_window(client, id) } else { None };
                err.with_context(window)
            })?;
            match restored {
                Change::Applied(d) => ctx.show(&d, |d| {
                    ctx.out.success(&format!("Restoring {what} to {to} (status {})", display(&d.status)));
                }),
                Change::Held(approval) => return Ok(held(ctx, &approval)),
            }
        }
        DbCmd::Rotate { role, yes } => {
            let variable = match role {
                crate::cli::RotateRole::App => "DATABASE_URL",
                crate::cli::RotateRole::Migration => "DATABASE_MIGRATION_URL",
            };
            if !yes {
                if !prompt::interactive() {
                    return Err(Error::usage("pass --yes to rotate without a prompt"));
                }
                let question = format!(
                    "Rotate the {} password of {what}? The old password stops working; apps need the new {variable}.",
                    role.as_str()
                );
                if !prompt::confirm(&question)? {
                    return Err(Error::usage("cancelled; nothing was changed"));
                }
            }
            match client.rotate_credentials(id, role.as_str(), ctx.reason())? {
                Change::Applied(()) => {
                    if !ctx.out.is_json() {
                        ctx.out.success(&format!("Rotated the {} password of {what}", role.as_str()));
                        ctx.out.note(&format!(
                            "{variable} holds the new password. Redeploy or restart apps that read it."
                        ));
                    }
                }
                Change::Held(approval) => return Ok(held(ctx, &approval)),
            }
        }
        DbCmd::Extensions { command } => match command.unwrap_or(ExtensionsCmd::List) {
            ExtensionsCmd::List => {
                let list = client.extensions(id)?;
                ctx.show(&list, |l| {
                    let rows: Vec<Vec<String>> = l
                        .data
                        .iter()
                        .map(|e| {
                            vec![
                                e.name.clone(),
                                if e.installed { "yes".into() } else { "no".into() },
                                e.version.clone().unwrap_or_default(),
                            ]
                        })
                        .collect();
                    ctx.out.table(&["extension", "installed", "version"], &rows);
                });
            }
            ExtensionsCmd::Add { name } => match client.add_extension(id, &name, ctx.reason())? {
                Change::Applied(ext) => ctx.show(&ext, |e| {
                    ctx.out.success(&format!(
                        "Extension {} {} in {what}",
                        display(&e.name),
                        if e.installed { "installed" } else { "is being installed" }
                    ));
                }),
                Change::Held(approval) => return Ok(held(ctx, &approval)),
            },
            ExtensionsCmd::Remove { name } => match client.remove_extension(id, &name, ctx.reason())? {
                Change::Applied(()) => {
                    if !ctx.out.is_json() {
                        ctx.out.success(&format!("Extension {} is being dropped from {what}", display(&name)));
                    }
                }
                Change::Held(approval) => return Ok(held(ctx, &approval)),
            },
        },
        DbCmd::Schema { table } => {
            let schema = client.schema(id)?;
            match table {
                None => ctx.show(&schema, |s| {
                    ctx.out.table(&["schema", "table", "kind", "rows", "size"], &schema_rows(&s.schemas))
                }),
                Some(name) => {
                    let (index, table) = find_table(&schema.value.schemas, &name)?;
                    if ctx.out.is_json() {
                        let raw = schema.raw["schemas"][index.0]["tables"][index.1].clone();
                        ctx.out.json_value(&raw);
                    } else {
                        ctx.out.table(&["column", "type", "nullable", "key", "default"], &column_rows(table));
                    }
                }
            }
        }
        DbCmd::Sessions { command } => return sessions(ctx, session, target, command.unwrap_or(SessionsCmd::List)),
        DbCmd::List | DbCmd::Create | DbCmd::Query(_) | DbCmd::Tunnel(_) | DbCmd::Workspace(_) => {
            return Err(Error::usage("unexpected command"));
        }
    }
    Ok(Exit::Ok)
}

fn sessions(ctx: &Ctx, session: &Session, target: &Target, command: SessionsCmd) -> Result<Exit> {
    let client = &session.client;
    let db = &target.database.value;
    match command {
        SessionsCmd::List => {
            let list = client.db_sessions(&db.id)?;
            ctx.show(&list, |l| {
                let rows: Vec<Vec<String>> = l
                    .data
                    .iter()
                    .map(|s| {
                        vec![
                            s.id.clone(),
                            s.username.clone(),
                            s.role.clone(),
                            s.created_by.as_ref().map(|a| a.label()).unwrap_or_default(),
                            short_time(&s.created_at),
                            short_time(&s.expires_at),
                        ]
                    })
                    .collect();
                ctx.out.table(&["id", "username", "role", "created by", "created", "expires"], &rows);
            });
        }
        SessionsCmd::Create { role, ttl, approval } => {
            let ttl_s = ttl.map(|t| t.as_secs());
            match client.create_db_session(&db.id, role.as_str(), ttl_s, ctx.reason(), approval.as_deref())? {
                Change::Applied(created) => ctx.show(&created, |c| {
                    let s = &c.session;
                    ctx.out.success(&format!(
                        "Created temporary login {} ({}) for {}, expires {}",
                        display(&s.username),
                        display(&s.role),
                        display(&db.db_ref),
                        short_time(&s.expires_at)
                    ));
                    ctx.out.fields(&[
                        ("username", s.username.clone()),
                        ("password", c.password.clone()),
                        ("id", s.id.clone()),
                    ]);
                    ctx.out.note(&format!(
                        "The password is shown only this once. Revoke the login with `{} db sessions revoke {}`.",
                        brand::BIN_NAME,
                        display(&s.id)
                    ));
                }),
                Change::Held(approval) => return Ok(held(ctx, &approval)),
            }
        }
        SessionsCmd::Revoke { id } => {
            client.revoke_db_session(&db.id, &id, ctx.reason())?;
            if !ctx.out.is_json() {
                ctx.out.success(&format!("Revoked temporary login {id}"));
            }
        }
    }
    Ok(Exit::Ok)
}

fn workspace_info(ctx: &Ctx, session: &Session) -> Result<Exit> {
    let resolver = session.resolver();
    let client = &session.client;
    let ws = resolver.workspace(ctx.global.workspace.as_deref())?;
    let database = client.workspace_database(&ws.id).map_err(workspace_db_hint)?;
    let access = client.workspace_database_access(&ws.id);
    if ctx.out.is_json() {
        let access = access.as_ref().map_or(Value::Null, |a| a.raw.get("data").cloned().unwrap_or(Value::Null));
        ctx.out.json_value(&json!({ "database": database.raw, "access": access }));
        return Ok(Exit::Ok);
    }
    let label = format!("Workspace DB of {}", ws.slug.as_deref().unwrap_or(&ws.id));
    ctx.out.fields(&database_fields(&database.value, &label));
    match access {
        Ok(access) => {
            let rows: Vec<Vec<String>> = access
                .value
                .data
                .iter()
                .map(|a| {
                    let grants: Vec<String> = a
                        .grants
                        .iter()
                        .map(|g| {
                            format!(
                                "{}.{}: {}",
                                g.schema.as_deref().unwrap_or("shared"),
                                g.table,
                                g.privileges.join(", ")
                            )
                        })
                        .collect();
                    vec![a.project_name.clone(), a.role.clone(), grants.join("; ")]
                })
                .collect();
            ctx.out.line("");
            ctx.out.table(&["project", "role", "grants"], &rows);
        }
        Err(err) => ctx.out.warn(&format!("project access is not shown: {}", display(&err.to_string()))),
    }
    ctx.out.note(WORKSPACE_DB_DASHBOARD_HINT);
    Ok(Exit::Ok)
}

/// `Restore window: ... Latest backups: ...`, from `GET .../backups` (terminal-safe).
fn restore_window(client: &crate::api::Client, database_id: &str) -> Option<String> {
    let b = client.backups(database_id).ok()?.value;
    let mut text = format!(
        "Restore window ({}): {}.",
        display(&b.mode),
        window(b.earliest_restore_at.as_deref(), b.latest_restore_at.as_deref())
    );
    let mut backups: Vec<&crate::api::models::Backup> = b.data.iter().collect();
    backups.sort_by(|x, y| y.finished_at.cmp(&x.finished_at));
    let names: Vec<String> = backups.iter().take(5).map(|x| display(&x.name)).collect();
    if !names.is_empty() {
        text.push_str(&format!(" Latest backups: {}.", names.join(", ")));
    }
    Some(text)
}

/// Commands that change a database. The Workspace DB counts as production and its
/// changes are human-only (tokens get 403 and no approval is created).
fn is_write(command: &DbCmd) -> bool {
    match command {
        DbCmd::Create | DbCmd::Backup | DbCmd::Restore(_) | DbCmd::Rotate { .. } => true,
        DbCmd::Extensions { command: Some(ExtensionsCmd::Add { .. } | ExtensionsCmd::Remove { .. }) } => true,
        DbCmd::Query(q) => q.write,
        DbCmd::Sessions { command: Some(SessionsCmd::Create { role, .. }) } => *role != DbRole::Readonly,
        DbCmd::Tunnel(t) => t.role != DbRole::Readonly,
        _ => false,
    }
}

fn status_text(d: &Database) -> String {
    match &d.status_message {
        Some(m) => format!("{} ({m})", d.status),
        None => d.status.clone(),
    }
}

fn size_text(d: &Database) -> String {
    match (d.size_bytes, d.quota_bytes) {
        (Some(size), Some(quota)) if quota > 0 => {
            format!("{} of {} ({}%)", format_bytes(size), format_bytes(quota), size.saturating_mul(100) / quota)
        }
        (Some(size), _) => format_bytes(size),
        (None, Some(quota)) => format!("? of {}", format_bytes(quota)),
        (None, None) => String::new(),
    }
}

fn window(earliest: Option<&str>, latest: Option<&str>) -> String {
    match (earliest, latest) {
        (Some(e), Some(l)) => format!("{} – {} (UTC)", short_time(e), short_time(l)),
        _ => "none yet (no backup has finished)".to_owned(),
    }
}

fn database_fields(d: &Database, label: &str) -> Vec<(&'static str, String)> {
    let mut fields = vec![
        ("Ref", d.db_ref.clone()),
        ("Id", d.id.clone()),
        ("For", if d.kind.is_empty() { label.to_owned() } else { format!("{label} ({} database)", d.kind) }),
        ("Status", status_text(d)),
        ("Tier", d.tier.clone()),
        ("Postgres", d.postgres_version.clone()),
        ("Size", size_text(d)),
        ("Connections", d.connections.map_or_else(|| "unknown".to_owned(), |c| c.to_string())),
    ];
    if let Some(at) = &d.last_active_at {
        fields.push(("Last active", short_time(at)));
    }
    fields.push((
        "Sleeps",
        d.sleep_after_s.map_or_else(
            || "never".to_owned(),
            |s| format!("after {} without connections", timeutil::format_duration(std::time::Duration::from_secs(s))),
        ),
    ));
    if let Some(ms) = d.statement_timeout_ms {
        fields.push(("Statement timeout", timeutil::format_duration(std::time::Duration::from_millis(ms))));
    }
    fields.push(("Extensions", if d.extensions.is_empty() { "none".to_owned() } else { d.extensions.join(", ") }));
    let c = &d.connection;
    fields.push(("Host", format!("{}:{}", c.host, c.port)));
    fields.push(("Database", c.database.clone()));
    let users: Vec<String> = c.users.iter().map(|(role, user)| format!("{role} {user}")).collect();
    fields.push(("Users", users.join(", ")));
    fields.push(("Variables", c.variables.join(", ")));
    let b = &d.backup;
    let health = if b.healthy { "healthy" } else { "NOT healthy (WAL archiving failing or no backup in 36 h)" };
    fields.push(("Backups", format!("{}, kept {} days, {health}", b.mode, b.retention_days)));
    fields.push(("Restore window", window(b.earliest_restore_at.as_deref(), b.latest_restore_at.as_deref())));
    if let Some(at) = &b.last_backup_at {
        fields.push(("Last backup", short_time(at)));
    }
    fields.push(("Created", short_time(&d.created_at)));
    fields
}

fn schema_rows(schemas: &[Schema]) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    for s in schemas {
        let name = if s.locked { format!("{} (locked)", s.name) } else { s.name.clone() };
        if s.tables.is_empty() {
            rows.push(vec![name.clone(), String::new(), String::new(), String::new(), String::new()]);
        }
        for t in &s.tables {
            rows.push(vec![
                name.clone(),
                t.name.clone(),
                t.kind.clone(),
                t.rows_estimate.map(|r| r.to_string()).unwrap_or_default(),
                t.size_bytes.map(format_bytes).unwrap_or_default(),
            ]);
        }
    }
    rows
}

fn find_table<'a>(schemas: &'a [Schema], name: &str) -> Result<((usize, usize), &'a SchemaTable)> {
    let (schema, table) = match name.split_once('.') {
        Some((s, t)) => (Some(s), t),
        None => (None, name),
    };
    let matches: Vec<((usize, usize), &SchemaTable)> = schemas
        .iter()
        .enumerate()
        .filter(|(_, s)| schema.is_none_or(|want| s.name == want))
        .flat_map(|(si, s)| {
            s.tables.iter().enumerate().filter(|(_, t)| t.name == table).map(move |(ti, t)| ((si, ti), t))
        })
        .collect();
    match matches.as_slice() {
        [one] => Ok(*one),
        [] => Err(Error::not_found(format!("table {name:?} not found; `{} db schema` lists them", brand::BIN_NAME))),
        _ => Err(Error::usage(format!("{name:?} is in several schemas; use schema.table"))),
    }
}

fn column_rows(table: &SchemaTable) -> Vec<Vec<String>> {
    table
        .columns
        .iter()
        .map(|c| {
            vec![
                c.name.clone(),
                c.column_type.clone(),
                if c.nullable { "yes".into() } else { "no".into() },
                if c.primary_key { "primary".into() } else { String::new() },
                c.default.clone().unwrap_or_default(),
            ]
        })
        .collect()
}
