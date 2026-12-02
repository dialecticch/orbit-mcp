# Orbit RC24 contract summary — read before the historical schema

**Orbit-local guidance, 2026-09-12.** This summary describes the RC24 integration
candidate's consumer contract and the coordinated producer schema-5 agreement.
It takes precedence over historical capability statements below for Orbit.
The schema body below is the canonical contract text and lives in this
repository; this summary is Orbit-local guidance layered on it, not part of the
pinned body. Release qualification and production settlement are separate evidence.

## Supported manifests and signing

Orbit accepts manifest majors `3`, `4`, and `5` by explicit membership.
The new bridge contract requires the **exact string `schema_version: "5"`**
and a non-null top-level `bridge_configuration`; configurations in schema 3/4,
including disabled-only configurations, are refused. Schema 5 inherits schema-4
access semantics. An older consumer supporting only 3/4 must refuse schema 5.
The signing domain stays **`makina-package-manifest/3/manifest`**, independent of
schema version: JCS over the manifest without `verification.manifest_sig`, then
EIP-191 signing. The new configuration is inside that signed payload. The old
statement that `/3/` tracks the schema version is historical and must not guide
new signing.

## Signed bridge configuration

`bridge_configuration` contains only `version: 1`, `protocol: "cctp-v2"`,
`deployments`, and `paths`. Unknown fields are refused throughout this structure.

- `deployments` maps canonical positive safe-integer EVM chain-ID strings to
  `domain` (uint32), `usdc`, `token_messenger`, `message_transmitter`, `registry`,
  `encoder` (all nonzero EVM addresses), `bridge_id: 3`, and
  `capabilities: {standard: boolean, fast: boolean}`. Domain IDs must be unique.
- Each path contains only `from_chain`, `to_chain`, `enabled`, and
  `finality` (`standard` or `fast`). Endpoints must be distinct positive
  safe-integer chain IDs with declared deployments. Duplicate directions and a
  finality unsupported by the source deployment are refused.
- Enabled CCTP paths must match legacy signed `bridges[]` permission lanes
  one-for-one: `bridgeId: 3`, `protocol: "cctp-v2"`, the exact source and
  destination chains, and the source deployment's USDC token. Disabled paths
  emit no permission lane. Non-CCTP lanes and existing caps/requirements remain.
- A draft `suggested_loss_cap` belongs in the existing lane requirement's
  `suggested` data; it is stripped from the signed configuration. Do not invent
  a cap for a new path or reinterpret an existing cap/rationale.

The three-chain six-direction fixture enumerates **each** path:
Ethereum (1) → Base (8453), Base → Ethereum, Ethereum → HyperEVM (999),
HyperEVM → Ethereum, Base → HyperEVM, and HyperEVM → Base. A deployment list
never creates a reverse route or a cross-product of routes. A missing or disabled
send direction stays unavailable. These six fixture directions do not establish
that every route is currently deployed, owner-approved, funded or release-tested.
Use the installed signed configuration and Orbit's returned verification.

## Runtime and recovery contract

Registry bridge IDs are **1 = Across v4, 2 = LayerZero OFT, 3 = CCTP v2**.
Earlier `CCTP = 2` and `recognized but DEFERRED` notes below are historical errors
or earlier implementation states. RC24 implements CCTP send and write-build
claim submission; LayerZero send remains unsupported. Signed deployment facts
are not spending permission: both endpoints and encoder/token compatibility
must pass current runtime checks, and owner-approved configuration and the
normal simulation/mandate/execution controls still apply. Metadata edits do not
silently activate an owner root or authorize a transfer.

A sent operation retains its deployment route and source-module snapshot.
Later package edits must not retarget that in-flight operation. A legacy row
without a snapshot needs compatible signed tracking metadata and message
binding; otherwise it stays pending with no claim. Explicitly declared disabled
send paths may still support observation/recovery of an existing burn.

The write build can submit `receiveMessage` using destination gas after the
message agrees with the recorded chains/domains, contracts, source module,
USDC, recipient, amount, fee budget and finality. Read-only builds cannot sign.
Ambiguous or mismatched messages remain pending; a submitted claim is not
settlement. Destination on-chain events establish settlement. No RPC-only,
unsigned-fixture or local-fork result proves a genuine Circle attestation or a
production user-wallet claim.

Implementation anchors: `src/packages/mod.rs`, `src/bridges/metadata.rs`,
`metadata_rpc.rs`, `cctp_resolve.rs`, and `cctp_submit.rs`. Producer agreement:
the packages producer's bridge-manifest-v5 handoff, mirrored by
`schema/manifest-v0.5.json` in the coordinated producer work. Those development
paths identify provenance; host agents can use this shipped summary without
access to the producer checkout.

## Orbit 0.1.1 additions (optional, signed, ignored by older Orbits)

- `chains.<id>.core_quote` — `{core_token, price_reference, evm_decimals}`,
  unknown subfields refused. Orbit prices HyperCore quote units through
  `price_reference` after checking, at one block, Core's token info, the
  reference's code and `decimals()` (= `weiDecimals + evmExtraWeiDecimals` =
  `evm_decimals`) and the module oracle's feed route. Two installed packages
  declaring different references leave the quote unverified. The native-perp
  template (`hyperliquid_native_perps_v1`) also accepts `feed_route` runtime
  requirements set by the Safe owner, and no other runtime requirement.
- `gas_routes` (top level, `dialectic/gas-top-up` only) —
  `{relay: {api_base, chains: {"<chain id>": {contracts: [...]}}}}`, unknown
  fields refused. `api_base` is a bare https origin. A Relay quote is used
  only when its transaction calls a listed contract on the source network
  (also its `protocol.v2.paymentDetails.depository`), its deposit calldata
  credits Orbit's own paying wallet and carries the quote's
  `protocol.v2.orderId`, and it echoes Orbit's own recipient, networks,
  native gas and amounts. A missing or renamed field is refused, never
  guessed (D2).

## Orbit 0.1.2 additions (optional, signed, ignored by older Orbits)

- `chains.<id>.errors` — the errors the contracts this package's
  instructions call can revert with, each `{signature, description?,
  contracts?}`. A failed step is named to the owner only from this list, and
  only from packages that govern the position. See "Resolved (2026-10-16) —
  `chains.<id>.errors`" in the body below for the rules.

## Orbit 0.1.3 additions (optional, signed, ignored by older Orbits)

- `chains.<id>.activation_steps` — a one-time step the operator takes by
  itself once the owner's root is active, keyed by an `instructionKey` of a
  position in the same section: `{verb, when: [ReqCall…], owner_text: {title,
  text}}`. The step is a leaf of the signed root with no run-time inputs, its
  verb is `neutral` and never egress, and its `owner_text` is shown to the
  owner word for word with the batch. See "Resolved (2026-10-19) —
  `chains.<id>.activation_steps`" in the body below for the rules.

## Orbit 0.1.5 additions (optional, signed)

- `chains.999.protective_orders` (shipped earlier, documented here) — the
  native-perp template's (`hyperliquid_native_perps_v1`) stop-loss and
  take-profit declaration, unknown subfields refused:
  `{kinds, reduce_only, grouping, market_slippage_bps?,
  unlisted_market_slippage_bps?}`.
  - `kinds`: a non-empty subset of `"tp"`, `"sl"`, each once.
  - `reduce_only`: must be literally `true`.
  - `grouping`: `"positionTpsl"` or `"na"`.
  - `market_slippage_bps`: optional integer 1..9999, one value for the
    chain section. How far past its trigger price a stop-loss may sell at
    market, in basis points of the trigger price (100 = 1%), on the markets
    this package LISTS (its `hyperliquid-perp` positions). Without it, a
    stop-loss on a listed market is a limit at its trigger price.
  - `unlisted_market_slippage_bps` (new in 0.1.5, #285): optional integer
    1..9999, same rules. The same allowance for a market the package does
    NOT list but the Safe's root binds under this package's
    `hyperliquid-perp` instruction (an owner-added market such as ETHFI).
    Without it, a stop-loss on such a market is a limit at its trigger
    price.
  - Orbit's order for a stop-loss's allowance: the agent's value for that
    one order, the owner's setting for the Safe, then the field above that
    applies to the market; none of them: a limit at the trigger. Orbit adds
    no number of its own. A take-profit is always a limit at its price.
  - Two installed packages declaring the block differently conflict, and
    Orbit places neither kind.
  - ⚠ Orbit 0.1.4 and older can't read a `protective_orders` block that
    carries `unlisted_market_slippage_bps` (unknown subfields refuse), and
    manifests carry no minimum Orbit version. Publish a package with it only
    once the Safes that install it run Orbit 0.1.5 or later.

## Orbit 0.1.13 additions (optional, signed, ignored by older Orbits)

- `chains.<id>.positions[].market_data` — `"none"` declares that the
  curator's feed does not cover this position, by design (a vault with no
  data venue, a reward claim). Any other value is refused. Not part of the
  composed root. Older Orbits ignore it and keep the position closed to
  increases. See "Resolved (2026-11-30) —
  `chains.<id>.positions[].market_data`" in the body below for the rules.

## Orbit 0.1.14 additions (schema 6, signed)

- Orbit accepts manifest major `6` by explicit membership. Schema 6 is a
  superset of 4 and 5: `bridge_configuration` is optional there.
- `chains.<id>.hyperliquid` — the Hyperliquid perp dexes and markets the
  section's positions trade (HIP-3). Required in a schema-6
  `hyperliquid_native_perps_v1` template; refused at any other major and in
  any other package. Unknown fields refuse throughout.
  - `dexes[]`: `dex`, `name`, `collateral_token`, `margin_position`
    (`margin_position` only on a dex other than the default one, and required
    there).
  - `markets[]`: `position`, `dex`, `asset`, `name`, `sz_decimals`, `cross`.
  - `name` is informational only; Orbit never keys on it.
- Instruction `hyperliquid-dex-margin` (vars `label`, `dex`), actions
  `move_usdc_to_dex` and `move_usdc_from_dex`, both declared `neutral`, input
  slot `amount` in 8-decimal USDC token units.
- The section 5 rules of HIP3-DESIGN (2026-12-01) are checked by
  `packages::validate_hyperliquid_block`.

---

<!-- CONTRACT DOCUMENT — CANONICAL HERE. The schema body begins after this marker.
     This repository is the schema's home; there is no upstream copy. The
     preceding Orbit-local RC24 summary is separate from the pinned body.
     Historical schema 3/4 contract, shipped in the release payload; current
     Orbit schema-5 guidance is in the RC24 summary above.
     package-manifest-schema.pin fingerprints the body after this marker. An
     edit to the body is a contract change: make it deliberately and update
     the pin in the same commit so the change is visible in review. -->

# Package Manifest Schema (v0.3 — aligned to the Makina Safe-app PoC)

*2026-07-17. Reworked after reading the Makina Safe-app PoC. The composition model is now grounded in the real thing, not guessed. Makina hosts the catalog only; curators self-host feeds; neutral agent brand; Dialectic flagship curator.*

## The real composition model (from the PoC)
- **Instruction catalog** = `makina-integrations` (shared, Makina-pinned to a ref). Generic position-management instructions: `morpho-vault-v1/v2`, `morpho-lend`, `morpho-market-collateral/debt`, `aavev3-supply/borrow`, `curve-v7`, `convex-curve-v6`, `merkl`, `susds-vault`. Each instruction = a YAML file + `requiredConfig` keys + typed `fields` (the vars).
- **Position** = an instantiated instruction: `instructionKey` + filled `vars` (label, asset_address, vault_address, market_id, …) + `positionId` + `groupId` + `positionTokens` + `tags` + order.
- **Caliber (a "Project")** = one chain + one caliber address + ordered positions + config values → rendered to `caliber.yaml` → **the Makina transpiler** + makina-integrations assets → `rootfile.toml` (root hash in `# root:`). Transpile happens in the **Safe app / prod API** (Makina), keyed by the caliber/Safe address (why it can't be pre-compiled).
- **Swaps & bridges are NOT caliber positions** — they are first-class typed MODULE functions (`swap`, `sendOutBridgeTransfer`), gated by module config (swapper targets, bridge routes/recipients), not by the merkle root. So the rootfile/caliber governs *position management*; swaps/bridges are enabled via runtime module config.

## What a PACKAGE actually is (corrected)
Not a monolithic rootfile YAML — a curator-published, composable bundle:
- **`positions[]`** — the curated, vetted positions (instructionKey + vars with the specific vaults/markets filled in), per chain.
- **`feed`** — curator-signed data for those positions (self-hosted).
- **`subscription`** — on-chain (paid packages).
- **`recommended_mandate`** — NAV-relative defaults.
- **`runtime_requirements[]`** — the on-chain MODULE config the positions need at runtime (see two-layer note).
- **metadata** — name, strategy_type, asset_universe, chains, risk_profile, tier; curator id + pubkey; `manifest_sig`.

## Composition (Safe app) — subset / merge / extend
The user builds a caliber from packages in the Safe app (Safe-app PoC → prod API):
- **subset:** pick a subset of a package's positions;
- **merge:** combine positions from multiple packages into ONE caliber (USD yield + ETH yield on one module);
- **extend:** add custom positions (e.g. a transfer-to-external instruction — see gap below).
→ render `caliber.yaml` → transpile → `rootfile.toml` (root) → owner signs `setAllowedInstrRoot`. The **agent consumes** the on-chain root + the package feed/subscription + `recommended_mandate`, verifies runtime config, and operates. Optional: Orbit re-transpiles locally to independently verify the root (trust-minimization).

## Two requirement layers (keep distinct)
- **(A) Transpile config keys** — helper/protocol addresses each instruction's `requiredConfig` needs (`caliber_address`, `unsigned_math_helper_address`, `morpho_address`, `caliber_helper_address`, `aavev3_core_instance`, `morpho_v2_liquidity_lens_address`, `swap_module`, …). Per-chain constants, seeded defaults, resolved at generation (caliber-addr → project override → seeded helper → MISSING). Baked into the rootfile at transpile. Mostly automatic; handled in the Safe app.
- **(B) Runtime module config** — on-chain module state the positions need to actually execute: **feed routes** (`setFeedRoute`), **swapper targets** (`setSwapperTargets`), **bridge recipient/loss-cap** (`addRecipient`/`setMaxBridgeLossBps`), accounting currency. `onlySafe`. **This is the manifest's `runtime_requirements[]`** — self-describing `{type, who, check, set}`, checked by `verify_setup`, set by the user in the Safe app. (Some, like `addRoute`, are `who:"makina"`.)

## Manifest (illustrative — multi-chain)
```jsonc
{
  "schema_version":"3", "package_id":"dialectic/eth-yield", "version":"1.0.0",
  "curator":{ "id":"dialectic","pubkey":"0x25fd…a73E","url":"…" },
  "metadata":{ "name":"ETH Yield","strategy_type":"yield","asset_universe":["WETH"],
               "chains":[8453,1],"risk_profile":"moderate","tier":"paid" },
  "chains":{
    "8453":{
      "positions":[
        { "instructionKey":"morpho-vault-v2", "positionId":"…", "groupId":"0",
          "vars":{ "label":"Gauntlet WETH", "asset_address":"0x4200…0006", "vault_address":"0xfefe…ff08" },
          "positionTokens":["0xfefe…ff08"] /* NO position `tags` — or only valid `tag:action` (see tags addendum); the bare package slug here was WRONG and broke compose */ }
        /* … more curated positions … */
      ],
      "feed":{ "kind":"full","endpoint":"https://feed.dialectic…/v1","signer_pubkey":"0x25fd…a73E","poll":{…} },
      "runtime_requirements":[
        { "type":"feed_route","who":"safe_owner",
          "check":{ "target":"0xModule","fn":"isFeedRouteRegistered(address)","args":["0x4200…0006"],"expect":"true" },
          "set":{ "target":"0xModule","fn":"setFeedRoute(address,address,uint256,address,uint256)","args":["0x4200…0006","0xETHUSD","3600","0x0","0"] } },
        { "type":"swapper","who":"safe_owner",
          "check":{ "fn":"getSwapperTargets(uint16)","args":["1"],"expect":"nonzero" },
          "set":{ "fn":"setSwapperTargets(uint16,address,address)","args":["1","0xApproval","0xRouter"] } }
      ]
    },
    "1":{ "positions":[…], "feed":{…}, "runtime_requirements":[…] }
  },
  "bridges":[ { "bridgeId":1,"protocol":"across-v4","from_chain":8453,"to_chain":1,"token":"WETH","requirements":[…] } ],
  "subscription":{ "hub_chain":8453,"currency":"0x8335…2913","amount":"10000000","period_s":2592000,"grace_s":259200,"receiver":"0x…","payment_via":"caliber_position" },
  "recommended_mandate":{ "basis":"nav_pct", … },
  "verification":{ "manifest_sig":"0x…","reproducible":true }
}
```

## ⚠ Transfer / external-send: a gap + the key safety rule
The catalog today has **no transfer / external-send / swap / bridge position-instruction** (only yield/LP/lending). So "add transfers to CEXs/wallets" requires **adding a transfer instruction to makina-integrations** (Makina). Critical design rule: that instruction must **pin the recipient as a fixed var** (baked into the merkle leaf, like the subscription payment) — an allowlisted destination, never an agent-supplied arbitrary address. External transfer is the ONE action class that removes self-custody; it must carry the strongest guardrail (fixed-recipient leaf + explicit approval), or the non-custodial guarantee leaks.

## Resolved (2026-07-22)
- **`risk_score` semantics (grounded by discovery, 2026-07-22):** 0–100, **higher = riskier**; **unscored ⇒ field omitted** (never a default-worst 100).
- **`risk_score` source DECIDED (2026-07-22): HYBRID** — the curator's audit-based score (×100) where an audit covers the venue, the curator's pool risk score (×100) as the fallback otherwise. Requires a curated mapping from each package's id to its audit record (lives in the packages producer registries; consumed via serving config).
- **★ FEED EXTENSIBILITY MODEL (2026-07-22): typed core + free-form `extra`.** No fixed all-curator schema beyond the core. Per position:
  - **Typed core (fixed contract, machine-consumed by Orbit policy code):** position/venue identity, `as_of`, `signature`, `risk_status`, `apr`, `tvl`, `risk_score?`, `liquidity.exit_capacity_24h?`, `capacity.deposit_open?` — exactly the field-proven set + risk_score. Never grows per-curator.
  - **`extra` (optional, free-form JSON object):** curator-constructed, ANY shape; signed as part of the payload (JCS handles arbitrary JSON); tier-gated; **size-capped ≤ 8 KiB canonical per position** (server refuses larger — context-rot guard). Self-describing keys encouraged (units in names, e.g. `apr_p05_7d_bps`). Orbit VERIFIES but does not parse `extra` mechanically — an Orbit-side digestion step condenses it for the agent (new K-item; policy code never depends on `extra`).
- **Package-class note (audited 2026-07-25):** MetaMorpho allocator ("yield") vaults have NO upstream apr_structure (dilution curves cover deposit/borrowing/leveraged_farming categories only), NO utilization (IRM-market metric), NO redeemability (asset-level keyspace) — for this class, pro `extra` = APR stats family + risk decomposition (+ typed liquidity/capacity where the model supports it). Honest omission, not a gap. Don't promise dilution curves for allocator-vault packages.
- **Tier v1 (Dialectic):** basic = typed core minus liquidity/capacity, no `extra`. pro = full typed core + `extra` containing (strong candidates, all exist upstream): `apr_structure` dilution curve, redeemability profile (classification + cooldown_seconds + exit_fee_bps), APR percentile stats (returns_stats p05–p95 per window), utilization + target_utilization, risk decomposition `{source: audit|pool_risk, components{}}`. Exposure look-through / recommended caps / realized-vs-model divergence / audit metadata = deliberate later step (deepest alpha, serve least-detailed-first). `/v1/status` identical across tiers, enforced structurally.
- **Deployment DECIDED (2026-07-22):** the curator server runs in the curator's own production infrastructure, served at feed.dialectic.com, next to the internal signal service whose live compute it needs.
- **Feed risk fields (renamed + extended):** `severity` → **`risk_status`** (enum `normal|caution|exit|blacklist` — the machine-actionable state agents obey; curator overrides beat source data). NEW optional field **`risk_score`** (0–100, fine-grained; Dialectic serves it from its internal risk scoring — semantics/scale direction per the data API, confirm in discovery findings). `risk_status` REQUIRED in served feeds, `risk_score` OPTIONAL (curators without scoring still conform). Fast endpoint renamed `/v1/severity` → **`/v1/status`** (~60s: risk_status + latest risk_score); `/v1/feed` (~300s) carries both plus metrics. Cross-curator overlap rule unchanged, phrased on risk_status: most-conservative-wins.
- **Two paid TIERS per package (2026-07-22):** `basic` — TVL, APR, aggregate `risk_score`; for casual users, cheap. `pro` — adds liquidity shape (`liquidity.*`, capacity) + detailed risk decomposition `risk_scores{smart_contract, economic, …}`; much better agent context, leaks more of Dialectic's alpha → much more expensive. Schema: `subscription.tiers[]` = `{id, amount, receiver, period_s, grace_s, feed_level}`; **receiver unique per (package, tier)** — extends the attribution rule below, payment self-identifies the tier; serve the highest currently-paid tier. ★ SAFETY INVARIANT: `risk_status` (the exit/blacklist command channel) and `/v1/status` are identical in EVERY paid tier — the safety net is never a pro feature, only data richness is tiered. Sub-decisions open: tier switch mechanics at composition (which payment leaf/leaves get included; trivial while payments are owner-manual), prices, whether aggregate risk_score is also in pro (yes — pro is a superset).
- **`subscription.receiver` MUST be unique per package** (per curator). Payments are attributed receiver→package, from→subscriber; a shared receiver across two paid packages makes payments un-attributable. One fresh address per package; no amount-based disambiguation.
- **Cross-curator merge: IN SCOPE from v1** (kills "one curator per machine"). Consequences: per-position PROVENANCE (position → governing package/feed/subscription) from v1; severity is SCOPED (curator A's severity binds only A's positions); OVERLAP rule when the same venue appears in two subscribed packages: **most-conservative-wins** (any governing feed saying exit/blacklist is binding).
- **`feed` is OPTIONAL** — the Starter Kit ships `feed: none`. Prices for valuation come from the module's own oracle routes; execution prices from DEX quotes; market data from public sources. A curator feed exists to serve **venue risk/return data** (paid packages). The staleness/`require_market_data` machinery must not demand a curator feed for feed-less packages (staleness then applies to the on-chain oracle routes' own thresholds).
- **Keys on every served feed** (free or paid): rate-limiting + provenance/attribution. Payment status differentiates access; the key identifies the subscriber.
- **Catalog v0 = static signed JSON.**

## Manifest-signing contract addendum (2026-07-22, set by Orbit verifier impl — curator signing tooling MUST match)
- Manifest signature: JCS (RFC 8785) over the manifest with `verification.manifest_sig` removed, message = `makina-package-manifest/3/manifest\n<jcs>`, EIP-191 personal_sign by `curator.pubkey`, 65-byte 0x-hex sig. (Same mechanics as the feed; the `/3/` tracks `schema_version`.)
- ★ FIELD-TYPE CLARIFICATION (2026-07-25, from the first live E2E — Orbit rejected all 4 manifests with `invalid string length` at deserialize, before sig check): `curator.pubkey` and `feed.signer_pubkey` are **20-byte Ethereum ADDRESSES** (the address EIP-191 recovery yields — Orbit types them as `alloy::Address` and verifies `sig.recover_address_from_msg(...) == curator.pubkey`). Despite the name "pubkey", they are NOT raw ECDSA public keys (65-byte 0x04… / 33-byte compressed). Emit the signer's checksummed 20-byte address (e.g. `cast wallet address --private-key <signing key>`). A raw pubkey → alloy `Address` deserialize fails `invalid string length` and the whole manifest is rejected. The `trusted_curators` pin is this same address.
- Orbit refuses at fetch time: tampered payload, wrong signer, unsupported major schema_version — typed errors. Optional client-side `[packages.trusted_curators]` key pinning exists in Orbit config.
- ⇒ the packages producer's signing scripts (D4/D6) must sign with EXACTLY this domain + canonicalization; add an interop vector (a signed example manifest) shared between the packages producer and Orbit fixtures.

## Feed-serving contract addendum (2026-07-22, set by curator server impl — Orbit verifier MUST match)
- Signing: JCS (RFC 8785) over the payload with `signature` REMOVED, message = `<domain>\n<jcs>`, EIP-191 personal_sign, 65-byte 0x-hex sig inserted as `signature`. Each position/status object individually signed; the envelope is not.
- Domains: `makina-data-feed/1/position` (slow path) / `makina-data-feed/1/status` (fast path — followed the severity→status rename).
- Envelope item keys: `positions` (/v1/feed) / `status_states` (/v1/status).
- Auth: `Authorization: Bearer <key>` on every request; key record carries `subscriber` + optional `safe` (payment correlation later). Lapse (future, gated mode): HTTP 402 `{"error":"lapsed","package":…,"since":…}`.
- Overrides (curator-side, informative for Orbit): two scopes (venue-wide / package+position), override beats source BOTH directions, most-conservative between scopes, `risk_score` never overridden. Outage: overridden positions still serve status-only; all else omitted → Orbit staleness escalates.
- NOTE: interop vectors predate the rename (mechanics unchanged); regenerate vectors incl. a status-domain case when Orbit verifier adopts the new strings.
- **Manifest signing domain (set 2026-07-25 by the packages producer impl): `makina-package-manifest/3/manifest`** — same JCS-minus-signature + EIP-191 scheme as feeds. Cross-language vector for Orbit's K1 verifier fixtures: the packages producer's `signing/vectors/manifest-vector.json` (feed vectors byte-identically ported there too, checksum-verified).

## Resolved (2026-07-25) — market/lending positions (set by the packages producer, building the borrow + btc-yield packages)
- **`positionTokens` becomes OPTIONAL.** Morpho Blue market positions (supply/collateral/debt legs) and Aave lend/borrow positions hold NO transferable share token — the position lives in the protocol contract. Vault positions keep `positionTokens: [<share token>]`; market/pool positions omit the field. (Orbit/verify_setup: oracle-route coverage is driven by `vars` token fields + positionTokens when present.)
- **Var conventions per instruction family** (match the makina-integrations catalog inputs): `morpho-vault-v1/v2` → `{label, asset_address, vault_address}`; `morpho-lend` (market supply leg) → `{label, asset_address, market_id}`; `morpho-market-collateral` → `{label, collateral_token, market_id}`; `morpho-market-debt` → `{label, loan_token, market_id}`; `aavev3-supply`/`aavev3-borrow` → `{label, asset_address}` (aavev3_core_instance is transpile config, not a var). **SUPERSEDED 2026-08-07 (cc-108, below): `makina-integrations` commit `d0a14e59` (2026-07-18) moved the Aave blueprint's pool input from that same transpile-config key (`${config.aavev3_core_instance}`) to a per-position var (`${position.aave_pool_instance}`) — both `aavev3-supply` and `aavev3-borrow` now also carry `aave_token`/`debt_token` plus `aave_pool_instance`; see the current field-list table and the 2026-08-07 section for the derivation.**
- **Pool-data category → instruction mapping (grounded 2026-07-25):** the curator's pool metadata Morpho categories: `yield`=vault, `deposit`=market supply leg (morpho-lend), `lending`=collateral leg, `borrowing`=debt leg; AaveV3 `lending`=aavev3-supply, `borrowing`=aavev3-borrow (AaveV3 `yield` = Umbrella — no generic instruction yet). `market_id` comes from the pool metadata's market field.
- **Requirement call `target` is OPTIONAL and, when present, MUST be a 20-byte address (pinned 2026-07-25 against Orbit's wire types, after the first mini integration).** ABSENT target = "the subscriber's module" (unknown at authoring time — Orbit fills it at verify_setup). The illustrative `"0xModule"` placeholder above and the packaging tool's interim `"module"` sentinel are both DEAD: Orbit types `target: Option<Address>` (alloy) and rejects any non-address string with `invalid string length`. Related clarification from the same integration: `curator.pubkey` / `feed.signer_pubkey` were ALWAYS 20-byte addresses (Orbit types them `Address`; EIP-191 recovery yields an address) — the field NAME is historic, the wire format is address-form, and the packaging tool has always emitted addresses there.

- **`runtime_requirements[].check/set.target` is OPTIONAL (2026-07-25, the packaging tool):** absent target = the subscriber's own module address (resolved at install; per-user, so it can't be baked into a signed manifest). Explicit target = fixed external contract. Orbit's verify_setup must implement this resolution rule.

## Resolved (2026-07-26) — metadata.tier + feed-route targets (after Orbit's audit pass)
- **`metadata.tier`: `"free" | "paid"`, REQUIRED whenever `subscription` is present** (Orbit types it `Option<String>`; audit L1 warns `tier_missing` when subscription exists but tier is null). Self-consistency Orbit enforces: `tier: "paid"` ⇒ every tier receiver is a real non-zero address — so free-tier manifests with `receiver: "TBD"` MUST say `tier: "free"`. The packaging tool derives it: any subscription tier carrying an `amount` ⇒ `"paid"`, else `"free"`; flips to `"paid"` at the key ceremony together with the real receivers.
- **`feed_route` requirements target ONLY underlying/oracle-priced tokens — NEVER position/vault-share tokens.** A vault position is valued instruction → underlying → the UNDERLYING's oracle route; a direct route on a share token is a double-count risk. This supersedes the 2026-07-25 parenthetical "oracle-route coverage is driven by vars token fields + positionTokens when present" — positionTokens NEVER need (or may have) feed routes. Mirrors Orbit's migration/verify predicate; Orbit's share-route flag is a safety net only — the authoritative fix is curator-side: the packaging tool never declares them and the packaging tool lint REJECTS a manifest whose feed_route targets a positionToken. Chain-registry share-token entries remain as Starter Kit scaffolds only.

## Resolved (2026-07-27) — feeds-only packages (the Starter Kit)
- **REVERTED same day (2026-07-27): the Starter Kit ships `feed: none` — NO feed block at all.** curator server serves no free-tier data; Orbit reads prices itself from the on-chain oracle routes (the `setFeedRoute` aggregators) via its own RPC. A feeds-only chain entry = `{runtime_requirements: [feed_route per token, swapper, …]}` — no positions, no feed. The routes ARE the curated content ("which oracle, what staleness"); `feed.tokens` was redundant with them. **`kind: "prices"` remains in the schema but is not currently used by any package** (starter-kit 0.1.1, the only prices-kind artifact, is deprecated — it pointed at a feed curator server 404s).
- ~~`chains.<id>.positions` becomes OPTIONAL when `feed.kind == "prices"` … `feed.tokens` REQUIRED~~ (superseded above; positions remain optional for feeds-only entries, which must carry `runtime_requirements`).
- **Starter Kit package shape:** `strategy_type: "feeds"`; no `subscription` (⇒ Orbit tier audit not triggered; `metadata.tier: "free"` still emitted), no `recommended_mandate`. `asset_universe` = the token symbols. Oracle routes come from the curator chain registry — the registry has always doubled as Starter Kit content; this package is that content, signed.
- **Starter Kit swapper + bridge requirements (same 2026-07-27 pin):** per chain a `swapper` requirement for KyberSwap — `swapperId "1"` (convention: first registered adapter; matches Orbit's `swappers` map `kyber = <id>`), approval AND execution target both the MetaAggregationRouterV2 `0x6131b5fae19ea4f9d964eac0408e4408b66337b5` (Kyber's spender == router; address identical on mainnet/Base, asserted in Orbit's kyber quote module). `bridges[]`: `across-v4` = `bridgeId 1` (grounded: the illustrative doc entry + Orbit demo's WETH lane on bridge 1; CCTP is USDC-only), `cctp-v2` = `bridgeId 2`; lanes declared BOTH directions per token. Bridge requirements use the module's real signatures — `isWhitelistedRecipient(uint256,address)`/`addRecipient(uint256,address)` and `getMaxBridgeLossBps(uint16)`/`setMaxBridgeLossBps(uint16,uint256)` — with `"TBD"` args where the value is a per-subscriber decision (recipient = their dest-chain Safe/module; loss-cap bps = a deliberate risk choice Orbit refuses to invent). Same TBD precedent as tier receivers.

## Resolved (2026-07-27) — catalog key rotation semantics (first real ceremony)
- **On curator key rotation, every version signed by the retired key is marked `revoked`** (not `deprecated` — deprecated implies still-installable). Artifacts stay at their immutable paths (transparency log); their sha256 pins remain in catalog.json.
- **Catalog CI verifies manifest signatures against the CURRENT `curator.pubkey` for `active` and `deprecated` versions only; `revoked` versions are tombstones — hash-pinned but signature-exempt** (their signatures were valid against a key recorded in git history; re-verifying against the new key is definitionally impossible). `latest` never points at a revoked version (already pinned).
- First application 2026-07-27: anvil dev key `0xf39f…2266` retired → production curator `0x7721a889635da3a720af469e64170e5638005ae0`; all dev-key versions revoked, fleet re-issued (0.3.0 / starter-kit 0.1.1).

## Resolved (2026-07-27) — 0.5.0 go-live corrections (full code audit; grounded in Orbit's INSTRUCTION_MANIFEST)
- **Var conventions CORRECTED against Orbit transpiler's field lists** (compose/mod.rs `INSTRUCTION_MANIFEST` — the renderer emits ONLY listed fields and silently drops the rest, so a wrong var name = a silently broken instruction): `morpho-lend` → `{label, loan_token, market_id}` (NOT asset_address — supersedes the 2026-07-25 line); `aavev3-supply` → `{label, asset_address, aave_token}`; `aavev3-borrow` → `{label, asset_address, debt_token}` (aToken / variable-debt token addresses, verified on-chain via `UNDERLYING_ASSET_ADDRESS()`; values must be EXPLICIT in the definition — no positional fallback from positionTokens, which cannot distinguish an aToken from a debt token). The normative field list is the table below (C3); the packaging tool mirrors it into `schema/instruction-fields.json` and lints every emitted position's vars against it; Orbit asserts its `INSTRUCTION_MANIFEST` against the same table.
- **Aave positions DO carry `positionTokens: [<receipt token>]`** (0.5.0 polish, supersedes the 2026-07-25 "market/aave omit positionTokens" line for Aave only): aTokens/debt tokens are transferable receipt tokens and belong in the own-shares set both guards build from (`positionTokens` + `vars.vault_address`) — omitting them let a feed_route aimed at an aToken pass both the packaging tool lint and Orbit's guard. Morpho market legs still omit positionTokens (no transferable token exists). positionTokens still NEVER get feed routes.

### Instruction field lists (documentation — the NORMATIVE source is the packages producer's `schema/instruction-fields.json`)

*Corrected 2026-07-27: a markdown file in a shared folder cannot be distributed to either repo's CI, so the versioned JSON artifact is normative; Orbit vendors it with a recorded content hash and asserts against the vendored copy in its own CI. This table is documentation and must not contradict the JSON.*

*2026-08-16: `approve` is the first entry from the **makinaX** family (`instructions-x/`, per that day's namespace ruling). Its fields are the UNION of its two entries' `${position.*}` references — a position of key `approve` emits both `approve_spender` and `cancel_approval` into the caliber, and the revoke leg simply does not reference `amount`.*

| instructionKey | fields (ordered) |
|---|---|
| morpho-vault-v1 | label, asset_address, vault_address |
| morpho-vault-v2 | label, asset_address, vault_address |
| morpho-lend | label, loan_token, market_id |
| morpho-market-collateral | label, collateral_token, market_id |
| morpho-market-debt | label, loan_token, market_id |
| aavev3-supply | label, asset_address, aave_token, aave_pool_instance |
| aavev3-borrow | label, asset_address, debt_token, aave_pool_instance |
| curve-v7 | label, tokena_address, tokenb_address, pool_address, gauge_address, coin0_scale_factor |
| convex-curve-v6 | label, tokena_address, tokenb_address, curve_pool_address, convex_reward_pool, convex_pool_id, coin0_scale_factor |
| merkl | |
| susds-vault | label, referral_code |
| approve | label, token_address, spender, amount |
| hyperliquid-dex-margin | label, dex |
- **No non-parseable placeholders in typed `call.args` — ever.** Orbit coerces every arg by ABI type (dyn_call); `"TBD"` in an address/uint slot = `unverified` forever with an unrenderable fix. Same class as the dead `"module"` sentinel. Requirements whose values are per-subscriber (bridge recipient, loss-cap bps) are OMITTED from `runtime_requirements`/`bridges[].requirements` — the bridge lane declaration itself carries the intent. `tier.receiver: "TBD"` keeps its schema carve-out (string-typed, never ABI-coerced).
- **`setFeedRoute` second hop is REAL:** args = `[token, feed1, staleness1, feed2, staleness2]`; rate feeds (weETH/ETH, wstETH/ETH) MUST carry their USD leg as feed2 or the module prices the ratio as USD. Chain registry gains `feed2`/`staleness_s2`. Direct-USD aggregators preferred where they exist (cbBTC/USD, tBTC/USD, wstETH/USD-calculated on mainnet); WBTC = WBTC/BTC × BTC/USD. Tokens with NO aggregator path (sUSDS' 4626 rate) are not shipped.
- **`bridges[].token` is the INPUT-token ADDRESS on `from_chain`** (was a bare symbol — contradicted the addresses-everywhere rule and is ambiguous per chain).
- ~~**`groupId` groups the legs of one economic position**: morpho market collateral+debt legs of the same `market_id` share a groupId; standalone positions get their own. Numbering follows definition order (the curated order is part of the signed content).~~ **SUPERSEDED 2026-08-08 — the field is RESERVED; always emit `"0"`. See "Resolved (2026-08-08) — `groupId` is RESERVED" at the end of this document.**
- **`verification.reproducible` is DROPPED** from emitted manifests: content depends on live pool data, a mutable registry and the protocol's config HEAD — the claim was unearned. May return when inputs are recorded.
- **Vault-version discriminator aligned (C2):** both sides probe v2 via `adapterRegistry()` (Orbit L2 lens); the packaging tool's `adaptersLength()` retired.
- **C1 (DECIDED + shipped Orbit-side 2026-07-28): `subscription.tiers[].receiver` is the shape; Orbit moved.** The schema wins and the packaging tool changes nothing — its side is already signed, and every month of delay was more signed artifacts on the losing shape. Orbit-side rules, all enforced in audit L1:
  - `tiers[]` is read when present; flat `subscription.receiver` remains a **deprecated fallback**, read only so older signed artifacts stay readable, and flagged `subscription_receiver_deprecated` (Warn) when used. A manifest carrying **both** is on the current shape — `tiers[]` wins, because silently preferring the deprecated key would pay the wrong address.
  - `tier: "paid"` ⇒ **every** tier carries a parseable non-zero `receiver` (not just the first — a tier without one is unbuyable). Each failure names *which* tier.
  - A placeholder is **quoted, not called missing**: `receiver: "TBD"` reports the value as written and names the remedy (declare `metadata.tier: "free"` until the ceremony), because reporting "missing" sends the curator hunting for an absent key. This preserves the line-144 carve-out and the line-109 self-consistency rule verbatim.
  - Both sides read through one shared reader (`packages::subscription_receivers`), so the tiers-over-flat precedence cannot drift between call sites.
  - Verified against all five shipped manifests: four emit `tiers[]` with `receiver: "TBD"` under `tier: "free"` (so nothing fires today, as expected); starter-kit has no `subscription` at all.
  - **Still open, packaging-tool side:** per-(package, tier) receiver uniqueness is not locally checkable — Orbit emits it as evidence to verify out-of-band, and the real receivers land at the key ceremony.
- **C4/C1 (open — a curator-side decision; facts grounded 2026-07-27):** feed signer vs manifest signer. TODAY one key (`0x7721…5ae0`) signs both manifests and feeds — nothing broken, but the manifest key is therefore ONLINE in the server pod, against the RUNBOOK's offline-manifest-key intent. Options: (a) formally adopt one-key (accept the online manifest key, note it here); (b) split keys at the pilot ceremony. **Fact in favor of (b): it needs ZERO Orbit changes** — Orbit verifies feed items against the manifest-declared `feed.signer_pubkey` (L3 audit), so the split is just: new online feed key in the server keystore → set `registry/curator.yaml feed_signer_pubkey` (the packaging tool mechanism already shipped in 0.5.0, defaults to pubkey) → re-emit. Blocking only at the pilot ceremony, not for the staging fleet.
- **C2 vector re-port (pending, 2026-07-27):** curator server 0.5.0 makes `as_of` nullable and adds `fresh` INSIDE the signed feed payload; the packages producer's `signing/vectors/feed-vectors.json` must be re-ported (byte-identical, shasum-verified) once curator server regenerates its own fixture — at last check its `crates/server/tests/fixtures/vectors.json` still had the OLD shape (no `fresh`, non-null `as_of`) while `feed.rs` already emits the new one. The packaging tool's JCS/EIP-191 is shape-agnostic; no other packages-side change.

## Resolved (2026-07-27, late) — groupId stability + catalog version notes
**⚠ The groupId half of this section is SUPERSEDED (2026-08-08): the field is reserved and is always `"0"`, so renumbering cannot occur. The versioning rule and the catalog `note` mechanism below both stand. See the end of this document.**
- **`groupId` renumbering is a COMPOSITION-BREAKING change**: groupId is part of the on-chain merkle leaf, so a renumbered package composes to a DIFFERENT root for an identical venue set — subscribers must recompose and the owner must re-sign `setAllowedInstrRoot`. **Versioning rule: any change that alters composed roots for an unchanged venue set is at least a MINOR bump and its catalog entry must say so.** (0.5.1 shipped the sorted-key renumbering as a patch — mislabeled; its catalog entries now carry the note.) The packaging tool pins the shipped (package, label) → groupId map in a golden test that fails loudly on any future renumbering.
- **catalog.json version entries gain an optional free-text `note`** (e.g. "recomposition and a new owner root signature required vs 0.5.0"). The catalog rebuild in the packaging tool's `publish` preserves existing notes, like statuses.

## Resolved (2026-07-30) — staleness tolerances are measured, not nominal
- `compose_root` refused btc-yield/borrow with `price_feed_stale`: the threshold was OUR OWN declared `setFeedRoute` staleness arg — Orbit/module behaved correctly. Root cause: tolerances copied from nominal heartbeats. Measured (n=60 adjacent `getRoundData` intervals per feed, 2026-07-30): real updates land 12–96s PAST the heartbeat; 10 of 15 declared feeds were at-or-below their observed max interval (cbBTC/tBTC mainnet are DAILY feeds declared 3600 — 24× wrong; eight more latent-intermittent). **Rule: a tolerance equal to the heartbeat is always wrong; every tolerance = measured max + explicit margin.** the packages producer derivation: hourly class 4500s / daily class 108000s (1.25× heartbeat, +23–25% over worst observed), evidence single-sourced in `registry/feed-measurements.json`, test-pinned. Fleet re-emitted as 0.6.0; 0.5.x deprecated with the defect noted. Routes unchanged — aggregator choice is curation (e.g. direct cbBTC/USD catches a wrapper depeg BTC/USD cannot see).

## PROPOSED (2026-07-30, NOT implemented — cross-repo; Orbit must move with it) — typed feed-route tolerances
- Today tolerances ride in untyped positional ABI args of `setFeedRoute(token, feed1, staleness1, feed2, staleness2)`. Curator-signed and faithfully emitted (transport is fine) — but nothing can REQUIRE a tolerance for a non-zero leg, validate it numerically, or explain it in an audit. Orbit USED to parse "which arg is the tolerance" ad-hoc in two places (`src/reads/package_prices.rs`, `src/migrate/export.rs`) — the dual-implementation drift shape this project keeps finding, and they had already drifted: an unparseable staleness became `heartbeat_s = 0` in one (a zero-second tolerance nobody declared) and abandoned the lookup in the other. **Consolidated 2026-07-30 (Orbit #58) into one `packages::FeedRouteArgs`, with a source-scan guard that fails if a second parser appears.** It is still POSITIONAL, so the typed schema below remains the goal — see Orbit-side note.
- **Proposed shape** (manifest, per route leg):
  ```json
  "feed_routes": [{
    "token": "0x…",
    "legs": [
      {"aggregator": "0x…", "max_age_s": 108000,
       "expected_heartbeat_s": 86400, "measured_max_interval_s": 86496}
    ]
  }]
  ```
  `max_age_s` REQUIRED for every leg; `expected_heartbeat_s` / `measured_max_interval_s` optional metadata explaining the choice. The transpiler emits the `setFeedRoute` args FROM this block — positional args become derived output, not source.
- **Authority model (stated):** the CURATOR chooses each aggregator and declares each leg's `max_age_s`; Orbit validates (`max_age_s` present, integer, > 0; metadata consistent if given) and emits; **Orbit never invents a default — a missing tolerance is a manifest error, not a silent fallback.**
- Orbit side: there is now ONE reader (`packages::FeedRouteArgs`), so the remaining work is to make the TYPED route the internal representation rather than a second parse target. Shape agreed with Orbit (2026-07-30): one `FeedRoute { token, legs: [{ aggregator, max_age_s, … }] }`; the positional decoder becomes a *parser into* it, not a peer; the comparator, the emitter and any conformance check speak only the typed form. When the packaging tool emits `feed_routes[]` that is a second parser into the same representation and no consumer changes. **This means Orbit does not have to wait on the packaging tool** — unless we decide the typed encoding should be the only one from day one, in which case sequence the packaging tool first and Orbit skips the positional path entirely. Schema-doc first, then `schema/` mirror, then the packaging tool emit + Orbit read in lockstep.
- **Orbit-side emission guard already landed (2026-07-30, independent of the schema move):** a leg with a real feed and a ZERO tolerance is REFUSED at the point an owner batch is built — a zero tolerance is permanently stale, so it is the shape a failed parse leaves behind rather than a declaration. A tolerance below 60s is surfaced for confirmation, not refused: it is the curator's to declare. The migration exporter also no longer saturates an out-of-range uint256 tolerance to `u64::MAX` (which would have meant NEVER stale — a permissive failure that accepts arbitrarily old prices); it now recovers nothing and reports the route as unrecoverable.

## ✅ RESOLVED (2026-07-30, Orbit #58) — this document is now distributed
- WAS: cited as normative by Orbit's plan doc but shipped in no Orbit release, no Homebrew payload, not the catalog, and with no backup outside two working copies — the one artifact every party treats as the contract was the one nobody could obtain.
- NOW: vendored into Orbit at `docs/package-manifest-schema.md` with a provenance header, shipped in the release tarball, and installed to `share/orbit-mcp/package-manifest-schema.md` (named by both Homebrew formulas and `orbit-mcp --help`). **This file remains the source of truth**; Orbit copy is a distributable mirror and an Orbit test compares the two whenever both are present, saying plainly when it could not check rather than reporting agreement it did not verify.
- Still open (unchanged by the above): the longer-term choice between versioning this doc in a repo both sides pin, or promoting per-contract normative JSON artifacts as `instruction-fields.json` did. The mirror closes the availability gap, not the governance one.

## Resolved (2026-07-31) — single shared subscription receiver
- Decided: ONE Safe receives subscription payments for ALL dialectic packages/
  tiers: `0xe599729c2ef323b5758211ee4908cf384eb18e44` (Safe v1.4.1 proxy,
  same address on eth AND base, verified on-chain). Declared as `receiver:`
  in the packages producer's `registry/curator.yaml`; the receiver-uniqueness
  lint exempts the DECLARED shared receiver — any other address must still
  be unique per (package, tier), so the per-package ceremony model stays
  available. Shipped as 0.6.1 (patch: tiers still free/no amounts, receiver
  dormant, composed roots unchanged). Paid enforcement still gated on
  curator server on-chain gating (unimplemented) + real amounts.

## Resolved (2026-07-31) — curator server serving admin API (mkt-09): overlay model + baseline-wins
- **Scope:** internal to the curator server, not a manifest/catalog schema change —
  recorded here because it changes how fast a package can go from
  "Studio-composed" to "live in a feed," which the package-authoring flow
  cares about.
- **Model:** the serving config (`[packages]`, i.e. which packages/positions
  a curator server pod serves) has two layers: the git-committed baseline
  (ConfigMap, loaded once at pod startup) and a runtime GCS-backed overlay
  (one object, mutated only via a bounded in-cluster admin API). The two are
  merged in-memory per request/view; the overlay is additive.
- **Baseline always wins:** if a package_id exists in BOTH the baseline and
  the overlay, the baseline serves and the overlay entry is marked
  `overlay_shadowed` — inert, then dropped on the next admin write. The
  overlay can never override or remove something the committed config
  already defines; it can only add what the baseline doesn't yet have. This
  is the "graduation" semantics: Package Studio calls the admin API to go
  live immediately, then opens the normal ConfigMap PR in parallel: once
  that PR merges, the overlay entry is superseded automatically (no manual
  cleanup step, no risk of the overlay silently pinning a stale definition
  after the baseline has moved on).
- **Global position uniqueness:** `position_id`/venue-mapping identity is
  unique across the MERGED set (baseline ∪ overlay), not just within each
  layer — the overlay cannot introduce a position that collides with one a
  baseline package already owns; such a write is rejected.
- **Why this belongs in the schema doc:** it's the mechanism behind
  "Studio PUT → live now," which is the fast path package authors will
  actually use day to day; the ConfigMap-PR path remains the disaster-recovery
  fallback, not the primary flow, going forward.
- Implementation: the curator server's `crates/server/src/{config,admin,serving}.rs`,
  ops in the curator server's `ops/deploy/{02-configmap-server,10-deployment,
  11-service,13-networkpolicy}.yaml`. This entry is documentation only; no
  manifest/catalog wire-format field changed.

## ADOPTED (2026-08-16, product owner) — `metadata.integrations_ref`: a package names the source tree it was authored against

**Adopted scope: the FIELD, its grammar, and Orbit's resolution behavior — exactly what the product owner
ruled on 2026-08-16 ("okay yes then go ahead on this"). The broader keys-from-the-pinned-ref
proposal below (2026-07-31) remains PROPOSED for the default source; nothing here adopts it by
implication.**

**The field.**

```yaml
metadata:
  integrations_ref: "<owner>/<repo>@<sha>"
```

**Normative grammar** (this string ends up in a parser; the shape below is the ruling, and the
proposal's `"MakinaHQ/makina-integrations@<sha>"` was an EXAMPLE of it, not a second shape):

- `<owner>/<repo>` — the GitHub owner and repository, exactly as GitHub spells them, one `/`.
- `@` — literal separator.
- `<sha>` — the FULL 40-hex lowercase commit sha. Never a tag, never a branch, never an
  abbreviated sha. A ref that can move is not a record of what the author composed against.

**Presence rule.** A package composed against any source other than the default
(`makina-integrations` at the composing side's reviewed pin) MUST carry the field. A package
composed against the default MAY omit it; an absent field means exactly "the default source at
the reader's own reviewed pin" — which grandfathers every already-published manifest unchanged.

**Orbit behavior (the resolution unit).** Orbit resolves the package's templates from a checkout
of the DECLARED repo at the DECLARED sha — searching both instruction families
(`instructions/` and `instructions-x/`, per the 2026-08-16 `-x` namespace ruling: no fallback,
no merge, collision refuses naming both paths). When the declared sha and the checkout Orbit
holds differ, the report is **REF MISMATCH naming both shas** — never "unknown instruction
key". The failure must be diagnosable from its own text.

**The packaging tool behavior.** The emitting side records the sha of the source checkout it ACTUALLY staged
(`registry/integration-sources.yaml` pins it; `verbs-refresh` refuses an off-pin checkout), so
the field is a measurement, not an intention.

**Source registry.** Which sources exist is declared in the packaging tool's
`registry/integration-sources.yaml`. `makina-test-integrations` is a PEER reviewed catalog, held
to the same standard as `makina-integrations`, for STAGING MACHINES (product owner, 2026-08-18 — this
supersedes the 2026-08-16 "temporary additional source" wording). Retiring a source is a republish
with a new `integrations_ref` — precisely the migration this field makes clean.

**What an Orbit RESOLVES — read this before concluding an Orbit is missing a feature.** An Orbit resolves
from ONE source per MACHINE: `[compose].integrations_repo` (defaulting to production
`makina-integrations`) at `[compose].integrations_ref`. It does not stage several catalogs and
pick per package. **That is a decision, not a gap awaiting implementation** (CTO ruling
2026-08-18). A package declaring any other source is REFUSED with a cross-source REF MISMATCH, and
that refusal deliberately offers no remedy: `integrations_ref` overrides the ref, never the repo.

The reason is the reviewed-catalog boundary — a key is composable **iff** its template exists at
the reviewed ref of the source that machine holds — so resolving from anywhere else would put
unreviewed leaves under an owner signature. Pointing a machine at the other catalog is a
deliberate migration with the same semantics as changing the ref: the preservation proof still
applies, and every kept position must be byte-identical or the composition is BLOCKED naming the
position.

**The two sides say different things and both are correct: THIS document describes what a curator
may DECLARE; the paragraph above describes what an Orbit will RESOLVE.** The 2026-08-18 incident was
not that either side was wrong — a careful reader of Orbit's vendored copy concluded Orbit had
an unimplemented multi-source feature, because nothing told them which side they were reading.

**Distribution.** This document lives in Orbit repository (`docs/package-manifest-schema.md`,
fingerprinted by `.pin`) and ships in the release payload. An Orbit release implementing this
section must update this document and its pin in the same unit — a binary implementing what its
own shipped contract calls unimplemented is the two-surfaces-one-fact defect.

## ADOPTED (2026-08-16, product owner) — subscriber-resolved config keys: a CLOSED, Orbit-owned vocabulary

**Status: ruled by the product owner 2026-08-16 ("yes lets do a"); Orbit implementation PENDING (next unit).
Until that ships, `caliber_address` remains the only key any Orbit actually resolves — a
manifest using the new keys is not composable by any released Orbit yet.**

**The problem this answers.** A published package's vars are LITERALS copied verbatim to every
subscriber; the only per-install value is `caliber_address`, hardcoded on both sides. So no
published package can name "the installing subscriber's operator/guardian address" — which is
what `basic-ops-transfer` and `basic-ops-gas` need (measured 2026-08-16: Orbit passes vars
through verbatim; `collect_config` derives keys from the template body only).

**The ruling: option (a), a fixed vocabulary.** The set of per-install-resolvable keys is
CLOSED and owned by Orbit — not declarable by package authors:

```
caliber_address     (existing)
operator_address    (new)
guardian_address    (new)
```

A template body may reference `${config.operator_address}` etc.; Orbit resolves it per
machine at transpile time from its own identity facts, and the resolved address is PINNED in
the root the owner signs. The generic alternative (packages declaring "resolve this key per
install") was REJECTED: it hands curators a resolution mechanism and widens what a signed
package can make a subscriber's Orbit do, for no current need.

**Shadowing refusal (Orbit #230, 2026-08-16 — the rejection's enforcement point).** A package
manifest that DECLARES any subscriber-resolved key under `chains.<id>.config` is REFUSED at
compose. Without this, the rejected mechanism arrives through a key NAME: Orbit consults the
curator-signed manifest's config first for ordinary keys, so a manifest declaring
`operator_address` would pin every subscriber's operator to an address the curator chose. The
refusal names the key and never echoes the offered value. Implemented and shipped Orbit-side;
emitters must treat these three names as reserved in `config`.

**Owner-added transfer targets (same ruling, second half).** A subscriber must be able to add
MORE transfer recipients — another Safe, a CEX deposit address — beyond the fixed vocabulary.
This is NOT manifest schema and never becomes one: it is subscriber-side root composition.
Each owner-added target becomes its own fixed-recipient leaf in that machine's root (per the
2026-08-13 ruling: the basic-ops allowlist is fixed-recipient leaves in the signed root), added
at the subscriber's Orbit and activated only by the owner signing the new root. The published
package is unchanged by it; a target the owner never signed does not exist.

## PROPOSED (2026-07-31, NOT implemented — cross-repo; Orbit must move with it) — instruction keys come from the pinned ref, not a fixed 11-key list

> **2026-08-16 note:** the `metadata.integrations_ref` piece of this proposal was adopted —
> see the ADOPTED section above, which is normative where the two overlap. The remainder
> (deriving the valid key set and field lists from the pinned ref for the DEFAULT source)
> is still only proposed.

**Problem.** A package can only name one of the 11 curated `instructionKey`s.
`makina-integrations` actually ships **43** instructions; the other 32 are
venue-specific (`royco-st-autousd`, `infinifi-liusd`, `fluid-gho`,
`aavev3-supply-usdt`, `curve-v7`/`convex-curve-v6` in practice …). Measured
2026-07-31 from the live machine configs: of 231 venues a Makina machine
demonstrably holds, only **98** are backed by a curated key — **133 are
reachable only through a venue-specific instruction**. Those venues cannot be
packaged at all today, even though a working, in-production instruction exists
for each.

**Key finding — bespoke ≠ machine-locked.** Inspected two representatives:
`royco-st-autousd` declares `inputs: {}` — no `${position.*}`, no
`${config.*}`, venue baked into its blueprint; `infinifi-liusd` takes four
position vars plus one chain-level helper (`key_value_store_address`, already
seeded in Orbit's `HELPER_DEFAULTS` and the Safe app). **Neither needs
`caliber_address` or anything else Safe-specific.** A bespoke instruction is
therefore exactly as reusable across subscribers as a curated one — it is
simply narrower (one venue), which is what a package wants anyway. Across all
43 instructions the only config keys used are per-chain helpers/protocol
singletons (`caliber_address`, `caliber_helper_address`, `morpho_address`,
`key_value_store_address`, `unsigned_math_helper_address`, `swap_module`, …) —
every one already resolved per-project by the composing app.

**Proposal.** Replace the fixed key list with the pinned ref as the authority:
- The valid `instructionKey` set = the basenames under `instructions/` in the
  makina-integrations ref the composition is pinned to. Orbit already keeps
  that checkout (`[compose].integrations_dir` + `integrations_ref`) to
  transpile, so this needs no new input.
- A key's field list is DERIVED by parsing `instructions/<key>.yaml` for its
  `${position.*}` references (16 of the 43 legitimately have none — an empty
  field list is valid, cf. the curated `merkl`).
- The manifest records the ref it was authored against, e.g.
  `metadata.integrations_ref: "MakinaHQ/makina-integrations@<sha>"`. When
  Orbit's pinned ref differs, it reports a REF MISMATCH naming both shas rather
  than "unknown instruction key" — the failure becomes diagnosable instead of
  opaque.
- `schema/instruction-fields.json` (C3) stays as the interop bar for the 11
  curated keys — vendored, hash-pinned, unchanged — but stops being the
  ceiling. Its role narrows to "these keys are stable across refs".

**Why not the alternative:** extending the curated catalog one key at a time
is a treadmill against a set that grows with every machine Makina builds, and
each addition costs a cross-repo release.

**Orbit-side change required** (this repository): `src/compose/mod.rs`'s
`INSTRUCTION_MANIFEST` becomes a fallback, not the gate — resolve unknown keys
from the pinned integrations checkout, derive their field lists the same way,
and keep the existing "renderer emits ONLY listed fields" rule so an
undeclared var still cannot slip through silently.

**packaging-tool side change required:** lint's instruction-key allowlist and
instruction-vars rules read the pinned ref (falling back to the vendored
artifact offline); `INSTRUCTION_MAP` gains an explicit per-venue selection
path — the proven-integrations index (`registry/proven-integrations.json`,
shipped 2026-07-31) already records which instruction is proven for which
venue, so selection can be evidence-driven rather than inferred from
(protocol, category).

## Resolved (2026-08-01) — per-bridge requirements, and `set` is optional for check-only requirements

Audit finding (Orbit-side report, verified against Orbit, makina-x and
the protocol's Rust reference on 2026-08-01): the Starter Kit advertises six bridge lanes and every
one carries `requirements: []`, so Orbit derives NO checks for them. Its
`derive_declared` (`setup/requirements.rs`) reads exactly
`manifest.bridges[].requirements`; an empty list contributes nothing. Orbit's
own inference runs off ITS machine config (`cfg.bridge_intents`) — so a
subscriber with no intent for an advertised lane gets zero verification of a
capability the signed package promises.

The 2026-07-27 decision to omit them (line: "No non-parseable placeholders") was
right about the CAUSE and too broad in the REMEDY. What is per-subscriber is the
`set` VALUE, not the `check`. So:

- **`requirement.set` is OPTIONAL.** A requirement may be CHECK-ONLY: the state
  is verifiable on-chain and reportable, while the fix carries a value no
  curator may invent (a loss-cap bps) or an address only the subscriber knows.
  Orbit's `RuntimeRequirement.set` is already `Option<ReqCall>` — this aligns
  the schema to the consumer that has always accepted it. The
  no-placeholders rule stands unchanged and is now enforceable without losing
  the check: omit the `set`, never fake its args.
  The packaging tool lint requires `set` for every type EXCEPT the check-only set below, so
  the relaxation cannot silently spread to requirements that do have a fix.

- **Orbit checks FOUR bridge prerequisites** (`setup/probe.rs`), not the three
  the report named. Declarability differs per kind, and follows from what the
  authoring side can know:

  | type | check | who | declarable in a manifest? |
  |---|---|---|---|
  | `bridge_encoder` (NEW) | `getBridgeEncoder(uint16)` ≠ 0 | `makina` | YES — check-only; needs only the bridgeId |
  | `encoder_route` | `isRouteRegistered(address,uint256,address)` on the ENCODER | `makina` | YES — `(input token, dest chain, output token)` is exactly the lane; `set` = `addRoute(...)` |
  | `bridge_loss_cap` | `getMaxBridgeLossBps(uint16)` ≠ 0 | `safe_owner` | YES — check-only; the bps is a deliberate risk choice, never invented |
  | `bridge_recipient` | `isWhitelistedRecipient(uint256,address)` | `safe_owner` | NO — the recipient is the subscriber's dest-chain Safe, unknowable at authoring time. Stays derived-only. |

  `bridge_encoder` joins the `requirement.type` enum. `encoder_route` and
  `bridge_loss_cap` were already in it and were never emitted.

- **Targets are per-function, and two of them are NOT the module** (verified in
  `makina-x/src`, addresses measured on-chain 2026-08-01):
  - `getBridgeEncoder` is on **MakinaXRegistry**, not MakinaXModule.
    Calling it on the module reverts with "no such function", which reads
    identically to "encoder unset" — the false signal that made bridging look
    unprovisioned when all three ids were in fact registered. The check targets
    the registry address explicitly.
  - `isRouteRegistered`/`getCctpDomain` are on the **ENCODER**.
  - `getMaxBridgeLossBps` and `isWhitelistedRecipient` ARE on the module
    (`BridgeComponent`), so they correctly carry no target.

- **The encoder-side gate DIFFERS PER BRIDGE — one template was wrong.**
  `isRouteRegistered`/`addRoute` exist ONLY on `AcrossV4BridgeEncoder`:

  | bridge | encoder gate | `set` | expectation |
  |---|---|---|---|
  | across-v4 | `isRouteRegistered(address,uint256,address)` | `addRoute(...)` | `true` |
  | cctp-v2 | `getCctpDomain(uint256)` | `setCctpDomain(uint256,uint32)` | Circle's EXACT domain |
  | layerzero-v2 | `isOftRegistered(address oft)` | `addOft(address)` | — not emittable |

  CCTP has no route table at all (USDC-only burn/mint); its encoder reverts
  `CctpDomainNotRegistered` for an unregistered destination, so a successful
  read IS the proof the leg is provisioned. **Mainnet's Circle domain is `0`**
  and is hard-coded in the encoder, so `expect: nonzero` would fail a correctly
  configured lane — only the exact value is right. LayerZero's gate needs a
  per-token OFT address no definition carries, so the packaging tool REFUSES an LZ lane
  rather than emit the two id-keyed checks and let a lane look verified while
  its real gate goes unchecked.

- **`bridge_id` is NOT a definition field.** It is settable registry state, so
  it lives only in `registry/bridges.yaml`, keyed by protocol name. A definition
  carrying one is REFUSED, not ignored: the starter-kit definition held a stale
  `bridge_id: 2` for months under a dated comment asserting the wrong pairing,
  silently unused and therefore never caught. An ignored input is a worse guard
  than no input.

- **The `getCctpDomain` check is per-lane AND per-chain, and must stay that way**
  (verified on-chain 2026-08-01): each encoder knows DESTINATIONS, not itself.
  `getCctpDomain(8453)` answers `6` on the mainnet encoder and REVERTS
  `0x92a8560b` on the Base one. A chain-agnostic emission would be wrong.

- **Encoders are keyed by bridgeId, not by (chain, bridgeId).** The deployment
  is deterministic: `MakinaXRegistry` = `0xd91567af9d2792cb5760a73a7fc526c7c634876a`
  and every encoder carries the same address on Base and mainnet. Keying by id
  also means flipping a protocol's id moves its encoder with it — which is what
  makes the unresolved CCTP/LayerZero id safe to hold in one file.

### Bridge ids: SETTLED on-chain 2026-08-01 — and Orbit's constant is wrong

`MakinaXRegistry._bridgeEncoders` is a settable `mapping(uint16 => address)`,
so ids are registry state, not protocol constants. Three sources disagreed;
the encoders were discriminated by ABI (their implementations are ERC1967
proxies with unverified code, so names and generic getters are dead ends — but
each encoder exposes functions the others do not):

| id | probe | result | bridge |
|---|---|---|---|
| 1 | `isRouteRegistered(USDC-base, 1, USDC-eth)` | `true` | **Across** |
| 2 | `getLzEndpointId(1)` / `getLzEndpointId(8453)` | `30101` / revert `0xa044b96d` | **LayerZero** |
| 3 | `getCctpDomain(1)` | `0` | **CCTP** |

makina-x `IntegrationIds.sol` and the protocol's Rust reference `BridgeType` were right.
Orbit's `BridgeKind::from_id` HAD 2 and 3 swapped; fixed in Orbit PR #66
(v0.5.2-rc.5, 2026-08-02).

Registry `0xd91567af9d2792cb5760a73a7fc526c7c634876a`; encoders id 1
`0x2fb97323511e50ea6a62f2bf30be9b254517d586`, id 2
`0x44e22ad5f637ffe6b62d6e4a0b635e87509c48fb`, id 3
`0x97430094da8c0e37830834cf77e5d29babb2347f` — all three chain-identical across
Base and mainnet.

**Consequence for published artifacts:** every dialectic manifest published
before this — `starter-kit@0.6.0` and earlier — advertises `cctp-v2` on
bridgeId **2**, which is LayerZero's. Those versions are wrong on a signed,
immutable field. They need a version bump, a re-generate, a re-sign with the
production curator key, and a catalog `note` deprecating the old versions.
`registry/bridges.yaml` records the affected artifacts.

Orbit-side follow-ups (not the packages producer's to make):
0. ~~`setup/probe.rs` reads `getBridgeEncoder` off the MODULE~~ — **RESOLVED,
   Orbit PR #66 (v0.5.2-rc.5, 2026-08-02).** The probe now resolves
   `module.registry()` and calls `getBridgeEncoder` on the registry, documented
   as the correction of the July misdiagnosis. **Consequence: the per-lane
   requirements the packaging tool emits ARE evaluated by Orbit as of rc.5** — the earlier
   "correct but unreadable by the consumer" caveat no longer holds.
1. ~~`BridgeKind::from_id` has 2 and 3 swapped~~ — **RESOLVED, Orbit PR #66
   (v0.5.2-rc.5, 2026-08-02).** Now maps 2 -> LayerZero, 3 -> CCTP, carrying the
   measured provenance in its doc comment plus a guard test that fails
   deliberately when either lane becomes buildable.
2. CCTP is `recognized but DEFERRED` (`bridges/mod.rs`) for want of a
   destination `receiveMessage`. The protocol's Rust reference now ships one:
   `crates/common/src/bridges/cctp.rs` + `crates/spellcaster/src/cctp.rs` —
   Circle Iris attestation polling (5 s poll, 20 min timeout, 429 backoff, one
   auto-reattest) and `receiveCctpV2Message(bytes,bytes)`, with the
   `feat/cctp-status-and-claim` pin "send receiveMessage from the operator EOA,
   never via a Safe". Until it lands, a package advertising a CCTP lane
   advertises a lane the executing Orbit cannot take: either Orbit ports it, or
   the lane needs a declared-but-unsupported marker.


## Resolved (2026-08-02) — curator-suggested bridge loss cap

**Normativity:** THIS file is the working agreement, and Orbit's source (this
repository) is its home. It used to mirror a copy held in a separate context
repo (landed here via Orbit PR #66); that repo is retired, so there is no other
copy to reconcile against any more — an edit here is the whole change.

`bridge_loss_cap` requirement entries gain an optional `suggested` block:

```json
"suggested": {
  "bps": 3,
  "min_amount": "5000",
  "rationale": "Across relayers take whatever sits between input and the floor …"
}
```

Authority model is the staleness-tolerance one: the curator DECLARES, Orbit
prefills, and the owner RATIFIES by signing the Safe Tx-Builder batch (or edits
the value first). `who` stays `safe_owner` — a suggestion is a default, not a
decision. The goal is a non-technical owner completing bridge setup with one
signature per chain.

- **`min_amount` is REQUIRED whenever `bps` is present, and must be > 0.** The
  cap is a RATE; bridge costs are mostly FLAT. Measured (DESIGN-bridge-selection
  §2, Circle Iris live 2026-08-01): `forwardFee` Base→mainnet `$0.787` is **525
  bps at 15 USDC and 0.79 bps at $10,000**. A bare bps number is therefore
  honest at one size and a silent wall at another. Lint refuses `bps` without
  `min_amount`.
- **`min_amount` is in WHOLE TOKEN units, as a decimal string** (`"5000"` = 5000
  USDC, `"2"` = 2 WETH) — NOT minor units. It is a human-facing threshold that
  Orbit compares against a transfer size, never an ABI argument, so it is
  never coerced by the `call.args` typing rules.
- **`bridge_loss_cap` still carries NO `set`.** Orbit builds the call from
  `suggested` plus its own reconciliation rule. A curator-authored
  `set` with a hardcoded bps is exactly the authoritative-sounding-unenforced-
  fact pattern that produced the `cctp-v2 = bridgeId 2` error; lint refuses it.
- **Per-(bridge, token) declarations are allowed** even though the module's cap
  is per-`bridgeId`. Reconciling many suggestions to one on-chain value is
  Orbit's job, not the schema's; the schema records what the curator actually
  thinks per pair.
- **A declared lane with no `suggested` is a WARNING in 0.7.1**, promoted to an
  error in the next minor. The lint message says so, so the deadline travels
  with the diagnostic instead of living only here.

Ratified values (owner-ratified 2026-08-02 — do not invent others):

| bridge | token | bps | min_amount |
|---|---|---|---|
| across-v4 | USDC | 3 | `"5000"` |
| across-v4 | WETH | 3 | `"2"` (≈ $5k) |
| cctp-v2 | USDC | 1 | `"1000"` |

CCTP's 1 bps follows from the path split in DESIGN-bridge-selection §1: at
Standard finality `minimumFee` is 0, so `maxFee = 0` makes the burn genuinely
1:1 and the owner self-claims (`destinationCaller` is `bytes32(0)`, so
`receiveMessage` is permissionless and needs no root, mandate or instruction).
Any non-zero cap only buys Circle's forwarding, which is a FLAT fee. 1 bps at
the $1,000 floor is $0.10 — under the measured mainnet→Base `forwardFee`
($0.053) and over it for Base→mainnet ($0.787), i.e. it buys forwarding on the
cheap lane and forces self-claim on the expensive one, at the small sizes where
forwarding is worst value.

## Resolved (2026-08-07) — cc-108: `aavev3-supply`/`aavev3-borrow` gain `aave_pool_instance`

`makina-integrations` commit `d0a14e59` (2026-07-18, "feat: dusd monad aave
usdc (#78)") moved the Aave blueprint's pool input from a transpile-config
constant to a per-position var in place:

```diff
-        value: "${config.aavev3_core_instance}"
+        value: "${position.aave_pool_instance}"
```

The input was always named `aave_pool_instance`; what moved is where its
value comes from. This is a breaking change made in-place in a shared,
Makina-pinned catalog — it silently stopped every pre-July package from
composing on the Aave paths. `makina-integrations` is out of scope for this
repo (no revert); packages must supply the var instead.

**The packaging tool derives it, never hardcodes it.** Hardcoding today's Aave Core pool
(`0x87870Bca3F3fd6335C3F4ce8392d69350B4fA4E2` on mainnet) would rot the
moment a position targets Prime, Horizon, EtherFi or Umbrella — each has its
own `Pool` instance. The packaging tool's `enrich` reads it straight from the position's own
receipt token (the aToken for a supply leg, the variable-debt token for a
borrow leg) via `POOL()`, and cross-checks the same token's
`UNDERLYING_ASSET_ADDRESS()` against the position's `asset_address` — a
mismatch means the position's own tokens contradict each other, which is a
hard venue error, never a warning. Verified on mainnet: aEthWETH and
vDebtUSDC both answer `POOL()` = `0x87870bca3f3fd6335c3f4ce8392d69350b4fa4e2`;
`UNDERLYING_ASSET_ADDRESS()` returns WETH and USDC respectively. `generate`
stays a pure offline transform: it only requires the var be present
(`_require_aave_pool_instance`, matching the existing `_require_receipt`
pattern for `aave_token`/`debt_token`) and raises an actionable error naming
the remedy (the packaging tool's `enrich --refresh`) if it is missing.

## Resolved (2026-08-08) — cc-117: a position DECLARES its verifier

**The manifest now carries who can independently check a venue, instead of
Orbit knowing.** Positions gain an OPTIONAL `verifier` field. v1 vocabulary is a
single value, `"erc4626"`, and the enum is closed — extended deliberately, one
value at a time.

**Why the field exists.** Orbit's venue verification was a hardcoded
instruction-key list (`ERC4626_CLASS` in `packages/audit.rs`: `morpho-vault-v1`,
`morpho-vault-v2`, `susds-vault`). That list is Orbit-side knowledge of curator
content, which is the same coupling that produced the cc-115 incident:
Orbit's vendored copy of `schema/instruction-fields.json` sat pinned at `a1c22b6`
while `aave_pool_instance` landed here in `fa6b3db`, and Orbit silently
dropped the var — `dialectic/borrow` v0.7.0 could not compose on rc.27 at all.
Curator-signed data replaces Orbit's hardcoded table.

**What declaring it MEANS, exactly.** `verifier: "erc4626"` is a falsifiable
claim about that position, and it is testable with the probe Orbit already
runs: the position's `vars.vault_address` has code on its chain, and that
contract's `asset()` equals the position's `vars.asset_address`. Nothing more
is asserted — not that the vault is safe, solvent, or liquid.

**Absent is honest, not a gap.** No `verifier` means no independent on-chain
verifier exists for that position, and Orbit reports the venue `unverified`
— today's wording, unchanged. Morpho Blue market legs and Aave supply/borrow
legs have no such verifier and correctly carry no field.

**Never declare it where it is not true.** Orbit runs the probe, so a false
declaration becomes a loud audit failure — which is the correct outcome and
the reason the field is worth anything. Declared 2026-08-08 on 8 positions
across `dialectic-eth-yield` and `dialectic-usd-yield`, each verified against
mainnet/Base first: 8 of 8 vaults returned an `asset()` equal to the declared
`asset_address`.

**Degradation is one-directional and silent-free.** The field is optional and
additive, so every already-signed manifest stays valid. An unknown `verifier`
value on an older Orbit reports the venue `unverified` NAMING the value it did
not recognise, so a newer curator schema degrades honestly rather than failing
hard — and a curator can ship a new verifier kind before every subscriber has
upgraded.

**`schema/instruction-fields.json` stops being a cross-repo agreement.** cc-115
deletes Orbit's per-instruction field knowledge entirely; vars pass through
to the transpiler, which becomes the only validator. The file remains useful
INSIDE the packages producer (lint still checks emitted vars against it) but it
is no longer normative for anyone else, and nothing should vendor it again.
The C3 vendored-copy agreement is retired.

## Curator catalog v1 (decided 2026-07-25 — git-hosted, one entry URL)
- **Model:** each curator publishes a public git repo of SIGNED ARTIFACTS ONLY with ONE stable entry URL → `catalog.json`. Makina's marketplace (M5) indexes curator entry URLs + pubkeys for discovery/distribution to agents; it hosts nothing and can't tamper (everything curator-signed). Git history = the transparency log; versions append-only/immutable.
- **Entry URL:** must be host-migratable and stable for years (it gets baked into Makina's index + Orbit configs) — recommend a curator-owned domain (e.g. `packages.dialectic.com/catalog.json` via Pages/CDN) over raw GitHub URLs.
- **`catalog.json`:** `{schema_version, curator{id, pubkey, url}, generated_at, packages[{package_id, latest, versions[{version, manifest_url (RELATIVE to catalog URL, so hosts can change without re-signing), manifest_sha256, status: active|deprecated|revoked}]}], signature}`. Signed with the curator key, JCS-minus-signature + EIP-191, **domain `makina-package-catalog/1/catalog`**. The manifest hash pins content per version; manifest sigs remain the root of trust (index tampering can hide, never forge).
- **Repo layout:** `catalog.json` at root; `packages/<curator>/<name>/<version>/manifest.json` immutable once merged (CI enforces: no edits to released versions, signature + hash verification on every PR).
- **Publication flow:** the packaging tool's `publish` = verify manifest sigs → copy signed artifacts → rebuild + re-sign catalog.json → PR to the catalog repo. Private definitions/PM notes NEVER cross into the public repo.
- **Orbit/Makina handoff:** a curator registers with Makina as (entry URL, curator pubkey) — one line. Orbit may pin curators directly (trusted_curators) or discover via Makina's index.

## Open decisions
- **Where transpile runs:** Safe app / prod API (Makina) generates the root; Orbit optionally re-transpiles to verify. Confirm.
- **Transfer primitive (M2 ask)** — requirements: fixed recipient, capped amount, value-exit accounting, explicit approval. Shape open, Makina's pick: merkle-leaf position instruction in makina-integrations OR module function + recipient allowlist (mirrors bridge `addRecipient`). `payment_via` in the manifest follows whichever lands. Also verify: owner `execTransaction` not restricted by guard (enables manual payment pre-M2).
- **`verify_setup` (cc-prompt-16) revision:** consume package `runtime_requirements[]` (declared, with config) rather than inferring.
- Manifest canonicalization for signing: reuse feed JCS/EIP-191.

## Adopted refinements
1. `recommended_mandate.basis: "nav_pct" | "absolute"` (NAV-relative default).
2. `feed.tokens: [...]` for `kind:"prices"` (Starter Kit).
3. Deliverable = composable `positions[]` (instructionKey + vars), not a monolithic rootfile.
4. Multi-chain `chains{}` + `bridges[]`; user opts into a subset.
5. `runtime_requirements[]` self-describing (check + set + who), distinct from transpile config keys.

## Position `tags` — transpiler grammar (2026-07-26, from the first live compose)
- A position's `tags` are fed to the makina transpiler, which REQUIRES the `tag:action` grammar (namespace:action). BARE tags fail: `invalid tag format, expected 'tag:action'`.
- ★ Do NOT put the package slug (or any package-label) in position `tags` — that broke the first compose (usd-yield/eth-yield emitted `tags: ["usd-yield"]` / `["eth-yield"]`). Package identity/provenance lives in the manifest, not in position tags.
- The packaging tool emit rule: either OMIT position `tags` (default — they're optional and not needed for composition) or emit only valid operational `tag:action` tags. Anything else fails `compose_root`'s transpile.

## Resolved (2026-08-08) — `groupId` is RESERVED: always emit `"0"`

**Supersedes the 2026-07-27 line "groupId groups the legs of one economic
position" and the 2026-07-27-late section "groupId stability + catalog version
notes".** Both were wrong about what the field is, and the second one built a
release-versioning rule on top of the mistake.

**The field is reserved.** The on-chain `Instruction` struct — the thing the
merkle leaf is built from — says so in its own comment:

```solidity
struct Instruction {
    uint256 positionId;
    bool isDebt;
    uint256 groupId;          // Reserved; only used for Core compatibility
    ...
}
```

**Three independent confirmations, none of them an inference from the others:**

1. That struct comment (makina-x contracts reference, `module-components.md`).
2. The Makina Safe-app PoC — the one this whole composition model
   was grounded in on 2026-07-17 — defaults `groupId` to `"0"` in its DB schema
   (`groupId String @default("0")`), in its request validation
   (`uintStringSchema.default("0")`), and in every seed and test it ships. It
   emits `group_id: "0"` into `caliber.yaml`.
3. Orbit's own `audit_package` (v0.5.2-rc.28) reports **0 hard issues**
   against a manifest whose positions all carry `groupId: "0"`, including one
   package with three morpho-market leg PAIRS that the old rule grouped.

**What went wrong.** The packaging tool invented a semantic for a reserved field — "morpho
market legs sharing a `market_id` share a group; everything else stands alone",
numbered `0..N-1` over the sorted key set. Nothing consumes it. But groupId IS
part of the merkle leaf, so the invention did have one effect: **it manufactured
forced re-signings.** Every venue added to a package renumbered the groups of
venues that had not changed, composing a different root for positions nobody
touched. The 0.5.1 "sorted-key renumbering" this document records as a
mislabeled patch was exactly that, and usd-yield hit it again on 2026-08-08
growing 5 venues to 23 (all five existing venues renumbered: 0→2, 1→3, 2→12,
3→13, and Base 0→3).

**The rule now.** Every emitted position carries `groupId: "0"`. There is no
grouping semantic to express, and a curator has no way to know what Core would
want if there ever is one.

**The nuance, stated so nobody re-derives the old rule from it.** Core's
`accountForPositionBatch(Instruction[] instructions, uint256[] groupIds)` takes
group ids as a SEPARATE call argument, so grouping does exist as a runtime
batching concept. What is reserved is the value inside the leaf — the only one
a manifest emits. Runtime batching is the caller's business, not the curator's.

**Versioning.** The stability rule itself was sound and survives, restated
without the mistake: any change that alters composed roots for an unchanged
venue set is at least a MINOR bump, and its catalog entry must say so. Moving to
all-zero IS such a change, so each package takes one final recomposition when it
next re-emits. After that, adding a venue leaves every existing position's leaf
untouched — which is what the old rule was trying and failing to protect.

**Migration (agreed 2026-08-08):** usd-yield takes it in 0.7.0, which was
already recomposing for the venue growth, so it costs nothing extra. borrow,
btc-yield and eth-yield take it whenever cc-122's §B0 fields force a fleet-wide
re-emit — one recomposition each instead of two.

**The packaging tool side:** `generate.py` emits the constant; the golden-groups test keeps its
job (it now pins all-zero, so an accidental reintroduction of numbering fails
loudly). **Orbit side:** no change required — it already ignores the value.

## Resolved (2026-08-10) — top-level `directions`: the manifest declares each verb's risk direction

**Written by the CTO as the SOURCE of the working agreement, so
the packages producer can mirror it into `schema/manifest-v0.3.json` without inverting the contract.**
Grounded in Orbit's shipped code, not in a proposal: this documents an interface Orbit already
implements and the packaging tool does not yet emit.

### The field

Optional, **top-level**, sibling of `chains` / `metadata` / `verification`:

```json
"directions": {
  "withdraw_from_market":        "decrease",
  "redeem_from_market_relative": "decrease",
  "lend_to_market":              "increase",
  "account_vault":               "neutral"
}
```

- **Key = the VERB**, i.e. the middle segment of a `protocol.verb.TOKEN` qualified instruction name.
  Not the qualified name. Not `protocol.verb`. (See the collision caveat below.)
- **Value ∈ `increase` | `decrease` | `neutral`.** Anything else is ignored with a warn, Orbit-side —
  so a typo degrades **silently to absent**. The packaging tool MUST validate at generate time; do not rely on
  Orbit to catch it.
- `#[serde(default)]` — **absent is legal**, so this is backward-compatible and needs **no
  `schema_version` bump**. Existing signed manifests stay valid.
- The field is inside the signed payload (it is part of the manifest, and the signature is JCS over
  the manifest minus `verification.manifest_sig`), so adding it **requires a re-sign**.

### Why it exists

Direction is deployment/protocol knowledge, so the same litmus that governs addresses governs it:
*adding protocol #51 must not require editing a `.rs` file.* Orbit's compiled verb table
(`instructions::direction::declared_direction`) is documented in its own source as a **transition
fallback** — *"New verbs arrive via manifests, not rows here"* — and is slated for deletion once
this field is populated fleet-wide.

### Orbit-side semantics the packaging tool must emit against (verified in source, 2026-08-10)

1. `packages/mod.rs` — `directions: BTreeMap<String, String>`, `#[serde(default)]`.
2. `instructions/direction.rs::resolve_direction_declared_only` — splits the qualified name on `.`,
   takes segment 1, looks it up. Unrecognised value → `None` + warn.
3. `packages/provenance.rs::manifest_direction_for` — **every governing package that declares a verb
   must AGREE.** On disagreement the declaration is **discarded entirely** and resolution falls
   through to inference, with a warn. Orbit will not pick a side. **Consequence for the packaging tool:** if two
   packages can govern the same position, their `directions` must agree — enforce it in lint,
   because nothing downstream will.
4. **Omission is NOT free any more — read this before relying on it.** Until 2026-08-10 an omitted
   verb fell through to *effect inference*, and the advice was simply "omit the ambiguous ones".
   After Orbit's cc-126 Item A, the **compose gate** resolves
   `manifest → compiled table → NAME RULE → inference`, so an omitted verb whose name contains
   `withdraw` / `redeem` / `repay` is now read as an **exit** by the name rule before inference ever
   runs. Corrected guidance:
   - Omission stays safe for order-independent verbs **whose names contain no exit word**
     (`place_limit_order`, `flashloan_request`) and for anything the negation guard catches
     (`cancel_*`, `revoke_*`, `*_request`).
   - **A verb that NAMES an exit but is not one MUST be declared explicitly**, because the compose
     gate will otherwise treat it as one.
   - A wrongly-declared direction is still worse than an absent one. The change is that "absent" is
     no longer a neutral choice for exit-shaped names.

### Derivation (the packaging tool, 2026-08-10) — no human judgement for two of three classes

`instructions/<key>.yaml` carries `instruction.path: "<blueprint>:<action>"`, and the action segment
IS the verb; `instruction_type` is declared per entry. So **ACCOUNTING and HARVEST derive to
`neutral` mechanically**, and only MANAGEMENT verbs need a curator decision — 17 verbs across the 9
instruction keys the current 5 packages use. Emit must be **derived**, never a hand-maintained list
in the generator: a hand-list is the same failure class as Orbit table this field replaces.

### ⚠ Known contract caveat — the key is the BARE verb, and verbs are not unique across protocols

Found by the packaging tool while grounding this, and it is structural, not cosmetic. Six verbs are shared across
protocols today: `add_collateral`, `deposit`, `repay_asset`, `withdraw_balanced`,
`withdraw_balanced_relative`, `withdraw_collateral` (morpho ∩ aave, curve ∩ convex). **All six agree
in direction today, so nothing is broken.** But a verb-keyed map cannot express one protocol's
`deposit` being an increase while another's is not.

**Agreed for now:** the packaging tool emits the union and **lint fails loudly** if two protocols' same-named verbs
would ever resolve differently. That converts the silent-corruption case into a publish-time
failure, which is where it belongs.

**Open, for the product owner — NOT decided:** whether Orbit's key should become `protocol.verb` (preferring the
more specific key when present, falling back to the bare verb). It is a small additive change
Orbit-side, but it is a **contract** change and therefore the product owner's call, not the CTO's or a session's.
Until then the constraint above is the contract, and it must not be worked around by inventing a
key format Orbit does not read.

### Consumers

- **Orbit — policy engine:** honours it today via `manifest_direction_for`.
- **Orbit — compose exit-coverage:** did **NOT** honour it (read the compiled table only,
  `compose/exit_coverage.rs`) — fixed under cc-126 Item A. Worth recording because it means
  populating this field alone would have changed nothing at the compose gate: the field and the
  consumer had to land together.

## Resolved (2026-10-05) — top-level `async_actions`: exits that are requested now and collected later

### The field

```json
"async_actions": { "<instructionKey>": [{ "request": ["<verb>", "..."], "collect": "<verb>" }] }
```

Keyed by `instructionKey`; each entry pairs the verbs that START an exit (it has to be collected
later) with the ONE verb that collects it. Verbs are bare verbs, the same keyspace as `directions`.
`#[serde(default)]` — absent is legal, so this is backward-compatible and needs no `schema_version`
bump. The field is inside the signed payload (JCS over the raw manifest), so adding it requires a
re-sign.

### Rule (enforced)

Every `collect` verb must be declared `"decrease"` in the same manifest's `directions`, and no
`request` verb may be declared `"increase"` (a request starts an exit: Orbit's own exit-sparing
gates — L2 staleness, curator exit-only severity — let it through). Under one instruction key, no
verb may be both a `request` and a `collect`, and no `request` verb may be listed twice (a shared
`collect` is fine). A package that breaks this, or names a pair with no `request` verb, is refused
as inconsistent:
`audit_package` reports `async_actions_inconsistent` (L1, hard — blocks `install_package` unless
`accept_issues`), and `compose_root` refuses it always.

### Orbit-side semantics (generic; no protocol knowledge)

- A successful mainnet execution of a declared `request` verb records the position as pending
  locally (`<state>/pending-collects/<machine>.json`, one file per Safe, named by its machine
  name — the package registry's convention); a successful mainnet `collect` clears it. Mainnet
  only: a test-fork rehearsal records and clears nothing. A replayed or reverted execution
  changes nothing.
- Readiness is decided by simulating the declared `collect` verb (plain `eth_call`). With a local
  record: success → `ready`; a revert WITH revert data → `pending`; a revert with no data, a
  provider error, a timeout or a call that cannot be built → `unknown`. With no local record, a
  held position whose collect simulates successfully reads `ready`, and anything else reads
  `none`.
- `get_portfolio` positions carry `collect: {state, status_for_the_user, next}`;
  `get_onboarding_status` carries `async_actions.positions`. `next` appears only when `ready`.
- Wording never promises a time.

### Consumers

- Orbit: `packages::async_actions` (validator, lookups), `pending_collect` (record, probe, words),
  the L1 audit and `compose_root`.
- The packages producer mirrors the field in its schema; the first user is
  `dialectic/tokenized-stocks` 0.2.0.

## Resolved (2026-10-16) — `chains.<id>.errors`: the errors a package declares for its contracts

### The field

```json
"chains": { "8453": {
  "config": { "redeem_queue": "0x…" },
  "errors": [
    { "signature": "AmountTooLow()",
      "description": "The amount is below the queue's minimum.",
      "contracts": ["${config.redeem_queue}"] },
    { "signature": "BelowMin(uint256 min)" }
  ]
} }
```

- `signature` (required) — a Solidity error signature, `Name(types…)`,
  parameter names optional, a leading `error ` accepted. The selector is
  derived from it; a signature that does not parse is skipped.
- `description` (optional) — what the error means, in the curator's words,
  shown to the owner after a colon. Orbit shows it only when it is one line
  of letters, spaces and `, ' -`, one sentence, at most 120 characters, with
  no digit (no amount, no address), no verdict phrase ("ready to send",
  "approve", "nothing was sent", …) and no word that asks for an action
  ("sign", "wallet", "retry", "send", "click", a link). Otherwise Orbit shows
  the declared name instead.
- `contracts` (optional) — the contracts that raise the error: addresses, or
  `${config.<key>}` naming an address in the same chain section's `config`.
  A scoped error is used only when the failing call ran at one of them (its
  own address, or the proxy a DELEGATECALL ran in). An entry that does not
  resolve is dropped; a declaration with no entry left is dropped whole,
  never widened to chain-wide.

### Orbit-side semantics (generic; no protocol knowledge)

- When a batch step reverts, the simulator traces the call and keeps the
  revert bytes of the call the failure started in. Orbit decodes those bytes
  against the errors declared by the packages that GOVERN the position; Orbit
  itself keeps no list of protocol errors.
- Scoped match: "<curator label> refused your withdrawal: <description>."
  Chain-wide match (no `contracts`): "This step was refused: <description>."
  — no contract is named. Without a usable description, the declared name
  stands in its place.
- No match, or no trace: "<label> refused your withdrawal without giving a
  reason." When the step gave a string reason that is not declared, Orbit
  says "<label> refused your withdrawal." and does not quote it.
- Two governing packages that declare the same signature and scope with
  different descriptions: neither description is shown; the name is.
- Compatibility: older Orbits ignore the field. An Orbit that reads it
  refuses a manifest whose `errors` entry is malformed (for example a
  non-string `signature`), which an older Orbit would have accepted — a
  producer must not publish a malformed entry.

## Resolved (2026-10-19) — `chains.<id>.activation_steps`: a step the operator takes once the root is active

### The field

```json
"chains": { "999": {
  "positions": [ { "instructionKey": "hyperliquid-signer", "positionId": "1104",
                   "vars": { "label": "Orbit's signer on your Hyperliquid account" } } ],
  "activation_steps": {
    "hyperliquid-signer": [{
      "verb": "add_api_wallet",
      "when": [{ "target": "0x0000000000000000000000000000000000000810",
                 "fn": "coreUserExists(address)",
                 "args": ["${config.caliber_address}"], "expect": "true" }],
      "owner_text": { "title": "…", "text": "…" }
    }]
  }
} }
```

- Optional, inside the signed payload, ignored by older Orbits. Unknown
  fields in a step are refused, so a later field in a step needs a
  compatibility hold before it is published.
- The key is an `instructionKey` of a position in the same chain section.
- `verb` is an action of that instruction (the middle segment of
  `protocol.verb.TOKEN`).
- `when` (optional) — read-only checks, each a `ReqCall` run as an `eth_call`
  that must return `expect`. A check with no `target` reads the module.
- `owner_text` (required) — the curator's words for what the owner approves,
  shown verbatim.

### Rules (enforced: audit `activation_steps_inconsistent`, hard; manifest verification; `compose_root`)

1. The key names a position on that chain, `verb` is an action of it, and a
   key carries at most one step.
2. `directions[verb]` is `neutral`, and `verb` is not in `egress`. A step
   never moves value.
3. Fully bound: the transpiled leaf for the step has no run-time input slots.
   `compose_root` checks this against the root it produced and refuses
   otherwise. Orbit never supplies a value to a step.
4. Every `when` check has an `expect`. Its `args` are literals or
   `${config.caliber_address}` / `${config.operator_address}`; nothing else is
   substituted.
5. `owner_text.title` is at most 80 characters and `owner_text.text` at most
   600; neither is empty, carries an address-like hex run, or a `${`.
6. At run time, the leaf's fixed state must name the operator, and that
   operator must be the key that sends. A step whose leaf names no operator
   never runs.

### Orbit-side semantics (generic; no protocol knowledge)

- What the owner sees: compose and batch answers carry the step in
  `settings_review.owner_text`, in a section titled "Also approved with this
  transaction" (one row per step, tagged New when the root adds it; the
  `detail` is the signed text), in the package's `approval_scope[].also`,
  and in compose's `activation_steps`.
- The runner (`run_activation_steps`, and right after `run_quick_setup`
  finalizes, and after a reviewed root update finalizes) takes a step only
  when its leaf is in the verified live library, execution is not paused,
  and every `when` check is true at the head block. It sends through the
  normal simulate-then-execute pipeline at most once per leaf
  (`activation-steps/<safe>/<chain>/<digest>.json`). A sent leaf is sent
  again only on an explicit request and only when a `when` check was false
  at the block before it landed, which proves it was dropped for a missing
  precondition.
- The runner reports `sent`; whether the step took effect is reported by the
  feature that uses it (`effect`). Once that feature reads the effect, the
  step leaves the root at the owner's next permissions update with no extra
  signature.
- A package setting may let the owner leave a step out (the Hyperliquid
  perps "without Orbit's signer" choice): the composition then adds none of
  the step's positions.

## ADOPTED (2026-08-17, CTO under the product owner's delegation) — top-level `egress`: the manifest names the verbs that move value OUT of the Safe

**Written by the CTO as the SOURCE of the working agreement; the packaging tool mirrors into
`schema/manifest-v0.3.json`; Orbit reads it. Lands here FIRST because it is a schema change
(the packaging tool refused, correctly, to settle it between two consumers).** Context: the product owner ruled 2026-08-17
that a makinaX egress (`transfer_to_address`, `unwrap_and_transfer_native[_fixed]`) is a
**HARVEST-typed leaf** — measured (`MEASUREMENT-egress-accounting-for-ops-transfers.md`, 20/20):
the module's harvest path runs only the type check + merkle proof — no value check, no
accounting, no cooldown; the recipient is pinned by the owner-signed proof, the amount is free.
**The mandate's per-target/per-period caps and above-threshold pause are therefore the ONLY
brakes on egress**, and the product owner accepted the cooldown loss in writing. That makes it load-bearing
that Orbit's policy can never read an egress as `neutral`.

### The field

Optional, **top-level**, sibling of `directions`:

```json
"egress": ["transfer_to_address", "unwrap_and_transfer_native", "unwrap_and_transfer_native_fixed"]
```

**Gas Top Up with a minimum interval (`gas_fixed_recipients_v1`, from 0.1.12).** The Gas Top Up
package may instead declare exactly one action,
`unwrap_and_transfer_native_fixed_cooldown` (`directions` = `increase`, `egress` = that verb only;
never both verbs in one version). Each of the two role prototypes per chain then carries, besides
`label`, `to`, `amount`, `wrapped_native_address` and `unwrap_forwarder`, all of these string vars:

| var | value |
|---|---|
| `kv_store_address`, `context_helper_address`, `math_helper_address`, `boolean_helper_address` | the addresses Orbit accepts for that chain (`instructions::operational::cooldown_contracts`: chains 1, 8453, 999); any other address, or any other chain, is refused |
| `min_interval` | whole seconds, decimal, `1`..=`2592000`; the same on both prototypes |
| `cooldown_key` | 32-byte hex: keccak256 of `dialectic.orbit.gas-top-up.last.v1:operator` on the operator prototype and of `…:guardian` on the guardian prototype |

Orbit derives the key of an owner-added recipient itself (keccak256 of the same prefix and the
recipient's lowercase `0x` address). At compose it also reads the four contracts' code on chain and
refuses unless each hash is the one it expects.

- **Entry = the BARE verb** — the SAME keyspace as `directions` (middle segment of
  `protocol.verb.TOKEN`), deliberately: one keyspace, one collision caveat, one migration if the product owner
  ever rules `protocol.verb`. This is the list where a collision means *ungated egress*, so the
  bare-verb caveat above bites hardest here — the packaging tool's lint (loud failure on same-named verbs
  resolving differently) is the guard until then.
- `#[serde(default)]` — absent is legal; no `schema_version` bump; inside the signed payload ⇒
  adding it requires a re-sign.
- **Invariant, producer-side (the packaging tool):** every verb listed in `egress` MUST carry an
  explicit `directions` entry and it **MUST be `increase`** ("it can reach the whole balance at
  the rate your caps allow"). Not merely non-neutral: a `decrease` would classify as an EXIT —
  the loosely-gated arm — which for an egress is the same ungated outcome by another door.
  **Consumer-side mirror (Orbit #250, ruled at review): a verb listed as egress by ANY installed
  package whose agreed declaration is anything other than `increase` ⇒ `Deny`
  (`direction.egress_not_increase`, naming verb, package(s), declared value) — the fourth door,
  closed with the other three.** An egress verb that would resolve by TYPE fallback
  raises `EgressDirectionRefused`; an egress verb in `omitted:` raises `EgressOmissionRefused`
  (an absent key hands the decision to whatever the consumer defaults to — worse than a wrong
  value, which can be read and objected to). The `egress` list is derived from a curator
  judgement in the decisions file — "does value leave the Safe" is NOT derivable from the tree.
- **Producer emits it — not lint-only.** A field only a linter knows is the two-surfaces defect.

### Orbit-side semantics (ruled 2026-08-17; landing as the policy PR on `fix/policy-harvest-manifest-direction`)

Measured before ruling: `policy/engine.rs::classify` returned `"neutral"` for EVERY
`CallSpec::Harvest` before consulting the manifest, and `pipeline::manifest_direction` returned
`None` for Harvest calls — so a HARVEST-typed egress with `directions: increase` was classified
neutral, ran no `caps.per_tx`, no per-token cap, no `daily_deployment`, no `review.above_per_tx`.
Ruled fix, all four together:

1. `classify`: for a Harvest call, consult the manifest direction FIRST; only when the manifest
   is silent fall to `neutral`. A Harvest verb declared `increase` runs the SAME increase arm as
   ManagePosition (pricing, caps, review) — not a copy.
2. `manifest_direction` for Harvest calls: a MACHINE-level lookup keyed by the action VERB across
   every installed package on the machine's chain incl. content-only (an ops package governs no
   position, so the governors-keyed path cannot be the only route). Same agree-or-absent rule as
   the governors path; **two packages disagreeing on a verb's direction ⇒ REFUSE naming both
   packages and both directions — never pick one** (a `neutral` winning over `increase` is a cap
   turning off). **Sharpened (the packaging tool, same day — the THIRD door):** `manifest_direction_for`'s
   existing rule for ordinary verbs is *discard the declaration on disagreement and fall back to
   inference* — correct where picking a side costs more than the fallback. For an EGRESS verb the
   asymmetry inverts: the fallback (harvest ⇒ neutral) IS the harm. So: **a verb listed in
   `egress` by ANY installed package on the machine, on which installed packages disagree ⇒
   `Deny` naming both packages and both directions** — never discard-and-infer. This is a SET
   property of manifests (two honest curators in one catalog can disagree with neither wrong),
   which no per-manifest producer invariant and no repo-scoped lint can close — it is the reason
   the `egress` field is load-bearing for tool-generated manifests too, not only foreign ones.
3. **Fail closed:** a Harvest verb listed in `egress` with NO declared direction ⇒ `Deny`
   (`direction.undeclared_egress`, naming verb + package). Never neutral.
4. Controls: a harvest verb NOT listed as egress and without a direction (merkl-style, value IN)
   stays `neutral`; the ManagePosition path is byte-unchanged.

### What the field is, and is not

Curator-authored and signature-covered ⇒ tamper-evident: an **accident-and-staleness guard**
against manifests the packaging tool didn't generate, hand-edits, and future verbs. It is **not** a defence
against a dishonest curator, who would simply omit the verb — that threat is met by the catalog
signature + the owner's own review of the batch (ruling ④'s "MONEY LEAVING THE SAFE — targets you
added" consent surface), not by this list. Same lesson as `directions` in 2026-08-10: **the field
and its consumer must land together** — populating `egress` alone changes nothing until Orbit's
Harvest arm reads the manifest.

## Resolved (2026-08-13) — tiers are an ordered lattice; the catalog owns the price

**The product owner's model:** the subscription is not per-package, it is tiered — `free < basic
< pro`. Packages belong to a tier (starter-kit and ops free, yield basic, borrow
pro). One payment unlocks everything at or below that tier. **Pro is inclusive of
basic.** Non-payment demotes to `free`, it does not cut off.

**What the published catalog said on 2026-08-13, read from the published catalog
rather than assumed** — the schema was package-scoped while the model is
tier-scoped, and the contradiction had already produced divergence with zero
payments taken:

| package | latest | hub_chain | currency | tiers declared |
|---|---|---|---|---|
| `borrow` | 0.9.2 | 1 | mainnet USDC | basic **and** pro |
| `eth-yield` | 0.8.0 | 1 | mainnet USDC | basic **and** pro |
| `btc-yield` | 0.8.0 | 1 | mainnet USDC | basic **and** pro |
| `usd-yield` | 0.9.0 | **8453** | **Base USDC** | basic **and** pro |
| `starter-kit` | 0.7.2 | — | — | no `subscription` — correct |

1. **No package belonged to a tier at all** — every paid one offered both.
2. **One tier id named two payment rails.** There was no coherent answer to
   *"where do I pay for basic."*
3. All 8 `(package, tier)` pairs shared receiver `0xe599729c2e…`, the test Safe
   factory-reset on 2026-08-13.
4. Published tier objects are exactly `{feed_level, id, receiver}` — **`amount`
   and `period_s` are ABSENT, not `null`.** A reader must branch on missing.

### The shape

**The catalog owns what a tier costs. The package declares which tier it is in.**
A value that can be referenced must never be duplicated — the same principle that
settled the manifest-guard pin and the catalog key. These had already drifted.

`catalog.json` gains a `tiers` registry, inheriting the catalog's existing
signature (`makina-package-catalog/1/catalog`) — right for a money-bearing
declaration:

```json
"tiers": [
  {"id": "free",  "rank": 0},
  {"id": "basic", "rank": 1, "hub_chain": 8453, "currency": "0x…",
   "receiver": "0x…", "amount": "…", "period_s": 2592000, "grace_s": 259200},
  {"id": "pro",   "rank": 2, "hub_chain": 8453, "currency": "0x…",
   "receiver": "0x…", "amount": "…", "period_s": 2592000, "grace_s": 259200}
]
```

`rank` is **explicit**, never array position and never alphabetical: positional
ordering is unreviewable and reorders silently in a diff. `free` carries no
payment fields — it is the demotion floor, not a product.

The manifest declares `access: {min_tier: "free"|"basic"|"pro"}` **and nothing
else about payment**.

```
rank(free)=0 < rank(basic)=1 < rank(pro)=2
entitled(user, package) ⇔ rank(user.tier) >= rank(package.access.min_tier)
```

An unknown, absent or lapsed user tier is rank 0.

**A single `min_tier`, never a list, and the reason is a failure mode.** With a
list, moving a package down to `basic` means remembering to also add `pro`;
forgetting silently removes access for paying **pro** subscribers and nothing
errors. With `min_tier` that state is unrepresentable. The live "basic and pro"
entries were exactly the redundancy that makes the mistake possible.

### `access`, not `subscription`

The key is **renamed**. `subscription` described a payment rail, and under
tiering the package carries no payment rail; leaving the name would give a key
that says *"here is how to pay me"* while containing only an entitlement level.
**Cost, stated:** Orbit branches on `subscription` presence for its audit L1
tier rules (2026-07-26 / 2026-07-28), so this is an Orbit change, not a packaging-tool-local
rename.

### `feed_level` is REMOVED and derived from the subscriber's rank

Two arguments, the second decisive:

- It carried no information: `feed_level == id` in all 8 published tiers.
- **Kept package-side, a `pro` subscriber reading a `min_tier: basic` package
  would be served `feed_level: basic`** — they paid for pro and receive degraded
  data. That inverts *"pro includes basic"* in the direction that costs a paying
  customer. Feed richness is a property of what the **subscriber bought**, not of
  the package.

**Unchanged, and it stays tier-side where it already lives:** the SAFETY
INVARIANT of 2026-07-22 — `risk_status` (the exit/blacklist channel) and
`/v1/status` are IDENTICAL in every tier. **THE SAFETY NET IS NEVER A PAID
FEATURE.** Only data richness is tiered.

### ⚠ `metadata.tier` is a NAME COLLISION — do not read it for entitlement

`metadata.tier` already exists and means `"free"|"paid"` (2026-07-26): a
different axis from `min_tier`'s `free|basic|pro`, with a different value set,
and Orbit types and audits on it. The packaging tool keeps **emitting** it, derived as
`"free" if min_tier == "free" else "paid"`, marked deprecated. **It cannot
distinguish basic from pro and must never be an entitlement input.**

### One receiver per TIER; per-package uniqueness is retired

The standing rule is *payment self-identifies the tier, no amount-based
disambiguation* (2026-07-22). Under tiering there is no package attribution left
to preserve — entitlement is `rank >= rank` — so a receiver identifies the
**tier** and nothing else. The per-`(package, tier)` receiver-uniqueness lint and
the shared-receiver exemption in `registry/curator.yaml` (2026-07-31) were both
built for package attribution and stop meaning anything. **New rule: every PAID
tier has a distinct receiver, checked once in the catalog.** Two addresses are
needed; the curator's billing Safe `0xae7f67EE9B8c465ACE4a1ec1138FaA483d93691A` (2-of-5 Safe on Base)
is one, the second is a key-ceremony output.

### ⚠ ORDERING: Orbit's reader lands BEFORE the republish

The rename is not confined to the packaging tool. `m.subscription.is_some()` is read at six
sites in Orbit (`tools/mod.rs` 2708 / 4543 / 5812 / 8126,
`packages/registry.rs:315`, `packages/audit.rs:279`), and one of them is a trap:

```rust
// packages/audit.rs:279
if m.subscription.is_some() && m.metadata.tier.is_none() { ...inconsistency... }
```

Remove `subscription` and **this check does not fail — its precondition stops
holding, and it silently passes over the scenario it was written for.** A rename
intended to improve correctness would disarm a correctness check. So Orbit
reader change lands first, in an RC, and must REWRITE that check rather than
repoint it. Republishing before then is what turns a rename into a silent
regression.

Continuing to emit `metadata.tier` (derived, deprecated) is what contains the
rest of the blast radius: `audit.rs:221` branches on `metadata.tier == "paid"`,
not on `subscription`, so it keeps working across the rename.

### Migration: republish all four. NO dual-accepting entitlement reader.

**`schema_version` is the string `"3"`, not `"0.3"`** — checked in the published
manifests and in `schema/manifest-v0.3.json`, which constrains it
`{"const": "3"}`. The FILE is named `v0.3` and the FIELD is `"3"`; that
mismatch is pre-existing and is a trap for anyone implementing against this
doc. **The bump is `"3"` → `"4"`**, in a new `schema/manifest-v0.4.json`.

Curator resolves entitlement **only** for `schema_version == "4"`; older
manifests **fail closed** — no entitlement, never a guess.

**⚠ NEVER USE AN ORDERING COMPARISON ON THIS FIELD.** It is an opaque string
`const`, not a semver. `>=` compares lexically, so `"10" < "4"`, and a future
bump to `"10"` would silently fail closed on every manifest — a total
entitlement outage that looks like a data problem. **Exact equality against a
supported set; anything unknown falls off the end and fails closed.** The same
applies to any consumer: the packaging tool selects its validator by dict lookup
(`SCHEMA_PATHS[declared]`), which has this property by construction.

Note for the packaging tool: DONE. The packaging tool's `schema` selects the validator by the manifest's
own `schema_version` via `SCHEMA_PATHS[declared]` behind an `@cache`d loader —
not a second constant beside a hard-coded path. The v3-pinned `SCHEMA_PATH`
back-compat alias and the mis-stated `DEFAULT_SCHEMA_VERSION` were deleted in
The packaging tool (2026-08-18); `SCHEMA_PATHS` is the only selector.

**Two live schemas means a MIRROR lands in both.** Adopting a top-level field
here and mirroring it into one schema file is the failure this section now
carries as a scar: `egress` was mirrored into `manifest-v0.3.json` while every
shipped package declares `schema_version: "4"`, and v0.4 is
`additionalProperties: false` — so the producer emitted a field its own live
schema refused. Latent only because no package uses a transfer verb yet. Any
future ADOPT here states which schema versions must carry the field, and the packaging tool's
mirror test enumerates every `schema/manifest-v*.json` the repo ships rather
than naming one.

C1 (2026-07-28) set a dual-reader precedent for `tiers[]` vs flat `receiver`, and
it is deliberately **not** followed here: a dual reader for a MONEY shape means
entitlement resolved two ways, which is the drift this change exists to remove.
The cost is four signatures against placeholder receivers on a wiped Safe, with
no amounts and zero payments taken — the cheapest this will ever be.

**⚠ Fail-closed is load-bearing, because deprecation does not make old versions
unreachable.** Measured 2026-08-12: curator server PARSES catalog `status` into
`CatalogEntry.status` and **never reads it** — the field is dead and
`check_package` keys on presence in the index. A subscriber pinned to
`borrow 0.9.2` keeps resolving against a manifest with no `min_tier`.
Fail-closed is what stops that becoming free access to a pro package.

### Amendment (2026-08-13, later the same day) — `access` is REQUIRED at schema 4, and the reason the first draft gave was inverted

The first cut of this section left `access` OPTIONAL, on the stated reasoning
that an absent block "reads as free, failing toward less access, never more".

**That justification is backwards, and the phrase is the hazard.** `min_tier` is
a **bar the subscriber must clear** — entitlement is
`rank(user) >= rank(min_tier)`. Resolving an absent `access` to `free` sets that
bar to rank 0, **which every user clears**. Absence therefore fails toward
**MORE** access. A `pro` package that loses its `access` block to a hand-edit or
a bad regeneration is read as free by any consumer applying that default, no
payment is prompted, the user installs, and the curator 402s them.

State it mechanically, never as "fails toward less access": **an absent `access`
resolves to the lowest bar, which every user clears.** The prose version reads
as conservative in both directions and passes review by feel — it did, three
times in one week, in three repos written by people being careful:

- **The packaging tool** (this doc, and `generate.py`: `definition.get("min_tier", FREE)`) —
  a package whose tier was dropped would have generated, linted, validated and
  SIGNED as free.
- **Orbit** — adopted the phrasing verbatim from the packaging tool into
  `requires_paid_entitlement`.
- **curator** — `max_rank()` on an empty registry returned `FREE_RANK`, on a
  branch whose own ruling called it fail-closed.

**Ruling.** `access` moves into `required` in `schema/manifest-v0.4.json`, and
The packaging tool's `generate` REFUSES a definition with no `min_tier` rather than defaulting
it. The ambiguous form stops being writable at all, which is worth more than
reporting it well — reporting is what you do when you cannot fix the shape.

**Consumers KEEP their absent-`access` default, and it is not redundant.** The
two layers do different jobs: a schema refuses to PRODUCE the ambiguity, a
reader survives ENCOUNTERING it, and only the reader still holds for a manifest
that arrived from somewhere the schema never gated (a hand edit, a pre-4
artifact, a another producer). **The reader arm must not be deleted when this
lands.** A future reader seeing a required field and a default for its absence
will read that default as dead code; it is the only layer left when the producer
was not us. Orbit's reader states this next to the code, and reports the
provenance gap at Warn — a manifest of unknown origin resolving to maximum
availability is warn-shaped, not info-shaped.

**One thing this does NOT change: the producer-side guarantee is narrower than
"the two shapes cannot coexist".** The packaging tool does not inspect manifests for both
keys. What holds is a property of the WRITE PATH: a given `(package, version)`
is written exactly once, the writer emits one shape, and the packaging tool's `generate` refuses
to regenerate at an already-published version. A manifest hand-edited after
publication sits outside it. `schema_version` by exact equality remains the
discriminator; any `access`-wins precedence rule is defence in depth and should
say so rather than look load-bearing.

### Acceptance

`a_package_declares_exactly_one_min_tier`,
`a_pro_subscriber_is_entitled_to_every_basic_package`,
`tier_cost_is_defined_once_in_the_catalog_and_referenced_by_packages`,
`two_packages_cannot_disagree_about_what_a_tier_costs` (must be RED against the
published manifests before it is green — it is the regression guard for exactly
what shipped), `a_free_package_needs_no_subscription_block`.

---

## Resolved (2026-08-14) — the CATALOG carries the tier registry (`catalog.tiers`)

**The producer that two files already claimed existed.** `registry/tiers.yaml`'s
own header and the packaging tool's `generate.py` both state that *"the packaging tool's `publish` copies it
into the signed `catalog.json`"*. It never did. Measured on
`origin/main:catalog.json`: top-level keys are exactly `curator, generated_at,
packages, schema_version, signature` — **no `tiers`** — and nothing under
`tooling/` reads `registry/tiers.yaml`.

**Why it is load-bearing now and was not before.** At schema 4 a manifest
declares `access.min_tier` and **no payment terms at all** —
`subscription.tiers[].receiver` is gone, not renamed. So the price moved to the
catalog by design, and the catalog was never taught to carry it. Consumer side
is already built and waiting: curator server's `TierRegistry::from_catalog`
parses `catalog["tiers"]`, absent ⇒ `None` ⇒ `required_rank` returns `None` for
**every** package ⇒ deny-all under on-chain entitlement, `starter-kit` included,
which is free. The migration removed the terms from where they lived without
adding them where they now belong.

### The shape

`catalog.tiers` is an ARRAY of tier objects — the same lattice
`registry/tiers.yaml` holds, copied verbatim into the signed catalog. It is
written to the consumer's existing contract (curator server `entitlement.rs`
`TierDef`/`TierTerms`), not the other way round:

| field | type | tiers |
|---|---|---|
| `id` | string — `free` \| `basic` \| `pro` | all |
| `rank` | integer, **explicit** — `free` 0, `basic` 1, `pro` 2 | all |
| `hub_chain` | integer chain id | paid only |
| `currency` | ERC-20 address string | paid only |
| `receiver` | address string, **distinct per paid tier** | paid only |
| `amount` | **decimal string in WHOLE units of `currency`** | paid only |
| `period_s` | integer seconds | paid only |
| `grace_s` | integer seconds | paid only |

- **`free` carries no payment fields.** It is the demotion floor, not a product,
  and a priced `free` would mean a lapsed subscriber lands somewhere they must
  pay for. It must still be PRESENT — `rank_of("free")` has to resolve, or a
  `min_tier: free` package denies.
- **`rank` is explicit and is CHECKED against the canonical lattice.** Ordering
  by array position turns a reorder in a diff into a repricing; ordering
  alphabetically gives `basic < free < pro`. An unchecked explicit rank is
  weaker than a positional one because it looks authoritative.

### `amount` is a decimal string in WHOLE units — pinned by a test, not a comment

`TierTerms.amount` is a `String` (*"decimal string, no float round-tripping"*)
and **no implementation converts units**. `"0.0020"` means 0.0020 USDC = 2000
base units at 6 decimals. The base-unit spelling of the same intent (`"2000"`)
is 10⁶ times larger and is indistinguishable from a legitimate price at a
glance, so the interpretation is pinned by an executable assertion on the
checked-in registry, never by prose. Producer-side validation additionally
refuses a non-string (unquoted YAML `0.0020` becomes a float), an exponent form,
a sign, separators, and a non-positive value.

### The product owner's pricing ruling, 2026-08-14

| tier | testing | production |
|---|---|---|
| `basic` | 0.0020 USDC | 20 USDC |
| `pro` | 0.0200 USDC | 200 USDC |

**TWO receivers, swept to one treasury.** The product owner asked for a single receiving
address; the standing rule of 2026-07-22 — *payment self-identifies the tier, no
amount-based disambiguation* — refuses it, and the arithmetic makes it sharper:
**basic:pro is exactly 10× at both the testing and the production values**, so
with one receiver the amount is the only discriminator and any implementation
that sums payments in a window lets **ten basic payments buy pro**. `borrow` is
pinned at `min_tier: pro`, so that is live rather than hypothetical. Resolution:
`pro` gets its own Safe, both sweep into one treasury. The rule stands unamended
and the lint stays.

**Both receivers exist as of 2026-08-14** — `pro` was produced hours after the
pricing ruling, so the "publish refuses until the ceremony" state described below
was real but short-lived:

| tier | receiver | Safe threshold |
|---|---|---|
| `basic` | `0xae7f67ee9b8c465ace4a1ec1138faa483d93691a` | 2-of-5 |
| `pro` | `0xb7444ccf1236b5df1b7820a551268e9ee420cef4` | **1-of-7** |

Independently verified on Base 8453 before being written down: `pro` is a
CONTRACT (Safe proxy), `getThreshold()` = 1, `getOwners()` = 7, and distinct from
`basic` under the lowercased comparison the lint actually performs. Stored
lowercase — addresses are lowercase everywhere in the packages producer (lint rule
`address-lowercase`) and every receiver comparison lowercases. The checksummed
form of the curator's billing Safe is `0xb7444CCf1236b5df1B7820a551268E9ee420cEf4`, kept in a
comment beside the value so the provenance survives the casing.

⚠ **`pro` is a TEST receiver at 1-of-7.** At 0.0200 USDC that is irrelevant. At
the production price of 200 USDC per subscriber it is not: any ONE of seven keys
can move all pro revenue. **The production receiver is a separate decision and it
is the product owner's** — recorded because a value nobody re-examines is precisely how a test
address becomes a production one.

### Publish REFUSES an unsellable lattice, and that is the honest state

The packaging tool's `publish` writes a SIGNED artifact, so a tier registry with a `"TBD"` in it
must not cross into the catalog: curator's parser accepts `"TBD"` as a present
string, yielding a registry whose `pro` receiver is an address that can never
receive. The intermediate state is **publish refuses**, naming the field and
that it is a ceremony output — not *publish emits a lattice with a hole in it*.
Structure and sellability stay two separate questions (a well-formed lattice may
carry a placeholder; a SELLABLE one may not), matching the existing
`receiver: "TBD"` carve-out of 2026-07-27.

**This was a real operational stop for the few hours it lasted:** with `pro`'s
receiver unset, the packaging tool's `publish` refused outright rather than publishing money
terms nobody could honour. The guard stays exactly as written now that both
values exist — it is the check that catches the NEXT placeholder, and a guard
that only ever ran while it was inconvenient would never have been trusted.

### Acceptance

`publish_copies_the_tier_lattice_into_the_catalog`,
`a_tier_with_TBD_is_refused`,
`the_amount_is_a_decimal_string_in_whole_units` (pins the 10⁶ question),
`receivers_remain_distinct_across_paid_tiers` (the 2026-07-22 rule, now enforced
on the OUTPUT as well as the input),
`the_published_catalog_parses_as_a_TierRegistry` — the deliverable: not "the
field is present" but the actual consumer shape, since cross-implementation
agreement is the entire point of writing a producer to a contract someone else
already implemented.

**Downstream, expected and correct:** curator server pinned today's truth with
`the_real_signed_catalog_has_no_tier_registry_yet`, whose assertion says to
delete it when the producer lands. **It goes RED when this ships.** A test that
fails when reality improves is doing its job; one that quietly kept passing
would have meant the producer never reached the real catalog.

---

## ADOPTED (2026-08-14) — versioned tier terms, so `terms(tier, T)` is answerable

**The product owner ruled on 2026-08-14: the WHOLE terms block is versioned and grandfathered
— price, period and grace together — and a swapped receiver stays resolvable for
one period + grace. See the payment-sufficiency ruling
(amendment).** What follows is the adopted shape. It follows from the owner's
sufficiency ruling — *"if currently the price is X then a payment of X made today
is still valid if tomorrow the price becomes Y"* — which cannot be implemented by
remembering a verdict, because curator re-derives the payment index from chain on
every start. The verdict must be a pure function of `(payment, terms history)`,
so the history has to be durable and signed, i.e. it has to live here.

### The shape

`amount` stops being a scalar and becomes a **time-indexed, append-only list**.
Not a second field beside it: a current price plus a history is two producers of
one fact, and the whole reason the catalog owns the price is that duplicates
drift.

```yaml
- id: basic
  rank: 1
  hub_chain: 8453
  currency: "0x833589fc…"
  receiver: "0xae7f67ee…"
  period_s: 2592000
  grace_s: 259200
  prices:
    - from_ts: 0            # genesis entry, see below
      amount: "0.0020"
    - from_ts: 1767225600   # the day the production price takes effect
      amount: "20"
```

- **`from_ts` is Unix seconds, compared against a BLOCK TIMESTAMP.** Grounded,
  not assumed: curator's `PaidRecord.last_payment_ts` is documented *"Unix
  seconds of the payment (block timestamp)"*. Publish time and `now()` are both
  wrong clocks and neither is available to the indexer.
- **`price(R, T)` = the amount of the LATEST entry whose `from_ts <= T`.** In
  force from `from_ts` INCLUSIVE. Stated because an off-by-one at a boundary is
  a real payment by a real subscriber.
- **The current price is derived** — `price(R, now)` — and is not stored
  separately.

### The first entry is `from_ts: 0`, and that is the point

**Recommend REQUIRING every tier's earliest entry to be `from_ts: 0`.** This does
not answer the question *"what governs a payment predating the first entry?"* —
it makes that state **unrepresentable**, which is worth more than an answer,
because an answer has to be remembered by whoever writes the next entry.

It is also correct for today: the only real payment is a `0.0200` test payment on
2026-08-14, judged against a `0.0020`/`0.0200` genesis entry, sufficient.

### Append-only — and a correction about where it can be enforced

⚠ **`registry_errors` structurally CANNOT detect a mutated-in-place price.** It
is a pure function of one snapshot; a snapshot that had its `"0.0020"` overwritten
with `"20"` is indistinguishable from one that always said `"20"`. Assigning the
rule there would leave it unenforced while looking enforced. The check needs a
PRIOR, and there is exactly one authoritative prior: the published
`catalog.json`. Splitting it:

| check | where | what it can see |
|---|---|---|
| entries sorted, `from_ts` unique, ≥1 entry, earliest is 0, every `amount` well-formed | `registry_errors` | one snapshot |
| **no existing `(tier, from_ts)` changed its amount, and none disappeared** | The packaging tool's `publish` / `catalog-sign`, against `load_catalog(catalog_root)` | the signed prior |

The second belongs beside `_prior_meta`, which already carries state across a
rebuild — so publish is where the artifact's own history is read, and the natural
home for the rule that history is append-only.

### THREE questions, and the third has not been raised before

1. **Do `period_s` and `grace_s` grandfather too?** The same argument applies —
   cutting grace 3d→1d retroactively lapses people. **The product owner ruled on price only.**
   Note the shape fork this creates: versioning only the amount (`prices: []`) vs
   versioning the whole terms block (`terms: [{from_ts, amount, period_s,
   grace_s}]`). The second costs almost nothing now and avoids a SECOND schema
   change to a signed artifact later — but it should not be adopted without the
   semantics, because a versioned field nobody has ruled on is an ambiguity
   inside the artifact rather than a spare capability.

2. **What governs a payment predating the first entry?** Moot under the
   `from_ts: 0` requirement above; needs an answer if that requirement is
   rejected.

3. **★ Does a RECEIVER change grandfather?** Not previously raised, and it is
   nearer than the other two. Curator resolves tier **by receiver** —
   `PaidRecord.rank` is documented *"which tier this payment is for (which
   receiver it landed on)"*. So when the `pro` receiver is replaced — and it is
   explicitly a TEST receiver at 1-of-7 whose production successor is already a
   planned decision — **payments made to the old address inside the entitlement
   window stop resolving to any tier at all.** Not a lapse for underpayment: the
   payment becomes invisible. Whether that is intended is a ruling, and it is the
   same versioning mechanism if the answer is "the old receiver stays resolvable
   for one period + grace".

### Ordering

U1 (this, the packaging tool) then U2 (curator's sufficiency check). U2 cannot precede U1
because there would be nothing to read. Both must land **before the production
prices do** — sufficiency is unenforced today, so any transfer of any size to a
tier receiver grants that tier, which is tolerable at 0.0020/0.0200 and is not at
20/200.

### ADOPTED SHAPE (supersedes the `prices:` sketch above)

Ruling 3 versions the whole block, and ruling 2 puts `receiver` inside it —
a swapped receiver must stay resolvable, which is the same mechanism.

```yaml
- id: free
  rank: 0                       # the floor carries no terms at all
- id: basic
  rank: 1
  hub_chain: 8453               # NOT versioned — see the scope boundary below
  currency: "0x833589fc…"       # NOT versioned
  decimals: 6                   # NOT versioned; the TOKEN's own decimals()
  terms:
    - from_ts: 0                # genesis entry, REQUIRED
      receiver: "0xae7f67ee…"
      amount: "0.0020"
      period_s: 2592000
      grace_s: 259200
```

- **`terms(R, T)`** = the entry with the greatest `from_ts <= T`. In force from
  `from_ts` INCLUSIVE.
- **Sufficiency:** a payment of `A` at block time `T` to a receiver identifying
  tier `R` is sufficient iff `A >= terms(R, T).amount`.
- **Window:** `paid_until = last_payment_ts + terms(R, T).period_s +
  terms(R, T).grace_s`, read at the payment's own entry — that is what
  grandfathering `period_s`/`grace_s` means.
- **Receiver resolution:** a tier is identified by ANY address appearing in any
  of its terms entries that is still inside the entitlement window. A swap is
  therefore safe by construction; nobody has to remember to keep the old address
  alive.
- **Basic and Pro may share one receiving address.** A receiver names where the
  curator is paid, not which tier was paid. The tier of a payment is the one the
  collection request names (`check_now`'s `tier`), and the approval behind it is
  for that tier's exact `amount` to that receiver, for one period. So on a shared
  receiver the two tiers are told apart by the named tier and by their amounts.
- **What Orbit checks in a catalog, and refuses whole (no tier is quoted) when it
  fails:** the tiers are `free` (rank 0), `basic` (rank 1) and `pro` (rank 2),
  each exactly once; a paid tier is priced in Base USDC with six decimals; its
  entries start at `from_ts` 0 and increase strictly; every entry has a
  `receiver` that is not the zero address, an `amount` above zero with at most
  six decimals, a `period_s` above zero and a `grace_s`.
- **What Orbit does not check:** it never compares receivers or amounts across
  tiers. Two tiers on one receiver load even when their amounts are equal; the
  tier is then known only from the collection request, not from the transfer. A
  curator that wants a payment attributable from the chain alone keeps the two
  amounts different.
- The same receiver repeating across entries of the SAME tier is a price change
  that did not move the address.

**`decimals` (added 2026-08-14, found by curator building U2).** `amount` is in
WHOLE units and an on-chain transfer value is a uint256 in BASE units;
converting between them needs the token's decimals, which existed until then
only inside a comment. **A comment is not a field**, so curator correctly
declined to build the sufficiency comparison rather than hard-code `6` on the
money path. **Declared here, VERIFIED there** — the server checks it against the
token's own `decimals()`, because a declared-only value that is wrong is wrong
by a factor of 10^n and the only witness that can catch the typo is the token.
An ABSENT value is a publish-time refusal, never a runtime ambiguity; an
unjudgeable one on the server serves loudly rather than demoting. It is also
cross-checked against `amount`: a price with more decimal places than the token
has cannot be expressed in base units, so no exact payment of it could ever be
made.

**SCOPE BOUNDARY, stated so it is not read as an oversight:** `hub_chain`,
`currency` and `decimals` are NOT versioned. The product owner ruled on price, period, grace and receiver.
Changing the chain or the token is a different kind of change — it is a new
payment rail rather than new terms on the same one — and versioning a field
nobody has ruled on would put an ambiguity inside the artifact. If it is ever
needed, it is the same mechanism and a separate ruling. `decimals` is the
strongest case of the three: decimals are a property of the TOKEN and a deployed
ERC-20's cannot change, so versioning it would state that they can.

⚠ **The known limitation, recorded rather than left implicit:** curator builds
one `ReceiverSpec` per paid tier as `(token = currency, receiver, rank)` and
filters `eth_getLogs` on that token address (`chain.rs:370-378`), so changing
`currency` or `hub_chain` makes every past payment INVISIBLE — not underpaid,
never queried. That is the same harm ruling 2 versioned the receiver to prevent,
reached through a different field. "A new payment rail rather than new terms"
describes the intent; it does not describe what happens to the people who
already paid. No chain or token change is planned, so this is a known
limitation and not a gap — doing it safely needs the same mechanism here plus a
ruling.

### Enforcement, split by what each check can actually see

| rule | where | why there |
|---|---|---|
| `terms` non-empty; `from_ts` unique and strictly ascending; earliest is `0`; every entry carries receiver/amount/period_s/grace_s; amount is a whole-unit decimal string; `free` carries none | The packaging tool's `tiers.registry_errors` | pure function of one snapshot — all it needs |
| **no prior entry changed or disappeared; no entry inserted at or below the prior maximum `from_ts`; no tier dropped** | The packaging tool's `publish` / the packaging tool's `catalog-sign`, against the published `catalog.json` | needs a PRIOR, and the signed catalog is the only authoritative one |

Inserting into the past is refused as well as editing, because a back-dated
entry rewrites verdicts for payments already made — the same harm as an edit,
reached by an append.

## Resolved (2026-11-06) — feed signer key rotation without reinstall (#245)

The curator can rotate the key that signs its feed without re-issuing manifests
and without subscribers reinstalling. The trust anchor does not move: a new feed
key is accepted only on the word of the **manifest key** (`curator.pubkey`) that
signed the installed manifest, never on the feed's own say-so.

- **Statement.** A key rotation statement is a JSON object, signed exactly like
  every other artifact here (JCS of the object without `signature`, then EIP-191)
  under the domain **`makina-data-feed/1/key-rotation`**, by the manifest key:

      { "schema_version": "1",
        "curator": { "id": "<curator id>", "pubkey": "<manifest key address>" },
        "from": "<feed key address being succeeded>",
        "to": "<new feed key address>",
        "from_retired_at": 1767225600,
        "signature": "0x…" }

  `from_retired_at` (unix seconds) is optional. Unknown fields, another schema
  major, a zero address, or `from == to` are refused. `curator.id` and
  `curator.pubkey` must equal the installed manifest's `curator` block.
- **Transport.** `/v1/feed` and `/v1/status` carry a top-level
  `key_rotations: [statement, …]`. The transport is untrusted; a statement that
  does not recover to the installed manifest's curator key is ignored (and the
  audit reports `key_rotation_refused`).
- **Which keys verify.** A package trusts its declared `feed.signer_pubkey` and
  every key reachable from it through accepted statements (`from` → `to`).
  A statement about a key the package never used changes nothing for it.
- **Overlap and retirement.** Both keys verify until `from_retired_at`; from that
  moment the `from` key's signatures are refused. Without a retirement the old
  key stays valid until a later statement retires it.
- **Rollback protection.** For one key the **earliest** retirement any accepted
  statement names wins; a retired key never returns (a replayed older statement,
  a later retirement date, or a statement endorsing it again do not restore it).
  Orbit persists accepted statements (`feed-keys.json` in its state directory)
  and re-verifies them when read back.
- **Producer obligations.** Serve the statement *before* signing with the new
  key, and keep serving it for as long as any published manifest still declares
  an older key (new installs of those manifests learn the rotation from it).
  Older Orbit releases ignore `key_rotations` and verify only the declared key,
  so the switch waits until subscribers run a release with this.
- **One encoding.** The signature must be `0x` (optional, once) followed by
  exactly 130 lowercase hex characters, `v` 27 or 28, low `s`; anything else is
  refused. A statement's identity is its signed content (curator, `from`, `to`,
  `from_retired_at`); re-encodings are not new statements.
- **Bounds (resource limits, not policy).** Orbit reads at most 32
  `key_rotations` entries per response and keeps at most 32 rotation edges
  (`from` → `to`) per curator key, one statement per edge (the earliest
  retirement). A new edge past the limit is refused; a tighter retirement for a
  known edge is always accepted. `key_rotations: null` or a non-list reads as
  absent. Concretely: past 32 stored rotations for one curator key a new rotation
  is refused, while re-signing an existing `from` → `to` pair with a retirement
  is always accepted.
- **Unreadable record.** If Orbit's stored record cannot be read in full, it is
  left untouched and no feed key is trusted for any curator until it is repaired
  (it might hold a retirement); `health_check` says so. Repair or restore the
  file rather than deleting it: deleting it loses the record of retired keys.
- **Compromise rotations.** A curator rotating because the old feed key leaked
  must also re-issue manifests declaring the new key: an install that never saw
  the retirement statement otherwise trusts the old key while a host withholds it.
- **Scope.** This rotates the FEED key only. Rotating the manifest/catalog key
  itself is still the ceremony above (Orbit ships the new pin).

## Resolved (2026-11-30) — `chains.<id>.positions[].market_data`: a position with no curator data by design

### The field

```json
"chains": { "8453": {
  "feed": { "kind": "full", "endpoint": "https://…", "signer_pubkey": "0x…" },
  "positions": [
    { "instructionKey": "morpho-vault-v1", "positionId": "…", "groupId": "0",
      "vars": { "label": "…", "asset_address": "0x…", "vault_address": "0x…" } },
    { "instructionKey": "…", "positionId": "…", "groupId": "0",
      "vars": { "label": "…" },
      "market_data": "none" }
  ]
} }
```

- `market_data` (optional, per position) — the single accepted value is
  `"none"`: the curator's feed does not cover this position, by design (a
  venue with no data source, a reward claim). Absent means the feed is
  expected to cover it, as before.
- Any other value (another string, an empty string, a different case) is a
  manifest defect: Orbit refuses the manifest at verification and names the
  position. A non-string is a malformed manifest.
- The field is inside the curator-signed manifest like every other field.
- It is **not** part of the composed root: it never reaches the transpiler,
  and a manifest with and without it composes to the same root. It does not
  go in `tags` (tags reach the transpiler and change the root).

### Orbit-side semantics (generic; no protocol knowledge)

- In a package whose chain section serves a feed, a current feed's silence
  about a flagged position is not read as caution. That is all the flag
  excuses.
- The package's feed still governs the position: when its data is late, its
  plan has lapsed or isn't paid, or Orbit has no verified data from it, the
  flagged position is paused for increases exactly like the package's other
  positions. A flagged position reads as normal only when every feed that
  governs it is verified and current.
- A status the curator does serve for a flagged position (caution, exit,
  blacklist, or a capacity row) still applies; across governing packages the
  strictest wins. A second package that governs the same position without
  the flag is not excused: its silence still holds the position.
- Nothing else changes: valuation, the on-chain price requirement (an
  unpriced increase is refused, never counted as zero), every cap, cadence,
  the circuit breaker and the module's on-chain checks.
- Feed coverage (audit `coverage_missing`, the served / declared counts of
  `audit_package` and `package_health`) leaves flagged positions out, and
  `get_market_context` shows them as having no curator data by design rather
  than missing from the feed.
- Compatibility: older Orbits ignore the field (a position has no
  `deny_unknown_fields`) and keep treating a flagged position the feed does
  not serve as caution, so it stays closed to increases there; exits are
  unaffected. That is the safe direction, so a producer can publish the field
  before every subscriber has updated.
