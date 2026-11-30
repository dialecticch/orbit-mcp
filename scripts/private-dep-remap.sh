#!/usr/bin/env bash
# Print the rustc flags that keep the makinax dependency's checkout path out
# of the release binaries.
#
# rustc embeds each dependency's absolute source path in the binary (panic and
# tracing locations). For a git dependency that path is
# `<CARGO_HOME>/git/checkouts/<repo>-<hash>/<rev>/…`, a build-machine
# path inside a public artifact. The flags remap that checkout to the neutral
# prefix `makinax`.
#
#     cargo fetch --locked
#     RUSTFLAGS="$(./scripts/private-dep-remap.sh)" cargo build --release --locked
#
# It fails, rather than printing nothing, when the lock does not pin exactly
# one revision or no checkout of it exists: an empty RUSTFLAGS would ship the
# path again without a word. scripts/assert-public-payload.sh checks the
# built tarballs afterwards.
set -euo pipefail

LOCK="${1:-Cargo.lock}"
CH="${CARGO_HOME:-$HOME/.cargo}"

repo='makinax-mcp'
revs="$(grep -oE "${repo}"'\.git\?[a-z]+=[^#"]+#[0-9a-f]{40}' "$LOCK" | sed 's/.*#//' | sort -u || true)"
n="$(printf '%s\n' "$revs" | grep -c . || true)"
if [ "$n" -ne 1 ]; then
  echo "private-dep-remap: expected one locked ${repo} revision in ${LOCK}, found ${n}" >&2
  exit 1
fi

flags=""
for d in "$CH"/git/checkouts/"${repo}"-*/*; do
  [ -d "$d" ] || continue
  short="$(basename "$d")"
  # Cargo names the checkout after the commit's abbreviated id (7+ chars).
  [ "${#short}" -ge 7 ] || continue
  case "$revs" in
    "$short"*) flags="${flags:+$flags }--remap-path-prefix=${d}=makinax" ;;
  esac
done
if [ -z "$flags" ]; then
  echo "private-dep-remap: no checkout of ${repo} ${revs} under ${CH}/git/checkouts; run cargo fetch --locked first" >&2
  exit 1
fi
printf '%s\n' "$flags"
