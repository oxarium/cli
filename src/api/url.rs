//! API base URL validation, path segment checks and query encoding.

use crate::brand;
use crate::error::{Error, Result};

/// A validated API base URL, without a trailing slash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApiUrl(String);

impl ApiUrl {
    /// Accepts `https://host[:port][/prefix][/v1]`. Plain `http://` is accepted only
    /// for loopback hosts (local development), unless `OXA_ALLOW_INSECURE_HTTP=1`,
    /// so a bearer token is never sent in clear text by accident.
    pub fn parse(input: &str) -> Result<Self> {
        let allow_insecure = brand::env_value("ALLOW_INSECURE_HTTP").is_some_and(|v| v == "1");
        Self::parse_with(input, allow_insecure)
    }

    fn parse_with(input: &str, allow_insecure: bool) -> Result<Self> {
        let s = input.trim();
        let invalid = |why: &str| Error::config(format!("invalid API URL {s:?}: {why}"));
        let (scheme, rest) = s.split_once("://").ok_or_else(|| invalid("expected https://host"))?;
        let scheme = scheme.to_ascii_lowercase();
        if scheme != "https" && scheme != "http" {
            return Err(invalid("scheme must be https"));
        }
        if rest.contains(['?', '#']) {
            return Err(invalid("query and fragment are not allowed"));
        }
        let (authority, path) = match rest.find('/') {
            Some(i) => rest.split_at(i),
            None => (rest, ""),
        };
        if authority.contains('@') {
            return Err(invalid("credentials in the URL are not allowed"));
        }
        if authority.chars().any(|c| c.is_whitespace() || c.is_control()) || path.chars().any(char::is_control) {
            return Err(invalid("contains whitespace or control characters"));
        }
        let host = host_of(authority).ok_or_else(|| invalid("missing or malformed host"))?;
        if scheme == "http" && !allow_insecure && !is_loopback(host) {
            return Err(invalid(&format!(
                "plain http is only allowed for localhost (set {}=1 to override)",
                brand::env_var("ALLOW_INSECURE_HTTP")
            )));
        }
        // The console shows the API's address with its version, which every request here adds itself.
        let path = path.trim_end_matches('/');
        let path = path.strip_suffix("/v1").unwrap_or(path);
        Ok(Self(format!("{scheme}://{authority}{path}")))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// A presigned upload URL from the API: `https`, or `http` to loopback
    /// (the development object store). Unlike the API URL it carries a query.
    pub fn parse_upload(input: &str) -> Result<Self> {
        let invalid = |why: &str| Error::invalid_response(format!("the API returned an unusable upload URL: {why}"));
        let (scheme, rest) = input.split_once("://").ok_or_else(|| invalid("no scheme"))?;
        let scheme = scheme.to_ascii_lowercase();
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        if authority.contains('@') || input.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(invalid("credentials or control characters in the URL"));
        }
        let host = host_of(authority).ok_or_else(|| invalid("missing or malformed host"))?;
        let allow_insecure = brand::env_value("ALLOW_INSECURE_HTTP").is_some_and(|v| v == "1");
        match scheme.as_str() {
            "https" => {}
            "http" if allow_insecure || is_loopback(host) => {}
            "http" => return Err(invalid("plain http to a host that is not loopback")),
            _ => return Err(invalid("scheme must be https")),
        }
        Ok(Self(format!("{scheme}://{authority}")))
    }

    /// `host[:port]`.
    pub fn host(&self) -> &str {
        self.0.split_once("://").map_or("", |(_, rest)| rest.split('/').next().unwrap_or(""))
    }
}

impl std::fmt::Display for ApiUrl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Host part of `host[:port]` or `[v6][:port]`.
fn host_of(authority: &str) -> Option<&str> {
    let (host, port) = if authority.starts_with('[') {
        let end = authority.find(']')?;
        let (host, rest) = authority.split_at(end + 1);
        if rest.is_empty() { (host, None) } else { (host, Some(rest.strip_prefix(':')?)) }
    } else {
        match authority.rsplit_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        }
    };
    if let Some(port) = port
        && (port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) || port.parse::<u16>().is_err())
    {
        return None;
    }
    if host.is_empty() || host == "[]" { None } else { Some(host) }
}

fn is_loopback(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    if host == "localhost" || host.ends_with(".localhost") || host == "[::1]" {
        return true;
    }
    host.parse::<std::net::Ipv4Addr>().is_ok_and(|ip| ip.is_loopback())
}

/// True for the canonical textual form of a UUID (any version).
pub fn is_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// Checks an id before it is placed in a URL path.
pub fn id_segment<'a>(what: &str, id: &'a str) -> Result<&'a str> {
    if is_uuid(id) { Ok(id) } else { Err(Error::usage(format!("invalid {what} id {id:?}: expected a UUID"))) }
}

/// Names of variables: `^[A-Za-z_][A-Za-z0-9_]{0,127}$` (contract).
pub fn is_valid_key(key: &str) -> bool {
    let b = key.as_bytes();
    !b.is_empty()
        && b.len() <= 128
        && !b[0].is_ascii_digit()
        && b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_')
}

/// [`is_valid_key`] in words.
pub const KEY_RULE: &str = "use letters, digits and _, not starting with a digit (max 128)";

/// Checks the name of an app in the catalogue (`^[a-z0-9][a-z0-9-]{1,39}$`) before it is placed in a URL path.
pub fn app_slug(slug: &str) -> Result<&str> {
    let b = slug.as_bytes();
    let fits = (2..=40).contains(&b.len())
        && b[0] != b'-'
        && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-');
    if fits {
        return Ok(slug);
    }
    Err(Error::usage(format!(
        "{slug:?} is not the name of an app: small letters, digits and `-`, as `{} apps` lists them",
        brand::BIN_NAME
    )))
}

/// Builds `?a=b&c=d` from the present parameters (RFC 3986 percent-encoding).
pub fn query_string(params: &[(&str, Option<&str>)]) -> String {
    let mut out = String::new();
    for (name, value) in params {
        if let Some(value) = value {
            out.push(if out.is_empty() { '?' } else { '&' });
            out.push_str(&encode(name));
            out.push('=');
            out.push_str(&encode(value));
        }
    }
    out
}

pub fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_https_and_normalizes() {
        assert_eq!(
            ApiUrl::parse_with("https://api.example.com/", false).map(|u| u.0).ok().as_deref(),
            Some("https://api.example.com")
        );
        assert_eq!(
            ApiUrl::parse_with(" HTTPS://api.example.com:8443/base/ ", false).map(|u| u.0).ok().as_deref(),
            Some("https://api.example.com:8443/base")
        );
        // As the console's page of API tokens shows it.
        for shown in ["https://203.0.113.5/v1", "https://203.0.113.5/v1/"] {
            assert_eq!(ApiUrl::parse_with(shown, false).unwrap().as_str(), "https://203.0.113.5");
        }
        assert_eq!(
            ApiUrl::parse_with("https://a.example.com/v11", false).unwrap().as_str(),
            "https://a.example.com/v11"
        );
    }

    #[test]
    fn http_only_for_loopback() {
        for ok in ["http://127.0.0.1:8482", "http://localhost:8080", "http://[::1]:80", "http://app.localhost"] {
            assert!(ApiUrl::parse_with(ok, false).is_ok(), "{ok}");
        }
        for bad in ["http://api.example.com", "http://10.0.0.1:8080", "http://127.0.0.1.evil.com"] {
            assert!(ApiUrl::parse_with(bad, false).is_err(), "{bad}");
        }
        assert!(ApiUrl::parse_with("http://api.example.com", true).is_ok());
    }

    #[test]
    fn rejects_malformed() {
        for bad in [
            "api.example.com",
            "ftp://x",
            "https://",
            "https://user:pw@api.example.com",
            "https://api.example.com?x=1",
            "https://api.example.com#f",
            "https://api.example.com:port",
            "https://api.example.com:99999",
            "https://api .example.com",
            "https://[::1",
        ] {
            assert!(ApiUrl::parse_with(bad, false).is_err(), "{bad}");
        }
    }

    #[test]
    fn upload_urls() {
        let ok = ApiUrl::parse_upload("https://bucket.r2.example.com/sources/a.tar.zst?X-Amz-Signature=abc").unwrap();
        assert_eq!(ok.host(), "bucket.r2.example.com");
        assert_eq!(ApiUrl::parse_upload("http://127.0.0.1:9490/b/k?sig=1").unwrap().host(), "127.0.0.1:9490");
        for bad in [
            "http://s3.example.com/b/k",
            "ftp://s3.example.com/k",
            "https://user:pw@s3.example.com/k",
            "https:///k",
            "s3.example.com/k",
            "https://s3.example.com/k\r\nx: y",
        ] {
            assert!(ApiUrl::parse_upload(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn uuid_and_key_validation() {
        assert!(is_uuid("0193b5e0-7c1a-7d2e-9f00-0123456789ab"));
        assert!(!is_uuid("0193b5e0-7c1a-7d2e-9f00-0123456789a"));
        assert!(!is_uuid("../../v1/workspaces/0193b5e0-7c1a-7d2e"));
        assert!(id_segment("project", "x/../y").is_err());
        assert!(is_valid_key("DATABASE_URL"));
        assert!(is_valid_key("_X1"));
        assert!(!is_valid_key("1X"));
        assert!(is_valid_key("lower_Case2"), "compose files have such names");
        assert!(!is_valid_key("A-B"));
        assert!(!is_valid_key(""));
        assert!(!is_valid_key(&"A".repeat(129)));
        assert!(is_valid_key(&"A".repeat(128)));
        for ok in ["n8n", "uptime-kuma", &"a".repeat(40)] {
            assert_eq!(app_slug(ok).unwrap(), ok);
        }
        for bad in ["", "a", "-a", "Umami", "a/b", "..", "uptime kuma", &"a".repeat(41)] {
            assert!(app_slug(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn query_encoding() {
        assert_eq!(query_string(&[("a", Some("x y/ü")), ("b", None), ("c", Some("v.1~"))]), "?a=x%20y%2F%C3%BC&c=v.1~");
        assert_eq!(query_string(&[("a", None)]), "");
    }
}
