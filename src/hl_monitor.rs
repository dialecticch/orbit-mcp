//! DIA-3417: notice Hyperliquid orders and fills Orbit did not send.
//!
//! A Hyperliquid agent key can trade the Safe's Hyperliquid account without the Safe module's
//! limits. Orbit places two kinds of orders there:
//! - stop-loss and take-profit orders signed with its Hyperliquid key, whose order ids it records
//!   when the exchange accepts them (`protective-<safe>.json`);
//! - module orders sent by the Safe through CoreWriter, recorded in the execution ledger with their
//!   client order id. Their order ids are read once from Hyperliquid (`orderStatus`); a spot order
//!   without a client id is matched by its coin, side and the moments around its send.
//!
//! Any other order or fill after the monitor started is foreign: placed by the owner by hand, or by
//! someone holding Orbit's key. Orbit can't tell those apart. By default (owner Q7 (a), 11 Dec) it
//! stops using its own Hyperliquid key for that Safe (the owner's own stop switch, `LocalStop`) and
//! raises a blocking `health_check` entry and a Needs you item; only the owner clears it, with a
//! signature ("I placed these"), which also lets Orbit use the key again. An owner who also trades
//! the account by hand can choose, once and signed, "I also trade this account myself" (Q7 (b)):
//! the alert then becomes a notice and nothing stops. Turning that off is one click.
//!
//! The monitor never trades or cancels. It runs in the acting process's poller, once a minute per
//! HyperEVM Safe where Hyperliquid lists one of Orbit's wallets. Reads are Hyperliquid Info reads
//! only (rate-limit weight, no paid RPC): the Safe's agents, its fills since the last check (fills
//! span every dex), its open orders on the default dex and on each HIP-3 dex it has traded on, and
//! one `orderStatus` per module order Orbit sent. A read that fails judges nothing and is said as
//! "can't check", never "clean". An order resting on a dex the account never traded on is seen
//! when it fills.
//!
//! The alert lives in Orbit, not in the watchdog: only Orbit holds the records of what it sent and
//! the stop on its own key. The watchdog may run on another device without either, and its reads
//! count realized losses (Q10), which this does not change.

use alloy::primitives::{Address, U256};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

fn dir(state: &Path) -> PathBuf {
    state.join("hyperliquid")
}

/// Orbit's record of the stop-loss and take-profit orders it placed (`asset` → oid → ms).
pub fn protective_registry(state: &Path, safe: Address) -> PathBuf {
    dir(state).join(format!("protective-{safe:x}.json"))
}

fn watch_path(state: &Path, safe: Address) -> PathBuf {
    dir(state).join(format!("watch-{safe:x}.json"))
}

fn self_trading_path(state: &Path, safe: Address) -> PathBuf {
    dir(state).join(format!("self-trading-{safe:x}.json"))
}

static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Held while the watch record is read, judged and written, by the monitor and by the owner's
/// steps alike, so an answer never lands between a check and its write.
pub fn lock() -> std::sync::MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

static PLACING: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static PLACED_EVER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Held by the stop-loss and take-profit path from its send until its order ids are recorded, so
/// the monitor never judges an order of Orbit's own that the exchange knows before Orbit's record.
pub struct Placing(());

pub fn placing() -> Placing {
    use std::sync::atomic::Ordering;
    PLACED_EVER.fetch_add(1, Ordering::SeqCst);
    PLACING.fetch_add(1, Ordering::SeqCst);
    Placing(())
}

impl Drop for Placing {
    fn drop(&mut self) {
        PLACING.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

#[cfg(feature = "write")]
fn placing_marker() -> (u64, u64) {
    use std::sync::atomic::Ordering;
    (
        PLACING.load(Ordering::SeqCst),
        PLACED_EVER.load(Ordering::SeqCst),
    )
}

/// One order or fill Orbit did not send.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Foreign {
    /// `open_order` | `fill`.
    pub kind: String,
    pub coin: String,
    pub oid: Option<u64>,
    /// A fill's own id.
    pub tid: Option<u64>,
    pub side: Option<String>,
    pub size: Option<String>,
    pub time_ms: u64,
}

impl Foreign {
    fn same(&self, other: &Foreign) -> bool {
        self.kind == other.kind
            && match (self.tid, other.tid) {
                (Some(a), Some(b)) => a == b,
                _ => self.oid == other.oid && self.coin == other.coin,
            }
    }
}

/// What the monitor knows about one Safe.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Watch {
    /// The Safe's name in Orbit's settings.
    pub machine: String,
    /// Orders and fills before this are never judged: the monitor started, or the owner answered.
    pub since_ms: u64,
    /// Fills are read from here.
    pub fills_from_ms: u64,
    pub last_checked_ms: u64,
    /// `clean` | `alert` | `notice` | `waiting` | `cant_check` | `not_registered`.
    pub last_result: String,
    /// HIP-3 dexes the account has traded on, whose open orders are read too.
    pub dexes: BTreeSet<String>,
    /// The account's recent fills were read once to learn `dexes`.
    pub dexes_seeded: bool,
    /// Module orders' ids, by execution key: only an order that matches its send exactly.
    pub module_oids: BTreeMap<String, u64>,
    /// Module sends no order matched (never re-asked): an order with their client id is foreign.
    pub module_unmatched: BTreeSet<String>,
    /// Each module send's block time (ms), by execution key: no order before it is the send's.
    pub send_block_ms: BTreeMap<String, u64>,
    /// The open alert: orders and fills Orbit didn't send. Only the owner clears it.
    pub foreign: Vec<Foreign>,
    /// The alert engaged the stop on Orbit's key (it wasn't on before).
    pub stopped_by_alert: bool,
    /// With "I also trade this account myself": what was seen, shown as a notice.
    pub noticed: Vec<Foreign>,
    /// Hyperliquid lists Orbit's operator (its main key) as an agent of this Safe: a setup from
    /// before the separate key (owner Q6: a health note and a Settings line, never blocking).
    pub operator_is_agent: bool,
}

pub fn load_watch(state: &Path, safe: Address) -> Option<Watch> {
    std::fs::read(watch_path(state, safe))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
}

fn save_watch(state: &Path, safe: Address, w: &Watch) -> Result<(), String> {
    std::fs::create_dir_all(dir(state)).map_err(|e| e.to_string())?;
    crate::perms::write_private(
        &watch_path(state, safe),
        &serde_json::to_vec_pretty(w).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())
}

/// What the owner's answer is bound to: the alert's rows, exactly.
pub fn alert_digest(w: &Watch) -> String {
    format!(
        "{:x}",
        alloy::primitives::keccak256(serde_json::to_vec(&w.foreign).unwrap_or_default())
    )
}

/// Owner Q7 (b): "I also trade this account myself". Set only with the owner's signature;
/// unreadable reads as off (the alert stops Orbit's key).
pub fn self_trading(state: &Path, safe: Address) -> bool {
    std::fs::read(self_trading_path(state, safe))
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .is_some_and(|v| v["on"] == Value::Bool(true))
}

/// Turn "I also trade this account myself" on (with the owner who signed, when known) or off.
pub fn set_self_trading(
    state: &Path,
    safe: Address,
    on: bool,
    signed_by: Option<Address>,
    now_unix: i64,
) -> Result<(), String> {
    match on {
        true => {
            std::fs::create_dir_all(dir(state)).map_err(|e| e.to_string())?;
            crate::perms::write_private(
                &self_trading_path(state, safe),
                &serde_json::to_vec(&serde_json::json!({
                    "on": true,
                    "signed_by": signed_by.map(|a| a.to_checksum(None)),
                    "at_unix": now_unix,
                }))
                .map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())
        }
        false => match std::fs::remove_file(self_trading_path(state, safe)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.to_string()),
        },
    }
}

/// Orbit's stop-loss and take-profit order ids. Unreadable is an error: the monitor then judges
/// nothing rather than calling Orbit's own orders foreign.
pub fn protective_oids(state: &Path, safe: Address) -> Result<BTreeSet<u64>, &'static str> {
    match std::fs::read(protective_registry(state, safe)) {
        Ok(b) => {
            let placed: BTreeMap<u32, BTreeMap<u64, u64>> =
                serde_json::from_slice(&b).map_err(|_| "record_unreadable")?;
            Ok(placed.values().flat_map(|m| m.keys().copied()).collect())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeSet::new()),
        Err(_) => Err("record_unreadable"),
    }
}

/// One Core order Orbit sent through the Safe, from the execution ledger.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleSend {
    pub key: String,
    pub cloid: u128,
    pub asset: u32,
    pub is_buy: bool,
    /// Size and limit price as sent (8-decimal wire).
    pub sz_wire: U256,
    pub limit_px_wire: U256,
    /// The HyperEVM block that carried it.
    pub block: Option<u64>,
    /// When Orbit recorded it.
    pub at_ms: u64,
}

/// The Core orders in these ledger rows (only sends that succeeded on chain reach Hyperliquid).
pub fn module_sends(rows: &[crate::indexer::store::ExecutionRow]) -> Vec<ModuleSend> {
    rows.iter()
        .filter(|r| r.status == "success")
        .filter_map(|r| {
            let v: Value = serde_json::from_str(&r.result_json).ok()?;
            let order = &v["core_order"]["order"];
            let cloid = order["cloid"]
                .as_str()?
                .strip_prefix("0x")
                .and_then(|h| u128::from_str_radix(h, 16).ok())?;
            Some(ModuleSend {
                key: r.idempotency_key.clone(),
                cloid,
                asset: u32::try_from(order["asset"].as_u64()?).ok()?,
                is_buy: order["is_buy"].as_bool()?,
                sz_wire: order["sz_wire"].as_str()?.parse().ok()?,
                limit_px_wire: order["limit_px_wire"].as_str()?.parse().ok()?,
                block: r.block,
                at_ms: u64::try_from(r.ts_unix).ok()?.saturating_mul(1000),
            })
        })
        .collect()
}

/// The coin Hyperliquid's fills name for a spot asset id (`10000 + index`): `PURR/USDC` for the
/// first pair, `@<index>` for the others. `None` for a perp.
pub fn spot_coin(asset: u32) -> Option<String> {
    let index = (10_000..100_000).contains(&asset).then(|| asset - 10_000)?;
    Some(if index == 0 {
        "PURR/USDC".into()
    } else {
        format!("@{index}")
    })
}

#[cfg(feature = "write")]
/// A spot order Orbit sent without a client id (the HYPE buy and sale): what it was, and the block
/// time from which Hyperliquid could have placed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpotSend {
    pub coin: String,
    pub is_buy: bool,
    pub sz_wire: U256,
    pub limit_px_wire: U256,
    pub from_ms: u64,
}

#[cfg(feature = "write")]
/// What Orbit itself sent on this account.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Ours {
    pub oids: BTreeSet<u64>,
    pub spot_sends: Vec<SpotSend>,
}

#[cfg(feature = "write")]
/// A Hyperliquid decimal string on the 8-decimal wire.
fn wire(text: Option<&str>) -> Option<U256> {
    crate::pipeline::core_perp::decimal_wire(text?).ok()
}

#[cfg(feature = "write")]
fn side_is(row: &Value, is_buy: bool) -> bool {
    row["side"].as_str() == Some(if is_buy { "B" } else { "A" })
}

#[cfg(feature = "write")]
/// Whether the order `orderStatus` returned for a send's client id is that send: the same market,
/// side, size and limit price, placed at or after the send's block. Anyone holding the key can
/// reuse a client id, so the id alone never makes an order Orbit's.
pub fn order_matches_send(order: &Value, send: &ModuleSend, coin: &str, block_ms: u64) -> bool {
    order["coin"].as_str() == Some(coin)
        && side_is(order, send.is_buy)
        && wire(order["origSz"].as_str()) == Some(send.sz_wire)
        && wire(order["limitPx"].as_str()) == Some(send.limit_px_wire)
        && order["timestamp"].as_u64().is_some_and(|t| t >= block_ms)
}

#[cfg(feature = "write")]
fn no_client_id(row: &Value) -> bool {
    row["cloid"].as_str().is_none_or(|c| {
        c.strip_prefix("0x")
            .and_then(|h| u128::from_str_radix(h, 16).ok())
            == Some(0)
    })
}

#[cfg(feature = "write")]
/// The one order id each spot send without a client id can claim: its market and side, no client
/// id, placed from its block to the processing delay after it, an open order of exactly its size
/// and price, or fills that add up to no more than its size at its price or better. A send that
/// two order ids fit claims neither: when the match is unclear, the order is foreign.
fn spot_claims(
    orders: &[Value],
    fills: &Value,
    sends: &[SpotSend],
    window_ms: u64,
) -> BTreeSet<u64> {
    let mut claimed = BTreeSet::new();
    for send in sends {
        let within = |t: Option<u64>| {
            t.is_some_and(|t| t >= send.from_ms && t <= send.from_ms.saturating_add(window_ms))
        };
        let fits = |row: &Value| {
            row["coin"].as_str() == Some(send.coin.as_str())
                && side_is(row, send.is_buy)
                && no_client_id(row)
        };
        let mut candidates: BTreeSet<u64> = orders
            .iter()
            .filter(|o| {
                fits(o)
                    && within(o["timestamp"].as_u64())
                    && wire(o["origSz"].as_str()) == Some(send.sz_wire)
                    && wire(o["limitPx"].as_str()) == Some(send.limit_px_wire)
            })
            .filter_map(|o| o["oid"].as_u64())
            .collect();
        let mut by_oid: BTreeMap<u64, Option<U256>> = BTreeMap::new();
        for f in fills.as_array().into_iter().flatten() {
            let Some(oid) = f["oid"].as_u64() else {
                continue;
            };
            let priced = wire(f["px"].as_str()).is_some_and(|px| {
                if send.is_buy {
                    px <= send.limit_px_wire
                } else {
                    px >= send.limit_px_wire
                }
            });
            let ok = fits(f) && within(f["time"].as_u64()) && priced;
            let entry = by_oid.entry(oid).or_insert(Some(U256::ZERO));
            *entry = match (ok, *entry, wire(f["sz"].as_str())) {
                (true, Some(sum), Some(sz)) => sum.checked_add(sz),
                _ => None,
            };
        }
        candidates.extend(
            by_oid
                .into_iter()
                .filter(|(_, sum)| sum.is_some_and(|s| !s.is_zero() && s <= send.sz_wire))
                .map(|(oid, _)| oid),
        );
        candidates.retain(|o| !claimed.contains(o));
        if candidates.len() == 1 {
            claimed.extend(candidates);
        }
    }
    claimed
}

#[cfg(feature = "write")]
fn row_time(row: &Value, key: &str) -> Option<u64> {
    row[key].as_u64()
}

#[cfg(feature = "write")]
/// Open orders and fills since `since_ms` that are not Orbit's. A row whose time can't be read is
/// judged (an unreadable time is not "old"). A liquidation fill is the exchange's, not an order.
pub fn classify(
    orders: &[Value],
    fills: &Value,
    ours: &Ours,
    since_ms: u64,
    window_ms: u64,
) -> Vec<Foreign> {
    let mut out = Vec::new();
    let mut mine = ours.oids.clone();
    mine.extend(spot_claims(orders, fills, &ours.spot_sends, window_ms));
    let mut take = |kind: &str, row: &Value, time_key: &str| {
        let time_ms = row_time(row, time_key);
        if time_ms.is_some_and(|t| t < since_ms)
            || row["oid"].as_u64().is_some_and(|o| mine.contains(&o))
        {
            return;
        }
        out.push(Foreign {
            kind: kind.into(),
            coin: row["coin"].as_str().unwrap_or("?").into(),
            oid: row["oid"].as_u64(),
            tid: (kind == "fill").then(|| row["tid"].as_u64()).flatten(),
            side: row["side"].as_str().map(str::to_string),
            size: row["sz"].as_str().map(str::to_string),
            time_ms: time_ms.unwrap_or(0),
        });
    };
    for row in orders {
        take("open_order", row, "timestamp");
    }
    for row in fills.as_array().into_iter().flatten() {
        if row.get("liquidation").is_some_and(|l| !l.is_null()) {
            continue;
        }
        take("fill", row, "time");
    }
    out
}

/// The HIP-3 dexes named by these rows' coins (`dex:COIN`).
pub fn dexes_in(rows: &Value) -> BTreeSet<String> {
    rows.as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| {
            r["coin"]
                .as_str()?
                .split_once(':')
                .map(|(d, _)| d.to_owned())
        })
        .filter(|d| !d.is_empty() && crate::perp_markets::check_dex_name(d).is_ok())
        .collect()
}

/// The result of one check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Checked {
    /// Nothing Orbit didn't send.
    Clean,
    /// Hyperliquid lists none of Orbit's wallets for this Safe: nothing to watch.
    NotRegistered,
    /// An order of Orbit's own may not be known yet; checked again next time.
    Waiting,
    /// New rows: `stopped` when the alert stopped Orbit's key, otherwise a notice.
    Found { new: usize, stopped: bool },
}

/// Merge what a check found into the record, under [`lock`]. A record the owner answered in the
/// meantime (`since_ms` moved) keeps the answer: the found rows are judged again next time.
pub fn record_found(
    w: &mut Watch,
    found: Vec<Foreign>,
    self_trading: bool,
    stop: &crate::hl_agent::LocalStop,
) -> Checked {
    let new: Vec<Foreign> = found
        .into_iter()
        .filter(|f| !w.foreign.iter().chain(&w.noticed).any(|k| k.same(f)))
        .collect();
    if new.is_empty() {
        if w.last_result != "alert" && w.last_result != "notice" {
            w.last_result = "clean".into();
        }
        return Checked::Clean;
    }
    let count = new.len();
    if self_trading {
        w.noticed.extend(new);
        w.last_result = "notice".into();
        return Checked::Found {
            new: count,
            stopped: false,
        };
    }
    w.foreign.extend(new);
    w.last_result = "alert".into();
    if !stop.engaged() && stop.engage().is_ok() {
        w.stopped_by_alert = true;
    }
    tracing::warn!(
        count,
        "Hyperliquid shows orders or fills Orbit did not send; Orbit stopped using its Hyperliquid key for this Safe"
    );
    Checked::Found {
        new: count,
        stopped: true,
    }
}

/// The owner answered "I placed these" (signed): the alert is cleared, earlier rows are no longer
/// judged, and the stop the alert engaged is lifted. A stop the owner set themselves stays.
pub fn acknowledge(state: &Path, safe: Address, w: &mut Watch, now_ms: u64) -> Result<(), String> {
    if w.stopped_by_alert {
        crate::hl_agent::LocalStop::for_safe(state, safe).release()?;
    }
    w.foreign.clear();
    w.stopped_by_alert = false;
    w.since_ms = now_ms;
    w.fills_from_ms = now_ms;
    w.last_result = "clean".into();
    save_watch(state, safe, w)
}

/// The owner dismissed the notice (one click): its rows are no longer judged. Never touches an
/// open alert.
pub fn dismiss_notice(state: &Path, safe: Address, w: &mut Watch) -> Result<(), String> {
    if let Some(latest) = w.noticed.iter().map(|f| f.time_ms).max() {
        w.since_ms = w.since_ms.max(latest.saturating_add(1));
    }
    w.noticed.clear();
    if w.last_result == "notice" {
        w.last_result = "clean".into();
    }
    save_watch(state, safe, w)
}

/// Write the record (for the owner's steps, under [`lock`]).
pub fn save(state: &Path, safe: Address, w: &Watch) -> Result<(), String> {
    save_watch(state, safe, w)
}

/// Every Safe with an open alert or notice.
pub fn open_alerts(state: &Path) -> Vec<(Address, Watch)> {
    watched(state)
        .into_iter()
        .filter(|(_, w)| !w.foreign.is_empty() || !w.noticed.is_empty())
        .collect()
}

/// Owner-facing words. On the owner page the Safe is "wallet".
pub mod words {
    pub const ALERT_TITLE: &str = "Orders on your Hyperliquid account that Orbit didn't send";
    pub const ALERT_DETAIL: &str = "Orbit has stopped using its Hyperliquid key for this wallet. If you placed them, confirm it and Orbit uses its key again. If you didn't, ask your agent to remove Orbit's key from your Hyperliquid account.";
    pub const NOTICE_DETAIL: &str =
        "You said you also trade this account yourself, so Orbit kept using its key.";
    pub const SELF_TRADING_ON: &str = "You also trade this Hyperliquid account yourself. Orders Orbit didn't send show as a notice, and Orbit keeps using its key.";
    pub const SELF_TRADING_OFF: &str = "If Hyperliquid shows orders Orbit didn't send, Orbit stops using its key until you confirm you placed them.";
    pub const CANT_CHECK: &str =
        "Orbit can't check your Hyperliquid account for orders it didn't send right now.";
}

/// For agents (`health_check`, the signer status).
pub const ALERT_REMEDY: &str = "Ask the owner whether they placed these themselves. If they did, they confirm it with their wallet: on the owner page (I placed these), or here with set_hyperliquid_agent_stopped stopped false and their signature, which also lets Orbit use its key again. If they didn't, prepare_hyperliquid_signer_removal now, and keep the Safe's Hyperliquid balance to what the strategy needs.";

/// The sentence for an alert, for agents.
pub fn sentence(count: usize) -> String {
    format!(
        "Hyperliquid shows {count} order{s} or fill{s} on this Safe's account that Orbit did not send. Orbit stopped using its Hyperliquid key for this Safe until the owner confirms.",
        s = if count == 1 { "" } else { "s" },
    )
}

/// For `health_check`: a `blocking` entry per open alert, and a row per Safe the check has seen.
pub fn health(state: &Path) -> (Vec<Value>, Vec<Value>) {
    let mut blocking = Vec::new();
    let mut rows = Vec::new();
    for (safe, w) in watched(state) {
        if !w.foreign.is_empty() {
            blocking.push(serde_json::json!({
                "what": "hyperliquid_foreign_orders",
                "safe": w.machine,
                "status": "stopped",
                "consequence": sentence(w.foreign.len()),
                "remedy": ALERT_REMEDY,
                "orders_and_fills": w.foreign,
            }));
        }
        let mut row = serde_json::json!({
            "safe": w.machine,
            "check": w.last_result,
            "last_checked_unix": w.last_checked_ms / 1000,
            "self_trading": self_trading(state, safe),
        });
        if w.last_result == "cant_check" {
            row["note"] = CANT_CHECK_NOTE.into();
        }
        if !w.noticed.is_empty() {
            row["notice"] = serde_json::json!({
                "sentence": notice_sentence(w.noticed.len()),
                "orders_and_fills": w.noticed,
            });
        }
        if w.operator_is_agent {
            row["main_key_is_signer"] = crate::hl_key::LEGACY_OPERATOR_NOTE.into();
        }
        rows.push(row);
    }
    (blocking, rows)
}

/// Every Safe's record.
fn watched(state: &Path) -> Vec<(Address, Watch)> {
    let Ok(entries) = std::fs::read_dir(dir(state)) else {
        return Vec::new();
    };
    let mut out: Vec<(Address, Watch)> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let hex = name.strip_prefix("watch-")?.strip_suffix(".json")?;
            let safe: Address = format!("0x{hex}").parse().ok()?;
            Some((safe, load_watch(state, safe)?))
        })
        .collect();
    out.sort_by_key(|(safe, _)| *safe);
    out
}

/// For agents: the last check could not read Hyperliquid.
pub const CANT_CHECK_NOTE: &str = "The last check for orders Orbit didn't send couldn't read Hyperliquid; it runs again by itself.";

/// For agents: what the owner chose to see as a notice.
pub fn notice_sentence(count: usize) -> String {
    format!(
        "Hyperliquid shows {count} order{s} or fill{s} on this Safe's account that Orbit did not send. The owner said they also trade this account, so Orbit kept using its key; this is only a notice.",
        s = if count == 1 { "" } else { "s" },
    )
}

/// The coin Hyperliquid's orders name for `asset`: a spot pair, a default-dex perp from `meta`, or
/// a HIP-3 perp from `perpDexs` and that dex's `meta` (named `dex:COIN`).
#[cfg(feature = "write")]
async fn asset_coin(
    http: &reqwest::Client,
    endpoint: &str,
    asset: u32,
) -> Result<String, &'static str> {
    use serde_json::json;
    if let Some(coin) = spot_coin(asset) {
        return Ok(coin);
    }
    let info = |body: Value| crate::watchdog_hyperliquid::info(http, endpoint, body);
    let (dex_name, index) = match crate::packages::dex_of_asset(asset) {
        Some(0) => (String::new(), asset),
        Some(dex) => {
            let dexs = info(json!({"type": "perpDexs"}))
                .await
                .map_err(|_| "cant_check")?;
            let name = dexs
                .get(dex as usize)
                .and_then(|d| d["name"].as_str())
                .ok_or("cant_check")?
                .to_string();
            (name, (asset - 100_000) % 10_000)
        }
        None => return Err("cant_check"),
    };
    let meta = info(json!({"type": "meta", "dex": dex_name}))
        .await
        .map_err(|_| "cant_check")?;
    let name = meta["universe"]
        .get(index as usize)
        .and_then(|m| m["name"].as_str())
        .ok_or("cant_check")?;
    Ok(if dex_name.is_empty() || name.contains(':') {
        name.to_string()
    } else {
        format!("{dex_name}:{name}")
    })
}

/// One check of one Safe: read what Hyperliquid shows, judge it against what Orbit sent, and on a
/// new finding stop Orbit's key (or note it, with "I also trade this account myself").
#[cfg(feature = "write")]
#[allow(clippy::too_many_arguments)]
pub async fn check<B, F>(
    state: &Path,
    store: &std::sync::Mutex<crate::indexer::store::IndexerStore>,
    machine: &str,
    safe: Address,
    key: Option<Address>,
    operator: Option<Address>,
    now_ms: u64,
    block_ms: B,
) -> Result<Checked, &'static str>
where
    B: Fn(u64) -> F,
    F: std::future::Future<Output = Option<u64>>,
{
    let orbit: Vec<Address> = key.into_iter().chain(operator).collect();
    use serde_json::json;
    let window_s = crate::tools::perp_order::CORE_PROCESSING_DELAY_S;
    let window_ms = u64::try_from(window_s).unwrap_or_default() * 1000;
    let Some(mut w) = load_watch(state, safe) else {
        // The monitor starts now: nothing before it is judged.
        let _l = lock();
        if load_watch(state, safe).is_none() {
            save_watch(
                state,
                safe,
                &Watch {
                    machine: machine.into(),
                    since_ms: now_ms,
                    fills_from_ms: now_ms,
                    last_checked_ms: now_ms,
                    last_result: "clean".into(),
                    ..Watch::default()
                },
            )
            .map_err(|_| "record_unwritable")?;
        }
        return Ok(Checked::Clean);
    };
    let started = w.since_ms;
    let marker = placing_marker();
    if marker.0 > 0 {
        return Ok(Checked::Waiting);
    }
    let agents = crate::reads::hypercore::extra_agents(safe)
        .await
        .map_err(|_| "cant_check")?
        .0;
    let operator_is_agent = crate::hl_key::operator_is_agent(operator, &agents);
    if !agents.iter().any(|a| orbit.contains(&a.address)) {
        let _l = lock();
        let mut now = load_watch(state, safe).unwrap_or(w);
        now.operator_is_agent = operator_is_agent;
        // Not Orbit's account to watch yet: nothing before a registration is judged.
        if now.foreign.is_empty() {
            now.since_ms = now_ms;
            now.fills_from_ms = now_ms;
        }
        now.last_checked_ms = now_ms;
        now.last_result = "not_registered".into();
        save_watch(state, safe, &now).map_err(|_| "record_unwritable")?;
        return Ok(Checked::NotRegistered);
    }
    let http = crate::watchdog_hyperliquid::http()?;
    let endpoint = crate::reads::hypercore::info_url();
    let user = format!("{safe:#x}");
    let earliest_ms = w.since_ms.min(w.fills_from_ms);
    let rows = store
        .lock()
        .map_err(|_| "record_unreadable")?
        .executions(
            Some(machine),
            i64::try_from(earliest_ms / 1000).unwrap_or(i64::MAX) - window_s,
            u32::MAX,
        )
        .map_err(|_| "record_unreadable")?;
    let sends = module_sends(&rows);
    let mut ours = Ours::default();
    let mut pending = false;
    let mut coins: BTreeMap<u32, String> = BTreeMap::new();
    for send in &sends {
        if w.module_oids.contains_key(&send.key) || w.module_unmatched.contains(&send.key) {
            continue;
        }
        // No order before the send's own block is the send's: its time, read once per send. A
        // send whose block isn't recorded matches nothing.
        let Some(block) = send.block else {
            continue;
        };
        let from_ms = match w.send_block_ms.get(&send.key) {
            Some(t) => *t,
            None => {
                let t = block_ms(block).await.ok_or("cant_check")?;
                w.send_block_ms.insert(send.key.clone(), t);
                t
            }
        };
        if send.cloid == 0 {
            if let Some(coin) = spot_coin(send.asset) {
                ours.spot_sends.push(SpotSend {
                    coin,
                    is_buy: send.is_buy,
                    sz_wire: send.sz_wire,
                    limit_px_wire: send.limit_px_wire,
                    from_ms,
                });
            }
            continue;
        }
        let status = crate::watchdog_hyperliquid::info(
            &http,
            &endpoint,
            json!({"type":"orderStatus","user":user,"oid":format!("{:#034x}", send.cloid)}),
        )
        .await
        .map_err(|_| "cant_check")?;
        let order = &status["order"]["order"];
        if order["oid"].as_u64().is_none() {
            // Not known yet: a send within the processing delay is waited for; after it, the
            // send matched nothing.
            if now_ms.saturating_sub(from_ms) <= window_ms {
                pending = true;
            } else {
                w.module_unmatched.insert(send.key.clone());
            }
            continue;
        }
        let coin = match coins.get(&send.asset) {
            Some(c) => c.clone(),
            None => {
                let c = asset_coin(&http, &endpoint, send.asset).await?;
                coins.insert(send.asset, c.clone());
                c
            }
        };
        match order["oid"].as_u64() {
            Some(oid) if order_matches_send(order, send, &coin, from_ms) => {
                w.module_oids.insert(send.key.clone(), oid);
            }
            _ => {
                w.module_unmatched.insert(send.key.clone());
            }
        }
    }
    let fills = crate::watchdog_hyperliquid::info(
        &http,
        &endpoint,
        json!({"type":"userFillsByTime","user":user,"startTime":w.fills_from_ms}),
    )
    .await
    .map_err(|_| "cant_check")?;
    w.dexes.extend(dexes_in(&fills));
    if !w.dexes_seeded {
        let recent = crate::watchdog_hyperliquid::info(
            &http,
            &endpoint,
            json!({"type":"userFills","user":user}),
        )
        .await
        .map_err(|_| "cant_check")?;
        w.dexes.extend(dexes_in(&recent));
        w.dexes_seeded = true;
    }
    let mut orders = Vec::new();
    for dex in std::iter::once("").chain(w.dexes.iter().map(String::as_str)) {
        let body = if dex.is_empty() {
            json!({"type":"frontendOpenOrders","user":user})
        } else {
            json!({"type":"frontendOpenOrders","user":user,"dex":dex})
        };
        let rows = crate::watchdog_hyperliquid::info(&http, &endpoint, body)
            .await
            .map_err(|_| "cant_check")?;
        orders.extend(rows.as_array().ok_or("cant_check")?.iter().cloned());
    }
    // An order of Orbit's own placed while reading is judged next time, with its record.
    if placing_marker() != marker {
        return Ok(Checked::Waiting);
    }
    ours.oids = protective_oids(state, safe)?;
    ours.oids.extend(w.module_oids.values().copied());
    let found = classify(&orders, &fills, &ours, w.since_ms, window_ms);
    let latest_fill = fills
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| f["time"].as_u64())
        .max();
    let _l = lock();
    let mut now = load_watch(state, safe).unwrap_or_else(|| w.clone());
    if now.since_ms != started {
        // The owner answered while this check read: judged again next time.
        return Ok(Checked::Waiting);
    }
    now.machine = machine.into();
    now.operator_is_agent = operator_is_agent;
    now.dexes = w.dexes.clone();
    now.dexes_seeded = w.dexes_seeded;
    let keys: BTreeSet<&String> = sends.iter().map(|s| &s.key).collect();
    now.module_oids = w
        .module_oids
        .iter()
        .filter(|(k, _)| keys.contains(k))
        .map(|(k, v)| (k.clone(), *v))
        .collect();
    now.module_unmatched = w
        .module_unmatched
        .iter()
        .filter(|k| keys.contains(k))
        .cloned()
        .collect();
    now.send_block_ms = w
        .send_block_ms
        .iter()
        .filter(|(k, _)| keys.contains(k))
        .map(|(k, v)| (k.clone(), *v))
        .collect();
    now.last_checked_ms = now_ms;
    if pending && !found.is_empty() {
        now.last_result = "waiting".into();
        save_watch(state, safe, &now).map_err(|_| "record_unwritable")?;
        return Ok(Checked::Waiting);
    }
    let result = record_found(
        &mut now,
        found,
        self_trading(state, safe),
        &crate::hl_agent::LocalStop::for_safe(state, safe),
    );
    if let Some(t) = latest_fill {
        now.fills_from_ms = now.fills_from_ms.max(t);
    }
    save_watch(state, safe, &now).map_err(|_| "record_unwritable")?;
    Ok(result)
}

/// Note a check that couldn't read, so the status says "can't check" rather than an old "clean".
pub fn record_cant_check(state: &Path, safe: Address, now_ms: u64) {
    let _l = lock();
    if let Some(mut w) = load_watch(state, safe) {
        w.last_checked_ms = now_ms;
        if w.last_result != "alert" && w.last_result != "notice" {
            w.last_result = "cant_check".into();
        }
        let _ = save_watch(state, safe, &w);
    }
}

#[cfg(all(test, feature = "write"))]
mod tests {
    use super::*;
    use serde_json::json;

    /// 0.5 at 30 on the 8-decimal wire.
    fn spot_send() -> SpotSend {
        SpotSend {
            coin: "@107".into(),
            is_buy: true,
            sz_wire: U256::from(50_000_000u64),
            limit_px_wire: U256::from(3_000_000_000u64),
            from_ms: 5_000,
        }
    }

    fn ours() -> Ours {
        Ours {
            oids: [7, 8].into(),
            spot_sends: vec![spot_send()],
        }
    }

    /// Orbit's order ids are its own; anything before the start is not judged; a HIP-3 dex's rows
    /// are judged like the default dex's; a liquidation is the exchange's.
    #[test]
    fn only_orders_and_fills_orbit_did_not_send_after_the_start_are_foreign() {
        let orders = vec![
            json!({"coin": "BTC", "oid": 7, "side": "A", "sz": "0.1", "timestamp": 2000}),
            json!({"coin": "xyz:XYZ100", "oid": 8, "cloid": "0x434c4f4944000000000000000000a1", "side": "B", "sz": "1", "timestamp": 2000}),
            json!({"coin": "ETH", "oid": 9, "side": "B", "sz": "5", "timestamp": 2000}),
            json!({"coin": "xyz:XYZ100", "oid": 19, "side": "B", "sz": "5", "timestamp": 2000}),
            json!({"coin": "ETH", "oid": 10, "side": "B", "sz": "5", "timestamp": 500}),
        ];
        let fills = json!([
            {"coin": "SOL", "oid": 11, "tid": 1, "side": "B", "sz": "100", "time": 3000},
            {"coin": "BTC", "oid": 7, "tid": 2, "side": "A", "sz": "0.1", "time": 3000},
            {"coin": "SOL", "oid": 12, "tid": 3, "side": "B", "sz": "1", "time": 999},
            {"coin": "SOL", "oid": 13, "tid": 4, "side": "A", "sz": "1", "time": 3000, "liquidation": {"method": "market"}}
        ]);
        let found = classify(&orders, &fills, &ours(), 1000, 60_000);
        let ids: Vec<(String, Option<u64>)> =
            found.iter().map(|f| (f.kind.clone(), f.oid)).collect();
        assert_eq!(
            ids,
            vec![
                ("open_order".into(), Some(9)),
                ("open_order".into(), Some(19)),
                ("fill".into(), Some(11))
            ]
        );
    }

    /// A client id alone never makes an order Orbit's: the template's ids repeat, and anyone
    /// holding the key can reuse one. Only the order id Hyperliquid gave Orbit's own order counts.
    #[test]
    fn a_client_id_alone_is_never_proof() {
        let orders = vec![
            json!({"coin": "ETH", "oid": 99, "cloid": "0x434C4F49440000000000000000000010", "side": "B", "sz": "1", "timestamp": 2000}),
        ];
        assert_eq!(
            classify(&orders, &json!([]), &ours(), 1000, 60_000).len(),
            1
        );
    }

    /// A spot order Orbit sent without a client id is one order id of its coin and side, placed from
    /// its block to the processing delay after, at its price or better, adding up to no more than
    /// its size. Anything else is foreign.
    #[test]
    fn a_spot_send_without_a_client_id_claims_one_exact_order() {
        let fill = |coin: &str, side: &str, time: u64, sz: &str, px: &str| json!([{"coin": coin, "oid": 50, "tid": 9, "side": side, "sz": sz, "px": px, "time": time}]);
        let none = |f: Value| classify(&[], &f, &ours(), 1000, 60_000).is_empty();
        assert!(none(fill("@107", "B", 6_000, "0.5", "29.9")));
        assert!(!none(fill("@107", "A", 6_000, "0.5", "29.9")), "other side");
        assert!(!none(fill("@108", "B", 6_000, "0.5", "29.9")), "other coin");
        assert!(
            !none(fill("@107", "B", 4_000, "0.5", "29.9")),
            "before the block"
        );
        assert!(
            !none(fill("@107", "B", 70_000, "0.5", "29.9")),
            "after the delay"
        );
        assert!(
            !none(fill("@107", "B", 6_000, "0.6", "29.9")),
            "larger than sent"
        );
        assert!(
            !none(fill("@107", "B", 6_000, "0.5", "30.1")),
            "worse than its limit"
        );
        // Fills of one order add up: over the size sent, the order is foreign.
        let two = json!([
            {"coin": "@107", "oid": 50, "tid": 1, "side": "B", "sz": "0.3", "px": "29", "time": 6_000},
            {"coin": "@107", "oid": 50, "tid": 2, "side": "B", "sz": "0.3", "px": "29", "time": 6_001}
        ]);
        assert_eq!(classify(&[], &two, &ours(), 1000, 60_000).len(), 2);
        assert_eq!(spot_coin(10_107).as_deref(), Some("@107"));
        assert_eq!(spot_coin(10_000).as_deref(), Some("PURR/USDC"));
        assert_eq!(spot_coin(3), None);
    }

    /// Two orders that both fit one send without a client id: the match is unclear, so neither is
    /// Orbit's.
    #[test]
    fn two_orders_fitting_one_send_are_both_foreign() {
        let fills = json!([
            {"coin": "@107", "oid": 50, "tid": 1, "side": "B", "sz": "0.5", "px": "29", "time": 6_000},
            {"coin": "@107", "oid": 51, "tid": 2, "side": "B", "sz": "0.5", "px": "29", "time": 6_000}
        ]);
        assert_eq!(classify(&[], &fills, &ours(), 1000, 60_000).len(), 2);
    }

    fn sent() -> ModuleSend {
        ModuleSend {
            key: "k".into(),
            cloid: 0x10,
            asset: 3,
            is_buy: true,
            sz_wire: U256::from(10_000_000u64),
            limit_px_wire: U256::from(300_000_000_000u64),
            block: Some(1),
            at_ms: 9_000,
        }
    }

    /// A client id anyone holding the key can reuse: the order `orderStatus` returns for it is
    /// Orbit's only when it is the send itself.
    #[test]
    fn a_reused_client_id_on_another_order_still_alerts() {
        let order = |coin: &str, side: &str, sz: &str, px: &str, t: u64| json!({"coin": coin, "side": side, "origSz": sz, "limitPx": px, "timestamp": t, "oid": 70, "cloid": "0x00000000000000000000000000000010"});
        let m = |o: Value| order_matches_send(&o, &sent(), "BTC", 5_000);
        assert!(m(order("BTC", "B", "0.1", "3000", 5_000)));
        assert!(m(order("BTC", "B", "0.10", "3000.0", 6_000)));
        assert!(!m(order("BTC", "B", "0.2", "3000", 6_000)), "size");
        assert!(!m(order("BTC", "B", "0.1", "3001", 6_000)), "price");
        assert!(!m(order("BTC", "A", "0.1", "3000", 6_000)), "side");
        assert!(!m(order("ETH", "B", "0.1", "3000", 6_000)), "market");
        assert!(
            !m(order("BTC", "B", "0.1", "3000", 4_999)),
            "before the block"
        );
        assert!(
            !m(json!({"coin": "BTC", "side": "B", "origSz": "0.1", "limitPx": "3000"})),
            "no time"
        );
        // Matched or not, a second order with the same client id has its own order id: foreign.
        let orders = vec![
            json!({"coin": "BTC", "oid": 7, "cloid": "0x00000000000000000000000000000010", "side": "B", "origSz": "0.1", "timestamp": 6_000}),
            json!({"coin": "BTC", "oid": 71, "cloid": "0x00000000000000000000000000000010", "side": "B", "origSz": "0.1", "timestamp": 6_000}),
        ];
        let found = classify(&orders, &json!([]), &ours(), 1000, 60_000);
        assert_eq!(
            found.iter().map(|f| f.oid).collect::<Vec<_>>(),
            vec![Some(71)]
        );
    }

    #[test]
    fn an_order_with_no_readable_time_is_judged() {
        let orders = vec![json!({"coin": "BTC", "oid": 99, "side": "B", "sz": "1"})];
        assert_eq!(
            classify(&orders, &json!([]), &Ours::default(), 1000, 60_000).len(),
            1
        );
    }

    #[test]
    fn an_unreadable_record_reports_nothing_rather_than_guessing() {
        let d = tempfile::tempdir().unwrap();
        let safe = Address::repeat_byte(1);
        std::fs::create_dir_all(d.path().join("hyperliquid")).unwrap();
        std::fs::write(protective_registry(d.path(), safe), b"{not json").unwrap();
        assert_eq!(protective_oids(d.path(), safe), Err("record_unreadable"));
        assert_eq!(
            protective_oids(d.path(), Address::repeat_byte(2)),
            Ok(BTreeSet::new())
        );
    }

    fn row(kind: &str, oid: u64) -> Foreign {
        Foreign {
            kind: kind.into(),
            coin: "BTC".into(),
            oid: Some(oid),
            tid: (kind == "fill").then_some(oid),
            side: None,
            size: None,
            time_ms: 2000 + oid,
        }
    }

    /// Default (Q7 a): a finding stops Orbit's key and stays until the owner answers; the answer
    /// lifts only the stop the alert engaged. Seen rows are not counted twice.
    #[test]
    fn an_alert_stops_the_key_and_stays_until_the_owner_answers() {
        let d = tempfile::tempdir().unwrap();
        let safe = Address::repeat_byte(2);
        let stop = crate::hl_agent::LocalStop::for_safe(d.path(), safe);
        let mut w = Watch {
            since_ms: 1,
            ..Watch::default()
        };
        assert_eq!(
            record_found(&mut w, vec![row("fill", 1)], false, &stop),
            Checked::Found {
                new: 1,
                stopped: true
            }
        );
        assert!(stop.engaged() && w.stopped_by_alert);
        assert_eq!(
            record_found(&mut w, vec![row("fill", 1)], false, &stop),
            Checked::Clean
        );
        assert_eq!(w.foreign.len(), 1, "seen rows aren't added twice");
        assert_eq!(w.last_result, "alert");
        save_watch(d.path(), safe, &w).unwrap();
        assert_eq!(open_alerts(d.path()).len(), 1);
        acknowledge(d.path(), safe, &mut w, 10).unwrap();
        assert!(!stop.engaged(), "the alert's own stop is lifted");
        assert!(open_alerts(d.path()).is_empty());
        assert_eq!(load_watch(d.path(), safe).unwrap().since_ms, 10);

        // A stop the owner set before the alert stays after the answer.
        stop.engage().unwrap();
        record_found(&mut w, vec![row("open_order", 3)], false, &stop);
        assert!(!w.stopped_by_alert);
        acknowledge(d.path(), safe, &mut w, 20).unwrap();
        assert!(stop.engaged(), "the owner's own stop stays");
    }

    /// Q7 (b): with "I also trade this account myself" a finding is a notice; nothing stops, and a
    /// dismissal (one click) never clears an alert.
    #[test]
    fn self_trading_turns_the_alert_into_a_notice() {
        let d = tempfile::tempdir().unwrap();
        let safe = Address::repeat_byte(3);
        let stop = crate::hl_agent::LocalStop::for_safe(d.path(), safe);
        assert!(!self_trading(d.path(), safe));
        set_self_trading(d.path(), safe, true, Some(Address::repeat_byte(9)), 1).unwrap();
        assert!(self_trading(d.path(), safe));
        let mut w = Watch::default();
        assert_eq!(
            record_found(&mut w, vec![row("open_order", 4)], true, &stop),
            Checked::Found {
                new: 1,
                stopped: false
            }
        );
        assert!(!stop.engaged());
        assert_eq!(w.noticed.len(), 1);
        // An earlier alert stays through a dismissal.
        w.foreign.push(row("fill", 5));
        dismiss_notice(d.path(), safe, &mut w).unwrap();
        assert!(w.noticed.is_empty());
        assert_eq!(w.foreign.len(), 1);
        assert_eq!(w.since_ms, 2004 + 1, "the noticed rows aren't judged again");
        set_self_trading(d.path(), safe, false, None, 2).unwrap();
        assert!(!self_trading(d.path(), safe));
        set_self_trading(d.path(), safe, false, None, 3).unwrap();
    }

    /// The owner's answer is bound to the rows they saw.
    #[test]
    fn the_answer_is_bound_to_the_rows_seen() {
        let mut w = Watch {
            foreign: vec![row("fill", 1)],
            ..Watch::default()
        };
        let before = alert_digest(&w);
        w.foreign.push(row("fill", 2));
        assert_ne!(before, alert_digest(&w));
    }

    #[test]
    fn module_sends_come_from_successful_core_orders_only() {
        let r = |key: &str, status: &str, result: Value| crate::indexer::store::ExecutionRow {
            idempotency_key: key.into(),
            machine: "m".into(),
            initiator: "agent".into(),
            sim_receipt_id: String::new(),
            tx_hash: None,
            status: status.into(),
            gas_used: None,
            block: None,
            decoded_events_json: "[]".into(),
            result_json: result.to_string(),
            ts_unix: 100,
            policy_json: None,
        };
        let order = json!({"core_order": {"order": {"cloid": "0x00000000000000000000000000000011", "asset": 3, "is_buy": true, "sz_wire": "10000000", "limit_px_wire": "300000000000"}}});
        let sends = module_sends(&[
            r("a", "success", order.clone()),
            r("b", "reverted", order),
            r("c", "success", json!({"status": "success"})),
        ]);
        assert_eq!(
            sends,
            vec![ModuleSend {
                key: "a".into(),
                cloid: 0x11,
                asset: 3,
                is_buy: true,
                sz_wire: U256::from(10_000_000u64),
                limit_px_wire: U256::from(300_000_000_000u64),
                block: None,
                at_ms: 100_000
            }]
        );
    }

    #[test]
    fn dexes_come_from_hip3_coins() {
        let rows = json!([{"coin": "xyz:XYZ100"}, {"coin": "BTC"}, {"coin": "@107"}]);
        assert_eq!(dexes_in(&rows), ["xyz".to_string()].into());
    }

    #[test]
    fn the_owner_words_are_plain() {
        for text in [
            words::ALERT_TITLE,
            words::ALERT_DETAIL,
            words::NOTICE_DETAIL,
            words::SELF_TRADING_ON,
            words::SELF_TRADING_OFF,
            words::CANT_CHECK,
        ] {
            assert!(!text.contains('_'), "{text}");
            assert!(
                !text
                    .split(|c: char| !c.is_alphanumeric())
                    .any(|w| w == "Safe"),
                "the page says wallet: {text}"
            );
        }
    }

    /// health_check: an open alert blocks; a notice, "can't check" and the main-key note are rows.
    #[test]
    fn health_blocks_on_an_alert_only() {
        let d = tempfile::tempdir().unwrap();
        let a = Address::repeat_byte(1);
        let b = Address::repeat_byte(2);
        let row = Foreign {
            kind: "fill".into(),
            coin: "BTC".into(),
            oid: Some(1),
            tid: Some(2),
            side: None,
            size: None,
            time_ms: 1,
        };
        save(
            d.path(),
            a,
            &Watch {
                machine: "alpha".into(),
                foreign: vec![row.clone()],
                last_result: "alert".into(),
                ..Watch::default()
            },
        )
        .unwrap();
        save(
            d.path(),
            b,
            &Watch {
                machine: "beta".into(),
                noticed: vec![row],
                last_result: "notice".into(),
                operator_is_agent: true,
                ..Watch::default()
            },
        )
        .unwrap();
        let (blocking, rows) = health(d.path());
        assert_eq!(blocking.len(), 1);
        assert_eq!(blocking[0]["what"], "hyperliquid_foreign_orders");
        assert_eq!(blocking[0]["safe"], "alpha");
        assert_eq!(rows.len(), 2);
        assert!(rows[1]["notice"]["sentence"].as_str().is_some());
        assert!(rows[1]["main_key_is_signer"].as_str().is_some());
        assert_eq!(open_alerts(d.path()).len(), 2);
    }
}
