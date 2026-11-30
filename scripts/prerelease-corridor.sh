#!/usr/bin/env bash
# Pre-release walk of the North Star Option 1 corridor.
#
# Run this before tagging any release and after any corridor change. The
# scorecard shows how far this run is from the target flow; `release-smoke.sh`
# only proves a binary runs offline.
#
# Target: free deployment -> both signed corridor packages -> local compose
# -> one generated owner batch -> apply on Anvil -> adopt/read the root.
# Subscription collection and wallet UI have a separate browser test bench.
#
# ── Infra ──────────────────────────────────────────────────────────────
#   1. Isolated HOME / XDG_CONFIG_HOME / ORBIT_STATE_DIR.
#      Never write the operator's real ~/.orbit. The script snapshots
#      ORBIT_HOST_HOME (the home it found) before overriding HOME so the
#      walk can prove isolation.
#   2. Anvil fork of Base (ORBIT_E2E_RPC_BASE / ORBIT_FORK_RPC). The default
#      is an archive-capable gateway: some public nodes refuse the fork's state reads.
#      A fork-only Safe is never indexed by the production Safe tx-service
#      (GET /v1/safes/{addr}/ → 404). That is a WAIT, not a product halt.
#   3. NEVER POST a fork Safe to the production tx-service.
#      This script forces ORBIT_TX_SERVICE_URL at a dead local port so
#      even a coincidental address cannot register or propose against
#      api.safe.global. The runner already GETs indexing first and WAITs
#      on 404; the blackhole is defense in depth.
#   4. Onboarding batches are applied AS the Safe
#      on anvil (anvil_impersonateAccount + eth_sendTransaction + mine +
#      receipt). Same impersonation generate_onboarding_batch uses to
#      simulate. Do not import a fork batch in the production Safe app.
#   5. Optional leftover: ORBIT_FORK_ONBOARDING_BATCH=/path/to.json on
#      e2e_fork_skip_txservice applies a generated Tx-Builder JSON the
#      same way (transactions[] or tx_builder_json.transactions).
#
# Critical checks include deployment, both package installs, guardian/operator
# and root in the owner batch, actual batch application, root adoption and quote.
# Runtime verification reports every remaining gap; no green full-setup claim
# is inferred merely from a matching root. Signed fixtures use their declared
# test-integrations ref; this does not test the production source union.
#
# Usage
#   ./scripts/prerelease-corridor.sh
#   ORBIT_E2E_RPC_BASE=https://… ./scripts/prerelease-corridor.sh
#   ORBIT_E2E_BASE_ANVIL=/path/to/orbit-base-anvil ./scripts/prerelease-corridor.sh
#       (Orbit's own Base simulation needs the Base-capable anvil; without
#        it the module-creating setup batch is refused, by design)
#   ./scripts/prerelease-corridor.sh --help
#   ./scripts/prerelease-corridor.sh --north-star-only  # skip the Safe-creation walk

set -euo pipefail

if [[ "${1:-}" == "-h" || "${1:-}" == "--help" ]]; then
    sed -n '2,52p' "$0"
    exit 0
fi

cd "$(dirname "$0")/.."

RPC="${ORBIT_E2E_RPC_BASE:-${ORBIT_FORK_RPC:-https://base.gateway.tenderly.co}}"
WORKDIR="${ORBIT_PRERELEASE_DIR:-/tmp/orbit-prerelease-corridor}"
# Snapshot the host home BEFORE we override HOME. The walk fingerprints
# $ORBIT_HOST_HOME/.orbit and refuses if anything landed there.
export ORBIT_HOST_HOME="${ORBIT_HOST_HOME:-$HOME}"
# Runtime isolation must not move Cargo's cache and rebuild every dependency.
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}"
# Nor the toolchain, or git's settings: the private makinax fetch goes over
# the deploy key via a global `insteadOf` rewrite that lives in the host home.
export RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
export GIT_CONFIG_GLOBAL="${GIT_CONFIG_GLOBAL:-$HOME/.gitconfig}"
# Dead local port — not api.safe.global. A fork Safe must never be POSTed.
export ORBIT_TX_SERVICE_URL="${ORBIT_TX_SERVICE_URL:-http://127.0.0.1:9}"

mkdir -p "$WORKDIR"
export HOME="$WORKDIR"
export XDG_CONFIG_HOME="$WORKDIR/xdg"
export ORBIT_STATE_DIR="$WORKDIR/state"
export ORBIT_E2E_RPC_BASE="$RPC"
mkdir -p "$HOME" "$XDG_CONFIG_HOME" "$ORBIT_STATE_DIR"

echo "── prerelease-corridor ──"
echo "HOME=$HOME  (host home snapshotted as ORBIT_HOST_HOME=$ORBIT_HOST_HOME)"
echo "ORBIT_STATE_DIR=$ORBIT_STATE_DIR"
echo "ORBIT_TX_SERVICE_URL=$ORBIT_TX_SERVICE_URL"
echo "ORBIT_E2E_RPC_BASE=$RPC"
echo "anvil: $(command -v anvil || echo MISSING)"
echo
echo "Rules: isolated HOME; anvil Base fork; apply batches AS the Safe;"
echo "       never POST a fork Safe to the production tx-service."
echo

if ! command -v anvil >/dev/null; then
    echo "prerelease-corridor: anvil is required (foundry)" >&2
    exit 2
fi

if [[ "${1:-}" != "--north-star-only" ]]; then
    echo "── 1/2 skip tx-service; create the Safe owned by the wallets on anvil ──"
    cargo test --test e2e_fork_skip_txservice --features write -- --ignored --nocapture \
        skip_tx_service_and_create_the_safe_owned_by_the_wallets_on_anvil
fi

echo
echo "── 2/2 North Star free-tier corridor on a Base fork ──"
cargo test --test e2e_north_star_corridor --features write -- --ignored --nocapture \
    free_tier_corridor_on_a_base_fork

echo
echo "prerelease-corridor: requested walks finished. Read the scorecard above."
echo "All critical checks passed: deploy, signed installs, owner batch, root adoption, and quote."
echo "Read verify_setup for remaining runtime gaps; this is not a full-readiness claim."
