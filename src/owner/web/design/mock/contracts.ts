// DESIGN HARNESS: the v0.1.5 frontend <-> backend contract, human-readable.
//
// Orbit Dev implements against this file. The types live in
// src/contracts/v015.ts (types only, nothing in the bundle) and are re-exported
// here; below each B-item is ONE realistic sample answer, built from the same
// fake world the mock scenarios use (ids.ts: every address starts 0xfa4e; the
// same three Safes; the same healthy portfolio from portfolio.ts).
//
// The mock API (index.ts) answers the new reads per scenario from these
// builders, so the dev server at :5273 serves exactly what is written here.
import { SAFES, CHAIN_IDS, fakeHash, fakeToken, type FakeSafe } from "./ids";
import { proposal } from "./scenarios";
import type {
  ChangePlan, CheckoutApprovals, CurrentPlan, CheckoutPendingNotice, CheckoutStatusAdditions, CheckoutWaitingEntry, PackageToken,
  PackageUpdateDiff, PaymentActivityTechnical, PendingChanges, PendingCheckout, PermissionRootIntentV015, Plans, PlanTier,
  PositionsChangedRefusal, PositionsHoldValueRefusal, ProposeGlobalMandateRequestV015, ProposeGlobalMandateResultV015, SignedTokenMetadata, TierId,
} from "../../src/contracts/v015";

export type * from "../../src/contracts/v015";

const D = 86400;
const now = () => Math.floor(Date.now() / 1000);
const iso = (u: number) => new Date(u * 1000).toISOString().replace(/\.\d+Z$/, "Z");
const safe = (chain: string): FakeSafe => SAFES.find((s) => s.chain === chain)!;
const id = (n: number) => fakeHash(n).slice(2);

/** The owner's two wallets on the sample Safe (same fake addresses as index.ts `owners()`). */
export const WALLETS = { main: "0xfa4e0a11ce000000000000000000000000000001", phone: "0xfa4e0b0b00000000000000000000000000000002" };

// Sample ids shared by B5, B6, B7 and B11.
export const SAMPLE = {
  proposalId: "prop-7f3a9c", // scenarios.ts proposal(): the agent's mandate proposal
  base: { reviewId: id(0xc0b1), safeTxHash: fakeHash(0xc0b2), digest: id(0xc0b3), subscriptionItem: id(0xc0b4), controlItem: id(0xc0b5) },
  hyperevm: { digest: id(0xc0e3), packageItem: id(0xc0e4) },
};

// ------------------------------------------------------------ B2 ----
/** B2 · `get_portfolio` position rows gain `package_ids`. Mapping for the healthy book (portfolio.ts). */
export const POSITION_PACKAGES: Record<string, string[]> = {
  "morpho-cbbtc-collateral": ["dialectic/borrow"],
  "morpho-usdc-debt": ["dialectic/borrow"],
  // One position governed by two packages: the page must handle a list.
  "aave-usdc-supply": ["dialectic/usd-yield", "dialectic/borrow"],
  "aave-weth-supply": ["dialectic/eth-yield"],
};
/** B2 · sample position row (Base Safe, Aave USDC supplied, 4,025.55 USD). */
export const samplePortfolioPosition = {
  position_id: "aave-usdc-supply", label: "Aave · USDC supplied", value: "4025.55", is_debt: false, protocol: "aave",
  quantity: "4025.55", quantity_unit: "USDC", holding_id: "aave-usdc", holding_label: "Aave USDC lending",
  package_ids: POSITION_PACKAGES["aave-usdc-supply"],
};

// ------------------------------------------------------------ B3 ----
/** B3 · `get_package` gains `tokens[]`, derived from the signed manifest. Sample: dialectic/usd-yield. */
export const samplePackageTokens = (): PackageToken[] => [
  { chain_id: CHAIN_IDS.base, address: fakeToken("USDC"), symbol: "USDC", used_by_positions: ["aave-usdc-supply"] },
  { chain_id: CHAIN_IDS.base, address: fakeToken("cbBTC"), symbol: "cbBTC", used_by_positions: [] },
  { chain_id: CHAIN_IDS.mainnet, address: "0xfa4e70c0a1000000000000000000000000000000", symbol: "USDC", used_by_positions: [] },
  { chain_id: CHAIN_IDS.mainnet, address: "0xfa4e70c0a2000000000000000000000000000000", symbol: null, used_by_positions: [] },
];

// ------------------------------------------------------------ B4 ----
/** B4 · `technical` of the "Paid for Pro" Activity row (category `payment`). */
export function paymentTechnical(tier: Exclude<TierId, "free"> = "pro"): PaymentActivityTechnical {
  return {
    curator: "dialectic", tier, state: "active", source: "curator_response", tx_hash: fakeHash(0x505),
    note: "Collection reported by curator; chain receipt not independently verified here.",
    amount: tier === "pro" ? "200.00" : "20.00", token_symbol: "USDC", payer_safe: "base-safe",
  };
}

// ------------------------------------------------------------ B5 ----
/** B5 · added to `get_checkout_status`: one of the owner's two wallets has approved. */
export function checkoutApprovalSample(have = 1, need = 2): CheckoutStatusAdditions {
  const approvals: CheckoutApprovals = { have, need, signed_by: [WALLETS.main, WALLETS.phone].slice(0, have) };
  return { approvals, ready_to_run: have >= need, approvals_unreadable: null };
}
/** B5 · the Safe service didn't answer (429): nothing to count, and Orbit says why. */
export const checkoutApprovalsUnreadable: CheckoutStatusAdditions = {
  approvals: null, ready_to_run: null, approvals_unreadable: "The Safe app's service is busy right now, so Orbit couldn't check which of your approval keys have approved.",
};

// ------------------------------------------------------------ B6 ----
/** B6 · Needs-you notice for the unfinished Base checkout (2 items; `prepared` = it has a review). */
export function checkoutPendingNotice(since = now() - 40 * 60, prepared = true): CheckoutPendingNotice {
  return {
    id: "checkout_pending:base-safe", kind: "notice", title: "Finish approving your changes",
    detail: "2 changes are ready for your Base wallet. Nothing changes until you approve them.",
    network: "base", since, review: null, proposal_id: null, reset_safe: null, batch: null,
    open: "changes", open_safe: "base-safe", technical: { revision: 3, item_count: 2, review_id: prepared ? SAMPLE.base.reviewId : null },
  };
}
/** B6 · Activity `waiting` entry for the Base checkout once it is in the Safe app. */
export function checkoutWaitingEntry(time = now() - 30 * 60): CheckoutWaitingEntry {
  return {
    id: `checkout:${SAMPLE.base.reviewId}`, time, category: "waiting", title: "Changes for your Base wallet",
    line: "Waiting for your wallets in the Safe app", network: "base", review_id: SAMPLE.base.reviewId, dismiss_id: null,
    technical: { safe: "base-safe", safe_tx_hash: SAMPLE.base.safeTxHash, proposal_status: "submitted" },
  };
}

// ------------------------------------------------------------ B7 ----
/** The two sample drafts: Base (Pro payment instruction + a module control) and HyperEVM (one package). */
export function sampleCheckouts(proposed: boolean): PendingCheckout[] {
  return [
    { safe: "base-safe", network: "base", chain_id: CHAIN_IDS.base, revision: 3, digest: SAMPLE.base.digest,
      items: [{ item_id: SAMPLE.base.subscriptionItem, kind: "subscription" }, { item_id: SAMPLE.base.controlItem, kind: "module_control" }],
      // Not yet sent (signing): nothing prepared for the Safe app yet, so no review.
      review_id: proposed ? SAMPLE.base.reviewId : null, proposal_status: proposed ? "submitted" : null },
    { safe: "hyperevm-safe", network: "hyperevm", chain_id: CHAIN_IDS.hyperevm, revision: 1, digest: SAMPLE.hyperevm.digest,
      items: [{ item_id: SAMPLE.hyperevm.packageItem, kind: "permission_root" }], review_id: null, proposal_status: null },
  ];
}
/** B7 · `get_pending_changes`: the agent's mandate proposal plus two Safes' drafts. Badge = 1 + 2 + 1 = 4. */
export function pendingChanges(opts: { mandate: boolean; checkouts: boolean; proposed?: boolean }): PendingChanges {
  const p = proposal();
  const mandate = opts.mandate ? [{ proposal_id: p.id, created_unix: p.created_unix, expires_unix: p.expires_unix, origin: "agent_mcp" as const, change_count: 2 }] : [];
  const checkouts = opts.checkouts ? sampleCheckouts(!!opts.proposed) : [];
  return { mandate, checkouts, total: mandate.length + checkouts.reduce((n, c) => n + c.items.length, 0) };
}

// ------------------------------------------------------------ B8 ----
/** Sample tiers (F3). In the real read these come from the curator's SIGNED catalog; 20 / 200 USDC are samples. Free has no terms. */
export const SAMPLE_TIERS: PlanTier[] = [
  { id: "free", rank: 0, amount: null, token_symbol: "USDC", period_s: null },
  { id: "basic", rank: 1, amount: "20.00", token_symbol: "USDC", period_s: 2592000 },
  { id: "pro", rank: 2, amount: "200.00", token_symbol: "USDC", period_s: 2592000 },
];
/** B8 · per-package `min_tier`, as list_packages' `access_min_tier` gives it (replay.json), plus one manifest that didn't say. */
export const SAMPLE_PLAN_PACKAGES: Plans["packages"] = [
  { package_id: "dialectic/starter-kit", name: "Starter Kit", min_tier: "free" },
  { package_id: "dialectic/basic-ops-subscribe", name: "Subscription Payment Rail", min_tier: "free" },
  { package_id: "dialectic/eth-yield", name: "ETH Yield", min_tier: "basic" },
  { package_id: "dialectic/btc-yield", name: "BTC Yield", min_tier: "basic" },
  { package_id: "dialectic/usd-yield", name: "USD Yield", min_tier: "basic" },
  { package_id: "dialectic/borrow", name: "Borrow", min_tier: "pro" },
  { package_id: "dialectic/orbit-pro-trading", name: "Orbit Pro Trading", min_tier: "pro" },
  { package_id: "dialectic/tokenized-stocks", name: "Tokenized Stocks", min_tier: "free" },
  { package_id: "dialectic/perp-hedger", name: "Perp Hedger", min_tier: null },
];
/** B8 · `get_plans` for a world's plan (pro / lapsed / free; null = no Safe yet). Pro dates match index.ts billing (paid 23 days ahead). */
export function plans(plan: "pro" | "lapsed" | "free" | null, grant: "basic" | "basic-lapsed-pro" | null = null): Plans & { _design_sample: string } {
  const t = now();
  const current: CurrentPlan | null = plan === null ? null
    : grant ? { tier: "basic" as const, state: "granted", next_payment_due: null, ...(grant === "basic-lapsed-pro" ? { ended_paid_tier: "pro" as const } : {}) }
    : plan === "pro" ? { tier: "pro" as const, state: "current", next_payment_due: iso(t + 21 * D) }
    : plan === "lapsed" ? { tier: "pro" as const, state: "ended", next_payment_due: iso(t - 4 * D) }
    : { tier: "free" as const, state: "free", next_payment_due: null };
  return {
    tiers: SAMPLE_TIERS, current, packages: SAMPLE_PLAN_PACKAGES, source: "signed_catalog",
    // Mock-only marker (not part of the contract): the prices above are samples.
    _design_sample: "Sample prices for the design preview, not read from a signed catalog.",
  };
}

// ------------------------------------------------------------ B9 ----
/** B9 · the owner edits the agent's proposal and signs once. */
export const sampleMergedProposalRequest: ProposeGlobalMandateRequestV015 = {
  answers: { per_tx: "6000.00", daily_deployment: "20000.00", ask_above: "2500.00", loss_limit_pct: "3", actions_per_day: 60 },
  expected_base: fakeHash(0x778),
  based_on_proposal: SAMPLE.proposalId,
};
export const sampleMergedProposalResult: ProposeGlobalMandateResultV015 = {
  stage: "proposed", proposal_id: "prop-8a01d2", safes: SAFES.map((s) => s.name), proposed_version: 4, superseded_proposal: SAMPLE.proposalId,
};

// ----------------------------------------------------------- B10 ----
/** B10 · remove USD Yield from the Base Safe, owner confirmed the positions that hold value. */
export const sampleRemoveIntent: PermissionRootIntentV015 = {
  kind: "permission_root", gas_top_up_revision: null, erc20_allowlist_revision: null, package_ids: [],
  remove_package_ids: ["dialectic/usd-yield"], confirm_positions_with_value: ["aave-usdc-supply"],
};
/** B10 · update ETH Yield on the Ethereum Safe; the owner already confirmed the changed position (-> `accept_changed_existing`). */
export const sampleUpdateIntent: PermissionRootIntentV015 = {
  kind: "permission_root", gas_top_up_revision: null, erc20_allowlist_revision: null, package_ids: ["dialectic/eth-yield"], update: true,
  confirm_changed_positions: ["aave-weth-supply"],
};
/** B10 · the refusal for that update without `confirm_changed_positions` (F6). */
export const samplePositionsChanged: PositionsChangedRefusal = {
  code: "positions_changed",
  changed: [{ position_id: "aave-weth-supply", what: "the withdraw instruction now points at a different pool" }],
};
/** B10 · the refusal without `confirm_positions_with_value` (D3). Value from the healthy Base book. */
export const samplePositionsHoldValue: PositionsHoldValueRefusal = {
  code: "positions_hold_value",
  positions: [{ safe: "base-safe", position_id: "aave-usdc-supply", label: "Aave · USDC supplied", value: "4025.55", package_ids: POSITION_PACKAGES["aave-usdc-supply"] }],
};
/** B10 · the per-position diff an update returns (F6). */
export const sampleUpdateDiff: PackageUpdateDiff = {
  package_id: "dialectic/eth-yield", from_version: "0.2.0", to_version: "0.2.1",
  added: ["aave-usde-supply"], removed: [], kept: ["aave-weth-supply", "lido-wsteth"], changed: samplePositionsChanged.changed,
};

// ----------------------------------------------------------- B11 ----
/**
 * B11 · `get_change_plan` for the sample tray: the agent's new limits, the Base batch that adds
 * the Pro payment instruction (NeedsRoot), Finishing on Base (local), "Activating your plan"
 * (a wait, no time estimate), then the HyperEVM batch, which first needs the one-time
 * "Let Orbit send changes to your Safe app" signature (registration: "absent").
 * States: needs-you (batch already in the Safe app) has s1, s2 and s5 active; signing has s2 pending on s1.
 */
export function changePlan(opts: { mandate: boolean; checkouts: boolean; proposed?: boolean }): ChangePlan {
  // Shapes: stable step ids, a checkout item's `label` is its kind, a mandate item's is the
  // field path with the stored raw values, `registration` always present (filled only once prepared),
  // and no separate proposer-registration step (`registration: "absent"` on the transaction instead).
  const pending = pendingChanges(opts);
  const steps: ChangePlan["steps"] = [];
  const mandateId = `mandate:${SAMPLE.proposalId}`;
  if (opts.mandate) steps.push({
    id: mandateId, kind: "signature", network: null, safe: null, title: "Sign your agent's new rules", after: [], reason_code: "mandate_proposal", state: "active",
    items: [
      { source: "mandate", item_id: "caps.per_tx", label: "caps.per_tx", before: "5000", after: "7500" },
      { source: "mandate", item_id: "caps.daily_deployment", label: "caps.daily_deployment", before: "15000", after: "20000" },
    ],
  });
  if (opts.checkouts) {
    const base = safe("base"), hyper = safe("hyperevm");
    const tx = `safe_transaction:${base.name}`, fin = `finalize:${base.name}`;
    steps.push(
      { id: tx, kind: "safe_transaction", network: base.chain, safe: base.name, title: "Approve your changes on Base",
        after: opts.mandate && !opts.proposed ? [mandateId] : [],
        reason_code: "subscription_needs_root", state: opts.proposed || !opts.mandate ? "active" : "pending", registration: opts.proposed ? "registered" : null,
        items: [
          { source: "checkout", item_id: SAMPLE.base.subscriptionItem, label: "subscription", before: null, after: null },
          { source: "checkout", item_id: SAMPLE.base.controlItem, label: "module_control", before: null, after: null },
        ] },
      { id: fin, kind: "local", network: base.chain, safe: base.name, title: "Finishing your changes on Base", after: [tx], reason_code: "finalize_checkout", state: "pending", items: [] },
      { id: `activating:${base.name}`, kind: "wait", network: base.chain, safe: base.name, title: "Activating your plan", after: [fin], reason_code: "plan_activating", state: "pending", items: [] },
      { id: `safe_transaction:${hyper.name}`, kind: "safe_transaction", network: hyper.chain, safe: hyper.name, title: "Approve your changes on HyperEVM", after: [],
        reason_code: "checkout_draft", state: "active", registration: null,
        items: [{ source: "checkout", item_id: SAMPLE.hyperevm.packageItem, label: "permission_root", before: null, after: null }] },
    );
  }
  return { steps, pending_total: pending.total };
}

// ----------------------------------------------------------- B12 ----
/** B12 (FUTURE, cross-team) · signed token metadata for Base USDC. Not served by the mock. */
export const sampleTokenMetadata = (): SignedTokenMetadata => ({
  chain_id: CHAIN_IDS.base, address: fakeToken("USDC"), name: "US Dollar Coin", class: "usd", asset_id: "usdc", logo_id: "usdc",
});

// ------------------------------------------------- sample Base checkout ----
// The Base draft and its frozen review as the existing checkout reads answer them
// (get_checkout_draft / get_checkout_review / get_checkout_status / get_checkout_proposal),
// shaped so the real CheckoutHost accepts them (checkoutDraftMatches, checkoutReviewMatches,
// checkoutStateMatches). Every address is fake, the transactions' data is a placeholder that
// encodes no real call, and the mock can neither send nor execute anything.
const baseScope = () => { const b = safe("base"); return { safe: b.name, expected_safe: b.safe, expected_chain_id: CHAIN_IDS.base, module: b.module }; };
/** `get_checkout_draft` for the Base Safe: the Pro payment instruction and the module control (B7's two items). */
export function sampleCheckoutDraft() {
  const b = safe("base");
  return {
    schema_version: 1 as const, scope: baseScope(), revision: 3, digest: SAMPLE.base.digest,
    items: [
      { id: SAMPLE.base.subscriptionItem, intent: { kind: "subscription" as const, tier: "pro",
        payment: { payer: { safe: b.name, chain: b.chain, chain_id: CHAIN_IDS.base, safe_address: b.safe, module_address: b.module }, quote_digest: fakeHash(0xc0b6) } } },
      { id: SAMPLE.base.controlItem, intent: { kind: "module_control" as const, review_id: id(0xc0b7) } },
    ],
    mandate_required: false, mandate_pending_signature: false,
    operator: "0xfa4e09e7a7000000000000000000000000000000", guardian: "0xfa4e06a7d1000000000000000000000000000000",
  };
}
/** The frozen review for that draft. Deterministic: the host compares it across reads. */
export function sampleCheckoutReview() {
  const b = safe("base");
  const placeholder = (n: number) => ("0xfa4e" + n.toString(16).padStart(4, "0")).padEnd(66, "0");
  const json = JSON.stringify({
    version: "1.0", chainId: String(CHAIN_IDS.base), createdAt: 1792691372311,
    meta: { name: "makina-pending-changes", description: "Design preview sample. Not a real transaction.", txBuilderVersion: "1.16.5", createdFromSafeAddress: b.safe },
    transactions: [{ to: b.module, value: "0", data: placeholder(0xc0c1) }, { to: b.module, value: "0", data: placeholder(0xc0c2) }],
  }, null, 2);
  return {
    id: SAMPLE.base.reviewId, scope: baseScope(), draft_revision: 3, draft_digest: SAMPLE.base.digest, json,
    preimage: { to: b.safe, value: "0", operation: 1, nonce: 12, note: "design preview sample" },
    safe_tx_hash: SAMPLE.base.safeTxHash,
    calls: [
      `[1] to=${b.module}: setSubscriptionInstruction(bytes32) — lets your Base Safe pay for Pro`,
      `[2] to=${b.module}: setSwapCooldownDuration(uint256) — wait between trades → 1 minute — source: the owner's choice`,
    ],
    simulation: { verified: true }, root: null,
    changes: [{ field: "controls.values.swap_cooldown_seconds", before: "30", requested: "60" }],
    authority_changes: ["Lets your Base Safe pay for Pro.", "Changes a risk limit for your agent (1 change)."],
  };
}
/** `get_checkout_review`: found once the batch is prepared (needs-you), empty while it isn't (signing). */
export const checkoutReviewRead = (prepared: boolean) =>
  prepared ? { review: sampleCheckoutReview(), recovery: "found" as const } : { review: null, recovery: "empty" as const };
/** `get_checkout_proposal`: the batch is already in the Safe app (needs-you), so there is nothing to send again. */
export function checkoutProposal() {
  const b = safe("base");
  return {
    scope: baseScope(), checkout_id: SAMPLE.base.reviewId, original_checkout_id: null, safe_tx_hash: SAMPLE.base.safeTxHash,
    registration: "registered" as const, proposal_status: "submitted" as const, safe_url: `https://app.safe.global/transactions/queue?safe=base:${b.safe}`,
    remote_status: "found" as const, can_propose: false, can_retry: false, requires_fresh_validation: true as const, execution_confirmed: false as const,
    next: "Waiting for your approval keys in the Safe app.",
  };
}

/**
 * B5 sample: the base `get_checkout_status` fields for the sample Base review, plus the B5 additions.
 * `approvals: null` = not in the Safe app yet (no service row), so there is nothing to count.
 */
export function checkoutStatus(approvals: { have: number; need: number } | null) {
  return {
    review: sampleCheckoutReview(),
    execution_status: "pending" as const, execution: null, execution_unreadable: null,
    review_expires_at: now() + 2 * D, review_expired: false,
    postconditions_met: false, local_root_active: false, subscription_approval: null, completion_confirmed: false,
    // Not in the Safe app yet: no service row, so nothing to count and nothing unreadable.
    ...(approvals ? checkoutApprovalSample(approvals.have, approvals.need) : { approvals: null, ready_to_run: null, approvals_unreadable: null }),
  };
}
