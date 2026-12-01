import { describe, expect, it } from "vitest";
import { stableServiceStage } from "./useRail";
import type { WizardState, Stage } from "./types";
const stage = (id: string, status: Stage["status"]): Stage => ({id, label:id, status, authority:"auto"});
const state = (current: string, proposer: Stage["status"]): WizardState => ({
  current_stage_id:current, stages:[stage("proposer_set",proposer),stage("batch_proposed",{kind:"pending"})],
  complete:false, operator:"0x11", safe:null, tier:"free", first_swap:null, payment_modes:["operator_pays"],
});
it("keeps package presentation through unknown reads without granting readiness", () => {
  const ready = state("batch_proposed",{kind:"done"});
  const unknown = state("proposer_set",{kind:"could_not_observe",why:"HTTP 429",actor:"curator"});
  const held = stableServiceStage(ready, unknown);
  expect(held.current_stage_id).toBe("batch_proposed");
  expect(held.stages[0].status.kind).toBe("could_not_observe");
  expect(stableServiceStage(held,unknown).current_stage_id).toBe("batch_proposed");
  expect(stableServiceStage(null,unknown).current_stage_id).toBe("proposer_set");
  expect(stableServiceStage(held,state("proposer_set",{kind:"waiting",actor:"user",on:"Add proposer"})).current_stage_id).toBe("proposer_set");
  expect(stableServiceStage(held,ready)).toEqual(ready);
});

// At the limits step a flapping proposer check does not send the page back to the proposer screen or replay "Your Orbit wallet is ready." on every good read. Any stage after the proposer holds.
const rail = (current: string, proposer: Stage["status"], operator = "0x11"): WizardState => ({
  current_stage_id:current, stages:[stage("safe_deployed",{kind:"done"}),stage("proposer_set",proposer),stage("ownership_transferred",{kind:"done"}),stage("mandate_signed",{kind:"waiting",actor:"user",on:"sign"}),stage("batch_proposed",{kind:"pending"})],
  complete:false, operator, safe:null, tier:"free", first_swap:null, payment_modes:["operator_pays"],
});
it("holds the limits step, or any stage after the proposer, through an unknown proposer read", () => {
  const unknown = rail("proposer_set",{kind:"could_not_observe",why:"HTTP 429",actor:"curator"});
  expect(stableServiceStage(rail("mandate_signed",{kind:"done"}), unknown).current_stage_id).toBe("mandate_signed");
  expect(stableServiceStage(rail("ownership_transferred",{kind:"done"}), unknown).current_stage_id).toBe("ownership_transferred");
  // Never a stage before the proposer, nor another operator's.
  expect(stableServiceStage(rail("safe_deployed",{kind:"pending"}), unknown).current_stage_id).toBe("proposer_set");
  expect(stableServiceStage(rail("mandate_signed",{kind:"done"},"0x22"), unknown).current_stage_id).toBe("proposer_set");
});

// The module is created inside the setup the user approves; an older server reports it pending and current there. The page
// treats it as covered by Approve: listed as skipped, and current moves past it.
import { moduleCoveredByApprove } from "./useRail";
it("moves past a pending module, as covered by Approve", () => {
  const r = (current: string, module: Stage["status"]): WizardState => ({
    current_stage_id: current, stages: [stage("safe_deployed",{kind:"done"}),stage("module_deployed",module),stage("proposer_set",{kind:"pending"}),stage("ownership_transferred",{kind:"pending"})],
    complete:false, operator:"0x11", safe:null, tier:"free", first_swap:null, payment_modes:["operator_pays"],
  });
  const moved = moduleCoveredByApprove(r("module_deployed",{kind:"pending"}));
  expect(moved.current_stage_id).toBe("proposer_set");
  expect(moved.stages[1].status).toEqual({kind:"skipped",reason:"It’s created in the setup you approve."});
  // Elsewhere in the rail it's skipped too, and the current stage stays.
  const later = moduleCoveredByApprove(r("proposer_set",{kind:"pending"}));
  expect(later.current_stage_id).toBe("proposer_set");
  expect(later.stages[1].status.kind).toBe("skipped");
  // A module that is done, failed or unreadable is never rewritten.
  for (const kind of ["done","failed","could_not_observe"] as const) {
    const st = { kind, reason: "x", why: "x", actor: "chain" } as unknown as Stage["status"];
    expect(moduleCoveredByApprove(r("module_deployed",st))).toEqual(r("module_deployed",st));
  }
});

// In add-network, an unreadable ownership check does not move the current stage back: any earlier stage that can't be read
// holds the later screen; the check stays in the background.
it("holds a later stage through any earlier stage that can't be read", () => {
  const r = (current: string, owner: Stage["status"]): WizardState => ({
    current_stage_id: current, stages: [stage("proposer_set",{kind:"done"}),stage("ownership_transferred",owner),stage("mandate_signed",{kind:"waiting",actor:"user",on:"sign"}),stage("batch_proposed",{kind:"pending"})],
    complete:false, operator:"0x11", safe:null, tier:"free", first_swap:null, payment_modes:["operator_pays"],
  });
  const flap = r("ownership_transferred",{kind:"could_not_observe",why:"read failed",actor:"curator"});
  expect(stableServiceStage(r("mandate_signed",{kind:"done"}), flap).current_stage_id).toBe("mandate_signed");
  expect(stableServiceStage(r("batch_proposed",{kind:"done"}), flap).current_stage_id).toBe("batch_proposed");
  // A real step back (the stage is open, not unreadable) is never hidden.
  expect(stableServiceStage(r("mandate_signed",{kind:"done"}), r("ownership_transferred",{kind:"pending"})).current_stage_id).toBe("ownership_transferred");
});

// a check that could not observe a stage ("too many requests") was retried every 1.5 s while settling and every
// 5 s after, which repeated the same burst of reads. One quick retry right after a good read stays (a step that just landed),
// then each further could-not-check answer doubles the wait up to a minute.
import { railPollMs } from "./useRail";
describe("the rail's next read", () => {
  it("is at the normal pace after a readable answer", () => {
    expect(railPollMs(false, 0)).toBe(5000);
  });
  it("retries once quickly right after a good read, then backs off", () => {
    expect([1, 2, 3, 4, 5].map(n => railPollMs(true, n))).toEqual([1500, 10_000, 20_000, 40_000, 60_000]);
    expect([1, 2, 6].map(n => railPollMs(false, n))).toEqual([10_000, 20_000, 60_000]);
  });
});
