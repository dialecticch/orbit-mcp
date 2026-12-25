// Owner console: the frontend <-> backend contract.
//
// TYPES ONLY. Nothing here is a runtime value, so importing this file adds nothing to the shipped bundle.
//
// Every new read ships as an MCP tool AND a console action of the same name (`POST /api/console/<name>`), so chat and the page
// stay equal.
import type { ActivityCategory2, NeedItem, TimelineEntry } from "../api";
import type { CheckoutIntent, CheckoutReviewState } from "../console/PendingChangesPanel";

// ---------------------------------------------------------------- shared ----

/** A Safe's network key as the console speaks it ("base", "mainnet", "hyperevm"). */
export type NetworkKey = string;
/** A decimal amount as a string, never a float ("200.00"). */
export type DecimalString = string;
/** An ISO-8601 UTC time ("2026-11-28T09:00:00Z"), as `/api/owner/billing` returns them. */
export type IsoTime = string;
/** The Safe-app proposal states Orbit reports today on live reads. */
export type ProposalStatusValue = "not_submitted" | "submitted" | "proposed" | "refused" | "unknown";
/**
 * The proposal states the LOCAL attempt record alone can give.
 * `proposed` needs the live Safe-service lookup, so local-only reads never send it.
 */
export type LocalProposalStatusValue = "submitted" | "refused" | "unknown";
/** The chain execution states Orbit reports today (`get_checkout_status`). */
export type ExecutionStatusValue = CheckoutReviewState["execution_status"];
/** The checkout item kinds a draft can hold. */
export type CheckoutItemKind = CheckoutIntent["kind"];
/** Tier ids Orbit fixes in code: free=0, basic=1, pro=2. */
export type TierId = "free" | "basic" | "pro";

// ------------------------------------------------- portfolio rows ----

/**
 * `get_portfolio` (console `get_portfolio`, MCP `get_portfolio`): added to every position row.
 * A list, because provenance maps one position to several packages.
 * Empty when no installed package governs the position.
 */
export interface PortfolioPositionPackages {
  package_ids: string[];
}

// ------------------------------------------------- package tokens ----

/** One token a package's signed manifest uses on one network (console/MCP `get_package`). */
export interface PackageToken {
  chain_id: number;
  /** Lower-case 0x address from the signed manifest. */
  address: string;
  /** From Orbit's token store; null when Orbit has not seen this token yet. */
  symbol?: string | null;
  /** Manifest `positionId`s that use this token; empty for bridge inputs and swap-only tokens. */
  used_by_positions: string[];
}
/** `get_package` (console/MCP `get_package`) gains this field beside the existing manifest. */
export interface PackageTokensAddition {
  tokens: PackageToken[];
}

// ----------------------------------------------- payment Activity ----

/** `payment.state` words on the payment event. The feed titles `active` as "Paid for X". */
export type PaymentState = "active" | "not_collected" | "pending" | "awaiting_index" | "sending" | "unknown" | "expired";
/**
 * The `technical` field of an Activity row with `category: "payment"` (`GET /api/owner/activity`): the event payload fields
 * plus `amount`, `token_symbol` and `payer_safe`. Shown only behind "details".
 */
export interface PaymentActivityTechnical {
  curator: string;
  tier: Exclude<TierId, "free">;
  state: PaymentState;
  source: "curator_response";
  /** Never null: the event is only written when a hash exists. */
  tx_hash: string;
  /** Kept verbatim: "Collection reported by curator; chain receipt not independently verified here." */
  note: string | null;
  /**
   * The only field that needs a join: `amount_human` of the confirmed quote, only when the
   * quote's tier equals `tier`; otherwise null. Never a current price.
   */
  amount: DecimalString | null;
  /** The constant "USDC" (Base USDC, 6 decimals). */
  token_symbol: "USDC";
  /** The event row's `machine` (the Safe name that paid, "base-safe"). */
  payer_safe: string;
}
/** A payment Activity row (`GET /api/owner/activity`); Billing filters Activity on `category = payment`. */
export interface PaymentActivityEntry extends Omit<TimelineEntry, "category" | "technical"> {
  category: Extract<ActivityCategory2, "payment">;
  technical: PaymentActivityTechnical;
}

// ----------------------------------------- checkout approvals ----

/**
 * How many of the owner's own wallets have approved the Safe transaction,
 * from the Safe Transaction Service row fetched by digest (`confirmations`,
 * `confirmationsRequired`). Wording rule: "your wallets", never other people.
 */
export interface CheckoutApprovals {
  have: number;
  need: number;
  /** Wallet addresses that approved; the page names them from `/api/settings/safe/{machine}`. */
  signed_by: string[];
}
/**
 * Added to `get_checkout_status` (console/MCP `get_checkout_status`), in the same style as
 * `execution_status` + `execution_unreadable`. `approvals` and `ready_to_run` are null when the
 * service said nothing (429, non-2xx, unparseable; then `approvals_unreadable` says why) and when
 * there is no service row (download path, or 404; then `approvals_unreadable` is null too).
 */
export interface CheckoutStatusAdditions {
  approvals: CheckoutApprovals | null;
  /** True when the service shows confirmations >= confirmationsRequired. Show "Approved" only then. */
  ready_to_run: boolean | null;
  /** Why the approvals couldn't be read, in Orbit's words. Null when read, or when not applicable. */
  approvals_unreadable: string | null;
}
/** The full `get_checkout_status` answer (console/MCP `get_checkout_status`). */
export type CheckoutStatusV015 = CheckoutReviewState & CheckoutStatusAdditions;

// ----------------------------------- Needs-you and Activity sources ----

/** `technical` of a `checkout_pending` notice (`GET /api/owner/needs-you`). */
export interface CheckoutPendingTechnical {
  revision: number;
  item_count: number;
  review_id?: string | null;
}
/**
 * One Needs-you notice per Safe with an unfinished checkout, local files only
 * (`GET /api/owner/needs-you`, also in `GET /api/owner/home`).
 * The id is `checkout_pending:<machine>`, the Safe's machine key (like `stuck:<machine>`), never an address.
 */
export interface CheckoutPendingNotice extends Omit<NeedItem, "kind" | "open" | "technical"> {
  kind: "notice";
  title: "Finish approving your changes";
  open: "changes";
  open_safe: string;
  network: NetworkKey;
  technical: CheckoutPendingTechnical;
}
/** `NeedItem.open`: adds "changes" (the Changes-to-approve tray). */
export type NeedItemOpenV015 = NonNullable<NeedItem["open"]> | "changes" | "activity";
/**
 * `technical` of a `waiting` Activity entry for a proposed but unexecuted checkout
 * (`GET /api/owner/activity`). `safe` is the machine name; local records only.
 */
export interface CheckoutWaitingTechnical {
  safe: string;
  safe_tx_hash: string;
  proposal_status: LocalProposalStatusValue;
}
/**
 * A `waiting` Activity entry for a checkout in the Safe app (`GET /api/owner/activity`).
 * Id `checkout:<review_id>`; the review id is the entry's top-level `review_id`.
 */
export interface CheckoutWaitingEntry extends Omit<TimelineEntry, "category" | "technical" | "review_id"> {
  category: Extract<ActivityCategory2, "waiting">;
  review_id: string;
  technical: CheckoutWaitingTechnical;
}

// --------------------------------------------- pending changes ----

/** Request for `get_pending_changes` (console/MCP `get_pending_changes`; also `GET /api/owner/pending-changes`). No arguments. */
export type PendingChangesRequest = Record<string, never>;
/** One unsigned mandate proposal (from the indexer). */
export interface PendingMandateProposal {
  proposal_id: string;
  created_unix: number;
  expires_unix: number;
  /** As the store records it (`proposal_metadata`). */
  origin: "agent_mcp" | "owner_console";
  change_count: number;
}
/** One item of a Safe's checkout draft. */
export interface PendingCheckoutItem {
  item_id: string;
  kind: CheckoutItemKind;
}
/**
 * One Safe's checkout draft, local records only. There is no cached execution status, so the
 * chain state comes from `get_checkout_status`; `proposal_status` is the local attempt record.
 */
export interface PendingCheckout {
  safe: string;
  network: NetworkKey;
  chain_id: number;
  revision: number;
  digest: string;
  items: PendingCheckoutItem[];
  review_id?: string | null;
  /** `not_submitted` when there is no local attempt record; null when there is no prepared review. */
  proposal_status?: LocalProposalStatusValue | "not_submitted" | null;
}
/**
 * `get_pending_changes` answer (console/MCP `get_pending_changes`; `GET /api/owner/pending-changes`).
 * Local state only. Badge count = `mandate.length + Σ checkouts[].items.length` = `total`.
 */
export interface PendingChanges {
  mandate: PendingMandateProposal[];
  checkouts: PendingCheckout[];
  total: number;
}

// --------------------------------------------------------- plans ----

/** Request for `get_plans` (console/MCP `get_plans`). `current` is for this Safe (the Base payer). */
export interface PlansRequest {
  safe: string;
}
/**
 * One tier from the curator's signed catalog `tiers[]`, using the term
 * active now (by `from_ts`), never the first. `free` has no terms: amount and periods are null.
 */
export interface PlanTier {
  id: TierId;
  rank: 0 | 1 | 2;
  /** Decimal USDC per period, verbatim from the catalog (`amount_human`). Null for free. */
  amount: DecimalString | null;
  token_symbol: "USDC";
  period_s: number | null;
  /** The curator's signed benefit lines for this tier, verbatim and in order (1–5, each ≤120 chars); null or absent when the catalog has none. */
  perks?: string[] | null;
}
/** The billing read's plan states. A plan past its payment date and still on is `due`; `not_read` is the fallback. */
export type PlanState = "current" | "due" | "ended" | "activating" | "unconfirmed" | "granted" | "free" | "not_this_safe" | "not_read";
/** The plan this Safe is on, reusing `rules_read::billing` (the `/api/owner/billing` read), not a second billing read. */
export interface CurrentPlan {
  /** Null when the billing read has no tier. */
  tier: TierId | null;
  state: PlanState;
  /** The end of the period paid for. */
  next_payment_due: IsoTime | null;
  /** A paid plan that ended while a grant keeps `tier` on; that paid tier is what the owner renews. */
  ended_paid_tier?: TierId | null;
}
/** A package's minimum plan. `min_tier: null` means the manifest didn't say: never show it as Free. */
export interface PlanPackage {
  package_id: string;
  name: string;
  min_tier: TierId | null;
}
/** `get_plans` answer (console/MCP `get_plans`). Read only, beside `/api/owner/billing`. */
export interface Plans {
  tiers: PlanTier[];
  current: CurrentPlan | null;
  packages: PlanPackage[];
  source: "signed_catalog";
}

// ---------------------------------------------- merged proposal ----

/**
 * `propose_global_mandate` (console/MCP `propose_global_mandate`) in revision mode gains
 * `based_on_proposal`: baselines come from that proposal, and it is superseded in the same lock.
 * One signature for the agent's proposal plus the owner's edits.
 */
export interface ProposeGlobalMandateRequestV015 {
  /** The full answer set; every field decided ("unchanged" is an explicit decision). */
  answers: Record<string, unknown>;
  expected_base?: string;
  based_on_proposal?: string;
}
/** The result gains which pending proposal it replaced; always present, null when none was pending. */
export interface ProposeGlobalMandateResultV015 {
  stage: "proposed";
  proposal_id: string;
  safes: string[];
  proposed_version: number;
  superseded_proposal: string | null;
}

// ---------------------------------------- remove / update a package ----

/**
 * The `permission_root` checkout intent (`update_checkout_draft`, console/MCP
 * `update_checkout_draft`). `remove_package_ids` maps to `remove_position_ids`. The confirm flags
 * live on the intent, so they are part of the draft digest and the same in chat and on the page.
 * New fields are optional and left out when absent, so older drafts keep their digest.
 */
export type PermissionRootIntentV015 = Extract<CheckoutIntent, { kind: "permission_root" }> & {
  remove_package_ids?: string[];
  /** A package version update. Composed first WITHOUT `accept_changed_existing`. */
  update?: boolean;
  /**
   * The `position_id`s the owner was shown, exactly as in the refusal's `data.positions`.
   * Orbit refuses again with the full current list unless it covers every position that holds value now.
   */
  confirm_positions_with_value?: string[];
  /** The `position_id`s from the refusal's `data.changed`; with it, `accept_changed_existing=true`. */
  confirm_changed_positions?: string[];
};
/**
 * Refusal codes besides the two typed below (HTTP 400, keyed on `data.code` only):
 * `package_in_both_lists` and `package_not_installed` (staging and Prepare), and `removal_needs_no_signature`
 * (Prepare; `data.next = "remove_package"`). `positions_changed` comes from `prepare_checkout` only.
 * `finalize_checkout` may answer `packages_removed: string[]` once removed packages are removed locally.
 */
/** `package_in_root` (remove_package: the package still has positions on the Safe), `root_changed` (Prepare: the Safe moved since staging). */
export type PackageChangeRefusalCode = "positions_hold_value" | "positions_changed" | "package_in_both_lists" | "package_not_installed" | "removal_needs_no_signature" | "removal_needs_root_record" | "package_in_root" | "root_changed";
/** One position that still holds value, listed by the refusal. */
export interface PositionWithValue {
  safe: string;
  position_id: string;
  label: string;
  /** From the latest snapshot; any non-zero amount counts, no minimum. */
  /** "unknown" when the portfolio row is missing, unreadable or stale. Confirmed like any other value. */
  value: DecimalString | "unknown";
  /** The value's currency code (for example "USD"); null when Orbit has none to state. */
  currency?: string | null;
  package_ids: string[];
}
/**
 * Refusal `data` from `update_checkout_draft` and again from `prepare_checkout`.
 * Refusals arrive as HTTP 400 (`invalid_params`) with `{error, code, data}`: key on `data.code`, never the status.
 */
export interface PositionsHoldValueRefusal {
  code: "positions_hold_value";
  positions: PositionWithValue[];
}
/** One kept position an update changes, with Orbit's own "what differs" text (`PreservationOutcome.changed`). */
export interface ChangedPosition {
  position_id: string;
  what: string;
}
/** Refusal `data` from `prepare_checkout` for an update without `confirm_changed_positions` (HTTP 400, key on `data.code`). */
export interface PositionsChangedRefusal {
  code: "positions_changed";
  changed: ChangedPosition[];
}
/** The refusals the tray handles for remove and update. */
export type PackageChangeRefusal = PositionsHoldValueRefusal | PositionsChangedRefusal;
/**
 * Per-position diff for a package update, from composition (`MergeSummary`), on the
 * `prepare_checkout` answer.
 */
/** One per updated package, on the `prepare_checkout` answer as `package_update_diffs` (after Prepare, never before Start). */
export interface PackageUpdateDiff {
  package_id: string;
  from_version: string | null;
  to_version: string | null;
  added: string[];
  removed: string[];
  kept: string[];
  /** Kept positions whose instructions change; shown as a separate confirm. */
  changed: ChangedPosition[];
}

// -------------------------------------------------- change plan ----

/** Request for `get_change_plan` (console/MCP `get_change_plan`). No arguments: every pending change. */
export type ChangePlanRequest = Record<string, never>;
/** Step kinds. `local` needs no owner action (e.g. `finalize_checkout`, `install_package`). */
export type ChangePlanStepKind = "signature" | "safe_transaction" | "wait" | "local";
/**
 * Step state, the onboarding `StageState` words: `blocked` = can't
 * proceed and the owner can't fix it alone; `pending` = an earlier step is outstanding; `active` =
 * the one to work on now (a `wait` step that is running is `active`); `done`; `unknown` = a live read
 * (chain, curator, onboarding) failed, never shown as done.
 */
export type ChangePlanStepState = "blocked" | "pending" | "active" | "done" | "unknown";
/** Reason codes, using existing backend names where they exist. The page shows a plain default for any other code. */
export type ChangePlanReasonCode =
  | "mandate_proposal"
  | "mandate_required"
  | "proposer_registration"
  | "subscription_needs_root"
  | "checkout_draft"
  | "finalize_checkout"
  | "plan_activating"
  | "paid_unavailable"
  | "paid_access_pending"
  | (string & {});
/**
 * One line inside a step. Mandate items carry plain-word `before`/`after` (from `global_diff.changes`);
 * checkout items usually have both null (Orbit writes no per-venue prose), and the page uses `label`.
 */
export interface ChangePlanItem {
  source: "mandate" | "checkout";
  item_id?: string | null;
  label: string;
  before: string | null;
  after: string | null;
}
/** Proposer registration, the same words as `get_checkout_proposal.registration`. */
export type ProposerRegistration = "registered" | "absent" | "unknown";
/** One ordered step. The tray renders these; the page never works out the order. */
export interface ChangePlanStep {
  id: string;
  kind: ChangePlanStepKind;
  network?: NetworkKey | null;
  safe?: string | null;
  title: string;
  items: ChangePlanItem[];
  /** Step ids that must finish first. */
  after: string[];
  reason_code: ChangePlanReasonCode;
  state: ChangePlanStepState;
  /**
   * `safe_transaction` only: is Orbit registered to send changes to this Safe's app?
   * `absent` = a one-time `proposer_registration` signature comes first, or use the download path.
   */
  registration?: ProposerRegistration | null;
}
/** `get_change_plan` answer (console/MCP `get_change_plan`). Built on pending changes and plans, from existing gates only. */
export interface ChangePlan {
  steps: ChangePlanStep[];
  /** The pending-changes total this plan was built from (mandate proposals + Σ checkout items), so the page can tell the plan is current. */
  pending_total: number;
}

// ------------------------------ owner-facing package summary ----

/**
 * A short, plain-words summary of what the package lets the agent do, signed in the catalog (list_packages rows and
 * get_package). Orbit passes it through unchanged. The manifest's technical `description` is never shown to
 * the owner; without `owner_summary` the page shows the package name only.
 * Example: "Earns on your dollars through lending, vaults and stable pools."
 */
export interface PackageOwnerSummary { owner_summary?: string | null }

// ------------------------------------- signed token metadata ----

/** Token classes the curator signs. */
export type TokenClass = "usd" | "eth" | "btc" | "stock" | "token";
/**
 * Signed token metadata in the catalog or manifests; Orbit passes it through on `get_portfolio` rows and `get_package` token
 * lists (Cash / Crypto / Stocks, friendly names, icons, merging across networks by `asset_id`). Not sent yet.
 */
export interface SignedTokenMetadata {
  chain_id: number;
  address: string;
  name: string;
  class: TokenClass;
  /** Same asset across networks; the only safe key for merging rows across chains. */
  asset_id: string;
  /** The page bundles the image by this id; letter-mark fallback. */
  logo_id: string | null;
}
/** What a portfolio idle-balance row or `PackageToken` would gain. */
export interface TokenMetadataAddition {
  token_metadata?: SignedTokenMetadata | null;
}

// ------------------------------------------------------- client result ----

/**
 * The client's answer for a read that may not exist on this Orbit yet.
 * `available: false` means the backend answered "unknown action" (404): the page
 * shows "not available yet". It never means "use sample data".
 */
export type Availability<T> = { available: false } | { available: true; data: T };
