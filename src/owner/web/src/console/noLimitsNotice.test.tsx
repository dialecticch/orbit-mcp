import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { GlobalMandateInfo } from "../api";

// With no limits anywhere, the page says plainly what that means for the agent and offers one next step.
const probe = vi.hoisted(() => ({ info: null as null | GlobalMandateInfo }));
vi.mock("../api", async original => ({ ...await original<typeof import("../api")>(), getGlobalMandate: vi.fn(async () => probe.info) }));
vi.mock("./MandatePanel", async original => ({ ...await original<typeof import("./MandatePanel")>(), MandatePanel: () => <div data-mandate-fields><input aria-label="Daily limit"/></div> }));
import { MandateSettings } from "./SettingsPanel";

const text = (view: ReactTestRenderer) => JSON.stringify(view.toJSON());
async function render(info: GlobalMandateInfo) {
  probe.info = info;
  let view!: ReactTestRenderer;
  await act(async () => { view = create(<MandateSettings onApprovals={() => {}}/>, { createNodeMock: () => ({ scrollIntoView: vi.fn(), querySelector: () => ({ focus: vi.fn() }) }) }); });
  return view;
}
beforeEach(() => { probe.info = null; });

describe("no limits set", () => {
  it("says transfers and swaps have no amount limit and offers Set limits", async () => {
    const view = await render({ active: false, schema: "per_chain", per_safe_limits: false } as GlobalMandateInfo);
    expect(text(view)).toContain("transfers and swaps have no amount limit");
    expect(text(view)).not.toContain("Global limits are not configured");
    const set = view.root.findAllByType("button").find(b => b.children.join("") === "Set limits");
    expect(set).toBeTruthy();
    await act(async () => { set!.props.onClick(); });
  });

  it("does not claim amounts are unlimited while a Safe has limits of its own, or when unknown", async () => {
    for (const per_safe_limits of [true, undefined]) {
      const view = await render({ active: false, schema: "per_chain", per_safe_limits } as GlobalMandateInfo);
      expect(text(view)).not.toContain("no amount limit");
      expect(text(view)).toContain("Global limits are not configured");
    }
  });
});
