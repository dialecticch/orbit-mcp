#!/usr/bin/env bash
# The feature list for every "all features" build, check, test and clippy run:
# every cargo feature EXCEPT the test-only `acceptance-fixtures`.
#
#   cargo test --features "$(scripts/test-features.sh)" ...
#
# Used instead of `--all-features`, which would silently build the
# acceptance-fixtures library (loopback http issuer allowed) into runs that
# are meant to be release-shaped. Prints a comma-separated list.
#
# Fails closed: it reads Cargo.toml's [features] and refuses if a feature is
# neither listed here nor excluded, so a new feature cannot be dropped from
# CI by omission.
set -euo pipefail

INCLUDED=(write)
EXCLUDED=(default acceptance-fixtures release-gate)

manifest="$(cd "$(dirname "$0")/.." && pwd)/Cargo.toml"
declared="$(awk '
  /^\[features\]/ { on = 1; next }
  /^\[/ { on = 0 }
  on && /^[A-Za-z0-9_-]+[[:space:]]*=/ { sub(/[[:space:]]*=.*/, ""); print }
' "$manifest")"
[[ -n "$declared" ]] || { echo "test-features.sh: no [features] read from $manifest" >&2; exit 2; }

for f in $declared; do
  known=0
  for k in "${INCLUDED[@]}" "${EXCLUDED[@]}"; do [[ "$f" == "$k" ]] && known=1; done
  if [[ "$known" -ne 1 ]]; then
    echo "test-features.sh: feature '$f' is in Cargo.toml but neither included nor excluded here" >&2
    exit 2
  fi
done
for k in "${INCLUDED[@]}"; do
  grep -qx "$k" <<<"$declared" || { echo "test-features.sh: '$k' is not a Cargo feature" >&2; exit 2; }
done

(IFS=,; echo "${INCLUDED[*]}")
