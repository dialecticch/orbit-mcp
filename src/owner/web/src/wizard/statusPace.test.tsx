import fs from "node:fs";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const callOrbit = vi.hoisted(() => vi.fn());
vi.mock("../transport", async original => ({ ...(await original<object>()), callOrbit }));

import type { WizardState } from "./types";
import { STATUS_POLL_MS, STATUS_POLL_RUNNING_MS, statusPoller, useSetupStatus } from "./useSetupStatus";
import { stepsKey } from "./stepsKey";
import type { OnboardingStatus } from "../api";

const status = { recovery_backup: { required: false, saved_by_user: false } } as unknown as OnboardingStatus;
const rail = (kind: string) => ({ stages: [{ id: "safe_deployed", status: { kind } }] }) as unknown as WizardState;

beforeEach(() => { vi.useFakeTimers(); callOrbit.mockReset(); callOrbit.mockImplementation(async () => ({ ok: true, json: async () => status })); });
afterEach(() => vi.useRealTimers());

/** The page: `live` while a setup run goes on, `kind` the state of its one step, `revision` the page's own recheck. */
function page() {
  let view: ReactTestRenderer;
  function Probe({ live, kind, revision }: { live: boolean; kind: string; revision: number }) {
    useSetupStatus("base", "t", true, revision, undefined, undefined, { live, steps: stepsKey(rail(kind)) });
    return null;
  }
  const show = async (live: boolean, kind: string, revision = 0) => {
    await act(async () => { if (view) view.update(<Probe {...{ live, kind, revision }} />); else view = create(<Probe {...{ live, kind, revision }} />); });
  };
  const wait = async (ms: number) => { await act(async () => { await vi.advanceTimersByTimeAsync(ms); }); };
  return { show, wait, close: () => act(() => view.unmount()) };
}

describe("setup status reads while a run is live", () => {
  it("come every 15 seconds instead of every 5", async () => {
    const p = page();
    await p.show(false, "pending"); await p.wait(0);
    expect(callOrbit).toHaveBeenCalledTimes(1);
    await p.wait(STATUS_POLL_MS);
    expect(callOrbit).toHaveBeenCalledTimes(2);
    await p.show(true, "pending");
    await p.wait(STATUS_POLL_MS); // the wait already begun keeps its length
    expect(callOrbit).toHaveBeenCalledTimes(3);
    await p.wait(STATUS_POLL_RUNNING_MS - 1);
    expect(callOrbit).toHaveBeenCalledTimes(3);
    await p.wait(1);
    expect(callOrbit).toHaveBeenCalledTimes(4);
    p.close();
  });

  it("follow a finished step at once", async () => {
    const p = page();
    await p.show(true, "active"); await p.wait(0);
    expect(callOrbit).toHaveBeenCalledTimes(1);
    await p.show(true, "done"); await p.wait(0);
    expect(callOrbit).toHaveBeenCalledTimes(2);
    p.close();
  });

  it("follow the end of the run at once, then every 5 seconds", async () => {
    const p = page();
    await p.show(true, "active"); await p.wait(0);
    await p.wait(2000);
    await p.show(false, "active", 1); await p.wait(0);
    expect(callOrbit).toHaveBeenCalledTimes(2);
    await p.wait(STATUS_POLL_MS);
    expect(callOrbit).toHaveBeenCalledTimes(3);
    await p.wait(STATUS_POLL_MS);
    expect(callOrbit).toHaveBeenCalledTimes(4);
    p.close();
  });

  it("follow the end of the run at once even when the page asks for no recheck", async () => {
    const p = page();
    await p.show(true, "active"); await p.wait(0);
    await p.wait(2000);
    await p.show(false, "active"); await p.wait(0);
    expect(callOrbit).toHaveBeenCalledTimes(2);
    p.close();
  });

  it("without a run, a step change alone adds no read", async () => {
    const p = page();
    await p.show(false, "active"); await p.wait(0);
    await p.show(false, "done"); await p.wait(0);
    expect(callOrbit).toHaveBeenCalledTimes(1);
    p.close();
  });
});

it("a step that finishes during a read is read again after 5 seconds, not 15", async () => {
  const done: (() => void)[] = [];
  const poller = statusPoller(() => new Promise(resolve => done.push(() => resolve(status))), () => {}, () => STATUS_POLL_RUNNING_MS);
  poller.start();
  poller.stepDone();
  expect(done).toHaveLength(1);
  done[0]();
  await vi.advanceTimersByTimeAsync(STATUS_POLL_MS);
  expect(done).toHaveLength(2);
  done[1]();
  await vi.advanceTimersByTimeAsync(STATUS_POLL_RUNNING_MS - 1);
  expect(done).toHaveLength(2);
  await vi.advanceTimersByTimeAsync(1);
  expect(done).toHaveLength(3);
  poller.stop();
});

it("the setup page slows the reads only while its own setup request is open", () => {
  const wizard = fs.readFileSync(new URL("./Wizard.tsx", import.meta.url), "utf8");
  expect(wizard).toContain("{ live: running, steps: stepsKey(rail) }");
  // `running` belongs to that request alone: the waits for fees and for the plan never set it.
  expect(wizard.match(/setRunning\(/g)).toHaveLength(2);
});
