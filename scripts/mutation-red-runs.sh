#!/usr/bin/env bash
# Behavioural red-runs: reverts each of four fixes on top of the current tree,
# runs the test that owns the property and demands RED, then restores and
# demands GREEN. Output lands in the log dir, one file per mutation.
#
#   M1  loss-cap planner   -> e2e must fail at the composition ordering trap
#   M2  ordering gate      -> e2e's compose-before-mandate step must stop refusing
#   M3  NAV-unknown denial -> the corrupted-input case must stop denying increases
#   M4  exit-coverage      -> the no-withdraw case must stop being refused
#
# M1/M2 redden the fork-lane e2e; M3/M4 redden the acceptance cases that run on
# every PR. A red is a test failing because the rail is gone, not a compile error.
set -uo pipefail
# Every feature except the test-only acceptance-fixtures (never the all-features
# flag). Fails closed: no list, no run.
TEST_FEATURES="$("$(dirname "$0")/test-features.sh")"
[ -n "$TEST_FEATURES" ] || { echo "test-features.sh gave no feature list" >&2; exit 2; }

LOGS="${1:?usage: mutation-red-runs.sh <log-dir>}"
mkdir -p "$LOGS"
: "${ORBIT_E2E_INTEGRATIONS_DIR:?stage integrations first (scripts/stage-integrations.sh)}"

FILES=(src/onboard/setup_batch.rs src/tools/compose_tools.rs src/truth.rs src/compose/exit_coverage.rs)
restore() { git checkout -q -- "${FILES[@]}"; }
trap restore EXIT

fail=0

# A mutation that fails to apply is no test at all and must never be reported as
# one. This script does not `set -e`, so a failed python assert would otherwise
# run the owning test on an unmutated tree. Prove the tree changed first.
assert_mutated() { # <name> <file>
  local name="$1" file="$2"
  if git diff --quiet -- "$file"; then
    echo "✗ $name MUTATION NOT APPLIED — its anchor no longer matches $file."
    echo "    NOTHING WAS STUBBED, so the owning test proves nothing this run."
    echo "    This is NOT a failing test: fix the anchor in $0 to match the"
    echo "    current source. Whatever that test reports now is about an"
    echo "    unmutated tree."
    fail=1
    return 1
  fi
  return 0
}

run_expect_red() { # <name> <file> <testfile> <testname> <red-needle>
  local name="$1" mf="$2" tf="$3" tn="$4" needle="$5"
  assert_mutated "$name" "$mf" || { restore; return; }
  echo "── $name: expecting RED ──"
  cargo test --features "$TEST_FEATURES" --test "$tf" "$tn" -- --ignored --nocapture \
    > "$LOGS/$name.log" 2>&1
  if grep -q "test result: ok" "$LOGS/$name.log"; then
    echo "✗ $name STAYED GREEN with the rail stubbed — the gate is decoration"
    fail=1
  elif grep -q "$needle" "$LOGS/$name.log"; then
    echo "✓ $name RED at the expected case:"
    grep -m1 -B1 -A3 "$needle" "$LOGS/$name.log" | sed 's/^/    /'
  else
    echo "? $name red, but not at the expected case — inspect $LOGS/$name.log"
    grep -m1 -A3 'panicked' "$LOGS/$name.log" | sed 's/^/    /'
    fail=1
  fi
  restore
}

# ── M1: stub the loss-cap planner ───────────────────────────────────────────
python3 - <<'PY'
s=open('src/onboard/setup_batch.rs').read()
old='.filter(|(r, s)| missing(s) && matches!(r, Requirement::PositionLossCap { .. }))'
assert old in s, "M1 anchor"
s=s.replace(old,'.filter(|(_r, _s)| false) // MUTATION M1: planner stubbed',1)
open('src/onboard/setup_batch.rs','w').write(s)
PY
run_expect_red "M1-losscap-planner" src/onboard/setup_batch.rs e2e_onboarding two_chain "ORDERING TRAP\|max_value_loss_exceeded\|POSITIVE compose (mainnet) refused"

# ── M2: stub the ordering gate ──────────────────────────────────────────────
python3 - <<'PY'
s=open('src/tools/compose_tools.rs').read()
old='''                if let Err(refusal) = crate::onboarding::require(
                    &status,
                    crate::onboarding::Stage::MandateDrafted,
                    "compose_root",
                ) {'''
assert old in s, "M2 anchor"
s=s.replace(old,'''                let _ = &status; // MUTATION M2: ordering gate stubbed
                if let Err(refusal) = Ok::<(), String>(()) {''',1)
open('src/tools/compose_tools.rs','w').write(s)
PY
# With the gate stubbed, the test goes red at either of the gate's own assertions
# ("succeeded" panic or "the refusal must NAME the missing stage").
run_expect_red "M2-ordering-gate" src/tools/compose_tools.rs e2e_onboarding two_chain "U4 REGRESSION\|succeeded with NO mandate\|the refusal must NAME the missing stage"

# ── M3: stub the NAV-unknown denial ─────────────────────────────────────────
python3 - <<'PY'
s=open('src/truth.rs').read()
old='''        ExposureDirection::Increase => Some(format!('''
assert old in s, "M3 anchor"
s=s.replace(old,'''        ExposureDirection::Increase if false => Some(format!(''',1)
s=s.replace('''        // Never blocked. This is the design's most load-bearing property.
        ExposureDirection::Decrease | ExposureDirection::Neutral => None,''',
'''        // MUTATION M3: increases no longer denied on unknown NAV.
        _ => None,''',1)
open('src/truth.rs','w').write(s)
PY
if assert_mutated "M3-nav-unknown" src/truth.rs; then
  echo "── M3: expecting RED (PR-tier §5.4 case) ──"
  cargo test --features "$TEST_FEATURES" --test onboarding_acceptance corrupted_data_denies_increases_and_never_exits \
    > "$LOGS/M3-nav-unknown.log" 2>&1
  if grep -q "test result: ok" "$LOGS/M3-nav-unknown.log"; then
    echo "✗ M3 STAYED GREEN with the rail stubbed — the gate is decoration"; fail=1
  else
    echo "✓ M3 RED:"; grep -m1 -A3 'panicked' "$LOGS/M3-nav-unknown.log" | sed 's/^/    /'
  fi
fi
restore

# ── M4: stub exit coverage ──────────────────────────────────────────────────
python3 - <<'PY'
# Anchored on the function name and its opening brace, not its full signature,
# so ordinary refactors of the parameters or return type do not detach it.
p='src/compose/exit_coverage.rs'
s=open(p).read()
i=s.find("pub fn exit_gaps_over")
assert i!=-1, "M4 anchor: `exit_gaps_over` is gone — find what replaced it"
brace=s.find("{\n", i)
assert brace!=-1, "M4 anchor: no opening brace after `exit_gaps_over`"
cut=brace+2
s=s[:cut] + '''    if true {
        // MUTATION M4: exit coverage stubbed — no gaps, so nothing refuses.
        return ExitCoverage::default();
    }
''' + s[cut:]
open(p,'w').write(s)
PY
if assert_mutated "M4-exit-coverage" src/compose/exit_coverage.rs; then
  echo "── M4: expecting RED (PR-tier §5.4 case) ──"
  cargo test --features "$TEST_FEATURES" --test onboarding_acceptance a_position_without_an_exit_refuses_composition \
    > "$LOGS/M4-exit-coverage.log" 2>&1
  if grep -q "test result: ok" "$LOGS/M4-exit-coverage.log"; then
    echo "✗ M4 STAYED GREEN with the rail stubbed — the gate is decoration"; fail=1
  else
    echo "✓ M4 RED:"; grep -m1 -A3 'panicked' "$LOGS/M4-exit-coverage.log" | sed 's/^/    /'
  fi
fi
restore

# ── GREEN restored ──────────────────────────────────────────────────────────
echo "── restored tree: the owning tests must be GREEN again ──"
# One filter only: cargo accepts a single positional TESTNAME.
cargo test --features "$TEST_FEATURES" --test onboarding_acceptance \
  > "$LOGS/restored-green.log" 2>&1
grep -q "test result: ok" "$LOGS/restored-green.log" && echo "✓ acceptance green" || { echo "✗ restore broken"; fail=1; }

if [ "$fail" -ne 0 ]; then
  echo "MUTATION SUITE: FAILURES — see $LOGS"; exit 1
fi
echo "MUTATION SUITE: all four rails proved load-bearing (logs in $LOGS)"
