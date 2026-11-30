import { expect, it } from "vitest";
import { CORRIDOR_TRIES, corridorStageFor } from "./Wizard";
import type { Stage } from "./types";
// After the single Start click, every stage only Orbit does runs by itself. The Start click itself, and anything the user gives, never does.
const st = (id: string, authority = "auto", kind = "pending") => ({ id, authority, status: { kind } }) as unknown as Stage;
it("runs every automatic pending stage after Start by itself", () => {
  for (const id of ["proposer_set", "ownership_transferred", "some_future_stage"]) expect(corridorStageFor(st(id))).toBe(id);
});
it("never runs the Start click, owner input, signatures, or a stage that isn't pending", () => {
  // Creating the wallet is eligible, but only after the user's own Start click (corridor key).
  expect(corridorStageFor(st("safe_deployed"))).toBe("safe_deployed");
  expect(corridorStageFor(st("collect_inputs"))).toBeNull();
  expect(corridorStageFor(st("operator_ready"))).toBeNull();
  expect(corridorStageFor(st("mandate_signed", "needs_owner_signature"))).toBeNull();
  expect(corridorStageFor(st("batch_proposed", "needs_owner_signature"))).toBeNull();
  expect(corridorStageFor(st("proposer_set", "auto", "waiting"))).toBeNull();
  expect(corridorStageFor(undefined)).toBeNull();
});
it("tries a stage that stays pending a few times before asking", () => {
  expect(CORRIDOR_TRIES).toBe(3);
});
it("never runs the module by itself: it is covered by Approve", () => {
  expect(corridorStageFor(st("module_deployed"))).toBeNull();
});
