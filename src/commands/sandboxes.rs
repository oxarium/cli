//! `sandbox`: runs a command in a container that is thrown away (contract `sandboxes.md`).

use std::io::Read;
use std::path::{Component, Path, PathBuf};

use serde_json::json;

use super::exec::{line, variable};
use super::{Ctx, deploy, page_request};
use crate::api::collect_pages;
use crate::api::exec::STDIN_MAX;
use crate::api::sandboxes::{Sandbox, SandboxCommand, SandboxFile, SandboxRun};
use crate::brand::BIN_NAME;
use crate::cli::{PageArgs, SandboxCmd, SandboxRunArgs};
use crate::error::{ClientCode, Error, Exit, Result};
use crate::output::{format_bytes, short_time};
use crate::prompt;
use crate::sandbox::{self, Order, Served, problem_code, problem_text};
use crate::sanitize::display;

/// All files of one call. The API counts them once more, as they are sent.
const FILES_MAX: usize = 6 << 20;

pub fn run(ctx: &Ctx, cmd: SandboxCmd) -> Result<Exit> {
    match cmd {
        SandboxCmd::Run(args) => start(ctx, *args),
        SandboxCmd::List(page) => list(ctx, &page),
        SandboxCmd::Logs { sandbox, command } => logs(ctx, &sandbox, &command),
        SandboxCmd::End { sandboxes } => end(ctx, &sandboxes),
    }
}

fn start(ctx: &Ctx, args: SandboxRunArgs) -> Result<Exit> {
    // All that can be wrong here is wrong before anything has been started.
    let order = Order {
        env: args.variables.iter().map(|v| variable(v)).collect::<Result<_>>()?,
        labels: args.labels.iter().map(|l| label(l)).collect::<Result<_>>()?,
        files: files(&args.files)?,
        source: args.source.map(|dir| directory(&dir)).transpose()?,
        stdin: if args.stdin { Some(prompt::read_stdin(STDIN_MAX)?) } else { None },
        command: args.command,
        sandbox_id: args.sandbox,
        image: args.image,
        memory_mb: args.memory,
        cpus: args.cpus,
        disk_mb: args.disk,
        internet: args.internet,
        folder: args.folder,
        collect: args.collect,
        timeout: args.timeout,
        keep: args.keep,
        reason: ctx.reason().map(str::to_owned),
    };
    let session = ctx.session()?;
    let (_, environment) = deploy::target(ctx, &session)?;
    if let Some(port) = args.port {
        let served = sandbox::serve(&session.client, &environment.id, &order, port, args.as_localhost)?;
        return Ok(show_served(ctx, &order, port, &served));
    }
    let run = sandbox::run(&session.client, &environment.id, &order)?;
    if ctx.out.is_json() {
        ctx.out.json_value(&run.raw);
        return Ok(verdict(&order.command, run.value.exit_code, run.value.problem.as_deref(), None).0);
    }
    show_run(ctx, &order, &run.value, &args.into)
}

fn show_run(ctx: &Ctx, order: &Order, run: &SandboxRun, into: &Path) -> Result<Exit> {
    printed(ctx, &run.stdout, &run.stderr, run.truncated, run.disk_full);
    let (exit, error) = verdict(&order.command, run.exit_code, run.problem.as_deref(), run.detail.as_deref());
    if let Some(error) = error {
        ctx.out.error(&error);
    }
    let mut saved = 0;
    for file in &run.files {
        match save(file, into)? {
            None => saved += 1,
            Some(why) => ctx.out.warn(&format!("{} was left out: {why}", display(&file.path))),
        }
    }
    if saved > 0 {
        let files = if saved == 1 { "1 file".to_owned() } else { format!("{saved} files") };
        ctx.out.note(&format!("{files} in {}", into.display()));
    } else if !order.collect.is_empty() && run.files.is_empty() && run.problem.is_none() {
        ctx.out.note("No file has a name that --collect asks for.");
    }
    if run.files_truncated {
        ctx.out.warn("There were more files than came back: ask for fewer.");
    }
    if let (true, Some(until)) = (order.keep.is_some(), &run.ends_at) {
        lives_on(ctx, &run.sandbox_id, until);
    }
    Ok(exit)
}

fn show_served(ctx: &Ctx, order: &Order, port: u16, served: &Served) -> Exit {
    let command = &served.command;
    let over = command.is_over();
    if ctx.out.is_json() {
        ctx.out.json_value(&json!({
            "sandbox_id": served.sandbox_id, "command_id": command.id, "state": command.state,
            "exit_code": command.exit_code, "problem": command.problem, "stdout": command.stdout,
            "stderr": command.stderr, "port": port, "url": served.port.url, "address": served.port.address,
            "key": served.port.key, "ends_at": served.ends_at,
        }));
    }
    if over {
        // A server that has ended serves nobody, whatever its exit code says.
        if !ctx.out.is_json() {
            printed(ctx, &command.stdout, &command.stderr, command.truncated, command.disk_full);
            let (_, error) = verdict(&order.command, command.exit_code, command.problem.as_deref(), None);
            ctx.out.error(&error.unwrap_or_else(|| {
                Error::client(
                    ClientCode::Io,
                    format!("{} has ended, so nothing answers at port {port}", line(&order.command)),
                )
            }));
        }
        return Exit::Process(
            command.exit_code.and_then(|code| u8::try_from(code).ok()).filter(|c| *c > 0).unwrap_or(1),
        );
    }
    if !ctx.out.is_json() {
        ctx.out.line(&served.port.url);
        ctx.out.note("Whoever has this address can open it. It answers as soon as the program listens.");
        ctx.out.note(&format!("What it prints: {BIN_NAME} sandbox logs {} {}", served.sandbox_id, command.id));
        if let Some(until) = &served.ends_at {
            lives_on(ctx, &served.sandbox_id, until);
        }
    }
    Exit::Ok
}

fn list(ctx: &Ctx, page: &PageArgs) -> Result<Exit> {
    let session = ctx.session()?;
    let (project, environment) = deploy::target(ctx, &session)?;
    let list = collect_pages(&page_request(page), |limit, cursor| {
        session.client.sandboxes_page(&environment.id, limit, cursor)
    })?;
    ctx.show(&list, |list| {
        if list.data.is_empty() {
            let place = display(&deploy::label(&project, &environment));
            ctx.out.note(&format!("No sandbox in {place}. `{BIN_NAME} sandbox run -- <command>` makes one."));
            return;
        }
        let rows: Vec<Vec<String>> = list.data.iter().map(row).collect();
        ctx.out.table(&["ID", "STATE", "IMAGE", "MEMORY", "MADE BY", "CREATED", "ENDS"], &rows);
        ctx.more_hint(list.next_cursor.as_deref());
    });
    Ok(Exit::Ok)
}

fn row(sandbox: &Sandbox) -> Vec<String> {
    let maker = &sandbox.created_by;
    let state = sandbox.end.as_deref().filter(|_| sandbox.state == "ended").unwrap_or(&sandbox.state);
    vec![
        sandbox.id.clone(),
        display(state).replace('_', " "),
        display(&sandbox.image),
        format_bytes(sandbox.memory_mb << 20),
        display(maker.name.as_deref().unwrap_or(&maker.r#type)),
        short_time(&sandbox.created_at),
        sandbox.ends_at.as_deref().filter(|_| sandbox.state != "ended").map(short_time).unwrap_or_default(),
    ]
}

fn logs(ctx: &Ctx, sandbox: &str, command: &str) -> Result<Exit> {
    let session = ctx.session()?;
    let command = session.client.sandbox_command(sandbox, command)?;
    ctx.show(&command, |command: &SandboxCommand| {
        printed(ctx, &command.stdout, &command.stderr, command.truncated, command.disk_full);
        match (command.is_over(), command.exit_code, command.problem.as_deref()) {
            (false, ..) => ctx.out.note("It still runs."),
            (true, Some(code), _) => ctx.out.note(&format!("It has ended with exit code {code}.")),
            (true, None, problem) => {
                ctx.out.note(&format!("It has ended: {}.", problem_text(problem.unwrap_or("unknown_end"), None, &[])));
            }
        }
    });
    Ok(Exit::Ok)
}

fn end(ctx: &Ctx, sandboxes: &[String]) -> Result<Exit> {
    let session = ctx.session()?;
    for id in sandboxes {
        session.client.end_sandbox(id, ctx.reason())?;
        if !ctx.out.is_json() {
            ctx.out.success(&format!("Sandbox {id} has ended."));
        }
    }
    if ctx.out.is_json() {
        ctx.out.json_value(&json!({ "ended": sandboxes }));
    }
    Ok(Exit::Ok)
}

fn printed(ctx: &Ctx, stdout: &str, stderr: &str, truncated: bool, disk_full: bool) {
    ctx.out.raw(stdout);
    ctx.out.raw_err(stderr);
    if truncated {
        ctx.out.note("There was more: only the last 64 KB of each are kept.");
    }
    if disk_full {
        ctx.out.warn("The sandbox's disk is full: --disk gives it more.");
    }
}

fn lives_on(ctx: &Ctx, id: &str, until: &str) {
    ctx.out.note(&format!(
        "The sandbox lives until {}. Go on in it: {BIN_NAME} sandbox run --in {id} -- <command>. End it: {BIN_NAME} \
         sandbox end {id}",
        short_time(until)
    ));
}

/// The exit code for how a command has ended, and what a person has to know besides.
fn verdict(
    command: &[String],
    exit_code: Option<i64>,
    problem: Option<&str>,
    detail: Option<&str>,
) -> (Exit, Option<Error>) {
    let Some(problem) = problem else {
        // A code that is none of a process is no success either.
        return (Exit::Process(exit_code.map_or(1, |code| u8::try_from(code).unwrap_or(u8::MAX))), None);
    };
    let more = match problem {
        "timed_out" => " (--timeout gives it more, 10m at most)",
        "out_of_memory" => " (--memory gives it more)",
        _ => "",
    };
    let text = format!("{}{more}", problem_text(problem, detail, command));
    (Exit::Process(problem_code(problem)), Some(Error::client(ClientCode::Io, text)))
}

fn label(text: &str) -> Result<(String, String)> {
    match text.split_once('=') {
        Some((name, value)) if !name.is_empty() => Ok((name.to_owned(), value.to_owned())),
        _ => Err(Error::usage(format!("{text:?} is no label: --label NAME=VALUE"))),
    }
}

fn directory(dir: &Path) -> Result<PathBuf> {
    match std::fs::metadata(dir) {
        Ok(meta) if meta.is_dir() => Ok(dir.to_owned()),
        Ok(_) => Err(Error::usage(format!("{} is no directory: --file copies a file", dir.display()))),
        Err(e) => Err(Error::io(&format!("cannot read {}", dir.display()), &e)),
    }
}

/// The files to copy in: the path there, and what stands in them.
fn files(names: &[String]) -> Result<Vec<(String, Vec<u8>)>> {
    let mut files = Vec::new();
    let mut room = FILES_MAX;
    for name in names {
        let (here, there) = here_and_there(name)?;
        let failed = |e: &std::io::Error| Error::io(&format!("cannot read {}", here.display()), e);
        let file = std::fs::File::open(&here).map_err(|e| failed(&e))?;
        if file.metadata().map_err(|e| failed(&e))?.is_dir() {
            return Err(Error::usage(format!("{} is a directory: --source copies one", here.display())));
        }
        let mut content = Vec::new();
        file.take(room as u64 + 1).read_to_end(&mut content).map_err(|e| failed(&e))?;
        let Some(rest) = room.checked_sub(content.len()) else {
            return Err(Error::invalid(
                "the files have more than 6 MB together: --source copies a directory of up to 100 MB",
            ));
        };
        room = rest;
        files.push((there, content));
    }
    Ok(files)
}

/// `PATH`, or `PATH:PATH THERE`. A path that leads out of this directory has only its last name there.
fn here_and_there(text: &str) -> Result<(PathBuf, String)> {
    let split = text.rsplit_once(':').filter(|(here, there)| {
        // The drive of a Windows path is none.
        let drive = cfg!(windows) && here.len() == 1 && here.bytes().all(|b| b.is_ascii_alphabetic());
        !here.is_empty() && !there.is_empty() && !drive
    });
    if let Some((here, there)) = split {
        return Ok((PathBuf::from(here), there.to_owned()));
    }
    let here = PathBuf::from(text);
    let parts: Vec<_> = here.components().filter(|part| *part != Component::CurDir).collect();
    let inside = parts.iter().all(|part| matches!(part, Component::Normal(_)));
    let names = if inside { &parts[..] } else { &parts[parts.len().saturating_sub(1)..] };
    let names: Option<Vec<&str>> =
        names.iter().map(|part| if let Component::Normal(name) = part { name.to_str() } else { None }).collect();
    match names.map(|names| names.join("/")).filter(|there| !there.is_empty()) {
        Some(there) => Ok((here, there)),
        None => Err(Error::usage(format!("{text:?} has no name for the sandbox: --file PATH:PATH THERE"))),
    }
}

/// Writes a file that came out below `into`, or says why not. A stranger's code has chosen the name.
fn save(file: &SandboxFile, into: &Path) -> Result<Option<&'static str>> {
    let Some(content) = file.content()? else {
        return Ok(Some("it is too large (1 MB each, 8 MB together)"));
    };
    let Some(path) = below(into, &file.path) else {
        return Ok(Some("its name leads somewhere else"));
    };
    let failed = |e: &std::io::Error| Error::io(&format!("cannot write {}", path.display()), e);
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder).map_err(|e| failed(&e))?;
    }
    std::fs::write(&path, content).map_err(|e| failed(&e))?;
    Ok(None)
}

/// `name` below `into` and nowhere else.
fn below(into: &Path, name: &str) -> Option<PathBuf> {
    let mut path = into.to_owned();
    let mut names = 0;
    for part in name.split('/').filter(|part| !part.is_empty() && *part != ".") {
        let strange = part.chars().any(char::is_control) || (cfg!(windows) && part.contains(['\\', ':']));
        if part == ".." || strange {
            return None;
        }
        path.push(part);
        names += 1;
    }
    (names > 0).then_some(path)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    #[test]
    fn a_file_keeps_its_path_unless_that_leads_out() {
        for (text, here, there) in [
            ("main.py", "main.py", "main.py"),
            ("./src/main.py", "./src/main.py", "src/main.py"),
            ("../data/in.csv", "../data/in.csv", "in.csv"),
            ("/etc/hosts", "/etc/hosts", "hosts"),
            ("build/a.py:main.py", "build/a.py", "main.py"),
            ("a.py:/tmp/a.py", "a.py", "/tmp/a.py"),
        ] {
            assert_eq!(here_and_there(text).unwrap(), (PathBuf::from(here), there.to_owned()), "{text}");
        }
        for text in ["", ".", ".."] {
            assert!(here_and_there(text).is_err(), "{text}");
        }
    }

    #[test]
    fn what_comes_out_goes_nowhere_else() {
        let into = Path::new("out");
        assert_eq!(below(into, "a/b.png"), Some(PathBuf::from("out/a/b.png")));
        assert_eq!(below(into, "/tmp/x"), Some(PathBuf::from("out/tmp/x")));
        assert_eq!(below(into, "./a//b"), Some(PathBuf::from("out/a/b")));
        for name in ["", "/", ".", "../x", "a/../../x", "a\u{1b}[2J"] {
            assert_eq!(below(into, name), None, "{name:?}");
        }
        let dir = tempfile::tempdir().unwrap();
        let file = |path: &str, text: Option<&str>| SandboxFile {
            path: path.to_owned(),
            text: text.map(str::to_owned),
            ..SandboxFile::default()
        };
        assert_eq!(save(&file("a/b.txt", Some("hi")), dir.path()).unwrap(), None);
        assert_eq!(std::fs::read_to_string(dir.path().join("a/b.txt")).unwrap(), "hi");
        assert!(save(&file("../b.txt", Some("hi")), dir.path()).unwrap().unwrap().contains("somewhere else"));
        assert!(save(&file("big.bin", None), dir.path()).unwrap().unwrap().contains("too large"));
    }

    #[test]
    fn labels_and_directories() {
        assert_eq!(label("user=4=2").unwrap(), ("user".to_owned(), "4=2".to_owned()));
        assert!(label("user").is_err() && label("=1").is_err());
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, "a").unwrap();
        assert!(directory(dir.path()).is_ok());
        assert!(directory(&file).unwrap_err().to_string().contains("--file"));
        let err = files(&[dir.path().to_str().unwrap().to_owned()]).unwrap_err();
        assert!(err.to_string().contains("--source"), "{err}");
    }

    #[test]
    fn the_exit_code_is_the_commands_own() {
        let command = ["npm".to_owned(), "test".to_owned()];
        let code = |exit_code, problem| verdict(&command, exit_code, problem, None).0.code();
        assert_eq!([code(Some(0), None), code(Some(3), None), code(Some(256), None), code(None, None)], [0, 3, 255, 1]);
        assert_eq!(
            [code(None, Some("not_found")), code(None, Some("timed_out")), code(None, Some("out_of_memory"))],
            [127, 124, 137]
        );
        let says = verdict(&command, None, Some("out_of_memory"), None).1.unwrap().to_string();
        assert!(says.contains("--memory"), "{says}");
    }

    #[test]
    fn variables_are_a_map() {
        let env: BTreeMap<String, String> = ["A=b=c"].iter().map(|v| variable(v)).collect::<Result<_>>().unwrap();
        assert_eq!(env["A"], "b=c");
    }
}
