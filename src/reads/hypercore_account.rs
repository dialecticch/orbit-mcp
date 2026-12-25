//! Read-only Core account snapshots. Amounts remain exact decimal strings.
//!
//! The caller resolves the configured master/subaccount (never the agent signer), binds every
//! response to that address and supplies observation times. Spot and perpetuals stay separate:
//! position notional is not equity, and unified-mode collateral is not counted twice. Native perps,
//! plus each HIP-3 venue the installed packages declare (`VenueAccount`).

use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeSet;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountKind {
    Master,
    Subaccount,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AccountIdentity {
    address: String,
    kind: AccountKind,
}

fn address(value: &str) -> Option<String> {
    (value.len() == 42
        && value.starts_with("0x")
        && value[2..].bytes().all(|b| b.is_ascii_hexdigit())
        && value[2..].bytes().any(|b| b != b'0'))
    .then(|| value.to_ascii_lowercase())
}

impl AccountIdentity {
    /// Accept only an explicitly resolved account, not an agent signing key.
    /// `kind` describes caller-verified configuration, not API ownership proof.
    pub fn configured(value: &str, kind: AccountKind) -> Result<Self, &'static str> {
        Ok(Self {
            address: address(value).ok_or("invalid Core master/subaccount address")?,
            kind,
        })
    }

    pub fn address(&self) -> &str {
        &self.address
    }
}

/// Each successful API result retains its own observation time. API errors are
/// represented by `None`; callers should present their sanitized transport
/// diagnosis alongside this read model, never substitute `{}` or an empty list.
pub struct Observation<'a> {
    pub queried_account: &'a str,
    pub observed_at_ms: u64,
    pub body: &'a Value,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Freshness {
    Fresh,
    Stale,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Provenance {
    pub endpoint: &'static str,
    pub observed_at_ms: u64,
    /// Present only when supplied by the source, never copied from observation.
    pub source_time_ms: Option<u64>,
    pub freshness: Freshness,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountMode {
    Disabled,
    Default,
    DexAbstraction,
    UnifiedAccount,
    PortfolioMargin,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SpotBalance {
    pub evm_link: Option<super::hypercore_evm::TokenLink>,
    pub value_usd: Option<String>,
    pub usd_value_issue: Option<&'static str>,
    pub valuation: Option<super::hypercore_prices::SpotValuation>,
    pub valuation_issue: Option<&'static str>,
    /// Identity is the Core token index; names alone are not unique identifiers.
    pub token: u64,
    pub coin: String,
    pub total_units: String,
    /// Held units are a subset of total, not another asset balance to add.
    pub held_units: String,
    /// False when this balance may already sit inside perp equity (see `apply_overlap`); shown, never
    /// added twice.
    pub counts_toward_nav: bool,
    pub overlap_reason: Option<&'static str>,
}

/// The exchange's margin schedule for one position; distinct from the `max_perp_leverage` cap and
/// never compared with it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Leverage {
    /// `cross` | `isolated`
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub value: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PerpPosition {
    pub coin: String,
    pub signed_size: String,
    /// Exposure, deliberately never returned as a contribution to portfolio NAV.
    pub notional_usd: Option<String>,
    pub entry_price_usd: Option<String>,
    /// Already inside the account's equity; shown on the position row only.
    pub unrealized_pnl_usd: Option<String>,
    pub liquidation_price_usd: Option<String>,
    /// Row detail: the mark is the Info context mark at the observation; funding is cumulative and
    /// signed as Hyperliquid reports it (positive = paid); ROE is a percentage string;
    /// `max_leverage` comes from the L1Read precompile at the pinned block.
    pub mark_price_usd: Option<String>,
    pub leverage: Option<Leverage>,
    pub margin_used_usd: Option<String>,
    pub funding_paid_usd: Option<String>,
    pub return_on_equity_pct: Option<String>,
    pub max_leverage: Option<u64>,
    /// The perp asset index this coin maps to in the Info universe; carried
    /// so the precompile read can confirm the coin name before it is trusted.
    pub perp_index: Option<u64>,
}

/// The Info equity compared against the margin precompile at a pinned block.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct EquityCheck {
    /// `agrees` | `disagrees` | `unavailable`
    pub status: &'static str,
    pub precompile_usd: Option<String>,
    pub block: Option<u64>,
    /// Why `status` is `unavailable`: `quote_unavailable` (no verified quote block to pin the read
    /// to), `precompile_read_failed` or `equity_unparsable`. Absent when the check ran.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<&'static str>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Surface<T> {
    pub provenance: Option<Provenance>,
    /// `fresh` (read now), `cached` (the last complete read, substituted
    /// because this read failed) or `unavailable` (failed, nothing cached).
    pub source: &'static str,
    pub rows: Vec<T>,
    /// False for unreadable/invalid/duplicate rows, missing metadata or stale data.
    /// Only describes this requested surface, not all possible Core products.
    pub complete: bool,
    pub issues: Vec<&'static str>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PerpAccount {
    pub positions: Surface<PerpPosition>,
    /// Native-perp account equity, not the sum of position notionals. In unified
    /// modes it is part of the spot balance: add it only when `counts_toward_nav`.
    pub reported_equity_usd: Option<String>,
    pub withdrawable_usd: Option<String>,
    pub margin_used_usd: Option<String>,
    /// Equity counts toward NAV unless the backend says why not.
    pub counts_toward_nav: bool,
    pub overlap_reason: Option<&'static str>,
    pub equity_check: Option<EquityCheck>,
    /// Gross position notional as Hyperliquid reports it (`marginSummary.totalNtlPos`), the derived
    /// account leverage (gross notional / equity, two decimals, absent when equity is not
    /// positive), cumulative funding across open positions, and the source of the positions:
    /// `fresh`, `cached` or `unavailable`. `account_leverage` is a display figure only; policy and
    /// the pipeline must not read it.
    pub gross_notional_usd: Option<String>,
    pub account_leverage: Option<String>,
    pub funding_paid_usd: Option<String>,
    pub positions_source: &'static str,
    pub positions_observed_at_ms: Option<u64>,
    /// Set when Hyperliquid answered 429 with a retry hint for this read.
    pub rate_limited_until_ms: Option<u64>,
}

/// Where a resting order's market sits: a perp (by name, optionally under a builder-deployed dex)
/// or a spot pair (by index, or already named in the coin). Classified by the exchange's coin
/// spelling alone, shared with `pipeline::core_perp`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OrderMarket {
    Perp {
        dex: Option<String>,
        name: String,
    },
    /// `@<index>`: the pair's base/quote names are not in the coin string
    /// and must be resolved from `spotMetaAndAssetCtxs`.
    SpotIndexed {
        index: u64,
    },
    /// `BASE/QUOTE`: the pair's names are already in the coin string.
    SpotNamed {
        base: String,
        quote: String,
    },
}

/// A resting order's trigger: the exchange's trigger price and the direction read strictly from its
/// `triggerCondition` text. `direction` is `None` when the text is missing, unreadable or disagrees
/// with `triggerPx`; policy needs only `price`, display requires the direction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Trigger {
    pub price: String,
    /// `Some("above")` | `Some("below")` | `None`.
    pub direction: Option<&'static str>,
}

/// The shared parse of a `frontendOpenOrders` row, used by this display surface and
/// `pipeline::core_perp`'s perp-cap policy. Every fact is the exchange's own value. `oid` and
/// `side` are optional; display requires `side` (see `render_order`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RestingOrder {
    pub coin: String,
    pub market: OrderMarket,
    pub oid: Option<u64>,
    /// `Some("buy")` | `Some("sell")` | `None`, from the exchange's own
    /// `side` (`"B"`/`"A"`).
    pub side: Option<&'static str>,
    /// The exact size string the exchange reported. `"0.0"` on a
    /// whole-position stop/take-profit (`whole_position`) means "the
    /// position", never a literal zero quantity.
    pub size: String,
    pub limit_price: String,
    pub reduce_only: bool,
    pub trigger: Option<Trigger>,
    /// `isPositionTpsl`: this order closes the whole position, not a sized
    /// amount.
    pub whole_position: bool,
    /// The exchange's own `orderType` label (`Stop Market`, `Take Profit Limit`, ...), when given.
    pub order_type: Option<String>,
    /// Orders grouped under this one (a TP/SL attached to a parent). Each child's own `reduceOnly`
    /// must be exactly `true` (checked in `parse_resting_order`); each child is carried as its own
    /// `Result`.
    pub children: Vec<std::result::Result<RestingOrder, &'static str>>,
}

/// The display row built from a `RestingOrder`, or the reason it could not be read. Unreadable rows
/// are shown as unreadable, never dropped.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OpenOrder {
    /// A plain-English row built only from `order`'s fields, never a guessed stop-loss/take-profit
    /// label; or "Orbit can't read this order" when the row or its quote token could not be
    /// established.
    pub words: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub order: Option<OrderFacts>,
    /// Present only when `order` is absent: why.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issue: Option<&'static str>,
    /// Only when `order` is absent: the order id, if the row itself was read. Who placed an order
    /// is answered from its id alone, so an unreadable row of Orbit's still says so.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unreadable_oid: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OrderFacts {
    pub coin: String,
    pub market: OrderMarket,
    pub oid: Option<u64>,
    pub side: &'static str,
    pub size: String,
    pub limit_price: String,
    pub reduce_only: bool,
    pub is_trigger: bool,
    pub trigger_price: Option<String>,
    pub whole_position: bool,
    /// Stop-loss or take-profit, for a trigger order only (see [`trigger_kind`]). Not serialized:
    /// the per-perp stop status carries the outcome.
    #[serde(skip)]
    pub trigger_kind: Option<TriggerKind>,
    /// Shown nested under the parent, never flattened into the surface's own row list.
    pub children: Vec<OpenOrder>,
}

/// Which way a trigger order closes a position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TriggerKind {
    StopLoss,
    TakeProfit,
}

/// A trigger order's kind from its side and the direction it triggers in: a sell that triggers
/// below (or a buy above) closes at a loss, so it is a stop-loss; the other way round it is a
/// take-profit. When the exchange's own `orderType` label is given and disagrees, the order is
/// neither (never counted as a stop).
pub fn trigger_kind(
    side: &str,
    direction: Option<&str>,
    order_type: Option<&str>,
) -> Option<TriggerKind> {
    let by_direction = match (side, direction?) {
        ("sell", "below") | ("buy", "above") => TriggerKind::StopLoss,
        ("sell", "above") | ("buy", "below") => TriggerKind::TakeProfit,
        _ => return None,
    };
    let by_label = order_type.and_then(|t| {
        if t.starts_with("Stop") {
            Some(TriggerKind::StopLoss)
        } else if t.starts_with("Take Profit") {
            Some(TriggerKind::TakeProfit)
        } else {
            None
        }
    });
    match by_label {
        Some(label) if label != by_direction => None,
        _ => Some(by_direction),
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CoreSnapshot {
    pub spot_subtotal_usd: Option<String>,
    pub quote_usd: Option<super::hypercore_evm::QuoteUsd>,
    pub account: AccountIdentity,
    pub mode: AccountMode,
    pub mode_provenance: Option<Provenance>,
    pub mode_issues: Vec<&'static str>,
    pub spot: Surface<SpotBalance>,
    pub native_perps: PerpAccount,
    /// Every resting order on this account, from `frontendOpenOrders` (it carries the trigger
    /// fields `openOrders` omits). Read separately from mode/spot/perps so its failure never marks
    /// them partial.
    pub open_orders: Surface<OpenOrder>,
    /// One entry per HIP-3 venue the installed packages declare, read from that venue's own
    /// `clearinghouseState{dex}`, in the same shape as `native_perps`. Each venue keeps its own
    /// margin, so its account value is not inside `native_perps`. Absent when none is declared.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub venues: Vec<VenueAccount>,
    /// Indicative spot plus native perps subtotal only for supported account modes
    /// without open positions; other Core products and EVM balances are excluded.
    pub combined_nav_usd: Option<String>,
    pub aggregation_status: &'static str,
}

/// One HIP-3 venue's perp account (`clearinghouseState` with `dex`), labelled by the exchange's
/// own name for the venue (`perpDexs`; the package's informational name is never read).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct VenueAccount {
    /// The exchange's name, e.g. `xyz`; empty when Hyperliquid's venue list could not be read.
    pub venue: String,
    /// Hyperliquid's perp dex index.
    pub dex: u32,
    #[serde(flatten)]
    pub perps: PerpAccount,
    /// The orders resting on this venue, read only while it holds a position ([`venue_orders`]).
    #[serde(skip)]
    pub open_orders: Surface<OpenOrder>,
}

// Validate API decimal strings without floating point or lossy unit conversion.
// A bounded length prevents hostile API responses from becoming large UI values.
fn decimal(value: &Value, allow_negative: bool) -> Option<String> {
    let text = value.as_str()?;
    if text.is_empty() || text.len() > 256 {
        return None;
    }
    let digits = if allow_negative {
        text.strip_prefix('-').unwrap_or(text)
    } else {
        text
    };
    let mut pieces = digits.split('.');
    let whole = pieces.next()?;
    if whole.is_empty() || !whole.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if let Some(frac) = pieces.next()
        && (frac.is_empty() || !frac.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    if pieces.next().is_some() {
        return None;
    }
    Some(text.to_owned())
}

/// Whether a decimal exceeds the HyperCore wire shape (more than 30 whole or 8 fraction digits)
/// that `pipeline::core_perp::decimal_wire` accepts. Applied only to a perp row's
/// size/price/trigger price; spot sizes may carry more fraction digits and are truncated for
/// display.
/// `decimal()` has already confirmed both parts are non-empty ASCII digits, so only length is
/// checked.
fn exceeds_wire_precision(decimal_text: &str) -> bool {
    let (whole, fraction) = decimal_text.split_once('.').unwrap_or((decimal_text, ""));
    whole.len() > 30 || fraction.len() > 8
}

fn label(value: &Value) -> Option<String> {
    let value = value.as_str()?;
    (!value.trim().is_empty() && value.len() <= 128 && !value.chars().any(char::is_control))
        .then(|| value.to_owned())
}

fn issue(issues: &mut Vec<&'static str>, value: &'static str) {
    if !issues.contains(&value) {
        issues.push(value);
    }
}

fn provenance(
    observation: &Observation<'_>,
    endpoint: &'static str,
    source_time_ms: Option<u64>,
    now_ms: u64,
    max_age_ms: u64,
) -> Provenance {
    let times = [Some(observation.observed_at_ms), source_time_ms];
    let freshness = if times.into_iter().flatten().any(|t| t == 0 || t > now_ms) {
        Freshness::Unknown
    } else if times.into_iter().flatten().any(|t| now_ms - t > max_age_ms) {
        Freshness::Stale
    } else {
        Freshness::Fresh
    };
    Provenance {
        endpoint,
        observed_at_ms: observation.observed_at_ms,
        source_time_ms,
        freshness,
    }
}

fn bound<'a>(
    account: &AccountIdentity,
    observation: Option<&'a Observation<'a>>,
    issues: &mut Vec<&'static str>,
) -> Option<&'a Observation<'a>> {
    let Some(observation) = observation else {
        issue(issues, "source_unavailable");
        return None;
    };
    if address(observation.queried_account).as_deref() != Some(account.address()) {
        issue(issues, "account_mismatch");
        return None;
    }
    Some(observation)
}

fn empty<T>() -> Surface<T> {
    Surface {
        provenance: None,
        source: "unavailable",
        rows: vec![],
        complete: false,
        issues: vec![],
    }
}

/// The modes where Hyperliquid keeps one balance per asset: "unified account and portfolio margin
/// show all balances and holds in the spot clearinghouse state. Individual perp dex user states are
/// not meaningful" (Hyperliquid docs, account abstraction modes). The spot total already holds the
/// margin and the open profit or loss, so it is the money and a perp account value is a part of it.
pub(super) fn spot_holds_everything(mode: &AccountMode) -> bool {
    matches!(
        mode,
        AccountMode::UnifiedAccount | AccountMode::PortfolioMargin
    )
}

/// Which side counts the USDC, so it is counted exactly once: the spot balance in the modes above,
/// both in the separate modes, and the perp side only where the mode is unknown or the discontinued
/// DEX abstraction. There a spot USDC balance is shown, not added, and makes the total partial (see
/// `core_sleeves`). Re-run when a cached account mode replaces an unreadable one.
pub(super) fn apply_overlap(
    mode: &AccountMode,
    rows: &mut [SpotBalance],
    native: &mut PerpAccount,
) {
    let usdc = match mode {
        AccountMode::DexAbstraction => Some("May already be counted in perp equity"),
        AccountMode::Unknown => Some("Account mode unknown; USDC may be perp collateral"),
        _ => None,
    };
    for row in rows.iter_mut().filter(|row| row.token == 0) {
        row.counts_toward_nav = usdc.is_none();
        row.overlap_reason = usdc;
    }
    let in_spot = spot_holds_everything(mode).then_some(IN_SPOT);
    native.counts_toward_nav = in_spot.is_none();
    native.overlap_reason = in_spot;
}

const IN_SPOT: &str = "Included in your Hyperliquid spot balance (unified account)";

/// The same rule for the declared venues: a venue's account value is added only in the modes where
/// each venue's margin is plainly its own (`default`, `disabled`).
pub(super) fn apply_venue_overlap(mode: &AccountMode, venues: &mut [VenueAccount]) {
    let overlap = match mode {
        AccountMode::DexAbstraction => {
            Some("The account mode may already count this venue in the main account")
        }
        AccountMode::Unknown => Some("Account mode unknown; this venue may already be counted"),
        AccountMode::UnifiedAccount | AccountMode::PortfolioMargin => Some(IN_SPOT),
        AccountMode::Default | AccountMode::Disabled => None,
    };
    for venue in venues {
        venue.perps.counts_toward_nav = overlap.is_none();
        venue.perps.overlap_reason = overlap;
    }
}

/// The one definition of "isolated" for a Hyperliquid leverage type, shared by the perp cap
/// (`pipeline::core_perp::isolated_anywhere`) and the account-settings rows.
pub fn leverage_is_isolated(kind: Option<&str>) -> bool {
    kind.is_some_and(|t| t.eq_ignore_ascii_case("isolated"))
}

/// A validated signed ratio ("0.0523") as a percentage string ("5.23"),
/// exact: the decimal point moves two places, nothing is rounded.
fn percent_of_ratio(ratio: &str) -> Option<String> {
    let (sign, magnitude) = match ratio.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", ratio),
    };
    let (whole, fraction) = magnitude.split_once('.').unwrap_or((magnitude, ""));
    let fraction = format!("{fraction:0<2}");
    let (moved, rest) = fraction.split_at(2);
    let whole = format!("{whole}{moved}").trim_start_matches('0').to_owned();
    let whole = if whole.is_empty() { "0".into() } else { whole };
    let rest = rest.trim_end_matches('0');
    let text = if rest.is_empty() {
        whole
    } else {
        format!("{whole}.{rest}")
    };
    Some(if text == "0" {
        text
    } else {
        format!("{sign}{text}")
    })
}

/// One `clearinghouseState` answer as a perp account: the default dex's (no `dex`) or one HIP-3
/// venue's (`dex` named). The same parse for both, so a venue reads in the same shape.
pub(super) fn parse_perps(
    account: &AccountIdentity,
    perp_observation: Option<&Observation<'_>>,
    now_ms: u64,
    max_age_ms: u64,
) -> PerpAccount {
    let mut perps = PerpAccount {
        positions: empty(),
        reported_equity_usd: None,
        withdrawable_usd: None,
        margin_used_usd: None,
        counts_toward_nav: true,
        overlap_reason: None,
        equity_check: None,
        gross_notional_usd: None,
        account_leverage: None,
        funding_paid_usd: None,
        positions_source: "unavailable",
        positions_observed_at_ms: None,
        rate_limited_until_ms: None,
    };
    if let Some(o) = bound(account, perp_observation, &mut perps.positions.issues) {
        let source_time = o.body.get("time").and_then(Value::as_u64);
        perps.positions.provenance = Some(provenance(
            o,
            "clearinghouseState",
            source_time,
            now_ms,
            max_age_ms,
        ));
        perps.positions.source = "fresh";
        perps.positions_source = "fresh";
        perps.positions_observed_at_ms = Some(o.observed_at_ms);
        perps.gross_notional_usd = decimal(&o.body["marginSummary"]["totalNtlPos"], false);
        if source_time.is_none() {
            issue(&mut perps.positions.issues, "perp_source_time_unavailable");
        }
        perps.reported_equity_usd = decimal(&o.body["marginSummary"]["accountValue"], true);
        perps.withdrawable_usd = decimal(&o.body["withdrawable"], false);
        perps.margin_used_usd = decimal(&o.body["marginSummary"]["totalMarginUsed"], false);
        if perps.reported_equity_usd.is_none() {
            issue(&mut perps.positions.issues, "perp_equity_unavailable");
        }
        if let Some(rows) = o.body.get("assetPositions").and_then(Value::as_array) {
            let mut seen = BTreeSet::new();
            let mut duplicates = BTreeSet::new();
            for row in rows {
                if row.get("type").and_then(Value::as_str) != Some("oneWay") {
                    issue(
                        &mut perps.positions.issues,
                        "unsupported_perp_position_type",
                    );
                    continue;
                }
                let p = &row["position"];
                if let (Some(coin), Some(signed_size)) =
                    (label(&p["coin"]), decimal(&p["szi"], true))
                {
                    if !seen.insert(coin.clone()) {
                        duplicates.insert(coin.clone());
                    }
                    let notional_usd = decimal(&p["positionValue"], false);
                    let entry_price_usd = decimal(&p["entryPx"], false);
                    if notional_usd.is_none() {
                        issue(&mut perps.positions.issues, "perp_notional_unavailable");
                    }
                    let leverage = match (
                        p["leverage"]["type"].as_str(),
                        p["leverage"]["value"].as_u64(),
                    ) {
                        (Some(kind), Some(value))
                            if value > 0 && leverage_is_isolated(Some(kind)) =>
                        {
                            Some(Leverage {
                                kind: "isolated",
                                value,
                            })
                        }
                        (Some(kind), Some(value))
                            if value > 0 && kind.eq_ignore_ascii_case("cross") =>
                        {
                            Some(Leverage {
                                kind: "cross",
                                value,
                            })
                        }
                        _ => None,
                    };
                    perps.positions.rows.push(PerpPosition {
                        coin,
                        signed_size,
                        notional_usd,
                        entry_price_usd,
                        unrealized_pnl_usd: decimal(&p["unrealizedPnl"], true),
                        liquidation_price_usd: decimal(&p["liquidationPx"], false),
                        mark_price_usd: None,
                        leverage,
                        margin_used_usd: decimal(&p["marginUsed"], false),
                        funding_paid_usd: decimal(&p["cumFunding"]["allTime"], true),
                        return_on_equity_pct: decimal(&p["returnOnEquity"], true)
                            .as_deref()
                            .and_then(percent_of_ratio),
                        max_leverage: None,
                        perp_index: None,
                    });
                } else {
                    issue(&mut perps.positions.issues, "invalid_perp_position");
                }
            }
            if !duplicates.is_empty() {
                perps
                    .positions
                    .rows
                    .retain(|row| !duplicates.contains(&row.coin));
                issue(&mut perps.positions.issues, "duplicate_perp_identity");
            }
        } else {
            issue(&mut perps.positions.issues, "perp_positions_unavailable");
        }
        if perps
            .positions
            .provenance
            .as_ref()
            .is_some_and(|p| p.freshness != Freshness::Fresh)
        {
            issue(&mut perps.positions.issues, "perps_not_fresh");
        }
        perps.positions.complete = perps.positions.issues.is_empty();
    }
    perps
}

/// Parse independently available responses. Bad spot data cannot hide usable
/// native-perp data, or vice versa. Freshness is advisory display provenance;
/// these values never authorize execution or replace EVM oracle risk checks.
pub fn parse_account(
    account: AccountIdentity,
    mode_observation: Option<&Observation<'_>>,
    spot_observation: Option<&Observation<'_>>,
    perp_observation: Option<&Observation<'_>>,
    now_ms: u64,
    max_age_ms: u64,
) -> CoreSnapshot {
    let mut mode_issues = vec![];
    let mode_observation = bound(&account, mode_observation, &mut mode_issues);
    let mode_provenance =
        mode_observation.map(|o| provenance(o, "userAbstraction", None, now_ms, max_age_ms));
    let mode = match mode_observation.and_then(|o| o.body.as_str()) {
        Some("disabled") => AccountMode::Disabled,
        Some("default") => AccountMode::Default,
        Some("dexAbstraction") => AccountMode::DexAbstraction,
        Some("unifiedAccount") => AccountMode::UnifiedAccount,
        Some("portfolioMargin") => AccountMode::PortfolioMargin,
        _ => {
            issue(&mut mode_issues, "account_mode_unknown");
            AccountMode::Unknown
        }
    };
    if mode_provenance
        .as_ref()
        .is_some_and(|p| p.freshness != Freshness::Fresh)
    {
        issue(&mut mode_issues, "account_mode_not_fresh");
    }

    let mut spot = empty();
    if let Some(o) = bound(&account, spot_observation, &mut spot.issues) {
        spot.provenance = Some(provenance(
            o,
            "spotClearinghouseState",
            None,
            now_ms,
            max_age_ms,
        ));
        spot.source = "fresh";
        if let Some(rows) = o.body.get("balances").and_then(Value::as_array) {
            let mut seen = BTreeSet::new();
            let mut duplicates = BTreeSet::new();
            for row in rows {
                let parsed = (
                    row["token"].as_u64(),
                    label(&row["coin"]),
                    // Portfolio margin reports borrowed USDC as a negative total, and a negative
                    // hold; refusing either would drop the balance.
                    decimal(&row["total"], true),
                    decimal(&row["hold"], true),
                );
                if let (Some(token), Some(coin), Some(total_units), Some(held_units)) = parsed {
                    if !seen.insert(token) {
                        duplicates.insert(token);
                    }
                    spot.rows.push(SpotBalance {
                        evm_link: None,
                        value_usd: None,
                        usd_value_issue: Some("core_usd_conversion_unverified"),
                        valuation: None,
                        valuation_issue: Some("spot_market_metadata_unavailable"),
                        token,
                        coin,
                        total_units,
                        held_units,
                        counts_toward_nav: true,
                        overlap_reason: None,
                    });
                } else {
                    issue(&mut spot.issues, "invalid_spot_balance");
                }
            }
            if !duplicates.is_empty() {
                spot.rows.retain(|row| !duplicates.contains(&row.token));
                issue(&mut spot.issues, "duplicate_spot_identity");
            }
        } else {
            issue(&mut spot.issues, "spot_balances_unavailable");
        }
        if spot
            .provenance
            .as_ref()
            .is_some_and(|p| p.freshness != Freshness::Fresh)
        {
            issue(&mut spot.issues, "spot_not_fresh");
        }
        spot.complete = spot.issues.is_empty();
    }

    let mut perps = parse_perps(&account, perp_observation, now_ms, max_age_ms);
    apply_overlap(&mode, &mut spot.rows, &mut perps);
    CoreSnapshot {
        spot_subtotal_usd: None,
        quote_usd: None,
        account,
        mode,
        mode_provenance,
        mode_issues,
        spot,
        native_perps: perps,
        // Not fetched here: callers assign it afterward, like
        // `apply_perp_marks`/`derive_account_figures`, so the `parse_account` signature stays
        // unchanged.
        open_orders: empty(),
        // Assigned by the caller, which reads the declared venues.
        venues: vec![],
        combined_nav_usd: None,
        aggregation_status: "separate_surfaces_unreconciled",
    }
}

/// Trim a validated decimal string's trailing fractional zeros for display
/// only (`"73211.0"` -> `"73211"`, `"0.41"` unchanged). Never applied before
/// `decimal()` has validated the string, and never touches the integer part:
/// a string with no `.` is returned unchanged.
fn trim_decimal(s: &str) -> &str {
    if !s.contains('.') {
        return s;
    }
    s.trim_end_matches('0').strip_suffix('.').unwrap_or(s)
}

/// Truncate (never round) a validated decimal string's fraction to at most
/// `places` digits, display only; the stored value is never touched.
fn truncate_decimals(s: &str, places: u8) -> String {
    let Some((whole, frac)) = s.split_once('.') else {
        return s.to_owned();
    };
    let frac: String = frac.chars().take(places as usize).collect();
    if frac.is_empty() {
        whole.to_owned()
    } else {
        format!("{whole}.{frac}")
    }
}

/// Shared with `pipeline::core_perp::is_perp_order`: is this coin a perp (a plain name, or
/// `dex:NAME` on a builder-deployed market) or a spot pair (`@<index>`, or `BASE/QUOTE`)? Anything
/// else refuses (fail closed).
pub(crate) fn classify_market(coin: &str) -> std::result::Result<OrderMarket, &'static str> {
    let name_ok = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric());
    if let Some(index) = coin.strip_prefix('@') {
        return if !index.is_empty() && index.bytes().all(|b| b.is_ascii_digit()) {
            index
                .parse::<u64>()
                .map(|index| OrderMarket::SpotIndexed { index })
                .map_err(|_| "order_market_unreadable")
        } else {
            Err("order_market_unreadable")
        };
    }
    match (coin.split_once('/'), coin.split_once(':')) {
        (Some((base, quote)), None) if name_ok(base) && name_ok(quote) => {
            Ok(OrderMarket::SpotNamed {
                base: base.to_owned(),
                quote: quote.to_owned(),
            })
        }
        (None, Some((dex, market))) if name_ok(dex) && name_ok(market) => Ok(OrderMarket::Perp {
            dex: Some(dex.to_owned()),
            name: market.to_owned(),
        }),
        (None, None) if name_ok(coin) => Ok(OrderMarket::Perp {
            dex: None,
            name: coin.to_owned(),
        }),
        _ => Err("order_market_unreadable"),
    }
}

/// The exchange's `triggerCondition` text, read strictly: `"Price above X"` or `"Price below X"`
/// with `X` equal to `triggerPx`. Anything else is `None`, never inferred and never a parse
/// failure.
fn trigger_direction(condition: Option<&Value>, trigger_px: &str) -> Option<&'static str> {
    let text = condition.and_then(Value::as_str)?;
    let mut parts = text.split(' ');
    if parts.next() != Some("Price") {
        return None;
    }
    let direction = match parts.next() {
        Some("above") => "above",
        Some("below") => "below",
        _ => return None,
    };
    let number = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let number = decimal(&Value::String(number.to_owned()), false)?;
    (trim_decimal(&number) == trim_decimal(trigger_px)).then_some(direction)
}

/// The shared parse of a `frontendOpenOrders` row (display surface and `pipeline::core_perp`
/// policy). A malformed row never becomes a guessed order: the caller shows it as unreadable and
/// records the returned issue.
/// `sz`, `limitPx` and `isTrigger` are required (`isTrigger` must be an explicit bool); `side` is
/// optional; a missing `reduceOnly` means not reduce-only.
///
/// Every child must be present as an array with its own `reduceOnly` exactly `true`, otherwise the
/// whole row refuses; a child's other unreadability does not refuse the parent. A perp row's
/// `sz`/`limitPx`/`triggerPx` are also checked with `exceeds_wire_precision`.
pub(crate) fn parse_resting_order(row: &Value) -> std::result::Result<RestingOrder, &'static str> {
    let coin = label(&row["coin"]).ok_or("order_market_unreadable")?;
    let market = classify_market(&coin)?;
    // Only a perp row's amounts go through `pipeline::core_perp::decimal_wire`, so only they are
    // checked against its shape; spot sizes stay readable.
    let is_perp = matches!(market, OrderMarket::Perp { .. });
    let oid = row["oid"].as_u64();
    let side = match row["side"].as_str() {
        Some("B") => Some("buy"),
        Some("A") => Some("sell"),
        _ => None,
    };
    let size = decimal(&row["sz"], false).ok_or("order_size_unreadable")?;
    if is_perp && exceeds_wire_precision(&size) {
        return Err("order_size_unreadable");
    }
    let limit_price = decimal(&row["limitPx"], false).ok_or("order_price_unreadable")?;
    if is_perp && exceeds_wire_precision(&limit_price) {
        return Err("order_price_unreadable");
    }
    let reduce_only = match row.get("reduceOnly") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err("order_reduce_only_unreadable"),
    };
    let is_trigger = match row.get("isTrigger") {
        Some(Value::Bool(b)) => *b,
        _ => return Err("order_trigger_flag_unreadable"),
    };
    let whole_position = is_trigger && row.get("isPositionTpsl") != Some(&Value::Bool(false));
    let trigger = if is_trigger {
        let price = decimal(&row["triggerPx"], false).ok_or("order_trigger_price_unreadable")?;
        if is_perp && exceeds_wire_precision(&price) {
            return Err("order_trigger_price_unreadable");
        }
        let direction = trigger_direction(row.get("triggerCondition"), &price);
        Some(Trigger { price, direction })
    } else {
        None
    };
    // Reachable only when `reduce_only` is false: a whole-position stop/take-profit not marked
    // reduce-only cannot be sized for the exposure it could add, and is never shown as a normal
    // row.
    if whole_position && !reduce_only {
        return Err("order_whole_position_not_reduce_only");
    }
    let order_type = row["orderType"]
        .as_str()
        .filter(|t| !t.is_empty() && t.len() <= 64)
        .map(str::to_owned);
    let raw_children = row
        .get("children")
        .and_then(Value::as_array)
        .ok_or("order_children_unreadable")?;
    for child in raw_children {
        if child.get("reduceOnly") != Some(&Value::Bool(true)) {
            return Err("order_child_not_reduce_only");
        }
    }
    let children = raw_children.iter().map(parse_resting_order).collect();
    Ok(RestingOrder {
        coin,
        market,
        oid,
        side,
        size,
        limit_price,
        reduce_only,
        trigger,
        whole_position,
        order_type,
        children,
    })
}

/// Main perp dex collateral: every main-dex perp is margined in USDC; never applied to a
/// builder-deployed dex.
const MAIN_DEX_COLLATERAL: &str = "USDC";

/// A validated display ticker: ASCII letters/digits only, at least one letter, at most 12
/// characters.
fn sanitized_symbol(name: &str) -> Option<String> {
    (!name.is_empty()
        && name.len() <= 12
        && name.bytes().all(|b| b.is_ascii_alphanumeric())
        && name.bytes().any(|b| b.is_ascii_alphabetic()))
    .then(|| name.to_owned())
}

/// One spot market's base/quote token names and `szDecimals`, read from the `spotMetaAndAssetCtxs`
/// body for just the one index, independent of `SpotPrices`' all-or-nothing validation. `None` on
/// anything unreadable or ambiguous.
fn spot_market_meta(spot_meta: &Value, market_index: u64) -> Option<(String, String, Option<u8>)> {
    let body = spot_meta.as_array().filter(|b| b.len() == 2)?;
    let tokens = body[0]["tokens"].as_array().filter(|t| t.len() <= 4096)?;
    let universe = body[0]["universe"].as_array().filter(|u| u.len() <= 4096)?;
    let token_name = |index: u64| -> Option<String> {
        tokens
            .iter()
            .find(|t| t["index"].as_u64() == Some(index))
            .and_then(|t| t["name"].as_str())
            .and_then(sanitized_symbol)
    };
    let market = universe
        .iter()
        .find(|m| m["index"].as_u64() == Some(market_index))?;
    let pair = market["tokens"].as_array().filter(|p| p.len() == 2)?;
    let base = token_name(pair[0].as_u64()?)?;
    let quote = token_name(pair[1].as_u64()?)?;
    let sz_decimals = market["szDecimals"]
        .as_u64()
        .filter(|d| *d <= 18)
        .map(|d| d as u8);
    Some((base, quote, sz_decimals))
}

/// The display name and quote-token symbol for a market, or `None` to refuse the row: never a "$"
/// on a non-USD price and never a raw wire identifier (`@591`). A builder-deployed dex's collateral
/// is not resolved, so it refuses.
fn market_label(market: &OrderMarket, spot_meta: Option<&Value>) -> Option<(String, String)> {
    match market {
        OrderMarket::Perp { dex: None, name } => {
            Some((name.clone(), MAIN_DEX_COLLATERAL.to_owned()))
        }
        OrderMarket::Perp { dex: Some(_), .. } => None,
        OrderMarket::SpotNamed { base, quote } => {
            Some((sanitized_symbol(base)?, sanitized_symbol(quote)?))
        }
        OrderMarket::SpotIndexed { index } => {
            let (base, quote, _) = spot_meta.and_then(|m| spot_market_meta(m, *index))?;
            Some((base, quote))
        }
    }
}

fn sized_for_display(market: &OrderMarket, size: &str, spot_meta: Option<&Value>) -> String {
    let places = match market {
        OrderMarket::SpotIndexed { index } => spot_meta
            .and_then(|m| spot_market_meta(m, *index))
            .and_then(|(_, _, d)| d),
        _ => None,
    };
    let truncated = match places {
        Some(p) => truncate_decimals(size, p),
        None => size.to_owned(),
    };
    trim_decimal(&truncated).to_owned()
}

/// The plain-English row, built only from `order`'s fields and the resolved display name and quote
/// symbol; never a guessed stop-loss or take-profit label.
fn build_words(
    order: &RestingOrder,
    side: &'static str,
    display_name: &str,
    quote: &str,
    size_text: &str,
) -> String {
    // A builder-deployed dex's collateral isn't resolved: its prices are said without a unit.
    let unit = if quote.is_empty() {
        String::new()
    } else {
        format!(" {quote}")
    };
    let verb = if side == "buy" { "Buy" } else { "Sell" };
    let mut words = if order.whole_position {
        format!("{verb} the position in {display_name}")
    } else {
        format!(
            "{verb} {size_text} {display_name} at {}{unit}",
            trim_decimal(&order.limit_price)
        )
    };
    if order.reduce_only {
        words.push_str(", only reduces");
    }
    // `trigger.direction` is `Some` here: `render_order` refuses the row otherwise, so the `_` arm
    // below is unreachable.
    if let Some(trigger) = &order.trigger {
        let phrase = match trigger.direction {
            Some("below") => "falls to",
            Some("above") => "rises to",
            _ => unreachable!(
                "render_order already refused a trigger order with no readable direction"
            ),
        };
        words.push_str(&format!(
            ", triggers when the price {phrase} {}{unit}",
            trim_decimal(&trigger.price)
        ));
    }
    words
}

const UNREADABLE_WORDS: &str = "Orbit can't read this order";

fn unreadable_order(issue_code: &'static str) -> OpenOrder {
    OpenOrder {
        words: UNREADABLE_WORDS.to_owned(),
        order: None,
        issue: Some(issue_code),
        unreadable_oid: None,
    }
}

/// A row read with its order id but not shown in words: the id is kept for "who placed it".
fn unreadable_with_oid(issue_code: &'static str, oid: Option<u64>) -> OpenOrder {
    OpenOrder {
        unreadable_oid: oid,
        ..unreadable_order(issue_code)
    }
}

fn render_order_result(
    result: &std::result::Result<RestingOrder, &'static str>,
    spot_meta: Option<&Value>,
) -> OpenOrder {
    match result {
        Err(code) => unreadable_order(code),
        Ok(order) => render_order(order, |market| market_label(market, spot_meta), spot_meta),
    }
}

/// A builder-deployed dex's market by its full name (`xyz:NVDA`), and no unit for its prices.
fn venue_label(market: &OrderMarket) -> Option<(String, String)> {
    match market {
        OrderMarket::Perp {
            dex: Some(dex),
            name,
        } => Some((format!("{dex}:{name}"), String::new())),
        _ => None,
    }
}

fn render_order(
    order: &RestingOrder,
    label: impl Fn(&OrderMarket) -> Option<(String, String)> + Copy,
    spot_meta: Option<&Value>,
) -> OpenOrder {
    // Display-only requirements beyond the shared parse: a readable side and a trigger with a known
    // direction; otherwise the row is shown unreadable.
    let Some(side) = order.side else {
        return unreadable_with_oid("order_side_unreadable", order.oid);
    };
    if order
        .trigger
        .as_ref()
        .is_some_and(|t| t.direction.is_none())
    {
        return unreadable_with_oid("order_trigger_condition_unreadable", order.oid);
    }
    let Some((display_name, quote)) = label(&order.market) else {
        return unreadable_with_oid("order_quote_token_unresolved", order.oid);
    };
    let size_text = sized_for_display(&order.market, &order.size, spot_meta);
    let children: Vec<OpenOrder> = order
        .children
        .iter()
        .map(|c| match c {
            Err(code) => unreadable_order(code),
            Ok(order) => render_order(order, label, spot_meta),
        })
        .collect();
    let words = build_words(order, side, &display_name, &quote, &size_text);
    OpenOrder {
        words,
        order: Some(OrderFacts {
            coin: order.coin.clone(),
            market: order.market.clone(),
            oid: order.oid,
            side,
            size: order.size.clone(),
            limit_price: order.limit_price.clone(),
            reduce_only: order.reduce_only,
            is_trigger: order.trigger.is_some(),
            trigger_price: order.trigger.as_ref().map(|t| t.price.clone()),
            whole_position: order.whole_position,
            trigger_kind: order
                .trigger
                .as_ref()
                .and_then(|t| trigger_kind(side, t.direction, order.order_type.as_deref())),
            children,
        }),
        issue: None,
        unreadable_oid: None,
    }
}

/// `frontendOpenOrders` for one account, parsed independently of mode/spot/perps with its own
/// `source`/`issues`/`complete`. A row count above `pipeline::core_perp`'s bound refuses.
/// `spot_meta` is the raw `spotMetaAndAssetCtxs` body, used only to resolve spot pair names.
/// An error-shaped body (not an array) sets no provenance and carries only `source_unavailable`, so
/// `reconcile` can substitute cached orders.
pub fn open_orders_surface(
    account: &AccountIdentity,
    observation: Option<&Observation<'_>>,
    now_ms: u64,
    max_age_ms: u64,
    spot_meta: Option<&Value>,
) -> Surface<OpenOrder> {
    orders_surface(account, observation, now_ms, max_age_ms, |row| {
        render_order_result(row, spot_meta)
    })
}

/// [`open_orders_surface`] for one venue's own `frontendOpenOrders{dex}`.
pub fn venue_orders(
    account: &AccountIdentity,
    observation: Option<&Observation<'_>>,
    now_ms: u64,
    max_age_ms: u64,
) -> Surface<OpenOrder> {
    orders_surface(account, observation, now_ms, max_age_ms, |row| match row {
        Err(code) => unreadable_order(code),
        Ok(order) => render_order(order, venue_label, None),
    })
}

/// A venue's orders that weren't read.
pub(super) fn orders_not_read() -> Surface<OpenOrder> {
    empty()
}

fn orders_surface(
    account: &AccountIdentity,
    observation: Option<&Observation<'_>>,
    now_ms: u64,
    max_age_ms: u64,
    render: impl Fn(&std::result::Result<RestingOrder, &'static str>) -> OpenOrder,
) -> Surface<OpenOrder> {
    let mut surface = empty();
    let Some(o) = bound(account, observation, &mut surface.issues) else {
        return surface;
    };
    let Some(rows) = o.body.as_array().filter(|r| r.len() < 1000) else {
        issue(&mut surface.issues, "source_unavailable");
        return surface;
    };
    surface.provenance = Some(provenance(
        o,
        "frontendOpenOrders",
        None,
        now_ms,
        max_age_ms,
    ));
    surface.source = "fresh";
    for row in rows {
        let parsed = parse_resting_order(row);
        let rendered = render(&parsed);
        if rendered.issue.is_some() {
            issue(&mut surface.issues, "open_orders_partially_unreadable");
        }
        surface.rows.push(rendered);
    }
    if surface
        .provenance
        .as_ref()
        .is_some_and(|p| p.freshness != Freshness::Fresh)
    {
        issue(&mut surface.issues, "open_orders_not_fresh");
    }
    surface.complete = surface.issues.is_empty();
    surface
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    const ACCOUNT: &str = "0x1111111111111111111111111111111111111111";
    const OTHER: &str = "0x2222222222222222222222222222222222222222";
    fn observation(body: &Value) -> Observation<'_> {
        Observation {
            queried_account: ACCOUNT,
            observed_at_ms: 100_000,
            body,
        }
    }
    fn snapshot(mode: &Value, spot: &Value, perps: &Value) -> CoreSnapshot {
        parse_account(
            AccountIdentity::configured(ACCOUNT, AccountKind::Master).unwrap(),
            Some(&observation(mode)),
            Some(&observation(spot)),
            Some(&observation(perps)),
            100_000,
            5_000,
        )
    }
    fn spot() -> Value {
        json!({"balances":[
        {"coin":"USDC","token":0,"total":"1.000000","hold":"0.0"},
        {"coin":"HYPE","token":150,"total":"0.0005","hold":"0.0001"}]})
    }
    fn perps() -> Value {
        json!({"time":99_000,"marginSummary":{"accountValue":"100.25"},
        "crossMarginSummary":{"accountValue":"100.25"},"assetPositions":[
            {"type":"oneWay","position":{"coin":"ETH","szi":"-0.0335","entryPx":"2986.3","positionValue":"100.02765"}}]})
    }

    #[test]
    fn retains_exact_units_and_separate_equity_without_notional_double_count() {
        let s = snapshot(&json!("disabled"), &spot(), &perps());
        assert_eq!(s.spot.rows[1].total_units, "0.0005");
        assert_eq!(s.spot.rows[1].held_units, "0.0001");
        assert_eq!(s.native_perps.positions.rows[0].signed_size, "-0.0335");
        assert_eq!(
            s.native_perps.reported_equity_usd.as_deref(),
            Some("100.25")
        );
        assert!(s.combined_nav_usd.is_none());
        assert!(s.spot.complete && s.native_perps.positions.complete);
    }

    #[test]
    fn all_account_modes_preserve_rows_without_guessing_combined_nav() {
        for (raw, expected) in [
            ("disabled", AccountMode::Disabled),
            ("default", AccountMode::Default),
            ("dexAbstraction", AccountMode::DexAbstraction),
            ("unifiedAccount", AccountMode::UnifiedAccount),
            ("portfolioMargin", AccountMode::PortfolioMargin),
            ("futureMode", AccountMode::Unknown),
        ] {
            let s = snapshot(&json!(raw), &spot(), &perps());
            assert_eq!(s.mode, expected);
            assert_eq!(s.spot.rows.len(), 2);
            assert!(s.combined_nav_usd.is_none());
        }
    }

    #[test]
    fn missing_spot_does_not_hide_perps_and_missing_perps_does_not_hide_spot() {
        let account = AccountIdentity::configured(ACCOUNT, AccountKind::Subaccount).unwrap();
        let p = perps();
        let s = spot();
        let a = parse_account(
            account.clone(),
            None,
            None,
            Some(&observation(&p)),
            100_000,
            5000,
        );
        assert!(!a.spot.complete);
        assert_eq!(a.native_perps.positions.rows.len(), 1);
        let b = parse_account(account, None, Some(&observation(&s)), None, 100_000, 5000);
        assert_eq!(b.spot.rows.len(), 2);
        assert!(!b.native_perps.positions.complete);
        assert_eq!(b.mode, AccountMode::Unknown);
    }

    #[test]
    fn wrong_account_response_is_not_an_empty_account_or_attributed_to_target() {
        let s = spot();
        let wrong = Observation {
            queried_account: OTHER,
            observed_at_ms: 100_000,
            body: &s,
        };
        let actual = parse_account(
            AccountIdentity::configured(ACCOUNT, AccountKind::Master).unwrap(),
            None,
            Some(&wrong),
            None,
            100_000,
            5000,
        );
        assert_eq!(actual.spot.issues, vec!["account_mismatch"]);
        assert!(actual.spot.rows.is_empty() && actual.spot.provenance.is_none());
        assert!(!actual.spot.complete);
    }

    #[test]
    fn observed_timestamp_is_not_invented_source_timestamp() {
        let s = snapshot(&json!("default"), &spot(), &perps());
        assert_eq!(s.spot.provenance.unwrap().source_time_ms, None);
        let p = s.native_perps.positions.provenance.unwrap();
        assert_eq!(p.observed_at_ms, 100_000);
        assert_eq!(p.source_time_ms, Some(99_000));
    }

    #[test]
    fn stale_source_and_future_observation_remain_displayable_but_incomplete() {
        let mut p = perps();
        p["time"] = json!(1000);
        let s = snapshot(&json!("default"), &spot(), &p);
        assert_eq!(s.native_perps.positions.rows.len(), 1);
        assert!(!s.native_perps.positions.complete);
        assert_eq!(
            s.native_perps.positions.provenance.unwrap().freshness,
            Freshness::Stale
        );
        let v = spot();
        let o = observation(&v);
        let s = parse_account(
            AccountIdentity::configured(ACCOUNT, AccountKind::Master).unwrap(),
            None,
            Some(&o),
            None,
            99_999,
            5000,
        );
        assert_eq!(s.spot.provenance.unwrap().freshness, Freshness::Unknown);
        assert!(!s.spot.complete);
    }

    #[test]
    fn valid_empty_is_distinct_from_unreadable() {
        let s = snapshot(
            &json!("default"),
            &json!({"balances":[]}),
            &json!({"time":99_999,"marginSummary":{"accountValue":"0"},"assetPositions":[]}),
        );
        assert!(s.spot.complete && s.native_perps.positions.complete);
        let bad = snapshot(&json!(null), &json!({"error":"429"}), &json!({}));
        assert!(!bad.spot.complete && !bad.native_perps.positions.complete);
    }

    #[test]
    fn corrupt_row_retains_other_verified_rows_without_zero_substitution() {
        let mut v = spot();
        v["balances"][0]["total"] = json!("NaN");
        let s = snapshot(&json!("default"), &v, &perps());
        assert_eq!(s.spot.rows.len(), 1);
        assert_eq!(s.spot.rows[0].coin, "HYPE");
        assert!(!s.spot.complete);
        let mut p = perps();
        p["assetPositions"][0]["position"]["positionValue"] = json!(null);
        let s = snapshot(&json!("default"), &spot(), &p);
        assert_eq!(s.native_perps.positions.rows.len(), 1);
        assert!(s.native_perps.positions.rows[0].notional_usd.is_none());
        assert!(!s.native_perps.positions.complete);
    }

    #[test]
    fn duplicate_identities_never_count_twice() {
        let mut v = spot();
        v["balances"][1]["token"] = json!(0);
        let mut p = perps();
        let duplicate = p["assetPositions"][0].clone();
        p["assetPositions"].as_array_mut().unwrap().push(duplicate);
        let s = snapshot(&json!("default"), &v, &p);
        assert!(s.spot.rows.is_empty() && s.native_perps.positions.rows.is_empty());
        assert!(s.spot.issues.contains(&"duplicate_spot_identity"));
        assert!(
            s.native_perps
                .positions
                .issues
                .contains(&"duplicate_perp_identity")
        );
    }

    #[test]
    fn same_symbol_different_token_index_is_not_deduplicated() {
        let mut v = spot();
        v["balances"][1]["coin"] = json!("USDC");
        let s = snapshot(&json!("default"), &v, &perps());
        assert_eq!(s.spot.rows.len(), 2);
        assert!(s.spot.complete);
    }

    #[test]
    fn decimal_validation_is_exact_and_rejects_ambiguous_input() {
        for bad in [
            "NaN", "Infinity", "1e6", "+1", " 1", "1 ", "1.", ".1", "1.2.3", "--1", "",
        ] {
            assert_eq!(decimal(&json!(bad), true), None, "{bad}");
        }
        assert!(decimal(&json!(-1), true).is_none());
        assert!(decimal(&json!("-1"), false).is_none());
        let exact = "123456789012345678901234567890.1234567890123456789";
        assert_eq!(decimal(&json!(exact), false).as_deref(), Some(exact));
    }

    #[test]
    fn requires_valid_explicit_nonzero_account() {
        for bad in [
            "operator",
            "0x0000000000000000000000000000000000000000",
            "0x123",
            "0xZZ11111111111111111111111111111111111111",
        ] {
            assert!(AccountIdentity::configured(bad, AccountKind::Master).is_err());
        }
    }

    #[test]
    fn unknown_position_kind_is_not_guessed_as_one_way() {
        let mut p = perps();
        p["assetPositions"][0]["type"] = json!("futurePositionType");
        let s = snapshot(&json!("default"), &spot(), &p);
        assert!(s.native_perps.positions.rows.is_empty());
        assert!(!s.native_perps.positions.complete);
        assert_eq!(
            s.native_perps.reported_equity_usd.as_deref(),
            Some("100.25")
        );
        assert!(s.spot.complete);
    }

    #[test]
    fn stale_account_mode_is_explicit_and_serialization_preserves_exact_strings() {
        let mode = json!("unifiedAccount");
        let mode_observation = Observation {
            queried_account: ACCOUNT,
            observed_at_ms: 1,
            body: &mode,
        };
        let v = spot();
        let s = parse_account(
            AccountIdentity::configured(ACCOUNT, AccountKind::Master).unwrap(),
            Some(&mode_observation),
            Some(&observation(&v)),
            None,
            100_000,
            5000,
        );
        assert!(s.mode_issues.contains(&"account_mode_not_fresh"));
        let json = serde_json::to_value(s).unwrap();
        assert_eq!(json["spot"]["rows"][0]["total_units"], "1.000000");
        assert_eq!(json["combined_nav_usd"], Value::Null);
    }

    // Open orders (including triggers) and plain-words rows: a real capture carries a perp limit
    // order (ETH), a reduce-only whole-position stop-market trigger (BTC) and a spot order
    // (`@591`).
    const REAL_FRONTEND_OPEN_ORDERS: &str =
        include_str!("../../tests/fixtures/real/hyperliquid/frontendOpenOrders.json");

    fn orders_account() -> AccountIdentity {
        AccountIdentity::configured(ACCOUNT, AccountKind::Master).unwrap()
    }
    fn orders_surface(body: &Value) -> Surface<OpenOrder> {
        open_orders_surface(
            &orders_account(),
            Some(&observation(body)),
            100_000,
            5_000,
            None,
        )
    }
    fn facts(row: &OpenOrder) -> &OrderFacts {
        row.order
            .as_ref()
            .unwrap_or_else(|| panic!("unreadable: {row:?}"))
    }

    #[test]
    fn no_observation_is_unavailable_and_touches_nothing_else() {
        let s = open_orders_surface(&orders_account(), None, 100_000, 5_000, None);
        assert_eq!(s.source, "unavailable");
        assert!(s.rows.is_empty());
        assert!(!s.complete);
        assert_eq!(s.issues, vec!["source_unavailable"]);
    }

    #[test]
    fn an_error_shaped_body_is_unavailable_not_a_complete_empty_answer() {
        // `{"error":...}` is not an array: it sets no provenance (so `reconcile` can substitute
        // cache) and is not read as a successful, orders-free response.
        let s = orders_surface(&json!({"error": "busy"}));
        assert_eq!(s.source, "unavailable");
        assert!(s.provenance.is_none());
        assert!(!s.complete);
        assert_eq!(s.issues, vec!["source_unavailable"]);
    }

    #[test]
    fn the_real_capture_renders_exact_words_and_refuses_the_unresolved_spot_row() {
        let body: Value = serde_json::from_str(REAL_FRONTEND_OPEN_ORDERS).unwrap();
        let s = orders_surface(&body);
        // Not `complete`: the @591 row's quote token cannot be resolved
        // without spot meta, so it is shown unreadable rather than guessed.
        assert!(!s.complete);
        assert_eq!(s.rows.len(), 3, "{:?}", s.rows);

        let btc = s
            .rows
            .iter()
            .find(|r| facts(r).coin == "BTC")
            .map(facts)
            .unwrap();
        assert!(btc.whole_position);
        assert!(btc.reduce_only);
        assert!(btc.is_trigger);
        assert_eq!(btc.side, "sell");
        assert_eq!(btc.trigger_price.as_deref(), Some("81346.0"));
        assert_eq!(
            s.rows
                .iter()
                .find(|r| facts(r).coin == "BTC")
                .unwrap()
                .words,
            "Sell the position in BTC, only reduces, triggers when the price falls to 81346 USDC"
        );

        let eth_row = s.rows.iter().find(|r| facts(r).coin == "ETH").unwrap();
        let eth = facts(eth_row);
        assert!(!eth.whole_position);
        assert!(!eth.reduce_only);
        assert!(!eth.is_trigger);
        assert_eq!(eth.side, "buy");
        assert_eq!(eth_row.words, "Buy 1.8189 ETH at 2324.2 USDC");

        let spot_row = s.rows.iter().find(|r| r.order.is_none()).unwrap();
        assert_eq!(spot_row.words, "Orbit can't read this order");
        assert_eq!(spot_row.issue, Some("order_quote_token_unresolved"));
    }

    #[test]
    fn a_resolvable_spot_row_shows_its_pair_name_quote_token_and_truncated_size() {
        // @591 resolved via the spotMetaAndAssetCtxs body, with szDecimals truncating (never
        // rounding) the size's fraction.
        let spot_meta = json!([{
            "tokens": [{"name":"PURR","index":1},{"name":"USDC","index":0}],
            "universe": [{"name":"@591","index":591,"tokens":[1,0],"szDecimals":0}]
        }, []]);
        let row: Vec<Value> = serde_json::from_str(REAL_FRONTEND_OPEN_ORDERS).unwrap();
        let spot_row = row.into_iter().find(|r| r["coin"] == "@591").unwrap();
        let s = open_orders_surface(
            &orders_account(),
            Some(&observation(&json!([spot_row]))),
            100_000,
            5_000,
            Some(&spot_meta),
        );
        assert!(s.complete, "{:?}", s.issues);
        assert_eq!(s.rows[0].words, "Sell 11131389 PURR at 0.0000578 USDC");
    }

    #[test]
    fn the_scopes_own_example_matches_a_partial_reduce_only_trigger() {
        // Example: "Sell 50 STRK at $0.41, only reduces, triggers at $0.38": a partial reduce-only
        // trigger shows the limit price alongside the trigger price.
        let row = json!([{
            "coin": "STRK", "side": "A", "limitPx": "0.41", "sz": "50",
            "oid": 1, "isTrigger": true, "triggerPx": "0.38",
            "isPositionTpsl": false, "reduceOnly": true, "orderType": "Stop Limit",
            "triggerCondition": "Price below 0.38", "children": []
        }]);
        let s = orders_surface(&row);
        assert!(s.complete, "{:?}", s.issues);
        assert_eq!(
            s.rows[0].words,
            "Sell 50 STRK at 0.41 USDC, only reduces, triggers when the price falls to 0.38 USDC"
        );
    }

    #[test]
    fn a_take_profit_shaped_row_states_the_direction_without_labeling_it() {
        // Never name stop-loss vs. take-profit: state the exchange's trigger price and direction
        // only, for both "Price below" and "Price above" rows.
        let tp = json!([{
            "coin": "BTC", "side": "A", "limitPx": "90000.0", "sz": "0.0",
            "oid": 2, "isTrigger": true, "triggerPx": "95000.0",
            "isPositionTpsl": true, "reduceOnly": true, "orderType": "Take Profit Market",
            "triggerCondition": "Price above 95000", "children": []
        }]);
        let s = orders_surface(&tp);
        assert!(s.complete, "{:?}", s.issues);
        assert_eq!(
            s.rows[0].words,
            "Sell the position in BTC, only reduces, triggers when the price rises to 95000 USDC"
        );
        let lower = s.rows[0].words.to_lowercase();
        assert!(!lower.contains("stop") && !lower.contains("profit"));
    }

    #[test]
    fn a_trigger_condition_that_does_not_match_the_trigger_price_refuses() {
        let mismatched = json!([{
            "coin": "BTC", "side": "A", "limitPx": "90000.0", "sz": "0.01",
            "oid": 2, "isTrigger": true, "triggerPx": "95000.0",
            "isPositionTpsl": false, "reduceOnly": false,
            "triggerCondition": "Price above 81346", "children": []
        }]);
        let s = orders_surface(&mismatched);
        assert!(!s.complete);
        assert!(s.issues.contains(&"open_orders_partially_unreadable"));
        // The mismatch is display-only: policy needs only the trigger price, so the shared parse
        // succeeds and the refusal happens at render time.
        assert_eq!(s.rows[0].issue, Some("order_trigger_condition_unreadable"));
    }

    #[test]
    fn missing_reduce_only_fails_open_to_not_reduce_only_but_is_trigger_is_required() {
        // `openOrders` omits `reduceOnly` on a plain order; missing means not reduce-only, as in
        // `pipeline::core_perp`. `isTrigger` must still be present and boolean.
        let row = json!([{
            "coin": "ETH", "side": "B", "limitPx": "2324.2", "sz": "1.8189",
            "oid": 3, "isTrigger": false, "children": []
        }]);
        let s = orders_surface(&row);
        assert!(s.complete, "{:?}", s.issues);
        let order = facts(&s.rows[0]);
        assert!(!order.reduce_only);
        assert!(!order.is_trigger);
        assert_eq!(s.rows[0].words, "Buy 1.8189 ETH at 2324.2 USDC");
    }

    #[test]
    fn a_missing_is_trigger_flag_is_unreadable_not_shown_as_a_plain_order() {
        // The shared parse resolves toward policy's fail-closed rule here.
        let row = json!([{
            "coin": "ETH", "side": "B", "limitPx": "2324.2", "sz": "1.8189",
            "oid": 3, "children": []
        }]);
        let s = orders_surface(&row);
        assert!(!s.complete);
        assert_eq!(s.rows[0].order, None);
        assert_eq!(s.rows[0].issue, Some("order_trigger_flag_unreadable"));
    }

    #[test]
    fn a_perp_amount_past_the_wire_precision_bound_is_unreadable_not_shown_as_a_plain_order() {
        // `decimal_wire` refuses a perp amount with more than 8 fraction digits or more than 30
        // whole digits; such a row must not render as an ordinary order. Cases: size, limit price,
        // trigger price.
        let oversized_size = json!([{
            "coin": "ETH", "side": "B", "limitPx": "2324.2", "sz": "1.123456789",
            "oid": 1, "isTrigger": false, "children": []
        }]);
        let s = orders_surface(&oversized_size);
        assert!(!s.complete, "{:?}", s.issues);
        assert_eq!(s.rows[0].order, None);
        assert_eq!(s.rows[0].issue, Some("order_size_unreadable"));

        let oversized_price = json!([{
            "coin": "ETH", "side": "B", "limitPx": "2324.123456789", "sz": "1.8189",
            "oid": 1, "isTrigger": false, "children": []
        }]);
        let s = orders_surface(&oversized_price);
        assert!(!s.complete, "{:?}", s.issues);
        assert_eq!(s.rows[0].issue, Some("order_price_unreadable"));

        let oversized_trigger = json!([{
            "coin": "ETH", "side": "B", "limitPx": "2324.2", "sz": "1.8189",
            "oid": 1, "isTrigger": true, "triggerPx": "2324.123456789",
            "isPositionTpsl": false, "reduceOnly": false, "children": []
        }]);
        let s = orders_surface(&oversized_trigger);
        assert!(!s.complete, "{:?}", s.issues);
        assert_eq!(s.rows[0].issue, Some("order_trigger_price_unreadable"));
    }

    #[test]
    fn a_spot_amount_past_the_perp_wire_precision_bound_still_reads() {
        // The bound is perp-only: a spot row with ten fraction digits stays readable and display
        // truncates it, checked against `classify_market`'s `@n` shape.
        let spot_meta = json!([{
            "tokens": [{"name":"PURR","index":1},{"name":"USDC","index":0}],
            "universe": [{"name":"@591","index":591,"tokens":[1,0],"szDecimals":0}]
        }, []]);
        let row = json!([{
            "coin": "@591", "side": "A", "limitPx": "0.0000578",
            "sz": "11131389.6999999993", "oid": 1, "isTrigger": false, "children": []
        }]);
        let s = open_orders_surface(
            &orders_account(),
            Some(&observation(&row)),
            100_000,
            5_000,
            Some(&spot_meta),
        );
        assert!(s.complete, "{:?}", s.issues);
        assert_eq!(s.rows[0].words, "Sell 11131389 PURR at 0.0000578 USDC");
    }

    #[test]
    fn a_malformed_side_is_unreadable_not_guessed() {
        // Side is display-only: the shared parse succeeds and the row is refused only when
        // rendering, since it cannot be worded.
        let row = json!([{
            "coin": "ETH", "side": "sideways", "limitPx": "1", "sz": "1", "oid": 4,
            "isTrigger": false, "children": []
        }]);
        let s = orders_surface(&row);
        assert_eq!(s.rows[0].order, None);
        assert!(!s.complete);
        assert_eq!(s.rows[0].issue, Some("order_side_unreadable"));
    }

    #[test]
    fn a_hostile_long_price_string_is_rejected_not_truncated() {
        let hostile = "1".repeat(300);
        let row = json!([{
            "coin": "ETH", "side": "B", "limitPx": hostile, "sz": "1", "oid": 5
        }]);
        let s = orders_surface(&row);
        assert_eq!(s.rows[0].order, None);
        assert!(!s.complete);
        assert_eq!(s.rows[0].issue, Some("order_price_unreadable"));
    }

    #[test]
    fn a_reduce_only_flag_that_is_not_a_bool_is_unreadable() {
        let row = json!([{
            "coin": "ETH", "side": "B", "limitPx": "1", "sz": "1", "oid": 6,
            "reduceOnly": "true"
        }]);
        let s = orders_surface(&row);
        assert_eq!(s.rows[0].order, None);
        assert!(!s.complete);
        assert_eq!(s.rows[0].issue, Some("order_reduce_only_unreadable"));
    }

    #[test]
    fn oid_is_optional_a_child_without_one_still_parses() {
        // Policy never reads `oid`; the shared parse must not refuse a shape without it.
        let row = json!([{
            "coin": "ETH", "side": "B", "limitPx": "2324.2", "sz": "1.8189",
            "isTrigger": false, "children": []
        }]);
        let s = orders_surface(&row);
        assert!(s.complete, "{:?}", s.issues);
        assert_eq!(facts(&s.rows[0]).oid, None);
    }

    #[test]
    fn a_reduce_only_child_is_shown_nested_under_its_parent() {
        let row = json!([{
            "coin": "ETH", "side": "A", "limitPx": "2000", "sz": "2",
            "isTrigger": false, "reduceOnly": false, "children": [
                {"coin":"ETH","side":"B","limitPx":"2100","sz":"2","oid":9,
                 "isTrigger":true,"triggerPx":"2100","isPositionTpsl":false,
                 "reduceOnly":true,"triggerCondition":"Price above 2100","children":[]}
            ]
        }]);
        let s = orders_surface(&row);
        assert!(s.complete, "{:?}", s.issues);
        let parent = facts(&s.rows[0]);
        assert_eq!(parent.children.len(), 1);
        let child = facts(&parent.children[0]);
        assert_eq!(child.oid, Some(9));
        assert_eq!(
            parent.children[0].words,
            "Buy 2 ETH at 2100 USDC, only reduces, triggers when the price rises to 2100 USDC"
        );
    }

    #[test]
    fn a_child_not_exactly_reduce_only_refuses_the_whole_parent() {
        // A child not known to be reduce-only could open exposure once the parent fills, so the
        // parent is shown unreadable too.
        for bad_child in [
            json!({"coin":"ETH","reduceOnly":false}),
            json!({"coin":"ETH","reduceOnly":Value::Null}),
            json!({"coin":"ETH"}),
        ] {
            let row = json!([{
                "coin": "ETH", "side": "A", "limitPx": "2000", "sz": "2",
                "isTrigger": false, "reduceOnly": false, "children": [bad_child]
            }]);
            let s = orders_surface(&row);
            assert!(!s.complete);
            assert_eq!(s.rows[0].order, None, "{bad_child}");
            assert_eq!(
                s.rows[0].issue,
                Some("order_child_not_reduce_only"),
                "{bad_child}"
            );
        }
    }

    #[test]
    fn missing_or_non_array_children_refuses_the_row() {
        for row in [
            json!([{"coin":"ETH","side":"B","limitPx":"1","sz":"1","isTrigger":false}]),
            json!([{"coin":"ETH","side":"B","limitPx":"1","sz":"1","isTrigger":false,"children":Value::Null}]),
        ] {
            let s = orders_surface(&row);
            assert!(!s.complete);
            assert_eq!(s.rows[0].issue, Some("order_children_unreadable"));
        }
    }

    #[test]
    fn a_builder_dex_perp_refuses_its_unresolved_collateral_rather_than_assume_usdc() {
        let row = json!([{
            "coin": "xyz:TSLA", "side": "B", "limitPx": "250", "sz": "1",
            "isTrigger": false, "children": []
        }]);
        let s = orders_surface(&row);
        assert!(!s.complete);
        assert_eq!(s.rows[0].order, None);
        assert_eq!(s.rows[0].issue, Some("order_quote_token_unresolved"));
    }

    #[test]
    fn a_whole_position_trigger_not_reduce_only_is_unreadable_not_a_sized_row() {
        let row = json!([{
            "coin": "BTC", "side": "A", "limitPx": "73211.0", "sz": "0.0",
            "isTrigger": true, "triggerPx": "81346.0", "isPositionTpsl": true,
            "reduceOnly": false, "triggerCondition": "Price below 81346", "children": []
        }]);
        let s = orders_surface(&row);
        assert!(!s.complete);
        assert_eq!(s.rows[0].order, None);
        assert_eq!(
            s.rows[0].issue,
            Some("order_whole_position_not_reduce_only")
        );
    }

    #[test]
    fn one_malformed_row_never_hides_the_others() {
        let mut rows: Vec<Value> = serde_json::from_str(REAL_FRONTEND_OPEN_ORDERS).unwrap();
        rows.push(json!({
            "coin": "ETH", "side": "nope", "limitPx": "1", "sz": "1", "oid": 7,
            "isTrigger": false, "children": []
        }));
        let s = orders_surface(&json!(rows));
        assert_eq!(s.rows.len(), 4);
        assert!(!s.complete);
        assert!(
            s.rows
                .iter()
                .any(|r| r.issue == Some("order_side_unreadable"))
        );
    }

    #[test]
    fn classify_market_matches_the_policy_reader_for_every_shape() {
        use OrderMarket::*;
        assert_eq!(
            classify_market("BTC").unwrap(),
            Perp {
                dex: None,
                name: "BTC".into()
            }
        );
        assert_eq!(
            classify_market("xyz:TSLA").unwrap(),
            Perp {
                dex: Some("xyz".into()),
                name: "TSLA".into()
            }
        );
        assert_eq!(classify_market("@591").unwrap(), SpotIndexed { index: 591 });
        assert_eq!(
            classify_market("PURR/USDC").unwrap(),
            SpotNamed {
                base: "PURR".into(),
                quote: "USDC".into()
            }
        );
        for odd in ["", "@", "@5x", "PURR/", "BTC USD", "a:b:c", "/USDC"] {
            assert!(classify_market(odd).is_err(), "{odd:?}");
        }
    }
}
