import { renderToStaticMarkup } from "react-dom/server";
import { expect, it } from "vitest";
import type { NetworkCapability } from "../api";
import { InitialNetworkChoice } from "./InitialNetworkChoice";

it("keeps initial choices compact and blocks a previously selected unavailable network", () => {
  const networks: NetworkCapability[] = [
    { chain: "base", chain_id: 8453, environment: "mainnet", quick_setup: true, existing_safe_config: true, note: "" },
    { chain: "optimism", chain_id: 10, environment: "mainnet", quick_setup: false, existing_safe_config: false, setup_retired: true, new_setup_available: false, existing_safe_manage: true, note: "Optimism is not available in this release: no new setup, add-chain or quote. Existing Safes on it remain readable in Manage." },
  ];
  const render = (selected: string) => renderToStaticMarkup(<InitialNetworkChoice networks={networks} selected={selected} busy={false} onSelect={() => {}} onContinue={() => {}} />);
  const blocked = render("optimism");
  expect(blocked).not.toContain("Optimism");
  expect(blocked).not.toContain("Coming soon");
  expect(blocked).not.toContain("not available in this release");
  expect(blocked).not.toContain("More networks");
  expect(blocked).not.toContain('value="optimism"');
  expect(blocked).toMatch(/<button[^>]*disabled=""/);
  expect(render("base")).not.toMatch(/<button[^>]*disabled=""/);
});


it("uses new-Safe capability for added HyperEVM while keeping unsupported creation separate", () => {
  const html=renderToStaticMarkup(<InitialNetworkChoice adding networks={[{chain:"hyperevm",chain_id:999,native_symbol:"HYPE",environment:"mainnet",quick_setup:true,requires_setup_plan:true,existing_safe_config:true,note:"Explicit plan"}]} selected="hyperevm" busy={false} onSelect={()=>{}} onContinue={()=>{}}/>);
  expect(html).toContain("Which network would you like to add?");
  expect(html).toContain("Network fees in HYPE");
  expect(html).not.toContain("Existing wallet and enabled module required");
  expect(html).not.toMatch(/<button[^>]*disabled=""/);
});

it("limits a fresh initial choice to the billed network, names the others in one line, and frees them when adding", () => {
  const networks: NetworkCapability[] = [
    { chain: "mainnet", chain_id: 1, native_symbol: "ETH", environment: "mainnet", quick_setup: true, existing_safe_config: true, initial_setup_available: false, initial_setup_note: "Ethereum can be added after onboarding.", note: "" },
    { chain: "base", chain_id: 8453, native_symbol: "ETH", environment: "mainnet", quick_setup: true, existing_safe_config: true, initial_setup_available: true, note: "" },
    { chain: "hyperevm", chain_id: 999, native_symbol: "HYPE", environment: "mainnet", quick_setup: true, existing_safe_config: true, initial_setup_available: false, initial_setup_note: "HyperEVM can be added after onboarding.", note: "" },
  ];
  const initial = renderToStaticMarkup(<InitialNetworkChoice networks={networks} selected="base" busy={false} onSelect={() => {}} onContinue={() => {}} />);
  // Show only where setup can start, name the rest in one line.
  expect(initial).toContain("You can add Ethereum and HyperEVM once you&#x27;re set up");
  expect(initial.match(/type="radio"/g)).toHaveLength(1);
  expect(initial).not.toContain('value="mainnet"');
  expect(initial).not.toContain('value="hyperevm"');
  expect(initial).not.toMatch(/<input[^>]*disabled=""/);
  expect(initial).toMatch(/<input[^>]*checked=""[^>]*value="base"|<input[^>]*value="base"[^>]*checked=""/);
  expect(initial).not.toMatch(/<button[^>]*disabled=""/);
  expect(renderToStaticMarkup(<InitialNetworkChoice networks={networks} selected="mainnet" busy={false} onSelect={() => {}} onContinue={() => {}} />)).toMatch(/<button[^>]*disabled=""/);
  const adding = renderToStaticMarkup(<InitialNetworkChoice adding networks={networks} selected="mainnet" busy={false} onSelect={() => {}} onContinue={() => {}} />);
  expect(adding).not.toContain("once you&#x27;re set up");
  expect(adding.match(/type="radio"/g)).toHaveLength(3);
  expect(adding).not.toMatch(/<input[^>]*disabled=""/);
  expect(adding).not.toMatch(/<button[^>]*disabled=""/);
});

it("keeps initial and add-chain pickers chain-only; the Safe choice belongs on the next page", () => {
  const networks: NetworkCapability[] = [{ chain: "base", chain_id: 8453, native_symbol: "ETH", environment: "mainnet", quick_setup: true, existing_safe_config: true, initial_setup_available: true, note: "" }];
  const without = renderToStaticMarkup(<InitialNetworkChoice networks={networks} selected="base" busy={false} onSelect={() => {}} onContinue={() => {}} />);
  expect(without).not.toContain("I already have a Safe");
  expect(without).not.toContain('data-safe-route');
  expect(without).not.toContain('Create a new wallet');
  const adding = renderToStaticMarkup(<InitialNetworkChoice adding networks={networks} selected="base" busy={false} onSelect={() => {}} onContinue={() => {}} />);
  expect(adding).not.toContain("I already have a Safe");
});

// When Base is the only network a first setup can start on, the page doesn't ask.
it("names the only first-setup network, and nothing when there is a real choice", async () => {
  const { onlyInitialChoice } = await import("./InitialNetworkChoice");
  const base: NetworkCapability = { chain: "base", chain_id: 8453, environment: "mainnet", quick_setup: true, existing_safe_config: true, note: "" };
  const eth: NetworkCapability = { chain: "mainnet", chain_id: 1, environment: "mainnet", quick_setup: true, existing_safe_config: true, note: "" };
  const soon: NetworkCapability = { ...eth, coming_soon: true } as NetworkCapability;
  const later: NetworkCapability = { ...eth, initial_setup_available: false } as NetworkCapability;
  expect(onlyInitialChoice([base])).toBe("base");
  expect(onlyInitialChoice([base, soon])).toBe("base");
  expect(onlyInitialChoice([base, later])).toBe("base");
  expect(onlyInitialChoice([base, eth])).toBeNull();
  expect(onlyInitialChoice([])).toBeNull();
});

// Adding a network says what the user gets, not a label.
it("says what adding a network gives the owner", () => {
  const html = renderToStaticMarkup(<InitialNetworkChoice networks={[{ chain: "hyperevm", chain_id: 999, environment: "mainnet", quick_setup: true, existing_safe_config: true, note: "" }]} selected="" busy={false} onSelect={() => {}} onContinue={() => {}} adding />);
  expect(html).toContain("Your agent gets a new Orbit wallet there, owned by you, with the same owners and limits.");
  expect(html).not.toContain("Add a network to Orbit.");
});

// Networks already added are never offered again.
import { addableNetworks } from "./InitialNetworkChoice";
it("Add a network leaves out the source and every network already added", () => {
  const n = (chain: string, chain_id: number) => ({ chain, chain_id, environment: "mainnet", quick_setup: true, existing_safe_config: true, note: "" });
  const all = [n("base", 8453), n("mainnet", 1), n("hyperevm", 999)];
  expect(addableNetworks(all, 1, [{ chain: "mainnet" }, { chain: "base" }]).map(x => x.chain)).toEqual(["hyperevm"]);
  expect(addableNetworks(all, 8453, [{ chain: "base" }]).map(x => x.chain)).toEqual(["mainnet", "hyperevm"]);
  expect(addableNetworks(all, 8453, [{ chain: "base" }, { chain: "mainnet" }, { chain: "hyperevm" }])).toEqual([]);
});

it("names the third phase Add when adding a network and Create on a first setup", () => {
  const networks: NetworkCapability[] = [{ chain: "base", chain_id: 8453, native_symbol: "ETH", environment: "mainnet", quick_setup: true, existing_safe_config: true, note: "" }];
  const rail = (adding: boolean) => renderToStaticMarkup(<InitialNetworkChoice adding={adding} networks={networks} selected="base" busy={false} onSelect={() => {}} onContinue={() => {}} />);
  expect(rail(true)).toContain(">Add<");
  expect(rail(true)).not.toContain(">Create<");
  expect(rail(false)).toContain(">Create<");
  expect(rail(false)).not.toContain(">Add<");
});
