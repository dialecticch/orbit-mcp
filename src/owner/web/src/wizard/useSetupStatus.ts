import type {SafeScope} from '../console/ownerNavigation';
import {statusMatchesScope} from './setupIntegration';
import { useEffect, useRef, useState } from "react";
import { statusArgs } from "./statusSource";
export { statusArgs, StatusSource } from "./statusSource";
import type { OnboardingStatus } from "../api";

export async function readSetupStatus(chain: string, token: string, signal: AbortSignal, exactScope?:SafeScope, sourceSafe?: string): Promise<OnboardingStatus> {
  const response = await fetch("/api/console/get_onboarding_status", {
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

export interface StatusRead { data: OnboardingStatus | null; error: string | null; checking: boolean }

/**
 * Poll after each response. "Check again" never aborts a read in flight, so a slow status read still finishes while the user
 * keeps pressing.
 */
export function statusPoller(read: (signal: AbortSignal) => Promise<OnboardingStatus>, report: (r: StatusRead) => void, pollMs = 5000, deadlineMs = 30000) {
  let alive = false, inFlight = false;
  let last: StatusRead = { data: null, error: null, checking: false };
  let timer: ReturnType<typeof setTimeout> | undefined;
  let controller: AbortController | undefined;
  const emit = (r: StatusRead) => { last = r; report(r); };
  const tick = async () => {
    clearTimeout(timer);
    inFlight = true;
    emit({ ...last, checking: true });
    const c = controller = new AbortController();
    // Completion includes bounded chain and watchdog verification after the
    // basic status reads; allow the backend's 15-second completion budget.
    const deadline = setTimeout(() => c.abort(), deadlineMs);
    try {
      const data = await read(c.signal);
      if (alive) emit({ data, error: null, checking: false });
    } catch (error) {
      // The last good answer stays; the error rides beside it.
      if (alive) emit({ data: last.data, checking: false, error: c.signal.aborted
        ? "Setup status did not answer within 30 seconds. Check Orbit’s network connection and try again."
        : (error as Error).message });
    } finally {
      clearTimeout(deadline);
      inFlight = false;
      if (alive) timer = setTimeout(() => void tick(), pollMs);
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
  return read?.scope === scope ? read : { data: null, error: null, checking: false };
}
