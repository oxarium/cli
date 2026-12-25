#!/usr/bin/env bash
# Tests install.sh and the deploy action against a stub release: `curl`, `uname` and `sysctl` are stand-ins,
# the released `oxa` is a small script, and nothing is fetched or installed outside a temporary directory.
#
#   scripts/test-install.sh
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
version=$(sed -n 's/^VERSION=//p' "$root/install.sh")
mkdir -p "$tmp/bin" "$tmp/releases" "$tmp/home"

# curl -fsSL … -o FILE URL: the file of that path under releases/, and a line in curl.log.
cat > "$tmp/bin/curl" <<'STUB'
#!/usr/bin/env bash
while [ $# -gt 0 ]; do
  case "$1" in -o) out=$2; shift 2 ;; http*) url=$1; shift ;; *) shift ;; esac
done
echo "$url" >> "$STUB/curl.log"
cp "$STUB/releases/${url#https://github.com/oxarium/cli/releases/download/}" "$out" 2>/dev/null || exit 22
STUB
cat > "$tmp/bin/uname" <<'STUB'
#!/bin/sh
case "$1" in -s) echo "${STUB_OS:-Linux}" ;; -m) echo "${STUB_ARCH:-x86_64}" ;; esac
STUB
printf '#!/bin/sh\necho "${STUB_ARM64:-0}"\n' > "$tmp/bin/sysctl"
chmod +x "$tmp/bin/"*

# A release: the same stand-in for every system. Its `deploy` ends as STUB_EXIT says.
release() { # version
  local dir="$tmp/releases/v$1" t
  mkdir -p "$dir"
  for t in x86_64-unknown-linux-musl aarch64-unknown-linux-musl x86_64-apple-darwin aarch64-apple-darwin; do
    cat > "$dir/oxa-$1-$t" <<STUB
#!/usr/bin/env bash
case "\$*" in
  --version) echo "oxa $1" ;;
  *"services list"*) echo '{"data":[{"service_name":"api","url":"https://api.example.com"},{"service_name":"web","url":"https://web.example.com"}]}' ;;
  *deploy*) echo "\$*" > "\$STUB/deploy.args"; echo '{"id":"dep_1","approval_id":"apr_1","approval_url":"https://console.example.com/w/you/approvals","environment_id":"env_1"}'; exit "\${STUB_EXIT:-0}" ;;
  *"envs delete"*) echo "\$*" > "\$STUB/delete.args" ;;
esac
STUB
  done
  (cd "$dir" && shasum -a 256 oxa-* > SHA256SUMS)
}
release "$version"
release 9.9.9

failed=0
ok() { echo "ok: $1"; }
bad() { echo "FAIL: $1"; sed 's/^/    /' "$tmp/log" 2>/dev/null || true; failed=1; }
check() { local what=$1; shift; if "$@"; then ok "$what"; else bad "$what"; fi; }
# Runs install.sh as `curl | sh` does, with NAME=VALUE settings; its messages go to log.
install() {
  : > "$tmp/curl.log"
  env -i PATH="$tmp/bin:/usr/bin:/bin" HOME="$tmp/home" STUB="$tmp" "$@" sh < "$root/install.sh" > "$tmp/log" 2>&1
}
fresh() { rm -rf "${tmp:?}/home"; mkdir "$tmp/home"; }
only_oxa() { [ "$(find "$tmp/home/.local/bin" -mindepth 1 | sed 's|.*/||')" = oxa ]; }
empty() { [ -z "$(find "$tmp/home" -name '*oxa*')" ]; }
fetched() { grep -q -- "$1\$" "$tmp/curl.log"; }

install && ok "installs" || bad "installs"
check "the right build, and nothing else is left" only_oxa
check "of the version the script names" fetched "v$version/oxa-$version-x86_64-unknown-linux-musl"
check "it runs" "$tmp/home/.local/bin/oxa" --version
check "says how to put it on the PATH" grep -q 'export PATH=' "$tmp/log"
install PATH="$tmp/bin:$tmp/home/.local/bin:/usr/bin:/bin" || bad "installs again over the old one"
check "silent about the PATH when it is there" sh -c "! grep -q 'export PATH=' '$tmp/log'"
install OXA_VERSION=v9.9.9 OXA_INSTALL_DIR="$tmp/home/a b" || bad "another version and directory"
check "another version, in a directory with a space" grep -q "9.9.9" "$tmp/home/a b/oxa"

fresh
install STUB_ARCH=aarch64; check "ARM Linux" fetched aarch64-unknown-linux-musl
install STUB_OS=Darwin STUB_ARCH=arm64; check "Apple chip" fetched aarch64-apple-darwin
install STUB_OS=Darwin STUB_ARCH=x86_64; check "Intel Mac" fetched x86_64-apple-darwin
install STUB_OS=Darwin STUB_ARCH=x86_64 STUB_ARM64=1; check "Apple chip under Rosetta" fetched aarch64-apple-darwin

fresh
if install STUB_OS=FreeBSD; then bad "an unknown system is refused"; else check "an unknown system is refused, nothing fetched" test ! -s "$tmp/curl.log"; fi
if install OXA_VERSION='1.0/../..'; then bad "a bad version is refused"; else check "a bad version is refused, nothing fetched" test ! -s "$tmp/curl.log"; fi
if install OXA_VERSION=8.8.8; then bad "a missing release is refused"; else check "a missing release leaves nothing" empty; fi

echo "# changed" >> "$tmp/releases/v9.9.9/oxa-9.9.9-x86_64-unknown-linux-musl"
if install OXA_VERSION=9.9.9; then bad "a changed file is refused"; else check "a changed file is refused and leaves nothing" empty; fi
install || bad "installs"
cp "$tmp/home/.local/bin/oxa" "$tmp/before"
if install OXA_VERSION=9.9.9; then bad "a changed file is refused"; else
  check "the oxa that was there stays" cmp -s "$tmp/before" "$tmp/home/.local/bin/oxa"
fi
grep -v x86_64-unknown-linux-musl "$tmp/releases/v9.9.9/SHA256SUMS" > "$tmp/sums" && mv "$tmp/sums" "$tmp/releases/v9.9.9/SHA256SUMS"
if install OXA_VERSION=9.9.9; then bad "a file without a checksum is refused"; else check "a file without a checksum is refused" grep -q "no checksum" "$tmp/log"; fi

# A download that breaks off anywhere before the last line does nothing.
fresh
size=$(wc -c < "$root/install.sh")
for cut in 400 1500 $((size / 2)) $((size - 12)); do
  head -c "$cut" "$root/install.sh" | env -i PATH="$tmp/bin:/usr/bin:/bin" HOME="$tmp/home" STUB="$tmp" sh >/dev/null 2>&1 || true
done
check "a script that arrives in part does nothing" empty

# The deploy action, as GitHub runs it: with the release of its own version. It builds with Docker, so it is
# for Linux runners.
case "$OSTYPE" in linux*) ;; *) exit $failed ;; esac
rm -rf "${tmp:?}/releases/v9.9.9"; release 9.9.9
action() { # NAME=VALUE...
  : > "$tmp/output"; : > "$tmp/summary"; rm -rf "${tmp:?}/runner" "$tmp/deploy.args" "$tmp/delete.args"; mkdir "$tmp/runner"
  env -i PATH="$tmp/bin:/usr/bin:/bin" HOME="$tmp/home" STUB="$tmp" RUNNER_TEMP="$tmp/runner" GITHUB_OUTPUT="$tmp/output" \
    GITHUB_STEP_SUMMARY="$tmp/summary" ACTION_PATH="$root/deploy-action" OXA_API_URL=https://console.example.com OXA_TOKEN=oxt_test INPUT_PROJECT=shop \
    INPUT_COMMENT=false GITHUB_REPOSITORY=you/shop GITHUB_REF_NAME=main EVENT_NAME=push "$@" \
    bash "$root/deploy-action/deploy.sh" > "$tmp/log" 2>&1
}
fresh
action && ok "the action installs its own oxa and deploys" || bad "the action installs its own oxa and deploys"
check "that version" grep -q "using oxa $version" "$tmp/log"
check "ready, with the web service's address" grep -qx "url=https://web.example.com" "$tmp/output"
check "to production" grep -q -- "--env production" "$tmp/deploy.args"
action INPUT_OXA_VERSION=9.9.9 || bad "the action with oxa-version"
check "oxa-version" grep -q "using oxa 9.9.9" "$tmp/log"
action STUB_EXIT=10 || bad "held for approval is no failure"
check "held for approval" grep -qx "status=held" "$tmp/output"
check "with the page where it is approved" grep -qx "approval-url=https://console.example.com/w/you/approvals" "$tmp/output"
check "also in the run's summary" grep -q "Approve at: https://console.example.com/w/you/approvals" "$tmp/summary"
if action STUB_EXIT=1; then bad "a failed deployment fails the step"; else ok "a failed deployment fails the step"; fi
action EVENT_NAME=pull_request PR_BRANCH=feature/a PR_NUMBER=7 PR_HEAD_REPO=you/shop || bad "a pull request"
check "a pull request goes to its preview" grep -q -- "--preview feature/a" "$tmp/deploy.args"
action EVENT_NAME=pull_request EVENT_ACTION=closed PR_BRANCH=feature/a PR_NUMBER=7 PR_HEAD_REPO=you/shop || bad "a closed pull request"
check "a closed pull request deletes its preview" grep -q -- "--branch feature/a" "$tmp/delete.args"
if action EVENT_NAME=pull_request PR_BRANCH=x PR_NUMBER=8 PR_HEAD_REPO=else/shop; then bad "a fork is refused"; else check "a fork is refused before oxa is fetched" test ! -e "$tmp/runner/oxa-bin"; fi
if action EVENT_NAME=pull_request_target PR_BRANCH=x PR_NUMBER=8; then bad "pull_request_target is refused"; else check "pull_request_target is refused before oxa is fetched" test ! -e "$tmp/runner/oxa-bin"; fi
exit $failed
