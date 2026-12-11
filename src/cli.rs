//! Command-line arguments (clap derive). Parsing only; behaviour is in `commands/`.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};

use crate::brand;

const AFTER_HELP: &str = "\
Exit codes: 0 ok, 1 error, 2 usage, 3 unauthenticated/forbidden, 4 not found,
5 conflict/validation, 6 rate limited, 10 held for approval.

Environment: PAAS_TOKEN, PAAS_API_URL override the stored login. NO_COLOR disables colors.";

#[derive(Debug, Parser)]
#[command(
    name = brand::BIN_NAME,
    version,
    about = "Operate the platform from a terminal or an AI agent",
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

    /// API base URL [env: PAAS_API_URL]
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
    /// Link this directory to a project (writes .paas/project.json)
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
        Cli::try_parse_from(std::iter::once("paas").chain(args.iter().copied()))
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
