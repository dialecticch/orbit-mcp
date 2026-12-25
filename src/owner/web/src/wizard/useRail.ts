import { useEffect, useRef, useState } from "react";
import { fetchRail, type Envelope } from "./envelope";
import type { Stage, WizardState } from "./types";
import { nextPollMs } from "./holdUnread";

/** Keep the presentation at package preparation during a service outage.
 * The unknown stage remains unknown; callers must keep actions disabled. */
export function stableServiceStage(previous: WizardState | null, fresh: WizardState): WizardState {
  // Any earlier stage that comes back unreadable (could_not_observe) never takes the screen from a later stage the page was
  // already on, for the same operator; the check carries on in the background. A stage that is really open again (pending,
  // waiting, failed) is never hidden.
  const current = fresh.stages.find(s => s.id === fresh.current_stage_id);
  if (current?.status.kind === "could_not_observe"
      && previous?.operator === fresh.operator && previous.current_stage_id
      && fresh.stages.some(s => s.id === previous.current_stage_id)
      && (previous.current_stage_id.startsWith("batch")
        || fresh.stages.findIndex(s => s.id === previous.current_stage_id) > fresh.stages.findIndex(s => s.id === fresh.current_stage_id))) {
    return { ...fresh, current_stage_id: previous.current_stage_id };
  }
  return fresh;
}

/** The module is created inside the setup the user approves, so a pending module is covered by Approve. An older server
 *  reports it pending (and current); the page lists it as skipped and moves the current stage to the next one still open.
 *  Done, failed or unreadable modules are never rewritten. */
export const MODULE_IN_APPROVE = "It’s created in the setup you approve.";
export function moduleCoveredByApprove(state: WizardState): WizardState {
  const at = state.stages.findIndex(s => s.id === "module_deployed");
  if (at < 0 || state.stages[at].status.kind !== "pending") return state;
  const stages = state.stages.map((s, i) => i === at ? { ...s, status: { kind: "skipped", reason: MODULE_IN_APPROVE } as Stage["status"] } : s);
  if (state.current_stage_id !== "module_deployed") return { ...state, stages };
  const next = stages.find((s, i) => i > at && !["done", "skipped"].includes(s.status.kind));
  return { ...state, stages, current_stage_id: next?.id ?? state.current_stage_id };
}

/** How long a read that follows a good one may fail before the page says so. */
export const SETTLE_MS = 20000;
/** Re-read sooner while settling, so the expected short gap closes quickly. */
export const SETTLE_POLL_MS = 1500;

/** The wait before the next rail read. `unobservedInARow` counts answers in a row that could not check (no rail, or a
 *  current stage Orbit could not observe). Right after a good read one quick retry closes the expected short gap; every
 *  further could-not-check answer doubles the wait up to a minute, so a refused read is never repeated in a burst. */
export function railPollMs(settling: boolean, unobservedInARow: number): number {
  if (!settling) return nextPollMs(5000, unobservedInARow);
  return unobservedInARow <= 1 ? SETTLE_POLL_MS : nextPollMs(5000, unobservedInARow - 1);
}

/**
 * Some reads are expected to fail for a moment right after a step lands (after the Safe deploys the page still asks about the
 * network alone until it picks up the new Safe; right after a batch executes the next read can briefly miss). A could-not-check
 * answer that follows a good read is held quietly for SETTLE_MS: the last screen stays, disabled, and the card appears only if
 * the gap outlasts the window. Returns when the current gap started, or null when there is nothing to hold.
 */
export function settlingSince(
  previous: { env: Envelope; rail: WizardState | null; unobservedSince: number | null } | null,
  env: Envelope,
  now: number,
): number | null {
  if (env.outcome !== "could_not_observe" || !previous?.rail) return null;
  if (previous.env.outcome === "rail") return now;
  return previous.env.outcome === "could_not_observe" ? previous.unobservedSince : null;
}

/** How often in a row Orbit's answer may change while it contradicts the saved progress before it is shown anyway. */
export const DOUBT_READS = 3;
/** The contradiction the answer's current step carries, in Orbit's own words; null when it carries none. */
export function contradictionOf(env: Envelope): string | null {
  if (env.outcome !== "rail") return null;
  const st = env.rail.stages.find(s => s.id === env.rail.current_stage_id);
  return st?.status.kind === "contradicted" ? JSON.stringify([st.id, st.status.receipt_says, st.status.chain_says]) : null;
}

export function useRail(chain: string, token: string, enabled = true, reader?: (signal:AbortSignal)=>Promise<Envelope>, bindingKey = "") {
  const scope = `${chain}:${token}:${bindingKey}`;
  type Answer = {
    scope: string; env: Envelope; rail: WizardState | null; lastSeen: string | null;
    unobservedSince: number | null; settling: boolean;
    /** The contradiction read last, and how many reads in a row carried one. */
    contradiction: string | null; contradictions: number; doubted: boolean;
  };
  const [answer, setAnswer] = useState<Answer | null>(null);
  const latest = useRef<Answer | null>(null);
  const poll = useRef<{ checkNow: () => void } | null>(null);
  const [paused, setPaused] = useState(false);
  const [checking, setChecking] = useState(false);

  useEffect(() => {
    if (paused || !enabled) return;
    let alive = true;
    let timer: ReturnType<typeof setTimeout>;
    let controller: AbortController;
    let unobserved = 0, open = false, again = false;
    const tick = async () => {
      clearTimeout(timer);
      open = true; again = false;
      controller = new AbortController();
      const deadline = setTimeout(() => controller.abort(), 15000);
      setChecking(true);
      const env = reader ? await reader(controller.signal) : await fetchRail(chain, token, controller.signal);
      clearTimeout(deadline);
      open = false;
      if (!alive) return;
      const now = Date.now();
      const previous = latest.current;
      const same = previous?.scope === scope ? previous : null;
      const unobservedSince = settlingSince(same, env, now);
      const settling = unobservedSince !== null && now - unobservedSince < SETTLE_MS;
      // One read can catch a step while it lands and see its two halves apart. Only a second read in a row that says the same
      // counts; until then the last progress stays and nothing is offered.
      const contradiction = contradictionOf(env);
      const contradictions = contradiction ? (same?.contradictions ?? 0) + 1 : 0;
      const doubted = !!contradiction && contradiction !== same?.contradiction && contradictions < DOUBT_READS;
      const next = {
        scope, env, unobservedSince, settling, contradiction, contradictions, doubted,
        rail: doubted ? same?.rail ?? null : env.outcome === "rail" ? stableServiceStage(same?.rail ?? null, moduleCoveredByApprove(env.rail)) : same?.rail ?? null,
        lastSeen: env.outcome === "rail" ? new Date().toLocaleTimeString() : same?.lastSeen ?? null,
      };
      const freshCurrent = env.outcome === "rail" ? env.rail.stages.find(s => s.id === env.rail.current_stage_id) : undefined;
      const couldNotCheck = env.outcome === "could_not_observe" || env.outcome === "unreachable" || freshCurrent?.status.kind === "could_not_observe";
      unobserved = couldNotCheck ? unobserved + 1 : 0;
      latest.current = next;
      setAnswer(next);
      setChecking(false);
      // Asked for meanwhile (something was just done, or a press): one more read, right now.
      if (again) { unobserved = 0; void tick(); return; }
      // Schedule after completion: a slow RPC must not create overlapping reads.
      timer = setTimeout(() => void tick(), doubted ? SETTLE_POLL_MS : railPollMs(settling, unobserved));
    };
    // A read that is still open is never cut for the next one: on a poor connection none would ever answer.
    const mine = poll.current = { checkNow() { if (open) again = true; else { unobserved = 0; void tick(); } } };
    void tick();
    return () => {
      alive = false;
      if (poll.current === mine) poll.current = null;
      clearTimeout(timer);
      controller?.abort();
    };
  }, [chain, token, scope, paused, enabled, reader]);

  const current = answer?.scope === scope ? answer : null;
  return {
    env: current?.env ?? null,
    rail: current?.rail ?? null,
    lastSeen: current?.lastSeen ?? null,
    /** A could-not-check answer inside the expected short gap: show no card yet. */
    settling: current?.settling ?? false,
    /** The last answer contradicted the saved progress and no second one has confirmed it: `rail` is still the one before. */
    doubted: current?.doubted ?? false,
    checking, paused, setPaused,
    recheck: () => poll.current?.checkNow(),
  };
}
