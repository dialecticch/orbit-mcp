#!/usr/bin/env bash
# Stage the pinned stock anvil into a package directory (Linux write
# release only). Never installs Foundry or touches PATH. Mirrors
# stage-base-anvil.sh: pinned archive checksum, identity check, licences.
# Usage: stage-stock-anvil.sh <output-directory> <target-triple>
# Offline reuse: ORBIT_STOCK_ANVIL_ARCHIVE=<downloaded archive>; same pin.
set -euo pipefail
REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
source "$REPO/packaging/stock-anvil.env"
OUT="${1:?output directory required}"
TRIPLE="${2:?Orbit target triple required}"
case "$TRIPLE" in
  x86_64-unknown-linux-gnu) PLATFORM=linux_amd64; WANT="$STOCK_ANVIL_LINUX_SHA256" ;;
  *) echo "Unsupported stock anvil target: $TRIPLE (bundled on Linux only)" >&2; exit 2 ;;
esac
case "$(uname -s)/$(uname -m)" in
  Linux/x86_64) ;;
  *) echo "Stage stock anvil on its native target so its identity can be checked." >&2; exit 2 ;;
esac
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
ASSET="foundry_${STOCK_ANVIL_TAG}_${PLATFORM}.tar.gz"
if [ -n "${ORBIT_STOCK_ANVIL_ARCHIVE:-}" ]; then
  cp "$ORBIT_STOCK_ANVIL_ARCHIVE" "$WORK/archive.tar.gz"
else
  curl --proto '=https' --tlsv1.2 -fsSL --retry 3 \
    "https://github.com/foundry-rs/foundry/releases/download/${STOCK_ANVIL_TAG}/${ASSET}" \
    -o "$WORK/archive.tar.gz"
fi
GOT=$(sha256sum "$WORK/archive.tar.gz" | awk '{print $1}')
[ "$GOT" = "$WANT" ] || { echo "stock anvil archive checksum mismatch; nothing staged." >&2; exit 1; }
# Extract only the selected executable, after archive verification.
tar --no-same-owner -xzf "$WORK/archive.tar.gz" -C "$WORK" anvil
[ -f "$WORK/anvil" ] && [ ! -L "$WORK/anvil" ] || { echo "archive has no regular anvil binary" >&2; exit 1; }
chmod +x "$WORK/anvil"
"$WORK/anvil" --version | grep -Fq -- "${STOCK_ANVIL_COMMIT}" \
  || { echo "stock anvil source identity mismatch" >&2; exit 1; }
BINARY_SHA=$(sha256sum "$WORK/anvil" | awk '{print $1}')
mkdir -p "$OUT/share/anvil"
STAGED=$(mktemp "$OUT/share/anvil/.anvil.XXXXXX")
cp "$WORK/anvil" "$STAGED"
chmod 755 "$STAGED"
mv -f "$STAGED" "$OUT/share/anvil/orbit-anvil"
cp "$REPO/packaging/licenses/anvil/"* "$OUT/share/anvil/"
cat > "$OUT/share/anvil/BUILD-INFO" <<INFO
version=${STOCK_ANVIL_TAG}
source_commit=${STOCK_ANVIL_COMMIT}
triple=${TRIPLE}
archive_sha256=${WANT}
binary_sha256=${BINARY_SHA}
INFO
echo "staged: orbit-anvil ${STOCK_ANVIL_TAG} (${STOCK_ANVIL_COMMIT:0:12}) [${TRIPLE}]"
