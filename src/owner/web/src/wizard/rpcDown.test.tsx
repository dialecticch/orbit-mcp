import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { connectionTrouble, connectionStillDown } from "./envelope";

// With the added network's RPC down, the page says what failed, and "Check status" while it is still down keeps the card
// instead of showing "Ready to continue setup."
describe("the added network cannot be reached", () => {
  it("names the cause plainly", () => {
    const t = connectionTrouble("rpc_unreachable", "Ethereum");
    expect(t?.sentence).toBe("Orbit can’t reach Ethereum right now, so nothing was sent.");
    expect(t?.note).toBe("Check this network’s connection in Settings, then check again.");
    expect(connectionTrouble(undefined, "Ethereum")).toBeNull();
  });

  it("keeps the card while the run's own endpoint still does not answer", () => {
    // A typed check of the destination network, present however the status was read (by chain, or by a known destination Safe).
    const down = { rpc_reachable: { chain: "mainnet", reachable: false } };
    expect(connectionStillDown("rpc_unreachable", down as never, "mainnet")).toBe(true);
    expect(connectionStillDown("rpc_unreachable", { rpc_reachable: { chain: "mainnet", reachable: true } } as never, "mainnet")).toBe(false);
    // Another network's check, or none at all, is not an answer about this one.
    expect(connectionStillDown("rpc_unreachable", { rpc_reachable: { chain: "base", reachable: false } } as never, "mainnet")).toBe(true);
    expect(connectionStillDown("rpc_unreachable", {} as never, "mainnet")).toBe(true);
    // Funding is not the connection.
    expect(connectionStillDown("rpc_unreachable", { rpc_reachable: { chain: "mainnet", reachable: true }, operator_funding: { unavailable: "Selected Safe uses a different operator" } } as never, "mainnet")).toBe(false);
    expect(connectionStillDown(undefined, down as never, "mainnet")).toBe(false);
  });

  it("is what the setup page uses", () => {
    const wizard = readFileSync(fileURLToPath(new URL("./Wizard.tsx", import.meta.url)), "utf8");
    expect(wizard).toMatch(/connectionStillDown\(runErrorCode, status, chain\)/);
    expect(wizard).toMatch(/connectionTrouble\(runErrorCode, chainDisplayName\(chain\)\)/);
  });
});
