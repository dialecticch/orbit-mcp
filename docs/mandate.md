# The Mandate — spec of record

The mandate is the user-owned, deterministic policy config for one machine.
The Rust schema in [`src/policy/mandate.rs`](../src/policy/mandate.rs) is
normative; this document explains the semantics. Design razor: **enforcement
stays code; judgment stays with the agent; the agent must never be able to
loosen its own constraints.**

## Core security invariants

1. **No mandate ⇒ no VENUE writes.** A machine without an active mandate
   refuses `execute_action` with `mandate_required` for venue positions, in
   every operating mode. (Simulation still works — the mandate error appears in
   its `policy` block.)

   **Swaps and harvests are the exception only until limits are first
   signed (#189).** On an Orbit no mandate has ever governed, the labels
   `swap` and `harvest` and the corridor ops actions (approve, transfer,
   cancel approval, unwrap-and-transfer) run without one, recorded as
   "corridor action: no mandate required (starter-kit swap / basic-ops
   harvest)"; the module's own `maxSwapLossBps` and `minOutputAmount` floor
   still bind. A transfer is part of this exception only when it pays this
   install's own operator or guardian for that Safe (the default Gas Top
   Up). A transfer to any other recipient (a Token Transfers recipient, a
   custom Gas Top Up recipient, or one whose recipient cannot be read from
   the leaf) refuses with `mandate_required`, like a venue write, and
   `compose_root` asks for the limits before composing a root that carries
   such a recipient. Once any Safe has had signed limits, every Safe needs them.
   Orbit records the first activation in `mandates/ever-governed.toml` and
   never removes it. From then on these actions refuse, with "Nothing was
   sent." and an owner-page step, when the limits can't be loaded
   (`mandate.unavailable`), don't cover this Safe
   (`mandate.safe_not_covered`), or were removed (`mandate.removed`). One
   check decides this for simulation and execution:
   `policy::ever_governed`.
2. **The agent's tools cannot fabricate approval or sign for an owner.**
   Action-review decisions can be relayed through `record_review_outcome` only
   from the user’s genuine quoted response, and a relayed "yes" is a request,
   not an approval: the review runs only on the owner's own wallet signature
   (the signing link, or the owner page) or when its signed veto window ends. Mandate activation requires a
   verified Safe-owner signature, submitted through the owner page or the
   supported headless present/submit tools. Tool transport does not grant
   signing authority. An agent with shell access can still use the owner-page
   token; see the review rail threat model below.
3. **Execute re-evaluates policy.** A sim receipt proves simulation, not
   permission: counters move between simulate and execute, so the policy runs
   again (with a fresh fork-backend facts sim) at execute time.
4. **Unpriceable is conservative.** If a cap needs the action's value in the
   accounting currency and it cannot be priced (no oracle feed, no
   receipt-token mapping, structurally-zero accounting), deployment is
   REFUSED with an explanation. Exits are the one deliberate exception —
   derisking is never blocked on price.

## File & lifecycle

Default path `~/.orbit/mandates/<machine>.toml` (override:
`[safes.<name>].mandate_path`). The file is hand-editable — **file edits
are human by definition**: the registry hot-reloads on mtime change, but a
change only applies if it parses, validates for the machine's operating mode,
AND bumps `[mandate].version` (monotonic). A bad edit or same-version rewrite
keeps the previous mandate and logs a warning.

Changes via MCP go through `propose_global_mandate` (the mandate is ALWAYS
global — chain differences are `chains.<canonical-chain>` overlays; the per-chain
proposal tool was removed in v0.5.2-rc.23) → pending proposal (diff vs
active, loosenings flagged) → **one signature from a wallet that owns every governed Safe activates it** (the Safes' transaction threshold does not apply to the mandate)
through the owner page or `present_mandate_for_signing` and
`submit_mandate_signature` (writes the file, sets `activated_at`). Proposals expire after
`mcp.confirmation_expiry_s` (default 24h). Every policy decision logs the
mandate version it used.

Orbit confirms the signer owns every governed Safe by reading each Safe's
owners on chain, so a mandate can only be activated on a computer that runs
every Safe it names. A mandate naming a Safe this computer does not run
cannot be activated here (`safe_not_run_here`); sign it on the Orbit that runs
all of them. When a Safe's owners cannot be read right now, activation is
refused as `owners_unreadable` and can be retried; that refusal never counts
as a failed signature. Rolling back global limits needs the same signer: one
signature from a wallet that owns every governed Safe.

After activation, Orbit records a portfolio snapshot for every governed Safe
it runs, so the fleet's daily totals can be measured straight away. A
snapshot that cannot be read is listed in the answer as `not_recorded`;
`get_portfolio` with `fresh: true` records it, and Orbit also re-reads such a
Safe before the next write.

On a first adoption the proposal's `consequence_line` summarises the whole
document. On a revision, `changes` lists every signed field that moves,
including staleness policy, breaker thresholds, scope and per-token or
per-recipient caps. The signing presentation labels its hashes:
`hashes.wallet_shows` is the EIP-191 hash a wallet may display.

Presets set a perpetuals leverage limit: Cautious 1x (perps allowed, no
leverage), Balanced 2x, Active 5x. Any perp limit means orders that add perp
risk need Orbit to verify the trading account's equity; while it cannot (for
example an isolated-margin market it cannot read), those orders wait. Presets
apply to a first mandate only; revising an existing mandate through a preset
keeps its perp limit.

How perps count toward the value limits (0.1.1-rc.2): total value includes the
Hyperliquid perp account's value, read fresh with each order. An open perp
position counts toward the per-position and per-protocol limits by its posted
margin, not its size; the perp leverage limit applies separately. A mandate
with no perp leverage limit but a group leverage limit uses the group limit
for perps (gross open notional ÷ verified trading-account equity). The
Hyperliquid account does not count toward HyperEVM's share for a per-network
limit. While a transfer to the account is still settling, or Orbit can't read
the account (including positions on another Hyperliquid perp market), orders
that add perp risk are refused; closing and reducing are never affected.

Since 0.1.2: when your limits count value in a currency other than HyperEVM
USDC (for example US dollars), Orbit prices your Hyperliquid USDC through the
price reference your Hyperliquid package declares (package 0.1.5 and later),
read at the order's block. Before that package, a Safe whose limits count in
HyperEVM USDC keeps trading perps one-to-one, and a Safe whose limits count in
US dollars keeps using the price for USDC its own module already has, as
before; if it has none, Orbit says plainly that updating the Hyperliquid
package fixes it. If the package's reference has no price on your Safe yet,
the refusal names the pending settings change to approve. If your limits cover two Safes on HyperEVM, the
other Safe's Hyperliquid account is counted too: its value in the total, and
its posted margin plus its open orders toward the per-protocol limit. The
perp leverage limit applies to each Safe's own account. Open orders count
unless the exchange marks them reduce-only; a stop or take-profit that is not
reduce-only counts at the higher of its trigger and limit prices.

## Fields

```toml
[mandate]
version = 3                # monotonic, bumped on EVERY change
machine = "…"
activated_at = "…"         # set at activation, never at proposal

[caps]
per_tx = "500"                     # accounting-ccy units; hard deny above
daily_deployment = "2000"          # rolling 24h: increases + swaps out of idle
max_position_concentration_pct = 25 # of NAV, on increases; omit for no limit
[caps.per_token]                   # optional per-token per_tx overrides
"0xA0b8…eB48" = "250"
# Per-RECIPIENT per-tx caps for the owner-added transfer targets. FAIL CLOSED:
# a target with NO entry here is REFUSED at execution (`caps.per_target.unset`)
# — per_tx alone is not a bound on egress to a named recipient. Keys must be
# the recipient's full address (40 hex); validation refuses an abbreviated one.
[caps.per_target]
"0xC0ffee254729296a45a3885639AC7E10F9d54979" = "100"
[caps.per_target_daily]            # optional rolling 24h, same keys
"0xC0ffee254729296a45a3885639AC7E10F9d54979" = "300"

[cadence]
max_actions_per_hour = 4   # ALL write executions count; declared exits are exempt from the limit (they still count)
max_actions_per_day = 12

[staleness]                # inputs pluggable; curator feed lands in epic 6
l1_after_s = 3600          # L1: no increases; exits/rebalance allowed
l2_after_s = 21600         # L2: policy below
l2_policy = "hold"         # hold and exit_only both spare exits; both deny increases while L2-stale
require_market_data = false # true ⇒ UNGOVERNED (no curator) counts as L2. A GOVERNED feed that has never been polled is always L2, even when this is false.

[review]                   # THE review rail. MANDATORY outside WALLED mode
mode = "explicit_approval" # explicit_approval | veto_window | no_review ("none" is the older spelling)
above_per_tx = "250"       # actions above → review
                           # MUST be < caps.per_tx: at or above the cap the
                           # review rail can never trigger (validation refuses)
above_daily = "1000"       # 24h spend crossing this → review
                           # MUST be < caps.daily_deployment, same reason
window_s = 3600            # veto_window: objection window before auto-execution
quiet_hours = "22:00-07:00" # optional, owner-local; pauses the veto clock

[scope]
allow_debt_positions = false # false denies debt INCREASES; deleveraging is
                           # always allowed. NOTE THE POLARITY: this replaced
                           # `deny_debt_positions` and THE MEANING IS INVERTED.
                           # The old key is REFUSED at load, not translated —
                           # guessing would either revoke a permission you
                           # signed or grant one you did not
denied_position_ids = []   # untouchable in BOTH directions
```

`[confirm]` is gone. A document that still carries it is refused at
validation: rename the section to `[review]` and set `mode` (`explicit_approval`
or `veto_window`). There is no silent mapping.

### No review (`no_review`)

`mode = "no_review"` means there is no human checkpoint: the agent acts alone
within the hard caps. The caps, cadence, the loss brake and the staleness
rules all still apply. It is never a default and never inferred — the owner
chooses it by name (`global.review.mode = "no_review"` in the interview, or
`no_review: true` on a profile); `"none"` or a blank answer is refused. In this
mode `above_per_tx`, `above_daily` and `quiet_hours` are left out (a document
that sets them is refused, since nothing would wait), and the decoded signing
terms say plainly that there is no human checkpoint. On a G1 document it is
accepted in every operating mode; on a per-chain document it stays WALLED-only.

## The G1 document — one mandate for the whole fleet

There are two mandate schemas and a safe evaluates exactly one of them, never
a blend. The per-chain document above governs ONE safe. The **G1** document
governs the whole fleet from one signed file at
`~/.orbit/mandates/global.toml`, and it is what `propose_global_mandate`
emits.

Its caps are measured against **global** NAV, which is the point: the
per-chain schema divides every percentage cap by one safe's NAV, so four
locally-compliant positions on four chains can be 4× the intended venue
exposure with no mandate able to see it.

```toml
[mandate]
schema = "g1"              # REQUIRED, and exactly this string
version = 3                # monotonic, same meaning as per-chain
safes = ["base-safe", "mainnet-safe"]  # every safe this document governs
activated_at = "…"
activated_by = "0x…"       # the Safe owner whose signature activated it
activation_keccak = "0x…"  # keccak of the exact signed activation message

[global.caps]
per_tx = "500"
daily_deployment = "2000"
max_position_concentration_pct = 25
max_protocol_concentration_pct = 40

[global.cadence]           # REQUIRED — fleet-wide action counts; ALL write executions count; declared exits are exempt from the limit (they still count)
max_actions_per_hour = 4   # four an hour is four an hour whether they leave
max_actions_per_day = 20   # from one chain or four

[global.review]            # same fields and rules as the per-chain [review]
mode = "explicit_approval"
above_per_tx = "250"
above_daily = "1000"

[global.scope]
allow_debt_positions = false
denied_position_ids = []

[global.staleness]         # optional; same fields as the per-chain [staleness]
l1_after_s = 3600
l2_after_s = 21600
```

### Deposit coherence

When a mandate is derived from an intended deposit, Orbit refuses a per-action cap or per-action review threshold above that deposit. Daily figures may exceed it: turnover can exceed capital, and a swap followed by a deposit counts toward the daily limit twice. The preview shows that use before signing.

### Chain overlay scope

New proposals ask once per canonical chain (`chains.base`, `chains.mainnet`),
including when several Safes share a chain. The signed `overlay_scope` version 1
records every governed Safe name, chain key, EIP-155 chain ID and Safe address.
An equivalent configuration alias is accepted; changing an identity requires a
fresh proposal and owner signature. Older strict readers refuse this extension.

Both the local cadence/debt/denied-position checks and the global allocation/
concentration checks use the same scope resolver. Allocation counts distinct
Safe addresses on the chain once, excludes other chains, and requires comparable,
fresh values for every required member. Missing values are unknown, not zero.

Existing signed files are never re-keyed or merged. Unambiguous legacy canonical
chain overlays retain their meaning. Machine keys, alias keys, unknown entries,
and a chain key that also names a Safe on another chain require corrective
review. The interview retains those prior entries as evidence and leaves the
new overlay answers undecided. Presets also require explicit chain overrides
for this correction; their defaults cannot discard unresolved entries.
Increases refuse with `global.overlay_scope`;
exits and deleveraging retain their ordinary policy checks. An invalid scope
never selects a dormant per-Safe mandate instead.

### Automatic subscription renewal

`[global.auto_renew]` (`tier`, `max_price_per_period` in Base USDC) is the owner's signed consent for the agent to renew one period at a time without a new signature. The agent calls `renew_subscription` on its routine; it does nothing until the renewal opens, one day before the next payment is due (half a period for plans shorter than two days), renews exactly one period through the usual approval, and stops to ask the owner when the plan differs or the price is above the signed maximum. The acting Orbit also runs the same check itself every six hours (plus a short random delay) as a safety net, logs each decision, and shows the last one and the next check in `health_check`; when a due renewal cannot go ahead because of something only the owner can fix (no automatic-renewal consent, changed plan, price or period, not enough USDC), `health_check` carries one plain owner notice, also sent once to the watchdog webhook when one is set. The allowance is always exactly one period. The curator's billing status can only hold a renewal back. The first renewal Orbit has no payment record for (after this update, for a new curator address, or after a payment made outside Orbit) needs your approval: the agent asks, you approve one payment, and that payment starts Orbit's record. Later renewals are automatic. Only one renewal runs at a time for a Safe; if one stops after its payment approval without a payment, Orbit checks that no approval is left open and, if one is, asks you. If the curator does not collect a renewal Orbit already counted for the period, Orbit asks you instead of trying again, and never calls the period paid until a payment is seen. Orbit keeps its own record of payments for each plan and pays at most once per signed period, counted in periods from its first payment for the plan: a payment made up to one day early counts for the period it renews, a period that already has an automatic payment on record gets no second one (whatever the curator answers about it), a plan that lapsed gets one payment now and the next only in the following period, and someone who once paid late renews normally afterwards. The periods are counted with the period and price of Orbit's last recorded payment: if the curator changes either, the agent asks the owner, and the payment the owner then approves starts the count again at the new terms. Two renewals at once still make one payment, and a record Orbit cannot read makes the agent ask rather than pay (the owner can still pay, which starts a fresh record). If the approval cannot be prepared, the consent it staged is withdrawn and nothing is collected. Absent means no automatic renewal, and no row is shown for it.

The owner gives this consent with one signature. When they buy a plan and have signed limits, Orbit offers it before the plan details: in chat `start_checkout` answers `renewal_offer` and their own reply goes to `record_renewal_choice`; on the owner page it is one step before the checkout card, and Billing's "Renew automatically" switch opens the same step. A yes prepares limits that differ from the signed ones in this one line only (anything else is refused), with `max_price_per_period` set to the plan's signed price for one period; the owner signs them like any other limits. A no is kept for that wallet and plan, and the offer is not repeated in chat. Turning it off is the same one-line change and one signature. The offer is not made while another limits proposal waits, for a plan that is granted rather than paid, or when the signed consent already covers the plan at its price. A profile never sets it: the default is none.

### Converting a per-chain document to G1

All three parts, or the document is refused:

1. move the policy under `[global]` — `[global.caps]`, `[global.cadence]`,
   `[global.review]`, `[global.scope]`
2. replace `[mandate] machine = "…"` with `[mandate] safes = [ … ]`
3. set `[mandate] schema = "g1"`

**Doing only part of the conversion is refused at load, deliberately**, and
each half-state has its own message:

- `[global]`/`[chains]` present without the tag ⇒ the per-chain loader would
  drop those tables and govern with the caps you were migrating AWAY from.
  Refused.
- the tag present on a per-chain body ⇒ `[mandate].schema` is not a per-chain
  field, so the document would load and GOVERN as per-chain while the owner
  page — which does read the tag — could not render it at all. Refused.

Neither is translated for you. The activation signature covers the document
bytes, so a converted document needs a new signature either way.

**Every G1 table is `deny_unknown_fields`**: a misspelled key is a parse error
naming the field, not a silently-ignored line. The per-chain `Mandate`
deliberately is NOT, because its forward-compatibility depends on ignoring
keys from a newer Orbit — which is exactly why the two refusals above exist as
explicit pre-parse checks rather than falling out of the deserializer.

## Rule semantics (evaluation order; first deny wins)

0. `mandate.unparseable_cap` / `mandate.unparseable_review_threshold` — a cap
   or review threshold that does not parse at the safe's REAL accounting
   decimals refuses EVERY action until the mandate is corrected. Amounts are
   validated at a nominal 18 decimals when the mandate is written, so
   `"2000.1234567"` activates fine and is then uninterpretable on a 6-decimal
   USDC safe. It used to be dropped silently, which removed the cap (and, for
   a threshold, the whole review rail). A limit we cannot interpret is never a
   limit that does not apply.
1. `scope.allow_debt_positions = false` — debt increases denied; debt exits
   allowed.
2. `scope.denied_position_ids` — both directions.
3. Severity (hard-coded): `caution` → no increases; `exit`/`blacklist` →
   exit-only, and every exit becomes cadence-EXEMPT (emergency derisking is
   never rate-limited).
4. Staleness tiers: L1 → no increases; L2 → `l2_policy` for increases and
   harvests. **Exits, repayments and closes are never blocked by L2**,
   including when `l2_policy = hold` and when Orbit has never successfully
   polled (empty in-memory cache, 401, or the host cannot open a socket).
   **Posture for a feed that has never reported (fail-CLOSED):** the feed
   cache is in-memory, so a restart while the curator's endpoint is down
   leaves a governed position with no age at all. A package feed that
   *governs* a position and has never reported is treated as **L2**
   (maximally stale) regardless of `require_market_data` — which defaults to
   `false`, so the previous behaviour was to skip the staleness block
   entirely and act on data of unknown age. Positions that no package
   declares, and positions governed only by content-only packages, are
   unaffected: demanding freshness from a feed that was never going to cover
   a position is its own failure mode. `require_market_data = true` still
   additionally requires a feed for UNGOVERNED positions.
5. Pricing (invariant 4) — increases only.
6. `caps.per_tx` (with per-token override on the outflow token).
7. `caps.daily_deployment` — rolling 24h, SQLite-persisted, survives restarts.
8. `caps.max_position_concentration_pct` — post-action POSITION value / NAV;
   applies only to actions with a position (manage_position). Swaps and
   harvests have no position and are governed by the pricing/per-tx/daily
   caps instead. For positioned actions an unverifiable NAV or value
   **denies** (`concentration.unverifiable`).

   Three refinements landed with signed exposure, all on increases —
   exits and repays are never gated by any of them:

   - **NAV is read SIGNED.** It used to arrive as `|NAV|`, so a safe whose NAV
     had gone negative presented that magnitude as risk budget and loosened
     this cap precisely when the portfolio was worst off. A **measured**
     non-positive NAV now denies with `caps.concentration.nav_non_positive` —
     deliberately a different rule from `concentration.unverifiable`, because
     "NAV is −4000" and "NAV could not be read" have different remedies.
   - **Increasing a DEBT position is exempt** (`caps.concentration.debt_exempt`
     in `rules_evaluated`). Debt is negative exposure: growing a borrow reduces
     net exposure to the venue, so charging it as positive gross inverted the
     cap's meaning. The borrow is still bound by per-tx, daily deployment,
     pricing, cadence, staleness, the WALLED matrix and `allow_debt_positions`.
   - **A looped CREDIT position is still measured gross**, so a loop can
     over-block a cap its net exposure would pass. Using the deployment's net
     as the numerator needs the exposure groups at evaluation time and lands
     with the global (G1) caps. Over-blocking is the safe direction to be wrong
     in meanwhile.

   `get_portfolio`'s `exposure_groups` shows the netted view this cap is moving
   toward — per `(protocol, chain)` gross/net/leverage. Nothing binds on it yet.
9. Cadence (hourly, daily).
10. Confirmation thresholds → verdict `needs_review` (queued, never silent), carrying `mode` (`veto_window` or `explicit_approval`) and `reason`.

**Also denying, outside this list:** the loss **circuit breaker** (runs third,
after severity — see `[circuit_breaker]`) and `feed.exit_capacity` (the
curator's 24h exit-capacity estimate caps how large a position may grow).
Both are hard denies; neither can block an exit.

**Classification.** exit = position value decrease with token inflow; on
machines without accounting instructions (structural zero change) flows decide:
inflow-only ⇒ exit, any outflow ⇒ increase, no evidence ⇒ increase. `harvest`
is neutral (receive-only; cadence-counted, no deployment budget). Exits skip
value caps and never consume the daily budget.

**Exits and the action limits.** An exit is exempt from `max_actions_per_hour`
and `max_actions_per_day` at every severity when Orbit classifies it from a
declared direction (decrease, close, repay, a reduce-only order, a swap back
into the accounting currency) or it is a declared collect step whose request
Orbit recorded. An exit inferred only from token flows is not exempt, and a
collect with no recorded request stays rate-limited. The exit must also show
that it reduces something: an open position on the market for a reduce-only
order; otherwise a falling position value or a token flowing into the Safe.
An exit that changes nothing (a reduce-only order with no position, a zero
redeem, a cancelled approval, a swap with no inflow) stays rate-limited, and a
harvest is exempt only when its swaps end in the accounting currency. Exempt
actions still count toward the limits, and other mandate checks still apply.

**Notional.** max(value of priced affected-token outflow, |position change|
from a real accounting instruction); swaps use the priced input amount; `raw`
calls are never policy-priceable (always denied under a mandate).

**Two-step deployments charge twice (deliberate, documented — finding #27).**
A DCA hop — swap idle USDC to WETH, then deposit the WETH — consumes the
daily budget **twice** for one economic deployment: each transaction is
charged independently at its own notional. This is conservative by design
(the budget bounds *transacted* value, so a partial failure between the legs
never leaves more deployed than budgeted) and is surfaced in three places:
the interview's daily-budget question, a `derived` warning when the
remaining budget covers one max-size leg but not a pair ("two-step
headroom"), and this paragraph. Netting the legs into one economic charge is
a candidate for a future mandate version — it needs the two transactions
linked at policy level, which today's per-transaction ledger deliberately
does not do.

**Mode awareness.** In WALLED the result additionally carries the
matrix-mirror prediction (direction / min-delta / max-delta outcome with the
machine's real loss-bps — explains inevitable reverts before they burn gas).
In OPEN/FENCED every result carries `policy_is_primary: true` and a mandate
without `[review]` is invalid — when the chain runs no position value checks
(FENCED still caps swaps and bridges), human thresholds are not optional.

## `[circuit_breaker]` — cumulative-loss detection (v0.2)

On-chain caps bound per-action loss; nothing on-chain bounds CUMULATIVE loss
(see docs/operations.md §7 for the arithmetic). The breaker is Orbit-side
answer. An absent `[circuit_breaker]` section means defaults, not "disabled",
for both legacy per-chain mandates and G1 documents.

New G1 proposals record the owner's explicit choice as
`[global] circuit_breaker_enabled = true` or `false`. The five parameters
remain under `[global.circuit_breaker]`, including when Off, so the reviewed
values are retained. Off disables only the agent policy's loss breaker.
It does not pause or disable the independent guardian watchdog, change
on-chain controls, or clear saved loss/trip history. Turning On evaluates
that history again, including any unresolved escalated trip.

This choice is part of the exact document bound by the owner's signature.
Older G1 documents with no explicit choice retain default-on semantics,
including documents produced by the earlier faulty Off interview. They
require a fresh proposal and signature to become Off; no stored signature
or acknowledgement is migrated. Older binaries reject the new G1 field
rather than silently accepting an unsupported choice.

```toml
[circuit_breaker]
bleed_threshold = 0.5             # an action is "bleeding" at >= this fraction
                                  # of the max loss the chain would have allowed
window_cooldown_multiple = 20     # window = 20 x instrCooldownDuration (from chain)
max_bleeding_actions = 3          # TRIP: strikes within the window
max_window_loss_bps_of_nav = 150  # TRIP: cumulative window loss >= 1.5% of NAV
retrip_escalation_window_s = 86400
```

Each executed action records `realized_loss / max_allowed_loss` (0 when
profitable; swaps price input vs output through the module's oracle, position
manages compare the accounted value delta against the Safe's priced flows).
The window is **time-based**: profitable actions do not "reset" strikes; only
time slides them out.

- **WARN** (any bleeding action): a `policy.derived` warning, digest-worthy,
  never blocking.
- **TRIP**: increases and outbound swaps are DENIED with the offending
  actions listed; **exits into the accounting currency stay allowed** —
  derisking must never lock during an incident.
- **Reset**: automatic once the window slides clean. A **re-trip within
  `retrip_escalation_window_s` escalates**: automatic reset is disabled and
  only the owner page can clear it (the reset forgives the reviewed window).
- Trips, escalations, and resets are ledger events (`BreakerTripped`,
  `BreakerReset`) and appear in `policy.derived.breaker`.

Loosening classification (diffed on EFFECTIVE values, so defaults compare
honestly): a higher `bleed_threshold`, more `max_bleeding_actions`, a higher
`max_window_loss_bps_of_nav`, a SMALLER `window_cooldown_multiple`, or a
shorter `retrip_escalation_window_s` are all **loosenings** and are flagged
on the owner page.

The breaker binds the *agent*. It cannot bind a leaked operator key — it runs
in the same process that key does. That is the watchdog's job
(`orbit-watchdog`, docs/operations.md §9).

## Review rail — threat model (one honest paragraph)

Reviews guard against agent *misjudgment*, not malice: malice is bounded by
the hard rails — per-tx/daily caps, WALLED-mode on-chain checks, and the
guardian pause. Review enforcement is therefore deliberately agent-mediated
(the host agent relays pending reviews to the user's channel and records
outcomes via `record_review_outcome`), with a hard audit trail: every outcome
carries a mandatory attestation (the user's verbatim quoted reply, channel,
timestamp) written to the append-only ledger before any state change.
`veto_window` items auto-execute at `resolve_after` with a FRESH quote and
simulation (no TTL/human-latency tension by design); `explicit_approval`
items execute only on the owner's approval and expire otherwise. An approval
the agent relays from chat (DIA-3422, 0.1.16) is a request, never authority:
it is audited `by: agent_chat` with the quote, Needs you says "Your agent says
you approved this in chat", and the review runs only when the owner signs for
it with their wallet (the signing link `record_review_outcome` returns, or
Approve on the owner page). Only three things execute a review: the owner
page, the signed veto window ending, and a verified owner signature over the
exact call. An objection relayed from chat still cancels at once. Anything that
must be agent-PROOF needs a key the host never holds: mandate ACTIVATION
requires an EIP-191 signature by a Safe owner.

The owner page is not agent-proof today. It is gated only by a bearer token
kept in the user's own state folder (file mode 0600). Any process running as
the same OS user can read it, the agent included, and `orbit-mcp owner-url`
prints it. The token alone gates these owner-page actions: review approvals,
the loss-breaker reset, the recovery backup download (the operator and
guardian keystores with their passphrases), approving the funding and
spending plan, network and Safe-service settings, and setting a wallet
aside. An agent with shell access as the same user can take any of them.
What it cannot change is what the owner signed on chain: the module's
permission root and on-chain checks, and the guardian pause, still bound what
any key can do. A coming release is planned to also require the Safe owner's
wallet signature, through the public sign page, for these actions.

Obtain the authenticated owner-page URL privately with `orbit-mcp owner-url`.
Keep its bearer out of agent/tool transcripts, chat and captured logs. Do not
assume startup output is a private human channel; host integrations may capture
it. The same-UID threat model above still applies.

## Owner endpoint

`http://127.0.0.1:<owner.port>/` (default 8437), bearer token auto-generated
at `[owner].token_file` (0600). Serves pending confirmations (action summary,
sim diffs, policy reason) and mandate proposals (diff, loosenings
highlighted). Approving a confirmation re-simulates fresh, re-runs policy
(confirmation thresholds bypassed — the human just approved; hard caps still
deny), executes with `initiator: human_confirmed`. Strict CORS: the server
never emits `Access-Control-Allow-*` headers. Items expire after
`mcp.confirmation_expiry_s`.

**Trust boundary (0.1.1).** The operator key's passphrase file sits beside its keystore, under the same user the agent runs as. The keystore's encryption therefore does not protect it from the agent. Orbit's rule, stated in every skill, is that its keys are used only by Orbit, even with the user's approval. That rule is a policy, not an isolation: running Orbit as its own user is planned for a later release.

## Loosening classification (proposal diffs)

Loosening = raising any cap/threshold/cadence/staleness window, or removing a
scope deny. Tightening = the opposite. `l2_policy` changes are recorded
without either flag (direction is genuinely ambiguous). First activation is
neutral. Loosenings are flagged loudly on the owner page; tightenings shown
green.

## Interview authoring (curators packaging `interview.md`)

**Polarity rule (finding #9):** every question is phrased in its target
field's OWN polarity, so the answer maps to the field with NO negation — a
host agent maps answers mechanically and must never infer an inversion.
For a `deny_*` field ask "Should X be denied?", never "May the agent do X?".
If a question genuinely cannot be phrased in field polarity, it must carry an
explicit `maps_to: {answer: value}` table instead of relying on inference.
Orbit's default interview follows this rule and
`bool_answers_map_without_negation` enforces it in CI.

## Read-only builds

The policy engine, pipeline, and owner endpoint compile out with the `write`
feature: a build that cannot write has nothing to police.
