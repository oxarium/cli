//! `.paas/project.json`: the project a directory is linked to (like `vercel link`).
//!
//! Commands look for it in the working directory and its parents. It holds ids
//! and display names only, never secrets; `.paas/.gitignore` keeps it out of Git.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::api::url::is_uuid;
use crate::brand;
use crate::error::{Error, Result};

const FILE_NAME: &str = "project.json";
const MAX_FILE_BYTES: u64 = 64 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Link {
    pub workspace_id: String,
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_slug: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    /// Default environment name for commands that need one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
}

/// A link file and where it was found.
#[derive(Clone, Debug)]
pub struct Linked {
    pub link: Link,
    pub path: PathBuf,
}

/// Path of the link file inside `dir`.
pub fn path_in(dir: &Path) -> PathBuf {
    dir.join(brand::LINK_DIR).join(FILE_NAME)
}

/// Finds the nearest link file in `start` or its parents.
pub fn find(start: &Path) -> Result<Option<Linked>> {
    for dir in start.ancestors() {
        let path = path_in(dir);
        if path.is_file() {
            return load(&path).map(|link| Some(Linked { link, path }));
        }
    }
    Ok(None)
}

pub fn load(path: &Path) -> Result<Link> {
    let bad = |why: String| Error::config(format!("{}: {why}; run `{} link` again", path.display(), brand::BIN_NAME));
    let meta = fs::metadata(path).map_err(|e| bad(e.to_string()))?;
    if meta.len() > MAX_FILE_BYTES {
        return Err(bad("file is too large".into()));
    }
    let text = fs::read_to_string(path).map_err(|e| bad(e.to_string()))?;
    let link: Link = serde_json::from_str(&text).map_err(|e| bad(format!("invalid JSON ({e})")))?;
    if !is_uuid(&link.workspace_id) || !is_uuid(&link.project_id) {
        return Err(bad("workspace_id and project_id must be UUIDs".into()));
    }
    Ok(link)
}

/// Writes `<dir>/.paas/project.json` and `<dir>/.paas/.gitignore`.
pub fn save(dir: &Path, link: &Link) -> Result<PathBuf> {
    let link_dir = dir.join(brand::LINK_DIR);
    fs::create_dir_all(&link_dir).map_err(|e| Error::io(&format!("cannot create {}", link_dir.display()), &e))?;
    let gitignore = link_dir.join(".gitignore");
    if !gitignore.exists() {
        fs::write(&gitignore, "# Local link to a project; created by the CLI.\n*\n")
            .map_err(|e| Error::io(&format!("cannot write {}", gitignore.display()), &e))?;
    }
    let path = link_dir.join(FILE_NAME);
    let mut text = serde_json::to_string_pretty(link).map_err(|e| Error::config(e.to_string()))?;
    text.push('\n');
    fs::write(&path, text).map_err(|e| Error::io(&format!("cannot write {}", path.display()), &e))?;
    Ok(path)
}

/// Removes the link file (and the `.paas` directory if nothing else is in it).
pub fn remove(path: &Path) -> Result<()> {
    fs::remove_file(path).map_err(|e| Error::io(&format!("cannot delete {}", path.display()), &e))?;
    if let Some(dir) = path.parent() {
        let _ = fs::remove_file(dir.join(".gitignore"));
        let _ = fs::remove_dir(dir); // only succeeds when empty
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const WS: &str = "0193b5e0-7c1a-7d2e-9f00-0123456789ab";
    const PR: &str = "0193b5e0-7c1a-7d2e-9f00-0123456789ac";

    fn sample() -> Link {
        Link {
            workspace_id: WS.into(),
            project_id: PR.into(),
            workspace_slug: Some("acme".into()),
            project_name: Some("shop".into()),
            environment: None,
        }
    }

    #[test]
    fn save_find_from_subdirectory_and_remove() {
        let root = tempfile::tempdir().unwrap();
        let nested = root.path().join("a").join("b");
        fs::create_dir_all(&nested).unwrap();
        assert!(find(&nested).unwrap().is_none());
        let path = save(root.path(), &sample()).unwrap();
        assert!(root.path().join(".paas/.gitignore").is_file());
        let found = find(&nested).unwrap().unwrap();
        assert_eq!(found.link, sample());
        assert_eq!(found.path, path);
        remove(&path).unwrap();
        assert!(!root.path().join(".paas").exists());
    }

    #[test]
    fn rejects_non_uuid_ids() {
        let root = tempfile::tempdir().unwrap();
        let path = save(root.path(), &Link { project_id: "../../etc".into(), ..sample() }).unwrap();
        assert!(load(&path).is_err());
        fs::write(&path, "not json").unwrap();
        assert!(find(root.path()).is_err());
    }
}
