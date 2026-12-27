//! `apps backups`, `apps backup` and `apps restore`: the disks and the database of the project's app. `addons` has the
//! same for one add-on.

use super::apps::{follow, in_production};
use super::{Ctx, confirm_or_yes};
use crate::api::app_backups::{Of, RestoreVersion};
use crate::api::{Change, Client};
use crate::apps::backups;
use crate::cli::AppsRestoreArgs;
use crate::error::{Exit, Result};
use crate::output::short_time;
use crate::sanitize::display;

/// Does one of these with the app that the project is.
pub fn of_the_app(ctx: &Ctx, run: impl FnOnce(&Ctx, &Client, &Of) -> Result<Exit>) -> Result<Exit> {
    in_production(ctx)?;
    let session = ctx.session()?;
    let project = session.resolver().project(ctx.global.project.as_deref(), ctx.global.workspace.as_deref())?;
    run(ctx, &session.client, &Of::App { project_id: project.id })
}

pub fn list(ctx: &Ctx, client: &Client, of: &Of) -> Result<Exit> {
    ctx.show(&client.app_backups(of)?, |page| {
        if page.data.is_empty() {
            ctx.out.note("No backup yet.");
        } else {
            let rows: Vec<Vec<String>> = page.data.iter().map(|backup| backups::row(of, backup)).collect();
            ctx.out.table(&backups::COLUMNS, &rows);
        }
        for note in backups::notes(of, page) {
            ctx.out.note(&note);
        }
        if page.undo_until.is_some() {
            ctx.out.note(&format!("`{} --undo` goes back to it.", of.command("restore")));
        }
    });
    Ok(Exit::Ok)
}

pub fn back_up(ctx: &Ctx, client: &Client, of: &Of) -> Result<Exit> {
    backups::can_back_up(of, &client.app_backups(of)?.value)?;
    match client.back_up_app(of, ctx.reason())? {
        Change::Held(approval) => {
            ctx.out.held(&approval);
            Ok(Exit::HeldForApproval)
        }
        Change::Applied(backup) => {
            ctx.show(&backup, |backup| {
                ctx.out.success(&format!("Backup {} is asked for", display(&backup.id)));
                ctx.out.note(&format!(
                    "Its server makes it as soon as it has the time; the {} goes on. `{}` shows it.",
                    of.word(),
                    of.command("backups")
                ));
            });
            Ok(Exit::Ok)
        }
    }
}

/// Also without a question: whoever reads what a script has done, reads this.
fn say(ctx: &Ctx, what: Option<String>) {
    if let (Some(what), false) = (what, ctx.out.is_json()) {
        ctx.out.note(&what);
    }
}

pub fn restore(ctx: &Ctx, client: &Client, of: &Of, args: &AppsRestoreArgs) -> Result<Exit> {
    let page = client.app_backups(of)?.value;
    let it = of.word();
    let otherwise = format!("the {it} stays as it is");
    let started = match &args.backup {
        Some(id) => {
            let backup = backups::to_restore(of, &page, id)?;
            let coming = backup.databases.iter().flatten().map(|database| &database.service);
            say(ctx, backups::what_comes_back(of, &page, coming));
            let moment = short_time(backup.moment.as_deref().unwrap_or(&backup.created_at));
            let question =
                format!("Restart the {it} with its backup of {moment} (UTC)? What it has now is kept for 24 hours.");
            confirm_or_yes(args.yes, &question, &otherwise)?;
            let version = if args.keep_version { RestoreVersion::Now } else { RestoreVersion::Then };
            client.restore_app(of, &backup.id, version, ctx.reason()).map_err(|e| backups::restore_error(e, version))?
        }
        None => {
            backups::can_undo(&page)?;
            let coming = page.restore.iter().flat_map(|restore| &restore.databases);
            say(ctx, backups::what_comes_back(of, &page, coming));
            let question = format!(
                "Restart the {it} with the data and the version from before the restore? What it has written since \
                 then is gone."
            );
            confirm_or_yes(args.yes, &question, &otherwise)?;
            client.undo_app_restore(of, ctx.reason())?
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
