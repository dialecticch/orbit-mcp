import {callOrbit} from '../transport';
import type {SafeScope} from '../console/ownerNavigation';
import {statusMatchesScope} from './setupIntegration';
import { useEffect, useRef, useState } from "react";
import { statusArgs } from "./statusSource";
export { statusArgs, StatusSource } from "./statusSource";
import type { OnboardingStatus } from "../api";
import { holdUnreadFacts, nextPollMs } from "./holdUnread";

export async function readSetupStatus(chain: string, token: string, signal: AbortSignal, exactScope?:SafeScope, sourceSafe?: string): Promise<OnboardingStatus> {
  const response = await callOrbit("/api/console/get_onboarding_status", {
    method: "POST", signal,
    headers: { Authorization: `Bearer ${token}`, "Content-Type": "application/json" },
    body: JSON.stringify(statusArgs(chain, exactScope, sourceSafe)),
  });
  const body = await response.json();
  if (!response.ok) throw new Error(body.error || body.explanation || `HTTP ${response.status}`);
  if (typeof body.recovery_backup?.required !== "boolean" || typeof body.recovery_backup?.saved_by_user !== "boolean") {
    throw new Error("Orbit did not return recovery backup status. Check setup status again before continuing.");
  }
  if(exactScope&&!statusMatchesScope(body,exactScope))throw new Error("Setup status belongs to another wallet or chain. Recheck the selected destination.");
  return body;
}

export interface StatusRead { data: OnboardingStatus | null; error: string | null; checking: boolean;
  /** The answer keeps a fact Orbit could not determine this time from the last read; the page says it is checking. */
  held?: boolean;
  /** When the read behind `data` began (ms); only a read that answered sets it, so a failed one never counts as new facts. */
  startedAt?: number }

/**
 * Poll after each response. A read that failed, or that kept a fact Orbit could not determine, makes the next automatic read
 * wait longer (nextPollMs); a clean read brings the normal pace back. "Check again" never aborts a read in flight, so a slow status read still finishes while the user
 * keeps pressing.
 */
export function statusPoller(read: (signal: AbortSignal) => Promise<OnboardingStatus>, report: (r: StatusRead) => void, pollMs = 5000, deadlineMs = 30000) {
  let alive = false, inFlight = false, failures = 0;
  let last: StatusRead = { data: null, error: null, checking: false };
  let timer: ReturnType<typeof setTimeout> | undefined;
  let controller: AbortController | undefined;
  const emit = (r: StatusRead) => { last = r; report(r); };
  const tick = async () => {
    clearTimeout(timer);
    inFlight = true;
    const startedAt = Date.now();
    emit({ ...last, checking: true });
    const c = controller = new AbortController();
    // Completion includes bounded chain and watchdog verification after the
    // basic status reads; allow the backend's 15-second completion budget.
    const deadline = setTimeout(() => c.abort(), deadlineMs);
    try {
      const { status: data, held } = holdUnreadFacts(last.data, await read(c.signal));
      failures = held ? failures + 1 : 0;
      if (alive) emit(held ? { data, error: null, checking: false, held, startedAt } : { data, error: null, checking: false, startedAt });
    } catch (error) {
      failures++;
      // The last good answer stays; the error rides beside it.
      if (alive) emit({ data: last.data, ...(last.held ? { held: true } : {}), ...(last.startedAt ? { startedAt: last.startedAt } : {}), checking: false, error: c.signal.aborted
        ? "Setup status did not answer within 30 seconds. Check Orbit’s network connection and try again."
        : (error as Error).message });
    } finally {
      clearTimeout(deadline);
      inFlight = false;
      if (alive) timer = setTimeout(() => void tick(), nextPollMs(pollMs, failures));
    }
  };
  return {
    start() { alive = true; void tick(); },
    checkNow() { if (alive && !inFlight) void tick(); },
    stop() { alive = false; clearTimeout(timer); controller?.abort(); },
  };
}

export function useSetupStatus(chain: string, token: string, enabled: boolean, revision: number, exactScope?:SafeScope, sourceSafe?: string) {
  const scope = `${chain}:${token}:${exactScope?.safe??""}:${exactScope?.address??""}:${sourceSafe??""}`;
  const [read, setRead] = useState<({ scope: string } & StatusRead) | null>(null);
  const poller = useRef<ReturnType<typeof statusPoller> | null>(null);
  useEffect(() => {
    if (!enabled) return;
    const p = statusPoller(signal => readSetupStatus(chain, token, signal, exactScope, sourceSafe), r => setRead({ scope, ...r }));
    poller.current = p;
    p.start();
    return () => { p.stop(); if (poller.current === p) poller.current = null; };
  }, [chain, token, enabled, scope]); // eslint-disable-line react-hooks/exhaustive-deps
  // A recheck reads now, unless a read is already on its way.
  const first = useRef(true);
  useEffect(() => { if (first.current) { first.current = false; return; } poller.current?.checkNow(); }, [revision]);
  const none: StatusRead = { data: null, error: null, checking: false };
  return read?.scope === scope ? read : none;
}
