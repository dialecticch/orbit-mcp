//! HIP-3: the Hyperliquid perp dexes the installed package's signed
//! `hyperliquid` block declares (HIP3-DESIGN 2026-12-01 §5–§6).
//!
//! HIP-3 margin is separate per dex and each dex is liquidated on its own, so
//! every read here names its dex: the pinned margin summary
//! (`accountMarginSummary(dex, user)`), and the Info reads `clearinghouseState`,
//! `frontendOpenOrders` and `metaAndAssetCtxs` with `dex`. A dex the block does
//! not declare is never counted: holding anything there still refuses an
//! increase (`Gap::OtherDex`).
//!
//! A child of `core_perp`, so it shares that module's wire types and its one
//! Info client.
use super::*;
use crate::packages::HyperliquidBlock;
use std::collections::BTreeSet;

/// The one `hyperliquid` block the installed packages declare for HyperEVM.
/// An unreadable store or two disagreeing blocks are an error, never "none".
pub(crate) fn declared_block(
    ctx: &PipelineCtx,
    machine: &str,
) -> std::result::Result<Option<HyperliquidBlock>, &'static str> {
    crate::packages::registry::PackageRegistry::new(ctx.settings.registry_dir())
        .list(machine)
        .map_err(|_| "hyperliquid_packages_unreadable")
        .and_then(|installed| {
            crate::packages::declared_hyperliquid(installed.iter().map(|p| &p.manifest), 999)
        })
}

/// The declared dex indices; the default dex is always counted.
pub(crate) fn declared_dexes(block: Option<&HyperliquidBlock>) -> BTreeSet<u32> {
    let mut out: BTreeSet<u32> = block.map(|b| b.dex_indices()).unwrap_or_default();
    out.insert(0);
    out
}

/// The perp dex an ORDER's asset is on: the default dex, or a HIP-3 dex the
/// block declares with this market listed. Spot, an undeclared dex or an
/// unlisted market refuses, as before HIP-3. Pure.
pub(crate) fn order_dex(asset: u32, block: Option<&HyperliquidBlock>) -> Result<u32> {
    match decoded_dex(asset, block) {
        Some(0) => Ok(0),
        Some(d) if block.is_some_and(|b| b.market(asset).is_some_and(|m| m.dex == d)) => Ok(d),
        _ => Err(bad("unsupported market, precision, size or time-in-force")),
    }
}

/// The perp dex an asset id is on, only when the id lies in that dex's own asset range and the
/// dex is the default one or declared by the signed block. Every asset decode goes through here.
/// Pure.
pub(crate) fn decoded_dex(asset: u32, block: Option<&HyperliquidBlock>) -> Option<u32> {
    let dex = crate::packages::dex_of_asset(asset)?;
    if !crate::packages::dex_asset_range(dex).is_some_and(|r| r.contains(&u64::from(asset))) {
        return None;
    }
    (dex == 0 || block.is_some_and(|b| b.declares_dex(dex))).then_some(dex)
}

/// The perp dex a CANCEL's asset is on: the default dex or any declared dex
/// (a resting order there may be cancelled whatever its market). Pure.
pub(crate) fn cancel_dex(asset: u32, block: Option<&HyperliquidBlock>) -> Option<u32> {
    decoded_dex(asset, block)
}

/// The market's index inside its dex's universe. Pure.
pub(crate) fn index_in_dex(asset: u32, dex: u32) -> Option<u32> {
    if dex == 0 {
        return (asset < 10_000).then_some(asset);
    }
    let base = 100_000u32.checked_add(dex.checked_mul(10_000)?)?;
    asset.checked_sub(base).filter(|i| *i < 10_000)
}

/// Every dex the exchange lists that the block does NOT declare (the default
/// dex is always declared). Holding anything on one of these refuses. Pure.
pub(crate) fn undeclared(dex_count: u32, declared: &BTreeSet<u32>) -> Vec<u32> {
    (1..dex_count).filter(|d| !declared.contains(d)).collect()
}

/// The exchange's name for each declared dex from a `perpDexs` answer (index
/// 0 is the default dex, `""`). The block's own `name` is never read. A
/// declared index the exchange does not list is unreadable. Pure.
pub(crate) fn names_from(
    perp_dexs: &Value,
    declared: &BTreeSet<u32>,
) -> std::result::Result<Vec<(u32, String)>, String> {
    let rows = perp_dexs
        .as_array()
        .filter(|d| !d.is_empty() && d[0].is_null())
        .ok_or("perpDexs malformed")?;
    declared
        .iter()
        .map(|d| {
            if *d == 0 {
                return Ok((0, String::new()));
            }
            rows.get(*d as usize)
                .and_then(|r| r["name"].as_str())
                .filter(|n| crate::perp_markets::check_dex_name(n).is_ok() && !n.is_empty())
                .map(|n| (*d, n.to_string()))
                .ok_or_else(|| format!("perp DEX {d} is declared but not listed"))
        })
        .collect()
}

/// The exchange's names for the declared dexes, read now; unpinned, so it
/// counts only inside the pinned block's freshness window.
pub(crate) async fn dex_names(
    endpoint: &str,
    block_timestamp: u64,
    declared: &BTreeSet<u32>,
) -> std::result::Result<(Vec<(u32, String)>, u32), ExposureGap> {
    let unread = |d: String| ExposureGap::new(Gap::Unreadable, d);
    let (body, at) = info_body(endpoint, json!({"type":"perpDexs"}))
        .await
        .map_err(|e| unread(format!("perpDexs unreadable: {e}")))?;
    if at.abs_diff(block_timestamp) > 60 {
        return Err(unread("perpDexs not fresh against the pinned block".into()));
    }
    let names = names_from(&body, declared).map_err(unread)?;
    let count = body
        .as_array()
        .and_then(|d| u32::try_from(d.len()).ok())
        .ok_or_else(|| unread("perpDexs malformed".into()))?;
    Ok((names, count))
}

/// One HIP-3 market as an order checks it, from `metaAndAssetCtxs{dex}`: its
/// identity row and its mark, already on the 8-decimal wire (the higher of
/// the mark and oracle prices, as for the default dex).
pub(crate) struct DexMarket {
    pub info: PerpAssetInfo,
    pub mark_wire: U256,
    /// The exchange lists it isolated-only (`onlyIsolated`, or a
    /// `marginMode` other than cross).
    pub only_isolated: bool,
}

/// Parse one market of a `metaAndAssetCtxs{dex}` answer. Fails closed on any
/// missing or malformed field. Pure.
pub(crate) fn dex_market(body: &Value, index: u32) -> Result<DexMarket> {
    let row = body
        .get(0)
        .and_then(|m| m["universe"].as_array())
        .and_then(|u| u.get(index as usize))
        .ok_or_else(|| bad("Core market metadata unavailable"))?;
    let ctx = body
        .get(1)
        .and_then(Value::as_array)
        .and_then(|c| c.get(index as usize))
        .ok_or_else(|| bad("Core market context unavailable"))?;
    let coin = row["name"]
        .as_str()
        .filter(|n| !n.is_empty() && n.len() <= 128)
        .ok_or_else(|| bad("invalid Core market metadata"))?;
    let sz = row["szDecimals"]
        .as_u64()
        .and_then(|n| u8::try_from(n).ok())
        .filter(|n| *n <= 6)
        .ok_or_else(|| bad("unsupported Core market identity or scale"))?;
    let max_leverage = row["maxLeverage"]
        .as_u64()
        .and_then(|n| u8::try_from(n).ok())
        .unwrap_or(0);
    let only_isolated = row
        .get("onlyIsolated")
        .is_some_and(|v| v != &Value::Bool(false))
        || row
            .get("marginMode")
            .is_some_and(|m| m.as_str() != Some("cross"));
    let price = |k: &str| {
        ctx[k]
            .as_str()
            .ok_or_else(|| bad("Core mark or oracle price is missing"))
            .and_then(decimal_wire)
    };
    let (mark, oracle) = (price("markPx")?, price("oraclePx")?);
    if mark.is_zero() || oracle.is_zero() {
        return Err(bad("Core mark or oracle price is zero"));
    }
    Ok(DexMarket {
        info: PerpAssetInfo {
            coin: coin.to_string(),
            marginTableId: 0,
            szDecimals: sz,
            maxLeverage: max_leverage,
            onlyIsolated: only_isolated,
        },
        mark_wire: mark.max(oracle),
        only_isolated,
    })
}

/// A signed decimal size (`"-1.5"`) as whole lots of `10^-sz_decimals`, the
/// unit the default dex's position precompile answers in. Anything off the
/// lot grid is malformed. Pure.
pub(crate) fn size_lots(text: &str, sz_decimals: u8) -> Result<i64> {
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let wire = decimal_wire(digits)?;
    let lot = U256::from(10u64).pow(U256::from(8 - sz_decimals.min(8)));
    if !(wire % lot).is_zero() {
        return Err(bad("Core position size is off its market's grid"));
    }
    let lots = i64::try_from(wire / lot).map_err(|_| bad("Core position size overflow"))?;
    Ok(if negative { -lots } else { lots })
}

/// A signed USD decimal string (`"-80.5"`) as the precompile's 6-decimal
/// integer. More than 6 fraction digits, or anything not a plain decimal,
/// refuses. Pure.
pub(crate) fn usd_raw(text: &str) -> Result<i64> {
    let malformed = || bad("Core position isolated margin is malformed");
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let (whole, frac) = digits.split_once('.').unwrap_or((digits, ""));
    let plain = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if whole.is_empty() || !plain(whole) || !plain(frac) || frac.len() > 6 {
        return Err(malformed());
    }
    let scale = 10i64.pow(6 - frac.len() as u32);
    let value = whole
        .parse::<i64>()
        .ok()
        .and_then(|w| w.checked_mul(1_000_000))
        .and_then(|w| {
            let f = if frac.is_empty() {
                0
            } else {
                frac.parse::<i64>().ok()?
            };
            w.checked_add(f.checked_mul(scale)?)
        })
        .ok_or_else(malformed)?;
    Ok(if negative { -value } else { value })
}

/// This market's position from a `clearinghouseState{dex}` answer, in the
/// default dex's precompile shape. No row is no position. Two rows for one
/// market, or a malformed row, refuse. An isolated row carries its margin
/// as `leverage.rawUsd`; without it the row refuses, so isolated margin is
/// never read as zero. Pure.
pub(crate) fn dex_position(body: &Value, coin: &str, sz_decimals: u8) -> Result<Position> {
    let rows = body["assetPositions"]
        .as_array()
        .ok_or_else(|| bad("Core position is unavailable"))?;
    let found: Vec<&Value> = rows
        .iter()
        .filter(|r| r["position"]["coin"].as_str() == Some(coin))
        .collect();
    let row = match found.as_slice() {
        [] => {
            return Ok(Position {
                szi: 0,
                entryNtl: 0,
                isolatedRawUsd: 0,
                leverage: 0,
                isIsolated: false,
            });
        }
        [one] => &one["position"],
        _ => return Err(bad("Core position is ambiguous")),
    };
    let szi = size_lots(
        row["szi"]
            .as_str()
            .ok_or_else(|| bad("Core position size missing"))?,
        sz_decimals,
    )?;
    let leverage = row["leverage"]["value"]
        .as_u64()
        .and_then(|v| u32::try_from(v).ok())
        .ok_or_else(|| bad("Core position leverage missing"))?;
    let is_isolated = position_is_isolated(&json!({"position": row}));
    let isolated_raw_usd = if is_isolated {
        usd_raw(
            row["leverage"]["rawUsd"]
                .as_str()
                .ok_or_else(|| bad("Core position isolated margin missing"))?,
        )?
    } else {
        0
    };
    Ok(Position {
        szi,
        entryNtl: 0,
        isolatedRawUsd: isolated_raw_usd,
        leverage,
        isIsolated: is_isolated,
    })
}

/// The Safe's position on one HIP-3 market now, best effort (a close's
/// cadence evidence only): the dex's name, its market row and its position
/// list. Any failed or stale read is `None`, which never blocks a close.
pub(crate) async fn position_now(
    account: Address,
    endpoint: &str,
    block_timestamp: u64,
    dex: u32,
    asset: u32,
) -> Option<Position> {
    let index = index_in_dex(asset, dex)?;
    let (names, _) = dex_names(endpoint, block_timestamp, &[0, dex].into())
        .await
        .ok()?;
    let name = names.into_iter().find(|(d, _)| *d == dex)?.1;
    let (ctxs, at) = info_body(endpoint, json!({"type":"metaAndAssetCtxs","dex":name}))
        .await
        .ok()?;
    let market = dex_market(&ctxs, index).ok()?;
    let (state, at2) = info_query_in(account, endpoint, "clearinghouseState", &name)
        .await
        .ok()?;
    if at.abs_diff(block_timestamp) > 60 || at2.abs_diff(block_timestamp) > 60 {
        return None;
    }
    dex_position(&state, &market.info.coin, market.info.szDecimals).ok()
}

/// The dex a margin move leaves, read now from that dex's `clearinghouseState`
/// and `frontendOpenOrders`: what it can release, its value, its gross
/// exposure (positions plus resting orders that are not reduce-only) and
/// whether anything is open there. `None` when any part is unreadable. Pure
/// over the two answers.
pub(crate) fn leaving_from(
    state: &Value,
    orders: &Value,
) -> Option<crate::pipeline::core_transfer::LeavingDex> {
    let dec = |v: &Value| v.as_str().and_then(|t| decimal_wire(t).ok());
    let positions = state["assetPositions"].as_array()?;
    let rows = orders.as_array().filter(|o| o.len() < 1000)?;
    let resting_6dp = resting_notional(orders).ok()?;
    let ntl = dec(&state["marginSummary"]["totalNtlPos"])?;
    Some(crate::pipeline::core_transfer::LeavingDex {
        withdrawable_8dp: dec(&state["withdrawable"])?,
        equity_8dp: dec(&state["marginSummary"]["accountValue"])?,
        gross_8dp: ntl.checked_add(resting_6dp.checked_mul(U256::from(100u64))?)?,
        open: !positions.is_empty() || !rows.is_empty(),
    })
}

/// [`leaving_from`] for `account` on dex `dex`, its name from `perpDexs`.
pub(crate) async fn leaving_dex(
    account: Address,
    dex: u32,
    declared: &BTreeSet<u32>,
) -> Option<crate::pipeline::core_transfer::LeavingDex> {
    let endpoint = info_endpoint();
    let now = u64::try_from(chrono::Utc::now().timestamp()).unwrap_or(0);
    let (names, _) = dex_names(&endpoint, now, declared).await.ok()?;
    let name = names.into_iter().find(|(d, _)| *d == dex)?.1;
    let (state, _) = info_query_in(account, &endpoint, "clearinghouseState", &name)
        .await
        .ok()?;
    let (orders, _) = open_orders_in(account, &endpoint, &name).await.ok()?;
    leaving_from(&state, &orders)
}

/// The Safe's non-funding ledger (`userNonFundingLedgerUpdates`) from `start_ms` to now, with the
/// exchange's names for `dexes` (`perpDexs`; only these dexes and the default one are named, as for
/// a position read). `None` when either read failed.
pub(crate) async fn ledger_since(
    account: Address,
    dexes: &[u32],
    start_ms: u64,
) -> Option<(Vec<(u32, String)>, Value)> {
    let endpoint = info_endpoint();
    let now = u64::try_from(chrono::Utc::now().timestamp()).unwrap_or(0);
    let mut declared: BTreeSet<u32> = dexes.iter().copied().collect();
    declared.insert(0);
    let (names, _) = dex_names(&endpoint, now, &declared).await.ok()?;
    let (ledger, _) = info_body(
        &endpoint,
        json!({"type": "userNonFundingLedgerUpdates", "user": account, "startTime": start_ms}),
    )
    .await
    .ok()?;
    Some((names, ledger))
}

/// One declared dex other than the order's, as the caps count it: its
/// pinned margin summary, its resting orders that could still fill (full
/// notional), and whether any position there is isolated.
#[derive(Debug, Clone)]
pub(crate) struct DexAccount {
    pub dex: u32,
    pub amounts: crate::reads::hypercore_margin::MarginAmounts,
    pub resting: U256,
    pub isolated: bool,
}

impl DexAccount {
    /// That dex's leverage inputs: gross position notional plus resting
    /// orders, over its account value.
    pub fn leverage(&self) -> std::result::Result<crate::policy::global_eval::DexLeverage, String> {
        Ok(crate::policy::global_eval::DexLeverage {
            dex: self.dex,
            gross_after: U256::from(self.amounts.gross_position_notional)
                .checked_add(self.resting)
                .ok_or("open-order exposure overflow")?,
            equity: i128::from(self.amounts.account_value),
        })
    }
}

/// Read every declared dex but `skip`, one at a time (a rate limit on one
/// read is met by the pinned read's own failover, not multiplied). Each dex
/// passes the same rules the order's dex does: a pinned margin summary, an
/// order list and a position list fresh against the pinned block, and a list
/// that may carry its "nothing isolated" negative. Any failure is the reason
/// the caps refuse an increase; an exit never reaches here.
pub(crate) async fn other_dexes(
    pinned: &crate::reads::pinned_call::PinnedEndpoints<'_>,
    account: Address,
    endpoint: &str,
    block: u64,
    block_timestamp: u64,
    dexes: &[(u32, String)],
    skip: u32,
) -> std::result::Result<Vec<DexAccount>, String> {
    let mut out = Vec::new();
    for (dex, name) in dexes.iter().filter(|(d, _)| *d != skip) {
        let margin = crate::reads::hypercore_margin::read_at(pinned, account, *dex, block)
            .await
            .map_err(|e| format!("perp DEX {dex}: {e}"))?;
        let (orders, at) = open_orders_in(account, endpoint, name)
            .await
            .map_err(|e| format!("perp DEX {dex}: {e}"))?;
        if at.abs_diff(block_timestamp) > 60 {
            return Err(format!(
                "perp DEX {dex}: order list not fresh against the pinned block"
            ));
        }
        let view = isolated_in(account, endpoint, "", name)
            .await
            .map_err(|e| format!("perp DEX {dex}: isolation mode unverifiable: {e}"))?;
        if view.requested_at.abs_diff(block_timestamp) > 60 {
            return Err(format!(
                "perp DEX {dex}: position list not fresh against the pinned block"
            ));
        }
        if !view.isolated {
            list_may_carry_a_negative(
                view.listed,
                false,
                margin.amounts.gross_position_notional,
                false,
            )
            .map_err(|why| format!("perp DEX {dex}: isolation mode unverifiable: {why}"))?;
        }
        let resting = resting_notional(&orders).map_err(|e| format!("perp DEX {dex}: {e}"))?;
        out.push(DexAccount {
            dex: *dex,
            amounts: margin.amounts,
            resting,
            isolated: view.isolated,
        });
    }
    Ok(out)
}

/// The account across the order's dex (`this`) and every other declared dex
/// (`others`): the per-dex rows and the totals the caps read. Pure.
pub(crate) fn combine(
    this: crate::policy::global_eval::DexLeverage,
    others: &[DexAccount],
) -> std::result::Result<(U256, i128, Vec<crate::policy::global_eval::DexLeverage>), String> {
    let mut rows = vec![this];
    for o in others {
        rows.push(o.leverage()?);
    }
    rows.sort_by_key(|r| r.dex);
    let gross = rows
        .iter()
        .try_fold(U256::ZERO, |a, r| a.checked_add(r.gross_after))
        .ok_or("gross exposure overflow")?;
    let equity = rows
        .iter()
        .try_fold(0i128, |a, r| a.checked_add(r.equity))
        .ok_or("equity overflow")?;
    Ok((gross, equity, rows))
}

/// What the other declared dexes add to the value limits: their account
/// value (none may be negative) and their posted margin plus resting orders
/// at full notional, in 6-decimal USD. Pure.
pub(crate) fn others_exposure(
    others: &[DexAccount],
) -> std::result::Result<(U256, U256), ExposureGap> {
    let mut value = U256::ZERO;
    let mut margin = U256::ZERO;
    for o in others {
        if o.amounts.account_value < 0 {
            return Err(ExposureGap::new(
                Gap::NegativeValue,
                format!("perp DEX {}: accountValue < 0", o.dex),
            ));
        }
        if o.isolated {
            return Err(ExposureGap::new(
                Gap::Isolated,
                format!("perp DEX {}: isolated margin", o.dex),
            ));
        }
        let overflow = || ExposureGap::new(Gap::Unreadable, "other dexes: arithmetic overflow");
        value = value
            .checked_add(U256::from(o.amounts.account_value.unsigned_abs()))
            .ok_or_else(overflow)?;
        margin = margin
            .checked_add(U256::from(o.amounts.margin_used))
            .and_then(|m| m.checked_add(o.resting))
            .ok_or_else(overflow)?;
    }
    Ok((value, margin))
}

#[cfg(test)]
#[path = "core_dex_tests.rs"]
mod tests;
