//! A command as a request with an answer (`POST …/commands`): what works on production, and what `--json` prints.

use std::time::{Duration, Instant};

use serde_json::json;

use super::{Asked, verdict};
use crate::api::exec::{TIMEOUT_DEFAULT, TIMEOUT_MAX, WAIT_S};
use crate::api::{Change, Client};
use crate::commands::{Ctx, approvals};
use crate::context::approvals_page;
use crate::error::{Error, Exit, Result};

/// The API itself calls a command's end unknown a minute after its limit.
const GRACE: Duration = Duration::from_secs(90);
/// How long somebody at a terminal waits for the person who approves.
const APPROVAL_WAIT: Duration = Duration::from_secs(600);
const APPROVAL_INTERVAL: Duration = Duration::from_secs(3);

pub fn run(
    ctx: &Ctx,
    client: &Client,
    asked: &Asked,
    stdin: Option<&str>,
    mut approval: Option<String>,
    wait: bool,
) -> Result<Exit> {
    let timeout = asked.timeout.unwrap_or(TIMEOUT_DEFAULT);
    if timeout > TIMEOUT_MAX {
        return Err(Error::usage("a command on production, or with --json, gets an hour at most"));
    }
    let (environment, service) = (&asked.environment_id, &asked.service.service_id);
    let body = json!({
        "command": asked.command,
        "env": asked.variables,
        "stdin": stdin,
        "timeout_s": timeout.as_secs(),
        "instance_id": asked.instance_id,
        "wait_s": WAIT_S,
    });
    let command = loop {
        match client.start_command(environment, service, &body, ctx.reason(), approval.as_deref())? {
            Change::Applied(command) => break command,
            Change::Held(held) if !wait || approval.is_some() => {
                ctx.out.held(&held);
                return Ok(Exit::HeldForApproval);
            }
            Change::Held(held) => {
                let id = held.value.id;
                let exit = approved(ctx, client, &asked.project_id, &id)?;
                if exit != Exit::Ok {
                    return Ok(exit);
                }
                approval = Some(id);
            }
        }
    };
    if !command.value.is_over() && !ctx.out.is_json() {
        ctx.out.note("It is still running, and Ctrl-C does not stop it. What it prints comes when it has ended.");
    }
    let command = client.follow_command(environment, service, command, Instant::now() + timeout + GRACE)?;

    let ended = &command.value;
    let problem = if ended.is_over() { ended.problem.as_deref() } else { Some("unknown_end") };
    let (exit, error) = verdict(asked, ended.exit_code, problem);
    if ctx.out.is_json() {
        ctx.out.json_value(&command.raw);
        return Ok(exit);
    }
    ctx.out.raw(&ended.stdout);
    ctx.out.raw_err(&ended.stderr);
    if ended.truncated {
        ctx.out.note("There may have been more: only the last 64 KiB of each are kept.");
    }
    if let Some(error) = error {
        ctx.out.error(&error);
    }
    Ok(exit)
}

/// Waits until somebody has decided. Anything but [`Exit::Ok`] is the end, and has been said.
fn approved(ctx: &Ctx, client: &Client, project_id: &str, id: &str) -> Result<Exit> {
    let (approval, exit) = approvals::decision(ctx, client, id, APPROVAL_WAIT, APPROVAL_INTERVAL, |_| {
        if !ctx.out.is_json() {
            let page = approvals_page(client, project_id).map(|page| format!(": {page}")).unwrap_or_default();
            ctx.out.note(&format!("Waiting for an owner or admin of the workspace to approve it{page}"));
        }
    })?;
    match exit {
        Exit::Ok => {}
        Exit::HeldForApproval => ctx.out.held(&approval),
        _ if ctx.out.is_json() => ctx.out.json_value(&approval.raw),
        _ => approvals::report(ctx, &approval.value, exit, APPROVAL_WAIT),
    }
    Ok(exit)
}
