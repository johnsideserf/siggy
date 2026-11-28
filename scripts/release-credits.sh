#!/usr/bin/env bash
#
# Release credits check: everyone outside the maintainers who opened a PR or
# reported an issue that went into this release must be credited by @handle in
# the release's changelog entry (docs/src/changelog.md).
#
# Usage:
#   scripts/release-credits.sh [--strict] [FROM_TAG [TO_REF]]
#
#   FROM_TAG  previous release tag (default: latest tag reachable from TO_REF)
#   TO_REF    end of the range (default: HEAD)
#   --strict  exit 1 if anyone is missing (CI uses this on release PRs)
#
# Who counts as a contributor, for each squash-merged PR "... (#N)" in the
# range:
#   - the PR's author
#   - the author of every issue the PR title mentions (siggy's
#     "fix(x): ... (#123)" convention) or the PR body closes/fixes/resolves
# Bots and MAINTAINERS (space-separated logins, default "johnsideserf") are
# skipped.
#
# Credit means "@login" appears anywhere in the version's changelog entry,
# for example "Reported by [@login](https://github.com/login)". To skip
# someone on purpose (spam, a duplicate report), put this in the entry:
#   <!-- no-credit: login reason -->
#
# Needs bash 4+, `jq`, and `gh` with read access to the repo (GH_TOKEN in CI).
#
set -euo pipefail

cd "$(dirname "$0")/.."

REPO="${GITHUB_REPOSITORY:-johnsideserf/siggy}"
MAINTAINERS="${MAINTAINERS:-johnsideserf}"
strict=0
args=()
for a in "$@"; do
  case "$a" in
    --strict) strict=1 ;;
    -h|--help) sed -n '2,28p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) args+=("$a") ;;
  esac
done
to="${args[1]:-HEAD}"
from="${args[0]:-$(git describe --tags --abbrev=0 "$to")}"

command -v gh >/dev/null || { echo "error: gh is required" >&2; exit 2; }

entry=$(mktemp)
trap 'rm -f "$entry"' EXIT
bash scripts/check-changelog.sh --notes "$entry" >/dev/null

is_skipped() {
  local login="$1"
  [[ "$login" == *"[bot]" ]] && return 0
  for m in $MAINTAINERS; do
    [[ "${login,,}" == "${m,,}" ]] && return 0
  done
  return 1
}

declare -A why=()   # login -> "PR #N, issue #M"
add() {
  local login="$1" what="$2"
  is_skipped "$login" && return 0
  why[$login]="${why[$login]:+${why[$login]}, }$what"
}

declare -A seen_issue=()
prs=$(git log --format=%s "$from..$to" | sed -nE 's/.*\(#([0-9]+)\)$/\1/p' | sort -un)

for pr in $prs; do
  info=$(gh api "repos/$REPO/pulls/$pr" \
    --jq '[.user.login, .user.type, .title, (.body // "")] | @json' 2>/dev/null) || continue
  login=$(jq -r '.[0]' <<<"$info")
  type=$(jq -r '.[1]' <<<"$info")
  title=$(jq -r '.[2]' <<<"$info")
  body=$(jq -r '.[3]' <<<"$info")
  [[ "$type" == "Bot" ]] && continue
  add "$login" "PR #$pr"

  issues=$(
    {
      grep -oE '#[0-9]+' <<<"$title" || true
      grep -oiE '\b(close[sd]?|fix(e[sd])?|resolve[sd]?)[[:space:]:]+#[0-9]+' <<<"$body" \
        | grep -oE '#[0-9]+' || true
    } | tr -d '#' | sort -un
  )
  for issue in $issues; do
    [[ "$issue" == "$pr" || -n "${seen_issue[$issue]:-}" ]] && continue
    seen_issue[$issue]=1
    iinfo=$(gh api "repos/$REPO/issues/$issue" \
      --jq '[.user.login, .user.type, (.pull_request != null)] | @tsv' 2>/dev/null) || continue
    read -r ilogin itype ispr <<<"$iinfo"
    [[ "$itype" == "Bot" ]] && continue
    if [[ "$ispr" == "true" ]]; then add "$ilogin" "PR #$issue"; else add "$ilogin" "issue #$issue"; fi
  done
done

missing=0
version=$(sed -nE 's/^version = "(.*)"/\1/p' Cargo.toml | head -1)
echo "Contributors in $from..$to (changelog entry v$version):"
if [[ ${#why[@]} -eq 0 ]]; then
  echo "  (none outside the maintainers)"
fi
for login in $(printf '%s\n' "${!why[@]}" | sort -f); do
  if grep -qiF "@$login" "$entry"; then
    echo "  ok       @$login (${why[$login]})"
  elif grep -qiE "<!--[[:space:]]*no-credit:[[:space:]]*@?$login\b" "$entry"; then
    echo "  skipped  @$login (${why[$login]}, no-credit marker)"
  else
    echo "  MISSING  @$login (${why[$login]})"
    if [[ -n "${GITHUB_ACTIONS:-}" ]]; then
      echo "::error title=Release credits::@$login (${why[$login]}) is not credited in the v$version changelog entry"
    fi
    missing=$((missing + 1))
  fi
done

if [[ $missing -gt 0 ]]; then
  echo "$missing contributor(s) not credited. Add them to the v$version entry in docs/src/changelog.md," \
       "or mark a deliberate skip with <!-- no-credit: login reason -->."
  [[ $strict -eq 1 ]] && exit 1
fi
exit 0
