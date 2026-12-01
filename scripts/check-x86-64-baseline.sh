#!/usr/bin/env bash
#
# x86_64 Linux release baseline guard (#783).
#
# The prebuilt x86_64-unknown-linux-gnu binary must run on any x86-64 CPU.
# v1.15.1 and v1.16.0 did not: the ubuntu-26.04 runner's gcc defaults to
# BMI/AVX2, so the bundled SQLite (C code built by libsqlite3-sys through
# the cc crate) picked up instructions such as BLSR and the binary died
# with SIGILL on pre-Haswell CPUs (e.g. Ivy Bridge). release.yml pins the C
# baseline with CFLAGS/CXXFLAGS_x86_64_unknown_linux_gnu; this script checks
# that the pin is in effect, before and after the build.
#
# Usage:
#   scripts/check-x86-64-baseline.sh cc            # before building
#   scripts/check-x86-64-baseline.sh binary PATH   # after building
#
# `cc` compiles nothing: it asks the C compiler which CPU features it would
# assume with the same flags the cc crate passes, and fails if any of them
# is newer than the x86-64 baseline (SSE2).
#
# `binary` disassembles PATH and fails on BLSR, the instruction from the
# #783 crash report. No Rust code siggy ships emits it today (Rust targets
# plain x86-64, and runtime-dispatched code doesn't use it), so any hit
# means C code was compiled for a newer CPU. If a future dependency adds
# runtime-dispatched BLSR legitimately, check where it lives before
# loosening this.

set -euo pipefail

# Feature macros the compiler predefines only when it targets a CPU newer
# than baseline x86-64.
NEWER_THAN_BASELINE='__(SSE3|SSSE3|SSE4_1|SSE4_2|POPCNT|AVX|AVX2|AVX512F|BMI|BMI2|LZCNT|FMA|F16C|MOVBE)__'

check_cc() {
    local cc_bin="${CC_x86_64_unknown_linux_gnu:-${CC:-cc}}"
    # The cc crate passes these to the compiler for this target.
    local flags="${CFLAGS_x86_64_unknown_linux_gnu:-${CFLAGS:-}}"
    echo "C compiler: $cc_bin $flags"
    "$cc_bin" --version | head -1
    local found
    # shellcheck disable=SC2086 # flags are a space-separated list on purpose
    found=$(echo | "$cc_bin" $flags -dM -E - | grep -oE "$NEWER_THAN_BASELINE" | sort -u | tr '\n' ' ' || true)
    if [[ -n "$found" ]]; then
        echo "::error title=x86-64 baseline::the C compiler targets a CPU newer than x86-64 (predefines: $found). Set CFLAGS/CXXFLAGS_x86_64_unknown_linux_gnu to '-march=x86-64 -mtune=generic' (#783)."
        exit 1
    fi
    echo "OK: the C compiler targets baseline x86-64."
}

check_binary() {
    local bin="$1"
    [[ -f "$bin" ]] || { echo "no such file: $bin" >&2; exit 2; }
    local count
    count=$(objdump -d --no-show-raw-insn "$bin" | grep -cE '[[:space:]]blsr[[:space:]]' || true)
    if [[ "$count" -ne 0 ]]; then
        echo "::error title=x86-64 baseline::$bin contains $count BLSR instruction(s) (BMI1), which crash pre-Haswell CPUs with SIGILL (#783)."
        exit 1
    fi
    echo "OK: $bin has no BLSR instructions."
}

case "${1:-}" in
    cc) check_cc ;;
    binary) check_binary "${2:?usage: $0 binary PATH}" ;;
    *) echo "usage: $0 cc | binary PATH" >&2; exit 2 ;;
esac
