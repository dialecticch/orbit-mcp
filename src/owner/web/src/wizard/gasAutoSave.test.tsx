import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { afterEach, expect, it, vi } from "vitest";
import { consoleCall } from "../api";
import { GasTopUp, type GasStatus } from "./GasTopUp";
vi.mock("../api", async original => ({ ...await original<typeof import("../api")>(), consoleCall: vi.fn() }));
// In a first setup's default path, Orbit's own gas amounts are saved as they are, without the screen; Approve lists
// them, and Change opens this screen.
const status = { chain: "base", draft: { chain: "base", values: { unit: "ETH", operator_amount: "0.0005", guardian_amount: "0.00025" }, revision: "r1", skipped: false, confirmed: null },
  confirmed_for_current_recipients: false, operator_address: "0x" + "1".repeat(40), guardian_address: "0x" + "2".repeat(40) } as unknown as GasStatus;
let view: ReactTestRenderer | undefined;
afterEach(async () => { await act(async () => view?.unmount()); view = undefined; vi.resetAllMocks(); });
it("saves Orbit's amounts once by itself when asked to", async () => {
  vi.mocked(consoleCall).mockImplementation((async (name: string) => { if (name === "save_gas_top_up_draft") return { ...status, confirmed_for_current_recipients: true }; throw new Error("Unexpected " + name); }) as never);
  const onReviewed = vi.fn();
  await act(async () => { view = create(<GasTopUp status={status} chain="base" onChanged={vi.fn()} onReviewed={onReviewed} autoSave/>); });
  await act(async () => { await Promise.resolve(); });
  expect(vi.mocked(consoleCall).mock.calls.filter(([n]) => n === "save_gas_top_up_draft")).toHaveLength(1);
  expect(onReviewed).toHaveBeenCalledOnce();
});
it("never saves by itself without being asked", async () => {
  await act(async () => { view = create(<GasTopUp status={status} chain="base" onChanged={vi.fn()} onReviewed={vi.fn()}/>); });
  expect(consoleCall).not.toHaveBeenCalled();
});
// A draft Orbit already holds as confirmed is never saved again (that would make the prepared approval stale).
it("never re-saves a draft that is already confirmed", async () => {
  await act(async () => { view = create(<GasTopUp status={{ ...status, confirmed_for_current_recipients: true }} chain="base" onChanged={vi.fn()} onReviewed={vi.fn()} autoSave/>); });
  await act(async () => { await Promise.resolve(); });
  expect(consoleCall).not.toHaveBeenCalled();
});
// Continue on a draft Orbit already holds as confirmed, unchanged, records the review without saving again.
it("Continue on an unchanged confirmed draft reviews it without saving", async () => {
  const confirmed = { ...status, confirmed_for_current_recipients: true } as GasStatus;
  const onReviewed = vi.fn();
  await act(async () => { view = create(<GasTopUp status={confirmed} chain="base" onChanged={vi.fn()} onReviewed={onReviewed}/>); });
  const go = view!.root.findAllByType("button").find(b => [b.props.children].flat().join("") === "Continue")!;
  await act(async () => { await go.props.onClick(); });
  expect(consoleCall).not.toHaveBeenCalled();
  expect(onReviewed).toHaveBeenCalledWith(confirmed);
});
