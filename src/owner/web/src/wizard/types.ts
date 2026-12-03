// The wizard's view of the machine: the one place the driver API's shape is written down on this side.
//
// # The rail is data, not an enum
//
// Nothing here references a fixed list of stages. An adopted Safe has no `OwnershipTransferred` and may have no operator-funding
// stage; the machine decides which stages apply and the UI renders whatever list it is handed, in the order it is handed.
//
// # Three fields the browser cannot compute
//
//   status.skipped   — a stage that could not run must not read as one that did; `StepVerdict` has `Skipped` so the skip lives
//                      in the type, not a sentence.
//   authority        — whether a stage auto-runs or needs an owner signature depends on the operator being sole owner; deriving
//                      it here would mean re-reading the Safe's owner set in the browser.
//   receipt.source   — a pre-ticked stage shows its chain-read receipt, never a claim inherited from config; without a source
//                      marker the rail would show an assumption and a verified fact with the same tick.

/// Where a receipt's facts came from. A tick without this is a claim of
/// unknown standing.
export type ReceiptSource =
  | "verified_on_chain" // read from the chain during this derivation
  | "from_disk_receipt" // a receipt Orbit wrote earlier; not re-verified now
  | "unverified"; // could not be established — carries `why`

export interface StageReceipt {
  source: ReceiptSource;
  /// Why the facts are `unverified`. Present, and required, only for that source.
  why?: string;
  /// Free-form provenance the machine already carries (`Receipt.detail`):
  /// factory, singleton, saltNonce, tx hash, key last-4. Rendered as-is —
  /// the wizard never re-words the machine's own facts.
  detail: Record<string, string>;
}

/// Whose move it is. The three-way honesty rule, on a progress rail.
export type Actor = "kit" | "user" | "curator";

export type StageStatus =
  /// Finished. `receipt` says on whose authority.
  | { kind: "done" }
  /// Not started: queued behind the active stage.
  | { kind: "pending" }
  /// Running now, unattended. Exactly one stage may be `active` or `waiting`.
  | { kind: "active" }
  /// Stopped for a human. `on` is what is needed, in the machine's words.
  | { kind: "waiting"; on: string; actor: Actor }
  /// Could not run: never omitted, never rendered as done.
  | { kind: "skipped"; reason: string }
  /// Terminal for now. `actor` says whose move it is.
  | { kind: "failed"; reason: string; actor: Actor }
  /// The disk receipt and the chain disagree. Not `unverified` (could not check): both were checked and differ, so the remedy is
  /// reconcile rather than retry. Two fields, because both renderers show two facts.
  | { kind: "contradicted"; receipt_says: string; chain_says: string }
  /// Orbit could not see (`StepVerdict::Unknown`). A chain with no provider makes every stage this. It is distinct from `pending`
  /// (not started), `failed` (terminal) and `waiting` (needs a named human move).
  | { kind: "could_not_observe"; why: string; actor: Actor; code?: ServiceFault | "not_indexed" };

/** The Safe transaction service is what did not answer; the rail says which way. Typed on the wire, never read off `why`. */
export type ServiceFault = "rate_limited" | "monthly_quota" | "unreachable" | "service_error";
export const SERVICE_FAULTS: readonly ServiceFault[] = ["rate_limited", "monthly_quota", "unreachable", "service_error"];
/** A typed fault from another wire field (the run report's `stopped_code`); anything else is not the service's. */
export function asServiceFault(code: string | null | undefined): ServiceFault | null {
  return code && (SERVICE_FAULTS as readonly string[]).includes(code) ? code as ServiceFault : null;
}
export function serviceFault(status: StageStatus | undefined): ServiceFault | null {
  if (!status || status.kind !== "could_not_observe") return null;
  return status.code && (SERVICE_FAULTS as readonly string[]).includes(status.code) ? status.code as ServiceFault : null;
}
/** Safe's service answered, but has not indexed the new Safe yet: a wait, not a fault. */
export function serviceCatchingUp(status: StageStatus | undefined): boolean {
  return status?.kind === "could_not_observe" && status.code === "not_indexed";
}

/// Whether the machine can perform this stage itself, or a Safe owner must sign for it. Machine-decided: where the operator is
/// sole owner a stage auto-runs; where it is not, that same stage becomes a sign prompt.
export type StageAuthority = "auto" | "needs_owner_signature";

export interface Stage {
  /// The machine's own identifier (`mandate_signed`). Used as a key, never
  /// parsed by the UI for meaning.
  id: string;
  /// The machine's own words for the rail. Not composed here: a label built in
  /// the UI is a second description of one fact.
  label: string;
  status: StageStatus;
  authority: StageAuthority;
  /// Present once there is something to show. A `done` stage without a receipt
  /// is renderable but says less — it is not an error.
  receipt?: StageReceipt;
}

/// Who can pay for the credential. Mirrors `curator_x402::PaymentMode`.
export type PaymentMode = "operator_pays" | "user_pays";

export interface WizardState {
  /** Validated transport scope; distinct from the completion-only deposit address. */
  setupScope?: import('./envelope').SetupScopeIdentity;
  /// The rail, in order, already filtered to what applies. Render this; do not
  /// reorder it, do not filter it, do not fill gaps in it.
  stages: Stage[];
  /// The stage the user is looking at: the machine's choice, not a cursor the UI maintains. On resume this is how the wizard lands
  /// mid-rail.
  current_stage_id: string | null;

  /// How a credential can be paid for, stated by the module that does the paying. The wizard offers what is here and never assumes
  /// a mode: with one entry there is no choice to present.
  payment_modes: PaymentMode[];
  /// The agent's wallet, where the funding stop asks money to be sent. A field, not parsed from prose. `null` is an Orbit with no
  /// operator key yet; malformed is refused.
  operator: string | null;
  /// True when the rail is finished. Not derived from "every stage is done":
  /// a rail can be complete WITH skipped stages, and deriving it here would
  /// make the UI decide whether a skip counts.
  complete: boolean;

  /// The deposit address: the Safe, and only ever on a complete rail; `null` everywhere else, since mid-run the Safe can exist
  /// without being the user's yet. Malformed is refused, never repaired.
  safe: string | null;
  /// The recorded plan answer, verbatim from the machine. `null` when it was
  /// never asked — which is a different thing from any of the three tiers,
  /// and the completion screen says so in its own words.
  tier: Tier | null;
  /// The first-swap line's state, or `null` meaning this build does not probe swaps (the quote adapters are write-gated). Renderers
  /// show `null` as "not checked in this build", never "cannot swap" and never a fake "checking".
  first_swap: FirstSwap | null;
}

/// The recorded plan answers, closed — the same set the record boundary
/// accepts, so this side cannot render a tier no tool would have written.
export type Tier = "free" | "basic" | "pro";

/// The first-swap measurement, where a build could make one. `unavailable`
/// always carries its cause: it is a retryable fact about the market or the
/// RPC, and without the reason a reader concludes Orbit is broken.
export type FirstSwap =
  | { state: "available" }
  | { state: "checking" }
  | { state: "unavailable"; why: string };

/// The index the rail renders from, a function rather than a stored cursor so resume and live progress take the same path.
export function activeIndex(s: WizardState): number {
  if (s.current_stage_id === null) return -1;
  return s.stages.findIndex((st) => st.id === s.current_stage_id);
}

/// The stage whose screen the page shows: Orbit's cursor, unless that stage is skipped (a skipped stage has no screen). Then the
/// next stage that isn't done or skipped, so a cursor resting on a skip under a flaky connection never leaves the page without a
/// way forward. The step bar keeps Orbit's cursor.
export function shownIndex(s: WizardState): number {
  const i = activeIndex(s);
  if (i < 0 || s.stages[i].status.kind !== "skipped") return i;
  const next = s.stages.findIndex((st, j) => j > i && st.status.kind !== "done" && st.status.kind !== "skipped");
  return next >= 0 ? next : i;
}

/// A stage is shown as a sign prompt when it needs an owner signature AND is
/// the one being waited on. Both halves matter: authority alone would render
/// prompts for stages that are already done on an adopted Safe.
export function isSignPrompt(st: Stage): boolean {
  return (
    st.authority === "needs_owner_signature" &&
    (st.status.kind === "waiting" || st.status.kind === "active")
  );
}

/// The header's "where am I" line: one rule for both renderers.
///
/// Denominator: the rail's length, always (a total that excludes a category of stage moves when the machine discovers one).
/// Numerator: `done` only (folding a skip in would make could-not-run read as did-run). Skips are named, not absorbed, so the two
/// categories stay disjoint and the line never claims outstanding work when none is.
export function progressLabel(s: WizardState): string {
  const done = s.stages.filter((x) => x.status.kind === "done").length;
  const skipped = s.stages.filter((x) => x.status.kind === "skipped").length;
  const base = `${done} of ${s.stages.length} done`;
  return skipped === 0 ? base : `${base} · ${skipped} skipped`;
}
