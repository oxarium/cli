//! The source archive of an upload deployment: a `tar.zst` of the working
//! tree (`compute.md`, "Sources"). A sandbox gets the same as a plain `tar`,
//! which every image with a `tar` can unpack.
//!
//! What goes in:
//! - every regular file that `.gitignore` and `.oxaignore` do not exclude
//!   (`.oxaignore` has the same syntax and wins over `.gitignore`);
//! - never `.git` or `.oxa`; by default not `node_modules` and not `.env`,
//!   `.env.*` (a `!pattern` in the root `.oxaignore` brings those back);
//! - symbolic links only when they point inside the tree; they are stored as
//!   links and never followed, so nothing outside the directory is read;
//! - no devices, sockets or pipes.
//!
//! Entries have relative paths, owner 0, a fixed time and mode 644 or 755, in
//! name order: the same tree gives the same archive and the same digest.

use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::path::{Component, Path};

use ignore::WalkBuilder;
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use sha2::{Digest, Sha256};

use crate::brand;
use crate::error::{Error, Result};

/// The contract's limit for the compressed source (`413 source_too_large`).
pub const MAX_SOURCE_BYTES: u64 = 100 * 1024 * 1024;
/// 1980-01-01T00:00:00Z: a fixed time that every tool accepts.
const ENTRY_MTIME: u64 = 315_532_800;
const ZSTD_LEVEL: i32 = 6;
/// Env files that hold no secrets by convention.
const ENV_EXAMPLES: [&str; 4] = [".env.example", ".env.sample", ".env.template", ".env.defaults"];

/// What the archive is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    TarZst,
    Tar,
}

/// A packed working tree.
#[derive(Debug)]
pub struct Packed {
    /// The archive, positioned at its start. An unnamed temporary file: it is
    /// gone when this value is dropped.
    pub file: File,
    pub size_bytes: u64,
    /// Lowercase hex SHA-256 of the archive.
    pub sha256: String,
    /// Regular files and links stored.
    pub entries: usize,
    /// Bytes of the files before compression.
    pub raw_bytes: u64,
    /// Entries left out for safety (links leaving the tree, special files), for a warning.
    pub skipped: Vec<String>,
}

/// Packs `root` into a `tar.zst` of at most `max_bytes`.
pub fn pack(root: &Path, max_bytes: u64) -> Result<Packed> {
    pack_as(root, Format::TarZst, max_bytes)
}

/// [`pack`], as `format`.
pub fn pack_as(root: &Path, format: Format, max_bytes: u64) -> Result<Packed> {
    let root = root.canonicalize().map_err(|e| Error::io(&format!("cannot read {}", root.display()), &e))?;
    let file = tempfile::tempfile().map_err(|e| Error::io("cannot create a temporary file for the archive", &e))?;
    let sink = Sink { file, hasher: Sha256::new(), written: 0, limit: max_bytes };
    let body = match format {
        Format::Tar => Body::Plain(sink),
        Format::TarZst => zstd::stream::write::Encoder::new(sink, ZSTD_LEVEL)
            .map(|encoder| Body::Zstd(Box::new(encoder)))
            .map_err(|e| Error::io("cannot start the compression", &e))?,
    };
    let mut tar = tar::Builder::new(body);
    tar.follow_symlinks(false);

    let mut entries = 0usize;
    let mut raw_bytes = 0u64;
    let mut skipped = Vec::new();
    let too_large = |entries: usize| {
        Error::invalid(format!(
            "the source archive is larger than {}{} after {entries} files; exclude build output, \
             dependencies and data with {} or .gitignore",
            crate::output::format_bytes(max_bytes),
            if format == Format::TarZst { " (compressed)" } else { "" },
            brand::IGNORE_FILE
        ))
    };
    let failed = |path: &Path, e: &io::Error, entries: usize| {
        if e.kind() == io::ErrorKind::FileTooLarge {
            too_large(entries)
        } else {
            Error::io(&format!("cannot pack {}", path.display()), e)
        }
    };

    for entry in walker(&root) {
        let entry = entry
            .map_err(|e| Error::client(crate::error::ClientCode::Io, format!("cannot read the directory: {e}")))?;
        let path = entry.path();
        let Ok(relative) = path.strip_prefix(&root) else { continue };
        if relative.as_os_str().is_empty() {
            continue;
        }
        let Some(name) = entry_name(relative) else {
            skipped.push(format!("{} (the name is not valid UTF-8)", relative.display()));
            continue;
        };
        let meta = std::fs::symlink_metadata(path).map_err(|e| failed(path, &e, entries))?;
        let kind = meta.file_type();
        if kind.is_dir() {
            continue;
        }
        let mut header = tar::Header::new_gnu();
        header.set_mtime(ENTRY_MTIME);
        header.set_uid(0);
        header.set_gid(0);
        if kind.is_symlink() {
            let target = std::fs::read_link(path).map_err(|e| failed(path, &e, entries))?;
            if !link_stays_inside(relative, &target) {
                skipped.push(format!("{name} (a link to {} outside the directory)", target.display()));
                continue;
            }
            header.set_entry_type(tar::EntryType::Symlink);
            header.set_mode(0o777);
            header.set_size(0);
            tar.append_link(&mut header, &name, &target).map_err(|e| failed(path, &e, entries))?;
        } else if kind.is_file() {
            let size = meta.len();
            header.set_entry_type(tar::EntryType::Regular);
            header.set_mode(if is_executable(&meta) { 0o755 } else { 0o644 });
            header.set_size(size);
            let mut reader =
                Counted { inner: File::open(path).map_err(|e| failed(path, &e, entries))?.take(size), read: 0 };
            tar.append_data(&mut header, &name, &mut reader).map_err(|e| failed(path, &e, entries))?;
            if reader.read != size {
                return Err(Error::invalid(format!("{name} changed while it was packed; run the command again")));
            }
            raw_bytes = raw_bytes.saturating_add(size);
        } else {
            skipped.push(format!("{name} (not a regular file)"));
            continue;
        }
        entries += 1;
    }

    let finish = |e: io::Error| failed(&root, &e, entries);
    let mut sink = match tar.into_inner().map_err(finish)? {
        Body::Plain(sink) => sink,
        Body::Zstd(encoder) => encoder.finish().map_err(finish)?,
    };
    sink.file.flush().map_err(finish)?;
    sink.file.rewind().map_err(finish)?;
    let sha256 = sink.hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    Ok(Packed { file: sink.file, size_bytes: sink.written, sha256, entries, raw_bytes, skipped })
}

/// The files of `root` that are not ignored, in name order.
fn walker(root: &Path) -> ignore::Walk {
    let own_ignore = root_ignore(root);
    let base = root.to_owned();
    WalkBuilder::new(root)
        .hidden(false)
        .follow_links(false)
        .ignore(false)
        .git_global(false)
        .git_exclude(false)
        .git_ignore(true)
        .require_git(false)
        .parents(true)
        .add_custom_ignore_filename(brand::IGNORE_FILE)
        .sort_by_file_name(Ord::cmp)
        .filter_entry(move |entry| {
            let Ok(relative) = entry.path().strip_prefix(&base) else { return false };
            let is_dir = entry.file_type().is_some_and(|t| t.is_dir());
            keep(relative, is_dir, own_ignore.as_ref())
        })
        .build()
}

/// The root `.oxaignore`, to let a `!pattern` override a default exclusion.
fn root_ignore(root: &Path) -> Option<Gitignore> {
    let path = root.join(brand::IGNORE_FILE);
    if !path.is_file() {
        return None;
    }
    let mut builder = GitignoreBuilder::new(root);
    builder.add(path);
    builder.build().ok()
}

/// The exclusions that do not come from an ignore file.
fn keep(relative: &Path, is_dir: bool, own_ignore: Option<&Gitignore>) -> bool {
    let Some(name) = relative.file_name().and_then(|n| n.to_str()) else { return true };
    // Never: the repository's history and the local link.
    if name == ".git" || (name == brand::LINK_DIR && is_dir) {
        return false;
    }
    let default_excluded = if is_dir {
        name == "node_modules"
    } else {
        (name == ".env" || name.starts_with(".env.")) && !ENV_EXAMPLES.contains(&name)
    };
    if !default_excluded {
        return true;
    }
    own_ignore.is_some_and(|ignore| ignore.matched_path_or_any_parents(relative, is_dir).is_whitelist())
}

/// The path of an entry: relative, `/`-separated, no `.` or `..`.
fn entry_name(relative: &Path) -> Option<String> {
    let mut parts = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_str()?),
            _ => return None,
        }
    }
    if parts.is_empty() { None } else { Some(parts.join("/")) }
}

/// Whether a link stored at `link` (relative to the root) with this target
/// resolves to a path inside the root, judged from the two paths alone.
fn link_stays_inside(link: &Path, target: &Path) -> bool {
    let mut depth = link.parent().map_or(0, |p| p.components().count());
    for component in target.components() {
        match component {
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
            Component::ParentDir => {
                if depth == 0 {
                    return false;
                }
                depth -= 1;
            }
            Component::RootDir | Component::Prefix(_) => return false,
        }
    }
    true
}

#[cfg(unix)]
fn is_executable(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn is_executable(_meta: &std::fs::Metadata) -> bool {
    false
}

/// Where the tar goes.
enum Body {
    Plain(Sink),
    Zstd(Box<zstd::stream::write::Encoder<'static, Sink>>),
}

impl Write for Body {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Plain(sink) => sink.write(buf),
            Self::Zstd(encoder) => encoder.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Plain(sink) => sink.flush(),
            Self::Zstd(encoder) => encoder.flush(),
        }
    }
}

/// Writes the archive to the file while hashing it and enforcing the limit.
struct Sink {
    file: File,
    hasher: Sha256,
    written: u64,
    limit: u64,
}

impl Write for Sink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.written.saturating_add(buf.len() as u64) > self.limit {
            return Err(io::Error::new(io::ErrorKind::FileTooLarge, "the archive is larger than the limit"));
        }
        self.file.write_all(buf)?;
        self.hasher.update(buf);
        self.written += buf.len() as u64;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// Counts what was read, to notice a file that shrank while it was packed.
struct Counted<R> {
    inner: R,
    read: u64,
}

impl<R: Read> Read for Counted<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.read += n as u64;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn write(root: &Path, name: &str, content: &str) {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    /// Path -> (entry type, content or link target, mode).
    fn unpack(packed: &mut Packed) -> BTreeMap<String, (tar::EntryType, String, u32)> {
        let mut bytes = Vec::new();
        packed.file.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes.len() as u64, packed.size_bytes);
        let digest: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(digest, packed.sha256);
        let mut archive = tar::Archive::new(zstd::stream::read::Decoder::new(&bytes[..]).unwrap());
        let mut entries = BTreeMap::new();
        for entry in archive.entries().unwrap() {
            let mut entry = entry.unwrap();
            let header = entry.header().clone();
            assert_eq!((header.uid().unwrap(), header.gid().unwrap(), header.mtime().unwrap()), (0, 0, ENTRY_MTIME));
            let path = entry.path().unwrap().to_str().unwrap().to_owned();
            let content = match header.entry_type() {
                tar::EntryType::Symlink => entry.link_name().unwrap().unwrap().to_str().unwrap().to_owned(),
                _ => {
                    let mut text = String::new();
                    entry.read_to_string(&mut text).unwrap();
                    text
                }
            };
            entries.insert(path, (header.entry_type(), content, header.mode().unwrap()));
        }
        entries
    }

    fn names(packed: &mut Packed) -> Vec<String> {
        unpack(packed).into_keys().collect()
    }

    #[test]
    fn ignore_rules() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "package.json", "{}");
        write(root, "src/index.js", "console.log(1)");
        write(root, "src/debug.log", "noise");
        write(root, "dist/bundle.js", "built");
        write(root, "docs/guide.md", "text");
        write(root, "docs/drafts/wip.md", "draft");
        write(root, "data/big.bin", "data");
        write(root, "data/keep.txt", "kept");
        write(root, ".gitignore", "dist/\n*.log\n");
        write(root, "docs/.gitignore", "drafts/\n");
        write(root, ".oxaignore", "# not needed by the build\ndata/*\n!data/keep.txt\n");
        write(root, ".dockerignore", "node_modules\n");
        // Never or not by default.
        write(root, ".git/config", "[core]");
        write(root, ".oxa/project.json", "{}");
        write(root, "node_modules/left-pad/index.js", "x");
        write(root, "src/node_modules/y/index.js", "y");
        write(root, ".env", "SECRET=1");
        write(root, ".env.production", "SECRET=2");
        write(root, "api/.env.local", "SECRET=3");
        write(root, ".env.example", "SECRET=");
        write(root, ".envrc", "use nix");

        let mut packed = pack(root, MAX_SOURCE_BYTES).unwrap();
        assert_eq!(
            names(&mut packed),
            [
                ".dockerignore",
                ".env.example",
                ".envrc",
                ".gitignore",
                ".oxaignore",
                "data/keep.txt",
                "docs/.gitignore",
                "docs/guide.md",
                "package.json",
                "src/index.js"
            ]
        );
        assert_eq!(packed.entries, 10);
        assert!(packed.skipped.is_empty());
        assert_eq!(packed.raw_bytes, [13, 7, 7, 12, 48, 4, 8, 4, 2, 14].iter().sum::<u64>());
    }

    #[test]
    fn oxaignore_wins_over_gitignore_and_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, ".gitignore", "generated/\n");
        write(root, ".oxaignore", "!generated/\n!.env.production\n!node_modules/\n*.md\n");
        write(root, "generated/schema.js", "x");
        write(root, ".env.production", "PUBLIC=1");
        write(root, ".env", "SECRET=1");
        write(root, "node_modules/vendored/index.js", "x");
        write(root, "README.md", "x");
        let mut packed = pack(root, MAX_SOURCE_BYTES).unwrap();
        assert_eq!(
            names(&mut packed),
            [".env.production", ".gitignore", ".oxaignore", "generated/schema.js", "node_modules/vendored/index.js"]
        );
    }

    #[test]
    fn archive_is_deterministic_and_keeps_the_executable_bit() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "b.txt", "b");
        write(root, "a/run.sh", "#!/bin/sh\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(root.join("a/run.sh"), std::fs::Permissions::from_mode(0o700)).unwrap();
            std::fs::set_permissions(root.join("b.txt"), std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let mut first = pack(root, MAX_SOURCE_BYTES).unwrap();
        let second = pack(root, MAX_SOURCE_BYTES).unwrap();
        assert_eq!(first.sha256, second.sha256);
        assert_eq!(first.sha256.len(), 64);
        let entries = unpack(&mut first);
        assert_eq!(entries.keys().collect::<Vec<_>>(), ["a/run.sh", "b.txt"]);
        #[cfg(unix)]
        {
            assert_eq!(entries["a/run.sh"].2, 0o755);
            assert_eq!(entries["b.txt"].2, 0o644, "private modes are not copied");
        }
        assert_eq!(entries["a/run.sh"].1, "#!/bin/sh\n");
    }

    #[cfg(unix)]
    #[test]
    fn links_are_stored_only_when_they_stay_inside() {
        use std::os::unix::fs::symlink;
        let outside = tempfile::tempdir().unwrap();
        write(outside.path(), "secret.txt", "outside the tree");
        write(outside.path(), "dir/inner.txt", "outside the tree");
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "lib/real.js", "real");
        symlink("real.js", root.join("lib/alias.js")).unwrap();
        symlink("../lib", root.join("lib/self")).unwrap();
        symlink(outside.path().join("secret.txt"), root.join("abs.txt")).unwrap();
        symlink("../../../../../../etc/passwd", root.join("lib/up.txt")).unwrap();
        symlink(outside.path().join("dir"), root.join("linked-dir")).unwrap();
        symlink("/etc", root.join("etc")).unwrap();

        let mut packed = pack(root, MAX_SOURCE_BYTES).unwrap();
        let skipped = packed.skipped.join("\n");
        for name in ["abs.txt", "lib/up.txt", "linked-dir", "etc"] {
            assert!(skipped.contains(name), "{name}: {skipped}");
        }
        assert_eq!(packed.skipped.len(), 4);
        let entries = unpack(&mut packed);
        assert_eq!(entries.keys().collect::<Vec<_>>(), ["lib/alias.js", "lib/real.js", "lib/self"]);
        assert_eq!(entries["lib/alias.js"], (tar::EntryType::Symlink, "real.js".to_owned(), 0o777));
        assert_eq!(entries["lib/self"].1, "../lib");
        // Nothing outside the tree was read: no content of it is in the archive.
        assert!(entries.values().all(|(_, content, _)| !content.contains("outside the tree")));
        assert!(entries.keys().all(|path| !path.starts_with('/') && !path.split('/').any(|p| p == "..")));
    }

    #[cfg(unix)]
    #[test]
    fn special_files_are_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "a.txt", "a");
        let _listener = std::os::unix::net::UnixListener::bind(root.join("app.sock")).unwrap();
        let mut packed = pack(root, MAX_SOURCE_BYTES).unwrap();
        assert_eq!(packed.skipped, ["app.sock (not a regular file)"]);
        assert_eq!(names(&mut packed), ["a.txt"]);
    }

    #[test]
    fn link_targets() {
        let inside = |link: &str, target: &str| link_stays_inside(Path::new(link), Path::new(target));
        assert!(inside("a.txt", "b.txt"));
        assert!(inside("a/b/link", "../../x"));
        assert!(inside("a/link", "./sub/../file"));
        assert!(inside("a/link", "../a/../b"));
        assert!(!inside("a/link", "../../x"));
        assert!(!inside("link", ".."));
        assert!(!inside("link", "../link"));
        assert!(!inside("a/link", "/etc/passwd"));
        assert!(!inside("a/b/link", "x/../../../../y"));
    }

    #[test]
    fn entry_names() {
        assert_eq!(entry_name(Path::new("a/b.txt")).as_deref(), Some("a/b.txt"));
        assert_eq!(entry_name(Path::new("a")).as_deref(), Some("a"));
        for bad in ["", "../a", "a/../b", "/etc/passwd", "./a"] {
            assert_eq!(entry_name(Path::new(bad)), None, "{bad}");
        }
    }

    #[test]
    fn size_limit_has_a_clear_error() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        // Does not compress: a simple pseudo-random sequence.
        let mut state = 0x9e37_79b9_u32;
        let noise: Vec<u8> = (0..200_000)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                (state >> 24) as u8
            })
            .collect();
        std::fs::write(root.join("blob.bin"), &noise).unwrap();
        write(root, "a.txt", "a");
        let err = pack(root, 64 * 1024).unwrap_err();
        assert_eq!(err.exit(), crate::error::Exit::Invalid);
        let text = err.to_string();
        assert!(text.contains("larger than 64.0 KiB") && text.contains(".oxaignore"), "{text}");
        assert!(pack(root, MAX_SOURCE_BYTES).is_ok());
        assert!(pack(&root.join("missing"), MAX_SOURCE_BYTES).is_err());
    }
}
