//! `addons`: Redis, MySQL and whatever else the app store has for a project beside its own services.

use std::collections::BTreeMap;

use super::apps::{follow, look, unused_note};
use super::deploy::{label, target};
use super::{Ctx, Session, app_backups};
use crate::api::addons::{Addon, AddonWish};
use crate::api::app_backups::Of;
use crate::api::apps::UpdateDisks;
use crate::api::{Change, Client, Json};
use crate::apps::source::{Asked, pairs};
use crate::apps::{self, addons, backups};
use crate::brand::BIN_NAME;
use crate::cli::{AddonsAddArgs, AddonsArgs, AddonsCmd, AddonsSetArgs, AddonsUpdateArgs, PartArgs, WaitArgs};
use crate::deploy::is_service_name;
use crate::error::{Error, Exit, Result};
use crate::prompt;
use crate::sanitize::display;

pub fn run(ctx: &Ctx, args: AddonsArgs) -> Result<Exit> {
    match args.cmd.unwrap_or(AddonsCmd::List) {
        AddonsCmd::List => list(ctx),
        AddonsCmd::Add(args) => add(ctx, &args),
        AddonsCmd::Show { name } => show(ctx, &name),
        AddonsCmd::Set(args) => set(ctx, &args),
        AddonsCmd::Rename { name, variables, parts } => rename(ctx, &name, &variables, &parts),
        AddonsCmd::Backups { name } => with_backups(ctx, &name, app_backups::list),
        AddonsCmd::Backup { name } => with_backups(ctx, &name, app_backups::back_up),
        AddonsCmd::Restore { name, args } => {
            with_backups(ctx, &name, |ctx, client, of| app_backups::restore(ctx, client, of, &args))
        }
        AddonsCmd::Update(args) => update(ctx, &args),
        AddonsCmd::Remove { name, yes } => remove(ctx, &name, yes),
        AddonsCmd::Recover { name, wait } => recover(ctx, &name, &wait),
    }
}

/// One of the selected environment, and where that is. `removed`: somebody means one that was removed.
fn one(ctx: &Ctx, session: &Session, name: &str, removed: bool) -> Result<(Json<Addon>, String)> {
    let (project, env) = target(ctx, session)?;
    let addon = addons::find(session.client.addons(&env.id)?, name, removed)?;
    Ok((addon, display(&label(&project, &env))))
}

/// The project's own names as they were said. `None`: nothing was.
fn said(args: &PartArgs) -> Result<Option<BTreeMap<String, String>>> {
    let names = addons::parts("--part", &args.part)?;
    Ok((args.no_parts || !names.is_empty()).then_some(names))
}

fn backed_up(addon: &Addon) -> Of {
    Of::Addon { id: addon.id.clone(), name: addon.name.clone() }
}

/// Does with its backups what `apps` does with those of an app.
fn with_backups(ctx: &Ctx, name: &str, run: impl FnOnce(&Ctx, &Client, &Of) -> Result<Exit>) -> Result<Exit> {
    let session = ctx.session()?;
    let (addon, _) = one(ctx, &session, name, false)?;
    run(ctx, &session.client, &backed_up(&addon.value))
}

fn list(ctx: &Ctx) -> Result<Exit> {
    let session = ctx.session()?;
    let (project, env) = target(ctx, &session)?;
    let list = session.client.addons(&env.id)?;
    ctx.show(&list, |list| {
        if list.data.is_empty() {
            let place = display(&label(&project, &env));
            ctx.out.note(&format!(
                "Nothing was added to {place}. `{BIN_NAME} apps --addons` lists what can be, and `{BIN_NAME} addons \
                 add redis` adds one."
            ));
            return;
        }
        let rows: Vec<Vec<String>> = list.data.iter().map(addons::row).collect();
        ctx.out.table(&addons::COLUMNS, &rows);
        for note in addons::removed_notes(&list.data) {
            ctx.out.note(&note);
        }
    });
    Ok(Exit::Ok)
}

fn show(ctx: &Ctx, name: &str) -> Result<Exit> {
    let (addon, _) = one(ctx, &ctx.session()?, name, false)?;
    ctx.show(&addon, |addon| {
        ctx.out.fields(&addons::fields(addon));
        for line in addons::setting_lines(&addon.questions) {
            ctx.out.line(&line);
        }
    });
    Ok(Exit::Ok)
}

fn add(ctx: &Ctx, args: &AddonsAddArgs) -> Result<Exit> {
    if args.name.as_deref().is_some_and(|name| !is_service_name(name)) {
        return Err(Error::usage(
            "--name takes a lowercase letter followed by up to 19 lowercase letters, digits or dashes",
        ));
    }
    let wish = AddonWish {
        name: args.name.clone(),
        variables: addons::names("--var", &args.var)?,
        names: said(&args.parts)?,
        previews: args.previews.map(|previews| previews.as_str().to_owned()),
    };
    let mut asked = Asked::app(&args.app);
    asked.answer(args.answers.env_file.as_deref(), pairs("--set", "NAME=VALUE", &args.answers.set)?)?;
    let session = ctx.session()?;
    let client = &session.client;
    let (project, env) = target(ctx, &session)?;
    addons::addable(&apps::find(client, asked.source.slug.as_deref().unwrap_or_default())?.value)?;
    if args.check || !ctx.out.is_json() {
        let ended = look(ctx, &mut asked, args.check, |source| client.check_addon(&env.id, source, &wish))?;
        if let Some(exit) = ended {
            return Ok(exit);
        }
    }
    let added = asked
        .send(|source| client.add_addon(&env.id, source, &wish, ctx.reason()))
        .map_err(|e| apps::explained(e, &asked.file))?;
    unused_note(ctx, &asked);
    let Some(added) = applied(ctx, added) else { return Ok(Exit::HeldForApproval) };
    if !ctx.out.is_json() {
        let place = display(&label(&project, &env));
        ctx.out.success(&format!("Added {} to {place}", display(&added.value.name)));
    }
    starts(ctx, client, &added, &args.wait)
}

/// `None`: it waits for a person, and that is said.
fn applied<T>(ctx: &Ctx, change: Change<T>) -> Option<T> {
    match change {
        Change::Applied(value) => Some(value),
        Change::Held(approval) => {
            ctx.out.held(&approval);
            None
        }
    }
}

/// Follows the deployment that starts it. The project's services know nothing of it before their own next start.
fn starts(ctx: &Ctx, client: &Client, addon: &Json<Addon>, wait: &WaitArgs) -> Result<Exit> {
    let Some(newest) = &addon.value.latest_deployment else {
        ctx.show(addon, |_| ());
        return Ok(Exit::Ok);
    };
    let exit = follow(ctx, client, &newest.id, &addon.raw, wait)?;
    if exit == Exit::Ok && !ctx.out.is_json() {
        ctx.out.note(&addons::from_the_next_start(&addon.value));
    }
    Ok(exit)
}

fn set(ctx: &Ctx, args: &AddonsSetArgs) -> Result<Exit> {
    let mut asked = Asked::installed();
    asked.answer(args.env_file.as_deref(), pairs("addons set", "NAME=VALUE", &args.values)?)?;
    let previews = args.previews.map(|previews| previews.as_str().to_owned());
    let wish = AddonWish { previews, ..AddonWish::default() };
    let session = ctx.session()?;
    let (addon, place) = one(ctx, &session, &args.name, false)?;
    let addon = addon.value;
    let changed = asked
        .send(|source| session.client.change_addon(&addon.id, source, &wish, ctx.reason()))
        .map_err(|e| apps::explained(e, &asked.file))?;
    unused_note(ctx, &asked);
    let Some(changed) = applied(ctx, changed) else { return Ok(Exit::HeldForApproval) };
    let name = display(&addon.name);
    let Some(deployment) = addons::new_deployment(&addon, &changed.value) else {
        ctx.show(&changed, |_| ctx.out.success(&format!("Changed {name} in {place}. Nothing restarts.")));
        return Ok(Exit::Ok);
    };
    if !ctx.out.is_json() {
        ctx.out.success(&format!("Changed {name} in {place}. It restarts, and nothing else."));
    }
    follow(ctx, &session.client, &deployment, &changed.raw, &args.wait)
}

fn rename(ctx: &Ctx, name: &str, variables: &[String], parts: &PartArgs) -> Result<Exit> {
    let (wished, names) = (addons::names("addons rename", variables)?, said(parts)?);
    let session = ctx.session()?;
    let (addon, place) = one(ctx, &session, name, false)?;
    let wish = addons::renamed(&addon.value, wished, names)?;
    let asked = Asked::installed();
    let changed = session
        .client
        .change_addon(&addon.value.id, &asked.source, &wish, ctx.reason())
        .map_err(|e| apps::explained(e, &asked.file))?;
    let Some(changed) = applied(ctx, changed) else { return Ok(Exit::HeldForApproval) };
    ctx.show(&changed, |addon| {
        ctx.out.success(&format!("Renamed what {} gives in {place}", display(&addon.name)));
        for line in addons::given_lines(&addon.variables, &addon.names) {
            ctx.out.line(&line);
        }
        ctx.out.note(&addons::from_the_next_start(addon));
    });
    Ok(Exit::Ok)
}

fn update(ctx: &Ctx, args: &AddonsUpdateArgs) -> Result<Exit> {
    let session = ctx.session()?;
    let (addon, _) = one(ctx, &session, &args.name, false)?;
    if addons::up_to_date(&addon.value) && !args.again && !args.empty_disks {
        // No error: a script may ask every night.
        ctx.show(&addon, |addon| {
            let name = display(&addon.name);
            ctx.out.success(&format!("{name} is up to date"));
            if addon.latest_deployment.is_some() {
                ctx.out.note(&format!(
                    "It is: {}. `{BIN_NAME} addons update {name} --again` deploys it once more.",
                    display(&addons::state_text(addon))
                ));
            }
        });
        return Ok(Exit::Ok);
    }
    let disks = UpdateDisks { without_backup: args.without_backup, empty: args.empty_disks };
    let updated = session
        .client
        .update_addon(&addon.value.id, disks, ctx.reason())
        .map_err(|e| backups::update_error(&backed_up(&addon.value), e))?;
    follow(ctx, &session.client, &updated.value.deployment_id, &updated.raw, &args.wait)
}

fn remove(ctx: &Ctx, name: &str, yes: bool) -> Result<Exit> {
    if !yes && !prompt::interactive() {
        return Err(Error::usage("pass --yes to remove it without a prompt"));
    }
    let session = ctx.session()?;
    let (addon, place) = one(ctx, &session, name, false)?;
    let addon = addon.value;
    let shown = display(&addon.name);
    if !yes {
        let gives = addons::keys_text(&addon);
        let typed = prompt::line(&format!(
            "This stops {shown} in {place} and takes {gives} away at once. Its disks are deleted a day later. Type its \
             name to confirm: "
        ))?;
        if typed.trim() != addon.name {
            return Err(Error::usage("the name does not match; nothing was removed"));
        }
    }
    let removed = session.client.remove_addon(&addon.id, &addon.name, ctx.reason())?;
    if applied(ctx, removed).is_none() {
        return Ok(Exit::HeldForApproval);
    }
    if !ctx.out.is_json() {
        ctx.out.success(&format!("Removed {shown} from {place}"));
        ctx.out.note(&format!("Its disks stay for a day: `{BIN_NAME} addons recover {shown}` brings it back."));
    }
    Ok(Exit::Ok)
}

fn recover(ctx: &Ctx, name: &str, wait: &WaitArgs) -> Result<Exit> {
    let session = ctx.session()?;
    let (addon, place) = one(ctx, &session, name, true)?;
    let back = session.client.recover_addon(&addon.value.id, ctx.reason()).map_err(|e| {
        let new = format!("`{BIN_NAME} addons add {}` adds a new one.", display(&addon.value.slug));
        e.with_hint_for("disks_lost", format!("Its disks went with their server. {new}"))
    })?;
    let Some(back) = applied(ctx, back) else { return Ok(Exit::HeldForApproval) };
    if !ctx.out.is_json() {
        let (was, is) = (display(&addon.value.name), display(&back.value.name));
        // Something else is called so by now.
        let called = if was == is { String::new() } else { format!(", now as {is}") };
        ctx.out.success(&format!("{was} is back in {place}{called}"));
    }
    starts(ctx, &session.client, &back, wait)
}
