// The resume pin, both directions. Absence means never-asked on the record side; this checks the form's mount.
//
// - Never-asked re-asks: a `collect_inputs` stage the machine puts the cursor on, in an in-play state, mounts the gather form.
// - Settled stays settled: a `collect_inputs` that is done or explicitly skipped never mounts the form again.
//
// Stages are constructed because `samples.json` carries no `collect_inputs` stage. The seam is `screenFor` (the form mounts
// if and only if it answers "setup"); every status kind is enumerated, so a new kind that neither direction covers fails.

import { describe, expect, it } from "vitest";

import type { Stage, StageStatus } from "./types";
import { screenFor } from "./Wizard";

function collectInputs(status: StageStatus): Stage {
  return { id: "collect_inputs", label: "Your answers", status, authority: "auto" };
}

/// Every status kind, so a vocabulary change fails this file instead of falling into whichever direction it happens to.
const IN_PLAY: StageStatus[] = [
  { kind: "pending" },
  { kind: "active" },
  { kind: "waiting", on: "the signers and threshold", actor: "user" },
];
const SETTLED_OR_NOT_FINE: StageStatus[] = [
  { kind: "done" },
  { kind: "skipped", reason: "an existing Safe already answered this" },
  { kind: "failed", reason: "x", actor: "kit" },
  { kind: "contradicted", receipt_says: "a", chain_says: "b" },
  { kind: "could_not_observe", why: "no provider", actor: "user" },
];

describe("the gather form re-asks the never-asked and only the never-asked", () => {
  it("never-asked re-asks: an in-play collect_inputs mounts the form", () => {
    for (const status of IN_PLAY) {
      expect(screenFor(collectInputs(status)), status.kind).toBe("setup");
    }
  });

  it("settled stays settled: done and skipped never mount the form — and a not-fine state shows its own card, not a re-ask", () => {
    for (const status of SETTLED_OR_NOT_FINE) {
      expect(screenFor(collectInputs(status)), status.kind).not.toBe("setup");
    }
  });

  it("the two directions cover the whole vocabulary", () => {
    const covered = new Set([...IN_PLAY, ...SETTLED_OR_NOT_FINE].map((s) => s.kind));
    // The status union's kinds, written once here; a new kind must be placed in a direction above first.
    const vocabulary = [
      "done",
      "pending",
      "active",
      "waiting",
      "skipped",
      "failed",
      "contradicted",
      "could_not_observe",
    ];
    expect([...covered].sort()).toEqual([...vocabulary].sort());
  });
});
