//! `db query`: one SQL statement through the API's console.

use crate::api::databases::{MAX_SQL_CHARS, MAX_TIMEOUT_MS, MIN_TIMEOUT_MS, QueryOutput, QueryRequest};
use crate::api::{Change, Client};
use crate::cli::{QueryArgs, QueryFormat};
use crate::commands::Ctx;
use crate::error::{Error, Exit, Result};
use crate::prompt;

use super::render;

/// What `db query` will send and how it prints, checked before any request.
pub struct Prepared {
    pub sql: String,
    pub read_only: bool,
    pub max_rows: Option<u32>,
    pub timeout_ms: Option<u32>,
    pub format: QueryFormat,
    pub csv_guard: bool,
    pub approval: Option<String>,
}

impl Prepared {
    pub fn request(&self) -> QueryRequest<'_> {
        QueryRequest { sql: &self.sql, read_only: self.read_only, max_rows: self.max_rows, timeout_ms: self.timeout_ms }
    }
}

/// Reads the statement and checks the options.
pub fn prepare(ctx: &Ctx, args: QueryArgs) -> Result<Prepared> {
    let format = match (ctx.out.is_json(), args.format) {
        (true, None | Some(QueryFormat::Json)) => QueryFormat::Json,
        (true, Some(_)) => return Err(Error::usage("--json prints the API's result as JSON; drop --json or --format")),
        (false, Some(format)) => format,
        (false, None) if ctx.out.stdout_is_tty() => QueryFormat::Table,
        (false, None) => QueryFormat::Tsv,
    };
    if args.csv_raw && format != QueryFormat::Csv {
        return Err(Error::usage("--csv-raw only applies to --format csv"));
    }
    let timeout_ms = match args.timeout {
        None => None,
        Some(t) => {
            let ms = u32::try_from(t.as_millis()).unwrap_or(u32::MAX);
            if !(MIN_TIMEOUT_MS..=MAX_TIMEOUT_MS).contains(&ms) {
                return Err(Error::usage(format!(
                    "--timeout must be between {MIN_TIMEOUT_MS}ms and {}s",
                    MAX_TIMEOUT_MS / 1000
                )));
            }
            Some(ms)
        }
    };
    let sql = read_sql(args.sql, args.file.as_deref())?;
    let prepared = Prepared {
        sql,
        read_only: !args.write,
        max_rows: args.max_rows,
        timeout_ms,
        format,
        csv_guard: !args.csv_raw,
        approval: args.approval,
    };
    prepared.request().validate()?;
    Ok(prepared)
}

/// The statement from the argument, `--file` or stdin (exactly as given: an
/// error position counts characters of this text).
fn read_sql(arg: Option<String>, file: Option<&std::path::Path>) -> Result<String> {
    // Up to 4 bytes per character.
    let limit = MAX_SQL_CHARS * 4;
    match (arg, file) {
        (Some(sql), _) if sql != "-" => Ok(sql),
        (_, Some(path)) => {
            let f = std::fs::File::open(path).map_err(|e| Error::io(&format!("cannot open {}", path.display()), &e))?;
            prompt::read_limited(f, limit, &path.display().to_string())
        }
        _ if prompt::stdin_is_tty() => Err(Error::usage("pass the statement as an argument, with --file, or on stdin")),
        _ => prompt::read_stdin(limit),
    }
}

/// Runs the statement and prints the result.
pub fn run(ctx: &Ctx, client: &Client, database_id: &str, q: &Prepared) -> Result<Exit> {
    let outcome = client.query(database_id, &q.request(), ctx.reason(), q.approval.as_deref()).map_err(|err| {
        let caret = match &err {
            Error::Api(api) if api.problem.code == "query_failed" => {
                api.position().and_then(|p| render::caret(&q.sql, p))
            }
            _ => None,
        };
        err.with_context(caret)
    })?;
    match outcome {
        Change::Held(approval) => {
            ctx.out.held(&approval);
            Ok(Exit::HeldForApproval)
        }
        Change::Applied(output) => {
            print(ctx, q, &output);
            Ok(Exit::Ok)
        }
    }
}

fn print(ctx: &Ctx, q: &Prepared, output: &QueryOutput) {
    let result = &output.result.value;
    let terminal = ctx.out.stdout_is_tty();
    match q.format {
        QueryFormat::Json => {
            // Exactly as received: numbers, escapes and key order untouched.
            ctx.out.raw(&String::from_utf8_lossy(&output.bytes));
            if !output.bytes.ends_with(b"\n") {
                ctx.out.raw("\n");
            }
            return;
        }
        QueryFormat::Table if result.columns.is_empty() => ctx.out.line(&crate::sanitize::display(&result.command_tag)),
        QueryFormat::Table => {
            let (text, shortened) = render::table(result, ctx.out.color_out());
            ctx.out.raw(&text);
            if shortened {
                ctx.out.note("Long values were shortened; --format json, csv or tsv prints them in full.");
            }
        }
        QueryFormat::Csv | QueryFormat::Tsv if result.columns.is_empty() => {}
        QueryFormat::Csv => ctx.out.raw(&render::csv(result, q.csv_guard, terminal)),
        QueryFormat::Tsv => ctx.out.raw(&render::tsv(result, terminal)),
    }
    let rows = format!("{} row(s), ", result.row_count);
    ctx.out.note(&format!("{}: {rows}{} ms", crate::sanitize::display(&result.command_tag), result.duration_ms));
    if result.truncated {
        ctx.out.warn(&format!(
            "the result was cut at {} rows (--max-rows, at most 5000) or 4 MiB; narrow the query or raise --max-rows",
            result.rows.len()
        ));
    }
}
