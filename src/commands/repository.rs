//! `repository`: the Git repository that the project is linked to. Linking one is done by a human (dashboard).

use super::Ctx;
use crate::api::models::RepositoryLink;
use crate::error::{Error, Exit, Result};
use crate::output::short_time;

pub fn run(ctx: &Ctx) -> Result<Exit> {
    let session = ctx.session()?;
    let project = session.resolver().project(ctx.global.project.as_deref(), ctx.global.workspace.as_deref())?;
    let link = session.client.repository(&project.id).map_err(|e| {
        if e.code() == "not_found" {
            Error::not_found(
                "the project is not linked to a Git repository; an admin links one in the dashboard, in the project's \
                 settings",
            )
        } else {
            e
        }
    })?;
    ctx.show(&link, |link| ctx.out.fields(&fields(link)));
    Ok(Exit::Ok)
}

fn fields(link: &RepositoryLink) -> Vec<(&'static str, String)> {
    let git = link.git.as_ref();
    let mut fields = vec![
        ("Repository", git.map_or_else(|| link.repository.clone(), |git| git.url.clone())),
        ("Branch", link.production_branch.clone().unwrap_or_else(|| "the default one".to_owned())),
        ("Previews", link.previews.replace('_', " ")),
    ];
    let Some(git) = git else {
        let access = if link.provider == "github" { "GitHub App" } else { &link.provider };
        fields.push(("Access", access.to_owned()));
        return linked(fields, link);
    };
    let access = match git.auth.as_str() {
        "none" => "public",
        "key" => "deploy key",
        "token" => "access token",
        other => other,
    };
    fields.push(("Access", access.to_owned()));
    if let Some(key) = &git.public_key {
        fields.push(("Deploy key", key.clone()));
    }
    if let Some(host) = &git.host_key {
        fields.push(("Host key", format!("{} {}", host.kind, host.fingerprint)));
    }
    fields.push(("Webhook", git.webhook.url.clone()));
    fields.push(("Last push", last_push(git.webhook.last_at.as_deref(), git.webhook.last_result.as_deref())));
    linked(fields, link)
}

fn linked(mut fields: Vec<(&'static str, String)>, link: &RepositoryLink) -> Vec<(&'static str, String)> {
    let by = link.linked_by.as_ref().map(|by| format!(" by {}", by.label())).unwrap_or_default();
    fields.push(("Linked", format!("{}{by}", short_time(&link.linked_at))));
    fields
}

/// When the last push arrived and what became of it: the answer to "I pushed, and nothing happens".
fn last_push(at: Option<&str>, result: Option<&str>) -> String {
    match (at, result) {
        (None, _) => "none yet".to_owned(),
        (Some(at), Some("deployed")) => format!("{}, deployed", short_time(at)),
        (Some(at), Some("ignored")) => format!("{}, nothing to deploy", short_time(at)),
        (Some(at), _) => short_time(at),
    }
}
