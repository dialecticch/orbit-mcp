#!/usr/bin/env python3
"""Fixture curator: serves the re-signed Dialectic packages on loopback (#112 P1).

TEST ONLY. Everything it serves is signed by the TEST curator key named in
test-curator.json. Orbit trusts that key only in a disposable config that pins
it under [packages.trusted_curators]; the shipped default refuses this catalog.

    python3 tests/fixtures/curator/serve.py [--port 18481] [--catalog default]
        [--safe 0x...] [--state current] [--key local-entitlement-test-only]
        [--root DIR]

--root serves a per-run tree made by scripts/acceptance-fixtures.sh (#112)
instead of this directory: manifests that name this loopback server as their
curator and feed, signed by that run's ephemeral key, plus feed/ rows.

Routes (the paths Orbit reads from the real curator):
    GET  /v1/catalog                 the signed catalog (bearer optional unless --require-key)
    GET  /v1/packages/... /packages/... /v1/variants/... /variants/...
                                     manifests named by the catalog
    GET  /v1/billing_status          the billing picture for --safe in the current state
    GET  /v1/feed?package=<id>       signed feed rows from <root>/feed/ (key required; --root trees)
    GET  /v1/status?package=<id>     signed status rows from <root>/feed/ (key required)
    POST /v1/billing/check_now       the picture plus collect.outcome (no money moves)
    POST /v1/codes/check             {"code": ...}: valid with access for --access-code
                                     (case-insensitive), not valid otherwise
    POST /v1/register                501: this fixture does not sell keys; with --mint, a
                                     confirmed key for the body's Safe whose secret is
                                     --key (the signature is not checked: TEST ONLY)
    GET  /__fixture/state            current state
    POST /__fixture/state            {"state": "...", "collect_outcome": "...", "safe": "0x..."}

Billing states: free, current, renewal_due, grace, lapsed, activating, granted,
basic_current. Prices, periods and receivers come from the served catalog's
signed tiers; nothing here invents a price. A payer balance below the price is
staged on the anvil fork (the payer's USDC), not by the curator.

Stdlib only. Binds 127.0.0.1 only. The first stdout line is the URL.
"""
import argparse
import datetime as dt
import json
import os
import sys
import threading
from decimal import Decimal
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HERE = os.path.dirname(os.path.abspath(__file__))
STATES = ("free", "current", "renewal_due", "grace", "lapsed", "activating", "granted", "basic_current")
COLLECT_OUTCOMES = ("disabled", "not_due", "pulled", "balance_insufficient", "approval_missing")


def iso(ts):
    return dt.datetime.fromtimestamp(ts, dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def tier_terms(catalog, tier_id):
    """The tier's current terms from the signed catalog, in base units."""
    tier = next(t for t in catalog["tiers"] if t["id"] == tier_id)
    term = max(tier["terms"], key=lambda t: t["from_ts"])
    raw = int(Decimal(term["amount"]) * (10 ** tier["decimals"]))
    return {
        "amount": str(raw),
        "currency": tier["currency"],
        "chain_id": tier["hub_chain"],
        "receiver": term["receiver"],
        "period_s": term["period_s"],
        "grace_s": term["grace_s"],
    }


def picture(state, safe, catalog, now):
    """A billing_status body in the curator's modern shape."""
    pro, basic = tier_terms(catalog, "pro"), tier_terms(catalog, "basic")
    period, grace = pro["period_s"], pro["grace_s"]

    def layer(tier, rank, st, entitled, last, due, until, terms):
        return {"tier": tier, "rank": rank, "state": st, "entitled": entitled,
                "last_payment_at": iso(last), "next_payment_due": iso(due),
                "paid_until": iso(until), "paid_terms": terms}

    def effective(tid, rank, paid, granted):
        return {"id": tid, "rank": rank, "paid_rank": paid, "granted_rank": granted}

    body = {"subscriber": "fixture-curator", "mode": "onchain", "payment_judging": True,
            "safe": safe, "indexed_as_of": iso(now - 60)}
    if state == "free":
        body.update(effective_tier=effective("free", 0, None, 0), layers=[], indexed_as_of=None,
                    payment_judging=None)
    elif state in ("current", "renewal_due"):
        due = now + (86400 if state == "renewal_due" else period // 2)
        last = due - period
        body.update(effective_tier=effective("pro", 2, 2, 0),
                    layers=[layer("pro", 2, "current", True, last, due, due + grace, pro)])
    elif state == "grace":
        due = now - 3600
        body.update(effective_tier=effective("pro", 2, 2, 0),
                    layers=[layer("pro", 2, "grace", True, due - period, due, due + grace, pro)])
    elif state == "lapsed":
        due = now - grace - 86400
        body.update(effective_tier=effective("free", 0, None, 0),
                    layers=[layer("pro", 2, "lapsed", False, due - period, due, due + grace, pro)])
    elif state == "activating":
        # A payment was collected but the issuer has not indexed it yet.
        due = now - grace - 86400
        body.update(effective_tier=effective("free", 0, None, 0), payment_judging=None,
                    indexed_as_of=iso(now - 3600),
                    layers=[layer("pro", 2, "lapsed", False, due - period, due, due + grace, pro)])
    elif state == "granted":
        body.update(effective_tier=effective("pro", 2, None, 2), layers=[], indexed_as_of=None,
                    payment_judging=None)
    elif state == "basic_current":
        due = now + basic["period_s"] // 2
        body.update(effective_tier=effective("basic", 1, 1, 0),
                    layers=[layer("basic", 1, "current", True, due - basic["period_s"], due,
                                  due + basic["grace_s"], basic)])
    else:
        raise ValueError(state)
    return body


class Fixture:
    def __init__(self, args):
        self.lock = threading.Lock()
        self.root = os.path.realpath(args.root or HERE)
        self.catalog_path = os.path.join(self.root, "catalogs", args.catalog + ".json")
        with open(self.catalog_path, "rb") as f:
            self.catalog_bytes = f.read()
        self.catalog = json.loads(self.catalog_bytes)
        self.key = args.key
        self.require_key = args.require_key
        self.state = args.state
        self.safe = args.safe
        self.collect_outcome = args.collect_outcome
        self.access_code = args.access_code
        self.mint = args.mint


def make_handler(fx):
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, fmt, *a):
            sys.stderr.write("fixture-curator: " + (fmt % a) + "\n")

        def send(self, code, body, ctype="application/json"):
            data = body if isinstance(body, bytes) else json.dumps(body).encode()
            self.send_response(code)
            self.send_header("Content-Type", ctype)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def bearer(self):
            h = self.headers.get("Authorization", "")
            return h[7:] if h.startswith("Bearer ") else None

        def authed(self):
            got = self.bearer()
            if got is None:
                self.send(401, {"error": "missing_key"})
                return False
            if got != fx.key:
                self.send(401, {"error": "unknown_key"})
                return False
            return True

        def body(self):
            n = int(self.headers.get("Content-Length") or 0)
            raw = self.rfile.read(n) if n else b""
            return json.loads(raw) if raw else {}

        def file(self, rel):
            for prefix in ("/v1/", "/"):
                if rel.startswith(prefix):
                    rel = rel[len(prefix):]
                    break
            if not (rel.startswith("packages/") or rel.startswith("variants/")):
                return self.send(404, {"error": "not_found"})
            path = os.path.realpath(os.path.join(fx.root, rel))
            if not path.startswith(fx.root + os.sep) or not os.path.isfile(path):
                return self.send(404, {"error": "not_found"})
            with open(path, "rb") as f:
                self.send(200, f.read())

        def feed(self, path):
            """Rows the per-run tree signed, for ?package=<id>; 404 unknown_package
            when the package serves no feed (the real curator's answer)."""
            from urllib.parse import parse_qs, urlsplit
            pkg = (parse_qs(urlsplit(self.path).query).get("package") or [""])[0]
            name = pkg.replace("/", "__") + ".json"
            p = os.path.realpath(os.path.join(fx.root, "feed", name))
            if not pkg or not p.startswith(os.path.join(fx.root, "feed") + os.sep) or not os.path.isfile(p):
                return self.send(404, {"error": "unknown_package"})
            with open(p) as f:
                rows = json.load(f)
            key = "positions" if path == "/v1/feed" else "status_states"
            return self.send(200, {key: rows.get(key, [])})

        def do_GET(self):
            path = self.path.split("?", 1)[0]
            if path in ("/v1/catalog", "/catalog", "/catalog.json"):
                if fx.require_key and not self.authed():
                    return
                return self.send(200, fx.catalog_bytes)
            if path.startswith(("/v1/packages/", "/packages/", "/v1/variants/", "/variants/")):
                return self.file(path)
            if path == "/v1/billing_status":
                if not self.authed():
                    return
                with fx.lock:
                    return self.send(200, picture(fx.state, fx.safe, fx.catalog, int(dt.datetime.now().timestamp())))
            if path in ("/v1/feed", "/v1/status"):
                if not self.authed():
                    return
                return self.feed(path)
            if path == "/__fixture/state":
                with fx.lock:
                    return self.send(200, {"state": fx.state, "safe": fx.safe,
                                           "collect_outcome": fx.collect_outcome,
                                           "catalog": os.path.basename(fx.catalog_path)})
            if path == "/healthz":
                return self.send(200, {"ok": True, "fixture": True})
            self.send(404, {"error": "not_found"})

        def do_POST(self):
            path = self.path.split("?", 1)[0]
            if path == "/v1/billing/check_now":
                if not self.authed():
                    return
                req = self.body()
                with fx.lock:
                    pic = picture(fx.state, fx.safe, fx.catalog, int(dt.datetime.now().timestamp()))
                    pic["checked"] = fx.collect_outcome != "disabled"
                    if req.get("tier"):
                        pic["collect"] = {"outcome": fx.collect_outcome}
                return self.send(200, pic)
            if path == "/v1/codes/check":
                code = str(self.body().get("code") or "").strip().upper()
                if code and code == fx.access_code.upper():
                    return self.send(200, {"valid": True, "access": True})
                return self.send(200, {"valid": False, "access": False})
            if path == "/v1/register" and fx.mint:
                req = self.body()
                with fx.lock:
                    if fx.safe is None:
                        fx.safe = req.get("safe")
                expires = int((dt.datetime.now().timestamp() + 365 * 86400) * 1e9)
                return self.send(200, {"receipt": {"key_id": "fixture-key", "last4": fx.key[-4:],
                                                   "expires_ns": expires, "safe": req.get("safe")},
                                       "key_state": "confirmed", "secret": {"api_key": fx.key}})
            if path == "/v1/register":
                return self.send(501, {"error": "fixture_curator_sells_no_keys",
                                       "detail": "seed a local key with examples/seed_local_entitlement.rs"})
            if path == "/__fixture/state":
                req = self.body()
                with fx.lock:
                    if "state" in req:
                        if req["state"] not in STATES:
                            return self.send(400, {"error": "unknown_state", "states": STATES})
                        fx.state = req["state"]
                    if "collect_outcome" in req:
                        if req["collect_outcome"] not in COLLECT_OUTCOMES:
                            return self.send(400, {"error": "unknown_outcome", "outcomes": COLLECT_OUTCOMES})
                        fx.collect_outcome = req["collect_outcome"]
                    if "safe" in req:
                        fx.safe = req["safe"]
                    return self.send(200, {"state": fx.state, "safe": fx.safe,
                                           "collect_outcome": fx.collect_outcome})
            self.send(404, {"error": "not_found"})

    return Handler


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--port", type=int, default=18481)
    ap.add_argument("--catalog", default="default",
                    help="catalogs/<name>.json: default, hl016-market, hl016-limit, hl016-negative-reduce-only-false")
    ap.add_argument("--safe", default=None, help="the Safe the test key is bound to")
    ap.add_argument("--state", default="current", choices=STATES)
    ap.add_argument("--collect-outcome", default="disabled", choices=COLLECT_OUTCOMES)
    ap.add_argument("--key", default="local-entitlement-test-only")
    ap.add_argument("--access-code", default="ORB-FIXTURE-E2E",
                    help="the one access code /v1/codes/check accepts (a test value, not a real code)")
    ap.add_argument("--mint", action="store_true",
                    help="answer /v1/register with a key (the --key value) instead of 501")
    ap.add_argument("--require-key", action="store_true", help="refuse catalog reads without the key")
    ap.add_argument("--root", default=None,
                    help="serve a per-run tree from scripts/acceptance-fixtures.sh instead of this directory")
    args = ap.parse_args()
    fx = Fixture(args)
    srv = ThreadingHTTPServer(("127.0.0.1", args.port), make_handler(fx))
    print(f"fixture curator listening on http://127.0.0.1:{srv.server_address[1]}", flush=True)
    try:
        srv.serve_forever()
    except KeyboardInterrupt:
        pass


if __name__ == "__main__":
    main()
