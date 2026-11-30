// Entry/resume and welcome: a returning user is never shown a start screen, and a fresh user is never dropped mid-rail. Both
// directions are tested, because either alone is satisfied by a constant.

import { describe, expect, it } from "vitest";

import { isFresh, landingFrom } from "./Welcome";
import type { Stage, WizardState } from "./types";

function stage(id: string, kind: Stage["status"]["kind"]): Stage {
  const status =
    kind === "done"
      ? { kind: "done" as const, receipt: null }
      : kind === "skipped"
        ? { kind: "skipped" as const, why: "x402 disabled", actor: "machine" as const }
        : { kind: kind as "pending" | "active" };
  return { id, label: id, status, authority: "machine" } as unknown as Stage;
}

function state(stages: Stage[], current: string | null): WizardState {
  return { stages, current_stage_id: current, complete: false } as unknown as WizardState;
}

describe("entry vs resume", () => {
  it("a rail with nothing behind the user is FRESH", () => {
    const s = state([stage("routing", "pending"), stage("collect_inputs", "pending")], "routing");
    expect(isFresh(s)).toBe(true);
  });

  it("a rail with a completed stage is NOT fresh — the welcome must not reappear", () => {
    const s = state([stage("routing", "done"), stage("collect_inputs", "active")], "collect_inputs");
    expect(isFresh(s)).toBe(false);
  });

  it("a SKIPPED stage counts as behind the user, not as nothing", () => {
    // The machine puts the distinction on the wire: a stage that could not run is settled, not pending. Treating it as fresh would
    // replay a decision the machine already made.
    const s = state([stage("key_mint", "skipped"), stage("mandate", "active")], "mandate");
    expect(isFresh(s)).toBe(false);
  });

  it("an empty rail is fresh rather than throwing", () => {
    expect(isFresh(state([], null))).toBe(true);
  });
});

describe("the landing is captured from a RAIL, not from mount", () => {
  // `useState`'s initializer runs once, before any envelope has arrived; a first poll that is not a rail (`could_not_observe` is
  // an ordinary transient) must not capture `null` permanently. This pins that the landing decision needs a rail.
  it("a null state yields no landing — there is nothing to land on yet", () => {
    expect(landingFrom(null)).toBeNull();
  });

  it("the first rail with work behind it decides the landing", () => {
    const s = state([stage("routing", "done"), stage("collect_inputs", "active")], "collect_inputs");
    expect(landingFrom(s)).toEqual({ at: "collect_inputs" });
  });

  it("a fresh first rail lands nowhere — Welcome owns that screen", () => {
    const s = state([stage("routing", "pending")], "routing");
    expect(landingFrom(s)).toEqual({ at: null });
  });
});

describe("the completion card never guesses the deposit address", () => {
  it("with no safe field on the wire, the address is null and the note points at real sources", async () => {
    const { depositLine } = await import("./Complete");
    const state = {
      stages: [],
      current_stage_id: null,
      payment_modes: ["operator_pays"],
      operator: null,
      complete: true,
      safe: null,
      tier: null,
      first_swap: null,
    } as import("./types").WizardState;
    const d = depositLine(state);
    // A null address is the honest value until the rail carries a structured safe field; a mined or guessed address here would be
    // a confident wrong claim.
    expect(d.address).toBeNull();
    expect(d.note).toContain("wallet itself");
  });
});
