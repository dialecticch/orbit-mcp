#!/usr/bin/env bash
# Docs and claims lint. Fast and offline by default; run with --urls as a
# pre-tag gate to also prove every URL in the shipped docs resolves.
#
#   scripts/docs-lint.sh          relative links, versions, stale domains (CI)
#   scripts/docs-lint.sh --urls   the above + every https URL answers (pre-tag)
#
# Checks
#   1. Every relative markdown link in the shipped docs points at a file that exists.
#   2. Every version string in README.md and docs/TESTING.md, and the `version:`
#      of every skill, equals the Cargo.toml package version.
#   3. No stale domain (STALE below) in the shipped docs, nor in the current
#      (topmost) section of the changelog. Older changelog sections are history.
#   4. (--urls) every https URL in the same scope answers with a non-error status.
#      A network blip is retried once, and the failing URL is named. This is a
#      pre-tag gate, not a PR gate.
#
# A URL shortened with `…` is illustrative and never resolved (so contract
# docs such as package-manifest-schema.md stay byte-identical to their pin).
# A line carrying `docs-lint: allow` is skipped by every check above (1-4).
set -uo pipefail
cd "$(dirname "$0")/.."

CHECK_URLS=0
[ "${1:-}" = "--urls" ] && CHECK_URLS=1

# Domains that must not appear in shipped text. Add one when an address is retired.
# The preview hosts are retired; orbit.dialectic.com and its subdomains are current.
STALE='orbit-landing-preview\.vercel\.app|dialectic-orbit-docs\.vercel\.app'

fail=0
err() { echo "docs-lint: $*" >&2; fail=1; }

VERSION=$(awk -F'"' '/^\[package\]/{p=1;next} p&&/^version *=/{print $2; exit}' Cargo.toml)
[ -n "$VERSION" ] || { echo "docs-lint: cannot read the version from Cargo.toml" >&2; exit 2; }

DOCS=()
for f in README.md CONTRIBUTING.md docs/*.md; do
  [ -f "$f" ] && DOCS+=("$f")
done
while IFS= read -r f; do DOCS+=("$f"); done < <(find skills -name '*.md' | sort)

# The topmost changelog section (the release being cut), as a scratch file.
SCRATCH=$(mktemp -d)
trap 'rm -rf "$SCRATCH"' EXIT
CUR="$SCRATCH/changelog-current.md"
awk '/^## /{n++} n==1' docs/BEHAVIOR-CHANGELOG.md > "$CUR"

# Prose files: everything but the changelog, whose old sections are history.
PROSE=()
for f in "${DOCS[@]}"; do
  [ "$f" = "docs/BEHAVIOR-CHANGELOG.md" ] || PROSE+=("$f")
done
SCOPE=("${PROSE[@]}" "$CUR")

# 1. relative links -------------------------------------------------------
for f in "${DOCS[@]}"; do
  dir=$(dirname "$f")
  while IFS= read -r target; do
    case "$target" in
      http://*|https://*|mailto:*|\#*|"") continue ;;
    esac
    path=${target%%#*}
    path=${path%% *}
    [ -z "$path" ] && continue
    case "$path" in /*) full=".$path" ;; *) full="$dir/$path" ;; esac
    [ -e "$full" ] || err "$f: link does not resolve: $target"
  done < <(grep -v 'docs-lint: allow' "$f" | grep -oE '\]\([^)]+\)' | sed -E 's/^\]\(//; s/\)$//')
done

# 2. versions -------------------------------------------------------------
for f in README.md docs/TESTING.md; do
  while IFS= read -r v; do
    [ "$v" = "$VERSION" ] || err "$f: version $v does not match Cargo.toml ($VERSION)"
  done < <(grep -v 'docs-lint: allow' "$f" | grep -oE '\bv?[0-9]+\.[0-9]+\.[0-9]+(-rc\.[0-9]+)?\b' | sed 's/^v//' | sort -u)
done
for f in skills/*/SKILL.md; do
  v=$(awk '/^---$/{c++; next} c==1 && /^ *version:/{sub(/^ *version: */,""); print; exit}' "$f")
  [ "$v" = "$VERSION" ] || err "$f: skill version '$v' does not match Cargo.toml ($VERSION)"
done

# 3. stale domains --------------------------------------------------------
for f in "${SCOPE[@]}"; do
  hits=$(grep -nE "$STALE" "$f" | grep -v 'docs-lint: allow' || true)
  if [ -n "$hits" ]; then
    label=$f; [ "$f" = "$CUR" ] && label="docs/BEHAVIOR-CHANGELOG.md (current section)"
    err "$label: stale domain: $(echo "$hits" | head -1 | cut -c1-120)"
  fi
done

# 4. URLs (pre-tag) -------------------------------------------------------
if [ "$CHECK_URLS" = 1 ]; then
  while IFS= read -r u; do
    [ -z "$u" ] && continue
    ok=0
    for attempt in 1 2; do
      code=$(curl -s -o /dev/null -L -m 20 -w '%{http_code}' -A 'orbit-docs-lint' "$u" || true)
      case "$code" in 2??|3??|401|403|405) ok=1; break ;; esac
      [ "$attempt" = 1 ] || break
      # A rate-limit or server hiccup (429/5xx) gets a longer pause before the
      # one retry than a dead host does.
      case "$code" in 429|5??) sleep 8 ;; *) sleep 2 ;; esac
    done
    [ "$ok" = 1 ] || err "URL does not resolve (HTTP ${code:-none}): $u"
  done < <(grep -h -v 'docs-lint: allow' "${SCOPE[@]}" \
    | sed -E 's|https://[A-Za-z0-9._~:/?#@!$&*+,;=%-]*…||g' \
    | grep -oE 'https://[A-Za-z0-9._~:/?#@!$&*+,;=%-]+' \
    | sed -E 's/[.,;:)]+$//' | grep -vE '\$|\{|localhost|example\.|127\.0\.0\.1|YOUR|<' | sort -u)
fi

[ "$fail" = 0 ] && echo "docs-lint: ok (version $VERSION, ${#DOCS[@]} files)"
exit "$fail"
