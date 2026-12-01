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

it("shows Orbit's own words for a refused address, and setup stays on the public connection", async () => {
  const words = "Use an address that starts with https://. Only a node on this computer can use http://.";
  const refusal = Object.assign(new Error("url scheme http is not allowed for a non-loopback host"), { data: { code: "connection_address_invalid", owner_words: words } });
  const onSave = vi.fn(async () => { throw refusal; });
  const onSubmit = vi.fn(async () => {});
  await act(async () => { view = create(form({ onSubmit, onSaveConnection: onSave })); });
  await openAndSave("http://node.example.test:8545");
  expect(text()).toContain(words);
  expect(text()).not.toContain("non-loopback");
  expect(text()).not.toContain("Your connection is saved.");
  await act(async () => { button("Use the public connection")!.props.onClick(); });
  expect(text()).not.toContain(words);
  await act(async () => { button("Paste an address instead")!.props.onClick(); });
  const input = view.root.findAll((n) => n.type === "input")[0];
  await act(async () => { input.props.onChange({ target: { value: OWNER } }); });
  await act(async () => { button("Continue")!.props.onClick(); });
  await flush();
  expect(onSubmit).toHaveBeenCalledWith(expect.objectContaining({ rpcProfile: "public", rpcUrl: "" }));
});

it("never shows a raw refusal; without Orbit's own words it says the plain sentence", async () => {
  const onSave = vi.fn(async () => { throw new Error(`error sending request for url (${URL_WITH_KEY})`); });
  await act(async () => { view = create(form({ onSubmit: vi.fn(), onSaveConnection: onSave })); });
  await openAndSave(URL_WITH_KEY);
  // The field keeps what was typed (masked); no line on the page repeats it or the raw refusal.
  expect(text()).not.toContain("error sending request");
  expect(text()).toContain("Orbit couldn’t check this connection. Check the address and try again.");
  expect(urlInput().props.type).toBe("password");
});

it("the direct save path keeps Orbit's refusal data on the error", async () => {
  const { recordRpcProfile } = await import("./envelope");
  const { refusalData } = await import("../api");
  const words = "Orbit couldn't reach a Base connection at this address. Check the address and try again.";
  vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify({ error: "probe failed: 503", data: { code: "invalid_params", owner_words: words } }), { status: 400 })));
  const error = await recordRpcProfile("base", { kind: "private", url: "https://x.example.test" }, "t").catch((e: unknown) => e);
  vi.unstubAllGlobals();
  expect((refusalData(error) as { owner_words?: string } | null)?.owner_words).toBe(words);
});

// Orbit's refusals as they come back from record_rpc_profile: the exact sentences Orbit sends, with its codes.
// Orbit's sentence uses a straight apostrophe; the page's own fallback a typographic one. They are different strings.
const ORBIT_REFUSALS = [
  { code: "connection_address_invalid", words: "Use an address that starts with https://. Only a node on this computer can use http://." },
  { code: "connection_unreachable", words: "Orbit couldn't reach a Base connection at this address. Check the address and try again." },
  { code: "connection_wrong_network", words: "Orbit couldn't reach a Base connection at this address. Check the address and try again." },
];
for (const { code, words } of ORBIT_REFUSALS) {
  it(`shows Orbit's sentence for ${code} exactly as Orbit sent it, through the real save path`, async () => {
    const { recordRpcProfile } = await import("./envelope");
    vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify({ error: "probe failed: chain id 1 != 8453", data: { code, owner_words: words } }), { status: 400 })));
    try {
      await act(async () => { view = create(form({ onSubmit: vi.fn(), onSaveConnection: (url) => recordRpcProfile("base", { kind: "private", url }, "t") })); });
      await openAndSave(URL_WITH_KEY);
    } finally { vi.unstubAllGlobals(); }
    expect(text()).toContain(words);
    expect(text()).not.toContain("Orbit couldn’t check this connection.");
    expect(text()).not.toContain("probe failed");
    expect(text()).not.toContain("Your connection is saved.");
  });
}

it("both live setup paths can save the connection with Orbit", async () => {
  const { readFileSync } = await import("node:fs");
  const adapter = readFileSync(new URL("./ProductionSetupAdapter.tsx", import.meta.url), "utf8");
  expect(adapter).toContain("onSaveConnection={url=>changeRpc({kind:'private',url})}");
  const wizard = readFileSync(new URL("./Wizard.tsx", import.meta.url), "utf8");
  expect(wizard).toContain('onSaveConnection={url => recordRpcProfile(chain, { kind: "private", url }, token)}');
});
