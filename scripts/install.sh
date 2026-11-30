#!/usr/bin/env bash
# Build the read-write release and install THE REAL BINARY to the stable path
# (no wrapper scripts — MCP hosts exec this path directly).
#
# Usage: scripts/install.sh [dest]     (default: ~/.orbit/bin/orbit-mcp)
#
# The install is an atomic rename: a running server keeps its old inode (and
# macOS code-signing stays valid — overwriting a running signed binary in
# place gets new executions SIGKILLed).
set -euo pipefail
cd "$(dirname "$0")/.."

DEST="${1:-$HOME/.orbit/bin/orbit-mcp}"

cargo build --release
BUILD_DIR="${CARGO_TARGET_DIR:-target}/release"
case "$(uname -s)/$(uname -m)" in
  Darwin/arm64) TRIPLE=aarch64-apple-darwin ;;
  Linux/x86_64) TRIPLE=x86_64-unknown-linux-gnu ;;
  *) echo "No pinned Base backend for this source-install target" >&2; exit 2 ;;
esac
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
./scripts/stage-base-anvil.sh "$WORK" "$TRIPLE"
# Validate Orbit before replacing either installed executable.
VERSION_OUT=$("$BUILD_DIR/orbit-mcp" --version)
case "$VERSION_OUT" in
  *"[read-write]"*) ;;
  *) echo "ERROR: built binary is not the read-write build" >&2; exit 1 ;;
esac
mkdir -p "$(dirname "$DEST")"
BASE_SHARE="$(dirname "$DEST")/../share/orbit-mcp/base-anvil"
mkdir -p "$BASE_SHARE"
for FILE in BUILD-INFO LICENSE-MIT LICENSE-APACHE orbit-base-anvil; do
  cp -p "$WORK/share/base-anvil/$FILE" "$BASE_SHARE/$FILE.tmp"
  mv -f "$BASE_SHARE/$FILE.tmp" "$BASE_SHARE/$FILE"
done
ln -sf "$(cd "$BASE_SHARE" && pwd)/orbit-base-anvil" "$(dirname "$DEST")/orbit-base-anvil"
cp "$BUILD_DIR/orbit-mcp" "$DEST.tmp"
mv -f "$DEST.tmp" "$DEST"

# Sanity: the installed artifact must identify as read-write.
VERSION_OUT=$("$DEST" --version)
echo "installed: $VERSION_OUT -> $DEST"
case "$VERSION_OUT" in
  *"[read-write]"*) ;;
  *) echo "ERROR: installed binary is not the read-write build" >&2; exit 1 ;;
esac
