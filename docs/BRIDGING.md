# Bridging — how to choose a path, and how to tell where the money is

**Audience: the HOST AGENT.** Two jobs. Pick a path for a transfer, and relay to a
human where their funds currently are. Both are tables, not prose.

Costs, timings and deployments below are historical measurements, not current
quotes or proof a route is enabled. Use the installed Orbit’s supported route
metadata and returned quote for the selected chain and amount. A missing current
quote remains unverified. Owner permissions and execution consent still apply.

## New transfers: USDC through Circle only

Orbit no longer starts transfers through Across (`bridge_across_off`), even where a
package lists that route. To move another token, swap it to USDC, send the USDC,
then swap back on the other network. A transfer sent through Across earlier is
still followed, and so is its refund. Everything about Across below describes
those earlier transfers; it is not a route to choose.

## Current RC24 behavior — supersedes historical release notes below

RC24 implements Across send and CCTP v2 send, discovery, tracking and claim
recovery. The **write build** includes the CCTP `receiveMessage` claim executor;
the read-only build cannot sign. The older “arrives in rc.10” wording and rc.10
markers below describe rollout history, not a missing RC24 executor. Claim
submission still requires compatible recorded metadata, a message bound to the
operation, verified destination contracts, an available signer and destination
gas. Relay a refusal or unknown state as returned; do not promise automatic
completion from the presence of an attestation alone.

CCTP is **bridge ID 3**; Across is 1 and LayerZero OFT is 2. LayerZero send is
not implemented. New CCTP sends require an installed signed manifest with exact
`schema_version: "5"` and `bridge_configuration` version 1. Its deployment
facts and enabled directed paths must agree with the signed `bridges[]` lanes.
The signing domain remains `makina-package-manifest/3/manifest`. See
Orbit RC24 summary at the beginning of the shipped `package-manifest-schema.md`
(one directory above this document in the release payload) for the field contract.

For Ethereum (1), Base (8453) and HyperEVM (999), all six possible directions
must be explicitly declared if all six are intended: 1→8453, 8453→1, 1→999,
999→1, 8453→999 and 999→8453. Never infer a reverse or cross-product route from
deployments. A disabled/missing send path is unavailable. Chain declarations
alone do not prove current encoder/token compatibility or owner permission;
use Orbit's runtime checks and normal approval, simulation and execution flow.
No metadata change silently activates a root or grants spending authority.

A pending transfer uses the deployment and source-module snapshot recorded when
it was sent. Later package edits must not retarget it. For an older record with
no snapshot, recovery needs compatible signed tracking metadata and a matching
message; otherwise no claim is submitted. Disabling a declared send path does
not by itself prevent recovery of a previously burned transfer.

The message must match the recorded chains/domains, contracts, source module,
USDC, recipient, amount, fee budget and finality. Ambiguous same-transaction
messages or mismatches remain pending. `claim_tx` is submission evidence only;
matching destination `MessageReceived` and `MintAndWithdraw` evidence determines
settlement. Iris supplies message/attestation bytes, not a settlement verdict.
Before claiming or assigning credit, the source RPC must return a successful
burn receipt with exactly one fully matching burn. Identical burns in one source
transaction remain pending for manual resolution, including when Iris reports
only one completed message. An unavailable source receipt also leaves the
transfer pending until its identity can be verified.

The historical measurements below are not RC24 release qualification. An
unsigned fixture, read-only RPC check or local fork lifecycle is not proof of a
genuine Circle attestation, real user-wallet claim or production settlement.
Report only the directions and artifacts actually covered by the acceptance
record; do not infer that all six completed from one passing direction.

---

## 1. The decision table

| | **Across** | **CCTP self-claim** | **CCTP forwarded** | **CCTP Fast** |
|---|---|---|---|---|
| **tokens** | registered pairs: USDC, WETH; WBTC lanes declared but pending Makina route registration | USDC only | USDC only | USDC only |
| **cost shape** | relayer spread. The fill is roughly **flat $1–2**, so as a *rate* it explodes at small size [R curator suggested-cap rationale, 2026-08-02] | **exactly 1:1 on the token** + destination gas, which the operator EOA pays [R/M DESIGN §6.3, 2026-08-02] | flat USDC fee: **$0.053** mainnet→Base, **$0.787** Base→mainnet [M Circle Iris live, 2026-08-01, DESIGN §2] | forward fee + a Fast premium (`minimumFee`), quoted live |
| **as bps** | ~$1–2 flat ⇒ ~700–1300 bps at 15 USDC, ~1–2 bps at $10k | 0 bps | 525 bps @ 15 USDC / 0.79 bps @ $10k (Base→mainnet); 35 bps / 0.05 bps (mainnet→Base) [M 2026-08-01] | above forwarded, by the premium |
| **timeline** | minutes — a relayer fills when it wants to | **~23 min to attestation** (1,378s measured, Base→mainnet Standard, first production burn `0xf4f2972c…31d9`, 2026-08-02) **+ the claim**, which Orbit submits on its next poll | ~13–20 min [R Circle, Standard finality] | seconds to minutes |
| **claim step** | **none** — the relayer delivers | **YES** — Orbit's claim executor submits it from the operator EOA *(rc.10)*; before rc.10 a human submits it | none | none |
| **direction asymmetry** | a fill costs **destination** gas, so mainnet→Base is cheap and Base→mainnet is expensive | the **claim** costs destination gas — same asymmetry, same direction | the fee itself differs per lane (15× between the two above) | as forwarded |
| **hazards** | small transfers may **never fill** — no relayer profit. An honest loss cap refuses them first | Attestation, destination gas and successful claim execution remain necessary; observe actual state | Observe actual destination settlement; submission alone is not arrival | **24h `expirationBlock`** — after that the attestation needs re-requesting. The one real expiry hazard |
| **use when** | never for a new transfer: Orbit refuses it | USDC, any size, and waiting is acceptable | USDC, speed matters, and size is above the floor | opt-in only, and deliberately |

Choose only among routes the installed Orbit currently supports and can verify
for the requested transfer. Compare current fees, destination gas, claim
responsibility and timing with the user’s requirements. Fast requires an
explicit choice with its returned expiry/renewal conditions.

These historical examples illustrate why fixed fees can be expensive for small
transfers. Do not use them to quote, fund or approve a new transfer.

---

## 2. How settlement is decided

Verbatim from `src/bridges/mod.rs`, because it is load-bearing:

> **BINDING TRUTH: settlement is decided by destination-chain on-chain events
> only.** Explorer APIs, if ever added, are advisory and must never gate a
> valuation or an action.

| protocol | the event that settles it | emitter |
|---|---|---|
| Across | the fill event, matched on `depositId` + origin chain | the destination spoke pool |
| CCTP | **`MintAndWithdraw(address,uint256,address,uint256)`** — topic0 `0x50c55e915134d457debfa58eb6f4342956f8b0616d51a89a3659360178e1ab63` | **TokenMessengerV2** `0x28b5a0e9…cf5d` |

**The v1 trap, stated because it nearly shipped.** CCTP **v1** has
`MintAndWithdraw(address,uint256,address)` — *three* parameters, emitted by the
**TokenMinter**, topic0 `0x1b2a7ff0…`. That is what recall and older
documentation produce, and it is wrong on both the parameter count and the
emitter. A resolver watching for v1's shape would never observe a settlement:
every CCTP transfer would time out while the USDC sat minted in the Safe. The v2
shape above was read off a real inbound Base claim
(`0x869df4a5…8e97b`, [M 2026-08-02]), not remembered.

Circle's attestation service ("Iris") is consulted for **one thing only**: the
`(message, attestation)` bytes a claim needs. It never decides whether a transfer
settled. If Iris is down, late, or wrong, the worst outcome is that a claim is not
submitted *yet*.

Correlation is by **nonce**, not by amount or recipient: `MintAndWithdraw` does not
carry the nonce, so matching on it alone would credit your transfer with a
stranger's mint into the same Safe. Orbit finds `MessageReceived` carrying the
message's nonce and reads the mint out of that transaction.

---

## 2b. Before you bridge: do NOT pre-verify

**`execute_action` gates itself.** It checks exactly the requirements the call it
is about to send depends on — for an Across transfer: the encoder, the route for
THAT input token and destination, the recipient whitelist, and the loss cap —
and refuses typed, with the remedy, if one is unmet. Running `verify_setup` first
adds ~10-25× the chain reads and tells you nothing the gate will not.

Use `verify_setup` for onboarding, right after an owner executes a setup batch,
and to troubleshoot a refusal. Not per action. It now prints its own
`verification_cost` (probes, waves, duration) so this is checkable rather than
folklore.

**A refusal names its lane and its owner.** Since v0.5.2-rc.12 the gate is scoped
to the lane the order actually uses: an unmet requirement on some OTHER lane of
the same package appears as `dormant_lanes` in `simulate_action`'s `setup_gaps`
and does not block. If a gap does block you, the payload carries `gap_owners` and
`owner_actionable` — a `makina` requirement is **not** something the Safe owner
can fix, and the refusal says so instead of handing them a remedy they cannot
execute. It also states `claims_about_execution: none`: a precondition refusal is
not a prediction that the transaction would revert.

## 3. Status checking — the agent's runbook

**Read `disposition`, never match on status strings.** Status vocabulary changes
between releases; `disposition` is the field that tells you what to do about a row.

| you want | call | what to read |
|---|---|---|
| everything in flight or stuck | `list_incomplete_operations` | `disposition` first; `reason` for the human-legible story |
| one operation's history | `list_operations` | same |
| what a pending bridge is worth right now | `get_portfolio` | only evidence-qualified in-flight values contribute; unknown or partial NAV remains explicit, and destination holdings are never credited twice |
| whether anything needs a human | `health_check` | the CCTP unclaimed-burn escalation appears here *(rc.10)* |

For a pending CCTP operation, call `refresh_bridge_operation` with all five values from that row's `list_operations.bridge_refresh` review: `safe`, `expected_safe`, `expected_chain_id`, `operation_id`, and `expected_revision`. Copy them exactly; reload the review if it is stale. The action is available in both builds and checks evidence without submitting a claim or transfer. It preserves newer concurrent observations and completed scan progress; unavailable evidence remains pending. The owner console offers the same action as “Refresh bridge” in the operation details.

**A CCTP burn's lifecycle**, as the ledger tells it: `sent` (burn mined) →
attestation appears (advisory; visible as `attestation_status`) → claim submitted
(`claim_tx` recorded — **not** settlement) → `MintAndWithdraw` observed →
`executed`, with the minted amount and the fee actually collected.

**A stuck CCTP burn is loud** *(rc.10)*. Past a generous multiple of expected
attestation time, Orbit emits a `bridge_unclaimed` event and surfaces it in
`health_check`. Two different stuck states, and they have different remedies:

- **attested but unminted** — the escalation payload carries `remedy.to` and
  `remedy.data`: the full `receiveMessage` calldata. `receiveMessage` is
  **permissionless** and the recipient is fixed inside Circle's signed message, so
  **any funded address can send it** and the funds can only reach the Safe. Relay
  that calldata to the user; it is the fix.
- **not attested** — there is nothing to submit. No calldata exists for an
  unattested message. Check Circle's status; a re-attest can be requested for the
  burn's nonce.

**`forwardState: FAILED` / `INSUFFICIENT_FEE` is not a failure.** On a self-claim
the forwarder *cannot* be paid — that is what `maxFee = 0` means — so Circle
reporting that it declined is the 1:1 path working exactly as designed. Relay it as
"the forwarder declined, which is expected on a self-claim; we deliver it
ourselves", never as a raw status. It is the single field most likely to frighten
someone reading their own transfer.

---

## 4. Loss caps

`maxBridgeLossBps` is a **rate**, and a bridge whose cost is **flat** blows past
that rate at small size. Where the cost really is flat — Across, a $1–2 relayer
spread — a cap that is honest at size does refuse small transfers: the module
rejects the transfer rather than accept a loss above the cap. That is why every
suggestion ships with a `min_amount`: the size it was sized *for*.

**CCTP Standard is the exception.** Its burn settles exactly 1:1 (`minimumFee` is
0), so the loss is zero at every size and a 1 bps cap never binds. A transfer
below CCTP's `min_amount` is **NOT refused**: below that size Circle's forwarding
is simply not worth its flat fee, so the transfer settles 1:1 and is claimed on
the destination chain, which Orbit does on its next poll. That is what
`packages::floor_consequence()` renders per bridgeId, and what §3's table above
already says — CCTP is "**0 bps**", use when "USDC, **any size**".

Live values, set by the owner's signature on 2026-08-02 [M]: **Across 3 bps**
(floors 2 WETH / 0.05 WBTC), **CCTP 1 bps** (floor 1000 USDC — the size it was
sized *for*, not a minimum transfer). The curator *suggests* and the owner
*ratifies* by signing the onboarding batch; to choose a different number, pass
`bridge_loss_cap_bps` as a **map** — `{"1": 500}` sets Across to 500 bps.
bridgeIds: **1 = Across v4, 2 = LayerZero OFT, 3 = CCTP v2** [M on-chain,
2026-08-01]. A bare number is refused: one risk figure spread across every bridge
is a position nobody chose.

---

## 5. Failure modes and recoveries

| what happened | what it means | recovery |
|---|---|---|
| **Across: no fill by the deadline** | the relayer declined — usually the transfer is too small to be profitable | the op is marked `timed_out` and **stays watched**: a late fill or a refund can still land |
| **Across: refund** | input tokens come back **on the source chain**, as an ERC-20 transfer from the spoke pool to either the module or the Safe (both watched; which one is still to be confirmed live — runbook §5) | nothing to do. Note it is **not necessarily whole**: fees may already have been consumed |
| **CCTP Standard: attestation slow** | Circle has not signed yet | **wait.** Nothing is lost and nothing expires; the claim can be made at any point in the future |
| **CCTP: burned, never claimed** | the one state where funds sit still | submit the escalation's remedy calldata from any funded address *(rc.10 surfaces it; before that, build it from the burn's message and attestation)* |
| **CCTP Fast: 24h expiry** | the attestation lapsed — the real hazard, and why Fast is opt-in | request re-attestation for the nonce |
| **recipient not whitelisted** | a **setup** gap, not a bridge failure — it applies to Across too | run `generate_onboarding_batch`; the fix is `addRecipient(destChain, recipient)`, and whitelisting is per **destination**, not per bridge |
| **loss cap is 0** | every lane on that bridgeId is closed by owner config, whatever is registered | the onboarding batch prefills the curator's suggestion; the owner signs it |

---

## 6. Provenance

| fact | source |
|---|---|
| CCTP path table, `maxFee` semantics, `maxFee = 0` safety | `DESIGN-bridge-selection.md` §1, §6.3 — desk-verified 2026-08-02 |
| forward fees per lane, `minimumFee` = 0 both lanes | Circle Iris, live 2026-08-01 — DESIGN §2 |
| Across fill cost ≈ flat $1–2 | curator suggested-cap rationale, 2026-08-02 |
| bridgeId → protocol (1/2/3) | measured on-chain both chains 2026-08-01, makinax `src/bridges/mod.rs` |
| `DepositForBurn` shape, 1:1 self-claim properties | stage-1 fork acceptance, `reports/2026-08-02-cctp-build.md` |
| `MintAndWithdraw` v2 shape, MessageTransmitterV2, `usedNonces`, domains | measured 2026-08-02, makinax `src/bridges/cctp.rs` doc comments |
| live loss caps and whitelisted recipients | on-chain read after the owner's signature, 2026-08-02 |
| burn→attestation: **1,378s (~23 min)** | first production burn `0xf4f2972c…31d9`, Base block 49450971, Base→mainnet Standard, 2026-08-02. **One observation on one lane** — the escalation threshold is 4× it, not 1×, for exactly that reason |
