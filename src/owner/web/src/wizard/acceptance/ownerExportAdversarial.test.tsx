import { describe, expect, it } from "vitest";
import { dominantSetupScreen, hasUnconfirmedRequest } from "../Wizard";
import type { BatchPrerequisites } from "../../api";

const prereq = (handoff: BatchPrerequisites["handoff"], credential: BatchPrerequisites["credential"]): BatchPrerequisites => ({
  safe_address: "0x" + "1".repeat(40), credential_saved: false, execution_confirmed: false, machine: "m", chain: "mainnet",
  missing_packages: [], packages_ready: false, composition_available: false, can_generate: false, next: "", handoff, credential,
});
const cred = (state: NonNullable<BatchPrerequisites["credential"]>["state"], scope: "exact" | "legacy_unscoped" | null = "exact") =>
  ({ state, scope, checked_safe: "0x" + "1".repeat(40), curator: "dialectic", issuance_unavailable: null });

describe("acceptance adversarial: stale and mismatched typed facts", () => {
  it("case 1: a broadcast record for another step never reads as an unconfirmed request", () => {
    const log = { stopped: "ownership transfer broadcast, not confirmed", stopped_state: "mandate_signed",
      broadcast: { step: "ownership_transferred", state: "unconfirmed" as const, tx_hash: "0xabc" } };
    expect(hasUnconfirmedRequest(log, "mandate_signed")).toBe(false);
    expect(hasUnconfirmedRequest(log, "ownership_transferred")).toBe(false);
    // Words in the stop sentence alone never decide it.
    expect(hasUnconfirmedRequest({ stopped: "broadcast not confirmed", stopped_state: "ownership_transferred", broadcast: null }, "ownership_transferred")).toBe(false);
    // Only the exact typed triple does.
    expect(hasUnconfirmedRequest({ stopped: "x", stopped_state: "ownership_transferred", broadcast: { step: "ownership_transferred", state: "unconfirmed" } }, "ownership_transferred")).toBe(true);
  });
  it("case 1b: a stale unconfirmed handoff cannot dominate once the rail has moved past ownership", () => {
    const p = prereq({ state: "broadcast_unconfirmed", tx_hash: "0xabc" }, cred("missing"));
    expect(dominantSetupScreen(p, "batch_proposed", { integrationCredential: true })).toBeNull();
    expect(dominantSetupScreen(p, "mandate_signed", { integrationCredential: true })).toBeNull();
  });
  it("case 2: the UI trusts the backend state; the backend reconciles live owner evidence before it reaches here", () => {
    const p = prereq({ state: "broadcast_unconfirmed", tx_hash: "0xabc", operator_is_owner: false }, cred("missing"));
    expect(dominantSetupScreen(p, "ownership_transferred", { integrationCredential: true })).toBe("handoff_waiting");
  });
  it("case 3: a key bound to another Safe opens the quote review, never reuse", () => {
    expect(dominantSetupScreen(prereq({ state: "confirmed" }, cred("wrong_safe_only", null)), "batch_proposed", { integrationCredential: true })).toBe("credential");
  });
  it("case 3b: a legacy unscoped key is its own state and never reads as available for this Safe", () => {
    expect(dominantSetupScreen(prereq({ state: "confirmed" }, cred("legacy_unscoped", "legacy_unscoped")), "batch_proposed", { integrationCredential: true })).toBe("credential_legacy");
  });
  it("case 4: a corrupt credential file is typed unreadable and is a repair, not a purchase", () => {
    const states: NonNullable<BatchPrerequisites["credential"]>["state"][] = ["available", "missing", "wrong_safe_only", "pending_settlement", "legacy_unscoped", "unreadable"];
    expect(states).toContain("unreadable");
    expect(dominantSetupScreen(prereq({ state: "confirmed" }, cred("unreadable")), "batch_proposed", { integrationCredential: true })).toBe("credential_unreadable");
  });
  it("no Pay while a handoff is pending, whatever the credential says", () => {
    for (const c of ["missing", "wrong_safe_only", "available", "pending_settlement"] as const) {
      expect(dominantSetupScreen(prereq({ state: "broadcast_unconfirmed" }, cred(c)), "ownership_transferred", { integrationCredential: true })).toBe("handoff_waiting");
    }
  });
});
