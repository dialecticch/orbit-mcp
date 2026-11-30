import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { consoleCall } from "../api";
import { StopFund } from "./StopFund";
vi.mock("../api", async original => ({ ...await original<typeof import("../api")>(), consoleCall: vi.fn() }));
// A read that fails or carries no figure keeps the last figure Orbit gave for this wallet, with a quiet "checking again".
const ADDRESS = "0x" + "2".repeat(40);
const good = { chain: "base", address: ADDRESS, kind: "gas_reserve", asset: "ETH", status: "short", balance_wei: "0", shortfall_wei: "700000000000000", send_amount: "0.0007" };
let view: ReactTestRenderer | undefined;
beforeEach(() => { vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] }); });
afterEach(async () => { await act(async () => view?.unmount()); view = undefined; vi.useRealTimers(); vi.resetAllMocks(); });
const text = () => JSON.stringify(view!.toJSON());
const settle = async () => { for (let i = 0; i < 5; i++) await act(async () => { await vi.advanceTimersByTimeAsync(0); await new Promise(r => setImmediate(r)); }); };
const poll = async () => { await act(async () => { await vi.advanceTimersByTimeAsync(5000); }); await settle(); };
it.each([
  ["a failed read", () => Promise.reject(new Error("timeout"))],
  ["a read without a figure", () => Promise.resolve({ operator_funding: { ...good, send_amount: undefined, shortfall_wei: undefined } })],
])("keeps the last figure through %s", async (_label, next) => {
  let n = 0;
  vi.mocked(consoleCall).mockImplementation((async () => (++n === 1 ? { operator_funding: good } : next())) as never);
  await act(async () => { view = create(<StopFund address={ADDRESS} chain="base" backup={null} lastSeen={null} />); });
  await settle();
  expect(text()).toContain("0.0007 ETH");
  await poll();
  expect(text()).toContain("0.0007 ETH");
  expect(text()).toContain("Checking again");
});
it("shows a new figure, and never another wallet's figure", async () => {
  let n = 0;
  vi.mocked(consoleCall).mockImplementation((async () => (++n === 1 ? { operator_funding: good } : { operator_funding: { ...good, shortfall_wei: "800000000000000", send_amount: "0.0008" } })) as never);
  await act(async () => { view = create(<StopFund address={ADDRESS} chain="base" backup={null} lastSeen={null} />); });
  await settle();
  await poll();
  expect(text()).toContain("0.0008 ETH");
  expect(text()).not.toContain("0.0007 ETH");
  const other = "0x" + "3".repeat(40);
  vi.mocked(consoleCall).mockImplementation((async () => Promise.reject(new Error("down"))) as never);
  await act(async () => { view!.update(<StopFund address={other} chain="base" backup={null} lastSeen={null} />); });
  await settle();
  expect(text()).not.toContain("0.0008 ETH");
});
// "About $X" under the amount when Orbit gives a USD figure for it; nothing when it doesn't.
it("shows About $ only from Orbit's own USD figure", async () => {
  vi.mocked(consoleCall).mockImplementation((async () => ({ operator_funding: { ...good, send_amount_usd: "2.50" } })) as never);
  await act(async () => { view = create(<StopFund address={ADDRESS} chain="base" backup={null} lastSeen={null} />); });
  await settle();
  expect(text()).toContain("About $2.50");
  vi.mocked(consoleCall).mockImplementation((async () => ({ operator_funding: { ...good, address: "0x" + "3".repeat(40) } })) as never);
  await act(async () => { view!.update(<StopFund address={"0x" + "3".repeat(40)} chain="base" backup={null} lastSeen={null} />); });
  await settle();
  expect(text()).not.toContain("About $");
});
