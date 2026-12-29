//! `oxa deploy --build local`: build each service with the local Docker CLI,
//! push to the instance's registry, and learn the digests.
//!
//! Credentials: the registry uses Docker token authentication with the user
//! `oxa` and the API token as the password. The token is given to
//! `docker login` on stdin (never as an argument) under a `DOCKER_CONFIG`
//! directory that exists only for the push and is deleted afterwards, also on
//! Ctrl-C, so nothing is added to `~/.docker/config.json`. Builds run with
//! the user's own Docker configuration and without `OXA_TOKEN` in their
//! environment. Whatever docker prints passes through a filter that removes
//! the token, should it ever appear.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use super::config::Service;
use super::detect::{self, Builder};
use crate::brand;
use crate::error::{ClientCode, Error, Result};

/// The platform's nodes; `--platform` changes it.
pub const DEFAULT_PLATFORM: &str = "linux/amd64";
/// Id of the optional BuildKit secret with the `build_env` variables.
pub const BUILD_ENV_SECRET: &str = "oxarium_build_env";

/// Where the Dockerfile of a build comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Recipe {
    /// A Dockerfile of the repository.
    File(PathBuf),
    /// The CLI's builder template for what detection found.
    Template(Builder),
}

/// One image to build; services with the same directory and settings share it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Build {
    /// Services that run this image; the first names its repository.
    pub services: Vec<String>,
    /// The build context: the service's `root`.
    pub context: PathBuf,
    pub recipe: Recipe,
    pub builder: Builder,
    /// `--build-arg` values for a builder template.
    pub args: Vec<(String, String)>,
    /// Keys of `build_env`, read from the local environment.
    pub build_env: Vec<String>,
}

/// Decides what to build for `services`, before anything is built.
pub fn plan(project_dir: &Path, services: &[Service]) -> Result<Vec<Build>> {
    let mut builds: Vec<Build> = Vec::new();
    for service in services {
        let fail = |why: String| Error::invalid(format!("service {}: {why}", service.name));
        let context = project_dir.join(&service.root);
        if !context.is_dir() {
            return Err(fail(format!("its root {:?} is not a directory of {}", service.root, project_dir.display())));
        }
        let explicit = service.builder.as_deref().and_then(Builder::parse);
        let builder = match (explicit, &service.dockerfile) {
            (Some(builder), _) => builder,
            (None, Some(_)) => Builder::Dockerfile,
            (None, None) => detect::detect(&context).ok_or_else(|| {
                fail(format!(
                    "nothing to build was detected in {} (no Dockerfile, package.json, go.mod, Cargo.toml, \
                     pyproject.toml, requirements.txt, Gemfile, PHP or index.html)",
                    context.display()
                ))
            })?,
        };
        let mut args = Vec::new();
        let recipe = if builder == Builder::Dockerfile {
            let file = context.join(service.dockerfile.as_deref().unwrap_or("Dockerfile"));
            if !file.is_file() {
                return Err(fail(format!("{} does not exist", file.display())));
            }
            Recipe::File(file)
        } else {
            if crate::templates::builder(builder).is_none() {
                return Err(fail(format!(
                    "`--build local` has no builder template for `{}` yet; add a Dockerfile to {}, or deploy \
                     without --build on an instance that builds",
                    builder.as_str(),
                    context.display()
                )));
            }
            if !context.join("package-lock.json").is_file() {
                return Err(fail(format!(
                    "the local `{}` builder template installs with npm and needs package-lock.json in {}; add a \
                     Dockerfile for another package manager",
                    builder.as_str(),
                    context.display()
                )));
            }
            match builder {
                Builder::Vite => {
                    if let Some(output) = &service.output {
                        args.push(("OUTPUT".to_owned(), output.clone()));
                    }
                }
                Builder::Node => {
                    let start = service.start.clone().or_else(|| detect::package(&context).and_then(|p| p.start));
                    let Some(start) = start else {
                        return Err(fail(
                            "a start command is required: set `start` in oxarium.toml or a `start` script in \
                             package.json"
                                .to_owned(),
                        ));
                    };
                    args.push(("START".to_owned(), start));
                }
                _ => {}
            }
            Recipe::Template(builder)
        };
        let same = builds
            .iter_mut()
            .find(|b| b.context == context && b.recipe == recipe && b.args == args && b.build_env == service.build_env);
        match same {
            Some(build) => build.services.push(service.name.clone()),
            None => builds.push(Build {
                services: vec![service.name.clone()],
                context,
                recipe,
                builder,
                args,
                build_env: service.build_env.clone(),
            }),
        }
    }
    Ok(builds)
}

/// The `KEY='value'` lines of the build secret, for the variables of
/// `build_env` that are set locally, and the keys that are not.
pub fn build_env_file(keys: &[String], lookup: impl Fn(&str) -> Option<String>) -> (String, Vec<String>) {
    let mut text = String::new();
    let mut missing = Vec::new();
    for key in keys {
        match lookup(key) {
            Some(value) => {
                text.push_str(key);
                text.push_str("='");
                text.push_str(&value.replace('\'', "'\\''"));
                text.push_str("'\n");
            }
            None => missing.push(key.clone()),
        }
    }
    (text, missing)
}

/// `docker build` arguments.
pub fn build_arguments(
    build: &Build,
    dockerfile: &Path,
    tag: &str,
    platform: &str,
    env_file: Option<&Path>,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec!["build".into(), "--platform".into(), platform.into()];
    args.extend(["--file".into(), dockerfile.as_os_str().to_owned(), "--tag".into(), tag.into()]);
    for (key, value) in &build.args {
        args.extend(["--build-arg".into(), format!("{key}={value}").into()]);
    }
    if let Some(file) = env_file {
        let mut secret = OsString::from(format!("id={BUILD_ENV_SECRET},src="));
        secret.push(file);
        args.extend(["--secret".into(), secret]);
    }
    args.push(build.context.as_os_str().to_owned());
    args
}

/// The digest docker reports after a push: `…: digest: sha256:<hex> size: N`.
pub fn pushed_digest(output: &str) -> Option<String> {
    output.lines().rev().find_map(|line| {
        let (_, rest) = line.split_once("digest: sha256:")?;
        let hex: String = rest.chars().take_while(char::is_ascii_hexdigit).collect();
        (hex.len() == 64).then(|| format!("sha256:{}", hex.to_ascii_lowercase()))
    })
}

/// Replaces every occurrence of a secret in a line of docker's output.
pub fn redact(line: &str, secrets: &[String]) -> String {
    let mut line = line.to_owned();
    for secret in secrets.iter().filter(|s| !s.is_empty()) {
        if line.contains(secret.as_str()) {
            line = line.replace(secret.as_str(), "[redacted]");
        }
    }
    line
}

/// The Docker CLI and the secrets its output must never show.
pub struct Docker {
    /// The daemon of the user's current context, for commands that run under
    /// another `DOCKER_CONFIG`.
    host: Option<String>,
    secrets: Vec<String>,
}

impl Docker {
    /// Checks that the CLI and its daemon answer.
    pub fn connect(secrets: Vec<String>) -> Result<Self> {
        let unavailable = |why: &str| {
            Error::client(
                ClientCode::Config,
                format!(
                    "`--build local` needs the Docker CLI and a running daemon ({why}). Install Docker, or deploy \
                     images built elsewhere with --image service=image@sha256:…"
                ),
            )
        };
        let version = command()
            .args(["version", "--format", "{{.Server.Version}}"])
            .stdin(Stdio::null())
            .output()
            .map_err(|e| unavailable(&format!("cannot run docker: {e}")))?;
        if !version.status.success() {
            let stderr = String::from_utf8_lossy(&version.stderr);
            return Err(unavailable(stderr.lines().last().unwrap_or("docker version failed").trim()));
        }
        let host = if std::env::var_os("DOCKER_HOST").is_some() {
            None
        } else {
            command()
                .args(["context", "inspect", "--format", "{{.Endpoints.docker.Host}}"])
                .stdin(Stdio::null())
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
                .filter(|h| !h.is_empty())
        };
        Ok(Self { host, secrets })
    }

    /// Builds one image; docker's progress goes to stderr.
    pub fn build(&self, build: &Build, tag: &str, platform: &str, scratch: &Path) -> Result<Vec<String>> {
        let dockerfile = match &build.recipe {
            Recipe::File(path) => path.clone(),
            Recipe::Template(builder) => {
                let (text, ignore) = crate::templates::builder(*builder)
                    .ok_or_else(|| Error::invalid(format!("no builder template for {}", builder.as_str())))?;
                let dir = scratch.join(format!("template-{}", build.services[0]));
                std::fs::create_dir_all(&dir).map_err(|e| Error::io("cannot write the builder template", &e))?;
                let path = dir.join("Dockerfile");
                std::fs::write(&path, text).map_err(|e| Error::io("cannot write the builder template", &e))?;
                // BuildKit reads `<Dockerfile>.dockerignore` before the context's own ignore file.
                std::fs::write(dir.join("Dockerfile.dockerignore"), ignore)
                    .map_err(|e| Error::io("cannot write the builder template", &e))?;
                path
            }
        };
        let (env_text, missing) = build_env_file(&build.build_env, |key| std::env::var(key).ok());
        let env_file = if env_text.is_empty() {
            None
        } else {
            let path = scratch.join(format!("build-env-{}", build.services[0]));
            write_private(&path, env_text.as_bytes())?;
            Some(path)
        };
        let mut cmd = command();
        cmd.args(build_arguments(build, &dockerfile, tag, platform, env_file.as_deref())).env("DOCKER_BUILDKIT", "1");
        let outcome = self.run(cmd, None);
        if let Some(path) = &env_file {
            let _ = std::fs::remove_file(path);
        }
        outcome.map_err(|output| {
            Error::client(
                ClientCode::Io,
                format!("docker build of {} failed{}", build.services.join(", "), last_line(&output)),
            )
        })?;
        Ok(missing)
    }

    /// Opens a registry session: a private `DOCKER_CONFIG` inside `scratch` that holds the login.
    pub fn login(&self, registry_host: &str, password: &str, scratch: &Scratch) -> Result<RegistrySession<'_>> {
        let config = scratch.path().join("docker-config");
        std::fs::create_dir(&config)
            .map_err(|e| Error::io("cannot create a temporary directory for the registry login", &e))?;
        let session = RegistrySession { docker: self, config };
        let mut cmd = session.command();
        cmd.args(["login", "--username", brand::REGISTRY_USER, "--password-stdin", registry_host]);
        self.run(cmd, Some(password)).map_err(|output| match untrusted_hint(&output, registry_host) {
            Some(hint) => Error::client(
                ClientCode::Network,
                format!("docker login to {registry_host} failed{}; {hint}", last_line(&output)),
            ),
            None => Error::client(
                ClientCode::NotLoggedIn,
                format!(
                    "the registry {registry_host} refused the login{}; the token needs the deployments:write scope",
                    last_line(&output)
                ),
            ),
        })?;
        Ok(session)
    }

    /// Runs docker with its output relayed to stderr through the redaction
    /// filter. `Err` carries the (redacted) output of a failed command.
    fn run(&self, mut cmd: Command, stdin: Option<&str>) -> std::result::Result<String, String> {
        cmd.stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().map_err(|e| format!("cannot run docker: {e}"))?;
        if let (Some(mut pipe), Some(text)) = (child.stdin.take(), stdin) {
            let _ = pipe.write_all(text.as_bytes());
        }
        let collected = Arc::new(Mutex::new(String::new()));
        let relays: Vec<_> = [
            child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>),
            child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>),
        ]
        .into_iter()
        .flatten()
        .map(|stream| {
            let secrets = self.secrets.clone();
            let collected = Arc::clone(&collected);
            std::thread::spawn(move || relay(stream, &secrets, &collected))
        })
        .collect();
        let status = child.wait();
        for relay in relays {
            let _ = relay.join();
        }
        let output = collected.lock().map(|c| c.clone()).unwrap_or_default();
        match status {
            Ok(status) if status.success() => Ok(output),
            _ => Err(output),
        }
    }
}

/// A private directory for the build's temporary files (builder templates,
/// the build environment, the registry login). Deleted when dropped, and when
/// the process is interrupted (destructors do not run then).
pub struct Scratch {
    dir: tempfile::TempDir,
    done: Arc<Mutex<bool>>,
}

impl Scratch {
    pub fn new() -> Result<Self> {
        let dir = tempfile::Builder::new()
            .prefix(&format!("{}-build-", brand::BIN_NAME))
            .tempdir()
            .map_err(|e| Error::io("cannot create a temporary directory for the build", &e))?;
        let done = Arc::new(Mutex::new(false));
        watch_signals(dir.path().to_owned(), Arc::clone(&done));
        Ok(Self { dir, done })
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    /// Deletes the directory now and reports a failure to do so.
    pub fn close(self) -> Result<()> {
        let Self { dir, done } = self;
        let path = dir.path().to_owned();
        let closed = dir.close();
        if let Ok(mut done) = done.lock() {
            *done = true;
        }
        closed.map_err(|e| Error::io(&format!("cannot delete the temporary build files in {}", path.display()), &e))
    }
}

/// Waits for SIGINT, SIGTERM or SIGHUP on its own thread, deletes `path`
/// unless the scratch directory was closed, and exits with 130.
fn watch_signals(path: PathBuf, done: Arc<Mutex<bool>>) {
    std::thread::spawn(move || {
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
        runtime.block_on(async {
            #[cfg(unix)]
            {
                use tokio::signal::unix::{SignalKind, signal};
                let (Ok(mut term), Ok(mut hup)) = (signal(SignalKind::terminate()), signal(SignalKind::hangup()))
                else {
                    return;
                };
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term.recv() => {}
                    _ = hup.recv() => {}
                }
            }
            #[cfg(not(unix))]
            {
                let _ = tokio::signal::ctrl_c().await;
            }
        });
        // Holding the lock keeps `close` from racing with the deletion.
        if let Ok(done) = done.lock()
            && !*done
        {
            let _ = std::fs::remove_dir_all(&path);
        }
        // The handler replaced the default action, so end the process here.
        std::process::exit(130);
    });
}

/// A login to the instance's registry: a `DOCKER_CONFIG` of its own, deleted
/// when the session ends.
pub struct RegistrySession<'a> {
    docker: &'a Docker,
    config: PathBuf,
}

impl RegistrySession<'_> {
    fn command(&self) -> Command {
        let mut cmd = command();
        cmd.env("DOCKER_CONFIG", &self.config);
        if let Some(host) = &self.docker.host {
            cmd.env("DOCKER_HOST", host);
        }
        cmd
    }

    /// Pushes `tag` and returns `sha256:<digest>` of what the registry stored.
    pub fn push(&self, tag: &str) -> Result<String> {
        let mut cmd = self.command();
        cmd.args(["push", tag]);
        let output = self.docker.run(cmd, None).map_err(|output| {
            let host = tag.split('/').next().unwrap_or_default();
            let hint = untrusted_hint(&output, host).map(|h| format!("; {h}")).unwrap_or_default();
            Error::client(ClientCode::Network, format!("docker push failed{}{hint}", last_line(&output)))
        })?;
        pushed_digest(&output).ok_or_else(|| {
            Error::invalid_response(format!("docker pushed {tag} but did not report its digest; nothing was deployed"))
        })
    }
}

impl Drop for RegistrySession<'_> {
    /// The login must not outlive the push.
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.config);
    }
}

/// `docker`, without the API token in its environment.
fn command() -> Command {
    let mut cmd = Command::new("docker");
    cmd.env_remove(brand::env_var("TOKEN"));
    cmd
}

fn relay(stream: impl Read, secrets: &[String], collected: &Mutex<String>) {
    let mut reader = BufReader::new(stream);
    let mut bytes = Vec::new();
    loop {
        bytes.clear();
        match reader.read_until(b'\n', &mut bytes) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let line = redact(String::from_utf8_lossy(&bytes).trim_end_matches(['\n', '\r']), secrets);
        // Docker's own text, not the API's; still made terminal-safe.
        let _ = writeln!(std::io::stderr().lock(), "{}", crate::sanitize::display(&line));
        if let Ok(mut all) = collected.lock() {
            all.push_str(&line);
            all.push('\n');
        }
    }
}

/// Docker refused the registry's certificate (a self-hosted server with a certificate of its own CA):
/// where Docker looks for that CA.
fn untrusted_hint(output: &str, registry_host: &str) -> Option<String> {
    let refused = ["x509:", "certificate signed by unknown authority", "failed to verify certificate"];
    refused.iter().any(|r| output.contains(r)).then(|| {
        format!(
            "Docker does not trust the server's certificate: copy the server's CA file to \
             /etc/docker/certs.d/{registry_host}/ca.crt on the machine that runs the Docker daemon (Docker Desktop: \
             add it to the system's trusted certificates) and try again"
        )
    })
}

fn last_line(output: &str) -> String {
    match output.lines().rev().find(|l| !l.trim().is_empty()) {
        Some(line) => format!(": {}", crate::sanitize::display(line.trim())),
        None => String::new(),
    }
}

/// Writes a file only its owner can read.
fn write_private(path: &Path, content: &[u8]) -> Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
        .open(path)
        .and_then(|mut file| file.write_all(content))
        .map_err(|e| Error::io("cannot write the build environment file", &e))
}

/// The images of a deployment after the builds: service name -> `repository@sha256:…`.
pub type Images = BTreeMap<String, String>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_certificate_names_where_docker_looks() {
        let refused = "Error response from daemon: Get \"https://console.example.com/v2/\": tls: failed to verify certificate: x509: certificate signed by unknown authority";
        let hint = untrusted_hint(refused, "console.example.com").unwrap();
        assert!(hint.contains("/etc/docker/certs.d/console.example.com/ca.crt"), "{hint}");
        assert!(untrusted_hint("unauthorized: authentication required", "console.example.com").is_none());
    }

    fn service(name: &str, root: &str) -> Service {
        Service { name: name.into(), root: root.into(), ..Service::default_web() }
    }

    fn project() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let write = |path: &str, text: &str| {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write("web/Dockerfile", "FROM scratch");
        write("web/Dockerfile.edge", "FROM scratch");
        write("api/package.json", r#"{"dependencies": {"hono": "5"}, "scripts": {"start": "node src/index.js"}}"#);
        write("api/package-lock.json", "{}");
        write("site/package.json", r#"{"devDependencies": {"vite": "8"}}"#);
        write("site/package-lock.json", "{}");
        write("next/package.json", r#"{"dependencies": {"next": "16"}}"#);
        write("pnpm/package.json", r#"{"dependencies": {"next": "16"}}"#);
        write("go/go.mod", "module x");
        write("shop/public/index.php", "<?php");
        write("shop/package.json", r#"{"devDependencies": {"vite": "8"}}"#);
        write("shop/package-lock.json", "{}");
        write("empty/README.md", "");
        dir
    }

    #[test]
    fn plans_follow_detection_and_configuration() {
        let dir = project();
        let root = dir.path();
        let builds = plan(
            root,
            &[
                service("web", "web"),
                Service { dockerfile: Some("Dockerfile.edge".into()), ..service("edge", "web") },
                service("api", "api"),
                Service { start: Some("node src/worker.js".into()), ..service("jobs", "api") },
                Service {
                    output: Some("build".into()),
                    build_env: vec!["VITE_API_URL".into()],
                    ..service("site", "site")
                },
            ],
        )
        .unwrap();
        assert_eq!(builds.len(), 5);
        assert_eq!(builds[0].recipe, Recipe::File(root.join("web/Dockerfile")));
        assert_eq!(builds[1].recipe, Recipe::File(root.join("web/Dockerfile.edge")));
        assert_eq!((builds[2].builder, &builds[2].recipe), (Builder::Node, &Recipe::Template(Builder::Node)));
        assert_eq!(builds[2].args, [("START".to_owned(), "node src/index.js".to_owned())]);
        assert_eq!(builds[3].args, [("START".to_owned(), "node src/worker.js".to_owned())]);
        assert_eq!(builds[4].args, [("OUTPUT".to_owned(), "build".to_owned())]);
        assert_eq!(builds[4].build_env, ["VITE_API_URL"]);
    }

    #[test]
    fn services_with_the_same_build_share_one_image() {
        let dir = project();
        let builds = plan(dir.path(), &[service("api", "api"), service("jobs", "api"), service("web", "web")]).unwrap();
        assert_eq!(builds.len(), 2);
        assert_eq!(builds[0].services, ["api", "jobs"]);
        assert_eq!(builds[1].services, ["web"]);
    }

    #[test]
    fn what_cannot_be_built_locally_is_refused_first() {
        let dir = project();
        for (svc, want) in [
            (service("web", "missing"), "is not a directory"),
            (service("web", "empty"), "nothing to build was detected"),
            (service("web", "go"), "no builder template for `go`"),
            (service("web", "shop"), "no builder template for `php`"),
            (service("web", "pnpm"), "needs package-lock.json"),
            (Service { dockerfile: Some("Dockerfile.prod".into()), ..service("web", "web") }, "does not exist"),
            (Service { builder: Some("node".into()), ..service("web", "site") }, "start command is required"),
            (Service { builder: Some("python".into()), ..service("web", "api") }, "no builder template for `python`"),
        ] {
            let err = plan(dir.path(), &[svc]).unwrap_err();
            assert!(err.to_string().contains(want), "{want}: {err}");
            assert_eq!(err.exit(), crate::error::Exit::Invalid);
        }
        // An explicit builder overrides detection (a Dockerfile is present in web/).
        std::fs::write(dir.path().join("web/package.json"), r#"{"dependencies": {"next": "16"}}"#).unwrap();
        std::fs::write(dir.path().join("web/package-lock.json"), "{}").unwrap();
        let builds = plan(dir.path(), &[Service { builder: Some("nextjs".into()), ..service("web", "web") }]).unwrap();
        assert_eq!(builds[0].recipe, Recipe::Template(Builder::Nextjs));
    }

    #[test]
    fn build_command_line() {
        let build = Build {
            services: vec!["web".into()],
            context: PathBuf::from("/src/web"),
            recipe: Recipe::Template(Builder::Vite),
            builder: Builder::Vite,
            args: vec![("OUTPUT".into(), "build dir".into())],
            build_env: vec![],
        };
        let args =
            build_arguments(&build, Path::new("/tmp/t/Dockerfile"), "r.example/p/web:cli-1", "linux/arm64", None);
        let args: Vec<&str> = args.iter().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(
            args,
            [
                "build",
                "--platform",
                "linux/arm64",
                "--file",
                "/tmp/t/Dockerfile",
                "--tag",
                "r.example/p/web:cli-1",
                "--build-arg",
                "OUTPUT=build dir",
                "/src/web"
            ]
        );
        let with_env =
            build_arguments(&build, Path::new("Dockerfile"), "t", DEFAULT_PLATFORM, Some(Path::new("/tmp/t/env")));
        let with_env: Vec<&str> = with_env.iter().map(|a| a.to_str().unwrap()).collect();
        assert!(with_env.windows(2).any(|w| w == ["--secret", "id=oxarium_build_env,src=/tmp/t/env"]), "{with_env:?}");
        assert_eq!(with_env.last(), Some(&"/src/web"));
    }

    #[test]
    fn build_env_file_is_shell_safe() {
        let values: BTreeMap<&str, &str> =
            [("VITE_API_URL", "https://api.example.com"), ("QUOTED", "it's $HOME `id`\nline2")].into();
        let keys: Vec<String> = ["VITE_API_URL", "MISSING", "QUOTED"].iter().map(|s| (*s).to_owned()).collect();
        let (text, missing) = build_env_file(&keys, |k| values.get(k).map(|v| (*v).to_owned()));
        assert_eq!(text, "VITE_API_URL='https://api.example.com'\nQUOTED='it'\\''s $HOME `id`\nline2'\n");
        assert_eq!(missing, ["MISSING"]);
        assert_eq!(build_env_file(&[], |_| None), (String::new(), vec![]));
    }

    #[test]
    fn digest_of_a_push() {
        let hex = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08";
        let output = format!(
            "The push refers to repository [r.example/p/web]\n5f70bf18a086: Pushed\ncli-1: digest: sha256:{hex} size: 1572\n"
        );
        assert_eq!(pushed_digest(&output), Some(format!("sha256:{hex}")));
        assert_eq!(pushed_digest("cli-1: digest: sha256:abc size: 1\n"), None);
        assert_eq!(pushed_digest("denied: requested access to the resource is denied\n"), None);
    }

    #[test]
    fn secrets_never_pass_the_filter() {
        let secrets = vec!["oxt_TopSecretToken123".to_owned(), String::new()];
        assert_eq!(
            redact("Authorization: Basic oxt_TopSecretToken123 x oxt_TopSecretToken123", &secrets),
            "Authorization: Basic [redacted] x [redacted]"
        );
        assert_eq!(redact("Pushed", &secrets), "Pushed");
        let collected = Mutex::new(String::new());
        relay(&b"login oxt_TopSecretToken123\nnext\x1b[2J\n"[..], &secrets, &collected);
        let all = collected.lock().unwrap().clone();
        assert_eq!(all, "login [redacted]\nnext\x1b[2J\n");
        assert_eq!(last_line(&all), ": next\\u{1b}[2J");
    }

    #[cfg(unix)]
    #[test]
    fn private_files_are_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("env");
        write_private(&path, b"K='v'\n").unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert!(write_private(&path, b"again").is_err(), "an existing file is never reused");
    }
}
