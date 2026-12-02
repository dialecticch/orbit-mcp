# Fixture curator (TEST ONLY, #112 P1)

The real published Dialectic packages, paid and perps included, re-signed
with a **test** curator key, plus a loopback server that serves them with
billing states. Use it in acceptance runs, nightlies and local tests so rows
that need paid or perps packages run instead of being marked BLOCKED.

## Trust: why this can't reach a user

- `scripts/resign-fixtures.sh` makes a new random key in memory and writes
  only its **address** (`test-curator.json`). The private key is never stored.
- Orbit trusts that address only if a **disposable** config pins it:

  ```toml
  [packages]
  catalog_url = "http://127.0.0.1:18481/v1/catalog"
  [packages.trusted_curators]
  dialectic = "<address from test-curator.json>"
  ```

- The shipped default refuses this catalog, and the address appears nowhere
  outside `tests/`. Both are guard tests in `tests/fixture_curator.rs`.
- Never pin this address in a real `~/.orbit` config.

## What's here

| Path | What |
|---|---|
| `packages/dialectic/<pkg>/<ver>/manifest.json` | the published latest of every package, with `curator.pubkey` and `verification.manifest_sig` re-signed and nothing else changed |
| `packages/dialectic/hyperliquid-perps/0.1.5/` | the held 0.1.5 Studio draft, rebuilt from published 0.1.4 plus its recorded delta (until 0.1.5 is published; then the script copies the published one) |
| `variants/hyperliquid-perps/0.1.6-*` | the 0.1.6 schema draft: `market` (stops with `market_slippage_bps` 500, the schema's placeholder), `limit` (limit-at-trigger stops), `negative-reduce-only-false` (must be refused) |
| `legacy/dialectic-{eth,usd}-yield-0.6.1.manifest.json` | the pair the two-chain onboarding e2e composes, re-signed |
| `catalogs/default.json` | signed catalog; Hyperliquid latest = 0.1.5 |
| `catalogs/hl016-*.json` | the same with Hyperliquid latest = one 0.1.6 variant |
| `PROVENANCE.json` | source repo and commit, each file's published hash and content hash, and each draft's delta |
| `serve.py` | the loopback server (stdlib Python) |

The published tiers (prices, periods, receivers) are copied as signed. This
committed tree serves no data feed: each manifest keeps the published
`feed.signer_pubkey`. The per-run catalog below does serve one.

## Run it

```sh
python3 tests/fixtures/curator/serve.py --port 18481 --safe 0xYourForkSafe --state current
# another catalog:   --catalog hl016-market
# switch states:     curl -XPOST localhost:18481/__fixture/state -d '{"state":"grace"}'
```

States: `free`, `current`, `renewal_due`, `grace`, `lapsed`, `activating`,
`granted`, `basic_current`. `check_now` answers with `--collect-outcome`
(`disabled` by default) and moves no money. A payer balance below the price
is staged on the anvil fork (the payer's USDC), not by the curator.

The billing endpoints need the bearer key `local-entitlement-test-only`. With
`ORBIT_TEST_CURATOR_URL=http://127.0.0.1:18481` and loopback RPCs only,
`examples/seed_local_entitlement.rs` stores it for each Safe in a disposable
state dir. `/v1/register` answers 501: this fixture sells no keys, unless
`--mint` asks it to hand out that same test key (unsigned check: the owner-page
end-to-end flows in `e2e/` use it). `/v1/codes/check` accepts one access code,
`--access-code` (a test value, default `ORB-FIXTURE-E2E`).

## Acceptance runs: paid, perps and feed rows (#112)

The committed manifests name the production curator and feed, and a release
binary takes a paid package's grant only from an `https` issuer. Rows that
need a paid or perps package installed, `register-api-key`, billing states, a
served data feed or a declared error therefore use a per-run catalog and a
TEST build:

```sh
# TEST ONLY; says so on stderr and in --version. Copy the binary out (or use
# its own --target-dir): a later `cargo test` rebuilds it without the feature.
cargo build --features acceptance-fixtures
scripts/acceptance-fixtures.sh "$ACC/fixtures" 18481
python3 tests/fixtures/curator/serve.py --root "$ACC/fixtures/curator" \
  --port 18481 --safe 0xYourForkSafe --state current
# scratch config: paste $ACC/fixtures/config-snippet.toml ([packages] + pin)
```

The script mints ephemeral curator and feed keys in `$ACC/fixtures/acceptance-fixture-keys`
(owner-only, outside the repo; delete the dir after the run) and re-signs this
tree so that `curator.url` and every `feed.endpoint` name the loopback server,
USD Yield declares errors, and `feed/` holds signed rows (risk normal) for
every feed-bearing position. `ORBIT_TEST_CURATOR_URL` is not needed.
`register-api-key` takes the key `local-entitlement-test-only` on stdin.

- Needs the `acceptance-fixtures` binary: installing a feedless paid package
  (Hyperliquid perps 0.1.5/0.1.6: #89, #70, #97, #111, #106-perp). Mark these
  rows "acceptance-fixtures build" in the report; the release binary refuses
  them by design.
- Works on the release binary with the per-run catalog: `register-api-key`,
  billing paid/funds-short (#108), Orbit-gated deposits with verified feed data
  (#81), and the error declarations #87 needs (served and verified; naming a
  declared error on a real module call is a separate open product defect).
- Never with real funds, a live chain or a real curator key. Release builds
  are checked to lack the feature (`scripts/assert-no-acceptance-fixtures.sh`).

## Re-sign

```sh
scripts/resign-fixtures.sh [path/to/catalog-source]
```

Run it after a curator publish or key rotation. It checks every published
manifest against the published catalog's hash and signature, re-signs with a
new key, prints which published sources changed, and runs the offline checks.
Commit the result.
