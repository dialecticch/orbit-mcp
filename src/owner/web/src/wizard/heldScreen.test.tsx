import { act, create } from "react-test-renderer";
import { afterEach, expect, it, vi } from "vitest";
import { useHeld } from "./useHeld";
// A screen that is only a passing state (the proposal-key step before Gas top-ups) shows once it has held for a moment.
afterEach(() => vi.useRealTimers());
function Probe({ on }: { on: boolean }) { return <span>{useHeld(on, 1000) ? "shown" : "waiting"}</span>; }
it("shows only after the condition has held, and drops at once", async () => {
  vi.useFakeTimers();
  let view!: ReturnType<typeof create>;
  await act(async () => { view = create(<Probe on={true}/>); });
  expect(JSON.stringify(view.toJSON())).toContain("waiting");
  await act(async () => { await vi.advanceTimersByTimeAsync(1000); });
  expect(JSON.stringify(view.toJSON())).toContain("shown");
  await act(async () => { view.update(<Probe on={false}/>); });
  expect(JSON.stringify(view.toJSON())).toContain("waiting");
  await act(async () => { view.update(<Probe on={true}/>); });
  await act(async () => { await vi.advanceTimersByTimeAsync(300); });
  await act(async () => { view.update(<Probe on={false}/>); });
  await act(async () => { await vi.advanceTimersByTimeAsync(1000); });
  expect(JSON.stringify(view.toJSON())).toContain("waiting");
});
