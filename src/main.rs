//! Command-line client and MCP server for the platform API.
//!
//! Layout: `cli` (arguments) -> `commands` (thin handlers) -> `context`
//! (which workspace/project/environment) -> `api` (HTTP client and models)
//! -> `output` (JSON or human text). `mcp` exposes the same operations as MCP
//! tools over stdio, on the same client.

mod api;
mod apps;
mod brand;
mod cli;
mod commands;
mod config;
mod context;
mod deploy;
mod dotenv;
mod error;
mod identity;
mod mcp;
mod output;
mod prompt;
mod sandbox;
mod sanitize;
mod signals;
mod socket;
mod templates;
mod timeutil;
mod tls;

use std::process::ExitCode;

use clap::Parser;
use clap::error::ErrorKind;

use crate::error::{Error, Exit};
use crate::output::Output;

fn main() -> ExitCode {
    let cli = match cli::Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) => return usage_error(&err),
    };
    let out = Output::new(cli.global.json);
    match commands::run(cli, out) {
        Ok(exit) => exit.into(),
        Err(err) => {
            out.error(&err);
            err.exit().into()
        }
    }
}

/// Help and version exit 0; every other parse error is a usage error (2),
/// reported as problem+json on stderr when `--json` is among the arguments.
fn usage_error(err: &clap::Error) -> ExitCode {
    if matches!(err.kind(), ErrorKind::DisplayHelp | ErrorKind::DisplayVersion) {
        let _ = err.print();
        return Exit::Ok.into();
    }
    if std::env::args_os().any(|a| a == "--json") {
        let message = err.render().to_string();
        let first_line = message.lines().next().unwrap_or("invalid arguments").trim_start_matches("error: ");
        Output::new(true).error(&Error::usage(first_line));
    } else {
        let _ = err.print();
    }
    Exit::Usage.into()
}
