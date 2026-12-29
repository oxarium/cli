//! Which builder a service directory needs (`compute.md`, "Detection", DP-03).
//! First match wins; `builder` in `oxarium.toml` overrides.

use std::path::Path;

use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Builder {
    Dockerfile,
    Php,
    Nextjs,
    Vite,
    Bun,
    Node,
    Go,
    Rust,
    Python,
    Ruby,
    Static,
}

impl Builder {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Dockerfile => "dockerfile",
            Self::Php => "php",
            Self::Nextjs => "nextjs",
            Self::Vite => "vite",
            Self::Bun => "bun",
            Self::Node => "node",
            Self::Go => "go",
            Self::Rust => "rust",
            Self::Python => "python",
            Self::Ruby => "ruby",
            Self::Static => "static",
        }
    }

    /// A `builder` value of `oxarium.toml` (`auto` is not a builder).
    pub fn parse(name: &str) -> Option<Self> {
        [
            Self::Dockerfile,
            Self::Php,
            Self::Nextjs,
            Self::Vite,
            Self::Bun,
            Self::Node,
            Self::Go,
            Self::Rust,
            Self::Python,
            Self::Ruby,
            Self::Static,
        ]
        .into_iter()
        .find(|b| b.as_str() == name)
    }
}

/// `package.json`, as far as detection reads it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Package {
    pub depends_on_next: bool,
    pub depends_on_vite: bool,
    /// The `start` script.
    pub start: Option<String>,
}

/// Reads `<dir>/package.json`; `None` when there is none or it is not JSON.
pub fn package(dir: &Path) -> Option<Package> {
    let path = dir.join("package.json");
    let meta = std::fs::metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > 1024 * 1024 {
        return None;
    }
    let json: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    let depends = |name: &str| {
        ["dependencies", "devDependencies"].iter().any(|section| json.get(section).and_then(|d| d.get(name)).is_some())
    };
    let start = json.get("scripts").and_then(|s| s.get("start")).and_then(Value::as_str).map(str::to_owned);
    Some(Package { depends_on_next: depends("next"), depends_on_vite: depends("vite"), start })
}

/// Where a PHP project has the `index.php` that answers its visitors.
const SERVED: [&str; 6] = [
    "public/index.php",
    "web/index.php",
    "webroot/index.php",
    "public_html/index.php",
    "htdocs/index.php",
    "index.php",
];

/// The builder for `dir`, by the contract's table. `None`: `detection_failed`.
pub fn detect(dir: &Path) -> Option<Builder> {
    let has = |name: &str| dir.join(name).is_file();
    if has("Dockerfile") {
        return Some(Builder::Dockerfile);
    }
    // These three before package.json: such projects build their styles with it.
    if SERVED.iter().any(|name| has(name)) {
        return Some(Builder::Php);
    }
    if has("manage.py") {
        return Some(Builder::Python);
    }
    let gems = has("Gemfile") || has("gems.rb");
    if gems && (has("config.ru") || has("config/application.rb")) {
        return Some(Builder::Ruby);
    }
    if let Some(package) = package(dir) {
        if package.depends_on_next {
            return Some(Builder::Nextjs);
        }
        if package.depends_on_vite && package.start.is_none() {
            return Some(Builder::Vite);
        }
        if has("bun.lock") || has("bun.lockb") {
            return Some(Builder::Bun);
        }
        return Some(Builder::Node);
    }
    if has("go.mod") {
        return Some(Builder::Go);
    }
    if has("Cargo.toml") {
        return Some(Builder::Rust);
    }
    if ["requirements.txt", "pyproject.toml", "Pipfile", "setup.py", "uv.lock"].iter().any(|name| has(name)) {
        return Some(Builder::Python);
    }
    if has("composer.json") || has_php(dir) {
        return Some(Builder::Php);
    }
    // A site that Jekyll makes has a list of gems too, and nothing that answers.
    if gems && !has("_config.yml") && !has("index.html") {
        return Some(Builder::Ruby);
    }
    if has("index.html") {
        return Some(Builder::Static);
    }
    None
}

/// Whether there is a file that PHP answers: served as it is, anybody could read its source.
fn has_php(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else { return false };
    entries
        .flatten()
        .map(|entry| entry.path())
        .any(|path| path.extension().is_some_and(|e| e == "php") && path.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (name, content) in files {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        dir
    }

    #[test]
    fn order_of_the_contract() {
        let next = r#"{"dependencies": {"next": "16.5.1", "react": "19.3.1"}, "scripts": {"start": "next start"}}"#;
        let vite = r#"{"devDependencies": {"vite": "8.4.2"}, "scripts": {"build": "vite build"}}"#;
        let vite_server = r#"{"devDependencies": {"vite": "8.4.2"}, "scripts": {"start": "node server.js"}}"#;
        let node = r#"{"dependencies": {"hono": "5.0.1"}, "scripts": {"start": "node src/index.js"}}"#;
        for (files, want) in [
            (vec![("Dockerfile", "FROM scratch"), ("package.json", next)], Some(Builder::Dockerfile)),
            (vec![("package.json", next), ("bun.lock", "")], Some(Builder::Nextjs)),
            (vec![("package.json", vite), ("index.html", "")], Some(Builder::Vite)),
            (vec![("package.json", vite_server)], Some(Builder::Node)),
            (vec![("package.json", node), ("bun.lockb", "")], Some(Builder::Bun)),
            (vec![("package.json", node), ("go.mod", "")], Some(Builder::Node)),
            (vec![("go.mod", "module x"), ("Cargo.toml", "")], Some(Builder::Go)),
            (vec![("Cargo.toml", "[package]"), ("requirements.txt", "")], Some(Builder::Rust)),
            (vec![("pyproject.toml", ""), ("index.html", "")], Some(Builder::Python)),
            (vec![("requirements.txt", "")], Some(Builder::Python)),
            (vec![("uv.lock", ""), ("index.html", "")], Some(Builder::Python)),
            (vec![("public/index.php", ""), ("package.json", vite), ("package-lock.json", "{}")], Some(Builder::Php)),
            (vec![("index.php", ""), ("Dockerfile", "FROM scratch")], Some(Builder::Dockerfile)),
            (vec![("manage.py", ""), ("package.json", vite)], Some(Builder::Python)),
            (vec![("composer.json", "{}")], Some(Builder::Php)),
            (vec![("send.php", ""), ("index.html", "")], Some(Builder::Php)),
            (vec![("Gemfile", ""), ("config.ru", ""), ("package.json", node)], Some(Builder::Ruby)),
            (vec![("Gemfile", ""), ("config/application.rb", ""), ("package.json", vite)], Some(Builder::Ruby)),
            (vec![("Gemfile", ""), ("package.json", vite)], Some(Builder::Vite)),
            (vec![("Gemfile", ""), ("app.rb", "")], Some(Builder::Ruby)),
            (vec![("Gemfile", ""), ("index.html", "")], Some(Builder::Static)),
            (vec![("index.html", "<html>")], Some(Builder::Static)),
            (vec![("README.md", "")], None),
            (vec![("package.json", "not json"), ("index.html", "")], Some(Builder::Static)),
        ] {
            assert_eq!(detect(dir(&files).path()), want, "{:?}", files.iter().map(|f| f.0).collect::<Vec<_>>());
        }
    }

    #[test]
    fn package_fields() {
        let d = dir(&[("package.json", r#"{"dependencies": {"next": "1"}, "scripts": {"start": "next start"}}"#)]);
        assert_eq!(
            package(d.path()),
            Some(Package { depends_on_next: true, depends_on_vite: false, start: Some("next start".into()) })
        );
        assert_eq!(package(dir(&[]).path()), None);
    }

    #[test]
    fn builder_names_round_trip() {
        for name in ["dockerfile", "php", "nextjs", "vite", "static", "node", "bun", "go", "rust", "python", "ruby"] {
            assert_eq!(Builder::parse(name).map(Builder::as_str), Some(name));
        }
        assert_eq!(Builder::parse("auto"), None);
    }

    #[test]
    fn shipped_templates_are_detected() {
        let templates = Path::new(env!("CARGO_MANIFEST_DIR")).join("templates");
        assert_eq!(detect(&templates.join("nextjs")), Some(Builder::Dockerfile));
        assert_eq!(detect(&templates.join("vite-hono/web")), Some(Builder::Dockerfile));
        assert_eq!(detect(&templates.join("vite-hono/api")), Some(Builder::Dockerfile));
        // Without their Dockerfile they are what the builder templates are named after.
        let package = package(&templates.join("nextjs")).unwrap();
        assert!(package.depends_on_next);
        let web = super::package(&templates.join("vite-hono/web")).unwrap();
        assert!(web.depends_on_vite && web.start.is_none());
    }
}
