// The owner view says what is true, in plain words.
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { endpointStatus } from "./SettingsPanel";
import { approvalsLabel } from "../wizard/GatherForm";

const src = (p: string) => readFileSync(join(__dirname, "..", p), "utf8");

describe("owner view polish", () => {
  it("never says Connected when the last read failed", () => {
    const row = { active_endpoints: ["Endpoint 1 (hidden)"], reachable: false as boolean | null };
    expect(endpointStatus(row)).toBe("Not reachable right now");
    expect(endpointStatus({ ...row, reachable: true })).toBe("Connected · 1 endpoint");
    expect(endpointStatus({ ...row, reachable: null })).toBe("Not checked yet · 1 endpoint");
    expect(endpointStatus({ active_endpoints: [], reachable: null })).toBe("Not connected · no endpoints");
  });
  it("shows no block numbers on the owner view", () => {
    for (const f of ["console/SafeSettingsPanel.tsx", "console/ModuleSettingsPanel.tsx"]) {
      expect(src(f)).not.toMatch(/Block \$\{/);
    }
  });
  it("words approvals as wallets you control", () => {
    // The field is labelled "Approvals needed", so the option is the count alone; no "approval key".
    expect(approvalsLabel(1, 1)).toBe("1");
    expect(approvalsLabel(2, 3)).toBe("2 of 3");
    expect(src("wizard/GatherForm.tsx")).toContain("Add a second wallet");
    expect(src("wizard/GatherForm.tsx")).not.toContain("approval key");
    expect(src("console/SafeSettingsPanel.tsx")).not.toContain("must approve");
  });
});
