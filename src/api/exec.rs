//! Commands in a running service (contract `exec.md`). A terminal is a WebSocket: see `commands/exec/stream.rs`.

use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;

use super::compute::runtime_path;
use super::databases::parse;
use super::url::id_segment;
use super::{Change, Client, Json, Method, RequestOptions};
use crate::error::{ClientCode, Error, Result};

/// How many seconds one call waits for the end of a command (the API allows 25).
pub const WAIT_S: u64 = 20;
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
            other => other,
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
}
