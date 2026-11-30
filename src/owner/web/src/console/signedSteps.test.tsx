import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { SignedSteps, textStep, typedStep } from "./SignedSteps";
import { setupCallLabel } from "../wizard/SetupEffects";

// A step's plain line must be safe on its own, without leaning on the server's allow-list: high-risk Safe calls are named
// plainly, a call whose target is not this Safe or its module is never given a friendly label, and older text-only steps are
// parsed where they can be.
const safe = "0x" + "1".repeat(40), module = "0x" + "2".repeat(40), other = "0x" + "9".repeat(40);
const scope = { safe, module };
const OTHER = "Another change. Check the technical details";
const call = (to: string, sig: string, args: string[] = [], summary = sig) => ({ to, sig, args, summary });

describe("plain step labels", () => {
  it("names high-risk Safe calls plainly", () => {
    expect(typedStep(call(safe, "enableModule(address)", [module]), scope).label).toBe("Turn on Orbit for your wallet");
    expect(typedStep(call(safe, "enableModule(address)", [other]), scope).label).toBe("Give another contract control of your wallet");
    expect(typedStep(call(safe, "disableModule(address,address)", [safe, module]), scope).label).toBe("Remove another contract’s control of your wallet");
    for (const sig of ["addOwnerWithThreshold(address,uint256)", "removeOwner(address,address,uint256)", "swapOwner(address,address,address)", "changeThreshold(uint256)"])
      expect(typedStep(call(safe, sig), scope).label).toBe("Change who approves for your wallet");
    expect(typedStep(call(safe, "setGuard(address)", [other]), scope).label).toBe("Let another contract block or allow your wallet’s transactions");
    expect(typedStep(call(safe, "setFallbackHandler(address)", [other]), scope).label).toBe("Change which contract answers calls your wallet doesn’t know");
    expect(typedStep(call(other, "multiSend(bytes)", ["0x"], "delegatecall to MultiSend"), scope).label).toBe("Let another contract act with your wallet’s full authority");
  });

  it("never gives a friendly label to an unknown call or another target, and opens the details", () => {
    expect(typedStep(call(module, "setSomethingNew(uint256)", ["1"]), scope)).toMatchObject({ label: OTHER, open: true });
    expect(typedStep(call(other, "setSwapCooldownDuration(uint256)", ["60"], "Set the swap wait"), scope)).toMatchObject({ label: OTHER, open: true });
    expect(typedStep(call(other, "approve(address,uint256)", [other, "1"]), scope).label).toBe(OTHER);
    const html = renderToStaticMarkup(<SignedSteps steps={[typedStep(call(other, "approve(address,uint256)", [other, "1"]), scope)]}/>);
    expect(html).toMatch(/<details[^>]*open=""/);
    const known = renderToStaticMarkup(<SignedSteps steps={[typedStep(call(module, "setAllowedInstrRoot(bytes32)", ["0x" + "a".repeat(64)]), scope)]}/>);
    expect(known).not.toMatch(/<details[^>]*open=""/);
  });

  it("shows the server’s plain summary on the visible line, and one label per step across pages", () => {
    expect(typedStep(call(module, "clearFeedRoute(address)", [other], "Remove the reviewed token feed route; positions are not withdrawn"), scope).label)
      .toBe("Remove the reviewed token feed route; positions are not withdrawn");
    const technical = "setAllowedInstrRoot(0x240c…) — LAST, after the config it needs; locally transpiled at integrations ref MakinaHQ/x@abc / transpiler rev 1";
    const root = typedStep(call(module, "setAllowedInstrRoot(bytes32)", ["0x" + "2".repeat(64)], technical), scope);
    expect(root.label).toBe("Turn on the new instructions for your agent");
    expect(setupCallLabel({ to: module, sig: "setAllowedInstrRoot(bytes32)", args: ["0x" + "2".repeat(64)], summary: technical }, scope).label).toBe(root.label);
    expect(setupCallLabel({ to: safe, sig: "enableModule(address)", args: [module], summary: "x" }, scope).label).toBe(typedStep(call(safe, "enableModule(address)", [module]), scope).label);
  });

  it("parses older text-only steps where it can", () => {
    expect(textStep(`[1] to=${module}: setAllowedInstrRoot(0x${"a".repeat(64)}) — LAST, after the config it needs`, scope).label).toBe("Turn on the new instructions for your agent");
    expect(textStep(`[2] to=${module}: Remove the reviewed token feed route; positions are not withdrawn`, scope).label).toBe("Remove the reviewed token feed route; positions are not withdrawn");
    expect(textStep(`[3] to=${other}: setSwapCooldownDuration(60)`, scope)).toMatchObject({ label: OTHER, open: true });
    expect(textStep("something unrecognised", scope)).toMatchObject({ label: OTHER, open: true });
  });
});

// The setup review, where owners sign enableModule, applies the same target and module rule as Pending changes.
import { SetupEffects } from "../wizard/SetupEffects";
import type { SetupArtifact } from "../wizard/setupIntegration";
const identity = { safe: "base-safe", expected_safe: safe, expected_chain_id: 8453, safe_tx_hash: "0x" + "2".repeat(64) };
const operator = "0x" + "4".repeat(40), guardian = "0x" + "5".repeat(40);
function setupPage(calls: { to: string; sig: string; args: string[]; summary: string }[], reviewModule: string | null = module): string {
  const artifact = { identity, json: "x", body: { reviewed_batch: identity, tx_builder_json: {}, effect_review: { packages: [], calls, permissions: [], operator, guardian, ...(reviewModule ? { module: reviewModule } : {}) } } } as unknown as SetupArtifact;
  return renderToStaticMarkup(<SetupEffects artifact={artifact} exportMode/>);
}
describe("the setup review's labels", () => {
  it("says a module that is not Orbit's gets control, plainly", () => {
    const html = setupPage([call(safe, "enableModule(address)", [other])]);
    expect(html).toContain("Give another contract control of your wallet");
    expect(html).not.toContain("Turn on Orbit for your wallet");
    expect(setupPage([call(safe, "enableModule(address)", [module])])).toContain("Turn on Orbit for your wallet");
    // With no module on record, it never claims Orbit's.
    expect(setupPage([call(safe, "enableModule(address)", [module])], null)).toContain("Give another contract control of your wallet");
  });
  it("gives no friendly label to a known selector aimed at another target", () => {
    const html = setupPage([call(other, "addOperator(address)", [operator]), call(other, "setMaxSwapLossBps(uint256)", ["50"])]);
    expect(html).not.toContain("Authorize your agent’s wallet");
    expect(html).not.toContain("Swap loss cap");
    expect(html.match(/Another change\. Check the technical details/g)?.length).toBe(2);
    expect(html).toContain("addOperator(address)");
  });
  it("names multiSend as full authority", () => {
    expect(setupPage([call(safe, "multiSend(bytes)", ["0x"])])).toContain("Let another contract act with your wallet’s full authority");
  });
  it("says “your” agent wallet and guardian only for the configured ones", () => {
    const html = setupPage([call(module, "addOperator(address)", [operator]), call(module, "addGuardian(address)", [guardian]), call(module, "addOperator(address)", [other]), call(module, "addGuardian(address)", [other])]);
    expect(html).toContain("Authorize your agent’s wallet");
    expect(html).toContain("Authorize your protection wallet");
    expect(html).toContain("Add an agent’s wallet");
    expect(html).toContain("Add a protection wallet");
  });
});

describe("label lookups", () => {
  it("never labels inherited names like toString or __proto__", () => {
    for (const name of ["toString", "valueOf", "constructor", "__proto__", "hasOwnProperty"])
      expect(typedStep(call(module, `${name}()`, []), scope)).toMatchObject({ label: OTHER, open: true });
  });
  it("does not assume who is being authorized in Pending changes", () => {
    expect(typedStep(call(module, "addOperator(address)", [other]), scope).label).toBe("Add an agent’s wallet");
    expect(typedStep(call(module, "addGuardian(address)", [other]), scope).label).toBe("Add a protection wallet");
  });
});

describe("rc.2 review minors", () => {
  // A typed step whose sig does not parse never takes its name from the server summary.
  it("does not read the function name from the summary when a typed sig fails to parse", () => {
    expect(typedStep(call(safe, "0x610b5925", [module], `enableModule(${module}) — activate the module`), scope)).toMatchObject({ label: OTHER, open: true });
    // Text-only steps (no typed sig) still read it from their text.
    expect(textStep(`[1] to=${safe}: enableModule(${module})`, scope).label).toBe("Turn on Orbit for your wallet");
  });
  // A foreign module's address is in the details, so they open.
  it("opens the details when a module that is not Orbit's is enabled", () => {
    expect(typedStep(call(safe, "enableModule(address)", [other]), scope)).toMatchObject({ label: "Give another contract control of your wallet", open: true });
    expect(typedStep(call(safe, "enableModule(address)", [module]), scope).open).toBeFalsy();
  });
});

describe("rc.2 review Minor 4: the setup page's groups and older reviews", () => {
  function page(calls: { to: string; sig: string; args: string[]; summary: string }[], body: Record<string, unknown> = {}, effectModule: string | null = module): string {
    const artifact = { identity, json: "x", body: { reviewed_batch: identity, tx_builder_json: {}, ...body, effect_review: { packages: [], calls, permissions: [], operator, guardian, ...(effectModule ? { module: effectModule } : {}) } } } as unknown as SetupArtifact;
    return renderToStaticMarkup(<SetupEffects artifact={artifact} exportMode/>);
  }
  const heading = (html: string, label: string) => html.split(/<h3>/).slice(1).find(section => section.includes(label))?.split("</h3>")[0];
  it("groups by target and function, never by name alone", () => {
    const html = page([call(other, "setMaxSwapLossBps(uint256)", ["50"]), call(module, "setMaxSwapLossBps(uint256)", ["50"])]);
    expect(heading(html, "Another change")).toBe("Other changes");
    expect(heading(html, "Swap loss cap")).toBe("Loss limits");
  });
  it("labels a review saved before rc.2 plainly, from the module it recorded", () => {
    const contracts = { contracts: { safe: `https://basescan.org/address/${safe}#code`, module: `https://basescan.org/address/${module}#code` } };
    const html = page([call(safe, "enableModule(address)", [module]), call(module, "setMaxSwapLossBps(uint256)", ["50"]), call(module, "addOperator(address)", [operator])], contracts, null);
    expect(html).toContain("Turn on Orbit for your wallet");
    expect(html).toContain("Swap loss cap");
    expect(html).toContain("Authorize your agent’s wallet");
    expect(html).not.toContain("Another change");
    // A recorded Safe that is not this review's Safe is not trusted for the module.
    const mismatched = { contracts: { safe: `https://basescan.org/address/${other}#code`, module: `https://basescan.org/address/${module}#code` } };
    expect(page([call(module, "setMaxSwapLossBps(uint256)", ["50"])], mismatched, null)).toContain("Another change");
  });
});
