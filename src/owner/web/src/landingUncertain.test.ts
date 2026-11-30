import { expect, it } from "vitest";
import { onboardingFrom } from "./landing";
// An uncertain read (a stage couldn't be checked during a Safe-service hiccup) is "unknown" (console), never "incomplete"; a
// stage that's really open still opens setup.
const rail = (kinds: string[]) => ({ outcome: "rail", rail: { complete: false, stages: kinds.map((kind, i) => ({ id: `s${i}`, status: { kind } })) } }) as never;
it("an incomplete rail whose open stages only couldn't be read is unknown", () => {
  expect(onboardingFrom(rail(["done", "could_not_observe", "done"]), 1)).toBe("unknown");
  expect(onboardingFrom(rail(["done", "could_not_observe", "skipped"]), 1)).toBe("unknown");
});
it("a stage that's really open still opens setup", () => {
  expect(onboardingFrom(rail(["done", "pending"]), 1)).toBe("incomplete");
  expect(onboardingFrom(rail(["done", "could_not_observe", "waiting"]), 1)).toBe("incomplete");
});
