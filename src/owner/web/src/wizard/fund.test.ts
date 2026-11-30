// The honest wait on the funding screen: the waiting line says what is polled and when it last answered, and the
// stepper's not-fine words name their stage.

import { describe, expect, it } from "vitest";

import { pollLine } from "./StopFund";
import { stepName } from "./Stepper";
import type { Stage } from "./types";

describe("the waiting line states its facts", () => {
  it("before the first rail answer it claims no check — waiting is what is true", () => {
    const line = pollLine(null);
    expect(line).toContain("first balance check");
    expect(line).not.toContain("last answer at");
  });

  it("after a rail answer it names what is re-read and when it last answered", () => {
    const line = pollLine("14:03:22");
    expect(line).toContain("balance check");
    expect(line).toContain("Updates automatically");
    expect(line).toContain("14:03:22");
  });
});

describe("a not-fine step names ITS STAGE, not just its state", () => {
  const stage = (status: Stage["status"]): Stage => ({
    id: "x",
    label: "Create your wallet, controlled by your approval keys",
    status,
    authority: "auto",
  });

  it("every not-fine kind pairs the stage label with the state word", () => {
    const cases: [Stage["status"], string][] = [
      [{ kind: "skipped", reason: "r" }, "Create your wallet, controlled by your approval keys — skipped"],
      [{ kind: "failed", reason: "r", actor: "kit" }, "Create your wallet, controlled by your approval keys — failed"],
      [
        { kind: "could_not_observe", why: "no provider", actor: "user" },
        "Create your wallet, controlled by your approval keys — could not check",
      ],
      [{ kind: "contradicted", receipt_says: "a", chain_says: "b" }, "Create your wallet, controlled by your approval keys — mismatch"],
    ];
    for (const [status, expected] of cases) {
      expect(stepName(stage(status), false)).toBe(expected);
    }
  });

  it("the current step names itself in full", () => {
    expect(stepName(stage({ kind: "active" }), true)).toBe("Create your wallet, controlled by your approval keys");
  });

  it("UPCOMING steps stay silent dots — naming every step is the wall this replaced", () => {
    for (const status of [{ kind: "pending" } as const, { kind: "active" } as const]) {
      expect(stepName(stage(status), false)).toBeNull();
    }
  });

  // `done` is labelled too, so the rail's "n of m done" count matches the labelled steps; upcoming steps stay silent.
  it("a DONE step keeps its name, because the counter is counting it", () => {
    expect(stepName(stage({ kind: "done" }), false)).toBe("Create your wallet, controlled by your approval keys");
  });
});
