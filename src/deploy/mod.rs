//! Compute and deploy (iteration 4, `contract/compute.md`): everything
//! `oxa deploy` does around the API calls. These modules are free of HTTP so
//! that they can be tested on their own.
//!
//! - `choice`: which of several apps in one repository run
//! - `config`: `oxarium.toml` (which services, where the migrations are)
//! - `image`: `image@sha256:…` references
//! - `migrations`: the `.sql` files sent with a deployment
//! - `archive`: the `tar.zst` of the working tree for an upload deployment
//! - `detect`: which builder a service directory needs (DP-03)
//! - `disks`: what a project's own services keep from one version to the next
//! - `docker`: `--build local` through the Docker CLI
//! - `needs`: what the code needs beside itself, made or missing
//! - `progress`: following a deployment, its plan and its exit code
//! - `sdk`: the SDK a starter template carries
//! - `sse`: Server-Sent Events of the live log tail

pub mod archive;
pub mod choice;
pub mod config;
pub mod create;
pub mod detect;
pub mod disks;
pub mod docker;
pub mod image;
pub mod migrations;
pub mod needs;
pub mod progress;
pub mod sdk;
pub mod sse;

use std::path::{Component, Path};

/// A path from a configuration file that must stay inside the project:
/// relative, without `..`, without a root or drive.
pub fn is_contained(path: &str) -> bool {
    !path.is_empty()
        && !path.contains('\0')
        && Path::new(path).components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
}

/// Service names: `^[a-z][a-z0-9-]{0,19}$` (contract).
pub fn is_service_name(name: &str) -> bool {
    let b = name.as_bytes();
    !b.is_empty()
        && b.len() <= 20
        && b[0].is_ascii_lowercase()
        && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contained_paths() {
        for ok in [".", "apps/web", "./db/migrations", "a/./b", "Dockerfile"] {
            assert!(is_contained(ok), "{ok}");
        }
        for bad in ["", "/etc", "../x", "a/../../x", "a/..", "x\0y"] {
            assert!(!is_contained(bad), "{bad:?}");
        }
    }

    #[test]
    fn service_names() {
        for ok in ["web", "api", "a", "nightly-job-2", &"a".repeat(20)] {
            assert!(is_service_name(ok), "{ok}");
        }
        for bad in ["", "Web", "1web", "-web", "we_b", "web/api", &"a".repeat(21)] {
            assert!(!is_service_name(bad), "{bad}");
        }
    }
}
