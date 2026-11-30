import { expect, it } from "vitest";
import { GO_AHEAD, goAheadLede } from "./Working";
import type { Stage } from "./types";
// When the Continue setup click is the only way forward, the page says so instead of implying it moves on by itself.
const stage = (id: string): Stage => ({ id, authority: "auto", status: { kind: "pending" } } as unknown as Stage);
it("says the next step needs the owner's go-ahead when Continue setup is the way forward", () => {
  expect(goAheadLede(stage("proposer_set"), true, false)).toBe(GO_AHEAD);
  expect(GO_AHEAD).toBe("The next step needs your go-ahead. Continue setup when you’re ready.");
});
it("says nothing of the kind while running, when nothing can run, or where the step has its own words", () => {
  expect(goAheadLede(stage("proposer_set"), true, true)).toBeUndefined();
  expect(goAheadLede(stage("proposer_set"), false, false)).toBeUndefined();
  expect(goAheadLede(stage("safe_deployed"), true, false)).toBeUndefined();
  expect(goAheadLede(stage("mandate_signed"), true, false)).toBeUndefined();
  expect(goAheadLede(undefined, true, false)).toBeUndefined();
});
