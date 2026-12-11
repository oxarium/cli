//! `workspaces list|get`.

use super::Ctx;
use crate::cli::WorkspacesCmd;
use crate::error::{Exit, Result};
use crate::output::short_time;

pub fn run(ctx: &Ctx, cmd: WorkspacesCmd) -> Result<Exit> {
    let session = ctx.session()?;
    match cmd {
        WorkspacesCmd::List => {
            let list = session.client.workspaces()?;
            ctx.show(&list, |list| {
                let rows: Vec<Vec<String>> = list
                    .data
                    .iter()
                    .map(|w| vec![w.name.clone(), w.slug.clone(), w.role.clone(), w.id.clone()])
                    .collect();
                ctx.out.table(&["name", "slug", "role", "id"], &rows);
            });
        }
        WorkspacesCmd::Get { target } => {
            let selector = target.or_else(|| ctx.global.workspace.clone());
            let ws = session.resolver().workspace(selector.as_deref())?;
            let workspace = session.client.workspace(&ws.id)?;
            ctx.show(&workspace, |w| {
                ctx.out.fields(&[
                    ("Name", w.name.clone()),
                    ("Slug", w.slug.clone()),
                    ("Role", w.role.clone()),
                    ("Id", w.id.clone()),
                    ("Created", short_time(&w.created_at)),
                ]);
            });
        }
    }
    Ok(Exit::Ok)
}
