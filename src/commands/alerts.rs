//! `alerts list`. Rules, and where alerts are sent, are set by a human (dashboard).

use super::{Ctx, page_request};
use crate::api::collect_pages;
use crate::api::models::Alert;
use crate::cli::AlertsCmd;
use crate::error::{Exit, Result};
use crate::output::short_time;

pub fn run(ctx: &Ctx, cmd: AlertsCmd) -> Result<Exit> {
    let session = ctx.session()?;
    let resolver = session.resolver();
    let client = &session.client;
    match cmd {
        AlertsCmd::List { status, page } => {
            let ws = resolver.workspace(ctx.global.workspace.as_deref())?;
            // Alerts are the workspace's: a linked project does not filter them.
            let project_id = match ctx.global.project.as_deref() {
                Some(sel) => Some(resolver.project(Some(sel), Some(&ws.id))?.id),
                None => None,
            };
            let status = status.map(|s| s.as_str());
            let alerts = collect_pages(&page_request(&page), |limit, cursor| {
                client.alerts_page(&ws.id, status, project_id.as_deref(), limit, cursor)
            })?;
            ctx.show(&alerts, |page| {
                let rows: Vec<Vec<String>> = page.data.iter().map(alert_row).collect();
                ctx.out.table(&["status", "alert", "rule", "since", "until"], &rows);
            });
            ctx.more_hint(alerts.value.next_cursor.as_deref());
        }
    }
    Ok(Exit::Ok)
}

fn alert_row(a: &Alert) -> Vec<String> {
    vec![
        a.status.clone(),
        a.summary.clone(),
        a.rule.clone(),
        short_time(&a.started_at),
        a.resolved_at.as_deref().map(short_time).unwrap_or_default(),
    ]
}
