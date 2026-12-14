# Oxarium CLI and MCP server

`oxa` operates Oxarium from a terminal, a script or an AI agent. It talks to the same
public API as the dashboard (see `../contract/openapi.yaml`) with an API token, and
`oxa mcp` exposes the same operations to Claude Code, Cursor and other MCP clients.
Managed Postgres databases (`oxa db`, iteration 3) follow `../contract/database.md`.
Deployments, services, logs, domains and migrations (iteration 4) follow `../contract/compute.md`.

The binary name, environment variable prefix and config
directory are defined once in `src/brand.rs` (and the `[[bin]]` name in `Cargo.toml`).

## Install

Requires Rust 1.94 or newer.

```sh
cargo build --release            # target/release/oxa
scripts/build-static.sh          # static Linux binary (musl) in Docker: target/static/oxa
install -m 0755 target/release/oxa ~/.local/bin/oxa
```

The binary has no runtime dependencies (TLS is rustls with the Mozilla root set built in).

## Sign in

Create an API token in the dashboard (Workspace → API tokens), then:

```sh
oxa login --api-url https://oxarium.example.com   # prompts for the token without echo
printf '%s\n' "$TOKEN" | oxa login --api-url https://oxarium.example.com   # or from stdin
oxa whoami                                      # token name, scopes, project pin, expiry, last use, workspace
oxa logout                                      # deletes the local copy; revoke it in the dashboard
```

The token is checked against the API before it is saved to
`~/.config/oxa/credentials.toml` (`$XDG_CONFIG_HOME` is honoured), mode `0600`. The CLI
refuses to read that file if group or others can read it. The token is never printed; `whoami`
shows only its first characters.

Agents and CI should use environment variables instead of the file:

| Variable | Meaning |
| --- | --- |
| `OXA_TOKEN` | API token; overrides the stored login |
| `OXA_API_URL` | API base URL, e.g. `https://oxarium.example.com` |
| `NO_COLOR` | Disable colors (colors are only used on a terminal anyway) |
| `OXA_ALLOW_INSECURE_HTTP=1` | Allow `http://` to a non-loopback host (never do this in production) |
| `OXA_AGENT_NAME` | Sent as `X-Agent-Name` on writes (audit `metadata.agent`); `oxa mcp` uses the MCP client's name when unset |
| `OXA_AGENT_PROMPT` | The instruction that triggered the change, sent as `X-Agent-Prompt` on writes (audit `metadata.prompt`); never secrets |

A stored token is only ever sent to the API URL it was stored for.

## Link a directory

```sh
oxa link shop                 # writes .oxa/project.json (workspace and project ids)
oxa link shop --env production
oxa unlink
```

Commands run in that directory or below use the linked project (and environment, if set).
`--workspace`, `--project` and `--env` override it for one command. `.oxa/` contains a
`.gitignore` so the link is not committed by accident; it holds ids only, no secrets.

## Commands

```sh
oxa workspaces list | get [WORKSPACE]
oxa projects list [--limit N | --all] [--cursor C]
oxa projects create NAME
oxa projects get [PROJECT]
oxa projects rename NEW_NAME [--project P]
oxa projects delete [PROJECT] [--confirm NAME]       # asks for the name; human-only in the API
oxa envs list
oxa envs create NAME                                  # preview environment
oxa envs delete NAME [--yes]                          # or --branch BRANCH: that branch's preview
oxa vars list --env NAME                              # keys only; values are write-only
oxa vars set KEY --env NAME                           # value from hidden prompt or stdin
oxa vars set KEY --env NAME --from-file secret.pem    # exact file contents
oxa vars set KEY --env NAME --value V                 # works, but lands in shell history (warns)
oxa vars import .env --env NAME                       # "-" reads stdin
oxa vars unset KEY --env NAME [--yes]
oxa approvals list [--status pending|approved|rejected|expired] | get ID
oxa approvals wait ID [--timeout 10m] [--interval 3s]   # exit 0 approved, 11 rejected, 12 expired
oxa audit list [--action PREFIX] [--actor-type account|token|system] [--project P] [--limit N | --all]
oxa members list                                      # tokens need the members:read scope
oxa users list [--workspace-wide] [--search S] [--status active|banned] [--attribute NAME --value V] [--limit N | --all]
oxa users show USER                                   # USER: id or email
oxa users ban USER --reason R | unban USER            # a token's request waits for approval (exit 10)
oxa users sign-out USER | export USER [--out FILE]
oxa users delete USER [--yes]                         # erases the person; human-only in the API
oxa users set USER name=value... [--project-scope]    # JSON when it parses, else text; `name=` clears
oxa attributes list [--workspace-wide]
oxa attributes define NAME --type T [--workspace-wide] [--writable-by backend|user] [--in-session] [--default JSON] [--rules JSON]
oxa attributes update NAME [--writable-by W] [--in-session | --not-in-session] [--default JSON] [--rules JSON]
oxa attributes delete NAME [--workspace-wide] [--yes]
oxa auth show | enable | disable                      # workspace sign-in (and the project's, when selected)
oxa auth configure [--signup open|invite-only] [--enable-method M] [--disable-method M] [--google-client-id ID]
                   [--google-client-secret] [--sender-from F --smtp-host H --smtp-port P] [--smtp-password]
                   # secrets from OXA_GOOGLE_CLIENT_SECRET / OXA_SMTP_PASSWORD, a hidden prompt or stdin
oxa auth project [--disable-method M] [--enable-method M] [--app-name N] [--accent #rrggbb]
                 [--add-redirect-uri URI] [--remove-redirect-uri URI]
oxa auth rotate-key --env NAME [--yes]                # prints the new secret key once
oxa ledger list | balance USER [--ledger NAME] | balances LEDGER
oxa ledger adjust LEDGER USER --credit N|--debit N --reason R [--reference REF] [--key KEY]
                                                      # without --key a retry sends the same Idempotency-Key
oxa billing connections [--workspace-wide]
oxa billing connect PROVIDER test|live [--methods qris,card] [--workspace-wide]   # credentials from OXA_<PROVIDER>_<FIELD>
oxa billing products list | create KEY --kind K --name N [...] | update KEY [...] [--archive]
oxa billing payments [--status S] [--search TEXT] [--user USER] | redeliver PAYMENT [--all]
oxa analytics [--range 24h|7d|30d|90d] [--workspace-wide]
oxa db ...                                            # managed Postgres, see "Databases" below
oxa deploy | deployments | promote | rollback | services | cron | logs | domains | migrations | init
                                                      # see "Deploy" below
oxa import supabase | biome | vercel | status | cutover | cancel   # see "Imports" below
```

Values are never echoed, logged or printed; `vars set` reads stdin with one trailing newline
removed, so `printf '%s' "$VALUE" | oxa vars set KEY` and `echo "$VALUE" | ...` both work.

Global options: `--json`, `--reason TEXT`, `--workspace`, `--project`, `--env`, `--api-url`.

Some actions are reserved for humans in the dashboard and answer `403` (exit 3) to any token:
deleting projects, approving or rejecting changes, managing members, invitations and tokens.

### whoami

`oxa whoami` describes the token in use from `GET /v1/auth/token`: name, scopes, the project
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
$ oxa vars set DATABASE_URL --env production --reason "move to new cluster" < url.txt
held set DATABASE_URL in shop/production is waiting for approval
approval id  0193b5e0-7c1a-7d2e-9f00-00000000000d
expires      2026-12-18 09:00:00
Nothing was changed yet. A workspace owner or admin must approve it in the dashboard.
$ echo $?
10
```

Times are shown in UTC as returned by the API.

`oxa approvals wait ID` polls the request until someone decides and exits **0** (approved),
**11** (rejected) or **12** (expired); still pending after `--timeout` (default 10 minutes) it
exits **10**. With `--json` it prints the final approval. Network errors while polling are
retried; API errors end the wait. In a script:

```sh
id=$(oxa --json db query "$SQL" --write --env production | jq -r .id)   # exit 10: held
oxa approvals wait "$id" && oxa db query "$SQL" --write --env production --approval "$id"
```

A few database requests do not run on approval but must be sent again: a production query with
`--write` and a temporary login (`db sessions create`, `db tunnel`) for the `app` or
`migration` role. The approval exists so that a human sees the statement or role first; the
result (rows, a password) is meant for the requester. After approval, run the same command with
`--approval ID` within 1 hour; the id is sent as `X-Approval-Id` and can be used once. Every
other held change (variables, `db create`, `restore`, `rotate`, `backup`, extensions) is applied
by the approval itself.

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
| 10 | Held for approval (202): the change is not applied yet; `approvals wait`: still pending |
| 11 | `approvals wait`: rejected |
| 12 | `approvals wait`: expired without a decision |

### Network behaviour

HTTPS with rustls (TLS 1.2/1.3, hybrid post-quantum key exchange preferred). Plain `http://`
only for loopback addresses. Timeouts: 10 s connect, 30 s per request. Redirects are never
followed. Only GET requests are retried (up to 3 times, exponential backoff with jitter) on
connection failures, 429 and 503, honouring `Retry-After` up to 20 s. Writes are never retried
(a retried production write would create a second approval) until the API supports
`Idempotency-Key`.
`User-Agent: oxa-cli/<version>`. `db query` waits for the statement timeout plus 25 s instead of
30 s. `db tunnel` opens WebSockets with the same TLS settings (and ALPN `http/1.1`).

## Databases

Every environment can have one managed Postgres database (`../contract/database.md`).
`oxa db` acts on the database of the selected environment (`--env` or the link), or on the
workspace's shared Workspace DB with `--workspace-db`.

```sh
oxa db list                                  # the project's databases: ref, status, size of quota, connections
oxa db info --env production                 # status, size, connections, host, users, variables, backup window
oxa db create --env preview-1                # writes DATABASE_URL and DATABASE_MIGRATION_URL into the environment
oxa db backups | backup                      # list backups and the restore window; take one now
oxa db restore --time 10m | --time 2026-12-11T09:00:00Z | --backup NAME [--confirm REF]
oxa db rotate --role app|migration [--yes]   # new password; the managed variable is updated
oxa db extensions [list | add NAME | remove NAME]   # vector, pg_stat_statements, pgcrypto, citext, pg_trgm
oxa db schema [TABLE | SCHEMA.TABLE]         # tables, or the columns of one table
oxa db query "SQL" | --file q.sql | < q.sql  [--write] [--max-rows N] [--timeout 30s] [--format F]
oxa db sessions [list | create --role R --ttl 2h | revoke ID]
oxa db tunnel [--role readonly|app|migration] [--port 54329] [--ttl 1h] [--keep]
oxa db workspace info                        # the Workspace DB and each project's grants (read-only)
```

`restore` replaces the whole database; it asks you to type the database ref (`k3x9p2m7q4r8tz`),
or takes `--confirm REF` without a terminal. A relative time means "that long ago"; future times
are refused before anything is sent. A database with `daily` backups restores only to a backup
(`--backup`); asking for a time is refused with its restore window and latest backups, and a time
outside a `pitr` window (`422 restore_target_out_of_range`) prints the window too.
`extensions remove` fails with `409 extension_in_use` while columns or indexes depend on the
extension (not retried). `rotate` asks for confirmation (`--yes` without a terminal).
On production every change made with a token is held for approval (exit 10).

### Managed variables

`DATABASE_URL` (role `app`) and `DATABASE_MIGRATION_URL` (role `migration`) are written by the
platform. `oxa vars list` marks them `database` in the `managed` column; `vars set` and
`vars unset` on them fail with `409 variable_managed` (exit 5, not retried) and point to
`oxa db rotate`. `vars import` refuses a file containing a managed key before it sends anything.

### SQL console

`oxa db query` runs one statement, **read-only by default** (a read-only transaction).
`--write` runs it as the migration role; on production that waits for approval (see above).
Limits: `--max-rows` 1-5000 (API default 500), `--timeout` 100ms-60s (default 10s), 102 400
characters of SQL, 4 MiB of results (`truncated` and a warning beyond).

| `--format` | Output |
| --- | --- |
| `table` | Default on a terminal. Aligned; control and bidi characters escaped; `NULL` marked; long values shortened to 80 columns |
| `tsv` | Default when stdout is not a terminal. Header row, tab-separated, PostgreSQL text escapes (`\t`, `\n`, `\\`), NULL is `\N` |
| `csv` | RFC 4180 with a header row, like `psql --csv`: NULL is an empty field, an empty string is `""`. Values starting with `=`, `+`, `-`, `@`, tab or CR (except plain numbers) get a leading `'` so spreadsheets do not run them as formulas; `--csv-raw` turns that off |
| `json` | The API's response byte for byte (`--json` implies it) |

csv and tsv are exact when redirected; on a terminal, control characters are escaped there too.
The row count, command tag and duration go to stderr. An SQL error shows SQLSTATE and, like
psql, the line with a caret:

```console
$ oxa db query "select nme from users"
error: column "nme" does not exist (422 query_failed, SQLSTATE 42703)
LINE 1: select nme from users
               ^
```

### Tunnel: psql and GUI tools

`oxa db tunnel` gives local tools a port that reaches the database through the API (WebSocket
over TLS; the database is never exposed directly):

```console
$ oxa db tunnel --env production
postgres://s_7hq2m4xk.k3x9p2m7q4r8tz:...@127.0.0.1:54329/main?sslmode=disable
Tunnel to k3x9p2m7q4r8tz (shop/production) as readonly, through https://oxarium.example.com. The login expires in 1h ...
```

- It creates a temporary login (`readonly` by default; `app` and `migration` on production need
  approval and `--approval ID`), listens on **127.0.0.1 only**, and prints the connection URL
  once on stdout (`--json`: an object with host, port, user and password). `--port 0` picks a
  free port.
- The tunnel runs in the foreground: start it in one terminal and connect from another with
  `psql 'postgres://...'` (quote the URL).
- GUI tools (DBeaver, TablePlus, pgAdmin, DataGrip): host `127.0.0.1`, port `54329`, database
  `main`, the user and password from the URL, **SSL off** (`sslmode=disable`; the local hop is
  loopback and the tunnel itself is TLS).
- Each client connection opens its own WebSocket (`oxarium-tunnel.v1`); the API allows 4 per
  account. A connection idle for 30 minutes is closed (`--idle-timeout`). If the database is
  restoring or starting (close code 1013) or the upstream fails (1011), that connection closes
  and the tunnel keeps listening.
- Ctrl-C (or SIGTERM/SIGHUP) stops it and **revokes the login** (exit 0); `--keep` leaves the
  login until it expires. When the login expires (`--ttl`, 1m-8h) or the API ends the tunnel by
  policy (1008), it stops with exit 3; a refused token (401/403) also exits 3.
- Not supported in relay mode (`../contract/database.md`): `LISTEN`/`NOTIFY`, session advisory
  locks, prepared statements that outlive a transaction.

### Workspace DB

`oxa db workspace info` shows the shared Workspace DB and which tables each project may read or
write. It counts as production and every change to it is human-only (dashboard; tokens get
`403` and no approval is created). With a token, `--workspace-db` reads it like an
environment's database: `info`, `schema`, `backups`, `extensions`, read-only `query`,
`sessions` with the `readonly` role and `tunnel`. Write commands with `--workspace-db` are
refused before anything is sent. (`--workspace` keeps its meaning, the workspace selector, so
`oxa db --workspace acme --workspace-db tunnel` opens a tunnel to acme's Workspace DB.)

## Imports

`oxa import` moves a Supabase project (database, auth users) and a Vercel project (variables,
domains, settings) into a **new preview environment** of the selected project
(`../contract/migration.md`). Production, its domains and the Workspace DB's users change only at
the cutover, which the API always holds for a workspace owner's or admin's approval.

```sh
oxa import supabase [--ca-file supabase-ca.crt] [--vercel PROJECT [--vercel-team ID]]
oxa import vercel PROJECT [--team ID] [--supabase] [--ca-file F]
oxa import biome --app PREFIX [--ledger saldo] [--vercel PROJECT]   # OXA_BIOME_DATABASE_URL
    [--request-cutover]                # agent mode: ask for the cutover when the verification passes
    [--wait | --no-wait] [--timeout 30m] [--interval 3s]
oxa import status [ID] [--wait]        # default: the project's newest import
oxa import cutover [ID]                # always held for approval (exit 10)
oxa import cancel [ID] [--yes]         # the preview environment stays
```

- **Secrets are never arguments.** The connection string comes from `OXA_SUPABASE_DATABASE_URL`,
  a hidden prompt, or stdin; the Vercel token from `OXA_VERCEL_TOKEN`, a hidden prompt, or stdin
  (only one of them can be piped). Both are checked locally first (errors never repeat them),
  sent once in the request body and never printed. One project has one open import at a time,
  so import Supabase and Vercel together with `--vercel` or `--supabase`.
- On a terminal (or with `--wait`) the CLI follows the import until it is `ready`, waits for
  approval, or ends, then prints the report: tables and rows, statements that failed, extensions
  (installed / not allowed), RLS policies that were **not** carried over, users (importable,
  skipped, unsupported hashes and providers), each Vercel variable's and domain's status, the
  `web` service, the verification checks and the cutover steps. `--json` prints the API's
  `Import`. Exit **0** ready or completed, **10** waiting for the cutover approval, **1** failed,
  canceled, expired, or still running after `--timeout`.
- `cutover` answers the approval to wait for (exit **10**) and says what to do next: a human
  approves it in the dashboard, then the cutover runs as a job (`oxa approvals wait ID`,
  `oxa import status ID --wait`). A cutover that fails returns the import to `ready` with the
  error shown; asking again continues where it stopped.

## Deploy

Every service of a deployment is an image pinned by digest. `oxa deploy` creates the deployment
and, on a terminal or with `--wait`, follows it until it is ready, failed or held.

```sh
oxa init [--template nextjs|vite-hono] [DIR] [--force]   # starter files; calls no API
oxa deploy --image web=registry/repo@sha256:…            # images built elsewhere (CI); repeat per service
oxa deploy --build local [--registry HOST] [--platform linux/amd64]   # docker build + push here
oxa deploy                                               # upload the source; the instance builds it
oxa deploy --preview BRANCH                              # the branch's preview environment
oxa deployments list [--status S] | show N | cancel N | wait N | logs N
oxa rollback [--to N]                                    # the previous ready deployment; one command
oxa promote N [--to ENV]                                 # the same images in another environment
oxa services list [--definitions] | show NAME | restart [NAME...]
oxa services scale NAME [--replicas N] [--cpu 500m] [--memory 512Mi] [--sleep-after 5m|never] [--public BOOL]
oxa services create NAME --kind web|api|worker|cron | update NAME | remove NAME | delete NAME
oxa cron runs NAME | run NAME
oxa logs [--service S] [--deployment N] [--stream stderr] [--since 10m] [--grep TEXT] [-n 200] [--follow]
oxa --json logs ...                                      # one object per line: at, stream, level, message, fields
oxa agents-md [--file AGENTS.md] [--stdout]              # the project's agent guide, between the marker lines
oxa domains list | add HOST --service S [--redirect-to HOST] | show HOST | verify HOST | remove HOST
oxa migrations plan | apply [--dir PATH] [--yes] | list
```

- **Images.** A tag without a digest is refused before anything is sent: a tag can move
  between the plan a human approves and the release. `--build local` runs `docker build`,
  logs in to the instance's registry with a throw-away `DOCKER_CONFIG` (the token goes to
  `docker login` on stdin and is redacted from docker's output), pushes and deploys the digest
  the registry reports. It is the default path for a small server: an instance without
  builders answers plain `oxa deploy` with a pointer to `--build local` and `--image`.
- **Source upload.** `.gitignore` and `.oxaignore` are applied; the archive goes straight to
  object storage. The presigned URL is never printed, and the API token is not sent to it.
- **`oxarium.toml` and migrations.** With images, the file and the `.sql` files of
  `[database] migrations` travel in the request, because the instance never sees the repository.
- **Approval.** A token deploying to production gets its deployment built and planned, then
  held: `oxa deploy` prints the plan (images, pending migrations, destructive statements
  marked) and the approval id, and exits **10**. Nothing is released; it goes on by itself once
  a human approves. `deployments wait N` follows it (exit 0 ready, 11 rejected, 12 expired).
  `services scale`, `services remove`, `cron run` and `migrations apply` on production are held
  the same way (exit 10). `rollback` never needs approval and never undoes a migration.
- **Human-only.** Adding or removing a production domain and deleting a service definition
  answer `403` to a token.
- `init` writes only inside the directory it is given: existing files are kept unless
  `--force`, and it never writes through a symbolic link.

### Templates

`templates/` holds two starters; `oxa init --template NAME [DIR]` writes one (they are compiled
into the binary, and a test keeps that copy identical to the directory).

| Template | Services | Runtime image |
| --- | --- | --- |
| `nextjs` | `web` (Next.js 16, standalone output), health at `/api/health` | Alpine + the `node` binary only |
| `vite-hono` | `web` (Vite build served by BusyBox `httpd`, health at `/healthz`) and `api` (Hono on Node, health at `/healthz`) | BusyBox; Alpine + `node` |

Each service has an `oxarium.toml` entry and a multi-stage `Dockerfile` that builds with plain
`docker build`: base images pinned by digest, `npm ci` from the committed lockfile, exact
dependency versions, a non-root user, a read-only application directory, and the server
listening on `$PORT`. The same Dockerfiles are the builder templates `--build local` uses for a
service that has none of its own (`nextjs`, `vite`, `node` with npm; other builders need a
Dockerfile). `build_env` variables are read from the local environment and reach the build as
a BuildKit secret (`oxarium_build_env`), never as build arguments, so they stay out of the
image history.

Measured on the development host (4 shared CPUs, `docker build --no-cache`, 2026-12-12):
`nextjs` 80 s, 247 MB as docker reports it (about 173 MB unpacked, of which `node` is 126 MB);
`vite-hono/web` 24 s, 2.5 MB; `vite-hono/api` 51 s, 201 MB (about 140 MB unpacked). All three
answered their health endpoint and `/` as a non-root user on a read-only root filesystem.

### GitHub Action

`deploy-action/` is a composite action: it runs `oxa deploy --build local` on the runner
(Docker is preinstalled on GitHub's Linux runners), so the instance needs no builder.

```yaml
on:
  push: { branches: [main] }
  pull_request: { types: [opened, synchronize, reopened, closed] }
permissions: { contents: read, pull-requests: write }
jobs:
  deploy:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@<commit sha>
      - uses: oxarium/cli/deploy-action@<commit sha>
        with:
          api-url: https://api.oxarium.example.com
          token: ${{ secrets.OXARIUM_TOKEN }}
          project: shop
          oxa-download-url: https://…/oxa-x86_64-linux
          oxa-sha256: <sha256 of that file>
```

| Event | What happens |
| --- | --- |
| `push` | deploy to `environment` (default `production`) |
| `pull_request` opened, synchronize, reopened | deploy to the preview environment of the branch (`oxa deploy --preview BRANCH`, created by the API when missing); one comment on the pull request with the URL, updated on later pushes |
| `pull_request` closed | `oxa envs delete --branch BRANCH --yes` removes that preview |

Inputs: `api-url`, `token`, `project` (required); `workspace`, `directory` (default `.`),
`environment` (default `production`), `registry`, `oxa-path`, `oxa-download-url` +
`oxa-sha256`, `wait-timeout` (default `30m`), `comment` (default `true`), `github-token`.
Outputs: `status` (`ready`, `held`, `deleted`, `skipped`), `deployment-id`, `approval-id`, `url`.

- The token needs `projects:read`, `deployments:read` and `deployments:write` (and
  `projects:write` to delete previews). A production deployment by a token is **held**: the
  job succeeds with `status: held` and the approval id in the summary; a human approves in the
  dashboard and the release goes on without another run.
- `oxa` is taken from `oxa-path`, or downloaded from `oxa-download-url` and run only when its
  SHA-256 equals `oxa-sha256`, or from `PATH`. There is no default download location.
- Inputs and event fields (branch names are chosen by the pull request's author) reach the
  script as environment variables, never as text pasted into it. Pull requests from forks
  get no secrets, so they do not deploy; do not use `pull_request_target` to work around that,
  because the action builds the pull request's code.
- The action has not been run on GitHub yet; its script was exercised locally with stub
  `oxa` and `gh` binaries. `shellcheck` was not available on the development host.

## MCP server

`oxa mcp` runs an MCP server on stdio. It uses the same token as the CLI (`OXA_TOKEN` /
`OXA_API_URL`, or the stored login) and the link of its working directory.

`oxa mcp --print-config [--client claude-code|cursor]` prints a ready-to-paste configuration
with the absolute path of the binary. It contains environment variable *names*, never a token.

### Claude Code

```sh
claude mcp add --scope user oxarium -- oxa mcp
```

or add to `.mcp.json` in the project:

```json
{
  "mcpServers": {
    "oxarium": {
      "type": "stdio",
      "command": "/usr/local/bin/oxa",
      "args": ["mcp"],
      "env": { "OXA_API_URL": "${OXA_API_URL:-}", "OXA_TOKEN": "${OXA_TOKEN:-}" }
    }
  }
}
```

### Cursor

`.cursor/mcp.json` (project) or `~/.cursor/mcp.json` (global):

```json
{
  "mcpServers": {
    "oxarium": {
      "command": "/usr/local/bin/oxa",
      "args": ["mcp"],
      "env": { "OXA_API_URL": "${env:OXA_API_URL}", "OXA_TOKEN": "${env:OXA_TOKEN}" }
    }
  }
}
```

Empty variables fall back to `oxa login`'s stored credentials.

### Tools

| Tool | Does | Hints |
| --- | --- | --- |
| `whoami` | The token (name, scopes, project pin, expiry), its workspace and role, the link; same document as `oxa whoami --json` | read-only |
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
| `db_list` | A project's databases | read-only |
| `db_info` | One environment's database: status, size, connections, backup window | read-only |
| `db_schema` | Schemas, tables and columns | read-only |
| `db_backups` | Backups and the restore window | read-only |
| `db_query` | One SQL statement; read-only unless `write: true`; `approval_id` for the retry | destructive |
| `db_restore` | Restore in place to a time or backup; needs `confirm_ref` (the database ref) | destructive |
| `deploy_create` | Deploy images by digest, or upload a directory's source; `wait_seconds` up to 120 | destructive |
| `deploy_status` | A deployment with its builds and plan; `held_for_approval` when it waits | read-only |
| `deploy_list` | Deployments of an environment (paged) | read-only |
| `deploy_cancel` | Cancel before the release starts | destructive, idempotent |
| `deploy_rollback` | Return to an earlier ready deployment (never undoes a migration) | destructive |
| `deploy_promote` | Release a ready deployment to another environment | destructive |
| `services_list` | What an environment runs: status, URL, replicas, resources, instances | read-only |
| `services_update` | Replicas, CPU, memory, sleep, public access | destructive, idempotent |
| `logs_query` | Recent runtime log lines (at most 500, long lines cut), marked as data | read-only |
| `domains_list` | Hostnames with state and the DNS records they need | read-only |
| `db_migration_plan` | Pending migration files and destructive statements | read-only |
| `db_migration_apply` | Apply pending files; a destructive plan needs `allow_destructive` | destructive, idempotent |
| `migration_import` | Import Supabase and/or Vercel into a new preview; with `request_cutover` (default true) it asks for the cutover approval when the verification passes; `wait_seconds` up to 120 (default 60) | write, open world |
| `migration_status` | An import's state, report summary and next step; `wait_seconds` up to 120 | read-only |
| `migration_cutover` | Ask for the cutover into production; always `held_for_approval` | destructive |
| `auth_users_list` | End users of the project (default) or the workspace, by email or name prefix, status or attribute value | read-only |
| `attribute_define` | Define a user attribute in the project (default) or the workspace | write |
| `ledger_balance` | A ledger's balances, largest first, or one user's balance in every ledger | read-only |
| `ledger_adjust` | Credit or debit a user's balance with a reason; repeating the same call applies once | destructive, idempotent |
| `billing_connection_configure` | Set up a payment provider connection (test or live); credentials are write-only | destructive, idempotent, open world |
| `billing_product_upsert` | Create a product or change the one with this key (price, entitlement, top-up, archive) | write, idempotent |
| `billing_payments_list` | The project's payments, newest first, by environment, status, user or reference | read-only |
| `billing_redeliver` | Send a webhook delivery to the app's backend again (same `X-Event-Id`) | write, open world |
| `analytics_report` | A project's web analytics with sign-ins and revenue (`range` 24h–90d), or the workspace summary | read-only |

Every mutating tool takes an optional `reason`. `project` and `environment` accept an id,
slug or name and default to the link. Results are structured JSON; errors come back as tool
results with `isError: true` and an `{"error": {...problem...}}` object. A production change
returns `{"status": "held_for_approval", "applied": false, "approval_id": ..., "message": ...}`
so the agent can tell its user what to approve. A deployment that waits for approval answers
the same status with its `plan`; it is released when approved, so it is never created again. Variable values and the token are never part
of any result.

`db_query` returns at most 100 rows by default (`max_rows` up to 1000), values longer than 2000
characters shortened (`values_shortened`) and at most 256 KiB of rows (`truncated: true`). A
production write comes back `held_for_approval`; after approval the agent calls it again with
`approval_id`. Its annotations say destructive because MCP annotations are per tool, not per
call; the default (`write: false`) is read-only. An SQL error carries `sqlstate`, `position` and
a `caret` line. There is deliberately no tool for temporary logins or tunnels, and no tool returns
a database password (see SECURITY.md).

`migration_import` takes the Supabase connection string and the Vercel token as arguments, or,
when they are left out, reads `OXA_SUPABASE_DATABASE_URL` / `OXA_VERCEL_TOKEN` from the MCP
server's environment so they never pass through the agent. No result contains them. An import
waiting for its cutover approval answers `{"status": "held_for_approval", "applied_to_production":
false, "approval_id": ...}`; nothing reaches production or DNS before a human approves.

`ledger_adjust` sends an `Idempotency-Key`: by default a hash of the workspace, ledger, user,
direction, amount and reason, so an agent that repeats a call (after a timeout, say) moves the
balance once. Pass `idempotency_key` to make an identical second adjustment on purpose.
`billing_connection_configure` takes credentials as arguments or, field by field, from
`OXA_<PROVIDER>_<FIELD>` in the server's environment (`OXA_MIDTRANS_SERVER_KEY`,
`OXA_XENDIT_SECRET_KEY`, `OXA_XENDIT_CALLBACK_TOKEN`, `OXA_STRIPE_API_KEY`,
`OXA_STRIPE_WEBHOOK_SECRET`); no result contains them. Adjustments, connections and products
from a token are held for approval by the contract (`held_for_approval`); until the API
holds them it refuses them with `403 forbidden`, which the tools return as an error.

## Development

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test                        # unit tests and offline integration tests (scripted HTTP/WebSocket server)
scripts/e2e.sh                    # end-to-end against a real backend (Docker, see below)
cargo audit && cargo deny check
```

`scripts/e2e.sh` builds the backend image from `../backend` and starts it with Postgres as the
compose project `oxarium-cli-test` (`tests/stack/compose.yaml`) on `127.0.0.1:8482` (API) and
`127.0.0.1:5482` (Postgres) with fresh random secrets, runs `tests/e2e.rs` (first-run setup,
a cookie session for the human side, API tokens for the CLI and MCP server, approvals), and
removes the stack afterwards (`KEEP_STACK=1` keeps it; `NO_BUILD=1` reuses the last
`oxarium-backend:cli-test` image, e.g. while `../backend` is mid-change).

Layout: `src/api/` (HTTP client, models, endpoints), `src/config/` (credentials and link
files), `src/context.rs` (resolving workspace/project/environment selectors),
`src/commands/` (one module per command group; `db/render.rs` formats query results,
`db/tunnel.rs` is the tunnel), `src/output.rs` (tables, JSON, errors), `src/tls.rs` (TLS
settings shared by HTTP and WebSocket), `src/timeutil.rs` (durations and RFC 3339 without a
date crate), `src/deploy/` (what a deployment needs before the API is called: `oxarium.toml`, image
references, the source archive, migration files, detection, docker, following a deployment,
SSE), `src/templates.rs` (the embedded templates), `src/mcp/` (MCP server; reuses the API
client and resolver), `deploy-action/` (the GitHub Action).

Tests: `tests/cli_offline.rs` and `tests/cli_db.rs` run the binary against a scripted HTTP
server, `tests/cli_compute.rs` does the same for deployments, services, logs, domains,
migrations and the compute MCP tools; `tests/cli_imports.rs` covers `oxa import` and the migration
MCP tools; `tests/tunnel.rs` adds a scripted WebSocket endpoint;
`tests/e2e.rs` skips its database scenarios unless `/v1/meta` lists the `databases` feature, and
its compute scenarios unless it lists `compute` and `OXA_E2E_IMAGE` names an image pinned by
digest that the instance's nodes can pull and that serves HTTP on `$PORT` (`OXA_E2E_IMAGE_2`
for the second deployment).

See [SECURITY.md](SECURITY.md) for token handling, file permissions, the MCP server's
capabilities and the dependency advisory review.
