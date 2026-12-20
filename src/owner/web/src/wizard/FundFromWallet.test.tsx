import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { parseEther } from "viem";
// The funding screen sends Orbit's own figure from the owner's connected wallet, so nothing is copied by hand. The wallet
// confirms it; the page never sends without that.
const w = { connected: true, chainId: 8453, connector: "injected", send: vi.fn(), switch: vi.fn(), open: vi.fn() };
vi.mock("wagmi", async () => { const { createContext } = await import("react"); return {
  WagmiContext: createContext({}),
  useAccount: () => ({ isConnected: w.connected, chainId: w.chainId, connector: { id: w.connector } }),
  useSendTransaction: () => ({ sendTransactionAsync: w.send }),
  useSwitchChain: () => ({ switchChainAsync: w.switch }) }; });
vi.mock("@rainbow-me/rainbowkit", () => ({ useConnectModal: () => ({ openConnectModal: w.open }) }));
const { FundFromWallet, sendableAmount, FUND_HOLD_MS } = await import("./FundFromWallet");
const TO = "0x" + "2".repeat(40);
let view: ReactTestRenderer | undefined;
const HASH = "0x" + "ab".repeat(32);
let box: Map<string, string>;
beforeEach(() => {
  w.connected = true; w.chainId = 8453; w.connector = "injected"; w.send = vi.fn(async () => HASH); w.switch = vi.fn(async ({ chainId }: { chainId: number }) => ({ id: chainId })); w.open = vi.fn();
  box = new Map(); vi.stubGlobal("sessionStorage", { getItem: (k: string) => box.get(k) ?? null, setItem: (k: string, v: string) => void box.set(k, v), removeItem: (k: string) => void box.delete(k) });
  vi.stubGlobal("localStorage", { getItem: (k: string) => box.get(k) ?? null, setItem: (k: string, v: string) => void box.set(k, v), removeItem: (k: string) => void box.delete(k) });
});
afterEach(async () => { await act(async () => view?.unmount()); view = undefined; vi.unstubAllGlobals(); });
const text = () => JSON.stringify(view!.toJSON());
const click = async () => { const b = view!.root.findAllByType("button")[0]; await act(async () => { await b.props.onClick(); }); };

it("reads only Orbit's plain figure in the network's own unit", () => {
  expect(sendableAmount("0.0007 ETH", "base")).toBe("0.0007");
  expect(sendableAmount("0.25 HYPE", "hyperevm")).toBe("0.25");
  expect(sendableAmount("At least 0.0007 ETH", "base")).toBeNull();
  expect(sendableAmount("0.0007 HYPE", "base")).toBeNull();
  expect(sendableAmount("0 ETH", "base")).toBeNull();
  expect(sendableAmount(null, "base")).toBeNull();
  expect(sendableAmount("0.0007 ETH", "robinhood")).toBeNull();
});
it("sends exactly Orbit's figure to the agent's wallet on the setup's network", async () => {
  await act(async () => { view = create(<FundFromWallet chain="base" to={TO} amount="0.0007 ETH"/>); });
  expect(text()).toContain("Send 0.0007 ETH from your wallet");
  await click();
  expect(w.send).toHaveBeenCalledWith({ to: TO, value: parseEther("0.0007"), chainId: 8453 });
  expect(text()).toContain("Sent, waiting for it to arrive.");
  expect(view!.root.findAllByType("button")).toHaveLength(0);
});
it("switches the wallet to the setup's network first", async () => {
  w.chainId = 1;
  await act(async () => { view = create(<FundFromWallet chain="base" to={TO} amount="0.0007 ETH"/>); });
  await click();
  expect(w.switch).toHaveBeenCalledWith({ chainId: 8453 });
  expect(w.switch.mock.invocationCallOrder[0]).toBeLessThan(w.send.mock.invocationCallOrder[0]);
  expect(w.send).toHaveBeenCalledWith({ to: TO, value: parseEther("0.0007"), chainId: 8453 });
});
it("asks to connect first, and sends nothing", async () => {
  w.connected = false;
  await act(async () => { view = create(<FundFromWallet chain="base" to={TO} amount="0.0007 ETH"/>); });
  await click();
  expect(w.open).toHaveBeenCalled();
  expect(w.send).not.toHaveBeenCalled();
});
it("says plainly when the owner cancels, and nothing was sent", async () => {
  w.send = vi.fn(async () => { throw Object.assign(new Error("User rejected the request."), { name: "UserRejectedRequestError" }); });
  await act(async () => { view = create(<FundFromWallet chain="base" to={TO} amount="0.0007 ETH"/>); });
  await click();
  expect(text()).toContain("You cancelled in your wallet. Nothing was sent.");
});
it("offers nothing without a plain figure or a valid address", async () => {
  await act(async () => { view = create(<FundFromWallet chain="base" to={TO} amount="At least 0.0007 ETH"/>); });
  expect(view!.toJSON()).toBeNull();
  await act(async () => { view!.update(<FundFromWallet chain="base" to="0x123" amount="0.0007 ETH"/>); });
  expect(view!.toJSON()).toBeNull();
});

const button = () => view!.root.findAllByType("button")[0];
it("sends HYPE on HyperEVM with its own chain id", async () => {
  w.chainId = 999;
  await act(async () => { view = create(<FundFromWallet chain="hyperevm" to={TO} amount="0.25 HYPE"/>); });
  await click();
  expect(w.send).toHaveBeenCalledWith({ to: TO, value: parseEther("0.25"), chainId: 999 });
});
it("I1: an error after the send started never claims nothing was sent, and offers no retry", async () => {
  w.send = vi.fn(async () => { throw new Error("Request expired"); });
  await act(async () => { view = create(<FundFromWallet chain="base" to={TO} amount="0.0007 ETH"/>); });
  await click();
  expect(text()).toContain("Your wallet didn’t confirm it. Check your wallet’s activity before sending again. This page updates when it arrives.");
  expect(text()).not.toContain("Nothing was sent");
  expect(view!.root.findAllByType("button")).toHaveLength(0);
});
it("I1: a typed rejection (code 4001) is a cancel, whatever its message says", async () => {
  w.send = vi.fn(async () => { throw Object.assign(new Error("Something went wrong"), { code: 4001 }); });
  await act(async () => { view = create(<FundFromWallet chain="base" to={TO} amount="0.0007 ETH"/>); });
  await click();
  expect(text()).toContain("You cancelled in your wallet. Nothing was sent.");
  expect(button()).toBeTruthy();
});
it("M4: a wallet that stays on another network sends nothing and says so", async () => {
  w.chainId = 1; w.switch = vi.fn(async () => ({ id: 1 }));
  await act(async () => { view = create(<FundFromWallet chain="base" to={TO} amount="0.0007 ETH"/>); });
  await click();
  expect(w.send).not.toHaveBeenCalled();
  expect(text()).toContain("Your wallet stayed on another network. Nothing was sent.");
  w.switch = vi.fn(async () => { throw new Error("Unsupported"); });
  await click();
  expect(w.send).not.toHaveBeenCalled();
  expect(text()).toContain("Your wallet stayed on another network. Nothing was sent.");
});
it("I2: after a send, the same figure is not offered again across a remount; it shows the transfer", async () => {
  await act(async () => { view = create(<FundFromWallet chain="base" to={TO} amount="0.0007 ETH"/>); });
  await click();
  await act(async () => view!.unmount());
  await act(async () => { view = create(<FundFromWallet chain="base" to={TO} amount="0.0007 ETH"/>); });
  expect(view!.root.findAllByType("button")).toHaveLength(0);
  expect(text()).toContain("Sent, waiting for it to arrive.");
  expect(text()).toContain(`https://basescan.org/tx/${HASH}`);
});
it("I2: an unknown outcome also holds the button, and the hold ends after the arrival window", async () => {
  w.send = vi.fn(async () => { throw new Error("Request expired"); });
  await act(async () => { view = create(<FundFromWallet chain="base" to={TO} amount="0.0007 ETH"/>); });
  await click();
  await act(async () => view!.unmount());
  await act(async () => { view = create(<FundFromWallet chain="base" to={TO} amount="0.0007 ETH"/>); });
  expect(view!.root.findAllByType("button")).toHaveLength(0);
  const [key, raw] = [...box.entries()][0];
  box.set(key, JSON.stringify({ ...JSON.parse(raw), at: Date.now() - FUND_HOLD_MS - 1 }));
  await act(async () => view!.unmount());
  await act(async () => { view = create(<FundFromWallet chain="base" to={TO} amount="0.0007 ETH"/>); });
  expect(button()).toBeTruthy();
});
it("M1: a double click sends once", async () => {
  let resolve!: (h: string) => void; w.send = vi.fn(() => new Promise<string>(r => { resolve = r; }));
  await act(async () => { view = create(<FundFromWallet chain="base" to={TO} amount="0.0007 ETH"/>); });
  const b = button();
  await act(async () => { void b.props.onClick(); void b.props.onClick(); });
  await act(async () => { resolve(HASH); });
  expect(w.send).toHaveBeenCalledTimes(1);
});
it("M3/M5: no button for the zero address, or through a Safe connector", async () => {
  await act(async () => { view = create(<FundFromWallet chain="base" to={"0x" + "0".repeat(40)} amount="0.0007 ETH"/>); });
  expect(view!.toJSON()).toBeNull();
  w.connector = "safe";
  await act(async () => { view!.update(<FundFromWallet chain="base" to={TO} amount="0.0007 ETH"/>); });
  expect(view!.root.findAllByType("button")).toHaveLength(0);
});
it("I1: a rejection wrapped by viem (deep in the cause chain) is still a cancel", async () => {
  const inner = Object.assign(new Error("User rejected."), { name: "UserRejectedRequestError", code: 4001 });
  const mid = Object.assign(new Error("Transaction failed"), { name: "TransactionExecutionError", cause: Object.assign(new Error("x"), { cause: inner }) });
  w.send = vi.fn(async () => { throw mid; });
  await act(async () => { view = create(<FundFromWallet chain="base" to={TO} amount="0.0007 ETH"/>); });
  await click();
  expect(text()).toContain("You cancelled in your wallet. Nothing was sent.");
});

it("R1: a changed figure does not bring the button back while a send is on its way; a higher balance does", async () => {
  await act(async () => { view = create(<FundFromWallet chain="base" to={TO} amount="0.0007 ETH" balance="0"/>); });
  await click();
  await act(async () => { view!.update(<FundFromWallet chain="base" to={TO} amount="0.0008 ETH" balance="0"/>); });
  expect(view!.root.findAllByType("button")).toHaveLength(0);
  expect(text()).toContain("Sent, waiting for it to arrive.");
  await act(async () => view!.unmount());
  await act(async () => { view = create(<FundFromWallet chain="base" to={TO} amount="0.0008 ETH" balance="0"/>); });
  expect(view!.root.findAllByType("button")).toHaveLength(0);
  // The agent wallet's balance went up: the transfer arrived; anything still short is offered again.
  await act(async () => { view!.update(<FundFromWallet chain="base" to={TO} amount="0.0001 ETH" balance="700000000000000"/>); });
  expect([button().props.children].flat().join("")).toBe("Send 0.0001 ETH from your wallet");
});
it("R3: an expired HYPE figure is never sent; the page waits for the fresh one", async () => {
  w.chainId = 999;
  await act(async () => { view = create(<FundFromWallet chain="hyperevm" to={TO} amount="0.25 HYPE" validUntilMs={Date.now() - 1}/>); });
  await click();
  expect(w.send).not.toHaveBeenCalled();
  expect(text()).toContain("This amount needs a fresh price. It updates in a moment; nothing was sent.");
  await act(async () => { view!.update(<FundFromWallet chain="hyperevm" to={TO} amount="0.25 HYPE" validUntilMs={Date.now() + 20000}/>); });
  await click();
  expect(w.send).toHaveBeenCalledOnce();
});
it.each(["ConnectorNotConnectedError", "ConnectorAccountNotFoundError", "ChainMismatchError"])("R2: %s comes before the send: nothing was sent, try again", async name => {
  w.send = vi.fn(async () => { throw Object.assign(new Error("x"), { name: "SendTransactionError", cause: Object.assign(new Error("y"), { name }) }); });
  await act(async () => { view = create(<FundFromWallet chain="base" to={TO} amount="0.0007 ETH"/>); });
  await click();
  expect(text()).toContain("Nothing was sent");
  expect(text()).not.toContain("Check your wallet’s activity");
  expect(button()).toBeTruthy();
});
