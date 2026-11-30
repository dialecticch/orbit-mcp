# Portfolio reads

The owner page calls the existing authenticated local console endpoints:
`POST /api/console/get_portfolio` and `POST /api/console/get_balances`.
Both dispatch to the same service methods as MCP. They use the existing
owner token and do not expose a separate public API.

Portfolio responses retain their existing NAV, positions and idle balances.
These additive fields support the owner portfolio view:

- Idle balances carry `address` independently of the display symbol, `value`
  in the snapshot's NAV currency, and `quantity_unit` when token decimals are
  known. Missing value means unpriced or an older snapshot; measured zero is
  explicit. Cached reads retain the contribution used for that snapshot's NAV.
- Positions may carry `quantity`, `quantity_unit`, `display_label`,
  `holding_id` and `holding_label`. Missing fields mean unsupported or
  unmeasured. These are display facts, not new permissions or execution inputs.
- `get_balances` includes the associated accounting currency, decimals and
  warnings. Invalid stored balance JSON is an error, not an empty portfolio.

A client may net positions only when an explicit `holding_id` connects them.
Protocol names, position labels and the execution `group_id` do not establish
an economic relationship. Individual debt rows remain negative. Unknown
values, unreconciled NAV, transfers in flight or negative allocations prevent
a complete donut chart. USDC accounting units are not relabeled USD.

## Hyperliquid Core sleeves (rc.30)

`get_portfolio` computes `sleeves` once for chat and the page: DeFi (verified
EVM NAV minus priced idle balances minus in-flight credit), spot (priced idle
balances plus Core spot the module oracle can price), perp equity (Core
margin-account equity, never position notional) and bridges in flight;
`total_usd` is their sum when the EVM side is exact and is the headline:
`nav.amount` for one Safe, for each fleet `safes[]` entry, and
`global.nav.amount` for the fleet (0.1.2, #104). Each fleet
`global.nav.per_safe[]` row carries the same headline as `nav`, with the
EVM-only figure beside it as `evm_nav`.
`nav.evm_amount` keeps the EVM-only figure; `nav.partial` and a plain
`value_note` say when part of the headline is estimated, cached or missing;
`nav.core_included` is true only when Core's value is inside it (a Core read
that returned nothing leaves Core out and says so). This is display only: the
portfolio document policy reads keeps the EVM figure. `unverified` lists plain
sentences for estimated, cached or missing parts; `summary` holds the
sentences an agent relays verbatim.

A saved reading older than three poll intervals (`stale_after_s`) is read
again on the next `get_portfolio` or `get_balances` instead of being served
(0.1.2, #105). The re-read is bounded by the background poll's own limit
(`MACHINE_POLL_TIMEOUT_S`), and a fleet read re-reads its Safes at the same
time. When that read fails or runs out of time, the saved reading is served
with the "Showing your last saved balances from …" warning. Internal status
reads keep using the saved reading; `get_position_value` and the onboarding
"funded" fact mark a saved reading past the window as possibly out of date.

When the Safe's past activity can't be read past a stretch every configured
connection refuses (0.1.3-rc.5, #237), the read still goes live: balances and
positions are read at the head and do not need the activity record. The
document then carries `history`: `status: "stuck"`, `live` (`balances`,
`positions`), `stale` (`token_list`: tokens learned from the activity record,
such as those added to the Safe's price list; `activity`),
`read_up_to_block`, `read_up_to` and `age_seconds`. A plain warning says the
same. A cached read carries `history` while the record is still stuck.

Core accounts keep the last complete read in memory. A read that fails with
a 429 or timeout returns that snapshot with `positions_source: "cached"`,
provenance `stale` and `complete: false`; a first-ever failure returns
`unavailable` with no rows. The page shows cached rows with a "last read"
caption and a busy card for the first failure; it never shows "No open
positions" for a failed read. Position rows carry mark, leverage schedule,
margin, funding, ROE and the precompile's maximum leverage; the account
carries its leverage (gross notional ÷ equity). The HyperEVM chain row folds
the counted Core value in.

## Supported Morpho linkage

The adapter recognizes the reviewed Morpho accounting instruction shapes by
decoding their complete ordered command routing, committed arguments, helper
addresses and output slots. It requires a matching on-chain instruction root,
one collateral/debt pair for the same Safe and market, the same accounting
block, and matching market-parameter hash and affected tokens. The market and
quantity calls use that block too. Duplicate or incomplete pairs remain
ungrouped.

The deployment/helper allowlist recognizes reviewed ABI behavior; it is not a
fresh runtime code-hash verification. Other accounting shapes remain unlinked.
The reviewed debt source does not establish a current repayment quantity, so
no debt-token amount is inferred from shares or accounting value. Recognition
is tested against source-pinned Borrow 0.11.0 compilation fixtures, including
deduplicated command slots. These fixtures do not establish live Safe acceptance.

## Package labels and request-then-collect exits (rc.4)

A position an installed package GOVERNS is named by that curator's `label`
var in `display_label` (for example "Apple"), unless a linked-pair label is
already set. A package that declares the position without governing it never
names it. The on-chain qualified name stays in `label`.

When the position's GOVERNING package declares `async_actions`, the position
carries `collect`:

- `state`: `none` | `pending` | `ready` | `unknown`.
- `status_for_the_user`: the owner's sentence ("Your Apple withdrawal is being
  processed. This can take a few days.", "… is ready to collect.", "We couldn't
  check your Apple withdrawal just now."); absent for `none`. The position is
  named by the governing curator's label, else by its rootfile description;
  never by the qualified name.
- `next`: present only when `ready`; the agent's instruction naming the
  collect call. Never relayed.

Readiness is a plain `eth_call` simulation of the declared collect verb (never
Tenderly, never the fork) on every live read. Each simulation has a 5-second
deadline, and all the simulations of one read share a 10-second budget: each
gets the smaller of 5 seconds and what is left, and once the budget is spent
the remaining positions are not checked. A check that runs out of time, or is
skipped for lack of it, counts as a check that could not run. It
mints no simulation receipt: nothing it does can later be executed. Within one
read a position's collect is simulated at most once (cached per Safe,
position, block and verb); nothing is kept between reads. A Safe whose
packages declare no `async_actions` makes no extra read. A read served from
a healthy snapshot (the default `fresh=false` read) still probes, under the
same limits. Only a read served from the snapshot BECAUSE the live read
failed (the inline refresh failed, or the background poll is failing) probes
nothing: a recorded withdrawal reads `unknown` and every other declared
position reads `none`.

- The collect would succeed: `ready`.
- It reverts with revert data (the protocol says "not yet"): `pending`. Any
  revert that carries data counts, including a refusal by the module itself
  (for example a misconfigured operator), which therefore also reads "being
  processed".
- The provider fails (including a failed call that carries no revert data),
  the deadline runs out, the call cannot be built, or no operator address is
  known: `unknown` when
  this computer recorded the request — never `ready`, never `pending`, never
  nothing.
- No local record (lost, damaged, or the request was made elsewhere): a held
  position is still probed, and a collect that would succeed reads `ready`.
  Anything else reads `none`.

The collect is simulated without parameters, since a read has none to give.
A collect verb whose instruction needs runtime parameters therefore cannot be
checked: it reads `unknown` for a recorded withdrawal and is never recovered
as `ready` without a record.
