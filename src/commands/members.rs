//! `members list`. API tokens need the `members:read` scope; without it the
//! API answers `403` (exit code 3).

use super::Ctx;
use crate::cli::MembersCmd;
use crate::error::{Exit, Result};
use crate::output::short_time;

pub fn run(ctx: &Ctx, cmd: MembersCmd) -> Result<Exit> {
    let session = ctx.session()?;
    match cmd {
        MembersCmd::List => {
            let ws = session.resolver().workspace(ctx.global.workspace.as_deref())?;
            let members = session.client.members(&ws.id)?;
            ctx.show(&members, |list| {
                let rows: Vec<Vec<String>> = list
                    .data
                    .iter()
                    .map(|m| vec![m.name.clone(), m.email.clone(), m.role.clone(), short_time(&m.joined_at)])
                    .collect();
                ctx.out.table(&["name", "email", "role", "joined"], &rows);
            });
        }
    }
    Ok(Exit::Ok)
}
