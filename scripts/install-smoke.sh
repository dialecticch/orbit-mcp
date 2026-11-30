#!/usr/bin/env bash
# Install smoke: prove the documented first command works from an installed
# package, not just from a build tree. The e2e gate drives `cli::call_tool`
# in-process and never installs the formula or invokes a shipped binary; this
# tests the product.
#
#   brew install <formula pointed at this tarball>
#     -> `orbit-mcp --help` lists onboarding + tool dispatch
#     -> `orbit-mcp onboard` with no config says exactly what to run first
#     -> `orbit-mcp onboard` with a config reaches real onboarding status output
#
# Offline as in release-smoke.sh: dead-port RPC, fork probe off, no foundry.
# Homebrew is required; the script fails loudly where brew is absent.
#
#     ./scripts/install-smoke.sh dist/orbit-mcp-aarch64-apple-darwin.tar.xz \
#                                packaging/homebrew/orbit-mcp.rb
set -euo pipefail

# This script's own directory, so the prompt driver and its answer map are
# found no matter where the caller runs it from (resolved from $0, not the cwd).
REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

TARBALL="${1:?usage: install-smoke.sh <tarball.tar.xz> <formula.rb>}"
FORMULA="${2:?usage: install-smoke.sh <tarball.tar.xz> <formula.rb>}"
command -v brew >/dev/null || {
  echo "install-smoke: Homebrew is required (this is a macOS packaging test)" >&2
  exit 2
}

export HOMEBREW_NO_AUTO_UPDATE=1 HOMEBREW_NO_ENV_HINTS=1
# This gate exercises both available surface choices on a declared local host.
# Managed-VM chat-only behavior has a separate subprocess regression.
export ORBIT_ONBOARDING_CAPABILITIES='{"owner_browser":"local","reason":"Explicit local-browser fixture for the surface-choice smoke"}'

TARBALL="$(cd "$(dirname "$TARBALL")" && pwd)/$(basename "$TARBALL")"
# The formula file's name must match its class (OrbitMcp -> orbit-mcp.rb), so
# derive the install name from the class, not from the input's basename.
NAME="$(sed -nE 's/^class ([A-Za-z0-9]+) < Formula/\1/p' "$FORMULA" \
        | sed -E 's/([a-z0-9])([A-Z])/\1-\2/g' | tr '[:upper:]' '[:lower:]')"
[ -n "$NAME" ] || { echo "install-smoke: no Formula class found in $FORMULA" >&2; exit 2; }
# Homebrew refuses loose formula files ("formulae must be in a tap"), so the
# rewritten formula goes into a throwaway LOCAL tap. Nothing is fetched from
# or pushed to any remote — the tap is a directory on this machine.
TAP="orbit-smoke/local"
SMOKE="$(mktemp -d)"
cleanup() {
  [ -n "${TRUSTED:-}" ] && brew untrust --formula "$TAP/$NAME" >/dev/null 2>&1 || true
  brew uninstall --force "$NAME" >/dev/null 2>&1 || true
  brew untap --force "$TAP" >/dev/null 2>&1 || true
  rm -rf "$SMOKE"
}
trap cleanup EXIT

# The in-repo formula carries the last release's version and a placeholder
# checksum (sync-tap.sh fills both at publish). Point a copy at this tarball.
SHA="$(shasum -a 256 "$TARBALL" | awk '{print $1}')"
brew untap --force "$TAP" >/dev/null 2>&1 || true
brew tap-new --no-git "$TAP" >/dev/null
TAPDIR="$(brew --repository "$TAP")"
# Indentation-agnostic anchors: capture the indent and put it back. A no-match
# is silent (sed exits 0 having changed nothing, and the smoke would install the
# published url), so the rewrite is verified below.
# The version lives in the url. A file:// url carries none, so the local copy
# names it explicitly; the published formula never does.
VERSION="$(sed -nE 's|^ *url ".*/releases/download/v([^/"]+)/.*|\1|p' "$FORMULA" | head -1)"
[ -n "$VERSION" ] || { echo "install-smoke: no version in the formula url" >&2; exit 2; }
point_at_tarball() {
  awk -v t="$TARBALL" -v s="$SHA" -v v="$VERSION" '
    /^ *url "/    { match($0, /^ */); i = substr($0, 1, RLENGTH); print i "url \"file://" t "\""; print i "version \"" v "\""; next }
    /^ *sha256 "/ { match($0, /^ */); i = substr($0, 1, RLENGTH); print i "sha256 \"" s "\""; next }
    { print }' "$1" > "$2"
}
point_at_tarball "$FORMULA" "$TAPDIR/Formula/${NAME}.rb"
REWRITTEN="$TAPDIR/Formula/${NAME}.rb"
grep -q "url \"file://${TARBALL}\"" "$REWRITTEN" || {
  echo "install-smoke: the url rewrite did not match — this smoke would have tested the" >&2
  echo "  PUBLISHED artifact, not the one just built. Formula url lines:" >&2
  grep -n 'url "' "$REWRITTEN" >&2
  exit 2
}
grep -q "sha256 \"${SHA}\"" "$REWRITTEN" || {
  echo "install-smoke: the sha256 rewrite did not match — brew would check the built" >&2
  echo "  tarball against a checksum belonging to a different artifact." >&2
  grep -n 'sha256 "' "$REWRITTEN" >&2
  exit 2
}

# The sibling formula goes into the tap too, verbatim, as on the published tap.
# If a formula ever makes Homebrew load its sibling (a `conflicts_with`), a
# Homebrew with tap trust refuses this install ("Refusing to load formula
# …/<sibling> from untrusted tap"). The sibling is never downloaded, so its
# placeholder checksum does not matter.
case "$NAME" in
  orbit-mcp) SIBLING=orbit-mcp-readonly ;;
  orbit-mcp-readonly) SIBLING=orbit-mcp ;;
  *) SIBLING="" ;;
esac
if [ -n "$SIBLING" ] && [ -f "$(dirname "$FORMULA")/${SIBLING}.rb" ]; then
  cp "$(dirname "$FORMULA")/${SIBLING}.rb" "$TAPDIR/Formula/${SIBLING}.rb"
fi
# The documented commands, as a person runs them on a Homebrew with tap
# trust: trust the ONE formula being installed, then install it. Older
# Homebrew has no `trust`; the documented note says to skip that line.
if brew trust --help >/dev/null 2>&1; then
  brew trust --formula "$TAP/$NAME" >/dev/null
  TRUSTED=1
  echo "install-smoke: exercising the documented trust line on a Homebrew with tap trust"
fi

# The committed formula passes the strict style audit (offline). After the
# trust block, since a Homebrew with tap trust refuses to load an untrusted
# tap's formula, audit included. The audit sees the formula as committed, so
# the rewritten copy is set aside and put back for the install.
cp "$TAPDIR/Formula/${NAME}.rb" "$SMOKE/rewritten.rb"
cp "$FORMULA" "$TAPDIR/Formula/${NAME}.rb"
brew audit --strict --formula "$TAP/$NAME"
cp "$SMOKE/rewritten.rb" "$TAPDIR/Formula/${NAME}.rb"

brew uninstall --force "$NAME" >/dev/null 2>&1 || true
brew install "$TAP/$NAME"
BIN="$(brew --prefix)/bin"
[ -x "$BIN/orbit-mcp" ] || { echo "install-smoke: no \`orbit-mcp\` in $BIN after install" >&2; exit 1; }
if "$BIN/orbit-mcp" --version | grep -q '\[read-write\]'; then
  [ -x "$BIN/orbit-base-anvil" ] || {
    echo "install-smoke: the write package did not install its Base backend" >&2
    exit 1
  }
  "$BIN/orbit-base-anvil" --help > "$SMOKE/base-help"
  grep -q -- '--base' "$SMOKE/base-help" || {
    echo "install-smoke: the bundled backend cannot execute Base-native tokens" >&2
    exit 1
  }
fi

echo "── install-smoke 1/3: --help lists the entry point and tool dispatch ──"
HELP_OUT="$("$BIN/orbit-mcp" --help)"
grep -q "orbit-mcp onboard" <<<"$HELP_OUT"
grep -q "<tool>" <<<"$HELP_OUT"

# Isolated home/config for the onboard runs ONLY — brew keeps the real HOME.
FAKEHOME="$SMOKE/home"
mkdir -p "$FAKEHOME" "$SMOKE/xdg"
# The install already has an access code recorded (the same seed the guidance
# guard uses), since the walk is about the questions after it.
mkdir -p "$SMOKE/state"
printf '%s' '{"code": "ORB-TEST-0000", "asked_by_curator": false, "recorded_unix": 0}' > "$SMOKE/state/access-code.json"
# Orbit's Terms are already accepted. One seed, shared with the guidance guard
# and the tests; tests/install_smoke_answers.rs checks it against the Terms
# this build shows.
cp "$REPO/scripts/smoke-terms-acceptance.json" "$SMOKE/state/terms-acceptance.json"

echo "── install-smoke 2/3: zero → state machine, following ONLY printed commands ──"
# From a clean prefix, following only what the product prints (and answering
# its questions) must reach a rendered state machine without editing any file
# by hand. The answers below are the things nobody can derive: wizard vs chat.
# The walk then writes the starter (`[safes.my-safe]` on base). Offline, probes
# degrade to honest notes, never a blocked walk.
#
# Answered by question, not by position: `answer-prompts.py` reads what the
# product prints and replies from the named map in `smoke-onboard-answers.json`.
# An unmatched prompt and an unused entry both fail by name with exit 9.
# `tests/install_smoke_answers.rs` drives the same file on every PR.
command -v python3 >/dev/null || {
  echo "install-smoke: python3 is required to drive the onboarding prompts" >&2
  exit 1
}
ANSWERS="$REPO/scripts/smoke-onboard-answers.json"
# What the walk may exit with comes from the same file that says what it may be
# asked: one producer, three readers.
ACCEPTED_RC="$(python3 -c \
  'import json,sys; print(" ".join(str(c) for c in json.load(open(sys.argv[1]))["accepted_exit_codes"]))' \
  "$ANSWERS")"
[ -n "$ACCEPTED_RC" ] || {
  echo "install-smoke: the answer map lists no accepted exit codes — every outcome" >&2
  echo "  would then be a failure, which is a broken check, not a strict one." >&2
  exit 2
}
accept_rc() {
  for c in $ACCEPTED_RC; do [ "$1" = "$c" ] && return 0; done
  return 1
}
set +e
BOOT="$(env HOME="$FAKEHOME" XDG_CONFIG_HOME="$SMOKE/xdg" ORBIT_STATE_DIR="$SMOKE/state" \
  python3 "$REPO/scripts/answer-prompts.py" "$ANSWERS" \
  -- "$BIN/orbit-mcp" onboard 2>&1)"
RC=$?
set -e
# 9 is the driver's own "the answers are stale", never the product's.
if [ "$RC" = "9" ]; then
  echo "install-smoke: THE ONBOARDING ANSWER MAP IS STALE — this is a harness failure," >&2
  echo "  not an onboarding failure. Fix scripts/smoke-onboard-answers.json; do NOT" >&2
  echo "  change the product to match it. The driver's diagnosis:" >&2
  echo "$BOOT" >&2
  exit 1
fi
if ! grep -q "Orbit onboarding" <<<"$BOOT"; then
  echo "install-smoke: zero-config onboard did not reach the state machine (rc=$RC):" >&2
  echo "$BOOT" >&2
  exit 1
fi
accept_rc "$RC" || {
  echo "install-smoke: onboard exited $RC (the answer map accepts: $ACCEPTED_RC):" >&2
  echo "$BOOT" >&2
  exit 1
}
CFG="$SMOKE/xdg/orbit/config.toml"
[ -f "$CFG" ] || {
  echo "install-smoke: onboard rendered a state machine but wrote no config" >&2
  exit 1
}
# The starter is one Base placeholder with exactly one default_context.
grep -q '\[safes\.my-safe\]' "$CFG" || {
  echo "install-smoke: starter did not write [safes.my-safe]:" >&2
  cat "$CFG" >&2
  exit 1
}
DEFAULTS="$(grep -c '^default_context = true' "$CFG" || true)"
[ "$DEFAULTS" = "1" ] || {
  echo "install-smoke: expected exactly one default_context, got $DEFAULTS" >&2
  exit 1
}

echo "── install-smoke 3/3: the written config persists — onboard resumes without questions ──"
set +e
STATUS="$(env HOME="$FAKEHOME" XDG_CONFIG_HOME="$SMOKE/xdg" ORBIT_STATE_DIR="$SMOKE/state" "$BIN/orbit-mcp" onboard </dev/null 2>&1)"
RC=$?
set -e
if ! grep -q "Orbit onboarding" <<<"$STATUS"; then
  echo "install-smoke: onboard did not resume from the config it wrote (rc=$RC):" >&2
  echo "$STATUS" >&2
  exit 1
fi
accept_rc "$RC" || {
  echo "install-smoke: onboard exited $RC (the answer map accepts: $ACCEPTED_RC):" >&2
  echo "$STATUS" >&2
  exit 1
}

# With this build installed, installing the other build must stop and say how
# to switch. Its url points at this same tarball, so the refusal (which runs in
# `install`, before anything is linked) is what fails, not a download.
if [ -n "$SIBLING" ] && [ -f "$TAPDIR/Formula/${SIBLING}.rb" ]; then
  echo "── install-smoke: installing the other build over this one is refused ──"
  point_at_tarball "$TAPDIR/Formula/${SIBLING}.rb" "$SMOKE/sibling.rb"
  mv "$SMOKE/sibling.rb" "$TAPDIR/Formula/${SIBLING}.rb"
  [ -n "${TRUSTED:-}" ] && brew trust --formula "$TAP/$SIBLING" >/dev/null
  set +e
  SWITCH="$(brew install "$TAP/$SIBLING" 2>&1)"
  SWITCH_RC=$?
  set -e
  [ -n "${TRUSTED:-}" ] && brew untrust --formula "$TAP/$SIBLING" >/dev/null 2>&1
  brew uninstall --force "$SIBLING" >/dev/null 2>&1 || true
  if [ "$SWITCH_RC" -eq 0 ] || ! grep -q "brew uninstall $NAME" <<<"$SWITCH"; then
    echo "install-smoke: installing $SIBLING over $NAME did not stop with the switch instruction (rc=$SWITCH_RC):" >&2
    echo "$SWITCH" >&2
    exit 1
  fi
fi

echo "install-smoke OK: clean prefix → printed commands only → rendered state machine, no hand-editing"
