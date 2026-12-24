#!/usr/bin/env bash
# Run a filtered test command and require that at least one test really ran.
#
#   scripts/must-run.sh <command> [args...]
#
# A libtest filter that matches nothing runs 0 tests and exits 0, so a renamed
# or deleted test would leave its CI step green.
set -uo pipefail

[ "$#" -gt 0 ] || { echo "usage: must-run.sh <command> [args...]" >&2; exit 2; }
log="$(mktemp)"
trap 'rm -f "$log"' EXIT

# To a file, not a pipe: an anvil a test leaves behind would hold a pipe open.
rc=0
"$@" > "$log" 2>&1 || rc=$?
cat "$log"
[ "$rc" -eq 0 ] || exit "$rc"
if ! grep -Eq '^test result: ok\. [1-9][0-9]* passed' "$log"; then
  echo "::error::no test ran: the filter in this step matches nothing ($*)" >&2
  exit 1
fi
