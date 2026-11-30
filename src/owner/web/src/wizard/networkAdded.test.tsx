import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { Complete } from "./Complete";
import type { BatchPrerequisites } from "../api";
import type { WizardState } from "./types";

vi.mock("../api", async original => ({ ...await original<typeof import("../api")>(), consoleCall: vi.fn(() => new Promise(() => {})) }));

// Adding a network to an existing Safe ends with the network's name and nothing technical, not the generic "Setup steps
// complete." screen.
const state: WizardState = { stages: [], current_stage_id: "complete", complete: true, operator: null, safe: "0x" + "1".repeat(40), tier: null, first_swap: null, payment_modes: ["operator_pays"] };
const readiness = { machine: "eth-safe", chain: "mainnet", local_root_active: false, execution_confirmed: true, missing_packages: [] } as unknown as BatchPrerequisites;

describe("the end of adding a network", () => {
  it("says the network is added, by name, with no technical lines", () => {
    const html = renderToStaticMarkup(<Complete state={state} readiness={readiness} addedNetwork="mainnet" onManage={() => {}}/>);
    expect(html).toContain("Ethereum is added.");
    for (const technical of ["Setup steps complete", "Local instructions", "Not active", "Owner execution", "Execution readiness", "mainnet"]) expect(html).not.toContain(technical);
    expect(html).toContain("Open console");
  });

  it("keeps the full completion for a first setup", () => {
    const html = renderToStaticMarkup(<Complete state={state} readiness={readiness} onManage={() => {}}/>);
    expect(html).toContain("Setup steps complete.");
    expect(html).not.toContain("is added.");
  });
});
