#!/usr/bin/env bash
# Stage makina-integrations at its pinned revision for the onboarding e2e.
#   ./scripts/stage-integrations.sh [dir]   (default: .e2e-integrations)
# The repo is public, so no token is needed and CI can stage it too.
set -euo pipefail
REF="43c2f4ea86060df405197f05529fe014a51ef53a"
DIR="${1:-.e2e-integrations}"
if [ -d "$DIR/.git" ]; then
  git -C "$DIR" fetch -q origin "$REF" 2>/dev/null || git -C "$DIR" fetch -q origin
else
  git clone -q https://github.com/MakinaHQ/makina-integrations.git "$DIR"
fi
git -C "$DIR" checkout -q "$REF"
echo "staged makina-integrations @ $(git -C "$DIR" rev-parse --short HEAD) in $DIR"
echo "export ORBIT_E2E_INTEGRATIONS_DIR=$(cd "$DIR" && pwd)"
