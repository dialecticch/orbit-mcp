//! Prepares one Hyperliquid perp order for the existing simulate/execute gate,
//! so an agent never hand-encodes the package's integer units.
//!
//! It SENDS NOTHING. The order is taken in plain units (coin size or a
//! US-dollar notional, a limit price or market slippage) and returned as the
//! exact `call` for `simulate_action` / `execute_action`, with the words that
//! call's simulation will show. Execution stays on the existing gate, which
//! re-checks everything (grid, minimum, direction, limits) from the simulated
//! order.
//!
//! Encoding is the declared Hyperliquid template the package uses, nothing
//! more: the action takes a six-decimal price (the template multiplies it by
//! 100 onto the 8-decimal wire) and a size in lots of the market's `szDecimals`
//! (the template multiplies it by the market's signed `sz_scale_factor`, which
//! must equal `10^(8 - szDecimals)`). Prices follow Hyperliquid's grid (five
//! significant figures, at most `6 - szDecimals` decimals, whole numbers always
//! allowed); the minimum is the one the execution gate already enforces
//! ([`crate::pipeline::core_perp::MIN_OPEN_NOTIONAL_6DP`]). A market order's
//! slippage is the caller's alone; Orbit picks none, and does not borrow the
//! stop-loss allowance a package declares for a different purpose.
//!
//! Only the reviewed template counts: markets come from
//! `dialectic/hyperliquid-perps` manifests authored against one of
//! [`crate::perp_markets::REVIEWED_SOURCES`] and signed by a pinned curator
//! ([`crate::packages::catalog::is_pinned`]). That template's `order.yaml`
//! scales the price by the literal `100` and the size by the market's
//! `sz_scale_factor` (pinned against the rooted fixture in the tests), so
//! [`TEMPLATE_PRICE_FACTOR`] is that template's, not a guess.
//!
//! The order's `slot` (0, 1 or 2 in the template) is its client order id: the
//! template's helper encodes `cloid = "CLOID" << 32 | asset << 4 | slot` (see
//! [`cloid_for`]), and the package's `cancel_order(slot)` cancels by that id.
//! Orbit picks a slot no open order of this Safe holds on that market, refuses
//! one that is held, and returns it.
use super::Service;
use super::protective_orders::{HttpVenue, MarketFacts, Venue, coin_of};
use crate::hl_exchange::{WireDecimal, decimal_text, to_price_grid, worst_price};
use alloy::primitives::{Address, U256};
use alloy::sol_types::SolValue;
use rmcp::{
    ErrorData as McpError,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, Content},
    tool, tool_router,
};
use serde::Deserialize;
use serde_json::{Value, json};

/// The template multiplies the six-decimal price by this onto the wire.
const TEMPLATE_PRICE_FACTOR: u64 = 100;
/// The template's price input carries six decimals.
const PRICE_INPUT_DECIMALS: u32 = 6;
/// CoreWriter wire values carry eight decimals.
const WIRE_DECIMALS: u32 = 8;
/// The template's order slots: 0 main, 1 stop-loss, 2 take-profit. Its
/// helper reverts on any other.
pub(crate) const SLOTS: [u8; 3] = crate::perp_markets::ORDER_SLOTS;
/// The template helper's cloid tag, ASCII "CLOID".
const CLOID_TAG: u128 = 0x434c4f4944;

/// The client order id the reviewed template's helper gives an order in
/// `slot` on `asset` (read from the deployed helper's `encodeLimitOrder` and
/// `encodeCancelOrder`, which agree; values pinned in the tests).
pub(crate) fn cloid_for(asset: u32, slot: u8) -> u128 {
    (CLOID_TAG << 32) | (u128::from(asset) << 4) | u128::from(slot)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    #[serde(alias = "long")]
    Buy,
    #[serde(alias = "short")]
    Sell,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OrderType {
    /// At your price or better.
    Limit,
    /// Now, within a slippage bound from the current price.
    Market,
}

/// Time in force, as Hyperliquid names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Tif {
    /// Post-only: waits on the book, never fills right away.
    Alo,
    /// Stays open until it fills or is cancelled.
    Gtc,
    /// Fills right away as far as it can; the rest is cancelled.
    Ioc,
}

impl Tif {
    /// CoreWriter's encoding (Alo=1, Gtc=2, Ioc=3).
    fn wire(self) -> u8 {
        match self {
            Self::Alo => 1,
            Self::Gtc => 2,
            Self::Ioc => 3,
        }
    }
    fn name(self) -> &'static str {
        match self {
            Self::Alo => "alo",
            Self::Gtc => "gtc",
            Self::Ioc => "ioc",
        }
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PreparePerpOrderArgs {
    pub safe: String,
    /// The market as the package names it: its coin (`BTC`), its label
    /// ("BTC perpetual (USDC margin)") or its position id.
    pub market: String,
    /// `buy` (long) or `sell` (short). Optional for a close: it is the
    /// opposite of the open position.
    #[serde(default)]
    pub side: Option<Side>,
    /// Size in coin units, for example "0.00014". Give this OR `size_usd`.
    #[serde(default)]
    pub size: Option<String>,
    /// Size as a US-dollar (USDC) notional, for example "25". Give this OR
    /// `size`.
    #[serde(default)]
    pub size_usd: Option<String>,
    /// `limit` (needs `limit_price`) or `market` (needs `slippage_bps`, unless
    /// the package declares a limit).
    pub order_type: OrderType,
    /// The limit price in USDC, for a limit order.
    #[serde(default)]
    pub limit_price: Option<String>,
    /// For a market order: the worst price you accept, in basis points from
    /// the current price (100 = 1%).
    #[serde(default)]
    pub slippage_bps: Option<u32>,
    /// The order may only shrink an open position.
    #[serde(default)]
    pub reduce_only: bool,
    /// `gtc` (default for a limit order), `ioc` (always for a market order or
    /// a close) or `alo` (post-only).
    #[serde(default)]
    pub tif: Option<Tif>,
    /// Close the open position (reduce-only, fills right away). Without a
    /// size it closes the whole position.
    #[serde(default)]
    pub close_position: bool,
    /// Optional: the package's order slot (0, 1 or 2), which the package's
    /// cancel names. Omit it and Orbit picks one no open order holds; the
    /// answer returns the slot used.
    #[serde(default)]
    pub slot: Option<String>,
    /// Optional, for an order that opens or adds: a stop-loss trigger price in USDC that Orbit
    /// places after the order fills. Give this OR `stop_loss_percent`.
    #[serde(default)]
    pub stop_loss_price: Option<String>,
    /// Optional, for an order that opens or adds: a stop-loss this many percent from the fill
    /// price (for example "5"), placed by Orbit after the order fills.
    #[serde(default)]
    pub stop_loss_percent: Option<String>,
}

/// One market the package declares and this Safe's root covers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PackageMarket {
    pub label: String,
    pub position_id: String,
    pub asset: u32,
    pub sz_scale_factor: u64,
    pub place_action: Option<String>,
    pub close_action: Option<String>,
}

/// What the person asked for, before any market facts.
#[derive(Clone, Debug)]
pub(crate) struct Ask {
    pub side: Option<Side>,
    pub size: Option<String>,
    pub size_usd: Option<String>,
    pub order_type: OrderType,
    pub limit_price: Option<String>,
    pub slippage_bps: Option<u32>,
    pub reduce_only: bool,
    pub tif: Option<Tif>,
    pub close_position: bool,
}

/// A refusal: nothing was prepared, and nothing is ever sent from here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Refusal {
    pub state: &'static str,
    pub sentence: String,
    /// What the agent can do instead, when there is a way on (#389).
    pub next: Option<String>,
}

fn refuse(state: &'static str, sentence: impl Into<String>) -> Refusal {
    Refusal {
        state,
        sentence: sentence.into(),
        next: None,
    }
}

/// The order, ready for the gate.
#[derive(Clone, Debug)]
pub(crate) struct Prepared {
    pub coin: String,
    pub asset: u32,
    pub is_buy: bool,
    /// Size in coin units, on the market's size step.
    pub size: String,
    /// Price bound in USDC, on the market's price grid.
    pub limit_price: String,
    pub reduce_only: bool,
    pub tif: Tif,
    /// The exact call for simulate_action / execute_action.
    pub call: Value,
    /// The CoreWriter wire the template makes from `call`.
    pub sz_wire: u64,
    pub limit_px_wire: u64,
    /// Plain sentences about anything Orbit adjusted or derived.
    pub notes: Vec<String>,
    /// The template slot, and the client order id it gives this order.
    pub slot: u8,
    pub cloid: u128,
}

/// The slot this order uses. `held` is every client order id this Safe's
/// open orders (and Orbit's own recorded orders still open) carry. A slot
/// asked for must be free; otherwise the lowest free one is used.
pub(crate) fn pick_slot(
    asked: Option<&str>,
    asset: u32,
    coin: &str,
    held: &std::collections::BTreeSet<u128>,
) -> Result<u8, Refusal> {
    let free = |s: u8| !held.contains(&cloid_for(asset, s));
    match asked.map(str::trim) {
        Some(text) => {
            let Some(slot) = text.parse::<u8>().ok().filter(|s| SLOTS.contains(s)) else {
                return Err(refuse(
                    "bad_slot",
                    "The order slot must be 0, 1 or 2. Leave it out and Orbit picks a free one. Nothing was prepared.",
                ));
            };
            if !free(slot) {
                return Err(refuse(
                    "slot_in_use",
                    format!(
                        "An open {coin} order already uses slot {slot}. Leave the slot out and Orbit picks a free one, or cancel that order first. Nothing was prepared."
                    ),
                ));
            }
            Ok(slot)
        }
        None => SLOTS.into_iter().find(|s| free(*s)).ok_or_else(|| {
            refuse(
                "slots_full",
                format!(
                    "Your Hyperliquid package can keep three {coin} orders apart, and three are open now. Cancel one first. Nothing was prepared."
                ),
            )
        }),
    }
}

/// The refusal for an order that may open or add to a position while a waiting stop-loss's record
/// can't be read: the order could take that stop's slot and leave a position without it. An order
/// that can only shrink a position is never held back.
pub(crate) fn stop_records_unreadable(stops_read: bool, only_shrinks: bool) -> Option<Refusal> {
    (!stops_read && !only_shrinks).then(|| Refusal {
        next: Some(
            "To close or shrink a position now, prepare it with close_position or reduce_only. For a new order, try again in a minute; if it stays like this, ask the person to check that Orbit can read the files in its own data folder."
                .into(),
        ),
        ..refuse(
            "stop_records_unreadable",
            "Orbit can't read its own records of stop-losses that are waiting for an order, so it can't open or add to a position safely. Nothing was sent. Closing and shrinking a position still work.",
        )
    })
}

/// Each open order's words by its client order id ("buy 2.5 at 38"), from a `frontendOpenOrders`
/// answer. A row whose side, size or price isn't readable has no words; [`open_cloids`] still
/// counts it.
pub(crate) fn open_order_words(body: &Value) -> std::collections::BTreeMap<u128, String> {
    let number = |v: &Value| {
        v.as_str()
            .filter(|t| !t.is_empty() && t.len() <= 40)
            .filter(|t| t.bytes().all(|b| b.is_ascii_digit() || b == b'.'))
            .map(str::to_owned)
    };
    body.as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let id = u128::from_str_radix(row["cloid"].as_str()?.strip_prefix("0x")?, 16).ok()?;
            let side = match row["side"].as_str()? {
                "B" => "buy",
                "A" => "sell",
                _ => return None,
            };
            let (size, price) = (number(&row["sz"])?, number(&row["limitPx"])?);
            Some((id, format!("{side} {size} at {price}")))
        })
        .collect()
}

/// [`pick_slot`]'s `slots_full` refusal for an order that closes the position: the same state, naming what holds
/// each slot and the way out.
pub(crate) fn close_slots_full(
    asset: u32,
    coin: &str,
    open: &std::collections::BTreeMap<u128, String>,
) -> Refusal {
    let held: Vec<String> = SLOTS
        .into_iter()
        .map(|s| match open.get(&cloid_for(asset, s)) {
            Some(words) => format!("slot {s}: {words}"),
            None => format!("slot {s}: waiting for approval or still being processed"),
        })
        .collect();
    refuse(
        "slots_full",
        format!(
            "All three {coin} order slots are taken by orders that haven't finished ({}); cancel one and its slot is free for this close, and stop-losses already in place stay in place. Nothing was prepared.",
            held.join("; ")
        ),
    )
}

fn pow10(n: u32) -> U256 {
    U256::from(10u64).pow(U256::from(n))
}

fn ceil_div(n: U256, d: U256) -> U256 {
    let q = n / d;
    if (n % d).is_zero() {
        q
    } else {
        q + U256::from(1u8)
    }
}

/// A price or dollar amount as the words show it: thousands grouped, every
/// significant decimal (the same as the decoder's words).
fn shown(d: &WireDecimal) -> String {
    let (m, sc) = d.parts();
    crate::onboard::swap_exec::units(U256::from(m), u8::try_from(sc).unwrap_or(u8::MAX))
}

/// Lots (`10^-szDecimals` units) to coin text.
fn lots_text(lots: u128, sz_decimals: u32) -> String {
    decimal_text(lots, sz_decimals)
}

/// A coin size or US-dollar amount as typed, or a plain refusal.
fn amount(text: &str, what: &str) -> Result<WireDecimal, Refusal> {
    WireDecimal::parse(text.trim()).map_err(|_| {
        refuse(
            "bad_amount",
            format!(
                "Orbit couldn't read the {what} \"{}\". Use plain digits, like 0.01 or 25. Nothing was prepared.",
                text.trim().chars().take(24).collect::<String>()
            ),
        )
    })
}

/// A price onto the grid. A buy's limit rounds down and a sell's rounds up,
/// so the bound is never worse than the one asked for.
fn on_grid(price: &WireDecimal, sz_decimals: u32, up: bool) -> Option<WireDecimal> {
    let (m, sc) = price.parts();
    let (num, sc) = to_price_grid(m, sc, sz_decimals, up);
    (num > 0)
        .then(|| WireDecimal::parse(&decimal_text(num, sc)).ok())
        .flatten()
}

/// `price` in the template's six-decimal input units.
fn price_input(price: &WireDecimal) -> Option<U256> {
    let (m, sc) = price.parts();
    (sc <= PRICE_INPUT_DECIMALS).then(|| U256::from(m) * pow10(PRICE_INPUT_DECIMALS - sc))
}

/// The market's fixed precision as the package and Hyperliquid both state
/// it. A mismatch is a market Orbit can't encode for.
pub(crate) fn check_scale(market: &PackageMarket, facts: &MarketFacts) -> Result<(), Refusal> {
    let expected = (facts.sz_decimals <= WIRE_DECIMALS)
        .then(|| 10u64.checked_pow(WIRE_DECIMALS - facts.sz_decimals))
        .flatten();
    if facts.asset != market.asset || expected != Some(market.sz_scale_factor) {
        return Err(refuse(
            "market_mismatch",
            format!(
                "Your Hyperliquid package and Hyperliquid itself describe {} differently right now, so Orbit won't prepare an order for it. Nothing was prepared.",
                facts.coin
            ),
        ));
    }
    Ok(())
}

/// Build the order from what was asked, the market as Hyperliquid describes
/// it now, the package's declared slippage (if any) and, for a close, the
/// signed size of the open position. Pure: every number comes from here.
pub(crate) fn prepare(
    ask: &Ask,
    market: &PackageMarket,
    facts: &MarketFacts,
    position: Option<&str>,
    slot: u8,
) -> Result<Prepared, Refusal> {
    if !SLOTS.contains(&slot) {
        return Err(refuse(
            "bad_slot",
            "The order slot must be 0, 1 or 2. Nothing was prepared.",
        ));
    }
    check_scale(market, facts)?;
    let coin = facts.coin.clone();
    let szd = facts.sz_decimals;
    let mut notes = vec![];

    // ── side and the position a close needs ──
    let close = ask.close_position;
    let (is_buy, open_lots) = if close {
        let Some(signed) = position else {
            return Err(refuse(
                "no_position",
                format!("You have no open {coin} position to close. Nothing was prepared."),
            ));
        };
        let long = !signed.starts_with('-');
        let size = amount(signed.trim_start_matches('-'), "position size").map_err(|_| {
            refuse(
                "position_unreadable",
                format!(
                    "Hyperliquid's answer about your {coin} position couldn't be read, so Orbit prepared nothing. Try again in a minute."
                ),
            )
        })?;
        let (m, sc) = size.parts();
        let scaled = U256::from(m) * pow10(szd);
        if sc > szd + 8 || !(scaled % pow10(sc)).is_zero() {
            return Err(refuse(
                "position_unreadable",
                format!(
                    "Hyperliquid's answer about your {coin} position couldn't be read, so Orbit prepared nothing. Try again in a minute."
                ),
            ));
        }
        let lots = scaled / pow10(sc);
        let is_buy = !long;
        if let Some(side) = ask.side
            && (side == Side::Buy) != is_buy
        {
            return Err(refuse(
                "wrong_side",
                format!(
                    "Your {coin} position is a {}, so closing it is a {}. Nothing was prepared.",
                    if long { "long" } else { "short" },
                    if is_buy { "buy" } else { "sell" }
                ),
            ));
        }
        (is_buy, Some(lots))
    } else {
        let Some(side) = ask.side else {
            return Err(refuse(
                "no_side",
                "Say whether to buy (go long) or sell (go short). Nothing was prepared.",
            ));
        };
        (side == Side::Buy, None)
    };
    let reduce_only = close || ask.reduce_only;

    // ── time in force ──
    let tif = match (close, ask.order_type, ask.tif) {
        (true, _, Some(t)) if t != Tif::Ioc => {
            return Err(refuse(
                "bad_tif",
                "A close fills right away, and whatever doesn't fill is cancelled; it can't wait on the order book. Nothing was prepared.",
            ));
        }
        (false, OrderType::Market, Some(t)) if t != Tif::Ioc => {
            return Err(refuse(
                "bad_tif",
                "A market order fills right away, and whatever doesn't fill is cancelled; for an order that waits, use a limit order. Nothing was prepared.",
            ));
        }
        (true, _, _) | (_, OrderType::Market, _) => Tif::Ioc,
        (false, OrderType::Limit, t) => t.unwrap_or(Tif::Gtc),
    };

    // ── price bound ──
    let (limit, reference) = match ask.order_type {
        OrderType::Limit => {
            if ask.slippage_bps.is_some() {
                return Err(refuse(
                    "mixed_order_type",
                    "A limit order takes a price, not a slippage allowance. Nothing was prepared.",
                ));
            }
            let Some(text) = ask.limit_price.as_deref() else {
                return Err(refuse(
                    "no_price",
                    "A limit order needs a price. Nothing was prepared.",
                ));
            };
            let asked = amount(text, "price")?;
            let limit = on_grid(&asked, szd, !is_buy).ok_or_else(|| {
                refuse(
                    "bad_price",
                    format!(
                        "{} is too small a price for {coin}. Nothing was prepared.",
                        asked.as_str()
                    ),
                )
            })?;
            if limit.value_cmp(&asked).is_ne() {
                notes.push(format!(
                    "Orbit rounded your price {} to {}, the nearest price {coin} accepts.",
                    if is_buy { "down" } else { "up" },
                    shown(&limit)
                ));
            }
            // A limit through the market fills at once. Said as a
            // fact against the price Hyperliquid reports now; no threshold.
            let through = if is_buy {
                limit.value_cmp(&facts.mark).is_gt()
            } else {
                limit.value_cmp(&facts.mark).is_lt()
            };
            if through {
                notes.push(format!(
                    "Your price is {} {coin}'s current price of {}, so {}.",
                    if is_buy { "above" } else { "below" },
                    shown(&facts.mark),
                    if tif == Tif::Alo {
                        "Hyperliquid will refuse it as a post-only order"
                    } else if is_buy {
                        "it fills right away, at up to your price"
                    } else {
                        "it fills right away, at no less than your price"
                    }
                ));
            }
            (limit.clone(), limit)
        }
        OrderType::Market => {
            if ask.limit_price.is_some() {
                return Err(refuse(
                    "mixed_order_type",
                    "A market order takes a slippage allowance, not a price. For your own price, use a limit order. Nothing was prepared.",
                ));
            }
            // The caller's allowance only.
            let Some(bps) = ask.slippage_bps else {
                return Err(refuse(
                    "no_slippage",
                    "A market order needs the most the price may move against you, in basis points (100 = 1%). Orbit doesn't pick one for you. Nothing was prepared.",
                ));
            };
            let limit = worst_price(&facts.mark, bps, !is_buy, szd).ok_or_else(|| {
                refuse(
                    "bad_slippage",
                    format!(
                        "A {bps} basis-point allowance leaves no usable price for {coin}. Nothing was prepared."
                    ),
                )
            })?;
            notes.push(format!(
                "As a market order, it fills at the best price on offer, but no {} than {} ({} basis points {} {coin}'s price of {} now; the limit does not move if the price does).",
                if is_buy { "higher" } else { "lower" },
                shown(&limit),
                bps,
                if is_buy { "above" } else { "below" },
                shown(&facts.mark),
            ));
            // A dollar-sized buy is sized at its worst price, so
            // it never spends more than the dollars asked.
            let reference = if is_buy {
                limit.clone()
            } else {
                facts.mark.clone()
            };
            (limit, reference)
        }
    };
    let px_input = price_input(&limit).ok_or_else(|| {
        refuse(
            "bad_price",
            format!(
                "Orbit can't express {} as a {coin} price. Nothing was prepared.",
                limit.as_str()
            ),
        )
    })?;

    // ── size in lots ──
    let step = lots_text(1, szd);
    let lots: U256 = match (ask.size.as_deref(), ask.size_usd.as_deref()) {
        (Some(_), Some(_)) => {
            return Err(refuse(
                "two_sizes",
                "Give the size in coins or in dollars, not both. Nothing was prepared.",
            ));
        }
        (Some(text), None) => {
            let size = amount(text, "size")?;
            let (m, sc) = size.parts();
            let scaled = U256::from(m) * pow10(szd);
            let lots = scaled / pow10(sc);
            if !(scaled % pow10(sc)).is_zero() && !lots.is_zero() {
                notes.push(format!(
                    "Orbit rounded the size down to {} {coin}; {coin} sizes go in steps of {step}.",
                    lots_text(lots.to::<u128>(), szd)
                ));
            }
            lots
        }
        (None, Some(text)) => {
            let usd = amount(text, "dollar amount")?;
            let (um, us) = usd.parts();
            let (pm, ps) = reference.parts();
            let lots = U256::from(um) * pow10(ps) * pow10(szd) / (U256::from(pm) * pow10(us));
            if !lots.is_zero() {
                notes.push(format!(
                    "Orbit sized this from {} USDC at {} per {coin}, rounded down to {coin}'s size step of {step}.",
                    shown(&usd),
                    shown(&reference)
                ));
            }
            lots
        }
        (None, None) => match open_lots {
            Some(lots) => lots,
            None => {
                return Err(refuse(
                    "no_size",
                    "Give a size, in coins (size) or in dollars (size_usd). Nothing was prepared.",
                ));
            }
        },
    };
    if lots.is_zero() {
        return Err(refuse(
            "below_step",
            format!(
                "That is less than the smallest {coin} order, {step} {coin}. Nothing was prepared."
            ),
        ));
    }
    if let Some(open) = open_lots
        && lots > open
    {
        return Err(refuse(
            "larger_than_position",
            format!(
                "That is more than your open {coin} position of {} {coin}. Nothing was prepared.",
                lots_text(open.to::<u128>(), szd)
            ),
        ));
    }

    // ── the wire the template makes, which must fit CoreWriter's uint64 ──
    let too_large = || {
        refuse(
            "too_large",
            format!("That order is too large for a {coin} order. Nothing was prepared."),
        )
    };
    let sz_wire = lots
        .checked_mul(U256::from(market.sz_scale_factor))
        .filter(|w| *w <= U256::from(u64::MAX))
        .ok_or_else(too_large)?;
    let px_wire = px_input
        .checked_mul(U256::from(TEMPLATE_PRICE_FACTOR))
        .filter(|w| *w <= U256::from(u64::MAX))
        .ok_or_else(too_large)?;

    // ── the minimum the execution gate enforces for an opening order ──
    if !reduce_only {
        let min = U256::from(crate::pipeline::core_perp::MIN_OPEN_NOTIONAL_6DP);
        let notional = ceil_div(px_wire * sz_wire, pow10(10));
        if notional < min {
            let need = ceil_div(
                min * pow10(10),
                px_wire * U256::from(market.sz_scale_factor),
            );
            return Err(refuse(
                "below_minimum",
                format!(
                    "This order is worth about {} USDC. Hyperliquid's smallest order that opens or adds to a position is {} USDC, so at {} that is at least {} {coin}. Nothing was prepared.",
                    crate::reads::hypercore::units_6(notional.to::<u64>()),
                    crate::pipeline::core_perp::MIN_OPEN_NOTIONAL_6DP / 1_000_000,
                    shown(&limit),
                    lots_text(need.to::<u128>(), szd)
                ),
            ));
        }
    }

    // ── the call ──
    let slot_text = slot.to_string();
    let (action, params) = if close {
        let action = market.close_action.clone().ok_or_else(|| {
            refuse(
                "not_allowed",
                format!("Your Safe isn't allowed to close {coin} positions. Nothing was prepared."),
            )
        })?;
        (
            action,
            json!({"is_buy": is_buy, "limit_px": px_input.to_string(), "sz": lots.to_string(), "slot": slot_text}),
        )
    } else {
        let action = market.place_action.clone().ok_or_else(|| {
            refuse(
                "not_allowed",
                format!("Your Safe isn't allowed to place {coin} orders. Nothing was prepared."),
            )
        })?;
        (
            action,
            json!({"is_buy": is_buy, "limit_px": px_input.to_string(), "sz": lots.to_string(),
                "reduce_only": reduce_only, "tif": tif.wire().to_string(), "slot": slot_text}),
        )
    };
    Ok(Prepared {
        coin,
        asset: market.asset,
        is_buy,
        size: lots_text(lots.to::<u128>(), szd),
        limit_price: limit.as_str().to_owned(),
        reduce_only,
        tif,
        call: json!({"kind": "harvest", "action": action, "params": params}),
        sz_wire: sz_wire.to::<u64>(),
        limit_px_wire: px_wire.to::<u64>(),
        notes,
        slot,
        cloid: cloid_for(market.asset, slot),
    })
}

/// The words, from the SAME decoder a simulation of this call uses: the
/// CoreWriter action the template makes is decoded by
/// [`crate::writes::in_words::decode_core`] and restated by
/// [`crate::writes::in_words::order_words`].
pub(crate) fn words(p: &Prepared, safe: Address, quote: Option<String>) -> Option<String> {
    use crate::writes::in_words::{CoreAction, decode_core, order_words};
    let mut action = vec![1u8, 0, 0, 1];
    action.extend(
        crate::writes::in_words::WordsLimitOrder {
            asset: p.asset,
            isBuy: p.is_buy,
            limitPx: p.limit_px_wire,
            sz: p.sz_wire,
            reduceOnly: p.reduce_only,
            tif: p.tif.wire(),
            cloid: p.cloid,
        }
        .abi_encode(),
    );
    let evidence = crate::writes::corewriter::CoreWriterEvidence {
        account: safe,
        actions: vec![action.into()],
        complete: true,
        dropped_ours: false,
    };
    let CoreAction::Order { mut order, .. } = decode_core(Some(&evidence), safe) else {
        return None;
    };
    order.coin = Some(p.coin.clone());
    order.quote = quote;
    let mut text = order_words(&order);
    for note in &p.notes {
        text.push(' ');
        text.push_str(note);
    }
    Some(text)
}

/// The package's perp markets this Safe's root covers, with their actions. The
/// reviewed template only: the perps package, authored against a reviewed
/// integrations source, from a curator whose key matches an effective pin (the
/// catalog's own rule).
pub(crate) fn is_reviewed_template(
    m: &crate::packages::PackageManifest,
    trusted_curators: &std::collections::BTreeMap<String, Address>,
) -> bool {
    crate::perp_markets::is_template_package(&m.package_id)
        && m.metadata
            .integrations_ref
            .as_deref()
            .is_some_and(crate::perp_markets::is_reviewed_source)
        && crate::packages::catalog::is_pinned(trusted_curators, m)
}

pub(crate) fn package_markets<'a>(
    manifests: impl IntoIterator<Item = &'a crate::packages::PackageManifest>,
    trusted_curators: &std::collections::BTreeMap<String, Address>,
    lib: &crate::instructions::InstructionLibrary,
    composed: &[crate::compose::CaliberPosition],
) -> Vec<PackageMarket> {
    let action_for = |position_id: &str, verb: &str| {
        lib.iter()
            .find(|a| {
                a.protocol == "hyperliquid"
                    && a.action == verb
                    && a.instruction.position_id.to_string() == position_id
            })
            .map(|a| a.qualified_name.clone())
    };
    let mut out: Vec<PackageMarket> = vec![];
    let manifests: Vec<_> = manifests
        .into_iter()
        .filter(|m| is_reviewed_template(m, trusted_curators))
        .collect();
    for m in manifests.iter() {
        let Some(section) = m.chain_section(999) else {
            continue;
        };
        for p in section
            .positions
            .iter()
            .filter(|p| p.instruction_key == "hyperliquid-perp")
        {
            let text = |k: &str| p.vars.get(k).and_then(Value::as_str).map(str::trim);
            let (Some(label), Some(asset), Some(scale)) = (
                text("label").filter(|l| !l.is_empty()),
                text("asset").and_then(|a| a.parse::<u32>().ok()),
                text("sz_scale_factor").and_then(|s| s.parse::<u64>().ok()),
            ) else {
                continue;
            };
            let place_action = action_for(&p.position_id, "place_limit_order");
            let close_action = action_for(&p.position_id, "close_position");
            if (place_action.is_none() && close_action.is_none())
                || out.iter().any(|o| o.position_id == p.position_id)
            {
                continue;
            }
            out.push(PackageMarket {
                label: label.to_owned(),
                position_id: p.position_id.clone(),
                asset,
                sz_scale_factor: scale,
                place_action,
                close_action,
            });
        }
    }
    // The markets the Safe's root binds under the trusted package, from the
    // same reader the stop-loss uses: the composed position must be in the root
    // and every instruction there must commit to its asset. What doesn't check
    // out is left out, so it stays refused.
    for b in crate::tools::protective_orders::bound_markets(lib, composed) {
        let Some(p) = composed.iter().find(|p| p.position_id == b.position_id) else {
            continue;
        };
        if !manifests.iter().any(|m| m.package_id == b.package_id)
            || out.iter().any(|o| o.position_id == b.position_id)
        {
            continue;
        }
        let (Some(label), Some(scale)) = (
            p.vars
                .get("label")
                .map(|l| l.trim())
                .filter(|l| !l.is_empty()),
            p.vars
                .get("sz_scale_factor")
                .and_then(|s| s.parse::<u64>().ok()),
        ) else {
            continue;
        };
        let place_action = action_for(&b.position_id, "place_limit_order");
        let close_action = action_for(&b.position_id, "close_position");
        if place_action.is_none() && close_action.is_none() {
            continue;
        }
        out.push(PackageMarket {
            label: label.to_owned(),
            position_id: b.position_id,
            asset: b.asset,
            sz_scale_factor: scale,
            place_action,
            close_action,
        });
    }
    out
}

/// A market name from Hyperliquid's list, if it is safe to show: a plain symbol, or a HIP-3
/// market's strict `<dex>:<COIN>` (`in_words::market_symbol`). The markets offered here are the
/// installed package's own, so a HIP-3 name only appears for a declared dex.
pub(crate) fn market_symbol(name: &str) -> Option<String> {
    crate::writes::in_words::market_symbol(name)
}

/// The one market `asked` names: its coin (from Hyperliquid's own list,
/// `coin_at`), its package label, or its position id.
pub(crate) fn match_market<'a>(
    asked: &str,
    markets: &'a [PackageMarket],
    coin_at: impl Fn(u32) -> Option<String>,
) -> Result<&'a PackageMarket, Refusal> {
    let asked = asked.trim();
    let coin = coin_of(asked);
    let hits: Vec<&PackageMarket> = markets
        .iter()
        .filter(|m| {
            m.label.eq_ignore_ascii_case(asked)
                || m.position_id == asked
                || coin.as_deref().is_some_and(|c| {
                    coin_at(m.asset).is_some_and(|name| name.eq_ignore_ascii_case(c))
                })
        })
        .collect();
    match hits.as_slice() {
        [one] => Ok(one),
        _ => {
            let names: Vec<String> = markets
                .iter()
                .map(|m| coin_at(m.asset).unwrap_or_else(|| m.label.clone()))
                .collect();
            Err(refuse(
                "market_not_covered",
                if names.is_empty() {
                    "This Safe can't trade any Hyperliquid market yet. Nothing was prepared."
                        .to_owned()
                } else {
                    format!(
                        "This Safe can trade {} on Hyperliquid; name one of them. Nothing was prepared.",
                        names.join(", ")
                    )
                },
            ))
        }
    }
}

/// The client order ids in a `frontendOpenOrders` answer. Any row whose
/// id can't be read refuses the whole read: a slot is never called free on a
/// half-read book.
pub(crate) fn open_cloids(body: &Value) -> Result<std::collections::BTreeSet<u128>, ()> {
    let rows = body.as_array().ok_or(())?;
    let mut out = std::collections::BTreeSet::new();
    for row in rows {
        match &row["cloid"] {
            Value::Null => {}
            Value::String(hex) => {
                let digits = hex.strip_prefix("0x").ok_or(())?;
                out.insert(u128::from_str_radix(digits, 16).map_err(|_| ())?);
            }
            _ => return Err(()),
        }
    }
    Ok(out)
}

/// The client order ids of Orbit's own recorded Core orders, each
/// with the newest moment (unix s) Orbit recorded each one.
pub(crate) fn recorded_cloids(
    rows: &[crate::indexer::store::ExecutionRow],
) -> std::collections::BTreeMap<u128, i64> {
    let mut out = std::collections::BTreeMap::new();
    for r in rows {
        let Ok(v) = serde_json::from_str::<Value>(&r.result_json) else {
            continue;
        };
        let Some(cloid) = v["core_order"]["order"]["cloid"]
            .as_str()
            .and_then(|h| h.strip_prefix("0x"))
            .and_then(|h| u128::from_str_radix(h, 16).ok())
        else {
            continue;
        };
        let at = out.entry(cloid).or_insert(r.ts_unix);
        *at = (*at).max(r.ts_unix);
    }
    out
}

/// How long after Orbit recorded a Core order Hyperliquid may still not know
/// it. A CoreWriter action reaches HyperCore a few seconds after its HyperEVM
/// block; this is that processing delay with room to spare, not a policy
/// number. Inside it, "unknown" means "not yet seen".
pub(crate) const CORE_PROCESSING_DELAY_S: i64 = 60;

/// Does an `orderStatus` answer for a recorded id keep its slot taken? An
/// open or triggered order does, and so does an answer Orbit can't read. An
/// id Hyperliquid doesn't know yet holds while it was recorded within
/// [`CORE_PROCESSING_DELAY_S`] (`recent`); after that, and for a finished
/// order, the slot is free.
pub(crate) fn status_holds(status: Option<&Value>, recent: bool) -> bool {
    let Some(status) = status else {
        return true;
    };
    match status["status"].as_str() {
        Some("unknownOid") => recent,
        Some("order") => !matches!(
            status["order"]["status"].as_str(),
            Some(s) if s != "open" && s != "triggered"
        ),
        _ => true,
    }
}

/// The most of Orbit's own recorded executions read for slot ids: a read
/// bound, newest first, not a policy number.
const RECORDED_READ: u32 = 64;

/// Does this call's action belong to the pinned, reviewed perps package's
/// funding instruction? Its rooted action must be a `hyperliquid` one whose
/// position a manifest passing [`is_reviewed_template`] declares, and that
/// declared position must be the reviewed cash instruction (`hyperliquid-cash`)
/// under the same label the rooted action carries. A name alone, from any other
/// package, never counts, and neither does a different instruction rooted at a
/// reviewed position id by a root built outside Orbit. Only the funding words
/// read this.
pub(crate) fn reviewed_perps_action<'a>(
    call: &crate::writes::CallSpec,
    manifests: impl IntoIterator<Item = &'a crate::packages::PackageManifest>,
    trusted_curators: &std::collections::BTreeMap<String, Address>,
    lib: &crate::instructions::InstructionLibrary,
) -> bool {
    let name = match call {
        crate::writes::CallSpec::Harvest { action, .. } => action,
        crate::writes::CallSpec::ManagePosition { mgmt_action, .. } => mgmt_action,
        _ => return false,
    };
    let Ok(action) = lib.get(name) else {
        return false;
    };
    if action.protocol != "hyperliquid" || &action.qualified_name != name {
        return false;
    }
    let position = action.instruction.position_id.to_string();
    let label = action.token.trim();
    manifests
        .into_iter()
        .filter(|m| is_reviewed_template(m, trusted_curators))
        .filter_map(|m| m.chain_section(999))
        .any(|s| {
            s.positions.iter().any(|p| {
                p.position_id == position
                    && p.instruction_key == REVIEWED_CASH_KEY
                    && p.vars
                        .get("label")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .is_some_and(|l| !l.is_empty() && l == label)
            })
        })
}

/// The reviewed perps template's funding instruction key.
const REVIEWED_CASH_KEY: &str = "hyperliquid-cash";

impl Service {
    /// [`reviewed_perps_action`] for this Safe's installed packages and root.
    pub(crate) fn is_reviewed_perps_action(
        &self,
        machine: &str,
        call: &crate::writes::CallSpec,
    ) -> bool {
        let Ok(installed) = self.inner.packages.list(machine) else {
            return false;
        };
        let libs = self.libraries();
        let Some(lib) = libs.get(machine) else {
            return false;
        };
        reviewed_perps_action(
            call,
            installed.iter().map(|p| &p.manifest),
            &self.settings().packages.trusted_curators,
            lib,
        )
    }

    /// What simulate_action's words may say about this call's action: the
    /// reviewed funding words, and the one signed, installed package it belongs
    /// to.
    pub(crate) fn action_trust(
        &self,
        machine: &str,
        call: &crate::writes::CallSpec,
    ) -> crate::writes::in_words::ActionTrust {
        // The chain is the one the composition that produced this root
        // was made for, not the configured chain.
        let signed = (|| {
            let installed = self.inner.packages.list(machine).ok()?;
            let libs = self.libraries();
            let lib = libs.get(machine)?;
            let root = lib.root();
            if root.is_zero() {
                return None;
            }
            let composed = crate::compose::load_caliber_for_root(
                &self.settings().state_dir(),
                machine,
                &format!("{root:?}"),
            )
            .filter(|c| c.produced_root.parse::<alloy::primitives::B256>().ok() == Some(root))?;
            crate::writes::in_words::signed_package_action(
                call,
                &installed,
                &self.settings().packages.trusted_curators,
                lib,
                Some((composed.doc.chain_id, &composed.doc.positions)),
            )
        })();
        // Only markets on a dex the installed, pinned perps template declares are named.
        let hip3_dexes = self
            .inner
            .packages
            .list(machine)
            .ok()
            .and_then(|installed| {
                let trusted = &self.settings().packages.trusted_curators;
                crate::packages::declared_hyperliquid(
                    installed
                        .iter()
                        .map(|p| &p.manifest)
                        .filter(|m| is_reviewed_template(m, trusted)),
                    999,
                )
                .ok()
                .flatten()
            })
            .map(|b| b.dex_indices())
            .unwrap_or_default();
        crate::writes::in_words::ActionTrust {
            perp_limit: self.perp_limit_shown(machine),
            reviewed_funding: self.is_reviewed_perps_action(machine, call),
            signed,
            hip3_dexes,
        }
    }

    /// The client ids taken on this market, the open orders in words, and whether every waiting
    /// stop-loss's record could be read ([`stop_records_unreadable`]).
    async fn held_cloids(
        &self,
        machine: &str,
        safe: Address,
        asset: u32,
        dex: &str,
    ) -> Result<
        (
            std::collections::BTreeSet<u128>,
            std::collections::BTreeMap<u128, String>,
            bool,
        ),
        (),
    > {
        let body = super::protective_orders::info_post(
            json!({"type": "frontendOpenOrders", "user": format!("{safe:#x}"), "dex": dex}),
        )
        .await
        .map_err(|_| ())?;
        let mut held = open_cloids(&body)?;
        let words = open_order_words(&body);
        // A stop-loss intent whose entry hasn't filled holds its slot: a later order never takes
        // its id, so the intent never mistakes that order for its entry.
        let waiting = super::perp_stops::held_entry_slots(&self.settings().state_dir(), safe);
        held.extend(waiting.held);
        let ours: Vec<u128> = SLOTS.iter().map(|s| cloid_for(asset, *s)).collect();
        let rows = {
            let guard = self.inner.indexer.lock().map_err(|_| ())?;
            guard
                .executions(Some(machine), 0, RECORDED_READ)
                .map_err(|_| ())?
        };
        let now = chrono::Utc::now().timestamp();
        for (cloid, at) in recorded_cloids(&rows) {
            if !ours.contains(&cloid) || held.contains(&cloid) {
                continue;
            }
            let status =
                crate::pipeline::core_perp::order_status_default(safe, &format!("{cloid:#034x}"))
                    .await;
            let recent = now.saturating_sub(at) <= CORE_PROCESSING_DELAY_S;
            if status_holds(status.as_ref(), recent) {
                held.insert(cloid);
            }
        }
        Ok((held, words, waiting.complete))
    }
}

/// A `metaAndAssetCtxs` answer that lists markets: a non-empty universe and the price contexts.
/// Anything else (an error body, an empty list) is a read that failed, never a market not covered.
pub(crate) fn market_list_readable(body: &Value) -> bool {
    body[0]["universe"]
        .as_array()
        .is_some_and(|u| !u.is_empty())
        && body[1].is_array()
}

/// The market is listed, but its price couldn't be read.
pub(crate) fn price_unreadable(coin: &str) -> Refusal {
    refuse(
        "busy",
        format!(
            "Orbit couldn't read {coin}'s price on Hyperliquid just now. Try again in a minute; nothing was prepared."
        ),
    )
}

fn output(value: Value) -> Result<CallToolResult, McpError> {
    Ok(CallToolResult::success(vec![Content::text(
        serde_json::to_string_pretty(&value)
            .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?,
    )]))
}

fn refusal_json(r: &Refusal) -> Value {
    let mut v = json!({"ready": false, "state": r.state, "in_words": r.sentence, "sent": false});
    // The markets a Safe can trade are the owner's limit: name its row and the way there.
    if r.state == "market_not_covered" {
        // Every refusal here comes from prepare_perp_order, which sends nothing (pinned by a test).
        super::write_tools::with_rule_place(&mut v, crate::owner::plain_words::PERP_MARKETS, true);
    }
    if let Some(next) = &r.next {
        v["next"] = json!(next);
    }
    v
}

#[tool_router(router = perp_order_tool_router, vis = "pub(crate)")]
impl Service {
    #[tool(
        description = "READ. Prepare one Hyperliquid perp order for a HyperEVM Safe: the exact `call` for simulate_action and execute_action, with the words its simulation will show. Never hand-encode limit_px or sz yourself. Pass safe, market (its coin such as BTC, or its package label), side (buy or sell), the size in coins (size) OR dollars (size_usd), order_type limit with limit_price, or market with slippage_bps (basis points from the current price, required: Orbit picks none, so ask the user). Optional: reduce_only, tif (gtc, ioc, alo), close_position (reduce-only, fills right away; without a size it closes the whole position), slot (0, 1 or 2; omit it and Orbit picks one no open order of this market holds; the answer's order.slot is what the package's cancel names), stop_loss_price OR stop_loss_percent (for an order that opens or adds: a stop-loss Orbit places after the order fills, for the whole position on that market; it is part of in_words, and execute_action's answer says in stop_loss whether it is in place; a stop-loss Orbit can't place for this wallet now, because of its Hyperliquid package, its markets or Orbit's own key, is refused with nothing prepared, and next gives both ways on). Size and price are rounded to the market's steps, never in your disfavour, and each rounding is said in in_words; too small, unknown or mismatched markets are refused in plain words. It sends nothing: show in_words, then pass call unchanged to simulate_action and execute_action as usual."
    )]
    pub(crate) async fn prepare_perp_order(
        &self,
        Parameters(args): Parameters<PreparePerpOrderArgs>,
    ) -> Result<CallToolResult, McpError> {
        let (name, _) = self.resolve_machine(Some(args.safe.clone()))?;
        let cfg = self.machine_cfg(&name)?;
        if crate::chain::chain_id_for(&cfg.chain) != Some(999) {
            return output(refusal_json(&refuse(
                "wrong_chain",
                format!(
                    "Hyperliquid perps trade from a HyperEVM Safe; this Safe is on {}. Nothing was prepared.",
                    crate::kit_chain::display_name(&cfg.chain)
                ),
            )));
        }
        let installed =
            self.inner.packages.list(&name).map_err(|e| {
                McpError::invalid_params(crate::redact::scrub(&e.to_string()), None)
            })?;
        let libs = self.libraries();
        let markets = match libs.get(&name) {
            Some(lib) => package_markets(
                installed.iter().map(|p| &p.manifest),
                &self.settings().packages.trusted_curators,
                lib,
                &self.composed_positions_for_root(&name, lib),
            ),
            None => vec![],
        };
        let busy = || {
            refusal_json(&refuse(
                "busy",
                "Orbit couldn't read Hyperliquid's market list just now. Try again in a minute; nothing was prepared.",
            ))
        };
        let Ok(meta) =
            super::protective_orders::info_post(json!({"type": "metaAndAssetCtxs"})).await
        else {
            return output(busy());
        };
        // Each HIP-3 dex a package market is on has its own market list, named by `perpDexs`.
        let mut bodies: std::collections::BTreeMap<u32, (Value, String)> =
            [(0, (meta, String::new()))].into();
        let hip3: std::collections::BTreeSet<u32> = markets
            .iter()
            .filter_map(|m| crate::packages::dex_of_asset(m.asset))
            .filter(|d| *d != 0)
            .collect();
        if !hip3.is_empty() {
            let Ok(dexs) = super::protective_orders::info_post(json!({"type": "perpDexs"})).await
            else {
                return output(busy());
            };
            for d in hip3 {
                let Some(dex_name) = dexs
                    .get(d as usize)
                    .and_then(|r| r["name"].as_str())
                    .filter(|n| !n.is_empty() && crate::perp_markets::check_dex_name(n).is_ok())
                else {
                    continue;
                };
                let Ok(body) = super::protective_orders::info_post(
                    json!({"type": "metaAndAssetCtxs", "dex": dex_name}),
                )
                .await
                else {
                    return output(busy());
                };
                bodies.insert(d, (body, dex_name.to_owned()));
            }
        }
        // A market list that failed or came back empty says nothing about what this Safe can trade:
        // never "not covered" (L5c).
        if !bodies.values().all(|(b, _)| market_list_readable(b)) {
            return output(busy());
        }
        let row_at = |asset: u32| -> Option<&Value> {
            let d = crate::packages::dex_of_asset(asset)?;
            let index = crate::packages::dex_asset_range(d).map(|r| u64::from(asset) - r.start)?;
            bodies.get(&d)?.0[0]["universe"].get(usize::try_from(index).ok()?)
        };
        let coin_at = |asset: u32| {
            row_at(asset)
                .and_then(|m| m["name"].as_str())
                .and_then(market_symbol)
        };
        let market = match match_market(&args.market, &markets, coin_at) {
            Ok(m) => m.clone(),
            Err(r) => return output(refusal_json(&r)),
        };
        let Some(coin) = coin_at(market.asset) else {
            return output(busy());
        };
        if row_at(market.asset).is_some_and(|m| m["isDelisted"] == Value::Bool(true)) {
            return output(refusal_json(&refuse(
                "delisted",
                format!(
                    "Hyperliquid has delisted {coin}, so it takes no new orders. Nothing was prepared."
                ),
            )));
        }
        let market_dex = crate::packages::dex_of_asset(market.asset).unwrap_or(0);
        let Some((market_body, dex_name)) = bodies.get(&market_dex) else {
            return output(busy());
        };
        let facts = match super::protective_orders::parse_market(market_body, &coin) {
            // A HIP-3 market's index is inside its own dex; its asset id is the package's.
            Ok(Some(mut f)) => {
                if market_dex != 0 {
                    f.asset = crate::packages::dex_asset_range(market_dex)
                        .and_then(|r| u32::try_from(r.start + u64::from(f.asset)).ok())
                        .unwrap_or(u32::MAX);
                }
                f
            }
            // Listed, but its price is missing (L5d): said as the price, not the list.
            Err("mark_unavailable") => {
                return output(refusal_json(&price_unreadable(&coin)));
            }
            _ => return output(busy()),
        };
        // The slot is the order's client id. Every id this Safe's open orders
        // hold, and Orbit's own recorded orders on this market that Hyperliquid
        // still reports open (or can't say), is taken.
        let (held, open_words, stops_read) = match self
            .held_cloids(&name, cfg.safe, market.asset, dex_name)
            .await
        {
            Ok(h) => h,
            Err(()) => {
                return output(refusal_json(&refuse(
                    "busy",
                    format!(
                        "Orbit couldn't read your open {coin} orders just now, so it can't pick a free order slot. Try again in a minute; nothing was prepared."
                    ),
                )));
            }
        };
        if let Some(r) =
            stop_records_unreadable(stops_read, args.reduce_only || args.close_position)
        {
            return output(refusal_json(&r));
        }
        let slot = match pick_slot(args.slot.as_deref(), market.asset, &coin, &held) {
            Ok(s) => s,
            Err(r) if r.state == "slots_full" && args.close_position => {
                return output(refusal_json(&close_slots_full(
                    market.asset,
                    &coin,
                    &open_words,
                )));
            }
            Err(r) => return output(refusal_json(&r)),
        };
        let position = if args.close_position {
            match (HttpVenue { safe: cfg.safe }).position(&coin).await {
                Ok(p) => p,
                Err(_) => {
                    return output(refusal_json(&refuse(
                        "position_unreadable",
                        format!(
                            "Hyperliquid's answer about your {coin} position couldn't be read, so Orbit prepared nothing. Try again in a minute."
                        ),
                    )));
                }
            }
        } else {
            None
        };
        let ask = Ask {
            side: args.side,
            size: args.size,
            size_usd: args.size_usd,
            order_type: args.order_type,
            limit_price: args.limit_price,
            slippage_bps: args.slippage_bps,
            reduce_only: args.reduce_only,
            tif: args.tif,
            close_position: args.close_position,
        };
        let prepared = match prepare(&ask, &market, &facts, position.as_deref(), slot) {
            Ok(p) => p,
            Err(r) => return output(refusal_json(&r)),
        };
        // The call must build against this Safe's rooted action exactly as
        // simulate_action will build it.
        let call: crate::writes::CallSpec = serde_json::from_value(prepared.call.clone())
            .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?;
        if let Some(lib) = libs.get(&name)
            && let Err(e) = crate::writes::build_call(&cfg, lib, &call)
        {
            return Err(McpError::invalid_params(
                crate::redact::scrub(&e.to_string()),
                None,
            ));
        }
        let quote = crate::writes::in_words::read_quote(market.asset).await;
        let Some(mut in_words) = words(&prepared, cfg.safe, quote) else {
            return Err(McpError::internal_error(
                "the prepared order could not be restated",
                None,
            ));
        };
        // A stop given with the order: checked now, recorded for the confirm, placed after the fill.
        let as_refusal = |r: super::protective_orders::Refusal| {
            output(refusal_json(&refuse(r.state, r.sentence)))
        };
        let stop_ask = match super::perp_stops::read_ask(
            args.stop_loss_price.as_deref(),
            args.stop_loss_percent.as_deref(),
        ) {
            Ok(a) => a,
            Err(r) => return as_refusal(r),
        };
        // #389: a stop-loss Orbit couldn't place is refused here, never promised.
        if stop_ask.is_some()
            && let Err(r) = self.stop_placeable(&name, &cfg, market.asset, &coin).await
        {
            return output(refusal_json(&Refusal {
                state: r.state,
                sentence: r.sentence,
                next: r.next,
            }));
        }
        let state_dir = self.settings().state_dir();
        let call_key = serde_json::to_value(&call)
            .map_err(|e| McpError::internal_error(crate::redact::scrub(&e.to_string()), None))?;
        let mut stop_out = Value::Null;
        match stop_ask {
            None => super::perp_stops::forget_pending(&state_dir, cfg.safe, &call_key),
            Some(stop) => {
                // The position and its average entry, from one read: the entry is for the
                // percentage check below.
                use super::perp_stops::FillReads as _;
                let held = match (HttpVenue { safe: cfg.safe })
                    .position_with_entry(&coin)
                    .await
                {
                    Ok(p) => p,
                    Err(_) => {
                        return output(refusal_json(&refuse(
                            "position_unreadable",
                            format!(
                                "Hyperliquid's answer about your {coin} position couldn't be read, so Orbit prepared nothing. Try again in a minute."
                            ),
                        )));
                    }
                };
                let existing = position
                    .clone()
                    .or_else(|| held.as_ref().map(|(s, _)| s.clone()));
                let reference = match ask.order_type {
                    OrderType::Market => facts.mark.clone(),
                    OrderType::Limit => match WireDecimal::parse(&prepared.limit_price) {
                        Ok(p) => p,
                        Err(_) => return output(busy()),
                    },
                };
                let whole = match super::perp_stops::check_at_preview(
                    &stop,
                    prepared.is_buy,
                    prepared.reduce_only,
                    &reference,
                    facts.sz_decimals,
                    existing.as_deref(),
                    &coin,
                ) {
                    Ok(w) => w,
                    Err(r) => return as_refusal(r),
                };
                // A stop given as a price that today's price is already past would go off as soon
                // as it is placed after the fill: refused here, before anything is sent (#328,
                // X6b). The same words as a percent stop already past the price.
                if let Some(r) = super::perp_stops::price_stop_crossed_at_preview(
                    &stop,
                    prepared.is_buy,
                    &facts.mark,
                    &coin,
                ) {
                    return as_refusal(r);
                }
                // A limit order fills at its own price or better: the stop is checked against it
                // as well as against today's price.
                let limit_px =
                    matches!(ask.order_type, OrderType::Limit).then(|| reference.clone());
                // A percentage stop on a position this order adds to is taken from the new
                // average entry: when that stop is already past the price, placing it after the
                // fill would close the whole position at once. Refused here, before anything is
                // sent. (A price that moves past it between now and the fill still fires it.)
                if let (super::perp_stops::StopAsk::Percent(bps), true, Some((signed, entry))) =
                    (&stop, whole, held.as_ref())
                    && let Ok(order_size) = WireDecimal::parse(&prepared.size)
                    && let Some(at) = super::perp_stops::crossed_after_add(
                        *bps,
                        prepared.is_buy,
                        signed,
                        entry,
                        &order_size,
                        &reference,
                        &facts.mark,
                        limit_px.as_ref(),
                        facts.sz_decimals,
                    )
                {
                    return as_refusal(super::perp_stops::crossed_refusal(
                        &coin,
                        &facts.mark,
                        limit_px.as_ref(),
                        &at,
                    ));
                }
                let (stop_price, stop_percent_bps) = match &stop {
                    super::perp_stops::StopAsk::Price(p) => (Some(p.as_str().to_owned()), None),
                    super::perp_stops::StopAsk::Percent(b) => (None, Some(*b)),
                };
                let preview = super::perp_stops::StopPreview {
                    safe: cfg.safe,
                    chain_id: 999,
                    coin: coin.clone(),
                    asset: market.asset,
                    sz_decimals: facts.sz_decimals,
                    entry_is_buy: prepared.is_buy,
                    entry_cloid: crate::hl_exchange::cloid_text(prepared.cloid),
                    entry_tif: prepared.tif.name().into(),
                    entry_call_hash: super::perp_stops::call_hash(&call_key),
                    stop_price: stop_price.clone(),
                    stop_percent_bps,
                    whole_position: whole,
                    size_before: held.as_ref().map(|(s, _)| s.clone()),
                    created_at_ms: crate::reads::hypercore::now(),
                };
                if super::perp_stops::save_pending(&state_dir, &call_key, &preview).is_err() {
                    return output(refusal_json(&refuse(
                        "stop_unrecorded",
                        "Orbit couldn't record the stop-loss for this order, so it prepared nothing. Try again.",
                    )));
                }
                in_words.push(' ');
                in_words.push_str(&super::perp_stops::preview_words(
                    &stop,
                    prepared.is_buy,
                    whole,
                    &coin,
                    prepared.tif != Tif::Ioc,
                    super::perp_stops::earlier_stop_on(
                        &state_dir,
                        cfg.safe,
                        &coin,
                        prepared.is_buy,
                    ),
                ));
                stop_out = json!({
                    "preview_id": preview.preview_id(),
                    "price": stop_price,
                    "percent": stop_percent_bps.map(super::protective_orders::percent),
                    "whole_position": whole,
                    "placed": if prepared.tif == Tif::Ioc { "in the confirming call, after the fill" } else { "after the fill, by Orbit" },
                });
            }
        }
        output(json!({
            "ready": true,
            "state": "prepared",
            "in_words": in_words,
            "sent": false,
            "call": prepared.call,
            "market": format!("{}-PERP", prepared.coin),
            "order": {
                "side": if prepared.is_buy { "buy" } else { "sell" },
                "size": prepared.size,
                "limit_price": prepared.limit_price,
                "reduce_only": prepared.reduce_only,
                "tif": prepared.tif.name(),
                "close_position": ask.close_position,
                "slot": prepared.slot,
                "cloid": format!("{:#034x}", prepared.cloid),
            },
            "stop_loss": key_note(&self.settings().state_dir(), &name, cfg.safe, stop_out),
            "next": "show in_words to the user; then call simulate_action with this call unchanged, relay its in_words, and execute_action with the same call. Send this order (or drop it) before preparing another order on the same market; a prepared order reserves nothing.",
        }))
    }
}

/// A stop given with the order waits while Orbit's Hyperliquid key is stopped, no longer listed or
/// expired: the prepare answer says so before the order is sent, in the words the owner notice
/// (stopped) or the status tool (gone) already use. The order itself is the person's to send.
fn key_note(
    state_dir: &std::path::Path,
    machine: &str,
    safe: alloy::primitives::Address,
    mut stop: Value,
) -> Value {
    if stop.is_null() {
        return stop;
    }
    let note = if crate::hl_agent::LocalStop::for_safe(state_dir, safe).engaged() {
        // The stopped-key notice's own detail.
        Some(crate::hl_agent::SIGNER_STOPPED_DETAIL.to_owned())
    } else {
        crate::hl_key_life::gone_note(state_dir, machine, safe)
    };
    if let Some(note) = note {
        stop["key_note"] = json!(note);
    }
    stop
}

#[cfg(test)]
#[path = "perp_order_tests.rs"]
mod tests;
