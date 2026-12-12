//! `envs list|create|delete`.

use super::Ctx;
use crate::cli::EnvsCmd;
use crate::error::{Error, Exit, Result};
use crate::output::short_time;
use crate::prompt;
use crate::sanitize::display;

pub fn run(ctx: &Ctx, cmd: EnvsCmd) -> Result<Exit> {
    let session = ctx.session()?;
    let resolver = session.resolver();
    let client = &session.client;
    let project = resolver.project(ctx.global.project.as_deref(), ctx.global.workspace.as_deref())?;
    match cmd {
        EnvsCmd::List => {
            let envs = client.environments(&project.id)?;
            ctx.show(&envs, |list| {
                let rows: Vec<Vec<String>> = list
                    .data
                    .iter()
                    .map(|e| {
                        vec![
                            e.name.clone(),
                            e.kind.clone(),
                            e.variables_count.to_string(),
                            e.id.clone(),
                            short_time(&e.created_at),
                        ]
                    })
                    .collect();
                ctx.out.table(&["name", "kind", "variables", "id", "created"], &rows);
            });
        }
        EnvsCmd::Create { name } => {
            let env = client.create_environment(&project.id, &name, ctx.reason())?;
            ctx.show(&env, |e| {
                ctx.out.success(&format!("Created preview environment {} ({})", display(&e.name), e.id))
            });
        }
        EnvsCmd::Delete { environment, branch, yes } => {
            let env = match (&environment, &branch) {
                (Some(environment), _) => resolver.environment(&project, Some(environment))?,
                // The preview of a branch is found by the branch the API recorded,
                // not by rebuilding its generated name.
                (None, Some(branch)) => client
                    .environments(&project.id)?
                    .value
                    .data
                    .into_iter()
                    .find(|e| e.kind != "production" && e.git_branch.as_deref() == Some(branch.as_str()))
                    .ok_or_else(|| Error::not_found(format!("no preview environment for the branch {branch:?}")))?,
                (None, None) => return Err(Error::usage("pass an environment or --branch")),
            };
            if !yes {
                if !prompt::interactive() {
                    return Err(Error::usage("pass --yes to delete without a prompt"));
                }
                let question =
                    format!("Delete environment {} and its {} variable(s)?", display(&env.name), env.variables_count);
                if !prompt::confirm(&question)? {
                    return Err(Error::usage("cancelled; nothing was deleted"));
                }
            }
            client.delete_environment(&env.id, ctx.reason())?;
            if !ctx.out.is_json() {
                ctx.out.success(&format!("Deleted environment {}", display(&env.name)));
            }
        }
    }
    Ok(Exit::Ok)
}
