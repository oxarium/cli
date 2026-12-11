//! Command-line arguments (clap derive). Parsing only; behaviour is in `commands/`.

use std::path::PathBuf;
use std::time::Duration;

use clap::{ArgGroup, Args, Parser, Subcommand, ValueEnum};

use crate::brand;

const AFTER_HELP: &str = "\
Exit codes: 0 ok, 1 error, 2 usage, 3 unauthenticated/forbidden, 4 not found,
5 conflict/validation, 6 rate limited, 10 held for approval,
11 rejected, 12 expired (approvals wait).

Environment: OXA_TOKEN, OXA_API_URL override the stored login. NO_COLOR disables colors.";

#[derive(Debug, Parser)]
#[command(
    name = brand::BIN_NAME,
    version,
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
    /// Approval requests (deciding them is done by a human in the dashboard)
    #[command(subcommand, visible_alias = "approval")]
    Approvals(ApprovalsCmd),
    /// Audit log
    #[command(subcommand)]
    Audit(AuditCmd),
    /// Workspace members
    #[command(subcommand, visible_alias = "member")]
    Members(MembersCmd),
    /// Managed Postgres: one database per environment
    #[command(visible_aliases = ["database", "databases"])]
    Db(DbArgs),
    /// Run the MCP server on stdio (for Claude Code, Cursor, Codex)
    Mcp(McpArgs),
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
    Delete {
        /// Environment name or id
        environment: String,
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
        /// Key: A-Z, 0-9 and _, not starting with a digit
        key: String,
        /// The value (visible in shell history and the process list; prefer stdin)
        #[arg(long, value_name = "VALUE", conflicts_with = "from_file")]
        value: Option<String>,
        /// Read the value from a file (used as is, including line breaks)
        #[arg(long, value_name = "PATH")]
        from_file: Option<PathBuf>,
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

/// `10m`, `90s`, `1h30m`; a bare number is seconds.
pub fn parse_duration(s: &str) -> Result<Duration, String> {
    crate::timeutil::parse_duration(s)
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
        assert!(parse(&["approvals", "list", "--status", "pending", "--all"]).is_ok());
        assert_eq!(parse(&["approvals", "list", "--status", "maybe"]).unwrap_err().kind(), ErrorKind::InvalidValue);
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
