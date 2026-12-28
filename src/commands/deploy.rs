//! `deploy`: create a deployment from images, from a local build, from the
//! uploaded source, from the linked repository, or from a compose file, then follow it
//! (`contract/compute.md`, "Deployments"; `contract/apps.md`).

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::{Map, Value, json};

use super::{Ctx, Session, apps};
use crate::api::models::{Deployment, Environment, ServiceRuntime};
use crate::api::{Client, Json, PageRequest, collect_pages};
use crate::apps::source::{Asked, place_in_repository};
use crate::apps::{explained, findings, needs_its_code};
use crate::brand;
use crate::cli::{DeployArgs, WaitArgs};
use crate::context::{ProjectRef, approvals_page};
use crate::deploy::choice::Picked;
use crate::deploy::create::{self, Notice};
use crate::deploy::needs::{self, Reader};
use crate::deploy::progress::{self, Follow, Followed};
use crate::deploy::{choice, config, docker, image, is_service_name};
use crate::error::{ClientCode, Error, Exit, Result};
use crate::output::short_time;
use crate::prompt;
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

pub fn should_wait(ctx: &Ctx, wait: &WaitArgs) -> bool {
    if wait.no_wait {
        return false;
    }
    wait.wait || (ctx.out.stdout_is_tty() && !ctx.out.is_json())
}

/// How a command ended, and the deployment as it was then.
type Ended = (Exit, Json<Deployment>);

/// After a deployment was created: follow it, or say how to.
pub fn finish(ctx: &Ctx, client: &Client, deployment: Json<Deployment>, wait: &WaitArgs) -> Result<Exit> {
    Ok(finished(ctx, client, deployment, wait, false)?.0)
}

/// `asks`: somebody at the terminal is asked next for what it could not know, so no hint says how to name that.
fn finished(ctx: &Ctx, client: &Client, deployment: Json<Deployment>, wait: &WaitArgs, asks: bool) -> Result<Ended> {
    if !ctx.out.is_json() {
        let d = &deployment.value;
        ctx.out.line(&format!("deployment #{} created ({})", d.number, display(&d.id)));
    }
    if should_wait(ctx, wait) {
        return followed(ctx, client, deployment, (wait.timeout, wait.interval), asks);
    }
    // Already held (a promotion that reuses its images): say so, also without waiting.
    if progress::final_exit(&deployment.value) == Some(Exit::HeldForApproval) {
        return Ok(conclude(ctx, client, deployment, Exit::HeldForApproval, asks));
    }
    if ctx.out.is_json() {
        ctx.out.json_value(&deployment.raw);
    } else {
        let d = &deployment.value;
        ctx.out.line(&format!("status     {}", display(&d.status)));
        ctx.out.note(&format!(
            "It is not live yet. Follow it with `{} deployments wait {}`.",
            brand::BIN_NAME,
            display(&d.id)
        ));
    }
    Ok((Exit::Ok, deployment))
}

/// Follows a deployment and reports how it ended.
pub fn follow(
    ctx: &Ctx,
    client: &Client,
    first: Json<Deployment>,
    timeout: Duration,
    interval: Duration,
) -> Result<Exit> {
    Ok(followed(ctx, client, first, (timeout, interval), false)?.0)
}

fn followed(
    ctx: &Ctx,
    client: &Client,
    first: Json<Deployment>,
    (timeout, interval): (Duration, Duration),
    asks: bool,
) -> Result<Ended> {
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
        Followed::Done(deployment, exit) => Ok(conclude(ctx, client, deployment, exit, asks)),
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
            Ok((Exit::Error, deployment))
        }
    }
}

/// How a deployment ended, or that it is held. With `--json` a held one gets the key `approval_url`.
fn conclude(ctx: &Ctx, client: &Client, mut deployment: Json<Deployment>, exit: Exit, asks: bool) -> Ended {
    let held = exit == Exit::HeldForApproval;
    let approval_url = held.then(|| approvals_page(client, &deployment.value.project_id)).flatten();
    if !ctx.out.is_json() {
        report(ctx, client, &deployment.value, exit, approval_url.as_deref(), asks);
        return (exit, deployment);
    }
    if let (Some(url), Some(raw)) = (approval_url, deployment.raw.as_object_mut()) {
        raw.insert("approval_url".to_owned(), json!(url));
    }
    ctx.out.json_value(&deployment.raw);
    (exit, deployment)
}

/// The end of a followed deployment, for people.
fn report(ctx: &Ctx, client: &Client, d: &Deployment, exit: Exit, approval_url: Option<&str>, asks: bool) {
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
            say_missing(ctx, client, d);
        }
        Exit::HeldForApproval => {
            ctx.out.line(&format!("held       deployment #{} is built and planned; it waits for approval", d.number));
            ctx.out.line(&format!("approval id  {}", display(d.approval_id.as_deref().unwrap_or("(not reported)"))));
            if let Some(url) = approval_url {
                ctx.out.line(&format!("approve at   {}", display(url)));
            }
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
            say_choice(ctx, d);
            if asks && (choice::is_open(d) || needs::asks_for_values(d)) {
                return;
            }
            if let Some(hint) = progress::failure_hint(d) {
                ctx.out.note(&format!("hint: {hint}"));
            }
            say_missing(ctx, client, d);
        }
    }
}

/// What somebody chooses from, a line for each.
pub fn say_choice(ctx: &Ctx, d: &Deployment) {
    let file = choice::compose(d).map(choice::file_text);
    for found in file.into_iter().chain(choice::apps(d).iter().map(choice::text)) {
        ctx.out.line(&format!("found      {found}"));
    }
}

/// What the project's code still needs, a line for each.
pub fn say_missing(ctx: &Ctx, client: &Client, d: &Deployment) {
    for text in needs::missing(d, Reader::Person, || client.variables(&d.environment_id)) {
        ctx.out.line(&format!("missing    {text}"));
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
    fields.extend(d.addon.iter().map(|addon| ("Of the add-on", addon.name.clone())));
    fields.extend(progress::addons_text(d).map(|text| ("Add-ons", text)));
    fields.extend(needs::made(d).map(|text| ("Made", text)));
    fields.extend(needs::only_read(d).map(|text| ("Files", text)));
    let source = match d.source.reuse.as_ref().or(d.source.compose_file.as_ref()) {
        Some(what) => format!("{} ({what})", d.source.kind),
        None => d.source.kind.clone(),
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

pub fn run(ctx: &Ctx, mut args: DeployArgs) -> Result<Exit> {
    // Local checks first: nothing is sent for a bad argument.
    let images = image::parse_arguments(&args.image)?;
    if args.preview.is_some() && ctx.global.env.is_some() {
        return Err(Error::usage("--preview picks the branch's preview environment; do not pass --env with it"));
    }
    if let Some(sha) = &args.git_sha
        && !create::is_git_sha(sha)
    {
        return Err(Error::usage("--git-sha takes the full commit id (40 hex characters)"));
    }
    if let Some(name) = args.app.iter().find(|name| !is_service_name(name)) {
        return Err(Error::usage(format!(
            "--app {name:?}: it takes the name of an app that a deployment of this repository has listed, such as web"
        )));
    }
    // The compose file of the repository that runs, with what was said about it.
    let mut whole = None;
    match args.file.take() {
        Some(file) if args.from_git => {
            let place = place_in_repository(&file).ok_or_else(|| {
                Error::usage(
                    "with --from-git, --compose takes the path of a file in the linked repository, counted from its top, \
                     such as docker-compose.yml",
                )
            })?;
            let asked = Asked::repository(&place, args.compose.settings.as_deref())?;
            whole = Some(apps::answered(asked, &args.compose, &args.own_database)?);
        }
        Some(file) => match deploy_compose(ctx, &args, &file)? {
            Sent::Text(exit) => return Ok(exit),
            Sent::NeedsItsCode(dir, asked) => (args.dir, whole) = (Some(dir), Some(*asked)),
        },
        None if !args.compose.answers.set.is_empty() || args.compose.answers.env_file.is_some() => {
            return Err(Error::usage(format!(
                "--set and --env-file answer what a compose file asks for (--compose); `{} vars` sets the variables of \
                 other projects",
                brand::BIN_NAME
            )));
        }
        None => {}
    }
    let mut rounds = if !ctx.out.is_json() && prompt::interactive() { apps::ROUNDS } else { 0 };
    loop {
        let asks = rounds > 0;
        let (exit, deployment) = if args.from_git {
            deploy_repository(ctx, &args, whole.as_ref(), asks)
        } else {
            deploy_directory(ctx, &args, &images, whole.as_ref(), asks)
        }?;
        if !asks || !answer(ctx, &deployment.value, &mut args.app, &mut whole)? {
            return Ok(exit);
        }
        rounds -= 1;
    }
}

/// Asks for what a deployment could not know: what of its repository runs, or what the compose file in there has no value
/// for. `false`: there is nothing to ask, or nobody answers.
fn answer(ctx: &Ctx, d: &Deployment, apps: &mut Vec<String>, whole: &mut Option<Asked>) -> Result<bool> {
    if choice::is_open(d) {
        match choose(ctx, d)? {
            Some(Picked::Apps(names)) => {
                (*apps, *whole) = (names, None);
                return Ok(true);
            }
            Some(Picked::File(file)) => {
                apps.clear();
                *whole = Some(Asked::repository(&file, None)?);
            }
            None => return Ok(false),
        }
    }
    let file = d.source.compose_file.as_deref().filter(|_| needs::asks_for_values(d));
    if whole.is_none()
        && let Some(file) = file
    {
        *whole = Some(Asked::repository(file, None)?);
    }
    let Some(asked) = whole.as_mut().filter(|_| choice::is_open(d) || file.is_some()) else { return Ok(false) };
    let session = ctx.session()?;
    let client = &session.client;
    let workspace_id = client.project(&d.project_id)?.value.workspace_id;
    apps::look(ctx, asked, false, |source| client.check_found(&workspace_id, &d.id, source))?;
    Ok(true)
}

/// What of a repository runs, said at the terminal. `None`: nobody says it, or nothing should.
fn choose(ctx: &Ctx, d: &Deployment) -> Result<Option<Picked>> {
    while let Some(answer) = prompt::answer(&choice::question(d))? {
        match choice::picked(d, &answer) {
            Ok(picked) => return Ok(picked),
            Err(why) => ctx.out.warn(&why),
        }
    }
    Ok(None)
}

/// The project directory: images that are named or built here, or its files for the instance to build. `whole`: everything
/// in this compose file of it.
fn deploy_directory(
    ctx: &Ctx,
    args: &DeployArgs,
    images: &docker::Images,
    whole: Option<&Asked>,
    asks: bool,
) -> Result<Ended> {
    let session = ctx.session()?;
    let client = &session.client;
    let dir = project_dir(&session, args.dir.as_deref())?;
    let loaded = config::load(&dir)?;
    for key in &loaded.config.warnings {
        ctx.out.warn(&format!("{}: unknown key `{}`; the instance may refuse it", brand::CONFIG_FILE, display(key)));
    }

    create::check_services(&loaded, images)?;

    let (project, env) = destination(ctx, &session, args)?;
    let mut request = request(&dir, args);
    say_where(ctx, &dir.display().to_string(), &project, &env, args);
    if let Some(warning) = create::sdk_warning(client, &dir, &loaded) {
        ctx.out.warn(&warning);
    }

    let created = if !images.is_empty() {
        request.insert("source".to_owned(), create::images_source(&dir, &loaded, images)?);
        client.create_deployment(&env.id, &Value::Object(request), ctx.reason())?
    } else if args.build.is_some() {
        let images = build_local(ctx, client, &project, &dir, &loaded, args, None)?;
        request.insert("source".to_owned(), create::images_source(&dir, &loaded, &images)?);
        client.create_deployment(&env.id, &Value::Object(request), ctx.reason())?
    } else {
        let meta = client.meta()?.value;
        if let Some(asked) = whole {
            create::builds_compose_from_here(&meta)?;
            request.insert("source".to_owned(), Value::Object(asked.source.body()));
        }
        match meta.registry_host.clone().filter(|_| !meta.has("builds")) {
            // A server that builds nothing itself but has a registry (a self-hosted server): the
            // images are built here and pushed there.
            Some(registry) => {
                let images = build_local(ctx, client, &project, &dir, &loaded, args, Some(registry))?;
                request.insert("source".to_owned(), create::images_source(&dir, &loaded, &images)?);
                client.create_deployment(&env.id, &Value::Object(request), ctx.reason())?
            }
            None => create::upload_to(client, &meta, &env.id, &dir, request, ctx.reason(), |notice| match notice {
                Notice::Info(text) => ctx.out.note(&text),
                Notice::Warning(text) => ctx.out.warn(&text),
            })?,
        }
    };
    finished(ctx, client, create::without_upload(created), &args.wait, asks)
}

/// Where a deployment is sent: that of a preview to the production environment, with the branch.
fn destination(ctx: &Ctx, session: &Session, args: &DeployArgs) -> Result<(ProjectRef, Environment)> {
    if args.preview.is_none() {
        return target(ctx, session);
    }
    let resolver = session.resolver();
    let project = resolver.project(ctx.global.project.as_deref(), ctx.global.workspace.as_deref())?;
    let production = resolver.production(&project)?;
    Ok((project, production))
}

/// The request without its source.
fn request(dir: &Path, args: &DeployArgs) -> Map<String, Value> {
    let mut request = asked_for(args);
    if let Some(git) = git_info(dir, args) {
        request.insert("git".to_owned(), git);
    }
    request
}

/// What the arguments ask for, wherever the code comes from.
fn asked_for(args: &DeployArgs) -> Map<String, Value> {
    let mut request = Map::new();
    if let Some(branch) = &args.preview {
        request.insert("preview".to_owned(), json!({ "branch": branch }));
    }
    if args.empty_disks {
        request.insert("empty_disks".to_owned(), json!(true));
    }
    if args.without_backup {
        request.insert("without_backup".to_owned(), json!(true));
    }
    if !args.app.is_empty() {
        request.insert("apps".to_owned(), json!(args.app));
    }
    request
}

fn say_where(ctx: &Ctx, what: &str, project: &ProjectRef, env: &Environment, args: &DeployArgs) {
    if ctx.out.is_json() {
        return;
    }
    let to = match &args.preview {
        Some(branch) => format!("the preview of {} in {}", display(branch), display(&label(project, env))),
        None => display(&label(project, env)),
    };
    ctx.out.note(&format!("Deploying {} to {to}", display(what)));
}

/// `--from-git`: the instance fetches the repository that the project is linked to, and builds it. What it took is said
/// by the deployment, so nothing of the working directory goes with it.
fn deploy_repository(ctx: &Ctx, args: &DeployArgs, whole: Option<&Asked>, asks: bool) -> Result<Ended> {
    let branch = args.git_branch.as_deref().or(args.preview.as_deref());
    let source = create::repository_source(branch, args.git_sha.as_deref(), whole.map(|asked| &asked.source));
    let session = ctx.session()?;
    let client = &session.client;
    if whole.is_some() {
        create::builds_compose(&client.meta()?.value)?;
    }
    let (project, env) = destination(ctx, &session, args)?;
    let mut request = asked_for(args);
    request.insert("source".to_owned(), source);
    say_where(ctx, "the linked repository", &project, &env, args);
    let created = client.create_deployment(&env.id, &Value::Object(request), ctx.reason())?;
    finished(ctx, client, create::without_upload(created), &args.wait, asks)
}

/// What became of a compose file on this machine.
enum Sent {
    /// Its text was all that the server needed.
    Text(Exit),
    /// It builds something, or mounts a file that lies beside it: the folder that has all of that, and the file in there.
    NeedsItsCode(PathBuf, Box<Asked>),
}

/// `--compose`: the services of a compose file, in a project that exists.
fn deploy_compose(ctx: &Ctx, args: &DeployArgs, file: &Path) -> Result<Sent> {
    let mut asked = apps::asked(None, Some(file), &args.compose, &args.own_database)?;
    let session = ctx.session()?;
    let client = &session.client;
    let (project, env) = destination(ctx, &session, args)?;
    let with_its_code = |asked: &Asked| -> Result<Option<Sent>> {
        let whole = asked.with_its_code(args.compose.settings.as_deref())?;
        Ok(whole.map(|(dir, whole)| Sent::NeedsItsCode(dir, Box::new(whole))))
    };
    // A project that runs one of its repository takes the next one in the same way, and no text alone.
    let runs_one = || client.project_app(&project.id).is_ok_and(|app| app.value.file.is_some());
    if args.without_backup
        && runs_one()
        && let Some(sent) = with_its_code(&asked)?
    {
        return Ok(sent);
    }
    let request = request(asked.dir.as_deref().unwrap_or(Path::new(".")), args);
    say_where(ctx, &asked.file, &project, &env, args);
    apps::found_note(ctx, &asked);
    let created = asked.send(|source| {
        let mut request = request.clone();
        let mut source = source.body();
        source.insert("type".to_owned(), json!("compose"));
        request.insert("source".to_owned(), Value::Object(source));
        client.deploy_compose(&env.id, request, ctx.reason())
    });
    let created = match created {
        Ok(created) => created,
        Err(refusal) => {
            // An older server says itself what to do instead.
            let builds = || client.meta().is_ok_and(|meta| meta.value.has("compose_builds"));
            let needs = needs_its_code(&findings(&refusal)) && builds();
            return match with_its_code(&asked)? {
                Some(sent) if needs || (refusal.code() == "conflict" && runs_one()) => {
                    ctx.out.note(&format!("{} needs the code around it, so that goes along", display(&asked.file)));
                    Ok(sent)
                }
                _ => Err(explained(refusal, &asked.file)),
            };
        }
    };
    apps::unused_note(ctx, &asked);
    finish(ctx, client, create::without_upload(created), &args.wait).map(Sent::Text)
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
    let sha = args.git_sha.clone().or_else(|| git(&["rev-parse", "HEAD"])).filter(|s| create::is_git_sha(s));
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

/// Builds every service with docker, pushes to the instance's registry and
/// returns the pinned images. `auto`: chosen without `--build local`, for the
/// instance's registry it names.
fn build_local(
    ctx: &Ctx,
    client: &Client,
    project: &ProjectRef,
    dir: &Path,
    loaded: &config::Loaded,
    args: &DeployArgs,
    auto: Option<String>,
) -> Result<docker::Images> {
    let builds = docker::plan(dir, &loaded.config.services())?;
    let registry = match args.registry.clone().or_else(|| brand::env_value("REGISTRY")).or_else(|| auto.clone()) {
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
    // Fail before a long build when the token may not push, or the server has no room.
    if let Some((repository, _)) = tagged.first() {
        let path = repository.split_once('/').map_or(repository.as_str(), |(_, path)| path);
        client.check_registry_access(&registry, path).map_err(|e| {
            e.with_hint_for(
                "forbidden",
                format!(
                    "Deploying needs a token with the scope deployments:write for this project. Make one in the \
                     console (Settings, API tokens), then run `{bin} login` again; `{bin} whoami` lists what this \
                     one may do.",
                    bin = brand::BIN_NAME
                ),
            )
            .with_hint_for(
                "disk_full",
                "Free space on the server (`oxarium-install status` shows its disk); images that retention dropped \
                 are removed at night. Running apps keep going.",
            )
        })?;
    }
    if auto.is_some() {
        ctx.out
            .note(&format!("This server builds nothing itself: building here with Docker and pushing to {registry}"));
    }
    let docker = docker::Docker::connect(vec![token.clone()]).map_err(|e| {
        if auto.is_none() {
            return e;
        }
        Error::client(
            ClientCode::Config,
            format!(
                "this server builds nothing itself, so `{bin} deploy` builds here with Docker, and Docker is not \
                 available ({e}). Install Docker (https://docs.docker.com/engine/install/), or deploy from GitHub \
                 Actions with the action oxarium/cli/deploy-action, which builds on the runner",
                bin = brand::BIN_NAME
            ),
        )
    })?;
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
