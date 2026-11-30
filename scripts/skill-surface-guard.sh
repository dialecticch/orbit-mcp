#!/usr/bin/env bash
# Skill-surface guard: the shipped skills must describe the product that ships
# beside them. A skill that teaches removed tools or cites paths the tarball does
# not contain sends agents to calls that do not exist.
#
# Two checks, both against SHIPPED BYTES:
#   (a) every tool-shaped reference in the shipped markdown must name a tool
#       in the BINARY'S OWN tools/list (dumped live over stdio — single
#       source, no hand-kept list), or be a listed non-tool identifier in
#       scripts/skill-surface-allowlist.txt;
#   (b) every path cited in the shipped markdown must resolve inside the
#       extracted tree.
#
# BEHAVIOR-CHANGELOG.md is exempt: its entries are history and legitimately
# name removed tools.
#
# Read-only builds: regions between `<!-- write-build-only -->` and
# `<!-- /write-build-only -->` document write-build tools; their tool
# references are skipped when the binary under test is read-only (and still
# fully checked against the write build's schema).
#
#     ./scripts/skill-surface-guard.sh dist/orbit-mcp-<triple>.tar.xz
#     ./scripts/skill-surface-guard.sh <extracted-dir>
set -euo pipefail

TARGET="${1:?usage: skill-surface-guard.sh <tarball.tar.xz | extracted-dir>}"
HERE="$(cd "$(dirname "$0")" && pwd)"
ALLOWLIST="$HERE/skill-surface-allowlist.txt"
[ -f "$ALLOWLIST" ] || { echo "guard: allowlist missing: $ALLOWLIST" >&2; exit 2; }

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

if [ -d "$TARGET" ]; then
  ROOT="$TARGET"
else
  tar -xJf "$TARGET" -C "$WORK"
  ROOT="$WORK"
fi
# The read-only artifact has a DISTINCT binary name so `tar -tf` answers which
# variant you have. Either name is accepted: the variant is decided by --version
# below, never by the filename.
BIN="$ROOT/orbit-mcp"
[ -x "$BIN" ] || BIN="$ROOT/orbit-mcp-readonly"
[ -x "$BIN" ] || {
  echo "guard: no orbit-mcp or orbit-mcp-readonly binary under $ROOT" >&2
  exit 2
}
SHARE="$ROOT/share"
[ -d "$SHARE" ] || { echo "guard: no share/ under $ROOT" >&2; exit 2; }

VARIANT="readwrite"
"$BIN" --version | grep -q '\[read-only\]' && VARIANT="readonly"

# ── dump the binary's live tool list over stdio (offline: dead-port RPC) ──
mkdir -p "$WORK/xdg/orbit"
cat > "$WORK/xdg/orbit/config.toml" <<EOF
[mcp]
position_index_db = "$WORK/t.db"
audit_log = "$WORK/audit.jsonl"

[rpc_urls]
mainnet = "http://127.0.0.1:1"

[fork]
probe = "off"

[safes.guard]
chain = "mainnet"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
default_context = true
EOF
GUIDE_NAMES=$(ls "$SHARE/skills")
{
  printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"skill-guard","version":"1"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","method":"notifications/initialized"}'
  printf '%s\n' '{"jsonrpc":"2.0","id":2,"method":"tools/list"}'
  # The SERVED guides, one call each (ids 100+).
  i=100
  for name in $GUIDE_NAMES; do
    printf '{"jsonrpc":"2.0","id":%d,"method":"tools/call","params":{"name":"get_guide","arguments":{"name":"%s"}}}\n' "$i" "$name"
    i=$((i+1))
  done
  sleep 8
} | XDG_CONFIG_HOME="$WORK/xdg" HOME="$WORK" "$BIN" > "$WORK/rpc.jsonl" 2>"$WORK/rpc.err" || true
BIN_VERSION=$("$BIN" --version | awk '{print $4}')

python3 - "$WORK/rpc.jsonl" "$SHARE" "$ALLOWLIST" "$VARIANT" "$WORK/served" "$BIN_VERSION" <<'PY'
import json, os, re, sys

rpc_out, share, allowlist_path, variant, served_dir, bin_version = sys.argv[1:7]

tools = None
for line in open(rpc_out):
    line = line.strip()
    if not line:
        continue
    # A non-JSON line on this stream means an in-process library print landed on
    # the protocol channel (what `stdio::claim()` prevents); report it readably.
    try:
        m = json.loads(line)
    except json.JSONDecodeError:
        sys.exit(
            f"guard: the binary emitted a NON-JSON line on the protocol stream, which is "
            f"the failure this surface exists to catch — an in-process print reached "
            f"stdout instead of stderr: {line!r}"
        )
    if m.get("id") == 2 and "result" in m:
        tools = {t["name"] for t in m["result"]["tools"]}
if tools is None:
    sys.exit("guard: the binary never answered tools/list — cannot check anything")
print(f"guard: {len(tools)} live tools ({variant} build)")
OPEN, CLOSE = "<!-- write-build-only -->", "<!-- /write-build-only -->"

def stamp(text, version):
    # Same rule as scripts/stamp-skill-version.py and guides::stamp_version.
    if "\n---\n" not in text:
        return text
    front, body = text.split("\n---\n", 1)
    front = re.sub(r"(?m)^( *)version:.*$", lambda m: m[1] + "version: " + version, front)
    return front + "\n---\n" + body

def strip(text):
    # Same rule as guides::strip_write_only.
    out, inside = [], False
    for line in text.splitlines(keepends=True):
        if OPEN in line:
            inside = True
            continue
        if CLOSE in line:
            inside = False
            rest = line[line.index(CLOSE) + len(CLOSE):].lstrip()
            if rest.strip():
                out.append(rest)
            continue
        if not inside:
            out.append(line)
    return "".join(out)

drift_findings = []
served = {}
for line in open(rpc_out):
    line = line.strip()
    if not line:
        continue
    m = json.loads(line)
    if isinstance(m.get("id"), int) and m["id"] >= 100 and "result" in m:
        payload = json.loads(m["result"]["content"][0]["text"])
        served[payload["name"]] = payload["guide"]
shipped_names = sorted(os.listdir(os.path.join(share, "skills")))
if sorted(served) != shipped_names:
    sys.exit(f"guard: get_guide served {sorted(served)}, the tree ships {shipped_names}")
drift = []
for name, text in served.items():
    disk = stamp(open(os.path.join(share, "skills", name, "SKILL.md"), encoding="utf-8").read(), bin_version)
    want = disk if variant == "readwrite" else strip(disk)
    if text != want:
        drift.append(name)
    os.makedirs(os.path.join(served_dir, "skills", name), exist_ok=True)
    with open(os.path.join(served_dir, "skills", name, "SKILL.md"), "w", encoding="utf-8") as f:
        f.write(text)
if drift:
    drift_findings.append(f"served guides differ from the shipped skills: {drift}")
else:
    print(f"guard: {len(served)} served guides equal the shipped skills ({variant})")


allow = set()
for line in open(allowlist_path):
    line = line.split("#", 1)[0].strip()
    if line:
        allow.add(line)

# The SKILLS tree only: SKILL.md files and their references are the agent's
# instructions and the guard's subject. The vendored schema contract and the
# changelog are not skills.
md_files = []
for dirpath, _dirs, files in os.walk(os.path.join(share, "skills")):
    for f in files:
        if f.endswith(".md") and f != "BEHAVIOR-CHANGELOG.md":
            md_files.append(os.path.join(dirpath, f))
if not md_files:
    sys.exit("guard: no shipped skill markdown found — the walk is broken")
served_files = []
for dirpath, _dirs, files in os.walk(os.path.join(served_dir, "skills")):
    for f in files:
        served_files.append(os.path.join(dirpath, f))

TOOL_SHAPE = re.compile(r"^[a-z][a-z0-9]*(?:_[a-z0-9]+)+$")
BACKTICKED = re.compile(r"`([^`\n]+)`")
# A bare call at line start inside a fence: `generate_onboarding_batch(safe)`.
FENCE_CALL = re.compile(r"^\s*([a-z][a-z0-9_]+)\(")
# `orbit-mcp <tool>` / `orbit-mcp call <tool>` inside a fence.
FENCE_CLI = re.compile(r"orbit-mcp\s+(?:call\s+)?([a-z][a-z0-9_]+)")
PATHISH = re.compile(
    r"\b((?:docs|references|share|skills|packaging|scripts)/[A-Za-z0-9_./-]+\.[A-Za-z0-9]+)"
)
WRITE_ONLY_OPEN = "<!-- write-build-only -->"
WRITE_ONLY_CLOSE = "<!-- /write-build-only -->"

failures = list(drift_findings)

for path in sorted(md_files) + sorted(served_files):
    if path.startswith(served_dir):
        rel = "served/" + os.path.relpath(path, served_dir)
    else:
        rel = os.path.relpath(path, share)
    text = open(path, encoding="utf-8").read()
    in_fence = False
    write_only = False
    for n, line in enumerate(text.splitlines(), 1):
        if WRITE_ONLY_OPEN in line:
            write_only = True
            continue
        if WRITE_ONLY_CLOSE in line:
            write_only = False
            continue
        if line.lstrip().startswith("```"):
            in_fence = not in_fence
            continue

        # ── (a) tool-shaped references ──
        candidates = set()
        if in_fence:
            m = FENCE_CALL.match(line)
            if m:
                candidates.add(m.group(1))
            candidates.update(FENCE_CLI.findall(line))
        else:
            for span in BACKTICKED.findall(line):
                token = span.strip().rstrip("()").split("(")[0]
                if TOOL_SHAPE.match(token):
                    candidates.add(token)
            candidates.update(FENCE_CLI.findall(line))
        for tok in sorted(candidates):
            if not TOOL_SHAPE.match(tok):
                continue
            if tok in tools or tok in allow:
                continue
            if write_only and variant == "readonly":
                continue
            failures.append(
                f"{rel}:{n}: `{tok}` is not a tool this binary exports "
                f"(and not in the allowlist)"
            )

        # ── (b) cited paths must resolve in the shipped tree ──
        for cited in PATHISH.findall(line):
            if any(s in line for s in ("://", "$", "~", "<", ">")):
                # URLs, env-var paths, placeholders: runtime paths, not
                # shipped files.
                continue
            base_candidates = [
                os.path.join(os.path.dirname(path), cited),
                os.path.join(share, cited),
                os.path.join(os.path.dirname(share), cited),
                os.path.join(share, "skills", os.path.basename(os.path.dirname(path)), cited),
            ]
            if not any(os.path.exists(c) for c in base_candidates):
                failures.append(f"{rel}:{n}: cited path `{cited}` does not resolve in the shipped tree")

# ── (c) response-shape prose must track the tool ──
# Any shipped skill file that names `compose_root` together with `tx_builder_json`
# must also describe the `installation` split: compose emits no tx-JSON when
# `installation: true`.
for path in md_files:
    rel = os.path.relpath(path, share)
    body = open(path, encoding="utf-8").read()
    if "compose_root" in body and "tx_builder_json" in body and "installation" not in body:
        failures.append(
            f"{rel}: names compose_root + tx_builder_json but never `installation` — "
            f"a blank-Safe compose returns tx_builder_json: null WITH "
            f"installation: true (a SUCCESS); prose that hunts for tx-JSON teaches "
            f"the old surface"
        )

if failures:
    print(f"guard: {len(failures)} finding(s):")
    for f in failures:
        print("  " + f)
    sys.exit(1)
print(f"guard OK: {len(md_files)} shipped markdown files describe only live tools and shipped paths")
PY
