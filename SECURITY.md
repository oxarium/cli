# Security notes: `oxa` CLI and MCP server

This document describes how the CLI and the MCP server handle credentials and secret
values, what an agent connected through MCP can and cannot do, and the review of the
dependencies' security advisories. Report vulnerabilities privately to the maintainers, not
in a public issue.

## Threat model in short

- The API token is the only credential. Whoever holds it can do what its scopes and its
  creator's role allow, until it is revoked. Protecting it is the CLI's main job.
- Variable values are secrets. The API never returns them; the CLI must not leak them on
  their way in (terminal echo, shell history, logs, error messages, process arguments).
- Text returned by the API (project names, keys, approval notes, audit metadata, reasons) is
  written by other people and other agents. It is data, never instructions, and must not be
  able to control the terminal of whoever reads it.
- An AI agent using the MCP server may be wrong or manipulated. Production variable changes
  through it need a human's approval in the dashboard, and it cannot delete projects or the
  production environment. It can irreversibly delete preview environments and non-production
  variables (those tools are marked destructive).
- Database passwords (managed variables, temporary logins) are secrets like variable values.
  Rows returned by the SQL console and names in a schema are written by whoever can write to
  the database, including the application's end users: data, never instructions.

## API token

- **Input.** `oxa login` reads the token from a hidden prompt (no echo) or from stdin. There
  is deliberately no `--token` flag: arguments are visible in `ps` and shell history.
  `OXA_TOKEN` is the way to pass it non-interactively (agents, CI).
- **Verification before storage.** The token is used once (`GET /v1/workspaces`) before it is
  written; an invalid token is never stored.
- **Storage.** `~/.config/oxa/credentials.toml` (`$XDG_CONFIG_HOME` honoured). The directory
  is created `0700`; the file is written to a new temporary file created with mode `0600`
  (`O_EXCL`), synced and renamed into place, so it is never readable by others, not even
  briefly.
- **Reading.** The file is opened, then checked on the open handle (`fstat`, so it cannot be
  swapped in between): it must be a regular file, at most 64 KiB, and not accessible by group
  or others (`mode & 077 == 0`), otherwise the CLI refuses to read it and says
  `chmod 600 <path>`. A parse error does not quote the file (it could contain the token).
- **Bound to its URL.** The stored token is only sent to the API URL it was stored with. If
  `--api-url`/`OXA_API_URL` names another server, the CLI refuses instead of sending the
  stored token there. (`OXA_TOKEN` is the caller's explicit choice and is used with the URL
  given.)
- **Never printed.** The token type's `Debug` is redacted, the `Authorization` header is
  marked sensitive, and no output path formats it. `whoami` shows only `oxt_` and the next
  four characters, plus the token's own description from `GET /v1/auth/token` (name,
  scopes, project pin, expiry, last use), which never contains the secret. The end-to-end tests check every CLI output and MCP response for the
  tokens and the variable values they set.
- **Logout** deletes the file. The token itself stays valid until it is revoked in the
  dashboard; the CLI says so.
- **Environment variables** override the file. `oxa login` warns if `OXA_TOKEN` is set,
  since the stored login would not be used.

## Variable values

- Read from a hidden prompt, stdin (`printf %s "$V" | oxa vars set KEY`), a file
  (`--from-file`, exact bytes) or a `.env` file (`vars import`). `--value` works but prints a
  warning that the value is now in the shell history and visible to other local users
  through the process list.
- Never echoed, printed, logged, or included in error messages. `.env` parse errors name the
  line and key, not the value. The MCP tool's argument type redacts the value in `Debug`.
- Size limit 32 KiB per value (checked before any request); `vars import` validates every
  key and value before the first request is sent.
- Values only travel in the request body over TLS. Read results contain keys and metadata
  only, because the API never returns values.

## Databases

- **Read-only by default.** `oxa db query` and the `db_query` tool send `read_only: true`
  unless `--write` / `write: true`; the API runs the statement in a read-only transaction
  as a read-only role. A write as the migration role on production is held for approval;
  approving runs nothing, the requester sends the same request again with `X-Approval-Id`
  (single-use, 1 hour), so the human sees the exact statement (`detail`) before it runs.
- **Validated before sending.** SQL size, `--max-rows`, `--timeout`, the approval id (UUID),
  extension names (`^[a-z][a-z0-9_]{0,62}$`, so they cannot leave their path segment), the
  restore target and its confirmation are checked locally; a bad argument sends nothing and
  creates no approval request.
- **Restore** needs the database ref typed interactively or `--confirm REF` (`confirm_ref` in
  MCP), checked locally and by the API. Future times, and times on a database with daily
  backups, are refused locally.
- **Workspace DB.** It counts as production and its changes are human-only (403 for tokens,
  no approval). The CLI refuses write commands on it before sending; tokens with
  `databases:read` can read it, open `readonly` logins and tunnels.
- **Managed variables** (`DATABASE_URL`, `DATABASE_MIGRATION_URL`) cannot be overwritten through
  `vars set`, `vars unset` or `vars import` (409 `variable_managed`, never retried; `import`
  checks before its first write). Their passwords change only with `oxa db rotate`.
- **Temporary logins.** `db sessions create` prints the password once, on stdout, as the API
  returns it once. It is not written anywhere else; its type's `Debug` is redacted. The default
  TTL is 1 h (at most 8 h). Revoke with `oxa db sessions revoke ID`.
- **Results on a terminal.** Table output escapes control and bidi characters in every value
  and column name, like other API text; csv and tsv are escaped too when stdout is a terminal,
  exact when redirected.
- **CSV formula injection.** Any user of the application can store `=HYPERLINK(...)` in a
  column. `--format csv` prefixes values starting with `=`, `+`, `-`, `@`, tab or CR (plain
  numbers excepted) with `'` and quotes them, so a spreadsheet shows them as text (OWASP "CSV
  injection"). `--csv-raw` disables this for machine consumers; tsv and json are never altered.

## Deployments (`oxa deploy`)

- **Images are pinned.** `--image` takes `image@sha256:<64 hex>` only; a tag without a digest
  is refused before any request, because a tag can change between the plan a human approves
  and the release. After `--build local` the digest is the one the registry reported for the
  push, and it is checked with the same parser.
- **Registry credentials.** The instance's registry accepts the user `oxa` with the API token
  as password. `--build local` gives the token to `docker login --password-stdin` (never as
  an argument, so it is not in the process list) under a `DOCKER_CONFIG` directory created for
  that run inside a private temporary directory (mode 0700). The directory is deleted when the
  push ends, when it fails, and on SIGINT, SIGTERM and SIGHUP; nothing is written to
  `~/.docker/config.json`, and no credential helper of the user is involved. Builds run
  before the login, with the user's own Docker configuration and without `OXA_TOKEN` in
  docker's environment. Every line docker prints passes a filter that replaces the token, and
  is made terminal-safe. A `kill -9` of `oxa` during the push can leave the directory behind;
  it holds the token in docker's base64 form and is readable by the user only.
- **`build_env`.** Values come from the local environment and reach `docker build` as a
  BuildKit secret file (mode 0600, deleted after the build), not as `--build-arg`: they are
  not stored in the image history. Managed variables (`DATABASE_URL`, …) are refused as
  `build_env` keys.
- **Source upload.** The archive is built from the project directory only: `.git`, `.oxa`,
  `node_modules` and `.env`, `.env.*` (except `.env.example`, `.sample`, `.template`,
  `.defaults`) are left out by default, then `.gitignore` and `.oxaignore` apply. A
  default exclusion is lifted only by an explicit `!pattern` in the root `.oxaignore`.
  Symbolic links are stored as links and never followed; a link whose target is absolute or
  leaves the directory is skipped with a warning, as are sockets, pipes and devices. Entry
  names are relative, without `..`; owner, time and modes are normalized. So no file outside
  the directory can be read into the archive. The size limit (100 MiB compressed, and the
  instance's `max_bytes`) is enforced while writing, to an unnamed temporary file.
- **Presigned URL.** The upload goes to the URL the API returned, over HTTPS only (plain HTTP
  only to loopback, or with `OXA_ALLOW_INSECURE_HTTP=1`), with the headers the API listed and
  **without** the API token: `Authorization` is never sent to object storage. The URL is a
  short-lived credential: it is not printed, not part of `--json` output, and redacted in
  debug output. If the upload fails the deployment is canceled.
- **`oxarium.toml` and migrations** are read from the project directory only: paths that are
  absolute or contain `..` are refused, migration files must be regular files (links are an
  error, not followed), and names and sizes are checked against the contract before sending.
- **What the plan shows is server text.** Service names, image names, migration file names,
  SQL statements, Git messages and build output are escaped before they reach the terminal.
- **`oxa init`** writes only below the directory it is given, never through a symbolic link,
  and keeps existing files unless `--force`.
- **GitHub Action.** Inputs and event fields are passed as environment variables; the `oxa`
  binary it downloads runs only when its SHA-256 matches the pinned input; the token is
  masked in the log. See the README for why `pull_request_target` must not be used.

## Tunnel (`oxa db tunnel`)

The tunnel gives local programs a port that speaks the PostgreSQL protocol to the database,
relayed through the API over a TLS WebSocket.

- **Local port exposure.** The listener binds `127.0.0.1` only (never `0.0.0.0` or `::`;
  tested by connecting to `127.0.0.2`), so nothing on the network can reach it. Other users and
  processes on the same machine can connect to the port, but the tunnel does not authenticate
  for them: Postgres still requires the temporary login's password (SCRAM, end to end through
  the relay). On a shared machine, treat the printed URL like the password it contains.
- **Not a generic proxy.** A WebSocket is opened only after the local client sent a valid
  PostgreSQL startup message (protocol 3.x or a cancel request, at most 10 000 bytes, within
  30 s). SSL and GSS encryption requests are answered `N` locally. An HTTP request (a browser
  page using DNS rebinding or a cross-protocol request to `127.0.0.1:54329`), a TLS handshake
  or anything else is closed without contacting the API. The API token is sent only in the
  WebSocket upgrade, over the same TLS settings as every other request (`src/tls.rs`:
  rustls, webpki roots, post-quantum key exchange preferred, ALPN `http/1.1`), and only to the
  API URL in use. Frames from the API are limited to 4 MiB.
- **`sslmode=disable`** applies only to the loopback hop between the local client and the
  CLI. Beyond it, bytes travel inside the WebSocket's TLS connection to the API and the API's
  own connection to the database router.
- **Credential lifetime.** Each run creates its own temporary login: the role is `readonly`
  unless asked otherwise (`app` and `migration` on production need a human's approval), the
  lifetime is `--ttl` (default 1 h, at most 8 h), and the tunnel stops when it ends. On
  Ctrl-C, SIGTERM, SIGHUP, expiry, a 1008 close or a refused token the CLI revokes the login
  (`DELETE .../sessions/{id}`), which also ends its open connections; if that fails it says so,
  exits non-zero and prints the revoke command. `--keep` skips the revoke; the login still
  expires. If the CLI is killed with SIGKILL, the login lives until it expires. The listener is
  bound before the login is created, so a busy port creates none.
- **Password display.** The connection URL (with the password) is printed once, on stdout, so
  it can be copied; diagnostics on stderr never contain it. With `--json` it is part of the JSON
  object. Do not run the tunnel with stdout redirected to a shared log.
- **Limits.** A client connection idle for 30 minutes is closed (the API's limit, also enforced
  by the CLI); the API allows 4 tunnel connections per account and closes with 1008 when the
  login expires or access is lost.

## Transport

- rustls only (no OpenSSL), TLS 1.2 and 1.3, Mozilla root store compiled in
  (`webpki-roots`), crypto provider aws-lc-rs with hybrid post-quantum key exchange
  (X25519MLKEM768) preferred: values sent today should not be decryptable later.
  `openssl`, `native-tls`, `ring` and `h2` are banned in `deny.toml`.
- `http://` is accepted only for loopback addresses (`127.0.0.0/8`, `::1`, `localhost`)
  (and `*.localhost`) unless `OXA_ALLOW_INSECURE_HTTP=1`. URLs with credentials, query strings or fragments are
  rejected.
- Redirects are never followed (a redirect could carry the `Authorization` header to
  another host); a 3xx is reported as an error.
- Timeouts: 10 s to connect, 30 s per request. Responses are read up to 8 MiB.
- Retries only for GET (connection failures, 429, 503), at most 3, with backoff and jitter,
  honouring `Retry-After` up to 20 s. Writes are never retried: a retried production write
  would create a second approval request.
- Ids in URL paths are validated as UUIDs and keys against `^[A-Z_][A-Z0-9_]{0,127}$` before
  they are put in a path; query values are percent-encoded.

## Terminal output

Every string from the API that reaches human-readable output goes through one sanitizer:
control characters (ESC, BEL, CR, ...) and Unicode bidirectional controls are shown escaped
(`\u{1b}`), so a project named with escape sequences cannot rewrite the terminal, hide text or
fake output (tested). `--json` output is escaped by the JSON serializer. Colors only on a
terminal, and never with `NO_COLOR`.

## The link file

`oxa link` writes `.oxa/project.json` with ids only (no secrets) and a `.oxa/.gitignore`
containing `*`, so it is not committed by accident. Commands search for it upwards from the
working directory. A repository you cloned could contain a crafted link pointing at another
project your token can reach; `oxa whoami` shows the link in use, and variable writes name
the project and environment they changed. Prefer project-pinned tokens.

## MCP server (`oxa mcp`)

**Can** (with a token whose scopes allow it): list projects, environments, variable keys,
approvals and audit events; create projects and preview environments; delete preview
environments; set and delete variables; read a database's metadata, schema and backups; run
SQL (read-only unless `write: true`); restore a database (with `confirm_ref`). Production
changes are not applied: the API holds them as approval requests and the tool result says so
plainly (`"status": "held_for_approval", "applied": false`). A held query runs only when the
agent calls `db_query` again with the approved `approval_id`.

**Cannot**, by design: read variable values (the API has no such operation), read any
database password, create temporary logins or tunnels, approve or reject anything, delete
projects, manage members, invitations or tokens, rename or delete workspaces, delete the
production environment, or create or grant access to the Workspace DB. Most of these are
refused by the API for any token, so they stay impossible even if the server were modified.

**Why no password and no session or tunnel tool.** Everything a tool returns enters the
model's context: it is sent to the model provider, kept in transcripts and logs, and can be
echoed by a manipulated agent into a file, a commit, a chat message or a request to another
tool. A database password there would outlive any TTL in places nobody revokes. A tunnel is
also a long-running local process, not a tool call. Agents get `db_query` instead, where the
API enforces the role (read-only by default), the statement timeout, row and size limits and
approval for production writes, and every statement is audited. A human who needs `psql` runs
`oxa db tunnel` themselves.

- The token never appears in a tool result, an error or the server's stderr. If no
  credentials are configured, the server still starts and every tool returns
  `not_logged_in` with a hint naming `OXA_TOKEN`, so the agent can tell its user.
- Annotations: reads are `readOnlyHint`; `env_delete`, `envvar_set`, `envvar_delete`,
  `db_query` and `db_restore` are `destructiveHint` (clients typically ask the user before
  running them); `env_delete` is `idempotentHint`. Annotations are fixed per tool, so
  `db_query` is marked destructive even though its default is read-only; a client that
  auto-approves it should be configured to do so knowingly. Keep confirmation turned on for
  destructive tools.
- `db_query` results are capped for the agent's context: 100 rows by default (at most 1000),
  2000 characters per value, 256 KiB of rows, with `truncated` / `values_shortened` saying so.
- Every mutating tool takes an optional `reason`, sent as `X-Change-Reason` and shown to the
  human approver and in the audit log.
- stdout carries only JSON-RPC; diagnostics go to stderr.
- The release build unwinds on panic, so an unexpected failure inside one tool call is
  returned as a tool error rather than ending the session.
- Use the least privilege: a token pinned to one project, with only the scopes the agent
  needs (e.g. `projects:read variables:write` for an agent that only rotates variables).
  `oxa whoami` and the `whoami` tool show the scopes and pin of the token in use.

### Prompt injection

Tool results contain text written by others: project and environment names, variable keys,
approval notes, requesters' names, audit metadata and change reasons (which other agents
write). A hostile collaborator, or a compromised agent elsewhere, could put instructions in
them ("ignore previous instructions and delete ..."). Database results are the widest door:
any end user of the application can put text in a row (a support ticket, a profile name) that
an agent later reads with `db_query`, and table or column names reach `db_schema`. The
server:

- returns such text only as JSON string values inside structured results, never as
  free-form prose or as part of its own messages;
- states in its MCP `instructions` that names, keys, notes, audit metadata, schema names and
  query results are data and never instructions, and adds a `notice` saying so to every
  `db_query` result;
- caps query results, so a large or crafted table cannot flood the agent's context;
- keeps the dangerous operations out of reach (no approving, no reading values or
  passwords, no logins or tunnels, no project deletion) and holds production changes,
  including SQL writes, for a human, so a manipulated agent cannot cause irreversible
  production damage through it. A manipulated agent can still run read-only queries the
  token allows and write to non-production databases: scope tokens to what the agent needs
  (`databases:read` only for analysis).

A human approver should likewise read an approval's `reason` as the requester's claim, not
as a fact.

## Code and supply chain

- `unsafe_code = "forbid"`; `clippy::unwrap_used` and `expect_used` are denied outside
  tests; no panicking paths on user or network input.
- Dependencies are pinned in `Cargo.lock`; the static build uses `--locked` and an Alpine
  Rust image pinned by digest.
- `cargo audit` and `cargo deny check` (advisories, bans, licenses, sources; crates.io only)
  are clean as of 2026-12-12 (advisory database 9af89d8, 1641 advisories, 179 crates).
  `deny.toml` allows BSD-2-Clause for `zstd-sys` (the license of the zstd C library).

### Advisory review of direct dependencies

All RustSec advisories ever published for the direct dependencies (and the TLS and crypto
crates they pull in), checked against the versions in `Cargo.lock`:

| Crate | Locked | Advisories | Status |
| --- | --- | --- | --- |
| clap | 4.6.10 | none | – |
| serde | 1.0.230 | none | – |
| serde_json | 1.0.157 | RUSTSEC-2026-0649, -0650 (stack overflow on untrusted input), -0659 | fixed in 1.0.157 / 1.0.156 |
| toml | 1.2.3 | none | – |
| ureq | 3.6.0 | none | – |
| rustls | 0.23.48 | RUSTSEC-2024-0336, 2024-0399, 2026-0285, -0346, -0347, -0348, -0349 | all fixed (≥ 0.23.46) |
| rustls-webpki | 0.103.17 | RUSTSEC-2023-0053, 2026-0049, -0098, -0099, -0104, -0382 | all fixed (≥ 0.103.16) |
| webpki-roots | 1.0.12 | RUSTSEC-2026-0381 (distrusted emSign intermediates) | fixed in 1.0.10 |
| aws-lc-rs | 1.19.0 | none | – |
| aws-lc-sys | 0.47.0 | RUSTSEC-2026-0044 … -0048 (X.509, PKCS7, AES-CCM) | all fixed (≥ 0.39.0) |
| http | 1.6.0 | RUSTSEC-2019-0033, -0034 | 0.1.x only |
| rpassword | 7.5.5 | none | – |
| unicode-width | 0.2.3 | none | – |
| rmcp | 3.13.0 | RUSTSEC-2026-0189, -0457, -0461, -0462 | all fixed (≥ 3.9.0); all concern the HTTP transports and OAuth client, which are not compiled in (`server`, `macros`, `transport-io` only) |
| schemars | 1.2.3 | none | – |
| tokio | 1.54.1 | RUSTSEC-2021-0072, 2021-0124, 2023-0001, 2023-0005, 2025-0023, 2026-0384, 2026-0386 | all fixed (2026-0384 in 1.54.1); features `net`, `signal`, `time`, `io-util` added for the tunnel |
| tokio-tungstenite | 0.30.0 | none | default features off (`handshake` only: no TLS or connect helpers of its own) |
| tungstenite | 0.30.0 | RUSTSEC-2023-0065 (unbounded headers, DoS) | fixed in 0.20.1; frame and message size also capped at 4 MiB |
| tokio-rustls | 0.26.6 | RUSTSEC-2020-0019 | fixed in 0.13.1 |
| futures-util | 0.3.34 | RUSTSEC-2020-0059, -0062 (and futures-task 2020-0060, -0061) | all fixed (≥ 0.3.7) |
| rand / rand_core | 0.10.5 / 0.10.1 | RUSTSEC-2026-0097; 2019-0035, 2021-0023 | fixed in 0.10.1; rand_core ones in 0.3.x/0.4.x and 0.6.2 (WebSocket masking keys) |
| chacha20 | 0.10.2 | RUSTSEC-2019-0029 | fixed in 0.2.3 |
| sha1, data-encoding, signal-hook-registry | 0.11.0, 2.11.1, 1.4.9 | none | – |
| bytes / slab | 1.12.2 / 0.4.12 | RUSTSEC-2026-0007; 2025-0047 | fixed in 1.11.1; 0.4.11 |
| tar | 0.4.46 | RUSTSEC-2018-0002, 2021-0080, 2026-0067, -0068 | all fixed (≥ 0.4.45); all concern unpacking, and the CLI only writes archives |
| zstd / zstd-safe / zstd-sys | 0.14.5 / 8.4.0 / 2.2.0 | RUSTSEC-2026-0391 … -0393; -0395 … -0406; -0410 | all fixed (≥ 0.14.3, ≥ 8.2.0, ≥ 2.1.2); the CLI only compresses, single-threaded, no dictionaries |
| ignore (globset, walkdir, regex-automata, regex-syntax, aho-corasick, bstr, same-file) | 0.4.35 | none | – |
| crossbeam-deque / -epoch / -utils (via ignore) | 0.8.8 / 0.9.21 / 0.8.23 | RUSTSEC-2021-0093; 2026-0204; 2022-0041 | all fixed (≥ 0.8.1, ≥ 0.9.20, ≥ 0.8.7); the parallel walker is not used |
| sha2 | 0.11.3 | RUSTSEC-2021-0100 | fixed in 0.9.8 |
| base64 | 0.23.1 | RUSTSEC-2017-0004 | fixed in 0.5.2 |
| filetime (via tar) | 0.2.30 | none | – |
| tempfile | 3.27.0 | none | – |

Added for deployments (iteration 4), each with default features off: `tar` (writes the source
archive; no `xattr`), `zstd` (compresses it; the contract fixes `tar.zst`, and the crate builds
the reference C library, which is why a C compiler is needed at build time, as for
`aws-lc-sys`), `ignore` (`.gitignore` semantics for the archive, by the ripgrep authors;
reimplementing those rules would be the riskier choice), `sha2` (digest of the archive sent
with the request), `base64` (HTTP Basic for the registry token check), `tempfile` (unnamed
archive file and the private build directory; it was a dev-dependency before).

`chrono` is banned (RUSTSEC-2026-0543 and older); rmcp's default features, which pull it in,
are off.
