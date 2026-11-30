// The signing sitting's ledger: what an owner still owes, derived from the rail, never the literal "two". An adopted Safe's rail
// is shorter, a proposer-enable signature can join the list, and a skipped ceremony is not a signature anyone owes.

import { describe, expect, it } from "vitest";

import { signatureLedger, sittingHeadline } from "./Signing";
import type { Stage, StageAuthority, StageStatus } from "./types";

const stage = (
  id: string,
  status: StageStatus,
  authority: StageAuthority = "needs_owner_signature",
): Stage => ({ id, label: id.replace(/_/g, " "), status, authority });

describe("signatureLedger derives the sitting from the rail", () => {
  it("collects sign stages in rail order, ticking done and marking current", () => {
    const rail = [
      stage("safe_deployed", { kind: "done" }, "auto"),
      stage("mandate_signed", { kind: "done" }),
      stage("batch_executed", { kind: "waiting", on: "sign in the Safe app", actor: "user" }),
    ];
    const ledger = signatureLedger(rail, "batch_executed");
    expect(ledger.map((r) => r.id)).toEqual(["mandate_signed", "batch_executed"]);
    expect(ledger[0]).toMatchObject({ done: true, current: false });
    expect(ledger[1]).toMatchObject({ done: false, current: true });
  });

  it("auto stages never appear — the sitting lists only what an OWNER does", () => {
    const rail = [stage("safe_deployed", { kind: "waiting", on: "x", actor: "kit" }, "auto")];
    expect(signatureLedger(rail, null)).toEqual([]);
  });

  it("a skipped sign stage is excluded — not a tick (skip is not done), not a debt (nobody owes it)", () => {
    const rail = [
      stage("mandate_signed", { kind: "skipped", reason: "an active mandate already covers this" }),
      stage("batch_executed", { kind: "pending" }),
    ];
    const ledger = signatureLedger(rail, null);
    expect(ledger.map((r) => r.id)).toEqual(["batch_executed"]);
  });
});

describe("the headline counts what is still owed", () => {
  it("derives the number — 2 on the standard route, 1 after the first lands, honest always", () => {
    const rail = [
      stage("mandate_signed", { kind: "pending" }),
      stage("batch_executed", { kind: "pending" }),
    ];
    expect(sittingHeadline(signatureLedger(rail, null))).toBe("2 approvals left");
    rail[0] = stage("mandate_signed", { kind: "done" });
    expect(sittingHeadline(signatureLedger(rail, null))).toBe("1 approval left");
    rail[1] = stage("batch_executed", { kind: "done" });
    expect(sittingHeadline(signatureLedger(rail, null))).toBe("All approvals done");
  });
});
