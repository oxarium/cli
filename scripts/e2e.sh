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
#
# The database scenarios need managed databases (DB router, database nodes,
# registry, S3), which that stack does not have: they are skipped there.
#
#   STACK=int scripts/e2e.sh       # run against the fleet integration stack of
#                                  # ../node (dev/int-stack.sh: compose project
#                                  # oxarium-int, API 127.0.0.1:8580); the
#                                  # database scenarios run. KEEP_STACK=1 and
#                                  # SKIP_BUILD=1 as in ../node/dev/integration.sh
set -euo pipefail
cd "$(dirname "$0")/.."

if [[ "${STACK:-}" == int ]]; then
  stack=../node/dev/int-stack.sh
  [[ -x "$stack" ]] || { echo "STACK=int needs ../node (dev/int-stack.sh)" >&2; exit 1; }
  cleanup() { [[ "${KEEP_STACK:-0}" == 1 ]] || "$stack" down >/dev/null 2>&1 || true; }
  trap cleanup EXIT
  # The account tests/e2e.rs signs in with (no TOTP: development only).
  REQUIRE_MFA=false INT_EMAIL=owner@e2e.example.com INT_PASSWORD='correct horse battery staple' "$stack" up
  export OXA_E2E_API_URL=http://127.0.0.1:8580
  export OXA_E2E_SETUP_TOKEN=unused-the-stack-is-set-up
  export OXA_E2E_ORIGIN=http://127.0.0.1:8580
  cargo test --test e2e -- --test-threads=1 "$@"
  exit
fi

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
