#!/usr/bin/env bash
# Mint the per-run acceptance catalog for an `acceptance-fixtures` build
# against local forks only.
#
#   scripts/acceptance-fixtures.sh <scratch-dir> [port]
#
# <scratch-dir> must be absolute, new or empty (or an earlier run's own dir),
# in no git checkout, not $HOME or an ancestor of it, and outside any real Orbit
# or Claude home; the mint step refuses otherwise. It writes:
#   acceptance-fixture-keys/{curator,feed}.key
#                                     ephemeral TEST keys, owner-only (600/700,
#                                     re-checked on reuse); reused so a re-run
#                                     refreshes the feed rows under the same pin
#   curator/                          the fixture tree, re-signed: curator.url
#                                     and feed.endpoint name http://127.0.0.1:<port>,
#                                     USD Yield declares errors, feed/ holds
#                                     signed rows
#   config-snippet.toml               the pin for the SCRATCH config only
#
# Then serve it:
#   python3 tests/fixtures/curator/serve.py --root <scratch-dir>/curator \
#     --port <port> --safe 0x<fork Safe> --state current
#
# It reads the committed tests/fixtures/curator tree, never the published
# catalog, and needs no real key.
set -euo pipefail

repo="$(cd "$(dirname "$0")/.." && pwd)"
out="${1:?usage: $0 <scratch-dir> [port]}"
port="${2:-18481}"
case "${out}" in
  /*) ;;
  *) echo "the scratch dir must be an absolute path" >&2; exit 2 ;;
esac

cd "${repo}"
QF_ACCEPT_OUT="${out}" QF_ACCEPT_PORT="${port}" \
  cargo test --test fixture_curator \
  generate::mint_acceptance_catalog -- --ignored --exact --nocapture
