import { expect, it } from "vitest";
import { firstReadyMoment, limitsSignedAlone } from "./Wizard";
import type { Stage } from "./types";
// With the setup unpreparable, the limits are signed on their own (the two-step path) instead of a review whose Prepare can't
// run; "Your Orbit wallet is ready." shows once per wallet.
const mandate = { id: "mandate_signed", authority: "needs_owner_signature", status: { kind: "waiting", actor: "user", on: "sign" } } as unknown as Stage;
const prereq = (composition: boolean) => ({ composition_available: composition, mandate: { pending_proposal: true, answers_needed: false, drafted: true, required: true } }) as never;
it("signs the limits on their own when the setup can't be prepared", () => {
  expect(limitsSignedAlone(mandate, prereq(false))).toBe(true);
  expect(limitsSignedAlone(mandate, prereq(true))).toBe(false);
  expect(limitsSignedAlone({ ...mandate, id: "batch_proposed" } as Stage, prereq(false))).toBe(false);
  expect(limitsSignedAlone(mandate, { composition_available: false, mandate: { pending_proposal: false } } as never)).toBe(false);
  expect(limitsSignedAlone(undefined, prereq(false))).toBe(false);
});
it("shows the wallet-ready moment once per wallet", () => {
  const box = new Map<string, string>();
  const storage = { getItem: (k: string) => box.get(k) ?? null, setItem: (k: string, v: string) => void box.set(k, v) };
  expect(firstReadyMoment(storage, "base", "0x11")).toBe(true);
  expect(firstReadyMoment(storage, "base", "0x11")).toBe(false);
  expect(firstReadyMoment(storage, "base", "0x22")).toBe(true);
  expect(firstReadyMoment({ getItem: () => { throw new Error("blocked"); }, setItem: () => { throw new Error("blocked"); } }, "base", "0x33")).toBe(true);
});
