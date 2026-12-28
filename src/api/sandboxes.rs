//! Sandboxes: containers for code that nobody has read yet (contract `sandboxes.md`). They get nothing of the project,
//! so no call here is ever held for an approval.

use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::Deserialize;
use serde_json::{Value, json};

use super::databases::parse;
use super::models::Page;
use super::url::{encode, id_segment, query_string};
use super::{Client, Json, Method, RequestOptions};
use crate::error::{Error, Result};

/// The longest that a command in one call may take (`timeout_s`).
pub const RUN_MAX: Duration = Duration::from_secs(600);
/// How long a sandbox may start, its image included: after that it has failed.
pub const STARTING_MAX: Duration = Duration::from_secs(600);
/// What an answer may take on top of all that the API waits for itself.
const GRACE: Duration = Duration::from_secs(90);
/// The API answers a call that waits after 25 s at the latest.
const CALL_TIMEOUT: Duration = Duration::from_secs(60);
/// The first address of a server waits for its certificate: so long it is asked for again, as often as the API says that
/// it is about to be there.
const CERTIFICATE: Duration = Duration::from_secs(120);
const ABOUT_TO_S: u64 = 30;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Sandbox {
    pub id: String,
    pub image: String,
    /// `starting`, `running` or `ended`.
    pub state: String,
    /// With `ended`: why.
    pub end: Option<String>,
    pub detail: Option<String>,
    pub memory_mb: u64,
    pub created_by: Maker,
    pub created_at: String,
    pub ends_at: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Maker {
    /// `account`, `token` or `app`.
    pub r#type: String,
    pub name: Option<String>,
}

/// What one call has made of a command.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct SandboxRun {
    pub sandbox_id: String,
    /// `None`: it has ended.
    pub ends_at: Option<String>,
    pub exit_code: Option<i64>,
    pub problem: Option<String>,
    pub detail: Option<String>,
    pub disk_full: bool,
    pub stdout: String,
    pub stderr: String,
    pub truncated: bool,
    pub files: Vec<SandboxFile>,
    pub files_truncated: bool,
}

/// A file that came out: `text`, or `base64` for everything that is no text.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct SandboxFile {
    pub path: String,
    pub bytes: u64,
    pub text: Option<String>,
    pub base64: Option<String>,
    pub left_out: Option<String>,
}

impl SandboxFile {
    /// Its bytes; `None` when the API has left them out.
    pub fn content(&self) -> Result<Option<Vec<u8>>> {
        match (&self.text, &self.base64) {
            (Some(text), _) => Ok(Some(text.clone().into_bytes())),
            (None, Some(coded)) => {
                STANDARD.decode(coded).map(Some).map_err(|_| Error::invalid_response("a file that is no base64"))
            }
            (None, None) => Ok(None),
        }
    }
}

/// A command that runs on by itself, or did.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct SandboxCommand {
    pub id: String,
    /// `waiting`, `running`, `ended` or `failed`.
    pub state: String,
    pub exit_code: Option<i64>,
    pub problem: Option<String>,
    pub disk_full: bool,
    pub stdout: String,
    pub stderr: String,
    pub truncated: bool,
}

impl SandboxCommand {
    pub fn is_over(&self) -> bool {
        !matches!(self.state.as_str(), "waiting" | "running")
    }
}

/// An address for a port. `url` has the key in it, so whoever has that can open it.
#[derive(Clone, Debug, Deserialize)]
pub struct SandboxPort {
    pub url: String,
    pub address: String,
    pub key: String,
}

/// What lies at a path.
#[derive(Debug)]
pub enum Found {
    File(Vec<u8>),
    /// `{ path, entries, truncated }`.
    Folder(Value),
}

/// What a file is for the API: text, or base64 when it is none.
pub fn file_content(bytes: &[u8]) -> Value {
    match std::str::from_utf8(bytes) {
        Ok(text) if !bytes.contains(&0) => json!(text),
        _ => json!({ "base64": STANDARD.encode(bytes) }),
    }
}

/// The API's refusals, with what to do about them.
fn explained(err: Error) -> Error {
    err.with_hint_for(
        "forbidden",
        "An API token needs the scope sandboxes:run. A new token for agents has it, an older one does not.",
    )
    .with_hint_for("not_found", "A server from before this version has no sandboxes yet: update it.")
    .with_hint_for("no_room", "Sandboxes share a part of the server's memory. End one, or ask for less memory.")
    .with_hint_for("payload_too_large", "One call takes 6 MB of files. A whole directory goes in on its own way.")
}

fn path(sandbox_id: &str, rest: &str) -> Result<String> {
    Ok(format!("/v1/sandboxes/{}{rest}", id_segment("sandbox", sandbox_id)?))
}

fn environment_path(environment_id: &str, rest: &str) -> Result<String> {
    Ok(format!("/v1/environments/{}/sandboxes{rest}", id_segment("environment", environment_id)?))
}

impl Client {
    /// Those that live and those of the last seven days, the newest first.
    pub fn sandboxes_page(
        &self,
        environment_id: &str,
        limit: Option<u32>,
        cursor: Option<&str>,
    ) -> Result<Json<Page<Sandbox>>> {
        let limit = limit.map(|l| l.to_string());
        let query = query_string(&[("limit", limit.as_deref()), ("cursor", cursor)]);
        self.get(&environment_path(environment_id, &query)?).map_err(explained)
    }

    pub fn sandbox(&self, sandbox_id: &str) -> Result<Json<Sandbox>> {
        self.get(&path(sandbox_id, "")?).map_err(explained)
    }

    /// Makes one. It may still be `starting` in the answer.
    pub fn create_sandbox(&self, environment_id: &str, body: &Value, reason: Option<&str>) -> Result<Json<Sandbox>> {
        self.sandbox_call(&environment_path(environment_id, "")?, body, CALL_TIMEOUT, reason)
    }

    /// Files in, one command, files out. The answer comes when the command has ended, which has `limit` for it.
    pub fn run_in_sandbox(
        &self,
        environment_id: &str,
        body: &Value,
        limit: Duration,
        reason: Option<&str>,
    ) -> Result<Json<SandboxRun>> {
        self.sandbox_call(&environment_path(environment_id, "/run")?, body, STARTING_MAX + limit + GRACE, reason)
    }

    pub fn start_in_sandbox(
        &self,
        sandbox_id: &str,
        body: &Value,
        reason: Option<&str>,
    ) -> Result<Json<SandboxCommand>> {
        self.sandbox_call(&path(sandbox_id, "/commands")?, body, CALL_TIMEOUT, reason)
    }

    pub fn sandbox_command(&self, sandbox_id: &str, command_id: &str) -> Result<Json<SandboxCommand>> {
        let id = id_segment("command", command_id)?;
        self.get(&path(sandbox_id, &format!("/commands/{id}"))?).map_err(explained)
    }

    /// An address for `port`. `as_localhost`: the program is asked by that name, because it refuses every other.
    pub fn open_sandbox_port(&self, sandbox_id: &str, port: u16, as_localhost: bool) -> Result<Json<SandboxPort>> {
        let body = json!({ "port": port, "as_localhost": as_localhost });
        let until = Instant::now() + CERTIFICATE;
        loop {
            let asked = self.sandbox_call(&path(sandbox_id, "/ports")?, &body, CALL_TIMEOUT, None);
            match &asked {
                Err(Error::Api(no)) if no.problem.code == "no_address" && Instant::now() < until => {
                    match no.retry_after.filter(|wait| *wait <= ABOUT_TO_S) {
                        Some(wait) => std::thread::sleep(Duration::from_secs(wait)),
                        None => return asked,
                    }
                }
                _ => return asked,
            }
        }
    }

    /// Writes one file. The folders on the way are made.
    pub fn put_sandbox_file(
        &self,
        sandbox_id: &str,
        name: &str,
        file: impl ureq::AsSendBody,
        reason: Option<&str>,
    ) -> Result<()> {
        self.put_bytes(&path(sandbox_id, &format!("/files?path={}", encode(name)))?, file, reason).map_err(explained)
    }

    /// A file of at most `most` bytes, or what is in a folder.
    pub fn sandbox_file(&self, sandbox_id: &str, name: &str, most: u64) -> Result<Found> {
        let path = path(sandbox_id, &format!("/files?path={}", encode(name)))?;
        let (json, bytes) = self.get_bytes(&path, most).map_err(explained)?;
        if !json {
            return Ok(Found::File(bytes));
        }
        let folder = serde_json::from_slice(&bytes)
            .map_err(|e| Error::invalid_response(format!("the folder is not JSON ({e})")))?;
        Ok(Found::Folder(folder))
    }

    /// Ends it, with all that is in it. It is no error when it has ended before.
    pub fn end_sandbox(&self, sandbox_id: &str, reason: Option<&str>) -> Result<()> {
        self.send(Method::Delete, &path(sandbox_id, "")?, None, reason).map(|_| ()).map_err(explained)
    }

    fn sandbox_call<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        body: &Value,
        timeout: Duration,
        reason: Option<&str>,
    ) -> Result<Json<T>> {
        let options = RequestOptions { reason, timeout: Some(timeout), ..RequestOptions::default() };
        self.send_with(Method::Post, path, Some(body), &options).and_then(parse).map_err(explained)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_text_or_base64_and_comes_back_as_it_was() {
        assert_eq!(file_content("caf\u{e9}\n".as_bytes()), json!("caf\u{e9}\n"));
        assert_eq!(file_content(b"a\0b"), json!({"base64": "YQBi"}));
        assert_eq!(file_content(&[0xff, 0xfe]), json!({"base64": "//4="}));
        let file = |value: Value| serde_json::from_value::<SandboxFile>(value).unwrap().content();
        assert_eq!(file(json!({"path": "a", "text": "hi"})).unwrap(), Some(b"hi".to_vec()));
        assert_eq!(file(json!({"path": "a", "base64": "//4="})).unwrap(), Some(vec![0xff, 0xfe]));
        assert_eq!(file(json!({"path": "a", "left_out": "too_large"})).unwrap(), None);
        assert!(file(json!({"path": "a", "base64": "no"})).is_err());
    }
}
