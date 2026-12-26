//! `approvals list|get|wait`. Approving and rejecting are human-only (dashboard).

use std::time::{Duration, Instant};

use super::{Ctx, exec, page_request};
use crate::api::models::Approval;
use crate::api::{Client, Json, collect_pages};
use crate::brand;
use crate::cli::ApprovalsCmd;
use crate::error::{Error, Exit, Result};
use crate::output::short_time;
use crate::sanitize::display;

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
                            a.resource.subject(),
                            a.resource.place(),
                            a.requested_by.as_ref().map(|r| r.label()).unwrap_or_default(),
                            short_time(&a.requested_at),
                        ]
                    })
                    .collect();
                ctx.out.table(&["id", "status", "action", "subject", "target", "requested by", "requested"], &rows);
            });
            ctx.more_hint(approvals.value.next_cursor.as_deref());
        }
        ApprovalsCmd::Get { id } => {
            let approval = client.approval(&id)?;
            ctx.show(&approval, |a| ctx.out.fields(&approval_fields(a)));
        }
        ApprovalsCmd::Wait { id, timeout, interval } => return wait(ctx, client, &id, timeout, interval),
    }
    Ok(Exit::Ok)
}

/// Exit 0 approved, 11 rejected, 12 expired, 10 still pending.
fn wait(ctx: &Ctx, client: &Client, id: &str, timeout: Duration, interval: Duration) -> Result<Exit> {
    let (approval, exit) = decision(ctx, client, id, timeout, interval, |a| {
        if !ctx.out.is_json() {
            ctx.out.note(&format!(
                "Waiting for a workspace owner or admin to decide approval {} ({} {}); up to {}.",
                display(&a.id),
                display(&a.action),
                display(&a.resource.subject()),
                crate::timeutil::format_duration(timeout)
            ));
        }
    })?;
    if ctx.out.is_json() {
        ctx.out.json_value(&approval.raw);
    } else {
        report(ctx, &approval.value, exit, timeout);
    }
    Ok(exit)
}

/// Polls `GET /v1/approvals/{id}` until it is decided or `timeout` passes, and calls `pending` when it is not decided
/// yet. Network errors while polling are retried (reads only); API errors end the wait.
pub fn decision(
    ctx: &Ctx,
    client: &Client,
    id: &str,
    timeout: Duration,
    interval: Duration,
    pending: impl FnOnce(&Approval),
) -> Result<(Json<Approval>, Exit)> {
    let interval = interval.max(Duration::from_millis(50));
    let start = Instant::now();
    let mut pending = Some(pending);
    loop {
        let approval = match client.approval(id) {
            Ok(a) => a,
            Err(err @ Error::Api(_)) => return Err(err),
            Err(err) if start.elapsed() + interval < timeout => {
                ctx.out.warn(&format!("checking the approval failed ({}); trying again", display(&err.to_string())));
                std::thread::sleep(interval);
                continue;
            }
            Err(err) => return Err(err),
        };
        let exit = match approval.value.status.as_str() {
            "approved" => Exit::Ok,
            "rejected" => Exit::Rejected,
            "expired" => Exit::Expired,
            _ => Exit::HeldForApproval,
        };
        if exit != Exit::HeldForApproval || start.elapsed() + interval > timeout {
            return Ok((approval, exit));
        }
        if let Some(pending) = pending.take() {
            pending(&approval.value);
        }
        std::thread::sleep(interval);
    }
}

pub fn report(ctx: &Ctx, a: &Approval, exit: Exit, timeout: Duration) {
    let what = format!("{} {}", display(&a.action), display(&a.resource.subject()));
    let by = a.decided_by.as_ref().map(|b| format!(" by {}", display(&b.label()))).unwrap_or_default();
    let note = a.note.as_deref().map(|n| format!(": {}", display(n))).unwrap_or_default();
    match exit {
        Exit::Ok if a.needs_retry() => {
            ctx.out.success(&format!("Approved{by}: {what}"));
            ctx.out.note(&format!(
                "Run the same command again with --approval {} within 1 hour; it can be used once.",
                display(&a.id)
            ));
        }
        Exit::Ok => ctx.out.success(&format!("Approved{by} and applied: {what}")),
        Exit::Rejected => ctx.out.warn(&format!("rejected{by}{note}: {what}; nothing was changed")),
        Exit::Expired => ctx.out.warn(&format!(
            "approval {} expired without a decision: {what}; nothing was changed. Run the command again to ask again",
            display(&a.id)
        )),
        _ => ctx.out.warn(&format!(
            "approval {} is still pending after {}; `{} approvals wait {}` waits again",
            display(&a.id),
            crate::timeutil::format_duration(timeout),
            brand::BIN_NAME,
            display(&a.id)
        )),
    }
}

fn approval_fields(a: &Approval) -> Vec<(&'static str, String)> {
    let mut fields = vec![("Id", a.id.clone()), ("Status", a.status.clone()), ("Action", a.action.clone())];
    if let Some(key) = &a.resource.key {
        fields.push(("Key", key.clone()));
    }
    if let Some(r) = &a.resource.database_ref {
        fields.push(("Database", r.clone()));
    }
    if let Some(detail) = &a.resource.detail {
        fields.push(("Detail", detail.clone()));
    }
    if let Some(asked) = &a.resource.exec {
        fields.push(("Command", exec::line(&asked.command)));
        if !asked.env.is_empty() {
            fields.push(("Variables", asked.env.join(", ")));
        }
        if let Some(bytes) = asked.stdin_bytes {
            fields.push(("Input", format!("{bytes} bytes, which nobody is shown")));
        }
        fields.push(("Time limit", crate::timeutil::format_duration(Duration::from_secs(asked.timeout_s))));
    }
    fields.push(("Project", a.resource.project_name.clone()));
    fields.push((
        "Environment",
        match &a.resource.environment_kind {
            Some(kind) if !kind.is_empty() => format!("{} ({kind})", a.resource.environment_name),
            _ => a.resource.environment_name.clone(),
        },
    ));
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
