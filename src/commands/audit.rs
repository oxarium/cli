//! `audit list`.

use serde_json::Value;

use super::{Ctx, page_request};
use crate::api::models::AuditEvent;
use crate::api::{AuditFilter, collect_pages};
use crate::cli::AuditCmd;
use crate::error::{Exit, Result};
use crate::output::short_time;

pub fn run(ctx: &Ctx, cmd: AuditCmd) -> Result<Exit> {
    let session = ctx.session()?;
    let resolver = session.resolver();
    let client = &session.client;
    match cmd {
        AuditCmd::List { action, actor_type, page } => {
            let ws = resolver.workspace(ctx.global.workspace.as_deref())?;
            // The audit log is workspace-wide: a linked project does not filter it.
            let project_id = match ctx.global.project.as_deref() {
                Some(sel) => Some(resolver.project(Some(sel), Some(&ws.id))?.id),
                None => None,
            };
            let filter = AuditFilter { action, actor_type: actor_type.map(|a| a.as_str().to_owned()), project_id };
            let events =
                collect_pages(&page_request(&page), |limit, cursor| client.audit_page(&ws.id, &filter, limit, cursor))?;
            ctx.show(&events, |page| {
                let rows: Vec<Vec<String>> = page.data.iter().map(event_row).collect();
                ctx.out.table(&["time", "actor", "action", "resource", "reason"], &rows);
            });
            ctx.more_hint(events.value.next_cursor.as_deref());
        }
    }
    Ok(Exit::Ok)
}

fn event_row(e: &AuditEvent) -> Vec<String> {
    let resource = e
        .resource
        .as_ref()
        .map(|r| match (&r.name, &r.kind) {
            (Some(name), Some(kind)) => format!("{kind}:{name}"),
            (Some(name), None) => name.clone(),
            (None, Some(kind)) => format!("{kind}:{}", r.id.as_deref().unwrap_or("")),
            (None, None) => String::new(),
        })
        .unwrap_or_default();
    let reason = match e.metadata.get("reason") {
        Some(Value::String(r)) => r.clone(),
        _ => String::new(),
    };
    vec![
        short_time(&e.occurred_at),
        e.actor.as_ref().map(|a| a.label()).unwrap_or_default(),
        e.action.clone(),
        resource,
        reason,
    ]
}
