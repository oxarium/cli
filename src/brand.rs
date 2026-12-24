//! Product naming in one place: renaming means changing these constants, the
//! `[[bin]] name` in `Cargo.toml`, and the docs.

/// Product name.
pub const PRODUCT_NAME: &str = "Oxarium";

/// Name of the MCP server (server info and the config entry key).
pub const MCP_SERVER_NAME: &str = "oxarium";

/// Binary name, used in help text, hints, the MCP server name and the user agent.
pub const BIN_NAME: &str = "oxa";

/// Prefix of every environment variable the CLI reads (`OXA_TOKEN`, `OXA_API_URL`, ...).
pub const ENV_PREFIX: &str = "OXA_";

/// Directory under `$XDG_CONFIG_HOME` (or `~/.config`) that holds the credentials file.
pub const CONFIG_DIR: &str = "oxa";

/// Directory created by `link` in the working directory.
pub const LINK_DIR: &str = ".oxa";

/// Prefix of API tokens issued by the control plane.
pub const TOKEN_PREFIX: &str = "oxt_";

/// User name of the registry's token service; the password is the API token.
pub const REGISTRY_USER: &str = "oxa";
/// The repository's deploy configuration file.
pub const CONFIG_FILE: &str = "oxarium.toml";
/// Ignore file applied to source uploads, next to `.gitignore`.
pub const IGNORE_FILE: &str = ".oxaignore";

/// API base URL used when none is configured. There is no hosted instance yet.
pub const DEFAULT_API_URL: Option<&str> = None;

/// Name of an environment variable, e.g. `env_var("TOKEN")` is `OXA_TOKEN`.
pub fn env_var(name: &str) -> String {
    format!("{ENV_PREFIX}{name}")
}

/// Value of an environment variable; unset and empty are treated the same.
pub fn env_value(name: &str) -> Option<String> {
    std::env::var(env_var(name)).ok().filter(|v| !v.trim().is_empty())
}

/// This build's version: a release has its tag's (`0.1.0-rc.1`, set by the release workflow), any other
/// build the package's.
pub const VERSION: &str = match option_env!("OXA_RELEASE_VERSION") {
    Some(tag) => tag,
    None => env!("CARGO_PKG_VERSION"),
};

/// `User-Agent` header: `oxa-cli/<version>`.
pub fn user_agent() -> String {
    format!("{BIN_NAME}-cli/{VERSION}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_derive_from_constants() {
        assert_eq!(env_var("TOKEN"), "OXA_TOKEN");
        assert_eq!(user_agent(), format!("oxa-cli/{VERSION}"));
    }
}
