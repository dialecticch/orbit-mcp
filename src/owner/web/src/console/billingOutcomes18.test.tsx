import { describe, expect, it } from "vitest";
import { planLine } from "./homeModel";
import type { BillingStatus } from "../api";

// Basic granted by an access code; Billing reads its words from Orbit's billing read.
const granted = { id: "basic", rank: 1, granted_rank: 1, paid_rank: null, grant_source: "access_code" };
const curator = { curator: "dialectic", package_id: "dialectic/x", endpoint: "https://e", read: "reported", safe_binding: { matches: true }, package_access: { status: "verified" }, billing: { effective_tier: granted, layers: [] } };

describe("Basic granted by an access code", () => {
  it("Home’s plan line reads Basic plan, not Free plan", () => {
    const s = { safe: "s", safe_source: "x", safe_address: "0x" + "1".repeat(40), curators: [curator] } as unknown as BillingStatus;
    expect(planLine(s)).toBe("Basic plan");
  });
});
