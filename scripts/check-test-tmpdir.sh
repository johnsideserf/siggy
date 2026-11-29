#!/usr/bin/env bash
#
# Temp-dir leak guard (#761).
#
# Runs `cargo test` with a fresh, empty temp dir and fails if the run leaves
# anything behind in it. Test helpers used to `std::mem::forget` their
# tempdirs, which left ~550 dirs in $TMPDIR per run (fixed in #765). Tests
# that need a dir for the whole test should use
# `crate::test_support::test_tempdir()`; plain `tempfile::tempdir()` guards
# are fine as long as they are dropped.
#
# Usage: bash scripts/check-test-tmpdir.sh [extra cargo test args...]
#   e.g. bash scripts/check-test-tmpdir.sh --no-default-features --features native-backend
#
# Build first with the normal temp dir, so only the test run itself is
# measured (compilers and linkers use the temp dir too).
set -euo pipefail

cargo test --locked --no-run "$@"

dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT

# Windows (Git Bash): hand native programs a Windows path. std::env::temp_dir
# reads TMP/TEMP there and TMPDIR on Unix, so set all three.
native_dir=$dir
if command -v cygpath >/dev/null 2>&1; then
  native_dir=$(cygpath -m "$dir")
fi

# SIGGY_TEST_EXPECT_TMPDIR lets a unit test (test_support.rs) fail if the
# tests don't actually see this dir, so the guard can't pass vacuously.
TMPDIR=$native_dir TMP=$native_dir TEMP=$native_dir SIGGY_TEST_EXPECT_TMPDIR=$native_dir \
  cargo test --locked "$@"

leftover=$(find "$dir" -mindepth 1 -maxdepth 1 | wc -l | tr -d ' ')
if [ "$leftover" -ne 0 ]; then
  echo "::error title=Test temp-dir leak::cargo test left $leftover entries in a fresh temp dir (#761). Use test_support::test_tempdir() or keep the TempDir guard alive instead of leaking it."
  echo "First entries (with their contents):"
  # `|| true`: head closing the pipe early must not end the script (pipefail).
  find "$dir" -mindepth 1 -maxdepth 2 | head -20 || true
  exit 1
fi
echo "Temp-dir leak guard: cargo test left the temp dir empty."
