#!/usr/bin/env bash
# orbit-mcp self-update: prebuilt-only install/upgrade. Downloads the
# release artifact for THIS host's triple, verifies the checksum, verifies
# the staged binary's version, swaps atomically (previous kept as *.prev),
# restarts services, prints the running version. Never compiles.
#
# Downloads from the PUBLIC distribution repo over plain HTTPS: no GitHub CLI,
# account or credentials, `curl` only.
#
# `DIST_REPO` in src/host_ops.rs is the single source for the host below;
# `dist_host_is_single_sourced` fails if this file drifts from it.
#
# VARIANT-AWARE: the artifact is chosen from the INSTALLED binary's own
# `--version` bracket ([read-only]/[read-write]), so a read-only appliance can
# never be silently promoted to a signing-capable install by its updater —
# and the staged binary's bracket is asserted before the swap. BREW-AWARE: a
# Homebrew-managed install refuses with the `brew upgrade` remedy instead of
# installing a shadow copy the user's PATH never sees.
#
# Usage: self-update.sh [--tag vX.Y.Z[-rc.N]] [--rollback] [--triple T]
#                       [--floor X.Y.Z[-rc.N]]
#   --floor   refuse (exit 3) to install anything older than this version, or
#             older than the installed binary, and refuse --rollback. The agent
#             surface always passes it: only the user moves Orbit back.
#   --newer-than-installed  refuse (exit 3) a --tag not newer than the installed
#             binary, by version, or when its version can't be read (an
#             unattended shell run adds it)
# Env seams (tests/ops):
#   ORBIT_BIN_DIR        install dir (default ~/.orbit/bin). `orbit-mcp self-update` always
#                          passes the folder of the Orbit that is running
#   ORBIT_BIN_NAME       the Orbit file to replace there: "orbit-mcp" (default) or
#                          "orbit-mcp-readonly", its name in the read-only archive
#   ORBIT_VARIANT        "read-only" | "read-write" (default: detected from
#                          the installed binary; read-write when none exists)
#   ORBIT_UPDATE_SOURCE  "https" (default) or a LOCAL DIR holding
#                          orbit-mcp-<triple>.tar.xz + SHA256SUMS
#   ORBIT_EXPECT_SHA     expected commit prefix in the tarball's BUILD-INFO
#   ORBIT_SKIP_SERVICES  1 = don't touch launchd (tests)
#   ORBIT_PRINT_URL      1 = print the resolved URL and exit (no download)
#
# The release name is checked against the one strict shape before it
# goes anywhere near a URL, every URL starts from the fixed host below, and a
# downloaded binary is never run before the swap: the tarball is identified by
# its checksum and by the BUILD-INFO file inside it.
set -euo pipefail

BIN_DIR="${ORBIT_BIN_DIR:-$HOME/.orbit/bin}"
BIN_NAME="${ORBIT_BIN_NAME:-orbit-mcp}"
case "$BIN_NAME" in
  orbit-mcp|orbit-mcp-readonly) ;;
  *) echo "ERROR: unknown Orbit file name (orbit-mcp or orbit-mcp-readonly). Nothing was changed." >&2; exit 2 ;;
esac
MAIN="$BIN_DIR/$BIN_NAME"
# The installed file for a binary of the release.
installed() { if [ "$1" = "orbit-mcp" ]; then echo "$MAIN"; else echo "$BIN_DIR/$1"; fi; }
# An unpacked release archive keeps share/ and BUILD-INFO beside the binary; every other install has
# its share tree in ../share/orbit-mcp.
UNPACKED=0
if [ -f "$BIN_DIR/BUILD-INFO" ] && [ -d "$BIN_DIR/share/skills" ]; then UNPACKED=1; fi
if [ -n "${ORBIT_SHARE_DIR:-}" ]; then
  SHARE_DIR="$ORBIT_SHARE_DIR"
  UNPACKED=0
elif [ "$UNPACKED" = "1" ]; then
  SHARE_DIR="$BIN_DIR/share"
else
  SHARE_DIR="$BIN_DIR/../share/orbit-mcp"
fi
# Fixed, never taken from the environment or the arguments.
DIST_REPO="dialecticch/homebrew-orbit"
RELEASES_URL="https://github.com/$DIST_REPO/releases"
SOURCE="${ORBIT_UPDATE_SOURCE:-https}"
# The only release names there are: vX.Y.Z and vX.Y.Z-rc.N, each number 1 to
# 9 digits. Anything else (a path, a dot segment, a space) is refused.
TAG_RE='^v[0-9]{1,9}\.[0-9]{1,9}\.[0-9]{1,9}(-rc\.[0-9]{1,9})?$'
VERSION_RE='^([0-9]{1,9})\.([0-9]{1,9})\.([0-9]{1,9})(-rc\.([0-9]{1,9}))?$'
valid_tag() { [[ "$1" =~ $TAG_RE ]]; }
# "X Y Z R" for a strict version; R is the rc number, or above any rc when
# the version is stable (0.1.3-rc.9 is older than 0.1.3).
version_key() {
  [[ "$1" =~ $VERSION_RE ]] || return 1
  local rc=9999999999
  [ -z "${BASH_REMATCH[5]}" ] || rc=$((10#${BASH_REMATCH[5]}))
  echo "$((10#${BASH_REMATCH[1]})) $((10#${BASH_REMATCH[2]})) $((10#${BASH_REMATCH[3]})) $rc"
}
# True when version $1 is older than version $2.
version_older() {
  local a b i
  a=($(version_key "$1")) && b=($(version_key "$2")) || return 1
  for i in 0 1 2 3; do
    [ "${a[$i]}" -lt "${b[$i]}" ] && return 0
    [ "${a[$i]}" -gt "${b[$i]}" ] && return 1
  done
  return 1
}
refuse_name() {
  echo "ERROR: that is not an Orbit release name (expected vX.Y.Z or vX.Y.Z-rc.N). Nothing was changed." >&2
  exit 2
}
# `set -euo pipefail` + a missing curl = an opaque exit with no message.
if [ "$SOURCE" = "https" ]; then
  command -v curl >/dev/null 2>&1 || {
    echo "error: curl is required to download releases" >&2
    exit 2
  }
fi
# The two published triples (release.yml builds exactly these), derived from the host.
detect_triple() {
  case "$(uname -s)/$(uname -m)" in
    Darwin/arm64)  echo "aarch64-apple-darwin" ;;
    Linux/x86_64)  echo "x86_64-unknown-linux-gnu" ;;
    *)             echo "" ;;
  esac
}
TRIPLE="$(detect_triple)"
TAG=""
ROLLBACK=0
FLOOR=""
NEWER_ONLY=""
INSTALLED_VER=""

while [ $# -gt 0 ]; do
  case "$1" in
    --tag|--triple|--floor)
      [ $# -ge 2 ] || { echo "ERROR: $1 needs a value" >&2; exit 2; }
      case "$1" in
        --tag) valid_tag "$2" || refuse_name "$2"; TAG="$2" ;;
        --triple) TRIPLE="$2" ;;
        --floor) version_key "$2" >/dev/null || { echo "ERROR: --floor needs a version (X.Y.Z or X.Y.Z-rc.N)" >&2; exit 2; }; FLOOR="$2" ;;
      esac
      shift 2 ;;
    --rollback) ROLLBACK=1; shift ;;
    --newer-than-installed) NEWER_ONLY=1; shift ;;
    *) echo "unknown arg: $1" >&2; exit 2 ;;
  esac
done
# Only the two published triples ever reach a URL.
case "$TRIPLE" in
  ""|aarch64-apple-darwin|x86_64-unknown-linux-gnu) ;;
  *) echo "ERROR: no prebuilt artifact is published for '$TRIPLE' (published: aarch64-apple-darwin, x86_64-unknown-linux-gnu)" >&2; exit 2 ;;
esac
if [ "$ROLLBACK" = "1" ] && [ -n "$TAG" ]; then
  echo "ERROR: choose either --tag or --rollback, not both. Nothing was changed." >&2
  exit 2
fi
# A floored run never rolls back.
if [ "$ROLLBACK" = "1" ] && [ -n "$FLOOR" ]; then
  echo "Going back to the previous version needs the owner. Nothing was changed." >&2
  exit 3
fi

if [ -z "$TRIPLE" ]; then
  echo "ERROR: no prebuilt artifact exists for $(uname -s)/$(uname -m) — published triples: aarch64-apple-darwin, x86_64-unknown-linux-gnu (pass --triple to override)" >&2
  exit 2
fi

# Exit 5 = Homebrew manages this install; exit 6 = this install can't be updated where it is. Both
# change nothing.
#
# A Homebrew-managed install must be upgraded by Homebrew: this script installs
# into $BIN_DIR, which is not on a brew user's PATH, so a shadow copy would never
# be the binary the user runs. Refuse with the real remedy.
#
# Two cases:
#   * BIN_DIR was NOT chosen (the default): refuse if the binary the user
#     actually runs is brew-managed;
#   * BIN_DIR WAS chosen and points into the brew prefix: refuse regardless,
#     because writing there overwrites a formula's files behind brew.
#
# A Homebrew file always lives under a Cellar folder, so that is refused even when `brew` itself is
# not on the PATH Orbit was started with.
case "$BIN_DIR/" in
  */Cellar/orbit-mcp/*|*/Cellar/orbit-mcp-readonly/*)
    FORMULA="${BIN_DIR##*/Cellar/}"
    FORMULA="${FORMULA%%/*}"
    echo "ERROR: this install is managed by Homebrew ($MAIN) — run: brew upgrade $FORMULA" >&2
    exit 5 ;;
esac
if command -v brew >/dev/null 2>&1; then
  BREW_PREFIX=$(brew --prefix 2>/dev/null || true)
  if [ -n "${ORBIT_BIN_DIR:-}" ]; then
    RUNNING_BIN="$MAIN"
  else
    RUNNING_BIN=$(command -v orbit-mcp 2>/dev/null || true)
  fi
  # Only when an Orbit formula is installed: a binary copied by hand under the prefix
  # (/usr/local/bin on an Intel Mac) is not Homebrew's.
  FORMULA=""
  brew list --formula orbit-mcp >/dev/null 2>&1 && FORMULA="orbit-mcp"
  brew list --formula orbit-mcp-readonly >/dev/null 2>&1 && FORMULA="orbit-mcp-readonly"
  if [ -n "$FORMULA" ] && [ -n "$RUNNING_BIN" ] && [ -n "$BREW_PREFIX" ] && case "$RUNNING_BIN" in "$BREW_PREFIX"/*) true ;; *) false ;; esac; then
    echo "ERROR: this install is managed by Homebrew ($RUNNING_BIN) — run: brew upgrade $FORMULA" >&2
    echo "  (self-update installs to $BIN_DIR, which your PATH would never see)" >&2
    exit 5
  fi
fi

# The VARIANT comes from the installed binary's own --version bracket. The
# read-only build's security claim is "signing is compiled OUT" — an updater
# that always fetched the read-write tarball un-compiled it.
#
# `orbit-mcp self-update` passes the variant of the Orbit that is running. An installed binary that
# names the other variant is refused, and so is one that names neither: guessing could turn a
# read-only install into one that signs.
VARIANT="${ORBIT_VARIANT:-}"
ON_DISK=""
if [ -x "$MAIN" ]; then
  ON_DISK_LINE=$("$MAIN" --version 2>/dev/null || true)
  case "$ON_DISK_LINE" in
    *"[read-only]"*) ON_DISK="read-only" ;;
    *"[read-write]"*) ON_DISK="read-write" ;;
  esac
  if [ -z "$VARIANT" ] && [ -z "$ON_DISK" ]; then
    echo "ERROR: $MAIN doesn't say whether it is the read-only or the read-write Orbit, so it can't be updated. Nothing was changed. Install the release again by hand." >&2
    exit 6
  fi
fi
if [ -n "$VARIANT" ] && [ -n "$ON_DISK" ] && [ "$VARIANT" != "$ON_DISK" ]; then
  echo "ERROR: the Orbit installed in $BIN_DIR is [$ON_DISK] but the one running is [$VARIANT]. Restart Orbit, then update again. Nothing was changed." >&2
  exit 6
fi
VARIANT="${VARIANT:-${ON_DISK:-read-write}}"
case "$VARIANT" in
  read-only|read-write) ;;
  *) echo "ERROR: unknown variant '$VARIANT' (read-only or read-write)" >&2; exit 2 ;;
esac
# A floored run never installs anything older than what is installed now
# either: the INSTALLED binary (ours, already trusted) raises the floor.
if [ -n "$FLOOR" ] && [ -x "$MAIN" ]; then
  INSTALLED_VER=$("$MAIN" --version 2>/dev/null \
    | sed -n 's/.* \([0-9][0-9]*\.[0-9][0-9]*\.[0-9][0-9]*\(-rc\.[0-9][0-9]*\)\{0,1\}\) .*/\1/p' | head -1 || true)
  if [ -n "$INSTALLED_VER" ] && version_key "$INSTALLED_VER" >/dev/null && version_older "$FLOOR" "$INSTALLED_VER"; then
    FLOOR="$INSTALLED_VER"
  fi
fi

# A folder Orbit may not write to, or a share/ that holds more than a release puts there (an archive
# unpacked into a folder used for other things), is left alone.
if [ -d "$BIN_DIR" ] && [ ! -w "$BIN_DIR" ]; then
  echo "ERROR: Orbit can't write to its own folder, $BIN_DIR, so it can't update itself. Nothing was changed. Unpack the new release there with an account that can." >&2
  exit 6
fi
# Only a folder (and an Orbit file) of this user's own, which no one else can write to: in a shared
# folder another account could put a link where the update writes, and the swap would follow it.
# Group write is fine only for the user's own group (the usual umask 002 on Linux); never on macOS,
# where every account shares the primary group "staff".
own_and_closed() {
  if [ "$(uname -s)" = "Darwin" ]; then
    [ -n "$(find "$1" -maxdepth 0 -user "$(id -u)" ! -perm -o+w ! -perm -g+w 2>/dev/null)" ]
  else
    [ -n "$(find "$1" -maxdepth 0 -user "$(id -u)" ! -perm -o+w \( ! -perm -g+w -o -group "$(id -g)" \) 2>/dev/null)" ]
  fi
}
# The docs and skills folder, and the folder it is swapped in, too: the agent reads what is there.
for path in "$BIN_DIR" "$MAIN" "$SHARE_DIR" "$(dirname "$SHARE_DIR")"; do
  if [ -e "$path" ] && ! own_and_closed "$path"; then
    echo "ERROR: $path belongs to another account or others can change it, so Orbit won't update itself there. Nothing was changed. Keep Orbit in a folder of your own." >&2
    exit 6
  fi
done
if [ "$UNPACKED" = "1" ]; then
  for entry in "$SHARE_DIR"/* "$SHARE_DIR"/.[!.]*; do
    [ -e "$entry" ] || [ -L "$entry" ] || continue
    case "${entry##*/}" in
      example.config.toml|README.md|LICENSE|watchdog.example.toml|BEHAVIOR-CHANGELOG.md|package-manifest-schema.md|docs|skills|base-anvil|anvil|.DS_Store) ;;
      *)
        echo "ERROR: $SHARE_DIR holds files that are not Orbit's, so Orbit won't replace it. Nothing was changed. Unpack the new release by hand." >&2
        exit 6 ;;
    esac
  done
fi

# ── one update at a time, across processes ──────────────────────────────────
# Every MCP client runs its own server, the owner page and the CLI are further
# processes, so an in-process lock can't keep them apart; two runs would
# overwrite the rollback copy and could half-swap share/.
#
# The lock is a FILE created with the shell's exclusive create (`set -C`),
# holding its owner's PID. Never an external `mkdir`: uutils' mkdir lets several
# concurrent callers succeed. It is live only while that PID is alive AND is an
# updater. A stale lock is taken over under a short takeover lock, by renaming it
# aside (one rename wins) and checking the moved PID is still the dead one. A
# lock whose PID can't be read yet is being written: busy, unless untouched for
# a minute. A run removes the lock only if the PID inside is its own, and that
# removal never changes its exit code. Exit 4 = another update is running,
# nothing changed.
#
# The path is also the one earlier releases used for their lock DIRECTORY, read
# the same way (its PID is in pid), so a live or stale one is handled like any lock.
LOCK="$BIN_DIR/.update.lock"
TAKEOVER="$BIN_DIR/.update.lock.takeover"
WORK=""
# Whether $1 holds exactly this run's PID (a file lock this run made).
ours() { [ -f "$1" ] && [ "$(cat "$1" 2>/dev/null || true)" = "$$" ]; }
cleanup() {
  [ -z "$WORK" ] || rm -rf "$WORK" 2>/dev/null || true
  # Copies prepared for a swap that never happened (a full disk, say): nothing installed changed.
  local f
  for f in ${PREPARED[@]+"${PREPARED[@]}"}; do rm -rf "$f" 2>/dev/null || true; done
  # Only a lock holding this run's PID is removed, never one another run has
  # since taken over; a failed removal must not change the exit code under `set -e`.
  if [ "${LOCK_HELD:-0}" = "1" ] && ours "$LOCK"; then
    rm -f "$LOCK" 2>/dev/null || true
  fi
}
trap cleanup EXIT
mkdir -p "$BIN_DIR"
busy() {
  echo "Another update is already running. Try again when it has finished. Nothing was changed. (If no update is running, delete $LOCK and try again.)" >&2
  exit 4
}
# Exclusive create with the PID in it; fails when anything is at $1.
claim() { ( set -C; echo "$$" > "$1" ) 2>/dev/null; }
lock_pid() {
  local pid
  if [ -d "$1" ]; then pid=$(cat "$1/pid" 2>/dev/null || true); else pid=$(cat "$1" 2>/dev/null || true); fi
  case "$pid" in *[!0-9]*) pid="" ;; esac
  echo "$pid"
}
# Alive AND an updater: a PID the system reused for something else is stale.
# `ps` output is read whole before matching: `ps | grep -q` under pipefail
# fails on SIGPIPE and would make a live updater look stale.
# A lock holding this run's own PID was left by an earlier process that had the same PID (this
# run has not written the lock yet): never a live holder, or this run would wait on itself.
holder_alive() {
  [ -n "$1" ] && [ "$1" != "$$" ] && kill -0 "$1" 2>/dev/null || return 1
  local cmd
  cmd=$(ps -p "$1" -o command= 2>/dev/null || true)
  case "$cmd" in *self-update*) return 0 ;; esac
  return 1
}
# A lock with no PID is stale only when nothing at it changed for a minute.
untouched_for_a_minute() {
  [ -e "$1" ] && [ -z "$(find "$1" -maxdepth 1 ! -mmin +1 2>/dev/null)" ]
}
# Whether the lock at $1 is still the stale one seen as $2 (a PID, or "" for
# a lock with no PID).
still_stale() {
  [ "$(lock_pid "$1")" = "$2" ] || return 1
  if [ -n "$2" ]; then ! holder_alive "$2"; else untouched_for_a_minute "$1"; fi
}
if ! claim "$LOCK"; then
  HOLDER=$(lock_pid "$LOCK")
  if [ -n "$HOLDER" ]; then
    holder_alive "$HOLDER" && busy
  else
    untouched_for_a_minute "$LOCK" || busy
  fi
  # Stale. Takeovers run one at a time; a takeover lock left by a killed run
  # (a takeover lasts milliseconds) is cleared after a minute.
  if [ -e "$TAKEOVER" ] && [ -n "$(find "$TAKEOVER" -maxdepth 0 -mmin +1 2>/dev/null)" ]; then
    rm -rf "$TAKEOVER" 2>/dev/null || true
  fi
  claim "$TAKEOVER" || busy
  TOOK=0
  if [ ! -e "$LOCK" ]; then
    claim "$LOCK" && TOOK=1
  elif still_stale "$LOCK" "$HOLDER"; then
    STALE="$LOCK.stale.$$"
    if mv "$LOCK" "$STALE" 2>/dev/null && [ "$(lock_pid "$STALE")" = "$HOLDER" ]; then
      rm -rf "$STALE" 2>/dev/null || true
      claim "$LOCK" && TOOK=1
    fi
  fi
  if ours "$TAKEOVER"; then rm -f "$TAKEOVER" 2>/dev/null || true; fi
  [ "$TOOK" = "1" ] || busy
fi
LOCK_HELD=1
# Test seam (tests call the script directly; production runs with a cleared
# environment): prove no two runs ever hold the lock at once.
if [ -n "${ORBIT_LOCK_PROBE:-}" ]; then
  # The same exclusive create as the lock: an external mkdir can't prove
  # anything on a system whose mkdir isn't exclusive.
  if ( set -C; : > "$ORBIT_LOCK_PROBE/inside" ) 2>/dev/null; then
    sleep 0.3
    rm -f "$ORBIT_LOCK_PROBE/inside"
  else
    touch "$ORBIT_LOCK_PROBE/OVERLAP"
  fi
fi

sha256() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | awk '{print $1}';
  else shasum -a 256 "$1" | awk '{print $1}'; fi
}

restart_services() {
  [ "${ORBIT_SKIP_SERVICES:-0}" = "1" ] && { echo "services: skipped (ORBIT_SKIP_SERVICES)"; return 0; }
  if ! command -v launchctl >/dev/null 2>&1; then echo "services: launchctl not present — restart your host services manually"; return 0; fi
  # Order matters: the watchdog first, then the MCP server LAST (the caller
  # may be talking through it).
  #
  # `feed-server` stays in the match pattern so a host that still runs one
  # has it restarted.
  local labels
  labels=$(launchctl list 2>/dev/null | awk '{print $3}' | grep -iE 'feed-server|orbit' || true)
  local ordered=""
  for pat in feed-server watchdog mcp; do
    ordered+=" $(echo "$labels" | grep -i "$pat" || true)"
  done
  local any=0
  for l in $ordered; do
    [ -n "$l" ] || continue
    any=1
    echo "restarting service: $l"
    launchctl kickstart -k "gui/$(id -u)/$l" 2>/dev/null || echo "  (kickstart failed for $l — restart manually)"
  done
  [ "$any" = "1" ] || echo "services: no Orbit launchd services found — if you run them another way, restart manually"
}

# ── rollback: one command, previous binary back + restart ───────────────────
if [ "$ROLLBACK" = "1" ]; then
  restored=0
  for bin in orbit-watchdog orbit-mcp; do
    at=$(installed "$bin")
    if [ -f "$at.prev" ]; then
      # The kept copy must be this install's variant: going back never changes read-only to read-write.
      if [ "$bin" = "orbit-mcp" ]; then
        case "$("$at.prev" --version 2>/dev/null || true)" in
          *"[$VARIANT]"*) ;;
          *) echo "ERROR: the kept previous version in $BIN_DIR is not the [$VARIANT] Orbit, so Orbit won't go back to it. Nothing was changed." >&2; exit 6 ;;
        esac
      fi
      mv -f "$at" "$at.rolledback" 2>/dev/null || true
      mv -f "$at.prev" "$at"
      restored=1
      echo "rolled back: $bin"
    fi
  done
  if [ "$restored" = "0" ]; then echo "ERROR: no *.prev binaries to roll back to in $BIN_DIR" >&2; exit 1; fi
  if [ -d "$SHARE_DIR.prev" ]; then
    rm -rf "$SHARE_DIR.rolledback"
    [ ! -e "$SHARE_DIR" ] || mv "$SHARE_DIR" "$SHARE_DIR.rolledback"
    mv "$SHARE_DIR.prev" "$SHARE_DIR"
  else
    echo "note: no previous bundled guidance; reload skills matching the restored binary" >&2
  fi
  if [ "$UNPACKED" = "1" ] && [ -f "$BIN_DIR/BUILD-INFO.prev" ]; then
    mv -f "$BIN_DIR/BUILD-INFO.prev" "$BIN_DIR/BUILD-INFO"
  fi
  restart_services
  echo "running: $("$MAIN" --version)"
  exit 0
fi

# ── resolve target tag ──────────────────────────────────────────────────────
# The newest STABLE release first: `/releases/latest` redirects to it, and the
# tag is the last path segment of the redirect target. Unauthenticated, and no
# jq dependency. With no stable release yet it redirects to `/releases`.
#
# No stable release yet (Orbit's tap starts on a prerelease): fall back to the
# newest release of any kind from the public releases list, so an rc-only
# install can still update. A stable release in that list still wins, so a
# failed redirect never moves anyone onto a prerelease when a stable exists.
if [ -z "$TAG" ]; then
  if [ "$SOURCE" = "https" ]; then
    LOC=$(curl -q --proto '=https' --proto-redir '=https' -fsSLI -o /dev/null -w '%{url_effective}' \
            "$RELEASES_URL/latest" 2>/dev/null || true)
    TAG="${LOC##*/}"
    case "$TAG" in
      ""|*releases*|*"$DIST_REPO"*)
        TAG=""
        LIST=$(curl -q --proto '=https' --proto-redir '=https' -fsSL -H 'Accept: application/vnd.github+json' \
                 "https://api.github.com/repos/$DIST_REPO/releases?per_page=30" 2>/dev/null || true)
        # Split to one key per line (the JSON may arrive on one line) and read
        # only `tag_name`. Stable vs prerelease comes from the TAG ITSELF, not
        # from each release's `prerelease` field, so nothing depends on the
        # order of keys inside a release object: `vX.Y.Z` is stable and
        # `vX.Y.Z-rc.N` is a prerelease, exactly as release.yml marks them
        # (`--prerelease` for any tag containing `-`). Every other shape is
        # ignored. Chosen by VERSION, not list order: the highest stable if
        # any exists, else the highest rc (every part numeric, so rc.10 beats
        # rc.2). Plain POSIX awk: macOS's BSD awk and bash 3.2 run it, with no
        # `sort -V` and no jq.
        PICK=$(printf '%s\n' "$LIST" | tr ',{}[]' '\n\n\n\n\n' | awk -F'"' '
          # "X.Y.Z" for vX.Y.Z, "X.Y.Z.N" for vX.Y.Z-rc.N, else "".
          function key(tag,   i) {
            if (tag ~ /^v[0-9]+\.[0-9]+\.[0-9]+$/) return substr(tag, 2)
            if (tag ~ /^v[0-9]+\.[0-9]+\.[0-9]+-rc\.[0-9]+$/) {
              i = index(tag, "-")
              return substr(tag, 2, i - 2) "." substr(tag, i + 4)
            }
            return ""
          }
          # 1 when version key a is higher than b (same number of parts).
          function higher(a, b,   x, y, n, i) {
            if (b == "") return 1
            n = split(a, x, ".")
            split(b, y, ".")
            for (i = 1; i <= n; i++) {
              if (x[i] + 0 > y[i] + 0) return 1
              if (x[i] + 0 < y[i] + 0) return 0
            }
            return 0
          }
          /"tag_name"[[:space:]]*:/ {
            t = $4
            k = key(t)
            if (k == "") next
            n = split(k, parts, ".")
            if (n == 3 && higher(k, sk)) { sk = k; stable = t }
            if (n == 4 && higher(k, pk)) { pk = k; pre = t }
          }
          END { if (stable != "") print "stable " stable; else if (pre != "") print "pre " pre }')
        TAG="${PICK#* }"
        case "$PICK" in
          "pre "*) echo "No stable release yet, so updating to the newest test release, ${TAG}." >&2 ;;
          "stable "*) ;;
          *)
            echo "Could not find a release to update to. Check your internet connection and try again." >&2
            exit 1 ;;
        esac
        ;;
    esac
  else
    echo "ERROR: --tag is required with a local ORBIT_UPDATE_SOURCE" >&2; exit 2
  fi
fi
# Whichever way the name was found, it must have the one strict shape before
# it is used in a URL or a path.
valid_tag "$TAG" || refuse_name "$TAG"
# The tag's version VERBATIM, prerelease suffix included: `release.yml` refuses
# to publish a binary whose `--version` is not exactly `${GITHUB_REF_NAME#v}`,
# and every route to a prerelease runs through this comparison.
VER_TAG="${TAG#v}"
if [ -n "$FLOOR" ] && version_older "$VER_TAG" "$FLOOR"; then
  echo "Orbit $VER_TAG is older than the version you have ($FLOOR). Going back to an earlier version needs the owner. Nothing was changed." >&2
  exit 3
fi
# A chosen release from an unattended shell must be newer than the installed binary, by version.
# An installed version that can't be read refuses too.
if [ "$NEWER_ONLY" = "1" ] && [ -z "$INSTALLED_VER" ]; then
  echo "Orbit couldn't read the version installed, so it can't tell whether $VER_TAG is newer. Nothing was changed." >&2
  exit 3
fi
if [ "$NEWER_ONLY" = "1" ] && ! version_older "$INSTALLED_VER" "$VER_TAG"; then
  echo "Orbit $VER_TAG is not newer than the version installed ($INSTALLED_VER). Nothing was changed." >&2
  exit 3
fi
if [ "$VARIANT" = "read-only" ]; then
  ARTIFACT="orbit-mcp-readonly-$TRIPLE.tar.xz"
  BINS="orbit-mcp"
else
  ARTIFACT="orbit-mcp-$TRIPLE.tar.xz"
  BINS="orbit-mcp orbit-watchdog"
fi
BASE_URL="$RELEASES_URL/download/$TAG"

# Escape hatch for verifying the resolved URL without downloading anything.
# Placed before any lookup so it is genuinely offline.
if [ "${ORBIT_PRINT_URL:-0}" = "1" ]; then
  echo "$BASE_URL/$ARTIFACT"
  exit 0
fi

EXPECT_SHA="${ORBIT_EXPECT_SHA:-}"

# ── download + checksum (NEVER a compile fallback) ──────────────────────────
WORK=$(mktemp -d)
# curl failed before any HTTP answer (no network, DNS, proxy, TLS): say so,
# rather than suggesting the release is missing.
unreachable() {
  echo "ERROR: Orbit couldn't reach GitHub to download the update. Check the internet connection (and proxy, if you use one), then try again. Nothing was changed." >&2
  exit 1
}
if [ "$SOURCE" = "https" ]; then
  rc=0
  curl -q --proto '=https' --proto-redir '=https' -fsSL -o "$WORK/$ARTIFACT" "$BASE_URL/$ARTIFACT" 2>"$WORK/dl.err" || rc=$?
  [ "$rc" = "0" ] || [ "$rc" = "22" ] || unreachable
  if [ "$rc" != "0" ]; then
    echo "ERROR: no prebuilt artifact for $TAG/$TRIPLE at $BASE_URL — CI may still be building; retry shortly. (Building from source is for contributors only — NEVER compile on a running host.)" >&2
    sed 's/^/  curl: /' "$WORK/dl.err" >&2 || true
    exit 1
  fi
  rc=0
  curl -q --proto '=https' --proto-redir '=https' -fsSL -o "$WORK/SHA256SUMS" "$BASE_URL/SHA256SUMS" 2>"$WORK/sums.err" || rc=$?
  [ "$rc" = "0" ] || [ "$rc" = "22" ] || unreachable
  if [ "$rc" != "0" ]; then
    echo "ERROR: $TAG publishes no SHA256SUMS — REFUSING to install an unverified binary" >&2
    sed 's/^/  curl: /' "$WORK/sums.err" >&2 || true
    exit 1
  fi
else
  cp "$SOURCE/$ARTIFACT" "$SOURCE/SHA256SUMS" "$WORK/" 2>/dev/null || {
    echo "ERROR: no prebuilt artifact $ARTIFACT for $TAG/$TRIPLE at $SOURCE — retry when it is published; never compile on the host" >&2; exit 1; }
fi
WANT=$(grep " $ARTIFACT\$" "$WORK/SHA256SUMS" | awk '{print $1}' || true)
[ -n "$WANT" ] || { echo "ERROR: $ARTIFACT not listed in SHA256SUMS" >&2; exit 1; }
GOT=$(sha256 "$WORK/$ARTIFACT")
if [ "$GOT" != "$WANT" ]; then
  echo "ERROR: checksum mismatch for $ARTIFACT (want $WANT, got $GOT) — ABORTING, nothing installed" >&2
  exit 1
fi

# ── stage → verify → atomic swap (prev kept) ────────────────────────────────
# Nothing extracted here is executed before the swap. The checksum above says
# these are the published bytes; BUILD-INFO inside them says which release,
# commit and variant they are.
mkdir -p "$BIN_DIR"
STAGE="$WORK/stage"
mkdir -p "$STAGE"
tar --no-same-owner -xJf "$WORK/$ARTIFACT" -C "$STAGE"
INFO="$STAGE/BUILD-INFO"
if [ ! -f "$INFO" ] || [ -L "$INFO" ]; then
  echo "ERROR: $TAG does not describe itself (no BUILD-INFO in $ARTIFACT), so it can't be checked — ABORTING, nothing swapped. Releases from before 0.1.3-rc.3 can be installed with Homebrew or by hand." >&2
  exit 1
fi
info() { sed -n "s/^$1=//p" "$INFO" | head -1; }
INFO_VERSION=$(info version)
INFO_COMMIT=$(info commit)
INFO_VARIANT=$(info variant)
INFO_TRIPLE=$(info triple)
echo "staged: $INFO_VERSION ($INFO_COMMIT) [$INFO_VARIANT]"
if [ "$INFO_VERSION" != "$VER_TAG" ]; then
  echo "ERROR: staged release is '$INFO_VERSION', expected version $VER_TAG ($TAG) — ABORTING, nothing swapped" >&2
  exit 1
fi
# The variant assertion: a cross-variant artifact (whatever mislabeling or
# override produced it) HARD-ABORTS before the swap. This is what makes
# "the read-only binary's update path can never select the write artifact"
# a property of the swap, not just of the selection above.
if [ "$INFO_VARIANT" != "$VARIANT" ]; then
  echo "ERROR: staged release is [$INFO_VARIANT] but this install is [$VARIANT] — cross-variant update REFUSED, nothing swapped (a read-only appliance must never be promoted to a signing build by its updater)" >&2
  exit 1
fi
if [ "$INFO_TRIPLE" != "$TRIPLE" ]; then
  echo "ERROR: staged release is built for '$INFO_TRIPLE', not $TRIPLE — ABORTING, nothing swapped" >&2
  exit 1
fi
case "$INFO_COMMIT" in
  ""|*[!0-9a-f]*) echo "ERROR: staged release names no valid commit — ABORTING, nothing swapped" >&2; exit 1 ;;
esac
if [ "${#INFO_COMMIT}" -lt 7 ] || [ "${#INFO_COMMIT}" -gt 40 ]; then
  echo "ERROR: staged release names no valid commit — ABORTING, nothing swapped" >&2; exit 1
fi
if [ -n "$EXPECT_SHA" ]; then
  case "$INFO_COMMIT" in
    "$EXPECT_SHA"*) ;;
    *) echo "ERROR: staged release commit does not match $TAG (expected $EXPECT_SHA, found $INFO_COMMIT) — ABORTING" >&2; exit 1 ;;
  esac
fi
# The read-only artifact carries the DISTINCT name `orbit-mcp-readonly` so
# the tarball self-identifies; the installed COMMAND is `orbit-mcp` for both
# variants. Both layouts are accepted (older tarballs carry the canonical
# name); absence of both is caught by the per-binary check below.
if [ "$VARIANT" = "read-only" ] && [ -f "$STAGE/orbit-mcp-readonly" ]; then
  mv -f "$STAGE/orbit-mcp-readonly" "$STAGE/orbit-mcp"
fi
for bin in $BINS; do
  if [ ! -f "$STAGE/$bin" ] || [ -L "$STAGE/$bin" ]; then
    echo "ERROR: $bin missing from artifact" >&2; exit 1
  fi
  chmod +x "$STAGE/$bin"
done
# Same version, commit and variant already installed: keep the binaries and
# rollback slots; verified bundled guidance is still refreshed below. Read
# from the installed binary, which is ours, never from the staged one.
#
# When the staged version equals the installed version, the rollback copies
# (*.prev) are never touched. Installed bytes equal to the verified release:
# nothing is swapped (guidance still refreshed). Same version, different bytes
# (a damaged install): the binary is repaired, *.prev left as it is.
BINARY_CURRENT=0
SAME_VERSION=0
if [ -x "$MAIN" ]; then
  CURRENT=$("$MAIN" --version 2>/dev/null || true)
  if echo "$CURRENT" | grep -qF -- " $VER_TAG " && echo "$CURRENT" | grep -qF -- "[$VARIANT]"; then
    SAME_VERSION=1
  fi
  # An installed binary that can't say its version (damaged, won't run) is an
  # unknown version: it is repaired, and *.prev (the last good copy) is kept.
  if [ -z "$CURRENT" ]; then
    SAME_VERSION=1
  fi
  BINARY_CURRENT=1
  for bin in $BINS; do
    cmp -s "$(installed "$bin")" "$STAGE/$bin" || BINARY_CURRENT=0
  done
fi
# New write releases carry the Base backend and its exact build receipt.
# Older artifacts remain installable; never download an unpinned fallback.
BASE_BUNDLED=0
BASE_RUNTIME="$STAGE/share/base-anvil/orbit-base-anvil"
if [ "$VARIANT" = "read-write" ] && { [ -e "$BASE_RUNTIME" ] || [ -e "$STAGE/share/base-anvil/BUILD-INFO" ]; }; then
  BASE_INFO="$STAGE/share/base-anvil/BUILD-INFO"
  [ -f "$BASE_RUNTIME" ] && [ ! -L "$BASE_RUNTIME" ] && [ -f "$BASE_INFO" ] || {
    echo "ERROR: incomplete bundled Base backend — nothing swapped" >&2; exit 1;
  }
  BASE_SHA=$(sed -n 's/^binary_sha256=//p' "$BASE_INFO")
  BASE_COMMIT=$(sed -n 's/^source_commit=//p' "$BASE_INFO")
  BASE_TRIPLE=$(sed -n 's/^triple=//p' "$BASE_INFO")
  case "$BASE_SHA$BASE_COMMIT" in
    *[!0-9a-f]*) echo "ERROR: non-hex Base backend identity — nothing swapped" >&2; exit 1 ;;
  esac
  [ "$BASE_TRIPLE" = "$TRIPLE" ] && [ "${#BASE_SHA}" = "64" ] && [ "${#BASE_COMMIT}" = "40" ] || {
    echo "ERROR: invalid bundled Base backend identity — nothing swapped" >&2; exit 1;
  }
  [ "$(sha256 "$BASE_RUNTIME")" = "$BASE_SHA" ] || {
    echo "ERROR: bundled Base backend checksum mismatch — nothing swapped" >&2; exit 1;
  }
  chmod +x "$BASE_RUNTIME"
  "$BASE_RUNTIME" --version > "$WORK/base-version" || {
    echo "ERROR: bundled Base backend doesn't run — nothing swapped" >&2; exit 1;
  }
  grep -Fq -- "$BASE_COMMIT" "$WORK/base-version" || {
    echo "ERROR: bundled Base backend source mismatch — nothing swapped" >&2; exit 1;
  }
  BASE_BUNDLED=1
fi
# The pinned stock anvil (Linux write release) gets the same receipt check.
STOCK_RUNTIME="$STAGE/share/anvil/orbit-anvil"
if [ "$VARIANT" = "read-write" ] && { [ -e "$STOCK_RUNTIME" ] || [ -e "$STAGE/share/anvil/BUILD-INFO" ]; }; then
  STOCK_INFO="$STAGE/share/anvil/BUILD-INFO"
  [ -f "$STOCK_RUNTIME" ] && [ ! -L "$STOCK_RUNTIME" ] && [ -f "$STOCK_INFO" ] || {
    echo "ERROR: incomplete bundled stock anvil — nothing swapped" >&2; exit 1;
  }
  STOCK_SHA=$(sed -n 's/^binary_sha256=//p' "$STOCK_INFO")
  STOCK_COMMIT=$(sed -n 's/^source_commit=//p' "$STOCK_INFO")
  STOCK_TRIPLE=$(sed -n 's/^triple=//p' "$STOCK_INFO")
  case "$STOCK_SHA$STOCK_COMMIT" in
    *[!0-9a-f]*) echo "ERROR: non-hex stock anvil identity — nothing swapped" >&2; exit 1 ;;
  esac
  [ "$STOCK_TRIPLE" = "$TRIPLE" ] && [ "${#STOCK_SHA}" = "64" ] && [ "${#STOCK_COMMIT}" = "40" ] || {
    echo "ERROR: invalid bundled stock anvil identity — nothing swapped" >&2; exit 1;
  }
  [ "$(sha256 "$STOCK_RUNTIME")" = "$STOCK_SHA" ] || {
    echo "ERROR: bundled stock anvil checksum mismatch — nothing swapped" >&2; exit 1;
  }
  chmod +x "$STOCK_RUNTIME"
  "$STOCK_RUNTIME" --version > "$WORK/stock-version" || {
    echo "ERROR: bundled stock anvil doesn't run — nothing swapped" >&2; exit 1;
  }
  grep -Fq -- "$STOCK_COMMIT" "$WORK/stock-version" || {
    echo "ERROR: bundled stock anvil source mismatch — nothing swapped" >&2; exit 1;
  }
fi
# Every copy is made before anything installed changes, so a copy that fails (a full disk) leaves
# the install as it was; then only renames remain, which don't fail for space.
PREPARED=()
prepare_copy() { # <from> <to>
  rm -f "$2"
  PREPARED+=("$2")
  cp -p "$1" "$2"
}
if [ "$BINARY_CURRENT" != "1" ]; then
  for bin in $BINS; do
    at=$(installed "$bin")
    prepare_copy "$STAGE/$bin" "$at.staging"
    if [ -f "$at" ] && [ "$SAME_VERSION" != "1" ]; then prepare_copy "$at" "$at.prev.staging"; fi
  done
  if [ "$UNPACKED" = "1" ]; then
    prepare_copy "$INFO" "$BIN_DIR/BUILD-INFO.staging"
    [ "$SAME_VERSION" = "1" ] || prepare_copy "$BIN_DIR/BUILD-INFO" "$BIN_DIR/BUILD-INFO.prev.staging"
  fi
fi
# Skills and referenced docs are part of the verified payload. Refresh even
# when the binary is current: older updaters installed no share tree at all.
# Stage on the destination filesystem before touching the installed bundle.
if [ -d "$STAGE/share" ]; then
  mkdir -p "$(dirname "$SHARE_DIR")"
  SHARE_STAGE=$(mktemp -d "${SHARE_DIR}.staging.XXXXXX")
  PREPARED+=("$SHARE_STAGE")
  cp -R "$STAGE/share/." "$SHARE_STAGE/"
  if [ "$BINARY_CURRENT" = "1" ] || [ "$SAME_VERSION" = "1" ]; then
    # Preserve the previous-version bundle for a later binary rollback.
    rm -rf "$SHARE_DIR.replaced"
    [ ! -e "$SHARE_DIR" ] || mv "$SHARE_DIR" "$SHARE_DIR.replaced"
  else
    rm -rf "$SHARE_DIR.prev"
    [ ! -e "$SHARE_DIR" ] || mv "$SHARE_DIR" "$SHARE_DIR.prev"
  fi
  mv "$SHARE_STAGE" "$SHARE_DIR"
  rm -rf "$SHARE_DIR.replaced"
  echo "bundled skills refreshed: $SHARE_DIR/skills"
  echo "Reload these skills in your host; separately copied host skills are not automatically replaced."
else
  echo "note: legacy artifact has no share/ bundle; refresh host skills separately" >&2
fi
if [ "$BASE_BUNDLED" = "1" ]; then
  # Shared payloads are also installed by older updaters. The executable
  # resolver supports that path even before this convenience link exists.
  BASE_INSTALLED="$(cd "$SHARE_DIR/base-anvil" && pwd)/orbit-base-anvil"
  ln -sf "$BASE_INSTALLED" "$BIN_DIR/orbit-base-anvil"
  echo "bundled Base backend ready"
fi
if [ "$BINARY_CURRENT" = "1" ]; then
  echo "up to date ($TAG): binary unchanged; bundled guidance refreshed when available"
  exit 0
fi
# Only renames from here (each atomic; the old inode lives on for a running process).
for bin in $BINS; do
  at=$(installed "$bin")
  [ ! -f "$at.prev.staging" ] || mv -f "$at.prev.staging" "$at.prev"
  mv -f "$at.staging" "$at"
done
# The folder says which release it holds.
if [ "$UNPACKED" = "1" ]; then
  [ ! -f "$BIN_DIR/BUILD-INFO.prev.staging" ] || mv -f "$BIN_DIR/BUILD-INFO.prev.staging" "$BIN_DIR/BUILD-INFO.prev"
  mv -f "$BIN_DIR/BUILD-INFO.staging" "$BIN_DIR/BUILD-INFO"
fi

restart_services
echo "running: $("$MAIN" --version)"
echo "rollback available: orbit-mcp self-update --rollback (restores *.prev)"
