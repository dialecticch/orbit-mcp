#!/usr/bin/env bash
# Asserts the read-only Orbit binary links no signing/write capability.
#
# Usage:
#   scripts/assert-readonly.sh                 # builds the read-only binary, then asserts
#   scripts/assert-readonly.sh <path-to-bin>   # asserts an existing product binary
#
# With no argument the read-only `orbit-mcp` is built into its OWN target dir
# (target/readonly-assert, or $READONLY_ASSERT_TARGET_DIR), so it can never
# race with or scan a read-write artifact left in target/release by another
# build. The neutral makinaX server's own read-only binary is asserted in its
# own repository.
set -euo pipefail

BIN="${1:-}"
if [[ -z "$BIN" ]]; then
  TARGET_DIR="${READONLY_ASSERT_TARGET_DIR:-target/readonly-assert}"
  cargo build -p orbit-mcp --release --no-default-features --target-dir "$TARGET_DIR"
  BIN="$TARGET_DIR/release/orbit-mcp"
fi

# assert_readonly <binary> <marker>...
assert_readonly() {
  local bin="$1"
  shift
  [[ -f "$bin" ]] || { echo "binary not found: $bin"; exit 2; }

  # Positive identification first: the binary must say it is the read-only
  # variant (catches asserting the wrong artifact).
  local version_out
  version_out=$("$bin" --version)
  echo "$version_out"
  if [[ "$version_out" != *"[read-only]"* ]]; then
    echo "read-only assertion FAILED — $bin identifies as: $version_out"
    exit 1
  fi

  local fail=0
  local p
  for p in "$@"; do
    # NOTE: no `grep -q` here — with pipefail, -q exits on first match and
    # kills `strings` with SIGPIPE, making the pipeline report failure on a HIT.
    if strings "$bin" | grep -F "$p" > /dev/null; then
      echo "FORBIDDEN marker present in read-only binary: '$p'"
      fail=1
    fi
  done

  if [[ "$fail" -ne 0 ]]; then
    echo "read-only assertion FAILED — write/signing code is linked into $bin"
    exit 1
  fi
  echo "OK: no signing/write markers in $bin"
}

# Product markers: strings that exist ONLY in write-feature code paths:
#  - write tool descriptions ("WRITE-PIPELINE")
#  - GCP KMS signer endpoints/crate strings
#  - the signer-construction log line in tools::Service::new
#  - simulation-receipt machinery and the keystore wizard
# NOTE: NOT markers, despite appearances: "keystore-create" (read-only builds
# contain the subcommand-rejection message) and "sim_receipt" (the settings
# field sim_receipt_ttl_blocks and the executions SQL schema exist in both
# builds — the ledger is readable read-only, only writing to it is gated).
# `manage_position` alone is also read-only package capability metadata.
# Match the write tool's simulation schema description instead.
assert_readonly "$BIN" \
  "WRITE-PIPELINE" \
  "cloudkms" \
  "kms.googleapis" \
  "signer construction failed" \
  "call simulate_action first" \
  "What to simulate: kind = manage_position"
