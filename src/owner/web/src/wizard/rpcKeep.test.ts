import { afterEach, expect, it, vi } from "vitest";
import { getRpcSettings } from "../api";
import { ownerConnectionSaved } from "./productionSetupTransport";
vi.mock("../api", async original => ({ ...await original<typeof import("../api")>(), getRpcSettings: vi.fn() }));
afterEach(() => vi.resetAllMocks());
// Continue with this wallet does not record a public connection over a private one the user set up. A connection saved for this
// network is kept; only a network with none gets the public one.
const row = (chain: string, saved: string[]) => ({ chain, chain_id: 8453, active_endpoints: saved, saved_endpoints: saved, activation_pending: false, editable: true });
it("keeps a connection the owner saved for this network", async () => {
  vi.mocked(getRpcSettings).mockResolvedValue({ revision: "r", environment_managed: false, rows: [row("base", ["https://example.invalid/key"])] } as never);
  expect(await ownerConnectionSaved("base")).toBe(true);
});
it("records the public one where nothing is saved, or the settings can't be read", async () => {
  vi.mocked(getRpcSettings).mockResolvedValue({ revision: "r", environment_managed: false, rows: [row("base", []), row("mainnet", ["https://x.invalid"])] } as never);
  expect(await ownerConnectionSaved("base")).toBe(false);
  vi.mocked(getRpcSettings).mockRejectedValue(new Error("down"));
  expect(await ownerConnectionSaved("base")).toBe(false);
});
it("treats a connection set in the environment as saved", async () => {
  vi.mocked(getRpcSettings).mockResolvedValue({ revision: "r", environment_managed: true, rows: [row("base", [])] } as never);
  expect(await ownerConnectionSaved("base")).toBe(true);
});
// Orbit keeps a private connection and refuses to replace it with private_connection_kept; the page carries on (nothing was changed).
it("treats Orbit keeping the owner's connection as done", async () => {
  const { connectionKept } = await import("./productionSetupTransport");
  expect(connectionKept(Object.assign(new Error("kept"), { status: 409, data: { code: "private_connection_kept" } }))).toBe(true);
  expect(connectionKept(Object.assign(new Error("other"), { status: 400, data: { code: "invalid_url" } }))).toBe(false);
});
