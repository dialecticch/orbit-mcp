import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { consoleCall } from "../api";
vi.mock("../api", async original => ({ ...await original<typeof import("../api")>(), consoleCall: vi.fn() }));
vi.mock("wagmi", async () => { const { createContext } = await import("react"); return {
  WagmiContext: createContext({}), useAccount: () => ({ isConnected: true, chainId: 8453 }),
  useSendTransaction: () => ({ sendTransactionAsync: vi.fn() }), useSwitchChain: () => ({ switchChainAsync: vi.fn() }) }; });
vi.mock("@rainbow-me/rainbowkit", () => ({ useConnectModal: () => ({ openConnectModal: vi.fn() }) }));
const { StopFund } = await import("./StopFund");
// The funding screen offers to send Orbit's live figure from the connected wallet; never a held-over one.
const ADDRESS = "0x" + "2".repeat(40);
const good = { chain: "base", address: ADDRESS, kind: "gas_reserve", asset: "ETH", status: "short", balance_wei: "0", shortfall_wei: "700000000000000", send_amount: "0.0007" };
let view: ReactTestRenderer | undefined;
beforeEach(() => { vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] }); });
afterEach(async () => { await act(async () => view?.unmount()); view = undefined; vi.useRealTimers(); vi.resetAllMocks(); });
const settle = async () => { for (let i = 0; i < 5; i++) await act(async () => { await vi.advanceTimersByTimeAsync(0); await new Promise(r => setImmediate(r)); }); };
const sendButton = () => view!.root.findAllByType("button").find(b => /from your wallet/.test([b.props.children].flat().join("")));
it("offers Send … from your wallet with Orbit's figure, and not while only the last figure is held", async () => {
  let n = 0;
  vi.mocked(consoleCall).mockImplementation((async () => (++n === 1 ? { operator_funding: good } : Promise.reject(new Error("down")))) as never);
  await act(async () => { view = create(<StopFund address={ADDRESS} chain="base" backup={null} lastSeen={null}/>); });
  await settle();
  expect([sendButton()!.props.children].flat().join("")).toBe("Send 0.0007 ETH from your wallet");
  await act(async () => { await vi.advanceTimersByTimeAsync(5000); }); await settle();
  expect(JSON.stringify(view!.toJSON())).toContain("Checking again");
  expect(sendButton()).toBeUndefined();
});
it("never offers the button for a funding block about another wallet or network (review M6g)", async () => {
  for (const other of [{ address: "0x" + "3".repeat(40) }, { chain: "mainnet" }]) {
    vi.mocked(consoleCall).mockImplementation((async () => ({ operator_funding: { ...good, ...other } })) as never);
    await act(async () => { view = create(<StopFund address={ADDRESS} chain="base" backup={null} lastSeen={null}/>); });
    await settle();
    expect(sendButton()).toBeUndefined();
    await act(async () => view!.unmount()); view = undefined;
  }
});
it("R1 wiring: after a send the button stays held through a new figure, and returns once the balance rises", async () => {
  const box = new Map<string, string>();
  vi.stubGlobal("sessionStorage", { getItem: (k: string) => box.get(k) ?? null, setItem: (k: string, v: string) => void box.set(k, v), removeItem: (k: string) => void box.delete(k) });
  vi.stubGlobal("localStorage", { getItem: (k: string) => box.get(k) ?? null, setItem: (k: string, v: string) => void box.set(k, v), removeItem: (k: string) => void box.delete(k) });
  let answer: Record<string, unknown> = good;
  vi.mocked(consoleCall).mockImplementation((async () => ({ operator_funding: answer })) as never);
  await act(async () => { view = create(<StopFund address={ADDRESS} chain="base" backup={null} lastSeen={null}/>); });
  await settle();
  await act(async () => { await sendButton()!.props.onClick(); });
  answer = { ...good, shortfall_wei: "800000000000000", send_amount: "0.0008" };
  await act(async () => { await vi.advanceTimersByTimeAsync(5000); }); await settle();
  expect(sendButton()).toBeUndefined();
  answer = { ...good, balance_wei: "700000000000000", shortfall_wei: "100000000000000", send_amount: "0.0001" };
  await act(async () => { await vi.advanceTimersByTimeAsync(5000); }); await settle();
  expect([sendButton()!.props.children].flat().join("")).toBe("Send 0.0001 ETH from your wallet");
  vi.unstubAllGlobals();
});
