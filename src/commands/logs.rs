//! `logs`: the newest runtime log lines of an environment, or a live tail.

use std::time::Duration;

use serde_json::{Value, json};

use super::Ctx;
use super::deploy::{find_service, resolve_deployment, target};
use super::deployments::log_line;
use crate::api::Client;
use crate::api::compute::{LogQuery, MAX_LOG_LIMIT};
use crate::api::models::LogLine;
use crate::cli::LogsArgs;
use crate::deploy::sse::Events;
use crate::error::{Error, Exit, Result};
use crate::sanitize::display;
use crate::timeutil;

/// At most this many requests for one `logs` call (each scans a bounded range).
const MAX_REQUESTS: usize = 50;

pub fn run(ctx: &Ctx, args: LogsArgs) -> Result<Exit> {
    let now = timeutil::now_unix();
    let since = args.since.as_deref().map(|t| timeutil::point_in_time(t, now)).transpose().map_err(Error::usage)?;
    let until = args.until.as_deref().map(|t| timeutil::point_in_time(t, now)).transpose().map_err(Error::usage)?;
    let session = ctx.session()?;
    let client = &session.client;
    let (_, env) = target(ctx, &session)?;
    let service_id = match &args.service {
        Some(name) => Some(find_service(client, &env.id, name)?.service_id),
        None => None,
    };
    let deployment_id = match &args.deployment {
        Some(selector) => Some(resolve_deployment(client, &env.id, selector)?),
        None => None,
    };
    let filter = Filter {
        deployment_id: deployment_id.clone(),
        stream: args.stream.map(|s| s.as_str().to_owned()),
        grep: args.grep.clone(),
    };
    let query = LogQuery {
        service_id: service_id.clone(),
        deployment_id,
        instance_id: args.instance.clone(),
        stream: filter.stream.clone(),
        since,
        until,
        q: args.grep.clone(),
        direction: Some("backward".to_owned()),
        limit: None,
        cursor: None,
    };
    let recent = fetch(client, &env.id, query, args.limit)?;
    let with_service = service_id.is_none();
    if ctx.out.is_json() && !args.follow {
        ctx.out.json_value(&json!({ "data": recent.raw, "complete": recent.complete }));
        return Ok(Exit::Ok);
    }
    for (line, raw) in recent.lines.iter().zip(&recent.raw) {
        print(ctx, line, raw, with_service);
    }
    if !args.follow {
        if !recent.complete && !ctx.out.is_json() {
            ctx.out.note("The scan stopped before the whole time range was read; narrow it with --since / --until.");
        }
        return Ok(Exit::Ok);
    }
    let last_ts = recent.lines.last().map(|l| l.ts.clone()).unwrap_or_default();
    tail(ctx, client, &env.id, service_id.as_deref(), &args, &filter, with_service, last_ts)
}

struct Recent {
    /// Oldest first.
    lines: Vec<LogLine>,
    raw: Vec<Value>,
    complete: bool,
}

/// The newest `limit` lines that match, oldest first.
fn fetch(client: &Client, env_id: &str, mut query: LogQuery, limit: u32) -> Result<Recent> {
    let mut lines: Vec<LogLine> = Vec::new();
    let mut raw: Vec<Value> = Vec::new();
    let mut complete = true;
    for _ in 0..MAX_REQUESTS {
        let remaining = (limit as usize).saturating_sub(lines.len());
        if remaining == 0 {
            break;
        }
        query.limit = Some(u32::try_from(remaining).unwrap_or(MAX_LOG_LIMIT).min(MAX_LOG_LIMIT));
        let page = client.logs(env_id, &query)?;
        complete = page.value.complete;
        let data = page.raw.get("data").and_then(Value::as_array).cloned().unwrap_or_default();
        for (line, value) in page.value.data.into_iter().zip(data).take(remaining) {
            lines.push(line);
            raw.push(value);
        }
        match page.value.next_cursor {
            Some(cursor) => query.cursor = Some(cursor),
            None => break,
        }
    }
    // The API answers newest first when scanning backward.
    lines.reverse();
    raw.reverse();
    Ok(Recent { lines, raw, complete })
}

fn print(ctx: &Ctx, line: &LogLine, raw: &Value, with_service: bool) {
    if ctx.out.is_json() {
        // One object per line, so a consumer can read a tail as it grows.
        ctx.out.raw(&format!("{raw}\n"));
    } else {
        ctx.out.line(&log_line(line, with_service));
    }
}

/// What the live stream cannot filter on the server.
struct Filter {
    deployment_id: Option<String>,
    stream: Option<String>,
    grep: Option<String>,
}

impl Filter {
    fn matches(&self, line: &LogLine) -> bool {
        self.deployment_id.as_ref().is_none_or(|id| line.deployment_id.as_ref() == Some(id))
            && self.stream.as_ref().is_none_or(|s| &line.stream == s)
            // Case-insensitive, like `q` of the query.
            && self.grep.as_ref().is_none_or(|text| line.line.to_lowercase().contains(&text.to_lowercase()))
    }
}

/// Prints new lines until interrupted. A stream that ends or breaks is opened
/// again; an API error (not found, forbidden, too many streams) ends the tail.
#[allow(clippy::too_many_arguments)]
fn tail(
    ctx: &Ctx,
    client: &Client,
    env_id: &str,
    service_id: Option<&str>,
    args: &LogsArgs,
    filter: &Filter,
    with_service: bool,
    mut last_ts: String,
) -> Result<Exit> {
    let mut backoff = Duration::from_secs(1);
    loop {
        match client.log_stream(env_id, service_id, args.instance.as_deref()) {
            Ok(stream) => {
                for event in Events::new(stream) {
                    let Ok(event) = event else { break };
                    if event.event != "line" {
                        continue;
                    }
                    backoff = Duration::from_secs(1);
                    let Ok(raw) = serde_json::from_str::<Value>(&event.data) else { continue };
                    let Ok(line) = serde_json::from_value::<LogLine>(raw.clone()) else { continue };
                    // Lines already printed from the query are older than the last one.
                    if line.ts < last_ts || !filter.matches(&line) {
                        continue;
                    }
                    print(ctx, &line, &raw, with_service);
                    if line.ts > last_ts {
                        last_ts.clone_from(&line.ts);
                    }
                }
            }
            Err(err @ Error::Api(_)) => {
                return Err(err.with_hint_for(
                    "rate_limited",
                    "At most 4 live log streams per token and environment; close another `logs --follow`.",
                ));
            }
            Err(err) if args.once => return Err(err),
            Err(err) => {
                ctx.out.warn(&format!("the log stream failed ({}); connecting again", display(&err.to_string())));
            }
        }
        if args.once {
            return Ok(Exit::Ok);
        }
        std::thread::sleep(backoff);
        backoff = (backoff * 2).min(Duration::from_secs(15));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_filters() {
        let line: LogLine = serde_json::from_value(json!({"ts": "t", "stream": "stderr", "deployment_id": "d1",
                                                          "line": "Error: boom"}))
        .unwrap();
        let filter = |deployment: Option<&str>, stream: Option<&str>, grep: Option<&str>| Filter {
            deployment_id: deployment.map(str::to_owned),
            stream: stream.map(str::to_owned),
            grep: grep.map(str::to_owned),
        };
        assert!(filter(None, None, None).matches(&line));
        assert!(filter(Some("d1"), Some("stderr"), Some("boom")).matches(&line));
        assert!(!filter(Some("d2"), None, None).matches(&line));
        assert!(!filter(None, Some("stdout"), None).matches(&line));
        assert!(filter(None, None, Some("BOOM")).matches(&line), "like `q`, the text ignores case");
        assert!(!filter(None, None, Some("bang")).matches(&line));
    }
}
