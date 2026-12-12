//! The platform migrations of a repository (`compute.md`, "Migrations"):
//! plain `.sql` files in one directory, applied in name order.
//!
//! With an `images` deployment and with the standalone endpoints the control
//! plane cannot read the repository, so the files travel in the request.

use std::path::Path;

use serde_json::{Value, json};

use crate::error::{Error, Result};

/// `MigrationFilesRequest`: at most 200 files, 1 MiB in total.
pub const MAX_FILES: usize = 200;
pub const MAX_TOTAL_BYTES: usize = 1024 * 1024;
/// `CreateDeploymentRequest.source.seed`.
pub const MAX_SEED_BYTES: usize = 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MigrationFile {
    pub name: String,
    pub sql: String,
}

/// `^[A-Za-z0-9][A-Za-z0-9._-]{0,127}\.sql$` (contract).
pub fn is_valid_name(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".sql") else { return false };
    let b = stem.as_bytes();
    !b.is_empty()
        && b.len() <= 128
        && b[0].is_ascii_alphanumeric()
        && b.iter().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
}

/// Reads the `*.sql` files directly in `dir`, in name order. Other files are
/// left alone. A `.sql` file that cannot be sent (its name, a symlink, not
/// UTF-8, the limits) is an error rather than skipped: leaving one migration
/// out silently would apply the others out of order.
pub fn collect(dir: &Path) -> Result<Vec<MigrationFile>> {
    let shown = dir.display();
    let entries =
        std::fs::read_dir(dir).map_err(|e| Error::io(&format!("cannot read the migrations in {shown}"), &e))?;
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| Error::io(&format!("cannot read the migrations in {shown}"), &e))?;
        let Ok(name) = entry.file_name().into_string() else {
            return Err(Error::invalid(format!("{shown}: a file name is not valid UTF-8")));
        };
        if !name.to_ascii_lowercase().ends_with(".sql") {
            continue;
        }
        if !is_valid_name(&name) {
            return Err(Error::invalid(format!(
                "{shown}/{name}: migration names start with a letter or digit, contain only letters, digits, '.', \
                 '_' and '-', and end in .sql (at most 132 characters)"
            )));
        }
        let kind = entry.file_type().map_err(|e| Error::io(&format!("cannot read {shown}/{name}"), &e))?;
        if !kind.is_file() {
            return Err(Error::invalid(format!(
                "{shown}/{name} is not a regular file (links and directories are not sent)"
            )));
        }
        names.push(name);
    }
    names.sort_unstable();
    if names.len() > MAX_FILES {
        return Err(Error::invalid(format!("{shown} holds {} migrations; at most {MAX_FILES} are sent", names.len())));
    }
    let mut files = Vec::with_capacity(names.len());
    let mut total = 0usize;
    for name in names {
        let path = dir.join(&name);
        let bytes = std::fs::read(&path).map_err(|e| Error::io(&format!("cannot read {}", path.display()), &e))?;
        total = total.saturating_add(bytes.len());
        if total > MAX_TOTAL_BYTES {
            return Err(Error::invalid(format!("the migrations in {shown} are larger than 1 MiB in total")));
        }
        let sql =
            String::from_utf8(bytes).map_err(|_| Error::invalid(format!("{} is not valid UTF-8", path.display())))?;
        files.push(MigrationFile { name, sql });
    }
    Ok(files)
}

/// Reads the seed SQL of preview databases.
pub fn read_seed(path: &Path) -> Result<String> {
    let meta =
        std::fs::symlink_metadata(path).map_err(|e| Error::io(&format!("cannot read {}", path.display()), &e))?;
    if !meta.is_file() {
        return Err(Error::invalid(format!("{} is not a regular file", path.display())));
    }
    if meta.len() > MAX_SEED_BYTES as u64 {
        return Err(Error::invalid(format!("{} is larger than 1 MiB", path.display())));
    }
    std::fs::read_to_string(path).map_err(|_| Error::invalid(format!("{} is not valid UTF-8", path.display())))
}

/// The `files` / `migrations` array of a request.
pub fn to_json(files: &[MigrationFile]) -> Value {
    Value::Array(files.iter().map(|f| json!({ "name": f.name, "sql": f.sql })).collect())
}

/// Checks files given inline (the MCP tools) against the same limits.
pub fn check(files: &[MigrationFile]) -> Result<()> {
    if files.len() > MAX_FILES {
        return Err(Error::invalid(format!("at most {MAX_FILES} migration files per request")));
    }
    if let Some(bad) = files.iter().find(|f| !is_valid_name(&f.name)) {
        return Err(Error::invalid(format!(
            "{:?} is not a migration file name (letters, digits, . _ -, .sql)",
            bad.name
        )));
    }
    if files.iter().map(|f| f.sql.len()).sum::<usize>() > MAX_TOTAL_BYTES {
        return Err(Error::invalid("the migration files are larger than 1 MiB in total"));
    }
    let mut names: Vec<&str> = files.iter().map(|f| f.name.as_str()).collect();
    names.sort_unstable();
    if names.windows(2).any(|w| w[0] == w[1]) {
        return Err(Error::invalid("two migration files have the same name"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, name: &str, content: &[u8]) {
        std::fs::write(dir.join(name), content).unwrap();
    }

    #[test]
    fn names() {
        for ok in ["0001_init.sql", "2026-12-12.add-orders.sql", "a.sql", &format!("{}.sql", "a".repeat(128))] {
            assert!(is_valid_name(ok), "{ok}");
        }
        for bad in [
            ".sql",
            "_x.sql",
            "x.SQL",
            "x.sql.bak",
            "a b.sql",
            "../x.sql",
            "x/y.sql",
            "é.sql",
            &format!("{}.sql", "a".repeat(129)),
        ] {
            assert!(!is_valid_name(bad), "{bad}");
        }
    }

    #[test]
    fn collects_sql_files_in_name_order() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "0002_orders.sql", b"create table orders ();");
        write(dir.path(), "0001_init.sql", b"create table users ();");
        write(dir.path(), "0010_last.sql", b"-- oxarium: no-transaction\ncreate index concurrently i on users (id);");
        write(dir.path(), "README.md", b"not a migration");
        std::fs::create_dir(dir.path().join("archive")).unwrap();
        write(&dir.path().join("archive"), "0000_old.sql", b"select 1;");
        let files = collect(dir.path()).unwrap();
        let names: Vec<&str> = files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["0001_init.sql", "0002_orders.sql", "0010_last.sql"]);
        assert_eq!(files[0].sql, "create table users ();");
        assert_eq!(to_json(&files[..1]), json!([{"name": "0001_init.sql", "sql": "create table users ();"}]));
        assert!(collect(&dir.path().join("missing")).is_err());
        let empty = tempfile::tempdir().unwrap();
        assert!(collect(empty.path()).unwrap().is_empty());
    }

    #[test]
    fn a_file_that_cannot_be_sent_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "0001 init.sql", b"select 1;");
        assert!(collect(dir.path()).unwrap_err().to_string().contains("migration names"));

        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "0001.SQL", b"select 1;");
        assert!(collect(dir.path()).is_err(), "an upper-case extension is not skipped silently");

        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "0001_bin.sql", &[0xff, 0xfe, 0x00]);
        assert!(collect(dir.path()).unwrap_err().to_string().contains("UTF-8"));

        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("0001_dir.sql")).unwrap();
        assert!(collect(dir.path()).unwrap_err().to_string().contains("regular file"));
    }

    #[cfg(unix)]
    #[test]
    fn links_are_not_followed() {
        let outside = tempfile::tempdir().unwrap();
        write(outside.path(), "secret.txt", b"not for the API");
        let dir = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path().join("secret.txt"), dir.path().join("0001_link.sql")).unwrap();
        let err = collect(dir.path()).unwrap_err();
        assert!(err.to_string().contains("regular file"), "{err}");
        assert!(read_seed(&dir.path().join("0001_link.sql")).is_err());
    }

    #[test]
    fn limits() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..=MAX_FILES {
            write(dir.path(), &format!("{i:04}.sql"), b"select 1;");
        }
        assert!(collect(dir.path()).unwrap_err().to_string().contains("at most 200"));

        let dir = tempfile::tempdir().unwrap();
        let half = vec![b'-'; MAX_TOTAL_BYTES / 2];
        write(dir.path(), "0001.sql", &half);
        write(dir.path(), "0002.sql", &half);
        assert_eq!(collect(dir.path()).unwrap().len(), 2, "exactly 1 MiB is allowed");
        write(dir.path(), "0003.sql", b"-");
        assert!(collect(dir.path()).unwrap_err().to_string().contains("1 MiB"));

        let seed = dir.path().join("seed.sql");
        std::fs::write(&seed, vec![b'-'; MAX_SEED_BYTES + 1]).unwrap();
        assert!(read_seed(&seed).unwrap_err().to_string().contains("1 MiB"));
        std::fs::write(&seed, "insert into t values (1);").unwrap();
        assert_eq!(read_seed(&seed).unwrap(), "insert into t values (1);");
    }

    #[test]
    fn inline_files_are_checked() {
        let file = |name: &str, sql: &str| MigrationFile { name: name.into(), sql: sql.into() };
        assert!(check(&[file("0001.sql", "select 1"), file("0002.sql", "select 2")]).is_ok());
        assert!(check(&[file("../x.sql", "")]).is_err());
        assert!(check(&[file("a.sql", ""), file("a.sql", "")]).unwrap_err().to_string().contains("same name"));
        assert!(check(&[file("a.sql", &"x".repeat(MAX_TOTAL_BYTES + 1))]).is_err());
        let many: Vec<MigrationFile> = (0..=MAX_FILES).map(|i| file(&format!("{i}.sql"), "")).collect();
        assert!(check(&many).is_err());
    }
}
