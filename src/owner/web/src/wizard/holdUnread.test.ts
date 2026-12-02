import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { holdUnreadFacts, nextPollMs } from "./holdUnread";
import { statusPoller, type StatusRead } from "./useSetupStatus";
import type { OnboardingStatus } from "../api";

// after the setup batch ran, a status read whose chain checks were refused ("too many requests") came back with
// execution_confirmed null ("can't check right now"). The page read null as "not executed", left Protect for Approve, and
// its next refresh repeated the same burst of reads, so it looped. A fact Orbit could not determine never undoes one it
// already reported; the page keeps the last known step and says it is checking.

const base = {
  safe: "0xsafe", quick_setup: {}, recovery_backup: { required: false, saved_by_user: true },
  stages: [{ stage: "module_deployed", label: "Module", state: "done", actor: "orbit", what: "" },
    { stage: "ownership_transferred", label: "Handoff", state: "done", actor: "orbit", what: "" },
    { stage: "feed_live", label: "Feed", state: "active", actor: "orbit", what: "" }],
  batch_prerequisites: {
    machine: "m1", chain: "base", safe_address: "0xsafe", credential_saved: true, missing_packages: [],
    execution_confirmed: true, first_setup_complete: false, local_root_active: true,
    handoff: { state: "confirmed" },
    mandate: { required: true, drafted: true, pending_proposal: false, answers_needed: false },
  },
} as unknown as OnboardingStatus;

/** The same Safe, read while the network refused Orbit's checks. */
function unread(): OnboardingStatus {
  const s = structuredClone(base) as any;
  s.batch_prerequisites.execution_confirmed = null;
  s.batch_prerequisites.first_setup_complete = null;
  s.batch_prerequisites.local_root_active = false;
  s.batch_prerequisites.handoff = { state: "unknown" };
  s.batch_prerequisites.mandate = { required: true, drafted: null, pending_proposal: null, answers_needed: null };
  s.stages[0].state = "unknown";
  return s;
}

describe("facts Orbit could not determine", () => {
  it("never undo the step already reached", () => {
    const { status, held } = holdUnreadFacts(base, unread());
    const bp = status.batch_prerequisites!;
    expect(held).toBe(true);
    expect(bp.execution_confirmed).toBe(true);
    expect(bp.local_root_active).toBe(true);
    expect(bp.first_setup_complete).toBe(false);
    expect(bp.handoff?.state).toBe("confirmed");
    expect(bp.mandate).toMatchObject({ drafted: true, pending_proposal: false, answers_needed: false });
    expect(status.stages![0].state).toBe("done");
  });

  it("are left as they are when there is nothing known to keep", () => {
    const fresh = unread();
    const { status, held } = holdUnreadFacts(null, fresh);
    expect(held).toBe(false);
    expect(status).toBe(fresh);
  });

  it("are never filled in from another Safe or network", () => {
    const other = unread() as any;
    other.batch_prerequisites.machine = "m2";
    expect(holdUnreadFacts(base, other).held).toBe(false);
    const elsewhere = unread() as any;
    elsewhere.batch_prerequisites.chain = "arbitrum";
    expect(holdUnreadFacts(base, elsewhere).held).toBe(false);
  });

  it("give way to a real answer, even one that goes back", () => {
    const fresh = structuredClone(base) as any;
    fresh.batch_prerequisites.execution_confirmed = false;
    fresh.stages[0].state = "pending";
    const { status, held } = holdUnreadFacts(base, fresh);
    expect(held).toBe(false);
    expect(status.batch_prerequisites!.execution_confirmed).toBe(false);
    expect(status.stages![0].state).toBe("pending");
  });
});

describe("the gas Orbit read on the agent's wallet", () => {
  const withGas = (balance?: string | null) => {
    const s = structuredClone(base) as any;
    s.operator_funding = balance === undefined ? undefined : { chain: "base", asset: "ETH", balance_wei: balance };
    return s as OnboardingStatus;
  };
  it("is kept when a read comes back without it, so the page never flips back to checking", () => {
    const before = withGas("730000000000000");
    for (const fresh of [withGas(undefined), withGas(null)]) {
      const { status, held } = holdUnreadFacts(before, fresh);
      expect(held).toBe(true);
      expect((status as any).operator_funding.balance_wei).toBe("730000000000000");
    }
  });
  it("gives way to a real reading, and is never taken from another network", () => {
    expect((holdUnreadFacts(withGas("730000000000000"), withGas("0")).status as any).operator_funding.balance_wei).toBe("0");
    const elsewhere = withGas(undefined) as any;
    elsewhere.batch_prerequisites.chain = "arbitrum";
    expect(holdUnreadFacts(withGas("730000000000000"), elsewhere).held).toBe(false);
  });
});

describe("the setup status poller with a status that flips between known and could-not-determine", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  it("keeps the step and says it is checking", async () => {
    let n = 0;
    const seen: StatusRead[] = [];
    const poller = statusPoller(async () => (n++ % 2 === 0 ? base : unread()), r => seen.push(r));
    poller.start();
    for (let i = 0; i < 6; i++) await vi.advanceTimersByTimeAsync(60_000);
    poller.stop();
    const answers = seen.filter(r => !r.checking && r.data);
    expect(answers.length).toBeGreaterThanOrEqual(4);
    for (const r of answers) {
      expect(r.data!.batch_prerequisites!.execution_confirmed).toBe(true);
      expect(r.data!.stages![0].state).toBe("done");
    }
    expect(answers.some(r => r.held)).toBe(true);
    expect(answers.filter(r => !r.held).every(r => r.data === base)).toBe(true);
  });

  it("waits longer after each read that failed or could not determine, and is back to normal after a clean one", async () => {
    const script: ("ok" | "unread" | "fail")[] = ["ok", "fail", "unread", "fail", "fail", "fail", "ok", "ok"];
    const at: number[] = [];
    let i = 0;
    const poller = statusPoller(async () => {
      at.push(Date.now());
      const step = script[Math.min(i++, script.length - 1)];
      if (step === "fail") throw new Error("HTTP 429 too many requests");
      return step === "ok" ? base : unread();
    }, () => {});
    poller.start();
    await vi.advanceTimersByTimeAsync(400_000);
    poller.stop();
    const gaps = at.slice(1, 8).map((t, k) => t - at[k]);
    expect(gaps).toEqual([5000, 10_000, 20_000, 40_000, 60_000, 60_000, 5000]);
  });
});

describe("the poll delay", () => {
  it("doubles from the normal pace and stops at a minute", () => {
    expect([0, 1, 2, 3, 4, 9].map(f => nextPollMs(5000, f))).toEqual([5000, 10_000, 20_000, 40_000, 60_000, 60_000]);
  });
});
