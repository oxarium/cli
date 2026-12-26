//! `projects list|create|get|rename|delete`.

use super::{Ctx, page_request};
use crate::api::collect_pages;
use crate::api::models::Project;
use crate::brand;
use crate::cli::ProjectsCmd;
use crate::error::{Error, Exit, Result};
use crate::output::short_time;
use crate::prompt;
use crate::sanitize::display;

pub fn run(ctx: &Ctx, cmd: ProjectsCmd) -> Result<Exit> {
    let session = ctx.session()?;
    let resolver = session.resolver();
    let client = &session.client;
    match cmd {
        ProjectsCmd::List(page) => {
            let ws = resolver.workspace(ctx.global.workspace.as_deref())?;
            let projects =
                collect_pages(&page_request(&page), |limit, cursor| client.projects_page(&ws.id, limit, cursor))?;
            ctx.show(&projects, |page| {
                let row =
                    |p: &Project| vec![p.name.clone(), p.slug.clone(), p.id.clone(), short_time(&p.created_at), app(p)];
                let mut rows: Vec<Vec<String>> = page.data.iter().map(row).collect();
                let mut headers = vec!["name", "slug", "id", "created", "app"];
                if page.data.iter().all(|p| p.app.is_none()) {
                    headers.pop();
                    rows.iter_mut().for_each(|row| row.truncate(headers.len()));
                }
                ctx.out.table(&headers, &rows);
            });
            ctx.more_hint(projects.value.next_cursor.as_deref());
        }
        ProjectsCmd::Create { name } => {
            let ws = resolver.workspace(ctx.global.workspace.as_deref())?;
            let project = client.create_project(&ws.id, &name, ctx.reason())?;
            ctx.show(&project, |p| {
                ctx.out.success(&format!(
                    "Created project {} ({}) with a production environment",
                    display(&p.name),
                    p.id
                ));
                ctx.out.note(&format!("Link this directory to it: {} link {}", brand::BIN_NAME, p.slug));
            });
        }
        ProjectsCmd::Get { target } => {
            let selector = target.or_else(|| ctx.global.project.clone());
            let target = resolver.project(selector.as_deref(), ctx.global.workspace.as_deref())?;
            let project = client.project(&target.id)?;
            ctx.show(&project, |p| ctx.out.fields(&project_fields(p)));
        }
        ProjectsCmd::Rename { new_name } => {
            let target = resolver.project(ctx.global.project.as_deref(), ctx.global.workspace.as_deref())?;
            let project = client.rename_project(&target.id, &new_name, ctx.reason())?;
            ctx.show(&project, |p| {
                ctx.out.success(&format!("Renamed project to {} (slug {})", display(&p.name), p.slug))
            });
        }
        ProjectsCmd::Delete { target, confirm } => {
            let selector = target.or_else(|| ctx.global.project.clone());
            let target = resolver.project(selector.as_deref(), ctx.global.workspace.as_deref())?;
            let project = client.project(&target.id)?.value;
            let typed = match confirm {
                Some(name) => name,
                None if prompt::interactive() => {
                    ctx.out.warn(&format!(
                        "This deletes project {} with all its environments and variables.",
                        display(&project.name)
                    ));
                    prompt::line("Type the project name to confirm: ")?
                }
                None => return Err(Error::usage("pass --confirm <project name> to delete without a prompt")),
            };
            if typed != project.name {
                return Err(Error::usage("the name does not match; nothing was deleted"));
            }
            client.delete_project(&project.id, &typed, ctx.reason())?;
            if !ctx.out.is_json() {
                ctx.out.success(&format!("Deleted project {}", display(&project.name)));
            }
        }
    }
    Ok(Exit::Ok)
}

/// The app that the project was installed as, or nothing.
fn app(p: &Project) -> String {
    p.app.as_ref().map(|app| app.slug.clone().unwrap_or_else(|| "a compose file".to_owned())).unwrap_or_default()
}

fn project_fields(p: &Project) -> Vec<(&'static str, String)> {
    let mut fields = vec![
        ("Name", p.name.clone()),
        ("Slug", p.slug.clone()),
        ("Id", p.id.clone()),
        ("Workspace", p.workspace_id.clone()),
        ("Created", short_time(&p.created_at)),
        ("Updated", short_time(&p.updated_at)),
    ];
    if p.app.is_some() {
        fields.push(("App", app(p)));
    }
    fields
}
