import { renderToStaticMarkup } from "react-dom/server";
import { act, create } from "react-test-renderer";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { GuardianPlanView, PLAN_READ_MS, SetupProtection } from "./SetupFunding";
import type { LiveSetupContext, SetupProtectionTransport } from "./setupIntegration";

vi.mock("../api", async original => ({ ...await original<typeof import("../api")>(), consoleCall: vi.fn(() => new Promise(() => {})) }));

// "The guardian funding plan could not be read" does not flash before the plan arrives: the error shows only after a read that really failed.
const ERROR = "What your protection wallet needs couldn’t be read.";
const scope = { safe: "eth-safe", chain: "mainnet", chainId: 1, address: "0x" + "1".repeat(40) };
const live = { status: null, recheck: vi.fn() } as unknown as LiveSetupContext;
// An explicit, empty session store: an unreadable store counts as a pending Enable, which is a different screen.
const data = new Map<string, string>();
beforeEach(() => { data.clear(); vi.stubGlobal("sessionStorage", { getItem: (k: string) => data.get(k) ?? null, setItem: (k: string, v: string) => { data.set(k, v); }, removeItem: (k: string) => { data.delete(k); } }); });
afterEach(() => vi.unstubAllGlobals());

describe("reading the guardian funding plan", () => {
  it("shows a quiet loading state while the plan is read, and the error only after a failure", () => {
    const props = { plan: null, busy: false, pending: false, onEnable: vi.fn(), onCheck: vi.fn() };
    const loading = renderToStaticMarkup(<GuardianPlanView {...props} planState="loading"/>);
    expect(loading).not.toContain(ERROR);
    expect(loading).toContain("Reading what your protection wallet needs…");
    expect(renderToStaticMarkup(<GuardianPlanView {...props} planState="failed"/>)).toContain(ERROR);
  });

  it("never flashes the error before the first read answers, and shows it once the read fails", async () => {
    let fail: (e: Error) => void = () => {};
    const protection = { plan: vi.fn(() => new Promise((_, reject) => { fail = reject; })), enable: vi.fn() } as unknown as SetupProtectionTransport;
    let view = create(<div/>);
    await act(async () => { view = create(<SetupProtection context={{ chain: "mainnet", chainId: 1, destination: scope }} live={live} protection={protection} navigate={vi.fn()}/>); });
    expect(JSON.stringify(view.toJSON())).not.toContain(ERROR);
    await act(async () => { fail(new Error("offline")); await Promise.resolve(); });
    expect(JSON.stringify(view.toJSON())).toContain(ERROR);
    await act(async () => view.unmount());
  });

  // The read is bounded, and a missing Safe scope is a plain message with an action, never "Reading…" forever.
  it("gives up on a plan read that never answers, and offers Check again", async () => {
    vi.useFakeTimers();
    try {
      const protection = { plan: vi.fn(() => new Promise(() => {})), enable: vi.fn() } as unknown as SetupProtectionTransport;
      let view = create(<div/>);
      await act(async () => { view = create(<SetupProtection context={{ chain: "mainnet", chainId: 1, destination: scope }} live={live} protection={protection} navigate={vi.fn()}/>); });
      expect(JSON.stringify(view.toJSON())).toContain("Reading what your protection wallet needs");
      await act(async () => { vi.advanceTimersByTime(PLAN_READ_MS + 1); await Promise.resolve(); });
      const text = JSON.stringify(view.toJSON());
      expect(text).toContain(ERROR);
      expect(text).toContain("Check again");
      await act(async () => view.unmount());
    } finally { vi.useRealTimers(); }
  });

  it("says so plainly when there is no Safe to read a plan for", async () => {
    const protection = { plan: vi.fn(), enable: vi.fn() } as unknown as SetupProtectionTransport;
    let view = create(<div/>);
    await act(async () => { view = create(<SetupProtection context={{ chain: "mainnet", chainId: 1 }} live={live} protection={protection} navigate={vi.fn()}/>); });
    const text = JSON.stringify(view.toJSON());
    expect(text).not.toContain("Reading what your protection wallet needs");
    expect(text).toContain(ERROR);
    expect(text).toContain("Check again");
    expect(protection.plan).not.toHaveBeenCalled();
    await act(async () => view.unmount());
  });
});
