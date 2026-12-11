#!/usr/bin/env bash
# End-to-end tests of the CLI and MCP server against a real backend in an
# isolated stack (compose project oxarium-cli-test, API 127.0.0.1:8482, Postgres
# 127.0.0.1:5482), built from ../backend. The stack is removed on exit.
#
#   scripts/e2e.sh                 # all end-to-end tests
#   scripts/e2e.sh mcp             # tests whose name contains "mcp"
#   KEEP_STACK=1 scripts/e2e.sh    # leave the stack running afterwards
#   NO_BUILD=1 scripts/e2e.sh      # reuse the last oxarium-backend:cli-test image
#                                  # (e.g. while ../backend is mid-change)
set -euo pipefail
cd "$(dirname "$0")/.."

compose=(docker compose -f tests/stack/compose.yaml)
rand_hex() { head -c "$1" /dev/urandom | od -An -tx1 | tr -d ' \n'; }

# Fresh secrets for this run only; nothing is written to disk.
POSTGRES_PASSWORD=$(rand_hex 24)
ENCRYPTION_KEY=$(head -c 32 /dev/urandom | base64 | tr -d '\n')
SETUP_TOKEN=$(rand_hex 24)
export POSTGRES_PASSWORD ENCRYPTION_KEY SETUP_TOKEN

cleanup() {
  if [[ "${KEEP_STACK:-0}" != 1 ]]; then
    "${compose[@]}" down -v --remove-orphans >/dev/null 2>&1 || true
  fi
}
trap cleanup EXIT

"${compose[@]}" down -v --remove-orphans >/dev/null 2>&1 || true
build=(--build)
[[ "${NO_BUILD:-0}" == 1 ]] && build=(--no-build)
"${compose[@]}" up -d "${build[@]}" --wait

export OXA_E2E_API_URL=http://127.0.0.1:8482
export OXA_E2E_SETUP_TOKEN=$SETUP_TOKEN
export OXA_E2E_ORIGIN=http://127.0.0.1:5182
cargo test --test e2e -- --test-threads=1 "$@"
