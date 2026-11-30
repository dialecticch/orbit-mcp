// What the key stop offers, as a pure decision. Its own module because the component imports the console API, which
// touches `location` at load; the routing gate and the walk both read this.

import type { Stage } from "./types";

/// The actions this stop offers, as ids. One producer, so the screen cannot
/// render an action this does not know about and a walk cannot report an offer
/// the screen does not make. Empty means a dead end.
export function keystoreStopActions(st: Stage, operator: string | null): string[] {
  if (st.id !== "operator_ready") return [];
  // A key that already exists is not created twice; this screen has nothing to offer.
  if (operator !== null) return [];
  if (st.status.kind === "done") return [];
  return ["create-operator-keystore"];
}
