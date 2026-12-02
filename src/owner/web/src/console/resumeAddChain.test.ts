import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { resumeAddChain, chooseAnotherNetwork } from "./resumeSetupRoute";
import type { NetworkCapability } from "../api";
import type { OwnerRoute } from "./ownerNavigation";

// Add a network, reopened mid-setup, resumes the one add-a-network setup in progress from this Safe instead of asking "Which
// network would you like to add?" again.
const source = { safe: "base-safe", chain: "base", chainId: 8453, address: "0x" + "1".repeat(40) };
const route: OwnerRoute = { page: "setup", section: "network", journey: { kind: "add-chain", source, returnTo: "manage_networks" } };
const networks = [{ chain: "base", chain_id: 8453 }, { chain: "mainnet", chain_id: 1 }] as NetworkCapability[];

describe("coming back to Add a network", () => {
  it("resumes the one network already being added", () => {
    const resumed = resumeAddChain(route, { add_chain_in_progress: [{ chain: "mainnet", chain_id: 1 }] }, networks);
    expect(resumed?.journey).toEqual({ ...route.journey, destination: { chain: "mainnet", chainId: 1 } });
    expect(resumed?.section).toBe("progress");
  });

  it("asks as before with none, several, or an unknown network", () => {
    expect(resumeAddChain(route, { add_chain_in_progress: [] }, networks)).toBeNull();
    expect(resumeAddChain(route, { add_chain_in_progress: [{ chain: "mainnet", chain_id: 1 }, { chain: "hyperevm", chain_id: 999 }] }, networks)).toBeNull();
    expect(resumeAddChain(route, { add_chain_in_progress: [{ chain: "mainnet", chain_id: 5 }] }, networks)).toBeNull();
    expect(resumeAddChain({ ...route, journey: { ...route.journey!, destination: { chain: "mainnet", chainId: 1 } } } as OwnerRoute, { add_chain_in_progress: [{ chain: "mainnet", chain_id: 1 }] }, networks)).toBeNull();
  });

  it("never resumes over a network the owner has just picked", () => {
    expect(resumeAddChain(route, { add_chain_in_progress: [{ chain: "mainnet", chain_id: 1 }] }, networks, { picked: "hyperevm" })).toBeNull();
    expect(resumeAddChain(route, { add_chain_in_progress: [{ chain: "mainnet", chain_id: 1 }] }, networks, { picked: "" })?.journey)
      .toEqual({ ...route.journey, destination: { chain: "mainnet", chainId: 1 } });
  });

  it("ignores a network Orbit still lists but whose setup is already done", () => {
    const open = { add_chain_in_progress: [{ chain: "mainnet", chain_id: 1 }] };
    expect(resumeAddChain(route, open, networks, { done: new Set(["mainnet"]) })).toBeNull();
    // With another still open, that one is resumed.
    const two = { add_chain_in_progress: [{ chain: "mainnet", chain_id: 1 }, { chain: "hyperevm", chain_id: 999 }] };
    const more = [...networks, { chain: "hyperevm", chain_id: 999 }] as NetworkCapability[];
    expect(resumeAddChain(route, two, more, { done: new Set(["mainnet"]) })?.journey).toEqual({ ...route.journey, destination: { chain: "hyperevm", chainId: 999 } });
  });

  it("is what the page does", () => {
    const app = readFileSync(fileURLToPath(new URL("../App.tsx", import.meta.url)), "utf8");
    expect(app).toMatch(/resumeAddChain\(route, *value, *networks, *\{ *picked: *pickedChain\.current, *done *\}\)/);
    // The add-a-network screen always offers another network, and sets the current one aside so it is not resumed over the choice.
    expect(app).toMatch(/>Add a different network</);
    expect(app).toMatch(/consoleCall\('set_aside_add_chain',\{source_safe:route\.journey\.source\.safe,expected_source_safe:route\.journey\.source\.address,expected_source_chain_id:route\.journey\.source\.chainId,chain:route\.journey\.destination\.chain\}\)/);
    // A failed set-aside keeps the user on the choice screen with a plain message; the resume does not bounce back.
    expect(app).toMatch(/setAsideFailed\)return;/);
    expect(app).toMatch(/Orbit couldn’t stop resuming that network, so it may be offered again\. Choose the network to add\./);
  });

  it("goes back to the network choice without a destination", () => {
    const at = { ...route, section: "progress", journey: { ...route.journey!, destination: { chain: "mainnet", chainId: 1 } } } as OwnerRoute;
    const back = chooseAnotherNetwork(at);
    expect(back.section).toBe("network");
    expect(back.journey).toEqual(route.journey);
  });
});
