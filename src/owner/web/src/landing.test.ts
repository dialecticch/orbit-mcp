// Where the page opens, tested in both directions because either alone is satisfied by a constant: a setup in progress opens
// the wizard, but a finished rig does not want a setup wizard first, and a failed RPC is not evidence about how far along
// anything is.

import { describe, expect, it } from "vitest";

import { initialTab, onboardingFrom } from "./landing";
import type { Envelope } from "./wizard/envelope";

function rail(complete: boolean): Envelope {
  return {
    outcome: "rail",
    chain: "base",
    rail: {
      stages: [{ id: "routing", label: "Routing", status: { kind: "active" }, authority: "auto" }],
      current_stage_id: "routing",
      payment_modes: ["operator_pays"],
      operator: null,
      complete,
      safe: null,
      tier: null,
      first_swap: null,
    },
  };
}

describe("the landing state is read off the machine's answer", () => {
  it("an unfinished rail is INCOMPLETE", () => {
    expect(onboardingFrom(rail(false))).toBe("incomplete");
  });

  it("a finished rail is SETTLED — `complete` is the machine's flag, not a stage count", () => {
    // The rail above has a single non-done stage. Reading `stages.every(done)` would answer "incomplete" here, which the driver
    // contract forbids: a rail can be complete with stages that never ran.
    expect(onboardingFrom(rail(true))).toBe("settled");
  });

  it("`not_started` is INCOMPLETE, not unknown — the machine answered", () => {
    expect(
      onboardingFrom({ outcome: "not_started", chain: "base", why: "nothing here yet" }),
    ).toBe("incomplete");
  });

  it("a chain that could not be read tells us NOTHING about the setup", () => {
    // Not "incomplete": an RPC that did not answer is not evidence that the setup is unfinished.
    expect(
      onboardingFrom({
        outcome: "could_not_observe",
        chain: "base",
        why: "rpc timeout",
        actor: "kit",
      }),
    ).toBe("unknown");
    expect(
      onboardingFrom({
        outcome: "not_addressable",
        chain: "solana",
        why: "not configured",
        actor: "user",
      }),
    ).toBe("unknown");
  });

  it("no answer at all is unknown", () => {
    // The boot read's deadline resolves to `null`. It must not be readable as
    // either verdict.
    expect(onboardingFrom(null)).toBe("unknown");
  });
});

describe("which tab opens", () => {
  it("an unfinished setup lands in the wizard", () => {
    expect(initialTab(null, "incomplete")).toBe("wizard");
  });

  it("a finished setup lands in management", () => {
    expect(initialTab(null, "settled")).toBe("console");
  });

  it("an unknown setup opens management without claiming readiness", () => {
    expect(initialTab(null, "unknown")).toBe("console");
  });

  it("`?tab=` overrides in BOTH directions", () => {
    // One direction alone would be satisfied by ignoring the parameter in the
    // case that happens to agree with the default.
    expect(initialTab("ceremonies", "incomplete")).toBe("ceremonies");
    expect(initialTab("wizard", "settled")).toBe("wizard");
    expect(initialTab("console", "incomplete")).toBe("console");
    expect(initialTab("approvals", "incomplete")).toBe("ceremonies");
    expect(initialTab("manage", "incomplete")).toBe("console");
    expect(initialTab("setup", "settled")).toBe("wizard");
  });

  it("an unrecognised `?tab=` falls back rather than failing", () => {
    // The page still has to open on something; a typo in a URL is not a reason to show nobody anything.
    expect(initialTab("nonsense", "incomplete")).toBe("wizard");
    expect(initialTab("", "settled")).toBe("console");
  });
});
