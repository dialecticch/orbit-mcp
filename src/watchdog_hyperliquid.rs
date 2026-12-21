//! The watchdog's view of a HyperEVM Safe's Hyperliquid account (DIA-4131).
//!
//! The Safe's own address is its Hyperliquid account. Fills and funding have
//! no `dex` parameter and span every dex (HIP-3 coins are named `dex:COIN`).
//! Positions are read on the default dex and on each HIP-3 dex the account has
//! traded on, because a HIP-3 dex margins on its own and its positions are only
//! in its own `clearinghouseState{dex}`; a listed dex left unread is said in the
//! status ([`read_account`]).
//!
//! What counts as a loss is realized only: a perp fill whose
//! `closedPnl - fee` is below zero (closed-trade loss and fees paid, a
//! liquidation included) and a negative funding payment. Profits never
//! offset. Unrealized loss is reported only, never counted.
//!
//! Realized losses count toward the owner's window loss limit and pause the
//! module the same way as on-chain losses (owner decision, 11 Dec), when the
//! Safe keeps its accounts in HyperEVM USDC or the oracle's US-dollar reference
//! (address(0), Orbit's setup default; USDC counted as dollars)
//! ([`breaker_observations`]). Each
//! counts once: by fill or funding id, after the saved cursors.
//!
//! Reads are Hyperliquid Info reads (rate-limit weight, no paid RPC) at most
//! once a minute per Safe, the account snapshot once every five minutes, and
//! one HyperEVM precompile call with each snapshot. A read that fails is said
//! as "can't check", never a zero and never a trip.
use alloy::primitives::{Address, U256};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// The network whose Safes have a Hyperliquid account.
pub const CHAIN_ID: u64 = 999;

/// Fills and funding are read at most this often per Safe (seconds).
pub const READ_EVERY_S: i64 = 60;

/// Positions on every dex, and the precompile cross-check, at most this
/// often per Safe (seconds): one paid HyperEVM call each time.
pub const ACCOUNT_EVERY_S: i64 = 300;

/// HyperEVM USDC. Hyperliquid losses map one to one into the Safe's
/// accounting currency when it is this token, or the oracle's US-dollar reference
/// ([`counted_decimals`]).
pub const HYPEREVM_USDC: Address =
    alloy::primitives::address!("b88339cb7199b77e23db6e890353e22632ba630f");
/// That token's decimals (native USDC).
const HYPEREVM_USDC_DECIMALS: u32 = 6;

/// Hyperliquid's own page sizes: a full page means more may follow.
const FILLS_PAGE: usize = 2000;
const FUNDING_PAGE: usize = 500;
/// Pages read per check at most; the rest is read on the next check.
const PAGES_PER_READ: usize = 3;

/// Amounts are kept with Hyperliquid's USDC precision (8 decimals).
const E8: u32 = 8;

/// Said when a read fails.
pub const CANT_CHECK: &str = "Orbit can't check your Hyperliquid account right now.";
/// Said when the precompile and the Info API disagree about open positions.
pub const SOURCES_DISAGREE: &str = "Hyperliquid's two sources disagree about your open positions; Orbit checks again in a few minutes.";

/// One realized loss on the Hyperliquid account.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Loss {
    pub ts_unix: i64,
    /// `hl:tid:<tid>` for a fill, `hl:funding:<time>:<coin>` for funding.
    pub ref_id: String,
    /// `hl_fill`, `hl_liquidation` or `hl_funding`.
    pub kind: String,
    pub coin: String,
    /// The loss, positive, at 8 decimals of its quote token.
    pub amount_e8: U256,
    /// The quote is USDC (the default dex, or a HIP-3 dex margined in USDC,
    /// with any fee in USDC too). Otherwise it is reported and never counted.
    pub in_usdc: bool,
}

/// One open perp position, as read for the status and the trip evidence.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Position {
    /// `""` is the default dex.
    pub dex: String,
    pub coin: String,
    pub size: String,
    pub unrealized_pnl: String,
}

/// One armed stop or take-profit (a resting trigger order).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArmedStop {
    pub dex: String,
    pub coin: String,
    pub order_type: String,
    pub trigger_px: String,
}

/// What the watchdog keeps per Safe between checks (in its checkpoint).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Watch {
    /// Next fills read starts here (ms, inclusive); `None` before the first.
    #[serde(default)]
    pub fills_from_ms: Option<u64>,
    /// Fill ids already taken at exactly `fills_from_ms`.
    #[serde(default)]
    pub fills_seen: Vec<String>,
    #[serde(default)]
    pub funding_from_ms: Option<u64>,
    #[serde(default)]
    pub funding_seen: Vec<String>,
    /// Realized losses still inside the loss window.
    #[serde(default)]
    pub losses: Vec<Loss>,
    /// When fills and funding were last tried, and last read in full (unix).
    #[serde(default)]
    pub last_try_unix: Option<i64>,
    #[serde(default)]
    pub last_read_unix: Option<i64>,
    /// The last read failed.
    #[serde(default)]
    pub unreadable: bool,
    /// When the account snapshot was last tried, and last read (unix).
    #[serde(default)]
    pub account_try_unix: Option<i64>,
    #[serde(default)]
    pub account_read_unix: Option<i64>,
    /// The last snapshot failed.
    #[serde(default)]
    pub account_unreadable: bool,
    #[serde(default)]
    pub positions: Vec<Position>,
    /// Unrealized loss on USDC-margined dexes (8 decimals), reported only.
    #[serde(default)]
    pub unrealized_loss_e8: U256,
    /// Positions on a dex not margined in USDC are down too (not added up).
    #[serde(default)]
    pub unrealized_other: bool,
    /// The precompile and the Info API disagree on whether the default dex
    /// holds positions.
    #[serde(default)]
    pub sources_disagree: bool,
    /// The HIP-3 dexes this account has traded on (from its own fills, funding
    /// and positions). Only these are read for positions; see [`read_account`].
    #[serde(default)]
    pub dexes_used: BTreeSet<String>,
    /// The account's recent fills were read once to learn `dexes_used`.
    #[serde(default)]
    pub dexes_seeded: bool,
    /// HIP-3 dexes the exchange lists that the last snapshot did not read.
    #[serde(default)]
    pub dexes_not_checked: u32,
}

/// The Hyperliquid part of one Safe's watchdog status, in plain words.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    /// When fills and funding were last read in full (unix).
    #[serde(default)]
    pub checked_unix: Option<i64>,
    pub readable: bool,
    /// Realized loss in the current loss window, in USDC; `None` when there
    /// is none or it isn't all in USDC.
    #[serde(default)]
    pub realized_loss_usdc: Option<String>,
    /// Whether those losses count toward the loss limit.
    pub counted: bool,
    /// Unrealized loss on open positions in USDC, shown only.
    #[serde(default)]
    pub unrealized_loss_usdc: Option<String>,
    #[serde(default)]
    pub positions: Vec<Position>,
    /// HIP-3 dexes the exchange lists that the last snapshot did not read.
    #[serde(default)]
    pub dexes_not_checked: u32,
    /// The owner's words for all of the above.
    pub note: String,
}

/// Whether a read last tried at `last` is due at `now`.
pub fn due(last: Option<i64>, now: i64, every_s: i64) -> bool {
    last.is_none_or(|t| now < t || now - t >= every_s)
}

/// Parse one of Hyperliquid's decimal strings into (negative, magnitude at 8
/// decimals). Digits past the 8th round the magnitude up. Anything else is
/// unreadable, never zero.
pub fn parse_e8(s: &str) -> Option<(bool, U256)> {
    let s = s.trim();
    let (neg, digits) = match s.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    };
    let (whole, frac) = digits.split_once('.').unwrap_or((digits, ""));
    if whole.is_empty() && frac.is_empty()
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || !frac.bytes().all(|b| b.is_ascii_digit())
        || whole.len() > 30
    {
        return None;
    }
    let (kept, rest) = frac.split_at(frac.len().min(E8 as usize));
    let mut v = U256::from_str_radix(if whole.is_empty() { "0" } else { whole }, 10).ok()?;
    v *= U256::from(10u64).pow(U256::from(E8));
    let pad = format!("{kept:0<8}");
    v += U256::from_str_radix(&pad, 10).ok()?;
    if rest.bytes().any(|b| b != b'0') {
        v += U256::from(1u8);
    }
    Some((neg && !v.is_zero(), v))
}

/// An 8-decimal amount as plain text ("12.5", "0.01").
pub fn e8_text(v: U256) -> String {
    let unit = U256::from(10u64).pow(U256::from(E8));
    let whole = v / unit;
    let frac = format!("{:08}", (v % unit).to::<u64>());
    let frac = frac.trim_end_matches('0');
    if frac.is_empty() {
        whole.to_string()
    } else {
        format!("{whole}.{frac}")
    }
}

/// The HIP-3 dex a coin is on (`""` for the default dex); `None` for spot.
fn dex_of(coin: &str) -> Option<&str> {
    if coin.starts_with('@') || coin.contains('/') {
        return None;
    }
    Some(coin.split_once(':').map_or("", |(dex, _)| dex))
}

/// The realized losses in one `userFillsByTime` page, after the cursor
/// (`from_ms`, ids in `seen` already taken). `usdc_dex` says whether a HIP-3
/// dex is margined in USDC; a dex it doesn't know yet is returned for its
/// margin token to be read first. A row that can't be read fails the page.
pub fn fills_losses(
    rows: &[Value],
    from_ms: u64,
    seen: &[String],
    usdc_dex: &BTreeMap<String, bool>,
) -> Result<(Vec<Loss>, BTreeSet<String>), &'static str> {
    let mut out = Vec::new();
    let mut unknown = BTreeSet::new();
    for row in rows {
        let time = row["time"].as_u64().ok_or("fill time unreadable")?;
        let tid = row["tid"].as_u64().ok_or("fill id unreadable")?;
        let id = format!("hl:tid:{tid}");
        if time < from_ms || (time == from_ms && seen.contains(&id)) {
            continue;
        }
        let coin = row["coin"].as_str().ok_or("fill coin unreadable")?;
        let Some(dex) = dex_of(coin) else { continue };
        let (pnl_neg, pnl) = row["closedPnl"]
            .as_str()
            .and_then(parse_e8)
            .ok_or("fill closedPnl unreadable")?;
        let (fee_neg, fee) = row["fee"]
            .as_str()
            .and_then(parse_e8)
            .ok_or("fill fee unreadable")?;
        // closedPnl - fee, as a signed sum of magnitudes.
        let (gain, loss) = match (pnl_neg, fee_neg) {
            (false, false) => (pnl, fee),
            (true, false) => (U256::ZERO, pnl + fee),
            (false, true) => (pnl + fee, U256::ZERO),
            (true, true) => (fee, pnl),
        };
        if loss <= gain {
            continue;
        }
        let usdc_quote = if dex.is_empty() {
            Some(true)
        } else {
            usdc_dex.get(dex).copied()
        };
        let Some(usdc_quote) = usdc_quote else {
            unknown.insert(dex.to_owned());
            continue;
        };
        let fee_in_usdc = row["feeToken"].as_str().is_none_or(|t| t == "USDC");
        let liquidation = row.get("liquidation").is_some_and(|l| !l.is_null())
            || row["dir"].as_str().is_some_and(|d| d.contains("Liquidat"));
        out.push(Loss {
            ts_unix: i64::try_from(time / 1000).map_err(|_| "fill time unreadable")?,
            ref_id: id,
            kind: if liquidation {
                "hl_liquidation"
            } else {
                "hl_fill"
            }
            .into(),
            coin: coin.to_owned(),
            amount_e8: loss - gain,
            in_usdc: usdc_quote && fee_in_usdc,
        });
    }
    Ok((out, unknown))
}

/// The losses in one `userFunding` page: each negative payment.
pub fn funding_losses(
    rows: &[Value],
    from_ms: u64,
    seen: &[String],
    usdc_dex: &BTreeMap<String, bool>,
) -> Result<(Vec<Loss>, BTreeSet<String>), &'static str> {
    let mut out = Vec::new();
    let mut unknown = BTreeSet::new();
    for row in rows {
        let time = row["time"].as_u64().ok_or("funding time unreadable")?;
        let delta = &row["delta"];
        let coin = delta["coin"].as_str().ok_or("funding coin unreadable")?;
        let id = funding_id(time, coin);
        if time < from_ms || (time == from_ms && seen.contains(&id)) {
            continue;
        }
        let (neg, amount) = delta["usdc"]
            .as_str()
            .and_then(parse_e8)
            .ok_or("funding amount unreadable")?;
        if !neg {
            continue;
        }
        let dex = dex_of(coin).unwrap_or_default();
        let usdc_quote = if dex.is_empty() {
            Some(true)
        } else {
            usdc_dex.get(dex).copied()
        };
        let Some(in_usdc) = usdc_quote else {
            unknown.insert(dex.to_owned());
            continue;
        };
        out.push(Loss {
            ts_unix: i64::try_from(time / 1000).map_err(|_| "funding time unreadable")?,
            ref_id: id,
            kind: "hl_funding".into(),
            coin: coin.to_owned(),
            amount_e8: amount,
            in_usdc,
        });
    }
    Ok((out, unknown))
}

fn funding_id(time: u64, coin: &str) -> String {
    format!("hl:funding:{time}:{coin}")
}

/// The newest time in a page and the ids at that time.
fn advance(
    rows: &[Value],
    from_ms: u64,
    seen: &[String],
    id: impl Fn(&Value) -> Option<String>,
) -> (u64, Vec<String>) {
    let newest = rows
        .iter()
        .filter_map(|r| r["time"].as_u64())
        .max()
        .unwrap_or(from_ms)
        .max(from_ms);
    let mut ids: Vec<String> = if newest == from_ms {
        seen.to_vec()
    } else {
        Vec::new()
    };
    for r in rows.iter().filter(|r| r["time"].as_u64() == Some(newest)) {
        if let Some(i) = id(r)
            && !ids.contains(&i)
        {
            ids.push(i);
        }
    }
    (newest, ids)
}

/// Whether each HIP-3 dex is margined in USDC, read once per process from its
/// `meta{dex}` (`collateralToken` 0 is USDC). A dex's margin token is set when
/// it is deployed.
static USDC_DEX: std::sync::LazyLock<std::sync::Mutex<BTreeMap<String, bool>>> =
    std::sync::LazyLock::new(Default::default);

pub(crate) fn http() -> Result<reqwest::Client, &'static str> {
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(4))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "client unavailable")
}

pub(crate) async fn info(
    http: &reqwest::Client,
    endpoint: &str,
    body: Value,
) -> Result<Value, &'static str> {
    crate::reads::hypercore::public_info(http, endpoint, body)
        .await
        .map(|(v, _)| v)
        .map_err(|e| match e {
            crate::reads::hypercore::InfoFailure::Refused(Some(429)) => "busy",
            _ => "unanswered",
        })
}

async fn learn_dexes(
    http: &reqwest::Client,
    endpoint: &str,
    dexes: &BTreeSet<String>,
) -> Result<BTreeMap<String, bool>, &'static str> {
    for dex in dexes {
        let known = USDC_DEX.lock().is_ok_and(|m| m.contains_key(dex));
        if known {
            continue;
        }
        let meta = info(http, endpoint, json!({"type":"meta","dex":dex})).await?;
        let usdc = meta["collateralToken"]
            .as_u64()
            .ok_or("dex margin token unreadable")?
            == 0;
        if let Ok(mut m) = USDC_DEX.lock() {
            m.insert(dex.clone(), usdc);
        }
    }
    Ok(USDC_DEX.lock().map(|m| m.clone()).unwrap_or_default())
}

/// A page parser: [`fills_losses`] or [`funding_losses`].
type Parse = fn(
    &[Value],
    u64,
    &[String],
    &BTreeMap<String, bool>,
) -> Result<(Vec<Loss>, BTreeSet<String>), &'static str>;

async fn read_stream(
    http: &reqwest::Client,
    endpoint: &str,
    kind: &str,
    safe: Address,
    from: &mut u64,
    seen: &mut Vec<String>,
    page: usize,
    parse: Parse,
    id: fn(&Value) -> Option<String>,
    coin: fn(&Value) -> Option<&str>,
    dexes: &mut BTreeSet<String>,
) -> Result<Vec<Loss>, &'static str> {
    let mut found = Vec::new();
    for _ in 0..PAGES_PER_READ {
        let body = info(
            http,
            endpoint,
            json!({"type":kind,"user":format!("{safe:#x}"),"startTime":*from}),
        )
        .await?;
        let rows = body.as_array().ok_or("answer unreadable")?;
        dexes.extend(hip3_dexes(rows, coin));
        let usdc = USDC_DEX.lock().map(|m| m.clone()).unwrap_or_default();
        let (_, unknown) = parse(rows, *from, seen, &usdc)?;
        let usdc = if unknown.is_empty() {
            usdc
        } else {
            learn_dexes(http, endpoint, &unknown).await?
        };
        let (losses, unknown) = parse(rows, *from, seen, &usdc)?;
        if !unknown.is_empty() {
            return Err("dex margin token unreadable");
        }
        found.extend(losses);
        let before = *from;
        let (newest, ids) = advance(rows, *from, seen, id);
        *from = newest;
        *seen = ids;
        if rows.len() < page || newest == before {
            break;
        }
    }
    Ok(found)
}

/// The HIP-3 dexes named by the coins of `rows`.
fn hip3_dexes(rows: &[Value], coin: fn(&Value) -> Option<&str>) -> BTreeSet<String> {
    rows.iter()
        .filter_map(coin)
        .filter_map(dex_of)
        .filter(|d| !d.is_empty())
        .map(str::to_owned)
        .collect()
}

/// What one check of fills and funding found.
#[derive(Debug, Default)]
pub struct Found {
    /// The new losses, already kept in the watch.
    pub new_losses: Vec<Loss>,
    /// This check failed after the previous one read.
    pub became_unreadable: bool,
}

/// Read new fills and funding since the cursors. All or nothing: a failed
/// read leaves the cursors and losses as they were and marks the account
/// unreadable. The first check of a Safe starts from `now_ms`, and keeps that
/// start when it fails, so the next one also reads what happened in between.
pub async fn read_losses(w: &mut Watch, safe: Address, endpoint: &str, now_ms: u64) -> Found {
    let now = i64::try_from(now_ms / 1000).unwrap_or(i64::MAX);
    w.last_try_unix = Some(now);
    let was_unreadable = w.unreadable;
    w.fills_from_ms.get_or_insert(now_ms);
    w.funding_from_ms.get_or_insert(now_ms);
    let mut staged = w.clone();
    let result: Result<Vec<Loss>, &'static str> = async {
        let http = http()?;
        let mut from = staged.fills_from_ms.unwrap_or(now_ms);
        let mut seen = std::mem::take(&mut staged.fills_seen);
        let mut found = read_stream(
            &http,
            endpoint,
            "userFillsByTime",
            safe,
            &mut from,
            &mut seen,
            FILLS_PAGE,
            fills_losses,
            |r| r["tid"].as_u64().map(|t| format!("hl:tid:{t}")),
            |r| r["coin"].as_str(),
            &mut staged.dexes_used,
        )
        .await?;
        staged.fills_from_ms = Some(from);
        staged.fills_seen = seen;
        let mut from = staged.funding_from_ms.unwrap_or(now_ms);
        let mut seen = std::mem::take(&mut staged.funding_seen);
        found.extend(
            read_stream(
                &http,
                endpoint,
                "userFunding",
                safe,
                &mut from,
                &mut seen,
                FUNDING_PAGE,
                funding_losses,
                |r| {
                    Some(funding_id(
                        r["time"].as_u64()?,
                        r["delta"]["coin"].as_str()?,
                    ))
                },
                |r| r["delta"]["coin"].as_str(),
                &mut staged.dexes_used,
            )
            .await?,
        );
        staged.funding_from_ms = Some(from);
        staged.funding_seen = seen;
        Ok(found)
    }
    .await;
    match result {
        Ok(found) => {
            let fresh: Vec<Loss> = found
                .into_iter()
                .filter(|l| !staged.losses.iter().any(|k| k.ref_id == l.ref_id))
                .collect();
            staged.losses.extend(fresh.iter().cloned());
            staged.last_read_unix = Some(now);
            staged.unreadable = false;
            *w = staged;
            Found {
                new_losses: fresh,
                became_unreadable: false,
            }
        }
        Err(why) => {
            tracing::info!(%why, "Hyperliquid account read failed; the next check reads again");
            w.unreadable = true;
            Found {
                new_losses: Vec::new(),
                became_unreadable: !was_unreadable,
            }
        }
    }
}

/// Positions on the default dex and on the HIP-3 dexes this account has
/// traded on, compared on the default dex with the precompile's answer
/// (`precompile_holds`: `None` when that call failed, which is no
/// disagreement). Returns whether the sources newly disagree. A failed read
/// keeps the last snapshot and marks it unreadable.
///
/// The HIP-3 dexes read are capped at the ones the account itself is known to
/// use: its recent fills (read once), and every fill, funding payment and
/// position since. Every fill is read each minute, so a first trade on another
/// dex adds it to the next snapshot. A dex the exchange lists beyond those is
/// not read, and counted in `dexes_not_checked` for the status, never left out
/// silently.
pub async fn read_account(
    w: &mut Watch,
    safe: Address,
    endpoint: &str,
    now: i64,
    precompile_holds: Option<bool>,
) -> bool {
    w.account_try_unix = Some(now);
    let mut used = w.dexes_used.clone();
    used.extend(
        w.positions
            .iter()
            .filter(|p| !p.dex.is_empty())
            .map(|p| p.dex.clone()),
    );
    let seeded = w.dexes_seeded;
    let result: Result<(Vec<Position>, U256, bool, u32), &'static str> = async {
        let http = http()?;
        if !seeded {
            let fills = info(
                &http,
                endpoint,
                json!({"type":"userFills","user":format!("{safe:#x}")}),
            )
            .await?;
            let rows = fills.as_array().ok_or("fills unreadable")?;
            used.extend(hip3_dexes(rows, |r| r["coin"].as_str()));
        }
        let (names, not_checked) = dexes_to_read(endpoint, &http, &used).await?;
        let mut positions = Vec::new();
        let mut down = U256::ZERO;
        let mut other_down = false;
        let mut usdc = USDC_DEX.lock().map(|m| m.clone()).unwrap_or_default();
        for dex in &names {
            let body = if dex.is_empty() {
                json!({"type":"clearinghouseState","user":format!("{safe:#x}")})
            } else {
                json!({"type":"clearinghouseState","user":format!("{safe:#x}"),"dex":dex})
            };
            let state = info(&http, endpoint, body).await?;
            let rows = state["assetPositions"]
                .as_array()
                .ok_or("positions unreadable")?;
            for row in rows {
                let p = &row["position"];
                let coin = p["coin"].as_str().ok_or("position unreadable")?;
                let size = p["szi"].as_str().ok_or("position unreadable")?;
                let pnl = p["unrealizedPnl"].as_str().ok_or("position unreadable")?;
                let (neg, v) = parse_e8(pnl).ok_or("position unreadable")?;
                if neg {
                    if !dex.is_empty() && !usdc.contains_key(dex) {
                        usdc = learn_dexes(&http, endpoint, &BTreeSet::from([dex.clone()])).await?;
                    }
                    if dex.is_empty() || usdc.get(dex) == Some(&true) {
                        down += v;
                    } else {
                        other_down = true;
                    }
                }
                positions.push(Position {
                    dex: dex.clone(),
                    coin: coin.to_owned(),
                    size: size.to_owned(),
                    unrealized_pnl: pnl.to_owned(),
                });
            }
        }
        Ok((positions, down, other_down, not_checked))
    }
    .await;
    match result {
        Ok((positions, down, other_down, not_checked)) => {
            let info_holds = positions.iter().any(|p| p.dex.is_empty());
            let disagree = precompile_holds.is_some_and(|holds| holds != info_holds);
            let newly = disagree && !w.sources_disagree;
            w.dexes_used = used;
            w.dexes_seeded = true;
            w.dexes_not_checked = not_checked;
            w.positions = positions;
            w.unrealized_loss_e8 = down;
            w.unrealized_other = other_down;
            w.sources_disagree = disagree;
            w.account_read_unix = Some(now);
            w.account_unreadable = false;
            newly
        }
        Err(why) => {
            tracing::info!(%why, "Hyperliquid positions read failed; the next check reads again");
            w.account_unreadable = true;
            false
        }
    }
}

/// The dexes one snapshot reads: the default dex, then each HIP-3 dex the
/// exchange lists (`perpDexs`) that is in `used`, in the exchange's order.
/// Also how many listed HIP-3 dexes are left unread.
async fn dexes_to_read(
    endpoint: &str,
    http: &reqwest::Client,
    used: &BTreeSet<String>,
) -> Result<(Vec<String>, u32), &'static str> {
    let dexes = info(http, endpoint, json!({"type":"perpDexs"})).await?;
    let rows = dexes
        .as_array()
        .filter(|d| !d.is_empty() && d[0].is_null())
        .ok_or("dex list unreadable")?;
    let listed: Vec<&str> = rows
        .iter()
        .skip(1)
        .map(|r| r["name"].as_str().ok_or("dex list unreadable"))
        .collect::<Result<_, _>>()?;
    Ok(select_dexes(&listed, used))
}

/// [`dexes_to_read`]'s choice, pure.
pub fn select_dexes(listed: &[&str], used: &BTreeSet<String>) -> (Vec<String>, u32) {
    let mut names = vec![String::new()];
    let mut skipped = 0u32;
    for name in listed.iter().filter(|n| !n.is_empty()) {
        if used.contains(*name) && !names.iter().any(|n| n == name) {
            names.push((*name).to_owned());
        } else if !used.contains(*name) {
            skipped = skipped.saturating_add(1);
        }
    }
    (names, skipped)
}

/// The reads due this cycle ran out of time: said as "can't check", never as
/// a loss and never as clean, with everything read before left as it was.
/// Returns whether the account newly reads as unreadable.
pub fn timed_out(w: &mut Watch, now: i64, reads_due: bool, account_due: bool) -> bool {
    let mut newly = false;
    if reads_due {
        w.last_try_unix = Some(now);
        newly = !w.unreadable;
        w.unreadable = true;
    }
    if account_due {
        w.account_try_unix = Some(now);
        w.account_unreadable = true;
    }
    newly
}

/// Whether the precompile (`accountMarginSummary` on the default dex, at the
/// latest block) says the account holds positions. `None` when the call fails.
pub async fn precompile_holds<P: alloy::providers::Provider>(
    provider: &P,
    safe: Address,
) -> Option<bool> {
    let request = alloy::rpc::types::TransactionRequest::default()
        .to(crate::reads::hypercore_margin::MARGIN_SUMMARY)
        .input(crate::reads::hypercore_margin::summary_input(0, safe).into());
    let raw = provider.call(request).await.ok()?;
    let amounts = crate::reads::hypercore_margin::decode(&raw).ok()?;
    Some(amounts.gross_position_notional > 0)
}

/// The armed stops and take-profits on the dexes `positions` are on, read
/// now for a trip's evidence. `None` when a read fails.
pub async fn armed_stops(
    safe: Address,
    endpoint: &str,
    positions: &[Position],
) -> Option<Vec<ArmedStop>> {
    let http = http().ok()?;
    let dexes: BTreeSet<&str> = positions.iter().map(|p| p.dex.as_str()).collect();
    let mut out = Vec::new();
    for dex in dexes {
        let body = if dex.is_empty() {
            json!({"type":"frontendOpenOrders","user":format!("{safe:#x}")})
        } else {
            json!({"type":"frontendOpenOrders","user":format!("{safe:#x}"),"dex":dex})
        };
        let rows = info(&http, endpoint, body).await.ok()?;
        for r in rows.as_array()? {
            if r["isTrigger"].as_bool() != Some(true) {
                continue;
            }
            out.push(ArmedStop {
                dex: dex.to_owned(),
                coin: r["coin"].as_str()?.to_owned(),
                order_type: r["orderType"].as_str().unwrap_or_default().to_owned(),
                trigger_px: r["triggerPx"].as_str().unwrap_or_default().to_owned(),
            });
        }
    }
    Some(out)
}

/// Drop losses older than the loss window (with the same minute of slack the
/// on-chain observations keep).
pub fn retain_window(w: &mut Watch, now: i64, window_s: i64) {
    w.losses.retain(|l| l.ts_unix > now - window_s - 60);
}

/// The decimals a USDC-quoted loss is counted in, for an accounting currency that counts it: HyperEVM
/// USDC (one to one), or the oracle's US-dollar reference, address(0) (USDC taken as one dollar, the
/// same assumption the reference makes; owner decision Q10). Any other currency: `None` (shown and
/// alerted only; no conversion is invented).
pub fn counted_decimals(acct_ccy: Address) -> Option<u32> {
    if acct_ccy == HYPEREVM_USDC {
        Some(HYPEREVM_USDC_DECIMALS)
    } else if acct_ccy.is_zero() {
        Some(u32::from(crate::portfolio::ORACLE_REFERENCE_DECIMALS))
    } else {
        None
    }
}

/// 8 decimals to `decimals` raw units, rounded up (a loss is never counted smaller than it is).
#[cfg(feature = "write")]
fn raw_in(e8: U256, decimals: u32) -> U256 {
    if decimals >= E8 {
        e8 * U256::from(10u64).pow(U256::from(decimals - E8))
    } else {
        e8.div_ceil(U256::from(10u64).pow(U256::from(E8 - decimals)))
    }
}

/// The losses as breaker observations: when the Safe's accounting currency counts them
/// ([`counted_decimals`]), every loss quoted in USDC, one to one in its raw units; never a strike
/// (no per-action allowance), so they add up toward the owner's window loss limit with the on-chain
/// ones and nothing else. Another accounting currency: none (alert only).
#[cfg(feature = "write")]
pub fn breaker_observations(
    w: &Watch,
    acct_ccy: Address,
) -> Vec<crate::policy::bleed::Observation> {
    let Some(decimals) = counted_decimals(acct_ccy) else {
        return Vec::new();
    };
    w.losses
        .iter()
        .filter(|l| l.in_usdc)
        .map(|l| crate::policy::bleed::Observation {
            ts_unix: l.ts_unix,
            ref_id: l.ref_id.clone(),
            kind: l.kind.clone(),
            realized_loss_raw: raw_in(l.amount_e8, decimals),
            max_allowed_loss_raw: U256::ZERO,
        })
        .collect()
}

/// Realized loss in the window: the USDC total, and whether any loss there
/// is quoted in something else.
pub fn window_loss(w: &Watch, now: i64, window_s: i64) -> (U256, bool) {
    let mut total = U256::ZERO;
    let mut other = false;
    for l in w.losses.iter().filter(|l| l.ts_unix > now - window_s) {
        if l.in_usdc {
            total += l.amount_e8;
        } else {
            other = true;
        }
    }
    (total, other)
}

/// What the owner is told about the account: one plain sentence per fact.
pub fn status(w: &Watch, acct_ccy: Address, now: i64, window_s: i64) -> Status {
    let (total, other) = window_loss(w, now, window_s);
    let counted = counted_decimals(acct_ccy).is_some();
    let mut words: Vec<String> = Vec::new();
    if w.unreadable {
        words.push(CANT_CHECK.into());
    }
    if !total.is_zero() || other {
        let amount = if total.is_zero() {
            "Your Hyperliquid account has realized losses in the current loss window".to_owned()
        } else {
            format!(
                "Your Hyperliquid account lost {} USDC in the current loss window",
                e8_text(total)
            )
        };
        let how = if counted {
            "They count toward your loss limit, like losses on your Safe."
        } else {
            "Your Safe keeps its accounts in another currency, so they are shown here and not counted toward your loss limit."
        };
        let more = if other && !total.is_zero() {
            " Some losses are on markets not settled in USDC and are not added up."
        } else {
            ""
        };
        words.push(format!("{amount}.{more} {how}"));
    }
    if !w.unrealized_loss_e8.is_zero() {
        words.push(format!(
            "Open positions are down {} USDC right now. This is shown only and never counted.",
            e8_text(w.unrealized_loss_e8)
        ));
    }
    if w.account_unreadable {
        words.push("Orbit can't read your open Hyperliquid positions right now.".into());
    }
    if w.dexes_not_checked > 0 && !w.account_unreadable {
        words.push(not_checked_words(w.dexes_not_checked));
    }
    if w.sources_disagree {
        words.push(SOURCES_DISAGREE.into());
    }
    if words.is_empty() && w.last_read_unix.is_some() {
        words.push("No Hyperliquid losses in the current loss window.".into());
    }
    Status {
        checked_unix: w.last_read_unix,
        readable: !w.unreadable,
        realized_loss_usdc: (!total.is_zero()).then(|| e8_text(total)),
        counted,
        unrealized_loss_usdc: (!w.unrealized_loss_e8.is_zero())
            .then(|| e8_text(w.unrealized_loss_e8)),
        positions: w.positions.clone(),
        dexes_not_checked: w.dexes_not_checked,
        note: words.join(" "),
    }
}

/// The sentence for HIP-3 dexes a snapshot did not read.
pub fn not_checked_words(n: u32) -> String {
    let markets = if n == 1 { "market" } else { "markets" };
    format!(
        "Orbit didn't check positions on {n} other Hyperliquid perp {markets}, where this account hasn't traded."
    )
}

/// The webhook line for new losses found in one check.
pub fn loss_alert(new: &[Loss], w: &Watch, acct_ccy: Address, now: i64, window_s: i64) -> String {
    let usdc: U256 = new
        .iter()
        .filter(|l| l.in_usdc)
        .fold(U256::ZERO, |a, l| a + l.amount_e8);
    let head = if usdc.is_zero() {
        "New realized losses on your Hyperliquid account.".to_owned()
    } else {
        format!(
            "New realized losses on your Hyperliquid account: {} USDC.",
            e8_text(usdc)
        )
    };
    format!("{head} {}", status(w, acct_ccy, now, window_s).note)
}

#[cfg(test)]
#[path = "watchdog_hyperliquid_tests.rs"]
mod tests;
