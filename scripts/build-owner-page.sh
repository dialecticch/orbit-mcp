#!/usr/bin/env bash
# Rebuild the owner-page single-file bundle embedded in the RW binary.
# Run this after editing anything under src/owner/web/, then commit
# src/owner/web/dist/. CI (the owner-page job) fails if the committed bundle
# is stale. `cargo build` itself needs no Node — only this regeneration does.
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
web="$here/src/owner/web"
command -v pnpm >/dev/null || { echo "pnpm required (corepack enable && corepack prepare pnpm@11 --activate)"; exit 1; }
pnpm -C "$web" install --frozen-lockfile
pnpm -C "$web" build
echo "built $web/dist/index.html ($(du -h "$web/dist/index.html" | cut -f1)) — commit it if it changed"
