#!/usr/bin/env bash
# Release smoke: prove a built binary RUNS on the platform it was built for, with
# `--version` plus an `audit_package` call over the same stdio JSON-RPC an MCP
# host speaks. It is a script so it can be run locally against any build:
#
#     ./scripts/release-smoke.sh ./target/release/orbit-mcp-readonly
#
# This is NOT the Option 1 corridor walk. Before tagging, also run
# `./scripts/prerelease-corridor.sh` (anvil Base fork, batches applied as
# the Safe, never POSTed to the production tx-service).
#
# Fully offline, by construction and on purpose:
#   - the catalog is a file:// wrapper around the shipped fixture manifest
#   - the RPC is a dead port (chain-dependent audit layers honestly report
#     unverified — the smoke asserts the tool ANSWERS, not that chains do)
#   - [fork] probe = "off", and no foundry/anvil exists on the runner — which
#     is itself part of what this proves: the read-only binary has NO hard
#     runtime dependency on foundry (the publish gate composes with
#     probe=false and never spawns a fork).
set -euo pipefail

BIN="${1:?usage: release-smoke.sh <path-to-orbit-mcp-binary>}"
REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
# The manifest this smoke audits must be signed by the curator key the shipped
# build trusts (`BUILTIN_CURATOR_PINS`), so it is re-pointed whenever the pin
# rotates; that coupling is why it is named here rather than globbed.
#
# It is deliberately its own fixture, separate from the onboarding tests'
# `dialectic-starter-kit-0.7.1.manifest.json`, which tests assert on by content.
MANIFEST="$REPO_ROOT/tests/fixtures/dialectic-starter-kit-0.9.0.manifest.json"
[ -f "$MANIFEST" ] || { echo "smoke: fixture manifest missing: $MANIFEST" >&2; exit 2; }

SMOKE="$(mktemp -d)"
trap 'rm -rf "$SMOKE"' EXIT

echo "── smoke 1/2: --version ──"
VER="$("$BIN" --version)"
echo "$VER"
grep -q "orbit-mcp (Dialectic Orbit)" <<<"$VER"

echo "── smoke 2/2: audit_package over stdio ──"
# Catalog: the fixture manifest wrapped in the index shape fetch_catalog reads.
PID="$(python3 -c '
import json, sys
m = json.load(open(sys.argv[1]))
json.dump({"schema_version": "1", "packages": [m]}, open(sys.argv[2], "w"))
print(m["package_id"])
' "$MANIFEST" "$SMOKE/catalog.json")"
echo "package under audit: $PID"

# Config at the binary's REAL resolution path (XDG_CONFIG_HOME/orbit/), so
# the smoke exercises the same loading a user's install does.
mkdir -p "$SMOKE/xdg/orbit"
cat > "$SMOKE/xdg/orbit/config.toml" <<EOF
[mcp]
position_index_db = "$SMOKE/t.db"
audit_log = "$SMOKE/audit.jsonl"

[rpc_urls]
mainnet = "http://127.0.0.1:1"

# No anvil on this runner, deliberately — see the header.
[fork]
probe = "off"

[packages]
catalog_url = "$SMOKE/catalog.json"
dir = "$SMOKE/pkgs"

[safes.smoke]
chain = "mainnet"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
default_context = true
EOF

{
  printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"release-smoke","version":"1"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","method":"notifications/initialized"}'
  printf '%s\n' "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"audit_package\",\"arguments\":{\"package_id\":\"${PID}\"}}}"
  # Give the server time to answer before stdin closes; the audit is offline
  # and answers in seconds, the margin absorbs a cold runner.
  sleep 20
} | XDG_CONFIG_HOME="$SMOKE/xdg" HOME="$SMOKE" "$BIN" > "$SMOKE/out.jsonl" 2>"$SMOKE/err.log" || true

python3 - "$SMOKE/out.jsonl" <<'PY'
import json, sys

answered = False
for line in open(sys.argv[1]):
    line = line.strip()
    if not line:
        continue
    m = json.loads(line)
    if m.get("id") != 2:
        continue
    if "error" in m:
        sys.exit(f"smoke: audit_package errored: {m['error']}")
    text = m["result"]["content"][0]["text"]
    body = json.loads(text)
    layers = body.get("layers")
    assert layers and "l1_hygiene" in layers, f"smoke: no audit layers in: {text[:400]}"
    assert "verdict" in body, f"smoke: no verdict in: {text[:400]}"
    print(f"audit_package answered: verdict={body['verdict']!r}, "
          f"layers={sorted(layers.keys())}")
    answered = True

if not answered:
    sys.exit("smoke: the server never answered the audit_package call "
             "(see err.log in the smoke dir)")
PY

echo "smoke OK: $BIN executed --version and a real audit_package on this platform"
