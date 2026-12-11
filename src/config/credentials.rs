//! `~/.config/paas/credentials.toml`: API URL and token stored by `login`.
//!
//! Written atomically with mode 0600 inside a 0700 directory. Reading refuses
//! a file that group or others can access, as SSH does for private keys.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::brand;
use crate::error::{Error, Result};

const FILE_NAME: &str = "credentials.toml";
const MAX_FILE_BYTES: u64 = 64 * 1024;

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Credentials {
    pub api_url: String,
    pub token: String,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials").field("api_url", &self.api_url).field("token", &"[redacted]").finish()
    }
}

/// `$XDG_CONFIG_HOME/paas/credentials.toml`, or `~/.config/paas/credentials.toml`.
pub fn default_path() -> Result<PathBuf> {
    let config_home = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .ok_or_else(|| Error::config("cannot locate the config directory: HOME is not set"))?;
    Ok(config_home.join(brand::CONFIG_DIR).join(FILE_NAME))
}

/// Reads the file; `Ok(None)` when it does not exist.
pub fn load(path: &Path) -> Result<Option<Credentials>> {
    let mut file = match fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(Error::config(format!("cannot open {}: {e}", path.display()))),
    };
    // Checked on the open handle, so the file cannot be swapped in between.
    let meta = file.metadata().map_err(|e| Error::config(format!("cannot stat {}: {e}", path.display())))?;
    if !meta.is_file() {
        return Err(Error::config(format!("{} is not a regular file", path.display())));
    }
    check_private(path, &meta)?;
    if meta.len() > MAX_FILE_BYTES {
        return Err(Error::config(format!("{} is too large", path.display())));
    }
    let mut text = String::new();
    file.read_to_string(&mut text).map_err(|e| Error::config(format!("cannot read {}: {e}", path.display())))?;
    // The parse error is not shown: it could quote part of the token.
    let creds: Credentials = toml::from_str(&text).map_err(|_| {
        Error::config(format!(
            "{} is not valid (expected api_url and token); run `{} login` again",
            path.display(),
            brand::BIN_NAME
        ))
    })?;
    Ok(Some(creds))
}

#[cfg(unix)]
fn check_private(path: &Path, meta: &fs::Metadata) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = meta.permissions().mode() & 0o777;
    if mode & 0o077 != 0 {
        return Err(Error::config(format!(
            "refusing to read {}: it is accessible by group or others (mode {mode:o}); run `chmod 600 {}`",
            path.display(),
            path.display()
        )));
    }
    Ok(())
}

#[cfg(not(unix))]
fn check_private(_path: &Path, _meta: &fs::Metadata) -> Result<()> {
    Ok(())
}

/// Writes the file atomically: a new 0600 file in the same directory, then rename.
pub fn save(path: &Path, creds: &Credentials) -> Result<()> {
    let dir = path.parent().ok_or_else(|| Error::config("invalid credentials path"))?;
    create_private_dir(dir)?;
    let text = format!(
        "# Written by `{} login`. Keep this file private (mode 0600).\n{}",
        brand::BIN_NAME,
        toml::to_string(creds).map_err(|e| Error::config(format!("cannot encode credentials: {e}")))?
    );
    let tmp = dir.join(format!(".{FILE_NAME}.{}.tmp", std::process::id()));
    let result = write_new_private(&tmp, text.as_bytes()).and_then(|()| {
        fs::rename(&tmp, path).map_err(|e| Error::config(format!("cannot write {}: {e}", path.display())))
    });
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Deletes the file; `Ok(false)` if there was none.
pub fn remove(path: &Path) -> Result<bool> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(Error::config(format!("cannot delete {}: {e}", path.display()))),
    }
}

fn write_new_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let err = |e: std::io::Error| Error::config(format!("cannot write {}: {e}", path.display()));
    let mut file = options.open(path).map_err(err)?;
    file.write_all(bytes).map_err(err)?;
    file.sync_all().map_err(err)
}

fn create_private_dir(dir: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir).map_err(|e| Error::config(format!("cannot create {}: {e}", dir.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Credentials {
        Credentials { api_url: "https://api.example.com".into(), token: "plt_secret_value".into() }
    }

    #[test]
    fn round_trip_with_private_mode() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("paas").join(FILE_NAME);
        assert_eq!(load(&path).unwrap(), None);
        save(&path, &sample()).unwrap();
        assert_eq!(load(&path).unwrap(), Some(sample()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&path), 0o600);
            assert_eq!(mode(path.parent().unwrap()), 0o700);
        }
        // Overwrite keeps the mode and leaves no temporary file behind.
        save(&path, &Credentials { token: "plt_other".into(), ..sample() }).unwrap();
        assert_eq!(load(&path).unwrap().map(|c| c.token).as_deref(), Some("plt_other"));
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
        assert!(remove(&path).unwrap());
        assert!(!remove(&path).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn refuses_group_or_world_readable() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        save(&path, &sample()).unwrap();
        for mode in [0o644, 0o640, 0o604, 0o660] {
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
            let err = load(&path).unwrap_err();
            assert_eq!(err.code(), "config_error");
            assert!(err.to_string().contains("chmod 600"), "{err}");
            assert!(!err.to_string().contains("plt_secret_value"));
        }
        fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).unwrap();
        assert!(load(&path).unwrap().is_some());
    }

    #[test]
    fn invalid_file_does_not_echo_content() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        write_new_private(&path, b"token = \"plt_leak\"\napi_url = 3\n").unwrap();
        let err = load(&path).unwrap_err();
        assert!(!err.to_string().contains("plt_leak"));
    }

    #[test]
    fn debug_redacts_token() {
        assert!(!format!("{:?}", sample()).contains("secret"));
    }
}
