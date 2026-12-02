#!/usr/bin/env bash
# Proves scripts/e2e-leak-gate.py catches a planted RPC value where plain grep
# would not: inside a zip (a trace), inside a base64 report payload, URL-encoded
# and JSON-escaped; and passes a clean tree. Uses a made-up value only.
set -euo pipefail
gate="$(cd "$(dirname "$0")" && pwd)/e2e-leak-gate.py"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
export ORBIT_E2E_RPC_BASE='https://rpc.selftest.invalid/v2/planted-k3y?x=1&y=2'
export ORBIT_E2E_RPC_MAINNET='' ORBIT_E2E_RPC_HYPEREVM=''
expect() { # expect <0|1> <label> <path>
  local want="$1" label="$2" got=0
  python3 -I "$gate" "$3" >/dev/null || got=$?
  [ "$got" = "$want" ] || { echo "e2e-leak-gate self-test: $label: exit $got, want $want" >&2; exit 1; }
  echo "ok: $label"
}
mk() { rm -rf "$work/t"; mkdir -p "$work/t"; }

mk; echo "clean: http://127.0.0.1:5000/ <rpc>" > "$work/t/a.txt"
expect 0 "clean tree passes" "$work/t"

mk; python3 -I - "$work/t/trace.zip" <<'PY'
import os, sys, zipfile
with zipfile.ZipFile(sys.argv[1], "w", zipfile.ZIP_DEFLATED) as z:
    z.writestr("0-trace.network", '{"url": "%s"}' % os.environ["ORBIT_E2E_RPC_BASE"])
PY
expect 1 "value inside a zip" "$work/t"

mk; python3 -I - "$work/t/index.html" <<'PY'
import base64, io, os, sys, zipfile
buf = io.BytesIO()
with zipfile.ZipFile(buf, "w", zipfile.ZIP_DEFLATED) as z:
    z.writestr("report.json", '{"error": "fork at %s failed"}' % os.environ["ORBIT_E2E_RPC_BASE"])
html = '<script>window.playwrightReportBase64 = "data:application/zip;base64,%s";</script>' % base64.b64encode(buf.getvalue()).decode()
open(sys.argv[1], "w").write(html)
PY
expect 1 "value inside the report's base64 payload" "$work/t"

mk; python3 -I -c 'import os,sys,urllib.parse; open(sys.argv[1],"w").write(urllib.parse.quote(os.environ["ORBIT_E2E_RPC_BASE"], safe=""))' "$work/t/u.txt"
expect 1 "URL-encoded value" "$work/t"

mk; python3 -I -c 'import os,sys,json; open(sys.argv[1],"w").write(json.dumps({"u": os.environ["ORBIT_E2E_RPC_BASE"]}).replace("/", "\\/").replace("&", "\\u0026"))' "$work/t/j.json"
expect 1 "JSON-escaped value" "$work/t"
echo "e2e-leak-gate self-test passed"
