//! Commands in a running service (contract `exec.md`). A terminal is a WebSocket: see `commands/exec/stream.rs`.

use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::Value;

use super::compute::runtime_path;
use super::databases::parse;
use super::url::id_segment;
use super::{Change, Client, Json, Method, RequestOptions};
use crate::error::{ClientCode, Error, Result};

/// How many seconds one call waits for the end of a command (the API allows 25).
pub const WAIT_S: u64 = 20;
/// The least time between two questions about the same command.
const PAUSE: Duration = Duration::from_secs(1);
/// The API itself gives up on a call after 45 s.
const CALL_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a command may run when nobody says otherwise.
pub const TIMEOUT_DEFAULT: Duration = Duration::from_secs(60);
pub const TIMEOUT_MAX: Duration = Duration::from_secs(3600);
/// The most that a command's input may hold when it goes with the call.
pub const STDIN_MAX: usize = 64 << 10;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct ServiceCommand {
    pub id: String,
    /// `waiting`, `running`, `ended` or `failed`.
    pub state: String,
    pub exit_code: Option<i64>,
    /// With `failed`: why there is no exit code.
    pub problem: Option<String>,
    /// The last 64 KiB of each, as text.
    pub stdout: String,
    pub stderr: String,
    pub truncated: bool,
}

impl ServiceCommand {
    pub fn is_over(&self) -> bool {
        !matches!(self.state.as_str(), "waiting" | "running")
    }
}

/// `GET …/terminal`: a command or a shell, as a stream.
pub fn terminal_path(environment_id: &str, service_id: &str) -> Result<String> {
    runtime_path(environment_id, service_id, "/terminal")
}

/// The API's refusals of a command or a terminal, with what to do about them.
pub fn explained(err: Error) -> Error {
    err.with_hint_for(
        "forbidden",
        "The token needs the scope services:exec. No preset has it: choose it by hand when you create a token in the \
         dashboard.",
    )
    .with_hint_for("not_found", "A server from before this version cannot do this yet: update it.")
}

impl Client {
    /// Starts a command and waits a moment for its end: `201`, or `202` held (token on production).
    pub fn start_command(
        &self,
        environment_id: &str,
        service_id: &str,
        body: &Value,
        reason: Option<&str>,
        approval_id: Option<&str>,
    ) -> Result<Change<Json<ServiceCommand>>> {
        let path = runtime_path(environment_id, service_id, "/commands")?;
        let options = RequestOptions { reason, approval_id, timeout: Some(CALL_TIMEOUT), ..RequestOptions::default() };
        self.change_json(Method::Post, &path, Some(body), &options).map_err(|err| match err {
            // Never sent a second time: a command is no question.
            Error::Client { code: code @ (ClientCode::Network | ClientCode::Timeout), message } => {
                Error::client(code, format!("{message}. If the API got it, the command may have run"))
            }
            other => explained(other),
        })
    }

    /// The same command later. Waits up to `wait_s` seconds for its end.
    pub fn command(
        &self,
        environment_id: &str,
        service_id: &str,
        command_id: &str,
        wait_s: u64,
    ) -> Result<Json<ServiceCommand>> {
        let id = id_segment("command", command_id)?;
        let path = runtime_path(environment_id, service_id, &format!("/commands/{id}?wait_s={wait_s}"))?;
        let options = RequestOptions { timeout: Some(CALL_TIMEOUT), ..RequestOptions::default() };
        parse(self.send_with(Method::Get, &path, None, &options)?)
    }

    /// Follows a command until it is over, or until `until`: what it answers with is the newest that is known. The
    /// console may start again meanwhile, and the command goes on.
    pub fn follow_command(
        &self,
        environment_id: &str,
        service_id: &str,
        mut command: Json<ServiceCommand>,
        until: Instant,
    ) -> Result<Json<ServiceCommand>> {
        while !command.value.is_over() {
            let now = Instant::now();
            if now >= until {
                break;
            }
            let wait_s = (until - now).as_secs().min(WAIT_S);
            match self.command(environment_id, service_id, &command.value.id, wait_s) {
                Ok(later) => command = later,
                Err(err) if may_pass(&err) => {}
                Err(err) => return Err(err),
            }
            // The API need not wait: not when too many are waiting already.
            if !command.value.is_over() {
                std::thread::sleep(PAUSE.saturating_sub(now.elapsed()));
            }
        }
        Ok(command)
    }
}

/// Whether the same question may have an answer a moment later.
fn may_pass(err: &Error) -> bool {
    match err {
        Error::Api(api) => matches!(api.status, 429 | 502 | 503 | 504),
        Error::Client { code, .. } => matches!(code, ClientCode::Network | ClientCode::Timeout),
    }
}
