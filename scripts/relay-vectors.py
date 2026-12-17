#!/usr/bin/env python3
"""Make testdata/relay-v1-vectors.json from relay protocol v1 section 1 alone.

Everything comes from fixed inputs (K = 00..1f, nonce = 00..0b, t_o = a0..bf)
and the spec: HKDF-SHA256 with salt "orbit-relay-v1", AES-256-GCM, SHA-256.
It does not use Orbit's Rust code, so the Rust tests in src/relay/tests/vectors.rs
check the client against an independent reading of the spec.

Usage:
  scripts/relay-vectors.py              write testdata/relay-v1-vectors.json
  scripts/relay-vectors.py --check      fail if the file in testdata differs
  scripts/relay-vectors.py --compare F  also fail if any shared value in F differs

Needs the `cryptography` package.
"""

import argparse
import base64
import hashlib
import json
import pathlib
import sys

from cryptography.hazmat.primitives import hashes
from cryptography.hazmat.primitives.ciphers.aead import AESGCM
from cryptography.hazmat.primitives.kdf.hkdf import HKDF

SALT = b"orbit-relay-v1"
K = bytes(range(32))
NONCE = bytes(range(12))
T_O = bytes(range(0xA0, 0xC0))
OUT = pathlib.Path(__file__).resolve().parent.parent / "testdata" / "relay-v1-vectors.json"

R = "&r=" + base64.urlsafe_b64encode(K).rstrip(b"=").decode()
REQUESTS = [
    ("message", "#v=1&kind=message&text=VmFsaWQgdW50aWwgMjAyNi0xMi0xNiAxMjowMCBVVEM"),
    (
        "delegate",
        "#v=2&kind=delegate&chain=8453"
        "&delegate=0x0000000000000000000000000000000000000001"
        "&safe=0x0000000000000000000000000000000000000002",
    ),
    # Parameters in another order: the hash covers the bytes as sent.
    ("message", "#kind=message&note=&v=1&text=SGk"),
]


def hkdf(info: str, length: int = 32) -> bytes:
    return HKDF(algorithm=hashes.SHA256(), length=length, salt=SALT, info=info.encode()).derive(K)


def aad(m: bytes, direction: str, seq: int) -> bytes:
    return b"orbit-relay-v1|" + m + b"|" + direction.encode() + b"|" + seq.to_bytes(4, "big")


def seal(key: bytes, data: bytes, ad: bytes) -> bytes:
    return NONCE + AESGCM(key).encrypt(NONCE, data, ad)


def sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def build() -> dict:
    m = hkdf("mailbox")[:16]
    k_p2o, k_o2p = hkdf("p2o"), hkdf("o2p")
    w, rd = hkdf("page-write"), hkdf("page-read")
    receipt = "received"
    cases = []
    for kind, request in REQUESTS:
        request_hash = sha(request.encode())
        plaintext = json.dumps(
            {
                "v": 1,
                "kind": kind,
                "request_hash": request_hash,
                "signature": "0x00",
                "signer_address": None,
            },
            separators=(",", ":"),
        )
        cases.append(
            {
                "fragment": request + R,
                "kind": kind,
                "plaintext": plaintext,
                "request_hash": request_hash,
                "sealed_p2o_seq1": seal(k_p2o, plaintext.encode(), aad(m, "p2o", 1)).hex(),
            }
        )
    return {
        "K": K.hex(),
        "aad_p2o_seq1": aad(m, "p2o", 1).hex(),
        "aad_p2o_seq2": aad(m, "p2o", 2).hex(),
        "cases": cases,
        "k_o2p": k_o2p.hex(),
        "k_p2o": k_p2o.hex(),
        "m": m.hex(),
        "m_header_b64url": base64.urlsafe_b64encode(m).rstrip(b"=").decode(),
        "nonce": NONCE.hex(),
        "rd": rd.hex(),
        "receipt_plaintext": receipt,
        "sealed_o2p_seq1": seal(k_o2p, receipt.encode(), aad(m, "o2p", 1)).hex(),
        "sha256_rd": sha(rd),
        "sha256_t_o": sha(T_O),
        "sha256_w": sha(w),
        "status": "relay protocol v1 section 1, made by scripts/relay-vectors.py from the spec alone",
        "t_o": T_O.hex(),
        "w": w.hex(),
    }


def differences(ours: dict, theirs: dict, path: str = "") -> list:
    found = []
    for key, value in theirs.items():
        if key == "status" or key not in ours:
            continue
        mine = ours[key]
        if key == "cases":
            if len(mine) != len(value):
                found.append(f"{path}cases: {len(mine)} against {len(value)}")
            for i, (a, b) in enumerate(zip(mine, value)):
                found += differences(a, b, f"{path}cases[{i}].")
        elif mine != value:
            found.append(f"{path}{key}")
    return found


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--check", action="store_true")
    parser.add_argument("--compare", type=pathlib.Path)
    args = parser.parse_args()
    vectors = build()
    text = json.dumps(vectors, indent=2, sort_keys=True) + "\n"
    if args.compare:
        found = differences(vectors, json.loads(args.compare.read_text()))
        if found:
            print("differs from " + str(args.compare) + ": " + ", ".join(found), file=sys.stderr)
            return 1
        print("every shared value matches " + str(args.compare))
    if args.check:
        if not OUT.exists() or OUT.read_text() != text:
            print(f"{OUT} is out of date: run scripts/relay-vectors.py", file=sys.stderr)
            return 1
        return 0
    OUT.parent.mkdir(exist_ok=True)
    OUT.write_text(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
