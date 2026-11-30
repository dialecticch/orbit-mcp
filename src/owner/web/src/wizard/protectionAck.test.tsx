import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, expect, it, vi } from "vitest";
import { ProtectionDisclosureLine, acknowledgeProtection } from "./protectionAck";
// Approve shows Orbit's protection line, and the user's approval click records the acknowledgement first; a failed
// acknowledgement never blocks the approval.
const disclosure = { words: "Orbit also turns on protection: up to 0.000751 ETH from your agent's wallet for its guardian's gas.", setup_digest: "0xd1", protection_revision: "r7" };
afterEach(() => vi.unstubAllGlobals());
it("shows Orbit's protection words on Approve", () => {
  expect(renderToStaticMarkup(<ProtectionDisclosureLine disclosure={disclosure}/>)).toContain("Orbit also turns on protection");
  expect(renderToStaticMarkup(<ProtectionDisclosureLine disclosure={null}/>)).toBe("");
});
it("acknowledges exactly the line shown, with the owner page's token", async () => {
  const fetchMock = vi.fn(async () => new Response("{}", { status: 200 }));
  vi.stubGlobal("fetch", fetchMock);
  expect(await acknowledgeProtection("base-safe", disclosure, "tok")).toBe(true);
  const [url, init] = fetchMock.mock.calls[0] as unknown as [string, RequestInit];
  expect(url).toBe("/api/onboarding/protection-ack");
  expect(JSON.parse(init.body as string)).toEqual({ safe: "base-safe", setup_digest: "0xd1", protection_revision: "r7" });
  expect((init.headers as Record<string, string>).Authorization).toBe("Bearer tok");
});
it("a refused or failed acknowledgement says so without throwing", async () => {
  vi.stubGlobal("fetch", vi.fn(async () => new Response("{}", { status: 409 })));
  expect(await acknowledgeProtection("base-safe", disclosure, "tok")).toBe(false);
  vi.stubGlobal("fetch", vi.fn(async () => { throw new Error("down"); }));
  expect(await acknowledgeProtection("base-safe", disclosure, "tok")).toBe(false);
  expect(await acknowledgeProtection("base-safe", null, "tok")).toBe(false);
});
it("sends exactly safe, digest and revision (the revision is the limits hash)", async () => {
  const fetchMock = vi.fn(async () => new Response("{}", { status: 200 }));
  vi.stubGlobal("fetch", fetchMock);
  await acknowledgeProtection("base-safe", { ...disclosure, cap_base_units: "1" } as never, "tok");
  expect(Object.keys(JSON.parse((fetchMock.mock.calls[0] as unknown as [string, RequestInit])[1].body as string))).toEqual(["safe", "setup_digest", "protection_revision"]);
});
