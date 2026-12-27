//! Resolves which workspace, project and environment a command targets.
//!
//! Shared by the CLI and the MCP server. Selectors accept an id, a slug or a
//! name. When a selector is absent, the link file (`.oxa/project.json`)
//! provides it; for the workspace, a token that sees exactly one workspace
//! (every API token does) needs no selector at all.

use crate::api::models::{Environment, Project, Workspace};
use crate::api::url::{ApiUrl, encode, is_uuid};
use crate::api::{Client, PageRequest, collect_pages};
use crate::brand;
use crate::config::link::Link;
use crate::error::{Error, Result};

#[derive(Clone, Debug)]
pub struct WorkspaceRef {
    pub id: String,
    pub slug: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ProjectRef {
    pub id: String,
    pub name: Option<String>,
}

pub struct Resolver<'a> {
    client: &'a Client,
    link: Option<&'a Link>,
}

impl<'a> Resolver<'a> {
    pub fn new(client: &'a Client, link: Option<&'a Link>) -> Self {
        Self { client, link }
    }

    pub fn workspace(&self, selector: Option<&str>) -> Result<WorkspaceRef> {
        if let Some(sel) = selector {
            if is_uuid(sel) {
                return Ok(WorkspaceRef { id: sel.to_owned(), slug: None });
            }
            let workspaces = self.client.workspaces()?.value.data;
            return pick_workspace(&workspaces, sel)
                .map(|w| WorkspaceRef { id: w.id.clone(), slug: Some(w.slug.clone()) });
        }
        if let Some(link) = self.link {
            return Ok(WorkspaceRef { id: link.workspace_id.clone(), slug: link.workspace_slug.clone() });
        }
        let workspaces = self.client.workspaces()?.value.data;
        match workspaces.as_slice() {
            [only] => Ok(WorkspaceRef { id: only.id.clone(), slug: Some(only.slug.clone()) }),
            [] => Err(Error::not_found("the token cannot see any workspace")),
            _ => Err(Error::usage("several workspaces are visible: pass --workspace <id|slug>")),
        }
    }

    /// The selected project; `workspace` is only used to look up a name or slug.
    pub fn project(&self, selector: Option<&str>, workspace: Option<&str>) -> Result<ProjectRef> {
        match selector {
            Some(sel) if is_uuid(sel) => Ok(ProjectRef { id: sel.to_owned(), name: None }),
            Some(sel) => {
                let ws = self.workspace(workspace)?;
                let project = self.find_project(&ws, sel)?;
                Ok(ProjectRef { id: project.id, name: Some(project.name) })
            }
            None => match self.link {
                Some(link) => Ok(ProjectRef { id: link.project_id.clone(), name: link.project_name.clone() }),
                None => Err(Error::usage(format!(
                    "no project selected: pass --project <id|slug|name> or run `{} link`",
                    brand::BIN_NAME
                ))),
            },
        }
    }

    /// Looks a project up by slug, then by exact name.
    pub fn find_project(&self, ws: &WorkspaceRef, selector: &str) -> Result<Project> {
        pick_project(self.projects(ws)?, selector, ws.slug.as_deref().unwrap_or(&ws.id))
    }

    /// Every project of the workspace.
    pub fn projects(&self, ws: &WorkspaceRef) -> Result<Vec<Project>> {
        let all = PageRequest { all: true, ..Default::default() };
        Ok(collect_pages(&all, |limit, cursor| self.client.projects_page(&ws.id, limit, cursor))?.value.data)
    }

    /// The selected environment of `project` (falls back to the link's default).
    pub fn environment(&self, project: &ProjectRef, selector: Option<&str>) -> Result<Environment> {
        let linked_default = self.link.filter(|l| l.project_id == project.id).and_then(|l| l.environment.as_deref());
        let environments = self.client.environments(&project.id)?.value.data;
        let Some(sel) = selector.or(linked_default) else {
            let names: Vec<&str> = environments.iter().map(|e| e.name.as_str()).collect();
            return Err(Error::usage(format!(
                "no environment selected: pass --env <name> (available: {})",
                names.join(", ")
            )));
        };
        environments.into_iter().find(|e| e.name == sel || e.id == sel).ok_or_else(|| {
            Error::not_found(format!(
                "environment {sel:?} not found in project {}",
                project.name.as_deref().unwrap_or(&project.id)
            ))
        })
    }

    /// The project's production environment, whatever is selected.
    pub fn production(&self, project: &ProjectRef) -> Result<Environment> {
        let environments = self.client.environments(&project.id)?.value.data;
        let production = environments.into_iter().find(Environment::is_production);
        production.ok_or_else(|| Error::not_found("the project has no production environment"))
    }
}

/// The console's page where the owners and admins of a project's workspace decide about held changes. `None` when the
/// server does not say where its console is, or does not answer: a held change is reported either way.
pub fn approvals_page(client: &Client, project_id: &str) -> Option<String> {
    let console = ApiUrl::parse(client.meta().ok()?.value.console_url.as_deref()?).ok()?;
    let workspaces = client.workspaces().ok()?.value.data;
    let slug = match workspaces.as_slice() {
        // An API token sees the workspace it belongs to and no other.
        [only] => &only.slug,
        several => {
            let id = client.project(project_id).ok()?.value.workspace_id;
            &several.iter().find(|w| w.id == id)?.slug
        }
    };
    Some(format!("{console}/w/{}/approvals", encode(slug)))
}

/// A project's page in the console, when the server says where its console is.
pub fn project_page(client: &Client, project: &Project) -> Option<String> {
    let console = ApiUrl::parse(client.meta().ok()?.value.console_url.as_deref()?).ok()?;
    let workspaces = client.workspaces().ok()?.value.data;
    let workspace = workspaces.iter().find(|w| w.id == project.workspace_id)?;
    Some(format!("{console}/w/{}/p/{}", encode(&workspace.slug), encode(&project.slug)))
}

fn pick_workspace<'w>(workspaces: &'w [Workspace], sel: &str) -> Result<&'w Workspace> {
    let matches: Vec<&Workspace> = workspaces.iter().filter(|w| w.slug == sel).collect();
    let matches = if matches.is_empty() { workspaces.iter().filter(|w| w.name == sel).collect() } else { matches };
    match matches.as_slice() {
        [one] => Ok(one),
        [] => Err(Error::not_found(format!("workspace {sel:?} not found"))),
        _ => Err(Error::usage(format!("workspace name {sel:?} is ambiguous: use its id or slug"))),
    }
}

fn pick_project(projects: Vec<Project>, sel: &str, workspace: &str) -> Result<Project> {
    let (by_slug, rest): (Vec<Project>, Vec<Project>) = projects.into_iter().partition(|p| p.slug == sel);
    let mut matches = if by_slug.is_empty() { rest.into_iter().filter(|p| p.name == sel).collect() } else { by_slug };
    match matches.len() {
        1 => Ok(matches.remove(0)),
        0 => Err(Error::not_found(format!("project {sel:?} not found in workspace {workspace}"))),
        n => Err(Error::usage(format!("project name {sel:?} matches {n} projects: use its id or slug"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(id: &str, name: &str, slug: &str) -> Project {
        Project {
            id: id.into(),
            workspace_id: "w".into(),
            name: name.into(),
            slug: slug.into(),
            project_ref: None,
            app: None,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    #[test]
    fn project_slug_wins_over_name() {
        let projects = vec![project("1", "shop", "shop-2"), project("2", "Shop Two", "shop")];
        assert_eq!(pick_project(projects, "shop", "acme").unwrap().id, "2");
    }

    #[test]
    fn project_name_match_and_errors() {
        let projects =
            vec![project("1", "My Shop", "my-shop"), project("2", "Dup", "dup-a"), project("3", "Dup", "dup-b")];
        assert_eq!(pick_project(projects.clone(), "My Shop", "acme").unwrap().id, "1");
        let missing = pick_project(projects.clone(), "nope", "acme").unwrap_err();
        assert_eq!(missing.exit(), crate::error::Exit::NotFound);
        let ambiguous = pick_project(projects, "Dup", "acme").unwrap_err();
        assert_eq!(ambiguous.exit(), crate::error::Exit::Usage);
    }

    #[test]
    fn workspace_by_slug_or_name() {
        let ws = |id: &str, name: &str, slug: &str| Workspace {
            id: id.into(),
            name: name.into(),
            slug: slug.into(),
            role: "admin".into(),
            created_at: String::new(),
        };
        let list = vec![ws("1", "Acme", "acme"), ws("2", "Other", "other")];
        assert_eq!(pick_workspace(&list, "acme").unwrap().id, "1");
        assert_eq!(pick_workspace(&list, "Other").unwrap().id, "2");
        assert!(pick_workspace(&list, "x").is_err());
    }
}
