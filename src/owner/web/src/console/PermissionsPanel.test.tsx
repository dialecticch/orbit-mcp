import { renderToStaticMarkup } from "react-dom/server";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { consoleCall } from "../api";
import { loadPermissionStatuses, PermissionsPanel } from "./PermissionsPanel";
vi.mock("../api", () => ({ consoleCall: vi.fn(), consoleCallRaw: vi.fn(), rawJsonField: vi.fn() }));
const call = vi.mocked(consoleCall);
beforeEach(() => vi.clearAllMocks());

describe("permission update recovery", () => {
  it("offers recovery on fresh mounts without cached batch or catalog", () => {
    const mount = () => renderToStaticMarkup(<PermissionsPanel safe="base-safe" chain="base" onPackages={() => {}} />);
    for (const html of [mount(), mount()]) {
      // The checkout owns proposal, execution check and download; the panel is a read list.
      expect(html).not.toContain("Check owner execution");
      expect(html).not.toContain("Download owner batch");
      expect(html).not.toContain("Prepare owner review");
      expect(html).toContain("Checking installation");
      expect(html).not.toContain("Find package");
    }
  });
  it("uses local installation evidence without any catalog request", async () => {
    call.mockImplementation(async (tool,args) => {
      if (tool === "get_gas_top_up" || tool === "get_erc20_allowlist") return { chain:(args as {chain:string}).chain,draft:{revision:"test-read-revision"},package_installed: true };
      throw new Error("Catalog offline or package delisted");
    });
    const status = await loadPermissionStatuses("base");
    expect(status.gas?.package_installed).toBe(true);
    expect(status.erc20?.package_installed).toBe(true);
    expect(status.errors).toEqual([]);
    expect(call.mock.calls).toEqual([
      ["get_gas_top_up", { chain: "base" }], ["get_erc20_allowlist", { chain: "base" }],
    ]);
  });
  it("retains gas status when ERC20 fails", async () => {
    call.mockImplementation(async (tool,args) => {
      if (tool === "get_gas_top_up") return { chain:(args as {chain:string}).chain,draft:{revision:"test-read-revision"},package_installed: true };
      throw new Error("RPC unavailable");
    });
    const status = await loadPermissionStatuses("mainnet");
    expect(status.gas?.package_installed).toBe(true);
    expect(status.erc20).toBeNull();
    expect(status.errors).toEqual(["Allowed transfers status unavailable: Error: RPC unavailable"]);
  });
  it("retains ERC20 status and distinguishes unknown gas installation from absent", async () => {
    call.mockImplementation(async (tool,args) => {
      if (tool === "get_erc20_allowlist") return { chain:(args as {chain:string}).chain,draft:{revision:"test-read-revision"},package_installed: true };
      throw new Error("Gas status unavailable");
    });
    const status = await loadPermissionStatuses("base");
    expect(status.erc20?.package_installed).toBe(true);
    expect(status.gas).toBeNull();
    expect(status.errors).toHaveLength(1);
  });
});
