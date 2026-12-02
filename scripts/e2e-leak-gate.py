#!/usr/bin/env python3
"""Refuse to publish e2e output that holds an RPC secret.

    python3 -I scripts/e2e-leak-gate.py <dir-or-file>...

The values of ORBIT_E2E_RPC_BASE, ORBIT_E2E_RPC_MAINNET and
ORBIT_E2E_RPC_HYPEREVM (the RPC_VARS of e2e/src/scrub.ts) are read from the
environment; unset or empty ones are skipped. Every file is searched for each
value as written, URL-encoded (both quote forms) and JSON-escaped, inside:

- plain files;
- zip archives (Playwright traces), member by member, nested zips too;
- base64 zip payloads embedded in a file (the Playwright HTML report's
  `data:application/zip;base64,...`), decoded and searched as zips.

It prints only which variable was found in which file, never a value, and
exits 1 when anything is found (2 when it cannot read its input).
Stdlib only.
"""
import base64
import io
import json
import os
import re
import sys
import zipfile
from urllib.parse import quote

VARS = ("ORBIT_E2E_RPC_BASE", "ORBIT_E2E_RPC_MAINNET", "ORBIT_E2E_RPC_HYPEREVM")
PAYLOAD = re.compile(rb"data:application/(?:zip|x-zip-compressed);base64,([A-Za-z0-9+/=]+)")


def forms(value):
    j = json.dumps(value)[1:-1]
    # JSON as Python and JS write it, and as serializers that also escape "/" and "&" do.
    out = {value, quote(value, safe=""), quote(value), j, j.replace("/", "\\/"),
           j.replace("&", "\\u0026"), j.replace("/", "\\/").replace("&", "\\u0026")}
    return [f.encode() for f in out if f]


def scan_bytes(data, needles, where, hits, depth=0):
    for name, fs in needles.items():
        if any(f in data for f in fs):
            hits.append((name, where))
    if depth > 4:
        return
    if data[:4] == b"PK\x03\x04":
        try:
            with zipfile.ZipFile(io.BytesIO(data)) as z:
                for m in z.namelist():
                    scan_bytes(z.read(m), needles, f"{where}!{m}", hits, depth + 1)
        except zipfile.BadZipFile:
            pass
    for i, m in enumerate(PAYLOAD.finditer(data)):
        try:
            blob = base64.b64decode(m.group(1), validate=False)
        except ValueError:
            continue
        scan_bytes(blob, needles, f"{where}#payload{i}", hits, depth + 1)


def main(paths):
    needles = {v: forms(os.environ[v]) for v in VARS if os.environ.get(v, "").strip()}
    if not needles:
        print("e2e-leak-gate: no RPC variable is set; nothing to look for")
        return 0
    hits = []
    for p in paths:
        if not os.path.exists(p):
            continue
        files = [p] if os.path.isfile(p) else [
            os.path.join(d, f) for d, _, fs in os.walk(p) for f in fs]
        for f in files:
            try:
                with open(f, "rb") as fh:
                    scan_bytes(fh.read(), needles, f, hits)
            except OSError as e:
                print(f"e2e-leak-gate: cannot read {f}: {e.strerror}", file=sys.stderr)
                return 2
    for name, where in sorted(set(hits)):
        print(f"::error::{where} holds the value of {name}")
    return 1 if hits else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
