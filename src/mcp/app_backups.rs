//! MCP tools for the backups of an app's disks and database, on the same checks and words as `apps backups`,
//! `apps backup` and `apps restore`.

use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use super::apps::pick;
use super::tools::{Backend, held};
use crate::api::Change;
use crate::api::app_backups::RestoreVersion;
use crate::apps::backups;
use crate::error::{Error, Result};

/// Backups that `apps_backups` returns by default, and at most.
const LIST_DEFAULT: u32 = 10;
const LIST_MAX: u32 = 50;

/// What an agent gets of the page, and of each backup.
const PAGE: [&str; 8] =
    ["reason", "next_at", "bytes_stored", "on_this_server", "check", "databases", "restore", "undo_until"];
const BACKUP: [&str; 11] = [
    "id",
    "why",
    "state",
    "created_at",
    "moment",
    "whole",
    "databases",
    "bytes",
    "progress",
    "problem",
    "problem_detail",
];

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct AppsBackupsArgs {
    /// Project id, slug or name. Default: the linked project.
    pub project: Option<String>,
    /// Maximum backups to return, the newest first (1-50, default 10).
    #[schemars(range(min = 1, max = 50))]
    pub limit: Option<u32>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct AppsBackupArgs {
    /// Project id, slug or name. Default: the linked project.
    pub project: Option<String>,
    /// Why this change is made; stored in the audit log.
    pub reason: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct AppsRestoreArgs {
    /// Project id, slug or name. Default: the linked project.
    pub project: Option<String>,
    /// Id of a backup from apps_backups whose state is "done".
    pub backup: Option<String>,
    /// Keep the version of the app that runs now. Default false: the version of that time comes back with its disks.
    pub keep_version: Option<bool>,
    /// Instead of `backup`: take the last restore back, possible until `undo_until` of apps_backups.
    pub undo: Option<bool>,
    /// Wait up to this many seconds (max 120) for the deployment to finish. Default 0.
    #[schemars(range(min = 0, max = 120))]
    pub wait_seconds: Option<u64>,
    /// Why this change is made; stored in the audit log.
    pub reason: Option<String>,
}

impl Backend {
    pub fn apps_backups(&self, args: &AppsBackupsArgs) -> Result<Value> {
        let project = self.project(args.project.as_deref())?;
        let page = self.client()?.app_backups(&project.id)?;
        let limit = args.limit.unwrap_or(LIST_DEFAULT).clamp(1, LIST_MAX);
        let raws = page.raw.get("data").and_then(Value::as_array).into_iter().flatten();
        let data: Vec<Value> = raws.take(limit as usize).map(|backup| pick(backup, &BACKUP)).collect();
        let mut value = pick(&page.raw, &PAGE);
        if let Some(object) = value.as_object_mut() {
            object.insert("total".to_owned(), json!(page.value.data.len()));
            object.insert("data".to_owned(), json!(data));
            object.insert("notes".to_owned(), json!(backups::notes(&page.value)));
        }
        Ok(value)
    }

    pub fn apps_backup(&self, args: &AppsBackupArgs) -> Result<Value> {
        let project = self.project(args.project.as_deref())?;
        let client = self.client()?;
        backups::can_back_up(&client.app_backups(&project.id)?.value)?;
        Ok(match client.back_up_app(&project.id, args.reason.as_deref())? {
            Change::Applied(backup) => json!({
                "status": "asked_for",
                "message": "Its server makes it as soon as it has the time. apps_backups shows how far it is.",
                "backup": pick(&backup.raw, &BACKUP),
            }),
            Change::Held(approval) => held(&approval),
        })
    }

    pub fn apps_restore(&self, args: &AppsRestoreArgs) -> Result<Value> {
        let undo = args.undo.unwrap_or(false);
        let id = args.backup.as_deref().filter(|id| !id.trim().is_empty());
        if undo == id.is_some() || (undo && args.keep_version.is_some()) {
            return Err(Error::invalid("pass either backup (with keep_version if wanted) or undo"));
        }
        let project = self.project(args.project.as_deref())?;
        let client = self.client()?;
        let page = client.app_backups(&project.id)?;
        let reason = args.reason.as_deref();
        let started = match id {
            Some(id) => {
                let backup = backups::to_restore(&page.value, id)?;
                let version =
                    if args.keep_version.unwrap_or(false) { RestoreVersion::Now } else { RestoreVersion::Then };
                client
                    .restore_app(&project.id, &backup.id, version, reason)
                    .map_err(|e| backups::restore_error(e, version))?
            }
            None => {
                backups::can_undo(&page.value)?;
                client.undo_app_restore(&project.id, reason)?
            }
        };
        let started = match started {
            Change::Applied(started) => started,
            Change::Held(approval) => return Ok(held(&approval)),
        };
        let deployment = client.deployment(&started.value.deployment_id)?;
        let mut value = self.settle(client, deployment, args.wait_seconds)?;
        if let Some(object) = value.as_object_mut() {
            object.insert("kept_disks".to_owned(), json!(started.value.kept_disks));
            object.insert("empty_disks".to_owned(), json!(started.value.empty_disks));
            object.insert("kept_databases".to_owned(), json!(started.value.kept_databases));
        }
        Ok(value)
    }
}
