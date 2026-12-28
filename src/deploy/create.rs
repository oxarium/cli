//! Creating a deployment, shared by `oxa deploy` and the MCP tools: the
//! `source` of an `images` deployment and the upload flow.

use std::path::Path;

use serde_json::{Map, Value, json};

use super::{archive, config, docker, migrations, sdk};
use crate::api::apps::AppSource;
use crate::api::models::{Deployment, DeploymentCreated, Meta};
use crate::api::{Client, Json};
use crate::brand;
use crate::error::{ClientCode, Error, Result};
use crate::output::format_bytes;
use crate::sanitize::display;

/// Something to tell the person or agent while the source is prepared.
pub enum Notice {
    Info(String),
    Warning(String),
}

/// Images must name services of `oxarium.toml` when the file lists any.
pub fn check_services(loaded: &config::Loaded, images: &docker::Images) -> Result<()> {
    if loaded.text.is_none() {
        return Ok(());
    }
    let services: Vec<String> = loaded.config.services().into_iter().map(|s| s.name).collect();
    match images.keys().find(|name| !services.contains(name)) {
        Some(unknown) => Err(Error::usage(format!(
            "--image: {} has no service {unknown:?} (services: {})",
            brand::CONFIG_FILE,
            services.join(", ")
        ))),
        None => Ok(()),
    }
}

/// What to say before an app goes to a server that is too old for the SDK it carries: the deployment succeeds there,
/// and only the app's log would tell why nobody can sign in.
pub fn sdk_warning(client: &Client, dir: &Path, loaded: &config::Loaded) -> Option<String> {
    let version = sdk::at_project_address(dir, &loaded.config.services())?;
    client.meta().ok().filter(|meta| meta.value.sign_in_before_rc4())?;
    Some(format!(
        "this server is older than 0.1.0-rc.4, which the app's @oxarium/sdk {} needs: nobody can sign in to the app \
         until the server is updated",
        display(&version)
    ))
}

/// `source` of an `images` deployment: the images, `oxarium.toml` as it is,
/// and the migration files and seed it names.
pub fn images_source(dir: &Path, loaded: &config::Loaded, images: &docker::Images) -> Result<Value> {
    let mut source = Map::new();
    source.insert("type".to_owned(), json!("images"));
    source.insert("images".to_owned(), json!(images));
    if let Some(text) = &loaded.text {
        source.insert("config".to_owned(), json!(text));
    }
    if let Some(path) = &loaded.config.database.migrations {
        let files = migrations::collect(&dir.join(path))?;
        source.insert("migrations".to_owned(), migrations::to_json(&files));
    }
    if let Some(path) = &loaded.config.database.seed {
        source.insert("seed".to_owned(), json!(migrations::read_seed(&dir.join(path))?));
    }
    Ok(Value::Object(source))
}

/// `source` of a deployment of the linked repository: a commit, else the newest one of a branch, else of the
/// production branch. `file`: its compose file that runs, with what is said about it.
pub fn repository_source(branch: Option<&str>, commit: Option<&str>, file: Option<&AppSource>) -> Value {
    let mut source = file.map(AppSource::body).unwrap_or_default();
    source.insert("type".to_owned(), json!("git"));
    if let Some(branch) = branch {
        source.insert("branch".to_owned(), json!(branch));
    }
    if let Some(commit) = commit {
        source.insert("sha".to_owned(), json!(commit));
    }
    Value::Object(source)
}

/// A full commit id.
pub fn is_git_sha(sha: &str) -> bool {
    sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The deployment of a creation answer; the presigned upload URL is dropped.
pub fn without_upload(created: Json<DeploymentCreated>) -> Json<Deployment> {
    let mut raw = created.raw;
    if let Some(object) = raw.as_object_mut() {
        object.remove("upload");
    }
    Json { value: created.value.deployment, raw }
}

/// An older server knows no compose file of a repository, and would look for an app in the code instead.
pub fn builds_compose(meta: &Meta) -> Result<()> {
    if meta.has("compose_builds") {
        return Ok(());
    }
    Err(Error::invalid(
        "this server does not build what a compose file of a repository lists. That comes with version 0.3.0, on a server \
         that builds",
    ))
}

/// The same where the code comes from here. A server without an object storage has no place for it.
pub fn builds_compose_from_here(meta: &Meta) -> Result<()> {
    builds_compose(meta)?;
    if meta.has("builds") {
        return Ok(());
    }
    Err(Error::invalid(format!(
        "this server builds the Git repository that a project is linked to, and has no place for code that is sent to it. \
         Link the repository in the project's settings, push, then `{} deploy --from-git --compose <file>` with the file's \
         path in the repository",
        brand::BIN_NAME
    )))
}

/// Packs the directory, creates the deployment, uploads the archive and
/// starts it. `request` holds everything but the archive; its `source` says
/// which compose file is built, if one is.
pub fn upload(
    client: &Client,
    environment_id: &str,
    dir: &Path,
    request: Map<String, Value>,
    reason: Option<&str>,
    notify: impl FnMut(Notice),
) -> Result<Json<DeploymentCreated>> {
    let meta = client.meta()?.value;
    upload_to(client, &meta, environment_id, dir, request, reason, notify)
}

/// [`upload`] with the instance's meta document already read.
pub fn upload_to(
    client: &Client,
    meta: &Meta,
    environment_id: &str,
    dir: &Path,
    mut request: Map<String, Value>,
    reason: Option<&str>,
    mut notify: impl FnMut(Notice),
) -> Result<Json<DeploymentCreated>> {
    if !meta.has("builds") {
        return Err(Error::client(
            ClientCode::Invalid,
            format!(
                "this instance does not build from source (builds_unavailable). Build here and deploy the images: \
                 `{bin} deploy --build local` (needs Docker), or `{bin} deploy --image service=image@sha256:…`",
                bin = brand::BIN_NAME
            ),
        ));
    }
    let packed = archive::pack(dir, archive::MAX_SOURCE_BYTES)?;
    for skipped in &packed.skipped {
        notify(Notice::Warning(format!("not uploaded: {}", display(skipped))));
    }
    if packed.entries == 0 {
        return Err(Error::invalid(format!("{} has no files to upload", dir.display())));
    }
    notify(Notice::Info(format!(
        "Packed {} files ({} -> {})",
        packed.entries,
        format_bytes(packed.raw_bytes),
        format_bytes(packed.size_bytes)
    )));
    let mut source = Map::new();
    source.insert("type".to_owned(), json!("upload"));
    source.insert("sha256".to_owned(), json!(packed.sha256));
    source.insert("size_bytes".to_owned(), json!(packed.size_bytes));
    if let Some(Value::Object(more)) = request.remove("source") {
        source.extend(more);
    }
    request.insert("source".to_owned(), Value::Object(source));
    let created = client.create_deployment(environment_id, &Value::Object(request), reason)?;
    let id = created.value.deployment.id.clone();
    let sent = (|| {
        let upload = created
            .value
            .upload
            .as_ref()
            .ok_or_else(|| Error::invalid_response("the deployment has no upload URL for its source"))?;
        if let Some(max) = upload.max_bytes
            && packed.size_bytes > max
        {
            return Err(Error::invalid(format!(
                "the source archive is {} and the instance accepts {}; exclude files with {} or .gitignore, or use \
                 `{} deploy --build local`",
                format_bytes(packed.size_bytes),
                format_bytes(max),
                brand::IGNORE_FILE,
                brand::BIN_NAME
            )));
        }
        client.put_presigned(&upload.url, &upload.headers, packed.file)?;
        client.start_deployment(&id)
    })();
    match sent {
        Ok(started) => {
            Ok(Json { value: DeploymentCreated { deployment: started.value, upload: None }, raw: started.raw })
        }
        Err(err) => {
            // Do not leave a deployment waiting for an archive that will not come.
            let _ = client.cancel_deployment(&id, Some("the source upload failed"));
            Err(err)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIGEST: &str = "sha256:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08";

    #[test]
    fn images_source_carries_config_migrations_and_seed() {
        let dir = tempfile::tempdir().unwrap();
        let toml =
            "[services.web]\nkind = \"web\"\n\n[database]\nmigrations = \"db/migrations\"\nseed = \"db/seed.sql\"\n";
        std::fs::write(dir.path().join("oxarium.toml"), toml).unwrap();
        std::fs::create_dir_all(dir.path().join("db/migrations")).unwrap();
        std::fs::write(dir.path().join("db/migrations/0002_b.sql"), "select 2;").unwrap();
        std::fs::write(dir.path().join("db/migrations/0001_a.sql"), "select 1;").unwrap();
        std::fs::write(dir.path().join("db/seed.sql"), "insert into t values (1);").unwrap();
        let loaded = config::load(dir.path()).unwrap();
        let images: docker::Images = [("web".to_owned(), format!("r.example/p/web@{DIGEST}"))].into();
        check_services(&loaded, &images).unwrap();
        let source = images_source(dir.path(), &loaded, &images).unwrap();
        assert_eq!(
            source,
            json!({"type": "images", "images": {"web": format!("r.example/p/web@{DIGEST}")}, "config": toml,
                   "migrations": [{"name": "0001_a.sql", "sql": "select 1;"}, {"name": "0002_b.sql", "sql": "select 2;"}],
                   "seed": "insert into t values (1);"})
        );
        let other: docker::Images = [("api".to_owned(), format!("r.example/p/api@{DIGEST}"))].into();
        assert!(check_services(&loaded, &other).unwrap_err().to_string().contains("has no service \"api\""));

        let bare = tempfile::tempdir().unwrap();
        let loaded = config::load(bare.path()).unwrap();
        check_services(&loaded, &other).unwrap();
        assert_eq!(
            images_source(bare.path(), &loaded, &other).unwrap(),
            json!({"type": "images", "images": {"api": format!("r.example/p/api@{DIGEST}")}})
        );
    }

    #[test]
    fn the_linked_repository_is_asked_for_by_commit_by_branch_or_as_it_is() {
        let sha = "a1".repeat(20);
        assert_eq!(repository_source(None, None, None), json!({"type": "git"}));
        assert_eq!(repository_source(Some("next"), None, None), json!({"type": "git", "branch": "next"}));
        assert_eq!(repository_source(None, Some(&sha), None), json!({"type": "git", "sha": sha}));
        let file = AppSource { compose_file: Some("compose.yaml".into()), ..AppSource::default() };
        assert_eq!(
            repository_source(Some("next"), None, Some(&file)),
            json!({"type": "git", "branch": "next", "compose_file": "compose.yaml"})
        );
        assert!(is_git_sha(&sha));
        assert!(!is_git_sha("a1b2c3"));
        assert!(!is_git_sha(&"A1".repeat(20)));
    }

    #[test]
    fn the_upload_url_never_reaches_the_output() {
        let raw = json!({"id": "0193b5e0-7c1a-7d2e-9f00-000000000020", "number": 3, "status": "awaiting_upload",
                         "upload": {"url": "https://bucket.example/src?X-Amz-Signature=secret", "headers": {},
                                    "max_bytes": 1, "expires_at": "2026-12-12T10:00:00Z"}});
        let created = Json { value: serde_json::from_value(raw.clone()).unwrap(), raw };
        let deployment = without_upload(created);
        assert_eq!(deployment.value.number, 3);
        assert!(!deployment.raw.to_string().contains("X-Amz-Signature"));
    }
}
