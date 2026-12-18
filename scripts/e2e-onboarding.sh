#!/usr/bin/env bash
# Owner-page onboarding end to end: real Chromium, the real orbit-mcp binary
# (an acceptance-fixtures TEST build), anvil forks of Base / Ethereum /
# HyperEVM, the fixture curator and an injected test wallet. See e2e/README.md.
#
#   ORBIT_E2E_RPC_BASE=<archive RPC> ORBIT_E2E_RPC_MAINNET=<archive RPC> \
#     scripts/e2e-onboarding.sh [playwright args, e.g. -g "first setup"]
#
# Flows whose network has no RPC variable skip with the reason. HyperEVM's own
# public endpoint is the default for ORBIT_E2E_RPC_HYPEREVM.
#
# It builds orbit-mcp with --features acceptance-fixtures (TEST ONLY: loopback
# curator and fork reference reads; never shipped) unless ORBIT_E2E_BINARY
# names one, stages the pinned Base Anvil into e2e/.cache, installs the e2e
# package (pnpm, frozen lockfile) and Playwright's Chromium into e2e/.cache.
# Nothing global is installed. Every process the run starts is stopped by its
# pid at the end of its flow.
set -euo pipefail
repo="$(cd "$(dirname "$0")/.." && pwd)"
e2e="$repo/e2e"
cache="$e2e/.cache"
mkdir -p "$cache"

if [ -z "${ORBIT_E2E_BASE_ANVIL:-}" ]; then
  # Staging needs a native target; a supplied ORBIT_E2E_BASE_ANVIL skips it.
  case "$(uname -s)/$(uname -m)" in
    Darwin/arm64) triple=aarch64-apple-darwin ;;
    Linux/x86_64) triple=x86_64-unknown-linux-gnu ;;
    *) echo "e2e-onboarding: the pinned Base Anvil is staged for macOS arm64 and Linux x86_64 only; set ORBIT_E2E_BASE_ANVIL" >&2; exit 2 ;;
  esac
  anvil="$cache/base/share/base-anvil/orbit-base-anvil"
  [ -x "$anvil" ] || "$repo/scripts/stage-base-anvil.sh" "$cache/base" "$triple"
  export ORBIT_E2E_BASE_ANVIL="$anvil"
fi

if [ -z "${ORBIT_E2E_BINARY:-}" ]; then
  target="${CARGO_TARGET_DIR:-$repo/target}"
  # A separate target dir keeps this TEST build apart from release-shaped builds.
  CARGO_TARGET_DIR="$target" cargo build --manifest-path "$repo/Cargo.toml" \
    --features acceptance-fixtures --bin orbit-mcp --bin orbit-watchdog
  export ORBIT_E2E_BINARY="$target/debug/orbit-mcp"
fi
"$ORBIT_E2E_BINARY" --version | grep -q "acceptance-fixtures" || {
  echo "e2e-onboarding: $ORBIT_E2E_BINARY is not an acceptance-fixtures build (fork reference reads need it)" >&2
  exit 2
}
# Protection starts the watchdog binary that sits beside orbit-mcp.
[ -x "$(dirname "$ORBIT_E2E_BINARY")/orbit-watchdog" ] || {
  echo "e2e-onboarding: no orbit-watchdog beside $ORBIT_E2E_BINARY" >&2
  exit 2
}

# pnpm 11, as the owner page and CI use it.
if command -v pnpm >/dev/null 2>&1; then pnpm=(pnpm); else pnpm=(corepack pnpm@11); fi
"${pnpm[@]}" -C "$e2e" install --frozen-lockfile
export PLAYWRIGHT_BROWSERS_PATH="${PLAYWRIGHT_BROWSERS_PATH:-$cache/ms-playwright}"
"${pnpm[@]}" -C "$e2e" exec playwright install chromium
cd "$e2e"
exec "${pnpm[@]}" exec playwright test "$@"
