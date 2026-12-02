import type { OnboardingStatus } from "../api";

/** The slowest automatic refresh after reads that failed or could not determine a fact. */
export const MAX_POLL_MS = 60_000;

/** The wait before the next automatic read: the normal pace after a clean read, doubled for each read in a row that failed or
 *  came back with a fact Orbit could not determine, up to a minute. A refused read ("too many requests") is never repeated at
 *  full speed. */
export function nextPollMs(pollMs: number, failuresInARow: number): number {
  return Math.min(pollMs * 2 ** Math.max(0, failuresInARow), MAX_POLL_MS);
}

type Prereqs = NonNullable<OnboardingStatus["batch_prerequisites"]>;

/**
 * A status read can come back with some facts Orbit could not determine (a chain read was refused): null for
 * `execution_confirmed`, `first_setup_complete` and the limits flags, `unknown` for the handoff and a stage, no balance for the agent's gas. "Could not
 * determine" is never "not done", so each such fact keeps the value the previous read of the same Safe and network
 * reported. `held` says the answer carries a kept fact; the page shows the step it was on and that it is checking.
 * A real answer always wins, including one that goes back.
 */
export function holdUnreadFacts(previous: OnboardingStatus | null, fresh: OnboardingStatus): { status: OnboardingStatus; held: boolean } {
  const before = previous?.batch_prerequisites, now = fresh.batch_prerequisites;
  if (!previous || previous.safe !== fresh.safe || (before && now && (before.machine !== now.machine || before.chain !== now.chain))) {
    return { status: fresh, held: false };
  }
  let held = false;
  let prereqs: Prereqs | undefined = now;
  if (before && now) {
    const kept: Partial<Prereqs> = {};
    if (now.execution_confirmed === null && typeof before.execution_confirmed === "boolean") {
      // `local_root_active` is computed from the same unread check, so it comes back false with it; keep it alongside.
      kept.execution_confirmed = before.execution_confirmed;
      if (typeof before.local_root_active === "boolean") kept.local_root_active = before.local_root_active;
    }
    if (now.first_setup_complete === null && typeof before.first_setup_complete === "boolean") kept.first_setup_complete = before.first_setup_complete;
    if (now.handoff?.state === "unknown" && before.handoff && before.handoff.state !== "unknown") kept.handoff = before.handoff;
    if (now.mandate && before.mandate) {
      const m = { ...now.mandate };
      let changed = false;
      for (const k of ["drafted", "pending_proposal", "answers_needed"] as const) {
        if (m[k] === null && typeof before.mandate[k] === "boolean") { m[k] = before.mandate[k]; changed = true; }
      }
      if (changed) kept.mandate = m;
    }
    if (Object.keys(kept).length) { held = true; prereqs = { ...now, ...kept }; }
  }
  let stages = fresh.stages;
  if (fresh.stages && previous.stages) {
    const known = new Map(previous.stages.filter(s => s.state !== "unknown").map(s => [s.stage, s]));
    const merged = fresh.stages.map(s => (s.state === "unknown" && known.has(s.stage) ? known.get(s.stage)! : s));
    if (merged.some((s, i) => s !== fresh.stages![i])) { held = true; stages = merged; }
  }
  // The gas Orbit read on the agent's wallet: a read without a balance (the network refused the check) keeps the last
  // balance read for the same network, so the page doesn't flip between "funded" and "checking".
  type Gas = { chain?: string; asset?: string; balance_wei?: string | null };
  const gasBefore = (previous as { operator_funding?: Gas }).operator_funding;
  const gasNow = (fresh as { operator_funding?: Gas }).operator_funding;
  const readGas = (g?: Gas) => !!g && typeof g.balance_wei === "string" && /^\d+$/.test(g.balance_wei);
  let gas: Gas | undefined;
  if (!readGas(gasNow) && readGas(gasBefore) && (!gasNow?.chain || gasNow.chain === gasBefore!.chain)) { gas = gasBefore; held = true; }
  if (!held) return { status: fresh, held: false };
  return { status: { ...fresh, ...(prereqs ? { batch_prerequisites: prereqs } : {}), ...(stages ? { stages } : {}), ...(gas ? { operator_funding: gas } : {}) } as OnboardingStatus, held: true };
}
