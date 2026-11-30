#!/usr/bin/env bash
# Stage the pinned Base backend into a package directory. Never installs
# stock Foundry or touches PATH/global toolchains. The output is a real binary.
# Usage: stage-base-anvil.sh <output-directory> <target-triple>
# Offline reuse: ORBIT_BASE_ARCHIVE=<downloaded archive>; the same pin applies.
set -euo pipefail
REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
source "$REPO/packaging/base-anvil.env"
OUT="${1:?output directory required}"
TRIPLE="${2:?Orbit target triple required}"
case "$TRIPLE" in
  aarch64-apple-darwin) PLATFORM=darwin_arm64; WANT="$BASE_ANVIL_DARWIN_SHA256" ;;
  x86_64-unknown-linux-gnu) PLATFORM=linux_amd64; WANT="$BASE_ANVIL_LINUX_SHA256" ;;
  *) echo "Unsupported Base backend target: $TRIPLE" >&2; exit 2 ;;
esac
case "$(uname -s)/$(uname -m)/$TRIPLE" in
  Darwin/arm64/aarch64-apple-darwin|Linux/x86_64/x86_64-unknown-linux-gnu) ;;
  *) echo "Stage Base Anvil on its native target so its identity can be checked." >&2; exit 2 ;;
esac
sha256() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | awk '{print $1}';
  else shasum -a 256 "$1" | awk '{print $1}'; fi
}
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
ASSET="foundry_${BASE_ANVIL_TAG}_${PLATFORM}.tar.gz"
if [ -n "${ORBIT_BASE_ARCHIVE:-}" ]; then
  cp "$ORBIT_BASE_ARCHIVE" "$WORK/archive.tar.gz"
else
  curl --proto '=https' --tlsv1.2 -fsSL --retry 3 \
    "https://github.com/base/base-anvil/releases/download/$BASE_ANVIL_TAG/$ASSET" \
    -o "$WORK/archive.tar.gz"
fi
GOT=$(sha256 "$WORK/archive.tar.gz")
[ "$GOT" = "$WANT" ] || { echo "Base Anvil archive checksum mismatch; nothing installed." >&2; exit 1; }
# Extract only the selected executable, after archive verification.
tar --no-same-owner -xzf "$WORK/archive.tar.gz" -C "$WORK" anvil
[ -f "$WORK/anvil" ] && [ ! -L "$WORK/anvil" ] || { echo "Base archive has no regular anvil binary" >&2; exit 1; }
chmod +x "$WORK/anvil"
VERSION=$("$WORK/anvil" --version)
printf '%s\n' "$VERSION" | grep -Fq -- "$BASE_ANVIL_COMMIT" || { echo "Base Anvil source identity mismatch" >&2; exit 1; }
"$WORK/anvil" --help > "$WORK/help"
grep -q -- '--base' "$WORK/help" || { echo "Base Anvil has no --base capability" >&2; exit 1; }
BINARY_SHA=$(sha256 "$WORK/anvil")
mkdir -p "$OUT/share/base-anvil"
STAGED=$(mktemp "$OUT/share/base-anvil/.base-anvil.XXXXXX")
cp "$WORK/anvil" "$STAGED"
chmod 755 "$STAGED"
mv -f "$STAGED" "$OUT/share/base-anvil/orbit-base-anvil"
cp "$REPO/packaging/licenses/base-anvil/"* "$OUT/share/base-anvil/"
cat > "$OUT/share/base-anvil/BUILD-INFO" <<EOF
version=$BASE_ANVIL_TAG
source_commit=$BASE_ANVIL_COMMIT
base_commit=$BASE_CHAIN_COMMIT
triple=$TRIPLE
archive_sha256=$WANT
binary_sha256=$BINARY_SHA
EOF
echo "staged: orbit-base-anvil $BASE_ANVIL_TAG ($BASE_ANVIL_COMMIT) [$TRIPLE]"
