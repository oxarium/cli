//! The backups of an app's disks and of its database in the shared Postgres (`contract/app-backups.md`): one each night,
//! one before each update, and one whenever somebody asks. A restore fills new ones while the app goes on, and restarts
//! it with them. An add-on has the same, and so have the disks of a project's own services.

use serde::Deserialize;
use serde_json::json;

use super::addons::addon_path;
use super::apps::{not_an_app, project_path};
use super::url::id_segment;
use super::{Change, Client, Json, Method, RequestOptions};
use crate::error::{Error, Result};

/// Whose backups they are.
#[derive(Clone, Debug)]
pub enum Of {
    /// The app that a project was installed from.
    App { project_id: String },
    /// The disks of a project's own services.
    Services { project_id: String },
    /// `name`: its name in the project.
    Addon { id: String, name: String },
}

impl Of {
    fn path(&self, rest: &str) -> Result<String> {
        match self {
            Self::App { project_id } | Self::Services { project_id } => project_path(project_id, rest),
            Self::Addon { id, .. } => addon_path(id, rest),
        }
    }

    /// Why there are none at all.
    fn none(&self, error: Error) -> Error {
        match self {
            Self::App { .. } => not_an_app(error),
            Self::Services { .. } => error,
            Self::Addon { .. } => {
                error.with_hint_for("not_found", "What a preview has is not backed up: it ends with the preview.")
            }
        }
    }
}

/// How far a backup or a restore is.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct DisksProgress {
    /// `reading`, `standing_still`, `sending`, `deleting`, `restoring` or `checking`.
    pub phase: String,
    pub done_bytes: u64,
    pub bytes: u64,
}

/// A database that is in a backup.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct SavedDatabase {
    /// Its name in the compose file.
    pub service: String,
}

/// A database that the app has in the shared Postgres now.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct AppDatabase {
    /// Its name in the compose file.
    pub service: String,
    /// The next backup has it.
    pub backed_up: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct AppBackup {
    pub id: String,
    /// `night`, `update` or `asked`.
    pub why: String,
    /// `waiting`, `running`, `done` or `failed`.
    pub state: String,
    pub created_at: String,
    /// The time of which the disks are.
    pub moment: Option<String>,
    /// False: made while the app was writing.
    pub whole: Option<bool>,
    pub databases: Option<Vec<SavedDatabase>>,
    pub bytes: Option<u64>,
    pub progress: Option<DisksProgress>,
    /// A word for why it failed.
    pub problem: Option<String>,
}

/// The newest restore, also one that is over.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct AppRestore {
    /// It takes the restore before it back.
    pub undo: bool,
    /// `waiting`, `running`, `filled` (the app starts with the disks), `done` or `failed`.
    pub state: String,
    /// The services whose database comes back with the disks.
    pub databases: Vec<String>,
    pub created_at: String,
    pub progress: Option<DisksProgress>,
    pub problem: Option<String>,
}

/// Once a month everything in the newest backup is read.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct AppBackupCheck {
    /// False: something in it is damaged, and everything is being saved anew.
    pub ok: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct AppBackups {
    /// The newest first.
    pub data: Vec<AppBackup>,
    /// Why none are made: `no_storage`, `no_disks`, `agent_too_old` or `disks_lost`.
    pub reason: Option<String>,
    pub next_at: Option<String>,
    /// All of it in the storage.
    pub bytes_stored: Option<u64>,
    /// They are on the app's own server, and lost with it.
    pub on_this_server: bool,
    pub check: AppBackupCheck,
    pub databases: Vec<AppDatabase>,
    pub restore: Option<AppRestore>,
    /// Until then the last restore can be taken back.
    pub undo_until: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct AppRestoreStarted {
    pub deployment_id: String,
    /// Not in the backup, but in use before: they stay as they are.
    #[serde(default)]
    pub kept_disks: Vec<String>,
    /// Neither in the backup nor in use before.
    #[serde(default)]
    pub empty_disks: Vec<String>,
    /// Services whose database is not in the backup: it stays as it is, and the files are older than it.
    #[serde(default)]
    pub kept_databases: Vec<String>,
}

/// Which version of the app a restore starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestoreVersion {
    /// The one that ran at the time of the backup, because old files want the old images.
    Then,
    /// The one that runs now.
    Now,
}

impl RestoreVersion {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Then => "then",
            Self::Now => "now",
        }
    }
}

fn reason_only(reason: Option<&str>) -> RequestOptions<'_> {
    RequestOptions { reason, ..RequestOptions::default() }
}

impl Client {
    pub fn app_backups(&self, of: &Of) -> Result<Json<AppBackups>> {
        self.get(&of.path("/backups")?).map_err(|e| of.none(e))
    }

    /// Made as soon as its server has the time. One that waits already is the one.
    pub fn back_up_app(&self, of: &Of, reason: Option<&str>) -> Result<Change<Json<AppBackup>>> {
        self.change_json(Method::Post, &of.path("/backups")?, None, &reason_only(reason))
    }

    /// Puts the disks of a backup in the place of the app's disks.
    pub fn restore_app(
        &self,
        of: &Of,
        backup_id: &str,
        version: RestoreVersion,
        reason: Option<&str>,
    ) -> Result<Change<Json<AppRestoreStarted>>> {
        let body = json!({ "backup_id": id_segment("backup", backup_id)?, "version": version.as_str() });
        self.change_json(Method::Post, &of.path("/restore")?, Some(&body), &reason_only(reason))
    }

    /// Back to the data and the version from before the last restore.
    pub fn undo_app_restore(&self, of: &Of, reason: Option<&str>) -> Result<Change<Json<AppRestoreStarted>>> {
        self.change_json(Method::Delete, &of.path("/restore")?, None, &reason_only(reason))
    }
}
