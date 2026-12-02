//! Indicative Hyperliquid perp market data, for an agent researching a trade: prices, funding, open
//! interest, volume and optional history.
//!
//! Display only. Nothing here is a policy input: limits, checks and order
//! preparation read their own sources, and `perp_market_data_tests` holds a
//! source guard that fails the build if the policy path ever names this
//! module. Every read is a public Info endpoint; nothing signs or sends.
//!
//! Caps come from Hyperliquid, never from Orbit:
//! - `fundingHistory` (a time-range read) returns at most 500 rows per
//!   request, so one read covers at most the latest 500 hourly payments;
//! - `candleSnapshot` serves only the most recent 5000 candles;
//! - every body is bounded by the same size limit as the other Info reads.
//!   A dense candle window (thousands of candles) can be over it; that read
//!   then says so and asks for fewer hours or a wider interval. No candle
//!   count is derived from the byte bound.
use crate::perp_markets::MarketRef;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// What the provenance names as the source.
pub const SOURCE: &str = "Hyperliquid info API (public)";
/// Hyperliquid: time-range Info responses return at most 500 elements.
pub const FUNDING_ROWS_PER_READ: u64 = 500;
/// Hyperliquid: only the most recent 5000 candles are available.
pub const CANDLES_AVAILABLE: u64 = 5000;
/// Hyperliquid pays perp funding every hour.
const HOUR_MS: u64 = 3_600_000;
const HOURS_PER_YEAR: f64 = 24.0 * 365.0;
/// The intervals `candleSnapshot` accepts, with their length.
pub const INTERVALS: [(&str, u64); 14] = [
    ("1m", 60_000),
    ("3m", 180_000),
    ("5m", 300_000),
    ("15m", 900_000),
    ("30m", 1_800_000),
    ("1h", HOUR_MS),
    ("2h", 2 * HOUR_MS),
    ("4h", 4 * HOUR_MS),
    ("8h", 8 * HOUR_MS),
    ("12h", 12 * HOUR_MS),
    ("1d", 24 * HOUR_MS),
    ("3d", 72 * HOUR_MS),
    ("1w", 168 * HOUR_MS),
    ("1M", 720 * HOUR_MS),
];
/// The interval used when history is asked for without one: the funding cadence.
pub const DEFAULT_INTERVAL: &str = "1h";

/// One market as the agent named it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum MarketAsk {
    /// An exact identity from `search_perp_markets`.
    Ref(MarketRef),
    /// A market symbol such as "ETH" (any case).
    Symbol(String),
}

impl MarketAsk {
    /// How the agent named it, for the answer's `asked` field.
    pub fn label(&self) -> String {
        match self {
            Self::Symbol(s) => s.clone(),
            Self::Ref(r) => r.name.clone(),
        }
    }
}

/// One native perp market and its current context, from `metaAndAssetCtxs`.
#[derive(Debug, Clone)]
pub struct Market {
    pub asset_id: u32,
    /// The perp dex's name (`""` is the default dex; a HIP-3 dex such as `xyz`).
    pub dex: String,
    pub name: String,
    pub max_leverage: Option<u64>,
    pub delisted: bool,
    pub only_isolated: bool,
    pub ctx: Value,
}

/// The native perp universe joined with its contexts by position (the
/// documented order). A response whose two arrays disagree is unreadable.
pub fn parse_markets(body: &Value) -> Result<Vec<Market>, &'static str> {
    parse_markets_in(body, "", 0)
}

/// [`parse_markets`] for one named perp dex at index `dex_index` in `perpDexs`: a HIP-3
/// market's asset id is `100000 + dex_index * 10000 + index`.
pub fn parse_markets_in(
    body: &Value,
    dex: &str,
    dex_index: u32,
) -> Result<Vec<Market>, &'static str> {
    let base = if dex_index == 0 {
        0
    } else {
        crate::packages::dex_asset_range(dex_index)
            .and_then(|r| u32::try_from(r.start).ok())
            .ok_or("malformed")?
    };
    let universe = body
        .get(0)
        .and_then(|m| m["universe"].as_array())
        .filter(|u| !u.is_empty() && u.len() <= 10_000)
        .ok_or("malformed")?;
    let contexts = body
        .get(1)
        .and_then(Value::as_array)
        .filter(|c| c.len() == universe.len())
        .ok_or("malformed")?;
    let mut out = Vec::with_capacity(universe.len());
    for (index, (row, ctx)) in universe.iter().zip(contexts).enumerate() {
        let Some(name) = row["name"]
            .as_str()
            .filter(|n| !n.is_empty() && n.len() <= 128)
        else {
            continue;
        };
        out.push(Market {
            asset_id: base + index as u32,
            dex: dex.to_owned(),
            name: name.to_owned(),
            max_leverage: row["maxLeverage"].as_u64(),
            delisted: row["isDelisted"].as_bool().unwrap_or(false),
            only_isolated: row["onlyIsolated"].as_bool().unwrap_or(false),
            ctx: ctx.clone(),
        });
    }
    Ok(out)
}

/// The market an ask names, or a plain sentence saying why none.
pub fn resolve<'a>(markets: &'a [Market], ask: &MarketAsk) -> Result<&'a Market, String> {
    match ask {
        MarketAsk::Symbol(symbol) => {
            let wanted = symbol.trim();
            let found: Vec<_> = markets
                .iter()
                .filter(|m| m.name.eq_ignore_ascii_case(wanted))
                .collect();
            match found.as_slice() {
                [one] => Ok(one),
                [] => Err(format!(
                    "No Hyperliquid perp market is called \"{wanted}\". search_perp_markets finds the exact name."
                )),
                _ => Err(format!(
                    "More than one Hyperliquid perp market matches \"{wanted}\". Pass the exact market from search_perp_markets."
                )),
            }
        }
        MarketAsk::Ref(r) => {
            if r.environment != "mainnet" {
                return Err("Only Hyperliquid mainnet markets are covered.".into());
            }
            markets
                .iter()
                .find(|m| m.asset_id == r.asset_id && m.name == r.name && m.dex == r.dex)
                .ok_or_else(|| {
                    format!(
                        "Market \"{}\" with asset ID {} isn't in Hyperliquid's current list. Search again with search_perp_markets.",
                        r.name, r.asset_id
                    )
                })
        }
    }
}

/// `predictedFundings`: each coin's next Hyperliquid funding rate and time.
/// Other venues in the same answer are left out.
pub fn parse_predicted(body: &Value) -> BTreeMap<String, (String, Option<u64>)> {
    let mut out = BTreeMap::new();
    for entry in body.as_array().into_iter().flatten().take(10_000) {
        let (Some(coin), Some(venues)) = (entry[0].as_str(), entry[1].as_array()) else {
            continue;
        };
        for venue in venues {
            if venue[0].as_str() != Some("HlPerp") {
                continue;
            }
            if let Some(rate) = venue[1]["fundingRate"]
                .as_str()
                .filter(|r| number(r).is_some())
            {
                out.insert(
                    coin.to_owned(),
                    (rate.to_owned(), venue[1]["nextFundingTime"].as_u64()),
                );
            }
        }
    }
    out
}

/// A decimal string Hyperliquid sent, read for derived figures only.
fn number(text: &str) -> Option<f64> {
    if text.is_empty()
        || text.len() > 64
        || !text
            .bytes()
            .all(|b| b.is_ascii_digit() || b == b'.' || b == b'-')
    {
        return None;
    }
    text.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// A source value passed through as Hyperliquid sent it, when it reads as a number.
fn text(v: &Value) -> Value {
    v.as_str()
        .filter(|s| number(s).is_some())
        .map_or(Value::Null, |s| Value::String(s.to_owned()))
}

/// A derived figure, rounded so it reads as indicative.
fn rounded(v: f64, places: i32) -> Value {
    let scale = 10f64.powi(places);
    let r = (v * scale).round() / scale;
    serde_json::Number::from_f64(r).map_or(Value::Null, Value::Number)
}

fn annualised_pct(hourly: f64) -> Value {
    rounded(hourly * HOURS_PER_YEAR * 100.0, 2)
}

/// Milliseconds as an RFC 3339 time.
pub fn iso(ms: u64) -> Value {
    i64::try_from(ms)
        .ok()
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map_or(Value::Null, |t| {
            Value::String(t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
        })
}

/// The current figures for one market.
pub fn current(m: &Market, predicted: Option<&(String, Option<u64>)>) -> Value {
    let now_ms = u64::try_from(chrono::Utc::now().timestamp_millis()).unwrap_or(0);
    current_at(m, predicted, now_ms)
}

/// The next funding payment after `now_ms`. Hyperliquid's predicted time can be an hour already
/// paid; payments come every hour on the same schedule, so a past time moves on by whole hours.
pub fn next_payment_after(next_ms: u64, now_ms: u64) -> u64 {
    if next_ms > now_ms {
        return next_ms;
    }
    next_ms + ((now_ms - next_ms) / HOUR_MS + 1) * HOUR_MS
}

/// [`current`] at `now_ms`.
pub fn current_at(m: &Market, predicted: Option<&(String, Option<u64>)>, now_ms: u64) -> Value {
    let c = &m.ctx;
    let mark = c["markPx"].as_str().and_then(number);
    let oracle = c["oraclePx"].as_str().and_then(number);
    let hourly = c["funding"].as_str().and_then(number);
    let oi = c["openInterest"].as_str().and_then(number);
    let basis_pct = match (mark, oracle) {
        (Some(m), Some(o)) if o > 0.0 => rounded((m - o) / o * 100.0, 4),
        _ => Value::Null,
    };
    let mut funding = json!({
        "hourly": text(&c["funding"]),
        "annualised_pct": hourly.map_or(Value::Null, annualised_pct),
    });
    if let Some((rate, next)) = predicted {
        funding["predicted_hourly"] = json!(rate);
        funding["predicted_annualised_pct"] = number(rate).map_or(Value::Null, annualised_pct);
        if let Some(next) = next {
            funding["next_payment_at"] = iso(next_payment_after(*next, now_ms));
        }
    }
    let mut out = json!({
        "mark_price": text(&c["markPx"]),
        "oracle_price": text(&c["oraclePx"]),
        "mid_price": text(&c["midPx"]),
        "premium": text(&c["premium"]),
        "basis_pct": basis_pct,
        "funding": funding,
        "open_interest": text(&c["openInterest"]),
        "open_interest_usd": match (oi, mark) {
            (Some(n), Some(p)) => rounded(n * p, 0),
            _ => Value::Null,
        },
        "volume_24h_usd": text(&c["dayNtlVlm"]),
        "previous_day_price": text(&c["prevDayPx"]),
        "max_leverage": m.max_leverage,
    });
    if m.delisted {
        out["delisted"] = json!(true);
    }
    if m.only_isolated {
        out["isolated_only"] = json!(true);
    }
    out
}

/// The start of a history window ending at `end`, bounded by what one read
/// of the source returns: `max_rows` rows of `step` each. `true` when the
/// window asked for was longer than that.
pub fn window_start(end: u64, hours: u32, step: u64, max_rows: u64) -> (u64, bool) {
    let asked = end.saturating_sub(u64::from(hours).saturating_mul(HOUR_MS));
    let reachable = end.saturating_sub(step.saturating_mul(max_rows));
    if asked < reachable {
        (reachable, true)
    } else {
        (asked, false)
    }
}

/// The length of a candle interval Hyperliquid accepts.
pub fn interval_ms(interval: &str) -> Option<u64> {
    INTERVALS
        .iter()
        .find(|(name, _)| *name == interval)
        .map(|(_, ms)| *ms)
}

/// `fundingHistory` rows for `coin` as `[time_ms, hourly_rate, premium]`,
/// with a summary of the window.
pub fn funding_history(body: &Value, coin: &str) -> Result<Value, &'static str> {
    let rows = body.as_array().ok_or("malformed")?;
    let mut out = Vec::new();
    let mut rates = Vec::new();
    for r in rows {
        if r["coin"].as_str() != Some(coin) {
            continue;
        }
        let (Some(time), Some(rate)) = (r["time"].as_u64(), r["fundingRate"].as_str()) else {
            continue;
        };
        let Some(value) = number(rate) else { continue };
        rates.push(value);
        out.push(json!([time, rate, text(&r["premium"])]));
    }
    let summary = if rates.is_empty() {
        Value::Null
    } else {
        let mean = rates.iter().sum::<f64>() / rates.len() as f64;
        let min = rates.iter().copied().fold(f64::INFINITY, f64::min);
        let max = rates.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        json!({
            "payments": rates.len(),
            "average_hourly": rounded(mean, 10),
            "average_annualised_pct": annualised_pct(mean),
            "lowest_hourly": rounded(min, 10),
            "highest_hourly": rounded(max, 10),
        })
    };
    Ok(json!({
        "columns": ["time_ms", "hourly_rate", "premium"],
        "rows": out,
        "summary": summary,
    }))
}

/// `candleSnapshot` rows as `[open_time_ms, open, high, low, close, volume, trades]`.
pub fn candles(body: &Value) -> Result<Value, &'static str> {
    let rows = body.as_array().ok_or("malformed")?;
    let out: Vec<Value> = rows
        .iter()
        .filter_map(|r| {
            let t = r["t"].as_u64()?;
            Some(json!([
                t,
                text(&r["o"]),
                text(&r["h"]),
                text(&r["l"]),
                text(&r["c"]),
                text(&r["v"]),
                r["n"].as_u64()
            ]))
        })
        .collect();
    Ok(json!({
        "columns": ["open_time_ms", "open", "high", "low", "close", "volume", "trades"],
        "rows": out,
    }))
}

pub use crate::reads::hypercore::InfoFailure;

/// A refusal from the Info endpoint in plain words.
pub fn refusal_words(failure: InfoFailure) -> &'static str {
    match failure {
        InfoFailure::Refused(Some(429)) => {
            "Hyperliquid is busy and asked Orbit to slow down. Try again in a minute."
        }
        // The same request is over the bound again: never "try again".
        InfoFailure::TooLarge => {
            "Hyperliquid's answer is larger than Orbit reads at once, so asking again won't help."
        }
        InfoFailure::Refused(_) => {
            "Hyperliquid's market data couldn't be read just now. Try again shortly."
        }
    }
}

/// A candle read's refusal: an oversize body says what to ask instead.
pub fn candle_words(failure: InfoFailure) -> &'static str {
    match failure {
        InfoFailure::TooLarge => {
            "This window has too many candles for one read. Ask for fewer hours or a wider candle_interval."
        }
        other => refusal_words(other),
    }
}

/// The reads, against `endpoint` (the Info endpoint, or a test stub).
pub mod fetch {
    use super::*;
    use crate::reads::hypercore::public_info;

    /// The same per-request timeout as every other Info client.
    pub fn client() -> Option<reqwest::Client> {
        reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(4))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .ok()
    }

    /// Predicted next funding per coin; `None` when that read failed.
    pub type Predicted = Option<BTreeMap<String, (String, Option<u64>)>>;

    /// `metaAndAssetCtxs`, required; `predictedFundings` alongside it, optional.
    pub async fn current(
        http: &reqwest::Client,
        endpoint: &str,
    ) -> Result<(Vec<Market>, Predicted, u64), InfoFailure> {
        let (ctxs, predicted) = tokio::join!(
            public_info(http, endpoint, json!({"type": "metaAndAssetCtxs"})),
            public_info(http, endpoint, json!({"type": "predictedFundings"})),
        );
        let (body, at) = ctxs?;
        let markets = parse_markets(&body).map_err(|_| InfoFailure::Refused(None))?;
        let predicted = predicted.ok().map(|(b, _)| parse_predicted(&b));
        Ok((markets, predicted, at))
    }

    /// The HIP-3 dexes these asks name (`xyz` in `xyz:NVDA`, or a market reference's `dex`),
    /// each with its index in `perpDexs`; their markets join the default dex's. A dex the
    /// exchange doesn't list is left out (its asks then find nothing).
    pub async fn named_dexes(
        http: &reqwest::Client,
        endpoint: &str,
        asks: &[MarketAsk],
    ) -> Result<Vec<Market>, InfoFailure> {
        let names: std::collections::BTreeSet<String> = asks
            .iter()
            .filter_map(|a| match a {
                MarketAsk::Symbol(s) => s.trim().split_once(':').map(|(d, _)| d.to_owned()),
                MarketAsk::Ref(r) => (!r.dex.is_empty()).then(|| r.dex.clone()),
            })
            .filter(|d| !d.is_empty() && crate::perp_markets::check_dex_name(d).is_ok())
            .collect();
        if names.is_empty() {
            return Ok(vec![]);
        }
        let (dexs, _) = public_info(http, endpoint, json!({"type": "perpDexs"})).await?;
        let mut out = Vec::new();
        for name in names {
            let Some(index) = dexs
                .as_array()
                .and_then(|rows| {
                    rows.iter()
                        .position(|r| r["name"].as_str() == Some(name.as_str()))
                })
                .and_then(|i| u32::try_from(i).ok())
                .filter(|i| *i > 0)
            else {
                continue;
            };
            let (body, _) = public_info(
                http,
                endpoint,
                json!({"type": "metaAndAssetCtxs", "dex": name}),
            )
            .await?;
            out.extend(
                parse_markets_in(&body, &name, index).map_err(|_| InfoFailure::Refused(None))?,
            );
        }
        Ok(out)
    }

    /// One history series, stamped with its own fetch time.
    fn stamped(v: Value, at: u64) -> Value {
        let mut v = v;
        v["fetched_at"] = iso(at);
        v
    }

    pub async fn funding(
        http: &reqwest::Client,
        endpoint: &str,
        coin: &str,
        start: u64,
        end: u64,
    ) -> Result<Value, InfoFailure> {
        let (body, at) = public_info(
            http,
            endpoint,
            json!({"type": "fundingHistory", "coin": coin, "startTime": start, "endTime": end}),
        )
        .await?;
        funding_history(&body, coin)
            .map(|v| stamped(v, at))
            .map_err(|_| InfoFailure::Refused(None))
    }

    pub async fn candles(
        http: &reqwest::Client,
        endpoint: &str,
        coin: &str,
        interval: &str,
        start: u64,
        end: u64,
    ) -> Result<Value, InfoFailure> {
        let (body, at) = public_info(
            http,
            endpoint,
            json!({"type": "candleSnapshot", "req": {"coin": coin, "interval": interval, "startTime": start, "endTime": end}}),
        )
        .await?;
        super::candles(&body)
            .map(|v| stamped(v, at))
            .map_err(|_| InfoFailure::Refused(None))
    }
}

#[cfg(test)]
mod hip3_tests {
    use super::*;

    /// A HIP-3 dex's `metaAndAssetCtxs{dex}`: asset ids carry the dex, and a
    /// market reference resolves only on its own dex.
    #[test]
    fn hip3_markets_carry_their_dex_and_asset_id() {
        let body = json!([
            {"universe": [{"name":"xyz:XYZ100","szDecimals":4,"maxLeverage":30},
                          {"name":"xyz:TSLA","szDecimals":3,"maxLeverage":20},
                          {"name":"xyz:NVDA","szDecimals":3,"maxLeverage":10}]},
            [{"markPx":"1"},{"markPx":"2"},{"markPx":"3"}]
        ]);
        let markets = parse_markets_in(&body, "xyz", 1).unwrap();
        let nvda = &markets[2];
        assert_eq!((nvda.asset_id, nvda.dex.as_str()), (110_002, "xyz"));
        let found = resolve(
            &markets,
            &MarketAsk::Ref(MarketRef {
                environment: "mainnet".into(),
                dex: "xyz".into(),
                asset_id: 110_002,
                name: "xyz:NVDA".into(),
            }),
        )
        .unwrap();
        assert_eq!(found.name, "xyz:NVDA");
        assert!(
            resolve(
                &markets,
                &MarketAsk::Ref(MarketRef {
                    environment: "mainnet".into(),
                    dex: String::new(),
                    asset_id: 110_002,
                    name: "xyz:NVDA".into(),
                }),
            )
            .is_err()
        );
        assert_eq!(
            resolve(&markets, &MarketAsk::Symbol("XYZ:nvda".into()))
                .unwrap()
                .asset_id,
            110_002
        );
        // The default dex keeps its plain indices.
        assert_eq!(parse_markets(&body).unwrap()[2].asset_id, 2);
    }
}
