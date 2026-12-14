//! `import supabase|vercel|status|cutover|cancel` (`contract/migration.md`).
//!
//! An import writes into a new preview environment; production changes only
//! at the cutover, which the API always holds for a human's approval. The
//! source secrets (Supabase connection string, Vercel token) are read from
//! the environment, a hidden prompt or stdin, never from an argument (shell
//! history, process list), and are never printed: they go into the request
//! body and nowhere else.

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::Value;

use super::Ctx;
use crate::api::imports::{BiomeSource, Import, ImportRequest, SupabaseSource, VercelSource};
use crate::api::models::Approval;
use crate::api::{Client, Json, Secret};
use crate::brand;
use crate::cli::{ImportCmd, ImportStartArgs, ImportWaitArgs};
use crate::error::{Error, Exit, Result};
use crate::output::short_time;
use crate::prompt;
use crate::sanitize::display;

/// Environment variables (after the brand prefix) the secrets may come from.
pub const SUPABASE_URL_ENV: &str = "SUPABASE_DATABASE_URL";
pub const BIOME_URL_ENV: &str = "BIOME_DATABASE_URL";
pub const VERCEL_TOKEN_ENV: &str = "VERCEL_TOKEN";
/// The contract's limits.
const DATABASE_URL_MAX: usize = 2000;
const CA_MAX_BYTES: usize = 16 * 1024;
/// Entries of one list shown in the report before "… and N more".
const LIST_SHOWN: usize = 20;

pub fn run(ctx: &Ctx, cmd: ImportCmd) -> Result<Exit> {
    match cmd {
        ImportCmd::Supabase { vercel, vercel_team, start } => {
            let target = vercel.map(|project| (project, vercel_team));
            begin(ctx, Some(DbSource::Supabase), target, &start)
        }
        ImportCmd::Biome { app, ledger, vercel, vercel_team, start } => {
            check_app(&app)?;
            if let Some(ledger) = &ledger {
                check_ledger(ledger)?;
            }
            let target = vercel.map(|project| (project, vercel_team));
            begin(ctx, Some(DbSource::Biome { app, ledger }), target, &start)
        }
        ImportCmd::Vercel { vercel_project, team, supabase, start } => {
            begin(ctx, supabase.then_some(DbSource::Supabase), Some((vercel_project, team)), &start)
        }
        ImportCmd::Status { id, wait } => {
            let session = ctx.session()?;
            let import = find(ctx, &session, id.as_deref())?;
            if wait.wait && !wait.no_wait {
                return follow(ctx, &session.client, import, &wait);
            }
            ctx.show(&import, |i| show(ctx, i));
            Ok(Exit::Ok)
        }
        ImportCmd::Cutover { id } => {
            let session = ctx.session()?;
            let import_id = match id {
                Some(id) => id,
                None => find(ctx, &session, None)?.value.id,
            };
            let approval = session.client.request_cutover(&import_id, ctx.reason()).map_err(|e| {
                e.with_hint_for(
                    "import_not_ready",
                    format!(
                        "Only a `ready` import can be cut over: `{bin} import status {id}` shows its state \
                         (awaiting_approval: an approval is already pending; ended imports cannot).",
                        bin = brand::BIN_NAME,
                        id = display(&import_id)
                    ),
                )
                .with_hint_for(
                    "auth_disabled",
                    "The import has users: turn on end-user sign-in for the workspace (dashboard), then ask again.",
                )
            })?;
            held(ctx, &import_id, &approval);
            Ok(Exit::HeldForApproval)
        }
        ImportCmd::Cancel { id, yes } => {
            let session = ctx.session()?;
            let import = find(ctx, &session, id.as_deref())?;
            if !yes {
                if !prompt::interactive() {
                    return Err(Error::usage("pass --yes to cancel without a prompt"));
                }
                let question =
                    format!("Cancel import {} ({})?", display(&import.value.id), display(&import.value.state));
                if !prompt::confirm(&question)? {
                    return Err(Error::usage("not canceled"));
                }
            }
            let canceled = session.client.cancel_import(&import.value.id, ctx.reason())?;
            ctx.show(&canceled, |i| {
                ctx.out.success(&format!("Canceled import {}; the preview environment stays", display(&i.id)));
            });
            Ok(Exit::Ok)
        }
    }
}

/// The import given, or the project's newest.
fn find(ctx: &Ctx, session: &super::Session, id: Option<&str>) -> Result<Json<Import>> {
    match id {
        Some(id) => session.client.import(id),
        None => {
            let project = session.resolver().project(ctx.global.project.as_deref(), ctx.global.workspace.as_deref())?;
            session.client.latest_import(&project.id)
        }
    }
}

// ---------------------------------------------------------------- starting

/// The one database source of an import.
enum DbSource {
    Supabase,
    Biome { app: String, ledger: Option<String> },
}

/// `^[A-Z][A-Z0-9]{1,7}$` (the contract).
fn check_app(app: &str) -> Result<()> {
    let mut chars = app.chars();
    let ok = (2..=8).contains(&app.len())
        && chars.next().is_some_and(|c| c.is_ascii_uppercase())
        && chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit());
    if ok {
        Ok(())
    } else {
        Err(Error::usage(format!("--app {app:?}: 2-8 capitals and digits, starting with a capital")))
    }
}

/// `^[a-z][a-z0-9_]{0,29}$` (the contract).
fn check_ledger(ledger: &str) -> Result<()> {
    let mut chars = ledger.chars();
    let ok = (1..=30).contains(&ledger.len())
        && chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if ok { Ok(()) } else { Err(Error::usage(format!("--ledger {ledger:?}: lowercase letters, digits and _"))) }
}

fn begin(
    ctx: &Ctx,
    db: Option<DbSource>,
    vercel: Option<(String, Option<String>)>,
    start: &ImportStartArgs,
) -> Result<Exit> {
    // Everything local is checked, and every secret read, before a request.
    if let Some((project, team)) = &vercel {
        check_name("Vercel project", project)?;
        if let Some(team) = team {
            check_name("Vercel team id", team)?;
        }
    }
    let ca_certificate = match (&start.ca_file, db.is_some()) {
        (Some(_), false) => return Err(Error::usage("--ca-file is for a Supabase or Biome import")),
        (Some(path), true) => Some(read_ca(path)?),
        (None, _) => None,
    };
    let mut stdin_free = true;
    let (mut supabase, mut biome) = (None, None);
    match db {
        Some(DbSource::Supabase) => {
            let url = read_secret(SUPABASE_URL_ENV, "Supabase connection string", &mut stdin_free)?;
            check_database_url(url.expose())?;
            supabase = Some(SupabaseSource { database_url: url, ca_certificate });
        }
        Some(DbSource::Biome { app, ledger }) => {
            let url = read_secret(BIOME_URL_ENV, "Biome database connection string", &mut stdin_free)?;
            check_database_url(url.expose())?;
            biome = Some(BiomeSource { database_url: url, ca_certificate, app, ledger });
        }
        None => {}
    }
    let vercel = match vercel {
        Some((project, team_id)) => {
            let token = read_secret(VERCEL_TOKEN_ENV, "Vercel token", &mut stdin_free)?;
            check_vercel_token(token.expose())?;
            Some(VercelSource { token, project, team_id })
        }
        None => None,
    };
    let request = ImportRequest { biome, supabase, vercel, request_cutover: start.request_cutover };

    let session = ctx.session()?;
    let project = session.resolver().project(ctx.global.project.as_deref(), ctx.global.workspace.as_deref())?;
    let created = session.client.create_import(&project.id, &request, ctx.reason()).map_err(|e| {
        e.with_hint_for(
            "import_in_progress",
            format!(
                "The project has an open import: `{bin} import status` shows it; `{bin} import cancel` ends it.",
                bin = brand::BIN_NAME
            ),
        )
        .with_hint_for("preview_limit", "Delete a preview environment (`oxa envs delete NAME`) and try again.")
    })?;
    drop(request);
    if !ctx.out.is_json() {
        let i = &created.value;
        ctx.out.line(&format!(
            "import {} created into preview environment {}",
            display(&i.id),
            display(i.preview_environment_id.as_deref().unwrap_or("(none)"))
        ));
    }
    let wait = &start.wait;
    let follow_it = !wait.no_wait && (wait.wait || (ctx.out.stdout_is_tty() && !ctx.out.is_json()));
    if follow_it && !created.value.is_settled() {
        return follow(ctx, &session.client, created, wait);
    }
    if !created.value.is_settled() {
        if ctx.out.is_json() {
            ctx.out.json_value(&created.raw);
        } else {
            ctx.out.line(&format!("state      {}", display(&created.value.state)));
            ctx.out.note(&format!(
                "Follow it with `{} import status {} --wait`.",
                brand::BIN_NAME,
                display(&created.value.id)
            ));
        }
        return Ok(Exit::Ok);
    }
    Ok(conclude(ctx, &created))
}

/// A secret from `OXA_<env>`, a hidden prompt on a terminal, or stdin (once).
fn read_secret(env: &str, what: &str, stdin_free: &mut bool) -> Result<Secret> {
    if let Some(value) = brand::env_value(env) {
        return Ok(Secret::new(value.trim().to_owned()));
    }
    if prompt::stdin_is_tty() {
        return prompt::secret(&format!("{what} (input hidden): ")).map(|v| Secret::new(v.trim().to_owned()));
    }
    if !*stdin_free {
        return Err(Error::usage(format!(
            "stdin already carried the other secret; set {} for the {what}",
            brand::env_var(env)
        )));
    }
    *stdin_free = false;
    let value = prompt::strip_one_newline(prompt::read_stdin(DATABASE_URL_MAX + 2)?);
    Ok(Secret::new(value.trim().to_owned()))
}

fn check_name(what: &str, value: &str) -> Result<()> {
    let ok = !value.is_empty()
        && value.len() <= 100
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if ok { Ok(()) } else { Err(Error::invalid(format!("{what} must be 1-100 characters of A-Z a-z 0-9 . _ -"))) }
}

/// Never echoes the value: it holds a password.
fn check_database_url(url: &str) -> Result<()> {
    let fail = |why: &str| Err(Error::invalid(format!("the Supabase connection string {why} (it is not shown here)")));
    if url.is_empty() {
        return fail("is empty");
    }
    if url.len() > DATABASE_URL_MAX {
        return fail("is longer than 2000 characters");
    }
    let Some(rest) = url.strip_prefix("postgresql://").or_else(|| url.strip_prefix("postgres://")) else {
        return fail("must start with postgresql:// or postgres://");
    };
    let authority = rest.split(['/', '?']).next().unwrap_or_default();
    match authority.rsplit_once('@') {
        Some((userinfo, host)) if userinfo.contains(':') && !host.is_empty() => Ok(()),
        _ => fail("needs a user, a password and a host (postgresql://user:password@host:5432/postgres)"),
    }
}

fn check_vercel_token(token: &str) -> Result<()> {
    let ok = (8..=256).contains(&token.len())
        && token.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if ok {
        Ok(())
    } else {
        Err(Error::invalid("the Vercel token must be 8-256 characters of A-Z a-z 0-9 . _ - (it is not shown here)"))
    }
}

fn read_ca(path: &Path) -> Result<String> {
    let file = std::fs::File::open(path).map_err(|e| Error::io(&format!("cannot open {}", path.display()), &e))?;
    let pem = prompt::read_limited(file, CA_MAX_BYTES, &path.display().to_string())?;
    if !pem.contains("-----BEGIN CERTIFICATE-----") {
        return Err(Error::invalid(format!("{} holds no PEM certificate", path.display())));
    }
    Ok(pem)
}

// ---------------------------------------------------------------- following

/// Polls the import until it is settled or `timeout` passes. Network errors
/// are retried (reads only); API errors end the wait.
fn follow(ctx: &Ctx, client: &Client, first: Json<Import>, wait: &ImportWaitArgs) -> Result<Exit> {
    let interval = wait.interval.max(Duration::from_millis(50));
    let start = Instant::now();
    let human = !ctx.out.is_json();
    let id = first.value.id.clone();
    let mut current = first;
    let mut last_state = String::new();
    loop {
        if human && current.value.state != last_state {
            ctx.out.note(&format!("{}: {}", display(&id), display(&current.value.state)));
            last_state.clone_from(&current.value.state);
        }
        if current.value.is_settled() {
            return Ok(conclude(ctx, &current));
        }
        if start.elapsed() + interval > wait.timeout {
            if human {
                show(ctx, &current.value);
                ctx.out.warn(&format!(
                    "import {} is still {} after {}; it goes on. `{} import status {} --wait` follows it again",
                    display(&id),
                    display(&current.value.state),
                    crate::timeutil::format_duration(wait.timeout),
                    brand::BIN_NAME,
                    display(&id)
                ));
            } else {
                ctx.out.json_value(&current.raw);
            }
            return Ok(Exit::Error);
        }
        std::thread::sleep(interval);
        current = match client.import(&id) {
            Ok(import) => import,
            Err(err @ Error::Api(_)) => return Err(err),
            Err(err) => {
                ctx.out.warn(&format!("checking the import failed ({}); trying again", display(&err.to_string())));
                current
            }
        };
    }
}

/// Prints a settled import and picks the exit code: 0 ready or completed,
/// 10 waiting for approval, 1 failed, canceled or expired.
fn conclude(ctx: &Ctx, import: &Json<Import>) -> Exit {
    let exit = match import.value.state.as_str() {
        "ready" | "completed" => Exit::Ok,
        "awaiting_approval" => Exit::HeldForApproval,
        _ if import.value.has_ended() => Exit::Error,
        _ => Exit::Ok,
    };
    if ctx.out.is_json() {
        ctx.out.json_value(&import.raw);
    } else {
        show(ctx, &import.value);
    }
    exit
}

// ---------------------------------------------------------------- output

/// The import and its report, then what to do next.
fn show(ctx: &Ctx, import: &Import) {
    for line in report_lines(import) {
        // Report text comes from the source database and from Vercel: untrusted.
        ctx.out.line(&display(&line));
    }
    match next_step(import) {
        Next::Note(text) => ctx.out.note(&text),
        Next::Warn(text) => ctx.out.warn(&text),
        Next::Done(text) => ctx.out.success(&text),
    }
}

pub enum Next {
    Note(String),
    Warn(String),
    Done(String),
}

/// What the person or agent should do now, in words.
pub fn next_step(import: &Import) -> Next {
    let bin = brand::BIN_NAME;
    let id = display(&import.id);
    let error = import.error.as_ref().map(|e| format!("{}: {}", e.code, e.message));
    match import.state.as_str() {
        "queued" | "importing" | "verifying" => {
            Next::Note(format!("The import is running; `{bin} import status {id} --wait` follows it."))
        }
        "ready" => {
            let passed = import.verification_passed().unwrap_or(false);
            let mut text = String::new();
            if let Some(error) = &error {
                text.push_str(&format!("Last attempt: {}. ", display(error)));
            }
            if import.request_cutover && !passed {
                text.push_str("Agent mode did not ask for the cutover: the verification failed (see above). ");
            }
            text.push_str(&format!(
                "Production is unchanged. Check the preview, then `{bin} import cutover {id}` asks for the cutover \
                 (a workspace owner or admin approves it in the dashboard)."
            ));
            if error.is_some() || (import.request_cutover && !passed) { Next::Warn(text) } else { Next::Note(text) }
        }
        "awaiting_approval" => Next::Warn(format!(
            "NOT cut over yet: the cutover waits for approval {approval}. Production is unchanged until a workspace \
             owner or admin approves it in the dashboard; the cutover then runs as a job. `{bin} approvals wait \
             {approval}` waits for the decision, `{bin} import status {id} --wait` follows the cutover.",
            approval = display(import.approval_id.as_deref().unwrap_or("(not reported)"))
        )),
        "cutover_queued" | "cutting_over" => Next::Note(format!(
            "The cutover was approved and is writing production; `{bin} import status {id} --wait` follows it."
        )),
        "completed" => Next::Done(format!("Import {id} completed: production has the imported data.")),
        "failed" => Next::Warn(format!(
            "The import failed ({}). Production is unchanged; the preview environment stays.",
            display(error.as_deref().unwrap_or("no reason given"))
        )),
        "canceled" => Next::Warn(format!("Import {id} was canceled; the preview environment stays.")),
        "expired" => Next::Warn(format!(
            "Import {id} expired (not cut over within 7 days of ready); start a new one to import again."
        )),
        other => Next::Note(format!("State {}.", display(other))),
    }
}

/// The cutover approval: never a success, it waits for a person.
fn held(ctx: &Ctx, import_id: &str, approval: &Json<Approval>) {
    if ctx.out.is_json() {
        ctx.out.json_value(&approval.raw);
        return;
    }
    let a = &approval.value;
    ctx.out.line(&format!(
        "held cutover of import {} into {}/{} is waiting for approval",
        display(import_id),
        display(&a.resource.project_name),
        display(&a.resource.environment_name)
    ));
    if let Some(detail) = &a.resource.detail {
        ctx.out.line(&format!("detail       {}", display(detail)));
    }
    ctx.out.line(&format!("approval id  {}", display(&a.id)));
    ctx.out.line(&format!("expires      {}", short_time(&a.expires_at)));
    ctx.out.note(&format!(
        "Nothing was written to production yet. A workspace owner or admin must approve it in the dashboard; \
         the cutover then runs as a job. `{bin} approvals wait {approval}` waits for the decision, \
         `{bin} import status {id} --wait` follows the cutover.",
        bin = brand::BIN_NAME,
        approval = display(&a.id),
        id = display(import_id)
    ));
}

/// The report in lines (unescaped; the CLI escapes them, the MCP tools
/// return them as JSON strings). Lists are cut at [`LIST_SHOWN`] entries.
pub fn report_lines(import: &Import) -> Vec<String> {
    let mut out = vec![
        format!("import       {}", import.id),
        format!("state        {}", import.state),
        format!("sources      {}", import.sources.join(", ")),
    ];
    if let Some(preview) = &import.preview_environment_id {
        out.push(format!("preview      {preview}"));
    }
    if let Some(approval) = &import.approval_id {
        out.push(format!("approval     {approval}"));
    }
    if let Some(e) = &import.error {
        out.push(format!("error        {}: {}", e.code, e.message));
    }
    if let Some(expires) = import.expires_at.as_deref().filter(|_| !import.has_ended()) {
        out.push(format!("expires      {}", short_time(expires)));
    }
    let r = &import.report;
    if let Some(db) = r.get("database").filter(|v| v.is_object()) {
        database_lines(db, &mut out);
    }
    if let Some(auth) = r.get("auth").filter(|v| v.is_object()) {
        auth_lines(auth, &mut out);
    }
    if let Some(vercel) = r.get("vercel").filter(|v| v.is_object()) {
        vercel_lines(vercel, &mut out);
    }
    if let Some(v) = r.get("verification").filter(|v| v.is_object()) {
        let passed = v.get("passed").and_then(Value::as_bool).unwrap_or(false);
        out.push(format!("Verification: {}", if passed { "passed" } else { "FAILED" }));
        for c in items(v, "checks") {
            out.push(format!("  {:<11} {:<8} {}", text(c, "name"), text(c, "status"), text(c, "detail")));
        }
    }
    if let Some(cut) = r.get("cutover").filter(|v| v.as_object().is_some_and(|m| !m.is_empty())) {
        cutover_lines(cut, &mut out);
    }
    out
}

fn items<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key).and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

fn num(v: &Value, key: &str) -> u64 {
    v.get(key).and_then(Value::as_u64).unwrap_or(0)
}

fn strings(v: &Value) -> String {
    match v {
        Value::Array(list) => list.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "),
        Value::String(s) => s.clone(),
        _ => String::new(),
    }
}

/// `"k 1, l 2"` of a `{k: 1, l: 2}` object.
fn counts(v: Option<&Value>) -> String {
    v.and_then(Value::as_object)
        .map(|m| m.iter().map(|(k, n)| format!("{k} {}", n.as_u64().unwrap_or(0))).collect::<Vec<_>>().join(", "))
        .unwrap_or_default()
}

fn more(out: &mut Vec<String>, total: usize) {
    if total > LIST_SHOWN {
        out.push(format!("  … and {} more (--json shows all)", total - LIST_SHOWN));
    }
}

fn database_lines(db: &Value, out: &mut Vec<String>) {
    let tables = items(db, "tables");
    let imported = tables.iter().filter(|t| text(t, "status") == "imported").count();
    let rows: u64 = tables.iter().map(|t| num(t, "rows_written")).sum();
    let state = if db.get("restored").and_then(Value::as_bool) == Some(true) { "restored" } else { "not restored yet" };
    out.push(format!("Database ({state}): {imported} of {} tables imported, {rows} rows", tables.len()));
    let bad: Vec<&Value> = tables.iter().filter(|t| text(t, "status") != "imported").collect();
    for t in bad.iter().take(LIST_SHOWN) {
        let error = t.get("error").and_then(Value::as_str).map(|e| format!(": {e}")).unwrap_or_default();
        out.push(format!("  table {}.{} {}{error}", text(t, "schema"), text(t, "name"), text(t, "status")));
    }
    more(out, bad.len());
    let failed = items(db, "failed");
    if !failed.is_empty() {
        out.push(format!("  {} statements failed:", failed.len()));
        for f in failed.iter().take(LIST_SHOWN) {
            out.push(format!("    {} {}: {}", text(f, "kind"), text(f, "name"), text(f, "error")));
        }
        more(out, failed.len());
    }
    let extensions = items(db, "extensions");
    if !extensions.is_empty() {
        let list: Vec<String> =
            extensions.iter().map(|e| format!("{} {}", text(e, "name"), text(e, "status").replace('_', " "))).collect();
        out.push(format!("Extensions: {}", list.join(", ")));
    }
    let rls = db.get("rls").cloned().unwrap_or(Value::Null);
    let policies = items(&rls, "policies");
    let rls_tables = items(&rls, "tables");
    if policies.is_empty() && rls_tables.is_empty() {
        out.push("RLS: none at the source".to_owned());
    } else {
        out.push(format!(
            "RLS: {} policies on {} tables NOT carried over (row level security is off on the imported tables)",
            policies.len(),
            rls_tables.len()
        ));
        for p in policies.iter().take(LIST_SHOWN) {
            let roles = strings(p.get("roles").unwrap_or(&Value::Null));
            out.push(format!(
                "  {}.{} {} ({} to {roles}) using {}",
                text(p, "schema"),
                text(p, "table"),
                text(p, "name"),
                text(p, "command"),
                p.get("using").and_then(Value::as_str).unwrap_or("-")
            ));
        }
        more(out, policies.len());
    }
    for role in items(db, "roles") {
        out.push(format!(
            "Role {} -> {}: {} grants not copied",
            text(role, "source"),
            text(role, "mapped_to"),
            num(role, "grants")
        ));
    }
    let skipped = items(db, "skipped");
    if !skipped.is_empty() {
        out.push(format!("Not restored: {} objects", skipped.len()));
        for s in skipped.iter().take(LIST_SHOWN) {
            out.push(format!("  {} {}: {}", text(s, "kind"), text(s, "name"), text(s, "reason")));
        }
        more(out, skipped.len());
    }
}

fn auth_lines(auth: &Value, out: &mut Vec<String>) {
    out.push(format!(
        "Users: {} at the source, {} importable, {} with a password (written to production at the cutover)",
        num(auth, "users"),
        num(auth, "importable"),
        num(auth, "with_password")
    ));
    let skipped = counts(auth.get("skipped"));
    if !skipped.is_empty() {
        out.push(format!("  skipped: {skipped}"));
    }
    if num(auth, "unsupported_hash") > 0 {
        out.push(format!(
            "  {} without a usable password hash (they sign in by email code or reset it)",
            num(auth, "unsupported_hash")
        ));
    }
    let providers = counts(auth.get("unsupported_providers"));
    if !providers.is_empty() {
        out.push(format!("  providers not supported (imported by email): {providers}"));
    }
}

fn vercel_lines(vercel: &Value, out: &mut Vec<String>) {
    let variables = items(vercel, "variables");
    if !variables.is_empty() {
        out.push(format!("Variables: {}", variables.len()));
        for v in variables.iter().take(LIST_SHOWN) {
            out.push(format!("  {:<28} {}", text(v, "key"), strings(v.get("status").unwrap_or(&Value::Null))));
        }
        more(out, variables.len());
    }
    let domains = items(vercel, "domains");
    if !domains.is_empty() {
        out.push(format!("Domains: {}", domains.len()));
        for d in domains.iter().take(LIST_SHOWN) {
            let redirect =
                d.get("redirect").and_then(Value::as_str).map(|r| format!(" (redirect to {r})")).unwrap_or_default();
            out.push(format!("  {:<28} {}{redirect}", text(d, "name"), text(d, "status")));
        }
        more(out, domains.len());
    }
    if let Some(service) = vercel.get("service").filter(|s| s.is_object()) {
        let builder = service
            .get("config")
            .and_then(|c| c.get("builder"))
            .and_then(Value::as_str)
            .map(|b| format!(" (builder {b})"))
            .unwrap_or_default();
        out.push(format!("Service web: {}{builder}", text(service, "status")));
    }
}

fn cutover_lines(cut: &Value, out: &mut Vec<String>) {
    out.push("Cutover:".to_owned());
    if let Some(db) = cut.get("database") {
        out.push(format!("  database   {} tables, {} rows restored", num(db, "tables"), num(db, "rows")));
    }
    if let Some(users) = cut.get("users") {
        out.push(format!("  users      {} inserted", num(users, "inserted")));
    }
    if let Some(vars) = cut.get("variables") {
        out.push(format!("  variables  written: {}", strings(vars.get("written").unwrap_or(&Value::Null))));
    }
    if let Some(domains) = cut.get("domains") {
        out.push(format!("  domains    added: {}", strings(domains.get("added").unwrap_or(&Value::Null))));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn database_urls_are_checked_without_echoing_them() {
        for good in ["postgresql://postgres:pw@db.abc.supabase.co:5432/postgres?sslmode=require", "postgres://u:p@h"] {
            assert!(check_database_url(good).is_ok(), "{good}");
        }
        for bad in ["", "mysql://u:p@h/db", "postgresql://u@h/db", "postgresql://h/db", "postgresql://u:SECRET@/db"] {
            let err = check_database_url(bad).unwrap_err().to_string();
            assert!(!err.contains("SECRET") && !err.contains("mysql"), "{err}");
        }
        assert!(check_database_url(&format!("postgres://u:p@h/{}", "x".repeat(2000))).is_err());
    }

    #[test]
    fn tokens_and_names() {
        assert!(check_vercel_token("abcd_1234.XY-z").is_ok());
        assert!(check_vercel_token("short").is_err());
        let err = check_vercel_token("has space SECRET").unwrap_err().to_string();
        assert!(!err.contains("SECRET"), "{err}");
        assert!(check_name("p", "my-app.v2_x").is_ok());
        assert!(check_name("p", "my app").is_err() && check_name("p", "").is_err());
    }

    fn import(state: &str, extra: Value) -> Import {
        let mut raw = json!({"id": "0193b5e0-7c1a-7d2e-9f00-000000000060", "project_id": "p", "state": state,
                             "sources": ["supabase"], "request_cutover": true, "report": {}});
        raw.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        serde_json::from_value(raw).unwrap()
    }

    #[test]
    fn agent_mode_without_a_passed_verification_says_so() {
        let i = import("ready", json!({"report": {"verification": {"passed": false, "checks": []}}}));
        let Next::Warn(text) = next_step(&i) else { panic!("a warning") };
        assert!(text.contains("did not ask for the cutover") && text.contains("import cutover"), "{text}");
        let i = import("awaiting_approval", json!({"approval_id": "0193b5e0-7c1a-7d2e-9f00-00000000000d"}));
        let Next::Warn(text) = next_step(&i) else { panic!("a warning") };
        assert!(text.contains("NOT cut over") && text.contains("0193b5e0-7c1a-7d2e-9f00-00000000000d"), "{text}");
    }

    #[test]
    fn long_lists_are_cut() {
        let tables: Vec<Value> =
            (0..30).map(|n| json!({"schema": "public", "name": format!("t{n}"), "status": "failed"})).collect();
        let i = import("ready", json!({"report": {"database": {"tables": tables, "restored": true}}}));
        let lines = report_lines(&i);
        assert!(lines.iter().any(|l| l.contains("0 of 30 tables imported")), "{lines:?}");
        assert_eq!(lines.iter().filter(|l| l.starts_with("  table ")).count(), LIST_SHOWN);
        assert!(lines.iter().any(|l| l.contains("and 10 more")));
    }
}
