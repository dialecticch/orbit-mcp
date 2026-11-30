import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { Console, type OwnerConsoleProps } from "./Console";
import { settingsRoute } from "./bindingNavigation";
import type { OwnerRoute, SafeScope } from "./ownerNavigation";

// "Set limits" from Pending changes must lead back there.
const probe = vi.hoisted(() => ({ onProposed: null as null | ((id: string) => void) }));
vi.mock("../api", async original => ({ ...await original<typeof import("../api")>(), consoleCall: vi.fn(async () => ({})) }));
vi.mock("./SettingsPanel", async original => ({ ...await original<typeof import("./SettingsPanel")>(), MandateSettings: (p: { onProposed?: (id: string) => void }) => { probe.onProposed = p.onProposed ?? null; return <p>Mandate editor</p>; } }));
beforeEach(() => { vi.clearAllMocks(); probe.onProposed = null; vi.stubGlobal("location", { pathname: "/owner", search: "", hash: "", origin: "http://localhost" }); vi.stubGlobal("sessionStorage", { getItem: () => null }); });

const scope: SafeScope = { safe: "base-machine", chain: "base", chainId: 8453, address: "0x" + "1".repeat(40) };
const pending = settingsRoute("pending-changes", scope);
const props = (route: OwnerRoute): OwnerConsoleProps => ({ route, navigate: vi.fn(), safes: [{ name: scope.safe, chain: scope.chain, safe: scope.address, module: "0x" + "3".repeat(40), default_context: true }], scopes: [scope], onAddChain: vi.fn(), onSetup: vi.fn(), onApprovals: vi.fn(), pendingApprovals: <p>slot</p> } as unknown as OwnerConsoleProps);

describe("setting limits from Pending changes", () => {
  it("offers a way back, and returns there once the limits are drafted", async () => {
    const p = props(settingsRoute("mandate", scope, { returnTo: pending }));
    let view!: ReactTestRenderer;
    await act(async () => { view = create(<Console {...p}/>); });
    const back = view.root.findAllByType("button").find(b => b.children.join("") === "Back to pending changes");
    expect(back).toBeTruthy();
    await act(async () => { back!.props.onClick(); });
    expect(p.navigate).toHaveBeenLastCalledWith(pending);
    await act(async () => { probe.onProposed!("proposal-1"); });
    expect(p.navigate).toHaveBeenLastCalledWith(pending);
  });

  it("keeps the usual path when limits were opened directly", async () => {
    const p = props(settingsRoute("mandate", scope));
    let view!: ReactTestRenderer;
    await act(async () => { view = create(<Console {...p}/>); });
    expect(view.root.findAllByType("button").some(b => b.children.join("") === "Back to pending changes")).toBe(false);
    await act(async () => { probe.onProposed!("proposal-1"); });
    expect(p.navigate).toHaveBeenLastCalledWith(expect.objectContaining({ item: "mandate-proposals" }));
  });
});
