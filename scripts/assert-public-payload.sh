#!/usr/bin/env bash
# The release tarballs are public; the source repositories behind them are
# not. Refuse a payload whose bytes name one of those private repositories.
#
# The README must not link into a private repo, and the binaries must not
# carry one: rustc embeds dependency source paths, and the makinax checkout's
# path names its private repo (scripts/private-dep-remap.sh removes it at build
# time).
#
# Every file is read as bytes, binaries included, and case-insensitively. A
# file that cannot be read fails the check rather than passing it.
#
#     ./scripts/assert-public-payload.sh dist/orbit-mcp-<triple>.tar.xz
#     ./scripts/assert-public-payload.sh <directory>
set -euo pipefail

TARGET="${1:?usage: assert-public-payload.sh <tarball.tar.xz | directory>}"

PRIVATE_REPOS=(
  dialectic-orbit-mcp
  makina-x-mcp
  makina-rs
  rootfile-creator
  MakinaHQ/config
  dialectic-packages
  curator-server
  dialectic-catalog
)

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
if [ -d "$TARGET" ]; then
  ROOT="$TARGET"
else
  tar -xJf "$TARGET" -C "$WORK"
  ROOT="$WORK"
fi

files="$(find "$ROOT" -type f | wc -l | tr -d ' ')"
if [ "$files" -eq 0 ]; then
  echo "assert-public-payload: ${TARGET} holds no files; nothing was checked" >&2
  exit 1
fi

bad=0
for name in "${PRIVATE_REPOS[@]}"; do
  # Case-insensitive: `Dialectic-Orbit-MCP` names the repo just the same.
  # grep exits 0 (found), 1 (not found) or 2 (a file could not be read). A
  # read error is a failure, never "clean": an unreadable file was not checked.
  rc=0
  hits="$(grep -r -a -l -i -F -- "$name" "$ROOT")" || rc=$?
  if [ "$rc" -gt 1 ]; then
    echo "::error::assert-public-payload: could not read every file under ${TARGET} (grep exit ${rc}); the payload was not fully checked" >&2
    exit 1
  fi
  if [ -n "$hits" ]; then
    while IFS= read -r f; do
      echo "assert-public-payload: ${f#"$ROOT"/} names the private repository ${name}" >&2
    done <<<"$hits"
    bad=1
  fi
done
if [ "$bad" -ne 0 ]; then
  echo "::error::the public payload ${TARGET} names a private repository; see above" >&2
  exit 1
fi
echo "assert-public-payload: ${TARGET}: ${files} files, no private repository named"
