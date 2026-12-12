//! Image references of an `images` deployment: `service=image@sha256:…`.
//!
//! Every image is pinned by digest (`compute.md`, principle 1). A tag alone is
//! refused: it can move between the plan a human approves and the release.

use std::collections::BTreeMap;

use super::is_service_name;
use crate::error::{Error, Result};

/// `CreateDeploymentRequest.source.images`: at most 10, each at most 512 characters.
pub const MAX_IMAGES: usize = 10;
pub const MAX_REFERENCE_CHARS: usize = 512;
/// The service of a bare `image@sha256:…` and of a project without `oxarium.toml`.
pub const DEFAULT_SERVICE: &str = "web";

/// Checks `repository[:tag]@sha256:<64 hex>` and returns it unchanged.
pub fn parse_reference(reference: &str) -> Result<&str, String> {
    let Some((name, digest)) = reference.rsplit_once('@') else {
        return Err(format!(
            "{reference:?} has no digest: a tag can move, so images are deployed as image@sha256:<digest> \
             (`docker buildx imagetools inspect <image>` or the output of `docker push` shows it)"
        ));
    };
    let Some(hex) = digest.strip_prefix("sha256:") else {
        return Err(format!("{reference:?}: the digest must be sha256:<64 hex characters>"));
    };
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return Err(format!("{reference:?}: the digest must be sha256: followed by 64 lowercase hex characters"));
    }
    let valid_name = !name.is_empty()
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/' | b':'))
        && name.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric())
        && !name.contains("//")
        && !name.ends_with(['/', ':']);
    if !valid_name {
        return Err(format!("{reference:?}: the part before @ is not a repository name"));
    }
    if reference.len() > MAX_REFERENCE_CHARS {
        return Err(format!("the image reference is longer than {MAX_REFERENCE_CHARS} characters"));
    }
    Ok(reference)
}

/// Parses the `--image` values: `service=image@sha256:…`, or a bare
/// `image@sha256:…` for the service `web`.
pub fn parse_arguments(arguments: &[String]) -> Result<BTreeMap<String, String>> {
    let mut images = BTreeMap::new();
    for argument in arguments {
        let (service, reference) = match argument.split_once('=') {
            Some((service, reference)) => (service, reference),
            None => (DEFAULT_SERVICE, argument.as_str()),
        };
        if !is_service_name(service) {
            return Err(Error::usage(format!(
                "--image {argument:?}: {service:?} is not a service name (use service=image@sha256:…)"
            )));
        }
        let reference = parse_reference(reference).map_err(|why| Error::usage(format!("--image: {why}")))?;
        if images.insert(service.to_owned(), reference.to_owned()).is_some() {
            return Err(Error::usage(format!("--image: the service {service:?} is given twice")));
        }
    }
    if images.len() > MAX_IMAGES {
        return Err(Error::usage(format!("at most {MAX_IMAGES} images per deployment")));
    }
    Ok(images)
}

/// `host/ref/service`: the repository of a service in the instance's registry.
pub fn repository(registry_host: &str, project_ref: &str, service: &str) -> String {
    format!("{registry_host}/{project_ref}/{service}")
}

/// A registry host as docker takes it: `host[:port]`, no scheme or path.
pub fn is_registry_host(host: &str) -> bool {
    let (name, port) = match host.rsplit_once(':') {
        Some((name, port)) => (name, Some(port)),
        None => (host, None),
    };
    !name.is_empty()
        && name.len() <= 253
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
        && name.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric())
        && port.is_none_or(|p| !p.is_empty() && p.parse::<u16>().is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIGEST: &str = "sha256:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08";

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn digests_are_required() {
        for ok in [
            format!("registry.example.com/p4k9x2m7qa/web@{DIGEST}"),
            format!("127.0.0.1:5490/p4k9x2m7qa/web:d-12@{DIGEST}"),
            format!("ghcr.io/acme/shop_api@{DIGEST}"),
            format!("nginx@{DIGEST}"),
        ] {
            assert_eq!(parse_reference(&ok), Ok(ok.as_str()));
        }
        for (bad, why) in [
            ("nginx", "no digest"),
            ("nginx:latest", "no digest"),
            ("registry.example.com/p/web:v1", "no digest"),
            ("nginx@sha512:abc", "sha256"),
            ("nginx@sha256:abc", "64 lowercase hex"),
            (&format!("nginx@{}", DIGEST.to_uppercase()), "sha256"),
            (&format!("@{DIGEST}"), "repository name"),
            (&format!("-x@{DIGEST}"), "repository name"),
            (&format!("a b@{DIGEST}"), "repository name"),
            (&format!("a//b@{DIGEST}"), "repository name"),
            (&format!("a/@{DIGEST}"), "repository name"),
            (&format!("$(id)@{DIGEST}"), "repository name"),
        ] {
            let err = parse_reference(bad).unwrap_err();
            assert!(err.contains(why), "{bad}: {err}");
        }
        let long = format!("{}@{DIGEST}", "a".repeat(MAX_REFERENCE_CHARS));
        assert!(parse_reference(&long).unwrap_err().contains("longer than"));
    }

    #[test]
    fn arguments_name_services() {
        let web = format!("r.example.com/p/web@{DIGEST}");
        let api = format!("r.example.com/p/api@{DIGEST}");
        let images = parse_arguments(&args(&[&format!("api={api}"), &web])).unwrap();
        assert_eq!(images.len(), 2);
        assert_eq!(images["web"], web, "a bare reference is the service web");
        assert_eq!(images["api"], api);

        let twice = parse_arguments(&args(&[&web, &format!("web={web}")])).unwrap_err();
        assert!(twice.to_string().contains("given twice"));
        let name = parse_arguments(&args(&[&format!("Web={web}")])).unwrap_err();
        assert_eq!(name.exit(), crate::error::Exit::Usage);
        let tag = parse_arguments(&args(&["web=nginx:1.27"])).unwrap_err();
        assert!(tag.to_string().contains("no digest"), "{tag}");
        let many: Vec<String> = (0..11).map(|i| format!("s{i}={web}")).collect();
        assert!(parse_arguments(&many).unwrap_err().to_string().contains("at most 10"));
        assert!(parse_arguments(&[]).unwrap().is_empty());
    }

    #[test]
    fn repositories_and_hosts() {
        assert_eq!(repository("registry.example.com", "p4k9x2m7qa", "web"), "registry.example.com/p4k9x2m7qa/web");
        for ok in ["registry.example.com", "127.0.0.1:5490", "localhost:5000", "r"] {
            assert!(is_registry_host(ok), "{ok}");
        }
        for bad in ["", "https://r.example.com", "r.example.com/path", "r:port", "r:", "-r", "r example", "a@b"] {
            assert!(!is_registry_host(bad), "{bad}");
        }
    }
}
