import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { statusPoller, type StatusRead } from "./useSetupStatus";
import type { OnboardingStatus } from "../api";

// "Setup status could not be read." clears after repeated presses of "Check again": a press does not abort an in-flight read
// in a way that stops any read from finishing.
describe("the setup status poller", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  const status = { recovery_backup: { required: false, saved_by_user: false } } as unknown as OnboardingStatus;

  it("lets a read in flight finish when the owner presses Check again", async () => {
    const reads: { signal: AbortSignal; resolve: (s: OnboardingStatus) => void; reject: (e: Error) => void }[] = [];
    const read = (signal: AbortSignal) => new Promise<OnboardingStatus>((resolve, reject) => { reads.push({ signal, resolve, reject }); });
    const seen: StatusRead[] = [];
    const poller = statusPoller(read, r => seen.push(r));
    poller.start();
    reads[0].reject(new Error("down"));
    await vi.advanceTimersByTimeAsync(0);
    expect(seen[seen.length - 1]).toMatchObject({ data: null, error: "down", checking: false });

    // After a failed read the next poll waits twice as long, and it is slow. The user presses Check again three
    // times meanwhile.
    await vi.advanceTimersByTimeAsync(10_000);
    expect(reads).toHaveLength(2);
    expect(seen[seen.length - 1]).toMatchObject({ error: "down", checking: true });
    for (let i = 0; i < 3; i++) { poller.checkNow(); await vi.advanceTimersByTimeAsync(8_000); }
    expect(reads).toHaveLength(2);
    expect(reads[1].signal.aborted).toBe(false);

    reads[1].resolve(status);
    await vi.advanceTimersByTimeAsync(0);
    expect(seen[seen.length - 1]).toEqual({ data: status, error: null, checking: false, startedAt: expect.any(Number) });
    poller.stop();
  });

  it("checks at once when nothing is in flight", async () => {
    const read = vi.fn(async () => status);
    const poller = statusPoller(read, () => {});
    poller.start();
    await vi.advanceTimersByTimeAsync(0);
    expect(read).toHaveBeenCalledTimes(1);
    poller.checkNow();
    await vi.advanceTimersByTimeAsync(0);
    expect(read).toHaveBeenCalledTimes(2);
    poller.stop();
  });

  it("after stop (the page unmounts) aborts the read in flight, reports nothing more and reads no more", async () => {
    const reads: { signal: AbortSignal; resolve: (s: OnboardingStatus) => void }[] = [];
    const read = (signal: AbortSignal) => new Promise<OnboardingStatus>(resolve => { reads.push({ signal, resolve }); });
    const seen: StatusRead[] = [];
    const poller = statusPoller(read, r => seen.push(r));
    poller.start();
    const before = seen.length;
    poller.stop();
    expect(reads[0].signal.aborted).toBe(true);
    reads[0].resolve(status);
    await vi.advanceTimersByTimeAsync(60_000);
    poller.checkNow();
    await vi.advanceTimersByTimeAsync(0);
    expect(seen.length).toBe(before);
    expect(reads).toHaveLength(1);
  });

  it("gives up on a read after 30 seconds and says so", async () => {
    const read = (signal: AbortSignal) => new Promise<OnboardingStatus>((_, reject) => signal.addEventListener("abort", () => reject(new Error("aborted"))));
    const seen: StatusRead[] = [];
    const poller = statusPoller(read, r => seen.push(r));
    poller.start();
    await vi.advanceTimersByTimeAsync(30_000);
    expect(seen[seen.length - 1]?.error).toMatch(/did not answer within 30 seconds/);
    poller.stop();
  });
});

describe("the setup status trouble card", () => {
  it("shows that a check is under way instead of offering a press that would restart it", async () => {
    const { readFileSync } = await import("node:fs");
    const src = readFileSync(new URL("./Wizard.tsx", import.meta.url), "utf8");
    expect(src).toContain('primary={setupStatus.checking ? {label: "Checking…", disabled: true} : {label: "Check again", onClick: recheck}}');
  });
});

// A failed read keeps the last good answer, so the page keeps the funding address, QR and amount on screen with a quiet notice instead of an error.
it("keeps the last good answer through a failed read", async () => {
  vi.useFakeTimers();
  const status = { recovery_backup: { required: false, saved_by_user: false } } as unknown as OnboardingStatus;
  let n = 0;
  const seen: StatusRead[] = [];
  const poller = statusPoller(async () => { if (++n === 2) throw new Error("down"); return status; }, r => seen.push(r));
  poller.start();
  await vi.advanceTimersByTimeAsync(0);
  await vi.advanceTimersByTimeAsync(5000);
  expect(seen[seen.length - 1]).toMatchObject({ data: status, error: "down", checking: false });
  poller.stop();
  vi.useRealTimers();
});
