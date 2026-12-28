//! `oxa mcp`: the MCP server on stdio, and `--print-config`.
//!
//! The server uses the same credentials as the CLI (`OXA_TOKEN` /
//! `OXA_API_URL` or the credentials file) and the link file of its working
//! directory. stdout carries only JSON-RPC; nothing else is printed there.

mod addons;
mod analytics;
mod app_backups;
mod apps;
pub mod billing;
mod compute;
mod data_api;
mod exec;
mod imports;
mod sandboxes;
mod server;
mod tools;

use std::time::Duration;

use rmcp::ServiceExt;
use serde_json::{Value, json};

use crate::brand;
use crate::cli::{McpArgs, McpClient};
use crate::commands::{Ctx, find_link};
use crate::config;
use crate::error::{ClientCode, Error, Exit, Result};

pub fn run(ctx: &Ctx, args: &McpArgs) -> Result<Exit> {
    if args.print_config {
        print_config(ctx, args.client);
        return Ok(Exit::Ok);
    }
    let g = &ctx.global;
    if g.workspace.is_some() || g.project.is_some() || g.env.is_some() || g.reason.is_some() {
        return Err(Error::usage(
            "`mcp` takes the project and environment from tool arguments or the directory's link \
             (`oxa link`), and the reason from each tool call; drop --workspace/--project/--env/--reason",
        ));
    }
    let client = config::resolve(ctx.global.api_url.as_deref()).and_then(|s| s.client().map(|c| (s, c)));
    if let Err(err) = &client {
        // Keep serving: every tool reports the problem so the agent can tell its user.
        ctx.out.warn(&format!("{err}; tools will fail until this is fixed"));
    }
    let linked = find_link().unwrap_or_else(|err| {
        ctx.out.warn(&format!("ignoring the link file: {err}"));
        None
    });
    let backend = tools::Backend::new(client, linked);

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| Error::io("cannot start the async runtime", &e))?;
    let result = runtime.block_on(async {
        let service = server::Server::new(backend)
            .serve(rmcp::transport::stdio())
            .await
            .map_err(|e| Error::client(ClientCode::Io, format!("MCP initialization failed: {e}")))?;
        service.waiting().await.map_err(|e| Error::client(ClientCode::Io, format!("MCP server stopped: {e}")))?;
        Ok::<(), Error>(())
    });
    runtime.shutdown_timeout(Duration::from_secs(1));
    result.map(|()| Exit::Ok)
}

fn print_config(ctx: &Ctx, client: McpClient) {
    let command = std::env::current_exe()
        .ok()
        .and_then(|p| p.canonicalize().ok())
        .map_or_else(|| brand::BIN_NAME.to_owned(), |p| p.display().to_string());
    ctx.out.json_value(&config_snippet(client, &command));
    if !ctx.out.is_json() {
        let token = brand::env_var("TOKEN");
        let url = brand::env_var("API_URL");
        match client {
            McpClient::ClaudeCode => ctx.out.note(&format!(
                "Save as .mcp.json in your project to add {} to Claude Code, or run:\n  claude mcp add --scope user {} -- {command} mcp\n\
                 {token} and {url} are read from your environment; leave them unset to use `{} login`.",
                brand::PRODUCT_NAME,
                brand::MCP_SERVER_NAME,
                brand::BIN_NAME
            )),
            McpClient::Cursor => ctx.out.note(&format!(
                "Save as .cursor/mcp.json in your project (or ~/.cursor/mcp.json).\n\
                 {token} and {url} are read from your environment; leave them unset to use `{} login`.",
                brand::BIN_NAME
            )),
        }
    }
}

/// The `mcpServers` entry: command, args and environment variable references (never values).
pub fn config_snippet(client: McpClient, command: &str) -> Value {
    let reference = |name: &str| match client {
        // Claude Code expands ${VAR:-default}; an empty value falls back to the credentials file.
        McpClient::ClaudeCode => format!("${{{name}:-}}"),
        McpClient::Cursor => format!("${{env:{name}}}"),
    };
    let token = brand::env_var("TOKEN");
    let url = brand::env_var("API_URL");
    let mut server = json!({
        "command": command,
        "args": ["mcp"],
        "env": { url.clone(): reference(&url), token.clone(): reference(&token) },
    });
    if client == McpClient::ClaudeCode
        && let Value::Object(map) = &mut server
    {
        map.insert("type".to_owned(), json!("stdio"));
    }
    json!({ "mcpServers": { brand::MCP_SERVER_NAME: server } })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snippets_reference_env_vars_only() {
        let claude = config_snippet(McpClient::ClaudeCode, "/usr/local/bin/oxa");
        let server = &claude["mcpServers"]["oxarium"];
        assert_eq!(server["type"], "stdio");
        assert_eq!(server["command"], "/usr/local/bin/oxa");
        assert_eq!(server["args"], json!(["mcp"]));
        assert_eq!(server["env"]["OXA_TOKEN"], "${OXA_TOKEN:-}");
        assert_eq!(server["env"]["OXA_API_URL"], "${OXA_API_URL:-}");

        let cursor = config_snippet(McpClient::Cursor, "oxa");
        let server = &cursor["mcpServers"]["oxarium"];
        assert!(server.get("type").is_none());
        assert_eq!(server["env"]["OXA_TOKEN"], "${env:OXA_TOKEN}");
    }
}
