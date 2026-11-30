#!/usr/bin/env bash
# Vendor OrbitProvider's creation bytecode for the fork harness
# (tests/e2e_quick_setup/orbit_provider_fork.rs).
#
# Usage: vendor-orbit-provider.sh <orbit-contracts checkout>
#
# Builds with the checkout's own foundry.toml into a temporary out/cache, so
# the checkout is only read. Writes tests/fixtures/orbit_provider/<short>.json.
# Requires forge with solc 0.8.35 already available (it never installs one).
set -euo pipefail
REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SRC="$(cd "${1:?orbit-contracts checkout required}" && pwd)"
command -v forge >/dev/null || { echo "forge is required" >&2; exit 2; }
if [ -n "$(git -C "$SRC" status --porcelain -- src foundry.toml remappings.txt)" ]; then
  echo "the checkout has uncommitted contract changes; vendor a commit" >&2
  exit 2
fi
COMMIT="$(git -C "$SRC" rev-parse HEAD)"
SHORT="$(git -C "$SRC" rev-parse --short=7 HEAD)"
WORK="$(mktemp -d)"
trap 'rm -r "$WORK"' EXIT
(cd "$SRC" && forge build --offline --root . --out "$WORK/out" --cache-path "$WORK/cache" --skip test >"$WORK/build.log" 2>&1) \
  || { cat "$WORK/build.log" >&2; exit 1; }
OUT="$REPO/tests/fixtures/orbit_provider/$SHORT.json"
mkdir -p "$(dirname "$OUT")"
python3 -I - "$WORK/out/OrbitProvider.sol/OrbitProvider.json" "$OUT" "$COMMIT" <<'PY'
import json, sys
artifact, out, commit = sys.argv[1], sys.argv[2], sys.argv[3]
a = json.load(open(artifact))
meta = a["metadata"]
settings = meta["settings"]
doc = {
    "contract": "OrbitProvider",
    "source": "dialecticch orbit-contracts, src/OrbitProvider.sol",
    "commit": commit,
    "compiler": meta["compiler"]["version"],
    "evm_version": settings.get("evmVersion"),
    "optimizer_runs": settings.get("optimizer", {}).get("runs"),
    "constructor": {
        "signature": "constructor(address admin, address factory)",
        "production_args": {
            "admin": "0x542FB86D43a18455578001293F01C8aC22B28463",
            "factory": "0xDB2999734138c9a461d70Aa2FC5a20191a5CdeDA",
        },
        "production_args_source": "ops/weiroll/README.md and test/fork/OrbitProviderFork.t.sol constants",
        "production_deploy": "CREATE2 through 0x4e59b44847b379578588920cA78FbF26c0B4956C, salt 0, with production_args",
        "fork_args": "the fork proof deploys with production_args at the production CREATE2 address; deploy_orbit_provider uses a fresh test key as admin (negative cases)",
    },
    "bytecode": a["bytecode"]["object"],
}
json.dump(doc, open(out, "w"), indent=2)
open(out, "a").write("\n")
print(out)
PY
