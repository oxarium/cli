//! `oxarium.toml`: how the repository is built and started (`compute.md`,
//! "Configuration in the repository").
//!
//! The control plane is the authority on the file: it refuses unknown keys
//! (`config_invalid`). The CLI reads only what it needs before any request —
//! the services and their directories, and where the migrations are — and
//! warns about keys the contract does not list instead of refusing them, so a
//! CLI older than the server does not block a valid file.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Deserialize;

use super::{is_contained, is_service_name};
use crate::brand;
use crate::error::{Error, Result};

/// The contract's size limit for the file.
pub const MAX_BYTES: u64 = 64 * 1024;
/// At most 10 services per project.
pub const MAX_SERVICES: usize = 10;
/// Managed variables are never visible to a build.
const MANAGED_VARIABLES: [&str; 2] = ["DATABASE_URL", "DATABASE_MIGRATION_URL"];

const SERVICE_KEYS: [&str; 19] = [
    "kind",
    "root",
    "builder",
    "dockerfile",
    "build",
    "start",
    "output",
    "port",
    "build_env",
    "health",
    "disks",
    "public",
    // Serve this service under a path of another one's hostnames: checked by the control plane.
    "mount",
    "schedule",
    "timeout_s",
    "stop_grace_s",
    "deploy",
    "deploy_strategy",
    "runtime",
];
const HEALTH_KEYS: [&str; 4] = ["path", "interval_s", "timeout_s", "start_timeout_s"];
const DATABASE_KEYS: [&str; 2] = ["migrations", "seed"];
const RELEASE_KEYS: [&str; 2] = ["command", "service"];
const BUILDERS: [&str; 12] =
    ["auto", "dockerfile", "php", "nextjs", "vite", "static", "node", "bun", "go", "rust", "python", "ruby"];
const KINDS: [&str; 4] = ["web", "api", "worker", "cron"];

#[derive(Clone, Debug, Default, Deserialize)]
struct RawConfig {
    #[serde(default)]
    services: BTreeMap<String, RawService>,
    #[serde(default)]
    database: Option<Database>,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct RawService {
    kind: Option<String>,
    root: Option<String>,
    builder: Option<String>,
    dockerfile: Option<String>,
    start: Option<String>,
    output: Option<String>,
    #[serde(default)]
    build_env: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct Database {
    /// Directory of `*.sql` files, applied in name order.
    pub migrations: Option<String>,
    /// Seed SQL for preview databases.
    pub seed: Option<String>,
}

/// One service of the project, as far as the CLI needs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Service {
    pub name: String,
    pub kind: String,
    /// Directory in the repository; `.` is its root.
    pub root: String,
    /// `None` and `auto`: detection decides.
    pub builder: Option<String>,
    pub dockerfile: Option<String>,
    pub start: Option<String>,
    pub output: Option<String>,
    pub build_env: Vec<String>,
}

impl Service {
    /// The service of a project without `oxarium.toml`: `web`, at the root.
    pub fn default_web() -> Self {
        Self {
            name: "web".to_owned(),
            kind: "web".to_owned(),
            root: ".".to_owned(),
            builder: None,
            dockerfile: None,
            start: None,
            output: None,
            build_env: Vec::new(),
        }
    }
}

/// The parsed file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Config {
    /// In name order. Empty only when the file lists none; see [`Config::services`].
    listed: Vec<Service>,
    pub database: Database,
    /// Keys the contract does not list; the control plane will refuse them.
    pub warnings: Vec<String>,
}

impl Config {
    /// The services to deploy: those of the file, or the single service `web`.
    pub fn services(&self) -> Vec<Service> {
        if self.listed.is_empty() { vec![Service::default_web()] } else { self.listed.clone() }
    }
}

/// `oxarium.toml` of a project directory.
#[derive(Clone, Debug, Default)]
pub struct Loaded {
    /// The file as it is, sent as `config` with an `images` deployment. `None`: no file.
    pub text: Option<String>,
    pub config: Config,
}

/// Reads `<dir>/oxarium.toml` if it exists.
pub fn load(dir: &Path) -> Result<Loaded> {
    let path = dir.join(brand::CONFIG_FILE);
    let meta = match std::fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Loaded::default()),
        Err(e) => return Err(Error::io(&format!("cannot read {}", path.display()), &e)),
    };
    if !meta.is_file() {
        return Err(Error::invalid(format!("{} is not a regular file", path.display())));
    }
    if meta.len() > MAX_BYTES {
        return Err(Error::invalid(format!("{} is larger than 64 KiB", path.display())));
    }
    let text = std::fs::read_to_string(&path).map_err(|e| Error::io(&format!("cannot read {}", path.display()), &e))?;
    let config = parse(&text)?;
    Ok(Loaded { text: Some(text), config })
}

/// Parses and checks the file's text.
pub fn parse(text: &str) -> Result<Config> {
    let name = brand::CONFIG_FILE;
    if text.len() as u64 > MAX_BYTES {
        return Err(Error::invalid(format!("{name} is larger than 64 KiB")));
    }
    let table: toml::Table =
        text.parse().map_err(|e: toml::de::Error| Error::invalid(format!("{name}: {}", e.message())))?;
    let raw: RawConfig = toml::from_str(text).map_err(|e| Error::invalid(format!("{name}: {}", e.message())))?;
    if raw.services.len() > MAX_SERVICES {
        return Err(Error::invalid(format!("{name}: at most {MAX_SERVICES} services per project")));
    }
    let mut listed = Vec::with_capacity(raw.services.len());
    for (service, s) in raw.services {
        let bad = |why: String| Error::invalid(format!("{name}: [services.{service}] {why}"));
        if !is_service_name(&service) {
            return Err(Error::invalid(format!(
                "{name}: invalid service name {service:?}: a lowercase letter, then lowercase letters, digits and \
                 dashes (max 20)"
            )));
        }
        let kind = s.kind.unwrap_or_else(|| if service == "web" { "web".to_owned() } else { String::new() });
        if !KINDS.contains(&kind.as_str()) {
            return Err(bad(format!("kind must be one of {}", KINDS.join(", "))));
        }
        if let Some(builder) = &s.builder
            && !BUILDERS.contains(&builder.as_str())
        {
            return Err(bad(format!("builder must be one of {}", BUILDERS.join(", "))));
        }
        let root = s.root.unwrap_or_else(|| ".".to_owned());
        for (key, value) in
            [("root", Some(&root)), ("dockerfile", s.dockerfile.as_ref()), ("output", s.output.as_ref())]
        {
            if let Some(value) = value
                && !is_contained(value)
            {
                return Err(bad(format!("{key} = {value:?} must be a path inside the repository")));
            }
        }
        for key in &s.build_env {
            if !crate::api::url::is_valid_key(key) {
                return Err(bad(format!("build_env: {key:?} is not a variable key")));
            }
            if MANAGED_VARIABLES.contains(&key.as_str()) {
                return Err(bad(format!("build_env: {key} is managed by the platform and never visible to a build")));
            }
        }
        listed.push(Service {
            name: service,
            kind,
            root,
            builder: s.builder.filter(|b| b != "auto"),
            dockerfile: s.dockerfile,
            start: s.start,
            output: s.output,
            build_env: s.build_env,
        });
    }
    let database = raw.database.unwrap_or_default();
    for (key, value) in [("migrations", &database.migrations), ("seed", &database.seed)] {
        if let Some(value) = value
            && !is_contained(value)
        {
            return Err(Error::invalid(format!(
                "{name}: [database] {key} = {value:?} must be a path inside the repository"
            )));
        }
    }
    Ok(Config { listed, database, warnings: unknown_keys(&table) })
}

/// Keys the contract does not list, as `section.key`.
fn unknown_keys(table: &toml::Table) -> Vec<String> {
    fn check(unknown: &mut Vec<String>, prefix: &str, value: Option<&toml::Value>, known: &[&str]) {
        if let Some(toml::Value::Table(t)) = value {
            unknown.extend(t.keys().filter(|k| !known.contains(&k.as_str())).map(|k| format!("{prefix}{k}")));
        }
    }
    let mut unknown = Vec::new();
    for (key, value) in table {
        match key.as_str() {
            "services" => {
                if let toml::Value::Table(services) = value {
                    for (name, service) in services {
                        check(&mut unknown, &format!("services.{name}."), Some(service), &SERVICE_KEYS);
                        let health = service.as_table().and_then(|t| t.get("health"));
                        check(&mut unknown, &format!("services.{name}.health."), health, &HEALTH_KEYS);
                    }
                }
            }
            "database" => check(&mut unknown, "database.", Some(value), &DATABASE_KEYS),
            "release" => check(&mut unknown, "release.", Some(value), &RELEASE_KEYS),
            other => unknown.push(other.to_owned()),
        }
    }
    unknown
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The example of `compute.md`.
    const CONTRACT_EXAMPLE: &str = r#"
[services.web]
kind = "web"
root = "apps/web"                 # default "."
builder = "auto"
dockerfile = "Dockerfile"
build = "pnpm build"
start = "node server.js"
output = "dist"
port = 8080
build_env = ["NEXT_PUBLIC_API_URL"]
health = { path = "/healthz", interval_s = 10, timeout_s = 2, start_timeout_s = 60 }
disks = { data = "/data" }

[services.api]
kind = "api"
root = "apps/api"
public = true

[services.jobs]
kind = "worker"
root = "apps/api"
start = "node dist/worker.js"

[services.nightly]
kind = "cron"
root = "apps/api"
start = "node dist/nightly.js"
schedule = "0 18 * * *"
timeout_s = 900

[database]
migrations = "db/migrations"
seed = "db/seed.sql"

[release]
command = "npx prisma migrate deploy"
service = "api"
"#;

    #[test]
    fn contract_example() {
        let config = parse(CONTRACT_EXAMPLE).unwrap();
        assert!(config.warnings.is_empty(), "{:?}", config.warnings);
        let services = config.services();
        let names: Vec<&str> = services.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["api", "jobs", "nightly", "web"]);
        let web = &services[3];
        assert_eq!((web.root.as_str(), web.kind.as_str()), ("apps/web", "web"));
        assert_eq!(web.builder, None, "auto means detection");
        assert_eq!(web.dockerfile.as_deref(), Some("Dockerfile"));
        assert_eq!(web.build_env, ["NEXT_PUBLIC_API_URL"]);
        assert_eq!(services[1].start.as_deref(), Some("node dist/worker.js"));
        assert_eq!(config.database.migrations.as_deref(), Some("db/migrations"));
        assert_eq!(config.database.seed.as_deref(), Some("db/seed.sql"));
    }

    #[test]
    fn without_services_there_is_one_web_service() {
        for text in ["", "[database]\nmigrations = \"migrations\"\n"] {
            let config = parse(text).unwrap();
            assert_eq!(config.services(), [Service::default_web()]);
        }
        assert!(Loaded::default().text.is_none());
        assert_eq!(Loaded::default().config.services()[0].root, ".");
    }

    #[test]
    fn every_builder_of_the_contract_is_taken() {
        for builder in BUILDERS {
            let config = parse(&format!("[services.web]\nbuilder = \"{builder}\"\n")).unwrap();
            assert_eq!(config.services()[0].builder.as_deref(), Some(builder).filter(|name| *name != "auto"));
            assert_eq!(crate::deploy::detect::Builder::parse(builder).is_some(), builder != "auto", "{builder}");
        }
    }

    #[test]
    fn unknown_keys_are_warnings() {
        let config = parse(
            "name = \"x\"\n[services.web]\nprot = 8080\nhealth = { pth = \"/\" }\n[database]\nmigration = \"m\"\n\
             [release]\ncmd = \"x\"\n",
        )
        .unwrap();
        assert_eq!(
            config.warnings,
            ["database.migration", "name", "release.cmd", "services.web.prot", "services.web.health.pth"]
        );
    }

    #[test]
    fn invalid_files_are_refused_before_anything_is_sent() {
        for (text, want) in [
            ("[services.web\n", "oxarium.toml"),
            ("[services.Web]\nkind = \"web\"\n", "invalid service name"),
            ("[services.api]\n", "kind must be one of"),
            ("[services.api]\nkind = \"job\"\n", "kind must be one of"),
            ("[services.web]\nbuilder = \"cobol\"\n", "builder must be one of"),
            ("[services.web]\nroot = \"../other\"\n", "inside the repository"),
            ("[services.web]\nroot = \"/srv/app\"\n", "inside the repository"),
            ("[services.web]\ndockerfile = \"../../Dockerfile\"\n", "inside the repository"),
            ("[services.web]\nbuild_env = [\"not-a-name\"]\n", "not a variable key"),
            ("[services.web]\nbuild_env = [\"DATABASE_URL\"]\n", "managed by the platform"),
            ("[database]\nmigrations = \"/etc\"\n", "inside the repository"),
            ("[database]\nseed = \"../seed.sql\"\n", "inside the repository"),
            ("[services.web]\nroot = 3\n", "oxarium.toml"),
        ] {
            let err = parse(text).unwrap_err();
            assert_eq!(err.exit(), crate::error::Exit::Invalid, "{text}");
            assert!(err.to_string().contains(want), "{text}: {err}");
        }
        let many: String = (0..11).map(|i| format!("[services.s{i}]\nkind = \"worker\"\n")).collect();
        assert!(parse(&many).unwrap_err().to_string().contains("at most 10"));
        let big = format!("# {}\n", "x".repeat(MAX_BYTES as usize));
        assert!(parse(&big).unwrap_err().to_string().contains("64 KiB"));
    }

    #[test]
    fn load_reads_the_file_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load(dir.path()).unwrap().text.is_none());
        let text = "# kept as written\n[services.api]\nkind = \"api\"\nroot = \"api\"\n";
        std::fs::write(dir.path().join("oxarium.toml"), text).unwrap();
        let loaded = load(dir.path()).unwrap();
        assert_eq!(loaded.text.as_deref(), Some(text));
        assert_eq!(loaded.config.services()[0].name, "api");
        std::fs::remove_file(dir.path().join("oxarium.toml")).unwrap();
        std::fs::create_dir(dir.path().join("oxarium.toml")).unwrap();
        assert!(load(dir.path()).is_err(), "a directory is not a configuration file");
    }

    #[test]
    fn shipped_templates_parse_without_warnings() {
        for text in [
            include_str!("../../templates/nextjs/oxarium.toml"),
            include_str!("../../templates/vite-hono/oxarium.toml"),
        ] {
            let config = parse(text).unwrap();
            assert!(config.warnings.is_empty(), "{:?}", config.warnings);
            assert!(config.services().iter().all(|s| s.builder.as_deref() == Some("dockerfile")));
        }
    }
}
