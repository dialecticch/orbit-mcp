import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { proposalTitle } from "./SignCeremony";

// The pending-proposals row names the proposal's own version (the one the
// sign screen shows), not its list position.
describe("a pending proposal's title", () => {
  it("uses the proposal's own version, never its position", () => {
    expect(proposalTitle({ rows: [{ label: "Mandate version", value: "2" }] } as never)).toBe("Mandate v2");
    expect(proposalTitle({ rows: [] } as never)).toBe("Mandate proposal");
    const app = readFileSync(fileURLToPath(new URL("../App.tsx", import.meta.url)), "utf8");
    expect(app).not.toMatch(/Mandate v\$\{n\}/);
    expect(app).toMatch(/proposalTitle\(p\)/);
  });
});
