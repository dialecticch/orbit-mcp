import { renderToStaticMarkup } from "react-dom/server";
import { expect, it } from "vitest";
import { STARTER_PACKAGES_LEDE, setupPackageLine } from "./PackageSelection";
import { SetupCompletion } from "./SetupFunding";
import { fundingPrompt } from "./StopFund";
// Package copy that doesn't contradict the list, no technical funding text, and the backup tick on Ready.
it("D13: the packages lede claims nothing the list contradicts, and every package says what it does", () => {
  expect(STARTER_PACKAGES_LEDE).not.toMatch(/free|all on/i);
  expect(setupPackageLine("dialectic/tokenized-stocks")).toBeTruthy();
});
it("D14: the funding screen never shows Orbit's technical estimate note", () => {
  const address = "0x" + "2".repeat(40);
  const f = { chain: "base", address, kind: "gas_reserve", asset: "ETH", status: "estimated", balance_wei: "1", shortfall_wei: "7600000000000000", send_amount: "0.0076",
    note: "Estimate at current gas prices; refresh before funding. Unpriced costs are excluded from the known minimum." } as never;
  expect(fundingPrompt(f, "base", address).note ?? "").not.toMatch(/Unpriced|Estimate at current/);
});
it("D16: Ready ticks the backup once it is saved", () => {
  const scope = { safe: "s", chain: "base", chainId: 8453, address: "0x" + "1".repeat(40) };
  const html = renderToStaticMarkup(<SetupCompletion scope={scope} prompt={null} navigate={() => {}} onAddChain={() => {}} backupSaved/>);
  expect(html).toContain("<li>Backup saved</li>");
  expect(renderToStaticMarkup(<SetupCompletion scope={scope} prompt={null} navigate={() => {}} onAddChain={() => {}}/>)).not.toContain("Backup saved");
});

// Adding a network copies only the packages offered on the new network.
it("D19: copies only the source packages the new network offers", async () => {
  const { copiedForChain } = await import("./PackageSelection");
  const catalog = [{ package_id: "dialectic/gas-top-up", chains: [1, 8453] }, { package_id: "dialectic/basic-ops-subscribe", chains: [8453] }, { package_id: "dialectic/tokenized-stocks", chains: [1, 8453] }];
  expect(copiedForChain(["dialectic/starter-kit", "dialectic/gas-top-up", "dialectic/basic-ops-subscribe", "dialectic/tokenized-stocks"], ["dialectic/starter-kit"], catalog, 1))
    .toEqual(["dialectic/gas-top-up", "dialectic/tokenized-stocks"]);
  // Without a catalog answer nothing is dropped (Orbit still checks the choice).
  expect(copiedForChain(["dialectic/gas-top-up"], [], null, 1)).toEqual(["dialectic/gas-top-up"]);
});
it("N3: a package Orbit names nothing for never shows its raw id", async () => {
  const { setupPackageName } = await import("./PackageSelection");
  expect(setupPackageName("dialectic/tokenized-stocks", null as never)).toBe("Tokenized Stocks");
  expect(setupPackageName("someone/new-thing")).toBe("New Thing");
});
it("D19 (ov-server2): a package Orbit says the network lacks is dropped from the choice", async () => {
  const { withoutUnavailable } = await import("./PackageSelection");
  const refusal = Object.assign(new Error("Basic Ops isn't available on Ethereum"), { status: 400, data: { code: "package_unavailable_on_network", package_id: "dialectic/basic-ops-subscribe" } });
  expect(withoutUnavailable(["dialectic/gas-top-up", "dialectic/basic-ops-subscribe"], refusal)).toEqual(["dialectic/gas-top-up"]);
  expect(withoutUnavailable(["dialectic/gas-top-up"], new Error("other"))).toBeNull();
});
