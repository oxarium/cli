//! `migrations plan|apply|list`: the platform migrations of the environment's
//! database outside a deployment (`contract/compute.md`, "Migrations").

use std::path::{Path, PathBuf};

use super::Ctx;
use super::db;
use crate::api::Change;
use crate::brand;
use crate::cli::MigrationsCmd;
use crate::deploy::{config, migrations, progress};
use crate::error::{Error, Exit, Result};
use crate::output::short_time;
use crate::prompt;
use crate::sanitize::display;

pub fn run(ctx: &Ctx, cmd: MigrationsCmd) -> Result<Exit> {
    if matches!(cmd, MigrationsCmd::Apply { yes: false, .. }) && !prompt::interactive() {
        return Err(Error::usage("pass --yes to apply without a prompt"));
    }
    let session = ctx.session()?;
    let client = &session.client;
    // The files are read before anything is asked of the API.
    let files = match &cmd {
        MigrationsCmd::Plan { dir } | MigrationsCmd::Apply { dir, .. } => {
            let linked = session.linked.as_ref().and_then(|l| l.path.parent().and_then(Path::parent));
            let dir = migrations_dir(dir.as_deref(), linked)?;
            let files = migrations::collect(&dir)?;
            if files.is_empty() {
                return Err(Error::invalid(format!("{} holds no .sql files", dir.display())));
            }
            Some(migrations::to_json(&files))
        }
        MigrationsCmd::List => None,
    };
    let target = db::resolve(ctx, &session, false)?;
    let database = &target.database.value;
    match (cmd, files) {
        (MigrationsCmd::List, _) => {
            let applied = client.applied_migrations(&database.id)?;
            ctx.show(&applied, |list| {
                let rows: Vec<Vec<String>> = list
                    .data
                    .iter()
                    .map(|m| {
                        vec![
                            m.name.clone(),
                            short_time(&m.applied_at),
                            m.sha256.chars().take(12).collect(),
                            m.deployment_id.clone().unwrap_or_default(),
                        ]
                    })
                    .collect();
                ctx.out.table(&["name", "applied", "sha256", "deployment"], &rows);
            });
        }
        (MigrationsCmd::Plan { .. }, Some(files)) => {
            let plan = client.plan_migrations(&database.id, &files)?;
            ctx.show(&plan, |p| {
                ctx.out.line(&format!("{}: {}", display(&target.label), progress::plan_summary(p)));
                for line in progress::migration_lines(p) {
                    ctx.out.line(&line);
                }
            });
        }
        (MigrationsCmd::Apply { yes, .. }, Some(files)) => {
            let plan = client.plan_migrations(&database.id, &files)?;
            if plan.value.pending.is_empty() {
                if ctx.out.is_json() {
                    ctx.out.json_value(&serde_json::json!({ "applied": [] }));
                } else {
                    ctx.out.success(&format!("{}: nothing to apply", display(&target.label)));
                }
                return Ok(Exit::Ok);
            }
            if !ctx.out.is_json() {
                ctx.out.line(&format!("{}: {}", display(&target.label), progress::plan_summary(&plan.value)));
                for line in progress::migration_lines(&plan.value) {
                    ctx.out.line(&line);
                }
            }
            if !yes {
                let question = if plan.value.destructive {
                    "Apply these migrations? Some statements are DESTRUCTIVE and cannot be undone."
                } else {
                    "Apply these migrations?"
                };
                if !prompt::confirm(question)? {
                    return Err(Error::usage("cancelled; nothing was applied"));
                }
            }
            match client.apply_migrations(&database.id, &files, ctx.reason())? {
                Change::Applied(result) => ctx.show(&result, |r| {
                    ctx.out.success(&format!("Applied {} migration(s) to {}", r.applied.len(), display(&target.label)));
                    for name in &r.applied {
                        ctx.out.line(&format!("  {}", display(name)));
                    }
                }),
                Change::Held(approval) => {
                    ctx.out.held(&approval);
                    return Ok(Exit::HeldForApproval);
                }
            }
        }
        _ => {}
    }
    Ok(Exit::Ok)
}

/// `--dir`, or `[database] migrations` of the linked directory's `oxarium.toml`
/// (the working directory without a link).
fn migrations_dir(dir: Option<&Path>, linked: Option<&Path>) -> Result<PathBuf> {
    if let Some(dir) = dir {
        return Ok(dir.to_owned());
    }
    let base = match linked {
        Some(base) => base.to_owned(),
        None => std::env::current_dir().map_err(|e| Error::io("cannot read the working directory", &e))?,
    };
    match config::load(&base)?.config.database.migrations {
        Some(path) => Ok(base.join(path)),
        None => Err(Error::usage(format!(
            "pass --dir <directory of .sql files>, or set `migrations` under [database] in {}",
            brand::CONFIG_FILE
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_comes_from_the_flag_or_the_file() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(migrations_dir(Some(Path::new("sql")), Some(dir.path())).unwrap(), Path::new("sql"));
        assert!(migrations_dir(None, Some(dir.path())).unwrap_err().to_string().contains("--dir"));
        std::fs::write(dir.path().join("oxarium.toml"), "[database]\nmigrations = \"db/migrations\"\n").unwrap();
        assert_eq!(migrations_dir(None, Some(dir.path())).unwrap(), dir.path().join("db/migrations"));
    }
}
