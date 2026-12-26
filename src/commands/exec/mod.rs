//! `exec`: a command, or a terminal, in a running service (contract `exec.md`).
//!
//! There are two ways to it. A stream carries what goes in and what comes out while the command runs, and a terminal
//! needs one (`stream`). On production the API gives an API token none: there a person reads the command and approves it
//! before it runs, so it is a request with an answer (`call`). `--json` takes that way everywhere, for its one object.

mod call;
mod printer;
mod stream;
mod terminal;

use std::collections::BTreeMap;
use std::time::Duration;

use super::{Ctx, deploy};
use crate::api::Client;
use crate::api::exec::{STDIN_MAX, TIMEOUT_DEFAULT};
use crate::api::models::{Environment, ServiceRuntime};
use crate::api::url::{KEY_RULE, encode, is_valid_key};
use crate::brand::BIN_NAME;
use crate::cli::ExecArgs;
use crate::context::project_page;
use crate::error::{ClientCode, Error, Exit, Result};
use crate::prompt;
use crate::timeutil::format_duration;

/// What to start, and in what: the same for both ways.
struct Asked {
    project_id: String,
    environment_id: String,
    service: ServiceRuntime,
    instance_id: Option<String>,
    /// Empty: a shell.
    command: Vec<String>,
    variables: BTreeMap<String, String>,
    /// `None`: as long as it takes.
    timeout: Option<Duration>,
}

pub fn run(ctx: &Ctx, args: ExecArgs) -> Result<Exit> {
    let variables = args.variables.iter().map(|v| variable(v)).collect::<Result<BTreeMap<_, _>>>()?;
    let json = ctx.out.is_json();
    let terminal = terminal::HERE && !args.no_tty && !json && prompt::stdin_is_tty() && ctx.out.stdout_is_tty();
    if args.command.is_empty() && !terminal && (json || !args.stdin) {
        return Err(Error::usage(format!("which command? {BIN_NAME} exec <service> -- <command>")));
    }
    let session = ctx.session()?;
    let client = &session.client;
    let (project, environment) = deploy::target(ctx, &session)?;
    let production = environment.kind == "production";
    let service = service(client, &environment.id, args.service.as_deref())?;
    if production && args.command.is_empty() {
        return Err(only_in_the_console(client, &project.id, &environment, &service.service_name));
    }
    let place = format!("{} in {}", service.service_name, deploy::label(&project, &environment));
    let call = production || json || args.approval.is_some();
    let asked = Asked {
        project_id: project.id,
        environment_id: environment.id,
        service,
        instance_id: args.instance,
        command: args.command,
        variables,
        timeout: args.timeout.or(call.then_some(TIMEOUT_DEFAULT)),
    };
    if call {
        let stdin = if args.stdin { Some(prompt::read_stdin(STDIN_MAX)?) } else { None };
        let wait = args.wait || (!args.no_wait && !json && ctx.out.stdout_is_tty());
        return call::run(ctx, client, &asked, stdin.as_deref(), args.approval, wait);
    }
    stream::run(ctx.out, client, &asked, terminal.then_some(place.as_str()), terminal || args.stdin)
}

/// `NAME=VALUE`, or `NAME` for the value that it has here.
fn variable(text: &str) -> Result<(String, String)> {
    let (name, value) = text.split_once('=').map_or((text, None), |(name, value)| (name, Some(value)));
    if !is_valid_key(name) {
        return Err(Error::usage(format!("{name:?} is no name of a variable: {KEY_RULE}")));
    }
    let value = match value {
        Some(value) => value.to_owned(),
        None => std::env::var(name)
            .map_err(|_| Error::usage(format!("{name} has no value here: pass -e {name}=<value>, or set it first")))?,
    };
    Ok((name.to_owned(), value))
}

/// The service `name`, or the only one that something can be started in.
fn service(client: &Client, environment_id: &str, name: Option<&str>) -> Result<ServiceRuntime> {
    if let Some(name) = name {
        return deploy::find_service(client, environment_id, name).map_err(|err| match err {
            Error::Client { code: ClientCode::NotFound, message } => {
                Error::not_found(format!("{message}; a command comes after --"))
            }
            other => other,
        });
    }
    let mut services = client.environment_services(environment_id)?.value.data;
    services.retain(|s| s.kind != "cron" && s.runtime.as_deref() != Some("static") && s.deployment_id.is_some());
    match services.len() {
        0 => Err(Error::not_found("nothing runs in this environment that a command could be started in")),
        1 => Ok(services.remove(0)),
        _ => {
            let names: Vec<&str> = services.iter().map(|s| s.service_name.as_str()).collect();
            Err(Error::usage(format!("which service? {BIN_NAME} exec <service> ({})", names.join(", "))))
        }
    }
}

/// On production a token gets no terminal: nobody could read before what is typed in one.
fn only_in_the_console(client: &Client, project_id: &str, environment: &Environment, service: &str) -> Error {
    let page = client.project(project_id).ok().and_then(|project| project_page(client, &project.value));
    let page = page.map(|page| {
        format!(" ({page}/env/{}/compute/terminal?service={})", encode(&environment.name), encode(service))
    });
    Error::usage(format!(
        "an API token gets no terminal on production: open it in the dashboard{}, or pass a command after --",
        page.unwrap_or_default()
    ))
}

/// The API's refusals, with what to do about them here.
fn explained(err: Error) -> Error {
    err.with_hint_for(
        "forbidden",
        "The token needs the scope services:exec. No preset has it: choose it by hand when you create a token in the \
         dashboard.",
    )
    .with_hint_for("not_found", "A server older than 0.2.0 cannot do this yet.")
}

/// The exit code for how a command has ended, and what a person has to know besides.
fn verdict(asked: &Asked, exit_code: Option<i64>, problem: Option<&str>) -> (Exit, Option<Error>) {
    let Some(problem) = problem else {
        // A code that is none of a process is no success either.
        return (Exit::Process(exit_code.map_or(1, |code| u8::try_from(code).unwrap_or(u8::MAX))), None);
    };
    let program = asked.command.first().map_or("", String::as_str);
    let (exit, code, message) = match problem {
        "not_found" => (127, ClientCode::NotFound, format!("the container has no program {program:?}")),
        "no_shell" => (127, ClientCode::NotFound, "the container has no shell: pass a command after --".to_owned()),
        "timed_out" => {
            let after = asked.timeout.map(|t| format!(" after {}", format_duration(t))).unwrap_or_default();
            (124, ClientCode::Timeout, format!("stopped{after}: --timeout gives it more time"))
        }
        "container_ended" => (
            1,
            ClientCode::Io,
            format!(
                "the container ended before the command did: `{BIN_NAME} services show {}` says why",
                asked.service.service_name
            ),
        ),
        "not_started" => (1, ClientCode::Io, "it has not started, and will not: its server did not take it".to_owned()),
        "unknown_end" => (1, ClientCode::Io, "its server does not say how it has ended: it may still run".to_owned()),
        "idle" => (1, ClientCode::Timeout, "closed, because nothing came or went for 30 minutes".to_owned()),
        "access_ended" => (Exit::Auth.code(), ClientCode::Io, "closed: the token may not do this any more".to_owned()),
        other => (1, ClientCode::Io, format!("the command has failed: {other}")),
    };
    (Exit::Process(exit), Some(Error::client(code, message)))
}

/// A command as somebody would type it into a shell.
pub fn line(words: &[String]) -> String {
    let plain =
        |word: &str| !word.is_empty() && word.bytes().all(|b| b.is_ascii_alphanumeric() || b"@%+=:,./_-".contains(&b));
    let quoted = |word: &String| if plain(word) { word.clone() } else { format!("'{}'", word.replace('\'', r"'\''")) };
    words.iter().map(quoted).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(command: &[&str]) -> Asked {
        let service = serde_json::json!({"service_id": "s", "service_name": "web"});
        Asked {
            project_id: "p".to_owned(),
            environment_id: "e".to_owned(),
            service: serde_json::from_value(service).unwrap(),
            instance_id: None,
            command: command.iter().map(|w| (*w).to_owned()).collect(),
            variables: BTreeMap::new(),
            timeout: Some(Duration::from_secs(60)),
        }
    }

    #[test]
    fn variables_have_a_value_or_take_it_from_here() {
        assert_eq!(variable("A=b=c").unwrap(), ("A".to_owned(), "b=c".to_owned()));
        assert_eq!(variable("A=").unwrap(), ("A".to_owned(), String::new()));
        assert_eq!(variable("PATH").unwrap().1, std::env::var("PATH").unwrap());
        let err = variable("OXA_NEVER_SET").unwrap_err();
        assert!(err.to_string().contains("-e OXA_NEVER_SET=<value>"), "{err}");
        let err = variable("not a name=hunter2").unwrap_err();
        assert!(err.to_string().contains("not a name") && !err.to_string().contains("hunter2"), "{err}");
    }

    #[test]
    fn the_exit_code_is_the_commands_own() {
        let web = asked(&["migrate"]);
        let code = |exit_code, problem| verdict(&web, exit_code, problem).0.code();
        assert_eq!(code(Some(0), None), 0);
        assert_eq!(code(Some(3), None), 3);
        assert_eq!(code(Some(137), None), 137);
        assert_eq!((code(Some(256), None), code(Some(-1), None), code(None, None)), (255, 255, 1));
        for (problem, exit, says) in [
            ("not_found", 127, "\"migrate\""),
            ("no_shell", 127, "after --"),
            ("timed_out", 124, "after 1m"),
            ("container_ended", 1, "services show web"),
            ("access_ended", 3, "token"),
            ("from a newer server", 1, "from a newer server"),
        ] {
            let (got, error) = verdict(&web, None, Some(problem));
            assert_eq!(got.code(), exit, "{problem}");
            assert!(error.unwrap().to_string().contains(says), "{problem}");
        }
    }

    #[test]
    fn a_command_reads_as_one_types_it() {
        let of = |words: &[&str]| line(&words.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>());
        assert_eq!(of(&["php", "artisan", "migrate", "--force"]), "php artisan migrate --force");
        assert_eq!(of(&["sh", "-c", "echo 'a b' && $X", ""]), r"sh -c 'echo '\''a b'\'' && $X' ''");
    }
}
