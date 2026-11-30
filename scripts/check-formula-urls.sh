#!/usr/bin/env bash
# Every `url` in the given Homebrew formulas must be EXACTLY an asset of THIS
# tag on the public distribution repo:
#
#   https://github.com/<dist-repo>/releases/download/<tag>/<asset>
#
# where <asset> is one of the files the release publishes for that formula:
# `<formula>-aarch64-apple-darwin.tar.xz` or
# `<formula>-x86_64-unknown-linux-gnu.tar.xz` (<formula> is the file's name
# without `.rb`). Exact equality, not a prefix: a prefix check accepted
# `.../download/<tag>/../../../elsewhere`, which an HTTP client normalises to
# a different path. `..` or `.` segments, `//`, percent-encoding, a query, a
# fragment and whitespace are refused outright as well.
#
# The version is part of each url (no `version` line); a `#{version}` with no
# `version` line stays unresolved and is refused.
#
# Usage: check-formula-urls.sh <dist-repo> <tag> <formula.rb>...
set -euo pipefail

if [ $# -lt 3 ]; then
  echo "usage: $0 <dist-repo> <tag> <formula.rb>..." >&2
  exit 2
fi
dist="$1"
tag="$2"
shift 2
# The two inputs are part of every expected url, so they must be plain too.
if ! printf '%s' "${dist}" | grep -Eq '^[A-Za-z0-9-]+/[A-Za-z0-9_-][A-Za-z0-9._-]*$' \
   || printf '%s' "${dist}" | grep -q '\.\.'; then
  echo "::error::not a plain owner/repo: ${dist}" >&2
  exit 2
fi
if ! printf '%s' "${tag}" | grep -Eq '^v[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z]+(\.[0-9A-Za-z]+)*)?$'; then
  echo "::error::not a release tag: ${tag}" >&2
  exit 2
fi
base="https://github.com/${dist}/releases/download/${tag}/"

bad=0
for f in "$@"; do
  name=$(basename "${f}" .rb)
  version=$(sed -nE 's/^[[:space:]]*version "([^"]*)".*/\1/p' "${f}" | head -1)
  if [ -n "${version}" ] && ! printf '%s' "${version}" | grep -Eq '^[0-9A-Za-z.+-]+$'; then
    echo "::error::${f}: version \"${version}\" is not a plain version" >&2
    bad=1
    continue
  fi
  urls=$(sed -nE 's/^[[:space:]]*url "([^"]*)".*/\1/p' "${f}")
  if [ -z "${urls}" ]; then
    echo "::error::${f} declares no url" >&2
    bad=1
    continue
  fi
  while IFS= read -r u; do
    if [ -n "${version}" ]; then
      resolved=$(printf '%s' "${u}" | sed "s/#{version}/${version}/g")
    else
      resolved="${u}"
    fi
    path="${resolved#https://}"
    case "${resolved}" in
      https://*) reason="" ;;
      *) reason="not an https url" ;;
    esac
    [ -n "${reason}" ] || case "${resolved}" in
      *[[:space:]]*|*%*|*\?*|*\#*|*/../*|*/..|*/./*|*/.) reason="a traversal, encoded, query, fragment or whitespace form" ;;
      *)
        case "${path}" in
          *//*) reason="an empty path segment" ;;
          *)
            reason="not one of this formula's assets"
            for asset in "${name}-aarch64-apple-darwin.tar.xz" "${name}-x86_64-unknown-linux-gnu.tar.xz"; do
              if [ "${resolved}" = "${base}${asset}" ]; then reason=""; fi
            done
            ;;
        esac
        ;;
    esac
    if [ -z "${reason}" ]; then
      echo "ok: ${f}: ${resolved}"
    else
      echo "::error::${f}: url ${resolved} is ${reason}; expected ${base}${name}-<triple>.tar.xz" >&2
      bad=1
    fi
  done <<< "${urls}"
done
exit "${bad}"
