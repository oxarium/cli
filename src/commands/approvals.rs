//! `approvals list|get`. Approving and rejecting are human-only (dashboard).

use super::{Ctx, page_request};
use crate::api::collect_pages;
use crate::api::models::Approval;
use crate::cli::ApprovalsCmd;
use crate::error::{Exit, Result};
use crate::output::short_time;

pub fn run(ctx: &Ctx, cmd: ApprovalsCmd) -> Result<Exit> {
    let session = ctx.session()?;
    let client = &session.client;
    match cmd {
        ApprovalsCmd::List { status, page } => {
            let ws = session.resolver().workspace(ctx.global.workspace.as_deref())?;
            let status = status.map(|s| s.as_str());
            let approvals = collect_pages(&page_request(&page), |limit, cursor| {
                client.approvals_page(&ws.id, status, limit, cursor)
            })?;
            ctx.show(&approvals, |page| {
                let rows: Vec<Vec<String>> = page
                    .data
                    .iter()
                    .map(|a| {
                        vec![
                            a.id.clone(),
                            a.status.clone(),
                            a.action.clone(),
                            a.resource.key.clone(),
                            format!("{}/{}", a.resource.project_name, a.resource.environment_name),
                            a.requested_by.as_ref().map(|r| r.label()).unwrap_or_default(),
                            short_time(&a.requested_at),
                        ]
                    })
                    .collect();
                ctx.out.table(&["id", "status", "action", "key", "target", "requested by", "requested"], &rows);
            });
            ctx.more_hint(approvals.value.next_cursor.as_deref());
        }
        ApprovalsCmd::Get { id } => {
            let approval = client.approval(&id)?;
            ctx.show(&approval, |a| ctx.out.fields(&approval_fields(a)));
        }
    }
    Ok(Exit::Ok)
}

fn approval_fields(a: &Approval) -> Vec<(&'static str, String)> {
    let mut fields = vec![
        ("Id", a.id.clone()),
        ("Status", a.status.clone()),
        ("Action", a.action.clone()),
        ("Key", a.resource.key.clone()),
        ("Project", a.resource.project_name.clone()),
        ("Environment", a.resource.environment_name.clone()),
    ];
    if let Some(replaces) = a.resource.replaces_existing {
        fields.push(("Replaces", if replaces { "an existing value".into() } else { "nothing (new key)".into() }));
    }
    fields.push(("Requested by", a.requested_by.as_ref().map(|r| r.label()).unwrap_or_default()));
    fields.push(("Requested", short_time(&a.requested_at)));
    fields.push(("Expires", short_time(&a.expires_at)));
    if let Some(reason) = &a.reason {
        fields.push(("Reason", reason.clone()));
    }
    if let Some(by) = &a.decided_by {
        fields.push(("Decided by", by.label()));
    }
    if let Some(at) = &a.decided_at {
        fields.push(("Decided", short_time(at)));
    }
    if let Some(note) = &a.note {
        fields.push(("Note", note.clone()));
    }
    fields
}
