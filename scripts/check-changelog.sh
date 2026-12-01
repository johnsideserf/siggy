#!/usr/bin/env bash
#
# Changelog guard: every version siggy ships must have its own entry in
# docs/src/changelog.md, which is also the docsite's changelog page.
#
# Usage:
#   scripts/check-changelog.sh                  # check the Cargo.toml version
#   scripts/check-changelog.sh v1.2.3           # check a tag (must match Cargo.toml)
#   scripts/check-changelog.sh v1.2.3 --notes F # also write that entry's body to F
#
# Checks:
#   1. the version matches `version` in Cargo.toml (when one is given)
#   2. docs/src/changelog.md has a `## vX.Y.Z` heading for it
#   3. that heading is the newest (first) entry
#   4. the entry is not empty
#
# CI runs it on every push, so a version bump without a changelog entry
# fails Lint; release.yml runs it again on the tag before anything ships,
# and uses --notes to make the entry the GitHub Release body.
#
set -euo pipefail

cd "$(dirname "$0")/.."

CHANGELOG=docs/src/changelog.md
notes_out=""
version=""

while [[ $# -gt 0 ]]; do
  case "$1" in
    --notes)
      notes_out="${2:?--notes needs a file path}"
      shift 2
      ;;
    -h|--help)
      sed -n '2,20p' "$0" | sed 's/^# \{0,1\}//'
      exit 0
      ;;
    *)
      version="$1"
      shift
      ;;
  esac
done

fail() {
  if [[ -n "${GITHUB_ACTIONS:-}" ]]; then
    echo "::error title=Changelog::$*"
  else
    echo "error: $*" >&2
  fi
  exit 1
}

cargo_version=$(sed -nE 's/^version = "(.*)"/\1/p' Cargo.toml | head -1)
[[ -n "$cargo_version" ]] || fail "could not read version from Cargo.toml"

if [[ -z "$version" ]]; then
  version="$cargo_version"
fi
version="${version#v}"

if [[ "$version" != "$cargo_version" ]]; then
  fail "v$version does not match Cargo.toml version $cargo_version"
fi

[[ -f "$CHANGELOG" ]] || fail "$CHANGELOG not found"

heading="## v$version"
if ! grep -qxF "$heading" "$CHANGELOG"; then
  fail "$CHANGELOG has no '$heading' entry. Add one before releasing (see the Releases checklist in CLAUDE.md)."
fi

first_heading=$(grep -m1 -E '^## ' "$CHANGELOG" || true)
if [[ "$first_heading" != "$heading" ]]; then
  fail "'$heading' must be the newest entry in $CHANGELOG, but the first entry is '$first_heading'"
fi

# Body of the entry: everything after its heading, up to the next `## `.
body=$(awk -v h="$heading" '
  $0 == h          { inside = 1; next }
  inside && /^## / { exit }
  inside           { print }
' "$CHANGELOG")

if ! grep -q '[^[:space:]]' <<<"$body"; then
  fail "the '$heading' entry in $CHANGELOG is empty"
fi

if [[ -n "$notes_out" ]]; then
  # Trim leading/trailing blank lines.
  # (pure awk, so this also works on macOS, which has no `tac`)
  awk '
    NF      { found = 1; for (i = 0; i < blanks; i++) print ""; blanks = 0; print; next }
    found   { blanks++ }
  ' <<<"$body" >"$notes_out"
fi

echo "changelog ok: $heading"
