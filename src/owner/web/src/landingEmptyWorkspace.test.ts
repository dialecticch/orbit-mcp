// A fresh workspace (no Safe yet) opens on setup, not on a Portfolio
// that has nothing to read.
import { describe, expect, it } from "vitest";
import { configuredSafeCount, initialTab, onboardingFrom } from "./landing";

describe("a workspace with no Safe lands on setup", () => {
  const notAddressable = { outcome: "not_addressable", chain: "base", why: "no rpc yet", actor: "user" } as const;

  it("counts only real Safes, and an unread list is not an empty one", () => {
    expect(configuredSafeCount([])).toBe(0);
    expect(configuredSafeCount([{ safe: "0x" + "0".repeat(40) }])).toBe(0);
    expect(configuredSafeCount([{ safe: "0x" + "1".repeat(40) }])).toBe(1);
    expect(configuredSafeCount(null)).toBeNull();
  });

  it("nothing configured yet is incomplete, whatever the rail read said", () => {
    expect(onboardingFrom(notAddressable, 0)).toBe("incomplete");
    expect(onboardingFrom(null, 0)).toBe("incomplete");
    expect(initialTab(null, onboardingFrom(notAddressable, 0))).toBe("wizard");
  });

  it("with a Safe, or an unread list, an unreadable rail stays unknown", () => {
    expect(onboardingFrom(notAddressable, 1)).toBe("unknown");
    expect(onboardingFrom(notAddressable, null)).toBe("unknown");
    expect(onboardingFrom(null)).toBe("unknown");
  });

  it("?tab= still wins", () => {
    expect(initialTab("manage", onboardingFrom(null, 0))).toBe("console");
  });
});
