//! The `@oxarium/sdk` a starter template carries in `vendor/` until it is on npm: which version an app has, before it
//! goes to a server that does not know what it asks for.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use super::config::Service;

/// The SDK's server part in the directory of a service (`scripts/vendor-sdk.mjs`).
const SERVER_PART: &str = "vendor/oxarium-sdk.js";
/// Its first line: `// @oxarium/sdk 0.2.0 (<commit>), server part, …`.
const BANNER: &str = "// @oxarium/sdk ";

/// The version of an SDK that signs people in at the project's own address (0.2 and newer).
pub fn at_project_address(dir: &Path, services: &[Service]) -> Option<String> {
    services.iter().find_map(|service| {
        let path = dir.join(&service.root).join(SERVER_PART);
        let version = path.is_file().then(|| version(&path)).flatten()?;
        let mut numbers = version.split('.').map(|part| part.parse::<u32>().ok());
        let newer = (numbers.next().flatten()?, numbers.next().flatten()?) >= (0, 2);
        newer.then_some(version)
    })
}

fn version(path: &Path) -> Option<String> {
    let mut head = Vec::new();
    File::open(path).ok()?.take(100).read_to_end(&mut head).ok()?;
    let head = String::from_utf8_lossy(&head);
    head.strip_prefix(BANNER)?.split_whitespace().next().map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn service(root: &str) -> Service {
        Service { root: root.to_owned(), ..Service::default_web() }
    }

    #[test]
    fn a_bundled_sdk_is_found_in_the_directory_of_its_service() {
        let dir = tempfile::tempdir().unwrap();
        let services = [service("web"), service("api")];
        assert_eq!(at_project_address(dir.path(), &services), None);
        std::fs::create_dir_all(dir.path().join("api/vendor")).unwrap();
        let file = dir.path().join("api").join(SERVER_PART);
        for (first_line, found) in [
            ("// @oxarium/sdk 0.1.0 (f41b9712e756), server part", None),
            ("// @oxarium/sdk 0.2.0 (b57f017fe7eb), server part", Some("0.2.0")),
            ("// @oxarium/sdk 0.10.3 (b57f017fe7eb), server part", Some("0.10.3")),
            ("// @oxarium/sdk 1.0.0", Some("1.0.0")),
            ("// @oxarium/sdk next", None),
            ("export {};", None),
            ("", None),
        ] {
            std::fs::write(&file, format!("{first_line}\nvar x = 1;\n")).unwrap();
            assert_eq!(at_project_address(dir.path(), &services).as_deref(), found, "{first_line}");
            assert_eq!(at_project_address(dir.path(), &services[..1]), None, "another service's directory");
        }
    }

    /// What `oxa init` writes is what this reads.
    #[test]
    fn the_templates_carry_an_sdk_it_knows() {
        for template in &crate::templates::TEMPLATES {
            let dir = tempfile::tempdir().unwrap();
            for (path, content) in template.files {
                let path = dir.path().join(path);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, content).unwrap();
            }
            let services = crate::deploy::config::load(dir.path()).unwrap().config.services();
            assert!(at_project_address(dir.path(), &services).is_some(), "{}", template.name);
        }
    }
}
