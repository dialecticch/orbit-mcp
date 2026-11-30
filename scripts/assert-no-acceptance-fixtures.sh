#!/usr/bin/env bash
# Asserts a shipped binary was NOT built with the test-only cargo feature
# `acceptance-fixtures`, which lets a loopback http fixture curator grant paid
# packages.
#
# Usage:
#   scripts/assert-no-acceptance-fixtures.sh <binary>...
#
# Each binary must exist, must not carry the marker string compiled in only
# under the feature (src/acceptance_fixtures.rs `MARKER`), and its `--version`
# must not name the feature. It fails closed: a missing `strings`, a binary
# that cannot run or does not identify itself is an error (exit 2). Same method
# as assert-readonly.sh: the bytes that ship are checked, not the build command.
set -euo pipefail

MARKER="ORBIT-ACCEPTANCE-FIXTURES-BUILD"
# The test-only reference override (src/acceptance_fixtures.rs
# REFERENCE_OVERRIDE_ENV): its reader is compiled into a fixtures build only.
REFERENCE_ENV="ORBIT_TEST_REFERENCE_RPCS"

[[ $# -ge 1 ]] || { echo "usage: $0 <binary>..."; exit 2; }

# Fail closed: without `strings` the marker check would read "no marker".
command -v strings > /dev/null || { echo "assert-no-acceptance-fixtures: 'strings' is not installed; cannot check, FAILING"; exit 2; }

scan="$(mktemp)"
trap 'rm -f "$scan"' EXIT
fail=0
for bin in "$@"; do
  [[ -f "$bin" ]] || { echo "binary not found: $bin"; exit 2; }
  [[ -x "$bin" ]] || { echo "not executable: $bin; cannot check, FAILING"; exit 2; }
  # The marker scan. `strings` writes to a file first, so a failure of
  # `strings` itself is an error, never "no marker" (and no pipe to SIGPIPE).
  if ! strings "$bin" > "$scan"; then
    echo "strings failed on $bin; cannot check, FAILING"
    exit 2
  fi
  [[ -s "$scan" ]] || { echo "strings found nothing in $bin; not a product binary? FAILING"; exit 2; }
  if grep -F "$REFERENCE_ENV" "$scan" > /dev/null; then
    echo "FORBIDDEN: $bin can read the test-only reference override ('$REFERENCE_ENV' present)"
    fail=1
    continue
  fi
  if grep -F "$MARKER" "$scan" > /dev/null; then
    echo "FORBIDDEN: $bin was built with the acceptance-fixtures feature (marker '$MARKER' present)"
    fail=1
    continue
  fi
  # Positive identification: the binary must run and name itself.
  if ! version_out="$("$bin" --version 2>/dev/null)"; then
    echo "$bin --version failed (cannot run it); cannot check, FAILING"
    exit 2
  fi
  if [[ "$version_out" != *"(Dialectic Orbit)"* ]]; then
    echo "$bin --version did not identify an Orbit binary: '$version_out'; FAILING"
    exit 2
  fi
  if [[ "$version_out" == *"acceptance-fixtures"* ]]; then
    echo "FORBIDDEN: $bin identifies as an acceptance-fixtures build: $version_out"
    fail=1
    continue
  fi
  echo "OK: no acceptance-fixtures in $bin ($version_out)"
done

if [[ "$fail" -ne 0 ]]; then
  echo "acceptance-fixtures assertion FAILED: a TEST build must never ship"
  exit 1
fi
