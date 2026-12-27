//! What there is to say about the disks of a project's own services (`contract/compute.md`, "Disks"). The command and
//! the MCP tool share it.

use super::needs::Reader;
use crate::api::models::Disk;
use crate::brand::{BIN_NAME, CONFIG_FILE};
use crate::output::{format_bytes, short_time};
use crate::sanitize::display;

pub const COLUMNS: [&str; 5] = ["disk", "folder", "size", "backed up", "state"];

pub fn row(disk: &Disk) -> Vec<String> {
    vec![
        disk.name.clone(),
        disk.path.clone().unwrap_or_default(),
        disk.bytes_used.map(format_bytes).unwrap_or_default(),
        if disk.backed_up { "yes" } else { "no" }.to_owned(),
        state_text(disk),
    ]
}

fn state_text(disk: &Disk) -> String {
    match (&disk.lost_at, disk.in_use, &disk.path) {
        (Some(at), ..) => format!("lost with its server {}", short_time(at)),
        (None, false, _) => "no longer used".to_owned(),
        (None, true, None) => "waits for a deployment".to_owned(),
        (None, true, Some(_)) => "in use".to_owned(),
    }
}

/// There is none in `place`.
pub fn none_text(place: &str) -> String {
    format!(
        "No service of {place} has a disk. What has to stay when a new version starts lies on one: `disks = {{ data = \
         \"/data\" }}` under the service in {CONFIG_FILE}."
    )
}

/// What there is to know besides, a line for each. `production`: they are of that, and not of a preview.
pub fn notes(disks: &[Disk], production: bool, reader: Reader) -> Vec<String> {
    let named = |which: fn(&Disk) -> bool| {
        let names: Vec<String> = disks.iter().filter(|disk| which(disk)).map(|disk| display(&disk.name)).collect();
        (!names.is_empty()).then(|| names.join(", "))
    };
    let mut notes = Vec::new();
    if let Some(lost) = named(|disk| disk.lost_at.is_some() && disk.in_use) {
        let (backups, empty) = match reader {
            Reader::Person => (format!("`{BIN_NAME} disks backups`"), format!("`{BIN_NAME} deploy --empty-disks`")),
            Reader::Agent => {
                ("apps_backups".to_owned(), "After asking the user: deploy_create with empty_disks".to_owned())
            }
        };
        notes.push(if production {
            format!(
                "Lost with a server: {lost}. The newest backup comes back by itself or with the next deployment; \
                 {backups} shows how far it is. {empty} begins with empty ones instead."
            )
        } else {
            format!("Lost with a server: {lost}. The next deployment of this preview begins with empty disks.")
        });
    }
    if let Some(unused) = named(|disk| !disk.in_use) {
        notes.push(format!(
            "No longer used: {unused}. That stays, with what is on it, until an admin deletes it in the dashboard."
        ));
    }
    if reader == Reader::Agent && disks.iter().any(|disk| disk.backed_up) {
        notes.push(
            "apps_backups lists the backups of these disks, and apps_restore brings one back. The project's database \
             is not in them."
                .to_owned(),
        );
    }
    notes
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn disk(name: &str, more: Value) -> Disk {
        let mut one = json!({
            "id": "d", "name": name, "service_name": "web", "path": "/data", "bytes_used": 1_288_490_188,
            "in_use": true, "backed_up": true, "lost_at": null, "created_at": "2026-12-27T08:00:00Z"});
        one.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        serde_json::from_value(one).unwrap()
    }

    fn unused(name: &str) -> Disk {
        disk(name, json!({"path": null, "in_use": false}))
    }

    fn lost(name: &str) -> Disk {
        disk(name, json!({"lost_at": "2026-12-27T14:00:00Z"}))
    }

    #[test]
    fn a_disk_in_words() {
        assert_eq!(row(&disk("web/data", json!({}))), ["web/data", "/data", "1.2 GiB", "yes", "in use"]);
        let new = json!({"path": null, "bytes_used": null, "backed_up": false});
        assert_eq!(row(&disk("web/new", new)), ["web/new", "", "", "no", "waits for a deployment"]);
        assert_eq!(row(&unused("web/old"))[4], "no longer used");
        assert_eq!(row(&lost("web/data"))[4], "lost with its server 2026-12-27 14:00:00");
    }

    #[test]
    fn what_there_is_to_know_besides() {
        let said = |disks: &[Disk], production, reader| notes(disks, production, reader).join("\n");
        assert_eq!(said(&[disk("web/data", json!({}))], true, Reader::Person), "");
        let several = [disk("web/data", json!({})), unused("web/old"), unused("jobs/tmp")];
        assert_eq!(
            said(&several, true, Reader::Person),
            "No longer used: web/old, jobs/tmp. That stays, with what is on it, until an admin deletes it in the \
             dashboard."
        );
        assert!(said(&several, true, Reader::Agent).ends_with("The project's database is not in them."));
        let gone = [lost("web/data"), lost("jobs/queue"), disk("api/files", json!({}))];
        let person = said(&gone, true, Reader::Person);
        assert!(
            person.starts_with("Lost with a server: web/data, jobs/queue. The newest backup comes back"),
            "{person}"
        );
        assert!(person.contains("`oxa disks backups` shows how far it is"), "{person}");
        assert!(person.ends_with("`oxa deploy --empty-disks` begins with empty ones instead."), "{person}");
        assert!(said(&gone, true, Reader::Agent).contains("apps_backups shows how far it is"));
        assert!(said(&gone, false, Reader::Person).ends_with("of this preview begins with empty disks."));
        // Nothing waits for one that is lost and that nothing uses.
        let left = [disk("web/old", json!({"path": null, "in_use": false, "lost_at": "2026-12-27T14:00:00Z"}))];
        assert!(said(&left, true, Reader::Person).starts_with("No longer used: web/old."));
    }
}
