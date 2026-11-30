#!/usr/bin/env bash
# Assemble one release's changelog fragments (docs/changelog.d/README.md).
#
#   scripts/assemble-changelog.sh <release>     e.g. 0.1.2-rc.3
#
# Reads docs/changelog.d/<release>/*.md. Each fragment's first line is a
# `### <Section>` heading; the rest is its entries. Fragments are grouped by
# section, sections in the stable order below (any other section follows,
# alphabetically), fragments within a section by file name (issue number
# first). The assembled markdown goes to stdout; nothing is changed.
set -euo pipefail
cd "$(dirname "$0")/.."

[ $# -eq 1 ] || { echo "usage: scripts/assemble-changelog.sh <release>" >&2; exit 2; }
DIR="docs/changelog.d/$1"
[ -d "$DIR" ] || { echo "assemble-changelog: no fragments for $1 ($DIR does not exist)" >&2; exit 1; }

# The order sections have appeared in so far. Keep in sync with the changelog.
ORDER='Check these before you update
Setup and network connections
Setup guidance
Package trust
Gas
Perps and stop-loss
Seeing your money (value, open orders, billing)
Previews and inputs
Protection (loss check, watchdog)
Failure reasons
Owner page'

INDEX=$(mktemp)
trap 'rm -f "$INDEX"' EXIT

# section<TAB>file, fragments in file-name order (numeric issue first).
found=0
while IFS= read -r f; do
  [ -n "$f" ] || continue
  first=$(head -n 1 "$f")
  case "$first" in
    '### '?*) ;;
    *) echo "assemble-changelog: $f: first line must be '### <Section>'" >&2; exit 1 ;;
  esac
  printf '%s\t%s\n' "${first#\#\#\# }" "$f" >> "$INDEX"
  found=1
done < <(find "$DIR" -maxdepth 1 -type f -name '*.md' -exec basename {} \; \
  | LC_ALL=C sort -t- -k1,1n -k1 | sed "s|^|$DIR/|")
[ "$found" = 1 ] || { echo "assemble-changelog: $DIR holds no fragments" >&2; exit 1; }

sections() {
  printf '%s\n' "$ORDER" | while IFS= read -r s; do
    if cut -f1 "$INDEX" | grep -Fxq -- "$s"; then printf '%s\n' "$s"; fi
  done
  cut -f1 "$INDEX" | LC_ALL=C sort -u | grep -Fxv -f <(printf '%s\n' "$ORDER") || true
}

sep=''
while IFS= read -r section; do
  printf '%s### %s\n\n' "$sep" "$section"
  sep=$'\n'
  awk -F'\t' -v s="$section" '$1 == s { print $2 }' "$INDEX" | while IFS= read -r f; do
    # The body without its heading, trimmed of blank lines at either end.
    body=$(tail -n +2 "$f" | awk 'NF{p=1} p' | awk '{a[NR]=$0} NF{last=NR} END{for(i=1;i<=last;i++) print a[i]}')
    printf '%s\n' "$body"
  done
done < <(sections)
