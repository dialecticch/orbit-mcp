// DESIGN HARNESS mock: a consistent multi-Safe portfolio (GlobalPortfolioSnapshot).
// Every total is computed from the rows, so the page's own consistency checks pass.
import { type FakeSafe, CHAIN_IDS, fakeToken } from "./ids";

export interface Holding { token: string; amount: string; price: number }
export interface Position { id: string; label: string; protocol: string; value: number; debt?: boolean; quantity: string; unit: string; holding?: string; holdingLabel?: string }
export interface SafeBook { safe: FakeSafe; idle: Holding[]; positions: Position[] }

const usd = (n: number) => n.toFixed(2);

export function safeSnapshot(book: SafeBook, nowIso: string, ageSeconds = 42) {
  const idle = book.idle.map((h) => ({
    token: h.token, amount: h.amount, address: fakeToken(h.token), registered_in: "both",
    value: usd(Number(h.amount) * h.price), quantity_unit: h.token,
  }));
  const positions = book.positions.map((p, i) => ({
    position_id: p.id, label: p.label, description: "", value: usd(p.value), valuation_source: "accounting_instruction",
    is_debt: !!p.debt, group_id: String(i), protocol: p.protocol, exposure_raw: String(Math.round(p.value * 1e6) * (p.debt ? -1 : 1)),
    quantity: p.quantity, quantity_unit: p.unit, holding_id: p.holding ?? null, holding_label: p.holdingLabel ?? null,
    holding_evidence: { state: "nonzero", source: "module", block: 0 },
  }));
  const nav = book.idle.reduce((s, h) => s + Math.round(Number(h.amount) * h.price * 100), 0)
    + book.positions.reduce((s, p) => s + (p.debt ? -1 : 1) * Math.round(p.value * 100), 0);
  return {
    safe: book.safe.name, machine: book.safe.name, display_name: null, chain: book.safe.chain, chain_id: CHAIN_IDS[book.safe.chain],
    safe_address: book.safe.safe, accounting_basis: "oracle_reference_usd", as_of: nowIso, block: 0, data_age_seconds: ageSeconds,
    nav: { amount: (nav / 100).toFixed(2), evm_amount: (nav / 100).toFixed(2), currency: "USD", decimals: 6 },
    idle_balances: idle, positions, bridges_in_flight: [], warnings: [],
    _cents: nav,
  };
}

export function globalPortfolio(books: SafeBook[], opts: { failSafe?: string } = {}) {
  const nowIso = new Date().toISOString();
  const snaps = books.map((b) => safeSnapshot(b, nowIso));
  const byChain = new Map<string, number>();
  let total = 0, spot = 0, defi = 0;
  for (const s of snaps) {
    if (opts.failSafe === s.safe) continue;
    byChain.set(s.chain, (byChain.get(s.chain) ?? 0) + s._cents);
    total += s._cents;
  }
  for (const b of books) {
    if (opts.failSafe === b.safe.name) continue;
    spot += b.idle.reduce((x, h) => x + Math.round(Number(h.amount) * h.price * 100), 0);
    defi += b.positions.reduce((x, p) => x + (p.debt ? -1 : 1) * Math.round(p.value * 100), 0);
  }
  const safes = snaps.map(({ _cents, ...s }) => (opts.failSafe === s.safe ? { safe: s.safe, error: "The network didn't answer in time." } : s));
  return {
    core_accounts: [],
    safes,
    global: {
      chain_allocation: opts.failSafe
        ? { status: "unavailable", reason: "One Safe could not be read.", scope: "all_configured_safes", currency: "USD", chains: [] }
        : { status: "available", reason: null, scope: "all_configured_safes", currency: "USD",
            chains: [...byChain].map(([chain, cents]) => ({ chain, chain_id: CHAIN_IDS[chain], value: (cents / 100).toFixed(2) })) },
      nav: { amount: (total / 100).toFixed(2), evm_amount: (total / 100).toFixed(2), partial: !!opts.failSafe },
      sleeves: { defi_usd: (defi / 100).toFixed(2), spot_usd: (spot / 100).toFixed(2), perps_equity_usd: "0.00", bridges_usd: "0.00",
        total_usd: opts.failSafe ? null : (total / 100).toFixed(2), partial: !!opts.failSafe, unverified: [] },
      summary: [], warnings: [],
    },
  };
}

/** A healthy, plausible three-network book (prices are round mid-2026-ish figures). */
export const P = { ETH: 3420, WETH: 3420, wstETH: 4110, cbBTC: 97250, USDC: 1, HYPE: 38.4, AERO: 1.12 };

export function healthyBooks(safes: FakeSafe[]): SafeBook[] {
  const by = (c: string) => safes.find((s) => s.chain === c)!;
  return [
    { safe: by("base"), idle: [
        { token: "USDC", amount: "6240.18", price: P.USDC }, { token: "WETH", amount: "1.4120", price: P.WETH },
        { token: "cbBTC", amount: "0.04210", price: P.cbBTC }, { token: "AERO", amount: "1850.0", price: P.AERO },
        { token: "ETH", amount: "0.0185", price: P.ETH } ],
      positions: [
        { id: "morpho-cbbtc-collateral", label: "Morpho · cbBTC", protocol: "morpho", value: 7780.0, quantity: "0.08", unit: "cbBTC", holding: "morpho-cbbtc", holdingLabel: "Morpho cbBTC/USDC" },
        { id: "morpho-usdc-debt", label: "Morpho · USDC", protocol: "morpho", value: 3100.0, debt: true, quantity: "3100", unit: "USDC", holding: "morpho-cbbtc", holdingLabel: "Morpho cbBTC/USDC" },
        { id: "aave-usdc-supply", label: "Aave · USDC supplied", protocol: "aave", value: 4025.55, quantity: "4025.55", unit: "USDC", holding: "aave-usdc", holdingLabel: "Aave USDC lending" } ] },
    { safe: by("mainnet"), idle: [
        { token: "USDC", amount: "3105.42", price: P.USDC }, { token: "ETH", amount: "0.0920", price: P.ETH },
        { token: "wstETH", amount: "2.3500", price: P.wstETH } ],
      positions: [
        { id: "aave-weth-supply", label: "Aave · WETH supplied", protocol: "aave", value: 6840.0, quantity: "2.0", unit: "WETH", holding: "aave-weth", holdingLabel: "Aave ETH lending" } ] },
    { safe: by("hyperevm"), idle: [
        { token: "HYPE", amount: "142.60", price: P.HYPE }, { token: "USDC", amount: "1980.00", price: P.USDC } ],
      positions: [] },
  ];
}

/** A Hyperliquid account as Orbit sends it in `core_accounts`: a short ETH and a long BTC perp, and open orders in Orbit's
 *  own words (a stop-loss and a take-profit on the short, a limit order with an attached stop on the long, an order on a
 *  coin with no position, and one Orbit can't read). Design mock only. */
export function hlPerpsCore(safeName: string, safeAddress: string) {
  const at = Date.now(), fresh = { observed_at_ms: at - 40_000, source_time_ms: at - 41_000, freshness: "fresh" };
  const perp = (coin: string) => ({ kind: "perp", dex: null, name: coin });
  const order = (words: string, coin: string | null, side = "buy", children: unknown[] = []) => ({ words, ...(coin
    ? { order: { coin, market: perp(coin), oid: 1, side, size: "0", limit_price: "0", reduce_only: true, is_trigger: true, trigger_price: null, whole_position: true, children } }
    : { issue: "unreadable" }) });
  const quote = { quote_token: 0, quote_token_id: "0x06", quote_contract: "0x" + "7".repeat(40), module: "0x" + "8".repeat(40), usd_per_quote_unit: "1.00", block: 1, block_hash: "0x" + "0".repeat(64), observed_at_ms: at, source: "configured_module_oracle_reference_usd" };
  const account = {
    account: { address: safeAddress, kind: "master" }, mode: "default", mode_issues: [], combined_nav_usd: null, aggregation_status: "separate_surfaces_unreconciled", quote_usd: quote,
    spot: { rows: [], complete: true, issues: [], provenance: fresh },
    native_perps: {
      positions: { rows: [
        { coin: "ETH", signed_size: "-1.5", notional_usd: "5130.00", entry_price_usd: "3456.10", unrealized_pnl_usd: "54.15", leverage: { type: "cross", value: 3 }, margin_used_usd: "1710.00", liquidation_price_usd: "4398.20", mark_price_usd: "3420.00" },
        { coin: "BTC", signed_size: "0.04", notional_usd: "3890.00", entry_price_usd: "98110", unrealized_pnl_usd: "-34.40", leverage: { type: "isolated", value: 5 }, margin_used_usd: "778.00", liquidation_price_usd: "79600", mark_price_usd: "97250" },
      ], complete: true, issues: [], provenance: fresh },
      reported_equity_usd: "4200.00", withdrawable_usd: "1712.00", margin_used_usd: "2488.00",
    },
    open_orders: { rows: [
      order("Buy the position in ETH, only reduces, triggers when the price rises to 3650 USDC", "ETH"),
      order("Buy the position in ETH, only reduces, triggers when the price falls to 3150 USDC", "ETH"),
      order("Buy 0.02 BTC at 95000 USDC", "BTC", "buy", [order("Sell the position in BTC, only reduces, triggers when the price falls to 92000 USDC", "BTC", "sell")]),
      order("Sell 12 SOL at 260 USDC", "SOL", "sell"),
      order("Orbit can't read this order", null),
    ], complete: true, issues: [], provenance: fresh },
  };
  return { safe: safeName, safe_address: safeAddress, chain_id: 999, source: "info_api", issues: [], accounts: [account] };
}
