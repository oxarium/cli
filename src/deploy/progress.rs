//! Following a deployment (`compute.md`, "Status"): what to print when it
//! moves, the plan a human approves (AG-03), and the exit code it ends with.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use crate::api::Json;
use crate::api::models::{Deployment, DeploymentBuild, MigrationPlan};
use crate::deploy::choice;
use crate::deploy::needs::{self, Reader};
use crate::error::{Error, Exit, Result};
use crate::output::format_bytes;
use crate::sanitize::display;
use crate::timeutil::format_duration;

/// The exit code of a deployment that stopped moving; `None` while it runs.
///
/// 0 ready; 10 built and planned, waiting for approval; 11 and 12 when that
/// approval was rejected or expired (as `approvals wait`); 1 otherwise.
pub fn final_exit(deployment: &Deployment) -> Option<Exit> {
    match deployment.status.as_str() {
        "ready" => Some(Exit::Ok),
        "awaiting_approval" => Some(Exit::HeldForApproval),
        "failed" => Some(match deployment.status_message.as_deref() {
            Some("approval_rejected") => Exit::Rejected,
            Some("approval_expired") => Exit::Expired,
            _ => Exit::Error,
        }),
        "canceled" | "superseded" => Some(Exit::Error),
        _ => None,
    }
}

/// What a status means, in a few words.
pub fn status_text(status: &str) -> &'static str {
    match status {
        "awaiting_upload" => "waiting for the source archive",
        "queued" => "queued (waiting for a builder or for the environment's running deployment)",
        "building" => "building",
        "planned" => "planned",
        "awaiting_approval" => "built and planned; waiting for approval",
        "migrating" => "running migrations and the release command",
        "releasing" => "starting the new instances, then switching routes",
        "ready" => "ready",
        "failed" => "failed",
        "canceled" => "canceled",
        "superseded" => "superseded by a newer deployment",
        _ => "",
    }
}

/// What somebody at a terminal does about a deployment that failed.
pub fn failure_hint(d: &Deployment) -> Option<String> {
    hint_for(d, Reader::Person)
}

/// What to do about a deployment that failed.
pub fn hint_for(d: &Deployment, reader: Reader) -> Option<String> {
    if let Some(which) = choice::hint(d, reader) {
        return Some(which);
    }
    let message = d.status_message.as_deref()?;
    let of_addon = d.addon.as_ref().and_then(|addon| addon_hint(message, &display(&addon.name)));
    let of_file = || d.source.compose_file.as_ref().and_then(|file| file_hint(message, &display(file), d, reader));
    of_addon.or_else(of_file).or_else(|| hint(message).map(str::to_owned))
}

/// Where a project that runs a compose file of its repository needs other words.
fn file_hint(message: &str, file: &str, d: &Deployment, reader: Reader) -> Option<String> {
    let deploy = choice::command(d);
    Some(match message {
        "release_command_failed" => match reader {
            Reader::Person => format!(
                "What runs once before a service starts exited with an error; `oxa deployments logs <id>` shows its \
                 output. `{deploy} --compose {} --release SERVICE=COMMAND` runs another one, and none without a command.",
                needs::word(file)
            ),
            Reader::Agent => format!(
                "What runs once before a service starts exited with an error; logs_query with this `deployment` shows its \
                 output. deploy_create with `compose_file` \"{file}\" and `settings` {{\"release\": {{\"SERVICE\": \
                 \"COMMAND\"}}}} runs another one, and none with {{\"release\": {{}}}}."
            ),
        },
        "config_invalid" => format!("{file} cannot run like this; the detail says why. Nothing was built."),
        "backup_failed" => format!(
            "The backup before it failed, so the app was left as it is. `oxa apps backups` says why; `{deploy} \
             --without-backup` goes on without one."
        ),
        "restore_failed" => format!(
            "The disks could not be brought back, so everything was left as it is. Where a lost server took them with \
             it, `{deploy} --empty-disks` begins with empty ones."
        ),
        _ => return None,
    })
}

/// Where the one of an add-on needs other words than the project's own.
fn addon_hint(message: &str, name: &str) -> Option<String> {
    Some(match message {
        "unhealthy" => format!(
            "It did not pass its health check; what ran before keeps running. `oxa logs --service {name}` shows its \
             output."
        ),
        "backup_failed" => format!(
            "The backup before the update failed, so the add-on was left as it is. `oxa addons backups {name}` says \
             why; `oxa addons update {name} --again --without-backup` updates without one."
        ),
        "restore_failed" => "The disks could not be brought back, so the add-on was left as it is.".to_owned(),
        _ => return None,
    })
}

/// By `status_message`.
fn hint(message: &str) -> Option<&'static str> {
    Some(match message {
        "config_invalid" => "oxarium.toml was refused; the detail names the key.",
        "detection_failed" => {
            "Nothing to build was detected in the service's root; set `builder` in oxarium.toml or add a Dockerfile."
        }
        "start_command_required" => "Set `start` for the service in oxarium.toml.",
        "source_fetch_failed" => "The source could not be fetched; the detail says why. Deploy again once it is there.",
        "build_failed" => "The build failed; `oxa deployments logs <id>` shows its output.",
        "build_out_of_memory" => {
            "The build needed more memory than the builder has; build elsewhere with `oxa deploy --build local` or \
             the GitHub Action."
        }
        "build_timeout" => "The build ran longer than the builder allows.",
        "image_pull_failed" => {
            "A node could not pull an image; for an external registry, a human sets its credentials on the project."
        }
        "migration_failed" => {
            "A migration failed and was rolled back; earlier files stay applied. Fix it and deploy again."
        }
        "migration_changed" => "A migration that is already applied was edited; restore it and add a new file instead.",
        "release_command_failed" => "The release command exited with an error; `oxa deployments logs <id>` shows it.",
        "unhealthy" => {
            "The new instances did not pass their health check; the previous deployment keeps serving. The app must \
             listen on $PORT."
        }
        "insufficient_capacity" => "No node had room; try again later or ask the operator.",
        "backup_failed" => {
            "The backup before the update failed, so the app was left as it is. `oxa apps backups` says why; `oxa apps \
             update --again --without-backup` updates without one."
        }
        "restore_failed" => {
            "The disks could not be brought back, so everything was left as it is. Where a lost server took them with \
             it, `oxa deploy --empty-disks` begins with empty ones; for an app it is `oxa apps update --empty-disks`."
        }
        "approval_rejected" => "A human rejected the release; nothing changed in the environment.",
        "approval_expired" => "Nobody decided in time; nothing changed in the environment. Deploy again to ask again.",
        _ => return None,
    })
}

/// What a preview's first deployment waits for, and then what it went on without.
pub fn addons_text(d: &Deployment) -> Option<String> {
    let names: Vec<String> = d.awaited_addons.iter().flatten().map(|addon| display(&addon.name)).collect();
    let names = names.join(", ");
    match d.status.as_str() {
        _ if names.is_empty() => None,
        "planned" => Some(format!("waiting for {names}, 5 minutes at most")),
        "canceled" | "superseded" => None,
        _ => Some(format!("went on without {names}")),
    }
}

/// Remembers what was reported so that only changes are printed.
#[derive(Debug, Default)]
pub struct Progress {
    status: String,
    addons: Option<String>,
    builds: BTreeMap<String, String>,
    planned: bool,
    made: bool,
    release: String,
}

impl Progress {
    /// Lines for what changed since the last call (terminal-safe).
    pub fn observe(&mut self, d: &Deployment) -> Vec<String> {
        let mut lines = Vec::new();
        // Builds first: they finish before the status moves on.
        for build in &d.builds {
            let state = build_state(build);
            if self.builds.get(&build.service_name) != Some(&state) {
                if !(self.builds.is_empty() && build.state == "pending") {
                    lines.push(build_line(build));
                }
                self.builds.insert(build.service_name.clone(), state);
            }
        }
        if let (false, Some(plan)) = (self.planned, &d.migrations) {
            self.planned = true;
            lines.push(format!("plan       {}", plan_summary(plan)));
        }
        if let (false, Some(made)) = (self.made, needs::made(d)) {
            self.made = true;
            lines.push(format!("made       {made}"));
        }
        if let Some(release) = &d.release_command
            && release.state != self.release
        {
            if release.state != "pending" {
                lines.push(format!(
                    "release    command in {}: {}",
                    display(&release.service_name),
                    display(&release.state)
                ));
            }
            self.release.clone_from(&release.state);
        }
        if d.status != self.status {
            self.status.clone_from(&d.status);
            let text = status_text(&d.status);
            lines.push(if text.is_empty() {
                format!("status     {}", display(&d.status))
            } else {
                format!("status     {text}")
            });
        }
        let addons = addons_text(d);
        if addons != self.addons {
            lines.extend(addons.iter().map(|text| format!("add-ons    {text}")));
            self.addons = addons;
        }
        lines
    }
}

fn build_state(build: &DeploymentBuild) -> String {
    format!("{}/{}", build.state, build.image.as_deref().unwrap_or(""))
}

fn build_line(build: &DeploymentBuild) -> String {
    let name = display(&build.service_name);
    let how = match (&build.builder, build.location.as_str()) {
        (Some(builder), "") => format!(" ({})", display(builder)),
        (Some(builder), location) => format!(" ({}, {})", display(builder), display(location)),
        (None, "") => String::new(),
        (None, location) => format!(" ({})", display(location)),
    };
    match build.state.as_str() {
        "succeeded" if build.reused => format!("build      {name}: image reused"),
        "succeeded" => {
            let took =
                build.duration_ms.map(|ms| format!(" in {}", format_duration(Duration::from_secs(ms.div_ceil(1000)))));
            let size = build.image_bytes.map(|b| format!(", {}", format_bytes(b)));
            format!("build      {name}: succeeded{}{}{how}", took.unwrap_or_default(), size.unwrap_or_default())
        }
        state => format!("build      {name}: {}{how}", display(state)),
    }
}

/// `2 pending (1 destructive), 5 applied`.
pub fn plan_summary(plan: &MigrationPlan) -> String {
    if plan.database_id.is_none() {
        return "no database in this environment: no migrations will run".to_owned();
    }
    let destructive = plan.pending.iter().filter(|m| m.destructive).count();
    let pending = match (plan.pending.len(), destructive) {
        (0, _) => "no pending migrations".to_owned(),
        (1, 0) => "1 pending migration".to_owned(),
        (n, 0) => format!("{n} pending migrations"),
        (n, d) => format!("{n} pending migration{} ({d} DESTRUCTIVE)", if n == 1 { "" } else { "s" }),
    };
    format!("{pending}, {} applied", plan.applied_count)
}

/// The pending files of a plan with their destructive statements marked.
pub fn migration_lines(plan: &MigrationPlan) -> Vec<String> {
    let mut lines = Vec::new();
    for migration in &plan.pending {
        let mut marks = Vec::new();
        if migration.destructive {
            marks.push("DESTRUCTIVE");
        }
        if !migration.transactional {
            marks.push("no transaction");
        }
        let marks = if marks.is_empty() { String::new() } else { format!("  [{}]", marks.join(", ")) };
        lines.push(format!("  {}{marks}", display(&migration.name)));
        for finding in &migration.findings {
            lines.push(format!(
                "      line {}  {}  {}",
                finding.line,
                display(&finding.kind),
                display(&finding.statement)
            ));
        }
    }
    lines
}

/// What the deployment will do: images, pending migrations, the release
/// command. This is what the approval is about.
pub fn plan_lines(d: &Deployment) -> Vec<String> {
    let mut lines = Vec::new();
    if !d.builds.is_empty() {
        lines.push("images".to_owned());
        for build in &d.builds {
            let image = build.image.as_deref().unwrap_or("(not built yet)");
            let reused = if build.reused { "  (reused)" } else { "" };
            lines.push(format!("  {}  {}{reused}", display(&build.service_name), display(image)));
        }
    }
    match &d.migrations {
        Some(plan) => {
            lines.push(format!("migrations: {}", plan_summary(plan)));
            lines.extend(migration_lines(plan));
        }
        None => lines.push("migrations: not planned yet".to_owned()),
    }
    if let Some(release) = &d.release_command {
        lines.push(format!("release command (in {}): {}", display(&release.service_name), display(&release.command)));
    }
    if d.schema_newer {
        lines.push(
            "note: migrations newer than this code stay applied (a rollback never undoes a migration)".to_owned(),
        );
    }
    lines
}

/// `failed: build_failed` and the detail, one terminal-safe line each.
pub fn failure_lines(d: &Deployment) -> Vec<String> {
    let mut lines = Vec::new();
    let reason = d.status_message.as_deref().map(|m| format!(": {}", display(m))).unwrap_or_default();
    lines.push(format!("deployment #{} {}{reason}", d.number, display(&d.status)));
    if let Some(detail) = &d.status_detail {
        lines.extend(detail.lines().map(|line| format!("  {}", display(line))));
    }
    lines
}

/// How long to follow and how often to ask.
#[derive(Clone, Copy, Debug)]
pub struct Follow {
    pub interval: Duration,
    pub timeout: Duration,
}

/// How following ended.
#[derive(Debug)]
pub enum Followed {
    /// The deployment stopped moving.
    Done(Json<Deployment>, Exit),
    /// Still running after the timeout.
    TimedOut(Json<Deployment>),
}

/// Polls a deployment until it is ready, failed, canceled, superseded or held
/// for approval, reporting every change. Connection errors are retried until
/// the timeout; API errors end the wait.
pub fn follow(
    first: Json<Deployment>,
    mut fetch: impl FnMut() -> Result<Json<Deployment>>,
    mut report: impl FnMut(&str),
    options: Follow,
    mut sleep: impl FnMut(Duration),
) -> Result<Followed> {
    let interval = options.interval.max(Duration::from_millis(1));
    let start = Instant::now();
    let mut progress = Progress::default();
    let mut current = first;
    loop {
        for line in progress.observe(&current.value) {
            report(&line);
        }
        if let Some(exit) = final_exit(&current.value) {
            return Ok(Followed::Done(current, exit));
        }
        if start.elapsed() + interval > options.timeout {
            return Ok(Followed::TimedOut(current));
        }
        sleep(interval);
        current = loop {
            match fetch() {
                Ok(deployment) => break deployment,
                Err(err @ Error::Api(_)) => return Err(err),
                Err(err) if start.elapsed() + interval > options.timeout => return Err(err),
                Err(err) => {
                    report(&format!(
                        "warning    checking the deployment failed ({}); trying again",
                        display(&err.to_string())
                    ));
                    sleep(interval);
                }
            }
        };
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::error::ClientCode;

    fn deployment(overrides: Value) -> Json<Deployment> {
        let mut raw = json!({
            "id": "0193b5e0-7c1a-7d2e-9f00-000000000020", "number": 12, "project_id": "p", "environment_id": "e",
            "status": "queued", "status_message": null, "status_detail": null,
            "source": {"type": "images"}, "trigger": "api", "git": null, "builds": [], "migrations": null,
            "release_command": null, "approval_id": null, "schema_newer": false,
            "created_by": {"type": "token", "name": "ci"}, "created_at": "2026-12-12T09:00:00Z",
            "started_at": null, "finished_at": null
        });
        raw.as_object_mut().unwrap().extend(overrides.as_object().unwrap().clone());
        Json { value: serde_json::from_value(raw.clone()).unwrap(), raw }
    }

    fn build(state: &str, image: Option<&str>) -> Value {
        json!({"service_id": "s", "service_name": "web", "state": state, "location": "builder", "builder": "nextjs",
               "runtime": "container", "start": null, "image": image, "image_bytes": image.map(|_| 192_937_984),
               "duration_ms": image.map(|_| 41_200), "reused": false, "strategy": null})
    }

    fn plan(destructive: bool) -> Value {
        json!({"database_id": "db", "applied_count": 5, "destructive": destructive, "pending": [
            {"name": "0006_orders.sql", "sha256": "a", "destructive": false, "transactional": true, "findings": []},
            {"name": "0007_drop\u{1b}[2J.sql", "sha256": "b", "destructive": destructive, "transactional": false,
             "findings": if destructive { json!([{"line": 3, "kind": "drop", "statement": "DROP TABLE legacy"}]) } else { json!([]) }}]})
    }

    #[test]
    fn exit_codes() {
        let exit = |status: &str, message: Option<&str>| {
            final_exit(&deployment(json!({"status": status, "status_message": message})).value)
        };
        assert_eq!(exit("ready", None), Some(Exit::Ok));
        assert_eq!(exit("awaiting_approval", None), Some(Exit::HeldForApproval));
        assert_eq!(exit("failed", Some("build_failed")), Some(Exit::Error));
        assert_eq!(exit("failed", None), Some(Exit::Error));
        assert_eq!(exit("failed", Some("approval_rejected")), Some(Exit::Rejected));
        assert_eq!(exit("failed", Some("approval_expired")), Some(Exit::Expired));
        assert_eq!(exit("canceled", None), Some(Exit::Error));
        assert_eq!(exit("superseded", None), Some(Exit::Error));
        for running in ["awaiting_upload", "queued", "building", "planned", "migrating", "releasing", "new_status"] {
            assert_eq!(exit(running, None), None, "{running}");
        }
        assert_eq!(Exit::HeldForApproval.code(), 10);
    }

    #[test]
    fn every_contract_status_and_failure_has_text() {
        for status in [
            "awaiting_upload",
            "queued",
            "building",
            "planned",
            "awaiting_approval",
            "migrating",
            "releasing",
            "ready",
            "failed",
            "canceled",
            "superseded",
        ] {
            assert!(!status_text(status).is_empty(), "{status}");
        }
        for message in [
            "config_invalid",
            "detection_failed",
            "start_command_required",
            "source_fetch_failed",
            "build_failed",
            "build_out_of_memory",
            "build_timeout",
            "image_pull_failed",
            "migration_failed",
            "migration_changed",
            "release_command_failed",
            "unhealthy",
            "insufficient_capacity",
            "approval_rejected",
            "approval_expired",
        ] {
            assert!(hint(message).is_some(), "{message}");
        }
        assert!(hint("internal").is_none());
    }

    #[test]
    fn a_hint_names_the_commands_of_an_add_on() {
        let failed = |message: &str, addon: Value| {
            let d = deployment(json!({"status": "failed", "status_message": message, "addon": addon}));
            failure_hint(&d.value).unwrap_or_default()
        };
        let redis = || json!({"id": "a", "name": "redis"});
        assert!(failed("backup_failed", redis()).contains("`oxa addons update redis --again --without-backup`"));
        assert!(failed("backup_failed", Value::Null).contains("`oxa apps update --again --without-backup`"));
        assert!(failed("unhealthy", redis()).contains("`oxa logs --service redis`"));
        assert!(failed("unhealthy", Value::Null).contains("$PORT"));
        assert_eq!(failed("insufficient_capacity", redis()), failed("insufficient_capacity", Value::Null));
        assert!(failed("internal", redis()).is_empty());
    }

    #[test]
    fn a_hint_says_how_something_else_runs_before_a_service() {
        let failed = |source: Value, reader: Reader| {
            let message = "release_command_failed";
            let d = deployment(json!({"status": "failed", "status_message": message, "source": source}));
            hint_for(&d.value, reader).unwrap()
        };
        let file = || json!({"type": "git", "compose_file": "deploy/compose.yml"});
        let person = failed(file(), Reader::Person);
        assert!(person.contains("`oxa deploy --from-git --compose deploy/compose.yml --release SERVICE="), "{person}");
        let agent = failed(file(), Reader::Agent);
        assert!(
            agent.contains(r#"`compose_file` "deploy/compose.yml" and `settings` {"release": {"SERVICE": "#),
            "{agent}"
        );
        // The one of a single app stands in its settings.
        assert!(!failed(json!({"type": "git"}), Reader::Person).contains("--compose"));
    }

    #[test]
    fn a_preview_says_what_it_waits_for() {
        let mut progress = Progress::default();
        let mut observe = |status: &str, addons: Value| {
            progress.observe(&deployment(json!({"status": status, "awaited_addons": addons})).value)
        };
        let both = json!([{"id": "a", "name": "mysql"}, {"id": "b", "name": "redis"}]);
        let one = json!([{"id": "b", "name": "redis"}]);
        let waiting = "add-ons    waiting for mysql, redis, 5 minutes at most";
        assert_eq!(observe("planned", both.clone()), ["status     planned", waiting]);
        assert!(observe("planned", both).is_empty());
        assert_eq!(observe("planned", one.clone()), ["add-ons    waiting for redis, 5 minutes at most"]);
        let went_on = observe("releasing", one.clone());
        assert_eq!(went_on.last().map(String::as_str), Some("add-ons    went on without redis"));
        assert_eq!(observe("ready", one), ["status     ready"]);
        // All of them run: nothing more to say.
        assert_eq!(observe("ready", Value::Null), Vec::<String>::new());
    }

    /// A new database takes a while: this says what the deployment waits for.
    #[test]
    fn what_it_made_is_said_once() {
        let mut progress = Progress::default();
        let mut observe =
            |status: &str, needs: Value| progress.observe(&deployment(json!({"status": status, "needs": needs})).value);
        let needs = json!({"made": ["APP_KEY"], "database": "made", "disks": [], "addons": [], "variables": [],
                           "build": []});
        assert_eq!(observe("building", Value::Null), ["status     building"]);
        assert_eq!(
            observe("migrating", needs.clone()),
            ["made       a PostgreSQL database, APP_KEY", "status     running migrations and the release command"]
        );
        assert_eq!(observe("ready", needs), ["status     ready"]);
    }

    #[test]
    fn only_changes_are_reported() {
        let mut progress = Progress::default();
        let queued = deployment(json!({"builds": [build("pending", None)]}));
        assert_eq!(
            progress.observe(&queued.value),
            ["status     queued (waiting for a builder or for the environment's running deployment)"]
        );
        assert!(progress.observe(&queued.value).is_empty());

        let building = deployment(json!({"status": "building", "builds": [build("building", None)]}));
        assert_eq!(
            progress.observe(&building.value),
            ["build      web: building (nextjs, builder)", "status     building"]
        );
        assert!(progress.observe(&building.value).is_empty());

        let planned =
            deployment(json!({"status": "migrating", "builds": [build("succeeded", Some("r/p/web@sha256:aa"))],
            "migrations": plan(false),
            "release_command": {"command": "npx prisma migrate deploy", "service_name": "api", "state": "running"}}));
        assert_eq!(
            progress.observe(&planned.value),
            [
                "build      web: succeeded in 42s, 184.0 MiB (nextjs, builder)",
                "plan       2 pending migrations, 5 applied",
                "release    command in api: running",
                "status     running migrations and the release command",
            ]
        );
        let ready = deployment(json!({"status": "ready", "builds": [build("succeeded", Some("r/p/web@sha256:aa"))],
            "migrations": plan(false),
            "release_command": {"command": "x", "service_name": "api", "state": "succeeded"}}));
        assert_eq!(progress.observe(&ready.value), ["release    command in api: succeeded", "status     ready"]);
    }

    #[test]
    fn the_plan_marks_destructive_migrations() {
        let d = deployment(json!({"status": "awaiting_approval", "approval_id": "a",
            "builds": [build("succeeded", Some("r.example/p4k9x2m7qa/web@sha256:aa"))], "migrations": plan(true),
            "release_command": {"command": "npx prisma migrate deploy", "service_name": "api", "state": "pending"}}));
        let lines = plan_lines(&d.value);
        assert_eq!(
            lines,
            [
                "images",
                "  web  r.example/p4k9x2m7qa/web@sha256:aa",
                "migrations: 2 pending migrations (1 DESTRUCTIVE), 5 applied",
                "  0006_orders.sql",
                "  0007_drop\\u{1b}[2J.sql  [DESTRUCTIVE, no transaction]",
                "      line 3  drop  DROP TABLE legacy",
                "release command (in api): npx prisma migrate deploy",
            ]
        );
        assert!(lines.iter().all(|l| !l.contains('\u{1b}')), "names from the repository cannot control the terminal");

        let none = deployment(
            json!({"migrations": {"database_id": null, "pending": [], "applied_count": 0, "destructive": false}}),
        );
        assert_eq!(plan_lines(&none.value), ["migrations: no database in this environment: no migrations will run"]);
        let empty = deployment(
            json!({"migrations": {"database_id": "db", "pending": [], "applied_count": 7, "destructive": false},
            "schema_newer": true}),
        );
        let lines = plan_lines(&empty.value);
        assert_eq!(lines[0], "migrations: no pending migrations, 7 applied");
        assert!(lines[1].contains("never undoes a migration"));
        assert_eq!(plan_lines(&deployment(json!({})).value), ["migrations: not planned yet"]);
    }

    #[test]
    fn failures_show_the_reason_and_detail() {
        let d = deployment(json!({"status": "failed", "status_message": "unhealthy",
            "status_detail": "web did not answer on /healthz\nError: listen EACCES\u{1b}[31m"}));
        assert_eq!(
            failure_lines(&d.value),
            [
                "deployment #12 failed: unhealthy",
                "  web did not answer on /healthz",
                "  Error: listen EACCES\\u{1b}[31m"
            ]
        );
        assert_eq!(failure_lines(&deployment(json!({"status": "canceled"})).value), ["deployment #12 canceled"]);
    }

    fn run(steps: Vec<Result<Json<Deployment>>>, timeout: Duration) -> (Result<Followed>, Vec<String>, usize) {
        let mut steps = steps.into_iter();
        let first = steps.next().unwrap().unwrap();
        let mut lines = Vec::new();
        let mut sleeps = 0;
        let outcome = follow(
            first,
            || steps.next().unwrap_or_else(|| Ok(deployment(json!({"status": "releasing"})))),
            |line| lines.push(line.to_owned()),
            Follow { interval: Duration::from_millis(1), timeout },
            |_| sleeps += 1,
        );
        (outcome, lines, sleeps)
    }

    #[test]
    fn follows_until_ready() {
        let (outcome, lines, sleeps) = run(
            vec![
                Ok(deployment(json!({"status": "queued"}))),
                Ok(deployment(json!({"status": "queued"}))),
                Ok(deployment(json!({"status": "releasing"}))),
                Ok(deployment(json!({"status": "ready"}))),
            ],
            Duration::from_secs(60),
        );
        match outcome.unwrap() {
            Followed::Done(d, exit) => assert_eq!((d.value.status.as_str(), exit), ("ready", Exit::Ok)),
            other @ Followed::TimedOut(_) => panic!("{other:?}"),
        }
        assert_eq!(sleeps, 3);
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert_eq!(lines[2], "status     ready");
    }

    #[test]
    fn stops_when_held_for_approval_or_failed() {
        let (outcome, _, sleeps) = run(
            vec![
                Ok(deployment(json!({"status": "building"}))),
                Ok(deployment(json!({"status": "awaiting_approval", "approval_id": "a", "migrations": plan(true)}))),
            ],
            Duration::from_secs(60),
        );
        assert!(matches!(outcome.unwrap(), Followed::Done(_, Exit::HeldForApproval)));
        assert_eq!(sleeps, 1);

        let (outcome, _, sleeps) = run(
            vec![Ok(deployment(json!({"status": "failed", "status_message": "config_invalid"})))],
            Duration::from_secs(60),
        );
        assert!(matches!(outcome.unwrap(), Followed::Done(_, Exit::Error)));
        assert_eq!(sleeps, 0, "a deployment that is already final is not polled");
    }

    #[test]
    fn connection_errors_are_retried_and_api_errors_are_not() {
        let network = || Err(Error::client(ClientCode::Network, "cannot connect"));
        let (outcome, lines, _) = run(
            vec![
                Ok(deployment(json!({"status": "building"}))),
                network(),
                network(),
                Ok(deployment(json!({"status": "ready"}))),
            ],
            Duration::from_secs(60),
        );
        assert!(matches!(outcome.unwrap(), Followed::Done(_, Exit::Ok)));
        assert_eq!(lines.iter().filter(|l| l.starts_with("warning")).count(), 2);

        let (outcome, _, _) = run(
            vec![Ok(deployment(json!({"status": "building"}))), Err(Error::from_response(404, None, None))],
            Duration::from_secs(60),
        );
        assert_eq!(outcome.unwrap_err().exit(), Exit::NotFound);
    }

    #[test]
    fn gives_up_after_the_timeout() {
        let (outcome, _, sleeps) = run(vec![Ok(deployment(json!({"status": "building"})))], Duration::ZERO);
        match outcome.unwrap() {
            Followed::TimedOut(d) => assert_eq!(d.value.status, "building"),
            other @ Followed::Done(..) => panic!("{other:?}"),
        }
        assert_eq!(sleeps, 0);
    }
}
