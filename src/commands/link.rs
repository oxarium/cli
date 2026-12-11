//! `link`, `unlink`.

use serde_json::json;

use super::{Ctx, find_link};
use crate::api::models::Project;
use crate::api::{PageRequest, collect_pages};
use crate::brand;
use crate::cli::LinkArgs;
use crate::config::link::{self, Link};
use crate::context::WorkspaceRef;
use crate::error::{Error, Exit, Result};
use crate::prompt;
use crate::sanitize::display;

pub fn link(ctx: &Ctx, args: LinkArgs) -> Result<Exit> {
    let session = ctx.session()?;
    // A new link is chosen from scratch: the existing one must not decide it.
    let resolver = crate::context::Resolver::new(&session.client, None);
    let ws = resolver.workspace(ctx.global.workspace.as_deref())?;
    let selector = args.target.or_else(|| ctx.global.project.clone());
    let project = match selector {
        Some(sel) => {
            let found = resolver.project(Some(&sel), Some(&ws.id))?;
            session.client.project(&found.id)?.value
        }
        None if prompt::interactive() => choose_project(ctx, &session.client, &ws)?,
        None => return Err(Error::usage("pass the project to link: `link <id|slug|name>`")),
    };
    if project.workspace_id != ws.id {
        return Err(Error::usage("the project belongs to another workspace than --workspace"));
    }
    let environment = match ctx.global.env.as_deref() {
        Some(sel) => {
            let project_ref = crate::context::ProjectRef { id: project.id.clone(), name: Some(project.name.clone()) };
            Some(resolver.environment(&project_ref, Some(sel))?.name)
        }
        None => None,
    };
    let workspace_slug = match ws.slug {
        Some(slug) => Some(slug),
        None => Some(session.client.workspace(&ws.id)?.value.slug),
    };
    let link = Link {
        workspace_id: project.workspace_id.clone(),
        project_id: project.id.clone(),
        workspace_slug,
        project_name: Some(project.name.clone()),
        environment,
    };
    let cwd = std::env::current_dir().map_err(|e| Error::io("cannot read the working directory", &e))?;
    let path = link::save(&cwd, &link)?;
    if ctx.out.is_json() {
        ctx.out.json_value(&json!({ "path": path, "link": link }));
    } else {
        let env = link.environment.as_deref().map(|e| format!(" (environment {})", display(e))).unwrap_or_default();
        ctx.out.success(&format!("Linked {} to project {}{env}", cwd.display(), display(&project.name)));
        ctx.out.note(&format!("Wrote {}", path.display()));
    }
    Ok(Exit::Ok)
}

fn choose_project(ctx: &Ctx, client: &crate::api::Client, ws: &WorkspaceRef) -> Result<Project> {
    let all = PageRequest { all: true, ..Default::default() };
    let projects = collect_pages(&all, |limit, cursor| client.projects_page(&ws.id, limit, cursor))?.value.data;
    if projects.is_empty() {
        return Err(Error::not_found(format!(
            "the workspace has no projects; create one with `{} projects create <name>`",
            brand::BIN_NAME
        )));
    }
    let rows: Vec<Vec<String>> =
        projects.iter().enumerate().map(|(i, p)| vec![(i + 1).to_string(), p.name.clone(), p.slug.clone()]).collect();
    ctx.out.table(&["#", "name", "slug"], &rows);
    let answer = prompt::line("Project number: ")?;
    answer
        .parse::<usize>()
        .ok()
        .and_then(|n| n.checked_sub(1))
        .and_then(|i| projects.get(i).cloned())
        .ok_or_else(|| Error::usage("no project chosen"))
}

pub fn unlink(ctx: &Ctx) -> Result<Exit> {
    let linked = find_link()?;
    if let Some(l) = &linked {
        link::remove(&l.path)?;
    }
    if ctx.out.is_json() {
        ctx.out.json_value(&json!({ "unlinked": linked.as_ref().map(|l| &l.path) }));
    } else if let Some(l) = linked {
        ctx.out.success(&format!("Removed {}", l.path.display()));
    } else {
        ctx.out.line("This directory is not linked.");
    }
    Ok(Exit::Ok)
}
