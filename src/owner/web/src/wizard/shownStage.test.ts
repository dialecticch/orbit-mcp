import { describe, expect, it } from "vitest";
import { screenFor } from "./Wizard";
import { shownIndex, type Stage, type WizardState } from "./types";

// Under a flaky connection Orbit's cursor can rest on a skipped stage (the module is created in the approved setup) while the
// next stage couldn't be checked. A skipped stage has no screen, so the page shows the next stage that still needs something:
// here "Checking who controls your wallet." with Check again, never "This step has no screen yet." and no way forward.
const stage = (id: string, status: Stage["status"]): Stage => ({ id, label: id, status, authority: "auto", receipt: null } as unknown as Stage);
const rail = (current: string, stages: Stage[]): WizardState => ({ current_stage_id: current, stages, complete: false } as unknown as WizardState);
const flaky = [
  stage("safe_deployed", { kind: "done" }),
  stage("module_deployed", { kind: "skipped", reason: "It's created in the setup you approve." }),
  stage("ownership_transferred", { kind: "could_not_observe", why: "the chain could not be read", actor: "kit" }),
  stage("proposer_set", { kind: "could_not_observe", why: "could not reach the tx-service", actor: "kit" }),
] as Stage[];

describe("the stage the page shows", () => {
  it("moves past a skipped cursor to the next stage that isn't finished", () => {
    const s = rail("module_deployed", flaky);
    expect(s.stages[shownIndex(s)].id).toBe("ownership_transferred");
    expect(screenFor(s.stages[shownIndex(s)])).toBe("could-not-observe");
  });
  it("keeps Orbit's cursor when it is not skipped", () => {
    const s = rail("safe_deployed", [stage("safe_deployed", { kind: "could_not_observe", why: "x", actor: "kit" }), ...flaky.slice(1)]);
    expect(shownIndex(s)).toBe(0);
  });
  it("keeps a skipped cursor when nothing after it is left, and no cursor stays none", () => {
    const s = rail("module_deployed", [flaky[0], flaky[1], stage("ownership_transferred", { kind: "done" })]);
    expect(shownIndex(s)).toBe(1);
    expect(shownIndex({ ...s, current_stage_id: null } as WizardState)).toBe(-1);
  });
});
