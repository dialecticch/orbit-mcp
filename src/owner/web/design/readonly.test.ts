// The live harness's read-only policy: fail closed, derived from the Rust source.
import { describe, expect, it } from "vitest";
import path from "node:path";
import { browserAllowed, insideDir, judge, loadPolicy, policyFrom } from "./readonly";

const CONSOLE_RS = `
  ConsoleAction { name: "get_portfolio", mcp_tool: "get_portfolio" },
  ConsoleAction { name: "list_safes", mcp_tool: "list_safes" },
  ConsoleAction { name: "get_billing_status", mcp_tool: "get_billing_status" },
  ConsoleAction { name: "propose_global_mandate", mcp_tool: "propose_global_mandate" },
  ConsoleAction { name: "refresh_bridge_operation", mcp_tool: "refresh_bridge_operation" },
  ConsoleAction { name: "mystery", mcp_tool: "mystery_tool" },
`;
const ANNOTATIONS_RS = `
pub const EFFECTS: &[(&str, Effect)] = &[
  ("get_portfolio", Read),
  ("list_safes", ReadLocal),
  ("get_billing_status", Read),
  ("propose_global_mandate", WriteLocal),
  ("refresh_bridge_operation", Read),
];
`;
const policy = policyFrom(CONSOLE_RS, ANNOTATIONS_RS, { actions: 1, effects: 1 });
const post = (action: string, body: unknown = {}) => judge(policy, "POST", `/api/console/${action}`, body);

describe("which console actions reach staging", () => {
  it("a Read or ReadLocal tool is allowed", () => {
    expect(post("get_portfolio")).toEqual({ allow: true });
    expect(post("list_safes")).toEqual({ allow: true });
  });
  it("a write is refused (403), not reported as unknown", () => {
    expect(post("propose_global_mandate")).toMatchObject({ allow: false, why: "propose_global_mandate is WriteLocal" });
    expect((post("propose_global_mandate") as { unknown?: boolean }).unknown).toBeUndefined();
  });
  it("a read that annotations say writes a row is refused", () => {
    expect(post("refresh_bridge_operation")).toMatchObject({ allow: false });
  });
  it("a tool with no classification is refused as unclassified", () => {
    expect(post("mystery")).toMatchObject({ allow: false, why: "mystery is unclassified" });
  });
  it("an action staging doesn't have at all is unknown (answered 404 by the harness, never forwarded)", () => {
    expect(post("get_pending_changes")).toEqual({ allow: false, why: "get_pending_changes is not a known console action", unknown: true });
  });
  it("a refresh flag on an allowed read is refused", () => {
    expect(post("get_billing_status", { safe: "base-safe", refresh_index: true })).toMatchObject({ allow: false });
    expect(post("get_billing_status", { safe: "base-safe", refresh_index: false })).toEqual({ allow: true });
  });
  it("a body that isn't a plain JSON object is refused (review M7)", () => {
    for (const body of [null, "unparsed", [], 1]) expect(post("get_portfolio", body)).toMatchObject({ allow: false });
  });
  it("GETs are reads except /launch; every other method is refused", () => {
    expect(judge(policy, "GET", "/api/owner/billing", null)).toEqual({ allow: true });
    expect(judge(policy, "GET", "/launch", null)).toMatchObject({ allow: false });
    expect(judge(policy, "GET", "/launch/x", null)).toMatchObject({ allow: false });
    for (const m of ["PUT", "PATCH", "DELETE"]) expect(judge(policy, m, "/api/console/get_portfolio", {})).toMatchObject({ allow: false });
    expect(judge(policy, "POST", "/api/proposals/p/approve", {})).toMatchObject({ allow: false });
  });
  it("sources that can't be parsed refuse to start live mode", () => {
    expect(() => policyFrom("", "")).toThrow(/refusing to start live mode/);
  });
  it("the real Rust sources parse, and no known write is allowed", () => {
    const real = loadPolicy(path.resolve(__dirname, "../../../.."));
    expect(real.readConsole.size).toBeGreaterThan(20);
    for (const w of ["propose_global_mandate", "prepare_checkout", "finalize_checkout", "update_checkout_draft", "recheck_network_pause"]) {
      if (real.readConsole.has(w)) throw new Error(`${w} must not be allowed`);
    }
  });
});

describe("the browser guard", () => {
  it("only the design page on loopback at this port", () => {
    expect(browserAllowed({ host: "127.0.0.1:5274" }, 5274)).toBe(true);
    expect(browserAllowed({ host: "localhost:5274", origin: "http://localhost:5274", site: "same-origin" }, 5274)).toBe(true);
    expect(browserAllowed({ host: "127.0.0.1:5274", site: "none" }, 5274)).toBe(true);
  });
  it("refuses another host (DNS rebinding), another origin or a cross-site fetch", () => {
    expect(browserAllowed({ host: "evil.example:5274" }, 5274)).toBe(false);
    expect(browserAllowed({ host: "127.0.0.1:9999" }, 5274)).toBe(false);
    expect(browserAllowed({ host: "127.0.0.1:5274", origin: "http://evil.example" }, 5274)).toBe(false);
    expect(browserAllowed({ host: "127.0.0.1:5274", site: "cross-site" }, 5274)).toBe(false);
    expect(browserAllowed({ host: "127.0.0.1:5274", site: "same-site" }, 5274)).toBe(false);
    expect(browserAllowed({}, 5274)).toBe(false);
    expect(browserAllowed({ host: "127.0.0.1:5274" }, undefined)).toBe(false);
  });
});

describe("serving the sign page stays inside its folder (review M6)", () => {
  it("a sibling folder sharing the prefix, the folder itself and parents are outside", () => {
    expect(insideDir("/a/sign", "/a/sign/index.html")).toBe(true);
    expect(insideDir("/a/sign", "/a/sign-other/x")).toBe(false);
    expect(insideDir("/a/sign", "/a/sign")).toBe(false);
    expect(insideDir("/a/sign", "/a/sign/../secret")).toBe(false);
  });
});
