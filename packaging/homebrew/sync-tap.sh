#!/usr/bin/env bash
# Rewrite both Homebrew formulas from a PUBLISHED release, then print what to
# copy into the tap, dialecticch/homebrew-orbit.
#
# The formulas' version+sha256 are never hand-maintained: checksums come from
# the release's SHA256SUMS or the formula is not written.
set -euo pipefail

TAG="${1:-}"
# The source release lives here (private); checksums are read from it.
REPO="${ORBIT_REPO:-dialecticch/orbit-mcp}"
# Testers download from here (public). The formula `url` must name this host,
# never the private one; DIST_REPO in src/host_ops.rs is the single source.
DIST_REPO="${ORBIT_DIST_REPO:-dialecticch/homebrew-orbit}"
if [[ -z "$TAG" ]]; then
  echo "usage: $0 <tag>   e.g. $0 v0.5.0-rc.1" >&2
  exit 2
fi
command -v gh >/dev/null || { echo "error: gh is required" >&2; exit 2; }

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

# `${REPO}` is braced: a bare name followed by a non-ASCII byte can swallow
# that byte into the identifier, which fails under `set -u`.
echo "fetching SHA256SUMS for ${TAG} from ${REPO}…"
gh release download "$TAG" --repo "$REPO" --pattern SHA256SUMS --dir "$tmp"

for variant in orbit-mcp orbit-mcp-readonly; do
  asset="${variant}-aarch64-apple-darwin.tar.xz"
  sha="$(awk -v a="$asset" '$2 == a || $2 == "*"a {print $1}' "$tmp/SHA256SUMS" | head -1)"
  if [[ -z "$sha" ]]; then
    echo "error: no checksum for $asset in $TAG's SHA256SUMS — refusing to write a formula without one" >&2
    exit 1
  fi
  f="$here/${variant}.rb"
  # GNU sed on CI, BSD sed on macOS: `-i` differs, so use a temp file.
  tmpf="$(mktemp)"
  # The url host is rewritten too, not just version+sha256. The anchors capture
  # the indent and put it back, so they do not depend on layout. The placeholder
  # check in release.yml catches a substitution that silently no-ops.
  sed -E -e "s|^( *)sha256 \".*\"|\1sha256 \"${sha}\" # sync-tap.sh|" \
         -e "s|(^ *url \"https://github\.com/)[^/]+/[^/]+(/releases/download/)v[^/\"]*/|\1${DIST_REPO}\2${TAG}/|" \
         "$f" > "$tmpf"
  # The version lives in the url. A no-match would silently keep the previous
  # release's url, so prove the rewrite landed.
  if ! grep -q "^ *url \"https://github\.com/${DIST_REPO}/releases/download/${TAG}/${variant}-aarch64-apple-darwin\.tar\.xz\"" "$tmpf"; then
    echo "error: ${variant}.rb url does not name ${TAG} after rewriting; refusing to write it" >&2
    rm -f "$tmpf"
    exit 1
  fi
  mv "$tmpf" "$f"
  echo "  ${variant}.rb -> ${TAG}, sha256 ${sha:0:12}…"
done

cat <<EOF

Both formulas updated. To publish:
  gh repo clone ${ORBIT_DIST_REPO:-dialecticch/homebrew-orbit} /tmp/tap
  cp $here/orbit-mcp.rb $here/orbit-mcp-readonly.rb /tmp/tap/Formula/
  cp $here/TAP-README.md /tmp/tap/README.md
  cd /tmp/tap && git add -A && git commit -m "orbit-mcp ${TAG#v}" && git push

Then verify on a machine with NO Rust toolchain (skip the trust line on
older Homebrew without \`trust\`):
  brew trust --formula dialecticch/orbit/orbit-mcp-readonly
  brew install dialecticch/orbit/orbit-mcp-readonly && orbit-mcp --version

NOTE: the tap is dialecticch/homebrew-orbit, the same public DIST repo that
serves the binaries, and it is where release.yml commits the formulas.
EOF
