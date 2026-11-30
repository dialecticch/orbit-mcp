#!/usr/bin/env bash
# The test suite must not touch the operator's real state directory.
#
# `settings::state_dir()` resolves `~/.orbit` process-globally, and several
# library-side resolvers reach for it (the mandate paths, `reliability::heartbeat_dir`,
# `migrate::snapshot_dir`, the calibers lookups in `onboard`, two compose paths).
# A `Service` built against a tempdir still resolves those to the developer's home,
# and writing there turns nothing red, so this check runs every time.
#
# HOW: the lib test binary is executed with HOME pointed at an empty directory,
# and that directory must still contain no `.orbit` afterwards. Running the
# BINARY rather than `cargo test` is load-bearing: moving HOME moves CARGO_HOME
# with it, which triggers a full cold rebuild.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

echo "building the lib test binary (normal HOME, so the cargo cache is reused)…"
# Run this with the same RUSTFLAGS and the same package selection as the test
# step that precedes it (CI sets -D warnings on both and uses --workspace): cargo
# then reuses that step's binary instead of cold-rebuilding it. The binary this
# script runs is picked by target name (`orbit_mcp`) further down.
# The rebuild's stderr is kept: printed on failure, quiet on success.
BUILD_LOG="$(mktemp)"
set +e
cargo test --workspace --lib --no-run --message-format=json 2>"$BUILD_LOG" > "$BUILD_LOG.json"
BUILD_RC=$?
set -e
if [ "$BUILD_RC" -ne 0 ]; then
  echo "state-dir-isolation: the lib test build exited $BUILD_RC; its stderr follows" >&2
  cat "$BUILD_LOG" >&2
  # With --message-format=json the compiler's diagnostics ride stdout as JSON,
  # so print those too, rendered.
  echo "state-dir-isolation: compiler messages from the JSON stream (errors first):" >&2
  python3 -c '
import sys, json
seen = []
for line in sys.stdin:
    try:
        m = json.loads(line)
    except ValueError:
        continue
    if m.get("reason") == "compiler-message":
        msg = m.get("message", {})
        if msg.get("level") in ("error", "warning"):
            seen.append((msg.get("level"), msg.get("rendered") or msg.get("message", "")))
    elif m.get("reason") == "build-finished":
        seen.append(("build-finished", json.dumps(m)))
seen.sort(key=lambda e: 0 if e[0] == "error" else 1)
for level, text in seen[:40]:
    print(f"[{level}] {text}")
' < "$BUILD_LOG.json" >&2 || true
  echo "state-dir-isolation: last raw stdout lines:" >&2
  tail -20 "$BUILD_LOG.json" | cut -c1-400 >&2
  rm -f "$BUILD_LOG" "$BUILD_LOG.json"
  exit "$BUILD_RC"
fi
BIN="$(python3 -c '
import sys, json
for line in sys.stdin:
    try:
        m = json.loads(line)
    except ValueError:
        continue
    if (m.get("reason") == "compiler-artifact"
            and m.get("target", {}).get("name") == "orbit_mcp"
            and m.get("executable")):
        print(m["executable"])
' < "$BUILD_LOG.json" | tail -1)"
rm -f "$BUILD_LOG" "$BUILD_LOG.json"

if [ -z "${BIN:-}" ] || [ ! -x "$BIN" ]; then
  echo "state-dir-isolation: could not locate the lib test binary — refusing to report a pass" >&2
  exit 2
fi
echo "  $BIN"

SCRATCH="$(mktemp -d)"
cleanup() { rm -rf "$SCRATCH"; }
trap cleanup EXIT

# A sentinel proves the scratch HOME is the one the tests actually saw. Without
# it, a harness that silently failed to redirect HOME would report a clean
# scratch dir and look exactly like a pass.
mkdir -p "$SCRATCH/.state-dir-isolation-sentinel"

echo "running the lib suite with HOME=$SCRATCH …"
set +e
HOME="$SCRATCH" "$BIN" --quiet > "$SCRATCH/out.log" 2>&1
RC=$?
set -e

if [ ! -d "$SCRATCH/.state-dir-isolation-sentinel" ]; then
  echo "state-dir-isolation: the scratch HOME vanished — this check is not measuring what it claims" >&2
  exit 2
fi
if ! grep -q "test result:" "$SCRATCH/out.log"; then
  echo "state-dir-isolation: the suite produced no test results, so it did not run —" >&2
  echo "  an empty state dir here would prove nothing. Output:" >&2
  tail -20 "$SCRATCH/out.log" >&2
  exit 2
fi

if [ -e "$SCRATCH/.orbit" ]; then
  echo "::error::the test suite touched the real state directory" >&2
  echo "" >&2
  echo "A test resolved a path through \`settings::state_dir()\` instead of the state" >&2
  echo "dir its own Service was built with, so on a developer machine it would have" >&2
  echo "read — or written — \$HOME/.orbit. Created under the scratch HOME:" >&2
  find "$SCRATCH/.orbit" | sed 's/^/    /' >&2
  echo "" >&2
  echo "Route it through \`Settings::state_dir()\` (the state-dir seam), not the free" >&2
  echo "function. The free function is correct ONLY at process entry points —" >&2
  echo "main, the CLI one-shots, the instance lock — where there is one Orbit and the" >&2
  echo "global answer is the right one." >&2
  exit 1
fi

# The suite's own result is reported but does not gate this check: a red test
# elsewhere is somebody else's failure, and conflating the two would let a
# broken suite masquerade as a state-dir violation.
if [ "$RC" -ne 0 ]; then
  echo "note: the lib suite exited $RC under the scratch HOME (reported, not gated here)"
fi
echo "state-dir-isolation OK: the suite created no \$HOME/.orbit"
