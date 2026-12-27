//! The CLI's error type, its problem+json form and its exit code.
//!
//! API errors keep the server's RFC 9457 object verbatim (`--json` prints it on
//! stderr). Errors raised by the CLI itself use the same shape without `status`
//! and with a client code (`usage`, `not_logged_in`, `network_error`, ...).

use std::fmt;

use serde::Deserialize;
use serde_json::{Value, json};

/// Process exit codes. Stable: agents and scripts depend on them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exit {
    Ok,
    Error,
    Usage,
    Auth,
    NotFound,
    Invalid,
    RateLimited,
    HeldForApproval,
    /// `approvals wait`: a human rejected the request.
    Rejected,
    /// `approvals wait`: the request expired undecided.
    Expired,
    /// `exec`: the one of the command.
    Process(u8),
}

impl Exit {
    pub fn code(self) -> u8 {
        match self {
            Self::Ok => 0,
            Self::Error => 1,
            Self::Usage => 2,
            Self::Auth => 3,
            Self::NotFound => 4,
            Self::Invalid => 5,
            Self::RateLimited => 6,
            Self::HeldForApproval => 10,
            Self::Rejected => 11,
            Self::Expired => 12,
            Self::Process(code) => code,
        }
    }
}

impl From<Exit> for std::process::ExitCode {
    fn from(exit: Exit) -> Self {
        std::process::ExitCode::from(exit.code())
    }
}

/// Errors detected by the CLI before or instead of an API response.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientCode {
    /// Bad arguments or missing context (exit 2).
    Usage,
    /// No token configured (exit 3).
    NotLoggedIn,
    /// A name did not match any resource (exit 4).
    NotFound,
    /// Rejected locally before sending, e.g. an invalid variable key (exit 5).
    Invalid,
    /// Connection, DNS or TLS failure (exit 1).
    Network,
    /// The request timed out (exit 1).
    Timeout,
    /// Unreadable or insecure configuration (exit 1).
    Config,
    /// Local file or terminal I/O failed (exit 1).
    Io,
    /// The server answered with something that is not the contract (exit 1).
    InvalidResponse,
}

impl ClientCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Usage => "usage",
            Self::NotLoggedIn => "not_logged_in",
            Self::NotFound => "not_found",
            Self::Invalid => "validation_failed",
            Self::Network => "network_error",
            Self::Timeout => "timeout",
            Self::Config => "config_error",
            Self::Io => "io_error",
            Self::InvalidResponse => "invalid_response",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Usage => "Usage error",
            Self::NotLoggedIn => "Not logged in",
            Self::NotFound => "Not found",
            Self::Invalid => "Invalid input",
            Self::Network => "Network error",
            Self::Timeout => "Request timed out",
            Self::Config => "Configuration error",
            Self::Io => "I/O error",
            Self::InvalidResponse => "Invalid response from the API",
        }
    }

    fn exit(self) -> Exit {
        match self {
            Self::Usage => Exit::Usage,
            Self::NotLoggedIn => Exit::Auth,
            Self::NotFound => Exit::NotFound,
            Self::Invalid => Exit::Invalid,
            Self::Network | Self::Timeout | Self::Config | Self::Io | Self::InvalidResponse => Exit::Error,
        }
    }
}

/// The fields of an API problem the CLI reads (the raw object is kept as well).
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Problem {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub errors: Vec<FieldError>,
    #[serde(default)]
    pub request_id: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct FieldError {
    #[serde(default)]
    pub field: String,
    #[serde(default)]
    pub code: String,
    /// `tier_limit`: the most the tier allows. `Some(None)`: the tier does not
    /// allow such a value at all; `None`: the field is absent.
    #[serde(default, deserialize_with = "present")]
    pub limit: Option<Option<i64>>,
}

/// Keeps `null` apart from an absent field.
fn present<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<Option<i64>>, D::Error> {
    Option::<i64>::deserialize(deserializer).map(Some)
}

impl fmt::Display for FieldError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.field, self.code)?;
        match self.limit {
            Some(Some(limit)) => write!(f, " (limit {limit})"),
            Some(None) => f.write_str(" (not available on this tier)"),
            None => Ok(()),
        }
    }
}

/// A non-2xx answer from the API.
#[derive(Clone, Debug)]
pub struct ApiError {
    pub status: u16,
    pub problem: Problem,
    /// The response body as received (or a synthesized problem if it was not JSON).
    pub raw: Value,
    pub retry_after: Option<u64>,
    /// Extra lines for human output only (e.g. the statement with a caret);
    /// already terminal-safe. Never part of the problem object.
    pub context: Option<String>,
    /// Replaces the generic hint for this code.
    pub hint: Option<String>,
}

impl ApiError {
    /// `query_failed`: the Postgres SQLSTATE.
    pub fn sqlstate(&self) -> Option<&str> {
        self.raw.get("sqlstate").and_then(Value::as_str)
    }

    /// `query_failed`: 1-based character position in the statement.
    pub fn position(&self) -> Option<usize> {
        self.raw.get("position").and_then(Value::as_u64).and_then(|p| usize::try_from(p).ok())
    }
}

#[derive(Clone, Debug)]
pub enum Error {
    Api(Box<ApiError>),
    /// An error detected by the CLI.
    Client {
        code: ClientCode,
        message: String,
    },
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl Error {
    pub fn client(code: ClientCode, message: impl Into<String>) -> Self {
        Self::Client { code, message: message.into() }
    }

    pub fn usage(message: impl Into<String>) -> Self {
        Self::client(ClientCode::Usage, message)
    }

    pub fn config(message: impl Into<String>) -> Self {
        Self::client(ClientCode::Config, message)
    }

    pub fn io(context: &str, err: &std::io::Error) -> Self {
        Self::client(ClientCode::Io, format!("{context}: {err}"))
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::client(ClientCode::NotFound, message)
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::client(ClientCode::Invalid, message)
    }

    pub fn invalid_response(message: impl Into<String>) -> Self {
        Self::client(ClientCode::InvalidResponse, message)
    }

    /// Builds an API error from a status and a (possibly non-problem) body.
    pub fn from_response(status: u16, body: Option<Value>, retry_after: Option<u64>) -> Self {
        let raw = match body {
            Some(value @ Value::Object(_)) => value,
            _ => json!({
                "type": "about:blank",
                "title": canonical_reason(status),
                "status": status,
                "code": code_for_status(status),
            }),
        };
        let mut problem: Problem = serde_json::from_value(raw.clone()).unwrap_or_default();
        if problem.code.is_empty() {
            problem.code = code_for_status(status).to_owned();
        }
        if problem.title.is_empty() {
            problem.title = canonical_reason(status).to_owned();
        }
        Self::Api(Box::new(ApiError { status, problem, raw, retry_after, context: None, hint: None }))
    }

    /// Adds lines shown under the error in human output.
    #[must_use]
    pub fn with_context(mut self, context: Option<String>) -> Self {
        if let (Self::Api(api), Some(context)) = (&mut self, context) {
            api.context = Some(context);
        }
        self
    }

    /// Replaces the hint of an API error when `code` matches.
    #[must_use]
    pub fn with_hint_for(mut self, code: &str, hint: impl Into<String>) -> Self {
        if let Self::Api(api) = &mut self
            && api.problem.code == code
        {
            api.hint = Some(hint.into());
        }
        self
    }

    pub fn context(&self) -> Option<&str> {
        match self {
            Self::Api(api) => api.context.as_deref(),
            Self::Client { .. } => None,
        }
    }

    pub fn exit(&self) -> Exit {
        match self {
            Self::Api(api) => exit_for_status(api.status),
            Self::Client { code, .. } => code.exit(),
        }
    }

    /// Stable machine code (`not_found`, `forbidden`, `usage`, ...).
    pub fn code(&self) -> &str {
        match self {
            Self::Api(api) => &api.problem.code,
            Self::Client { code, .. } => code.as_str(),
        }
    }

    /// The problem+json object: the server's own for API errors.
    pub fn to_problem_json(&self) -> Value {
        match self {
            Self::Api(api) => api.raw.clone(),
            Self::Client { code, message } => json!({
                "type": "about:blank",
                "title": code.title(),
                "detail": message,
                "code": code.as_str(),
            }),
        }
    }

    /// A short hint about what to do next, for humans and agents.
    pub fn hint(&self) -> Option<String> {
        let bin = crate::brand::BIN_NAME;
        if let Self::Api(api) = self
            && let Some(hint) = &api.hint
        {
            return Some(hint.clone());
        }
        let hint = match self.code() {
            "unauthenticated" | "session_expired" => {
                format!(
                    "The token is invalid, expired or revoked. Create a new one in the dashboard, then run `{bin} login`."
                )
            }
            "not_logged_in" => format!(
                "Run `{bin} login`, or set {} (and {}).",
                crate::brand::env_var("TOKEN"),
                crate::brand::env_var("API_URL")
            ),
            "forbidden" => format!(
                "The token lacks the required scope (`{bin} whoami` lists its scopes), or the action is reserved for \
                 humans in the dashboard."
            ),
            "production_protected" => "The production environment cannot be deleted.".to_owned(),
            "mfa_setup_required" => {
                "Two-step verification must be turned on for the account first (dashboard, account security)."
                    .to_owned()
            }
            "rate_limited" => "Too many requests; wait and retry.".to_owned(),
            "variable_managed" => format!(
                "This variable is written by the platform (the environment's database, or an add-on) and cannot be \
                 set or deleted. To change the database's password in it, run `{bin} db rotate --role app` (or \
                 migration); `{bin} addons rename` gives what an add-on writes another name."
            ),
            "database_exists" => format!("The environment already has a database: `{bin} db info`."),
            "database_busy" => {
                format!("A restore or move is in progress; wait until `{bin} db info` shows the status ready.")
            }
            "database_not_ready" => {
                format!("The database is not ready (provisioning, sleeping, restoring or failed): `{bin} db info`.")
            }
            "extension_not_allowed" => format!("`{bin} db extensions` lists the extensions that can be installed."),
            "extension_in_use" => format!(
                "Objects depend on this extension (columns, indexes, functions). Drop or change them first, e.g. \
                 with `{bin} db query --write`, then remove the extension; `{bin} db schema` lists the tables."
            ),
            "restore_target_out_of_range" => format!(
                "Pick a time inside the restore window, or a backup name, shown by `{bin} db backups`. A database \
                 with daily backups restores only to a backup (--backup), not to a time."
            ),
            "approval_invalid" => format!(
                "The approval id does not match this exact request, was used already, was not approved, or is \
                 older than 1 hour. Check it with `{bin} approvals get <id>`, or run the command without \
                 --approval to request a new approval."
            ),
            "builds_unavailable" => format!(
                "This instance does not build from source. Build here and deploy the images: `{bin} deploy --build \
                 local` (needs Docker), or `{bin} deploy --image service=image@sha256:…`."
            ),
            "repository_not_linked" => {
                "An admin links a Git repository in the dashboard, in the project's settings.".to_owned()
            }
            "compute_not_ready" => {
                "The instance cannot run apps yet (no node, registry or router ready); ask its operator.".to_owned()
            }
            "source_too_large" => format!(
                "The source archive is larger than the instance accepts. Exclude files with {} or .gitignore, or \
                 use `{bin} deploy --build local`.",
                crate::brand::IGNORE_FILE
            ),
            "no_rollback_target" => format!(
                "There is no earlier ready deployment whose images are still kept: `{bin} deployments list --status \
                 ready`."
            ),
            "deployment_in_progress" => {
                format!(
                    "The deployment is past the point where it can be canceled, or already finished: `{bin} deployments show <id>`."
                )
            }
            "deployment_not_promotable" => {
                "Only a ready deployment whose images are still kept can be promoted.".to_owned()
            }
            "domain_taken" => "The hostname is already used by another service or project.".to_owned(),
            "preview_limit" => format!(
                "The project has as many preview environments as the instance allows; delete one with `{bin} envs \
                 delete <name>`."
            ),
            "migration_changed" => {
                "A migration that is already applied was edited. Restore it and put the change in a new file."
                    .to_owned()
            }
            "tier_limit_exceeded" => {
                "The service's tier does not allow this value; the limit is shown per field above.".to_owned()
            }
            _ => return None,
        };
        Some(hint)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Api(api) => {
                let ApiError { status, problem, retry_after, .. } = api.as_ref();
                let detail = problem.detail.as_deref().filter(|d| !d.is_empty()).unwrap_or(&problem.title);
                write!(f, "{detail} ({status} {}", problem.code)?;
                if let Some(sqlstate) = api.sqlstate() {
                    write!(f, ", SQLSTATE {sqlstate}")?;
                }
                f.write_str(")")?;
                if !problem.errors.is_empty() {
                    let fields: Vec<String> = problem.errors.iter().map(ToString::to_string).collect();
                    write!(f, " [{}]", fields.join(", "))?;
                }
                if let Some(secs) = retry_after {
                    write!(f, "; retry after {secs}s")?;
                }
                if let Some(id) = &problem.request_id {
                    write!(f, " request_id={id}")?;
                }
                Ok(())
            }
            Self::Client { message, .. } => f.write_str(message),
        }
    }
}

pub fn exit_for_status(status: u16) -> Exit {
    match status {
        401 | 403 => Exit::Auth,
        404 => Exit::NotFound,
        400 | 409 | 413 | 415 | 422 => Exit::Invalid,
        429 => Exit::RateLimited,
        _ => Exit::Error,
    }
}

fn code_for_status(status: u16) -> &'static str {
    match status {
        401 => "unauthenticated",
        403 => "forbidden",
        404 => "not_found",
        409 => "conflict",
        413 => "payload_too_large",
        422 => "validation_failed",
        429 => "rate_limited",
        400..=499 => "bad_request",
        _ => "internal",
    }
}

fn canonical_reason(status: u16) -> &'static str {
    match status {
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        413 => "Payload Too Large",
        415 => "Unsupported Media Type",
        422 => "Unprocessable Entity",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "Error",
    }
}

/// Adds `hint` to a problem object (MCP results and `--json` stderr stay machine-readable).
pub fn with_hint(mut problem: Value, hint: Option<String>) -> Value {
    if let (Value::Object(map), Some(hint)) = (&mut problem, hint) {
        map.insert("hint".to_owned(), Value::String(hint));
    }
    problem
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_codes_are_stable() {
        assert_eq!(Exit::Ok.code(), 0);
        assert_eq!(Exit::Error.code(), 1);
        assert_eq!(Exit::Usage.code(), 2);
        assert_eq!(Exit::Auth.code(), 3);
        assert_eq!(Exit::NotFound.code(), 4);
        assert_eq!(Exit::Invalid.code(), 5);
        assert_eq!(Exit::RateLimited.code(), 6);
        assert_eq!(Exit::HeldForApproval.code(), 10);
        assert_eq!(Exit::Rejected.code(), 11);
        assert_eq!(Exit::Expired.code(), 12);
    }

    #[test]
    fn query_failed_keeps_sqlstate_and_position() {
        let body = json!({"type": "about:blank", "title": "Unprocessable Entity", "status": 422,
            "code": "query_failed", "detail": "column \"nme\" does not exist", "sqlstate": "42703", "position": 8});
        let err = Error::from_response(422, Some(body.clone()), None).with_context(Some("LINE 1: ...".into()));
        assert_eq!(err.to_string(), "column \"nme\" does not exist (422 query_failed, SQLSTATE 42703)");
        assert_eq!(err.to_problem_json(), body, "context never leaks into the problem object");
        assert_eq!(err.context(), Some("LINE 1: ..."));
        match &err {
            Error::Api(api) => assert_eq!(api.position(), Some(8)),
            Error::Client { .. } => panic!(),
        }
        assert_eq!(err.exit(), Exit::Invalid);
    }

    #[test]
    fn hints_for_database_codes() {
        let managed = Error::from_response(409, Some(json!({"code": "variable_managed"})), None);
        assert!(managed.hint().is_some_and(|h| h.contains("db rotate")));
        let in_use = Error::from_response(409, Some(json!({"code": "extension_in_use"})), None);
        assert!(in_use.hint().is_some_and(|h| h.contains("depend")));
        assert_eq!(in_use.exit(), Exit::Invalid);
        let replaced = Error::from_response(403, Some(json!({"code": "forbidden"})), None)
            .with_hint_for("forbidden", "dashboard only")
            .with_hint_for("not_found", "ignored");
        assert_eq!(replaced.hint().as_deref(), Some("dashboard only"));
        let untouched =
            Error::from_response(404, Some(json!({"code": "not_found"})), None).with_hint_for("forbidden", "x");
        assert!(untouched.hint().is_none());
    }

    #[test]
    fn status_mapping() {
        for (status, exit) in [
            (400, Exit::Invalid),
            (401, Exit::Auth),
            (403, Exit::Auth),
            (404, Exit::NotFound),
            (409, Exit::Invalid),
            (422, Exit::Invalid),
            (429, Exit::RateLimited),
            (500, Exit::Error),
            (503, Exit::Error),
        ] {
            assert_eq!(Error::from_response(status, None, None).exit(), exit, "{status}");
        }
    }

    #[test]
    fn api_problem_is_kept_verbatim() {
        let body = json!({
            "type": "about:blank", "title": "Conflict", "status": 409,
            "detail": "Name taken.", "code": "name_taken", "request_id": "r1", "extra": 1
        });
        let err = Error::from_response(409, Some(body.clone()), None);
        assert_eq!(err.to_problem_json(), body);
        assert_eq!(err.code(), "name_taken");
        assert_eq!(err.exit(), Exit::Invalid);
        assert_eq!(err.to_string(), "Name taken. (409 name_taken) request_id=r1");
    }

    #[test]
    fn non_json_error_body_gets_a_problem() {
        let err = Error::from_response(502, None, None);
        assert_eq!(err.code(), "internal");
        assert_eq!(err.to_problem_json()["status"], 502);
        let limited = Error::from_response(429, Some(Value::String("x".into())), Some(7));
        assert_eq!(limited.code(), "rate_limited");
        assert!(limited.to_string().contains("retry after 7s"));
    }

    #[test]
    fn field_errors_are_listed() {
        let body = json!({"title": "Unprocessable Entity", "status": 422, "code": "validation_failed",
            "errors": [{"field": "name", "code": "too_long"}]});
        assert!(Error::from_response(422, Some(body), None).to_string().contains("[name: too_long]"));
    }

    #[test]
    fn tier_limits_show_the_field_and_the_limit() {
        let body = json!({"title": "Tier limit", "status": 422, "code": "tier_limit_exceeded", "errors": [
            {"field": "replicas", "code": "tier_limit", "limit": 1},
            {"field": "sleep_after_s", "code": "tier_limit", "limit": null},
            {"field": "name", "code": "too_long"}]});
        let err = Error::from_response(422, Some(body), None);
        assert_eq!(
            err.to_string(),
            "Tier limit (422 tier_limit_exceeded) [replicas: tier_limit (limit 1), sleep_after_s: tier_limit (not \
             available on this tier), name: too_long]"
        );
        assert_eq!(err.exit(), Exit::Invalid);
        assert!(err.hint().is_some());
        for code in [
            "builds_unavailable",
            "compute_not_ready",
            "no_rollback_target",
            "deployment_in_progress",
            "deployment_not_promotable",
            "domain_taken",
            "preview_limit",
            "migration_changed",
            "source_too_large",
        ] {
            let err = Error::from_response(409, Some(json!({"code": code})), None);
            assert!(err.hint().is_some(), "{code}");
        }
        assert!(
            Error::from_response(409, Some(json!({"code": "builds_unavailable"})), None)
                .hint()
                .unwrap()
                .contains("--build local")
        );
    }

    #[test]
    fn client_errors_have_codes_and_exit() {
        let err = Error::usage("missing --env");
        assert_eq!(err.exit(), Exit::Usage);
        assert_eq!(err.to_problem_json()["code"], "usage");
        assert!(err.to_problem_json().get("status").is_none());
        assert_eq!(Error::client(ClientCode::NotLoggedIn, "x").exit(), Exit::Auth);
        assert_eq!(Error::not_found("x").exit(), Exit::NotFound);
        assert_eq!(Error::client(ClientCode::Network, "x").exit(), Exit::Error);
        assert!(Error::client(ClientCode::NotLoggedIn, "x").hint().is_some_and(|h| h.contains("OXA_TOKEN")));
    }
}
