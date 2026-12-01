// The first setup offers the owner's own network connection as one quiet link, before anything is signed. Ignoring it keeps
// the flow exactly as it was (Orbit's public connection, no extra screen). Saving it checks it with Orbit at once, and the
// setup is recorded with it.
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { getAddress } from "viem";

const OWNER = getAddress("0x" + "2".repeat(40));
const URL_WITH_KEY = "https://base-mainnet.example.test/v2/secret-key-123";
let account: { address?: string; isConnected: boolean } = { isConnected: false };
vi.mock("wagmi", async () => { const { createContext } = await import("react"); return { WagmiContext: createContext({}), useAccount: () => account }; });
vi.mock("@rainbow-me/rainbowkit", () => ({ useConnectModal: () => ({ openConnectModal: vi.fn() }) }));
const { GatherForm } = await import("./GatherForm");

let view: ReactTestRenderer;
beforeEach(() => { account = { isConnected: false }; });
afterEach(async () => { await act(async () => view?.unmount()); });

const form = (props: Partial<Parameters<typeof GatherForm>[0]> = {}) =>
  <GatherForm chain="base" paymentModes={["operator_pays"]} presets={{ unavailable: "x" }} {...props} />;
const text = () => JSON.stringify(view.toJSON());
const button = (label: string) => view.root.findAllByType("button").find((b) => [b.props.children].flat().join("") === label);
const flush = () => act(async () => { await Promise.resolve(); await Promise.resolve(); });
const urlInput = () => view.root.findAll((n) => n.type === "input" && n.props.id === "own-connection")[0];
async function openAndSave(url: string) {
  await act(async () => { button("Use your own network connection")!.props.onClick(); });
  await act(async () => { urlInput().props.onChange({ target: { value: url } }); });
  await act(async () => { button("Save connection")!.props.onClick(); });
  await flush();
}

it("is one quiet link on Connect wallet; nothing more shows until it is opened", async () => {
  await act(async () => { view = create(form({ onSubmit: vi.fn(), onSaveConnection: vi.fn() })); });
  expect(button("Use your own network connection")).toBeTruthy();
  expect(text()).not.toContain("connection address");
  await act(async () => { button("Use your own network connection")!.props.onClick(); });
  expect(text()).toContain("Your Base connection address");
  expect(text()).toContain("Optional. Your own connection makes setup and checks more reliable. Without one, Orbit uses a shared public connection that can be busy.");
  expect(button("Save connection")!.props.disabled).toBe(true);
  expect(urlInput().props.type).toBe("password");
});

it("is not offered when the page cannot save a connection, nor on add-network", async () => {
  await act(async () => { view = create(form({ onSubmit: vi.fn() })); });
  expect(button("Use your own network connection")).toBeUndefined();
  await act(async () => { view.update(form({ onSubmit: vi.fn(), onSaveConnection: vi.fn(), inherited: { owners: [OWNER], threshold: 1, provenance: "From your Base wallet." } })); });
  expect(button("Use your own network connection")).toBeUndefined();
});

it("saves the connection with Orbit, and setup is recorded with it", async () => {
  const onSave = vi.fn(async () => {});
  const onSubmit = vi.fn(async () => {});
  await act(async () => { view = create(form({ onSubmit, onSaveConnection: onSave })); });
  await openAndSave(`  ${URL_WITH_KEY} `);
  expect(onSave).toHaveBeenCalledWith(URL_WITH_KEY);
  expect(text()).toContain("Your connection is saved.");
  expect(text()).not.toContain(URL_WITH_KEY);
  await act(async () => { button("Paste an address instead")!.props.onClick(); });
  expect(text()).toContain("Your connection is saved.");
  const input = view.root.findAll((n) => n.type === "input")[0];
  await act(async () => { input.props.onChange({ target: { value: OWNER } }); });
  await act(async () => { button("Continue")!.props.onClick(); });
  await flush();
  expect(onSubmit).toHaveBeenCalledWith(expect.objectContaining({ signers: [OWNER], rpcProfile: "private", rpcUrl: URL_WITH_KEY }));
});

it("shows Orbit's refusal as it is, and setup stays on the public connection", async () => {
  const refusal = "Use an https:// address. Only a node on this computer may use http://.";
  const onSave = vi.fn(async () => { throw new Error(refusal); });
  const onSubmit = vi.fn(async () => {});
  await act(async () => { view = create(form({ onSubmit, onSaveConnection: onSave })); });
  await openAndSave("http://node.example.test:8545");
  expect(text()).toContain(refusal);
  expect(text()).not.toContain("Your connection is saved.");
  await act(async () => { button("Use the public connection")!.props.onClick(); });
  expect(text()).not.toContain(refusal);
  await act(async () => { button("Paste an address instead")!.props.onClick(); });
  const input = view.root.findAll((n) => n.type === "input")[0];
  await act(async () => { input.props.onChange({ target: { value: OWNER } }); });
  await act(async () => { button("Continue")!.props.onClick(); });
  await flush();
  expect(onSubmit).toHaveBeenCalledWith(expect.objectContaining({ rpcProfile: "public", rpcUrl: "" }));
});

it("never shows an answer that repeats the address, which can carry a private key", async () => {
  const onSave = vi.fn(async () => { throw new Error(`error sending request for url (${URL_WITH_KEY})`); });
  await act(async () => { view = create(form({ onSubmit: vi.fn(), onSaveConnection: onSave })); });
  await openAndSave(URL_WITH_KEY);
  // The field keeps what was typed (masked); no line on the page repeats it.
  expect(text()).not.toContain("error sending request");
  expect(text()).toContain("Orbit couldn’t check this connection. Check the address and try again.");
  expect(urlInput().props.type).toBe("password");
});

it("both live setup paths can save the connection with Orbit", async () => {
  const { readFileSync } = await import("node:fs");
  const adapter = readFileSync(new URL("./ProductionSetupAdapter.tsx", import.meta.url), "utf8");
  expect(adapter).toContain("onSaveConnection={url=>changeRpc({kind:'private',url})}");
  const wizard = readFileSync(new URL("./Wizard.tsx", import.meta.url), "utf8");
  expect(wizard).toContain('onSaveConnection={url => recordRpcProfile(chain, { kind: "private", url }, token)}');
});
