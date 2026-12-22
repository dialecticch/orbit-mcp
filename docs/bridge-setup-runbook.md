# Bridge Setup Runbook

> **History.** Orbit no longer starts transfers through Across, so the setup and
> first-bridge steps below no longer lead to a send. The parts about following a
> transfer and its refund still apply to transfers sent earlier. For new
> transfers see [BRIDGING.md](BRIDGING.md).

Cross-chain bridge operations on makinaX via Across, enabled by the `orbit-mcp` MCP server. This runbook covers setup coordination, live first bridge, and failure handling.

## 1. Setup responsibilities and dated deployment observations

Deployment-specific observations below are dated examples, not current evidence
that a route is blocked or available. Read the installed Orbit’s supported routes
and setup results. Preserve `unverified` when RPC or metadata checks fail; do not
turn a historical observation into current permission or readiness.

Bridge operations (Across, WETH from Base to mainnet) require two coordination steps executed outside the MCP server:

### Makina-side: Register the bridge encoder, then the route

**Who:** Makina operations (restricted operations).

**Actions:**

1. Register a bridge encoder for the bridge id (`getBridgeEncoder(bridgeId)` must return a non-zero address). Until this is done, the route check below reports `unverified` — "encoder not registered — route unverifiable until it is" — never a guessed `missing`.
2. Call `addRoute(inputToken, destinationChainId, outputToken)` on that Across encoder to register the WETH Base→mainnet path. For example:
   ```
   addRoute(
     0x4200000000000000000000000000000000000006, // WETH on Base (inputToken)
     1,                                            // destinationChainId (mainnet)
     0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2     // WETH on mainnet (outputToken)
   )
   ```
   `addRoute` is `restricted` — only a Makina-authorized caller can invoke it.

**Discovery:** `verify_setup` reports the exact current state of both gates (`bridge_encoder:<id>` and `bridge_route:<id>:...`) and emits fix instructions if not yet registered.

### Safe owner: Two Safe transactions via the Tx Builder

**Who:** Safe owner wallet (can sign EIP-191 or execute Safe transactions).

**Actions:**

1. **`addRecipient(dest_chain_id, recipient)`** — Register the destination chain and recipient address for received bridged funds. For mainnet (chain ID 1), this specifies where bridged tokens arrive when they land on the destination spoke pool.
   - `dest_chain_id`: 1 (mainnet) for WETH Base→mainnet.
   - `recipient`: The destination Safe address for received funds. If a `bridge_intents` entry omits `recipient`, it defaults to the Safe of the machine configured for that `dest_chain` (still cross-checked for matching owners/threshold — never assumed). A bridge to a network with no configured Safe is refused before simulation (`bridge_destination_no_safe`); a recipient that is not a configured Safe there must be listed here and allowed by the module on that network.

2. **`setMaxBridgeLossBps(bridge_id, bps)`** — Set the maximum slippage tolerance (in basis points) for this bridge route. For example, 50 bps = 0.5% max loss on the bridged amount.
   - `bridge_id`: 1 (Across).
   - `bps`: Operator-chosen threshold (typical: 25–100 bps).

**Discovery:** `verify_setup` emits the exact calldata for both transactions.

### Bridge permissions and owner setup

The bridge call itself carries no management-instruction Merkle proof. It still
requires the module's configured recipient, token and bridge-loss permissions.
For CCTP, Orbit also requires compatible signed schema-5 deployment metadata
and an enabled directed path; it does not infer a reverse path.

Installing a package does not activate these permissions. Review the declared
configuration through the normal composition and owner setup flow, including a
root update when that flow changes rooted instructions. The Safe owners execute
the configuration transaction before the operator sends a bridge.

## 2. Enable checklist

Before the first live bridge, verify these prerequisites:

1. **Config file entries** — Add to `~/.config/orbit/config.toml`:

   - **Bridge intents** — declares the intended lane; `verify_setup` derives the four on-chain gates from this entry:
     ```toml
     [[safes.SOURCE_MACHINE_NAME.bridge_intents]]
     bridge_id = 1                                              # Across
     dest_chain = "mainnet"                                     # Destination chain NAME; must resolve via chain_id_for
     input_token = "0x4200000000000000000000000000000000000006" # WETH on source chain (Base)
     output_token = "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2" # WETH on destination chain (mainnet)
     # recipient = "0x…"  # Optional; defaults to the Safe of the machine configured on dest_chain (no such Safe: refused)
     ```
     There is no `dest_machine` field — the destination is looked up from `dest_chain` plus whichever machine (if any) is configured on that chain.

   - **Spoke pool configurations** — **OPTIONAL since v0.5.2-rc.14.** The SpokePool addresses for **mainnet and Base ship as built-in constants**, measured on-chain, so a normal mainnet↔Base setup needs no `[bridges]` table at all. Configure this only to override a shipped address or to add a chain the build does not ship one for:
     ```toml
     [bridges.across_v4.spoke_pools]
     base = "0x…"           # Overrides the shipped Base address
     arbitrum = "0x…"       # Adds a chain the build ships nothing for
     ```
     Config takes precedence over the shipped table, on both the source (refund) and destination (fill) side.

     **What happens without one.** Previously a missing entry silently skipped the fill check while the timeout clock ran anyway — a bridge that had already been filled on-chain was recorded as unfilled past its deadline. That is fixed in two directions:
     - the **send is refused** for an Across lane whose destination has no known SpokePool, naming this stanza as the way out — Orbit will not move value down a lane it has already established it cannot watch;
     - a pending row whose scan cannot run **says so**, with `reason_code: tracking_unavailable`, a remediation, and a `tracking_gap` in the portfolio's in-flight list — and **can never reach `timed_out` on the clock alone**. A timeout now requires a completed destination scan that finished at or after the deadline.

   - **Destination RPC** — Also not a `verify_setup` gate, but needed for two things: the tracker's destination-chain event scan (same "stays pending" behavior as above if missing), and the cross-chain destination-Safe consistency check, which reports `unverified` (not `missing`) when there's no provider for `dest_chain` — an undeployed Safe and an unreachable RPC look identical from here, so it is never guessed either way:
     ```toml
     [rpc_urls]
     mainnet = "https://…"  # RPC for the destination chain
     ```

2. **Call the `verify_setup` tool** until all bridge gates pass. This is
   setup: `verify_setup` belongs to onboarding, to the moment just after an
   owner executes a setup batch, and to troubleshooting a refusal. It is **not**
   a pre-flight for each bridge — `execute_action` gates itself on exactly the
   requirements its own call needs, and running `verify_setup` first costs
   ~10-25x the chain reads and tells you nothing the gate will not. See
   `docs/BRIDGING.md` §2b.

   ```json
   verify_setup {
     "safe": "SOURCE_SAFE_NAME"  // optional; omit to check every configured Safe
   }
   ```

   `verify_setup` is an MCP tool (invoked by the agent), not a CLI subcommand.

   Expected gates (four in total, one set per configured `bridge_intents` entry):
   - `bridge_encoder:<bridge_id>` — an encoder is registered for that bridge id (`getBridgeEncoder`).
   - `bridge_route:<bridge_id>:...` — the input→destChainId→output route is registered on that encoder (`isRouteRegistered`).
   - `bridge_recipient:<bridge_id>:...` — the recipient is whitelisted for the destination chain (`isWhitelistedRecipient`).
   - `bridge_loss_cap:<bridge_id>` — a nonzero max bridge loss is set (`getMaxBridgeLossBps`).

   Spoke-pool config and the destination RPC are separate concerns (see above) — they are not among these four gates.

   **If gates fail:** The tool reports exactly which config is missing or misconfigured. Add the missing entries and retry.

3. **Coordination handoff** — Once all gates are green and the Safe owner has executed `addRecipient`/`setMaxBridgeLossBps`:
   - `verify_setup` will show all four gates as `ok`.
   - The operator can proceed to the first live bridge procedure.

## 3. First live bridge procedure

Start small: bridge a small fraction of a unit of WETH.

### Step 1: Simulate the bridge action

```bash
simulate_action {
  "target": "live",
  "call": {
    "kind": "bridge",
    "order": {
      "bridge_id": 1,              # Across
      "dest_chain": "mainnet",     # Destination chain name
      "recipient": null,           # Optional; uses bridge_intents default if null
      "input_token": "0x…",        # WETH address on source chain
      "output_token": "0x…",       # WETH address on destination chain
      "input_amount": "10000000000000000", # 0.01 WETH (WETH has 18 decimals)
      "min_output_amount": "9950000000000000", # ~99.5% of input_amount after slippage
      "fill_deadline_offset_s": 3600 # Default: 1 hour from now
    }
  }
}
```

**Check the simulation result:**
- **`settlement` caveat:** The result carries a `settlement` field: `{"status": "not_confirmed_by_sim", "note": "the simulation validates the SOURCE send (sendOutBridgeTransfer + minOutputAmount floor) only — it cannot observe destination arrival; settlement is tracked separately against destination on-chain events"}`.
- **`setup_gaps` array:** Must be empty. If gaps are reported, it means config is still incomplete (e.g., destination RPC missing, spoke pool not configured) — fix those before executing.
- **Tokens move (source side only):** The simulation proves the source-chain send — WETH leaving the source Safe via `sendOutBridgeTransfer` with the `minOutputAmount` floor enforced. It does **not** show, and cannot show, WETH arriving on the destination Safe — that arrival is a separate cross-chain event the tracker watches for after execution (see Step 3).

### Step 2: Execute the bridge action

Once the simulation is clean (no setup_gaps, caveat understood), proceed to execute:

```bash
execute_action {
  "target": "live",
  "call": {
    "kind": "bridge",
    "order": { /* same as simulation */ }
  },
  "sim_receipt": "…",       # Use the receipt from the simulate_action call
  "idempotency_key": "…"    # Required; also keys the pending-bridge tracker record
}
```

**Execution result:**
- The result says "ran_on": "live". A result that says "fork" is a practice run and moved no money.
- The bridge is submitted to the Across spoke pool.
- The module records a pending bridge operation and begins watching the destination chain for settlement.
- A `BridgeSent` event is logged and available via `get_history`.

### Step 3: Watch for settlement

**Timeline (typical Across fill):**
- **< 15 minutes:** Across relayer bridges the tokens to the destination spoke pool.
- **Destination confirmation:** The module detects the arrival of tokens on the destination chain.
- **`BridgeSettled` event:** Logged when tokens are confirmed received.

**Monitor the bridge:**
1. Call `get_portfolio` — the `bridges_in_flight` array lists in-flight bridge ops:
   ```json
   "bridges_in_flight": [
     {
       "op_id": "op-1234",
       "bridge": "across_v4",
       "dest_chain": "mainnet",
       "token": "0x4200000000000000000000000000000000000006",
       "amount_raw": "10000000000000000",
       "state": "sent",
       "sent_unix": 1784000000
     }
   ]
   ```
   `state` is `"sent"` or `"timed_out"` — settled/refunded ops are terminal and no longer appear here.

2. Call `get_history` and filter for `BridgeSettled` events (or `BridgeSent`/`BridgeTimedOut`/`BridgeRefunded`/`BridgeSendFailed` as relevant).

3. The NAV will update to reflect the bridged amount once settled.

## 4. Failure paths

### Timeout: `BridgeTimedOut` notification

If the bridge is not filled within the deadline (default 3600 seconds = 1 hour) plus a 1800-second grace period (30 minutes):

- **Trigger:** The module detects that `now() > (deadline + 1800s)`.
- **Notification:** `BridgeTimedOut` event is logged and available via `get_history`.
- **Operation status:** The operation is marked `timed_out` but **remains watched** — a late fill or refund can still resolve it.
- **Recovery:** Either wait for the relayer to fill late (if Across chooses to), or await the refund.

### Refund: `BridgeRefunded` notification

If Across returns the bridged tokens (e.g., insufficient liquidity, relayer unavailable):

- **Notification:** `BridgeRefunded` event is logged; the input tokens are returned on the source chain, as an ERC-20 Transfer from the source spoke pool to EITHER the module or the Safe — both addresses are watched (verify-live which one Across actually refunds to; see §5).
- **Operation status:** The operation is marked `refunded`.
- **Not necessarily whole:** The refund returns the input tokens on the source chain — but depending on the failure mode, bridge fees may already have been consumed before the refund, so "no loss" is not guaranteed. NAV's in-flight credit for the op unwinds once it resolves to `refunded`.

### Send never reached the chain: `BridgeNotOnChain` notification

If the send transaction itself never confirms on-chain (broadcast but never mined, or never actually broadcast):

- **Trigger (D10), positive evidence only:** a `null` answer from a transaction or receipt lookup is never proof on its own, because nodes prune those indexes. Orbit closes a send only when every configured endpoint of the source chain verifies its chain id, has neither the transaction nor its receipt, and proves it absent at its `finalized` head:
  - a send seen mined (its block is recorded): every endpoint returns that finalized block and the transaction is not in it;
  - a send never seen mined: every endpoint's finalized nonce for the send's saved slot has moved past it, so another transaction used the slot.

  A send seen in any other way (a deposit id, a later state) without a block, or one with no saved slot, is never closed. The proof must hold twice, with the finalized head advancing in between. A read error, a null block, a wrong chain id or mixed finality support never counts. No clock is involved.
- **Notification:** `BridgeNotOnChain` event is logged and available via `get_history`.
- **Operation status:** The operation is marked `not_on_chain` (closed) and its budget hold is released, in one step with its history and watch record. Orbit keeps watching it (re-checked with a growing interval, a bounded number per pass): if the send ever appears (on a provider or in the CCTP burn scan) the row reopens as `pending` with a `BridgeReopened` event and its spend counts again (a released charge counts again; a discarded hold becomes a charge).
- **Chains without finality:** Orbit never closes these itself. `resolve_operation` with `finding="not_executed"` is accepted for a `pending` bridge there only after Orbit re-checks every provider and finds the send absent, only if Orbit never saw the send mined, and only if the row has not changed during the check; the row is watched the same way.
- **NAV impact:** A send with no `sent_block` and no recovered `deposit_id` yet is excluded from the NAV in-flight credit (but still listed in `get_portfolio.bridges_in_flight` with a warning) until the resolver backfills those fields from a mined receipt, or the op closes `not_on_chain`.
- **Recovery:** Re-check the underlying cause (nonce/gas issue, wallet problem) and re-send if the transfer was still intended.

### All paths surface in incomplete operations

After any timeout, refund, or dropped send, call the `list_incomplete_operations` tool:

```json
list_incomplete_operations {}
```

Response includes `timed_out` and `refunded` bridge operations with (a `not_on_chain` send is closed and appears in `list_operations`, not here):
- `id`: Unique identifier for the bridge op.
- `status`: bridge ops surface as `pending` (with a `timed_out` detail state), `refunded`, or `reverted` (with a `failed` detail state).
- `reason`: Human-readable explanation set by the resolver on each transition (the resolver does not populate `remediation` for bridge ops).
- `detail_json`: the full pending-bridge record (state, deposit_id, deadlines, amounts).

## 5. Live verification TODO list

Before declaring the bridge setup production-ready, verify these items (as of 2026-07-21, all are open):

### Across event generation signatures (on live SpokePools)

- **TODO:** Confirm that live Across spoke pools emit events matching the V4 decoder signatures used by `orbit-mcp`.
  - Verify: Call `get_history` on a completed bridge → `BridgeSettled` event contains the expected spoke pool address and fill amount.
  - Reference: Across spoke pool ABI and event signatures for `BridgeFilled` (or equivalent settlement marker).
  - Risk: If spoke pool events are V3-era, the module will not detect fills and bridges will appear stuck until timeout.

### Refund recipient address validation (module vs. Safe)

- **TODO:** Confirm which address Across actually returns tokens to on a timeout — the **module** or the **Safe** directly. The module executes the original send via the Safe's context, so the Safe is a plausible depositor/refund recipient too; the tracker's refund watcher (`bridges::resolve::check_refund`/`refund_filter`) watches BOTH addresses in the Transfer's `topic2` so a refund is never missed regardless of which one turns out to be correct.
  - Verify: Let a real bridge timeout, then check the Safe's token balance and the module's internal balance tracking; confirm which address the `BridgeRefunded`-triggering Transfer log actually names.
  - Expected: Refunded tokens appear in the module's internal ledger (or as a direct transfer to the module address), or as a direct transfer to the Safe — either is picked up.
  - If refunds go directly to the Safe: The module's reconciliation logic must account for this (currently assumed to be module-side); the tracker itself already handles either case.

### `getBridgeEncoder` availability on current module deployment

- **TODO:** Call `getBridgeEncoder(1)` on the current module deployment and confirm it does not revert.
  - **Known issue (2026-07-21):** On module `0x5AfE00000000000000000000000000000000b001`, this call **reverts** (selector/registry state on that deployment). There is no "unverified flag" to clear on our side — the revert is on-chain. Because the call itself fails, our probe reports `bridge_encoder:1` as `unverified` (could-not-verify), never a guessed `missing` — per the never-cry-wolf rule.
  - Action: Either update the module deployment or coordinate with Makina to diagnose why the call reverts on that module.
  - Workaround: If you cannot resolve this, bridge actions on that module are refused before any on-chain send: the execute-time PREFLIGHT gate treats the encoder check as part of the relevant requirements for a bridge call, and any `missing` result there refuses the call with a typed, instruction-bearing error (no cryptic on-chain revert). The on-chain revert remains the backstop either way.

### Two separate routes, two separate owners

- **Across route (encoder-side):** the `addRoute(inputToken, destinationChainId, outputToken)` call on the Across encoder, invoked by Makina governance (`restricted`) — see §1. `verify_setup`'s `bridge_route:1:...` gate covers this.
- **Oracle feed route (module-side):** a *separate* concern needed for pricing/notional valuation of the token, set by the Safe owner via `setFeedRoute(token, feed1, staleness1, feed2, staleness2)` on the module. As of 2026-07-21, `verify_setup` reports `feed_route:0x4200000000000000000000000000000000000006` (WETH) missing on the live module `0x5AfE00000000000000000000000000000000b001` — without it, valuation (and any action touching WETH) reverts `PriceFeedRouteNotRegistered`.

### Spoke pool configuration completeness

For any new source or destination chain, add the spoke pool address to config
(see §1) before bridging down that lane.

A missing spoke pool is not one of the four `verify_setup` gates, so
`verify_setup` still passes — but the lane does not open:

- the **send is refused** for an Across lane whose destination has no known
  SpokePool, naming the config stanza as the way out;
- a row that is already in flight discloses `tracking_unavailable` and a
  `tracking_gap`, and **stays `pending` until the spoke pool is configured and
  a destination scan completes**. It cannot time out in the meantime: a
  timeout asserts that nobody filled the transfer by the deadline, and only a
  completed destination scan can witness that. See the same rule stated in §1.

---

## Related documentation

- **Mandate and policy:** See `docs/mandate.md` for bridge operation caps and confirmation thresholds.
- **Operations and monitoring:** See `docs/operations.md` for 24/7 bridge watching and alerting guidance.
- **Swappers and feeds:** See `docs/swapper-runbook.md` for oracle feed registration (required for token pricing).
