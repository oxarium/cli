//! Command handlers: resolve the target, call the API client, hand the result
//! to the output layer. No HTTP or formatting details live here.

mod addons;
mod agents_md;
mod alerts;
mod analytics;
mod app_backups;
mod approvals;
mod apps;
mod attributes;
mod audit;
mod auth;
mod billing;
pub mod data_api;
pub mod db;
mod deploy;
mod deployments;
mod disks;
mod domains;
mod enduser_auth;
mod envs;
mod exec;
pub mod imports;
mod init;
mod ledger;
mod link;
mod logs;
mod members;
mod migrations;
mod projects;
mod repository;
mod sandboxes;
mod services;
mod settings;
mod users;
mod vars;
mod workspaces;

use serde_json::Value;

use crate::api::models::Page;
use crate::api::{Client, Json};
use crate::cli::{Cli, Command, GlobalArgs, PageArgs};
use crate::config;
use crate::config::link::Linked;
use crate::context::{ProjectRef, Resolver};
use crate::error::{Error, Exit, Result};
use crate::output::Output;
use crate::prompt;
use crate::{api, mcp};

/// What every command gets: parsed global flags and the output channel.
pub struct Ctx {
    pub global: GlobalArgs,
    pub out: Output,
}

impl Ctx {
    pub fn reason(&self) -> Option<&str> {
        self.global.reason.as_deref()
    }

    /// Settings, client and link file, for commands that call the API.
    pub fn session(&self) -> Result<Session> {
        let client = config::resolve(self.global.api_url.as_deref())?.client()?;
        let linked = find_link()?;
        Ok(Session { client, linked })
    }

    /// Prints the raw API JSON with `--json`, otherwise runs `human`.
    pub fn show<T>(&self, value: &Json<T>, human: impl FnOnce(&T)) {
        if self.out.is_json() { self.out.json_value(&value.raw) } else { human(&value.value) }
    }

    /// A hint about the next page, for human output.
    pub fn more_hint(&self, next_cursor: Option<&str>) {
        if let (false, Some(cursor)) = (self.out.is_json(), next_cursor) {
            self.out.note(&format!("More results: --cursor {cursor} (or --all)"));
        }
    }
}

pub struct Session {
    pub client: Client,
    pub linked: Option<Linked>,
}

impl Session {
    pub fn resolver(&self) -> Resolver<'_> {
        Resolver::new(&self.client, self.linked.as_ref().map(|l| &l.link))
    }

    /// The project of `--project` or the link, when there is one; `None` otherwise.
    pub fn optional_project(&self, global: &GlobalArgs) -> Result<Option<ProjectRef>> {
        if global.project.is_none() && self.linked.is_none() {
            return Ok(None);
        }
        self.resolver().project(global.project.as_deref(), global.workspace.as_deref()).map(Some)
    }
}

/// A page the API client returns as plain JSON, typed for [`api::collect_pages`].
pub fn value_page(page: Json<Value>) -> Result<Json<Page<Value>>> {
    let value = serde_json::from_value(page.raw.clone())
        .map_err(|e| Error::invalid_response(format!("unexpected response shape: {e}")))?;
    Ok(Json { value, raw: page.raw })
}

/// Asks `question` on a terminal unless `yes`; without a terminal `--yes` is required.
pub fn confirm_or_yes(yes: bool, question: &str, cancelled: &str) -> Result<()> {
    if yes {
        return Ok(());
    }
    if !prompt::interactive() {
        return Err(Error::usage("pass --yes to do this without a prompt"));
    }
    if !prompt::confirm(question)? {
        return Err(Error::usage(format!("cancelled; {cancelled}")));
    }
    Ok(())
}

/// The nearest `.oxa/project.json` from the working directory.
pub fn find_link() -> Result<Option<Linked>> {
    let cwd = std::env::current_dir().map_err(|e| crate::error::Error::io("cannot read the working directory", &e))?;
    config::link::find(&cwd)
}

pub fn page_request(args: &PageArgs) -> api::PageRequest {
    api::PageRequest { limit: args.limit, all: args.all, cursor: args.cursor.clone() }
}

pub fn run(cli: Cli, out: Output) -> Result<Exit> {
    let ctx = Ctx { global: cli.global, out };
    match cli.command {
        Command::Login => auth::login(&ctx),
        Command::Logout => auth::logout(&ctx),
        Command::Whoami => auth::whoami(&ctx),
        Command::Link(args) => link::link(&ctx, args),
        Command::Unlink => link::unlink(&ctx),
        Command::Workspaces(cmd) => workspaces::run(&ctx, cmd),
        Command::Projects(cmd) => projects::run(&ctx, cmd),
        Command::Repository => repository::run(&ctx),
        Command::Envs(cmd) => envs::run(&ctx, cmd),
        Command::Vars(cmd) => vars::run(&ctx, cmd),
        Command::Alerts(cmd) => alerts::run(&ctx, cmd),
        Command::Approvals(cmd) => approvals::run(&ctx, cmd),
        Command::Audit(cmd) => audit::run(&ctx, cmd),
        Command::Members(cmd) => members::run(&ctx, cmd),
        Command::Users(cmd) => users::run(&ctx, cmd),
        Command::Attributes(cmd) => attributes::run(&ctx, cmd),
        Command::Auth(cmd) => enduser_auth::run(&ctx, cmd),
        Command::Ledger(cmd) => ledger::run(&ctx, cmd),
        Command::Billing(cmd) => billing::run(&ctx, cmd),
        Command::Analytics(args) => analytics::run(&ctx, &args),
        Command::DataApi(cmd) => data_api::run(&ctx, cmd),
        Command::Db(args) => db::run(&ctx, args),
        Command::Deploy(args) => deploy::run(&ctx, *args),
        Command::Apps(args) => apps::run(&ctx, args),
        Command::Addons(args) => addons::run(&ctx, args),
        Command::Disks(args) => disks::run(&ctx, args),
        Command::Deployments(cmd) => deployments::run(&ctx, cmd),
        Command::Promote { deployment, to, wait } => deployments::promote(&ctx, &deployment, to.as_deref(), &wait),
        Command::Rollback { to, wait } => deployments::rollback(&ctx, to.as_deref(), &wait),
        Command::Services(cmd) => services::run(&ctx, cmd),
        Command::Cron(cmd) => services::cron(&ctx, cmd),
        Command::Exec(args) => exec::run(&ctx, *args),
        Command::Sandbox(cmd) => sandboxes::run(&ctx, cmd),
        Command::Logs(args) => logs::run(&ctx, args),
        Command::Domains(cmd) => domains::run(&ctx, cmd),
        Command::Migrations(cmd) => migrations::run(&ctx, cmd),
        Command::Import(cmd) => imports::run(&ctx, cmd),
        Command::Init(args) => init::run(&ctx, &args),
        Command::AgentsMd(args) => agents_md::run(&ctx, &args),
        Command::Mcp(args) => mcp::run(&ctx, &args),
        Command::Settings(args) => settings::run(&ctx, args),
    }
}
