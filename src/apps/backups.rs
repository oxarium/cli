//! What the commands and the MCP tools of an app's backups share, of an add-on's and of those of a project's own disks:
//! which backup somebody means, whether it can be brought back, and the words for all of it. They are the console's.

use crate::api::app_backups::{AppBackup, AppBackups, AppRestore, DisksProgress, Of, RestoreVersion};
use crate::brand::BIN_NAME;
use crate::error::{Error, Result};
use crate::output::{format_bytes, short_time};
use crate::sanitize::display;

impl Of {
    pub fn word(&self) -> &'static str {
        match self {
            Self::App { .. } => "app",
            Self::Services { .. } => "project",
            Self::Addon { .. } => "add-on",
        }
    }

    /// A sentence about it, where `{it}` stands for what it is.
    fn say(&self, sentence: &str) -> String {
        sentence.replace("{it}", self.word())
    }

    /// `oxa apps backups`, `oxa disks backups`, or `oxa addons backups redis`.
    pub fn command(&self, what: &str) -> String {
        match self {
            Self::App { .. } => format!("{BIN_NAME} apps {what}"),
            Self::Services { .. } => format!("{BIN_NAME} disks {what}"),
            Self::Addon { name, .. } => format!("{BIN_NAME} addons {what} {}", display(name)),
        }
    }
}

/// Why no backups are made.
fn reason_text(of: &Of, reason: &str) -> String {
    of.say(match reason {
        "no_storage" => "Backups are off: this server has no storage for them yet",
        "no_disks" => "This {it} has nothing to back up",
        "agent_too_old" => "No backups are made: the {it}'s server needs the newest Oxarium first",
        "disks_lost" => "The {it}'s disks went with their server and are not back yet",
        _ => "No backups are made of this {it}",
    })
}

fn why_text(why: &str) -> &str {
    match why {
        "night" => "every night",
        "update" => "before an update",
        "asked" => "by hand",
        other => other,
    }
}

/// Why a backup or a restore failed.
fn problem_text(of: &Of, problem: Option<&str>) -> String {
    of.say(match problem.unwrap_or_default() {
        "no_room" => "there was no room left for it",
        "storage_refused" => "the storage refused the key",
        "storage_unreachable" => "the storage did not answer",
        "disk" => "the server's disk could not be read or written",
        "damaged" => "something in it is damaged",
        "later_format" => "it was made by a newer Oxarium",
        "wrong_key" => "its key is another one",
        "no_backup" => "it is not in the storage any more",
        "interrupted" => "it was cut off: the server stopped, or ran out of memory",
        "moved" => "the backups go to another place now",
        "server_away" => "its server had no time for it for a day",
        "server_gone" => "its server was removed",
        "too_late" => "it was not done after seven days",
        "too_deep" => "folders lie more than 256 deep inside of each other",
        "no_disks" => "the {it} had nothing to back up any more",
        "database" => "the {it}'s database could not be read or written",
        "not_started" => "the {it} did not start with this backup, so it runs with what it had before",
        "canceled" => "it was canceled",
        "superseded" => "another deployment came first",
        _ => "something went wrong on its server",
    })
}

/// `reading, 1.2 GiB of 4.0 GiB`. Nothing is counted while the old ones are cleared away.
fn progress_text(of: &Of, progress: Option<&DisksProgress>) -> String {
    let Some(progress) = progress else { return "waiting for its server".to_owned() };
    let phase = match progress.phase.as_str() {
        "standing_still" => of.say("the {it} is paused"),
        "deleting" => "clearing old ones".to_owned(),
        other => other.to_owned(),
    };
    if progress.bytes == 0 {
        return phase;
    }
    format!("{phase}, {} of {}", format_bytes(progress.done_bytes), format_bytes(progress.bytes))
}

fn state_text(of: &Of, backup: &AppBackup) -> String {
    match backup.state.as_str() {
        "done" if backup.whole == Some(false) => of.say("done, but the {it} was writing"),
        "waiting" | "running" => progress_text(of, backup.progress.as_ref()),
        "failed" => format!("failed: {}", problem_text(of, backup.problem.as_deref())),
        other => other.to_owned(),
    }
}

pub const COLUMNS: [&str; 5] = ["id", "of", "made", "size", "state"];

pub fn row(of: &Of, backup: &AppBackup) -> Vec<String> {
    vec![
        backup.id.clone(),
        short_time(backup.moment.as_deref().unwrap_or(&backup.created_at)),
        why_text(&backup.why).to_owned(),
        backup.bytes.map(format_bytes).unwrap_or_default(),
        state_text(of, backup),
    ]
}

/// What there is to know besides the backups themselves, a line for each.
pub fn notes(of: &Of, backups: &AppBackups) -> Vec<String> {
    let mut notes = Vec::new();
    match (&backups.reason, &backups.next_at) {
        (Some(reason), _) => notes.push(format!("{}.", reason_text(of, reason))),
        (None, Some(next)) => notes.push(format!("The next one is made at {} (UTC).", short_time(next))),
        (None, None) => {}
    }
    if backups.check.ok == Some(false) {
        notes.push("The newest backup is damaged. A new one is being made.".to_owned());
    }
    if !backups.data.is_empty() {
        let size = backups.bytes_stored.map(|bytes| format!("take {}", format_bytes(bytes)));
        let size = size.unwrap_or_else(|| "are".to_owned());
        notes.push(if backups.on_this_server {
            format!("They {size} on the {}'s own server. If it is lost, so are they.", of.word())
        } else {
            format!("They {size} in the storage.")
        });
    }
    if backups.databases.iter().any(|database| !database.backed_up) {
        notes.push(of.say("The {it}'s database is not in them. It has backups of its own."));
    }
    if matches!(of, Of::Services { .. }) && !backups.data.is_empty() {
        notes.push(format!("A database of the project is not in them: `{BIN_NAME} db backups` lists its own."));
    }
    notes.extend(backups.restore.as_ref().and_then(|restore| restore_text(of, restore)));
    if let Some(until) = &backups.undo_until {
        let what = of.say("What the {it} had before the last restore");
        notes.push(format!("{what} is kept until {} (UTC).", short_time(until)));
    }
    notes
}

/// A restore that is on its way or failed. One that went well needs no word.
fn restore_text(of: &Of, restore: &AppRestore) -> Option<String> {
    let what = if restore.undo { "Going back to before the restore" } else { "Restore" };
    match restore.state.as_str() {
        "waiting" | "running" => Some(format!("{what}: {}.", progress_text(of, restore.progress.as_ref()))),
        "filled" => Some(format!("{what}: the {} starts with its disks.", of.word())),
        "failed" => Some(format!(
            "The restore of {} failed: {}.",
            short_time(&restore.created_at),
            problem_text(of, restore.problem.as_deref())
        )),
        _ => None,
    }
}

/// Before one is asked for: a server that makes none would only say `conflict`.
pub fn can_back_up(of: &Of, backups: &AppBackups) -> Result<()> {
    match &backups.reason {
        Some(reason) => Err(Error::invalid(reason_text(of, reason))),
        None => Ok(()),
    }
}

/// The backup with this id, when it can be brought back.
pub fn to_restore<'a>(of: &Of, backups: &'a AppBackups, id: &str) -> Result<&'a AppBackup> {
    let id = id.trim();
    let Some(backup) = backups.data.iter().find(|backup| backup.id.eq_ignore_ascii_case(id)) else {
        return Err(Error::not_found(format!(
            "this {} has no backup {}; `{}` lists them by their ids",
            of.word(),
            display(id),
            of.command("backups")
        )));
    };
    if backup.state != "done" {
        let state = display(&state_text(of, backup));
        return Err(Error::invalid(format!("this backup cannot be restored: {state}")));
    }
    Ok(backup)
}

/// What a restore that brings the databases of `coming` back does, when there is one in the shared Postgres. That of a
/// project's own disks never brings one.
pub fn what_comes_back<'a>(
    of: &Of,
    backups: &AppBackups,
    coming: impl IntoIterator<Item = &'a String>,
) -> Option<String> {
    if matches!(of, Of::Services { .. }) {
        return Some("This brings back the disks. A database of the project stays as it is now.".to_owned());
    }
    let coming: Vec<&String> = coming.into_iter().collect();
    let all = backups.databases.iter().map(|database| &database.service);
    let stay: Vec<&str> = all.filter(|service| !coming.contains(service)).map(String::as_str).collect();
    let both = "This brings back the files and the database of that time.";
    match stay.len() {
        _ if backups.databases.is_empty() => None,
        0 => Some(both.to_owned()),
        count if count == backups.databases.len() => {
            Some(of.say("This brings back the files. The {it}'s database stays as it is now."))
        }
        _ => Some(format!("{both} Not in it, and as it is now: {}.", display(&stay.join(", ")))),
    }
}

/// There is a restore to take back.
pub fn can_undo(backups: &AppBackups) -> Result<()> {
    match backups.undo_until {
        Some(_) => Ok(()),
        None => Err(Error::invalid("there is no restore of the last 24 hours to take back")),
    }
}

/// The refusal of a restore, with what helps then.
pub fn restore_error(error: Error, version: RestoreVersion) -> Error {
    match version {
        RestoreVersion::Then => error.with_hint_for(
            "no_rollback_target",
            "The version of that time cannot be started any more. Keep the one that runs now with --keep-version \
             (in a tool call: keep_version).",
        ),
        RestoreVersion::Now => error,
    }
}

/// The refusal of an update of one that waits for its disks, with the ways on.
pub fn update_error(of: &Of, error: Error) -> Error {
    let (word, list, update) = (of.word(), of.command("backups"), of.command("update"));
    error.with_hint_for(
        "disks_lost",
        format!(
            "The {word}'s disks went with their server. `{list}` shows whether they are on their way back; without a \
             backup `{update} --empty-disks` starts it with empty ones."
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    const ID: &str = "0193b5e0-7c1a-7d2e-9f00-0000000000b1";

    fn backup(more: Value) -> Value {
        let mut one = json!({
            "id": ID, "why": "night", "state": "done", "deployment_id": null, "created_at": "2026-12-26T03:10:00Z",
            "started_at": null, "finished_at": null, "moment": "2026-12-26T03:10:04Z", "whole": true,
            "stood_still_ms": 210, "disks": [], "files": 12, "bytes": 1_288_490_188, "new_bytes": 4096,
            "progress": null, "delete_after": null, "problem": null, "problem_detail": null});
        one.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        one
    }

    fn page(more: Value) -> AppBackups {
        let mut raw = json!({
            "data": [backup(json!({}))], "reason": null, "next_at": "2026-12-27T03:10:00Z", "key_saved": true,
            "bytes_stored": 4096, "on_this_server": false,
            "check": {"on": true, "last_at": null, "ok": null, "bytes": null},
            "stop_app": false, "disks": [], "restore": null, "undo_until": null});
        raw.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        serde_json::from_value(raw).unwrap()
    }

    fn app() -> Of {
        Of::App { project_id: ID.to_owned() }
    }

    fn redis() -> Of {
        Of::Addon { id: ID.to_owned(), name: "redis".to_owned() }
    }

    fn state(more: Value) -> String {
        state_text(&app(), &serde_json::from_value(backup(more)).unwrap())
    }

    #[test]
    fn a_backup_in_words() {
        let row = row(&app(), &page(json!({})).data[0]);
        assert_eq!(row, [ID, "2026-12-26 03:10:04", "every night", "1.2 GiB", "done"]);
        assert_eq!(state(json!({"whole": false})), "done, but the app was writing");
        assert_eq!(state(json!({"state": "waiting"})), "waiting for its server");
        let sending = json!({"phase": "sending", "done_bytes": 1_048_576, "bytes": 4_194_304});
        assert_eq!(state(json!({"state": "running", "progress": sending})), "sending, 1.0 MiB of 4.0 MiB");
        let clearing = json!({"phase": "deleting", "done_bytes": 0, "bytes": 0});
        assert_eq!(state(json!({"state": "running", "progress": clearing})), "clearing old ones");
        assert_eq!(state(json!({"state": "failed", "problem": "no_room"})), "failed: there was no room left for it");
        assert_eq!(
            state(json!({"state": "failed", "problem": "a_new_word"})),
            "failed: something went wrong on its server"
        );
    }

    #[test]
    fn what_there_is_to_know_besides() {
        assert_eq!(
            notes(&app(), &page(json!({}))),
            ["The next one is made at 2026-12-27 03:10:00 (UTC).", "They take 4.0 KiB in the storage."]
        );
        let restore = json!({"backup_id": ID, "undo": false, "state": "failed", "deployment_id": null, "disks": [],
                             "created_at": "2026-12-26T10:00:00Z", "finished_at": null, "progress": null,
                             "problem": "not_started", "problem_detail": null});
        let page = page(
            json!({"reason": "no_storage", "next_at": null, "bytes_stored": null, "on_this_server": true, "restore": restore,
                               "check": {"on": true, "last_at": null, "ok": false, "bytes": null},
                               "undo_until": "2026-12-27T10:00:00Z"}),
        );
        assert_eq!(
            notes(&app(), &page),
            [
                "Backups are off: this server has no storage for them yet.",
                "The newest backup is damaged. A new one is being made.",
                "They are on the app's own server. If it is lost, so are they.",
                "The restore of 2026-12-26 10:00:00 failed: the app did not start with this backup, so it runs with \
                 what it had before.",
                "What the app had before the last restore is kept until 2026-12-27 10:00:00 (UTC).",
            ]
        );
    }

    #[test]
    fn whether_the_database_comes_back_is_said() {
        let said = |of_app: Value, of_backup: Value| {
            let page = page(json!({"databases": of_app, "data": [backup(json!({"databases": of_backup}))]}));
            let coming = page.data[0].databases.iter().flatten().map(|database| &database.service);
            (what_comes_back(&app(), &page, coming), notes(&app(), &page).len())
        };
        let db = |backed_up: bool| json!([{"service": "db", "backed_up": backed_up, "reason": null}]);
        let saved = json!([{"service": "db", "bytes": 4096, "disk_bytes": 8192}]);
        let both = "This brings back the files and the database of that time.".to_owned();
        let files = "This brings back the files. The app's database stays as it is now.".to_owned();
        assert_eq!(said(json!([]), json!([])), (None, 2));
        assert_eq!(said(db(true), saved.clone()), (Some(both.clone()), 2));
        assert_eq!(said(db(true), json!([])), (Some(files.clone()), 2));
        assert_eq!(said(db(false), json!([])), (Some(files), 3));
        let mut two = db(true);
        two.as_array_mut().unwrap().push(json!({"service": "stats", "backed_up": true, "reason": null}));
        assert_eq!(said(two, saved), (Some(format!("{both} Not in it, and as it is now: stats.")), 2));
    }

    #[test]
    fn the_disks_of_a_projects_own_services() {
        let own = Of::Services { project_id: ID.to_owned() };
        let database = "A database of the project is not in them: `oxa db backups` lists its own.";
        assert_eq!(notes(&own, &page(json!({}))).last().unwrap(), database);
        let nothing = page(json!({"reason": "no_disks", "data": [], "next_at": null}));
        assert_eq!(notes(&own, &nothing), ["This project has nothing to back up."]);
        assert_eq!(
            what_comes_back(&own, &page(json!({})), []).unwrap(),
            "This brings back the disks. A database of the project stays as it is now."
        );
        let refused = to_restore(&own, &nothing, "latest").unwrap_err().to_string();
        assert_eq!(refused, "this project has no backup latest; `oxa disks backups` lists them by their ids");
    }

    #[test]
    fn only_a_good_backup_is_brought_back() {
        assert_eq!(to_restore(&app(), &page(json!({})), &ID.to_uppercase()).unwrap().id, ID);
        let failed = page(json!({"data": [backup(json!({"state": "failed", "problem": "damaged"}))]}));
        let refused = to_restore(&app(), &failed, ID).unwrap_err();
        assert!(refused.to_string().contains("something in it is damaged"), "{refused}");
        assert!(to_restore(&app(), &failed, "latest").unwrap_err().to_string().contains("no backup latest"));
        assert!(can_back_up(&app(), &page(json!({}))).is_ok());
        assert!(can_back_up(&app(), &page(json!({"reason": "no_disks"}))).is_err());
        assert!(can_undo(&page(json!({}))).is_err());
        assert!(can_undo(&page(json!({"undo_until": "2026-12-27T10:00:00Z"}))).is_ok());
    }

    #[test]
    fn an_add_on_is_called_one() {
        let nothing = page(json!({"reason": "no_disks", "data": []}));
        assert_eq!(can_back_up(&redis(), &nothing).unwrap_err().to_string(), "This add-on has nothing to back up");
        assert_eq!(notes(&redis(), &nothing), ["This add-on has nothing to back up."]);
        let refused = to_restore(&redis(), &nothing, "latest").unwrap_err().to_string();
        assert_eq!(refused, "this add-on has no backup latest; `oxa addons backups redis` lists them by their ids");
        let refused = to_restore(&app(), &nothing, "latest").unwrap_err().to_string();
        assert_eq!(refused, "this app has no backup latest; `oxa apps backups` lists them by their ids");
        let paused = json!({"phase": "standing_still", "done_bytes": 0, "bytes": 0});
        let paused = backup(json!({"state": "running", "progress": paused}));
        assert_eq!(state_text(&redis(), &serde_json::from_value(paused).unwrap()), "the add-on is paused");
    }
}
