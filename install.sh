#!/bin/sh
# Installs oxa, the command line of Oxarium, for the user who runs this script (no root):
#
#   curl -fsSL https://github.com/oxarium/cli/releases/latest/download/install.sh | sh
#
# It downloads the program for this system from the release of the version below, checks it against
# that release's SHA256SUMS and puts it into ~/.local/bin. Settings (environment):
#
#   OXA_INSTALL_DIR   another directory
#   OXA_VERSION       another version
#
# main runs on the last line: a script that arrives only in part does nothing.
#
# Licensed under the Apache License, Version 2.0.
set -eu

# The release workflow refuses a tag that this line does not name.
VERSION=0.1.0-rc.2
RELEASES=https://github.com/oxarium/cli/releases

say() { printf '%s\n' "$*" >&2; }
die() { say "oxa: $*"; exit 1; }

TMP=""
cleanup() { [ -z "$TMP" ] || rm -rf "$TMP"; }

# This system, as the release names it.
target() {
  os=$(uname -s)
  arch=$(uname -m)
  # Under Rosetta a Mac with an Apple chip calls itself x86_64.
  if [ "$os" = Darwin ] && [ "$(sysctl -n hw.optional.arm64 2>/dev/null)" = 1 ]; then arch=arm64; fi
  case "$os/$arch" in
    Linux/x86_64 | Linux/amd64) echo x86_64-unknown-linux-musl ;;
    Linux/aarch64 | Linux/arm64) echo aarch64-unknown-linux-musl ;;
    Darwin/arm64) echo aarch64-apple-darwin ;;
    Darwin/x86_64) echo x86_64-apple-darwin ;;
    *) die "this script knows no build for $os on $arch: $RELEASES has all of them" ;;
  esac
}

fetch() { # url file
  curl -fsSL --proto '=https' --tlsv1.2 --retry 3 -o "$2" "$1" || die "download failed: $1"
}

sha256() { # file
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d ' ' -f 1
}

main() {
  v=${OXA_VERSION:-$VERSION}
  v=${v#v}
  printf '%s\n' "$v" | grep -Eqx '[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?' || die "not a version: $v"
  command -v curl >/dev/null 2>&1 || die "curl is needed"
  command -v sha256sum >/dev/null 2>&1 || command -v shasum >/dev/null 2>&1 ||
    die "sha256sum or shasum is needed to check the download"
  t=$(target)
  name="oxa-$v-$t"

  dir=${OXA_INSTALL_DIR:-${HOME:?}/.local/bin}
  mkdir -p "$dir" || die "cannot create $dir"
  # Beside its place, so that the last step is a rename: oxa is never there in part, and one that runs
  # goes on.
  TMP=$(mktemp -d "$dir/.oxa-install.XXXXXX") || die "cannot write to $dir"
  trap cleanup EXIT
  trap 'exit 130' INT TERM HUP
  fetch "$RELEASES/download/v$v/SHA256SUMS" "$TMP/SHA256SUMS"
  fetch "$RELEASES/download/v$v/$name" "$TMP/oxa"
  want=$(awk -v f="$name" '$2 == f || $2 == "*" f { print $1; exit }' "$TMP/SHA256SUMS")
  [ -n "$want" ] || die "the release $v lists no checksum for $name: not installed"
  [ "$(sha256 "$TMP/oxa")" = "$want" ] || die "wrong checksum for $name: not installed"
  chmod 0755 "$TMP/oxa"
  "$TMP/oxa" --version >/dev/null || die "$name does not run here: not installed"
  mv -f "$TMP/oxa" "$dir/oxa"

  say "oxa $v is installed: $dir/oxa"
  case ":$PATH:" in
    *":$dir:"*) ;;
    *) say "Put it on your PATH:  export PATH=\"$dir:\$PATH\"" ;;
  esac
}

main "$@"
