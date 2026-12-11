//! Where the API URL and token come from.
//!
//! Order: `--api-url` flag, then `PAAS_API_URL`, then the credentials file.
//! Token: `PAAS_TOKEN`, then the credentials file. A token read from the
//! credentials file is only ever sent to the API URL it was stored with, so an
//! environment variable or flag set by someone else (a project's `.envrc`, for
//! example) cannot redirect the stored token to another host.

pub mod credentials;
pub mod link;

use std::path::PathBuf;

use crate::api::url::ApiUrl;
use crate::api::{Client, Secret};
use crate::brand;
use crate::error::{ClientCode, Error, Result};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TokenSource {
    Env,
    File(PathBuf),
}

impl std::fmt::Display for TokenSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Env => f.write_str(&brand::env_var("TOKEN")),
            Self::File(path) => write!(f, "{}", path.display()),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Settings {
    pub api_url: ApiUrl,
    pub token: Secret,
    pub token_source: TokenSource,
}

impl Settings {
    pub fn client(&self) -> Result<Client> {
        Client::new(self.api_url.clone(), self.token.clone())
    }
}

/// Resolves settings from the flag, the environment and the credentials file.
pub fn resolve(api_url_flag: Option<&str>) -> Result<Settings> {
    let sources = Sources {
        flag_url: api_url_flag.map(str::to_owned),
        env_url: brand::env_value("API_URL"),
        env_token: brand::env_value("TOKEN"),
    };
    sources.resolve(|| {
        let path = credentials::default_path()?;
        Ok(credentials::load(&path)?.map(|creds| (creds, path)))
    })
}

struct Sources {
    flag_url: Option<String>,
    env_url: Option<String>,
    env_token: Option<String>,
}

type Stored = Option<(credentials::Credentials, PathBuf)>;

impl Sources {
    fn resolve(self, load_file: impl FnOnce() -> Result<Stored>) -> Result<Settings> {
        let explicit_url = self.flag_url.or(self.env_url);
        // The file is not read at all when the environment provides everything.
        let stored = if self.env_token.is_some() && explicit_url.is_some() { None } else { load_file()? };

        if let Some(token) = self.env_token {
            let url = explicit_url
                .or_else(|| stored.map(|(c, _)| c.api_url))
                .or_else(|| brand::DEFAULT_API_URL.map(str::to_owned))
                .ok_or_else(|| {
                    Error::config(format!("no API URL: pass --api-url or set {}", brand::env_var("API_URL")))
                })?;
            return Ok(Settings {
                api_url: ApiUrl::parse(&url)?,
                token: Secret::new(token),
                token_source: TokenSource::Env,
            });
        }

        let Some((creds, path)) = stored else {
            return Err(Error::client(ClientCode::NotLoggedIn, "not logged in: no API token configured"));
        };
        let stored_url = ApiUrl::parse(&creds.api_url)?;
        if let Some(url) = explicit_url {
            let requested = ApiUrl::parse(&url)?;
            if requested != stored_url {
                return Err(Error::config(format!(
                    "the stored token belongs to {stored_url}, not {requested}; run `{} login --api-url {requested}` \
                     or set {}",
                    brand::BIN_NAME,
                    brand::env_var("TOKEN")
                )));
            }
        }
        Ok(Settings { api_url: stored_url, token: Secret::new(creds.token), token_source: TokenSource::File(path) })
    }
}

#[cfg(test)]
mod tests {
    use super::credentials::Credentials;
    use super::*;

    const STORED: &str = "https://api.example.com";

    fn stored() -> Result<Stored> {
        Ok(Some((Credentials { api_url: STORED.into(), token: "plt_file".into() }, PathBuf::from("/c.toml"))))
    }

    fn sources(flag: Option<&str>, env_url: Option<&str>, env_token: Option<&str>) -> Sources {
        Sources {
            flag_url: flag.map(str::to_owned),
            env_url: env_url.map(str::to_owned),
            env_token: env_token.map(str::to_owned),
        }
    }

    #[test]
    fn env_overrides_and_skips_file() {
        let s = sources(None, Some("https://other.example.com"), Some("plt_env"))
            .resolve(|| panic!("file must not be read"))
            .unwrap();
        assert_eq!(s.api_url.as_str(), "https://other.example.com");
        assert_eq!(s.token.expose(), "plt_env");
        assert_eq!(s.token_source, TokenSource::Env);
    }

    #[test]
    fn flag_beats_env_url() {
        let s = sources(Some("https://flag.example.com"), Some("https://env.example.com"), Some("plt_env"))
            .resolve(|| panic!("file must not be read"))
            .unwrap();
        assert_eq!(s.api_url.as_str(), "https://flag.example.com");
    }

    #[test]
    fn env_token_with_stored_url() {
        let s = sources(None, None, Some("plt_env")).resolve(stored).unwrap();
        assert_eq!((s.api_url.as_str(), s.token.expose()), (STORED, "plt_env"));
    }

    #[test]
    fn stored_credentials() {
        let s = sources(None, None, None).resolve(stored).unwrap();
        assert_eq!((s.api_url.as_str(), s.token.expose()), (STORED, "plt_file"));
        assert_eq!(s.token_source, TokenSource::File(PathBuf::from("/c.toml")));
        // The same URL spelled differently is fine.
        assert!(sources(Some("https://api.example.com/"), None, None).resolve(stored).is_ok());
    }

    #[test]
    fn stored_token_is_not_sent_elsewhere() {
        for (flag, env) in [(Some("https://evil.example.com"), None), (None, Some("https://evil.example.com"))] {
            let err = sources(flag, env, None).resolve(stored).unwrap_err();
            assert_eq!(err.code(), "config_error");
            assert!(!err.to_string().contains("plt_file"));
        }
    }

    #[test]
    fn nothing_configured() {
        let err = sources(None, None, None).resolve(|| Ok(None)).unwrap_err();
        assert_eq!(err.code(), "not_logged_in");
        assert_eq!(err.exit(), crate::error::Exit::Auth);
        let err = sources(None, None, Some("plt_env")).resolve(|| Ok(None)).unwrap_err();
        assert_eq!(err.code(), "config_error");
    }

    #[test]
    fn insecure_file_is_an_error_when_needed() {
        let err = sources(None, None, None).resolve(|| Err(Error::config("insecure"))).unwrap_err();
        assert_eq!(err.code(), "config_error");
    }
}
