import { describe, expect, it } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import { InitialNetworkChoice, initialNetworkChoices, networkChoiceEnabled } from "../InitialNetworkChoice";
import type { NetworkCapability } from "../../api";

const base: NetworkCapability = { chain: "base", chain_id: 8453, native_symbol: "ETH", environment: "mainnet", quick_setup: true, existing_safe_config: true, initial_setup_available: true, note: "" };
const eth: NetworkCapability = { chain: "mainnet", chain_id: 1, native_symbol: "ETH", environment: "mainnet", quick_setup: true, existing_safe_config: true, initial_setup_available: false, initial_setup_note: "Ethereum can be added after onboarding.", note: "" };
const hyper: NetworkCapability = { chain: "hyperevm", chain_id: 999, native_symbol: "HYPE", environment: "mainnet", quick_setup: true, existing_safe_config: true, initial_setup_available: false, initial_setup_note: "HyperEVM can be added after onboarding.", note: "" };
const retired = (chain: string, chain_id: number): NetworkCapability => ({ chain, chain_id, native_symbol: "ETH", environment: "mainnet", quick_setup: false, existing_safe_config: false, new_setup_available: false, setup_retired: true, existing_safe_manage: true, initial_setup_available: false, note: "not available in this release" } as NetworkCapability);
const all = [retired("optimism", 10), base, eth, hyper, retired("robinhood", 4663)];

describe("retired networks never reach a picker", () => {
  it("initial and add-chain choices exclude retired rows and keep one enabled initial option", () => {
    for (const adding of [false, true]) {
      const chains = initialNetworkChoices(all, adding).map(n => n.chain);
      expect(chains).not.toContain("optimism");
      expect(chains).not.toContain("robinhood");
      expect(chains).toHaveLength(3);
    }
    expect(initialNetworkChoices(all, false).filter(n => networkChoiceEnabled(n, false)).map(n => n.chain)).toEqual(["base"]);
    expect(initialNetworkChoices(all, true).filter(n => networkChoiceEnabled(n, true)).map(n => n.chain).sort()).toEqual(["base", "hyperevm", "mainnet"]);
  });
  it("the rendered picker shows no retired radio in either mode", () => {
    for (const adding of [false, true]) {
      const html = renderToStaticMarkup(<InitialNetworkChoice adding={adding} networks={all} selected="base" busy={false} onSelect={() => {}} onContinue={() => {}} />);
      expect(html).not.toContain('value="optimism"');
      expect(html).not.toContain('value="robinhood"');
      expect(html).not.toMatch(/Optimism|Robinhood/);
      expect(html.match(/type="radio"/g)).toHaveLength(adding ? 3 : 1);
    }
  });
});
