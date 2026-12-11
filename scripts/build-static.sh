#!/usr/bin/env bash
# Builds a fully static Linux binary (musl) in a pinned Rust Alpine image.
# Output: target/static/paas. Uses the host's cargo registry cache; the
# container runs as the calling user and writes only under target/.
set -euo pipefail
cd "$(dirname "$0")/.."

image="rust:1.100.1-alpine@sha256:18f976945a72e7862f00f6aa3b3c96e4abb0db4316dbb098498b0eb1b936c915"
registry="${CARGO_HOME:-$HOME/.cargo}/registry"
mkdir -p "$registry" target/static

docker run --rm \
  --user "$(id -u):$(id -g)" \
  --mount type=tmpfs,destination=/cargo-home,tmpfs-mode=1777 \
  -v "$registry:/cargo-home/registry" \
  -v "$PWD:/src" -w /src \
  -e CARGO_HOME=/cargo-home \
  -e CARGO_TARGET_DIR=/src/target/musl \
  -e CARGO_TERM_COLOR=never \
  "$image" \
  sh -euc 'cargo build --release --locked && cp target/musl/release/paas target/static/paas'

file target/static/paas 2>/dev/null || true
ls -l target/static/paas
