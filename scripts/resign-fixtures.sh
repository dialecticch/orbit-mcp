#!/usr/bin/env bash
# Re-sign the fixture curator (tests/fixtures/curator/) from the PUBLISHED
# Dialectic catalog with a fresh TEST curator key.
#
#   scripts/resign-fixtures.sh [path/to/published-catalog checkout]
#
# Without an argument it shallow-clones the repo named by $ORBIT_CATALOG_REPO
# (owner/name; read access needed) into a temporary directory. The source must be the PUBLISHED
# catalog repo, never the packages staging repo (see
# tests/fixtures/signed-manifests/SOURCE.md).
#
# What it does, in tests/fixture_curator.rs `regenerate_the_fixture_curator`:
# - checks each published manifest against the published catalog's
#   manifest_sha256 and its curator signature;
# - generates a NEW random key in memory, rewrites `curator.pubkey`, re-signs
#   `verification.manifest_sig`, and signs the catalog envelopes;
# - derives the held Hyperliquid drafts with their delta recorded in PROVENANCE.json;
#   the schema draft) with their delta recorded in PROVENANCE.json;
# - writes only the new key's ADDRESS (test-curator.json). The private key is
#   never written anywhere: to re-sign, run this script again.
#
# QF_PIN="id=version,..." keeps exactly those packages at those published
# versions and leaves the others out (see the generator). Without it every
# package is taken at its published latest.
#
# It never reads or needs a real curator key. Afterwards it prints the diff
# of the published sources against the previous run's, then runs the offline
# fixture checks. Commit the result.
set -euo pipefail
# Every feature except the test-only acceptance-fixtures (never the all-features
# flag). Assigned on its own line so a failure stops the script.
TEST_FEATURES="$("$(dirname "$0")/test-features.sh")"

repo="$(cd "$(dirname "$0")/.." && pwd)"
out="${repo}/tests/fixtures/curator"
src="${1:-}"
cleanup=""
if [ -z "${src}" ]; then
  : "${ORBIT_CATALOG_REPO:?set ORBIT_CATALOG_REPO=owner/name of the published catalog, or pass a checkout path}"
  src="$(mktemp -d)/catalog"
  cleanup="$(dirname "${src}")"
  gh repo clone "${ORBIT_CATALOG_REPO}" "${src}" -- --depth 1 -q
fi
trap '[ -n "${cleanup}" ] && rm -rf "${cleanup}"' EXIT
[ -f "${src}/catalog.json" ] || { echo "no catalog.json in ${src}" >&2; exit 2; }
commit="$(git -C "${src}" rev-parse HEAD 2>/dev/null || echo unknown)"

# Remember what the previous run copied, to print the drift.
before="$(mktemp)"
if [ -f "${out}/PROVENANCE.json" ]; then
  python3 - "${out}/PROVENANCE.json" > "${before}" <<'EOF'
import json, sys
p = json.load(open(sys.argv[1]))
for f in p["files"]:
    if f["kind"] == "published":
        print(f["package_id"], f["version"], f["source_sha256"])
EOF
fi

QF_CATALOG_SRC="${src}" QF_CATALOG_COMMIT="${commit}" QF_CURATOR_OUT="${out}" \
  cargo test --features "$TEST_FEATURES" --test fixture_curator \
  generate::regenerate_the_fixture_curator -- --ignored --exact --nocapture

after="$(mktemp)"
python3 - "${out}/PROVENANCE.json" > "${after}" <<'EOF'
import json, sys
p = json.load(open(sys.argv[1]))
for f in p["files"]:
    if f["kind"] == "published":
        print(f["package_id"], f["version"], f["source_sha256"])
EOF
echo "== published sources: previous run -> this run (${commit})"
diff "${before}" "${after}" || true
rm -f "${before}" "${after}"

cargo test --features "$TEST_FEATURES" --test fixture_curator
