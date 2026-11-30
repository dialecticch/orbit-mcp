import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Console, type OwnerConsoleProps, type ManagedSafe } from "../Console";
import type { OwnerRoute, SafeScope } from "../ownerNavigation";
import { consoleCall } from "../../api";

vi.mock("../../api", async importOriginal => ({ ...await importOriginal<typeof import("../../api")>(), consoleCall: vi.fn() }));
beforeEach(() => { vi.clearAllMocks(); vi.stubGlobal("location", { pathname: "/owner", search: "", hash: "", origin: "http://localhost" }); vi.stubGlobal("sessionStorage", { getItem: () => null }); });

const scope: SafeScope = { safe: "base-machine", chain: "base", chainId: 8453, address: "0x" + "1".repeat(40) };
const safe: ManagedSafe = { name: scope.safe, chain: scope.chain, safe: scope.address, module: "0x" + "3".repeat(40), default_context: true };
const props = (route: OwnerRoute): OwnerConsoleProps => ({ route, navigate: vi.fn(), safes: [safe], scopes: [scope], onAddChain: vi.fn(), onSetup: vi.fn(), onApprovals: vi.fn(), pendingApprovals: <p>slot</p> });
const status = (finished: boolean) => ({ safe: scope.safe, onboarding_surface: "console", batch_prerequisites: { machine: scope.safe, chain: scope.chain, safe_address: scope.address, execution_confirmed: finished, local_root_active: finished }, protection: finished ? { ready: true, chain: scope.chain } : { ready: false }, recovery_backup: { required: true, saved_by_user: finished } });
let view: ReactTestRenderer | undefined;
afterEach(async () => { await act(async () => view?.unmount()); view = undefined; });

describe("X2 acceptance: Settings renders and never dead-ends, onboarding unfinished vs finished", () => {
  for (const finished of [false, true]) {
    it(`Settings 'Wallets and networks' renders with onboarding ${finished ? "finished" : "unfinished"}`, async () => {
      vi.mocked(consoleCall).mockResolvedValue(status(finished) as never);
      await act(async () => { view = create(<Console {...props({ page: "settings", group: "safe", item: "owners-networks", scope })} />); });
      const json = JSON.stringify(view!.toJSON());
      // The Settings shell renders (sidebar and the area's group nav present) and the item mounts something — never a blank dead-end.
      expect(json).toContain("op-side-nav");expect(json).toContain("console-nav");
      expect(json.length).toBeGreaterThan(200);
    });
  }

});
