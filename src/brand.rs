//! Product naming in one place. The product name is not final: renaming means
//! changing these constants, the `[[bin]] name` in `Cargo.toml`, and the docs.

/// Binary name, used in help text, hints, the MCP server name and the user agent.
pub const BIN_NAME: &str = "paas";

/// Prefix of every environment variable the CLI reads (`PAAS_TOKEN`, `PAAS_API_URL`, ...).
pub const ENV_PREFIX: &str = "PAAS_";

/// Directory under `$XDG_CONFIG_HOME` (or `~/.config`) that holds the credentials file.
pub const CONFIG_DIR: &str = "paas";

/// Directory created by `link` in the working directory.
pub const LINK_DIR: &str = ".paas";

/// Prefix of API tokens issued by the control plane.
pub const TOKEN_PREFIX: &str = "plt_";

/// API base URL used when none is configured. There is no hosted instance yet.
pub const DEFAULT_API_URL: Option<&str> = None;

/// Name of an environment variable, e.g. `env_var("TOKEN")` is `PAAS_TOKEN`.
pub fn env_var(name: &str) -> String {
    format!("{ENV_PREFIX}{name}")
}

/// Value of an environment variable; unset and empty are treated the same.
pub fn env_value(name: &str) -> Option<String> {
    std::env::var(env_var(name)).ok().filter(|v| !v.trim().is_empty())
}

/// `User-Agent` header: `paas-cli/<version>`.
pub fn user_agent() -> String {
    format!("{BIN_NAME}-cli/{}", env!("CARGO_PKG_VERSION"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_derive_from_constants() {
        assert_eq!(env_var("TOKEN"), "PAAS_TOKEN");
        assert_eq!(user_agent(), format!("paas-cli/{}", env!("CARGO_PKG_VERSION")));
    }
}
