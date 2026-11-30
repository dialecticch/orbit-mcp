import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { adoptedDestination } from "./ProductionSetupAdapter";
import type { OnboardingStatus } from "../api";

// The wizard adopts batch_prerequisites.machine as its destination only for the Safe being set up, so a chain-only guess
// (another Safe on the network) never scopes the setup to someone else's Safe.
const network = { chain: "mainnet", chain_id: 1 };
const status = (machine: string, address: string, machine_source: string) =>
  ({ batch_prerequisites: { machine, chain: "mainnet", safe_address: address, machine_source } }) as unknown as OnboardingStatus;
const source = { safe: "base-safe", chain: "base", chainId: 8453, address: "0x" + "1".repeat(40) };
const unrelated = "0x" + "4".repeat(40);

const recorded = (machine: string, address: string, src = { safe: source.safe, address: source.address, chain_id: source.chainId }) =>
  ({ batch_prerequisites: { machine, chain: "mainnet", safe_address: address, machine_source: "add_chain_destination", add_chain_source: src } }) as unknown as OnboardingStatus;
const newSafe = "0x" + "6".repeat(40);

describe("the Safe a setup adopts as its destination", () => {
  it("adopts the Safe being set up", () => {
    expect(adoptedDestination(status("mainnet-safe", unrelated, "setup_target"), network)).toEqual({ safe: "mainnet-safe", chain: "mainnet", chainId: 1, address: unrelated });
  });
  it("never adopts a guess or an address match", () => {
    expect(adoptedDestination(status("another", unrelated, "single_deployed"), network)).toBeNull();
    expect(adoptedDestination(status("another", unrelated, undefined as never), network)).toBeNull();
    // Add a network: an unrelated Safe, or one merely at the source's address, is not it.
    expect(adoptedDestination(status("unrelated-mainnet", unrelated, "single_deployed"), network, source)).toBeNull();
    expect(adoptedDestination(status("same-address", source.address, "same_address"), network, source)).toBeNull();
    expect(adoptedDestination(status("same-address", source.address, "single_deployed"), network, source)).toBeNull();
  });
  // An owner-brought source's new Safe has a different address; the destination is the one the network's add-chain record names.
  it("adopts an add-a-network destination backed by this source's record, whatever its address", () => {
    expect(adoptedDestination(recorded("base-safe-mainnet", newSafe), network, source)).toEqual({ safe: "base-safe-mainnet", chain: "mainnet", chainId: 1, address: newSafe });
    expect(adoptedDestination(recorded("base-safe-mainnet", newSafe, { safe: "other", address: source.address, chain_id: 8453 }), network, source)).toBeNull();
    expect(adoptedDestination(recorded("base-safe-mainnet", newSafe, { safe: source.safe, address: unrelated, chain_id: 8453 }), network, source)).toBeNull();
    expect(adoptedDestination(recorded("base-safe-mainnet", newSafe, { safe: source.safe, address: source.address, chain_id: 1 }), network, source)).toBeNull();
    // Without a source in the route, a recorded destination is not adopted either.
    expect(adoptedDestination(recorded("base-safe-mainnet", newSafe), network)).toBeNull();
  });
  it("is what the adapter and the navigation use", () => {
    const adapter = readFileSync(fileURLToPath(new URL("./ProductionSetupAdapter.tsx", import.meta.url)), "utf8");
    expect(adapter).toMatch(/const candidate=adoptedDestination\(status,network,source\)/);
    const app = readFileSync(fileURLToPath(new URL("../App.tsx", import.meta.url)), "utf8");
    expect(app).toMatch(/setupMachine:status\?\.batch_prerequisites\?\.machine_source==='setup_target'/);
    // The bare setup route checks the source too: a bare setup route (no wallet, no journey) also adopts the one deployed Safe
    // Orbit names; an add-a-network route still never does (adoptedDestination above).
    expect(app).toContain("const machine=['setup_target','single_deployed'].includes(status?.batch_prerequisites?.machine_source??'')?status!.batch_prerequisites!.machine:undefined;if(!machine)return;");
    expect(app).toMatch(/if\(route\.page!=='setup'\|\|route\.scope\|\|route\.journey\|\|adding\|\|choosing\)return;/);
  });
});
