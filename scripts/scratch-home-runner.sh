#!/usr/bin/env bash
# The cargo test runner of scripts/test-with-scratch-home.sh: cargo starts every test binary
# through it. The library's test binary runs with HOME at the scratch directory; every other one
# runs exactly as cargo would run it.
set -euo pipefail

: "${ORBIT_LIB_TEST_BIN:?}" "${ORBIT_SCRATCH_HOME:?}"

if [ "$1" -ef "$ORBIT_LIB_TEST_BIN" ]; then
  # Proves to the caller that the library suite ran, and ran with this HOME.
  echo "$1" >> "$ORBIT_SCRATCH_HOME/.lib-suite-ran"
  export HOME="$ORBIT_SCRATCH_HOME"
fi
exec "$@"
