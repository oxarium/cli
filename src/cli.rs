//! Command-line arguments (clap derive). Parsing only; behaviour is in `commands/`.

use std::path::PathBuf;
use std::time::Duration;

use clap::{ArgGroup, Args, Parser, Subcommand, ValueEnum};

use crate::brand;

const AFTER_HELP: &str = "\
Exit codes: 0 ok, 1 error, 2 usage, 3 unauthenticated/forbidden, 4 not found,
5 conflict/validation, 6 rate limited, 10 held for approval,
11 rejected, 12 expired (approvals wait, and a deployment whose approval was).
exec and sandbox run end with the exit code of the command that they ran.

Environment: OXA_TOKEN, OXA_API_URL override the stored login. OXA_CA_FILE trusts the CA
in that PEM file (a server with a certificate of its own) instead of the built-in roots.
NO_COLOR disables colors.";

#[derive(Debug, Parser)]
#[command(
    name = brand::BIN_NAME,
    version = brand::VERSION,
    about = "Operate Oxarium from a terminal or an AI agent",
    after_help = AFTER_HELP,
    propagate_version = true,
    disable_help_subcommand = true,
    max_term_width = 100
)]
pub struct Cli {
    #[command(flatten)]
    pub global: GlobalArgs,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Clone, Debug, Default, Args)]
pub struct GlobalArgs {
    /// Print the API's JSON on stdout; errors as problem+json on stderr
    #[arg(long, global = true)]
    pub json: bool,

    /// Why the change is made: sent as X-Change-Reason and kept in the audit log
    #[arg(long, global = true, value_name = "TEXT")]
    pub reason: Option<String>,

    /// Workspace id or slug [default: linked, or the token's only workspace]
    #[arg(long, global = true, value_name = "ID|SLUG")]
    pub workspace: Option<String>,

    /// Project id, slug or name [default: linked project]
    #[arg(long, global = true, value_name = "ID|SLUG|NAME")]
    pub project: Option<String>,

    /// Environment name or id [default: linked environment]
    #[arg(long = "env", global = true, value_name = "NAME|ID")]
    pub env: Option<String>,

    /// API base URL [env: OXA_API_URL]
    #[arg(long, global = true, value_name = "URL")]
    pub api_url: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Store an API token (read from stdin, or prompted without echo)
    Login,
    /// Delete the stored token (it stays valid until revoked in the dashboard)
    Logout,
    /// Show the API, token source, workspace and link in use
    Whoami,
    /// Link this directory to a project (writes .oxa/project.json)
    Link(LinkArgs),
    /// Remove the link of this directory
    Unlink,
    /// Workspaces
    #[command(subcommand, visible_alias = "ws")]
    Workspaces(WorkspacesCmd),
    /// Projects
    #[command(subcommand, visible_alias = "project")]
    Projects(ProjectsCmd),
    /// Environments (production and previews)
    #[command(subcommand, visible_aliases = ["env", "environments"])]
    Envs(EnvsCmd),
    /// Environment variables (values are write-only)
    #[command(subcommand, visible_aliases = ["var", "env-vars"])]
    Vars(VarsCmd),
    /// Alerts: what needs somebody now, and what did
    #[command(subcommand, visible_alias = "alert")]
    Alerts(AlertsCmd),
    /// Approval requests (deciding them is done by a human in the dashboard)
    #[command(subcommand, visible_alias = "approval")]
    Approvals(ApprovalsCmd),
    /// Audit log
    #[command(subcommand)]
    Audit(AuditCmd),
    /// Workspace members
    #[command(subcommand, visible_alias = "member")]
    Members(MembersCmd),
    /// End users: the people who sign in to the workspace's apps
    #[command(subcommand, visible_alias = "user")]
    Users(UsersCmd),
    /// Attribute definitions of end users
    #[command(subcommand, visible_alias = "attribute")]
    Attributes(AttributesCmd),
    /// End-user sign-in settings of the workspace and the project
    #[command(subcommand)]
    Auth(AuthCmd),
    /// Ledgers: balances and adjustments by hand
    #[command(subcommand, visible_alias = "ledgers")]
    Ledger(LedgerCmd),
    /// Payments: connections, products, payments, webhook redelivery
    #[command(subcommand)]
    Billing(BillingCmd),
    /// Web analytics of the project (with sign-ups and revenue), or the workspace summary
    Analytics(AnalyticsArgs),
    /// The project's Data API (/rest/v1): state, address, key and findings; a change waits for an admin
    #[command(name = "data-api", subcommand)]
    DataApi(DataApiCmd),
    /// Managed Postgres: one database per environment
    #[command(visible_aliases = ["database", "databases"])]
    Db(DbArgs),
    /// Deploy the linked directory (its source, or images built elsewhere or here), or the linked Git repository
    Deploy(Box<DeployArgs>),
    /// The Git repository that the project is linked to, and the last push that arrived
    #[command(visible_alias = "repo")]
    Repository,
    /// Apps: search the app store, install one, or a compose file of your own
    #[command(visible_alias = "app")]
    Apps(AppsArgs),
    /// Add-ons: Redis, MySQL and others of the app store, beside a project's own services
    #[command(visible_alias = "addon")]
    Addons(AddonsArgs),
    /// The disks of a project's own services: what is there again after a deployment, and its backups
    #[command(visible_alias = "disk")]
    Disks(DisksArgs),
    /// Deployments of an environment
    #[command(subcommand, visible_alias = "deployment")]
    Deployments(DeploymentsCmd),
    /// Release a ready deployment to another environment (the same images, no rebuild)
    Promote {
        /// Deployment id, or its number in the selected environment
        deployment: String,
        /// Environment to release to [default: production]
        #[arg(long, value_name = "NAME|ID")]
        to: Option<String>,
        #[command(flatten)]
        wait: WaitArgs,
    },
    /// Return the environment to an earlier ready deployment (never undoes a migration)
    Rollback {
        /// Deployment id or number to return to [default: the previous ready one]
        #[arg(long, value_name = "DEPLOYMENT")]
        to: Option<String>,
        #[command(flatten)]
        wait: WaitArgs,
    },
    /// Services: what a project defines and what an environment runs
    #[command(subcommand, visible_alias = "service")]
    Services(ServicesCmd),
    /// Cron services: past runs, or run one now
    #[command(subcommand)]
    Cron(CronCmd),
    /// Run a command in a service, or open a terminal in it
    Exec(Box<ExecArgs>),
    /// Sandboxes: run code that nobody has read yet, in a container that is thrown away
    #[command(subcommand, visible_alias = "sandboxes")]
    Sandbox(SandboxCmd),
    /// Runtime logs of an environment
    Logs(LogsArgs),
    /// Custom domains of an environment
    #[command(subcommand, visible_alias = "domain")]
    Domains(DomainsCmd),
    /// Platform migrations of the environment's database, outside a deployment
    #[command(subcommand, visible_alias = "migration")]
    Migrations(MigrationsCmd),
    /// Import from Biome, Supabase or Vercel into a preview, then cut over on approval
    #[command(subcommand, visible_alias = "imports")]
    Import(ImportCmd),
    /// Start a project from a template (writes files, calls no API)
    Init(InitArgs),
    /// Write the project's agent guide into AGENTS.md, between its marker lines
    #[command(name = "agents-md")]
    AgentsMd(AgentsMdArgs),
    /// Run the MCP server on stdio (for Claude Code, Cursor, Codex)
    Mcp(McpArgs),
    /// Settings of a self-hosted server: mail, storage, sign-in, Telegram, analytics (operators;
    /// signs in with password and second factor)
    Settings(SettingsArgs),
}

#[derive(Debug, Args)]
pub struct SettingsArgs {
    /// Email of the operator account to sign in with [default: asked]
    #[arg(long, global = true, value_name = "EMAIL")]
    pub email: Option<String>,
    #[command(subcommand)]
    pub cmd: Option<SettingsCmd>,
}

/// A secret is read from `--…-file` or a hidden prompt; empty at the prompt keeps the stored one.
#[derive(Debug, Subcommand)]
pub enum SettingsCmd {
    /// Every group: where it comes from and whether it is applied (the default)
    #[command(visible_alias = "ls")]
    List,
    /// One group's values (secrets only as set or unset)
    Show { group: SettingsGroup },
    /// Outgoing mail (sign-in codes, invitations)
    Smtp {
        /// From address, e.g. "Oxarium <login@example.com>" [default: the stored one]
        #[arg(long, value_name = "ADDRESS")]
        from: Option<String>,
        /// File holding the SMTP URL: smtps://user:pass@host:465 or smtp://user:pass@host:587
        #[arg(long, value_name = "PATH")]
        url_file: Option<PathBuf>,
    },
    /// Object storage for backups, the WAL archive and logs
    #[command(visible_alias = "s3")]
    Storage {
        /// e.g. https://<account>.r2.cloudflarestorage.com
        #[arg(long, value_name = "URL")]
        endpoint: Option<String>,
        /// [default: the stored one, else auto]
        #[arg(long)]
        region: Option<String>,
        #[arg(long)]
        bucket: Option<String>,
        /// Prefix inside the bucket ("" for none)
        #[arg(long)]
        prefix: Option<String>,
        /// Path-style addressing (MinIO, Garage, Ceph; not R2 or AWS)
        #[arg(long, value_name = "BOOL", num_args = 0..=1, default_missing_value = "true")]
        path_style: Option<bool>,
        #[arg(long, value_name = "ID")]
        access_key_id: Option<String>,
        /// File holding the secret access key
        #[arg(long, value_name = "PATH")]
        secret_file: Option<PathBuf>,
    },
    /// Console sign-in with GitHub or Google
    Oauth {
        #[arg(long, value_name = "ID", conflicts_with = "no_github")]
        github_client_id: Option<String>,
        /// File holding the GitHub client secret
        #[arg(long, value_name = "PATH", conflicts_with = "no_github")]
        github_secret_file: Option<PathBuf>,
        /// Turn GitHub sign-in off
        #[arg(long)]
        no_github: bool,
        #[arg(long, value_name = "ID", conflicts_with = "no_google")]
        google_client_id: Option<String>,
        /// File holding the Google client secret
        #[arg(long, value_name = "PATH", conflicts_with = "no_google")]
        google_secret_file: Option<PathBuf>,
        /// Turn Google sign-in off
        #[arg(long)]
        no_google: bool,
    },
    /// The alerts bot
    Telegram {
        /// Without the @ [default: the stored one]
        #[arg(long, value_name = "NAME")]
        bot_username: Option<String>,
        /// File holding the bot token from @BotFather
        #[arg(long, value_name = "PATH")]
        token_file: Option<PathBuf>,
        /// File holding a webhook secret (without one the bot polls)
        #[arg(long, value_name = "PATH")]
        webhook_secret_file: Option<PathBuf>,
    },
    /// Web analytics mode
    Analytics {
        #[arg(long, value_enum)]
        mode: Option<AnalyticsMode>,
        /// unix:/path, http://127.0.0.1:port or https://host:port
        #[arg(long, value_name = "URL")]
        shard_url: Option<String>,
        /// SHA-256 of a TCP shard's certificate (64 hex characters)
        #[arg(long, value_name = "HEX")]
        shard_tls_sha256: Option<String>,
        /// File holding a TCP shard's token
        #[arg(long, value_name = "PATH")]
        shard_token_file: Option<PathBuf>,
    },
    /// Check the group the server runs with now (a test mail, a test object, ...), changing nothing
    Test { group: SettingsGroup },
    /// Forget the stored group; the server restarts without it
    #[command(visible_aliases = ["rm", "delete"])]
    Forget {
        group: SettingsGroup,
        /// Do not ask for confirmation (required without a terminal)
        #[arg(long, short)]
        yes: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum SettingsGroup {
    Smtp,
    #[value(alias = "s3")]
    Storage,
    Oauth,
    Telegram,
    Analytics,
}

impl SettingsGroup {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Smtp => "smtp",
            Self::Storage => "storage",
            Self::Oauth => "oauth",
            Self::Telegram => "telegram",
            Self::Analytics => "analytics",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum AnalyticsMode {
    Embedded,
    Shard,
    Off,
}

#[derive(Clone, Debug, Args)]
pub struct WaitArgs {
    /// Follow the deployment until it is ready, failed or held for approval [default on a terminal]
    #[arg(long, overrides_with = "no_wait")]
    pub wait: bool,
    /// Return as soon as the deployment is created
    #[arg(long)]
    pub no_wait: bool,
    /// Stop following after this long (the deployment goes on)
    #[arg(long, value_name = "DURATION", value_parser = parse_duration, default_value = "30m")]
    pub timeout: Duration,
    /// Time between checks
    #[arg(long, value_name = "DURATION", value_parser = parse_duration, default_value = "2s")]
    pub interval: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum BuildMode {
    /// `docker build` on this machine, push to the instance's registry
    Local,
}

#[derive(Debug, Args)]
pub struct AppsArgs {
    /// Words to look for in names, descriptions and tags [default: every app]
    #[arg(value_name = "SEARCH")]
    pub search: Vec<String>,
    /// Only this category, such as automation or monitoring
    #[arg(long, value_name = "CATEGORY")]
    pub category: Option<String>,
    /// Only what can be added to a project that exists (see `addons add`)
    #[arg(long)]
    pub addons: bool,
    #[command(subcommand)]
    pub cmd: Option<AppsCmd>,
}

#[derive(Debug, Subcommand)]
pub enum AppsCmd {
    /// One app and what it asks for; without a name, the app of the selected project
    #[command(visible_alias = "get")]
    Show {
        /// The app as the list names it, such as uptime-kuma
        app: Option<String>,
    },
    /// Install an app as a project of its own: one of the store, or a compose file (-f)
    Install(Box<AppsInstallArgs>),
    /// Take the newest version of the project's app, or a changed compose file (-f)
    Update(Box<AppsUpdateArgs>),
    /// The backups of the app: one each night, one before each update
    Backups,
    /// Back up the app now
    Backup,
    /// Bring a backup of the app back, with the version of it that ran at that time
    Restore(Box<AppsRestoreArgs>),
}

#[derive(Debug, Args)]
pub struct AppsInstallArgs {
    /// The app as the list names it, such as uptime-kuma
    #[arg(required_unless_present = "file", conflicts_with = "file")]
    pub app: Option<String>,
    /// A compose file of your own, or its directory ("-" reads stdin)
    #[arg(long, short, value_name = "PATH")]
    pub file: Option<PathBuf>,
    /// Name of the project [default: the app's name]
    #[arg(long, value_name = "NAME")]
    pub name: Option<String>,
    #[command(flatten)]
    pub compose: ComposeArgs,
    /// Run this Postgres of the app as a container of its own, not on the one that the apps share
    #[arg(long, value_name = "SERVICE")]
    pub own_database: Vec<String>,
    /// Only show what an install would create and what it asks for
    #[arg(long)]
    pub check: bool,
    #[command(flatten)]
    pub wait: WaitArgs,
}

#[derive(Debug, Args)]
pub struct AppsUpdateArgs {
    /// The changed compose file, or its directory ("-" reads stdin)
    #[arg(long, short, value_name = "PATH")]
    pub file: Option<PathBuf>,
    #[command(flatten)]
    pub compose: ComposeArgs,
    /// Deploy it once more, also when there is nothing newer
    #[arg(long)]
    pub again: bool,
    /// Do not back up the app first: for one whose backup fails
    #[arg(long)]
    pub without_backup: bool,
    /// Start an app whose disks went with a lost server with empty ones
    #[arg(long)]
    pub empty_disks: bool,
    /// Only show what the update would create and what it asks for
    #[arg(long)]
    pub check: bool,
    #[command(flatten)]
    pub wait: WaitArgs,
}

#[derive(Debug, Args)]
pub struct AppsRestoreArgs {
    /// Id of the backup, as `backups` lists it
    #[arg(required_unless_present = "undo", conflicts_with = "undo")]
    pub backup: Option<String>,
    /// Keep the version of the app that runs now
    #[arg(long, conflicts_with = "undo")]
    pub keep_version: bool,
    /// Take the last restore back, within 24 hours
    #[arg(long)]
    pub undo: bool,
    /// Do not ask for confirmation (required without a terminal)
    #[arg(long, short)]
    pub yes: bool,
    #[command(flatten)]
    pub wait: WaitArgs,
}

/// What belongs to a compose file, and the answers to what it asks for.
#[derive(Debug, Args)]
pub struct ComposeArgs {
    /// Oxarium's settings for the compose file [default: the oxarium.json beside it]
    #[arg(long, value_name = "PATH", requires = "file")]
    pub settings: Option<PathBuf>,
    /// The service and port of the web page, when the compose file leaves it open
    #[arg(long, value_name = "SERVICE:PORT", requires = "file")]
    pub web: Option<String>,
    /// Run this once before a new version of the service starts, such as its migrations. It takes the place of everything
    /// that was found for that; without a command nothing runs
    #[arg(long, value_name = "SERVICE=COMMAND", requires = "file")]
    pub release: Vec<String>,
    #[command(flatten)]
    pub answers: AnswerArgs,
}

/// The answers to what an app asks for.
#[derive(Debug, Args)]
pub struct AnswerArgs {
    /// Answer a question of the app (visible in the shell's history; for secrets use --env-file)
    #[arg(long, value_name = "NAME=VALUE")]
    pub set: Vec<String>,
    /// Answers from a .env file ("-" reads stdin). Names that the app does not use are left out; with a compose file whose
    /// code is built, all of them become variables of the project
    #[arg(long, value_name = "PATH")]
    pub env_file: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct AddonsArgs {
    #[command(subcommand)]
    pub cmd: Option<AddonsCmd>,
}

#[derive(Debug, Subcommand)]
pub enum AddonsCmd {
    /// What was added to the environment, and what it gives to the project's services [the default]
    List,
    /// Add one: its services, its disks and its variables. Nothing of the project restarts
    Add(Box<AddonsAddArgs>),
    /// One add-on: its variables, its settings, its disks and how it is
    #[command(visible_alias = "get")]
    Show {
        /// Its name in the project
        name: String,
    },
    /// Change its settings (that restarts it, and nothing else), or whether previews get one
    Set(AddonsSetArgs),
    /// Give its variables other names in the project, or parts of its address the names that the code has for them
    Rename {
        /// Its name in the project
        name: String,
        /// The variable and what it shall be called, such as REDIS_URL=CACHE_URL
        #[arg(required_unless_present_any = ["part", "no_parts"], value_name = "VARIABLE=NAME")]
        variables: Vec<String>,
        #[command(flatten)]
        parts: PartArgs,
    },
    /// Its backups: each night, before every update, and by hand
    Backups {
        /// Its name in the project
        name: String,
    },
    /// Back it up now
    Backup {
        /// Its name in the project
        name: String,
    },
    /// Bring a backup of it back, with the version that ran at that time
    Restore {
        /// Its name in the project
        name: String,
        #[command(flatten)]
        args: AppsRestoreArgs,
    },
    /// Take the newest version of the app store, never another main version of a database
    Update(AddonsUpdateArgs),
    /// Remove it: its variables go at once, its disks a day later
    #[command(visible_alias = "rm")]
    Remove {
        /// Its name in the project
        name: String,
        /// Do not ask for its name once more (required without a terminal)
        #[arg(long, short)]
        yes: bool,
    },
    /// Bring a removed one back with its data, for a day
    Recover {
        /// The name that it had, or its id
        name: String,
        #[command(flatten)]
        wait: WaitArgs,
    },
}

#[derive(Debug, Args)]
pub struct DisksArgs {
    #[command(subcommand)]
    pub cmd: Option<DisksCmd>,
}

#[derive(Debug, Subcommand)]
pub enum DisksCmd {
    /// The disks of the environment, how much is on each, and whether a service still uses it [the default]
    List,
    /// The backups of the disks in production: one each night, and by hand
    Backups,
    /// Back up the disks now
    Backup,
    /// Bring a backup of the disks back, with the deployment that ran at that time. A database stays as it is
    Restore(Box<AppsRestoreArgs>),
}

/// Whether every new preview gets one like it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum AddonPreviews {
    /// Empty, and with passwords of its own
    Own,
    /// A preview gets none
    None,
}

impl AddonPreviews {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Own => "own",
            Self::None => "none",
        }
    }
}

/// The names that a project has for parts of an add-on's address.
#[derive(Debug, Args)]
pub struct PartArgs {
    /// A name that the project's code has for a part of its address, such as CACHE_HOST=host (host, port, user,
    /// password, name, url, direct_url or type:WORD). Say all of them, one option for each [default: a new add-on has
    /// those that the code of the newest deployment reads]
    #[arg(long, value_name = "NAME=PART")]
    pub part: Vec<String>,
    /// No such names, whatever the code reads
    #[arg(long, conflicts_with = "part")]
    pub no_parts: bool,
}

#[derive(Debug, Args)]
pub struct AddonsAddArgs {
    /// What to add, as `apps` lists it, such as redis
    pub app: String,
    /// Its name in the project, which is the host where the services find it [default: redis, or redis-2 when that is
    /// taken]
    #[arg(long, value_name = "NAME")]
    pub name: Option<String>,
    #[command(flatten)]
    pub answers: AnswerArgs,
    /// Another name for one of its variables, such as REDIS_URL=CACHE_URL
    #[arg(long, value_name = "VARIABLE=NAME")]
    pub var: Vec<String>,
    #[command(flatten)]
    pub parts: PartArgs,
    /// What a new preview gets [default: own]
    #[arg(long, value_enum, value_name = "WHICH")]
    pub previews: Option<AddonPreviews>,
    /// Only show what it would create, what it gives and what it asks for
    #[arg(long)]
    pub check: bool,
    #[command(flatten)]
    pub wait: WaitArgs,
}

#[derive(Debug, Args)]
#[command(group(ArgGroup::new("change").required(true).multiple(true).args(["values", "env_file", "previews"])))]
pub struct AddonsSetArgs {
    /// Its name in the project
    pub name: String,
    /// New answers, such as MEMORY=1gb (visible in the shell's history; for secrets use --env-file)
    #[arg(value_name = "NAME=VALUE")]
    pub values: Vec<String>,
    /// New answers from a .env file ("-" reads stdin); names that the app does not use are left out
    #[arg(long, value_name = "PATH")]
    pub env_file: Option<PathBuf>,
    /// What previews get that are made from now on
    #[arg(long, value_enum, value_name = "WHICH")]
    pub previews: Option<AddonPreviews>,
    #[command(flatten)]
    pub wait: WaitArgs,
}

#[derive(Debug, Args)]
pub struct AddonsUpdateArgs {
    /// Its name in the project
    pub name: String,
    /// Deploy it once more, also when there is nothing newer
    #[arg(long)]
    pub again: bool,
    /// Do not back up its disks first: for one whose backup fails
    #[arg(long)]
    pub without_backup: bool,
    /// Start one whose disks went with a lost server with empty ones
    #[arg(long)]
    pub empty_disks: bool,
    #[command(flatten)]
    pub wait: WaitArgs,
}

#[derive(Debug, Args)]
pub struct DeployArgs {
    /// Deploy an image built elsewhere: service=image@sha256:… (a bare image is the service web)
    #[arg(long, value_name = "SERVICE=IMAGE", conflicts_with = "build")]
    pub image: Vec<String>,
    /// Build here instead of on the instance
    #[arg(long, value_enum, value_name = "WHERE")]
    pub build: Option<BuildMode>,
    /// Deploy the services of a compose file, or of its directory ("-" reads stdin). What it builds comes from the
    /// repository around it, which the instance builds. With --from-git it is a file of the linked repository
    #[arg(long = "compose", value_name = "PATH", conflicts_with_all = ["image", "build", "dir"])]
    pub file: Option<PathBuf>,
    /// Deploy the linked Git repository, which the instance fetches and builds itself: its production branch,
    /// or --git-branch, or --git-sha
    #[arg(long, conflicts_with_all = ["image", "build", "dir", "pull_request"])]
    pub from_git: bool,
    /// Of several apps in one repository, one that runs: a deployment that found them lists their names. Each becomes a
    /// service of its own; repeat it for more
    #[arg(long, value_name = "NAME", conflicts_with_all = ["image", "build", "file"])]
    pub app: Vec<String>,
    #[command(flatten)]
    pub compose: ComposeArgs,
    /// --compose: run this Postgres of the file as a container of its own, not on the one that the apps share
    #[arg(long, value_name = "SERVICE", requires = "file")]
    pub own_database: Vec<String>,
    /// Begin with empty disks where a lost server took those of the services with it [default: the newest backup comes
    /// back first]
    #[arg(long, conflicts_with = "file")]
    pub empty_disks: bool,
    /// Do not back up the disks first, in a project that runs a compose file of its repository: for one whose backup
    /// fails
    #[arg(long, conflicts_with_all = ["image", "build"])]
    pub without_backup: bool,
    /// The project directory [default: the linked directory, else the working directory]
    #[arg(long, value_name = "PATH")]
    pub dir: Option<PathBuf>,
    /// Deploy to the preview environment of this branch (created when missing)
    #[arg(long, value_name = "BRANCH")]
    pub preview: Option<String>,
    /// --build local: registry host [default: the instance's; env: OXA_REGISTRY]
    #[arg(long, value_name = "HOST", requires = "build")]
    pub registry: Option<String>,
    /// --build local: platform of the images
    #[arg(long, value_name = "OS/ARCH", requires = "build", default_value = crate::deploy::docker::DEFAULT_PLATFORM)]
    pub platform: String,
    /// Commit recorded with the deployment [default: from the local Git repository]; with --from-git the commit to
    /// deploy
    #[arg(long, value_name = "SHA")]
    pub git_sha: Option<String>,
    /// Branch recorded with the deployment [default: from the local Git repository]; with --from-git the branch to
    /// deploy
    #[arg(long, value_name = "BRANCH")]
    pub git_branch: Option<String>,
    /// Pull request number recorded with the deployment
    #[arg(long, value_name = "NUMBER")]
    pub pull_request: Option<u64>,
    #[command(flatten)]
    pub wait: WaitArgs,
}

#[derive(Debug, Subcommand)]
pub enum DeploymentsCmd {
    /// List deployments, newest first
    #[command(visible_alias = "ls")]
    List {
        /// Only this status, e.g. ready, failed, awaiting_approval
        #[arg(long, value_name = "STATUS")]
        status: Option<String>,
        #[command(flatten)]
        page: PageArgs,
    },
    /// Status, builds and the plan (images, pending migrations) of one deployment
    #[command(visible_alias = "get")]
    Show {
        /// Deployment id or number
        deployment: String,
    },
    /// Cancel a deployment that has not started releasing
    Cancel {
        /// Deployment id or number
        deployment: String,
    },
    /// Follow a deployment: exit 0 ready, 10 held for approval, 1 failed
    Wait {
        /// Deployment id or number
        deployment: String,
        /// Stop following after this long
        #[arg(long, value_name = "DURATION", value_parser = parse_duration, default_value = "30m")]
        timeout: Duration,
        /// Time between checks
        #[arg(long, value_name = "DURATION", value_parser = parse_duration, default_value = "2s")]
        interval: Duration,
    },
    /// Build, migration and release-command output of a deployment
    Logs {
        /// Deployment id or number
        deployment: String,
        /// Maximum number of lines
        #[arg(long, default_value_t = 2000, value_parser = clap::value_parser!(u32).range(1..=100_000))]
        limit: u32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum ServiceKind {
    Web,
    Api,
    Worker,
    Cron,
}

impl ServiceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Web => "web",
            Self::Api => "api",
            Self::Worker => "worker",
            Self::Cron => "cron",
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum ServicesCmd {
    /// What the environment runs of each service
    #[command(visible_alias = "ls")]
    List {
        /// The project's service definitions instead
        #[arg(long)]
        definitions: bool,
    },
    /// One service in the environment: status, URL, resources, instances
    #[command(visible_alias = "get")]
    Show {
        /// Service name
        name: String,
    },
    /// Define a service (oxarium.toml does this on deploy; this is for projects without one)
    Create {
        /// Name: a lowercase letter, then up to 19 lowercase letters, digits or dashes
        name: String,
        #[arg(long, value_enum)]
        kind: ServiceKind,
        /// Directory of the service in the repository
        #[arg(long, value_name = "PATH")]
        root: Option<String>,
        /// Build and start settings as a JSON object (builder, start, port, health, schedule, …)
        #[arg(long, value_name = "JSON")]
        config: Option<String>,
    },
    /// Change the definition of a service (applies with the next deployment)
    Update {
        /// Service name
        name: String,
        #[arg(long, value_name = "PATH")]
        root: Option<String>,
        /// Settings to change, as a JSON object
        #[arg(long, value_name = "JSON")]
        config: Option<String>,
    },
    /// Delete a service from the project, in every environment (humans only)
    #[command(visible_alias = "rm")]
    Delete {
        /// Service name
        name: String,
        /// The service's exact name, to confirm without a prompt
        #[arg(long, value_name = "NAME")]
        confirm: Option<String>,
    },
    /// Stop running a service in the environment (its definition stays)
    Remove {
        /// Service name
        name: String,
        /// Do not ask for confirmation (required without a terminal)
        #[arg(long, short)]
        yes: bool,
    },
    /// Restart instances one by one with the same images [default: every service]
    Restart {
        /// Service names
        names: Vec<String>,
        /// Begin with empty disks where a lost server took those of the services with it
        #[arg(long)]
        empty_disks: bool,
    },
    /// Change replicas, resources, sleep or public access of a service in the environment
    Scale {
        /// Service name
        name: String,
        /// Number of instances, 0-10 (more than 1 needs the paid tier)
        #[arg(long, value_parser = clap::value_parser!(u32).range(0..=10))]
        replicas: Option<u32>,
        /// CPU per instance: millicores (500m) or cores (0.5)
        #[arg(long, value_name = "CPU", value_parser = parse_cpu)]
        cpu: Option<u64>,
        /// Memory per instance: 256Mi, 1Gi, or bytes
        #[arg(long, value_name = "SIZE", value_parser = parse_memory)]
        memory: Option<u64>,
        /// Sleep after this long without requests (5m), or `never`
        #[arg(long, value_name = "DURATION|never", value_parser = parse_sleep)]
        sleep_after: Option<SleepAfter>,
        /// Whether the service has a public URL (api services)
        #[arg(long, value_name = "true|false")]
        public: Option<bool>,
    },
}

/// `--sleep-after`: a duration, or never.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SleepAfter(pub Option<u64>);

fn parse_sleep(s: &str) -> Result<SleepAfter, String> {
    if s == "never" {
        return Ok(SleepAfter(None));
    }
    parse_duration(s).map(|d| SleepAfter(Some(d.as_secs())))
}

/// `500m` or `500` (millicores), `0.5` or `2` cores with a decimal point... a
/// bare integer below 50 is cores, since 50 millicores is the smallest value.
pub fn parse_cpu(s: &str) -> Result<u64, String> {
    let bad = || format!("{s:?}: expected millicores (500m) or cores (0.5)");
    let millis = if let Some(m) = s.strip_suffix('m') {
        m.parse::<u64>().map_err(|_| bad())?
    } else if s.contains('.') {
        let cores: f64 = s.parse().map_err(|_| bad())?;
        if !(0.0..=64.0).contains(&cores) {
            return Err(bad());
        }
        (cores * 1000.0).round() as u64
    } else {
        let n = s.parse::<u64>().map_err(|_| bad())?;
        if n < 50 { n.saturating_mul(1000) } else { n }
    };
    if (50..=4000).contains(&millis) { Ok(millis) } else { Err("CPU must be between 50m and 4 cores".to_owned()) }
}

/// `256Mi`, `1Gi`, `512M` (binary units either way) or bytes.
pub fn parse_memory(s: &str) -> Result<u64, String> {
    let bad = || format!("{s:?}: expected a size such as 256Mi, 1Gi or a number of bytes");
    let split = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let (number, unit) = s.split_at(split);
    let number: u64 = number.parse().map_err(|_| bad())?;
    let factor: u64 = match unit.to_ascii_lowercase().as_str() {
        "" | "b" => 1,
        "k" | "ki" | "kib" | "kb" => 1 << 10,
        "m" | "mi" | "mib" | "mb" => 1 << 20,
        "g" | "gi" | "gib" | "gb" => 1 << 30,
        _ => return Err(bad()),
    };
    let bytes = number.checked_mul(factor).ok_or_else(bad)?;
    if (33_554_432..=8_589_934_592).contains(&bytes) {
        Ok(bytes)
    } else {
        Err("memory must be between 32Mi and 8Gi".to_owned())
    }
}

#[derive(Debug, Subcommand)]
pub enum CronCmd {
    /// Past runs of a cron service, newest first
    Runs {
        /// Service name
        name: String,
    },
    /// Run a cron service now
    Run {
        /// Service name
        name: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum LogStreamArg {
    Stdout,
    Stderr,
    System,
    Build,
}

impl LogStreamArg {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stdout => "stdout",
            Self::Stderr => "stderr",
            Self::System => "system",
            Self::Build => "build",
        }
    }
}

const EXEC_HELP: &str = "\
Examples:
  oxa exec web                                   a terminal
  oxa exec web -- php artisan migrate --force    one command
  oxa exec -i web -- psql < dump.sql             with input
  oxa exec -e PASSWORD web -- ./reset.sh         with the value that PASSWORD has here

The audit log keeps the command, but no variable's value and no input: passwords belong there.
On production a person approves the command first, and an API token gets no terminal.

The exit code is the command's own, 124 when --timeout has stopped it and 127 when the
container has no such program.";

#[derive(Debug, Args)]
#[command(after_help = EXEC_HELP)]
pub struct ExecArgs {
    /// Service to run it in [default: the only one]
    pub service: Option<String>,
    /// The program and its arguments; no shell reads them [default: a shell]
    #[arg(last = true)]
    pub command: Vec<String>,
    /// A variable for the command: NAME=VALUE, or NAME for the value that it has here (repeatable)
    // Checked by the command, because clap would print the value.
    #[arg(short = 'e', long = "var", value_name = "NAME[=VALUE]")]
    pub variables: Vec<String>,
    /// Pass on what comes in on stdin
    #[arg(short = 'i', long)]
    pub stdin: bool,
    /// No terminal, although this runs in one
    #[arg(short = 'T', long)]
    pub no_tty: bool,
    /// Stop the command after this long [default: 1m on production and with --json, else never]
    #[arg(long, value_name = "DURATION", value_parser = parse_time_limit)]
    pub timeout: Option<Duration>,
    /// Instance to run it in [default: the first that runs]
    #[arg(long, value_name = "ID", value_parser = parse_uuid)]
    pub instance: Option<String>,
    /// Wait until somebody has approved it, then run it [default on a terminal]
    #[arg(long, overrides_with = "no_wait")]
    pub wait: bool,
    /// Return at once when it needs an approval
    #[arg(long)]
    pub no_wait: bool,
    /// Run what a human has approved (sends X-Approval-Id)
    #[arg(long, value_name = "APPROVAL_ID", value_parser = parse_uuid)]
    pub approval: Option<String>,
}

const SANDBOX_HELP: &str = "\
Examples:
  oxa sandbox run -- python -c 'print(1)'
  oxa sandbox run --image node:24-slim --internet --source . -- sh -c 'npm ci && npm test'
  oxa sandbox run -f report.py -f data.csv --collect 'out/*' -- python report.py
  oxa sandbox run --port 8000 --source site -- python -m http.server 8000

It gets nothing of the project: no variable, no database, no service. Pass what it may know with -e.
Without --image it is Debian with Python, Node, git, curl and ripgrep.

The exit code is the command's own, 124 when its time was over, 127 when the sandbox has no such
program and 137 when it wanted more memory than there is.";

#[derive(Debug, Subcommand)]
pub enum SandboxCmd {
    /// Run a command in a sandbox made for it, or in one that is there
    Run(Box<SandboxRunArgs>),
    /// Sandboxes of the environment: those that live, and those of the last seven days
    #[command(visible_alias = "ls")]
    List(PageArgs),
    /// What a command that runs on (--port) has printed so far, and whether it still runs
    Logs {
        /// Sandbox id
        #[arg(value_parser = parse_uuid)]
        sandbox: String,
        /// Command id, as `sandbox run --port` has said it
        #[arg(value_parser = parse_uuid)]
        command: String,
    },
    /// End sandboxes now, with everything in them
    End {
        /// Sandbox ids
        #[arg(required = true, value_parser = parse_uuid)]
        sandboxes: Vec<String>,
    },
}

#[derive(Debug, Args)]
#[command(after_help = SANDBOX_HELP)]
pub struct SandboxRunArgs {
    /// The program and its arguments; no shell reads them
    #[arg(last = true, required = true)]
    pub command: Vec<String>,
    /// Any public image for linux/amd64, e.g. python:3.14-slim
    #[arg(long, value_name = "IMAGE")]
    pub image: Option<String>,
    /// Run it in a sandbox that is there (--keep, --port)
    #[arg(long = "in", value_name = "ID", value_parser = parse_uuid,
          conflicts_with_all = ["image", "memory", "cpus", "disk", "internet", "labels"])]
    pub sandbox: Option<String>,
    /// Copy a file in, under its own path or another one (repeatable; 6 MB together)
    #[arg(short = 'f', long = "file", value_name = "PATH[:PATH THERE]")]
    pub files: Vec<String>,
    /// Copy a directory in, without what .gitignore names (100 MB)
    #[arg(long, value_name = "DIR")]
    pub source: Option<PathBuf>,
    /// Bring these files back: * and ? within a name, ** over folders (repeatable; 8 MB together)
    #[arg(long, value_name = "PATTERN", conflicts_with = "port")]
    pub collect: Vec<String>,
    /// Where the files that come back go
    #[arg(long, value_name = "DIR", default_value = "sandbox-files")]
    pub into: PathBuf,
    /// A variable for the command: NAME=VALUE, or NAME for the value that it has here (repeatable)
    // Checked by the command, because clap would print the value.
    #[arg(short = 'e', long = "var", value_name = "NAME[=VALUE]")]
    pub variables: Vec<String>,
    /// Pass on what comes in on stdin (64 KB)
    #[arg(short = 'i', long, conflicts_with = "port")]
    pub stdin: bool,
    /// Where the command and all paths begin [default: /work]
    #[arg(long, value_name = "PATH")]
    pub folder: Option<String>,
    /// Stop the command after this long, 10m at most [default: 1m]
    #[arg(long, value_name = "DURATION", value_parser = parse_time_limit, conflicts_with = "port")]
    pub timeout: Option<Duration>,
    /// Keep the sandbox for so long afterwards, 24h at most [default: not at all, 15m with --port]
    #[arg(long, value_name = "DURATION", value_parser = parse_time_limit)]
    pub keep: Option<Duration>,
    /// Let the command run on, and print an address for this port of it
    #[arg(long, value_parser = clap::value_parser!(u16).range(1..))]
    pub port: Option<u16>,
    /// Ask it as localhost: for Next.js and webpack, whose development servers refuse other names
    #[arg(long, requires = "port")]
    pub as_localhost: bool,
    /// Let it reach the internet, for packages for example. Never the project
    #[arg(long)]
    pub internet: bool,
    /// Memory in MB, 128 to 8192 [default: 512]
    #[arg(long, value_name = "MB")]
    pub memory: Option<u64>,
    /// Processors, 0.25 to 4 [default: 1]
    #[arg(long, value_name = "N")]
    pub cpus: Option<f64>,
    /// Disk in MB, 256 to 10240 [default: 1024]
    #[arg(long, value_name = "MB")]
    pub disk: Option<u64>,
    /// A label for whoever looks for it later: NAME=VALUE (repeatable)
    #[arg(long = "label", value_name = "NAME=VALUE")]
    pub labels: Vec<String>,
}

#[derive(Debug, Args)]
pub struct LogsArgs {
    /// Only this service
    #[arg(long, value_name = "NAME")]
    pub service: Option<String>,
    /// Only this deployment (id or number)
    #[arg(long, value_name = "DEPLOYMENT")]
    pub deployment: Option<String>,
    /// Only this instance
    #[arg(long, value_name = "ID", value_parser = parse_uuid)]
    pub instance: Option<String>,
    /// Only this stream
    #[arg(long, value_enum)]
    pub stream: Option<LogStreamArg>,
    /// From this time: RFC 3339 or how long ago (10m, 2h)
    #[arg(long, value_name = "TIME")]
    pub since: Option<String>,
    /// Up to this time: RFC 3339 or how long ago
    #[arg(long, value_name = "TIME", conflicts_with = "follow")]
    pub until: Option<String>,
    /// Only lines that contain this text
    #[arg(long, value_name = "TEXT")]
    pub grep: Option<String>,
    /// Number of lines (the newest ones)
    #[arg(long, short = 'n', default_value_t = 200, value_parser = clap::value_parser!(u32).range(1..=100_000))]
    pub limit: u32,
    /// Keep printing new lines as they arrive (Ctrl-C stops)
    #[arg(long, short)]
    pub follow: bool,
    /// Stop when the stream ends instead of connecting again
    #[arg(long, hide = true, requires = "follow")]
    pub once: bool,
}

#[derive(Debug, Subcommand)]
pub enum DomainsCmd {
    /// Hostnames of the environment and their state
    #[command(visible_alias = "ls")]
    List,
    /// Add a custom domain to a service; prints the DNS records to create
    Add {
        /// Hostname, e.g. shop.example.com
        hostname: String,
        /// The service it serves
        #[arg(long, value_name = "NAME")]
        service: String,
        /// Redirect this hostname to another hostname of the same service
        #[arg(long, value_name = "HOSTNAME")]
        redirect_to: Option<String>,
    },
    /// One domain: state, DNS records and certificate
    #[command(visible_alias = "get")]
    Show {
        /// Hostname or domain id
        domain: String,
    },
    /// Check the DNS records now
    Verify {
        /// Hostname or domain id
        domain: String,
    },
    /// Remove a custom domain
    #[command(visible_alias = "rm")]
    Remove {
        /// Hostname or domain id
        domain: String,
        /// Do not ask for confirmation (required without a terminal)
        #[arg(long, short)]
        yes: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum MigrationsCmd {
    /// Which files are pending and which statements are destructive (changes nothing)
    Plan {
        /// Directory of the *.sql files [default: `[database] migrations` of oxarium.toml]
        #[arg(long, value_name = "PATH")]
        dir: Option<PathBuf>,
    },
    /// Apply the pending files in name order (shows the plan first)
    Apply {
        /// Directory of the *.sql files [default: `[database] migrations` of oxarium.toml]
        #[arg(long, value_name = "PATH")]
        dir: Option<PathBuf>,
        /// Do not ask for confirmation (required without a terminal)
        #[arg(long, short)]
        yes: bool,
    },
    /// Migrations already applied to the database
    #[command(visible_alias = "ls")]
    List,
}

const IMPORT_SECRETS: &str = "\
Secrets are never taken as arguments. The Supabase (or Biome) connection string comes from
OXA_SUPABASE_DATABASE_URL (OXA_BIOME_DATABASE_URL), a hidden prompt, or stdin; the Vercel token from
OXA_VERCEL_TOKEN, a hidden prompt, or stdin (only one of them can be piped).";

#[derive(Debug, Subcommand)]
pub enum ImportCmd {
    /// Import a Biome Aplikasi (users, balances, plans, history) into a new preview environment
    #[command(after_help = IMPORT_SECRETS)]
    Biome {
        /// The Aplikasi's reference prefix (gateway_clients.ref_prefix), e.g. SHOP
        #[arg(long, value_name = "PREFIX")]
        app: String,
        /// The workspace ledger that receives the balances [default: saldo]
        #[arg(long, value_name = "NAME")]
        ledger: Option<String>,
        /// Also import this Vercel project (id or name) in the same import
        #[arg(long, value_name = "PROJECT")]
        vercel: Option<String>,
        /// Vercel team id, with --vercel
        #[arg(long, value_name = "TEAM_ID", requires = "vercel")]
        vercel_team: Option<String>,
        #[command(flatten)]
        start: ImportStartArgs,
    },
    /// Import a Supabase database and its users into a new preview environment
    #[command(after_help = IMPORT_SECRETS)]
    Supabase {
        /// Also import this Vercel project (id or name) in the same import
        #[arg(long, value_name = "PROJECT")]
        vercel: Option<String>,
        /// Vercel team id, with --vercel
        #[arg(long, value_name = "TEAM_ID", requires = "vercel")]
        vercel_team: Option<String>,
        #[command(flatten)]
        start: ImportStartArgs,
    },
    /// Import a Vercel project's variables, domains and settings into a new preview environment
    #[command(after_help = IMPORT_SECRETS)]
    Vercel {
        /// Vercel project id or name
        #[arg(value_name = "PROJECT")]
        vercel_project: String,
        /// Vercel team id
        #[arg(long, value_name = "TEAM_ID")]
        team: Option<String>,
        /// Also import a Supabase database in the same import
        #[arg(long)]
        supabase: bool,
        #[command(flatten)]
        start: ImportStartArgs,
    },
    /// An import's state and report [default: the project's newest import]
    Status {
        /// Import id
        #[arg(value_name = "ID")]
        id: Option<String>,
        #[command(flatten)]
        wait: ImportWaitArgs,
    },
    /// Ask for the cutover into production; always held for a human's approval
    Cutover {
        /// Import id [default: the project's newest import]
        #[arg(value_name = "ID")]
        id: Option<String>,
        /// Leave the users' sessions behind: everybody signs in again
        #[arg(long)]
        no_sessions: bool,
    },
    /// Erase the connection to the source that a cutover keeps for up to 24 hours, for the users' sessions
    Disconnect {
        /// Import id [default: the project's newest import]
        #[arg(value_name = "ID")]
        id: Option<String>,
        /// Do not ask for confirmation (required without a terminal)
        #[arg(long, short)]
        yes: bool,
    },
    /// Cancel an open import (the preview environment stays)
    Cancel {
        /// Import id [default: the project's newest import]
        #[arg(value_name = "ID")]
        id: Option<String>,
        /// Do not ask for confirmation (required without a terminal)
        #[arg(long, short)]
        yes: bool,
    },
}

#[derive(Clone, Debug, Args)]
pub struct ImportStartArgs {
    /// PEM file of the CA that signed the database's certificate (Supabase's own CA)
    #[arg(long, value_name = "PATH")]
    pub ca_file: Option<PathBuf>,
    /// Agent mode: ask for the cutover approval by itself when the verification passes
    #[arg(long)]
    pub request_cutover: bool,
    #[command(flatten)]
    pub wait: ImportWaitArgs,
}

#[derive(Clone, Debug, Args)]
pub struct ImportWaitArgs {
    /// Follow the import until it is ready, waits for approval or ends [default: on a terminal when starting one]
    #[arg(long, overrides_with = "no_wait")]
    pub wait: bool,
    /// Do not follow the import
    #[arg(long)]
    pub no_wait: bool,
    /// Stop following after this long (the import goes on)
    #[arg(long, value_name = "DURATION", value_parser = parse_duration, default_value = "30m")]
    pub timeout: Duration,
    /// Time between checks
    #[arg(long, value_name = "DURATION", value_parser = parse_duration, default_value = "3s")]
    pub interval: Duration,
}

#[derive(Debug, Args)]
pub struct AgentsMdArgs {
    /// The file to write; the text outside the marker lines is kept
    #[arg(long, value_name = "PATH", default_value = "AGENTS.md")]
    pub file: PathBuf,
    /// Print the guide instead of writing the file
    #[arg(long)]
    pub stdout: bool,
}

#[derive(Debug, Args)]
pub struct InitArgs {
    /// Template name; without it the templates are listed
    #[arg(long, value_name = "NAME")]
    pub template: Option<String>,
    /// Directory to write into (created when missing)
    #[arg(value_name = "DIR", default_value = ".")]
    pub dir: PathBuf,
    /// Overwrite files that exist
    #[arg(long)]
    pub force: bool,
}

#[derive(Debug, Args)]
pub struct LinkArgs {
    /// Project id, slug or name (or --project; prompts on a terminal if absent)
    #[arg(value_name = "PROJECT")]
    pub target: Option<String>,
}

#[derive(Clone, Debug, Default, Args)]
pub struct PageArgs {
    /// Maximum number of items (fetches more pages as needed)
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=100_000))]
    pub limit: Option<u32>,
    /// Fetch every page
    #[arg(long, conflicts_with = "limit")]
    pub all: bool,
    /// Continue after the `next_cursor` of an earlier call
    #[arg(long, value_name = "CURSOR")]
    pub cursor: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum WorkspacesCmd {
    /// List workspaces visible to the token
    #[command(visible_alias = "ls")]
    List,
    /// Show a workspace [default: linked or only workspace]
    Get {
        /// Workspace id or slug (or --workspace)
        #[arg(value_name = "WORKSPACE")]
        target: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum ProjectsCmd {
    /// List projects of the workspace
    #[command(visible_alias = "ls")]
    List(PageArgs),
    /// Create a project (a production environment is created with it)
    Create {
        /// Project name
        name: String,
    },
    /// Show a project [default: linked project]
    Get {
        /// Project id, slug or name (or --project)
        #[arg(value_name = "PROJECT")]
        target: Option<String>,
    },
    /// Rename a project [default: linked project]
    Rename {
        /// New name
        new_name: String,
    },
    /// Delete a project and everything in it (asks for the name)
    #[command(visible_alias = "rm")]
    Delete {
        /// Project id, slug or name (or --project)
        #[arg(value_name = "PROJECT")]
        target: Option<String>,
        /// The project's exact name, to confirm without a prompt
        #[arg(long, value_name = "NAME")]
        confirm: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum EnvsCmd {
    /// List environments of the project (production first)
    #[command(visible_alias = "ls")]
    List,
    /// Create a preview environment
    Create {
        /// Name: lowercase letters, digits and dashes
        name: String,
    },
    /// Delete a preview environment and its variables
    #[command(visible_alias = "rm")]
    #[command(group(ArgGroup::new("which").required(true).args(["environment", "branch"])))]
    Delete {
        /// Environment name or id
        environment: Option<String>,
        /// The preview environment of this Git branch (as created by `deploy --preview`)
        #[arg(long, value_name = "BRANCH")]
        branch: Option<String>,
        /// Do not ask for confirmation (required without a terminal)
        #[arg(long, short)]
        yes: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum VarsCmd {
    /// List variable keys of an environment (values are never shown)
    #[command(visible_alias = "ls")]
    List,
    /// Create or replace a variable; the value is read from stdin or a hidden prompt
    Set {
        /// Key: letters, digits and _, not starting with a digit
        key: String,
        /// The value (visible in shell history and the process list; prefer stdin)
        #[arg(long, value_name = "VALUE", conflicts_with = "from_file")]
        value: Option<String>,
        /// Read the value from a file (used as is, including line breaks)
        #[arg(long, value_name = "PATH")]
        from_file: Option<PathBuf>,
    },
    /// Let builds see variables too, not only the app when it runs; their values stay
    Build {
        /// Variable keys
        #[arg(required = true, value_name = "KEY")]
        keys: Vec<String>,
        /// Builds no longer see them
        #[arg(long)]
        off: bool,
    },
    /// Delete a variable
    #[command(visible_aliases = ["rm", "delete"])]
    Unset {
        /// Variable key
        key: String,
        /// Do not ask for confirmation (required without a terminal)
        #[arg(long, short)]
        yes: bool,
    },
    /// Set every variable of a .env file ("-" reads stdin)
    Import {
        /// Path of the .env file
        file: PathBuf,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum AlertStatus {
    Firing,
    Resolved,
}

impl AlertStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Firing => "firing",
            Self::Resolved => "resolved",
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum AlertsCmd {
    /// List alerts: those that are firing first, then the newest
    #[command(visible_alias = "ls")]
    List {
        /// Only this status
        #[arg(long, value_enum)]
        status: Option<AlertStatus>,
        #[command(flatten)]
        page: PageArgs,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum ApprovalStatus {
    Pending,
    Approved,
    Rejected,
    Expired,
}

impl ApprovalStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
            Self::Expired => "expired",
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum ApprovalsCmd {
    /// List approval requests, newest first
    #[command(visible_alias = "ls")]
    List {
        /// Only this status
        #[arg(long, value_enum)]
        status: Option<ApprovalStatus>,
        #[command(flatten)]
        page: PageArgs,
    },
    /// Show one approval request
    Get {
        /// Approval id
        id: String,
    },
    /// Wait until a request is approved (exit 0), rejected (11) or expired (12)
    Wait {
        /// Approval id
        #[arg(value_parser = parse_uuid)]
        id: String,
        /// Give up after this long, still pending (exit 10)
        #[arg(long, value_name = "DURATION", value_parser = parse_duration, default_value = "10m")]
        timeout: Duration,
        /// Time between checks
        #[arg(long, value_name = "DURATION", value_parser = parse_duration, default_value = "3s")]
        interval: Duration,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum ActorType {
    Account,
    Token,
    System,
}

impl ActorType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Account => "account",
            Self::Token => "token",
            Self::System => "system",
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum AuditCmd {
    /// List audit events, newest first (filters by project only with --project)
    #[command(visible_alias = "ls")]
    List {
        /// Action prefix, e.g. `variable.` or `project.created`
        #[arg(long, value_name = "PREFIX")]
        action: Option<String>,
        /// Only events by this kind of actor
        #[arg(long, value_enum)]
        actor_type: Option<ActorType>,
        #[command(flatten)]
        page: PageArgs,
    },
}

#[derive(Debug, Subcommand)]
pub enum MembersCmd {
    /// List members of the workspace
    #[command(visible_alias = "ls")]
    List,
}

// ---------------------------------------------------------------- end users, sign-in, billing

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum EndUserStatus {
    Active,
    Banned,
}

impl EndUserStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Banned => "banned",
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum UsersCmd {
    /// List the people who use the project (or, with --workspace-wide, the whole workspace)
    #[command(visible_alias = "ls")]
    List {
        /// Every person of the workspace instead of the project's
        #[arg(long)]
        workspace_wide: bool,
        /// Prefix of the email or the name
        #[arg(long, value_name = "PREFIX")]
        search: Option<String>,
        /// Only active or banned people
        #[arg(long, value_enum)]
        status: Option<EndUserStatus>,
        /// Attribute name; with --value
        #[arg(long, value_name = "NAME", requires = "value")]
        attribute: Option<String>,
        /// Exact attribute value (as text); with --attribute
        #[arg(long, value_name = "VALUE", requires = "attribute")]
        value: Option<String>,
        #[command(flatten)]
        page: PageArgs,
    },
    /// One person: projects used, attributes, open sessions
    #[command(visible_alias = "get")]
    Show {
        /// User id or email
        user: String,
    },
    /// Ban a person from every project (--reason is required; a token's request waits for approval)
    Ban {
        /// User id or email
        user: String,
    },
    /// Lift a ban (a token's request waits for approval)
    Unban {
        /// User id or email
        user: String,
    },
    /// Sign the person out everywhere (sessions and refresh tokens)
    #[command(name = "sign-out")]
    SignOut {
        /// User id or email
        user: String,
    },
    /// Everything stored about the person, as JSON (human-only in the API)
    Export {
        /// User id or email
        user: String,
        /// Write to this file (created private to you) instead of stdout
        #[arg(long, value_name = "PATH")]
        out: Option<PathBuf>,
    },
    /// Erase the person from the whole workspace (human-only in the API; cannot be undone)
    #[command(visible_alias = "rm")]
    Delete {
        /// User id or email
        user: String,
        /// Do not ask for confirmation (required without a terminal)
        #[arg(long, short)]
        yes: bool,
    },
    /// Set attribute values: name=value (JSON when it parses, otherwise text); `name=` clears one
    Set {
        /// User id or email
        user: String,
        /// name=value pairs
        #[arg(required = true, value_name = "NAME=VALUE")]
        values: Vec<String>,
        /// Also write the project's own attributes (sends the project id)
        #[arg(long)]
        project_scope: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum AttributeKind {
    String,
    Number,
    Boolean,
    Enum,
    Date,
    Json,
}

impl AttributeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Number => "number",
            Self::Boolean => "boolean",
            Self::Enum => "enum",
            Self::Date => "date",
            Self::Json => "json",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum WritableBy {
    /// The app's backend (secret key)
    Backend,
    /// The person themselves
    User,
}

impl WritableBy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Backend => "backend",
            Self::User => "user",
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum AttributesCmd {
    /// Definitions the project sees (its own and the workspace's)
    #[command(visible_alias = "ls")]
    List {
        /// Only the workspace's definitions
        #[arg(long)]
        workspace_wide: bool,
    },
    /// Define an attribute of the project (or, with --workspace-wide, of the workspace)
    Define {
        /// Name: a-z, 0-9 and _, starting with a letter (max 40)
        name: String,
        #[arg(long = "type", value_enum, value_name = "TYPE")]
        kind: AttributeKind,
        /// Define it for the whole workspace (admin)
        #[arg(long)]
        workspace_wide: bool,
        /// Who may write values [default: backend]
        #[arg(long, value_enum)]
        writable_by: Option<WritableBy>,
        /// A project whose key (and users) may write it; repeatable [default: none]
        #[arg(long = "writer", value_name = "PROJECT", requires = "workspace_wide")]
        writers: Vec<String>,
        /// Put the value in the session token
        #[arg(long)]
        in_session: bool,
        /// Value a person has until one is written (JSON, e.g. '"free"' or 0)
        #[arg(long, value_name = "JSON")]
        default: Option<String>,
        /// Validation rules as a JSON object: options, min, max, max_length, pattern
        #[arg(long, value_name = "JSON")]
        rules: Option<String>,
    },
    /// Change who writes, which projects write, the session flag, the default or the rules of an attribute
    Update {
        /// Attribute name
        name: String,
        /// Look the name up among the workspace's definitions
        #[arg(long)]
        workspace_wide: bool,
        #[arg(long, value_enum)]
        writable_by: Option<WritableBy>,
        /// The projects that may write it, replacing the list; repeatable
        #[arg(long = "writer", value_name = "PROJECT", requires = "workspace_wide", conflicts_with = "no_writers")]
        writers: Vec<String>,
        /// No project may write it any more (people in the console still can)
        #[arg(long, requires = "workspace_wide")]
        no_writers: bool,
        /// Put the value in the session token
        #[arg(long, conflicts_with = "not_in_session")]
        in_session: bool,
        /// Stop putting the value in the session token
        #[arg(long)]
        not_in_session: bool,
        /// New default (JSON; null removes it)
        #[arg(long, value_name = "JSON")]
        default: Option<String>,
        /// New validation rules (JSON object)
        #[arg(long, value_name = "JSON")]
        rules: Option<String>,
    },
    /// Delete a definition and every stored value (human-only in the API)
    #[command(visible_alias = "rm")]
    Delete {
        /// Attribute name
        name: String,
        /// Look the name up among the workspace's definitions
        #[arg(long)]
        workspace_wide: bool,
        /// Do not ask for confirmation (required without a terminal)
        #[arg(long, short)]
        yes: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, ValueEnum)]
pub enum SignInMethod {
    Google,
    EmailCode,
    Password,
}

impl SignInMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Google => "google",
            Self::EmailCode => "email_code",
            Self::Password => "password",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum SignupMode {
    Open,
    InviteOnly,
}

impl SignupMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::InviteOnly => "invite_only",
        }
    }
}

const AUTH_SECRETS: &str = "\
Secrets are never taken as arguments. With --google-client-secret the secret comes from
OXA_GOOGLE_CLIENT_SECRET, a hidden prompt, or stdin; with --smtp-password the password from
OXA_SMTP_PASSWORD, a hidden prompt, or stdin (only one of them can be piped). Without the flag
the stored secret is kept.";

#[derive(Debug, Subcommand)]
pub enum AuthCmd {
    /// Sign-in settings of the workspace, and of the project when one is selected
    #[command(visible_alias = "get")]
    Show,
    /// Turn end-user sign-in on for the workspace (admin; human-only)
    Enable,
    /// Turn end-user sign-in off for the workspace (admin; human-only)
    Disable,
    /// Change the workspace's sign-in settings; everything not given is kept
    #[command(after_help = AUTH_SECRETS)]
    Configure(AuthConfigureArgs),
    /// Change the project's branding, methods turned off and redirect URIs
    Project(ProjectAuthArgs),
    /// New secret key for the environment's backend; the old one stays valid 24 hours
    #[command(name = "rotate-key")]
    RotateKey {
        /// Do not ask for confirmation (required without a terminal)
        #[arg(long, short)]
        yes: bool,
    },
}

#[derive(Debug, Default, Args)]
pub struct AuthConfigureArgs {
    /// Who may create an account
    #[arg(long, value_enum)]
    pub signup: Option<SignupMode>,
    /// Sign-in host slug (only while the workspace has no users)
    #[arg(long, value_name = "SLUG")]
    pub slug: Option<String>,
    /// Custom sign-in domain
    #[arg(long, value_name = "HOST", conflicts_with = "remove_custom_domain")]
    pub custom_domain: Option<String>,
    /// Go back to the platform's sign-in host
    #[arg(long)]
    pub remove_custom_domain: bool,
    /// Turn a sign-in method on (repeatable)
    #[arg(long, value_enum, value_name = "METHOD")]
    pub enable_method: Vec<SignInMethod>,
    /// Turn a sign-in method off (repeatable)
    #[arg(long, value_enum, value_name = "METHOD")]
    pub disable_method: Vec<SignInMethod>,
    /// Google OAuth client id
    #[arg(long, value_name = "ID")]
    pub google_client_id: Option<String>,
    /// Set a new Google client secret (read from the environment, a prompt or stdin)
    #[arg(long)]
    pub google_client_secret: bool,
    /// Sender address, e.g. 'Shop <login@shop.example>'
    #[arg(long, value_name = "FROM")]
    pub sender_from: Option<String>,
    #[arg(long, value_name = "HOST")]
    pub smtp_host: Option<String>,
    #[arg(long, value_name = "PORT", value_parser = parse_smtp_port)]
    pub smtp_port: Option<u16>,
    #[arg(long, value_name = "USER")]
    pub smtp_username: Option<String>,
    /// Set a new SMTP password (read from the environment, a prompt or stdin)
    #[arg(long)]
    pub smtp_password: bool,
    /// Send mail with the instance's sender again (drops the workspace's SMTP settings)
    #[arg(long, conflicts_with_all = ["sender_from", "smtp_host", "smtp_port", "smtp_username", "smtp_password"])]
    pub instance_sender: bool,
}

#[derive(Debug, Default, Args)]
pub struct ProjectAuthArgs {
    /// Hide a workspace method for this project (repeatable)
    #[arg(long, value_enum, value_name = "METHOD")]
    pub disable_method: Vec<SignInMethod>,
    /// Show a method again (repeatable)
    #[arg(long, value_enum, value_name = "METHOD")]
    pub enable_method: Vec<SignInMethod>,
    /// Name on the sign-in page
    #[arg(long, value_name = "NAME")]
    pub app_name: Option<String>,
    /// Accent color, #rrggbb
    #[arg(long, value_name = "COLOR")]
    pub accent: Option<String>,
    /// Register a redirect URI (exact match; repeatable)
    #[arg(long, value_name = "URI")]
    pub add_redirect_uri: Vec<String>,
    /// Remove a registered redirect URI (repeatable)
    #[arg(long, value_name = "URI")]
    pub remove_redirect_uri: Vec<String>,
}

fn parse_smtp_port(s: &str) -> Result<u16, String> {
    match s.parse::<u16>() {
        Ok(port @ (465 | 587 | 2525)) => Ok(port),
        _ => Err("expected 465, 587 or 2525".to_owned()),
    }
}

#[derive(Debug, Subcommand)]
pub enum DataApiCmd {
    /// State, address and key, and what the advisor finds in the environment [default: production]
    #[command(visible_alias = "get")]
    Show,
    /// What visitors and signed-in users reach in the environment; while it is off, what switching it on opens
    Objects,
    /// Ask to switch it on, in every environment (waits for an admin)
    Enable(DataApiSettingArgs),
    /// Ask to switch it off: every app that calls it stops (waits for an admin)
    Disable,
    /// Ask for other settings; everything not given is kept (waits for an admin)
    Configure(DataApiSettingArgs),
}

#[derive(Debug, Default, Args)]
pub struct DataApiSettingArgs {
    /// Exposed schema (repeatable; give all of them, the first answers when a request names none)
    #[arg(long, value_name = "NAME")]
    pub schema: Vec<String>,
    /// Whether the app's own server (DATABASE_URL) skips row level security; false where RLS keeps its customers apart
    #[arg(long, value_name = "true|false")]
    pub server_bypasses_rls: Option<bool>,
    /// Row level security at once for tables made by SQL and migrations
    #[arg(long, value_name = "true|false")]
    pub auto_rls: Option<bool>,
    /// Rows an answer has at most
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..=10_000))]
    pub max_rows: Option<u32>,
    /// Whether callers who are not signed in may ask for exact counts
    #[arg(long, value_name = "true|false")]
    pub anon_exact_count: Option<bool>,
    /// Realtime (/realtime/v1): messages between the app's users, and changes of the tables in the publication
    /// supabase_realtime. Whoever has the publishable key can then join any public channel, listen and send
    #[arg(long, value_name = "true|false")]
    pub realtime: Option<bool>,
    /// Realtime refuses public channels; the policies of realtime.messages say who may join a private one
    #[arg(long, value_name = "true|false")]
    pub realtime_private_only: Option<bool>,
    /// How long a request may take in the database when nobody is signed in, 1s to 60s (with a long limit a few
    /// visitors can hold all of the project's connections)
    #[arg(long, value_name = "DURATION", value_parser = parse_request_time)]
    pub anon_timeout: Option<Duration>,
    /// The same for a signed-in user
    #[arg(long, value_name = "DURATION", value_parser = parse_request_time)]
    pub user_timeout: Option<Duration>,
    /// The same with the secret key
    #[arg(long, value_name = "DURATION", value_parser = parse_request_time)]
    pub server_timeout: Option<Duration>,
}

fn parse_request_time(s: &str) -> Result<Duration, String> {
    let time = parse_duration(s)?;
    if (Duration::from_secs(1)..=Duration::from_secs(60)).contains(&time) {
        Ok(time)
    } else {
        Err("expected 1s to 60s, e.g. 5s or 2500ms".to_owned())
    }
}

#[derive(Debug, Subcommand)]
pub enum LedgerCmd {
    /// Ledgers of the workspace with their totals
    #[command(visible_alias = "ls")]
    List,
    /// One person's balance in every ledger (or in one)
    Balance {
        /// User id or email
        user: String,
        /// Only this ledger
        #[arg(long, value_name = "NAME")]
        ledger: Option<String>,
    },
    /// Balances of a ledger, largest first
    Balances {
        /// Ledger name
        ledger: String,
        #[command(flatten)]
        page: PageArgs,
    },
    /// Credit or debit a balance by hand (--reason is required; a token's request waits for approval)
    #[command(group(ArgGroup::new("direction").required(true).args(["credit", "debit"])))]
    Adjust {
        /// Ledger name
        ledger: String,
        /// User id or email
        user: String,
        /// Add this many of the ledger's smallest unit
        #[arg(long, value_name = "N", value_parser = clap::value_parser!(i64).range(1..=999_999_999_999))]
        credit: Option<i64>,
        /// Take this many of the ledger's smallest unit
        #[arg(long, value_name = "N", value_parser = clap::value_parser!(i64).range(1..=999_999_999_999))]
        debit: Option<i64>,
        /// Your own reference for the entry
        #[arg(long, value_name = "REF")]
        reference: Option<String>,
        /// Idempotency-Key (8-100 characters) [default: derived from the adjustment, so a retry applies once]
        #[arg(long, value_name = "KEY")]
        key: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum PaymentProvider {
    Manual,
    Midtrans,
    Xendit,
    Stripe,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum PaymentMode {
    Test,
    Live,
}

impl PaymentMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Test => "test",
            Self::Live => "live",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum PaymentMethod {
    Qris,
    VirtualAccount,
    Ewallet,
    Card,
    ManualTransfer,
}

impl PaymentMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Qris => "qris",
            Self::VirtualAccount => "virtual_account",
            Self::Ewallet => "ewallet",
            Self::Card => "card",
            Self::ManualTransfer => "manual_transfer",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum PaymentStatus {
    Pending,
    AwaitingReview,
    Paid,
    Failed,
    Expired,
    Refunded,
    PartiallyRefunded,
}

impl PaymentStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::AwaitingReview => "awaiting_review",
            Self::Paid => "paid",
            Self::Failed => "failed",
            Self::Expired => "expired",
            Self::Refunded => "refunded",
            Self::PartiallyRefunded => "partially_refunded",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum ProductKind {
    OneTime,
    Subscription,
    TopUp,
}

impl ProductKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OneTime => "one_time",
            Self::Subscription => "subscription",
            Self::TopUp => "top_up",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum BillingInterval {
    Month,
    Year,
}

impl BillingInterval {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Month => "month",
            Self::Year => "year",
        }
    }
}

const BILLING_SECRETS: &str = "\
Credentials are never taken as arguments: they come from OXA_<PROVIDER>_<FIELD>, e.g.
OXA_MIDTRANS_SERVER_KEY; OXA_XENDIT_SECRET_KEY and OXA_XENDIT_CALLBACK_TOKEN; OXA_STRIPE_API_KEY
and OXA_STRIPE_WEBHOOK_SECRET (optional). With none set, the stored credentials are kept.";

#[derive(Debug, Subcommand)]
pub enum BillingCmd {
    /// Payment connections of the project (its own and the ones in effect)
    Connections {
        /// The workspace's default connections instead
        #[arg(long)]
        workspace_wide: bool,
    },
    /// Configure a payment connection (a token's request waits for approval)
    #[command(after_help = BILLING_SECRETS)]
    Connect {
        #[arg(value_enum)]
        provider: PaymentProvider,
        #[arg(value_enum)]
        mode: PaymentMode,
        /// Payment methods to offer, comma-separated [default: what the provider supports]
        #[arg(long, value_enum, value_delimiter = ',', value_name = "METHOD")]
        methods: Vec<PaymentMethod>,
        /// Configure the workspace's default connection instead of the project's own
        #[arg(long)]
        workspace_wide: bool,
        /// Keep it configured but turned off
        #[arg(long)]
        disable: bool,
        /// manual: bank name customers pay into
        #[arg(long, value_name = "NAME", requires_all = ["bank_account", "bank_holder"])]
        bank_name: Option<String>,
        /// manual: account number
        #[arg(long, value_name = "NUMBER", requires = "bank_name")]
        bank_account: Option<String>,
        /// manual: account holder
        #[arg(long, value_name = "NAME", requires = "bank_name")]
        bank_holder: Option<String>,
    },
    /// Products and prices
    #[command(subcommand, visible_alias = "product")]
    Products(ProductsCmd),
    /// Payments, newest first
    Payments {
        #[arg(long, value_enum)]
        status: Option<PaymentStatus>,
        /// Prefix of the reference or the customer's email
        #[arg(long, value_name = "TEXT")]
        search: Option<String>,
        /// Only this person's payments (id or email)
        #[arg(long, value_name = "USER")]
        user: Option<String>,
        #[command(flatten)]
        page: PageArgs,
    },
    /// Send a payment's failed webhook deliveries again (the same event id)
    Redeliver {
        /// Payment id or reference
        payment: String,
        /// Every delivery of the payment, not only the failed ones
        #[arg(long)]
        all: bool,
    },
}

#[derive(Debug, Default, Args)]
pub struct ProductFields {
    #[arg(long, value_name = "TEXT")]
    pub description: Option<String>,
    /// Price in the currency's minor unit (IDR: 150000 = Rp150.000)
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(i64).range(1..=999_999_999_999))]
    pub amount: Option<i64>,
    /// subscription: billing interval
    #[arg(long, value_enum)]
    pub interval: Option<BillingInterval>,
    /// What hasAccess(user, …) checks once paid
    #[arg(long, value_name = "NAME")]
    pub entitlement: Option<String>,
    /// one_time: days of access [default: forever]
    #[arg(long, value_name = "DAYS", value_parser = clap::value_parser!(u32).range(1..))]
    pub access_days: Option<u32>,
    /// subscription: days of access after a failed renewal (0-7)
    #[arg(long, value_name = "DAYS", value_parser = clap::value_parser!(u32).range(0..=7))]
    pub grace_days: Option<u32>,
    /// top_up: JSON, e.g. '{"ledger":"credits","credit":100}'
    #[arg(long, value_name = "JSON")]
    pub top_up: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum ProductsCmd {
    /// Every product, archived ones included
    #[command(visible_alias = "ls")]
    List,
    /// Create a product (a token's request waits for approval)
    Create {
        /// What the SDK names, e.g. pro_monthly
        key: String,
        #[arg(long, value_enum)]
        kind: ProductKind,
        /// Display name
        #[arg(long, value_name = "NAME")]
        name: String,
        #[command(flatten)]
        fields: ProductFields,
    },
    /// Change a product; a new price makes a new price version
    Update {
        /// Product key
        key: String,
        /// Display name
        #[arg(long, value_name = "NAME")]
        name: Option<String>,
        #[command(flatten)]
        fields: ProductFields,
        /// Stop selling it (existing payments keep it)
        #[arg(long, conflicts_with = "unarchive")]
        archive: bool,
        /// Sell it again
        #[arg(long)]
        unarchive: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum AnalyticsRange {
    #[value(name = "24h")]
    Day,
    #[value(name = "7d")]
    Week,
    #[value(name = "30d")]
    Month,
    #[value(name = "90d")]
    Quarter,
}

impl AnalyticsRange {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Day => "24h",
            Self::Week => "7d",
            Self::Month => "30d",
            Self::Quarter => "90d",
        }
    }
}

#[derive(Debug, Args)]
pub struct AnalyticsArgs {
    /// Time range [default: 7d; the workspace summary: 30d, and only 7d or 30d]
    #[arg(long, value_enum)]
    pub range: Option<AnalyticsRange>,
    /// The workspace summary across its projects instead of the project's analytics
    #[arg(long)]
    pub workspace_wide: bool,
}

/// `10m`, `90s`, `1h30m`; a bare number is seconds.
pub fn parse_duration(s: &str) -> Result<Duration, String> {
    crate::timeutil::parse_duration(s)
}

/// A duration of at least a second.
fn parse_time_limit(s: &str) -> Result<Duration, String> {
    match parse_duration(s)? {
        limit if limit < Duration::from_secs(1) => Err("at least 1s".to_owned()),
        limit => Ok(limit),
    }
}

fn parse_uuid(s: &str) -> Result<String, String> {
    if crate::api::url::is_uuid(s) { Ok(s.to_owned()) } else { Err("expected a UUID".to_owned()) }
}

#[derive(Debug, Args)]
pub struct DbArgs {
    /// Use the workspace's shared Workspace DB instead of the environment's database (tokens: read-only)
    #[arg(long, global = true)]
    pub workspace_db: bool,
    #[command(subcommand)]
    pub command: DbCmd,
}

#[derive(Debug, Subcommand)]
pub enum DbCmd {
    /// List the project's databases (one per environment)
    #[command(visible_alias = "ls")]
    List,
    /// Status, size and quota, connections, connection details and backup window
    Info,
    /// Create the environment's database (writes DATABASE_URL and DATABASE_MIGRATION_URL)
    Create,
    /// Retained backups and the restore window
    Backups,
    /// Take a full backup now
    Backup,
    /// Restore in place to a point in time or a backup (asks for the database ref)
    Restore(RestoreArgs),
    /// New password for a role: its managed variable is updated, the old password stops working
    Rotate {
        /// Role whose password changes
        #[arg(long, value_enum)]
        role: RotateRole,
        /// Do not ask for confirmation (required without a terminal)
        #[arg(long, short)]
        yes: bool,
    },
    /// Extensions: list (default), add or remove
    #[command(visible_alias = "ext")]
    Extensions {
        #[command(subcommand)]
        command: Option<ExtensionsCmd>,
    },
    /// Schemas and tables, or the columns of one table
    Schema {
        /// `table` or `schema.table`: show its columns
        table: Option<String>,
    },
    /// Run one SQL statement (read-only unless --write)
    Query(QueryArgs),
    /// Temporary logins: list (default), create or revoke
    #[command(visible_alias = "session")]
    Sessions {
        #[command(subcommand)]
        command: Option<SessionsCmd>,
    },
    /// Forward 127.0.0.1:<port> to the database through the API, for psql and GUI tools
    Tunnel(TunnelArgs),
    /// The workspace's shared Workspace DB (read-only; admins manage it in the dashboard)
    #[command(subcommand)]
    Workspace(DbWorkspaceCmd),
}

#[derive(Debug, Args)]
#[command(group(ArgGroup::new("target").required(true).args(["time", "backup"])))]
pub struct RestoreArgs {
    /// Point in time: RFC 3339 (2026-12-11T10:00:00Z) or how long ago (10m, 2h)
    #[arg(long, value_name = "TIME")]
    pub time: Option<String>,
    /// A backup name from `db backups`
    #[arg(long, value_name = "NAME")]
    pub backup: Option<String>,
    /// The database ref, to confirm without a prompt
    #[arg(long, value_name = "REF")]
    pub confirm: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum RotateRole {
    App,
    Migration,
}

impl RotateRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::App => "app",
            Self::Migration => "migration",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum DbRole {
    /// Read-only (pg_read_all_data)
    Readonly,
    /// The application's role (DML)
    App,
    /// Owner of the schema (DDL)
    Migration,
}

impl DbRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Readonly => "readonly",
            Self::App => "app",
            Self::Migration => "migration",
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum ExtensionsCmd {
    /// Allowed extensions and whether each is installed
    #[command(visible_alias = "ls")]
    List,
    /// Install an allowed extension
    Add {
        /// Extension name, e.g. vector
        name: String,
    },
    /// Drop an extension (fails while objects depend on it)
    #[command(visible_alias = "rm")]
    Remove {
        /// Extension name
        name: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum QueryFormat {
    /// Aligned columns; control characters escaped
    Table,
    /// The API's result exactly as received
    Json,
    /// RFC 4180 with a header row; NULL is an empty field, '' is ""
    Csv,
    /// Tab-separated, PostgreSQL text escapes; NULL is \N
    Tsv,
}

#[derive(Debug, Args)]
pub struct QueryArgs {
    /// The statement (omit or "-" to read it from stdin)
    #[arg(value_name = "SQL")]
    pub sql: Option<String>,
    /// Read the statement from a file
    #[arg(long, short, value_name = "PATH", conflicts_with = "sql")]
    pub file: Option<PathBuf>,
    /// Allow writes: run as the migration role (production waits for approval)
    #[arg(long)]
    pub write: bool,
    /// Maximum rows returned, 1-5000 [API default: 500]
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..=5000))]
    pub max_rows: Option<u32>,
    /// Statement timeout, 100ms-60s [API default: 10s]
    #[arg(long, value_name = "DURATION", value_parser = parse_duration)]
    pub timeout: Option<Duration>,
    /// Output format [default: table on a terminal, tsv otherwise; json with --json]
    #[arg(long, short = 'o', value_enum)]
    pub format: Option<QueryFormat>,
    /// CSV only: write values that start with = + - @ as they are, without the
    /// leading ' that stops spreadsheets from running them as formulas
    #[arg(long)]
    pub csv_raw: bool,
    /// Retry a request a human approved (sends X-Approval-Id)
    #[arg(long, value_name = "APPROVAL_ID", value_parser = parse_uuid)]
    pub approval: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum SessionsCmd {
    /// Active temporary logins (no passwords)
    #[command(visible_alias = "ls")]
    List,
    /// Create a temporary login; its password is shown once
    Create {
        /// Role the login maps to
        #[arg(long, value_enum, default_value_t = DbRole::Readonly)]
        role: DbRole,
        /// Lifetime, 1m-8h [API default: 1h]
        #[arg(long, value_name = "DURATION", value_parser = parse_duration)]
        ttl: Option<Duration>,
        /// Retry a request a human approved (sends X-Approval-Id)
        #[arg(long, value_name = "APPROVAL_ID", value_parser = parse_uuid)]
        approval: Option<String>,
    },
    /// Revoke a temporary login and end its connections
    #[command(visible_alias = "rm")]
    Revoke {
        /// Session id (from `db sessions list`)
        #[arg(value_parser = parse_uuid)]
        id: String,
    },
}

#[derive(Debug, Args)]
pub struct TunnelArgs {
    /// Role of the temporary login
    #[arg(long, value_enum, default_value_t = DbRole::Readonly)]
    pub role: DbRole,
    /// Local port, on 127.0.0.1 only (0 picks a free port)
    #[arg(long, default_value_t = 54329)]
    pub port: u16,
    /// Lifetime of the temporary login, 1m-8h [API default: 1h]
    #[arg(long, value_name = "DURATION", value_parser = parse_duration)]
    pub ttl: Option<Duration>,
    /// Close a connection after this long without traffic (the API closes it after 30m)
    #[arg(long, value_name = "DURATION", value_parser = parse_duration, default_value = "30m")]
    pub idle_timeout: Duration,
    /// Keep the temporary login when the tunnel stops (it still expires)
    #[arg(long)]
    pub keep: bool,
    /// Retry a request a human approved (sends X-Approval-Id)
    #[arg(long, value_name = "APPROVAL_ID", value_parser = parse_uuid)]
    pub approval: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum DbWorkspaceCmd {
    /// The Workspace DB and each project's access to it
    Info,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum McpClient {
    /// Claude Code (`.mcp.json`)
    ClaudeCode,
    /// Cursor (`.cursor/mcp.json`)
    Cursor,
}

#[derive(Debug, Args)]
pub struct McpArgs {
    /// Print a configuration snippet for an MCP client instead of serving
    #[arg(long)]
    pub print_config: bool,
    /// Client to print the configuration for
    #[arg(long, value_enum, default_value_t = McpClient::ClaudeCode, requires = "print_config")]
    pub client: McpClient,
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;
    use clap::error::ErrorKind;

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from(std::iter::once("oxa").chain(args.iter().copied()))
    }

    #[test]
    fn definition_is_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn global_flags_anywhere() {
        let cli = parse(&["vars", "set", "API_KEY", "--env", "production", "--json", "--reason", "rotate"]).unwrap();
        assert!(cli.global.json);
        assert_eq!(cli.global.env.as_deref(), Some("production"));
        assert_eq!(cli.global.reason.as_deref(), Some("rotate"));
        assert!(
            matches!(cli.command, Command::Vars(VarsCmd::Set { ref key, value: None, from_file: None }) if key == "API_KEY")
        );
        let cli = parse(&["--project", "shop", "envs", "ls"]).unwrap();
        assert_eq!(cli.global.project.as_deref(), Some("shop"));
        assert!(matches!(cli.command, Command::Envs(EnvsCmd::List)));
    }

    #[test]
    fn positional_targets_do_not_shadow_global_flags() {
        let cli = parse(&["projects", "get", "--project", "shop"]).unwrap();
        assert_eq!(cli.global.project.as_deref(), Some("shop"));
        assert!(matches!(cli.command, Command::Projects(ProjectsCmd::Get { target: None })));
        let cli = parse(&["projects", "delete", "shop", "--project", "other", "--confirm", "shop"]).unwrap();
        assert!(matches!(cli.command, Command::Projects(ProjectsCmd::Delete { target: Some(_), confirm: Some(_) })));
        assert_eq!(
            parse(&["workspaces", "get", "--workspace", "acme"]).unwrap().global.workspace.as_deref(),
            Some("acme")
        );
        assert_eq!(parse(&["link", "--project", "shop"]).unwrap().global.project.as_deref(), Some("shop"));
    }

    #[test]
    fn aliases() {
        assert!(matches!(
            parse(&["var", "rm", "K", "-y"]).unwrap().command,
            Command::Vars(VarsCmd::Unset { yes: true, .. })
        ));
        assert!(matches!(parse(&["env", "list"]).unwrap().command, Command::Envs(EnvsCmd::List)));
        assert!(matches!(parse(&["ws", "ls"]).unwrap().command, Command::Workspaces(WorkspacesCmd::List)));
    }

    #[test]
    fn paging_flags() {
        let cli = parse(&["audit", "list", "--limit", "5", "--action", "variable.", "--actor-type", "token"]).unwrap();
        match cli.command {
            Command::Audit(AuditCmd::List { action, actor_type, page }) => {
                assert_eq!(action.as_deref(), Some("variable."));
                assert_eq!(actor_type, Some(ActorType::Token));
                assert_eq!(page.limit, Some(5));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            parse(&["projects", "list", "--all", "--limit", "3"]).unwrap_err().kind(),
            ErrorKind::ArgumentConflict
        );
        assert_eq!(parse(&["projects", "list", "--limit", "0"]).unwrap_err().kind(), ErrorKind::ValueValidation);
        assert!(parse(&["alerts", "list", "--status", "firing", "--all"]).is_ok());
        assert_eq!(parse(&["alerts", "list", "--status", "pending"]).unwrap_err().kind(), ErrorKind::InvalidValue);
        assert!(parse(&["approvals", "list", "--status", "pending", "--all"]).is_ok());
        assert_eq!(parse(&["approvals", "list", "--status", "maybe"]).unwrap_err().kind(), ErrorKind::InvalidValue);
    }

    #[test]
    fn app_commands() {
        let apps = |args: &[&str]| match parse(args).unwrap().command {
            Command::Apps(args) => args,
            other => panic!("{other:?}"),
        };
        assert!(apps(&["apps"]).cmd.is_none());
        let list = apps(&["apps", "uptime", "status", "--category", "monitoring"]);
        assert_eq!((list.search.len(), list.category.as_deref(), list.addons), (2, Some("monitoring"), false));
        // A flag in front of the subcommand does not make search words of it.
        let args = apps(&["apps", "--json", "install", "umami", "--set", "TZ=UTC", "--set", "A=b", "--check"]);
        let Some(AppsCmd::Install(install)) = args.cmd else { panic!("{args:?}") };
        assert_eq!((install.app.as_deref(), install.compose.answers.set.len()), (Some("umami"), 2));
        assert!(install.check);
        assert!(matches!(apps(&["app", "get"]).cmd, Some(AppsCmd::Show { app: None })));
        let args = apps(&["apps", "update", "-f", ".", "--web", "app:80", "--again"]);
        let Some(AppsCmd::Update(update)) = args.cmd else { panic!("{args:?}") };
        assert!(update.again && update.file.is_some() && update.compose.web.is_some());
        let args = parse(&["deploy", "--compose", ".", "--release", "app=make tables", "--release", "b="]);
        let Command::Deploy(deploy) = args.unwrap().command else { panic!("no deploy") };
        assert_eq!(deploy.compose.release, ["app=make tables", "b="]);

        let kind = |args: &[&str]| parse(args).unwrap_err().kind();
        assert_eq!(kind(&["apps", "install"]), ErrorKind::MissingRequiredArgument);
        assert_eq!(kind(&["apps", "install", "umami", "-f", "x.yml"]), ErrorKind::ArgumentConflict);
        assert_eq!(kind(&["apps", "update", "--web", "app:80"]), ErrorKind::MissingRequiredArgument);
        assert_eq!(kind(&["deploy", "--release", "app=make tables"]), ErrorKind::MissingRequiredArgument);
        assert_eq!(kind(&["deploy", "--compose", ".", "--build", "local"]), ErrorKind::ArgumentConflict);
        assert_eq!(kind(&["deploy", "--own-database", "db"]), ErrorKind::MissingRequiredArgument);
        assert_eq!(kind(&["deploy", "--compose", ".", "--empty-disks"]), ErrorKind::ArgumentConflict);
        assert!(parse(&["deploy", "--compose", ".", "--set", "A=b", "--own-database", "db", "--no-wait"]).is_ok());
        assert!(
            parse(&["deploy", "--from-git", "--compose", "compose.yaml", "--web", "app:80", "--set", "A=b"]).is_ok()
        );
        assert!(parse(&["deploy", "--from-git", "--without-backup"]).is_ok());
    }

    #[test]
    fn disk_commands() {
        let disks = |args: &[&str]| match parse(args).unwrap().command {
            Command::Disks(args) => args.cmd,
            other => panic!("{other:?}"),
        };
        assert!(disks(&["disks"]).is_none() && matches!(disks(&["disk", "list"]), Some(DisksCmd::List)));
        assert!(matches!(disks(&["disks", "backups"]), Some(DisksCmd::Backups)));
        assert!(matches!(disks(&["disks", "backup"]), Some(DisksCmd::Backup)));
        let restore = disks(&["disks", "restore", "b1", "--keep-version", "-y"]);
        assert!(matches!(restore, Some(DisksCmd::Restore(args)) if args.keep_version && args.yes && !args.undo));
        assert_eq!(parse(&["disks", "restore"]).unwrap_err().kind(), ErrorKind::MissingRequiredArgument);
    }

    #[test]
    fn addon_commands() {
        let addons = |args: &[&str]| match parse(args).unwrap().command {
            Command::Addons(args) => args.cmd,
            other => panic!("{other:?}"),
        };
        assert!(addons(&["addons"]).is_none() && matches!(addons(&["addon", "list"]), Some(AddonsCmd::List)));
        let args = ["addons", "add", "redis", "--name", "cache", "--set", "MEMORY=1gb", "--var", "REDIS_URL=CACHE_URL"];
        let Some(AddonsCmd::Add(add)) = addons(&[&args[..], &["--previews", "none", "--no-wait"]].concat()) else {
            panic!("no add")
        };
        assert_eq!((add.app.as_str(), add.name.as_deref(), add.answers.set.len()), ("redis", Some("cache"), 1));
        assert_eq!((add.var.len(), add.previews.map(AddonPreviews::as_str)), (1, Some("none")));
        assert!(!add.check && add.wait.no_wait);
        let Some(AddonsCmd::Set(set)) = addons(&["addons", "set", "redis", "MEMORY=1gb", "A=b"]) else {
            panic!("no set")
        };
        assert_eq!((set.name.as_str(), set.values.len()), ("redis", 2));
        assert!(matches!(addons(&["addons", "get", "redis"]), Some(AddonsCmd::Show { .. })));
        assert!(matches!(addons(&["addons", "rm", "redis", "-y"]), Some(AddonsCmd::Remove { yes: true, .. })));
        assert!(matches!(addons(&["addons", "recover", "redis"]), Some(AddonsCmd::Recover { .. })));
        assert!(matches!(addons(&["addons", "backups", "redis"]), Some(AddonsCmd::Backups { .. })));
        let Some(AddonsCmd::Restore { name, args }) = addons(&["addons", "restore", "redis", "b1", "--yes"]) else {
            panic!("no restore")
        };
        assert_eq!((name.as_str(), args.backup.as_deref(), args.yes), ("redis", Some("b1"), true));
        let undo = addons(&["addons", "restore", "redis", "--undo"]);
        assert!(matches!(undo, Some(AddonsCmd::Restore { args, .. }) if args.undo && args.backup.is_none()));

        let kind = |args: &[&str]| parse(args).unwrap_err().kind();
        assert_eq!(kind(&["addons", "add"]), ErrorKind::MissingRequiredArgument);
        assert_eq!(kind(&["addons", "add", "redis", "--previews", "all"]), ErrorKind::InvalidValue);
        assert_eq!(kind(&["addons", "set", "redis"]), ErrorKind::MissingRequiredArgument);
        assert_eq!(kind(&["addons", "rename", "redis"]), ErrorKind::MissingRequiredArgument);
        assert_eq!(kind(&["addons", "restore", "redis"]), ErrorKind::MissingRequiredArgument);
        assert_eq!(kind(&["addons", "restore", "redis", "b1", "--undo"]), ErrorKind::ArgumentConflict);
    }

    #[test]
    fn db_commands() {
        let cli =
            parse(&["db", "query", "select 1", "--format", "csv", "--max-rows", "10", "--timeout", "30s"]).unwrap();
        match cli.command {
            Command::Db(DbArgs { command: DbCmd::Query(q), workspace_db: false }) => {
                assert_eq!(q.sql.as_deref(), Some("select 1"));
                assert_eq!(q.format, Some(QueryFormat::Csv));
                assert_eq!(q.max_rows, Some(10));
                assert_eq!(q.timeout, Some(Duration::from_secs(30)));
                assert!(!q.write);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(parse(&["db", "query", "x", "--max-rows", "5001"]).unwrap_err().kind(), ErrorKind::ValueValidation);
        assert_eq!(parse(&["db", "query", "x", "--approval", "nope"]).unwrap_err().kind(), ErrorKind::ValueValidation);
        assert_eq!(parse(&["db", "query", "x", "--file", "f.sql"]).unwrap_err().kind(), ErrorKind::ArgumentConflict);
        assert!(matches!(
            parse(&["db", "--workspace-db", "info"]).unwrap().command,
            Command::Db(DbArgs { command: DbCmd::Info, workspace_db: true })
        ));
        assert!(matches!(
            parse(&["db", "info", "--workspace-db"]).unwrap().command,
            Command::Db(DbArgs { workspace_db: true, .. })
        ));
        // Restore needs exactly one target.
        assert_eq!(parse(&["db", "restore"]).unwrap_err().kind(), ErrorKind::MissingRequiredArgument);
        assert_eq!(
            parse(&["db", "restore", "--time", "10m", "--backup", "b"]).unwrap_err().kind(),
            ErrorKind::ArgumentConflict
        );
        assert!(parse(&["db", "restore", "--time", "10m", "--confirm", "k3x9p2m7q4r8tz"]).is_ok());
        assert!(matches!(
            parse(&["db", "sessions"]).unwrap().command,
            Command::Db(DbArgs { command: DbCmd::Sessions { command: None }, .. })
        ));
        assert!(matches!(
            parse(&["db", "ext", "add", "vector"]).unwrap().command,
            Command::Db(DbArgs { command: DbCmd::Extensions { command: Some(ExtensionsCmd::Add { .. }) }, .. })
        ));
        let cli = parse(&["db", "tunnel", "--role", "migration", "--port", "0", "--ttl", "2h"]).unwrap();
        match cli.command {
            Command::Db(DbArgs { command: DbCmd::Tunnel(t), .. }) => {
                assert_eq!((t.role, t.port, t.ttl), (DbRole::Migration, 0, Some(Duration::from_secs(7200))));
                assert_eq!(t.idle_timeout, Duration::from_secs(1800));
                assert!(!t.keep);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(parse(&["db", "rotate"]).unwrap_err().kind(), ErrorKind::MissingRequiredArgument);
        assert_eq!(parse(&["db", "rotate", "--role", "readonly"]).unwrap_err().kind(), ErrorKind::InvalidValue);
        let cli = parse(&["approvals", "wait", "0193b5e0-7c1a-7d2e-9f00-0123456789ab", "--timeout", "1h"]).unwrap();
        assert!(
            matches!(cli.command, Command::Approvals(ApprovalsCmd::Wait { timeout, .. }) if timeout == Duration::from_secs(3600))
        );
    }

    #[test]
    fn compute_commands() {
        let cli = parse(&[
            "deploy",
            "--image",
            "web=r/p/web@sha256:aa",
            "--image",
            "api=r/p/api@sha256:bb",
            "--no-wait",
            "--env",
            "staging",
        ])
        .unwrap();
        let Command::Deploy(args) = cli.command else { panic!() };
        assert_eq!(args.image.len(), 2);
        assert!(args.wait.no_wait && !args.wait.wait);
        assert_eq!(args.wait.timeout, Duration::from_secs(1800));
        assert_eq!(cli.global.env.as_deref(), Some("staging"));

        let Command::Deploy(args) =
            parse(&["deploy", "--build", "local", "--registry", "r.example:5000", "--preview", "feat/x", "--wait"])
                .unwrap()
                .command
        else {
            panic!()
        };
        assert_eq!((args.build, args.platform.as_str()), (Some(BuildMode::Local), "linux/amd64"));
        assert_eq!(args.preview.as_deref(), Some("feat/x"));
        assert!(args.wait.wait);
        assert!(parse(&["deploy", "--build", "local", "--image", "x@sha256:aa"]).is_err());
        assert!(parse(&["deploy", "--registry", "r"]).is_err(), "--registry is for --build local");
        assert!(parse(&["deploy", "--build", "remote"]).is_err());

        assert!(matches!(parse(&["rollback"]).unwrap().command, Command::Rollback { to: None, .. }));
        assert!(matches!(parse(&["rollback", "--to", "12"]).unwrap().command, Command::Rollback { to: Some(_), .. }));
        assert!(matches!(parse(&["promote", "12", "--to", "production"]).unwrap().command, Command::Promote { .. }));
        assert!(parse(&["promote"]).is_err());
        for ok in [
            &["deployments", "list", "--status", "ready"][..],
            &["deployments", "show", "12"],
            &["deployments", "cancel", "12"],
            &["deployments", "wait", "12", "--timeout", "5m"],
            &["deployments", "logs", "12"],
            &["services", "list"],
            &["services", "show", "web"],
            &["services", "create", "jobs", "--kind", "worker", "--root", "jobs"],
            &["services", "update", "jobs", "--config", "{}"],
            &["services", "delete", "jobs", "--confirm", "jobs"],
            &["services", "remove", "jobs", "-y"],
            &["services", "restart"],
            &["services", "restart", "web", "api"],
            &[
                "services",
                "scale",
                "web",
                "--replicas",
                "2",
                "--cpu",
                "500m",
                "--memory",
                "512Mi",
                "--sleep-after",
                "never",
                "--public",
                "false",
            ],
            &["cron", "runs", "nightly"],
            &["cron", "run", "nightly"],
            &["logs", "--service", "web", "--since", "10m", "--grep", "error", "-n", "50"],
            &["logs", "--follow", "--deployment", "12"],
            &["domains", "list"],
            &["domains", "add", "shop.example.com", "--service", "web"],
            &["domains", "show", "shop.example.com"],
            &["domains", "remove", "shop.example.com", "--yes"],
            &["migrations", "plan"],
            &["migrations", "apply", "--dir", "db/migrations", "--yes"],
            &["init", "--template", "nextjs", "shop"],
            &["init"],
            &["envs", "delete", "--branch", "feat/x", "--yes"],
        ] {
            assert!(parse(ok).is_ok(), "{ok:?}: {:?}", parse(ok).err().map(|e| e.to_string()));
        }
        for bad in [
            &["services", "scale", "web", "--replicas", "11"][..],
            &["services", "create", "jobs"],
            &["services", "create", "jobs", "--kind", "daemon"],
            &["logs", "--follow", "--until", "1m"],
            &["logs", "--stream", "all"],
            &["domains", "add", "shop.example.com"],
            &["envs", "delete"],
            &["envs", "delete", "pr-1", "--branch", "x"],
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn end_user_and_billing_commands() {
        for ok in [
            &["users", "list", "--workspace-wide", "--search", "ana", "--status", "active", "--all"][..],
            &["users", "show", "ana@example.com"],
            &["users", "ban", "ana@example.com", "--reason", "spam"],
            &["users", "sign-out", "u"],
            &["users", "export", "u", "--out", "ana.json"],
            &["users", "set", "u", "a=1", "b=", "--project-scope"],
            &["attributes", "define", "plan", "--type", "enum", "--writable-by", "user", "--in-session"],
            &["attributes", "update", "plan", "--not-in-session", "--default", "null"],
            &["attributes", "rm", "plan", "-y"],
            &[
                "attributes",
                "define",
                "plan",
                "--type",
                "string",
                "--workspace-wide",
                "--writer",
                "shop",
                "--writer",
                "blog",
            ],
            &["attributes", "update", "plan", "--workspace-wide", "--writer", "shop"],
            &["attributes", "update", "plan", "--workspace-wide", "--no-writers"],
            &["auth", "show"],
            &["auth", "configure", "--enable-method", "email-code", "--smtp-port", "587", "--smtp-password"],
            &["auth", "project", "--add-redirect-uri", "https://a/cb", "--app-name", "Shop"],
            &["auth", "rotate-key", "--yes"],
            &["ledger", "adjust", "credits", "u", "--debit", "5", "--reason", "x", "--key", "k1234567"],
            &["ledger", "balances", "credits", "--limit", "10"],
            &[
                "billing",
                "connect",
                "manual",
                "test",
                "--bank-name",
                "BCA",
                "--bank-account",
                "1",
                "--bank-holder",
                "A",
            ],
            &["billing", "products", "create", "pro", "--kind", "subscription", "--name", "Pro", "--amount", "1"],
            &["billing", "payments", "--status", "awaiting-review"],
            &["analytics", "--range", "24h"],
        ] {
            assert!(parse(ok).is_ok(), "{ok:?}: {:?}", parse(ok).err().map(|e| e.to_string()));
        }
        for bad in [
            &["users", "set", "u"][..],
            &["attributes", "define", "plan", "--type", "string", "--writer", "shop"],
            &["attributes", "update", "plan", "--writer", "shop"],
            &["attributes", "update", "plan", "--workspace-wide", "--writer", "shop", "--no-writers"],
            &["users", "list", "--value", "x"],
            &["ledger", "adjust", "credits", "u", "--reason", "x"],
            &["ledger", "adjust", "credits", "u", "--credit", "0"],
            &["auth", "configure", "--smtp-port", "25"],
            &["auth", "configure", "--instance-sender", "--smtp-host", "h"],
            &["attributes", "update", "plan", "--in-session", "--not-in-session"],
            &["billing", "connect", "manual", "test", "--bank-name", "BCA"],
            &["billing", "products", "update", "pro", "--archive", "--unarchive"],
            &["analytics", "--range", "1y"],
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn sizes_of_scale() {
        assert_eq!(parse_cpu("500m"), Ok(500));
        assert_eq!(parse_cpu("250"), Ok(250));
        assert_eq!(parse_cpu("0.5"), Ok(500));
        assert_eq!(parse_cpu("2"), Ok(2000));
        assert_eq!(parse_cpu("1.25"), Ok(1250));
        for bad in ["", "m", "10m", "5000m", "0.01", "8", "-1", "1e3", "half"] {
            assert!(parse_cpu(bad).is_err(), "{bad}");
        }
        assert_eq!(parse_memory("256Mi"), Ok(268_435_456));
        assert_eq!(parse_memory("1Gi"), Ok(1 << 30));
        assert_eq!(parse_memory("512M"), Ok(536_870_912));
        assert_eq!(parse_memory("67108864"), Ok(67_108_864));
        for bad in ["", "Mi", "1Ti", "16Mi", "9Gi", "1.5Gi", "-1Gi", "99999999999999999999Gi"] {
            assert!(parse_memory(bad).is_err(), "{bad}");
        }
        assert_eq!(parse_sleep("never"), Ok(SleepAfter(None)));
        assert_eq!(parse_sleep("5m"), Ok(SleepAfter(Some(300))));
        assert!(parse_sleep("soon").is_err());
    }

    #[test]
    fn usage_errors() {
        assert_eq!(parse(&[]).unwrap_err().kind(), ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand);
        assert_eq!(parse(&["vars", "set"]).unwrap_err().kind(), ErrorKind::MissingRequiredArgument);
        assert_eq!(
            parse(&["vars", "set", "K", "--value", "v", "--from-file", "f"]).unwrap_err().kind(),
            ErrorKind::ArgumentConflict
        );
        assert_eq!(parse(&["mcp", "--client", "cursor"]).unwrap_err().kind(), ErrorKind::MissingRequiredArgument);
        assert!(parse(&["mcp", "--print-config", "--client", "cursor"]).is_ok());
        assert_eq!(parse(&["frobnicate"]).unwrap_err().kind(), ErrorKind::InvalidSubcommand);
    }
}
