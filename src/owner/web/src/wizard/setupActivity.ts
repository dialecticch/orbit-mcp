import { useSyncExternalStore } from "react";
// Whether a setup request is running or unconfirmed right now. The wizard sets it; the shell and the Change RPC control read it,
// so leaving is confirmed and the endpoint cannot change under a running request.
let busy = false;
const listeners = new Set<() => void>();
export function setSetupBusy(value: boolean): void { if (busy === value) return; busy = value; for (const l of listeners) l(); }
export function isSetupBusy(): boolean { return busy; }
export function useSetupBusy(): boolean {
  return useSyncExternalStore(l => { listeners.add(l); return () => { listeners.delete(l); }; }, () => busy, () => false);
}
