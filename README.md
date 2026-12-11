# paas CLI and MCP server

`paas` operates the platform from a terminal, a script or an AI agent. It talks to the same
public API as the dashboard (see `../contract/openapi.yaml`) with an API token, and
`paas mcp` exposes the same operations to Claude Code, Cursor and other MCP clients.

The product name is not final: the binary name, environment variable prefix and config
directory are defined once in `src/brand.rs` (and the `[[bin]]` name in `Cargo.toml`).

## Install

Requires Rust 1.94 or newer.

```sh
cargo build --release            # target/release/paas
scripts/build-static.sh          # static Linux binary (musl) in Docker: target/static/paas
install -m 0755 target/release/paas ~/.local/bin/paas
```

The binary has no runtime dependencies (TLS is rustls with the Mozilla root set built in).

## Sign in

Create an API token in the dashboard (Workspace → API tokens), then:

```sh
paas login --api-url https://paas.example.com   # prompts for the token without echo
printf '%s\n' "$TOKEN" | paas login --api-url https://paas.example.com   # or from stdin
paas whoami                                      # token name, scopes, project pin, expiry, last use, workspace
paas logout                                      # deletes the local copy; revoke it in the dashboard
```

The token is checked against the API before it is saved to
`~/.config/paas/credentials.toml` (`$XDG_CONFIG_HOME` is honoured), mode `0600`. The CLI
refuses to read that file if group or others can read it. The token is never printed; `whoami`
shows only its first characters.

Agents and CI should use environment variables instead of the file:

| Variable | Meaning |
| --- | --- |
| `PAAS_TOKEN` | API token; overrides the stored login |
| `PAAS_API_URL` | API base URL, e.g. `https://paas.example.com` |
| `NO_COLOR` | Disable colors (colors are only used on a terminal anyway) |
| `PAAS_ALLOW_INSECURE_HTTP=1` | Allow `http://` to a non-loopback host (never do this in production) |

A stored token is only ever sent to the API URL it was stored for.

## Link a directory

```sh
paas link shop                 # writes .paas/project.json (workspace and project ids)
paas link shop --env production
paas unlink
```

Commands run in that directory or below use the linked project (and environment, if set).
`--workspace`, `--project` and `--env` override it for one command. `.paas/` contains a
`.gitignore` so the link is not committed by accident; it holds ids only, no secrets.

## Commands

```sh
paas workspaces list | get [WORKSPACE]
paas projects list [--limit N | --all] [--cursor C]
paas projects create NAME
paas projects get [PROJECT]
paas projects rename NEW_NAME [--project P]
paas projects delete [PROJECT] [--confirm NAME]       # asks for the name; human-only in the API
paas envs list
paas envs create NAME                                  # preview environment
paas envs delete NAME [--yes]
paas vars list --env NAME                              # keys only; values are write-only
paas vars set KEY --env NAME                           # value from hidden prompt or stdin
paas vars set KEY --env NAME --from-file secret.pem    # exact file contents
paas vars set KEY --env NAME --value V                 # works, but lands in shell history (warns)
paas vars import .env --env NAME                       # "-" reads stdin
paas vars unset KEY --env NAME [--yes]
paas approvals list [--status pending|approved|rejected|expired] | get ID
paas audit list [--action PREFIX] [--actor-type account|token|system] [--project P] [--limit N | --all]
paas members list                                      # tokens need the members:read scope
```

Values are never echoed, logged or printed; `vars set` reads stdin with one trailing newline
removed, so `printf '%s' "$VALUE" | paas vars set KEY` and `echo "$VALUE" | ...` both work.

Global options: `--json`, `--reason TEXT`, `--workspace`, `--project`, `--env`, `--api-url`.

Some actions are reserved for humans in the dashboard and answer `403` (exit 3) to any token:
deleting projects, approving or rejecting changes, managing members, invitations and tokens.

### whoami

`paas whoami` describes the token in use from `GET /v1/auth/token`: name, scopes, the project
it is pinned to (if any), expiry and last use, and its workspace and role. `--json` prints an
object with `api_url`, `token_source` (`env` or `credentials_file`), `token_prefix`, `token`
(the API's `ApiToken` object, never the secret), `workspace` (the API's `Workspace`) and `link`
(the link file in use, or `null`). Against an API that predates the endpoint (404), `token` is
`null` and the workspace comes from `GET /v1/workspaces`. The MCP `whoami` tool returns the
same object.

### Change reason

`--reason "rotate leaked key"` is sent as `X-Change-Reason` on mutating requests. The API
stores it in the audit log (`metadata.reason`) and on approvals. Agents should always pass one.

### Production changes wait for approval

Changing a variable in a **production** environment with an API token does not apply it: the
API holds it as an approval request, which a workspace owner or admin approves or rejects in
the dashboard. The CLI then prints `waiting for approval` with the approval id and exits with
code **10**. Approving is deliberately not possible from the CLI or the MCP server.

```console
$ paas vars set DATABASE_URL --env production --reason "move to new cluster" < url.txt
held set DATABASE_URL in shop/production is waiting for approval
approval id  0193b5e0-7c1a-7d2e-9f00-00000000000d
expires      2026-12-18 09:00:00
Nothing was changed yet. A workspace owner or admin must approve it in the dashboard.
$ echo $?
10
```

Times are shown in UTC as returned by the API.

### Output

Human-readable tables by default. With `--json`, stdout is exactly the API's JSON (lists
fetched with `--all` are merged into one `{"data": [...], "next_cursor": null}`) and errors are
`application/problem+json` objects on stderr (with a `hint` field when the CLI has one). No
colors or spinners when stdout is not a terminal. Names and other text from the API are
escaped in human output so terminal control sequences cannot be injected.

Lists return one page (up to 100 items) by default; `--limit N` and `--all` follow the cursor,
`--cursor` continues a previous page.

### Exit codes

| Code | Meaning |
| --- | --- |
| 0 | Success |
| 1 | Other error (network, server error, invalid response, config) |
| 2 | Usage error (bad arguments, missing confirmation, nothing selected) |
| 3 | Not logged in, unauthenticated or forbidden (401/403) |
| 4 | Not found (404) |
| 5 | Conflict or validation failed (400/409/413/415/422) |
| 6 | Rate limited (429, after retries) |
| 10 | Held for approval (202): the change is not applied yet |

### Network behaviour

HTTPS with rustls (TLS 1.2/1.3, hybrid post-quantum key exchange preferred). Plain `http://`
only for loopback addresses. Timeouts: 10 s connect, 30 s per request. Redirects are never
followed. Only GET requests are retried (up to 3 times, exponential backoff with jitter) on
connection failures, 429 and 503, honouring `Retry-After` up to 20 s. Writes are never retried
(a retried production write would create a second approval) until the API supports
`Idempotency-Key`.
`User-Agent: paas-cli/<version>`.

## MCP server

`paas mcp` runs an MCP server on stdio. It uses the same token as the CLI (`PAAS_TOKEN` /
`PAAS_API_URL`, or the stored login) and the link of its working directory.

`paas mcp --print-config [--client claude-code|cursor]` prints a ready-to-paste configuration
with the absolute path of the binary. It contains environment variable *names*, never a token.

### Claude Code

```sh
claude mcp add --scope user paas -- paas mcp
```

or add to `.mcp.json` in the project:

```json
{
  "mcpServers": {
    "paas": {
      "type": "stdio",
      "command": "/usr/local/bin/paas",
      "args": ["mcp"],
      "env": { "PAAS_API_URL": "${PAAS_API_URL:-}", "PAAS_TOKEN": "${PAAS_TOKEN:-}" }
    }
  }
}
```

### Cursor

`.cursor/mcp.json` (project) or `~/.cursor/mcp.json` (global):

```json
{
  "mcpServers": {
    "paas": {
      "command": "/usr/local/bin/paas",
      "args": ["mcp"],
      "env": { "PAAS_API_URL": "${env:PAAS_API_URL}", "PAAS_TOKEN": "${env:PAAS_TOKEN}" }
    }
  }
}
```

Empty variables fall back to `paas login`'s stored credentials.

### Tools

| Tool | Does | Hints |
| --- | --- | --- |
| `whoami` | The token (name, scopes, project pin, expiry), its workspace and role, the link; same document as `paas whoami --json` | read-only |
| `project_list` | Projects of the workspace (paged) | read-only |
| `project_create` | Create a project | write |
| `env_list` | Environments of a project with variable counts | read-only |
| `env_create_preview` | Create a preview environment | write |
| `env_delete` | Delete a preview environment and its variables | destructive, idempotent |
| `envvar_list` | Variable keys of an environment (no values) | read-only |
| `envvar_set` | Create or replace a variable | destructive |
| `envvar_delete` | Delete a variable | destructive |
| `approvals_list` | Approval requests | read-only |
| `audit_list` | Audit events (filters: action prefix, actor type, project) | read-only |

Every mutating tool takes an optional `reason`. `project` and `environment` accept an id,
slug or name and default to the link. Results are structured JSON; errors come back as tool
results with `isError: true` and an `{"error": {...problem...}}` object. A production change
returns `{"status": "held_for_approval", "applied": false, "approval_id": ..., "message": ...}`
so the agent can tell its user what to approve. Variable values and the token are never part
of any result.

## Development

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test                        # unit tests and offline integration tests (mock HTTP server)
scripts/e2e.sh                    # end-to-end against a real backend (Docker, see below)
cargo audit && cargo deny check
```

`scripts/e2e.sh` builds the backend image from `../backend` and starts it with Postgres as the
compose project `paas-cli-test` (`tests/stack/compose.yaml`) on `127.0.0.1:8482` (API) and
`127.0.0.1:5482` (Postgres) with fresh random secrets, runs `tests/e2e.rs` (first-run setup,
a cookie session for the human side, API tokens for the CLI and MCP server, approvals), and
removes the stack afterwards (`KEEP_STACK=1` keeps it; `NO_BUILD=1` reuses the last
`paas-backend:cli-test` image, e.g. while `../backend` is mid-change).

Layout: `src/api/` (HTTP client, models, endpoints), `src/config/` (credentials and link
files), `src/context.rs` (resolving workspace/project/environment selectors),
`src/commands/` (one module per command group), `src/output.rs` (tables, JSON, errors),
`src/mcp/` (MCP server; reuses the API client and resolver).

See [SECURITY.md](SECURITY.md) for token handling, file permissions, the MCP server's
capabilities and the dependency advisory review.
