//! The starter templates of `templates/`, built into the binary for
//! `oxa init --template`, and the builder templates `oxa deploy --build local`
//! uses for a service without a Dockerfile (the same pinned Dockerfiles).
//!
//! The file lists are checked against the directories by a test, so a file
//! added to a template cannot be forgotten here.

use crate::deploy::detect::Builder;

pub struct Template {
    pub name: &'static str,
    pub about: &'static str,
    /// Path inside the template and content.
    pub files: &'static [(&'static str, &'static str)],
}

macro_rules! template_files {
    ($dir:literal: $($path:literal),+ $(,)?) => {
        &[$(($path, include_str!(concat!("../templates/", $dir, "/", $path)))),+]
    };
}

pub const TEMPLATES: [Template; 2] = [
    Template {
        name: "nextjs",
        about: "Next.js full-stack app (standalone output): one web service",
        files: template_files!("nextjs":
            ".dockerignore",
            ".gitignore",
            "Dockerfile",
            "app/api/health/route.js",
            "app/api/hello/route.js",
            "app/layout.js",
            "app/page.js",
            "next.config.mjs",
            "oxarium.toml",
            "package-lock.json",
            "package.json",
            "public/robots.txt",
        ),
    },
    Template {
        name: "vite-hono",
        about: "Vite front end and Hono API: a static web service and an api service",
        files: template_files!("vite-hono":
            ".gitignore",
            "api/.dockerignore",
            "api/Dockerfile",
            "api/package-lock.json",
            "api/package.json",
            "api/src/index.js",
            "oxarium.toml",
            "web/.dockerignore",
            "web/Dockerfile",
            "web/index.html",
            "web/package-lock.json",
            "web/package.json",
            "web/public/healthz",
            "web/src/main.js",
            "web/src/style.css",
            "web/vite.config.js",
        ),
    },
];

pub fn find(name: &str) -> Option<&'static Template> {
    TEMPLATES.iter().find(|t| t.name == name)
}

/// The builder template for a service without a Dockerfile: the Dockerfile
/// and the ignore file that goes with it. `None`: no local template yet.
pub fn builder(builder: Builder) -> Option<(&'static str, &'static str)> {
    const NODE_IGNORE: &str = "node_modules\n.next\ndist\n.git\n.oxa\n.env\n.env.*\n";
    match builder {
        Builder::Nextjs => Some((include_str!("../templates/nextjs/Dockerfile"), NODE_IGNORE)),
        Builder::Vite => Some((include_str!("../templates/vite-hono/web/Dockerfile"), NODE_IGNORE)),
        Builder::Node => Some((include_str!("../templates/vite-hono/api/Dockerfile"), NODE_IGNORE)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn files_on_disk(dir: &Path, prefix: &str, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name().into_string().unwrap();
            let path = format!("{prefix}{name}");
            if entry.file_type().unwrap().is_dir() {
                // Left behind by a local `npm install` or build; ignored by Git.
                if !["node_modules", ".next", "dist"].contains(&name.as_str()) {
                    files_on_disk(&entry.path(), &format!("{path}/"), out);
                }
            } else {
                out.push(path);
            }
        }
    }

    #[test]
    fn embedded_files_match_the_directories() {
        for template in &TEMPLATES {
            let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("templates").join(template.name);
            let mut on_disk = Vec::new();
            files_on_disk(&dir, "", &mut on_disk);
            on_disk.sort();
            let embedded: Vec<&str> = template.files.iter().map(|f| f.0).collect();
            assert_eq!(embedded, on_disk, "template {}", template.name);
            assert!(template.files.iter().any(|f| f.0 == "oxarium.toml"));
        }
        assert!(find("nextjs").is_some() && find("vite-hono").is_some() && find("rails").is_none());
    }

    /// What the brief asks of every Dockerfile: pinned bases, a non-root user, `$PORT`.
    #[test]
    fn dockerfiles_are_pinned_and_unprivileged() {
        let dockerfiles: Vec<(&str, &str)> = TEMPLATES
            .iter()
            .flat_map(|t| t.files.iter().filter(|f| f.0.ends_with("Dockerfile")).map(|f| (f.0, f.1)))
            .collect();
        assert_eq!(dockerfiles.len(), 3);
        for (path, text) in dockerfiles {
            let images: Vec<&str> = text.lines().filter(|l| l.starts_with("ARG ") && l.contains("_IMAGE=")).collect();
            assert_eq!(images.len(), 2, "{path}");
            for image in images {
                let digest = image.rsplit_once("@sha256:").map(|(_, d)| d).unwrap_or("");
                assert!(digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()), "{path}: {image}");
            }
            for from in text.lines().filter(|l| l.starts_with("FROM ")) {
                assert!(from.starts_with("FROM ${NODE_IMAGE}") || from.starts_with("FROM ${RUNTIME_IMAGE}"), "{from}");
            }
            let user = text.lines().rev().find(|l| l.starts_with("USER ")).unwrap_or("");
            assert!(user != "USER root" && user != "USER 0" && !user.is_empty(), "{path}: {user}");
            assert!(text.contains("PORT"), "{path}");
            assert!(text.contains("npm ci"), "{path}: installs from the lockfile");
            assert!(!text.contains("latest"), "{path}");
        }
    }

    #[test]
    fn dependencies_are_pinned_exactly() {
        for template in &TEMPLATES {
            for (path, text) in template.files.iter().filter(|f| f.0.ends_with("package.json")) {
                let json: serde_json::Value = serde_json::from_str(text).unwrap();
                let lock = path.replace("package.json", "package-lock.json");
                assert!(template.files.iter().any(|f| f.0 == lock), "{path} has no lockfile");
                for section in ["dependencies", "devDependencies"] {
                    let Some(deps) = json.get(section).and_then(|d| d.as_object()) else { continue };
                    for (name, version) in deps {
                        let v = version.as_str().unwrap();
                        assert!(v.bytes().next().is_some_and(|b| b.is_ascii_digit()), "{path}: {name} {v}");
                    }
                }
            }
        }
    }

    #[test]
    fn builder_templates() {
        for b in [Builder::Nextjs, Builder::Vite, Builder::Node] {
            let (dockerfile, ignore) = builder(b).unwrap();
            assert!(dockerfile.contains("oxarium_build_env") && ignore.contains("node_modules"));
        }
        assert!(builder(Builder::Go).is_none() && builder(Builder::Dockerfile).is_none());
    }
}
