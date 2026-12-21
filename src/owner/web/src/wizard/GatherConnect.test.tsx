// First setup starts with "Connect wallet". The connected wallet becomes the owner once the user continues with it,
// Orbit's public connection is recorded, and there is no connection screen. Add-network (inherited owners) keeps its own form.
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { getAddress } from "viem";

const OWNER = getAddress("0x" + "2".repeat(40));
let account: { address?: string; isConnected: boolean } = { isConnected: false };
let openConnectModal: (() => void) | undefined;
vi.mock("wagmi", async () => { const { createContext } = await import("react"); return { WagmiContext: createContext({}), useAccount: () => account }; });
vi.mock("@rainbow-me/rainbowkit", () => ({ useConnectModal: () => ({ openConnectModal }) }));
const { GatherForm } = await import("./GatherForm");

let view: ReactTestRenderer;
beforeEach(() => { account = { isConnected: false }; openConnectModal = vi.fn(); });
afterEach(async () => { await act(async () => view?.unmount()); });

const form = (props: Partial<Parameters<typeof GatherForm>[0]> = {}) =>
  <GatherForm chain="base" paymentModes={["operator_pays"]} presets={{ unavailable: "x" }} {...props} />;
const text = () => JSON.stringify(view.toJSON());
const button = (label: string) => view.root.findAllByType("button").find((b) => [b.props.children].flat().join("") === label);
const flush = () => act(async () => { await Promise.resolve(); await Promise.resolve(); });

it("opens on Connect wallet, with no wallet-type question", async () => {
  await act(async () => { view = create(form({ onSubmit: vi.fn(), onExisting: vi.fn() })); });
  expect(text()).toContain("Set up your Orbit wallet.");
  expect(button("Connect wallet")).toBeTruthy();
  expect(text()).not.toContain("Create a new wallet");
});

// A wallet connected by this click is shown, and recorded only on Continue.
it("shows the wallet the owner connects and records it only on Continue, with Orbit's public connection", async () => {
  const onSubmit = vi.fn(async () => {});
  await act(async () => { view = create(form({ onSubmit })); });
  await act(async () => { button("Connect wallet")!.props.onClick(); });
  expect(openConnectModal).toHaveBeenCalledOnce();
  account = { address: OWNER, isConnected: true };
  await act(async () => { view.update(form({ onSubmit })); });
  await flush();
  expect(onSubmit).not.toHaveBeenCalled();
  expect(text()).toContain("This wallet will own your Orbit wallet:");
  expect(text()).toContain(OWNER);
  await act(async () => { button("Continue with this wallet")!.props.onClick(); });
  await flush();
  expect(onSubmit).toHaveBeenCalledOnce();
  expect(onSubmit).toHaveBeenCalledWith(expect.objectContaining({ signers: [OWNER], threshold: 1, rpcProfile: "public", rpcUrl: "", hasSafe: false }));
});

it("follows an account switched in the wallet before Continue", async () => {
  const other = getAddress("0x" + "4".repeat(40));
  const onSubmit = vi.fn(async () => {});
  account = { address: OWNER, isConnected: true };
  await act(async () => { view = create(form({ onSubmit })); });
  account = { address: other, isConnected: true };
  await act(async () => { view.update(form({ onSubmit })); });
  expect(text()).toContain(other);
  expect(text()).not.toContain(OWNER);
  expect(text()).toContain("Wrong account? Switch it in your wallet");
  await act(async () => { button("Continue with this wallet")!.props.onClick(); });
  await flush();
  expect(onSubmit).toHaveBeenCalledWith(expect.objectContaining({ signers: [other] }));
});

it("asks before using a wallet that was already connected", async () => {
  account = { address: OWNER, isConnected: true };
  const onSubmit = vi.fn(async () => {});
  await act(async () => { view = create(form({ onSubmit })); });
  await flush();
  expect(onSubmit).not.toHaveBeenCalled();
  expect(text()).toContain(OWNER);
  const use = button("Continue with this wallet")!;
  await act(async () => { use.props.onClick(); });
  await flush();
  expect(onSubmit).toHaveBeenCalledWith(expect.objectContaining({ signers: [OWNER], rpcProfile: "public" }));
});

it("pasting an address goes straight to recording, without connection or confirm screens", async () => {
  const onSubmit = vi.fn(async () => {});
  await act(async () => { view = create(form({ onSubmit })); });
  const seen: string[] = [];
  await act(async () => { button("Paste an address instead")!.props.onClick(); });
  seen.push(text());
  const input = view.root.findAll((n) => n.type === "input")[0];
  await act(async () => { input.props.onChange({ target: { value: OWNER } }); });
  await act(async () => { button("Continue")!.props.onClick(); });
  await flush();
  seen.push(text());
  expect(onSubmit).toHaveBeenCalledWith(expect.objectContaining({ signers: [OWNER], threshold: 1, rpcProfile: "public", rpcUrl: "" }));
  expect(seen.join()).not.toContain("Connect to your network.");
  expect(seen.join()).not.toContain("Confirm your setup.");
});

it("keeps add-network's inherited owners and its own form", async () => {
  await act(async () => { view = create(form({ onSubmit: vi.fn(), inherited: { owners: [OWNER], threshold: 1, provenance: "From your Base wallet." } })); });
  expect(text()).toContain("Which address will own your Orbit wallet?");
  expect(button("Connect wallet")).toBeUndefined();
});

it("still offers pasting when no wallet connector is available", async () => {
  openConnectModal = undefined;
  await act(async () => { view = create(form({ onSubmit: vi.fn() })); });
  expect(button("Connect wallet")!.props.disabled).toBe(true);
  await act(async () => { button("Paste an address instead")!.props.onClick(); });
  expect(text()).toContain("Your wallet address");
});

it("offers an existing Safe wallet as a quiet link", async () => {
  const onExisting = vi.fn();
  await act(async () => { view = create(form({ onSubmit: vi.fn(), onExisting })); });
  await act(async () => { button("I already have a Safe wallet")!.props.onClick(); });
  expect(onExisting).toHaveBeenCalledOnce();
});

// A wallet that connects on its own after the screen opened (a delayed reconnect, or the extension's popup) is offered,
// never recorded silently, and never leaves a dead Connect button behind.
it("offers a wallet that connects on its own after the screen opened", async () => {
  const onSubmit = vi.fn(async () => {});
  await act(async () => { view = create(form({ onSubmit })); });
  account = { address: OWNER, isConnected: true };
  openConnectModal = undefined; // RainbowKit hides it once a wallet is connected
  await act(async () => { view.update(form({ onSubmit })); });
  await flush();
  expect(onSubmit).not.toHaveBeenCalled();
  expect(button("Continue with this wallet")).toBeTruthy();
});

// Add-network takes the owner wallets and approvals from the Base wallet, read on chain, without a review step.
// If recording them fails, they are shown and the user can continue or change them.
const COPIED = { owners: [OWNER, getAddress("0x" + "3".repeat(40))], threshold: 2, provenance: "From your Base wallet.", copied: true };
it("records the copied owner wallets without asking", async () => {
  const onSubmit = vi.fn(async () => {});
  await act(async () => { view = create(form({ onSubmit, inherited: COPIED })); });
  await flush();
  expect(onSubmit).toHaveBeenCalledOnce();
  expect(onSubmit).toHaveBeenCalledWith(expect.objectContaining({ signers: COPIED.owners, threshold: 2, rpcProfile: "public", rpcUrl: "" }));
  expect(text()).not.toContain("Which address will own your Orbit wallet?");
});
it("shows the copied wallets when recording them fails", async () => {
  const onSubmit = vi.fn(async () => { throw new Error("busy"); });
  await act(async () => { view = create(form({ onSubmit, inherited: COPIED })); });
  await flush();
  expect(text()).toContain("Which address will own your Orbit wallet?");
  expect(text()).toContain(COPIED.owners[1]);
});
it("still asks when the owners weren't read from the chain", async () => {
  const onSubmit = vi.fn(async () => {});
  await act(async () => { view = create(form({ onSubmit, inherited: { ...COPIED, copied: false } })); });
  await flush();
  expect(onSubmit).not.toHaveBeenCalled();
  expect(text()).toContain("Which address will own your Orbit wallet?");
});
// If Orbit's fresh read of the source wallet differs from the copied owners, Orbit's current owners are filled in
// with a plain sentence, and the user continues only by their own click.
it("shows the source wallet's current owners when they differ from the copied ones", async () => {
  const { OwnersMismatch } = await import("./ownersMismatch");
  const fresh = getAddress("0x" + "5".repeat(40));
  const onSubmit = vi.fn(async () => { throw new OwnersMismatch([fresh], 1); });
  await act(async () => { view = create(form({ onSubmit, inherited: COPIED })); });
  await flush();
  expect(text()).toContain("These wallets don’t match the ones that control your other Orbit wallet right now.");
  expect(view.root.findAll((n) => n.type === "input" && n.props.value === fresh)).toHaveLength(1);
  expect(onSubmit).toHaveBeenCalledOnce();
});
it("reads a mismatch from Orbit's answer", async () => {
  const { ownersMismatch } = await import("./ownersMismatch");
  expect(ownersMismatch({ owners_match_source: true })).toBeNull();
  expect(ownersMismatch({ owners_match_source: null })).toBeNull();
  expect(ownersMismatch({ owners_match_source: false, source_owners: { chain: "base", signers: [OWNER], threshold: 1 } })?.signers).toEqual([OWNER]);
});
// A missing approval count is never guessed as 1; after the warning Continue records the wallets as they are,
// without being overwritten again.
it("never guesses one approval, and records the owner's choice after the warning", async () => {
  const { OwnersMismatch, ownersMismatch } = await import("./ownersMismatch");
  expect(ownersMismatch({ owners_match_source: false, source_owners: { signers: [OWNER] } })?.threshold).toBeNull();
  const a = getAddress("0x" + "5".repeat(40)), b = getAddress("0x" + "6".repeat(40));
  const onSubmit = vi.fn(async (_s: unknown) => {}).mockRejectedValueOnce(new OwnersMismatch([a, b], null as number | null));
  await act(async () => { view = create(form({ onSubmit, inherited: COPIED })); });
  await flush();
  expect(view.root.findByType("select").props.value).toBe(2);
  const inputs = () => view.root.findAll((n) => n.type === "input" && n.props.placeholder === "0x…");
  await act(async () => { inputs()[1].props.onChange({ target: { value: OWNER } }); });
  await act(async () => { button("Continue")!.props.onClick(); });
  await flush();
  expect(onSubmit).toHaveBeenCalledTimes(2);
  expect(onSubmit.mock.calls[1][0]).toEqual(expect.objectContaining({ signers: [a, OWNER], ownersConfirmed: true }));
});

// Adding a network records owners copied on chain at once; where Orbit couldn't read them, the one owner question's
// Continue records too, with no connection or confirm screens.
it("adding a network records after the owner question, with no connection or confirm screens", async () => {
  const onSubmit = vi.fn(async () => {});
  await act(async () => { view = create(form({ onSubmit, inherited: { ...COPIED, copied: false } })); });
  await flush();
  await act(async () => { button("Continue")!.props.onClick(); });
  await flush();
  expect(onSubmit).toHaveBeenCalledWith(expect.objectContaining({ signers: COPIED.owners, threshold: 2, rpcProfile: "public" }));
  expect(text()).not.toContain("Connect to your network.");
  expect(text()).not.toContain("Confirm your setup.");
});

// Adding a setup-plan network (HyperEVM) whose connection Orbit already has: no connection screen. The public choice it records
// never replaces the owner's own connection (Orbit keeps it), and Back from packages returns to the owners.
it("skips the connection screen on a setup-plan network Orbit already connects to", async () => {
  await act(async () => { view = create(form({ chain: "hyperevm", paymentModes: [], requiresSetupPlan: true, connectionSaved: true, onSubmit: vi.fn(), inherited: { owners: [OWNER], threshold: 1, provenance: "From your Base wallet." } })); });
  await act(async () => { button("Continue")!.props.onClick(); });
  await flush();
  expect(text()).not.toContain("Connect to your network.");
  expect(text()).toContain("Choose your packages.");
  await act(async () => { button("Back")!.props.onClick(); });
  expect(text()).toContain("Which address will own your Orbit wallet?");
});
it("still asks for a connection on a setup-plan network Orbit has none for", async () => {
  await act(async () => { view = create(form({ chain: "hyperevm", paymentModes: [], requiresSetupPlan: true, connectionSaved: false, onSubmit: vi.fn(), inherited: { owners: [OWNER], threshold: 1, provenance: "From your Base wallet." } })); });
  await act(async () => { button("Continue")!.props.onClick(); });
  expect(text()).toContain("Connect to your network.");
});

// The page mounts the form without onExisting (existingSafeOptionHidden.test.tsx): the start screen then has no
// existing-wallet link.
it("offers no existing-wallet link when the page gives no onExisting", async () => {
  await act(async () => { view = create(form({ onSubmit: vi.fn() })); });
  expect(text()).toContain("Set up your Orbit wallet.");
  expect(button("I already have a Safe wallet")).toBeUndefined();
  expect(text()).not.toContain("Connect an existing wallet");
});

// A refused save shows Orbit's own sentence for the owner (its owner_words), never a guess; any other error keeps the fixed one.
it("shows Orbit's own sentence when adding a network's owners is refused, and the fixed one otherwise", async () => {
  const WORDS = "Orbit couldn't reach an Ethereum connection at this address. Check the address and try again.";
  const refused = Object.assign(new Error("RPC identity check failed: error sending request"), { data: { code: "connection_unreachable", owner_words: WORDS } });
  const onSubmit = vi.fn(async () => { throw refused; });
  const inherited = { owners: [OWNER], threshold: 1, provenance: "From your Base wallet." };
  await act(async () => { view = create(form({ onSubmit, inherited })); });
  await act(async () => { button("Continue")!.props.onClick(); });
  await flush();
  expect(onSubmit).toHaveBeenCalledOnce();
  expect(text()).toContain(WORDS);
  expect(text()).not.toContain("These settings could not be saved");
  expect(text()).not.toContain("RPC identity check failed");
  await act(async () => view.unmount());
  const plain = vi.fn(async () => { throw new Error("Refresh the add-chain source context before continuing."); });
  await act(async () => { view = create(form({ onSubmit: plain, inherited })); });
  await act(async () => { button("Continue")!.props.onClick(); });
  await flush();
  expect(text()).toContain("These settings could not be saved. Check the network and connection, then try again.");
  expect(text()).not.toContain("Refresh the add-chain source context");
});
