import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { renderToStaticMarkup } from "react-dom/server";
import { act, create } from "react-test-renderer";
import { describe, expect, it, vi } from "vitest";
import { consoleCall } from "../api";
import { Erc20Allowlist, type AllowlistStatus } from "./Erc20Allowlist";
import { ActiveTransferRows } from "../console/Erc20PermissionsPanel";

vi.mock("../api", async original => ({ ...await original<typeof import("../api")>(), consoleCall: vi.fn() }));

// The user picks a token by its symbol, sees symbols in the list, and reads plain words; "other token" is checked first.
const usdc = "0x3333333333333333333333333333333333333333", weth = "0x4444444444444444444444444444444444444444";
const recipient = "0x2222222222222222222222222222222222222222", custom = "0x5555555555555555555555555555555555555555";
const status: AllowlistStatus = { chain: "base", draft: { entries: [{ token_address: usdc, recipient }], revision: "r1", skipped: false }, confirmed: false,
  active: { status: "not_active", permissions: [{ token_address: usdc, recipient }] }, diff: { added: [], removed: [] },
  known_tokens: [{ token_address: usdc, symbol: "USDC" }, { token_address: weth, symbol: "WETH" }], token_symbols: { [usdc]: "USDC" } } as AllowlistStatus;
const text = (v: ReturnType<typeof create>) => JSON.stringify(v.toJSON());

describe("allowed transfers", () => {
  it("shows tokens by symbol, with the address kept in the details", () => {
    // Console editor: symbol in the row, the token address kept in the details.
    const html = renderToStaticMarkup(<Erc20Allowlist status={status} chain="base" compact onChanged={() => {}}/>);
    expect(html).toContain("Allowed transfers.");
    expect(html).toContain("Choose which token can be sent to which address.");
    expect(html).toMatch(/>USDC</);
    expect(html).toMatch(/<details[^>]*>.*0x3333333333333333333333333333333333333333/s);
    // Setup: one quiet line per transfer, the token by the symbol Orbit knows and the recipient in full.
    const setup = renderToStaticMarkup(<Erc20Allowlist status={status} chain="base" onChanged={() => {}}/>);
    expect(setup).toContain("Token transfers.");
    expect(setup).toMatch(/setup-recipient-name">USDC</);
    expect(setup).toContain(recipient);
    const active = renderToStaticMarkup(<ActiveTransferRows status={status}/>);
    expect(active).toContain("USDC");
    expect(active).not.toMatch(/ERC20|ERC-20/);
  });

  it("offers known tokens by symbol, and checks another token before it can be saved", async () => {
    vi.mocked(consoleCall).mockImplementation(async (name: string) => {
      if (name === "get_token_info") return { chain: "base", token_address: custom, is_token: true, symbol: "DEGEN" };
      throw new Error("unexpected " + name);
    });
    let view = create(<div/>);
    await act(async () => { view = create(<Erc20Allowlist status={{ ...status, draft: { ...status.draft, entries: [] } }} chain="base" onChanged={() => {}}/>); });
    // Setup opens straight on the first transfer, USDC picked.
    const select = view.root.findByProps({ "aria-label": "Token" });
    expect(select.props.value).toBe(usdc);
    expect(select.findAllByType("option").map(o => o.children.join(""))).toEqual(["Choose a token", "USDC", "WETH", "Other token (address)"]);
    await act(async () => { select.props.onChange({ target: { value: "other" } }); });
    await act(async () => { view.root.findByProps({ "aria-label": "Token address" }).props.onChange({ target: { value: custom } }); });
    await act(async () => { view.root.findByProps({ "aria-label": "Recipient address" }).props.onChange({ target: { value: recipient } }); });
    const save = () => view.root.findAllByType("button").find(b => String(b.children.join("")) === "Continue")!;
    expect(save().props.disabled).toBe(true);
    await act(async () => { await view.root.findAllByType("button").find(b => b.children.join("") === "Check token")!.props.onClick(); });
    expect(consoleCall).toHaveBeenCalledWith("get_token_info", { chain: "base", token_address: custom });
    expect(text(view)).toContain("DEGEN");
    expect(save().props.disabled).toBe(false);
  });

  // A look-alike token is not rendered like the known token.
  it("never lets a contract's own symbol pass for a token Orbit knows", async () => {
    const fake = { ...status, draft: { ...status.draft, entries: [{ token_address: custom, recipient }] }, active: { status: "not_active", permissions: [{ token_address: custom, recipient }] }, token_symbols: { [custom]: "USDC" }, token_symbol_sources: { [custom]: "contract" }, token_lookalikes: { [custom]: "USDC" } } as AllowlistStatus;
    const html = renderToStaticMarkup(<Erc20Allowlist status={fake} chain="base" onChanged={() => {}}/>);
    expect(html).toContain(`USDC · ${custom}`);
    expect(html).toContain("Not the USDC Orbit knows.");
    const active = renderToStaticMarkup(<ActiveTransferRows status={fake}/>);
    expect(active).toContain(`USDC · ${custom}`);
    expect(active).toContain("Not the USDC Orbit knows.");
    // A contract's own symbol always carries its full address; Orbit's own do not.
    const other = renderToStaticMarkup(<Erc20Allowlist status={{ ...fake, token_symbols: { [custom]: "DEGEN" }, token_lookalikes: {} }} chain="base" onChanged={() => {}}/>);
    expect(other).toContain(`DEGEN · ${custom}`);
    expect(other).not.toContain("Orbit knows");
    expect(renderToStaticMarkup(<Erc20Allowlist status={status} chain="base" onChanged={() => {}}/>)).not.toMatch(/USDC · 0x/);

    // The editor: a checked look-alike is flagged there too.
    vi.mocked(consoleCall).mockImplementation(async (name: string) => {
      if (name === "get_token_info") return { chain: "base", token_address: custom, is_token: true, symbol: "USDC", source: "contract", lookalike_of: "USDC" };
      throw new Error("unexpected " + name);
    });
    let view = create(<div/>);
    await act(async () => { view = create(<Erc20Allowlist status={{ ...status, draft: { ...status.draft, entries: [] } }} chain="base" onChanged={() => {}}/>); });
    await act(async () => { view.root.findAllByType("button").find(b => b.children.join("") === "Add a transfer")!.props.onClick(); });
    await act(async () => { view.root.findByProps({ "aria-label": "Token" }).props.onChange({ target: { value: "other" } }); });
    await act(async () => { view.root.findByProps({ "aria-label": "Token address" }).props.onChange({ target: { value: custom } }); });
    await act(async () => { await view.root.findAllByType("button").find(b => b.children.join("") === "Check token")!.props.onClick(); });
    expect(text(view)).toContain(`USDC · ${custom}`);
    expect(text(view)).toContain("Not the USDC Orbit knows.");
  });

  // Whether a token is a look-alike is Orbit's call, never the page's own name compare.
  it("flags a look-alike only when Orbit says so", () => {
    const listed = { ...status, draft: { ...status.draft, entries: [{ token_address: custom, recipient }] } };
    // Same symbol as a known token, but Orbit did not flag it: the page adds no flag of its own.
    const unflagged = renderToStaticMarkup(<Erc20Allowlist status={{ ...listed, token_symbols: { [custom]: "USDC" }, token_symbol_sources: { [custom]: "contract" } } as AllowlistStatus} chain="base" onChanged={() => {}}/>);
    expect(unflagged).toContain(`USDC · ${custom}`);
    expect(unflagged).not.toContain("Orbit knows");
    // Orbit flags USDT0 on HyperEVM even though no known token is spelled that way: the flag names Orbit's token.
    const flagged = renderToStaticMarkup(<Erc20Allowlist status={{ ...listed, chain: "hyperevm", known_tokens: [], token_symbols: { [custom]: "USDT0" }, token_symbol_sources: { [custom]: "contract" }, token_lookalikes: { [custom]: "USDT0" } } as AllowlistStatus} chain="hyperevm" onChanged={() => {}}/>);
    expect(flagged).toContain(`USDT0 · ${custom}`);
    expect(flagged).toContain("Not the USDT0 Orbit knows.");
  });
  it("names a token from Orbit’s own list without its address, even outside known_tokens", () => {
    const pinned = "0x6666666666666666666666666666666666666666";
    const s = { ...status, chain: "hyperevm", known_tokens: [], draft: { ...status.draft, entries: [{ token_address: pinned, recipient }] }, token_symbols: { [pinned]: "USD₮0" }, token_symbol_sources: { [pinned]: "orbit" }, token_lookalikes: {} } as AllowlistStatus;
    const html = renderToStaticMarkup(<ActiveTransferRows status={{ ...s, active: { status: "active", permissions: [{ token_address: pinned, recipient }] } }}/>);
    expect(html).toContain("USD₮0");
    expect(html).not.toContain(`USD₮0 · ${pinned}`);
    expect(html).not.toContain("Orbit knows");
  });
  it("a checked token uses get_token_info’s own source and flag", async () => {
    vi.mocked(consoleCall).mockImplementation(async (name: string) => {
      if (name === "get_token_info") return { chain: "base", token_address: custom, is_token: true, symbol: "USDC", source: "contract", lookalike_of: null };
      throw new Error("unexpected " + name);
    });
    let view = create(<div/>);
    await act(async () => { view = create(<Erc20Allowlist status={{ ...status, draft: { ...status.draft, entries: [] } }} chain="base" onChanged={() => {}}/>); });
    await act(async () => { view.root.findAllByType("button").find(b => b.children.join("") === "Add a transfer")!.props.onClick(); });
    await act(async () => { view.root.findByProps({ "aria-label": "Token" }).props.onChange({ target: { value: "other" } }); });
    await act(async () => { view.root.findByProps({ "aria-label": "Token address" }).props.onChange({ target: { value: custom } }); });
    await act(async () => { await view.root.findAllByType("button").find(b => b.children.join("") === "Check token")!.props.onClick(); });
    expect(text(view)).toContain(`USDC · ${custom}`);
    expect(text(view)).not.toContain("Orbit knows");
  });

  it("uses no “ERC20” in what the owner reads", () => {
    const owner = ["./Erc20Allowlist.tsx", "../console/Erc20PermissionsPanel.tsx", "../console/PendingChangesPanel.tsx", "../console/PermissionsPanel.tsx", "./PackageSelection.tsx", "../console/PackageDetails.tsx", "./SetupEffects.tsx", "../console/ActivityEntry.tsx", "../console/TargetsPanel.tsx"];
    for (const f of owner) {
      const src = readFileSync(fileURLToPath(new URL(f, import.meta.url)), "utf8").split("\n").filter(l => !/^\s*(\/\/|\*|\/\*\*)/.test(l)).join("\n");
      const quoted = src.match(/(["'`>])[^"'`<>]*\bERC-?20\b[^"'`<>]*\1?/g) ?? [];
      expect(quoted.filter(q => !/erc20[_-]/i.test(q)), f).toEqual([]);
    }
  });
});
