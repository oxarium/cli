//! A command in a sandbox (contract `sandboxes.md`), the same for the command line and for MCP.
//!
//! One call does it: files in, the command, files out. Only a whole directory and a port need the sandbox first:
//!
//! ```text
//! make it ──> files, directory ──> command ──> files out ──> end it
//!                                  └─ with a port: it runs on, and the port gets an address
//! ```

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::api::sandboxes::{RUN_MAX, STARTING_MAX, Sandbox, SandboxCommand, SandboxPort, SandboxRun, file_content};
use crate::api::{Client, Json};
use crate::deploy::archive;
use crate::error::{ClientCode, Error, Result};

/// How long the API waits for the start of a sandbox or a command before it answers.
const WAIT_S: u64 = 25;
/// Between two questions whether it runs.
const PAUSE: Duration = Duration::from_secs(1);
/// How long a sandbox with a port lives when nobody says it.
pub const KEEP_DEFAULT: Duration = Duration::from_secs(900);
/// What a sandbox lives longer than its command, for the way of a directory into it. It is ended by hand after that.
const FILLING: Duration = Duration::from_secs(900);
const LIFE_MAX: Duration = Duration::from_secs(86_400);
const TIMEOUT_DEFAULT: Duration = Duration::from_secs(60);
/// A server that cannot start says so in its first moments.
const FIRST_LOOK: Duration = Duration::from_secs(2);
/// Where the directory's archive lies until it is unpacked.
const ARCHIVE: &str = "/tmp/oxa-source.tar";

/// What to run, and in what.
#[derive(Default)]
pub struct Order {
    /// The program and its arguments. No shell reads them.
    pub command: Vec<String>,
    /// One that is there. The image, the sizes, `internet` and `labels` belong to a new one.
    pub sandbox_id: Option<String>,
    pub image: Option<String>,
    pub memory_mb: Option<u64>,
    pub cpus: Option<f64>,
    pub disk_mb: Option<u64>,
    pub internet: bool,
    pub labels: BTreeMap<String, String>,
    pub folder: Option<String>,
    pub env: BTreeMap<String, String>,
    pub stdin: Option<String>,
    /// Path in the sandbox, and what stands in it.
    pub files: Vec<(String, Vec<u8>)>,
    /// A directory here whose files go in, without those that `.gitignore` names.
    pub source: Option<PathBuf>,
    pub collect: Vec<String>,
    pub timeout: Option<Duration>,
    /// How long it goes on living.
    pub keep: Option<Duration>,
    pub reason: Option<String>,
}

/// A command that runs on, and the address of its port.
pub struct Served {
    pub sandbox_id: String,
    pub ends_at: Option<String>,
    /// How it is doing two seconds after its start.
    pub command: SandboxCommand,
    pub port: SandboxPort,
}

/// Runs the command to its end.
pub fn run(client: &Client, environment_id: &str, order: &Order) -> Result<Json<SandboxRun>> {
    let limit = order.timeout.unwrap_or(TIMEOUT_DEFAULT);
    if limit > RUN_MAX {
        return Err(Error::usage("a command in a sandbox gets 10 minutes at most, unless it runs on with a port"));
    }
    let reason = order.reason.as_deref();
    if order.source.is_none() {
        return client.run_in_sandbox(environment_id, &order.run_body(order.sandbox_id.as_deref()), limit, reason);
    }
    let life = FILLING + limit + order.keep.unwrap_or_default();
    in_one(client, environment_id, order, life, |sandbox| {
        order.unpack(client, environment_id, &sandbox.id)?;
        let mut run = client.run_in_sandbox(environment_id, &order.run_body(Some(&sandbox.id)), limit, reason)?;
        let stays = order.keep.is_some() || order.sandbox_id.is_some();
        if !stays {
            run.value.ends_at = None;
            run.raw["ends_at"] = Value::Null;
        }
        Ok((run, stays))
    })
}

/// Starts the command and leaves it running, with an address for `port`.
pub fn serve(client: &Client, environment_id: &str, order: &Order, port: u16, as_localhost: bool) -> Result<Served> {
    in_one(client, environment_id, order, order.keep.unwrap_or(KEEP_DEFAULT), |sandbox| {
        order.unpack(client, environment_id, &sandbox.id)?;
        for (name, content) in &order.files {
            client.put_sandbox_file(&sandbox.id, name, content.as_slice(), order.reason.as_deref())?;
        }
        let command = client.start_in_sandbox(&sandbox.id, &order.start_body(), order.reason.as_deref())?.value;
        // First the port: it takes a moment, and what the command says until then is worth reading.
        let begun = Instant::now();
        let port = client.open_sandbox_port(&sandbox.id, port, as_localhost)?.value;
        let command = if command.is_over() {
            command
        } else {
            std::thread::sleep(FIRST_LOOK.saturating_sub(begun.elapsed()));
            client.sandbox_command(&sandbox.id, &command.id)?.value
        };
        let stays = !command.is_over() || order.sandbox_id.is_some();
        Ok((Served { sandbox_id: sandbox.id.clone(), ends_at: sandbox.ends_at.clone(), command, port }, stays))
    })
}

/// Does something in a sandbox that runs: the one of the order, or a new one with `life`. A new one is ended when `work`
/// has failed, or says that nobody needs it any more.
fn in_one<T>(
    client: &Client,
    environment_id: &str,
    order: &Order,
    life: Duration,
    work: impl FnOnce(&Sandbox) -> Result<(T, bool)>,
) -> Result<T> {
    if let Some(id) = &order.sandbox_id {
        return work(&client.sandbox(id)?.value).map(|(done, _)| done);
    }
    let body = order.new_body(life.min(LIFE_MAX));
    let mut sandbox = client.create_sandbox(environment_id, &body, order.reason.as_deref())?.value;
    let until = Instant::now() + STARTING_MAX;
    while sandbox.state == "starting" && Instant::now() < until {
        std::thread::sleep(PAUSE);
        sandbox = client.sandbox(&sandbox.id)?.value;
    }
    if sandbox.state != "running" {
        let why = sandbox.detail.unwrap_or_else(|| "its server did not say why".to_owned());
        return Err(Error::client(ClientCode::Io, format!("the sandbox has not started: {why}")));
    }
    let done = work(&sandbox);
    if !matches!(done, Ok((_, true))) {
        // Its time is limited in any case.
        let _ = client.end_sandbox(&sandbox.id, None);
    }
    done.map(|(done, _)| done)
}

impl Order {
    /// What only a new sandbox takes. Nothing is said that nobody has asked for.
    fn of_a_new_one(&self) -> Map<String, Value> {
        let mut body = Map::new();
        let mut say = |name: &str, value: Option<Value>| {
            if let Some(value) = value {
                body.insert(name.to_owned(), value);
            }
        };
        say("image", self.image.as_ref().map(|v| json!(v)));
        say("memory_mb", self.memory_mb.map(|v| json!(v)));
        say("cpus", self.cpus.map(|v| json!(v)));
        say("disk_mb", self.disk_mb.map(|v| json!(v)));
        say("labels", (!self.labels.is_empty()).then(|| json!(self.labels)));
        // One that is made alone would have it without a word.
        say("internet", Some(json!(self.internet)));
        body
    }

    /// Where it begins and what it may know, for every kind of command.
    fn of_the_command(&self, body: &mut Map<String, Value>) {
        body.insert("command".to_owned(), json!(self.command));
        if let Some(folder) = &self.folder {
            body.insert("folder".to_owned(), json!(folder));
        }
        if !self.env.is_empty() {
            body.insert("env".to_owned(), json!(self.env));
        }
    }

    fn new_body(&self, life: Duration) -> Value {
        let mut body = self.of_a_new_one();
        if let Some(folder) = &self.folder {
            body.insert("folder".to_owned(), json!(folder));
        }
        body.insert("timeout_s".to_owned(), json!(life.as_secs().max(60)));
        body.insert("wait_s".to_owned(), json!(WAIT_S));
        Value::Object(body)
    }

    fn run_body(&self, sandbox_id: Option<&str>) -> Value {
        let mut body = match sandbox_id {
            Some(id) => Map::from_iter([("sandbox_id".to_owned(), json!(id))]),
            None => self.of_a_new_one(),
        };
        self.of_the_command(&mut body);
        body.insert("timeout_s".to_owned(), json!(self.timeout.unwrap_or(TIMEOUT_DEFAULT).as_secs()));
        if let Some(stdin) = &self.stdin {
            body.insert("stdin".to_owned(), json!(stdin));
        }
        if !self.files.is_empty() {
            let files = self.files.iter().map(|(name, content)| (name.clone(), file_content(content)));
            body.insert("files".to_owned(), Value::Object(files.collect()));
        }
        if !self.collect.is_empty() {
            body.insert("collect".to_owned(), json!(self.collect));
        }
        if let Some(keep) = self.keep {
            body.insert("keep_s".to_owned(), json!(keep.as_secs()));
        }
        Value::Object(body)
    }

    fn start_body(&self) -> Value {
        let mut body = Map::new();
        self.of_the_command(&mut body);
        body.insert("detach".to_owned(), json!(true));
        body.insert("wait_s".to_owned(), json!(WAIT_S));
        Value::Object(body)
    }

    /// Brings the directory in: one archive, because a call for each of a thousand files takes minutes.
    fn unpack(&self, client: &Client, environment_id: &str, sandbox_id: &str) -> Result<()> {
        let Some(source) = &self.source else { return Ok(()) };
        let packed = archive::pack_as(source, archive::Format::Tar, archive::MAX_SOURCE_BYTES)?;
        client.put_sandbox_file(sandbox_id, ARCHIVE, packed.file, self.reason.as_deref())?;
        let mut body = json!({
            "sandbox_id": sandbox_id,
            "command": ["sh", "-c", format!("tar -xf {ARCHIVE} && rm {ARCHIVE}")],
            "timeout_s": 300,
        });
        if let Some(folder) = &self.folder {
            body["folder"] = json!(folder);
        }
        let run = client.run_in_sandbox(environment_id, &body, Duration::from_secs(300), None)?.value;
        match (run.exit_code, run.problem.as_deref()) {
            (Some(0), _) => Ok(()),
            (Some(127), _) | (None, Some("not_found")) => Err(Error::invalid(
                "this image has no `sh` or no `tar`, and a directory needs both: take another image, or send single files",
            )),
            (_, problem) => {
                let why = [run.stderr.trim(), problem.unwrap_or_default()].into_iter().find(|why| !why.is_empty());
                Err(Error::client(
                    ClientCode::Io,
                    format!("the directory did not arrive in the sandbox: {}", why.unwrap_or("no word of why")),
                ))
            }
        }
    }
}

/// Why a command has no exit code of its own, as a sentence.
pub fn problem_text(problem: &str, detail: Option<&str>, command: &[String]) -> String {
    let program = command.first().map_or("", String::as_str);
    let text = match problem {
        "not_found" => return format!("the sandbox has no program {program:?}"),
        "not_started" => "it has not run, and will not",
        "timed_out" => "stopped, because its time was over",
        "out_of_memory" => "it wanted more memory than the sandbox has, and the sandbox has ended with it",
        "too_many_processes" => "it started processes without end, and the sandbox has ended with it",
        "container_ended" => "the sandbox ended before the command did",
        "unknown_end" => "no word came of how it has ended: it may have run",
        other => return format!("the command has failed: {other}"),
    };
    match detail {
        Some(detail) => format!("{text}: {detail}"),
        None => text.to_owned(),
    }
}

/// The exit code for that, as a shell has it where a shell has one.
pub fn problem_code(problem: &str) -> u8 {
    match problem {
        "not_found" => 127,
        "timed_out" => 124,
        "out_of_memory" => 137,
        _ => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order(command: &[&str]) -> Order {
        Order { command: command.iter().map(|w| (*w).to_owned()).collect(), ..Order::default() }
    }

    #[test]
    fn a_call_says_only_what_was_asked_for() {
        let least = order(&["true"]);
        assert_eq!(least.run_body(None), json!({"internet": false, "command": ["true"], "timeout_s": 60}));
        // The sizes and the network of one that is there are settled.
        assert_eq!(least.run_body(Some("s1")), json!({"sandbox_id": "s1", "command": ["true"], "timeout_s": 60}));
        assert_eq!(
            least.new_body(Duration::from_secs(5)),
            json!({"internet": false, "timeout_s": 60, "wait_s": 25}),
            "none lives for less than a minute"
        );
        let whole = Order {
            image: Some("python:3.14-slim".to_owned()),
            memory_mb: Some(256),
            cpus: Some(0.5),
            disk_mb: Some(512),
            internet: true,
            labels: BTreeMap::from([("user".to_owned(), "42".to_owned())]),
            folder: Some("/app".to_owned()),
            env: BTreeMap::from([("A".to_owned(), "b".to_owned())]),
            stdin: Some("in".to_owned()),
            files: vec![("main.py".to_owned(), b"print(1)".to_vec()), ("x.bin".to_owned(), vec![0])],
            collect: vec!["*.png".to_owned()],
            timeout: Some(Duration::from_secs(90)),
            keep: Some(Duration::from_secs(600)),
            ..order(&["python", "main.py"])
        };
        assert_eq!(
            whole.run_body(None),
            json!({
                "image": "python:3.14-slim", "memory_mb": 256, "cpus": 0.5, "disk_mb": 512, "labels": {"user": "42"},
                "internet": true, "command": ["python", "main.py"], "folder": "/app", "env": {"A": "b"},
                "timeout_s": 90, "stdin": "in", "files": {"main.py": "print(1)", "x.bin": {"base64": "AA=="}},
                "collect": ["*.png"], "keep_s": 600
            })
        );
        assert_eq!(
            whole.start_body(),
            json!({"command": ["python", "main.py"], "folder": "/app", "env": {"A": "b"}, "detach": true, "wait_s": 25})
        );
    }

    #[test]
    fn a_command_without_an_exit_code() {
        let command = ["pyhton".to_owned()];
        assert_eq!(problem_text("not_found", None, &command), "the sandbox has no program \"pyhton\"");
        assert_eq!(
            problem_text("not_started", Some("There is no such image."), &command),
            "it has not run, and will not: There is no such image."
        );
        assert!(problem_text("from a newer server", None, &command).ends_with("from a newer server"));
        let codes = ["not_found", "timed_out", "out_of_memory", "container_ended"].map(problem_code);
        assert_eq!(codes, [127, 124, 137, 1]);
    }
}
