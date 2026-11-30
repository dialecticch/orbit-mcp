import { describe, expect, it } from "vitest";
import { coreAccountModels } from "../coreRows";

// A Core spot row that is unpriced in USD (value_usd null, usd_value_issue set) but carries a quote-unit mark
// (valuation.amount_quote via the module oracle) renders "≈ $ · Estimate" rather than "Unavailable".
const quote = { quote_token: 0, quote_token_id: "0x06", quote_contract: "0x" + "7".repeat(40), module: "0x" + "8".repeat(40), usd_per_quote_unit: "1.00", block: 1, block_hash: "0x" + "0".repeat(64), observed_at_ms: 1, source: "configured_module_oracle_reference_usd" };
const safe = "0x" + "2".repeat(40);
const scope = {
  safe: "hyper", safe_address: safe, chain_id: 999, source: "https://api.hyperliquid.xyz/info", issues: [] as string[],
  accounts: [{
    account: { address: safe, kind: "master" }, mode: "default", mode_issues: [], combined_nav_usd: null,
    aggregation_status: "mode_or_open_positions_require_separate_accounting", quote_usd: quote,
    spot: { source: "fresh", rows: [
      { token: 150, coin: "HYPE", total_units: "0.0134", held_units: "0", value_usd: null, usd_value_issue: "core_usd_conversion_unverified",
        valuation: { amount_quote: "0.62", quote_coin: "USDC", quote_token: 0, quote_token_id: "0x06", base_token_id: "0x0d", market_index: 107, mark_quote_per_unit: "46.3" } },
    ], complete: true, issues: [], provenance: { observed_at_ms: 1, source_time_ms: null, freshness: "fresh" } },
    native_perps: { positions: { source: "unavailable", rows: [], complete: false, issues: [], provenance: null }, reported_equity_usd: null, withdrawable_usd: null, margin_used_usd: null, counts_toward_nav: false, equity_check: null },
  }],
} as never;

describe("Spec1 acceptance (Product item): unpriced-but-quote-marked spot row", () => {
  it("reports whether the HYPE row estimates (≈) or renders Unavailable", () => {
    const models = coreAccountModels(scope, Date.now());
    const rows = models.flatMap(m => m.rows);
    // Rows carry bigint values, so the fallback search uses a BigInt-safe replacer.
    const hype = rows.find(r => (r as { name?: string }).name?.includes("HYPE") || JSON.stringify(r, (_, v) => typeof v === "bigint" ? v.toString() : v).includes("HYPE"));
    const rec = { found: !!hype, value: String((hype as { value?: unknown })?.value), indicative: (hype as { indicative?: unknown })?.indicative, pricingIssue: (hype as { pricingIssue?: unknown })?.pricingIssue };
    // eslint-disable-next-line no-console
    console.log("HYPE_ROW_RESULT " + JSON.stringify(rec));
    expect(hype, "HYPE row present in the Spot sleeve").toBeTruthy();
  });
});
