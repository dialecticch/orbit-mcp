// Where the page opens: the landing follows the machine's own `complete` flag (never `stages.every(done)`, because a rail can
// be complete with skipped stages). This file reads that fact; it forms no second opinion about it.

import type { Envelope } from "./wizard/envelope";

export type Tab = "ceremonies" | "console" | "wizard";

const TABS: Tab[] = ["ceremonies", "console", "wizard"];

/// Where the machine says Orbit is in its setup. Three-valued on purpose: "could not tell" is neither finished nor unfinished,
/// since an RPC that did not answer says nothing about the rig.
export type Onboarding = "incomplete" | "settled" | "unknown";

/// Read the landing state off one envelope.
///
/// `not_started` is incomplete, not unknown: the machine answered that nothing has been set up on this chain. Everything else is
/// `unknown`: `not_addressable` is a configuration problem and `could_not_observe` a visibility problem.
///
/// `configuredSafes` is how many Safes Orbit lists (`null` when that list could not be read). A workspace with no Safe has
/// nothing to manage, so "unknown because nothing is configured yet" is incomplete: the setup wizard is where that reader belongs.
export function onboardingFrom(env: Envelope | null, configuredSafes: number | null = null): Onboarding {
  if (configuredSafes === 0 && !(env?.outcome === "rail" && env.rail.complete)) return "incomplete";
  if (!env) return "unknown";
  if (env.outcome === "rail") {
    if (env.rail.complete) return "settled";
    // Open only because stages couldn't be read (a Safe-service hiccup) is uncertain, not unfinished.
    const open = env.rail.stages.filter(s => s.status.kind !== "done" && s.status.kind !== "skipped");
    return open.length > 0 && open.every(s => s.status.kind === "could_not_observe") ? "unknown" : "incomplete";
  }
  if (env.outcome === "not_started") return "incomplete";
  return "unknown";
}

/// How many real Safes Orbit lists (a placeholder with a zero address is not a Safe), or `null` when the list could not be read.
export function configuredSafeCount(safes: { safe: string }[] | null): number | null {
  return safes ? safes.filter((s) => !/^0x0{40}$/i.test(s.safe)).length : null;
}

/// The only wallets Orbit lists are ones it can't confirm as the user's. The page then opens on Overview, which says so: a first
/// setup beside such a wallet starts only from a link that asks for setup.
export function onlyUnconfirmedSafes(safes: { safe: string; ownership_not_confirmed?: boolean }[] | null): boolean {
  const real = (safes ?? []).filter((s) => !/^0x0{40}$/i.test(s.safe));
  return real.length > 0 && real.every((s) => s.ownership_not_confirmed === true);
}

/// Which tab opens.
///
/// `?tab=` wins in both directions: it is how someone gets back to the ceremonies page mid-setup, and how a probe reaches the
/// wizard on a finished rig. An unrecognised value is ignored rather than treated as an error.
///
// Management shows readiness and read failures without inferring completion.
export function initialTab(requested: string | null, onboarding: Onboarding): Tab {
  const aliases: Record<string, Tab> = { setup: "wizard", manage: "console", approvals: "ceremonies" };
  if (requested && Object.prototype.hasOwnProperty.call(aliases, requested)) return aliases[requested];
  if (requested && (TABS as string[]).includes(requested)) return requested as Tab;
  return onboarding === "incomplete" ? "wizard" : "console";
}
