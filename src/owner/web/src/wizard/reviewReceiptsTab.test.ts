import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { rememberReview, rememberedReview } from "./reviewReceipts";
// This tab's own explicit review survives a reload in the same tab (sessionStorage is per tab, so another tab's confirmation
// never counts), for the same network and wallet only.
const address = "0x" + "8".repeat(40), scope = { safe: "s", chain: "base", chainId: 8453, address } as never;
const gas = { chain: "base", safe_address: address, draft: { revision: "gas-1", safe_address: address } } as never;
beforeEach(() => { const m = new Map<string, string>(); vi.stubGlobal("sessionStorage", { getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => void m.set(k, v), removeItem: (k: string) => void m.delete(k) }); });
afterEach(() => vi.unstubAllGlobals());
it("restores this tab's review for the same wallet, and nothing else", () => {
  expect(rememberedReview("gas", "base", scope)).toBeNull();
  rememberReview("gas", gas);
  expect(rememberedReview("gas", "base", scope)).toEqual(gas);
  expect(rememberedReview("gas", "base", { ...(scope as object), address: "0x" + "9".repeat(40) } as never)).toBeNull();
  expect(rememberedReview("allowlist", "base", scope)).toBeNull();
});

// A reload at Gas top-ups does not jump ahead to Approve: once the user is on the package screens in this tab, a reload keeps them there.
it("remembers, per tab and wallet, that the owner is on the package screens", async () => {
  const { rememberExplicitScreens, explicitScreens } = await import("./reviewReceipts");
  expect(explicitScreens("base:0xabc")).toBe(false);
  rememberExplicitScreens("base:0xabc");
  expect(explicitScreens("base:0xabc")).toBe(true);
  expect(explicitScreens("base:0xdef")).toBe(false);
});
