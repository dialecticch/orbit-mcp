#!/usr/bin/env bash
# Local checks, ordered by cost. CI is the authority.
#
#   scripts/gates.sh cheap      fmt + skills_guard                     seconds (warm target/)
#   scripts/gates.sh            fmt + skills_guard + check(lib, both sets) + test(lib) + isolation + clippy x2 (-D warnings)
#   scripts/gates.sh all        + all test targets, BOTH feature sets ~20-25 min
#                                 (+ a warnings scan on both, CI's
#                                 -D warnings without the RUSTFLAGS fork)
#   scripts/gates.sh strict     + both clippy variants + readonly      ~50 min
#
# The default is small because ci.yml already runs the full set on every PR
# (fmt, clippy, the test suites in both build variants, the findings suite,
# assert-readonly-binary and owner-page).
#
# This script sets no RUSTFLAGS, and neither should you when working in this
# repo: RUSTFLAGS is part of cargo's fingerprint, so alternating
# `RUSTFLAGS="-D warnings"` with a bare `cargo check` builds two complete
# graphs that cargo never garbage-collects. Use `strict` for `-D warnings`
# locally; recover a bloated tree with `cargo clean`.
#
# Redirect to a file rather than piping: `gates.sh | tail` buffers everything
# until exit.

set -euo pipefail
# Every feature except the test-only acceptance-fixtures (never the
# all-features flag). Assigned on its own line so a failure stops the script.
TEST_FEATURES="$("$(dirname "$0")/test-features.sh")"
cd "$(dirname "$0")/.."

MODE="${1:-quick}"
FAILED=()
STARTED_AT=$(date +%s)

run() { # run <name> <cmd...>
    local name="$1"
    shift
    printf '\n\033[1m── %s\033[0m\n' "$name"
    local started
    started=$(date +%s)
    if "$@"; then
        printf '\033[32m✓ %s\033[0m (%ss)\n' "$name" "$(($(date +%s) - started))"
    else
        printf '\033[31m✗ %s — exit %d\033[0m (%ss)\n' \
            "$name" "$?" "$(($(date +%s) - started))"
        FAILED+=("$name")
    fi
}

# Both feature sets are checked because local cargo runs default features, and
# breakage only the read-only set exhibits (a write-gated item used from ungated
# code, rustc `unused` warnings) otherwise reaches CI. CI enforces warnings via
# RUSTFLAGS="-D warnings", which must not be set locally (it forks the build
# cache), so warnings are scanned from cargo's output instead; cargo replays
# cached warnings on re-checks.
check_warnings() { # check_warnings <name> <cargo subcommand+args...>
    local name="$1"
    shift
    printf '\n\033[1m── %s\033[0m\n' "$name"
    local started out warns
    started=$(date +%s)
    if ! out="$(cargo "$@" 2>&1)"; then
        printf '%s\n' "$out" | tail -20
        printf '\033[31m✗ %s — exit %d\033[0m (%ss)\n' \
            "$name" "$?" "$(($(date +%s) - started))"
        FAILED+=("$name")
        return
    fi
    # The dependency future-incompat NOTE is upstream's, not ours.
    warns="$(printf '%s\n' "$out" | grep -E '^warning' \
        | grep -v 'rejected by a future version' || true)"
    if [ -n "$warns" ]; then
        printf '%s\n' "$out" | grep -B1 -A6 '^warning' | head -40
        printf '\033[31m✗ %s — warnings above become ERRORS in CI (-D warnings)\033[0m (%ss)\n' \
            "$name" "$(($(date +%s) - started))"
        FAILED+=("$name")
    else
        printf '\033[32m✓ %s\033[0m (%ss)\n' "$name" "$(($(date +%s) - started))"
    fi
}

run "fmt" cargo fmt --all --check

case "$MODE" in
  cheap)
    # The two checks that are seconds: rustfmt, and the skill markdown guards
    # (including write-only tool names leaking onto the read-only skill surface).
    run "skills_guard" cargo test --test skills_guard -- --test-threads=1
    ;;
  quick)
    run "skills_guard" cargo test --test skills_guard -- --test-threads=1
    # --lib only: skips linking the integration binaries, which is where the
    # wall clock goes.
    run "check (lib)" cargo check --features "$TEST_FEATURES" --lib
    # The read-only feature set is checked too, `--tests` included: a write-gated
    # item used from an ungated module or test module compiles under `--lib`
    # alone but not in the read-only test binary.
    run "check (lib+tests, read-only)" cargo check --no-default-features --lib --tests
    run "test (lib)"  cargo test  --features "$TEST_FEATURES" --lib
    # The lib suite again under a scratch HOME (CI's own step): a lib test that
    # resolves a path through the process-global `state_dir()` would otherwise
    # touch the developer's real ~/.orbit. Cheap: the binary is already built.
    run "state-dir isolation (lib)" scripts/state-dir-isolation.sh
    # The CI gate commands verbatim (ci.yml fmt-clippy job), exit codes read
    # directly. `-D warnings` here is a clippy arg, not RUSTFLAGS, so it does not
    # fork the build cache.
    run "clippy (all-features, -D warnings)" \
        cargo clippy --all-targets --features "$TEST_FEATURES" -- -D warnings
    run "clippy (read-only, -D warnings)" \
        cargo clippy --all-targets --no-default-features -p orbit-mcp -- -D warnings
    ;;
  all)
    # Both feature sets, warnings surfaced; clippy-only lints stay in `strict`.
    check_warnings "check + warnings (all-features)" \
        check --features "$TEST_FEATURES" --all-targets
    check_warnings "check + warnings (no-default-features)" \
        check --no-default-features -p orbit-mcp --all-targets
    run "test (all)"       cargo test --all --locked
    run "test (read-only)" cargo test -p orbit-mcp --all-targets --no-default-features
    ;;
  strict)
    run "check (all targets)" cargo check --features "$TEST_FEATURES" --all-targets
    run "clippy (all-features)" \
        cargo clippy --all-targets --features "$TEST_FEATURES" -- -D warnings
    run "clippy (no-default-features)" \
        cargo clippy --all-targets --no-default-features -p orbit-mcp -- -D warnings
    run "test (all)"       cargo test --all --locked
    run "test (read-only)" cargo test -p orbit-mcp --all-targets --no-default-features
    run "assert-readonly"  ./scripts/assert-readonly.sh
    ;;
  *)
    echo "usage: gates.sh [cheap|quick|all|strict]" >&2
    exit 2
    ;;
esac

printf '\n'
if [ ${#FAILED[@]} -eq 0 ]; then
    printf '\033[32m%s gates pass\033[0m (%ss)' "$MODE" "$(($(date +%s) - STARTED_AT))"
    case "$MODE" in
      cheap) printf ' — fmt + skills_guard; rust clippy stays in quick/CI\n' ;;
      quick) printf ' — lib only; CI owns the integration targets\n' ;;
      all)   printf ' — both feature sets covered; clippy-only lints stay in strict/CI\n' ;;
      strict) printf ' — everything CI runs\n' ;;
    esac
    exit 0
fi
printf '\033[31mFAILED: %s\033[0m\n' "${FAILED[*]}"
exit 1
