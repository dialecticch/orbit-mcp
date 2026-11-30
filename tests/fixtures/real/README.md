# Real-shaped fixture corpus (#112 P2, lane QR)

Everything under this directory was captured **read-only**, from **public**
endpoints only:

- `https://ethereum-rpc.publicnode.com` (Mainnet JSON-RPC)
- `https://base-rpc.publicnode.com` (Base JSON-RPC)
- `https://hyperliquid-rpc.publicnode.com` (HyperEVM JSON-RPC)
- `https://api.hyperliquid.xyz/info` (public Hyperliquid info API)

No owner address, no owner transaction hash, no RPC key and no `.env` value
is stored anywhere in this tree. Where a capture needed *some* account to
query, it used a public, unrelated account (never the product owner's Safe),
and the account's own address is deliberately **not** reproduced in the
fixture files or in this README — only the response shapes matter to the
tests that replay them. Where a case only needs a documented shape and no
real account carries it conveniently, the fixture is synthetic and labelled
`*.synthetic.json`.

Every fixture here is consumed by a `tests/replay_*.rs` file that drives it
through real Orbit code (not just `serde_json::from_str` parsing) and
asserts on the resulting behaviour.

## hyperliquid/ — Hyperliquid info-API shapes (resting + trigger orders)

Captured by:
1. `POST https://api.hyperliquid.xyz/info {"type":"recentTrades","coin":"BTC"}`
   to find a public account that currently holds open orders.
2. For that account, `POST .../info {"type":"frontendOpenOrders","user":<addr>}`
   and `{"type":"openOrders","user":<addr>}`, saved verbatim (pretty-printed)
   as `frontendOpenOrders.json` / `openOrders.json`. The account turned up
   three resting orders side by side in one response: a plain perp limit
   order (`"coin":"ETH"`, `isTrigger: false`), a reduce-only perp stop-market
   trigger order (`"coin":"BTC"`, `isTrigger: true`, `isPositionTpsl: true`),
   and a **spot** order (`"coin":"@591"` — Hyperliquid's spot-dex naming,
   an `@`-prefixed spot-market index rather than a perp coin symbol) — so
   nothing was edited beyond pretty-printing, and the need for a spot
   order next to perp orders is already covered by this one capture; no
   second capture was needed. No `user`/address field is present in either
   response shape, so there was nothing to redact.
3. `extraAgents.synthetic.json` is **not** a capture: a live account with a
   populated `extraAgents` list (a registered Hyperliquid API wallet) was not
   found among public accounts queried, so this file is a synthetic instance
   of the documented response shape (`address`, `name`, `validUntil`), with
   placeholder addresses, for the "other apps' API wallets" surface.

### Refresh
Re-run step 1 with a different `coin`, pick any `user` from the returned
`users` lists, and re-run step 2 against it. Keep looking until one account's
`frontendOpenOrders` answer contains both an `isTrigger: true` and an
`isTrigger: false` row (most active accounts do). Re-pretty-print with
`python3 -m json.tool` and overwrite the two files.

## vault/ — a real ERC-4626 deposit+withdraw receipt (#98 shape)

`deposit_receipt.json` / `withdraw_receipt.json`: full `eth_getTransactionReceipt`
bodies from mainnet, captured via `ethereum-rpc.publicnode.com`, for a real
deposit into and withdrawal from **sDAI** (`0x83F20F44975D03b1b09e64809B757c47f942BEeA`,
Savings Dai — a public ERC-4626 vault over DAI, totally unrelated to the
product owner's Safe). The depositor/withdrawer addresses belong to an
unrelated public leverage-looping bot found via recent `Deposit`/`Withdraw`
event logs; they are not the owner's. Each receipt carries the vault's own
`Deposit`/`Withdraw` event alongside the vault's share-token `Transfer`
event(s), and in both receipts the share `Transfer` amount(s) exactly equal
the `shares` field the `Deposit`/`Withdraw` event itself reports — the real
"mints/burns shares" shape #98 needed and mocks never produced.

### Refresh
Pick any busy ERC-4626 vault address (e.g. from an existing package manifest
under `tests/fixtures/*.json`, field `vault_address`), compute the standard
`Deposit(address,address,uint256,uint256)` / `Withdraw(address,address,address,uint256,uint256)`
event topics with `cast sig-event`, and `cast logs --from-block <head-~1000> --to-block latest --address <vault> <topic>`
against a public RPC (recent-only; these free endpoints refuse
`eth_getLogs`/`eth_getTransactionReceipt` once the range or age crosses into
what they class as an archive request — keep the window small and recent).
Take one matching `transactionHash` per event kind and
`eth_getTransactionReceipt` it; pretty-print and save.

## precompile/ — a live `PrecompileOutOfGas`-class error response

`precompile_out_of_gas.json`: a live, block-pinned capture from
`hyperliquid-rpc.publicnode.com` — `eth_call` to the L1Read `tokenInfo`
precompile (`0x...080c`) with an explicit low `gas` cap on the call itself
(`"gas":"0x61a8"`, 25000), pinned at a real recent block. The node refuses to
meter the precompile at that gas and returns the real body saved here. This
is the same failure class `src/reads/pinned_call.rs`'s own module doc
describes (a provider answering a pinned precompile read with an
out-of-gas-class error while another endpoint serves the identical call);
this particular public node's own wording is the longer "out of gas: gas
exhausted during precompiled contract execution: N" rather than the shorter
"PrecompileOutOfGas" string some other node clients use. Orbit's failover
logic keys off the attempt failing, not off one exact vendor string.

### Refresh
Pin to the current head block, call `eth_call` against any L1Read precompile
address (`0x...0800`–`0x...081f`) with a small explicit `gas` value (start
around `0x61a8`; too low instead gives "intrinsic gas too low"), and save the
JSON-RPC error body verbatim.

## makina_redeem/ — downstream protocol reverts (#101)

`amount_too_low.json`: the `requestRedeem(uint256,address,uint256)` selector
and the `AmountTooLow()` revert selector from a public Makina "Redeem Queue
NFT" (the #101 shape: a redeem request below the queue's own
`minRedeemAmount()`). Both selectors were independently re-verified this
session with `cast sig`; the revert bytes themselves are carried over from
an earlier read-only capture against the same public queue, because a fresh
re-call against that capture's queue reference found the deployment has since
moved on — see the file's own `_provenance` for the full story.

`makina_unauthorized_caller.json`: a fully fresh, live capture this session —
`redeem()` on a different, currently-live public Makina "Machine" proxy on
Base, called by a real unrelated public depositor address with an amount of
1. It reverts with a custom error, `UnauthorizedCaller()` — captured
expecting a second UNDECLARED-selector example, but it turned out not to be
one: that selector (`0x5c427cd9`) coincidentally collides with a REAL error
`IMakinaXErrors` (Orbit's own module ABI) declares for its own
operator/guardian-gated calls, so `decode_revert` correctly reports it as
KNOWN rather than falling through. Kept as a fixture anyway because the
collision itself is real and worth having on record (an accepted ambiguity
of 4-byte selectors, not a bug) — see its own `_provenance` and
`tests/replay_makina_revert.rs` for the full explanation.

`amount_too_low.json`'s `AmountTooLow()` selector is consumed in
`tests/replay_makina_revert.rs`: it is genuinely undeclared in Orbit's own
module ABI (`IMakinaXErrors` / `IWeirollVMErrors`), so `chain::decode_revert`
must not invent a name for it — it must fall through to the generic/unknown
path, contrasted in the same test against a real **declared** module error
(`AccountingMandatory`, known) and against `UnauthorizedCaller()` above
(coincidentally also known, for a different reason).

### Refresh
Re-derive the earlier capture's queue address (or
find a current one: Makina "Redeem Queue NFT" beacon proxies share one
beacon; `cast call <beacon> "implementation()(address)"` identifies the
class), call `requestRedeem` with `shares` just under the queue's
`minRedeemAmount()`, and record the revert bytes with `cast call ... 2>&1`
over a public RPC. `cast sig "<Name>()"` recomputes any selector
independently.
