//! `deploy`: create a deployment from images, from a local build, or from the
//! uploaded source, then follow it (`contract/compute.md`, "Deployments").

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Map, Value, json};

use super::{Ctx, Session};
use crate::api::models::{Deployment, DeploymentCreated, Environment, ServiceRuntime};
use crate::api::{Client, Json, PageRequest, collect_pages};
use crate::brand;
use crate::cli::{DeployArgs, WaitArgs};
use crate::context::ProjectRef;
use crate::deploy::progress::{self, Follow, Followed};
use crate::deploy::{archive, config, docker, image, migrations};
use crate::error::{ClientCode, Error, Exit, Result};
use crate::output::{format_bytes, short_time};
use crate::sanitize::display;

/// The project and environment a command acts on (`--project`, `--env`, the link).
pub fn target(ctx: &Ctx, session: &Session) -> Result<(ProjectRef, Environment)> {
    let resolver = session.resolver();
    let project = resolver.project(ctx.global.project.as_deref(), ctx.global.workspace.as_deref())?;
    let env = resolver.environment(&project, ctx.global.env.as_deref())?;
    Ok((project, env))
}

/// `shop/production`.
pub fn label(project: &ProjectRef, env: &Environment) -> String {
    format!("{}/{}", project.name.as_deref().unwrap_or(&project.id), env.name)
}

/// A deployment given as its id, or as its number (`12`, `#12`) in the environment.
pub fn resolve_deployment(client: &Client, environment_id: &str, selector: &str) -> Result<String> {
    if crate::api::url::is_uuid(selector) {
        return Ok(selector.to_owned());
    }
    let Ok(number) = selector.trim_start_matches('#').parse::<u64>() else {
        return Err(Error::usage(format!("{selector:?} is not a deployment id or number")));
    };
    let request = PageRequest { limit: Some(1000), ..PageRequest::default() };
    let page = collect_pages(&request, |limit, cursor| client.deployments_page(environment_id, None, limit, cursor))?;
    page.value
        .data
        .into_iter()
        .find(|d| d.number == number)
        .map(|d| d.id)
        .ok_or_else(|| Error::not_found(format!("deployment #{number} not found in this environment")))
}

/// The service `name` as the environment runs it.
pub fn find_service(client: &Client, environment_id: &str, name: &str) -> Result<ServiceRuntime> {
    let services = client.environment_services(environment_id)?.value.data;
    let names: Vec<String> = services.iter().map(|s| s.service_name.clone()).collect();
    services.into_iter().find(|s| s.service_name == name || s.service_id == name).ok_or_else(|| {
        Error::not_found(format!(
            "service {name:?} not found in this environment (services: {})",
            if names.is_empty() { "none".to_owned() } else { names.join(", ") }
        ))
    })
}

fn should_wait(ctx: &Ctx, wait: &WaitArgs) -> bool {
    if wait.no_wait {
        return false;
    }
    wait.wait || (ctx.out.stdout_is_tty() && !ctx.out.is_json())
}

/// After a deployment was created: follow it, or say how to.
pub fn finish(ctx: &Ctx, client: &Client, deployment: Json<Deployment>, wait: &WaitArgs) -> Result<Exit> {
    if !ctx.out.is_json() {
        let d = &deployment.value;
        ctx.out.line(&format!("deployment #{} created ({})", d.number, display(&d.id)));
    }
    if should_wait(ctx, wait) {
        return follow(ctx, client, deployment, wait.timeout, wait.interval);
    }
    if ctx.out.is_json() {
        ctx.out.json_value(&deployment.raw);
    } else {
        let d = &deployment.value;
        ctx.out.line(&format!("status     {}", display(&d.status)));
        ctx.out.note(&format!("Follow it with `{} deployments wait {}`.", brand::BIN_NAME, display(&d.id)));
    }
    Ok(Exit::Ok)
}

/// Follows a deployment and reports how it ended.
pub fn follow(
    ctx: &Ctx,
    client: &Client,
    first: Json<Deployment>,
    timeout: std::time::Duration,
    interval: std::time::Duration,
) -> Result<Exit> {
    let id = first.value.id.clone();
    let human = !ctx.out.is_json();
    let outcome = progress::follow(
        first,
        || client.deployment(&id),
        |line| {
            if human {
                ctx.out.line(line);
            }
        },
        Follow { interval, timeout },
        std::thread::sleep,
    )?;
    match outcome {
        Followed::Done(deployment, exit) => {
            if human {
                report(ctx, client, &deployment.value, exit);
            } else {
                ctx.out.json_value(&deployment.raw);
            }
            Ok(exit)
        }
        Followed::TimedOut(deployment) => {
            if human {
                ctx.out.warn(&format!(
                    "deployment #{} is still {} after {}; it goes on. `{} deployments wait {}` follows it again",
                    deployment.value.number,
                    display(&deployment.value.status),
                    crate::timeutil::format_duration(timeout),
                    brand::BIN_NAME,
                    display(&deployment.value.id)
                ));
            } else {
                ctx.out.json_value(&deployment.raw);
            }
            Ok(Exit::Error)
        }
    }
}

/// The end of a followed deployment, for people.
fn report(ctx: &Ctx, client: &Client, d: &Deployment, exit: Exit) {
    match exit {
        Exit::Ok => {
            ctx.out.success(&format!("Deployment #{} is ready", d.number));
            // The URLs are a convenience; the deployment succeeded either way.
            if let Ok(services) = client.environment_services(&d.environment_id) {
                for s in services.value.data.iter().filter(|s| s.url.is_some()) {
                    ctx.out.line(&format!(
                        "url        {}  {}",
                        display(&s.service_name),
                        display(s.url.as_deref().unwrap_or_default())
                    ));
                }
            }
        }
        Exit::HeldForApproval => {
            ctx.out.line(&format!("held       deployment #{} is built and planned; it waits for approval", d.number));
            ctx.out.line(&format!("approval id  {}", display(d.approval_id.as_deref().unwrap_or("(not reported)"))));
            for line in progress::plan_lines(d) {
                ctx.out.line(&line);
            }
            ctx.out.note(&format!(
                "Nothing was released. A workspace owner or admin approves it in the dashboard; then the release \
                 goes on by itself. `{} deployments wait {}` follows it.",
                brand::BIN_NAME,
                display(&d.id)
            ));
        }
        _ => {
            for line in progress::failure_lines(d) {
                ctx.out.warn(&line);
            }
            if let Some(hint) = d.status_message.as_deref().and_then(progress::failure_hint) {
                ctx.out.note(&format!("hint: {hint}"));
            }
        }
    }
}

/// `key value` lines of one deployment.
pub fn deployment_fields(d: &Deployment) -> Vec<(&'static str, String)> {
    let mut fields = vec![("Deployment", format!("#{}", d.number)), ("Id", d.id.clone())];
    let status = match &d.status_message {
        Some(message) => format!("{} ({message})", d.status),
        None => d.status.clone(),
    };
    fields.push(("Status", status));
    if let Some(detail) = &d.status_detail {
        fields.push(("Detail", detail.lines().next().unwrap_or_default().to_owned()));
    }
    let source = match (&d.source.reuse, d.source.kind.as_str()) {
        (Some(reuse), _) => format!("{} ({reuse})", d.source.kind),
        (None, kind) => kind.to_owned(),
    };
    fields.push(("Source", source));
    fields.push(("Trigger", d.trigger.clone()));
    if let Some(git) = &d.git {
        let sha = git.sha.as_deref().map(|s| s.chars().take(12).collect::<String>());
        let parts: Vec<String> = [git.branch.clone(), sha, git.message.clone()].into_iter().flatten().collect();
        if !parts.is_empty() {
            fields.push(("Git", parts.join("  ")));
        }
    }
    if let Some(approval) = &d.approval_id {
        fields.push(("Approval", approval.clone()));
    }
    if let Some(by) = &d.created_by {
        fields.push(("Created by", by.label()));
    }
    fields.push(("Created", short_time(&d.created_at)));
    if let Some(at) = &d.finished_at {
        fields.push(("Finished", short_time(at)));
    }
    fields
}

// ------------------------------------------------------------------ deploy

pub fn run(ctx: &Ctx, args: DeployArgs) -> Result<Exit> {
    // Local checks first: nothing is sent for a bad argument.
    let images = image::parse_arguments(&args.image)?;
    if args.preview.is_some() && ctx.global.env.is_some() {
        return Err(Error::usage("--preview picks the branch's preview environment; do not pass --env with it"));
    }
    if let Some(sha) = &args.git_sha
        && !is_git_sha(sha)
    {
        return Err(Error::usage("--git-sha takes the full commit id (40 hex characters)"));
    }
    let session = ctx.session()?;
    let client = &session.client;
    let dir = project_dir(&session, args.dir.as_deref())?;
    let loaded = config::load(&dir)?;
    for key in &loaded.config.warnings {
        ctx.out.warn(&format!("{}: unknown key `{}`; the instance may refuse it", brand::CONFIG_FILE, display(key)));
    }

    let resolver = session.resolver();
    let project = resolver.project(ctx.global.project.as_deref(), ctx.global.workspace.as_deref())?;
    // A preview deployment is sent to the production environment with the branch.
    let env = match &args.preview {
        Some(_) => {
            let environments = client.environments(&project.id)?.value.data;
            environments
                .into_iter()
                .find(|e| e.kind == "production")
                .ok_or_else(|| Error::not_found("the project has no production environment"))?
        }
        None => resolver.environment(&project, ctx.global.env.as_deref())?,
    };
    let mut request = Map::new();
    if let Some(git) = git_info(&dir, &args) {
        request.insert("git".to_owned(), git);
    }
    if let Some(branch) = &args.preview {
        request.insert("preview".to_owned(), json!({ "branch": branch }));
    }
    if !ctx.out.is_json() {
        let to = match &args.preview {
            Some(branch) => format!("the preview of {} in {}", display(branch), display(&label(&project, &env))),
            None => display(&label(&project, &env)),
        };
        ctx.out.note(&format!("Deploying {} to {to}", dir.display()));
    }

    let created = if !images.is_empty() {
        check_services(&loaded, &images)?;
        request.insert("source".to_owned(), images_source(&dir, &loaded, &images)?);
        client.create_deployment(&env.id, &Value::Object(request), ctx.reason())?
    } else if args.build.is_some() {
        let images = build_local(ctx, client, &project, &dir, &loaded, &args)?;
        request.insert("source".to_owned(), images_source(&dir, &loaded, &images)?);
        client.create_deployment(&env.id, &Value::Object(request), ctx.reason())?
    } else {
        upload(ctx, client, &env.id, &dir, request)?
    };
    finish(ctx, client, without_upload(created), &args.wait)
}

/// The deployment of a creation answer; the presigned upload URL is dropped.
pub fn without_upload(created: Json<DeploymentCreated>) -> Json<Deployment> {
    let mut raw = created.raw;
    if let Some(object) = raw.as_object_mut() {
        object.remove("upload");
    }
    Json { value: created.value.deployment, raw }
}

/// `--dir`, else the directory that holds `.oxa/`, else the working directory.
fn project_dir(session: &Session, dir: Option<&Path>) -> Result<PathBuf> {
    let chosen = match (dir, &session.linked) {
        (Some(dir), _) => dir.to_owned(),
        (None, Some(linked)) => match linked.path.parent().and_then(Path::parent) {
            Some(parent) => parent.to_owned(),
            None => PathBuf::from("."),
        },
        (None, None) => std::env::current_dir().map_err(|e| Error::io("cannot read the working directory", &e))?,
    };
    if !chosen.is_dir() {
        return Err(Error::usage(format!("{} is not a directory", chosen.display())));
    }
    Ok(chosen)
}

fn is_git_sha(sha: &str) -> bool {
    sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// What Git says about the directory, with the flags on top. Informational.
fn git_info(dir: &Path, args: &DeployArgs) -> Option<Value> {
    let git = |arguments: &[&str]| -> Option<String> {
        let output = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(arguments)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        let text = String::from_utf8(output.stdout).ok()?;
        let text = text.trim();
        (output.status.success() && !text.is_empty()).then(|| text.to_owned())
    };
    let sha = args.git_sha.clone().or_else(|| git(&["rev-parse", "HEAD"])).filter(|s| is_git_sha(s));
    let branch = args
        .git_branch
        .clone()
        .or_else(|| args.preview.clone())
        .or_else(|| git(&["rev-parse", "--abbrev-ref", "HEAD"]).filter(|b| b != "HEAD"));
    // Only describe the commit that is deployed, not another one given by flag.
    let local = args.git_sha.is_none() && sha.is_some();
    let message = local.then(|| git(&["log", "-1", "--format=%s"])).flatten();
    let author = local.then(|| git(&["log", "-1", "--format=%an"])).flatten();
    if sha.is_none() && branch.is_none() && args.pull_request.is_none() {
        return None;
    }
    let cut = |text: Option<String>, max: usize| text.map(|t| t.chars().take(max).collect::<String>());
    Some(json!({
        "sha": sha,
        "branch": cut(branch, 255),
        "message": cut(message, 500),
        "author": cut(author, 100),
        "pull_request": args.pull_request,
    }))
}

/// Images must name services of `oxarium.toml` when the file lists any.
fn check_services(loaded: &config::Loaded, images: &docker::Images) -> Result<()> {
    if loaded.text.is_none() {
        return Ok(());
    }
    let services: Vec<String> = loaded.config.services().into_iter().map(|s| s.name).collect();
    match images.keys().find(|name| !services.contains(name)) {
        Some(unknown) => Err(Error::usage(format!(
            "--image: {} has no service {unknown:?} (services: {})",
            brand::CONFIG_FILE,
            services.join(", ")
        ))),
        None => Ok(()),
    }
}

/// `source` of an `images` deployment: the images, `oxarium.toml` as it is,
/// and the migration files and seed it names.
fn images_source(dir: &Path, loaded: &config::Loaded, images: &docker::Images) -> Result<Value> {
    let mut source = Map::new();
    source.insert("type".to_owned(), json!("images"));
    source.insert("images".to_owned(), json!(images));
    if let Some(text) = &loaded.text {
        source.insert("config".to_owned(), json!(text));
    }
    if let Some(path) = &loaded.config.database.migrations {
        let files = migrations::collect(&dir.join(path))?;
        source.insert("migrations".to_owned(), migrations::to_json(&files));
    }
    if let Some(path) = &loaded.config.database.seed {
        source.insert("seed".to_owned(), json!(migrations::read_seed(&dir.join(path))?));
    }
    Ok(Value::Object(source))
}

/// Builds every service with docker, pushes to the instance's registry and
/// returns the pinned images.
fn build_local(
    ctx: &Ctx,
    client: &Client,
    project: &ProjectRef,
    dir: &Path,
    loaded: &config::Loaded,
    args: &DeployArgs,
) -> Result<docker::Images> {
    let builds = docker::plan(dir, &loaded.config.services())?;
    let registry = match args.registry.clone().or_else(|| brand::env_value("REGISTRY")) {
        Some(host) => host,
        None => client.meta()?.value.registry_host.ok_or_else(|| {
            Error::config(format!(
                "the instance did not say where its registry is; pass --registry <host> or set {}",
                brand::env_var("REGISTRY")
            ))
        })?,
    };
    if !image::is_registry_host(&registry) {
        return Err(Error::usage(format!("{registry:?} is not a registry host (host or host:port)")));
    }
    let project_ref =
        client.project(&project.id)?.value.project_ref.ok_or_else(|| {
            Error::invalid_response("the project has no `ref`, which names its registry repositories")
        })?;
    let token = client.token().expose().to_owned();
    let tag_suffix = format!("cli-{}", crate::timeutil::now_unix());
    let tagged: Vec<(String, String)> = builds
        .iter()
        .map(|b| {
            let repository = image::repository(&registry, &project_ref, &b.services[0]);
            let tag = format!("{repository}:{tag_suffix}");
            (repository, tag)
        })
        .collect();
    // Fail before a long build when the token may not push.
    if let Some((repository, _)) = tagged.first() {
        let path = repository.split_once('/').map_or(repository.as_str(), |(_, path)| path);
        client.check_registry_access(&registry, path).map_err(|e| {
            e.with_hint_for(
                "forbidden",
                "Pushing images needs a token with the deployments:write scope on this project.",
            )
        })?;
    }
    let docker = docker::Docker::connect(vec![token.clone()])?;
    let scratch = docker::Scratch::new()?;
    let outcome = (|| {
        for (build, (_, tag)) in builds.iter().zip(&tagged) {
            ctx.out.note(&format!(
                "Building {} ({}) from {}",
                build.services.join(", "),
                build.builder.as_str(),
                build.context.display()
            ));
            for key in docker.build(build, tag, &args.platform, scratch.path())? {
                ctx.out.warn(&format!("build_env {key} is not set in this environment; the build runs without it"));
            }
        }
        let session = docker.login(&registry, &token, &scratch)?;
        let mut images = docker::Images::new();
        for (build, (repository, tag)) in builds.iter().zip(&tagged) {
            ctx.out.note(&format!("Pushing {}", display(tag)));
            let digest = session.push(tag)?;
            let reference = format!("{repository}@{digest}");
            image::parse_reference(&reference).map_err(Error::invalid_response)?;
            for service in &build.services {
                images.insert(service.clone(), reference.clone());
            }
        }
        Ok(images)
    })();
    // The login is gone before anything else happens, also after a failure.
    let closed = scratch.close();
    let images = outcome?;
    closed?;
    Ok(images)
}

/// Packs the directory, creates the deployment, uploads the archive and starts it.
fn upload(
    ctx: &Ctx,
    client: &Client,
    environment_id: &str,
    dir: &Path,
    mut request: Map<String, Value>,
) -> Result<Json<DeploymentCreated>> {
    if !client.meta()?.value.has("builds") {
        return Err(Error::client(
            ClientCode::Invalid,
            format!(
                "this instance does not build from source (builds_unavailable). Build here and deploy the images: \
                 `{bin} deploy --build local` (needs Docker), or `{bin} deploy --image service=image@sha256:…`",
                bin = brand::BIN_NAME
            ),
        ));
    }
    let packed = archive::pack(dir, archive::MAX_SOURCE_BYTES)?;
    for skipped in &packed.skipped {
        ctx.out.warn(&format!("not uploaded: {}", display(skipped)));
    }
    if packed.entries == 0 {
        return Err(Error::invalid(format!("{} has no files to upload", dir.display())));
    }
    ctx.out.note(&format!(
        "Packed {} files ({} -> {})",
        packed.entries,
        format_bytes(packed.raw_bytes),
        format_bytes(packed.size_bytes)
    ));
    request.insert(
        "source".to_owned(),
        json!({ "type": "upload", "sha256": packed.sha256, "size_bytes": packed.size_bytes }),
    );
    let created = client.create_deployment(environment_id, &Value::Object(request), ctx.reason())?;
    let id = created.value.deployment.id.clone();
    let sent = (|| {
        let upload = created
            .value
            .upload
            .as_ref()
            .ok_or_else(|| Error::invalid_response("the deployment has no upload URL for its source"))?;
        if let Some(max) = upload.max_bytes
            && packed.size_bytes > max
        {
            return Err(Error::invalid(format!(
                "the source archive is {} and the instance accepts {}; exclude files with {} or .gitignore, or use \
                 `{} deploy --build local`",
                format_bytes(packed.size_bytes),
                format_bytes(max),
                brand::IGNORE_FILE,
                brand::BIN_NAME
            )));
        }
        client.put_presigned(&upload.url, &upload.headers, packed.file)?;
        client.start_deployment(&id)
    })();
    match sent {
        Ok(started) => {
            let mut raw = started.raw;
            if let (Some(object), Some(number)) = (raw.as_object_mut(), created.raw.get("number")) {
                object.entry("number").or_insert_with(|| number.clone());
            }
            Ok(Json { value: DeploymentCreated { deployment: started.value, upload: None }, raw })
        }
        Err(err) => {
            // Do not leave a deployment waiting for an archive that will not come.
            let _ = client.cancel_deployment(&id, Some("the source upload failed"));
            Err(err)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIGEST: &str = "sha256:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08";

    #[test]
    fn images_source_carries_config_migrations_and_seed() {
        let dir = tempfile::tempdir().unwrap();
        let toml =
            "[services.web]\nkind = \"web\"\n\n[database]\nmigrations = \"db/migrations\"\nseed = \"db/seed.sql\"\n";
        std::fs::write(dir.path().join("oxarium.toml"), toml).unwrap();
        std::fs::create_dir_all(dir.path().join("db/migrations")).unwrap();
        std::fs::write(dir.path().join("db/migrations/0002_b.sql"), "select 2;").unwrap();
        std::fs::write(dir.path().join("db/migrations/0001_a.sql"), "select 1;").unwrap();
        std::fs::write(dir.path().join("db/seed.sql"), "insert into t values (1);").unwrap();
        let loaded = config::load(dir.path()).unwrap();
        let images: docker::Images = [("web".to_owned(), format!("r.example/p/web@{DIGEST}"))].into();
        check_services(&loaded, &images).unwrap();
        let source = images_source(dir.path(), &loaded, &images).unwrap();
        assert_eq!(
            source,
            json!({"type": "images", "images": {"web": format!("r.example/p/web@{DIGEST}")}, "config": toml,
                   "migrations": [{"name": "0001_a.sql", "sql": "select 1;"}, {"name": "0002_b.sql", "sql": "select 2;"}],
                   "seed": "insert into t values (1);"})
        );
        let other: docker::Images = [("api".to_owned(), format!("r.example/p/api@{DIGEST}"))].into();
        assert!(check_services(&loaded, &other).unwrap_err().to_string().contains("has no service \"api\""));

        let bare = tempfile::tempdir().unwrap();
        let loaded = config::load(bare.path()).unwrap();
        check_services(&loaded, &other).unwrap();
        assert_eq!(
            images_source(bare.path(), &loaded, &other).unwrap(),
            json!({"type": "images", "images": {"api": format!("r.example/p/api@{DIGEST}")}})
        );
    }

    #[test]
    fn the_upload_url_never_reaches_the_output() {
        let raw = json!({"id": "0193b5e0-7c1a-7d2e-9f00-000000000020", "number": 3, "status": "awaiting_upload",
                         "upload": {"url": "https://bucket.example/src?X-Amz-Signature=secret", "headers": {},
                                    "max_bytes": 1, "expires_at": "2026-12-12T10:00:00Z"}});
        let created = Json { value: serde_json::from_value(raw.clone()).unwrap(), raw };
        let deployment = without_upload(created);
        assert_eq!(deployment.value.number, 3);
        assert!(!deployment.raw.to_string().contains("X-Amz-Signature"));
    }

    #[test]
    fn git_shas() {
        assert!(is_git_sha(&"a1".repeat(20)));
        assert!(!is_git_sha("a1b2c3"));
        assert!(!is_git_sha(&"A1".repeat(20)));
    }
}
