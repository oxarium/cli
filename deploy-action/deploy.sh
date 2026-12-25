#!/usr/bin/env bash
# Oxarium deploy action: see action.yml for the inputs (all arrive as environment variables).
#
#   push                      -> build, push, deploy to INPUT_ENVIRONMENT (production)
#   pull_request (not closed) -> the same to the preview environment of the branch,
#                                then one comment on the pull request with the URL
#   pull_request closed       -> delete that preview environment
#
# Exit codes: 0 ready, deleted or held for approval (see the `status` output);
# anything else failed. The API token is never printed.
set -euo pipefail

log() { printf '%s\n' "$*" >&2; }
fail() { printf '::error::%s\n' "$*" >&2; exit 1; }
output() { printf '%s=%s\n' "$1" "$2" >>"${GITHUB_OUTPUT:-/dev/null}"; }

[[ -n "${OXA_API_URL:-}" ]] || fail "the api-url input is empty"
[[ -n "${OXA_TOKEN:-}" ]] || fail "the token input is empty (secrets are not available to pull requests from forks)"
[[ -n "${INPUT_PROJECT:-}" ]] || fail "the project input is empty"
printf '::add-mask::%s\n' "$OXA_TOKEN"
[[ -n "${OXA_REGISTRY:-}" ]] || unset OXA_REGISTRY

# ---------------------------------------------------------------- oxa
install_oxa() {
  if [[ -n "${INPUT_OXA_PATH:-}" ]]; then
    [[ -x "$INPUT_OXA_PATH" ]] || fail "oxa-path is not an executable file"
    OXA="$INPUT_OXA_PATH"
  elif [[ -n "${INPUT_OXA_DOWNLOAD_URL:-}" ]]; then
    [[ "$INPUT_OXA_DOWNLOAD_URL" == https://* ]] || fail "oxa-download-url must start with https://"
    [[ "${INPUT_OXA_SHA256:-}" =~ ^[0-9a-f]{64}$ ]] || fail "oxa-sha256 (64 hex characters) is required with oxa-download-url"
    local dir="${RUNNER_TEMP:-/tmp}/oxa-bin"
    mkdir -p "$dir"
    curl --fail --silent --show-error --location --proto '=https' --tlsv1.2 --max-time 120 \
      --output "$dir/oxa" -- "$INPUT_OXA_DOWNLOAD_URL"
    # The file runs only when it is exactly the one that was pinned.
    printf '%s  %s\n' "$INPUT_OXA_SHA256" "$dir/oxa" | sha256sum --check --status \
      || fail "the downloaded oxa does not match oxa-sha256"
    chmod 0755 "$dir/oxa"
    OXA="$dir/oxa"
  elif [[ -z "${INPUT_OXA_VERSION:-}" ]] && command -v oxa >/dev/null 2>&1; then
    OXA="$(command -v oxa)"
  else
    # install.sh of the same commit names the version and checks it against the release's SHA256SUMS.
    local dir="${RUNNER_TEMP:-/tmp}/oxa-bin"
    OXA_INSTALL_DIR="$dir" OXA_VERSION="${INPUT_OXA_VERSION:-}" sh "$ACTION_PATH/../install.sh" \
      || fail "oxa could not be installed: set oxa-version, oxa-path or oxa-download-url with oxa-sha256"
    OXA="$dir/oxa"
  fi
  log "using $("$OXA" --version)"
}

target=(--project "$INPUT_PROJECT")
[[ -z "${INPUT_WORKSPACE:-}" ]] || target+=(--workspace "$INPUT_WORKSPACE")

# ---------------------------------------------------------------- pull request closed
delete_preview() {
  local code=0
  "$OXA" envs delete --branch "$PR_BRANCH" --yes "${target[@]}" \
    --reason "pull request #${PR_NUMBER} closed" || code=$?
  case "$code" in
    0) output status deleted ;;
    # No preview was ever created for this branch.
    4) log "no preview environment for this branch"; output status skipped ;;
    *) exit "$code" ;;
  esac
}

# ---------------------------------------------------------------- deploy
deploy() {
  local args=(deploy --build local --dir "${INPUT_DIRECTORY:-.}" --wait --timeout "${INPUT_WAIT_TIMEOUT:-30m}")
  local sha="${GITHUB_SHA:-}" where
  if [[ "$EVENT_NAME" == pull_request* ]]; then
    args+=(--preview "$PR_BRANCH" --git-branch "$PR_BRANCH" --pull-request "$PR_NUMBER")
    sha="${PR_SHA:-$sha}"
    # The branch name is chosen by the author of the pull request: keep it plain in the comment.
    where="the preview of \`${PR_BRANCH//[^A-Za-z0-9._\/-]/?}\`"
  else
    args+=(--env "${INPUT_ENVIRONMENT:-production}")
    [[ -z "${GITHUB_REF_NAME:-}" ]] || args+=(--git-branch "$GITHUB_REF_NAME")
    where="${INPUT_ENVIRONMENT:-production}"
  fi
  [[ ! "$sha" =~ ^[0-9a-f]{40}$ ]] || args+=(--git-sha "$sha")
  args+=(--reason "GitHub Actions run ${GITHUB_RUN_ID:-} of ${GITHUB_REPOSITORY:-}")

  local result="${RUNNER_TEMP:-/tmp}/oxa-deployment.json" code=0
  # stdout is the final deployment as JSON; progress and docker output go to the log.
  "$OXA" --json "${args[@]}" "${target[@]}" >"$result" || code=$?

  local id approval approval_url environment url=""
  id="$(jq -r '.id // empty' "$result" 2>/dev/null || true)"
  approval="$(jq -r '.approval_id // empty' "$result" 2>/dev/null || true)"
  approval_url="$(jq -r '.approval_url // empty' "$result" 2>/dev/null || true)"
  environment="$(jq -r '.environment_id // empty' "$result" 2>/dev/null || true)"
  output deployment-id "$id"
  case "$code" in
    0)
      if [[ -n "$environment" ]]; then
        url="$("$OXA" --json services list "${target[@]}" --env "$environment" \
          | jq -r '[.data[] | select(.url != null)] | (map(select(.service_name == "web")) + .) | .[0].url // empty')"
      fi
      output status ready
      output url "$url"
      summary "Deployed to $where" "$url" ""
      comment "Deployed to $where" "$url" ""
      ;;
    10)
      output status held
      output approval-id "$approval"
      output approval-url "$approval_url"
      summary "The deployment to $where is built and waits for approval in Oxarium" "" "$approval" "$approval_url"
      comment "The deployment to $where is built and waits for approval in Oxarium" "" "$approval" "$approval_url"
      ;;
    *)
      failed_because "$result" "$where"
      exit "$code"
      ;;
  esac
}

# With --json, oxa keeps the reason in the deployment it printed: say it, on the run's page too.
# Without a deployment (the build or the push failed), oxa has said it in the log already.
failed_because() { # deployment.json where
  local why
  why="$(jq -r 'select(.id) | [.status, .status_message, .status_detail]
    | map(select(. != null and . != "") | gsub("[\\r\\n]+"; " ")) | join(": ")' "$1" 2>/dev/null || true)"
  [[ -n "$why" ]] || return 0
  printf '::error::The deployment to %s did not become ready: %s\n' "$2" "${why:0:600}" >&2
  summary "The deployment to $2 did not become ready: ${why:0:600}" "" ""
}

summary() { # text url approval-id approval-url
  [[ -n "${GITHUB_STEP_SUMMARY:-}" ]] || return 0
  {
    printf '### Oxarium\n\n%s\n\n' "$1"
    [[ -z "$2" ]] || printf 'URL: %s\n' "$2"
    [[ -z "$3" ]] || printf 'Approval: `%s`\n' "$3"
    [[ -z "${4:-}" ]] || printf '\nApprove at: %s\n' "$4"
  } >>"$GITHUB_STEP_SUMMARY"
}

# One comment per pull request, updated on every push.
comment() { # as summary
  [[ "$EVENT_NAME" == pull_request* && "${INPUT_COMMENT:-true}" == true && -n "${PR_NUMBER:-}" ]] || return 0
  local marker='<!-- oxarium-deploy -->' body existing
  body="$(printf '%s\n**Oxarium** %s\n' "$marker" "$1")"
  [[ -z "$2" ]] || body+="$(printf '\n\n%s' "$2")"
  [[ -z "$3" ]] || body+="$(printf '\n\nApproval id: `%s`' "$3")"
  [[ -z "${4:-}" ]] || body+="$(printf '\n\nApprove at: %s' "$4")"
  [[ -z "${PR_SHA:-}" ]] || body+="$(printf '\n\nCommit %s' "${PR_SHA:0:12}")"
  if ! existing="$(gh api "repos/${GITHUB_REPOSITORY}/issues/${PR_NUMBER}/comments" --paginate \
    --jq "[.[] | select(.body | startswith(\"$marker\"))][0].id // empty" 2>/dev/null)"; then
    log "::warning::cannot read the pull request comments (github-token needs pull-requests: write)"
    return 0
  fi
  if [[ -n "$existing" ]]; then
    gh api --method PATCH "repos/${GITHUB_REPOSITORY}/issues/comments/${existing}" -f body="$body" >/dev/null \
      || log "::warning::cannot update the pull request comment"
  else
    gh api --method POST "repos/${GITHUB_REPOSITORY}/issues/${PR_NUMBER}/comments" -f body="$body" >/dev/null \
      || log "::warning::cannot comment on the pull request"
  fi
}

case "$EVENT_NAME" in
  push | workflow_dispatch)
    install_oxa
    deploy
    ;;
  pull_request_target)
    # That event runs with the repository's secrets, and this action builds the pull
    # request's code: together they hand the token to whoever opens a pull request.
    fail "pull_request_target is not supported: use pull_request"
    ;;
  pull_request)
    [[ -n "${PR_BRANCH:-}" && -n "${PR_NUMBER:-}" ]] || fail "the event has no pull request"
    [[ "${PR_HEAD_REPO:-}" == "${GITHUB_REPOSITORY:-}" ]] || fail "pull requests from forks are not deployed"
    install_oxa
    if [[ "${EVENT_ACTION:-}" == closed ]]; then
      delete_preview
    else
      deploy
    fi
    ;;
  *)
    fail "unsupported event $EVENT_NAME (use push and pull_request)"
    ;;
esac
