# oxa: the Oxarium CLI and MCP server

[![ci](https://github.com/oxarium/cli/actions/workflows/ci.yml/badge.svg)](https://github.com/oxarium/cli/actions/workflows/ci.yml)

`oxa` operates Oxarium from a terminal, a script or an AI agent: sign in, link a directory to a
project, deploy, follow logs, manage databases (with a local tunnel), domains, variables and
imports. `oxa mcp` offers the same operations to MCP clients such as Claude Code and Cursor. It uses
the same public API as the dashboard, with an API token. `deploy-action/` is the GitHub Action.

**Status:** early development, version 0.1, with no release yet. APIs, configuration and the
self-host layout may still change before 1.0.

Using Oxarium? Start at **[oxarium/oxarium](https://github.com/oxarium/oxarium)**: installation, documentation and issues.

## Install

```sh
cargo build --release              # target/release/oxa
scripts/build-static.sh            # static Linux binary (musl, in Docker): target/static/oxa
```

The binary has no runtime dependencies (rustls with the Mozilla roots built in). `oxa --help`
lists the commands.

## Develop and test

```sh
cargo fmt --check && cargo clippy --all-targets -- -D warnings
cargo test                         # unit tests and offline tests against a scripted server
scripts/e2e.sh                     # end-to-end against a real backend in Docker
cargo audit && cargo deny check
```

## Licence

[Apache License 2.0](LICENSE) (`Apache-2.0`). Contributions: see [CONTRIBUTING.md](CONTRIBUTING.md).
