#!/usr/bin/env bash
#
# MSRV docs guard: every "Rust 1.NN+" style requirement in the docs must
# match `rust-version` in Cargo.toml, so an MSRV bump can't leave the
# install instructions behind (they said 1.70+ long after it was 1.90).
#
# Usage:
#   scripts/check-msrv-docs.sh         # check (CI Lint runs this)
#   scripts/check-msrv-docs.sh --fix   # rewrite stale versions in place
#
# After bumping rust-version, run it with --fix and commit the result.
# --fix only swaps the version number on lines it would flag, so the
# wording (and the translations) stay as they are.
#
# Scans tracked Markdown (README, CONTRIBUTING, translations/, docs/src)
# for lines that mention Rust together with a 1.x version, and fails if
# any version differs from Cargo.toml. History is skipped: the changelog
# and the design notes under docs/{superpowers,solutions,ideation}.
#
# The match is phrasing-agnostic on purpose ("Rust 1.90+", "Rust 1.90
# or newer", Finnish "Rustin version 1.90"), since translations word it
# differently. It also fails if the installation page no longer states a
# version at all, so the guard can't pass by matching nothing.
#
set -euo pipefail

cd "$(dirname "$0")/.."

fix=0
case "${1:-}" in
  "") ;;
  --fix) fix=1 ;;
  -h|--help)
    sed -n '2,24p' "$0" | sed 's/^# \{0,1\}//'
    exit 0
    ;;
  *)
    echo "usage: $0 [--fix]" >&2
    exit 2
    ;;
esac

msrv=$(sed -nE 's/^rust-version = "([0-9]+\.[0-9]+)(\.[0-9]+)?"/\1/p' Cargo.toml | head -1)
if [[ -z "$msrv" ]]; then
  echo "error: no rust-version in Cargo.toml" >&2
  exit 1
fi

mapfile -t files < <(git ls-files '*.md' \
  | grep -vE '^docs/src/changelog\.md$|^docs/(superpowers|solutions|ideation)/')

bad=0
fixed=0
checked=0
anchor=0
for f in "${files[@]}"; do
  # lines that mention Rust (any inflection) and a 1.x version
  while IFS=: read -r line text; do
    while read -r v; do
      [[ -z "$v" ]] && continue
      checked=$((checked + 1))
      [[ "$f" == docs/src/user-guide/installation.md ]] && anchor=1
      if [[ "$v" != "$msrv" ]]; then
        if [[ "$fix" -eq 1 ]]; then
          sed -i -E "${line}s/\\b${v//./\\.}\\b/${msrv}/g" "$f"
          echo "fixed $f:$line: Rust $v -> $msrv"
          fixed=$((fixed + 1))
        else
          echo "$f:$line: says Rust $v, Cargo.toml rust-version is $msrv"
          bad=1
        fi
      fi
    done < <(grep -oE '\b1\.[0-9]{2,}\b' <<<"$text" || true)
  done < <(grep -niE '\brust' "$f" | grep -E '\b1\.[0-9]{2,}\b' || true)
done

if [[ "$anchor" -eq 0 ]]; then
  echo "docs/src/user-guide/installation.md no longer states a Rust version (expected 'Rust $msrv+')"
  bad=1
fi

if [[ "$bad" -ne 0 ]]; then
  echo "Fix with: bash scripts/check-msrv-docs.sh --fix (or update the lines above to Rust $msrv by hand)." >&2
  exit 1
fi

if [[ "$fixed" -gt 0 ]]; then
  echo "Updated $fixed mention(s) to Rust $msrv; review with git diff and commit."
  exit 0
fi

echo "MSRV docs OK: $checked mention(s) of Rust $msrv across ${#files[@]} Markdown files."
