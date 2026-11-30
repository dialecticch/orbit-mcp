import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { chainName } from "../console/ChainIcon";
import { Outcome, chainDisplayName } from "./Wizard";
import { fundingChainName } from "./FundingDestination";

vi.hoisted(() => vi.stubGlobal("location", { href: "http://localhost/", search: "" }));

// Screens show the proper network name, never the raw key ("base" in the setup header, "mainnet" on the protection screen).
describe("network names", () => {
  it.each([
    ["base", "Base"], ["mainnet", "Ethereum"], ["ethereum", "Ethereum"], ["eth", "Ethereum"],
    ["optimism", "Optimism"], ["op", "Optimism"], ["hyperevm", "HyperEVM"], ["robinhood", "Robinhood"],
  ])("%s reads %s", (key, name) => {
    expect(chainName(key)).toBe(name);
    expect(chainDisplayName(key)).toBe(name);
  });

  it("never shows an unknown key in lower case", () => {
    expect(chainName("newchain")).toBe("Newchain");
    expect(fundingChainName("optimism")).toBe("Optimism");
    expect(fundingChainName("mainnet")).toBe("Ethereum");
  });

  it("names the network in outcome cards", () => {
    const html = renderToStaticMarkup(<Outcome env={{ outcome: "could_not_observe", chain: "mainnet", why: "x", actor: "kit" }} onRetry={() => {}} />);
    expect(html).toContain("Could not check Ethereum right now.");
    expect(html).not.toMatch(/\bmainnet\b/);
  });
});
