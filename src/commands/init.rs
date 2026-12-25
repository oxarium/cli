//! `init --template NAME [DIR]`: write a starter template. No API call.

use std::path::{Component, Path};

use super::Ctx;
use crate::brand;
use crate::cli::InitArgs;
use crate::error::{Error, Exit, Result};
use crate::templates::{self, Template};

pub fn run(ctx: &Ctx, args: &InitArgs) -> Result<Exit> {
    let Some(name) = &args.template else {
        if ctx.out.is_json() {
            let list: Vec<_> =
                templates::TEMPLATES.iter().map(|t| serde_json::json!({ "name": t.name, "about": t.about })).collect();
            ctx.out.json_value(&serde_json::json!({ "data": list }));
        } else {
            let rows: Vec<Vec<String>> =
                templates::TEMPLATES.iter().map(|t| vec![t.name.to_owned(), t.about.to_owned()]).collect();
            ctx.out.table(&["template", "what it is"], &rows);
            ctx.out.note(&format!("Start from one with `{} init --template <name> [dir]`.", brand::BIN_NAME));
        }
        return Ok(Exit::Ok);
    };
    let Some(template) = templates::find(name) else {
        let names: Vec<&str> = templates::TEMPLATES.iter().map(|t| t.name).collect();
        return Err(Error::usage(format!("unknown template {name:?} (templates: {})", names.join(", "))));
    };
    let written = write(template, &args.dir, args.force)?;
    if ctx.out.is_json() {
        ctx.out.json_value(&serde_json::json!({ "template": template.name, "dir": args.dir, "files": written }));
    } else {
        ctx.out.success(&format!("Wrote {} files of {} to {}", written.len(), template.name, args.dir.display()));
        ctx.out.note(&format!(
            "Next: `{bin} link` in that directory, then `{bin} deploy` (or `{bin} deploy --build local`).",
            bin = brand::BIN_NAME
        ));
        ctx.out.note(
            "Sign-in and checkout work on a server of 0.1.0-rc.4 or newer, once sign-in is on for the project and it \
             sells a product `pro_monthly` that grants `pro` (dashboard: Auth, Billing).",
        );
    }
    Ok(Exit::Ok)
}

/// Writes the template's files under `dir`. Nothing is written when a file
/// exists, unless `force`.
fn write(template: &Template, dir: &Path, force: bool) -> Result<Vec<&'static str>> {
    if !force {
        let existing: Vec<&str> =
            template.files.iter().map(|f| f.0).filter(|path| dir.join(path).symlink_metadata().is_ok()).collect();
        if !existing.is_empty() {
            return Err(Error::invalid(format!(
                "{} already has {}; nothing was written (use an empty directory, or --force to overwrite)",
                dir.display(),
                existing.join(", ")
            )));
        }
    }
    // Checked for every file before the first one is written.
    for (path, _) in template.files {
        // The paths are compiled in; still never leave the directory.
        if !Path::new(path).components().all(|c| matches!(c, Component::Normal(_))) {
            return Err(Error::invalid(format!("refusing the template path {path:?}")));
        }
        // A linked directory inside the target would take the file somewhere else.
        let mut inside = dir.to_owned();
        for part in Path::new(path).parent().into_iter().flat_map(Path::components) {
            inside.push(part);
            if inside.symlink_metadata().is_ok_and(|m| m.file_type().is_symlink()) {
                return Err(Error::invalid(format!(
                    "{} is a link; refusing to write {path} through it (nothing was written)",
                    inside.display()
                )));
            }
        }
    }
    let mut written = Vec::new();
    for (path, content) in template.files {
        let target = dir.join(path);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| Error::io(&format!("cannot create {}", parent.display()), &e))?;
        }
        // Replace a link instead of writing through it.
        if target.symlink_metadata().is_ok_and(|m| m.file_type().is_symlink()) {
            std::fs::remove_file(&target)
                .map_err(|e| Error::io(&format!("cannot replace {}", target.display()), &e))?;
        }
        std::fs::write(&target, content).map_err(|e| Error::io(&format!("cannot write {}", target.display()), &e))?;
        written.push(*path);
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_a_template_and_refuses_to_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("shop");
        let template = templates::find("vite-hono").unwrap();
        let written = write(template, &target, false).unwrap();
        assert_eq!(written.len(), template.files.len());
        assert!(target.join("api/src/index.js").is_file() && target.join("oxarium.toml").is_file());
        let config = crate::deploy::config::load(&target).unwrap().config;
        assert_eq!(config.services().len(), 2);

        std::fs::write(target.join("oxarium.toml"), "# mine").unwrap();
        let err = write(template, &target, false).unwrap_err();
        assert!(err.to_string().contains("nothing was written"), "{err}");
        assert_eq!(std::fs::read_to_string(target.join("oxarium.toml")).unwrap(), "# mine");
        write(template, &target, true).unwrap();
        assert_ne!(std::fs::read_to_string(target.join("oxarium.toml")).unwrap(), "# mine");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_replaced_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside.txt");
        std::fs::write(&outside, "keep").unwrap();
        let target = dir.path().join("app");
        std::fs::create_dir(&target).unwrap();
        std::os::unix::fs::symlink(&outside, target.join("package.json")).unwrap();
        let template = templates::find("nextjs").unwrap();
        assert!(write(template, &target, false).is_err());
        write(template, &target, true).unwrap();
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep");
        assert!(target.join("package.json").symlink_metadata().unwrap().is_file());
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_directory_is_not_written_through() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        let target = dir.path().join("app");
        std::fs::create_dir(&target).unwrap();
        std::os::unix::fs::symlink(&outside, target.join("app")).unwrap();
        let template = templates::find("nextjs").unwrap();
        for force in [false, true] {
            let err = write(template, &target, force).unwrap_err();
            assert!(err.to_string().contains("is a link"), "{err}");
        }
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
    }
}
