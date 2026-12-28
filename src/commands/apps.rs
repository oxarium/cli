//! `apps`: search the app store, install an app or a compose file as a project of its own, and update it.

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::Value;

use super::{Ctx, app_backups, deploy};
use crate::api::app_backups::Of;
use crate::api::apps::{App, AppCheck, AppSource, AppSummary, ProjectApp, UpdateDisks};
use crate::api::{Client, Json};
use crate::apps::source::{Asked, pairs};
use crate::apps::{self, Update, addons, backups};
use crate::brand::BIN_NAME;
use crate::cli::{AppsArgs, AppsCmd, AppsInstallArgs, AppsUpdateArgs, ComposeArgs, WaitArgs};
use crate::context::project_page;
use crate::error::{Error, Exit, Result};
use crate::output::{format_bytes, short_time};
use crate::prompt;
use crate::sanitize::display;

/// How often somebody is asked for answers before the command ends with what is missing.
pub const ROUNDS: usize = 4;
const NAME_MAX: usize = 60;

pub fn run(ctx: &Ctx, args: AppsArgs) -> Result<Exit> {
    let Some(cmd) = args.cmd else { return list(ctx, &args.search, args.category.as_deref(), args.addons) };
    if args.category.is_some() || args.addons || !args.search.is_empty() {
        return Err(Error::usage("search words, --category and --addons do not go with a subcommand"));
    }
    match cmd {
        AppsCmd::Show { app: Some(slug) } => show(ctx, &slug),
        AppsCmd::Show { app: None } => installed(ctx),
        AppsCmd::Install(args) => install(ctx, &args),
        AppsCmd::Update(args) => update(ctx, &args),
        AppsCmd::Backups => app_backups::of_the_app(ctx, app_backups::list),
        AppsCmd::Backup => app_backups::of_the_app(ctx, app_backups::back_up),
        AppsCmd::Restore(args) => {
            app_backups::of_the_app(ctx, |ctx, client, of| app_backups::restore(ctx, client, of, &args))
        }
    }
}

fn list(ctx: &Ctx, words: &[String], category: Option<&str>, only_addons: bool) -> Result<Exit> {
    let all = ctx.session()?.client.apps()?;
    let empty = all.value.data.is_empty();
    let found = apps::search(all, words, category, only_addons);
    ctx.show(&found, |found| {
        if found.data.is_empty() {
            let what = if empty { "This server has no catalogue of apps yet." } else { "No app matches." };
            ctx.out
                .note(&format!("{what} A compose file of your own: `{BIN_NAME} apps install -f docker-compose.yml`"));
            return;
        }
        let row = |app: &AppSummary| {
            let memory = app.memory_mb.map(|mb| format!("{mb} MB")).unwrap_or_default();
            vec![app.slug.clone(), app.name.clone(), app.category.clone(), memory, app.description.clone()]
        };
        let rows: Vec<Vec<String>> = found.data.iter().map(row).collect();
        ctx.out.table(&["app", "name", "category", "memory", "what it is"], &rows);
        let into: Vec<&str> = found.data.iter().filter(|app| !app.gives.is_empty()).map(|app| &*app.slug).collect();
        if let Some(first) = into.first() {
            let (all, first) = (display(&into.join(", ")), display(first));
            ctx.out.note(&format!("Into a project that exists: {all}. `{BIN_NAME} addons add {first}`"));
        }
    });
    Ok(Exit::Ok)
}

fn show(ctx: &Ctx, slug: &str) -> Result<Exit> {
    let app = apps::find(&ctx.session()?.client, &slug.trim().to_ascii_lowercase())?;
    ctx.show(&app, |app| {
        ctx.out.fields(&app_fields(app));
        for line in apps::question_lines(&app.questions, &[], &BTreeSet::new()) {
            ctx.out.line(&line);
        }
        let slug = display(&app.summary.slug);
        if app.summary.alone != Some(false) {
            ctx.out.note(&format!("Install it: `{BIN_NAME} apps install {slug}`"));
        }
        if !app.summary.gives.is_empty() {
            ctx.out.note(&format!("Add it to a project that exists: `{BIN_NAME} addons add {slug}`"));
        }
    });
    Ok(Exit::Ok)
}

fn app_fields(app: &App) -> Vec<(&'static str, String)> {
    let about = &app.summary;
    let mut fields = vec![
        ("App", format!("{} ({})", about.name, about.slug)),
        ("What it is", about.description.clone()),
        ("Category", about.category.clone()),
    ];
    if let Some(mb) = about.memory_mb {
        let provided = if about.managed.is_empty() { "" } else { ", besides what Oxarium provides" };
        fields.push(("Memory", format!("{mb} MB{provided}")));
    }
    if !about.managed.is_empty() {
        fields.push(("Provided", about.managed.join(", ")));
    }
    if !about.gives.is_empty() {
        fields.push(("Gives", about.gives.join(", ")));
    }
    fields.extend(app.download_bytes.map(|bytes| ("Download", format!("{} at most", format_bytes(bytes)))));
    for (label, link) in [("Website", &app.website), ("Docs", &app.docs), ("Source", &app.source)] {
        fields.extend(link.clone().map(|link| (label, link)));
    }
    fields.push(("Updated", short_time(&app.updated_at)));
    fields
}

fn installed(ctx: &Ctx) -> Result<Exit> {
    let session = ctx.session()?;
    let project = session.resolver().project(ctx.global.project.as_deref(), ctx.global.workspace.as_deref())?;
    let app = session.client.project_app(&project.id)?;
    ctx.show(&app, |app| {
        ctx.out.fields(&installed_fields(app));
        for line in apps::question_lines(&[], &app.variables, &BTreeSet::new()) {
            ctx.out.line(&line);
        }
        for note in &app.notes {
            ctx.out.line(&format!("note       {}", apps::finding_line(note, "docker-compose.yml")));
        }
    });
    Ok(Exit::Ok)
}

fn installed_fields(app: &ProjectApp) -> Vec<(&'static str, String)> {
    let from = match (&app.slug, &app.file) {
        (Some(slug), _) => slug.clone(),
        (None, Some(file)) => format!("{file} of its repository"),
        (None, None) => "a compose file of your own".to_owned(),
    };
    let mut fields = vec![("App", format!("{} ({from})", app.name)), ("Installed", short_time(&app.installed_at))];
    if app.slug.is_some() {
        let update = app.update.as_ref();
        let text = update.map(|u| format!("one from {}: `{BIN_NAME} apps update`", short_time(&u.updated_at)));
        fields.push(("Update", text.unwrap_or_else(|| "none, this is the newest".to_owned())));
    }
    for web in &app.web {
        let url = web.url.clone().unwrap_or_else(|| "no address until it has run once".to_owned());
        fields.push(("Address", format!("{}  {url}", web.service_name)));
    }
    for volume in &app.volumes {
        let used = volume.bytes_used.map(|bytes| format!(", {}", format_bytes(bytes))).unwrap_or_default();
        let place = if volume.in_use { volume.service_names.join(", ") } else { "no longer used".to_owned() };
        fields.push(("Disk", format!("{}  {place}{used}", volume.name)));
    }
    fields.extend(app.databases.iter().map(|db| ("Database", apps::database_text(db))));
    fields
}

/// What the arguments name, read from the disk. Nothing is sent for a bad argument.
pub fn asked(slug: Option<&str>, file: Option<&Path>, args: &ComposeArgs, own_databases: &[String]) -> Result<Asked> {
    let stdin = Some(Path::new("-"));
    if file == stdin && args.answers.env_file.as_deref() == stdin {
        return Err(Error::usage("only one file can come from stdin"));
    }
    // clap lets these pass beside an app of the store, which excludes a file.
    if file.is_none() && (args.settings.is_some() || args.web.is_some() || !args.release.is_empty()) {
        return Err(Error::usage("--settings, --web and --release go with a compose file"));
    }
    let asked = match (file, slug) {
        (Some(file), _) => Asked::file(file, args.settings.as_deref())?,
        (None, Some(slug)) => Asked::app(slug),
        (None, None) => Asked::installed(),
    };
    answered(asked, args, own_databases)
}

/// With the answers and the choices of the arguments.
pub fn answered(mut asked: Asked, args: &ComposeArgs, own_databases: &[String]) -> Result<Asked> {
    if let Some(web) = &args.web {
        asked.web(web)?;
    }
    if !args.release.is_empty() {
        asked.release(pairs("--release", "SERVICE=COMMAND", &args.release)?);
    }
    asked.answer(args.answers.env_file.as_deref(), pairs("--set", "NAME=VALUE", &args.answers.set)?)?;
    for service in own_databases {
        asked.own_database(service);
    }
    Ok(asked)
}

/// What the files said without being asked.
pub fn found_note(ctx: &Ctx, asked: &Asked) {
    if let (Some(path), false) = (&asked.found, ctx.out.is_json()) {
        ctx.out.note(&format!("With the settings of {}", display(&path.display().to_string())));
    }
}

/// The names of the `.env` file that stayed here. A script is told as well: one of them may be a slip of the pen.
pub fn unused_note(ctx: &Ctx, asked: &Asked) {
    if !asked.unused.is_empty() {
        let names = display(&asked.unused.join(", "));
        ctx.out.note(&format!("Not used by the app, and not sent to it: {names}"));
    }
}

fn install(ctx: &Ctx, args: &AppsInstallArgs) -> Result<Exit> {
    in_production(ctx)?;
    if ctx.global.project.is_some() {
        return Err(Error::usage(format!(
            "an app gets a project of its own, which --name names; `{BIN_NAME} deploy --compose` puts a compose file into \
             a project that exists"
        )));
    }
    let mut asked = asked(args.app.as_deref(), args.file.as_deref(), &args.compose, &args.own_database)?;
    let name = args.name.as_deref().map(|name| name.trim().to_owned()).or_else(|| asked.project_name());
    if name.as_ref().is_some_and(|name| name.is_empty() || name.chars().count() > NAME_MAX) {
        return Err(Error::usage(format!("--name takes 1 to {NAME_MAX} characters")));
    }
    if name.is_none() && asked.source.slug.is_none() && !args.check {
        return Err(Error::usage("pass --name: nothing here says how the project is called"));
    }
    let session = ctx.session()?;
    let client = &session.client;
    let workspace = session.resolver().workspace(ctx.global.workspace.as_deref())?;
    let app = asked.source.slug.as_deref().map(|slug| apps::find(client, slug)).transpose()?;
    if let Some(app) = &app {
        addons::installable(&app.value)?;
    }
    found_note(ctx, &asked);
    if args.check || !ctx.out.is_json() {
        let ended = look(ctx, &mut asked, args.check, |source| client.check_app(&workspace.id, source, None))?;
        if let Some(exit) = ended {
            return Ok(exit);
        }
    }
    let name = name.or_else(|| app.as_ref().map(|app| app.value.summary.name.clone())).unwrap_or_default();
    let created = asked.send(|source| client.install_app(&workspace.id, source, &name, ctx.reason())).map_err(|e| {
        apps::explained(e, &asked.file)
            .with_hint_for("name_taken", "Another project of the workspace has this name: pass --name.")
    })?;
    let project = &created.value.project;
    unused_note(ctx, &asked);
    if !ctx.out.is_json() {
        ctx.out.success(&format!("Created project {} ({})", display(&project.name), display(&project.slug)));
    }
    let exit = follow(ctx, client, &created.value.deployment_id, &created.raw, &args.wait)?;
    if !ctx.out.is_json() && matches!(exit, Exit::Ok | Exit::HeldForApproval) {
        let settings = app.as_ref().and_then(|app| app.value.settings.as_object()).or(asked.source.settings.as_ref());
        // The first user and password are for people who are signed in, not for a token.
        if settings.is_some_and(|settings| settings.contains_key("login"))
            && let Some(page) = project_page(client, project)
        {
            ctx.out.note(&format!("How to sign in the first time is on its page in the console: {}", display(&page)));
        }
        ctx.out.note(&format!("Link this directory to it: {BIN_NAME} link {}", display(&project.slug)));
    }
    Ok(exit)
}

fn update(ctx: &Ctx, args: &AppsUpdateArgs) -> Result<Exit> {
    in_production(ctx)?;
    let mut asked = asked(None, args.file.as_deref(), &args.compose, &[])?;
    let session = ctx.session()?;
    let client = &session.client;
    let project = session.resolver().project(ctx.global.project.as_deref(), ctx.global.workspace.as_deref())?;
    let current = client.project_app(&project.id)?;
    let update = apps::update(&current.value, &asked, args.again || args.empty_disks)?;
    if update == Update::UpToDate {
        // No error: a script may ask every night.
        ctx.show(&current, |app| ctx.out.success(&format!("{} is up to date", display(&app.name))));
        return Ok(Exit::Ok);
    }
    found_note(ctx, &asked);
    if args.check && update == Update::Same {
        return Err(Error::usage("--check looks at a compose file: pass it with -f"));
    }
    if update != Update::Same && (args.check || !ctx.out.is_json()) {
        let workspace_id = client.project(&project.id)?.value.workspace_id;
        let ended = look(ctx, &mut asked, args.check, |source| {
            client.check_app(&workspace_id, &update.source(source), Some(&project.id))
        })?;
        if let Some(exit) = ended {
            return Ok(exit);
        }
    }
    let disks = UpdateDisks { without_backup: args.without_backup, empty: args.empty_disks };
    let updated = asked.send(|source| client.update_app(&project.id, source, disks, ctx.reason())).map_err(|e| {
        let of = Of::App { project_id: project.id.clone() };
        backups::update_error(&of, apps::explained(e, &asked.file))
    })?;
    unused_note(ctx, &asked);
    follow(ctx, client, &updated.value.deployment_id, &updated.raw, &args.wait)
}

/// The app store knows a project's production environment only. A flag that would be passed over in silence is refused.
pub fn in_production(ctx: &Ctx) -> Result<()> {
    match ctx.global.env {
        Some(_) => Err(Error::usage(format!(
            "an app is what runs in its project's production; `{BIN_NAME} deploy --compose` takes --env"
        ))),
        None => Ok(()),
    }
}

/// Follows the deployment that was made, or prints what the server answered.
pub fn follow(ctx: &Ctx, client: &Client, deployment_id: &str, answer: &Value, wait: &WaitArgs) -> Result<Exit> {
    if ctx.out.is_json() && !deploy::should_wait(ctx, wait) {
        ctx.out.json_value(answer);
        return Ok(Exit::Ok);
    }
    deploy::finish(ctx, client, client.deployment(deployment_id)?, wait)
}

/// Says what will be there, and asks for what is missing. `Some`: nobody wanted more than to look.
pub fn look(
    ctx: &Ctx,
    asked: &mut Asked,
    only: bool,
    check: impl Fn(&AppSource) -> Result<Json<AppCheck>>,
) -> Result<Option<Exit>> {
    let ask = |asked: &Asked| check(&asked.source).map_err(|e| apps::explained(e, &asked.file));
    let first = ask(asked)?;
    if ctx.out.is_json() {
        ctx.out.json_value(&first.raw);
        return Ok(Some(if first.value.errors.is_empty() { Exit::Ok } else { Exit::Invalid }));
    }
    let mut check = first.value;
    for line in apps::plan_lines(&check, &asked.file) {
        ctx.out.line(&line);
    }
    if only {
        let answered = asked.source.values.keys().cloned().collect();
        for line in apps::question_lines(&apps::settled(&check), &check.variables, &answered) {
            ctx.out.line(&line);
        }
    } else {
        for _ in 0..ROUNDS {
            if !prompt::interactive() || !apps::only_answers_missing(&check) {
                break;
            }
            answer(ctx, asked, &check)?;
            check = ask(asked)?.value;
        }
    }
    if check.errors.is_empty() {
        return Ok(only.then_some(Exit::Ok));
    }
    for line in apps::open_lines(&check, &asked.file) {
        ctx.out.line(&line);
    }
    if apps::needs_its_code(&check.errors)
        && ctx.session()?.client.meta().is_ok_and(|meta| meta.value.has("compose_builds"))
    {
        ctx.out.note(&format!(
            "hint: it needs the code around it, which `{BIN_NAME} deploy --compose <file>` sends along. That runs it in a \
             project that exists: `{BIN_NAME} projects create <name>`"
        ));
    }
    Err(Error::invalid(match (apps::only_answers_missing(&check), apps::web_open(&check)) {
        (true, None) => "it needs these answers first: --set NAME=VALUE or --env-file FILE",
        (true, Some(_)) => {
            "it needs these answers first: --set NAME=VALUE or --env-file FILE, and --web SERVICE:PORT for the web page"
        }
        (false, _) if apps::is_addon(&check) => "it cannot be added like this",
        (false, _) if asked.source.compose_file.is_some() => "it cannot run like this",
        (false, _) => "the app cannot be installed like this",
    }))
}

/// Asks for what is missing. The server says whether an answer fits; an empty one leaves the question open.
fn answer(ctx: &Ctx, asked: &mut Asked, check: &AppCheck) -> Result<()> {
    for apps::Needed { question, message } in apps::needed(check) {
        ctx.out.note(&display(&message));
        let prompt = format!("{}: ", apps::question_text(&question));
        let text = if question.kind == "secret" { prompt::secret(&prompt)? } else { prompt::line(&prompt)? };
        if !text.is_empty() {
            asked.set(&question.name, &text)?;
        }
    }
    if let Some(choices) = apps::web_open(check) {
        let known = if choices.is_empty() { "SERVICE:PORT".to_owned() } else { apps::ports_text(choices) };
        let text = prompt::line(&format!("Which service is the web page, and on which port ({known})? "))?;
        if !text.is_empty()
            && let Err(e) = asked.web(&text)
        {
            ctx.out.warn(&display(&e.to_string()));
        }
    }
    Ok(())
}
