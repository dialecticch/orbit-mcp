# Hyperliquid stop-loss and take-profit (protective orders)

Since 0.1.2 (#111), Orbit can protect an open Hyperliquid perp position of a HyperEVM Safe with a stop-loss and a take-profit. The Safe is a Safe smart wallet that you control. Orbit places and cancels these orders itself, with the Hyperliquid signer you registered for the Safe. There is no wallet prompt and no extra click (owner decision S2).

Tools: `protect_position` and `cancel_protection`. Code: `src/tools/protective_orders.rs`, `src/hl_exchange.rs` (wire), `src/hl_agent.rs` (scope), `src/packages/mod.rs` (manifest field).

## How Orbit's signer gets registered (0.1.3, #162)

What the signer can do, in the owner's words (#175): it can place and close trades on your Hyperliquid account and move funds into a trading pool someone else runs (a Hyperliquid vault), but it can't withdraw to another wallet. Orbit uses it to change leverage and margin and to set stop-loss and take-profit orders. If Orbit's wallet were ever stolen, someone could trade your money away or move it into a pool someone else runs, so keep only what you're ready to risk on Hyperliquid. You can remove the signer anytime.

- **With a package that declares the signer step** (Hyperliquid perps from the version that declares `activation_steps`): the step is part of the permissions the owner signs when adding HyperEVM, so it costs no second signature. Its words are shown in "Also approved with this transaction". Once the first deposit reaches the Hyperliquid account, Orbit adds its own wallet there under the fixed name `safe-operator`, through the step (`run_activation_steps`, also run right after setup finalizes). It sends at most once; the status reads "registered" only once Hyperliquid lists the wallet.
- **Without a package that declares it** (option (b)): after the first deposit, one small owner batch registers Orbit's wallet (`prepare_hyperliquid_signer` with the operator wallet, also under `safe-operator`).
- **Without Orbit's signer** (the owner's choice at setup, `save_perp_markets` with `with_signer: false`): the step is left out of the permissions, and stop-loss and take-profit are unavailable. `protect_position` says so plainly.
- **Removal:** `prepare_hyperliquid_signer_removal` prepares one owner batch that removes Orbit's signer at Hyperliquid (action 9 approving the zero address under each name Hyperliquid lists for Orbit's wallet, which is how Hyperliquid removes a named API wallet; `dialectic-safe*` from 0.1.2 included; never a name that isn't listed) and drops the step from the permissions in the same signature. Afterwards Orbit stops using its signer for the Safe and never offers that wallet again. "Removed" is said only once Hyperliquid no longer lists it. Declining the signer later (`with_signer: false`) on a Safe whose signer is registered builds the same removal into that update.
- **The owner's stop** (`set_hyperliquid_agent_stopped`) also keeps the signer step from running. Since 0.1.16 only the owner lifts it, with their wallet (DIA-3544): the tool's resume is a signed step (`hyperliquid-resume`), the owner page's "Let Orbit use it again" is owner-signed, and `orbit-mcp hyperliquid-stop --resume` refuses.

## Orbit's separate Hyperliquid key (0.1.16, DIA-3417)

- Orbit's wallet at Hyperliquid is its own key, one per Safe (`keystore/hyperliquid/<safe>/<n>/hyperliquid.json`), made the first time `prepare_hyperliquid_signer` names Orbit's wallet (the operator address, as agents always named it). It is registered under `safe-operator`. The operator, which the Safe's module trusts, is never registered again. No added step or signature for new setups.
- A Safe whose operator is still the Hyperliquid agent keeps working. `get_hyperliquid_signer_status` has `switch` (a Settings line on the owner page) and `health_check` `hyperliquid[].main_key_is_signer` says so. The switch is the usual `prepare_hyperliquid_signer` batch with Orbit's wallet: the separate key takes the name `safe-operator` (Hyperliquid documents an approval under a listed name as replacing that entry), and every other name Hyperliquid lists the operator under is removed in the same batch by approving the zero address under it. One owner signature, when the owner chooses. A name that can't be sent (an unnamed entry) stays; the answer then says so (`switch_partial`) and never claims the switch. The status reads Hyperliquid's list again and says the main key is gone only when no name lists it.
- **Orders Orbit didn't send.** Orbit (read-write build) reads each HyperEVM Safe's Hyperliquid account on the watchdog's read cadence while Hyperliquid lists one of Orbit's wallets: fills, and open orders on the default venue and every HIP-3 venue the account has traded. It compares them with what Orbit sent: protective orders by the ids Orbit recorded; each module send (perp or spot) claims at most one order: the earliest of its market, side and client id, placed from the send's HyperEVM block to the processing delay after, of exactly its size and limit price (fills: no more than its size, at its price or better). A client id alone is never proof: the template's ids repeat, and anyone holding the key can reuse one, so any further order with the same id is foreign, and two orders placed at the same moment for one send are both foreign. Anything else, outside the processing delay Orbit already allows for a module order, stops Orbit's key for that Safe and shows in Needs you and `health_check` (`hyperliquid_foreign_orders`). Liquidations are not judged. The owner signs "I placed these" (`hyperliquid-orders-ack`) to clear it and let Orbit use its key again. The answer covers only the rows the owner was shown: one placed after the question is judged at the next check, and stops Orbit again.
- **"I also trade this account myself"** (owner page, signed once, `hyperliquid-self-trading`): orders Orbit didn't send become a notice and the key keeps working. Turning it off, and "Got it" on a notice, are one click.
- The check lives in Orbit, not the watchdog: only Orbit knows what it sent and holds the stop on its own key, and the watchdog may run on another device.
- **After it took effect:** once Hyperliquid lists Orbit's wallet for a sent step, the step leaves the permissions at the owner's next permissions update, with no extra signature.
- "Not registered" answers name `run_activation_steps` while the approved step can still run, and `prepare_hyperliquid_signer` otherwise.

## What changed in the agent-key invariant

Before 0.1.2, Orbit's Hyperliquid key could not express an order at all. Now it can express exactly one kind: a **reduce-only trigger order** that closes a position Orbit has just read. It also can cancel such orders. Hyperliquid's API wallet itself is not constrained by the Safe module, so this is enforced in code, at three independent layers:

| Layer | Where | Test |
|---|---|---|
| 1. Type | `ProtectiveOrder` has no reduce-only field; the packer always writes `r: true` and a `trigger`. Side and size come only from a `PositionToGuard` built from the position read. | `every_packed_protective_order_is_reduce_only_with_a_trigger`, `side_and_size_come_from_the_position_only` |
| 2. Scope | `protective_in_scope` re-parses the packed bytes: every order reduce-only with a tp/sl trigger, no extra fields (a `builder` fee is refused), one market and one side; every cancel an order id just read as this account's reduce-only trigger. The settings scope `in_scope` still refuses every order and cancel. | `anything_but_a_reduce_only_trigger_is_refused`, `a_cancel_must_name_only_just_read_protective_orders` |
| 3. Exchange | Hyperliquid refuses a reduce-only order that would increase or flip a position. | Staging read-back (cannot be tested offline). |

The build-failing guard `the_key_cannot_grow_anything_wider_than_reduce_only_triggers_unnoticed` stops the build if anyone adds a variant to `AccountAction` or `ProtectiveAction`, or a field to `ProtectiveOrder`.

## The package decides where and how

A protective order is offered only when an installed Hyperliquid package (0.1.6 or later) declares `protective_orders` in its HyperEVM chain section. Orbit counts that declaration only when both of these hold; otherwise it answers exactly as if the package were missing:

- the package's curator key matches a pin, either `[packages.trusted_curators]` or the shipped pin;
- the package's perp prototypes are in this Safe's composed instruction root, which the owner signed. Only the markets whose prototypes are in the root are covered.

The declaration itself:

- the markets are the package's own perp prototypes;
- `grouping` is `positionTpsl` or `na`;
- `reduce_only` must be `true`, or the manifest is refused;
- `market_slippage_bps`, when the curator sets it, is the worst-price allowance for a stop that executes at market once triggered. Without it, the stop is a limit at your own trigger price, which may not fill in a fast move (owner decision S1). Orbit adds no number of its own. A take-profit is always a limit at its own trigger price, with or without the field (owner decision of 26 Oct, #177).

Without the field, the tool answers: "Stop-loss and take-profit need Hyperliquid package 0.1.6 or later, which isn't installed for this Safe yet."

## Preview, then confirm

- Calling `protect_position` or `cancel_protection` without `preview_id` shows what would happen (`in_words`) and returns a `preview_id`.
- The `preview_id` is a hash of exactly that:
  - the packed orders (market, side, size, prices, kinds, grouping);
  - the orders a placement would replace, or a cancel would remove;
  - the package declaration it was built under.
- The confirm passes that `preview_id` with the same arguments. Orbit rebuilds everything from fresh reads and does nothing unless the result is identical. If anything moved in between (the prices asked, the position size, the package, a new order on the book), the answer is "Things changed since the preview, so Orbit did nothing. Preview again to see what it would do now."
- The id is also bound to the Safe, Orbit's operator and the chain, so a preview for one Safe never confirms on another.
- Each preview can be used once. It is recorded as used (in `<state dir>/hyperliquid/spent-previews-<safe>.json`) just before Orbit sends anything for it, whatever happens next, and that survives a restart. A second confirm with the same id gets "This preview was already used, so Orbit did nothing. Check its result, or preview again.", even if Hyperliquid's order list hasn't caught up. If the record can't be written, nothing is sent.
- That is still one preview and one confirm, with no wallet prompt (S2).
- Confirms for one Safe and market run one at a time, so a re-sent confirm sees the first one's orders and is refused as changed.

## Checks on every call

The preview and the confirm are separate calls, and each one runs every check from fresh reads:

- the Safe is a HyperEVM Safe and the configured operator is the signing key;
- the stop switch is off and an active mandate governs the Safe (a pause doesn't hold back placing: these orders only close; it does hold back cancelling);
- the installed package declares protective orders for this market and kind;
- Orbit's signer registration is listed and not expired (or unreadable);
- the position is open, as read now; side and size come from that read. The position read is strict: a malformed size, a coin listed twice, a row that is not `oneWay`, or a missing list makes the answer unknown, never "flat";
- the trigger is not already crossed against the mark, by exact comparison: "use close instead";
- the trigger price is on Hyperliquid's price grid; it is refused, never rounded.

The stop switch, mandate (pause, for a cancel) and the mark are read again immediately before the order is sent.

Protective orders reduce exposure, so mandate caps, concentration and leverage limits never block them, the same as a close. A "no perps" mandate still allows them. Pausing doesn't block placing them (they only close a position, like a close) and never cancels resting orders; it blocks Orbit's own cancels.

## What counts as done

| Outcome | Meaning | Ledger |
|---|---|---|
| `placed` | The new orders are read back on the account. | `executed` |
| `partly_placed` | One of a pair reads back and the other does not. The answer names which is in place and which is not, with Hyperliquid's reason. Nothing is retried. | one row per order: `executed` / `precondition_missing` |
| `not_in_place` | The book was read and the orders are not there. | `precondition_missing` |
| `unconfirmed` | The send's fate is unknown (transport error, 5xx, or the book could not be read). The order may be resting; it is never re-sent. | `pending` |
| `rejected`, `busy` | Hyperliquid refused, or rate-limited. | `precondition_missing` |

A new stop-loss or take-profit replaces the old one of the same kind on that market. The old one is cancelled only after the new one reads back, and only for the kinds that did. If that cancel cannot be confirmed, the answer says the old one may still be there.

Cancels work the same way: `cancelled` only when the book no longer shows them.

## Closing a position (S3)

When `close_position` executes on a HyperEVM Safe whose package declares protective orders, Orbit cancels the stop-loss and take-profit it placed for that market. This runs in the background, after the close's own answer. With `positionTpsl` the exchange should already have removed them; Orbit's cancel is the backstop.

- The position is read up to three times, because the close reaches HyperCore a moment after the EVM transaction.
- A position still open (a partial close) keeps its protection.
- A position that cannot be read is recorded as unknown, never as closed.
- Only orders Orbit recorded placing (`<state dir>/hyperliquid/protective-<safe>.json`) are cancelled. Both the record and Hyperliquid's own timestamp must be before the close. Protection placed after the close, or by another app, is never touched. An unreadable record cancels nothing.
- The position is read again immediately before the cancel is sent, and must still be flat. The stop switch is read again as well.

## Known gaps (verify on staging)

- The `positionTpsl` wire and an API wallet's right to use it are taken from Hyperliquid's SDK, not from a recorded SDK vector. One real place, read-back and cancel, far from the mark, is a staging step.
- Whether `frontendOpenOrders` lists `positionTpsl` orders with an explicit size, and the exact `orderType` labels, need confirming against a real account (the recorded fixtures).
