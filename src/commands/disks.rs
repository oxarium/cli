//! `disks`: what the project's own services keep from one version to the next, and the backups of it.

use super::deploy::{label, target};
use super::{Ctx, app_backups};
use crate::api::Client;
use crate::api::app_backups::Of;
use crate::cli::{DisksArgs, DisksCmd};
use crate::deploy::disks;
use crate::deploy::needs::Reader;
use crate::error::{Error, Exit, Result};
use crate::sanitize::display;

pub fn run(ctx: &Ctx, args: DisksArgs) -> Result<Exit> {
    match args.cmd.unwrap_or(DisksCmd::List) {
        DisksCmd::List => list(ctx),
        DisksCmd::Backups => with_backups(ctx, app_backups::list),
        DisksCmd::Backup => with_backups(ctx, app_backups::back_up),
        DisksCmd::Restore(args) => with_backups(ctx, |ctx, client, of| app_backups::restore(ctx, client, of, &args)),
    }
}

fn list(ctx: &Ctx) -> Result<Exit> {
    let session = ctx.session()?;
    let (project, env) = target(ctx, &session)?;
    let list = session.client.disks(&env.id)?;
    ctx.show(&list, |list| {
        if list.data.is_empty() {
            ctx.out.note(&disks::none_text(&display(&label(&project, &env))));
            return;
        }
        let rows: Vec<Vec<String>> = list.data.iter().map(disks::row).collect();
        ctx.out.table(&disks::COLUMNS, &rows);
        for note in disks::notes(&list.data, env.is_production(), Reader::Person) {
            ctx.out.note(&note);
        }
    });
    Ok(Exit::Ok)
}

/// Does with the backups of production what `apps` does with those of an app. A preview has none.
fn with_backups(ctx: &Ctx, run: impl FnOnce(&Ctx, &Client, &Of) -> Result<Exit>) -> Result<Exit> {
    let session = ctx.session()?;
    let resolver = session.resolver();
    let project = resolver.project(ctx.global.project.as_deref(), ctx.global.workspace.as_deref())?;
    let env = match ctx.global.env.as_deref() {
        Some(name) => resolver.environment(&project, Some(name))?,
        None => resolver.production(&project)?,
    };
    if !env.is_production() {
        return Err(Error::usage("the disks of a preview are not backed up: they end with it"));
    }
    let of = match session.client.disks(&env.id) {
        // It is an app: its backups have its databases, too.
        Err(error) if error.code() == "not_found" => Of::App { project_id: project.id },
        disks => disks.map(|_| Of::Services { project_id: project.id })?,
    };
    run(ctx, &session.client, &of)
}
