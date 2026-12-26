//! `apps backups`, `apps backup` and `apps restore`: the disks and the database of the project's app.

use super::apps::{follow, in_production};
use super::{Ctx, Session, confirm_or_yes};
use crate::api::app_backups::{AppBackups, RestoreVersion};
use crate::api::{Change, Json};
use crate::apps::backups;
use crate::brand::BIN_NAME;
use crate::cli::AppsRestoreArgs;
use crate::context::ProjectRef;
use crate::error::{Exit, Result};
use crate::output::short_time;
use crate::sanitize::display;

/// The project and what is known of its backups. A project that is no app says so here.
fn known(ctx: &Ctx, session: &Session) -> Result<(ProjectRef, Json<AppBackups>)> {
    let project = session.resolver().project(ctx.global.project.as_deref(), ctx.global.workspace.as_deref())?;
    let backups = session.client.app_backups(&project.id)?;
    Ok((project, backups))
}

pub fn list(ctx: &Ctx) -> Result<Exit> {
    in_production(ctx)?;
    let (_, page) = known(ctx, &ctx.session()?)?;
    ctx.show(&page, |page| {
        if page.data.is_empty() {
            ctx.out.note("No backup yet.");
        } else {
            let rows: Vec<Vec<String>> = page.data.iter().map(backups::row).collect();
            ctx.out.table(&backups::COLUMNS, &rows);
        }
        for note in backups::notes(page) {
            ctx.out.note(&note);
        }
        if page.undo_until.is_some() {
            ctx.out.note(&format!("`{BIN_NAME} apps restore --undo` goes back to them."));
        }
    });
    Ok(Exit::Ok)
}

pub fn back_up(ctx: &Ctx) -> Result<Exit> {
    in_production(ctx)?;
    let session = ctx.session()?;
    let (project, page) = known(ctx, &session)?;
    backups::can_back_up(&page.value)?;
    match session.client.back_up_app(&project.id, ctx.reason())? {
        Change::Held(approval) => {
            ctx.out.held(&approval);
            Ok(Exit::HeldForApproval)
        }
        Change::Applied(backup) => {
            ctx.show(&backup, |backup| {
                ctx.out.success(&format!("Backup {} is asked for", display(&backup.id)));
                ctx.out.note(&format!(
                    "Its server makes it as soon as it has the time; the app goes on. `{BIN_NAME} apps backups` shows it."
                ));
            });
            Ok(Exit::Ok)
        }
    }
}

/// Also without a question: whoever reads what a script has done, reads this.
fn say(ctx: &Ctx, what: Option<&str>) {
    if let (Some(what), false) = (what, ctx.out.is_json()) {
        ctx.out.note(what);
    }
}

pub fn restore(ctx: &Ctx, args: &AppsRestoreArgs) -> Result<Exit> {
    in_production(ctx)?;
    let session = ctx.session()?;
    let client = &session.client;
    let (project, page) = known(ctx, &session)?;
    let started = match &args.backup {
        Some(id) => {
            let backup = backups::to_restore(&page.value, id)?;
            let coming = backup.databases.iter().flatten().map(|database| &database.service);
            say(ctx, backups::what_comes_back(&page.value, coming));
            let of = short_time(backup.moment.as_deref().unwrap_or(&backup.created_at));
            let question =
                format!("Restart the app with its backup of {of} (UTC)? What it has now is kept for 24 hours.");
            confirm_or_yes(args.yes, &question, "the app stays as it is")?;
            let version = if args.keep_version { RestoreVersion::Now } else { RestoreVersion::Then };
            client
                .restore_app(&project.id, &backup.id, version, ctx.reason())
                .map_err(|e| backups::restore_error(e, version))?
        }
        None => {
            backups::can_undo(&page.value)?;
            let coming = page.value.restore.iter().flat_map(|restore| &restore.databases);
            say(ctx, backups::what_comes_back(&page.value, coming));
            let question = "Restart the app with the disks and the version from before the restore? What it has \
                            written to them since then is gone.";
            confirm_or_yes(args.yes, question, "the app stays as it is")?;
            client.undo_app_restore(&project.id, ctx.reason())?
        }
    };
    let started = match started {
        Change::Applied(started) => started,
        Change::Held(approval) => {
            ctx.out.held(&approval);
            return Ok(Exit::HeldForApproval);
        }
    };
    if !ctx.out.is_json() {
        for (kind, names, what) in [
            ("disk", &started.value.kept_disks, "not in this backup, and stays as it is"),
            ("disk", &started.value.empty_disks, "in no backup, and begins empty"),
            ("database", &started.value.kept_databases, "not in this backup, and stays as it is"),
        ] {
            for name in names {
                ctx.out.line(&format!("{kind:<9}  {}  {what}", display(name)));
            }
        }
    }
    follow(ctx, client, &started.value.deployment_id, &started.raw, &args.wait)
}
