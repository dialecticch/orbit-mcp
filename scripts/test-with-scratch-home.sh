#!/usr/bin/env bash
# The whole test suite, once, and the check that the library suite never touches the operator's
# real state directory (see scripts/state-dir-isolation.sh for why that matters).
#
# CI used to run the library suite twice: once in `cargo test`, once more under a scratch HOME.
# Here the one run in `cargo test` is the one under the scratch HOME. Both results count: a
# failing test fails this script, and so does a `.orbit` in the scratch HOME.
#
# HOME is changed for the library's test binary only, by a cargo runner. Moving it for cargo
# itself would move CARGO_HOME and rebuild everything.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
SCRATCH="$WORK/home"
mkdir "$SCRATCH"

# Builds every test binary. Compiler messages go to stderr; stdout names the binaries. The run
# below has the same arguments, so it reuses this build.
cargo test --workspace --all-targets --no-run \
  --message-format=json-render-diagnostics > "$WORK/build.json"

LIB="$(python3 -c '
import json, sys
found = set()
for line in sys.stdin:
    try:
        m = json.loads(line)
    except ValueError:
        continue
    target = m.get("target", {})
    if (m.get("reason") == "compiler-artifact" and target.get("name") == "orbit_mcp"
            and "lib" in target.get("kind", []) and m.get("executable")):
        found.add(m["executable"])
print("\n".join(sorted(found)))
' < "$WORK/build.json")"
if [ -z "$LIB" ] || [ ! -x "$LIB" ]; then
  echo "test-with-scratch-home: expected exactly one library test binary, found: ${LIB:-none}" >&2
  exit 2
fi

echo "the library suite runs with HOME=$SCRATCH"
RC=0
ORBIT_LIB_TEST_BIN="$LIB" ORBIT_SCRATCH_HOME="$SCRATCH" \
  cargo test --workspace --all-targets --no-fail-fast \
  --config "target.'cfg(all())'.runner = ['$PWD/scripts/scratch-home-runner.sh']" || RC=$?

if [ ! -s "$SCRATCH/.lib-suite-ran" ]; then
  echo "::error::the library suite did not run under the scratch HOME, so an empty one proves nothing" >&2
  exit 2
fi
if [ -e "$SCRATCH/.orbit" ]; then
  echo "::error::the test suite touched the real state directory" >&2
  echo "A test resolved a path through \`settings::state_dir()\` instead of its own" >&2
  echo "\`Settings::state_dir()\`; on a developer machine that is the real \$HOME/.orbit. Created:" >&2
  find "$SCRATCH/.orbit" | sed 's/^/    /' >&2
  exit 1
fi
echo "state-dir-isolation OK: the library suite created no \$HOME/.orbit"
exit "$RC"
