//! `apps backups`, `apps backup` and `apps restore`: the disks of the project's app.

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

pub fn restore(ctx: &Ctx, args: &AppsRestoreArgs) -> Result<Exit> {
    in_production(ctx)?;
    let session = ctx.session()?;
    let client = &session.client;
    let (project, page) = known(ctx, &session)?;
    let started = match &args.backup {
        Some(id) => {
            let backup = backups::to_restore(&page.value, id)?;
            let of = short_time(backup.moment.as_deref().unwrap_or(&backup.created_at));
            let question =
                format!("Restart the app with its disks from {of} (UTC)? The ones it has now are kept for 24 hours.");
            confirm_or_yes(args.yes, &question, "the app stays as it is")?;
            let version = if args.keep_version { RestoreVersion::Now } else { RestoreVersion::Then };
            client
                .restore_app(&project.id, &backup.id, version, ctx.reason())
                .map_err(|e| backups::restore_error(e, version))?
        }
        None => {
            backups::can_undo(&page.value)?;
            let question = "Go back to the disks and the version from before the restore? What the app has written \
                            since then is gone.";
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
        for (disks, what) in [
            (&started.value.kept_disks, "not in this backup, and stays as it is"),
            (&started.value.empty_disks, "in no backup, and begins empty"),
        ] {
            for disk in disks {
                ctx.out.line(&format!("disk       {}  {what}", display(disk)));
            }
        }
    }
    follow(ctx, client, &started.value.deployment_id, &started.raw, &args.wait)
}
