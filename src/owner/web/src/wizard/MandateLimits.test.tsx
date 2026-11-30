import { act, create } from "react-test-renderer";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { MandateLimits, limitsPending, shareOf } from "./MandateLimits";
import { withoutNoReviewLeftovers } from "../console/MandatePanel";
import { SigningCard } from "./Signing";
import type { ServedPresets } from "./presets";
import type { Stage } from "./types";

const presets: ServedPresets = {
  spec_revision: "t", money_unit: "USD",
  tiers: ["cautious", "balanced", "active"].map((id, i) => ({ id, values: {
    "global.caps.per_tx": { bps: 1000 * (i + 1) }, "global.caps.daily_deployment": { bps: 2500 },
    "global.review.mode": "veto_window", "global.review.window_s": "3600",
    "global.cadence.max_actions_per_day": "10", "global.scope.allow_debt_positions": "no" } })),
};
// The served reason, as `batch_prerequisites.mandate_why` carries it.
const WHY = "Your setup includes extra packages. Your agent uses them only within limits you set, so you sign those limits too. It is one more signature, in the same sitting as approving the setup.";
const mandateStage = { id: "mandate_signed", label: "Sign the mandate", authority: "needs_owner_signature", status: { kind: "waiting", on: "x", actor: "user" } } as Stage;
const flush = () => act(async () => { await Promise.resolve(); await Promise.resolve(); });

describe("#120: the mandate step on a setup with extra packages", () => {
  it("says the served reason beside the signing pointer", () => {
    const html = renderToStaticMarkup(<SigningCard st={mandateStage} stages={[mandateStage]} presets={presets} mandateWhy={WHY} />);
    expect(html).toContain(WHY);
  });

  it("shows no reason and no form when the mandate step is owed for another reason", () => {
    const html = renderToStaticMarkup(<SigningCard st={mandateStage} stages={[mandateStage]} presets={presets} mandateWhy={null} />);
    expect(html).not.toContain("extra packages");
    expect(html).not.toContain("data-limits");
  });

  it("counts only a pending global mandate proposal as ready", () => {
    expect(limitsPending([{ machine: "*global*", status: "pending" }])).toBe(true);
    expect(limitsPending([{ machine: "base-safe", status: "pending" }])).toBe(false);
    expect(limitsPending([{ machine: "*global*", status: "rejected" }])).toBe(false);
  });

  it("hides review settings beside no review in the proposal view", () => {
    const rows = withoutNoReviewLeftovers({ "global.review.mode": "no_review", "global.review.window_s": "none", "global.caps.per_tx": "100" });
    expect(Object.keys(rows)).toEqual(["global.review.mode", "global.caps.per_tx"]);
    const kept = { "global.review.mode": "veto_window", "global.review.window_s": "3600" };
    expect(withoutNoReviewLeftovers(kept)).toEqual(kept);
  });

  it("collects the limits when nothing is waiting, then hands back", async () => {
    const propose = vi.fn(async () => ({}));
    const onReady = vi.fn();
    let r!: ReturnType<typeof create>;
    await act(async () => { r = create(<MandateLimits why={WHY} presets={presets} onReady={onReady} propose={propose} readPending={async () => ({ proposals: [] })} />); });
    await flush();
    const input = r.root.findAll((n) => n.type === "input" && n.props.inputMode === "decimal")[0];
    await act(async () => { input.props.onChange({ target: { value: "2000" } }); });
    // Each preset card lists what it allows, from the served values, in dollars once an amount is typed.
    const points = r.root.findAllByType("li").map((n) => [n.props.children].flat().join(""));
    expect(points).toContain("Up to $200 (10%) per action");
    expect(points).toContain("Up to $500 (25%) a day");
    const button = r.root.findAllByType("button").find((b) => b.props.className === "wz-primary")!;
    await act(async () => { button.props.onClick(); });
    await flush();
    expect(propose).toHaveBeenCalledWith({ intent: "yield", intended_deposit: "2000", risk: "cautious" });
    expect(onReady).toHaveBeenCalled();
  });

  it("asks nothing when limits are already waiting to be signed", async () => {
    let r!: ReturnType<typeof create>;
    await act(async () => { r = create(<MandateLimits why={WHY} presets={presets} readPending={async () => ({ proposals: [{ machine: "*global*", status: "pending" }] })} />); });
    await flush();
    expect(r.root.findAllByType("input")).toHaveLength(0);
  });

  it("formats the per-action share only for a real amount", () => {
    expect(shareOf("", 1000)).toBeNull();
    expect(shareOf("0", 1000)).toBeNull();
    expect(shareOf("1000", 1000)).toBe("100");
  });
});

// The empty amount reads as empty ("Enter an amount", never a number), and the greyed button says
// what it waits for; the line goes once an amount is typed.
it("an empty amount is shown as empty and the waiting button says why", async () => {
  const { AMOUNT_NEEDED } = await import("./MandateLimits");
  let r!: ReturnType<typeof create>;
  try { sessionStorage.clear(); } catch { /* no storage */ }
  await act(async () => { r = create(<MandateLimits why={WHY} presets={presets} propose={vi.fn(async () => ({}))} readPending={async () => ({ proposals: [] })} />); });
  await flush();
  const input = r.root.findAll((n) => n.type === "input" && n.props.inputMode === "decimal")[0];
  expect(input.props.placeholder).toBe("Enter an amount");
  expect(input.props.placeholder).not.toMatch(/\d/);
  const button = () => r.root.findAllByType("button").find((b) => b.props.className === "wz-primary")!;
  expect(button().props.disabled).toBe(true);
  expect(JSON.stringify(r.toJSON())).toContain(AMOUNT_NEEDED);
  await act(async () => { input.props.onChange({ target: { value: "1500" } }); });
  expect(button().props.disabled).toBe(false);
  expect(JSON.stringify(r.toJSON())).not.toContain(AMOUNT_NEEDED);
});
