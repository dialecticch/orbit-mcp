//! DIA-3417: notice Hyperliquid orders and fills Orbit did not send.
//!
//! A Hyperliquid agent key can trade the Safe's Hyperliquid account without the Safe module's
//! limits. Orbit places two kinds of orders there:
//! - stop-loss and take-profit orders signed with its Hyperliquid key, whose order ids it records
//!   when the exchange accepts them (`protective-<safe>.json`);
//! - module orders sent by the Safe through CoreWriter, recorded in the execution ledger with what
//!   they sent (client order id, market, side, size, limit price). An order is a send's when it
//!   was placed in the window after the send's block with exactly that, as its open row shows, or
//!   its fills inside that window, or (for a fill that came later, of an order no check saw open)
//!   the order's own record (`orderStatus`, read once). A client id alone is never proof. A send
//!   whose outcome isn't known yet claims provisionally until its row settles. A send that was
//!   given up without an answer claims nothing while it can still arrive: one order exactly like
//!   its own is set aside, neither Orbit's nor foreign, until the send is settled. Mined after
//!   all, it claims against its block like any send ([`late_sends`]).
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
//! one `orderStatus` per late fill of one of Orbit's sends that no check saw open. A read that
//! fails judges nothing and is said as "can't check", never "clean"; a failed `orderStatus` sets
//! aside only that order's fills (not Orbit's, not judged), named in the status after repeated
//! failures. Open orders are read on each HIP-3 dex the account traded on or Orbit sent to.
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
    /// The order's limit price or the fill's price (M3). Absent in records written before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price: Option<String>,
    pub time_ms: u64,
}

impl Foreign {
    /// M3: one row as the owner reads it: market, side, size, price and time. Every field from
    /// Hyperliquid goes through the shared sanitizer (`owner_text`): the market is a plain name;
    /// a size or price that isn't a plain decimal makes the row unreadable (`None`), never shown.
    pub fn line(&self) -> Option<String> {
        use crate::owner_text::{signed_decimal, signed_name};
        let number = |v: &Option<String>| match v {
            None => Some("?".to_string()),
            Some(raw) => signed_decimal(raw),
        };
        let (size, price) = (number(&self.size)?, number(&self.price)?);
        let side = match self.side.as_deref() {
            Some("B") => "buy",
            Some("A") => "sell",
            _ => "?",
        };
        let time = chrono::DateTime::from_timestamp_millis(self.time_ms as i64)
            .filter(|_| self.time_ms != 0)
            .map(|d| d.format("%-d %b %H:%M UTC").to_string())
            .unwrap_or_else(|| "time unknown".into());
        let filled = if self.kind == "fill" { ", filled" } else { "" };
        Some(format!(
            "{} {side} {size} at {price}, {time}{filled}",
            signed_name(&self.coin),
        ))
    }

    /// [`Self::line`], or the fixed words for a row that can't be read.
    pub fn line_or_unreadable(&self) -> String {
        self.line().unwrap_or_else(|| UNREADABLE_ROW.to_string())
    }
}

/// A row whose size or price isn't a plain number: never shown as itself.
pub const UNREADABLE_ROW: &str = "An order Orbit can't read; your Hyperliquid account shows it";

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
    /// Each module send's block time (ms), by execution key: no order before it is the send's.
    pub send_block_ms: BTreeMap<String, u64>,
    /// The coin Hyperliquid names each asset by (read once).
    pub coins: BTreeMap<u32, String>,
    /// Rows the owner answered ("I placed these", or "Got it" on a notice): never judged again.
    /// Watermarks only move past what someone judged.
    pub answered: Vec<Foreign>,
    /// The open alert: orders and fills Orbit didn't send. Only the owner clears it.
    pub foreign: Vec<Foreign>,
    /// The alert engaged the stop on Orbit's key (it wasn't on before).
    pub stopped_by_alert: bool,
    /// With "I also trade this account myself": what was seen, shown as a notice.
    pub noticed: Vec<Foreign>,
    /// Hyperliquid lists Orbit's operator (its main key) as an agent of this Safe: a setup from
    /// before the separate key (owner Q6: a health note and a Settings line, never blocking).
    pub operator_is_agent: bool,
    /// Rows from inside the processing window, held for a later check, with how many checks have
    /// seen each one unclaimed. Older rows are judged at once; a held row is judged once it has
    /// waited [`HOLD_CHECKS`] more checks (review H1).
    pub held: Vec<Held>,
    /// The order ids Orbit's own sends placed (claimed once, by the send's key): later fills of
    /// these orders are Orbit's, however late they come (review M4).
    pub claimed: BTreeMap<u64, Claimed>,
    /// Orbit's own sends the last check couldn't resolve (block or market unreadable): they claim
    /// nothing (review M7). An order exactly like one of them waits first ([`unread_claims`]).
    pub unresolved_sends: Vec<String>,
    /// When reading a confirmed send's block time or market first failed, by its key. Kept while it
    /// can't be read, so nothing starts the wait again; and after a longer wait, so that its order
    /// can still leave the alert.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub unread_since_ms: BTreeMap<String, u64>,
    /// Checks in a row that waited because Orbit was placing an order (review R1).
    pub placing_waits: u32,
    /// When the checks started failing to read Hyperliquid, while they still do (review R2).
    pub cant_check_since_ms: u64,
    /// (b) Late fills of an unclaimed send's client id whose order's own record (`orderStatus`)
    /// couldn't be read yet, by order id: neither Orbit's nor judged until it is read.
    pub proving: BTreeMap<u64, Proving>,
    /// Orders exactly like one of a send that can still arrive, by order id: neither Orbit's nor
    /// foreign until that send is settled ([`set_aside`]).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub undecided: BTreeMap<u64, Undecided>,
}

/// An order that waits for the send it may belong to.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Undecided {
    /// The send's execution key.
    pub send: String,
    pub since_ms: u64,
    /// The order's fills as Hyperliquid listed them, judged once the send is settled: by then
    /// Hyperliquid isn't asked for them again.
    pub fills: Vec<Value>,
    /// Its rows, for the status.
    pub rows: Vec<Foreign>,
}

/// An order that waits longer than this is named in the status (ms).
pub const UNDECIDED_SHOWN_MS: u64 = 10 * 60 * 1000;

/// How long an order exactly like a confirmed send's waits while that send's block time or market
/// can't be read (ms). Then it is judged as any other.
pub const UNREAD_WAITS_MS: u64 = 30 * 60 * 1000;

/// A confirmed send is recorded after its receipt, which Orbit waits up to two minutes for: no
/// order placed longer than this before the record is the send's (ms).
pub const RECORDED_AFTER_MS: u64 = 150 * 1000;

/// Review R1: wait for an order Orbit is placing at most [`HOLD_CHECKS`] checks in a row; the
/// next check judges everything as it is. `true`: this check waits.
pub fn wait_for_placing(w: &mut Watch) -> bool {
    if w.placing_waits >= HOLD_CHECKS {
        return false;
    }
    w.placing_waits += 1;
    true
}

/// Review R2: how long a check may keep failing before it is a blocking health item (ms).
pub const CANT_CHECK_BLOCKING_MS: u64 = 30 * 60 * 1000;

/// A row from inside the processing window, waiting (review H1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Held {
    pub row: Foreign,
    /// Checks that saw it unclaimed.
    pub checks: u32,
}

/// An order id one of Orbit's sends placed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claimed {
    /// The send's execution key.
    pub send: String,
    pub at_ms: u64,
    /// Review N1: what the send placed. The order stays Orbit's only while it still is exactly
    /// this; its fills only up to this size at this price or better.
    #[serde(default)]
    pub coin: String,
    #[serde(default)]
    pub is_buy: bool,
    /// On the 8-decimal wire, as decimal text.
    #[serde(default)]
    pub sz_wire: String,
    #[serde(default)]
    pub limit_px_wire: String,
    /// The fills counted as Orbit's (fill id -> size on the wire, as decimal text).
    #[serde(default)]
    pub filled: BTreeMap<u64, String>,
    /// R1: claimed by a send whose outcome wasn't known yet. Confirmed against its block once the
    /// send settles success; dropped, and the rows it counted judged, if it settles otherwise.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub provisional: bool,
    /// R1: still provisional past [`PROVISIONAL_HORIZON_MS`]: its rows are neither Orbit's nor
    /// judged, and are shown as not judged.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stale: bool,
    /// When the claimed order was placed (its record's `timestamp`, else its first fill).
    #[serde(default)]
    pub placed_ms: u64,
    /// R1: the fills a provisional claim counted, judged if it is dropped.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub counted: Vec<Foreign>,
}

/// (b) A late fill of an unclaimed send's client id, waiting for the order's own record.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proving {
    /// The send's execution key.
    pub send: String,
    /// The order's fills as Hyperliquid listed them.
    pub fills: Vec<Value>,
    /// Reads of the order's record that failed in a row.
    pub fails: u32,
}

impl Claimed {
    /// A claim for the order `send` placed, at `at_ms`.
    #[cfg(feature = "write")]
    pub fn of(send: &SendClaim, at_ms: u64) -> Self {
        Self {
            send: send.key.clone(),
            at_ms,
            coin: send.coin.clone(),
            is_buy: send.is_buy,
            sz_wire: send.sz_wire.to_string(),
            limit_px_wire: send.limit_px_wire.to_string(),
            filled: BTreeMap::new(),
            provisional: send.provisional,
            ..Self::default()
        }
    }
}

/// A row from inside the processing window waits at most this many more checks unclaimed, then
/// it is judged as any row is.
pub const HOLD_CHECKS: u32 = 2;

/// Claimed order ids are kept this long (ms): a resting order Orbit placed may fill much later.
pub const CLAIM_KEPT_MS: u64 = 30 * 24 * 3600 * 1000;

pub fn load_watch(state: &Path, safe: Address) -> Option<Watch> {
    read_watch(state, safe).ok().flatten()
}

/// The record, telling a missing one (`Ok(None)`) from one that can't be read (`Err`: review
/// LOW 11, never started over: its open rows would be lost).
pub fn read_watch(state: &Path, safe: Address) -> Result<Option<Watch>, &'static str> {
    match std::fs::read(watch_path(state, safe)) {
        Ok(b) => serde_json::from_slice(&b)
            .map(Some)
            .map_err(|_| "record_unreadable"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err("record_unreadable"),
    }
}

/// Whether Orbit's Hyperliquid key must not sign for `safe` because of this check: an open alert
/// (even if its stop couldn't be written, review LOW 10) or a record that can't be read (LOW 11).
/// The signing paths ask this together with the owner's stop (`LocalStop`).
pub fn holds_key(state: &Path, safe: Address) -> bool {
    match read_watch(state, safe) {
        Ok(Some(w)) => !w.foreign.is_empty(),
        Ok(None) => false,
        Err(_) => true,
    }
}

/// A fills answer that isn't a list is not "no fills": the check can't run (review LOW 9).
pub fn fills_list(fills: &Value) -> Result<&Vec<Value>, &'static str> {
    fills.as_array().ok_or("cant_check")
}

/// Whether Orbit's Hyperliquid key may not sign for `safe`: the stop (`LocalStop`) is on, or this
/// check holds it ([`holds_key`]). Every signing path asks this.
pub fn key_stopped(state: &Path, safe: Address) -> bool {
    crate::hl_agent::LocalStop::for_safe(state, safe).engaged() || holds_key(state, safe)
}

/// Start the record over, now: only on the owner's signed answer to an unreadable record.
pub fn start_over(state: &Path, safe: Address, machine: &str, now_ms: u64) -> Result<(), String> {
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
}

/// For agents: the record of this Safe's check can't be read (review LOW 11).
pub const RECORD_UNREADABLE: &str = "Orbit can't read its record of the check for orders it didn't send on this Safe's Hyperliquid account, so it doesn't use its Hyperliquid key there.";
/// What the owner does about it.
pub const RECORD_UNREADABLE_REMEDY: &str = "The owner lets Orbit use its key again with their wallet: on the owner page (Let Orbit use it again), or here with set_hyperliquid_agent_stopped stopped false and their signature. The check then starts over from that moment.";

/// The watch record as a test writes it.
#[cfg(all(test, feature = "write"))]
pub(crate) fn save_watch_for_tests(state: &Path, safe: Address, w: &Watch) {
    save_watch(state, safe, w).unwrap();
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
#[derive(Debug, Clone, Default, PartialEq, Eq)]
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
    /// R1: the send's outcome isn't known yet (its row keeps `core_order_sent`): it claims
    /// provisionally, from `sent_from_ms`, until the row settles.
    pub provisional: bool,
    /// R1: a moment just before the send was signed: no order placed earlier is the send's.
    pub sent_from_ms: Option<u64>,
}

/// Whether Orbit placed an open order, from what Orbit already recorded for this Safe (its
/// stop-loss/take-profit registry and the order check's own record); no read. `"no"` for an order
/// the check found not Orbit's and still shows (an open alert or notice); `"yes"` for one of
/// Orbit's stop-loss/take-profit orders or an order one of Orbit's sends placed;
/// `"owner_confirmed"` for one the owner answered "I placed these" for; `"cant_tell"` otherwise
/// (not judged yet, no order id, no record).
pub fn placed_by(
    protective: Option<&BTreeSet<u64>>,
    watch: Option<&Watch>,
    oid: Option<u64>,
) -> &'static str {
    let Some(oid) = oid else {
        return "cant_tell";
    };
    if let Some(w) = watch
        && w.foreign
            .iter()
            .chain(&w.noticed)
            .any(|f| f.oid == Some(oid))
    {
        return "no";
    }
    if protective.is_some_and(|p| p.contains(&oid))
        || watch.is_some_and(|w| w.claimed.contains_key(&oid))
    {
        return "yes";
    }
    // The owner said "I placed these": under 0.1.16 that answer was also given for Orbit's own
    // orders, so it is never read as "Orbit didn't place it".
    if watch.is_some_and(|w| w.answered.iter().any(|f| f.oid == Some(oid))) {
        return "owner_confirmed";
    }
    "cant_tell"
}

/// The Core orders in these ledger rows: sends that succeeded on chain (their `core_order`), and
/// sends whose outcome isn't known yet (R1: their `core_order_sent`, provisional). A reverted or
/// lost send placed nothing.
pub fn module_sends(rows: &[crate::indexer::store::ExecutionRow]) -> Vec<ModuleSend> {
    rows.iter()
        .filter_map(|r| {
            let v: Value = serde_json::from_str(&r.result_json).ok()?;
            // Security F1: a send settled success after its outcome wasn't known has only
            // `core_order_sent` until the backfill writes its block: it stays provisional (its
            // claim waits for the block) rather than reading as gone.
            let provisional = if r.status == "success" {
                v.get("core_order").is_none_or(Value::is_null)
                    && !v["core_order_sent"]["order"].is_null()
            } else if crate::broadcast_outcome::is_unresolved_exec_status(&r.status) {
                true
            } else {
                return None;
            };
            let order = if provisional {
                &v["core_order_sent"]["order"]
            } else {
                &v["core_order"]["order"]
            };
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
                provisional,
                sent_from_ms: if provisional {
                    Some(v["core_order_sent"]["sent_from_ms"].as_u64()?)
                } else {
                    v["core_order_sent"]["sent_from_ms"].as_u64()
                },
            })
        })
        .collect()
}

/// R1: sends whose own answer was lost (no execution row; the operation row keeps
/// `core_order_sent`, `pipeline::persist_lost_answer_order`), provisional while the operation is
/// open. A key already among `known` (an execution row) is skipped; a settled operation lists
/// nothing, so its claim is dropped and its rows judged.
pub fn operation_sends(
    ops: &[crate::indexer::store::OperationRow],
    known: &[ModuleSend],
) -> Vec<ModuleSend> {
    ops.iter()
        .filter(|o| crate::reliability::lost_answer_status(&o.status) && o.tx_hash.is_none())
        .filter(|o| !known.iter().any(|s| s.key == o.id))
        .filter_map(operation_send)
        .collect()
}

/// The order an operation row says its send sent, as a send whose outcome isn't known.
fn operation_send(o: &crate::indexer::store::OperationRow) -> Option<ModuleSend> {
    let v: Value = serde_json::from_str(&o.detail_json).ok()?;
    let sent = &v["core_order_sent"];
    let order = &sent["order"];
    let cloid = order["cloid"]
        .as_str()?
        .strip_prefix("0x")
        .and_then(|h| u128::from_str_radix(h, 16).ok())?;
    Some(ModuleSend {
        key: o.id.clone(),
        cloid,
        asset: u32::try_from(order["asset"].as_u64()?).ok()?,
        is_buy: order["is_buy"].as_bool()?,
        sz_wire: order["sz_wire"].as_str()?.parse().ok()?,
        limit_px_wire: order["limit_px_wire"].as_str()?.parse().ok()?,
        block: None,
        at_ms: u64::try_from(o.created_unix).ok()?.saturating_mul(1000),
        provisional: true,
        sent_from_ms: Some(sent["sent_from_ms"].as_u64()?),
    })
}

/// Sends whose answer was lost, by what became of them.
#[cfg(feature = "write")]
#[derive(Debug, Default)]
pub struct LateSends {
    /// Not settled: the send can still arrive. They claim nothing by themselves. A provisional
    /// claim made earlier, while the answer was just lost, stays: Orbit's for up to
    /// [`PROVISIONAL_HORIZON_MS`] after signing, then not judged ([`confirm_provisional`]).
    pub open: Vec<ModuleSend>,
    /// Mined, known by the hash saved before it left: they claim against their block.
    pub mined: Vec<ModuleSend>,
}

/// The [`LateSends`] of `machine` among these operation rows. A key with an execution row
/// (`known`) is judged by that one. A send another transaction replaced is in neither list, so an
/// order like its own is judged as any other.
#[cfg(feature = "write")]
pub fn late_sends(
    ops: &[crate::indexer::store::OperationRow],
    machine: &str,
    known: &[ModuleSend],
    now_ms: u64,
) -> LateSends {
    use crate::reliability::{first_send, status};
    let mut out = LateSends::default();
    for o in ops {
        if o.machine != machine || known.iter().any(|s| s.key == o.id) {
            continue;
        }
        let Some(send) = operation_send(o) else {
            continue;
        };
        let settled_ms = u64::try_from(o.updated_unix).unwrap_or(0) * 1000;
        if o.tx_hash.is_none() && first_send::of(o).is_some() {
            out.open.push(send);
        } else if o.status == status::EXECUTED
            && settled_ms.saturating_add(CLAIM_KEPT_MS) >= now_ms
            && let Some(block) = first_send::mined_block(&o.detail_json)
        {
            out.mined.push(ModuleSend {
                provisional: false,
                block: Some(block),
                ..send
            });
        }
    }
    out
}

/// `fills` with those of orders set aside earlier, which this read may not list any more.
#[cfg(feature = "write")]
pub fn with_set_aside(fills: Value, w: &Watch) -> Value {
    let mut all = match fills {
        Value::Array(rows) => rows,
        other => return other,
    };
    for f in w.undecided.values().flat_map(|u| &u.fills) {
        if !all.iter().any(|k| k["tid"] == f["tid"]) {
            all.push(f.clone());
        }
    }
    Value::Array(all)
}

/// Sets aside, for each send that can still arrive (`open`), the one order exactly like its own:
/// client id, market, side, size and price, placed after it was signed. A second one like it, and
/// every other order, is judged as always. Nothing here makes an order Orbit's.
#[cfg(feature = "write")]
pub fn set_aside(
    w: &mut Watch,
    ours: &Ours,
    orders: &[Value],
    fills: &Value,
    open: &[SendClaim],
    now_ms: u64,
) {
    let free = |row: &&Value| !row["oid"].as_u64().is_some_and(|o| ours.oids.contains(&o));
    let orders: Vec<Value> = orders.iter().filter(free).cloned().collect();
    let fills = Value::Array(
        fills
            .as_array()
            .into_iter()
            .flatten()
            .filter(free)
            .cloned()
            .collect(),
    );
    // It can come at any time after it was signed, so no window ends the look. A send that has
    // its order already waits for no second one.
    let open: Vec<SendClaim> = open
        .iter()
        .filter(|s| !w.claimed.values().any(|c| c.send == s.key))
        .map(|s| SendClaim {
            provisional: false,
            ..s.clone()
        })
        .collect();
    let before = std::mem::take(&mut w.undecided);
    for (oid, send) in claims(&orders, &fills, &open, u64::MAX) {
        let of = |row: &&Value| row["oid"].as_u64() == Some(oid);
        let fills: Vec<Value> = fills
            .as_array()
            .into_iter()
            .flatten()
            .filter(of)
            .cloned()
            .collect();
        let open_row = orders.iter().filter(of).map(|o| Foreign {
            kind: "open_order".into(),
            tid: None,
            size: o["sz"].as_str().map(str::to_string),
            price: o["limitPx"].as_str().map(str::to_string),
            time_ms: o["timestamp"].as_u64().unwrap_or(0),
            ..foreign_fill(o)
        });
        let rows = open_row.chain(fills.iter().map(foreign_fill)).collect();
        let since_ms = before.get(&oid).map_or(now_ms, |u| u.since_ms);
        w.undecided.insert(
            oid,
            Undecided {
                send,
                since_ms,
                fills,
                rows,
            },
        );
    }
}

/// Notes since when each confirmed send among `unresolved` can't be read. A send read in time is
/// forgotten; one read only after [`UNREAD_WAITS_MS`] is returned, as its order may be in the alert.
#[cfg(feature = "write")]
pub fn note_unread(
    w: &mut Watch,
    sends: &[ModuleSend],
    unresolved: &[String],
    now_ms: u64,
) -> BTreeSet<String> {
    for s in sends {
        if s.block.is_some() && unresolved.contains(&s.key) {
            w.unread_since_ms.entry(s.key.clone()).or_insert(now_ms);
        }
    }
    w.unread_since_ms.retain(|key, since| {
        let waited = now_ms.saturating_sub(*since);
        unresolved.contains(key) || (UNREAD_WAITS_MS..CLAIM_KEPT_MS).contains(&waited)
    });
    w.unread_since_ms
        .keys()
        .filter(|k| !unresolved.contains(k))
        .cloned()
        .collect()
}

/// What each confirmed send that can't be read yet would claim, for [`set_aside`] only. Without its
/// block's time, no order from before it was signed (or [`RECORDED_AFTER_MS`] before its record) is
/// meant; without its market's name, any market is.
#[cfg(feature = "write")]
pub fn unread_claims(sends: &[ModuleSend], w: &Watch, now_ms: u64) -> Vec<SendClaim> {
    let waits = |s: &&ModuleSend| {
        s.block.is_some()
            && w.unread_since_ms
                .get(&s.key)
                .is_some_and(|since| now_ms.saturating_sub(*since) < UNREAD_WAITS_MS)
    };
    sends
        .iter()
        .filter(waits)
        .map(|s| SendClaim {
            key: s.key.clone(),
            coin: w.coins.get(&s.asset).cloned().unwrap_or_default(),
            is_buy: s.is_buy,
            cloid: s.cloid,
            sz_wire: s.sz_wire,
            limit_px_wire: s.limit_px_wire,
            from_ms: w.send_block_ms.get(&s.key).copied().unwrap_or_else(|| {
                s.sent_from_ms
                    .unwrap_or_else(|| s.at_ms.saturating_sub(RECORDED_AFTER_MS))
            }),
            provisional: true,
        })
        .collect()
}

/// Rows of the open alert or notice that may be the order of a send found mined only now: the
/// order's own record is read, and judged with the same proof as any late order. Only a row that
/// fits the send in market, side, price and time is asked for.
#[cfg(feature = "write")]
pub fn ask_again(w: &mut Watch, mined: &[SendClaim]) {
    for send in mined {
        for f in w.foreign.iter().chain(&w.noticed) {
            let Some(oid) = f.oid else { continue };
            let is_fill = f.kind == "fill";
            let priced = wire(f.price.as_deref()).is_some_and(|px| {
                px == send.limit_px_wire || (is_fill && (px < send.limit_px_wire) == send.is_buy)
            });
            if f.coin != send.coin
                || f.side.as_deref() != Some(if send.is_buy { "B" } else { "A" })
                || !priced
                || f.time_ms < send.from_ms
            {
                continue;
            }
            let p = w.proving.entry(oid).or_insert_with(|| Proving {
                send: send.key.clone(),
                ..Proving::default()
            });
            if is_fill && !p.fills.iter().any(|k| k["tid"].as_u64() == f.tid) {
                p.fills.push(serde_json::json!({
                    "coin": f.coin, "side": f.side, "sz": f.size, "px": f.price,
                    "oid": f.oid, "tid": f.tid, "time": f.time_ms,
                }));
            }
        }
    }
}

/// Takes the orders of these late sends (`mined`, by key) off the alert and the notice, now that
/// they are proven Orbit's (`ours`). Every other row stays, and with it the stop on Orbit's key.
#[cfg(feature = "write")]
pub fn clear_late_orders(w: &mut Watch, ours: &Ours, mined: &BTreeSet<String>) {
    let proven: BTreeSet<u64> = w
        .claimed
        .iter()
        .filter(|(oid, c)| !c.provisional && mined.contains(&c.send) && ours.oids.contains(oid))
        .map(|(oid, _)| *oid)
        .collect();
    let stays = |f: &Foreign| {
        !f.oid.is_some_and(|o| proven.contains(&o))
            || f.tid.is_some_and(|t| ours.excess_tids.contains(&t))
    };
    w.foreign.retain(stays);
    w.noticed.retain(stays);
    if w.foreign.is_empty() && matches!(w.last_result.as_str(), "alert" | "notice") {
        w.last_result = if w.noticed.is_empty() {
            "clean"
        } else {
            "notice"
        }
        .into();
    }
}

/// The owner declined Orbit's signer for this Safe, or whether they did can't be read.
#[cfg(feature = "write")]
fn signer_declined(state: &Path, safe: Address) -> bool {
    match crate::perp_markets::load(state, safe) {
        Ok(saved) => saved.is_some_and(|d| crate::perp_markets::declined(&d)),
        Err(_) => true,
    }
}

/// The alert's own stop is lifted once nothing is left of the alert. A stop with any other cause
/// stays: the owner's, a removal's, a declined signer's, or one that doesn't say.
#[cfg(feature = "write")]
pub fn lift_empty_alert(w: &mut Watch, stop: &crate::hl_agent::LocalStop) {
    if !w.stopped_by_alert || !w.foreign.is_empty() {
        return;
    }
    if let Ok(lifted) = stop.release_alerts_own() {
        w.stopped_by_alert = false;
        tracing::info!(
            lifted,
            "the orders in the alert were a late send of Orbit's own"
        );
    }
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

/// One order Orbit sent through the module: what it was, and the block time from which Hyperliquid
/// could have placed it. Its client id is deterministic (`CLOID` and the asset and slot), so it
/// only narrows the candidates: anyone holding a registered key can place an order with it.
#[cfg(feature = "write")]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SendClaim {
    /// The send's execution key (what a claim is kept under).
    pub key: String,
    /// Empty only in [`unread_claims`]: the market's name isn't read yet.
    pub coin: String,
    pub is_buy: bool,
    pub cloid: u128,
    pub sz_wire: U256,
    pub limit_px_wire: U256,
    pub from_ms: u64,
    /// R1: the send's outcome isn't known yet (see [`ModuleSend::provisional`]).
    pub provisional: bool,
}

#[cfg(feature = "write")]
impl SendClaim {
    /// The latest placement time of an order this send can claim: the processing window after
    /// its block, or for a send whose outcome isn't known yet, the horizon after it was signed.
    pub fn until_ms(&self, window_ms: u64) -> u64 {
        self.from_ms.saturating_add(if self.provisional {
            PROVISIONAL_HORIZON_MS
        } else {
            window_ms
        })
    }
}

/// R1: how long after its signing a send whose outcome isn't known yet can claim an order, and
/// how long its claim stays provisional before its rows are shown as not judged (the reconcile
/// horizon: a send unknown this long is settled `lost` by the budget reconciliation).
pub const PROVISIONAL_HORIZON_MS: u64 = 1_800 * 1000;

/// (b) Reads of an order's record that may fail in a row before its fills are shown as not
/// judged ("can't check"); the read goes on at every check.
pub const PROVE_FAILS_SHOWN: u32 = 10;

/// What Orbit itself sent on this account.
#[cfg(feature = "write")]
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Ours {
    /// Stop-loss and take-profit order ids, from Orbit's own record of what it placed.
    pub oids: BTreeSet<u64>,
    pub sends: Vec<SendClaim>,
    /// Review N1: fills of a claimed order beyond what the send placed (by fill id): foreign.
    pub excess_tids: BTreeSet<u64>,
}

/// Review M4 / N1: what this check's sends claim is added to the kept claims (with what each send
/// placed), and every kept claim still exactly as placed counts as Orbit's in `ours`; fills beyond
/// it are marked foreign. One function, so `check` and the tests share the wiring (review T1).
#[cfg(feature = "write")]
pub fn apply_claims(
    w: &mut Watch,
    ours: &mut Ours,
    orders: &[Value],
    fills: &Value,
    window_ms: u64,
    now_ms: u64,
) {
    for (oid, key) in claims(orders, fills, &ours.sends, window_ms) {
        if let Some(send) = ours.sends.iter().find(|s| s.key == key) {
            w.claimed.entry(oid).or_insert_with(|| Claimed {
                placed_ms: placed_ms(orders, fills, oid),
                ..Claimed::of(send, now_ms)
            });
        }
    }
    w.claimed
        .retain(|_, c| c.at_ms.saturating_add(CLAIM_KEPT_MS) >= now_ms);
    let (kept, excess) = claimed_still_ours(&mut w.claimed, orders, fills);
    ours.oids.extend(kept);
    ours.excess_tids = excess;
}

/// Review N1: of the claimed orders, those still exactly what their send placed (`oids`), and the
/// fills beyond what the send placed (`excess_tids`). An open row of a claimed order whose market,
/// side, size or limit price differs makes that whole order foreign. Fills are counted once each
/// (kept in `filled`), oldest first, up to the send's size, at its price or better; the rest are
/// foreign.
#[cfg(feature = "write")]
pub fn claimed_still_ours(
    claimed: &mut BTreeMap<u64, Claimed>,
    orders: &[Value],
    fills: &Value,
) -> (BTreeSet<u64>, BTreeSet<u64>) {
    let mut oids = BTreeSet::new();
    let mut excess = BTreeSet::new();
    for (oid, c) in claimed.iter_mut() {
        let parse = |t: &str| t.parse::<U256>().ok();
        let (Some(sz), Some(px)) = (parse(&c.sz_wire), parse(&c.limit_px_wire)) else {
            // A claim without what its send placed: never trusted.
            continue;
        };
        let same =
            |row: &Value| row["coin"].as_str() == Some(c.coin.as_str()) && side_is(row, c.is_buy);
        let changed = orders
            .iter()
            .filter(|o| o["oid"].as_u64() == Some(*oid))
            .any(|o| {
                !same(o)
                    || wire(o["origSz"].as_str()) != Some(sz)
                    || wire(o["limitPx"].as_str()) != Some(px)
            });
        if changed {
            continue;
        }
        oids.insert(*oid);
        let mut counted = c
            .filled
            .values()
            .filter_map(|v| v.parse::<U256>().ok())
            .fold(U256::ZERO, |a, v| a.saturating_add(v));
        let mut rows: Vec<&Value> = fills
            .as_array()
            .into_iter()
            .flatten()
            .filter(|f| f["oid"].as_u64() == Some(*oid))
            .collect();
        rows.sort_by_key(|f| {
            (
                f["time"].as_u64().unwrap_or(0),
                f["tid"].as_u64().unwrap_or(0),
            )
        });
        for f in rows {
            let Some(tid) = f["tid"].as_u64() else {
                continue;
            };
            if c.filled.contains_key(&tid) {
                continue;
            }
            let priced =
                wire(f["px"].as_str()).is_some_and(|p| if c.is_buy { p <= px } else { p >= px });
            let size = wire(f["sz"].as_str());
            match size.and_then(|v| counted.checked_add(v)) {
                Some(total) if same(f) && priced && total <= sz => {
                    counted = total;
                    c.filled.insert(tid, size.unwrap_or_default().to_string());
                    if c.provisional {
                        c.counted.push(foreign_fill(f));
                    }
                }
                _ => {
                    excess.insert(tid);
                }
            }
        }
    }
    (oids, excess)
}

/// A Hyperliquid decimal string on the 8-decimal wire.
#[cfg(feature = "write")]
fn wire(text: Option<&str>) -> Option<U256> {
    crate::pipeline::core_perp::decimal_wire(text?).ok()
}

#[cfg(feature = "write")]
fn side_is(row: &Value, is_buy: bool) -> bool {
    row["side"].as_str() == Some(if is_buy { "B" } else { "A" })
}

#[cfg(feature = "write")]
fn cloid_of(row: &Value) -> u128 {
    row["cloid"]
        .as_str()
        .and_then(|c| c.strip_prefix("0x"))
        .and_then(|h| u128::from_str_radix(h, 16).ok())
        .unwrap_or(0)
}

/// The order ids Orbit's module sends claim: each send at most one, of its market, side and client
/// id, placed from its block to the processing delay after it; an open order of exactly its size
/// and limit price, or fills of one order adding up to no more than its size at its price or
/// better. The earliest such order is the send's; any further one is foreign, and two placed at
/// the same moment are both foreign (unclear). A client id alone is never proof.
#[cfg(feature = "write")]
pub fn claims(
    orders: &[Value],
    fills: &Value,
    sends: &[SendClaim],
    window_ms: u64,
) -> BTreeMap<u64, String> {
    let mut claimed: BTreeMap<u64, String> = BTreeMap::new();
    for send in sends {
        let until = send.until_ms(window_ms);
        let within = |t: u64| t >= send.from_ms && t <= until;
        let fits = |row: &Value| {
            (send.coin.is_empty() || row["coin"].as_str() == Some(send.coin.as_str()))
                && side_is(row, send.is_buy)
                && cloid_of(row) == send.cloid
        };
        // order id -> placed at, for each candidate.
        let mut candidates: BTreeMap<u64, u64> = BTreeMap::new();
        let mut spoiled: BTreeSet<u64> = BTreeSet::new();
        for o in orders.iter().filter(|o| fits(o)) {
            let (Some(oid), Some(t)) = (o["oid"].as_u64(), o["timestamp"].as_u64()) else {
                continue;
            };
            if within(t)
                && wire(o["origSz"].as_str()) == Some(send.sz_wire)
                && wire(o["limitPx"].as_str()) == Some(send.limit_px_wire)
            {
                candidates.insert(oid, t);
            } else {
                spoiled.insert(oid);
            }
        }
        let mut sums: BTreeMap<u64, (Option<U256>, u64)> = BTreeMap::new();
        for f in fills.as_array().into_iter().flatten().filter(|f| fits(f)) {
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
            let time = f["time"].as_u64();
            // An order whose own row proves it was placed in the window (open, or its record): its
            // fills are the send's at any time, up to its size (as for a kept claim). Without such
            // a row, each fill must come in the window.
            let ok = priced && (candidates.contains_key(&oid) || time.is_some_and(within));
            let entry = sums.entry(oid).or_insert((Some(U256::ZERO), u64::MAX));
            entry.0 = match (ok, entry.0, wire(f["sz"].as_str())) {
                (true, Some(sum), Some(sz)) => sum.checked_add(sz),
                _ => None,
            };
            entry.1 = entry.1.min(time.unwrap_or(u64::MAX));
        }
        for (oid, (sum, first)) in sums {
            match sum {
                Some(s) if !s.is_zero() && s <= send.sz_wire => {
                    let t = candidates.get(&oid).copied().unwrap_or(first).min(first);
                    candidates.insert(oid, t);
                }
                _ => {
                    spoiled.insert(oid);
                }
            }
        }
        candidates.retain(|oid, _| !spoiled.contains(oid) && !claimed.contains_key(oid));
        let Some(earliest) = candidates.values().min().copied() else {
            continue;
        };
        let first: Vec<u64> = candidates
            .iter()
            .filter(|(_, t)| **t == earliest)
            .map(|(o, _)| *o)
            .collect();
        if let [oid] = first.as_slice() {
            claimed.insert(*oid, send.key.clone());
        }
    }
    claimed
}

/// When the order `oid` was placed: its open row's or record's `timestamp`, else its first fill.
#[cfg(feature = "write")]
fn placed_ms(orders: &[Value], fills: &Value, oid: u64) -> u64 {
    orders
        .iter()
        .filter(|o| o["oid"].as_u64() == Some(oid))
        .find_map(|o| o["timestamp"].as_u64())
        .or_else(|| {
            fills
                .as_array()
                .into_iter()
                .flatten()
                .filter(|f| f["oid"].as_u64() == Some(oid))
                .filter_map(|f| f["time"].as_u64())
                .min()
        })
        .unwrap_or(0)
}

/// A fill row as the alert lists it.
pub fn foreign_fill(row: &Value) -> Foreign {
    Foreign {
        kind: "fill".into(),
        coin: row["coin"].as_str().unwrap_or("?").into(),
        oid: row["oid"].as_u64(),
        tid: row["tid"].as_u64(),
        side: row["side"].as_str().map(str::to_string),
        size: row["sz"].as_str().map(str::to_string),
        price: row["px"].as_str().map(str::to_string),
        time_ms: row["time"].as_u64().unwrap_or(0),
    }
}

/// (b) Fills of an unclaimed send's client id, market and side that came after the latest time
/// the send could have placed its order: by order id, the send's key. Only the order's own record
/// can prove such an order is the send's (`proof_row`). A client id alone is never proof.
#[cfg(feature = "write")]
pub fn late_fills(
    fills: &Value,
    sends: &[SendClaim],
    claimed: &BTreeMap<u64, Claimed>,
    window_ms: u64,
) -> BTreeMap<u64, String> {
    let mut out = BTreeMap::new();
    for f in fills.as_array().into_iter().flatten() {
        let (Some(oid), Some(time)) = (f["oid"].as_u64(), f["time"].as_u64()) else {
            continue;
        };
        let cloid = cloid_of(f);
        if cloid == 0 || claimed.contains_key(&oid) {
            continue;
        }
        if let Some(send) = sends.iter().find(|s| {
            s.cloid == cloid
                && f["coin"].as_str() == Some(s.coin.as_str())
                && side_is(f, s.is_buy)
                && time > s.until_ms(window_ms)
        }) {
            out.entry(oid).or_insert_with(|| send.key.clone());
        }
    }
    out
}

/// (b) The order's own record from an `orderStatus` answer, as an open-order row (coin, side,
/// oid, cloid, origSz, limitPx and its placement `timestamp`), for `claims` to judge with the same
/// proof as an open row. `None` when the answer doesn't describe this order: a failed read or
/// `unknownOid` proves nothing either way.
#[cfg(feature = "write")]
pub fn proof_row(answer: &Value, oid: u64) -> Option<Value> {
    if answer["status"] != "order" {
        return None;
    }
    let order = &answer["order"]["order"];
    (order["oid"].as_u64() == Some(oid)
        && order["timestamp"].as_u64().is_some()
        && order["coin"].is_string()
        && order["side"].is_string())
    .then(|| order.clone())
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
    mine.extend(claims(orders, fills, &ours.sends, window_ms).into_keys());
    let mut take = |kind: &str, row: &Value, time_key: &str| {
        let time_ms = row_time(row, time_key);
        let excess = kind == "fill"
            && row["tid"]
                .as_u64()
                .is_some_and(|t| ours.excess_tids.contains(&t));
        if time_ms.is_some_and(|t| t < since_ms)
            || (!excess && row["oid"].as_u64().is_some_and(|o| mine.contains(&o)))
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
            price: row[if kind == "fill" { "px" } else { "limitPx" }]
                .as_str()
                .map(str::to_string),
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

/// (a) The HIP-3 dexes of these sends' markets (`dex:COIN`).
#[cfg(feature = "write")]
pub fn send_dexes(sends: &[SendClaim]) -> BTreeSet<String> {
    sends
        .iter()
        .filter_map(|s| s.coin.split_once(':').map(|(dex, _)| dex.to_string()))
        .filter(|dex| !dex.is_empty())
        .collect()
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
    if !stop.engaged() && stop.engage_for_alert().is_ok() {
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

/// Move the rows the owner answered to `answered`, and the start past them only: never past a row
/// nobody judged. `fills_from_ms` stays the last fill time a check read.
fn answer(w: &mut Watch, rows: Vec<Foreign>) {
    if let Some(latest) = rows.iter().map(|f| f.time_ms).max() {
        w.since_ms = w.since_ms.max(latest.saturating_add(1));
    }
    // Kept after the start moved past them: judging never reaches them again (`since_ms`), but
    // "who placed it" still answers "owner_confirmed" for them while their orders are open. Each
    // check keeps only the rows still open on the book ([`keep_answered`]), so this can't grow.
    w.answered.extend(rows);
}

/// The answered rows worth keeping after a check that read the book: rows without a readable time
/// (judging skips them by this record), rows the start hasn't passed, and rows whose order is
/// still open. A filled or cancelled order needs no answer: it is never listed again.
#[cfg(feature = "write")]
fn keep_answered(w: &mut Watch, open_oids: &BTreeSet<u64>) {
    let since = w.since_ms;
    w.answered.retain(|f| {
        f.time_ms == 0 || f.time_ms >= since || f.oid.is_some_and(|o| open_oids.contains(&o))
    });
}

/// The owner answered "I placed these" (signed, bound to exactly these rows): the alert is cleared,
/// those rows are no longer judged, and the stop the alert engaged is lifted. A stop the owner set
/// themselves stays. Anything after those rows is judged at the next check.
pub fn acknowledge(state: &Path, safe: Address, w: &mut Watch) -> Result<(), String> {
    let stop = crate::hl_agent::LocalStop::for_safe(state, safe);
    // C1: only the alert's own stop goes with it, as the stop itself says, whatever the record says.
    stop.release_alerts_own()?;
    let rows = std::mem::take(&mut w.foreign);
    answer(w, rows);
    w.stopped_by_alert = false;
    w.last_result = "clean".into();
    save_watch(state, safe, w)
}

/// Someone stopped Orbit's key on purpose (the stop tool or `orbit hyperliquid stop`): the stop is
/// no longer the alert's own, so answering the alert never lifts it (C1). Takes [`lock`].
pub fn note_deliberate_stop(state: &Path, safe: Address) -> Result<(), String> {
    let _l = lock();
    match load_watch(state, safe) {
        Some(mut w) if w.stopped_by_alert => {
            w.stopped_by_alert = false;
            save_watch(state, safe, &w)
        }
        _ => Ok(()),
    }
}

/// The owner dismissed the notice (one click): its rows are no longer judged. Never touches an
/// open alert.
pub fn dismiss_notice(state: &Path, safe: Address, w: &mut Watch) -> Result<(), String> {
    // Never moves the start: an open alert's rows, or any row nobody judged, may be earlier.
    let rows = std::mem::take(&mut w.noticed);
    w.answered.extend(rows);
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
/// #374: whether the "Orbit kept using its key" notice shows. Not while the earlier orders' alert
/// stands: that alert keeps Orbit's key stopped until the owner answers it, so it shows alone.
/// Overview (`needs_you`) and the Hyperliquid panel both ask this.
pub fn notice_shows(w: &Watch) -> bool {
    !w.noticed.is_empty() && w.foreign.is_empty()
}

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
    /// C1: the alert's detail when someone stopped the key on purpose (it stays stopped after
    /// "I placed these"), so the owner reads it before they sign.
    pub const ALERT_DETAIL_KEY_STAYS_STOPPED: &str = "Orbit has stopped using its Hyperliquid key for this wallet. If you placed them, confirm it; Orbit's key stays stopped, because it was already stopped before this alert. If you didn't, ask your agent to remove Orbit's key from your Hyperliquid account.";

    /// The alert's detail for this record: [`ALERT_DETAIL_KEY_STAYS_STOPPED`] when the stop is on
    /// and isn't the alert's own, else [`ALERT_DETAIL`].
    pub fn alert_detail(stop: &crate::hl_agent::LocalStop) -> &'static str {
        if stop.engaged() && !stop.is_alerts_own() {
            ALERT_DETAIL_KEY_STAYS_STOPPED
        } else {
            ALERT_DETAIL
        }
    }
    pub const NOTICE_DETAIL: &str =
        "You said you also trade this account yourself, so Orbit kept using its key.";
    pub const SELF_TRADING_ON: &str = "You also trade this Hyperliquid account yourself. Orders Orbit didn't send show as a notice, and Orbit keeps using its key.";
    pub const SELF_TRADING_OFF: &str = "If Hyperliquid shows orders Orbit didn't send, Orbit stops using its key until you confirm you placed them.";
    pub const CANT_CHECK: &str =
        "Orbit can't check your Hyperliquid account for orders it didn't send right now.";
    /// Review LOW 11.
    pub const RECORD_UNREADABLE: &str = "Orbit can't read its record of this check, so it doesn't use its Hyperliquid key for this wallet. Let Orbit use it again to start the check over.";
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
    for safe in unreadable(state) {
        blocking.push(serde_json::json!({
            "what": "hyperliquid_check_record_unreadable",
            "safe_address": safe.to_checksum(None),
            "status": "stopped",
            "consequence": RECORD_UNREADABLE,
            "remedy": RECORD_UNREADABLE_REMEDY,
        }));
    }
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
        if cant_check_too_long(&w) {
            blocking.push(serde_json::json!({
                "what": "hyperliquid_check_not_running",
                "safe": w.machine,
                "status": "not_checked",
                "consequence": CANT_CHECK_LONG,
                "remedy": CANT_CHECK_LONG_REMEDY,
            }));
        }
        if !w.unresolved_sends.is_empty() {
            row["unresolved_sends"] = unresolved_note(w.unresolved_sends.len()).into();
        }
        let waiting = not_judged(&w);
        if !waiting.is_empty() {
            row["not_judged"] = serde_json::json!({
                "sentence": NOT_JUDGED_NOTE,
                "fills": waiting,
            });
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

/// Every Safe whose record can't be read.
fn unreadable(state: &Path) -> Vec<Address> {
    let Ok(entries) = std::fs::read_dir(dir(state)) else {
        return Vec::new();
    };
    let mut out: Vec<Address> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let hex = name.strip_prefix("watch-")?.strip_suffix(".json")?;
            format!("0x{hex}").parse().ok()
        })
        .filter(|safe| read_watch(state, *safe).is_err())
        .collect();
    out.sort();
    out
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

/// Review R2: the check has failed to read Hyperliquid for longer than
/// [`CANT_CHECK_BLOCKING_MS`]. Orbit's key is not stopped for it.
pub fn cant_check_too_long(w: &Watch) -> bool {
    w.cant_check_since_ms != 0
        && w.last_checked_ms.saturating_sub(w.cant_check_since_ms) > CANT_CHECK_BLOCKING_MS
}

/// For agents: the check has not run for a while (review R2).
pub const CANT_CHECK_LONG: &str = "For over 30 minutes Orbit hasn't been able to check this Safe's Hyperliquid account for orders it didn't send. Orbit still uses its key there, but nothing is being checked.";
/// What to do about it.
pub const CANT_CHECK_LONG_REMEDY: &str = "Check that this computer can reach Hyperliquid, and tell the owner. If it keeps failing, the owner can stop Orbit's Hyperliquid key from the owner page until it checks again.";

/// For agents: the last check could not read Hyperliquid.
pub const CANT_CHECK_NOTE: &str = "The last check for orders Orbit didn't send couldn't read Hyperliquid; it runs again by itself.";

/// For agents: sends of Orbit's own the check couldn't resolve (review M7).
pub fn unresolved_note(n: usize) -> String {
    format!(
        "Orbit couldn't read {n} of its own Hyperliquid sends (their block or market), so an order exactly like one of them isn't judged for up to 30 minutes, and after that counts as not Orbit's; everything else was checked."
    )
}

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
        .filter(|name| !name.is_empty())
        .ok_or("cant_check")?;
    Ok(if dex_name.is_empty() || name.contains(':') {
        name.to_string()
    } else {
        format!("{dex_name}:{name}")
    })
}

/// Whether this check waits for a send in progress: one now (`placing_now`), or an unconfirmed
/// send of a stop-loss pass whose row can still land before its order id is recorded (#332). Only
/// WHEN the watch judges changes; what it trusts (an order id in Orbit's registry) doesn't, and
/// the wait stays bounded by [`HOLD_CHECKS`].
#[cfg(feature = "write")]
fn waits_for_a_send(
    state: &Path,
    safe: Address,
    now_ms: u64,
    placing_now: bool,
) -> Result<bool, &'static str> {
    let sending =
        placing_now || crate::tools::perp_stops::unconfirmed_send_recent(state, safe, now_ms);
    Ok(sending && placing_wait(state, safe)?)
}

/// [`wait_for_placing`] on the saved record, under [`lock`].
#[cfg(feature = "write")]
fn placing_wait(state: &Path, safe: Address) -> Result<bool, &'static str> {
    let _l = lock();
    let Some(mut now) = read_watch(state, safe)? else {
        return Ok(true);
    };
    let wait = wait_for_placing(&mut now);
    if wait {
        save_watch(state, safe, &now).map_err(|_| "record_unwritable")?;
    }
    Ok(wait)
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
    keys: &[Address],
    operator: Option<Address>,
    now_ms: u64,
    block_ms: B,
) -> Result<Checked, &'static str>
where
    B: Fn(u64) -> F,
    F: std::future::Future<Output = Option<u64>>,
{
    let orbit: Vec<Address> = keys.iter().copied().chain(operator).collect();
    use serde_json::json;
    let window_s = crate::tools::perp_order::CORE_PROCESSING_DELAY_S;
    let window_ms = u64::try_from(window_s).unwrap_or_default() * 1000;
    let Some(mut w) = read_watch(state, safe).map_err(|_| "record_unreadable")? else {
        // The monitor starts now: nothing before it is judged.
        let _l = lock();
        if read_watch(state, safe)
            .map_err(|_| "record_unreadable")?
            .is_none()
        {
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
    if waits_for_a_send(state, safe, now_ms, marker.0 > 0)? {
        return Ok(Checked::Waiting);
    }
    let agents = crate::reads::hypercore::extra_agents(safe)
        .await
        .map_err(|_| "cant_check")?
        .0;
    // Remembered here too: a key may be listed and dropped again without anyone opening its status.
    if let Err(why) =
        crate::owner::hyperliquid_signer::observe_agents(state, machine, safe, &agents, now_ms)
    {
        tracing::warn!(%why, "Hyperliquid's list of signers could not be recorded");
    }
    // Whether Orbit's key is gone (no longer listed, or expired), counted for the Needs-you notice.
    {
        let seen = crate::owner::hyperliquid_signer::load_seen(state, machine);
        let life = crate::hl_key_life::told_about(&orbit, &agents, &seen).map(|key| {
            let before = seen.agents.get(&key);
            let life = crate::hl_key_life::key_life(
                key,
                &agents,
                before.is_some(),
                before.and_then(|s| s.valid_until_ms),
                now_ms,
            );
            (key, life)
        });
        let quiet =
            crate::hl_key_life::count_quiet(state, machine, safe, life.as_ref().map(|l| l.0));
        if let Err(why) = crate::hl_key_life::record_read(state, safe, life, quiet, now_ms) {
            tracing::warn!(%why, "whether Orbit's Hyperliquid key is gone could not be recorded");
        }
    }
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
    let mut sends = module_sends(&rows);
    // Sends given up without an answer, and those found mined later: from all their rows, as one
    // can arrive long after its row last changed.
    let probed = store
        .lock()
        .map_err(|_| "record_unreadable")?
        .probe_operations()
        .map_err(|_| "record_unreadable")?;
    let LateSends {
        open: mut late_open,
        mined: late_mined,
    } = late_sends(&probed, machine, &sends, now_ms);
    let mut mined_keys: BTreeSet<String> = late_mined.iter().map(|s| s.key.clone()).collect();
    // R1: sends whose own answer was lost have only their operation row.
    let ops = store
        .lock()
        .map_err(|_| "record_unreadable")?
        .operations_page(crate::indexer::store::OperationQuery {
            machine: Some(machine),
            status: None,
            since: i64::try_from(earliest_ms / 1000).unwrap_or(i64::MAX) - window_s,
            before: None,
            limit: u32::MAX,
            incomplete_only: false,
        })
        .map_err(|_| "record_unreadable")?;
    sends.extend(operation_sends(&ops, &sends));
    sends.extend(late_mined.iter().cloned());
    let mut ours = Ours::default();
    // A send that can't be resolved claims nothing and is named; the rest is checked as normal
    // (review M7).
    let (claims_of_sends, mut unresolved) = resolve_sends(&sends, &mut w, &block_ms, |asset| {
        asset_coin(&http, &endpoint, asset)
    })
    .await;
    ours.sends = claims_of_sends;
    // Mined, but its block's time can't be read yet: its order waits, as before it was mined.
    late_open.extend(
        late_mined
            .iter()
            .filter(|s| unresolved.contains(&s.key))
            .map(|s| ModuleSend {
                provisional: true,
                block: None,
                ..s.clone()
            }),
    );
    let (mut open_claims, unread) = resolve_sends(&late_open, &mut w, &block_ms, |asset| {
        asset_coin(&http, &endpoint, asset)
    })
    .await;
    unresolved.retain(|k| !open_claims.iter().any(|c| c.key == *k));
    for key in unread {
        if !unresolved.contains(&key) {
            unresolved.push(key);
        }
    }
    // A confirmed send whose block time or market can't be read: the one order exactly like it
    // waits, for a while. Read only after that, its order may be in the alert like a late send's.
    mined_keys.extend(note_unread(&mut w, &sends, &unresolved, now_ms));
    open_claims.extend(unread_claims(&sends, &w, now_ms));
    let fills = crate::watchdog_hyperliquid::info(
        &http,
        &endpoint,
        json!({"type":"userFillsByTime","user":user,"startTime":w.fills_from_ms}),
    )
    .await
    .map_err(|_| "cant_check")?;
    fills_list(&fills)?;
    let fills = with_set_aside(fills, &w);
    w.dexes.extend(dexes_in(&fills));
    // (a) The dex of each of Orbit's own sends: a first resting order there is seen open.
    w.dexes.extend(send_dexes(&ours.sends));
    w.dexes.extend(send_dexes(&open_claims));
    if !w.dexes_seeded {
        let recent = crate::watchdog_hyperliquid::info(
            &http,
            &endpoint,
            json!({"type":"userFills","user":user}),
        )
        .await
        .map_err(|_| "cant_check")?;
        fills_list(&recent)?;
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
    if placing_marker() != marker && placing_wait(state, safe)? {
        return Ok(Checked::Waiting);
    }
    ours.oids = protective_oids(state, safe)?;
    // Issue 280: a copy taken before any claim is added, for recording Orbit's own stop fills after
    // the judgement below. The judgement itself never sees it.
    let protective = ours.oids.clone();
    // R1: provisional claims against their sends as the ledger says now.
    // A claim made while the answer was just lost stays as it is while the send can still arrive.
    let mut known = sends.clone();
    known.extend(
        late_open
            .iter()
            .filter(|o| !sends.iter().any(|s| s.key == o.key))
            .cloned(),
    );
    let dropped = confirm_provisional(&mut w, &known, window_ms, now_ms);
    let mined_claims: Vec<SendClaim> = ours
        .sends
        .iter()
        .filter(|s| mined_keys.contains(&s.key))
        .cloned()
        .collect();
    ask_again(&mut w, &mined_claims);
    // (b) A late fill of an unclaimed send's client id: the order's own record is read once and
    // judged with the same proof as an open row. A read that fails proves nothing either way: its
    // fills wait (not Orbit's, not judged) and are read again at every check.
    for (oid, key) in late_fills(&fills, &ours.sends, &w.claimed, window_ms) {
        let p = w.proving.entry(oid).or_insert_with(|| Proving {
            send: key,
            ..Proving::default()
        });
        for f in fills
            .as_array()
            .into_iter()
            .flatten()
            .filter(|f| f["oid"].as_u64() == Some(oid))
        {
            if !p.fills.iter().any(|k| k["tid"] == f["tid"]) {
                p.fills.push(f.clone());
            }
        }
    }
    let mut proofs = Vec::new();
    let mut answered_fills: Vec<Value> = Vec::new();
    for (oid, p) in &mut w.proving {
        let coin = p
            .fills
            .first()
            .and_then(|f| f["coin"].as_str())
            .or_else(|| {
                let send = ours.sends.iter().find(|s| s.key == p.send)?;
                Some(send.coin.as_str())
            })
            .unwrap_or_default();
        let mut body = json!({"type":"orderStatus","user":user,"oid":oid});
        // A HIP-3 order is asked of its own dex.
        if let Some((dex, _)) = coin.split_once(':') {
            body["dex"] = dex.into();
        }
        let answer = crate::watchdog_hyperliquid::info(&http, &endpoint, body)
            .await
            .ok();
        match answer.as_ref().and_then(|a| proof_row(a, *oid)) {
            Some(row) => {
                proofs.push(row);
                answered_fills.append(&mut p.fills);
            }
            None => p.fails = p.fails.saturating_add(1),
        }
    }
    w.proving.retain(|_, p| !p.fills.is_empty());
    let mut all_fills = fills.as_array().cloned().unwrap_or_default();
    for f in answered_fills {
        if !all_fills.iter().any(|k| k["tid"] == f["tid"]) {
            all_fills.push(f);
        }
    }
    let fills = Value::Array(all_fills);
    let mut claim_orders = orders.clone();
    claim_orders.extend(proofs);
    // Orders Orbit's sends placed stay Orbit's, their later fills too (review M4), but only while
    // each is still exactly what its send placed and its fills stay within it (review N1).
    apply_claims(&mut w, &mut ours, &claim_orders, &fills, window_ms, now_ms);
    let waited = w.undecided.clone();
    set_aside(&mut w, &ours, &claim_orders, &fills, &open_claims, now_ms);
    let waiting: BTreeSet<u64> = w
        .proving
        .keys()
        .copied()
        .chain(w.claimed.iter().filter(|(_, c)| c.stale).map(|(o, _)| *o))
        .chain(w.undecided.keys().copied())
        .collect();
    let found = rows_to_judge(
        classify(&orders, &fills, &ours, w.since_ms, window_ms),
        &waiting,
        dropped,
        &w.answered,
    );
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
    now.coins = w.coins.clone();
    now.send_block_ms = w
        .send_block_ms
        .iter()
        .filter(|(k, _)| keys.contains(k))
        .map(|(k, v)| (k.clone(), *v))
        .collect();
    now.last_checked_ms = now_ms;
    // The claims as this check left them: new ones, and the fills each counted.
    for (oid, c) in &w.claimed {
        let entry = now.claimed.entry(*oid).or_insert_with(|| c.clone());
        entry.filled.extend(c.filled.clone());
    }
    now.claimed
        .retain(|_, c| c.at_ms.saturating_add(CLAIM_KEPT_MS) >= now_ms);
    now.unresolved_sends = unresolved;
    now.unread_since_ms = w.unread_since_ms.clone();
    // The start didn't move while this check read (above), so its book is current for every
    // answered row with a time.
    let open_oids: BTreeSet<u64> = orders.iter().filter_map(|o| o["oid"].as_u64()).collect();
    keep_answered(&mut now, &open_oids);
    now.proving = w.proving.clone();
    now.undecided = w.undecided.clone();
    // Claims this check confirmed, dropped or marked stale (R1).
    now.claimed.retain(|oid, _| w.claimed.contains_key(oid));
    for (oid, c) in &w.claimed {
        if let Some(n) = now.claimed.get_mut(oid) {
            n.provisional = c.provisional;
            n.stale = c.stale;
            n.counted = c.counted.clone();
        }
    }
    // A check that ran: the waits and the failing reads start over.
    now.placing_waits = 0;
    now.cant_check_since_ms = 0;
    clear_late_orders(&mut now, &ours, &mined_keys);
    let stop = crate::hl_agent::LocalStop::for_safe(state, safe);
    let result = judge(
        &mut now,
        found,
        now_ms,
        window_ms,
        latest_fill,
        self_trading(state, safe),
        &stop,
    );
    // A fill that waited and is now held as too young to judge: kept until it is judged, as
    // Hyperliquid isn't asked for it again.
    for (oid, u) in waited {
        if now.held.iter().any(|h| h.row.oid == Some(oid)) {
            now.undecided.entry(oid).or_insert(u);
        }
    }
    // A declined signer's stop is only written when its status is next read: until then the saved
    // decline keeps the alert's.
    if !mined_keys.is_empty() && !signer_declined(state, safe) {
        lift_empty_alert(&mut now, &stop);
    }
    // Security C2: rows Orbit can't judge yet make the check "can't check", naming them.
    if !not_judged(&now).is_empty() && (now.last_result == "clean" || now.last_result == "waiting")
    {
        now.last_result = "cant_check".into();
    }
    save_watch(state, safe, &now).map_err(|_| "record_unwritable")?;
    drop(_l);
    let kinds = crate::hl_protective_fills::kinds(store, machine, &protective);
    let shown_ours: BTreeSet<u64> = protective
        .iter()
        .copied()
        .chain(
            now.claimed
                .iter()
                .filter(|(_, c)| !c.provisional && !c.stale)
                .map(|(oid, _)| *oid),
        )
        .collect();
    crate::hl_closed::record(
        state,
        safe,
        &fills,
        &crate::hl_closed::Verdict {
            account: safe,
            protective: &kinds,
            ours: &shown_ours,
            excess: &ours.excess_tids,
            foreign: now
                .foreign
                .iter()
                .chain(&now.noticed)
                .chain(&now.answered)
                .collect(),
        },
        now_ms,
    );
    record_protective_outcomes(
        store,
        machine,
        &protective,
        &fills,
        &orders,
        now_ms,
        |oid| {
            crate::watchdog_hyperliquid::info(
                &http,
                &endpoint,
                json!({"type":"orderStatus","user":user,"oid":oid}),
            )
        },
    )
    .await;
    Ok(result)
}

#[cfg(feature = "write")]
/// Issue 280: what became of Orbit's own stop-loss and take-profit orders, from the reads this
/// check already made, plus at most a few `orderStatus` reads
/// ([`crate::hl_protective_fills::STATUS_READS_PER_CHECK`]). Runs after the judgement is saved;
/// nothing here can change it, and a failure only leaves the rows as they were.
pub async fn record_protective_outcomes<S, SF>(
    store: &std::sync::Mutex<crate::indexer::store::IndexerStore>,
    machine: &str,
    protective: &BTreeSet<u64>,
    fills: &Value,
    orders: &[Value],
    now_ms: u64,
    order_status: S,
) where
    S: Fn(u64) -> SF,
    SF: std::future::Future<Output = Result<Value, &'static str>>,
{
    use crate::hl_protective_fills as pf;
    if protective.is_empty() {
        return;
    }
    let placed = {
        let guard = match store.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        pf::placed(&guard, machine, protective)
    };
    let (filled, ask) = pf::from_reads(&placed, fills, orders, now_ms);
    for (p, fills, partly) in filled {
        pf::record(store, &p, &pf::Outcome::Filled { fills, partly }, now_ms);
    }
    for p in ask {
        match order_status(p.oid)
            .await
            .ok()
            .as_ref()
            .and_then(pf::from_status)
        {
            Some(outcome) => pf::record(store, &p, &outcome, now_ms),
            None => pf::record_asked(store, &p, now_ms),
        }
    }
}

/// R1: each provisional claim against its send as the ledger says now. A send settled success is
/// confirmed when its order was placed in the window after its block (else the claim is
/// dropped); a send no longer listed (reverted, lost or failed) drops its claim; one still
/// unknown past [`PROVISIONAL_HORIZON_MS`] is marked stale. Returns the rows dropped claims had
/// counted as Orbit's: they are judged now.
#[cfg(feature = "write")]
pub fn confirm_provisional(
    w: &mut Watch,
    sends: &[ModuleSend],
    window_ms: u64,
    now_ms: u64,
) -> Vec<Foreign> {
    let mut dropped = Vec::new();
    let blocks = &w.send_block_ms;
    w.claimed.retain(|_, c| {
        if !c.provisional {
            return true;
        }
        match sends.iter().find(|s| s.key == c.send) {
            None => {
                dropped.append(&mut c.counted);
                false
            }
            // Mined (settled success, with or without its block written yet, F1): confirmed
            // against the block's time once it is read.
            Some(s) if s.block.is_some() => match blocks.get(&c.send) {
                Some(b) if c.placed_ms >= *b && c.placed_ms <= b.saturating_add(window_ms) => {
                    c.provisional = false;
                    c.stale = false;
                    c.counted.clear();
                    true
                }
                Some(_) => {
                    dropped.append(&mut c.counted);
                    false
                }
                // Its block time isn't read yet: unchanged until it is.
                None => true,
            },
            Some(s) => {
                c.stale = now_ms
                    > s.sent_from_ms
                        .unwrap_or(0)
                        .saturating_add(PROVISIONAL_HORIZON_MS);
                true
            }
        }
    });
    dropped
}

/// What a check judges: the rows not Orbit's, except those of an order waiting for its proof
/// (Security C1: only that order's rows are set aside; every other row is judged as always),
/// plus the rows of dropped provisional claims, less what the owner answered.
pub fn rows_to_judge(
    classified: Vec<Foreign>,
    waiting: &BTreeSet<u64>,
    dropped: Vec<Foreign>,
    answered: &[Foreign],
) -> Vec<Foreign> {
    classified
        .into_iter()
        .filter(|f| !f.oid.is_some_and(|o| waiting.contains(&o)))
        .chain(dropped)
        .filter(|f| !answered.iter().any(|a| a.same(f)))
        .collect()
}

/// Rows Orbit can't judge yet, for the status: an order that has waited [`UNDECIDED_SHOWN_MS`] for
/// a send that can still arrive or whose block can't be read, late fills whose order's record couldn't be read
/// [`PROVE_FAILS_SHOWN`] times in a row, and the fills of a provisional claim gone stale. Neither
/// Orbit's nor someone else's until settled.
pub fn not_judged(w: &Watch) -> Vec<Foreign> {
    let mut out: Vec<Foreign> = Vec::new();
    for p in w.proving.values().filter(|p| p.fails >= PROVE_FAILS_SHOWN) {
        out.extend(p.fills.iter().map(foreign_fill));
    }
    for c in w.claimed.values().filter(|c| c.stale) {
        out.extend(c.counted.iter().cloned());
    }
    for u in w
        .undecided
        .values()
        .filter(|u| w.last_checked_ms.saturating_sub(u.since_ms) >= UNDECIDED_SHOWN_MS)
    {
        out.extend(u.rows.iter().cloned());
    }
    out
}

/// For agents: rows Orbit can't judge yet (`not_judged`).
pub const NOT_JUDGED_NOTE: &str = "Orbit can't tell yet whether these orders and fills are its own: Hyperliquid's record of the order or the block of Orbit's send couldn't be read, or Orbit's send isn't settled. They count neither as Orbit's nor as someone else's, and Orbit checks again by itself.";

/// The claims Orbit's recorded sends can make, each from its block's time and its market's name
/// (read once each and kept). A send whose block or market can't be read claims nothing and is
/// returned by key, while every other send is checked as normal.
/// A send that already placed its order (a kept claim) claims nothing more.
#[cfg(feature = "write")]
pub async fn resolve_sends<B, F, C, G>(
    sends: &[ModuleSend],
    w: &mut Watch,
    block_ms: &B,
    coin_of: C,
) -> (Vec<SendClaim>, Vec<String>)
where
    B: Fn(u64) -> F,
    F: std::future::Future<Output = Option<u64>>,
    C: Fn(u32) -> G,
    G: std::future::Future<Output = Result<String, &'static str>>,
{
    let mut out = Vec::new();
    let mut unresolved = Vec::new();
    for send in sends {
        // A send that settled success after a provisional claim: only its block time is read,
        // for the claim's confirmation (`confirm_provisional`).
        let confirming = send.block.is_some()
            && w.claimed
                .values()
                .any(|c| c.send == send.key && c.provisional);
        if !confirming && w.claimed.values().any(|c| c.send == send.key) {
            continue;
        }
        if send.provisional && !confirming {
            // R1: no order placed before it was signed is the send's.
            let Some(from_ms) = send.sent_from_ms else {
                unresolved.push(send.key.clone());
                continue;
            };
            let coin = match w.coins.get(&send.asset) {
                Some(c) => c.clone(),
                None => match coin_of(send.asset).await {
                    Ok(c) => {
                        w.coins.insert(send.asset, c.clone());
                        c
                    }
                    Err(_) => {
                        tracing::warn!(
                            "couldn't read the market of one of Orbit's own Hyperliquid orders; asking again at the next check"
                        );
                        unresolved.push(send.key.clone());
                        continue;
                    }
                },
            };
            out.push(SendClaim {
                key: send.key.clone(),
                coin,
                is_buy: send.is_buy,
                cloid: send.cloid,
                sz_wire: send.sz_wire,
                limit_px_wire: send.limit_px_wire,
                from_ms,
                provisional: true,
            });
            continue;
        }
        // No order before the send's own block is the send's. A send whose block isn't recorded
        // claims nothing.
        let Some(block) = send.block else {
            continue;
        };
        let from_ms = match w.send_block_ms.get(&send.key) {
            Some(t) => *t,
            None => match block_ms(block).await {
                Some(t) => {
                    w.send_block_ms.insert(send.key.clone(), t);
                    t
                }
                None => {
                    tracing::warn!(
                        "couldn't read the block time of one of Orbit's own Hyperliquid orders; asking again at the next check"
                    );
                    unresolved.push(send.key.clone());
                    continue;
                }
            },
        };
        if confirming {
            continue;
        }
        let coin = match w.coins.get(&send.asset) {
            Some(c) => c.clone(),
            None => match coin_of(send.asset).await {
                Ok(c) => {
                    w.coins.insert(send.asset, c.clone());
                    c
                }
                Err(_) => {
                    tracing::warn!(
                        "couldn't read the market of one of Orbit's own Hyperliquid orders; asking again at the next check"
                    );
                    unresolved.push(send.key.clone());
                    continue;
                }
            },
        };
        out.push(SendClaim {
            key: send.key.clone(),
            coin,
            is_buy: send.is_buy,
            cloid: send.cloid,
            sz_wire: send.sz_wire,
            limit_px_wire: send.limit_px_wire,
            from_ms,
            provisional: false,
        });
    }
    (out, unresolved)
}

/// Judge what one check found (review H1). A row older than the processing window is judged now,
/// whatever else is recent. A row inside the window may be an order of Orbit's own whose send
/// isn't recorded yet: it is held, and judged once it has waited [`HOLD_CHECKS`] more checks
/// unclaimed. The fills cursor never moves past a held fill.
pub fn judge(
    now: &mut Watch,
    found: Vec<Foreign>,
    now_ms: u64,
    window_ms: u64,
    latest_fill: Option<u64>,
    self_trading: bool,
    stop: &crate::hl_agent::LocalStop,
) -> Checked {
    let mut judged = Vec::new();
    let mut held = Vec::new();
    for f in found {
        let young = f.time_ms != 0 && now_ms.saturating_sub(f.time_ms) <= window_ms;
        if !young {
            judged.push(f);
            continue;
        }
        let checks = now
            .held
            .iter()
            .find(|h| h.row.same(&f))
            .map_or(1, |h| h.checks.saturating_add(1));
        if checks > HOLD_CHECKS {
            judged.push(f);
        } else {
            held.push(Held { row: f, checks });
        }
    }
    now.held = held;
    let result = record_found(now, judged, self_trading, stop);
    if let Some(t) = latest_fill {
        let first_held = now
            .held
            .iter()
            .filter(|h| h.row.kind == "fill")
            .map(|h| h.row.time_ms)
            .min();
        let t = first_held.map_or(t, |h| t.min(h));
        now.fills_from_ms = now.fills_from_ms.max(t);
    }
    if result == Checked::Clean && !now.held.is_empty() {
        if now.last_result == "clean" {
            now.last_result = "waiting".into();
        }
        return Checked::Waiting;
    }
    result
}

/// Note a check that couldn't read, so the status says "can't check" rather than an old "clean".
pub fn record_cant_check(state: &Path, safe: Address, now_ms: u64) {
    let _l = lock();
    if let Some(mut w) = load_watch(state, safe) {
        w.last_checked_ms = now_ms;
        if w.cant_check_since_ms == 0 {
            w.cant_check_since_ms = now_ms;
        }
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

    const CLOID_SPOT: &str = "0x434c4f494400000000000000000a0d70";
    const CLOID_PERP: &str = "0x434c4f49440000000000000000000030";

    /// The HYPE buy: 0.5 at 30 on the 8-decimal wire, with the template's client id.
    fn spot_send() -> SendClaim {
        SendClaim {
            key: "spot-send".into(),
            coin: "@107".into(),
            is_buy: true,
            cloid: u128::from_str_radix(&CLOID_SPOT[2..], 16).unwrap(),
            sz_wire: U256::from(50_000_000u64),
            limit_px_wire: U256::from(3_000_000_000u64),
            from_ms: 5_000,
            provisional: false,
        }
    }

    /// A perp order: buy 0.1 BTC at 3000.
    fn perp_send() -> SendClaim {
        SendClaim {
            key: "perp-send".into(),
            coin: "BTC".into(),
            is_buy: true,
            cloid: u128::from_str_radix(&CLOID_PERP[2..], 16).unwrap(),
            sz_wire: U256::from(10_000_000u64),
            limit_px_wire: U256::from(300_000_000_000u64),
            from_ms: 5_000,
            provisional: false,
        }
    }

    fn ours() -> Ours {
        Ours {
            oids: [7, 8].into(),
            sends: vec![spot_send()],
            ..Ours::default()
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
    /// holding a registered key can reuse one.
    #[test]
    fn a_client_id_alone_is_never_proof() {
        let orders = vec![
            json!({"coin": "@107", "oid": 99, "cloid": CLOID_SPOT, "side": "B", "origSz": "1", "limitPx": "30", "timestamp": 6000}),
        ];
        assert_eq!(
            classify(&orders, &json!([]), &ours(), 1000, 60_000).len(),
            1
        );
    }

    /// A module send claims one order of its market, side and client id, placed from its block to
    /// the processing delay after, at its price or better, adding up to no more than its size.
    #[test]
    fn a_send_claims_one_exact_order() {
        let fill = |coin: &str, side: &str, time: u64, sz: &str, px: &str| json!([{"coin": coin, "oid": 50, "tid": 9, "side": side, "sz": sz, "px": px, "time": time, "cloid": CLOID_SPOT}]);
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
            "size mismatch"
        );
        assert!(
            !none(fill("@107", "B", 6_000, "0.5", "30.1")),
            "worse than its limit"
        );
        let no_cloid = json!([{"coin": "@107", "oid": 50, "tid": 9, "side": "B", "sz": "0.5", "px": "29", "time": 6_000}]);
        assert!(!none(no_cloid), "another client id");
        // Fills of one order add up: over the size sent, the order is foreign.
        let two = json!([
            {"coin": "@107", "oid": 50, "tid": 1, "side": "B", "sz": "0.3", "px": "29", "time": 6_000, "cloid": CLOID_SPOT},
            {"coin": "@107", "oid": 50, "tid": 2, "side": "B", "sz": "0.3", "px": "29", "time": 6_001, "cloid": CLOID_SPOT}
        ]);
        assert_eq!(classify(&[], &two, &ours(), 1000, 60_000).len(), 2);
        assert_eq!(spot_coin(10_107).as_deref(), Some("@107"));
        assert_eq!(spot_coin(10_000).as_deref(), Some("PURR/USDC"));
        assert_eq!(spot_coin(3), None);
    }

    /// A second order reusing a module send's client id after the send is foreign, with the same
    /// parameters or not; two placed at the same moment are both foreign (unclear).
    #[test]
    fn a_reused_client_id_after_the_send_is_foreign() {
        let ours = Ours {
            oids: BTreeSet::new(),
            sends: vec![perp_send()],
            ..Ours::default()
        };
        let order = |oid: u64, sz: &str, px: &str, t: u64| json!({"coin": "BTC", "oid": oid, "cloid": CLOID_PERP, "side": "B", "origSz": sz, "limitPx": px, "timestamp": t});
        let foreign = |orders: Vec<Value>| -> Vec<Option<u64>> {
            classify(&orders, &json!([]), &ours, 1000, 60_000)
                .iter()
                .map(|f| f.oid)
                .collect()
        };
        assert!(foreign(vec![order(70, "0.1", "3000", 5_500)]).is_empty());
        assert_eq!(
            foreign(vec![
                order(70, "0.1", "3000", 5_500),
                order(71, "0.1", "3000", 6_000)
            ]),
            vec![Some(71)],
            "same parameters, later"
        );
        assert_eq!(
            foreign(vec![
                order(70, "0.1", "3000", 5_500),
                order(71, "0.2", "3000", 6_000)
            ]),
            vec![Some(71)],
            "other parameters"
        );
        assert_eq!(
            foreign(vec![
                order(70, "0.1", "3000", 5_500),
                order(71, "0.1", "3000", 5_500)
            ])
            .len(),
            2,
            "unclear"
        );
        assert_eq!(
            foreign(vec![order(70, "0.2", "3000", 5_500)]),
            vec![Some(70)],
            "size"
        );
        assert_eq!(
            foreign(vec![order(70, "0.1", "3001", 5_500)]),
            vec![Some(70)],
            "price"
        );
        assert_eq!(
            foreign(vec![order(70, "0.1", "3000", 4_999)]),
            vec![Some(70)],
            "before the block"
        );
        assert_eq!(
            foreign(vec![
                json!({"coin": "BTC", "oid": 70, "cloid": CLOID_PERP, "side": "B", "origSz": "0.1", "limitPx": "3000"})
            ]),
            vec![Some(70)],
            "no time"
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
            price: None,
            time_ms: 2000 + oid,
        }
    }

    /// "I placed these": the answered rows stay for "who placed it" (owner_confirmed) while their
    /// orders are open, though judging never reaches them again; a check drops those no longer on
    /// the book, so the record can't grow.
    #[test]
    fn answered_orders_read_owner_confirmed_while_open_and_are_dropped_once_gone() {
        let d = tempfile::tempdir().unwrap();
        let safe = Address::repeat_byte(3);
        let stop = crate::hl_agent::LocalStop::for_safe(d.path(), safe);
        let mut w = Watch {
            since_ms: 1,
            ..Watch::default()
        };
        record_found(
            &mut w,
            vec![row("open_order", 5), row("open_order", 6)],
            false,
            &stop,
        );
        acknowledge(d.path(), safe, &mut w).unwrap();
        let after = load_watch(d.path(), safe).unwrap();
        assert_eq!(
            after.since_ms,
            2006 + 1,
            "judging starts past them, as before"
        );
        assert_eq!(placed_by(None, Some(&after), Some(5)), "owner_confirmed");
        assert_eq!(placed_by(None, Some(&after), Some(6)), "owner_confirmed");
        // A check whose book still shows 6: 5 (filled or cancelled) is dropped.
        let mut kept = after.clone();
        keep_answered(&mut kept, &BTreeSet::from([6]));
        assert_eq!(placed_by(None, Some(&kept), Some(5)), "cant_tell");
        assert_eq!(placed_by(None, Some(&kept), Some(6)), "owner_confirmed");
        // A row without a readable time stays: judging skips it by this record.
        let mut untimed = row("open_order", 7);
        untimed.time_ms = 0;
        kept.answered.push(untimed);
        keep_answered(&mut kept, &BTreeSet::new());
        assert_eq!(kept.answered.len(), 1);
        assert_eq!(kept.answered[0].oid, Some(7));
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
        acknowledge(d.path(), safe, &mut w).unwrap();
        assert!(!stop.engaged(), "the alert's own stop is lifted");
        assert!(open_alerts(d.path()).is_empty());
        let after = load_watch(d.path(), safe).unwrap();
        assert_eq!(after.since_ms, 2001 + 1, "only past the rows the owner saw");
        assert_eq!(
            after.fills_from_ms, 0,
            "the fills cursor stays where a check left it"
        );

        // A stop the owner set before the alert stays after the answer.
        stop.engage().unwrap();
        record_found(&mut w, vec![row("open_order", 3)], false, &stop);
        assert!(!w.stopped_by_alert);
        acknowledge(d.path(), safe, &mut w).unwrap();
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
        assert_eq!(w.since_ms, 0, "a dismissal never moves the start");
        assert_eq!(w.answered.len(), 1, "the noticed rows aren't shown again");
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
                at_ms: 100_000,
                ..ModuleSend::default()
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
            words::ALERT_DETAIL_KEY_STAYS_STOPPED,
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
            price: None,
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

    /// A foreign order placed after the alert and before "I placed these" is judged at the next
    /// check: the answer covers only the rows the owner saw, and Orbit stops again.
    #[test]
    fn an_order_placed_before_the_answer_still_alerts() {
        let d = tempfile::tempdir().unwrap();
        let safe = Address::repeat_byte(4);
        let stop = crate::hl_agent::LocalStop::for_safe(d.path(), safe);
        let mut w = Watch {
            since_ms: 1000,
            fills_from_ms: 1000,
            ..Watch::default()
        };
        let first = json!({"coin": "ETH", "oid": 9, "side": "B", "origSz": "5", "timestamp": 2000});
        let found = classify(
            std::slice::from_ref(&first),
            &json!([]),
            &Ours::default(),
            w.since_ms,
            60_000,
        );
        record_found(&mut w, found, false, &stop);
        assert!(stop.engaged());
        // A new foreign order, after the alert, not yet checked.
        let later =
            json!({"coin": "ETH", "oid": 10, "side": "B", "origSz": "5", "timestamp": 2500});
        acknowledge(d.path(), safe, &mut w).unwrap();
        assert!(!stop.engaged());
        // The next check reads both; the answered one is not judged again, the new one is.
        let found: Vec<Foreign> = classify(
            &[first, later],
            &json!([]),
            &Ours::default(),
            w.since_ms,
            60_000,
        )
        .into_iter()
        .filter(|f| !w.answered.iter().any(|a| a.same(f)))
        .collect();
        assert_eq!(
            found.iter().map(|f| f.oid).collect::<Vec<_>>(),
            vec![Some(10)]
        );
        record_found(&mut w, found, false, &stop);
        assert!(stop.engaged(), "Orbit stays stopped");
        assert_eq!(w.last_result, "alert");
    }

    fn foreign_at(kind: &str, oid: u64, time_ms: u64) -> Foreign {
        Foreign {
            kind: kind.into(),
            coin: "BTC".into(),
            oid: Some(oid),
            tid: (kind == "fill").then_some(oid),
            side: Some("B".into()),
            size: Some("0.1".into()),
            price: None,
            time_ms,
        }
    }

    /// Review H1: an order placed every 30 s never hides an older one. Rows older than the
    /// processing window are judged at once; only rows inside it wait.
    #[test]
    fn a_new_order_every_half_minute_never_hides_an_older_foreign_order() {
        let d = tempfile::tempdir().unwrap();
        let stop = crate::hl_agent::LocalStop::for_safe(d.path(), Address::repeat_byte(3));
        let mut w = Watch {
            since_ms: 1,
            last_result: "clean".into(),
            ..Watch::default()
        };
        let window = 60_000;
        let old = foreign_at("open_order", 1, 1_000_000);
        let mut now = 1_000_000 + 10 * 60_000;
        // Every check sees a fresh order placed 30 s ago, beside the old one.
        let mut caught = false;
        for i in 0..4u64 {
            let fresh = foreign_at("open_order", 100 + i, now - 30_000);
            let r = judge(
                &mut w,
                vec![old.clone(), fresh],
                now,
                window,
                None,
                false,
                &stop,
            );
            if i == 0 {
                assert_eq!(
                    r,
                    Checked::Found {
                        new: 1,
                        stopped: true
                    }
                );
                caught = true;
            }
            now += 30_000;
        }
        assert!(caught && stop.engaged());
        assert!(
            w.foreign.iter().any(|f| f.same(&old)),
            "the older order is caught"
        );
        assert_eq!(w.last_result, "alert");
    }

    /// Review LOW 9: a fills answer that isn't a list can't be read as "no fills".
    #[test]
    fn a_fills_answer_that_is_not_a_list_cant_be_checked() {
        assert!(fills_list(&json!([])).unwrap().is_empty());
        for bad in [json!(null), json!({"error": "busy"}), json!("rate limited")] {
            assert_eq!(fills_list(&bad).unwrap_err(), "cant_check", "{bad}");
        }
    }

    /// Review LOW 10: an open alert holds Orbit's key even when its stop couldn't be written.
    #[test]
    fn an_open_alert_holds_the_key_without_the_stop_file() {
        let d = tempfile::tempdir().unwrap();
        let safe = Address::repeat_byte(5);
        assert!(!key_stopped(d.path(), safe));
        let w = Watch {
            machine: "hl".into(),
            foreign: vec![foreign_at("open_order", 1, 5)],
            last_result: "alert".into(),
            ..Watch::default()
        };
        save(d.path(), safe, &w).unwrap();
        assert!(!crate::hl_agent::LocalStop::for_safe(d.path(), safe).engaged());
        assert!(holds_key(d.path(), safe) && key_stopped(d.path(), safe));
    }

    /// Review LOW 11: a damaged record is never started over by the check: it holds the key,
    /// health names it, and only the owner's answer starts it over.
    #[test]
    fn a_damaged_record_fails_closed_until_the_owner_starts_it_over() {
        let d = tempfile::tempdir().unwrap();
        let safe = Address::repeat_byte(6);
        std::fs::create_dir_all(dir(d.path())).unwrap();
        std::fs::write(watch_path(d.path(), safe), b"{not json").unwrap();
        assert!(read_watch(d.path(), safe).is_err());
        assert!(key_stopped(d.path(), safe));
        record_cant_check(d.path(), safe, 9);
        assert!(read_watch(d.path(), safe).is_err(), "never written over");
        let (blocking, _) = health(d.path());
        assert_eq!(blocking[0]["what"], "hyperliquid_check_record_unreadable");
        assert_eq!(blocking[0]["consequence"], RECORD_UNREADABLE);
        start_over(d.path(), safe, "hl", 10).unwrap();
        assert_eq!(read_watch(d.path(), safe).unwrap().unwrap().since_ms, 10);
        assert!(!key_stopped(d.path(), safe));
    }

    /// Review H1: a row inside the window waits, but at most two more checks unclaimed.
    #[test]
    fn a_held_row_still_unclaimed_after_two_more_checks_is_foreign() {
        let d = tempfile::tempdir().unwrap();
        let stop = crate::hl_agent::LocalStop::for_safe(d.path(), Address::repeat_byte(4));
        let mut w = Watch {
            since_ms: 1,
            last_result: "clean".into(),
            ..Watch::default()
        };
        // A row with a time inside the window at every check (the clock read the same).
        let row = foreign_at("fill", 9, 100_000);
        let judge_now = |w: &mut Watch| {
            judge(
                w,
                vec![row.clone()],
                120_000,
                60_000,
                Some(100_000),
                false,
                &stop,
            )
        };
        assert_eq!(judge_now(&mut w), Checked::Waiting);
        assert_eq!(w.last_result, "waiting");
        assert_eq!(
            w.fills_from_ms, 100_000,
            "the cursor stays at the held fill"
        );
        assert_eq!(judge_now(&mut w), Checked::Waiting);
        assert_eq!(
            judge_now(&mut w),
            Checked::Found {
                new: 1,
                stopped: true
            },
            "the third sighting is judged"
        );
        assert!(w.held.is_empty());
        // A held row that was claimed meanwhile (no longer found) is simply dropped.
        let mut w = Watch {
            since_ms: 1,
            ..Watch::default()
        };
        judge(
            &mut w,
            vec![row.clone()],
            120_000,
            60_000,
            None,
            false,
            &stop,
        );
        assert_eq!(
            judge(&mut w, vec![], 180_000, 60_000, None, false, &stop),
            Checked::Clean
        );
        assert!(w.held.is_empty());
    }

    /// Review M4: a resting limit order Orbit placed and claimed stays Orbit's: its fill five
    /// minutes after the send is not flagged. A fill of another order is.
    #[test]
    fn a_resting_order_that_fills_later_stays_orbits() {
        let send = perp_send();
        let resting = json!({"coin": "BTC", "oid": 77, "cloid": CLOID_PERP, "side": "B", "origSz": "0.1", "limitPx": "3000", "timestamp": 6_000});
        let claimed = claims(&[resting], &json!([]), std::slice::from_ref(&send), 60_000);
        assert_eq!(claimed.get(&77).map(String::as_str), Some("perp-send"));
        // Five minutes later the order filled and is no longer open.
        let late = json!([
            {"coin": "BTC", "oid": 77, "tid": 1, "side": "B", "sz": "0.1", "px": "3000", "time": 5_000 + 300_000, "cloid": CLOID_PERP},
            {"coin": "BTC", "oid": 78, "tid": 2, "side": "B", "sz": "0.1", "px": "3000", "time": 5_000 + 300_000}
        ]);
        let ours = Ours {
            oids: claimed.keys().copied().collect(),
            sends: vec![],
            ..Ours::default()
        };
        let found = classify(&[], &late, &ours, 1_000, 60_000);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].oid, Some(78), "the unclaimed fill stays foreign");
    }

    /// Issue 280: a triggered stop-loss fill in the shape Hyperliquid's `userFillsByTime` gives
    /// (every field it sends, `dir` "Close Long", a realised `closedPnl`) under the stop's own order
    /// id stays Orbit's; the same fill under an id Orbit never placed is foreign, as before.
    #[test]
    fn a_triggered_stop_fill_of_orbits_own_stop_is_never_foreign() {
        let stop_fill = |oid: u64| {
            json!([{"coin": "BTC", "px": "61250.0", "sz": "0.01", "side": "A", "time": 5_000,
                    "startPosition": "0.01", "dir": "Close Long", "closedPnl": "-18.75",
                    "hash": "0x00", "oid": oid, "crossed": true, "fee": "0.275625", "tid": 41,
                    "feeToken": "USDC", "twapId": null}])
        };
        let mine = Ours {
            oids: BTreeSet::from([4242]),
            ..Ours::default()
        };
        assert!(classify(&[], &stop_fill(4242), &mine, 1_000, 60_000).is_empty());
        let found = classify(&[], &stop_fill(4243), &mine, 1_000, 60_000);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].oid, Some(4243));
    }

    /// Review R1: Orbit placing an order makes a check wait at most two checks in a row; the next
    /// one judges everything as it is, and a check that ran starts the count over.
    #[test]
    fn waiting_for_orbits_own_order_escalates_after_two_more_checks() {
        let mut w = Watch::default();
        assert!(wait_for_placing(&mut w));
        assert!(wait_for_placing(&mut w));
        assert!(!wait_for_placing(&mut w), "the third check judges");
        w.placing_waits = 0;
        assert!(wait_for_placing(&mut w));
    }

    /// Review R2: a check failing for over 30 minutes is a blocking health item in plain words;
    /// the key is not stopped for it.
    #[test]
    fn a_check_failing_for_half_an_hour_is_blocking_but_keeps_the_key() {
        let d = tempfile::tempdir().unwrap();
        let safe = Address::repeat_byte(7);
        save(
            d.path(),
            safe,
            &Watch {
                machine: "hl".into(),
                last_result: "clean".into(),
                ..Watch::default()
            },
        )
        .unwrap();
        record_cant_check(d.path(), safe, 1_000);
        record_cant_check(d.path(), safe, 1_000 + CANT_CHECK_BLOCKING_MS);
        assert!(health(d.path()).0.is_empty(), "not yet");
        record_cant_check(d.path(), safe, 2_000 + CANT_CHECK_BLOCKING_MS);
        let (blocking, _) = health(d.path());
        assert_eq!(blocking[0]["what"], "hyperliquid_check_not_running");
        assert_eq!(blocking[0]["consequence"], CANT_CHECK_LONG);
        assert!(!key_stopped(d.path(), safe));
    }

    /// Review T1 / M4 / N1, through the same wiring `check` uses: a claimed resting order that
    /// fills later stays Orbit's; the same order modified (size or price) is foreign; fills beyond
    /// the send's size are foreign for the excess.
    #[test]
    fn a_claimed_order_stays_orbits_only_while_it_is_what_was_sent() {
        let resting = |sz: &str, px: &str| json!({"coin": "BTC", "oid": 77, "cloid": CLOID_PERP, "side": "B", "origSz": sz, "limitPx": px, "timestamp": 6_000});
        let fill = |tid: u64, sz: &str, t: u64| json!({"coin": "BTC", "oid": 77, "tid": tid, "side": "B", "sz": sz, "px": "3000", "time": t, "cloid": CLOID_PERP});
        let first = |w: &mut Watch| {
            let mut ours = Ours {
                sends: vec![perp_send()],
                ..Ours::default()
            };
            apply_claims(
                w,
                &mut ours,
                &[resting("0.1", "3000")],
                &json!([]),
                60_000,
                7_000,
            );
            assert!(ours.oids.contains(&77));
            assert_eq!(w.claimed[&77].sz_wire, perp_send().sz_wire.to_string());
        };
        let later = |w: &mut Watch, orders: &[Value], fills: Value| {
            // A later check: the send already holds its claim, so it claims nothing new.
            let mut ours = Ours::default();
            apply_claims(w, &mut ours, orders, &fills, 60_000, 400_000);
            classify(orders, &fills, &ours, 1_000, 60_000)
        };
        // Unchanged, filled five minutes later: Orbit's.
        let mut w = Watch::default();
        first(&mut w);
        assert!(later(&mut w, &[], json!([fill(1, "0.1", 305_000)])).is_empty());
        // Modified size: the open order is foreign.
        let mut w = Watch::default();
        first(&mut w);
        let found = later(&mut w, &[resting("5", "3000")], json!([]));
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].oid, Some(77));
        // Modified price: foreign too.
        let mut w = Watch::default();
        first(&mut w);
        assert_eq!(later(&mut w, &[resting("0.1", "9000")], json!([])).len(), 1);
        // Overfill: the fill past the send's size is foreign, across checks too.
        let mut w = Watch::default();
        first(&mut w);
        assert!(later(&mut w, &[], json!([fill(1, "0.06", 300_000)])).is_empty());
        let found = later(
            &mut w,
            &[],
            json!([fill(1, "0.06", 300_000), fill(2, "0.06", 310_000)]),
        );
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].tid, Some(2), "only the excess is foreign");
    }

    /// Review M7: a send whose block or market can't be read claims nothing and is named; the
    /// other sends are resolved as normal.
    #[tokio::test]
    async fn a_send_that_cant_be_resolved_claims_nothing_and_the_rest_is_checked() {
        let send = |key: &str, asset: u32, block: u64| ModuleSend {
            key: key.into(),
            cloid: 1,
            asset,
            is_buy: true,
            sz_wire: U256::from(1u8),
            limit_px_wire: U256::from(1u8),
            block: Some(block),
            at_ms: 0,
            ..ModuleSend::default()
        };
        let sends = vec![
            send("ok", 0, 10),
            send("bad-block", 0, 11),
            send("bad-asset", 999_999, 12),
        ];
        let mut w = Watch::default();
        let block_ms = |b: u64| async move { (b != 11).then_some(b * 1000) };
        let (claims, unresolved) = resolve_sends(&sends, &mut w, &block_ms, |asset| async move {
            if asset == 0 {
                Ok("BTC".to_string())
            } else {
                Err("cant_check")
            }
        })
        .await;
        assert_eq!(claims.len(), 1);
        assert_eq!(claims[0].key, "ok");
        assert_eq!(
            unresolved,
            vec!["bad-block".to_string(), "bad-asset".to_string()]
        );
        assert!(!w.coins.contains_key(&999_999), "a failed read is not kept");
        // A send that already placed its order claims nothing more.
        w.claimed.insert(
            5,
            Claimed {
                send: "ok".into(),
                at_ms: 0,
                ..Claimed::default()
            },
        );
        let (claims, _) = resolve_sends(&sends[..1], &mut w, &block_ms, |_| async {
            Ok("BTC".to_string())
        })
        .await;
        assert!(claims.is_empty());
        assert!(unresolved_note(2).contains("2 of its own"));
    }

    /// #332 (C3'): an unconfirmed stop-loss send holds the watch as a send in progress, with no
    /// pass running and across a restart (it is read from the intent file), for at most
    /// HOLD_CHECKS checks in a row; then a check judges. A send the pass settled (its row adopted,
    /// its order id recorded) or one older than two minutes never holds it.
    #[cfg(feature = "write")]
    #[test]
    fn an_unconfirmed_stop_send_holds_the_watch_within_its_bound() {
        use crate::tools::perp_stops::{Intent, UNCONFIRMED_WATCH_MS, save_intent};
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        let safe = Address::repeat_byte(7);
        let now = 10_000_000;
        save_watch(state, safe, &Watch::default()).unwrap();
        let intent = |unconfirmed: Option<u64>| -> Intent {
            let mut i: Intent = serde_json::from_value(json!({
                "intent_id": "1-a", "confirm_hash": alloy::primitives::B256::ZERO,
                "preview_id": "p", "entry_cloid": "0x01", "safe": safe, "created_at_ms": 1
            }))
            .unwrap();
            i.unconfirmed_ms = unconfirmed;
            i
        };
        let judged = |state: &Path| {
            let mut w = read_watch(state, safe).unwrap().unwrap();
            w.placing_waits = 0;
            save_watch(state, safe, &w).unwrap();
        };
        assert!(
            !waits_for_a_send(state, safe, now, false).unwrap(),
            "nothing in progress"
        );
        // A late row can still land: the next checks wait, the third judges.
        save_intent(state, &intent(Some(now - 5_000))).unwrap();
        assert!(waits_for_a_send(state, safe, now, false).unwrap());
        assert!(waits_for_a_send(state, safe, now + 60_000, false).unwrap());
        assert!(
            !waits_for_a_send(state, safe, now + 120_000, false).unwrap(),
            "an unconfirmed send that never resolves: the third check judges"
        );
        // Adopted and recorded: the settle cleared it; nothing holds the next check.
        judged(state);
        save_intent(state, &intent(None)).unwrap();
        assert!(!waits_for_a_send(state, safe, now, false).unwrap());
        // Older than two minutes: never holds the watch.
        judged(state);
        save_intent(state, &intent(Some(now - UNCONFIRMED_WATCH_MS))).unwrap();
        assert!(!waits_for_a_send(state, safe, now, false).unwrap());
        // A send right now still holds it, as before.
        assert!(waits_for_a_send(state, safe, now, true).unwrap());
    }

    // ───────────── Orbit always recognises its own orders (second candidate) ─────────────

    fn late_fill(oid: u64, tid: u64, time: u64) -> Value {
        json!({"coin": "BTC", "side": "B", "px": "2999.0", "sz": "0.1", "oid": oid, "tid": tid,
               "cloid": CLOID_PERP, "time": time})
    }

    fn record(oid: u64, placed: u64, sz: &str, px: &str) -> Value {
        json!({"status": "order", "order": {"order": {"coin": "BTC", "side": "B", "oid": oid,
               "cloid": CLOID_PERP, "origSz": sz, "limitPx": px, "timestamp": placed},
               "status": "filled"}})
    }

    /// The claim and judging of one check, as `check` wires them, with the order's record (if it
    /// was read) given as a proof row.
    fn judged_with(sends: Vec<SendClaim>, fills: &Value, proof: Option<Value>) -> Vec<Foreign> {
        let mut w = Watch::default();
        let mut ours = Ours {
            sends,
            ..Ours::default()
        };
        let orders: Vec<Value> = proof.into_iter().collect();
        apply_claims(&mut w, &mut ours, &orders, fills, 60_000, 700_000);
        classify(&[], fills, &ours, 0, 60_000)
    }

    /// Pin 1: a resting limit no check saw open (Orbit wasn't running), filled 10 minutes after its
    /// block, then Orbit starts: the fill is late, the order's record proves the send placed it in
    /// the window with exactly what it sent, and nothing is foreign.
    #[test]
    fn a_resting_order_never_seen_open_and_filled_late_is_orbits_own() {
        let fills = json!([late_fill(77, 7001, 605_000)]);
        assert_eq!(
            late_fills(&fills, &[perp_send()], &BTreeMap::new(), 60_000),
            [(77, "perp-send".to_string())].into()
        );
        // Without the record (today), the late fill is foreign.
        assert_eq!(judged_with(vec![perp_send()], &fills, None).len(), 1);
        let proof = proof_row(&record(77, 6_000, "0.1", "3000.0"), 77).unwrap();
        let found = judged_with(vec![perp_send()], &fills, Some(proof));
        assert!(found.is_empty(), "{found:?}");
    }

    /// Pin 2: the record proves nothing else: placed after the window, another size or another
    /// limit price, the fill stays foreign (a client id alone is never proof).
    #[test]
    fn a_record_that_differs_from_the_send_proves_nothing() {
        let fills = json!([late_fill(77, 7001, 605_000)]);
        for answer in [
            record(77, 125_000, "0.1", "3000.0"),
            record(77, 6_000, "0.2", "3000.0"),
            record(77, 6_000, "0.1", "3100.0"),
        ] {
            let proof = proof_row(&answer, 77).unwrap();
            assert_eq!(
                judged_with(vec![perp_send()], &fills, Some(proof)).len(),
                1,
                "{answer}"
            );
        }
    }

    /// Pins 3 and 4: a failed read or `unknownOid` proves nothing either way; only that order's
    /// fills are set aside (not Orbit's, not judged), and after repeated failures the status
    /// names them. Security C1: a foreign fill of another order in the same check is still judged.
    #[test]
    fn an_unread_record_sets_aside_only_its_own_order_and_is_named() {
        assert_eq!(proof_row(&json!({"status": "unknownOid"}), 77), None);
        assert_eq!(proof_row(&json!({"error": "rate limited"}), 77), None);
        assert_eq!(proof_row(&record(78, 6_000, "0.1", "3000.0"), 77), None);
        let mine = late_fill(77, 7001, 605_000);
        let theirs = json!({"coin": "ETH", "side": "A", "px": "3.0", "sz": "1", "oid": 99,
                            "tid": 9901, "cloid": null, "time": 606_000});
        let fills = json!([mine.clone(), theirs]);
        let classified = judged_with(vec![perp_send()], &fills, None);
        assert_eq!(classified.len(), 2);
        let found = rows_to_judge(classified, &[77].into(), vec![], &[]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].oid, Some(99), "the other order is judged");
        let mut w = Watch::default();
        w.proving.insert(
            77,
            Proving {
                send: "perp-send".into(),
                fills: vec![mine],
                fails: PROVE_FAILS_SHOWN - 1,
            },
        );
        assert!(not_judged(&w).is_empty(), "not named before the bound");
        w.proving.get_mut(&77).unwrap().fails = PROVE_FAILS_SHOWN;
        let named = not_judged(&w);
        assert_eq!(named.len(), 1);
        assert_eq!(
            (
                named[0].coin.as_str(),
                named[0].side.as_deref(),
                named[0].size.as_deref(),
                named[0].time_ms
            ),
            ("BTC", Some("B"), Some("0.1"), 605_000),
            "Security C2: market, side, size and time"
        );
    }

    /// Pin 5: the first resting order on a HIP-3 dex the account never traded is read open (its
    /// send's dex is read).
    #[test]
    fn a_sends_own_hip3_dex_is_read() {
        let mut gold = perp_send();
        gold.coin = "xyz:GOLD".into();
        assert_eq!(send_dexes(&[gold, perp_send()]), ["xyz".to_string()].into());
    }

    /// An order seen open in its window with a fill that came later, in the same check: the fill is
    /// the order's (today the late fill spoiled the open row and both read foreign).
    #[test]
    fn a_fill_after_the_window_of_an_order_seen_open_is_its_own() {
        let open = json!({"coin": "BTC", "side": "B", "oid": 77, "cloid": CLOID_PERP,
                          "origSz": "0.1", "limitPx": "3000.0", "timestamp": 6_000});
        let fills = json!([late_fill(77, 7001, 605_000)]);
        let found = judged_with(vec![perp_send()], &fills, Some(open));
        assert!(found.is_empty(), "{found:?}");
    }

    fn provisional_send() -> SendClaim {
        SendClaim {
            from_ms: 5_000,
            provisional: true,
            ..perp_send()
        }
    }

    /// Pin 6 (R1): a send whose outcome isn't known yet claims its order provisionally (here placed
    /// 2 s after it was signed, filled at once); settled success with the order placed in the
    /// window after its block, the claim is confirmed; settled reverted or lost (gone from the
    /// ledger's sends), the claim is dropped and the fill it counted is judged; still unknown past
    /// the horizon, it is shown as not judged.
    #[test]
    fn a_send_whose_outcome_is_not_known_yet_claims_provisionally() {
        let fill = json!({"coin": "BTC", "side": "B", "px": "2999.0", "sz": "0.1", "oid": 77,
                          "tid": 7001, "cloid": CLOID_PERP, "time": 7_000});
        let fills = json!([fill]);
        let claim = |w: &mut Watch| {
            let mut ours = Ours {
                sends: vec![provisional_send()],
                ..Ours::default()
            };
            apply_claims(w, &mut ours, &[], &fills, 60_000, 8_000);
            classify(&[], &fills, &ours, 0, 60_000)
        };
        let unresolved = ModuleSend {
            key: "perp-send".into(),
            provisional: true,
            sent_from_ms: Some(5_000),
            ..ModuleSend::default()
        };
        // Claimed while unknown, and the fill counted.
        let mut w = Watch::default();
        assert!(claim(&mut w).is_empty());
        assert!(w.claimed[&77].provisional);
        assert_eq!(w.claimed[&77].counted.len(), 1);
        // Success, placed 1 s after its block: confirmed.
        let mut ok = w.clone();
        ok.send_block_ms.insert("perp-send".into(), 6_000);
        let settled = ModuleSend {
            provisional: false,
            sent_from_ms: None,
            block: Some(42),
            ..unresolved.clone()
        };
        assert!(
            confirm_provisional(&mut ok, std::slice::from_ref(&settled), 60_000, 9_000).is_empty()
        );
        assert!(!ok.claimed[&77].provisional);
        // Success, but the order was placed before the block: dropped, the fill judged.
        let mut early = w.clone();
        early.send_block_ms.insert("perp-send".into(), 7_500);
        assert_eq!(
            confirm_provisional(&mut early, &[settled], 60_000, 9_000).len(),
            1
        );
        assert!(early.claimed.is_empty());
        // Reverted or lost: no longer among the sends: dropped, the fill judged.
        let mut gone = w.clone();
        assert_eq!(confirm_provisional(&mut gone, &[], 60_000, 9_000).len(), 1);
        assert!(gone.claimed.is_empty());
        // Unknown past the horizon: kept, stale, named.
        let mut stale = w.clone();
        let late = 5_000 + PROVISIONAL_HORIZON_MS + 1;
        assert!(
            confirm_provisional(&mut stale, std::slice::from_ref(&unresolved), 60_000, late)
                .is_empty()
        );
        assert!(stale.claimed[&77].stale);
        assert_eq!(not_judged(&stale).len(), 1);
        assert!(
            rows_to_judge(
                vec![foreign_fill(&json!({"oid": 77, "tid": 7002}))],
                &[77].into(),
                vec![],
                &[]
            )
            .is_empty()
        );
        // An order placed before the send was signed is never its own.
        let mut before = Watch::default();
        let early_fills = json!([{"coin": "BTC", "side": "B", "px": "2999.0", "sz": "0.1",
                                  "oid": 78, "tid": 7801, "cloid": CLOID_PERP, "time": 4_000}]);
        let mut ours = Ours {
            sends: vec![provisional_send()],
            ..Ours::default()
        };
        apply_claims(&mut before, &mut ours, &[], &early_fills, 60_000, 8_000);
        assert!(before.claimed.is_empty());
    }

    /// Security F1: a provisional claim whose send settled success before its block was written
    /// (only `core_order_sent` in the row, the block number set by reconcile) is neither dropped
    /// nor alerted: it is confirmed once the block's time is read.
    #[test]
    fn a_send_settled_before_its_block_is_written_keeps_its_claim() {
        let mut w = Watch::default();
        w.claimed.insert(
            77,
            Claimed {
                send: "perp-send".into(),
                provisional: true,
                placed_ms: 7_000,
                counted: vec![foreign_fill(
                    &json!({"oid": 77, "tid": 7001, "time": 7_000}),
                )],
                ..Claimed::default()
            },
        );
        let row = crate::indexer::store::ExecutionRow {
            idempotency_key: "perp-send".into(),
            machine: "m".into(),
            initiator: "agent".into(),
            sim_receipt_id: "sim".into(),
            tx_hash: Some("0x01".into()),
            status: "success".into(),
            gas_used: None,
            block: Some(42),
            decoded_events_json: "[]".into(),
            result_json: json!({"core_order_sent": {"sent_from_ms": 5_000, "order": {
                "cloid": CLOID_PERP, "asset": 0, "is_buy": true, "sz_wire": "10000000",
                "limit_px_wire": "300000000000"}}})
            .to_string(),
            ts_unix: 9,
            policy_json: None,
        };
        let sends = module_sends(&[row]);
        assert_eq!(
            sends.len(),
            1,
            "a success row with only what it sent is still a send"
        );
        assert!(sends[0].provisional && sends[0].block == Some(42));
        // Block time not read yet: held, nothing judged.
        assert!(confirm_provisional(&mut w, &sends, 60_000, 9_000).is_empty());
        assert!(w.claimed[&77].provisional);
        // Read: placed 1 s after it, confirmed.
        w.send_block_ms.insert("perp-send".into(), 6_000);
        assert!(confirm_provisional(&mut w, &sends, 60_000, 9_000).is_empty());
        assert!(!w.claimed[&77].provisional);
    }

    /// R1: the ledger's unresolved row with what it sent is a provisional send; a reverted one is
    /// none.
    #[test]
    fn an_unresolved_row_is_a_provisional_send() {
        let sent = json!({"core_order_sent": {"sent_from_ms": 5_000, "order": {
            "cloid": CLOID_PERP, "asset": 0, "is_buy": true, "sz_wire": "10000000",
            "limit_px_wire": "300000000000"}}});
        let row = |status: &str| crate::indexer::store::ExecutionRow {
            idempotency_key: format!("k-{status}"),
            machine: "m".into(),
            initiator: "agent".into(),
            sim_receipt_id: "sim".into(),
            tx_hash: Some("0x01".into()),
            status: status.into(),
            gas_used: None,
            block: None,
            decoded_events_json: "[]".into(),
            result_json: sent.to_string(),
            ts_unix: 9,
            policy_json: None,
        };
        let sends = module_sends(&[row("pending"), row("dropped"), row("reverted"), row("lost")]);
        assert_eq!(sends.len(), 2);
        assert!(
            sends
                .iter()
                .all(|s| s.provisional && s.sent_from_ms == Some(5_000))
        );
    }
}
