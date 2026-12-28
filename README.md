# oxa: the Oxarium CLI and MCP server

[![ci](https://github.com/oxarium/cli/actions/workflows/ci.yml/badge.svg)](https://github.com/oxarium/cli/actions/workflows/ci.yml)

`oxa` operates Oxarium from a terminal, a script or an AI agent: sign in, link a directory to a project, deploy,
install apps from the app store or from a compose file, add Redis, MySQL and the like to a project, follow logs,
run a command or open a terminal in a running service, run code in a sandbox that is thrown away, manage
databases (with a local tunnel) and their Data API, domains, variables and imports. `oxa mcp` offers the same
operations to MCP clients such as Claude Code and Cursor. It uses the same public API as the dashboard, with an
API token. `deploy-action/` is the GitHub Action.

APIs and configuration may still change before 1.0.

Using Oxarium? Start at **[oxarium/oxarium](https://github.com/oxarium/oxarium)**: installation, documentation and issues.

## Install

On Linux and macOS:

```sh
curl -fsSL https://github.com/oxarium/cli/releases/latest/download/install.sh | sh
```

It puts `oxa` into `~/.local/bin` (`OXA_INSTALL_DIR` for another directory) after checking it against the
release's `SHA256SUMS`. For Windows take the `.exe` from the
[releases](https://github.com/oxarium/cli/releases). `oxa` is one file without runtime dependencies (rustls with
the Mozilla roots built in). `oxa --help` lists the commands.

From source:

```sh
cargo build --release              # target/release/oxa
scripts/build-static.sh            # static Linux binary (musl, in Docker): target/static/oxa
```

## Develop and test

```sh
cargo fmt --check && cargo clippy --all-targets -- -D warnings
cargo test                         # unit tests and offline tests against a scripted server
scripts/e2e.sh                     # end-to-end against a real backend in Docker
cargo audit && cargo deny check
```

## Licence

[Apache License 2.0](LICENSE) (`Apache-2.0`). Contributions: see [CONTRIBUTING.md](CONTRIBUTING.md).
