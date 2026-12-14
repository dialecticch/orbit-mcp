// Edit markets on a Safe that already trades a market on a second venue: every market keeps its venue when the list is
// saved, and a venue that can't be read never ends in a saved, guessed identity.
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

const calls: { name: string; args: Record<string, unknown> }[] = [];
let answer: (name: string, args: Record<string, unknown>) => unknown;
vi.mock("../api", () => ({
  consoleCall: (name: string, args: Record<string, unknown>) => {
    calls.push({ name, args });
    try { return Promise.resolve(answer(name, args)); } catch (e) { return Promise.reject(e); }
  },
}));
vi.mock("./OwnerPermissionUpdate", () => ({ OwnerPermissionUpdate: () => null }));

const ref = (dex: string, asset_id: number, name: string) => ({ environment: "mainnet", dex, asset_id, name });
const row = (dex: string, asset_id: number, name: string) => ({ market: ref(dex, asset_id, name), compatible: true, sz_decimals: 2 });
const MAIN = [row("", 0, "BTC"), row("", 1, "ETH")];
const XYZ = [row("xyz", 110003, "xyz:NVDA")];
const ACTIVE = [{ asset: 0, label: "BTC" }, { asset: 110003, label: "NVDA" }];
const ROOT = `0x${"0".repeat(64)}`;

/** Orbit's answers: the main venue lists the venues the package declares; each venue answers its own markets. */
function orbit(over: { declared?: unknown; xyz?: () => unknown } = {}) {
  return (name: string, args: Record<string, unknown>) => {
    if (name === "search_perp_markets") {
      const declared = "declared" in over ? over.declared : ["xyz"];
      if (args.dex === "") return { markets: MAIN, ...(declared === undefined ? {} : { declared_dexes: declared }) };
      if (args.dex === "xyz") return over.xyz ? over.xyz() : { markets: XYZ, declared_dexes: declared };
      throw new Error(`unexpected venue ${String(args.dex)}`);
    }
    if (name === "save_perp_markets") return { draft: { revision: "r1", markets: (args.markets as ReturnType<typeof ref>[]).map(market => ({ market, sz_decimals: 2, size_scale_factor: 100 })) } };
    throw new Error(`unexpected call ${name}`);
  };
}

let view: ReactTestRenderer;
beforeEach(() => { calls.length = 0; });
afterEach(async () => { await act(async () => view?.unmount()); });

async function open(active = ACTIVE) {
  const { NativePerpMarkets } = await import("./NativePerpMarkets");
  await act(async () => { view = create(<NativePerpMarkets safe="hyper" active={active} baselineRoot={ROOT} initializeCash={false} enabled onActivated={async () => {}} />); });
  await act(async () => { await Promise.resolve(); });
}
const button = (label: string) => view.root.findAllByType("button").find(b => b.children.join("") === label);
const saves = () => calls.filter(c => c.name === "save_perp_markets");
const text = () => JSON.stringify(view.toJSON());

it("adding a market keeps each existing market on its own venue", async () => {
  answer = orbit();
  await open();
  await act(async () => { view.root.findByType("input").props.onChange({ target: { value: "ETH" } }); });
  await act(async () => { button("Add ETH")!.props.onClick(); });
  await act(async () => { button("Review selected markets")!.props.onClick(); });
  expect(saves()).toHaveLength(1);
  expect(saves()[0].args.markets).toEqual([ref("", 0, "BTC"), ref("xyz", 110003, "xyz:NVDA"), ref("", 1, "ETH")]);
});

it("reads every venue the package declares, and offers their markets", async () => {
  answer = orbit();
  await open([]);
  expect(calls.filter(c => c.name === "search_perp_markets").map(c => c.args.dex)).toEqual(["", "xyz"]);
  await act(async () => { view.root.findByType("input").props.onChange({ target: { value: "nvda" } }); });
  expect(button("Add xyz:NVDA")).toBeDefined();
});

it("a setup with no other venue reads the main venue only", async () => {
  answer = orbit({ declared: [] });
  await open([{ asset: 0, label: "BTC" }]);
  expect(calls.filter(c => c.name === "search_perp_markets").map(c => c.args.dex)).toEqual([""]);
  expect(button("Review selected markets")!.props.disabled).toBe(false);
});

for (const [what, over] of [
  ["Orbit can't name the declared venues", { declared: null }],
  ["an older Orbit doesn't list the venues", { declared: undefined }],
  ["a declared venue can't be read", { xyz: () => { throw new Error("Hyperliquid metadata unavailable"); } }],
  ["an active market is on no venue that was read", { xyz: () => ({ markets: [], declared_dexes: ["xyz"] }) }],
] as const) {
  it(`never saves when ${what}`, async () => {
    answer = orbit(over as Parameters<typeof orbit>[0]);
    await open();
    expect(view.root.findAllByProps({ role: "alert" }).length).toBeGreaterThan(0);
    expect(button("Review selected markets")!.props.disabled).toBe(true);
    expect(saves()).toHaveLength(0);
    expect(text()).not.toContain("NVDA");
  });
}

it("no longer says other venues are unsupported", async () => {
  answer = orbit();
  await open();
  expect(text()).not.toContain("Builder DEX markets are not supported.");
  expect(text()).not.toContain("Native DEX 0");
});
