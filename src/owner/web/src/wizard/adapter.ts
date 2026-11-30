// The boundary: everything the driver API's wire shape touches is in this file; the rest of the wizard sees only
// `WizardState`.
//
// It refuses rather than repairs: a payload missing `authority`, or carrying a status this UI does not know, throws, naming
// the field and the stage. Defaulting would put the rail's most load-bearing decisions behind a guess made in the browser.

import type {
  Actor,
  FirstSwap,
  PaymentMode,
  ReceiptSource,
  Stage,
  StageAuthority,
  StageReceipt,
  StageStatus,
  Tier,
  WizardState,
} from "./types";

const ACTORS: Actor[] = ["kit", "user", "curator"];
const SOURCES: ReceiptSource[] = ["verified_on_chain", "from_disk_receipt", "unverified"];
const AUTHORITIES: StageAuthority[] = ["auto", "needs_owner_signature"];

function fail(stageId: string, what: string): never {
  throw new Error(
    `onboarding wizard: stage \`${stageId}\` ${what}. The wizard refuses to render a rail ` +
      `it cannot describe honestly — a guessed authority or status would show a spinner for a ` +
      `signature nobody asked for, or tick a stage that never ran.`,
  );
}

function str(v: unknown): string | null {
  return typeof v === "string" && v.length > 0 ? v : null;
}

function actor(stageId: string, v: unknown): Actor {
  const s = str(v);
  if (s && (ACTORS as string[]).includes(s)) return s as Actor;
  return fail(stageId, `carries actor \`${String(v)}\`, which is not one of ${ACTORS.join(" | ")}`);
}

function status(stageId: string, raw: unknown): StageStatus {
  const r = raw as Record<string, unknown> | null;
  const kind = r ? str(r.kind) : null;
  switch (kind) {
    case "done":
      return { kind: "done" };
    case "active":
      return { kind: "active" };
    case "pending":
      return { kind: "pending" };
    case "contradicted": {
      // Two facts, not a sentence: `unverified` means we could not check; this means we checked and got two different answers,
      // and the remedy is reconcile rather than retry.
      const rs = str(r!.receipt_says);
      const cs = str(r!.chain_says);
      if (!rs || !cs)
        return fail(stageId, "is `contradicted` without both sides — the whole point is the two answers");
      return { kind: "contradicted", receipt_says: rs, chain_says: cs };
    }
    case "waiting": {
      const on = str(r!.on);
      if (!on) return fail(stageId, "is `waiting` with no `on` — a stop with no stated need");
      return { kind: "waiting", on, actor: actor(stageId, r!.actor) };
    }
    case "skipped": {
      // A skip with no reason is a silent no-op, so an empty reason is a refusal, not a default.
      const reason = str(r!.reason);
      if (!reason) return fail(stageId, "is `skipped` with no reason — a silent skip");
      return { kind: "skipped", reason };
    }
    case "failed": {
      const reason = str(r!.reason);
      if (!reason) return fail(stageId, "is `failed` with no reason");
      return { kind: "failed", reason, actor: actor(stageId, r!.actor) };
    }
    case "could_not_observe": {
      // A row saying "I could not check" with no reason, or with no actor, is one the reader can neither act on nor dismiss.
      const why = str(r!.why);
      if (!why) return fail(stageId, "is `could_not_observe` with no `why` — a silent could-not-check");
      const code = str(r!.code);
      return { kind: "could_not_observe", why, actor: actor(stageId, r!.actor), ...(code ? { code: code as import("./types").ServiceFault } : {}) };
    }
    default:
      return fail(stageId, `carries an unknown status \`${String(kind)}\``);
  }
}

function receipt(stageId: string, raw: unknown): StageReceipt | undefined {
  if (raw === null || raw === undefined) return undefined;
  const r = raw as Record<string, unknown>;
  const source = str(r.source);
  if (!source || !(SOURCES as string[]).includes(source)) {
    return fail(
      stageId,
      `has a receipt whose source is \`${String(source)}\` — without provenance the rail cannot ` +
        `tell a chain-read fact from a config-derived one, and would tick both the same`,
    );
  }
  const why = str(r.why) ?? undefined;
  if (source === "unverified" && !why) {
    return fail(stageId, "has an `unverified` receipt with no `why` — could-not-check with no reason");
  }
  const detail: Record<string, string> = {};
  const d = (r.detail ?? {}) as Record<string, unknown>;
  for (const [k, v] of Object.entries(d)) if (typeof v === "string") detail[k] = v;
  return { source: source as ReceiptSource, why, detail };
}

function stage(raw: unknown): Stage {
  const r = (raw ?? {}) as Record<string, unknown>;
  const id = str(r.id) ?? fail("<unnamed>", "has no `id`");
  const label = str(r.label);
  // The label is the machine's words; composing one here from the id would be a second description of one fact.
  if (!label) return fail(id, "has no `label` — the rail renders the machine's own words");
  const authority = str(r.authority);
  if (!authority || !(AUTHORITIES as string[]).includes(authority)) {
    return fail(id, `carries authority \`${String(authority)}\`, which is not one of ${AUTHORITIES.join(" | ")}`);
  }
  return {
    id,
    label,
    status: status(id, r.status),
    authority: authority as StageAuthority,
    receipt: receipt(id, r.receipt),
  };
}

/// Parse one driver-API payload into the wizard's model.
///
/// `current_stage_id` is taken as given rather than derived: the machine owns which stage the user is on, so resume is the
/// same screen as live progress.
export function parseWizardState(payload: unknown): WizardState {
  const p = (payload ?? {}) as Record<string, unknown>;
  const rawStages = p.stages;
  if (!Array.isArray(rawStages)) {
    throw new Error(
      "onboarding wizard: the driver API returned no `stages` array. The rail is data — the UI " +
        "has no fixed stage list to fall back on, by design (W10).",
    );
  }
  // An empty rail means the machine described nothing; the wizard would show a finished-looking page for a setup that has not started.
  if (rawStages.length === 0) {
    throw new Error("onboarding wizard: the driver API returned an EMPTY rail");
  }
  const stages = rawStages.map(stage);

  const activeId = str(p.current_stage_id);
  if (activeId && !stages.some((s) => s.id === activeId)) {
    throw new Error(
      `onboarding wizard: current_stage_id \`${activeId}\` is not in the rail — the machine and ` +
        `its own stage list disagree, and the wizard will not pick a side`,
    );
  }
  // Refused, never defaulted: an absent or malformed `payment_modes` means the machine did not state how the key gets paid for.
  const modes = p.payment_modes;
  if (!Array.isArray(modes) || modes.length === 0) {
    throw new Error(
      "onboarding wizard: the driver API stated no `payment_modes` — the wizard will not guess " +
        "how the credential is paid for",
    );
  }
  const known = ["operator_pays", "user_pays"];
  const unknown = modes.filter((m) => typeof m !== "string" || !known.includes(m));
  if (unknown.length > 0) {
    throw new Error(
      `onboarding wizard: unknown payment mode(s) ${JSON.stringify(unknown)} — a mode this build ` +
        `cannot render must not be silently dropped from the user's options`,
    );
  }

  // Refused, never defaulted: the machine always sends it, and reading an absent flag as "unfinished" would open the wizard
  // over a finished rig.
  if (typeof p.complete !== "boolean") {
    throw new Error(
      "onboarding wizard: the driver API stated no `complete` — the rail's own finished/unfinished " +
        "flag is the machine's to give, and the wizard will not infer it from the stages",
    );
  }

  // Absent and null are both no key (the machine serializes its None as an explicit null). A present value is held to the
  // full 42-character shape and refused otherwise, never repaired or dropped: it is the address the funding stop names.
  const rawOp = p.operator ?? null;
  if (rawOp !== null && (typeof rawOp !== "string" || !/^0x[0-9a-fA-F]{40}$/.test(rawOp))) {
    throw new Error(
      `onboarding wizard: the driver API stated operator \`${String(rawOp)}\`, which is not a ` +
        `full 42-character 0x address — the funding stop will not name a repaired or truncated ` +
        `wallet as the place to send money`,
    );
  }

  // A stage stopping the user to fund the operator, on a rail that does not name the operator, is inconsistent.
  // Same rule as `Rail::validate` and the chat rail.
  if (
    rawOp === null &&
    stages.some((st) => st.id === "operator_ready" && st.status.kind === "waiting")
  ) {
    throw new Error(
      "onboarding wizard: the rail stops the user to fund the operator but names no operator — " +
        "a funding ask with no address is a stop the reader cannot act on",
    );
  }

  // The deposit address: the same shape rule as `operator`, plus the contract's completion rule.
  const rawSafe = p.safe ?? null;
  if (rawSafe !== null && (typeof rawSafe !== "string" || !/^0x[0-9a-fA-F]{40}$/.test(rawSafe))) {
    throw new Error(
      `onboarding wizard: the driver API stated safe \`${String(rawSafe)}\`, which is not a ` +
        `full 42-character 0x address — the completion screen will not name a repaired or ` +
        `truncated address as the place to deposit`,
    );
  }
  if (rawSafe !== null && p.complete !== true) {
    throw new Error(
      "onboarding wizard: the driver API named a safe on a rail that is not complete — the " +
        "deposit address is a completion fact, and naming it early invites funds before the " +
        "Safe is the user's",
    );
  }

  // The recorded plan answer, held to the record boundary's own spellings; a tier outside them was never recorded by any tool.
  const rawTier = p.tier ?? null;
  if (rawTier !== null && !["free", "basic", "pro"].includes(rawTier as string)) {
    throw new Error(
      `onboarding wizard: the driver API stated tier \`${String(rawTier)}\`, which the record ` +
        `boundary would never have accepted — the wizard will not render a plan no tool wrote`,
    );
  }

  // The first-swap line. Absent is legal: this build does not probe swaps, which the completion screen says in its own words.
  // A present value is held to the closed vocabulary, and `unavailable` must carry its cause; blank counts as missing.
  const rawSwap = p.first_swap ?? null;
  let firstSwap: FirstSwap | null = null;
  if (rawSwap !== null) {
    const fs = rawSwap as Record<string, unknown>;
    const state = fs.state;
    if (state !== "available" && state !== "checking" && state !== "unavailable") {
      throw new Error(
        `onboarding wizard: the driver API stated first_swap state \`${String(state)}\`, which ` +
          `is outside the closed vocabulary (available/checking/unavailable) — an unknown state ` +
          `is refused, never smoothed into the neighbour it resembles`,
      );
    }
    if (state === "unavailable") {
      const why = fs.why;
      if (typeof why !== "string" || why.trim() === "") {
        throw new Error(
          "onboarding wizard: first_swap is `unavailable` with no `why` — the reason is the " +
            "whole difference between a retryable fact about the market and a reader concluding " +
            "Orbit is broken",
        );
      }
      firstSwap = { state, why };
    } else {
      firstSwap = { state };
    }
  }

  return {
    stages,
    current_stage_id: activeId,
    payment_modes: modes as PaymentMode[],
    operator: rawOp,
    safe: rawSafe,
    tier: rawTier as Tier | null,
    first_swap: firstSwap,
    // `complete` is the machine's, not `stages.every(done)`: a rail can be complete with skipped stages, and deriving it here
    // would make the UI decide whether a skip counts as finished.
    complete: p.complete,
  };
}
