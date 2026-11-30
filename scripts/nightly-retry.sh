#!/usr/bin/env bash
# Run one nightly step; retry it once only when it failed on a network error.
# Records the outcome class for the report job:
#   pass     passed first time
#   flaky    failed on a network error, passed on the retry (warning)
#   network  failed twice, the last failure on a network error
#   test     failed for any other reason (an assertion, a build error)
#
#   scripts/nightly-retry.sh <name> -- <command> [args...]
#
# The class lands in $NIGHTLY_CLASS_DIR/<name>.class (default
# $RUNNER_TEMP/nightly-class) and the last attempt's output in <name>.log.
# A test failure is never retried: only infrastructure gets a second chance,
# judged on the failure section alone, never on log noise.
set -uo pipefail

name="${1:?usage: nightly-retry.sh <name> -- <command...>}"
shift
[ "${1:-}" = "--" ] && shift
[ "$#" -gt 0 ] || { echo "nightly-retry.sh: no command" >&2; exit 2; }

dir="${NIGHTLY_CLASS_DIR:-${RUNNER_TEMP:-/tmp}/nightly-class}"
mkdir -p "$dir"
safe_name="${name//[^A-Za-z0-9_.-]/_}"
log="$dir/$safe_name.log"
class="$dir/$safe_name.class"
summary="${GITHUB_STEP_SUMMARY:-/dev/null}"

# Network signatures seen from public RPCs, aggregators and anvil fork sources.
NET='HTTP error 429|status: 429|Too Many Requests|rate limit exceeded|rate limited|timeout after [0-9]+s|operation timed out|error sending request|connection reset|Connection refused|502 Bad Gateway|503 Service Unavailable|504 Gateway|Gateway Time-?out|dns error|failed to lookup address|Fork Error: Transport'

# An attempt is bounded and nothing it leaves behind can hold the step open: a
# fork test's orphaned anvil keeps a `| tee` pipe open, so the command writes to
# the log file, a `tail` streams it, the command runs in its own process group,
# and whatever remains in that group at exit (or at NIGHTLY_STEP_TIMEOUT_S) is killed.
STEP_TIMEOUT_S="${NIGHTLY_STEP_TIMEOUT_S:-1800}"
attempt() {
  : > "$log"
  set -m # background jobs get their own process group (pgid = pid)
  "$@" > "$log" 2>&1 &
  local pid=$! rc=0 waited=0
  set +m
  tail -n +1 -f "$log" 2>/dev/null &
  local tailpid=$!
  while kill -0 "$pid" 2>/dev/null; do
    if [ "$waited" -ge "$STEP_TIMEOUT_S" ]; then
      echo "NIGHTLY TIMEOUT: $name still running after ${STEP_TIMEOUT_S}s; stopped" >> "$log"
      kill -TERM -- "-$pid" 2>/dev/null
      sleep 2
      kill -KILL -- "-$pid" 2>/dev/null
      break
    fi
    sleep 1
    waited=$((waited + 1))
  done
  wait "$pid"
  rc=$?
  # Orphans of the command (anvil children of an aborted test binary).
  kill -KILL -- "-$pid" 2>/dev/null
  sleep 1
  kill "$tailpid" 2>/dev/null
  wait "$tailpid" 2>/dev/null
  return "$rc"
}

timed_out() { grep -q '^NIGHTLY TIMEOUT:' "$log"; }

# The failure section only, never the whole log: under --nocapture the log
# also carries tracing noise (failover, fork transport, probe refusals) that
# says nothing about WHY the test failed. A test's section is each
# `panicked at` line plus the message lines after it; a step without a panic
# contributes its error lines.
failure_section() {
  if grep -q 'panicked at' "$log"; then
    awk '/panicked at/ {n=8} n>0 {print; n--}' "$log"
  else
    grep -E '^(error|Error)(\[|:)|::error' "$log" | tail -5
  fi
}

# Network-shaped means: the failure section names a network error AND is not
# an assertion. An assertion whose message quotes RPC text is still a test
# failure; it is never retried.
network_shaped() {
  local section
  section=$(failure_section)
  [ -n "$section" ] || return 1
  printf '%s\n' "$section" | grep -Eqi "$NET" || return 1
  ! printf '%s\n' "$section" | grep -Eq 'assertion (`[^`]*` )?failed|assertion failed'
}

if attempt "$@"; then
  echo pass > "$class"
  exit 0
fi
if timed_out; then
  echo test > "$class"
  echo "::error::$name timed out after ${STEP_TIMEOUT_S}s (not retried): still running with no result. A stalled or throttled RPC is the usual cause; its last output is above."
  echo "TIMED OUT after ${STEP_TIMEOUT_S}s: $name" >> "$summary"
  exit 1
fi
if ! network_shaped; then
  echo test > "$class"
  echo "::error::$name failed (test failure, not retried)"
  exit 1
fi
echo "::warning::$name failed on a network error; retrying once"
if attempt "$@"; then
  echo flaky > "$class"
  echo "::warning::FLAKY: $name passed on retry after a network error"
  echo "FLAKY (passed on retry after a network error): $name" >> "$summary"
  exit 0
fi
if network_shaped; then
  echo network > "$class"
  echo "::error::$name failed twice on network errors"
else
  echo test > "$class"
  echo "::error::$name failed on retry for a non-network reason"
fi
exit 1
