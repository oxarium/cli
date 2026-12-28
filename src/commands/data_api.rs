//! `data-api show|objects|enable|disable|configure`: the project's Data API (`contract/data-api.md`).
//!
//! It opens tables to browsers, so no token changes it by itself. The last three are requests, checked at once and held
//! until a workspace admin approves them in the dashboard (exit 10).

use std::time::Duration;

use serde_json::{Map, Value, json};

use super::{Ctx, Session};
use crate::api::Change;
use crate::cli::{DataApiCmd, DataApiSettingArgs};
use crate::context::ProjectRef;
use crate::error::{Error, Exit, Result};
use crate::output::{short_time, value_text};
use crate::sanitize::display;

/// What the API needs said when it is switched on for the first time.
const SERVER_HINT: &str = "Say whether the app's own server skips row level security: --server-bypasses-rls true (it goes \
     on seeing every row), or false when the project keeps its customers apart with RLS.";

pub fn run(ctx: &Ctx, cmd: DataApiCmd) -> Result<Exit> {
    let change = match &cmd {
        DataApiCmd::Show | DataApiCmd::Objects => None,
        DataApiCmd::Enable(args) => Some(change(Some(true), args)),
        DataApiCmd::Disable => Some(json!({ "enabled": false })),
        DataApiCmd::Configure(args) => Some(change(None, args)),
    };
    if change.as_ref().and_then(Value::as_object).is_some_and(Map::is_empty) {
        return Err(Error::usage("nothing to change; see `data-api configure --help`"));
    }
    let session = ctx.session()?;
    let project = session.resolver().project(ctx.global.project.as_deref(), ctx.global.workspace.as_deref())?;
    match (change, cmd) {
        (Some(change), _) => ask(ctx, &session, &project, &change),
        (None, DataApiCmd::Objects) => objects(ctx, &session, &project),
        (None, _) => show(ctx, &session, &project),
    }
}

/// The settings that were given; the API keeps the others.
fn change(enabled: Option<bool>, args: &DataApiSettingArgs) -> Value {
    let ms = |time: Option<Duration>| time.map(|t| json!(t.as_secs() * 1000 + u64::from(t.subsec_millis())));
    let given = [
        ("enabled", enabled.map(Value::from)),
        ("schemas", (!args.schema.is_empty()).then(|| json!(args.schema))),
        ("auto_rls", args.auto_rls.map(Value::from)),
        ("server_bypasses_rls", args.server_bypasses_rls.map(Value::from)),
        ("max_rows", args.max_rows.map(Value::from)),
        ("anon_exact_count", args.anon_exact_count.map(Value::from)),
        ("realtime", args.realtime.map(Value::from)),
        ("realtime_private_only", args.realtime_private_only.map(Value::from)),
        ("anon_timeout_ms", ms(args.anon_timeout)),
        ("user_timeout_ms", ms(args.user_timeout)),
        ("server_timeout_ms", ms(args.server_timeout)),
    ];
    Value::Object(given.into_iter().filter_map(|(k, v)| Some((k.to_owned(), v?))).collect())
}

/// Whether the API refused a first switch-on because nobody said what the app's server does.
pub fn asks_about_the_server(err: &Error) -> bool {
    matches!(err, Error::Api(api) if api.problem.errors.iter().any(|e| e.field == "server_bypasses_rls"))
}

fn ask(ctx: &Ctx, session: &Session, project: &ProjectRef, change: &Value) -> Result<Exit> {
    let asked = session.client.update_data_api(&project.id, change, ctx.reason()).map_err(|err| {
        if asks_about_the_server(&err) { err.with_hint_for("validation_failed", SERVER_HINT) } else { err }
    })?;
    match asked {
        Change::Held(approval) => {
            ctx.out.held(&approval);
            Ok(Exit::HeldForApproval)
        }
        Change::Applied(setting) => {
            ctx.show(&setting, |_| ctx.out.success("Nothing to change: the Data API is set like this already"));
            Ok(Exit::Ok)
        }
    }
}

/// One of the environments in the answer of the API: by name or id, else production.
pub fn environment<'a>(api: &'a Value, selector: Option<&str>) -> Result<&'a Value> {
    let all = api["environments"].as_array().map_or(&[][..], Vec::as_slice);
    let found = match selector {
        Some(sel) => all.iter().find(|e| e["name"] == sel || e["environment_id"] == sel),
        None => all.iter().find(|e| e["kind"] == "production"),
    };
    found.ok_or_else(|| {
        let names: Vec<&str> = all.iter().filter_map(|e| e["name"].as_str()).collect();
        let sel = selector.unwrap_or("production");
        Error::not_found(format!("environment {sel:?} not found (available: {})", names.join(", ")))
    })
}

/// The id of an environment in the answer.
pub fn id(environment: &Value) -> Result<&str> {
    environment["environment_id"].as_str().ok_or_else(|| Error::invalid_response("an environment without an id"))
}

/// `--env`, else the link's environment when the link is for this project.
fn selected<'a>(ctx: &'a Ctx, session: &'a Session, project: &ProjectRef) -> Option<&'a str> {
    let linked = session.linked.as_ref().map(|l| &l.link).filter(|l| l.project_id == project.id);
    ctx.global.env.as_deref().or_else(|| linked.and_then(|l| l.environment.as_deref()))
}

fn show(ctx: &Ctx, session: &Session, project: &ProjectRef) -> Result<Exit> {
    let api = session.client.data_api(&project.id)?;
    let env = environment(&api.raw, selected(ctx, session, project))?;
    let advice = if env["state"] == "no_database" {
        json!([])
    } else {
        session.client.data_api_advice(&project.id, id(env)?)?.raw["data"].clone()
    };
    if ctx.out.is_json() {
        ctx.out.json_value(&json!({ "data_api": api.raw, "environment": env["name"], "advice": advice }));
        return Ok(Exit::Ok);
    }
    ctx.out.fields(&setting_fields(&api.raw));
    ctx.out.line("");
    let rows: Vec<Vec<String>> = api.raw["environments"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|e| ["name", "state", "url", "state_reason"].iter().map(|key| value_text(&e[*key])).collect())
        .collect();
    ctx.out.table(&["environment", "state", "address", "why"], &rows);
    let name = display(env["name"].as_str().unwrap_or(""));
    ctx.out.line("");
    match advice.as_array().map_or(&[][..], Vec::as_slice) {
        [] => ctx.out.line(&format!("Nothing found in {name}")),
        found => {
            ctx.out.line(&format!("Found in {name}:"));
            for finding in found {
                for line in finding_lines(finding) {
                    ctx.out.line(&display(&line));
                }
            }
        }
    }
    Ok(Exit::Ok)
}

fn setting_fields(v: &Value) -> Vec<(&'static str, String)> {
    let on = |v: &Value| if v == true { "on" } else { "off" }.to_owned();
    let state = match (v["enabled"] == true, v["enabled_at"].as_str()) {
        (true, Some(at)) => format!("on since {} UTC, by {}", short_time(at), value_text(&v["enabled_by"]["name"])),
        (enabled, _) => on(&json!(enabled)),
    };
    let server = match v["server_bypasses_rls"].as_bool() {
        Some(true) => "skips RLS",
        Some(false) => "obeys RLS",
        None => "not decided yet",
    };
    let mut fields = vec![
        ("Data API", state),
        ("Key", format!("{} (publishable)", value_text(&v["publishable_key"]))),
        ("Schemas", value_text(&v["schemas"])),
        ("App's server", server.to_owned()),
        ("Auto RLS", on(&v["auto_rls"])),
        ("Rows a request", value_text(&v["max_rows"])),
        ("Visitors' counts", if v["anon_exact_count"] == true { "exact" } else { "estimated" }.to_owned()),
    ];
    // A server from before these two says nothing of them.
    if v["realtime"].is_boolean() {
        let only = v["realtime"] == true && v["realtime_private_only"] == true;
        fields.push(("Realtime", if only { "on, private channels only".to_owned() } else { on(&v["realtime"]) }));
    }
    if let (Some(anon), Some(user), Some(server)) =
        (v["anon_timeout_ms"].as_u64(), v["user_timeout_ms"].as_u64(), v["server_timeout_ms"].as_u64())
    {
        let limits = format!("{} visitors, {} users, {} secret key", seconds(anon), seconds(user), seconds(server));
        fields.push(("Time a request", limits));
    }
    fields
}

/// 2500 is `2.5s`.
fn seconds(ms: u64) -> String {
    let text = format!("{}.{:03}", ms / 1000, ms % 1000);
    format!("{}s", text.trim_end_matches('0').trim_end_matches('.'))
}

/// `error  public.orders  policy "own" (owner): policy column without index`, and its SQL below.
fn finding_lines(finding: &Value) -> Vec<String> {
    let text = |key: &str| finding[key].as_str().unwrap_or("");
    let mut line = format!("{:<7}  {}.{}", text("level"), text("schema"), text("object"));
    if let Some(policy) = finding["policy"].as_str() {
        line.push_str(&format!("  policy {policy:?}"));
    }
    if let Some(column) = finding["column"].as_str() {
        line.push_str(&format!("  column {column}"));
    }
    line.push_str(&format!(": {}", text("rule").replace('_', " ")));
    let fix = text("fix").lines().map(|sql| format!("         {sql}"));
    std::iter::once(line).chain(fix).collect()
}

fn objects(ctx: &Ctx, session: &Session, project: &ProjectRef) -> Result<Exit> {
    let api = session.client.data_api(&project.id)?;
    let env = environment(&api.raw, selected(ctx, session, project))?;
    let list = session.client.data_api_objects(&project.id, id(env)?)?;
    ctx.show(&list, |v| {
        if api.raw["enabled"] != true {
            ctx.out.note("The Data API is off. This is what switching it on opens.");
        }
        let all = v["data"].as_array().map_or(&[][..], Vec::as_slice);
        // A server from before Realtime says nothing of it.
        let realtime = all.iter().any(|o| o["realtime"].is_boolean());
        let mut head = vec!["object", "kind", "state", "visitors", "users", "realtime", "why"];
        let mut rows: Vec<Vec<String>> = all.iter().map(object_row).collect();
        if !realtime {
            head.remove(REALTIME_AT);
            rows.iter_mut().for_each(|row| drop(row.remove(REALTIME_AT)));
        }
        ctx.out.table(&head, &rows);
        if v["truncated"] == true {
            ctx.out.note(&format!("Only the first {} are listed.", rows.len()));
        }
    });
    Ok(Exit::Ok)
}

/// The column of [`object_row`] that says whether a table's changes are told.
const REALTIME_AT: usize = 5;

fn object_row(o: &Value) -> Vec<String> {
    let words = |v: &Value| value_text(v).replace('_', " ");
    let arguments = o["signature"].as_str().map(|s| format!("({s})")).unwrap_or_default();
    vec![
        format!("{}.{}{arguments}", value_text(&o["schema"]), value_text(&o["name"])),
        words(&o["kind"]),
        words(&o["state"]),
        value_text(&o["anon"]),
        value_text(&o["authenticated"]),
        o["realtime"].as_bool().map_or("", |on| if on { "on" } else { "off" }).to_owned(),
        words(&o["reason"]),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_was_given_is_asked_for() {
        assert_eq!(change(None, &DataApiSettingArgs::default()), json!({}));
        assert_eq!(change(Some(true), &DataApiSettingArgs::default()), json!({"enabled": true}));
        let args = DataApiSettingArgs {
            schema: vec!["public".into(), "api".into()],
            server_bypasses_rls: Some(false),
            anon_timeout: Some(Duration::from_millis(2500)),
            ..DataApiSettingArgs::default()
        };
        assert_eq!(
            change(None, &args),
            json!({"schemas": ["public", "api"], "server_bypasses_rls": false, "anon_timeout_ms": 2500})
        );
    }

    #[test]
    fn an_environment_by_name_or_id_else_production() {
        let api = json!({"environments": [
            {"environment_id": "e2", "name": "fix-login", "kind": "preview"},
            {"environment_id": "e1", "name": "production", "kind": "production"}]});
        assert_eq!(id(environment(&api, None).unwrap()).unwrap(), "e1");
        assert_eq!(id(environment(&api, Some("fix-login")).unwrap()).unwrap(), "e2");
        assert_eq!(id(environment(&api, Some("e1")).unwrap()).unwrap(), "e1");
        let missing = environment(&api, Some("staging")).unwrap_err().to_string();
        assert!(missing.contains("fix-login, production"), "{missing}");
    }

    #[test]
    fn a_time_limit_in_seconds() {
        let written: Vec<String> = [1000, 2500, 3050, 60_000].map(seconds).to_vec();
        assert_eq!(written, ["1s", "2.5s", "3.05s", "60s"]);
    }

    #[test]
    fn a_finding_names_its_place_and_its_sql() {
        let finding = json!({"rule": "policy_column_without_index", "level": "info", "schema": "public",
                             "object": "notes", "policy": "own", "column": "owner",
                             "fix": "CREATE INDEX CONCURRENTLY ON public.notes (owner);"});
        assert_eq!(
            finding_lines(&finding),
            [
                "info     public.notes  policy \"own\"  column owner: policy column without index",
                "         CREATE INDEX CONCURRENTLY ON public.notes (owner);"
            ]
        );
        let bare = json!({"rule": "table_without_rls", "level": "info", "schema": "public", "object": "logs",
                          "policy": null, "column": null, "fix": null});
        assert_eq!(finding_lines(&bare), ["info     public.logs: table without rls"]);
    }
}
