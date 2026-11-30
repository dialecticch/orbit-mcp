#!/usr/bin/env bash
# Point the two makinax git dependencies of a Cargo.toml at makinax
# `main`, for the nightly run (.github/workflows/nightly.yml). Run it on a
# temporary copy only: the committed pins are what ships.
#
# Either pin form is accepted, so the nightly keeps working across the switch
# from a commit pin to a release tag:
#   rev = "<40 hex>"   a commit pin
#   tag = "vX.Y.Z"     a release tag (a prerelease suffix is allowed)
#
# Refuses, and changes nothing, unless it finds exactly the two pins. A count
# that silently drifts would test the pin, not `main`, and report green.
set -euo pipefail

manifest="${1:-}"
if [ -z "${manifest}" ] || [ ! -f "${manifest}" ]; then
  echo "usage: $0 <path/to/Cargo.toml>" >&2
  exit 2
fi

repo='makinax-mcp'
pin="${repo}"'\.git", (rev = "[0-9a-f]{40}"|tag = "v[0-9][0-9A-Za-z.+-]*")'
n=$(grep -cE "${pin}" "${manifest}" || true)
if [ "${n}" != "2" ]; then
  echo "::error::expected the two pinned ${repo} dependencies in ${manifest}, found ${n}" >&2
  exit 1
fi

REPO="${repo}" perl -pi -e 's{(\Q$ENV{REPO}\E\.git", )(?:rev = "[0-9a-f]{40}"|tag = "v[0-9][0-9A-Za-z.+-]*")}{${1}branch = "main"}g' "${manifest}"

# The rewrite must have taken both, and left no pin behind.
left=$(grep -cE "${pin}" "${manifest}" || true)
main=$(grep -cE "${repo}"'\.git", branch = "main"' "${manifest}" || true)
if [ "${left}" != "0" ] || [ "${main}" != "2" ]; then
  echo "::error::rewrite incomplete in ${manifest}: ${main} on main, ${left} still pinned" >&2
  exit 1
fi
grep -n "${repo}" "${manifest}"
