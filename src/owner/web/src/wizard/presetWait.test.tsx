import { act, create } from "react-test-renderer";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { ServedPresets } from "./presets";

// The care level also sets the wait between actions, so the user chooses it by choosing the preset (Orbit never picks it).
// Values are the module's existing choices: 600 / 120 / 30 seconds.
vi.mock("../components/WaitChoice", async (orig) => ({ ...(await orig<typeof import("../components/WaitChoice")>()), saveWaitChoice: vi.fn(async () => {}) }));
const { saveWaitChoice } = await import("../components/WaitChoice");
const { MandateLimits, PRESET_WAIT } = await import("./MandateLimits");

const presets: ServedPresets = {
  spec_revision: "t", money_unit: "USD",
  tiers: ["cautious", "balanced", "active"].map((id) => ({ id, values: {
    "global.caps.per_tx": { bps: 1000 }, "global.caps.daily_deployment": { bps: 2500 },
    "global.review.mode": "veto_window", "global.cadence.max_actions_per_day": "10" } })),
};
const flush = () => act(async () => { await Promise.resolve(); await Promise.resolve(); });
afterEach(() => vi.clearAllMocks());

async function mount(props: { waitChainId?: number; onReady?: () => void }) {
  let r!: ReturnType<typeof create>;
  const propose = vi.fn(async () => ({ proposal_id: "p1" }));
  await act(async () => { r = create(<MandateLimits why="Why." presets={presets} propose={propose} readPending={async () => ({ proposals: [] })} {...props} />); });
  await flush();
  const input = r.root.findAll((n) => n.type === "input" && n.props.inputMode === "decimal")[0];
  await act(async () => { input.props.onChange({ target: { value: "2000" } }); });
  return { r, propose };
}
const pick = async (r: ReturnType<typeof create>, id: string) => {
  const radios = r.root.findAll((n) => n.type === "input" && n.props.type === "radio");
  await act(async () => { radios[["cautious", "balanced", "active"].indexOf(id)].props.onChange(); });
};
const submit = async (r: ReturnType<typeof create>) => {
  const button = r.root.findAllByType("button").find((b) => b.props.className === "wz-primary")!;
  await act(async () => { button.props.onClick(); });
  await flush();
};

describe("the care level sets the wait", () => {
  it("maps each preset to an existing wait", () => {
    expect(PRESET_WAIT).toEqual({ cautious: 600, balanced: 120, active: 30 });
  });

  it("lists the wait on each card", async () => {
    const { r } = await mount({});
    const points = r.root.findAllByType("li").map((n) => [n.props.children].flat().join(""));
    expect(points).toContain("Waits 10 minutes before repeating an action");
    expect(points).toContain("Waits 2 minutes before repeating an action");
    expect(points).toContain("Waits 30 seconds before repeating an action");
  });

  it("saves the chosen preset's wait after the limits are proposed", async () => {
    const { r, propose } = await mount({ waitChainId: 8453 });
    await pick(r, "balanced");
    await submit(r);
    expect(propose).toHaveBeenCalled();
    expect(saveWaitChoice).toHaveBeenCalledWith(8453, 120, expect.any(AbortSignal));
  });

  it("keeps the limits set when saving the wait fails", async () => {
    vi.mocked(saveWaitChoice).mockRejectedValueOnce(new Error("refused"));
    const onReady = vi.fn();
    const { r } = await mount({ waitChainId: 8453, onReady });
    await submit(r);
    expect(onReady).toHaveBeenCalled();
    expect(r.root.findAll((n) => n.props.role === "alert")).toHaveLength(0);
  });

  // A wait save that never answers can't keep the limits form busy; Approve asks for the wait instead.
  it("moves on when saving the wait doesn't answer", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      vi.mocked(saveWaitChoice).mockImplementationOnce(() => new Promise(() => {}));
      const onReady = vi.fn();
      const { r } = await mount({ waitChainId: 8453, onReady });
      await submit(r);
      expect(onReady).not.toHaveBeenCalled();
      await act(async () => { await vi.advanceTimersByTimeAsync(10_000); });
      await flush();
      expect(onReady).toHaveBeenCalled();
      // The stalled save is cancelled, so it can't overwrite a wait the user picks on Approve.
      const calls = vi.mocked(saveWaitChoice).mock.calls;
      const signal = (calls[calls.length - 1] as unknown[])[2] as AbortSignal | undefined;
      expect(signal?.aborted).toBe(true);
    } finally { vi.useRealTimers(); }
  });

  // Orbit serves each tier's wait; the page uses Orbit's value when it is there.
  it("uses the wait Orbit serves with a tier", async () => {
    const served = { ...presets, tiers: presets.tiers.map((t) => ({ ...t, wait_seconds: t.id === "balanced" ? 600 : 30 })) } as ServedPresets;
    let r!: ReturnType<typeof create>;
    await act(async () => { r = create(<MandateLimits why="Why." presets={served} propose={async () => ({ proposal_id: "p" })} readPending={async () => ({ proposals: [] })} waitChainId={8453} />); });
    await flush();
    const points = r.root.findAllByType("li").map((n) => [n.props.children].flat().join(""));
    expect(points).toContain("Waits 10 minutes before repeating an action");
    expect(points).not.toContain("Waits 2 minutes before repeating an action");
    const input = r.root.findAll((n) => n.type === "input" && n.props.inputMode === "decimal")[0];
    await act(async () => { input.props.onChange({ target: { value: "2000" } }); });
    await pick(r, "balanced");
    await submit(r);
    expect(saveWaitChoice).toHaveBeenCalledWith(8453, 600, expect.any(AbortSignal));
  });

  it("saves no wait without a network", async () => {
    const { r } = await mount({});
    await submit(r);
    expect(saveWaitChoice).not.toHaveBeenCalled();
  });
});
