//! `deployments list|show|cancel|wait|logs`, `promote`, `rollback`.

use super::deploy::{deployment_fields, finish, follow, resolve_deployment, say_choice, say_missing, target};
use super::{Ctx, page_request};
use crate::api::collect_pages;
use crate::api::models::{Deployment, LogLine};
use crate::cli::{DeploymentsCmd, WaitArgs};
use crate::deploy::progress;
use crate::error::{Exit, Result};
use crate::output::short_time;
use crate::sanitize::display;

pub fn run(ctx: &Ctx, cmd: DeploymentsCmd) -> Result<Exit> {
    let session = ctx.session()?;
    let client = &session.client;
    let (_, env) = target(ctx, &session)?;
    match cmd {
        DeploymentsCmd::List { status, page } => {
            let deployments = collect_pages(&page_request(&page), |limit, cursor| {
                client.deployments_page(&env.id, status.as_deref(), limit, cursor)
            })?;
            ctx.show(&deployments, |page| {
                let rows: Vec<Vec<String>> = page.data.iter().map(deployment_row).collect();
                ctx.out.table(&["#", "status", "source", "trigger", "git", "created", "id"], &rows);
            });
            ctx.more_hint(deployments.value.next_cursor.as_deref());
        }
        DeploymentsCmd::Show { deployment } => {
            let deployment = client.deployment(&resolve_deployment(client, &env.id, &deployment)?)?;
            ctx.show(&deployment, |d| {
                ctx.out.fields(&deployment_fields(d));
                for line in progress::plan_lines(d) {
                    ctx.out.line(&line);
                }
                say_choice(ctx, d);
                if let Some(hint) = progress::failure_hint(d) {
                    ctx.out.note(&format!("hint: {hint}"));
                }
                say_missing(ctx, client, d);
            });
        }
        DeploymentsCmd::Cancel { deployment } => {
            let id = resolve_deployment(client, &env.id, &deployment)?;
            let canceled = client.cancel_deployment(&id, ctx.reason())?;
            ctx.show(&canceled, |d| {
                ctx.out.success(&format!("Deployment #{} is {}", d.number, display(&d.status)));
            });
        }
        DeploymentsCmd::Wait { deployment, timeout, interval } => {
            let first = client.deployment(&resolve_deployment(client, &env.id, &deployment)?)?;
            return follow(ctx, client, first, timeout, interval);
        }
        DeploymentsCmd::Logs { deployment, limit } => {
            let id = resolve_deployment(client, &env.id, &deployment)?;
            let mut lines: Vec<serde_json::Value> = Vec::new();
            let mut cursor: Option<String> = None;
            let mut more = false;
            while (lines.len() as u64) < u64::from(limit) {
                let remaining = u32::try_from(u64::from(limit) - lines.len() as u64).unwrap_or(u32::MAX);
                let page = client.deployment_logs(&id, Some(remaining.min(1000)), cursor.as_deref())?;
                if ctx.out.is_json() {
                    if let Some(data) = page.raw.get("data").and_then(|d| d.as_array()) {
                        lines.extend(data.iter().cloned());
                    }
                } else {
                    for line in &page.value.data {
                        ctx.out.line(&log_line(line, false));
                    }
                    lines.extend(page.value.data.iter().map(|_| serde_json::Value::Null));
                }
                cursor = page.value.next_cursor;
                more = cursor.is_some();
                if !more || page.value.data.is_empty() {
                    break;
                }
            }
            if ctx.out.is_json() {
                ctx.out.json_value(&serde_json::json!({ "data": lines, "next_cursor": cursor }));
            } else if more {
                ctx.out.note("More lines exist; raise --limit to see them.");
            }
        }
    }
    Ok(Exit::Ok)
}

fn deployment_row(d: &Deployment) -> Vec<String> {
    let status = match &d.status_message {
        Some(message) => format!("{} ({message})", d.status),
        None => d.status.clone(),
    };
    let git = d.git.as_ref().map_or_else(String::new, |g| {
        let sha = g.sha.as_deref().map(|s| s.chars().take(8).collect::<String>());
        [g.branch.clone(), sha].into_iter().flatten().collect::<Vec<_>>().join(" ")
    });
    vec![
        d.number.to_string(),
        status,
        d.source.kind.clone(),
        d.trigger.clone(),
        git,
        short_time(&d.created_at),
        d.id.clone(),
    ]
}

/// One log line for a terminal: time, service (when several), stream mark, text.
pub fn log_line(line: &LogLine, with_service: bool) -> String {
    let mut text = short_time(&line.ts);
    if with_service && let Some(service) = &line.service_name {
        text.push(' ');
        text.push_str(&display(service));
    }
    match line.stream.as_str() {
        "stdout" | "" => {}
        other => {
            text.push_str(" [");
            text.push_str(&display(other));
            text.push(']');
        }
    }
    text.push(' ');
    text.push_str(&display(&line.line));
    text
}

pub fn promote(ctx: &Ctx, deployment: &str, to: Option<&str>, wait: &WaitArgs) -> Result<Exit> {
    let session = ctx.session()?;
    let client = &session.client;
    let resolver = session.resolver();
    let project = resolver.project(ctx.global.project.as_deref(), ctx.global.workspace.as_deref())?;
    let id = if crate::api::url::is_uuid(deployment) {
        deployment.to_owned()
    } else {
        // A number is counted in the environment the deployment ran in.
        let source = resolver.environment(&project, ctx.global.env.as_deref())?;
        resolve_deployment(client, &source.id, deployment)?
    };
    let destination = match to {
        Some(selector) => Some(resolver.environment(&project, Some(selector))?.id),
        None => None,
    };
    let promoted = client.promote(&id, destination.as_deref(), ctx.reason())?;
    finish(ctx, client, promoted, wait)
}

pub fn rollback(ctx: &Ctx, to: Option<&str>, wait: &WaitArgs) -> Result<Exit> {
    let session = ctx.session()?;
    let client = &session.client;
    let (_, env) = target(ctx, &session)?;
    let to = match to {
        Some(selector) => Some(resolve_deployment(client, &env.id, selector)?),
        None => None,
    };
    let deployment = client.rollback(&env.id, to.as_deref(), ctx.reason())?;
    finish(ctx, client, deployment, wait)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_lines_are_terminal_safe() {
        let line: LogLine = serde_json::from_value(serde_json::json!({
            "ts": "2026-12-12T09:00:01Z", "stream": "stderr", "service_name": "web",
            "line": "boom \u{1b}[2J"}))
        .unwrap();
        let text = log_line(&line, true);
        assert!(text.ends_with(" web [stderr] boom \\u{1b}[2J"), "{text}");
        let out: LogLine =
            serde_json::from_value(serde_json::json!({"ts": "2026-12-12T09:00:01Z", "stream": "stdout", "line": "ok"}))
                .unwrap();
        assert!(log_line(&out, true).ends_with(" ok") && !log_line(&out, true).contains('['));
    }
}
