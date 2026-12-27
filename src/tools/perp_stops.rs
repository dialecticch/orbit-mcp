//! A stop-loss given with a perp order, placed by Orbit after the order fills.
//!
//! The stop is part of `prepare_perp_order`'s preview. That preview is recorded, and its hash is
//! what the confirm (the `execute_action` of the same call) binds to. Before the entry is sent,
//! Orbit writes an intent that holds references only (intent id, the preview's hash and id, the
//! entry's client order id, the Safe, when). Every pass re-derives everything else from the
//! recorded preview and checks its hash; on any mismatch it places nothing and says so.
//!
//! Placing goes through the protective path's three layers: a [`ProtectiveOrder`] whose side and
//! size come from the position read in the same pass, the scope check before signing, and the
//! exchange's reduce-only. The stop follows the live position's size: when the position grows
//! (a later fill) or shrinks (a partial close), a stop of the new size is placed first and the
//! old one cancelled only once the new one is read back; a replacement never loosens the
//! trigger. A position gone to zero gets no cancel: the stop is left to the exchange's
//! reduce-only, and the intent closes. A stop on the profit side (a long's at or above its average entry, a short's at or below)
//! is refused, at the preview and again at placing. A trigger the price already passed is still
//! placed: that is what a stop is for.
//!
//! The entry path itself can't carry the stop: the Safe sends its order through CoreWriter's
//! limit-order action, which has no grouping and no trigger fields (`CoreLimitOrder`), so an entry
//! with an attached stop child can't be expressed there. A filled entry gets its stop from the
//! confirming call (a market entry, after a bounded wait) or from the next pass of an acting Orbit.
//!
//! No duplicates after a crash: the stop's client order id comes from the intent id, and every
//! pass reads the open orders before placing. Success is the order read back, never an HTTP 200.
use super::hl_pause::{Asks, Pause};
use super::protective_orders::{
    Authority, OpenRow, Refusal, Venue, cancel_rows, dex_of_coin, registration, stop_slippage,
};
use crate::hl_exchange::{
    PositionToGuard, ProtectiveAction, ProtectiveGrouping, ProtectiveOrder, WireDecimal,
    cloid_text, decimal_text, to_price_grid,
};
use crate::packages::ProtectiveKind;
use alloy::primitives::{Address, B256, keccak256};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// The stop as the person or agent gave it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum StopAsk {
    /// A trigger price, on the market's price grid.
    Price(WireDecimal),
    /// A distance from the fill price (the position's average entry), in basis points.
    Percent(u32),
}

/// A percentage as typed ("5", "2.5", "0.25") in basis points; `None` unless it is above 0 and
/// below 100 with at most two decimals.
pub(crate) fn percent_bps(text: &str) -> Option<u32> {
    let t = text.trim().trim_end_matches('%').trim();
    let (whole, frac) = t.split_once('.').unwrap_or((t, ""));
    if whole.is_empty()
        || frac.len() > 2
        || !whole
            .bytes()
            .chain(frac.bytes())
            .all(|b| b.is_ascii_digit())
        || whole.len() > 2
    {
        return None;
    }
    let bps = whole.parse::<u32>().ok()? * 100 + format!("{frac:0<2}").parse::<u32>().ok()?;
    (bps > 0 && bps < 10_000).then_some(bps)
}

/// What the confirm binds to. Recorded at the preview; the pass reads only this, checked by hash.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StopPreview {
    pub safe: Address,
    pub chain_id: u64,
    pub coin: String,
    pub asset: u32,
    pub sz_decimals: u32,
    pub entry_is_buy: bool,
    /// The entry's client order id, `0x` and 32 hex digits.
    pub entry_cloid: String,
    /// The entry's time in force: `gtc`, `ioc` or `alo`.
    pub entry_tif: String,
    /// keccak256 of the entry's exact `call` JSON.
    pub entry_call_hash: B256,
    pub stop_price: Option<String>,
    pub stop_percent_bps: Option<u32>,
    /// A position on this coin already existed at the preview: the stop covers all of it.
    pub whole_position: bool,
    /// The signed position size the preview read, before the order was sent. A first read after
    /// the fill that still shows exactly this size lags the fill (#328). `None` in older records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_before: Option<String>,
    pub created_at_ms: u64,
}

impl StopPreview {
    pub fn ask(&self) -> Option<StopAsk> {
        match (&self.stop_price, self.stop_percent_bps) {
            (Some(p), None) => WireDecimal::parse(p).ok().map(StopAsk::Price),
            (None, Some(bps)) if bps > 0 && bps < 10_000 => Some(StopAsk::Percent(bps)),
            _ => None,
        }
    }
    /// The hash the confirm binds to: every field, in a fixed order.
    pub fn confirm_hash(&self) -> B256 {
        keccak256(serde_json::to_vec(self).unwrap_or_default())
    }
    /// The preview's id: its moment and the start of its hash.
    pub fn preview_id(&self) -> String {
        let h = self.confirm_hash();
        format!(
            "{}-{}",
            self.created_at_ms,
            alloy::hex::encode(&h.as_slice()[..8])
        )
    }
}

/// The hash of an entry `call`, the key a pending stop preview is found by at the confirm. Over the
/// call's values, not their spelling: `"1.0"`, `"1"` and `1` are the same.
pub(crate) fn call_hash(call: &Value) -> B256 {
    keccak256(serde_json::to_vec(&one_spelling(call)).unwrap_or_default())
}

/// `v` with each plain decimal and each yes/no in one spelling: the one a prepared call already
/// has, so its hash is the hash of the call as prepared. Anything else is left as it is.
fn one_spelling(v: &Value) -> Value {
    match v {
        Value::Object(o) => o
            .iter()
            .map(|(k, v)| (k.clone(), one_spelling(v)))
            .collect::<serde_json::Map<_, _>>()
            .into(),
        Value::Array(a) => a.iter().map(one_spelling).collect(),
        Value::Number(n) => plain_decimal(&n.to_string()).map_or_else(|| v.clone(), Value::from),
        Value::String(s) => match s.trim() {
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            t => plain_decimal(t).map_or_else(|| v.clone(), Value::from),
        },
        _ => v.clone(),
    }
}

/// `1`, `01` and `1.0` as `1`; `None` for anything but digits with at most one point.
fn plain_decimal(s: &str) -> Option<String> {
    let (whole, fraction) = s.split_once('.').unwrap_or((s, "0"));
    let digits = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
    if !digits(whole) || !digits(fraction) {
        return None;
    }
    let whole = match whole.trim_start_matches('0') {
        "" => "0",
        w => w,
    };
    Some(match fraction.trim_end_matches('0') {
        "" => whole.to_owned(),
        f => format!("{whole}.{f}"),
    })
}

/// The intent: references only. Nothing in it is a value the stop is built from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Intent {
    pub intent_id: String,
    pub confirm_hash: B256,
    pub preview_id: String,
    pub entry_cloid: String,
    pub safe: Address,
    pub created_at_ms: u64,
    /// Where it stands: `waiting` | `guarding` | `refused` | `stale`. A placed stop keeps its
    /// intent in `guarding`, so later passes keep the stop equal to the live position; closed
    /// positions and dropped entries remove the intent.
    #[serde(default = "waiting")]
    pub state: String,
    /// The last reason code, for the status and Needs you.
    #[serde(default)]
    pub reason: Option<String>,
    /// How many times the stop was replaced by one of a new size: picks the client order id.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub generation: u32,
    /// The order id of the stop on the book, once placed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_oid: Option<u64>,
    /// The review the entry waits on (veto window or the owner's approval), while it waits.
    /// The intent is not judged by the arrival clock until the review has sent the entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_id: Option<String>,
    /// When the entry was sent (or seen sent by its review): the arrival clock starts here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_at_ms: Option<u64>,
    /// For a send whose outcome its review couldn't settle: the entry may still arrive until then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arrive_by_ms: Option<u64>,
    /// When a position read first found no position for this entry. One read never ends the stop:
    /// it ends only if a read at least [`NO_POSITION_RECHECK_MS`] later still finds none. Any read
    /// that finds the position clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_position_seen_ms: Option<u64>,
    /// When a read first put a percentage stop's trigger already past the price. A first read
    /// after the fill can still show the old average entry; the stop is sent only on a read at
    /// least [`NO_POSITION_RECHECK_MS`] later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crossed_seen_ms: Option<u64>,
    /// When a send was last left unconfirmed (no answer, or not read back). Until
    /// [`UNCONFIRMED_SETTLE_MS`] after it, a pass that doesn't find the stop on the book signs
    /// nothing new: the first send can still land, and a second one with the same id would be a
    /// twin. Cleared once a stop is on the book.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unconfirmed_ms: Option<u64>,
    /// What this intent signed for each stop id, written before each signing (#332). Only a row
    /// that matches one of these is taken as this intent's own stop, and only such a row is ever
    /// cancelled as an earlier one. `None`: an intent saved before 0.1.19, which keeps the earlier
    /// rule and never steps over another row's id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sends: Option<Vec<SentRecord>>,
    /// How many stop ids this intent stepped over because another order held them (#332): at most
    /// [`STEP_OVERS_MAX`].
    #[serde(default, skip_serializing_if = "is_zero")]
    pub step_overs: u32,
    /// The order that holds this stop's id while the stop waits on `stop_id_in_use` (#332): Needs
    /// you names it the way the orders alert does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_by: Option<crate::hl_monitor::Foreign>,
    /// The entry's idempotency key: a same-key retry finds this intent again, and an intent kept
    /// after a send with an unknown outcome reads its operation by it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
    /// When execute's send came back with an unknown outcome and the intent was kept for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub send_unknown_at_ms: Option<u64>,
    /// Hyperliquid refused this stop's placement: since when, the last send, and its words (for
    /// the agent only). Cleared by a stop on the book or a send that wasn't refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<Refusals>,
    /// Hyperliquid kept refusing to resize this guarding stop to the grown position for
    /// [`REFUSED_MAX_MS`]: since then Orbit keeps the stop at its old size and stops trying (#376).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resize_ended_ms: Option<u64>,
}

/// Placements Hyperliquid refused in a row. At most one send a pass ([`PassHooks::refused_gap_ms`]),
/// and [`REFUSED_MAX_MS`] after the first refusal the stop ends as not placed ("rejected").
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Refusals {
    pub first_ms: u64,
    pub last_ms: u64,
    /// Hyperliquid's words, through [`refusal_text`]. Never shown on the owner page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// How long a stop Hyperliquid keeps refusing is tried: the bound an unknown send already has.
pub(crate) const REFUSED_MAX_MS: u64 = UNKNOWN_SEND_MAX_MS;

/// A pass's refusal on the intent's record, and the step it ends as. `refusal`: this pass sent
/// and Hyperliquid refused (its words, if any). A stop on the book or a send that wasn't refused
/// clears the record. A stop not yet placed that is still refused [`REFUSED_MAX_MS`] after the
/// first refusal ends as not placed ("rejected"); a guarding stop keeps the one on the book.
pub(crate) fn note_refusal(
    intent: &mut Intent,
    refusal: Option<Option<String>>,
    step: Step,
    now_ms: u64,
) -> Step {
    if let Some(text) = refusal {
        let earlier = intent.refused.take();
        intent.refused = Some(Refusals {
            first_ms: earlier.as_ref().map_or(now_ms, |r| r.first_ms),
            last_ms: now_ms,
            text: text.or_else(|| earlier.and_then(|r| r.text)),
        });
    } else if matches!(step, Step::Placed { .. } | Step::Unconfirmed) {
        intent.refused = None;
    }
    match (&step, &intent.refused) {
        (Step::Waiting("rejected"), Some(r))
            if intent.state != "guarding"
                && now_ms.saturating_sub(r.first_ms) >= REFUSED_MAX_MS =>
        {
            Step::Stale("rejected")
        }
        // A guarding stop's resize, bounded the same way (#376): the stop on the book stays at its
        // old size and Orbit stops trying; Needs you says so.
        (Step::Waiting("rejected"), Some(r))
            if intent.state == "guarding"
                && now_ms.saturating_sub(r.first_ms) >= REFUSED_MAX_MS =>
        {
            intent.resize_ended_ms.get_or_insert(now_ms);
            step
        }
        _ => step,
    }
}

/// Whether a step keeps a call's quick loop going. A refused stop is settled for the call: its
/// next send waits for a later pass.
pub(crate) fn keeps_call_open(step: &Step) -> bool {
    matches!(step, Step::Waiting(_) | Step::Unconfirmed) && *step != Step::Waiting("rejected")
}

/// Hyperliquid's refusal words, safe to hand to an agent: printable characters only (no control
/// or markup characters), whitespace collapsed, at most 160 characters. None when nothing is left.
pub(crate) fn refusal_text(raw: &str) -> Option<String> {
    let kept: String = raw
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| {
            !c.is_control()
                && !matches!(
                    c,
                    '<' | '>' | '&' | '`' | '\\' | '{' | '}' | '[' | ']' | '|' | '*' | '_' | '#'
                )
        })
        .collect();
    let text: String = kept
        .split(' ')
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(160)
        .collect();
    (!text.is_empty()).then_some(text)
}

/// One stop this intent signed, saved before the signing (#332).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SentRecord {
    pub generation: u32,
    pub coin: String,
    pub is_buy: bool,
    pub size: String,
    pub trigger: String,
}

/// The send records kept per intent: the newest ones.
pub(crate) const SENT_RECORDS_KEPT: usize = 8;
/// How many stop ids an intent steps over before it waits and asks the owner (#332).
pub(crate) const STEP_OVERS_MAX: u32 = 2;

/// How long after a first "no position" read a second one must also find none before the stop is
/// ended as not placed: a position read that lags the fill must not leave the position unguarded.
pub(crate) const NO_POSITION_RECHECK_MS: u64 = 3_000;

/// How long after an unconfirmed send a pass waits before it signs a new stop: longer than the
/// exchange call's own 8 s timeout, so a send that was still on its way has landed or failed.
pub(crate) const UNCONFIRMED_SETTLE_MS: u64 = 10_000;
/// Waiting for an unconfirmed send to show on the book before anything new is signed.
pub(crate) const UNCONFIRMED_RECHECK: &str = "unconfirmed_recheck";
/// A row with this stop's client order id is on the book but is not the stop Orbit would send:
/// nothing is sent and the row is left to the order watch.
pub(crate) const STOP_ID_IN_USE: &str = "stop_id_in_use";

/// A read found no position: the stop ends only on a second such read at least
/// [`NO_POSITION_RECHECK_MS`] after the first; until then it waits.
fn no_position(intent: &Intent, now_ms: u64) -> Step {
    match intent.no_position_seen_ms {
        Some(first) if now_ms.saturating_sub(first) >= NO_POSITION_RECHECK_MS => {
            Step::Stale("no_position")
        }
        _ => Step::Waiting(POSITION_NOT_SEEN),
    }
}

/// The waiting reason after one read put a percentage stop already past the price.
pub(crate) const CROSSED_RECHECK: &str = "crossed_recheck";

/// The waiting reason after one read found no position.
pub(crate) const POSITION_NOT_SEEN: &str = "position_not_seen";

/// The waiting reason after the first stop's read didn't reflect the fill (#328): it still showed
/// the size from before the order, or the other side. It shares the no-position timer: a read at
/// least [`NO_POSITION_RECHECK_MS`] later decides, and does what 0.1.18 does if it still lags.
pub(crate) const FILL_NOT_SEEN: &str = "fill_not_seen";

/// A first post-fill read already waited at least [`NO_POSITION_RECHECK_MS`] for the fill.
fn waited_for_fill(intent: &Intent, now_ms: u64) -> bool {
    intent
        .no_position_seen_ms
        .is_some_and(|first| now_ms.saturating_sub(first) >= NO_POSITION_RECHECK_MS)
}

/// Two signed sizes are the same position: same side, same amount.
fn same_signed_size(a: &str, b: &str) -> bool {
    let split = |s: &str| {
        let s = s.trim();
        match s.strip_prefix('-') {
            Some(rest) => (true, WireDecimal::parse(rest)),
            None => (false, WireDecimal::parse(s)),
        }
    };
    match (split(a), split(b)) {
        ((na, Ok(x)), (nb, Ok(y))) => na == nb && x.value_cmp(&y).is_eq(),
        _ => false,
    }
}

fn waiting() -> String {
    "waiting".into()
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// The stop's client order id: from the intent id, so a pass after a crash finds the stop it sent.
#[cfg(test)]
pub(crate) fn stop_cloid(intent_id: &str) -> u128 {
    stop_cloid_gen(intent_id, 0)
}

/// The client order id of the stop of a given generation. Generation 0 is [`stop_cloid`].
pub(crate) fn stop_cloid_gen(intent_id: &str, generation: u32) -> u128 {
    let h = if generation == 0 {
        keccak256(format!("orbit-perp-stop:{intent_id}").as_bytes())
    } else {
        keccak256(format!("orbit-perp-stop:{intent_id}:{generation}").as_bytes())
    };
    u128::from_be_bytes(h.as_slice()[..16].try_into().expect("16 bytes"))
}

// ── records ─────────────────────────────────────────────────────────────────

pub(crate) fn dir(state: &Path, safe: Address) -> PathBuf {
    state.join("perp-stops").join(format!("{safe:x}"))
}
fn pending_path(state: &Path, safe: Address, call: B256) -> PathBuf {
    dir(state, safe)
        .join("pending")
        .join(format!("{}.json", alloy::hex::encode(call)))
}
fn confirmed_path(state: &Path, safe: Address, preview_id: &str) -> PathBuf {
    dir(state, safe)
        .join("confirmed")
        .join(format!("{preview_id}.json"))
}
fn intent_path(state: &Path, safe: Address, intent_id: &str) -> PathBuf {
    dir(state, safe)
        .join("intents")
        .join(format!("{intent_id}.json"))
}

/// Whether a stop-loss of this Safe is still active. One that ended as `refused` or `stale` with
/// no stop on the book is over; any other state counts as active, also one this version doesn't
/// know. A preview was never sent. A record that can't be read is an error.
pub(crate) fn has_open_stop(state: &Path, safe: Address) -> std::io::Result<bool> {
    let entries = match std::fs::read_dir(dir(state, safe).join("intents")) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let path = entry?.path();
        if path.extension().is_none_or(|e| e != "json") {
            continue;
        }
        let intent: Intent =
            serde_json::from_slice(&std::fs::read(&path)?).map_err(std::io::Error::other)?;
        if !matches!(intent.state.as_str(), "refused" | "stale") || intent.stop_oid.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Write through a temporary file in the same folder, a rename and a folder sync: a reader sees
/// the old file or the new one, never half of one, and it survives a power loss.
pub(crate) fn put_atomic(path: &Path, body: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    let parent = path
        .parent()
        .ok_or_else(|| std::io::Error::other("no folder"))?;
    std::fs::create_dir_all(parent)?;
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    staged.write_all(body)?;
    staged.as_file().sync_all()?;
    staged.persist(path).map_err(|e| e.error)?;
    #[cfg(unix)]
    std::fs::File::open(parent)?.sync_all()?;
    Ok(())
}

/// The refusal of an order that isn't the one prepared with a stop-loss.
pub(crate) const DIFFERS_FROM_PREPARED: &str = "This order doesn't match the one prepared with a stop-loss, so nothing was sent. Sent this way, it would have had no stop-loss.";
/// What the agent does next: for the agent, never part of the person's sentence.
pub(crate) const DIFFERS_NEXT: &str = "Prepare the order again with the price and size you want and the same stop-loss, then send exactly what that answer gives. Leave the stop-loss out only if the user says they don't want it.";

/// Where the latest order prepared with a stop is kept for one harvest action (one market's
/// orders); `None` for a call that names no such action.
fn latest_path(state: &Path, safe: Address, call: &Value) -> Option<PathBuf> {
    let action = call["action"].as_str()?;
    Some(dir(state, safe).join("latest").join(format!(
        "{}.json",
        alloy::hex::encode(keccak256(action.as_bytes()))
    )))
}

/// Whether the latest order prepared for this call's action has a stop-loss and is not this call:
/// sent, it would go out without that stop. A reduce-only order is never held back, and neither is
/// one with no such order waiting: preparing an order without a stop takes the record away, and
/// one that was sent has no pending preview left.
pub(crate) fn differs_from_prepared(state: &Path, safe: Address, call: &Value) -> bool {
    if one_spelling(&call["params"]["reduce_only"]) == Value::Bool(true) {
        return false;
    }
    let Some(path) = latest_path(state, safe, call) else {
        return false;
    };
    match std::fs::read(path) {
        Ok(bytes) => match serde_json::from_slice::<B256>(&bytes) {
            Ok(latest) => latest != call_hash(call) && pending_path(state, safe, latest).exists(),
            Err(_) => true,
        },
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

/// Record a stop preview for this entry call (the latest preview of a call wins).
pub(crate) fn save_pending(
    state: &Path,
    call: &Value,
    preview: &StopPreview,
) -> std::io::Result<()> {
    let hash = call_hash(call);
    put_atomic(
        &pending_path(state, preview.safe, hash),
        &serde_json::to_vec_pretty(preview).map_err(std::io::Error::other)?,
    )?;
    if let Some(latest) = latest_path(state, preview.safe, call) {
        put_atomic(
            &latest,
            &serde_json::to_vec(&hash).map_err(std::io::Error::other)?,
        )?;
    }
    Ok(())
}

/// A preview of the same call without a stop takes the earlier stop away, and is now the latest
/// order prepared for its action.
pub(crate) fn forget_pending(state: &Path, safe: Address, call: &Value) {
    let _ = std::fs::remove_file(pending_path(state, safe, call_hash(call)));
    if let Some(latest) = latest_path(state, safe, call) {
        let _ = std::fs::remove_file(latest);
    }
}

/// At the confirm, before the entry is sent: if this call was previewed with a stop, move that
/// preview to the confirmed records and write the intent. `Ok(None)` when there is no stop.
/// An error means no intent could be written, and then the entry must not be sent.
pub(crate) fn confirm(
    state: &Path,
    safe: Address,
    call: &Value,
    idempotency_key: &str,
    now_ms: u64,
) -> std::io::Result<Option<Intent>> {
    let pending = pending_path(state, safe, call_hash(call));
    let Ok(bytes) = std::fs::read(&pending) else {
        // A same-key retry of a send whose outcome is unknown: its intent is still kept.
        return Ok(kept_for_retry(state, safe, call, idempotency_key));
    };
    let preview: StopPreview = serde_json::from_slice(&bytes).map_err(std::io::Error::other)?;
    if preview.safe != safe || preview.entry_call_hash != call_hash(call) {
        return Err(std::io::Error::other(
            "stop preview does not match this call",
        ));
    }
    let preview_id = preview.preview_id();
    put_atomic(&confirmed_path(state, safe, &preview_id), &bytes)?;
    let intent = Intent {
        intent_id: format!("{now_ms}-{}", &preview_id[preview_id.len() - 16..]),
        confirm_hash: preview.confirm_hash(),
        preview_id,
        entry_cloid: preview.entry_cloid.clone(),
        safe,
        created_at_ms: now_ms,
        state: waiting(),
        reason: None,
        generation: 0,
        stop_oid: None,
        review_id: None,
        sent_at_ms: None,
        arrive_by_ms: None,
        no_position_seen_ms: None,
        crossed_seen_ms: None,
        unconfirmed_ms: None,
        sends: Some(vec![]),
        step_overs: 0,
        blocked_by: None,
        idempotency_key: Some(idempotency_key.to_owned()),
        send_unknown_at_ms: None,
        refused: None,
        resize_ended_ms: None,
    };
    save_intent(state, &intent)?;
    let _ = std::fs::remove_file(pending);
    Ok(Some(intent))
}

pub(crate) fn save_intent(state: &Path, intent: &Intent) -> std::io::Result<()> {
    put_atomic(
        &intent_path(state, intent.safe, &intent.intent_id),
        &serde_json::to_vec_pretty(intent).map_err(std::io::Error::other)?,
    )
}

/// Remove an intent and its confirmed preview: its stop is placed, or its entry never filled.
/// The intent a same-key retry of this exact call resumes: still waiting, under this key, for this
/// Safe, and its confirmed preview is this call (so the retried send carries the intent's own entry
/// id). Any other intent is never taken.
fn kept_for_retry(state: &Path, safe: Address, call: &Value, key: &str) -> Option<Intent> {
    let hash = call_hash(call);
    intents(state, safe).into_iter().find(|i| {
        i.state == "waiting"
            && i.idempotency_key.as_deref() == Some(key)
            && confirmed_for_call(state, i, hash)
    })
}

/// Whether `i` was confirmed for the call with this hash.
fn confirmed_for_call(state: &Path, i: &Intent, hash: B256) -> bool {
    std::fs::read(confirmed_path(state, i.safe, &i.preview_id))
        .ok()
        .and_then(|b| serde_json::from_slice::<StopPreview>(&b).ok())
        .is_some_and(|p| {
            p.safe == i.safe && p.entry_call_hash == hash && p.entry_cloid == i.entry_cloid
        })
}

/// The stop-loss a queued order already has: a repeat of the same key uses it, whatever was
/// prepared since. Two would each place a stop for one order.
pub(crate) fn queued_with(
    state: &Path,
    safe: Address,
    call: &Value,
    key: &str,
    review_id: &str,
) -> Option<Intent> {
    let hash = call_hash(call);
    intents(state, safe).into_iter().find(|i| {
        let under =
            |id: &Option<String>| matches!(id.as_deref(), Some(k) if k == key || k == review_id);
        matches!(i.state.as_str(), "waiting" | "in_review" | "guarding")
            && (under(&i.idempotency_key) || under(&i.review_id))
            && confirmed_for_call(state, i, hash)
    })
}

/// The stop waits for the review its order was queued as, not for the arrival clock. Only a stop
/// that isn't following a send yet.
pub(crate) fn wait_for_review(i: &mut Intent, review_id: Option<String>) {
    if i.state == "waiting" && (i.idempotency_key.is_none() || i.idempotency_key != review_id) {
        i.state = "in_review".into();
        i.review_id = review_id;
        i.reason = Some("in_review".into());
    }
}

/// Said when a repeat of a sent order came with a stop-loss prepared since.
pub(crate) const STOP_NOT_USED: &str = "This order had already gone out, so the stop-loss prepared with it now isn't used. A stop-loss it was sent with stays as it is.";

/// Whether the operation under `key` is proven never to have been sent: no row at all (execute
/// writes one before any send), or a row with no transaction whose status says nothing went out.
/// Anything else (an outcome still unknown, a transaction, a send being checked) is not proof.
///
/// This rests on execute's ordering: every send writes its probe row (`send_unconfirmed`) under the
/// key BEFORE it broadcasts (writes/execute.rs, `presend_row`), and the refusal rows below are never
/// written over such a row. If that ordering ever changes, this list must change with it.
///
/// A send that was given up without an answer isn't proof either: until its nonce is used it can
/// still arrive ([`may_still_arrive`]), and then its stop-loss must still be there.
pub(crate) fn nothing_sent(store: &crate::indexer::store::IndexerStore, key: &str) -> bool {
    not_in_flight(store, key)
        && !matches!(store.get_operation(key), Ok(Some(row))
            if crate::reliability::first_send::of(&row).is_some())
}

/// Whether the send under `key` can still reach Hyperliquid, or was mined so recently that
/// Hyperliquid may not show it yet. A ledger that doesn't answer says yes: the stop waits.
pub(crate) fn may_still_arrive(
    store: &crate::indexer::store::IndexerStore,
    key: &str,
    now_ms: u64,
) -> bool {
    use crate::reliability::{first_send, status as st};
    match store.get_operation(key) {
        Ok(None) => false,
        Ok(Some(row))
            if matches!(
                row.status.as_str(),
                st::EXECUTED | st::MANUAL_CHECK_REQUIRED
            ) =>
        {
            (now_ms / 1000) as i64 - row.updated_unix <= super::perp_order::CORE_PROCESSING_DELAY_S
        }
        Ok(Some(row)) => first_send::of(&row).is_some(),
        Err(_) => true,
    }
}

/// The arrival clock of an entry that can still arrive starts again when it has run out, so the
/// stop-loss waits as long as the entry can come. True when the record changed.
pub(crate) fn wait_for_late_entry(intent: &mut Intent, may_arrive: bool, now_ms: u64) -> bool {
    if intent.state != "waiting" || !may_arrive || !never_arrived(intent, now_ms) {
        return false;
    }
    intent.arrive_by_ms = Some(now_ms.saturating_add(UNKNOWN_SEND_MAX_MS));
    true
}

/// A review that ended after a send without an answer: while that send can still arrive, the stop
/// follows it.
pub(crate) fn review_or_its_send(next: ReviewNext, may_arrive: bool) -> ReviewNext {
    match next {
        ReviewNext::Ended(_) if may_arrive => ReviewNext::SentUnknown,
        next => next,
    }
}

/// A review that sent the entry, or may have: the stop follows the entry from now, by the ledger
/// row of the review's own send.
pub(crate) fn follow_review_send(intent: &mut Intent, next: &ReviewNext, now_ms: u64) {
    intent.state = waiting();
    if let Some(id) = intent.review_id.take() {
        intent.idempotency_key = Some(id);
    }
    if *next == ReviewNext::Sent {
        intent.sent_at_ms = Some(now_ms);
    } else {
        intent.arrive_by_ms = Some(now_ms.saturating_add(UNKNOWN_SEND_MAX_MS));
    }
}

/// Said when this exact order was sent before under another key and can still arrive.
pub(crate) const EARLIER_SEND_OPEN: &str =
    "This order was already sent once and may still arrive, so nothing was sent now.";
pub(crate) const EARLIER_SEND_NEXT: &str = "Send exactly this order again with the idempotency_key given here: then only one of the two can go through, and its stop-loss stays. With another key it could be placed twice, or without its stop-loss.";

/// The waiting intent of this exact call that was confirmed under another key.
pub(crate) fn waits_under_another_key(
    state: &Path,
    safe: Address,
    call: &Value,
    key: &str,
) -> Option<Intent> {
    let hash = call_hash(call);
    intents(state, safe).into_iter().find(|i| {
        i.state == "waiting"
            && i.idempotency_key.as_deref().is_some_and(|k| k != key)
            && std::fs::read(confirmed_path(state, safe, &i.preview_id))
                .ok()
                .and_then(|b| serde_json::from_slice::<StopPreview>(&b).ok())
                .is_some_and(|p| p.safe == safe && p.entry_call_hash == hash)
    })
}

/// Whether the row under `key` leaves nothing in flight: another try of the key isn't answered
/// from its record.
pub(crate) fn not_in_flight(store: &crate::indexer::store::IndexerStore, key: &str) -> bool {
    use crate::reliability::status as st;
    match store.get_operation(key) {
        Ok(None) => true,
        Ok(Some(row)) => {
            row.tx_hash.is_none()
                && [
                    st::NEVER_BROADCAST,
                    st::NOT_EXECUTED_ATTESTED,
                    st::NOT_ON_CHAIN,
                    st::CANCELLED,
                    // A refusal's row (`reliability::classify_failure`): the pipeline writes it
                    // only over no row, or a row neither in flight nor with a transaction; over
                    // one that is, it keeps that row and logs an attempt.
                    st::SIM_FAILED,
                    st::POLICY_DENIED,
                    st::PRECONDITION_MISSING,
                    st::REVIEW_EXPIRED,
                    st::RPC_UNAVAILABLE,
                ]
                .contains(&row.status.as_str())
        }
        // The ledger didn't answer: not proof.
        Err(_) => false,
    }
}

/// An intent kept after a send with an unknown outcome whose operation is now proven never sent.
/// Only such an intent: one confirmed and not yet sent has no operation row either.
pub(crate) fn proven_not_sent(
    intent: &Intent,
    store: &crate::indexer::store::IndexerStore,
) -> bool {
    intent.state == "waiting"
        && intent.send_unknown_at_ms.is_some()
        && intent.sent_at_ms.is_none()
        && intent
            .idempotency_key
            .as_deref()
            .is_some_and(|key| nothing_sent(store, key))
}

/// The stop-loss part of execute's answer when its send came back with an unknown outcome: the
/// intent is kept (under its lock, on the record read again) and waits for the entry, bounded by
/// [`UNKNOWN_SEND_MAX_MS`] from now. Only a kept intent gets the sentence.
pub(crate) const SEND_UNKNOWN_STOP_SENTENCE: &str =
    "If this order went through, Orbit places its stop-loss once it fills.";

pub(crate) async fn keep_after_unknown_send(state: &Path, intent: &Intent, now_ms: u64) -> Value {
    let kept = change_intent_now(state, intent, |i| {
        if i.state == "waiting" && i.sent_at_ms.is_none() {
            i.send_unknown_at_ms.get_or_insert(now_ms);
            i.arrive_by_ms
                .get_or_insert(now_ms.saturating_add(UNKNOWN_SEND_MAX_MS));
        }
    })
    .await;
    match kept {
        Ok(Some(i)) if i.state == "waiting" && i.send_unknown_at_ms.is_some() => {
            serde_json::json!({"state": "after_fill", "intent_id": i.intent_id, "sentence": SEND_UNKNOWN_STOP_SENTENCE})
        }
        Ok(Some(i)) if i.state == "guarding" => {
            let mut v = serde_json::json!({"state": "placed", "intent_id": i.intent_id});
            if let Some(size) = placed_size(&i, i.generation) {
                v["size"] = Value::String(size);
            }
            v
        }
        _ => serde_json::json!({"state": "unconfirmed", "intent_id": intent.intent_id}),
    }
}

/// An intent whose entry was proven never sent goes, and its preview goes back to pending, as
/// before the confirm: a retry of the same call is confirmed with its stop again.
pub(crate) fn close_not_sent(state: &Path, intent: &Intent) {
    if let Ok(bytes) = std::fs::read(confirmed_path(state, intent.safe, &intent.preview_id))
        && let Ok(p) = serde_json::from_slice::<StopPreview>(&bytes)
        && p.safe == intent.safe
    {
        let _ = put_atomic(&pending_path(state, intent.safe, p.entry_call_hash), &bytes);
    }
    close_intent(state, intent);
}

/// How long execute's mark waits for a pass that holds the intent's lock.
const MARK_LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// A change execute makes to an intent after its send, made on the record as it is now: under the
/// intent's lock, read again, so a pass that already placed, adopted or stepped over keeps what it
/// recorded (one record for every pass; two stops on ad092b4 came from a stale copy written over
/// it). `Ok(None)`: the intent was closed meanwhile, and is never written back. `Err`: the record
/// couldn't be written, or a pass held the lock longer than [`MARK_LOCK_WAIT`].
pub(crate) async fn change_intent_now(
    state: &Path,
    intent: &Intent,
    change: impl FnOnce(&mut Intent),
) -> Result<Option<Intent>, ()> {
    let started = std::time::Instant::now();
    let _held = loop {
        match lock_intent(state, intent.safe, &intent.intent_id) {
            IntentLock::Busy if started.elapsed() < MARK_LOCK_WAIT => {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            IntentLock::Busy => return Err(()),
            held => break held,
        }
    };
    let Some(mut now) = intent_now(state, intent.safe, &intent.intent_id) else {
        return Ok(None);
    };
    let before = now.clone();
    change(&mut now);
    if now != before {
        save_intent(state, &now).map_err(|_| ())?;
    }
    Ok(Some(now))
}

/// Execute's close of an intent whose entry never reached Hyperliquid (reverted, dropped, or the
/// execute failed): under the intent's lock, on the record read again, and only while it still
/// waits or is in review. A guarding intent has a stop on the book, and the pass owns it; a lock
/// held past [`MARK_LOCK_WAIT`] closes nothing.
pub(crate) async fn close_unless_guarding(state: &Path, intent: &Intent) {
    let started = std::time::Instant::now();
    let _held = loop {
        match lock_intent(state, intent.safe, &intent.intent_id) {
            IntentLock::Busy if started.elapsed() < MARK_LOCK_WAIT => {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            IntentLock::Busy => return,
            held => break held,
        }
    };
    if let Some(now) = intent_now(state, intent.safe, &intent.intent_id)
        && (now.state == "waiting" || now.state == "in_review")
    {
        close_not_sent(state, &now);
    }
}

/// Execute's mark that the entry was sent: the arrival clock starts at `now_ms`, on an intent that
/// still waits and has no send time. Nothing else in the record changes.
pub(crate) async fn record_sent(state: &Path, intent: &Intent, now_ms: u64) -> Intent {
    let mark = |i: &mut Intent| {
        if i.state == "waiting" && i.sent_at_ms.is_none() {
            i.sent_at_ms = Some(now_ms);
        }
    };
    match change_intent_now(state, intent, mark).await {
        Ok(Some(now)) => now,
        // Closed meanwhile, or not marked: the confirming pass reads the record itself.
        _ => {
            let mut seen = intent.clone();
            mark(&mut seen);
            seen
        }
    }
}

/// Whether a placed stop gets a placing row for the fills watch (#280): `Some(None)` for the
/// intent's first stop, `Some(Some(old))` for a stop placed in place of `old` while guarding, `None`
/// for the stop already on record (nothing new to write).
pub(crate) fn placing_row_for(intent: &Intent, oid: u64) -> Option<Option<u64>> {
    if intent.state != "guarding" {
        return Some(None);
    }
    match intent.stop_oid {
        Some(old) if old != oid => Some(Some(old)),
        Some(_) => None,
        // Guarding without a recorded id: not Orbit's to replace; the first row stands.
        None => None,
    }
}

/// The order slots (client ids) held by stop-loss intents whose entry hasn't filled yet (waiting or
/// in review): a later order never takes one, so an intent never mistakes that order for its entry.
/// A guarding intent holds none. Its entry filled, and its passes no longer read the entry
/// ([`pass_one`]); holding the slot for as long as the stop rests would use up a market's three
/// slots and refuse the order that closes the position.
pub(crate) fn held_entry_slots(state: &Path, safe: Address) -> EntrySlots {
    let mut slots = EntrySlots {
        held: vec![],
        complete: true,
    };
    let entries = match std::fs::read_dir(dir(state, safe).join("intents")) {
        Ok(entries) => entries,
        // No folder: no stop-loss was ever waiting.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return slots,
        Err(_) => {
            slots.complete = false;
            return slots;
        }
    };
    for entry in entries {
        let Ok(path) = entry.map(|e| e.path()) else {
            slots.complete = false;
            continue;
        };
        if path.extension().is_none_or(|x| x != "json") {
            continue;
        }
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            // Closed since the folder was listed.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                slots.complete = false;
                continue;
            }
        };
        let Some(intent) = serde_json::from_slice::<Intent>(&bytes)
            .ok()
            .filter(|i| i.safe == safe)
        else {
            slots.complete = false;
            continue;
        };
        if intent.state != "waiting" && intent.state != "in_review" {
            continue;
        }
        match intent
            .entry_cloid
            .strip_prefix("0x")
            .and_then(|h| u128::from_str_radix(h, 16).ok())
        {
            Some(cloid) => slots.held.push(cloid),
            None => slots.complete = false,
        }
    }
    slots
}

/// What [`held_entry_slots`] read.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct EntrySlots {
    pub held: Vec<u128>,
    /// Every record could be read. `false`: a slot missing from `held` may still be held.
    pub complete: bool,
}

pub(crate) fn close_intent(state: &Path, intent: &Intent) {
    let _ = std::fs::remove_file(intent_path(state, intent.safe, &intent.intent_id));
    let _ = std::fs::remove_file(confirmed_path(state, intent.safe, &intent.preview_id));
    // A closed intent is never run again, so its lock file goes with it.
    let _ = std::fs::remove_file(intent_lock_path(state, intent.safe, &intent.intent_id));
}

fn intent_lock_path(state: &Path, safe: Address, intent_id: &str) -> PathBuf {
    let safe_id = intent_id.replace(['/', '\\', '.'], "_");
    dir(state, safe)
        .join("intents")
        .join(format!("{safe_id}.lock"))
}

/// One pass per intent at a time, across processes (execute's confirming pass and the acting
/// process's round): an exclusive `flock` on a file next to the intent. The kernel releases it
/// when its holder exits, so a crashed pass never blocks the intent.
pub(crate) enum IntentLock {
    Held(#[allow(dead_code)] crate::file_lock::ExclusiveFileLock),
    /// Another pass holds it: this pass leaves the intent to that one.
    Busy,
    /// The lock file couldn't be opened or locked: the pass goes on without it, as before the
    /// lock, rather than leave the stop unplaced.
    Unavailable,
}

pub(crate) fn lock_intent(state: &Path, safe: Address, intent_id: &str) -> IntentLock {
    let path = intent_lock_path(state, safe, intent_id);
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&path);
    match file.map(crate::file_lock::ExclusiveFileLock::try_lock) {
        Ok(Ok(Some(lock))) => IntentLock::Held(lock),
        Ok(Ok(None)) => IntentLock::Busy,
        _ => IntentLock::Unavailable,
    }
}

/// The intent as recorded now: a pass that waited for the lock reads what the other pass wrote.
pub(crate) fn intent_now(state: &Path, safe: Address, intent_id: &str) -> Option<Intent> {
    std::fs::read(intent_path(state, safe, intent_id))
        .ok()
        .and_then(|b| serde_json::from_slice::<Intent>(&b).ok())
        .filter(|i| i.safe == safe)
}

/// The waiting reason when another pass is working on the intent.
pub(crate) const IN_PROGRESS: &str = "in_progress";

/// Every intent recorded for this Safe. A file that can't be read is listed as refused with
/// its file name as the id, never skipped.
pub(crate) fn intents(state: &Path, safe: Address) -> Vec<Intent> {
    let Ok(entries) = std::fs::read_dir(dir(state, safe).join("intents")) else {
        return vec![];
    };
    let mut out: Vec<Intent> = entries
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .map(|e| {
            let path = e.path();
            std::fs::read(&path)
                .ok()
                .and_then(|b| serde_json::from_slice::<Intent>(&b).ok())
                .filter(|i| i.safe == safe)
                .unwrap_or_else(|| Intent {
                    intent_id: path
                        .file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    confirm_hash: B256::ZERO,
                    preview_id: String::new(),
                    entry_cloid: String::new(),
                    safe,
                    created_at_ms: 0,
                    state: "refused".into(),
                    reason: Some("intent_unreadable".into()),
                    generation: 0,
                    stop_oid: None,
                    review_id: None,
                    sent_at_ms: None,
                    arrive_by_ms: None,
                    no_position_seen_ms: None,
                    crossed_seen_ms: None,
                    unconfirmed_ms: None,
                    sends: None,
                    step_overs: 0,
                    blocked_by: None,
                    idempotency_key: None,
                    send_unknown_at_ms: None,
                    refused: None,
                    resize_ended_ms: None,
                })
        })
        .collect();
    out.sort_by(|a, b| a.intent_id.cmp(&b.intent_id));
    out
}

/// The confirmed preview an intent names, only when its hash is the intent's.
pub(crate) fn checked_preview(state: &Path, intent: &Intent) -> Option<StopPreview> {
    let bytes = std::fs::read(confirmed_path(state, intent.safe, &intent.preview_id)).ok()?;
    let preview: StopPreview = serde_json::from_slice(&bytes).ok()?;
    (preview.confirm_hash() == intent.confirm_hash
        && preview.preview_id() == intent.preview_id
        && preview.safe == intent.safe
        && preview.entry_cloid == intent.entry_cloid)
        .then_some(preview)
}

/// The stop given with this entry call, before or after the confirm: the pending preview, else the
/// confirmed preview of an intent for the same call. `call_spec_json` is the stored call.
pub(crate) fn stop_for_call(
    state: &Path,
    safe: Address,
    call_spec_json: &str,
) -> Option<StopPreview> {
    let spec: crate::writes::CallSpec = serde_json::from_str(call_spec_json).ok()?;
    let call = serde_json::to_value(&spec).ok()?;
    let hash = call_hash(&call);
    if let Ok(bytes) = std::fs::read(pending_path(state, safe, hash))
        && let Ok(p) = serde_json::from_slice::<StopPreview>(&bytes)
        && p.safe == safe
        && p.entry_call_hash == hash
    {
        return Some(p);
    }
    // A guarding intent's order was sent: a later order with the same call is not that one.
    intents(state, safe)
        .iter()
        .filter(|i| i.state != "guarding")
        .filter_map(|i| checked_preview(state, i))
        .find(|p| p.entry_call_hash == hash)
}

/// The review's line about the stop given with an order: the same words the preview said.
pub(crate) fn review_stop_line(p: &StopPreview) -> Option<String> {
    let ask = p.ask()?;
    // The review is read later than the preview: whether an earlier stop is kept may have changed,
    // so it says the sentence that holds either way.
    Some(preview_words(
        &ask,
        p.entry_is_buy,
        p.whole_position,
        &p.coin,
        true,
        None,
    ))
}

// ── the stop's price ────────────────────────────────────────────────────────

/// The trigger for a percentage from the average entry, rounded onto the price grid toward the
/// entry (never further away than asked).
pub(crate) fn trigger_from_percent(
    entry_px: &WireDecimal,
    bps: u32,
    long: bool,
    sz_decimals: u32,
) -> Option<WireDecimal> {
    let (m, scale) = entry_px.parts();
    let factor = if long {
        10_000u128.checked_sub(u128::from(bps))?
    } else {
        10_000 + u128::from(bps)
    };
    let (num, sc) = to_price_grid(m.checked_mul(factor)?, scale + 4, sz_decimals, long);
    if num == 0 {
        return None;
    }
    WireDecimal::parse(&decimal_text(num, sc)).ok()
}

/// A stop is on the loss side: a long's below the reference price, a short's above.
pub(crate) fn loss_side(trigger: &WireDecimal, reference: &WireDecimal, long: bool) -> bool {
    let order = trigger.value_cmp(reference);
    if long { order.is_lt() } else { order.is_gt() }
}

// ── at the preview ──────────────────────────────────────────────────────────

/// The average entry after an order adds `order_size` at `order_px` to a position of `held`
/// (unsigned) at `held_entry`: an estimate at the preview, from its own numbers.
pub(crate) fn average_after_add(
    held: &WireDecimal,
    held_entry: &WireDecimal,
    order_size: &WireDecimal,
    order_px: &WireDecimal,
) -> Option<WireDecimal> {
    const SCALE: u32 = 8;
    let ((hm, hs), (om, os)) = (held.parts(), order_size.parts());
    let ((em, es), (pm, ps)) = (held_entry.parts(), order_px.parts());
    // Sizes on one scale, prices on one scale.
    let ss = hs.max(os);
    let ps_ = es.max(ps);
    let hm = hm.checked_mul(10u128.checked_pow(ss - hs)?)?;
    let om = om.checked_mul(10u128.checked_pow(ss - os)?)?;
    let em = em.checked_mul(10u128.checked_pow(ps_ - es)?)?;
    let pm = pm.checked_mul(10u128.checked_pow(ps_ - ps)?)?;
    let num = hm.checked_mul(em)?.checked_add(om.checked_mul(pm)?)?;
    let den = hm.checked_add(om)?;
    if den == 0 || ps_ > SCALE {
        return None;
    }
    let avg = num.checked_mul(10u128.checked_pow(SCALE - ps_)?)? / den;
    WireDecimal::parse(&decimal_text(avg, SCALE)).ok()
}

/// What a percentage stop from the estimated new average entry is already past.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CrossedAt {
    /// Today's price: placed after the fill it would close the whole position at once.
    Mark(WireDecimal),
    /// The order's own limit price: the whole position would close as soon as the order fills.
    Limit(WireDecimal),
}

/// A percentage stop on a position the order adds to, whose trigger from the estimated new average
/// entry is already past the mark, or past the order's own limit price for a limit order. Returns
/// that trigger and what it is past, for the refusal.
#[allow(clippy::too_many_arguments)]
pub(crate) fn crossed_after_add(
    bps: u32,
    is_buy: bool,
    held_signed: &str,
    held_entry: &WireDecimal,
    order_size: &WireDecimal,
    order_px: &WireDecimal,
    mark: &WireDecimal,
    limit: Option<&WireDecimal>,
    sz_decimals: u32,
) -> Option<CrossedAt> {
    let held = WireDecimal::parse(held_signed.trim_start_matches('-')).ok()?;
    let avg = average_after_add(&held, held_entry, order_size, order_px)?;
    let trigger = trigger_from_percent(&avg, bps, is_buy, sz_decimals)?;
    if !loss_side(&trigger, mark, is_buy) {
        return Some(CrossedAt::Mark(trigger));
    }
    match limit {
        Some(l) if !loss_side(&trigger, l, is_buy) => Some(CrossedAt::Limit(trigger)),
        _ => None,
    }
}

/// The refusal for [`crossed_after_add`]: the standalone stop tool's words for the mark, and the
/// same shape for the order's own limit price. One code for both.
pub(crate) fn crossed_refusal(
    coin: &str,
    mark: &WireDecimal,
    limit: Option<&WireDecimal>,
    at: &CrossedAt,
) -> Refusal {
    let sentence = match (at, limit) {
        (CrossedAt::Limit(trigger), Some(l)) => format!(
            "Your order would fill at {} or better, so a stop-loss at {} would close your position as soon as it fills. Nothing was prepared; give the stop as a price instead.",
            l.dollars(),
            trigger.dollars()
        ),
        (CrossedAt::Mark(trigger) | CrossedAt::Limit(trigger), _) => format!(
            "{coin} is at {} now, so a stop-loss at {} would close your position right away. Nothing was prepared; if you want out now, use close instead.",
            mark.dollars(),
            trigger.dollars()
        ),
    };
    preview_refusal("already_crossed", sentence)
}

/// A stop given as a price that today's mark is already past (a long's at or above it, a short's
/// at or below): placed after the fill it would go off at once (#328, X6b). The percent check's
/// words and code. `mark` is the preview's own market read, which the preview already needs; a
/// percent stop is judged by [`crossed_after_add`].
pub(crate) fn price_stop_crossed_at_preview(
    ask: &StopAsk,
    is_buy: bool,
    mark: &WireDecimal,
    coin: &str,
) -> Option<Refusal> {
    match ask {
        StopAsk::Price(p) if !loss_side(p, mark, is_buy) => Some(crossed_refusal(
            coin,
            mark,
            None,
            &CrossedAt::Mark(p.clone()),
        )),
        _ => None,
    }
}

/// The stop asked with an order, read and checked at the preview. `Ok(None)`: none asked.
pub(crate) fn read_ask(
    price: Option<&str>,
    percent: Option<&str>,
) -> Result<Option<StopAsk>, Refusal> {
    match (price.map(str::trim), percent.map(str::trim)) {
        (None, None) => Ok(None),
        (Some(_), Some(_)) => Err(preview_refusal(
            "stop_twice",
            "Give the stop-loss as a price or as a percentage, not both. Nothing was prepared."
                .into(),
        )),
        (Some(p), None) => WireDecimal::parse(p)
            .map(|p| Some(StopAsk::Price(p)))
            .map_err(|why| preview_refusal("bad_stop_price", why)),
        (None, Some(t)) => percent_bps(t)
            .map(|b| Some(StopAsk::Percent(b)))
            .ok_or_else(|| {
                preview_refusal(
                    "bad_stop_percent",
                    "The stop-loss percentage must be above 0 and below 100, with at most two decimals, like 5 or 2.5. Nothing was prepared.".into(),
                )
            }),
    }
}

/// The checks at the preview: the order opens or adds, a price is on the grid and on the loss side
/// of `reference` (the order's limit price, or the mark for a market order), and a position held
/// the other way refuses. `Ok(true)`: a position on this side already exists, so the stop covers
/// all of it.
pub(crate) fn check_at_preview(
    ask: &StopAsk,
    is_buy: bool,
    reduce_only: bool,
    reference: &WireDecimal,
    sz_decimals: u32,
    existing: Option<&str>,
    coin: &str,
) -> Result<bool, Refusal> {
    if reduce_only {
        return Err(preview_refusal(
            "stop_with_reduce",
            "A stop-loss given with an order is for an order that opens or adds to a position; this one only reduces it. Nothing was prepared.".into(),
        ));
    }
    if let StopAsk::Price(p) = ask {
        let (m, sc) = p.parts();
        if to_price_grid(m, sc, sz_decimals, false) != (m, sc) {
            return Err(preview_refusal(
                "bad_stop_price",
                format!(
                    "Hyperliquid accepts at most five significant figures and {} decimals for {coin} prices, so {} can't be used for the stop-loss. Choose a nearby price. Nothing was prepared.",
                    6u32.saturating_sub(sz_decimals),
                    p.as_str()
                ),
            ));
        }
        if !loss_side(p, reference, is_buy) {
            return Err(preview_refusal(
                "stop_on_profit_side",
                format!(
                    "A stop-loss for a {} must be {} the order's price ({}); {} isn't. Nothing was prepared.",
                    if is_buy { "buy" } else { "sell" },
                    if is_buy { "below" } else { "above" },
                    reference.dollars(),
                    p.dollars()
                ),
            ));
        }
    }
    match existing {
        None => Ok(false),
        Some(signed) if signed.starts_with('-') != is_buy => Ok(true),
        Some(_) => Err(preview_refusal(
            "stop_other_side",
            format!(
                "You hold a {coin} position the other way, so Orbit can't place a stop-loss with this order. Nothing was prepared."
            ),
        )),
    }
}

/// Why Orbit can't place a stop-loss for this wallet now, for each state the owner or the agent
/// can act on (#389 at prepare, #390 once the order is sent). Reasons that clear by themselves (the
/// fill not seen yet, the settle wait, a busy read) are not here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StopBlock {
    /// The wallet's Hyperliquid package declares no stop-losses (Perps 0.2.0).
    NeedsPackage,
    /// The package declares them, but the wallet's permissions leave Orbit's own key out.
    KeyNotAllowed,
    /// Orbit's key is allowed but not on Hyperliquid yet (before the first deposit, or before the
    /// owner's approval). Also every waiting `signer_not_registered`: once sent, one sentence.
    KeyNotAdded,
    /// The market isn't in the wallet's Hyperliquid permissions for stop-losses.
    MarketNotCovered,
    /// Two packages disagree about stop-losses.
    PackageConflict,
    /// The packages couldn't be read.
    PackagesUnreadable,
}

impl StopBlock {
    /// The stop pass's waiting reason that means this, if it is one the owner or agent acts on.
    pub(crate) fn of_waiting(reason: &str) -> Option<Self> {
        Some(match reason {
            "needs_package" => Self::NeedsPackage,
            "signer_not_registered" => Self::KeyNotAdded,
            "market_not_covered" => Self::MarketNotCovered,
            "package_conflict" => Self::PackageConflict,
            "packages_unreadable" => Self::PackagesUnreadable,
            _ => return None,
        })
    }

    /// The stop pass's waiting reason for this.
    pub(crate) fn waiting_reason(self) -> &'static str {
        match self {
            Self::NeedsPackage => "needs_package",
            Self::KeyNotAllowed | Self::KeyNotAdded => "signer_not_registered",
            Self::MarketNotCovered => "market_not_covered",
            Self::PackageConflict => "package_conflict",
            Self::PackagesUnreadable => "packages_unreadable",
        }
    }

    /// The refusal's state at prepare.
    pub(crate) fn prepare_state(self) -> &'static str {
        match self {
            Self::NeedsPackage => "stop_needs_package",
            Self::KeyNotAllowed => "stop_needs_key_allowed",
            Self::KeyNotAdded => "stop_needs_key_added",
            Self::MarketNotCovered => "stop_market_not_covered",
            Self::PackageConflict => "stop_package_conflict",
            Self::PackagesUnreadable => "packages_unreadable",
        }
    }

    /// What the person is told at prepare: nothing was prepared, and both ways on.
    pub(crate) fn prepare_sentence(self, coin: &str) -> String {
        match self {
            Self::NeedsPackage => "Orbit can't place stop-losses for this wallet yet: its Hyperliquid permissions don't include them. Nothing was prepared. You can update the wallet's Hyperliquid permissions on your Orbit page first, allowing Orbit's own Hyperliquid key, and then place the order with its stop-loss, or send this order without one.".into(),
            Self::KeyNotAllowed => "Orbit can't place stop-losses for this wallet: they need Orbit's own Hyperliquid key, which this wallet's permissions leave out. Nothing was prepared. You can allow Orbit's key on your Orbit page first (one more approval) and then place the order with its stop-loss, or send this order without one.".into(),
            Self::KeyNotAdded => "Orbit can't place stop-losses for this wallet yet: its own Hyperliquid key hasn't been added. Nothing was prepared. Orbit adds it after the wallet's first deposit reaches Hyperliquid, or once you approve it on your Orbit page if the page asks you to. You can wait for that and then place the order with its stop-loss, or send this order without one.".into(),
            Self::MarketNotCovered => format!("This wallet's Hyperliquid permissions don't cover stop-losses on {coin}. Nothing was prepared. You can add {coin} to the wallet's Hyperliquid markets on your Orbit page first and then place the order with its stop-loss, or send this order without one."),
            Self::PackageConflict => "This wallet's Hyperliquid packages disagree about stop-losses, so Orbit can't place one. Nothing was prepared. You can update or remove one of them on your Orbit page, or send this order without a stop-loss.".into(),
            Self::PackagesUnreadable => "Orbit couldn't read this wallet's Hyperliquid permissions just now, so it can't tell whether it may place the stop-loss. Nothing was prepared. Try again in a minute, or send the order without a stop-loss.".into(),
        }
    }

    /// The agent's way to a stop-loss Orbit can place (the order not sent yet, or already sent).
    pub(crate) fn way_on(self) -> &'static str {
        match self {
            Self::NeedsPackage => {
                "the owner updates the Hyperliquid package on the Orbit page and saves its markets with Orbit's key (get_perp_permissions shows what is missing); then run_activation_steps adds Orbit's key"
            }
            Self::KeyNotAllowed => {
                "save_perp_markets with with_signer true, the owner approves that update on the Orbit page, then run_activation_steps adds Orbit's key"
            }
            Self::KeyNotAdded => {
                "run_activation_steps adds Orbit's key (it waits for the wallet's first deposit to Hyperliquid; if it asks for the owner's approval, the owner gives it on the Orbit page)"
            }
            Self::MarketNotCovered => {
                "save_perp_markets including this market, and the owner approves that update on the Orbit page"
            }
            Self::PackageConflict => {
                "the owner updates or removes one of the conflicting packages (list_packages)"
            }
            Self::PackagesUnreadable => "try again in a minute",
        }
    }

    /// The agent's `next` at prepare.
    pub(crate) fn prepare_next(self) -> String {
        format!(
            "Ask which they want. Without a stop-loss: prepare_perp_order again without stop_loss_price or stop_loss_percent. With one: {}; then prepare this order again.",
            self.way_on()
        )
    }

    /// The agent's `next` for a stop-loss already given with a sent order: Orbit places it by
    /// itself once this is done, if the position is still open.
    pub(crate) fn sent_next(self) -> String {
        if self == Self::PackagesUnreadable {
            return "The order is sent; its stop-loss waits because Orbit couldn't read this wallet's Hyperliquid permissions. Orbit reads them again by itself; if this stays, the owner checks them on the Orbit page.".into();
        }
        format!(
            "The order is sent; its stop-loss waits. For Orbit to place it: {}. Orbit then places it by itself if the position is still open on that side. If the stop price is already past the market when that is done, it triggers at once; tell the owner before they finish the step.",
            self.way_on()
        )
    }

    /// What the person and the owner page are told for a stop-loss already sent: the reason and
    /// what lets Orbit place it. `page`: "this page" on the owner page, "the Orbit page" elsewhere.
    pub(crate) fn sent_sentence(self, page: &str) -> String {
        const THEN: &str = "then Orbit places the stop if the position is still open on that side, and if the price has already passed it, it goes off at once.";
        match self {
            Self::NeedsPackage => format!(
                "This wallet's Hyperliquid permissions don't include stop-losses. Update them on {page} and allow Orbit's own Hyperliquid key; {THEN}"
            ),
            Self::KeyNotAllowed | Self::KeyNotAdded => format!(
                "Orbit's own Hyperliquid key isn't added for this wallet. If {page} asks you to allow it, do so; otherwise Orbit adds it after the wallet's first deposit reaches Hyperliquid. Then Orbit places the stop if the position is still open on that side, and if the price has already passed it, it goes off at once."
            ),
            Self::MarketNotCovered => format!(
                "This wallet's Hyperliquid permissions don't cover this market. Add it on {page}; {THEN}"
            ),
            Self::PackageConflict => format!(
                "This wallet's Hyperliquid packages disagree about stop-losses. Update or remove one on {page}; once they agree, Orbit places the stop if the position is still open on that side, and if the price has already passed it, it goes off at once."
            ),
            Self::PackagesUnreadable => format!(
                "Orbit couldn't read this wallet's Hyperliquid permissions. It keeps trying by itself; if this stays, open the permissions on {page}."
            ),
        }
    }
}

/// The refusal at prepare for a stop-loss Orbit couldn't place (#389): nothing prepared, the
/// person's two ways on and the agent's `next`.
pub(crate) fn block_refusal(block: StopBlock, coin: &str) -> super::protective_orders::Refusal {
    super::protective_orders::Refusal {
        state: block.prepare_state(),
        sentence: block.prepare_sentence(coin),
        next: Some(block.prepare_next()),
    }
}

impl super::Service {
    /// #389: whether Orbit could place a stop-loss on `asset` for this wallet now, by the stop
    /// pass's own checks (package, market, Orbit's key). The package and market are local; the key
    /// takes one read of the keys Hyperliquid lists for the wallet. A failed read refuses: nothing
    /// is prepared on a guess.
    pub(crate) async fn stop_placeable(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
        asset: u32,
        coin: &str,
    ) -> Result<(), super::protective_orders::Refusal> {
        let (declared, coverage) = self.protective_declared(machine);
        if let Some(block) = stop_block(&declared, &coverage.assets, asset, true, true) {
            return Err(block_refusal(block, coin));
        }
        let Ok((listed, _)) = crate::reads::hypercore::extra_agents(cfg.safe).await else {
            return Err(super::protective_orders::Refusal {
                state: "busy",
                sentence: "Hyperliquid's list of this wallet's keys couldn't be read just now, so Orbit can't tell whether it may place the stop-loss. Nothing was prepared. Try again in a minute, or send the order without a stop-loss.".into(),
                next: None,
            });
        };
        let now = crate::reads::hypercore::now();
        let registered = self.hl_identity(cfg, Some(&listed)).is_some_and(|id| {
            crate::hl_agent::operator_is_registered(&listed, id.address, now).is_ok()
        });
        let key_allowed = self.live_signer_step(machine);
        match stop_block(&declared, &coverage.assets, asset, registered, key_allowed) {
            Some(block) => Err(block_refusal(block, coin)),
            None => Ok(()),
        }
    }
}

/// What a resting order's execute answer says about its stop-loss when nothing blocks it.
pub(crate) const RESTING_STOP_SENTENCE: &str = "Orbit places the stop-loss after your order fills.";

/// The execute answer's sentence for a stop-loss Orbit can't place yet (#390).
pub(crate) fn sent_blocked_sentence(block: StopBlock) -> String {
    format!(
        "The order was sent, but Orbit can't place its stop-loss yet. {}",
        block.sent_sentence("the Orbit page")
    )
}

/// Stop-losses given with orders that wait for Orbit's key on Hyperliquid.
pub(crate) fn waiting_for_key(state: &Path, safe: Address) -> usize {
    intents(state, safe)
        .iter()
        .filter(|i| i.state == "waiting" && i.reason.as_deref() == Some("signer_not_registered"))
        .count()
}

/// get_hyperliquid_signer_status's `stop_losses` line while Orbit's key isn't on Hyperliquid (#390).
pub(crate) fn key_status_stop_line(expired: bool, waiting: usize) -> String {
    let mut line = if expired {
        "Until Orbit's own key is on Hyperliquid again, Orbit can't place stop-losses for this wallet."
    } else {
        "Until Orbit's own key is on Hyperliquid, Orbit can't place stop-losses for this wallet."
    }
    .to_owned();
    match waiting {
        0 => {}
        1 => line.push_str(" 1 stop-loss given with an order is waiting for it."),
        n => line.push_str(&format!(
            " {n} stop-losses given with orders are waiting for it."
        )),
    }
    line
}

/// The not-placed reason of a waiting stop-loss ended with cancel_protection. Its record gives the
/// Activity row, never a Needs-you item: the person asked for it.
pub(crate) const ENDED_ON_REQUEST: &str = "cancelled";

/// Stop-losses given with orders on `coin` that wait to be placed: cancel_protection ends them with
/// the placed ones (a stop that waits on the owner would otherwise only go by acting).
pub(crate) fn waiting_on_market(
    state: &Path,
    safe: Address,
    coin: &str,
) -> Vec<(Intent, StopPreview)> {
    let mut out: Vec<(Intent, StopPreview)> = intents(state, safe)
        .into_iter()
        .filter(|i| i.state == "waiting" && i.stop_oid.is_none())
        .filter_map(|i| {
            let p = checked_preview(state, &i)?;
            (p.coin == coin).then_some((i, p))
        })
        .collect();
    out.sort_by(|a, b| a.0.intent_id.cmp(&b.0.intent_id));
    out
}

/// Binds a cancel's confirm to exactly the waiting stop-losses its preview named.
pub(crate) fn waiting_cancel_hash(
    safe: Address,
    coin: &str,
    waiting: &[(Intent, StopPreview)],
) -> String {
    let ids: Vec<&str> = waiting.iter().map(|(i, _)| i.intent_id.as_str()).collect();
    let h = keccak256(format!("{safe:#x}|{coin}|{}", ids.join(",")));
    format!("0x{}", alloy::hex::encode(&h[..8]))
}

/// The cancel preview's words for the waiting stop-losses on `coin`.
pub(crate) fn waiting_cancel_words(waiting: &[(Intent, StopPreview)], coin: &str) -> String {
    let named: Vec<String> = waiting
        .iter()
        .map(|(_, p)| match (&p.stop_price, p.stop_percent_bps) {
            (Some(px), _) => match crate::hl_exchange::WireDecimal::parse(px) {
                Ok(d) => format!("the stop-loss at {}", d.dollars()),
                Err(_) => "a stop-loss".to_owned(),
            },
            (None, Some(bps)) => format!(
                "the stop-loss {} {} your average entry price",
                super::protective_orders::percent(bps),
                if p.entry_is_buy { "below" } else { "above" }
            ),
            (None, None) => "a stop-loss".to_owned(),
        })
        .collect();
    match named.len() {
        0 => String::new(),
        1 => format!(
            "End {} given with your {coin} order, which Orbit hasn't placed yet; Orbit won't place it. Your {coin} position then has no stop-loss from that order.",
            named[0]
        ),
        n => format!(
            "End the {n} stop-losses given with your {coin} orders that Orbit hasn't placed yet ({}); Orbit won't place them. Your {coin} position then has no stop-loss from those orders.",
            named.join(", ")
        ),
    }
}

/// The conditions that would refuse a cancel on Hyperliquid's side, for ending a stop-loss Orbit
/// hasn't placed yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EndCondition {
    /// Orbit's key isn't on Hyperliquid (not registered).
    KeyNotRegistered,
    /// The owner's stop of Orbit's Hyperliquid key (or the orders alert) is on.
    KeyStopped,
    /// Execution is paused.
    Paused,
}

/// The one place each condition is allowed or refused for ending a waiting stop-loss. A missing key
/// gives way: ending sends nothing to Hyperliquid, and those without the key are the ones whose
/// stop waits (decided 20 Dec, subject to Security). The owner's two switches refuse: under them the
/// agent changes nothing, and ending a stop-loss removes a protection. The refusal says the truth:
/// the stop waits, and what happens to it.
pub(crate) fn waiting_end_rule(
    condition: EndCondition,
    coin: &str,
) -> Result<(), super::protective_orders::Refusal> {
    match condition {
        EndCondition::KeyNotRegistered => Ok(()),
        EndCondition::KeyStopped => Err(super::protective_orders::Refusal {
            state: "stopped",
            sentence: format!(
                "The stop-loss given with your {coin} order is waiting to be placed. It can't be ended while Orbit's Hyperliquid key is stopped for this wallet, and resuming the key places it, if the position is still open. Nothing was changed."
            ),
            next: Some("Tell the person before anyone resumes Orbit's key: resuming places this stop-loss. To end it, the key is resumed first and cancel_protection called before Orbit places it.".into()),
        }),
        EndCondition::Paused => Err(super::protective_orders::Refusal {
            state: "paused",
            sentence: format!(
                "The stop-loss given with your {coin} order is waiting to be placed. It can't be ended while execution is paused. The pause doesn't stop Orbit placing it, so Orbit places it as soon as it can, if the position is still open. Nothing was changed."
            ),
            next: Some("Tell the person: the pause doesn't hold this stop-loss. To end it, execution is resumed first (set_execution_paused { paused: false }) and cancel_protection called again.".into()),
        }),
    }
}

/// Whether a cancel refusal gives way to ending the waiting stop-losses on the market: only a key
/// Orbit can't sign with (no key here, not listed, expired, or one that won't load: all
/// `signer_not_registered`), and only with waiting stops in the call. A wrong chain, a key list
/// that can't be read (`busy`) and every other refusal still refuse (Security, 20 Dec).
pub(crate) fn refusal_gives_way(state: &str, waiting: bool) -> bool {
    waiting
        && state == "signer_not_registered"
        && waiting_end_rule(EndCondition::KeyNotRegistered, "").is_ok()
}

/// End waiting stop-losses on request: each closes as not placed ([`ENDED_ON_REQUEST`]) under its
/// own lock, so no pass places it meanwhile. One a running pass holds is not ended: the call says
/// so and nothing of it changes.
pub(crate) fn end_waiting_on_request(
    state: &Path,
    safe: Address,
    waiting: &[(Intent, StopPreview)],
    now_ms: u64,
) -> Result<Vec<(Intent, StopPreview)>, &'static str> {
    let mut locks = Vec::new();
    for (i, _) in waiting {
        match lock_intent(state, safe, &i.intent_id) {
            IntentLock::Busy => return Err("busy"),
            l => locks.push(l),
        }
    }
    let mut ended = Vec::new();
    for (i, p) in waiting {
        // Read again under the lock: a pass may have placed it since the preview.
        let Some(now) = intent_now(state, safe, &i.intent_id) else {
            continue;
        };
        if now.state != "waiting" || now.stop_oid.is_some() {
            continue;
        }
        if end_without_stop(state, &now, &p.coin, ENDED_ON_REQUEST, now_ms).is_ok() {
            ended.push((now, p.clone()));
        }
    }
    drop(locks);
    Ok(ended)
}

/// The first thing that keeps Orbit from placing a stop-loss on `asset`, in the stop pass's own
/// order (package, market, key). `registered`: Orbit's key is on Hyperliquid and usable now.
/// `key_allowed`: the wallet's live permissions carry Orbit's signer step.
pub(crate) fn stop_block(
    declared: &Result<Option<crate::packages::ProtectiveOrders>, &'static str>,
    covered: &[u32],
    asset: u32,
    registered: bool,
    key_allowed: bool,
) -> Option<StopBlock> {
    let declared = match declared {
        Ok(Some(d)) if d.allows(ProtectiveKind::StopLoss) => d,
        Ok(_) => return Some(StopBlock::NeedsPackage),
        Err(_) => return Some(StopBlock::PackagesUnreadable),
    };
    if ProtectiveGrouping::from_declared(&declared.grouping).is_none() {
        return Some(StopBlock::PackageConflict);
    }
    if !covered.contains(&asset) {
        return Some(StopBlock::MarketNotCovered);
    }
    if registered {
        return None;
    }
    Some(if key_allowed {
        StopBlock::KeyNotAdded
    } else {
        StopBlock::KeyNotAllowed
    })
}

/// The preview, when Orbit already keeps a stop-loss on this position from an earlier order: that
/// one is resized to the grown position at its own price, and both stay.
pub(crate) const EARLIER_STOP_GROWS: &str = "Orbit's earlier stop-loss on this position stays at its own price and grows with the position, so you'll have both. Stop-losses you placed yourself stay as they are.";
/// The preview otherwise.
pub(crate) const YOURS_STAY: &str =
    "Orbit adds it and never changes or removes a stop-loss you placed yourself.";
/// Added when Orbit can't tell whether it keeps an earlier stop-loss on this position.
pub(crate) const EARLIER_STOP_MAYBE: &str =
    "If Orbit already keeps a stop-loss on this position, that one grows with the position too.";

/// Whether Orbit keeps a stop-loss on this position from an earlier order: a guarding intent of
/// this Safe on this market, on the same side. `None` when a record can't be read.
pub(crate) fn earlier_stop_on(
    state: &Path,
    safe: Address,
    coin: &str,
    entry_is_buy: bool,
) -> Option<bool> {
    let mut unknown = false;
    for i in intents(state, safe)
        .iter()
        .filter(|i| i.state == "guarding")
    {
        match checked_preview(state, i) {
            Some(p) if p.coin == coin && p.entry_is_buy == entry_is_buy => return Some(true),
            Some(_) => {}
            None => unknown = true,
        }
    }
    (!unknown).then_some(false)
}

/// The preview's lines about the stop.
pub(crate) fn preview_words(
    ask: &StopAsk,
    is_buy: bool,
    whole: bool,
    coin: &str,
    resting: bool,
    earlier: Option<bool>,
) -> String {
    let mut parts = vec![match ask {
        StopAsk::Price(p) => format!(
            "Stop-loss: once this order fills, Orbit places a stop-loss at {}.",
            p.dollars()
        ),
        StopAsk::Percent(bps) => format!(
            "Stop-loss: once this order fills, Orbit places a stop-loss {} {} your average entry price.",
            super::protective_orders::percent(*bps),
            if is_buy { "below" } else { "above" }
        ),
    }];
    if whole {
        parts.push(format!(
            "It is a stop for your whole {coin} position, including what you already hold."
        ));
    }
    parts.push("It can only close the position.".into());
    match (whole, earlier) {
        (true, Some(true)) => parts.push(EARLIER_STOP_GROWS.into()),
        (true, None) => {
            parts.push(YOURS_STAY.into());
            parts.push(EARLIER_STOP_MAYBE.into());
        }
        _ => parts.push(YOURS_STAY.into()),
    }
    if resting {
        parts.push("Orbit places the stop after your order fills. If Orbit isn't running then, the stop waits until it runs.".into());
    }
    parts.join(" ")
}

// ── the reads a pass needs beyond the protective ones ───────────────────────

/// One entry order as `orderStatus` reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EntryStatus {
    pub coin: String,
    pub is_buy: bool,
    /// `open`, `filled`, `canceled`, `triggered`, `rejected`, ... as the exchange says.
    pub status: String,
    /// Some of it filled (`origSz` above `sz`, or `filled`).
    pub filled_some: bool,
    /// When the exchange received it (ms).
    pub timestamp_ms: u64,
}

/// `orderStatus` for a client order id. `Ok(None)`: Hyperliquid doesn't know it.
pub(crate) fn parse_entry_status(body: &Value) -> Result<Option<EntryStatus>, &'static str> {
    match body["status"].as_str() {
        Some("unknownOid") => return Ok(None),
        Some("order") => {}
        _ => return Err("entry_unreadable"),
    }
    let order = &body["order"]["order"];
    let status = body["order"]["status"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 64)
        .ok_or("entry_unreadable")?;
    let coin = order["coin"].as_str().ok_or("entry_unreadable")?;
    let is_buy = match order["side"].as_str() {
        Some("B") => true,
        Some("A") => false,
        _ => return Err("entry_unreadable"),
    };
    let (Some(sz), Some(orig)) = (
        order["sz"].as_str().and_then(amount),
        order["origSz"].as_str().and_then(amount),
    ) else {
        return Err("entry_unreadable");
    };
    let timestamp_ms = order["timestamp"].as_u64().ok_or("entry_unreadable")?;
    Ok(Some(EntryStatus {
        coin: coin.to_owned(),
        is_buy,
        status: status.to_owned(),
        filled_some: status == "filled" || orig > sz,
        timestamp_ms,
    }))
}

/// A non-negative decimal size at a fixed 18-place scale, for comparing exactly.
fn amount(text: &str) -> Option<u128> {
    let (whole, frac) = text.split_once('.').unwrap_or((text, ""));
    if whole.is_empty()
        || frac.len() > 18
        || whole.len() > 18
        || !whole
            .bytes()
            .chain(frac.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let whole: u128 = whole.parse().ok()?;
    let frac: u128 = format!("{frac:0<18}").parse().ok()?;
    whole.checked_mul(10u128.pow(18))?.checked_add(frac)
}

pub(crate) trait FillReads {
    /// `orderStatus` by client order id.
    async fn entry(&self, cloid: &str) -> Result<Option<EntryStatus>, &'static str>;
    /// The signed size and average entry price on `coin`, from one read; `None` when flat.
    async fn position_with_entry(
        &self,
        coin: &str,
    ) -> Result<Option<(String, WireDecimal)>, &'static str>;
}

impl FillReads for super::protective_orders::HttpVenue {
    async fn entry(&self, cloid: &str) -> Result<Option<EntryStatus>, &'static str> {
        let body = super::protective_orders::info_post(
            serde_json::json!({"type": "orderStatus", "user": format!("{:#x}", self.safe), "oid": cloid}),
        )
        .await?;
        parse_entry_status(&body)
    }
    async fn position_with_entry(
        &self,
        coin: &str,
    ) -> Result<Option<(String, WireDecimal)>, &'static str> {
        let body = super::protective_orders::info_post(serde_json::json!({
            "type": "clearinghouseState",
            "user": format!("{:#x}", self.safe),
            "dex": dex_of_coin(coin),
        }))
        .await?;
        parse_position_with_entry(&body, coin)
    }
}

/// The strict position read (`protective_orders::parse_position`), plus that row's `entryPx`.
pub(crate) fn parse_position_with_entry(
    body: &Value,
    coin: &str,
) -> Result<Option<(String, WireDecimal)>, &'static str> {
    let Some(signed) = super::protective_orders::parse_position(body, coin)? else {
        return Ok(None);
    };
    let row = body["assetPositions"]
        .as_array()
        .and_then(|rows| rows.iter().find(|r| r["position"]["coin"] == coin))
        .ok_or("position_unreadable")?;
    let entry = row["position"]["entryPx"]
        .as_str()
        .and_then(|t| WireDecimal::parse(t).ok())
        .ok_or("position_unreadable")?;
    Ok(Some((signed, entry)))
}

// ── one pass over one intent ────────────────────────────────────────────────

/// What one pass did for one intent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// The stop is on the book (placed now, or found from an earlier pass). `crossed`: the price
    /// was already past the trigger, so it fires at once.
    Placed {
        oid: u64,
        crossed: bool,
        generation: u32,
    },
    /// Nothing to do yet; the intent stays. The reason code says why.
    Waiting(&'static str),
    /// The entry never filled (cancelled, rejected, or never arrived): nothing to place.
    Dropped,
    /// The position is gone or turned the other way: nothing placed.
    Stale(&'static str),
    /// The records don't agree with each other, or the stop would be on the profit side: nothing
    /// placed, and Needs you says so.
    Refused(&'static str),
    /// Sent, but not read back: the next pass looks for it by its client order id.
    Unconfirmed,
}

/// How long an entry whose send has no known moment (the send stalled and its fate is unknown, or
/// the intent is from before this record had a send time) may take to arrive: the executor's
/// receipt wait (120 s) plus the CoreWriter processing delay (60 s), with room for a slow block.
/// Past it the stop is not placed, and Orbit says so (never silently).
pub(crate) const UNKNOWN_SEND_MAX_MS: u64 = 5 * 60 * 1000;

/// The arrival clock starts when the entry was sent: an id Hyperliquid doesn't know after the
/// CoreWriter processing delay from the send never arrived. With no known send moment, the wider
/// bound above applies from the intent.
fn never_arrived(intent: &Intent, now_ms: u64) -> bool {
    match (intent.sent_at_ms, intent.arrive_by_ms) {
        // An entry that could still come when its time was over got a later bound
        // ([`wait_for_late_entry`]): both must have passed.
        (Some(sent), by) => {
            now_ms.saturating_sub(sent) > (super::perp_order::CORE_PROCESSING_DELAY_S as u64) * 1000
                && by.is_none_or(|by| now_ms > by)
        }
        (None, Some(by)) => now_ms > by,
        (None, None) => now_ms.saturating_sub(intent.created_at_ms) > UNKNOWN_SEND_MAX_MS,
    }
}

/// What a review's status means for the stop waiting on it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ReviewNext {
    /// Still waiting for the window or the owner.
    Waiting,
    /// The review sent the entry and it was mined: the stop follows its fill from now.
    Sent,
    /// The review sent the entry but couldn't settle the outcome: the entry may still arrive, for
    /// the unknown-send bound counted from now.
    SentUnknown,
    /// The review ended without sending the entry: no stop, and Orbit says why.
    Ended(&'static str),
}

/// A review status (the pending-confirmations store's own words) read for the stop.
/// How long past a review's expiry a status that never settles (still sending, or one this code
/// doesn't know) is waited on before the stop ends with a notice: never a wait without end.
pub(crate) const REVIEW_BACKSTOP_S: i64 = 24 * 60 * 60;

/// How long an unreadable review store is waited on, from the intent: past the longest review
/// (its expiry) plus the backstop.
pub(crate) const REVIEW_UNREADABLE_MAX_MS: u64 = 8 * 24 * 60 * 60 * 1000;

pub(crate) fn review_next(status: Option<&str>, expires_unix: i64, now_unix: i64) -> ReviewNext {
    let past_backstop = now_unix > expires_unix.saturating_add(REVIEW_BACKSTOP_S);
    match status {
        Some("pending") if now_unix <= expires_unix => ReviewNext::Waiting,
        Some("pending") | Some("expired") => ReviewNext::Ended("review_expired"),
        // Claimed or broadcast, not mined yet: the send isn't done, so the arrival clock waits.
        Some("executing" | "broadcast_pending") if !past_backstop => ReviewNext::Waiting,
        Some("executed") => ReviewNext::Sent,
        Some("unresolved") => ReviewNext::SentUnknown,
        Some("objected" | "rejected") => ReviewNext::Ended("review_rejected"),
        Some("failed" | "dropped") => ReviewNext::Ended("review_not_sent"),
        // A status this code doesn't know: wait, never guess, but not without end.
        Some(_) if !past_backstop => ReviewNext::Waiting,
        Some(_) => ReviewNext::Ended("review_unknown"),
        None => ReviewNext::Ended("review_missing"),
    }
}

/// The review store didn't answer: wait, until the backstop from the intent.
pub(crate) fn review_unreadable(intent: &Intent, now_ms: u64) -> ReviewNext {
    if now_ms.saturating_sub(intent.created_at_ms) > REVIEW_UNREADABLE_MAX_MS {
        ReviewNext::Ended("review_unknown")
    } else {
        ReviewNext::Waiting
    }
}

/// A stop-loss the owner asked for that ended without a stop on the book: kept for activity and
/// Needs you, so it never ends silently.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct NotPlaced {
    pub intent_id: String,
    pub coin: String,
    pub reason: String,
    pub ended_at_ms: u64,
    /// When the order it came with was made: tells two not placed on one market apart. Absent
    /// in records written before 0.1.19.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ordered_at_ms: Option<u64>,
}

/// The time a not-placed stop-loss's Needs-you item adds to its title when another one for the
/// same market is shown: its order's (`ordered`), or its end for an older record (`ended`). The
/// page formats it. `None` when it is the only one.
pub(crate) fn not_placed_title_at(gone: &NotPlaced, same_market_shown: usize) -> Option<Value> {
    if same_market_shown < 2 {
        return None;
    }
    Some(match gone.ordered_at_ms {
        Some(ms) => serde_json::json!({"kind": "ordered", "at_unix": ms / 1000}),
        None => serde_json::json!({"kind": "ended", "at_unix": gone.ended_at_ms / 1000}),
    })
}

fn not_placed_path(state: &Path, safe: Address, intent_id: &str) -> PathBuf {
    dir(state, safe)
        .join("not-placed")
        .join(format!("{intent_id}.json"))
}

/// Record why a stop-loss was not placed, then close its intent. The words, by reason.
pub(crate) fn end_without_stop(
    state: &Path,
    intent: &Intent,
    coin: &str,
    reason: &str,
    now_ms: u64,
) -> std::io::Result<NotPlaced> {
    let record = NotPlaced {
        intent_id: intent.intent_id.clone(),
        coin: coin.to_owned(),
        reason: reason.to_owned(),
        ended_at_ms: now_ms,
        ordered_at_ms: Some(intent.created_at_ms),
    };
    put_atomic(
        &not_placed_path(state, intent.safe, &intent.intent_id),
        &serde_json::to_vec_pretty(&record).map_err(std::io::Error::other)?,
    )?;
    close_intent(state, intent);
    // Records past what Needs you shows (a week) are kept a while longer, then go.
    for old in not_placed(state, intent.safe) {
        if now_ms.saturating_sub(old.ended_at_ms) > NOT_PLACED_KEEP_MS {
            let _ = std::fs::remove_file(not_placed_path(state, intent.safe, &old.intent_id));
        }
    }
    Ok(record)
}

/// How long a not-placed record is kept.
pub(crate) const NOT_PLACED_KEEP_MS: u64 = 30 * 24 * 60 * 60 * 1000;

/// Stop-losses not placed for this Safe, newest first.
pub(crate) fn not_placed(state: &Path, safe: Address) -> Vec<NotPlaced> {
    let Ok(entries) = std::fs::read_dir(dir(state, safe).join("not-placed")) else {
        return vec![];
    };
    let mut out: Vec<NotPlaced> = entries
        .flatten()
        .filter_map(|e| std::fs::read(e.path()).ok())
        .filter_map(|b| serde_json::from_slice(&b).ok())
        .collect();
    out.sort_by_key(|n| std::cmp::Reverse(n.ended_at_ms));
    out
}

/// The owner- and agent-read sentence for a stop-loss not placed.
pub(crate) fn not_placed_sentence(coin: &str, reason: &str) -> String {
    match reason {
        "review_rejected" => format!(
            "Orbit didn't place the stop-loss for your {coin} order, because the order wasn't approved and was never sent."
        ),
        "review_unknown" => format!(
            "Orbit didn't place the stop-loss for your {coin} order, because Orbit couldn't tell whether its review sent the order. If a position came from it, that position has no stop-loss from this order."
        ),
        "no_position" | "stale" => format!(
            "Orbit didn't place the stop-loss for your {coin} order, because the position was already closed when Orbit came to place it."
        ),
        "position_turned" => format!(
            "Orbit didn't place the stop-loss for your {coin} order, because the position had turned the other way when Orbit came to place it."
        ),
        "profit_side" => format!(
            "Orbit didn't place the stop-loss for your {coin} order, because after the fill the stop price was on the profit side of your average entry price, and Orbit places a stop-loss only on the loss side."
        ),
        "rejected" => format!(
            "Orbit didn't place the stop-loss for your {coin} order, because Hyperliquid refused it."
        ),
        "no_usable_price" => format!(
            "Orbit didn't place the stop-loss for your {coin} order, because it couldn't work out a price Hyperliquid accepts."
        ),
        "preview_mismatch" | "entry_mismatch" | "refused" => format!(
            "Orbit didn't place the stop-loss for your {coin} order, because Orbit's record of the order doesn't match what was confirmed."
        ),
        ENDED_ON_REQUEST => format!(
            "The stop-loss for your {coin} order was ended at your agent's request before Orbit placed it. Orbit won't place it."
        ),
        "review_expired" | "review_not_sent" | "review_missing" => format!(
            "Orbit didn't place the stop-loss for your {coin} order, because its review ended and the order was never sent."
        ),
        _ => format!(
            "Orbit didn't place the stop-loss for your {coin} order, because the order didn't fill or never reached Hyperliquid. If a position came from it, that position has no stop-loss from this order."
        ),
    }
}

/// What the confirming call says about the stop-loss when its order went to review.
pub(crate) const IN_REVIEW_SENTENCE: &str = "This order waits for review. Orbit keeps its stop-loss and places it after the order is sent and fills. If the review ends without sending the order, Orbit says so in the activity feed and in Needs you.";

/// One pass for one intent: read the entry, read the position, and add the stop or bring it to
/// the position's size.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn pass_one<V: Venue + FillReads>(
    venue: &V,
    auth: &Authority<'_>,
    intent: &Intent,
    preview: Option<&StopPreview>,
    signer: &(dyn alloy::signers::Signer + Send + Sync),
    nonces: &crate::hl_agent::Nonces,
    hooks: &mut PassHooks<'_>,
) -> Step {
    // The records first: the preview must be the confirmed one, by hash.
    let Some(preview) = preview else {
        return Step::Refused("preview_mismatch");
    };
    if preview.safe != auth.account || preview.chain_id != auth.chain_id {
        return Step::Refused("preview_mismatch");
    }
    let Some(ask) = preview.ask() else {
        return Step::Refused("preview_mismatch");
    };
    let now = (auth.now)();
    // A guarding intent's entry filled: only a stop on the book makes an intent guarding. Its slot
    // may carry a later order by now ([`held_entry_slots`]), so the entry isn't read again.
    if intent.state != "guarding" {
        // The entry, by its client order id. An order with that id from before this intent is an
        // earlier use of the same slot, not this entry.
        let entry = match venue.entry(&intent.entry_cloid).await {
            Ok(e) => e.filter(|e| e.timestamp_ms >= intent.created_at_ms),
            Err(_) => return Step::Waiting("busy"),
        };
        let Some(entry) = entry else {
            return if never_arrived(intent, now) {
                Step::Dropped
            } else {
                Step::Waiting("entry_not_seen_yet")
            };
        };
        if entry.coin != preview.coin || entry.is_buy != preview.entry_is_buy {
            return Step::Refused("entry_mismatch");
        }
        if !entry.filled_some {
            return if entry.status == "open" {
                Step::Waiting("entry_open")
            } else {
                Step::Dropped
            };
        }
    }
    // The stop already on the book from an earlier pass: found by its client order id. Each
    // replacement of a new size gets the next generation's id, so a pass that stopped between
    // placing the new stop and cancelling the old one finds both and finishes the swap.
    let generation = intent.generation;
    let next = stop_cloid_gen(&intent.intent_id, generation.saturating_add(1));
    let book = match venue.open_orders(dex_of_coin(&preview.coin)).await {
        Ok(b) => b,
        Err(_) => return Step::Waiting("busy"),
    };
    let close_is_buy = !preview.entry_is_buy;
    // Stops of earlier generations whose cancel didn't land: the record has moved past them, so
    // nothing else looks for them. Each pass sweeps them until they are gone from the book. Only a
    // row this intent recorded sending is cancelled (#332): a row with an old id that Orbit never
    // signed is never Orbit's to cancel.
    let stale: Vec<u64> = (0..generation)
        .filter_map(|g| match intent.sends {
            None => ours(&book, stop_cloid_gen(&intent.intent_id, g)),
            Some(_) => ours_recorded(&book, intent, g, &preview.coin, close_is_buy),
        })
        .map(|r| r.oid)
        .collect();
    if !stale.is_empty() && older_may_go(auth).await {
        let _ = cancel_rows(
            venue,
            auth,
            &preview.coin,
            preview.asset,
            &stale,
            signer,
            nonces,
        )
        .await;
    }
    // Only a row that is this intent's own stop is taken as one: its client id, on this coin, on
    // the closing side, a reduce-only stop-loss trigger, at a trigger this intent recorded
    // signing for that id (#332). Any other row with the id is left to the order watch. The size
    // is judged below: a stop of another size is replaced by one of the live size.
    if let Some(row) = ours_recorded(
        &book,
        intent,
        generation.saturating_add(1),
        &preview.coin,
        close_is_buy,
    ) {
        let oid = row.oid;
        if let Some(old) = ours_recorded(&book, intent, generation, &preview.coin, close_is_buy)
            && older_may_go(auth).await
        {
            let _ = cancel_rows(
                venue,
                auth,
                &preview.coin,
                preview.asset,
                &[old.oid],
                signer,
                nonces,
            )
            .await;
        }
        return Step::Placed {
            oid,
            crossed: false,
            generation: generation.saturating_add(1),
        };
    }
    let (cloid, place_generation, replaces) =
        match ours_recorded(&book, intent, generation, &preview.coin, close_is_buy) {
            Some(row) => {
                // A stop of the live size stays; any other size is replaced by one of the live
                // size (larger after a later fill, smaller after a partial close).
                let (signed, _) = match venue.position_with_entry(&preview.coin).await {
                    Ok(Some(p)) => p,
                    Ok(None) => return no_position(intent, now),
                    Err(_) => return Step::Waiting("busy"),
                };
                let Ok(position) =
                    PositionToGuard::from_signed_size(preview.asset, &signed, preview.sz_decimals)
                else {
                    return Step::Waiting("position_unreadable");
                };
                if position.is_long() != preview.entry_is_buy {
                    return Step::Stale("position_turned");
                }
                let same = WireDecimal::parse(&row.size).map(|s| s.value_cmp(position.size()))
                    == Ok(std::cmp::Ordering::Equal);
                // A resize Hyperliquid kept refusing (#376): the stop of the old size stays, and
                // Orbit doesn't send another.
                if same || intent.resize_ended_ms.is_some() {
                    return Step::Placed {
                        oid: row.oid,
                        crossed: false,
                        generation,
                    };
                }
                (
                    next,
                    generation.saturating_add(1),
                    Some((row.oid, row.trigger_px.clone())),
                )
            }
            // A stop placed earlier and gone from the book filled or was cancelled: nothing to add.
            None if intent.state == "guarding" => return Step::Dropped,
            // The id held by another order (#332): an intent with send records places its stop
            // under the next id, so the position is covered, at most STEP_OVERS_MAX ids in all.
            // The other order is left alone, for the order watch. An intent saved before 0.1.19
            // never steps: it waits, and Needs you says so.
            None => {
                let mut g = generation;
                while let Some(row) = held_by_another(&book, intent, g, &preview.coin, close_is_buy)
                {
                    let next_g = g.saturating_add(1);
                    if intent.sends.is_none()
                        || intent.step_overs + new_step_overs(intent, next_g) > STEP_OVERS_MAX
                    {
                        hooks.blocked_by = Some(blocking_row(row));
                        return Step::Waiting(STOP_ID_IN_USE);
                    }
                    g = next_g;
                }
                (stop_cloid_gen(&intent.intent_id, g), g, None)
            }
        };
    // Local gates: the owner's stop switch and the check for orders Orbit didn't send hold it;
    // the pause doesn't (it is a close).
    if let Err(r) = (auth.gates)() {
        return Step::Waiting(r.state);
    }
    let declared = match &auth.declared {
        Ok(Some(d)) if d.allows(ProtectiveKind::StopLoss) => d,
        Ok(_) => return Step::Waiting("needs_package"),
        Err(_) => return Step::Waiting("packages_unreadable"),
    };
    let Some(grouping) = ProtectiveGrouping::from_declared(&declared.grouping) else {
        return Step::Waiting("package_conflict");
    };
    if !auth.covered_assets.contains(&preview.asset) {
        return Step::Waiting("market_not_covered");
    }
    if registration(venue, auth).await.is_err() {
        return Step::Waiting("signer_not_registered");
    }
    // THE ONLY SOURCE OF SIDE AND SIZE, read now.
    let (signed, entry_px) = match venue.position_with_entry(&preview.coin).await {
        Ok(Some(p)) => p,
        Ok(None) => return no_position(intent, now),
        Err(_) => return Step::Waiting("busy"),
    };
    let Ok(position) =
        PositionToGuard::from_signed_size(preview.asset, &signed, preview.sz_decimals)
    else {
        return Step::Waiting("position_unreadable");
    };
    let long = position.is_long();
    // The first stop is taken only from a read that reflects the fill (#328). A read showing the
    // other side, or exactly the size from before the order, waits for a read at least
    // NO_POSITION_RECHECK_MS later; if that one still shows it, the pass goes on as 0.1.18 did.
    // A resize (an earlier stop on the book) takes the read as it is.
    let first_stop = replaces.is_none();
    if long != preview.entry_is_buy {
        if first_stop && !waited_for_fill(intent, now) {
            return Step::Waiting(FILL_NOT_SEEN);
        }
        return Step::Stale("position_turned");
    }
    if first_stop
        && preview.whole_position
        && preview
            .size_before
            .as_deref()
            .is_some_and(|before| same_signed_size(before, &signed))
        && !waited_for_fill(intent, now)
    {
        return Step::Waiting(FILL_NOT_SEEN);
    }
    let percent = matches!(ask, StopAsk::Percent(_));
    let trigger = match ask {
        StopAsk::Price(p) => p,
        StopAsk::Percent(bps) => {
            match trigger_from_percent(&entry_px, bps, long, preview.sz_decimals) {
                Some(t) => t,
                None => return Step::Refused("no_usable_price"),
            }
        }
    };
    if !loss_side(&trigger, &entry_px, long) {
        return Step::Refused("profit_side");
    }
    // A replacement never loosens: the stop it replaces keeps its trigger when that is the
    // tighter one (a percentage of a new average entry can sit further away).
    let trigger = match &replaces {
        Some((_, Some(old)))
            if old.value_cmp(&trigger)
                == if long {
                    std::cmp::Ordering::Greater
                } else {
                    std::cmp::Ordering::Less
                } =>
        {
            old.clone()
        }
        _ => trigger,
    };
    // A percentage stop already past the price is sent only on a second read: the first read
    // after the fill can still show the old average entry (and size). A second read that still
    // puts it past the price sends it, and it fires at once, as before.
    if percent
        && intent
            .crossed_seen_ms
            .is_none_or(|first| now.saturating_sub(first) < NO_POSITION_RECHECK_MS)
        && let Ok(Some(m)) = venue.market(&preview.coin).await
        && m.asset == preview.asset
        && !loss_side(&trigger, &m.mark, long)
    {
        return Step::Waiting(CROSSED_RECHECK);
    }
    let slippage = stop_slippage(
        None,
        auth.owner_stop_slippage_bps
            .filter(|b| super::protective_orders::readable_slippage(*b).is_ok()),
        declared
            .market_slippage_bps
            .filter(|_| auth.listed_assets.contains(&preview.asset)),
        declared
            .unlisted_market_slippage_bps
            .filter(|_| !auth.listed_assets.contains(&preview.asset)),
    );
    let order = match ProtectiveOrder::guarding(
        &position,
        ProtectiveKind::StopLoss,
        trigger.clone(),
        slippage.map(|s| s.bps),
    ) {
        Ok(o) => o.with_cloid(cloid),
        Err(_) => return Step::Refused("no_usable_price"),
    };
    // After a send that was left unconfirmed, nothing new is signed until it had time to land:
    // this pass's book read didn't find it, and the read right before a send must not find it
    // either, at least UNCONFIRMED_SETTLE_MS after that send.
    if intent
        .unconfirmed_ms
        .is_some_and(|at| now.saturating_sub(at) < UNCONFIRMED_SETTLE_MS)
    {
        return Step::Waiting(UNCONFIRMED_RECHECK);
    }
    // After a refusal, at most one send a pass: a quicker look (the 1-second loop of a call, the
    // follow-ups after a review's send) signs nothing new.
    if intent
        .refused
        .as_ref()
        .is_some_and(|r| now.saturating_sub(r.last_ms) < hooks.refused_gap_ms)
    {
        return Step::Waiting("rejected");
    }
    let sent = SentStop {
        coin: preview.coin.clone(),
        is_buy: order.is_buy(),
        size: order.size().clone(),
        trigger: order.trigger_price().clone(),
    };
    // What is about to be signed is saved first (#332): a row with this id is later taken as
    // Orbit's only if it matches a saved send. Not saved: nothing is signed.
    if let Some(sends) = &intent.sends {
        let record = SentRecord {
            generation: place_generation,
            coin: sent.coin.clone(),
            is_buy: sent.is_buy,
            size: sent.size.as_str().to_owned(),
            trigger: sent.trigger.as_str().to_owned(),
        };
        if !sends.contains(&record) {
            let mut saved = intent.clone();
            if replaces.is_none() {
                saved.step_overs = intent.step_overs + new_step_overs(intent, place_generation);
            }
            let mut list = sends.clone();
            list.push(record);
            let extra = list.len().saturating_sub(SENT_RECORDS_KEPT);
            list.drain(..extra);
            saved.sends = Some(list);
            // The send is marked unconfirmed in the same write: if the process dies before its
            // answer, the next process's order watch waits for it (`unconfirmed_send_recent`)
            // instead of judging a stop Orbit sent as someone else's order, and no twin is signed
            // until it settles. The settle after this pass replaces the mark as before.
            saved.unconfirmed_ms = Some(now);
            if !(hooks.record)(&saved) {
                return Step::Waiting("record_unwritable");
            }
        }
    }
    let action = ProtectiveAction::Place {
        orders: vec![order],
        grouping,
    };
    let Ok(signed_action) = crate::hl_agent::sign_protective_action(
        &action,
        &crate::hl_agent::JustRead::default(),
        signer,
        nonces,
        (auth.now)(),
    )
    .await
    else {
        return Step::Waiting("not_signed");
    };
    // Immediately before the send: the local gates again, and the mark (a crossed trigger is
    // still placed; the status says it fired at once).
    if let Err(r) = (auth.gates)() {
        return Step::Waiting(r.state);
    }
    let crossed = match venue.market(&preview.coin).await {
        Ok(Some(m)) if m.asset == preview.asset => !loss_side(&trigger, &m.mark, long),
        _ => false,
    };
    // Right before the send, the book again. A stop with this client id that is exactly the one
    // this pass would send (another pass's, or an earlier send that answered late) is adopted,
    // never sent twice. Any other row with this id is left to the order watch, and nothing is sent.
    let Ok(book) = venue.open_orders(dex_of_coin(&preview.coin)).await else {
        return Step::Waiting("busy");
    };
    if let Some(row) = ours_matching(&book, cloid, &sent) {
        let oid = row.oid;
        tracing::debug!(intent_id = %intent.intent_id, "perp stop already on the book before the send; adopted");
        retire_replaced(venue, auth, preview, &replaces, signer, nonces).await;
        return Step::Placed {
            oid,
            crossed,
            generation: place_generation,
        };
    }
    let id = cloid_text(cloid);
    if let Some(row) = book
        .iter()
        .find(|r| r.cloid.as_deref() == Some(id.as_str()))
    {
        hooks.blocked_by = Some(blocking_row(row));
        return Step::Waiting(STOP_ID_IN_USE);
    }
    // From the send until the caller records the order id, the order watch waits (it never waits
    // on a pass that only reads).
    hooks.placing = Some(crate::hl_monitor::placing());
    let refused = match venue.submit(&signed_action.body).await {
        // A top-level "ok" can still carry a refusal for the order itself.
        Ok(o) if o.status == "ok" => super::protective_orders::order_reason(&o.raw, 0),
        Ok(o) if o.status == "busy" => return Step::Waiting("busy"),
        Ok(o) if o.status == "rejected" => {
            hooks.refusal = Some(o.reason.as_deref().and_then(refusal_text));
            return Step::Waiting("rejected");
        }
        _ => return Step::Unconfirmed,
    };
    if let Some(reason) = &refused {
        tracing::debug!(intent_id = %intent.intent_id, reason = %reason, "perp stop refused by the exchange");
    }
    for attempt in 0..2 {
        if attempt > 0 {
            venue.settle().await;
        }
        if let Ok(book) = venue.open_orders(dex_of_coin(&preview.coin)).await
            && let Some(row) = ours_matching(&book, cloid, &sent)
        {
            let oid = row.oid;
            // The stop of the old size goes only once the new one is on the book; if the
            // cancel doesn't land, every later pass sweeps it as an earlier generation.
            retire_replaced(venue, auth, preview, &replaces, signer, nonces).await;
            return Step::Placed {
                oid,
                crossed,
                generation: place_generation,
            };
        }
    }
    if let Some(reason) = &refused {
        // Refused and not on the book: nothing was placed; a later pass tries again, until
        // REFUSED_MAX_MS after the first refusal.
        hooks.refusal = Some(refusal_text(reason));
        return Step::Waiting("rejected");
    }
    // A stop that triggered at once may already be gone from the book; the next pass reads the
    // position and the book again before doing anything.
    Step::Unconfirmed
}

/// A row that can be this intent's earlier stop: the client id, the coin, the closing side, a
/// reduce-only stop-loss trigger. Size and trigger are judged by the caller.
fn ours_own<'a>(
    book: &'a [OpenRow],
    cloid: u128,
    coin: &str,
    close_is_buy: bool,
) -> Option<&'a OpenRow> {
    let id = cloid_text(cloid);
    book.iter().find(|r| {
        r.cloid.as_deref() == Some(id.as_str())
            && r.coin == coin
            && r.reduce_only
            && r.is_trigger
            && r.kind == Some(ProtectiveKind::StopLoss)
            && r.is_buy == close_is_buy
    })
}

/// How long after an unconfirmed send the order watch still counts it as a send in progress
/// (#332): a pass adopts the late row well within it; an older one never holds the watch.
pub(crate) const UNCONFIRMED_WATCH_MS: u64 = 120_000;

/// Whether an intent of this Safe has an unconfirmed send younger than [`UNCONFIRMED_WATCH_MS`]
/// (#332): the order watch waits for it as for a send in progress, within its usual bound. Read
/// from the intent files, so it holds across passes and a restart.
pub(crate) fn unconfirmed_send_recent(state: &Path, safe: Address, now_ms: u64) -> bool {
    intents(state, safe).iter().any(|i| {
        i.unconfirmed_ms
            .is_some_and(|at| now_ms.saturating_sub(at) < UNCONFIRMED_WATCH_MS)
    })
}

/// Seconds until the next background pass: the background interval, but no more than
/// - the fill-read recheck while a first stop waits for a read that reflects its fill (#328), so
///   the wait without a stop stays about [`NO_POSITION_RECHECK_MS`], not a whole cycle;
/// - just past [`UNCONFIRMED_SETTLE_MS`] while a send is unconfirmed (#332), so its late row is
///   adopted, and its order id recorded, before the order watch stops waiting for it, at every
///   pace. Only for as long as the watch waits for it ([`UNCONFIRMED_WATCH_MS`]): an older mark
///   keeps the pace.
pub(crate) fn next_pass_in_s<'a>(
    interval_s: u64,
    intents: impl IntoIterator<Item = &'a Intent>,
    now_ms: u64,
) -> u64 {
    let (mut fill_wait, mut unconfirmed) = (false, false);
    for i in intents {
        fill_wait |= i.reason.as_deref() == Some(FILL_NOT_SEEN);
        unconfirmed |= i
            .unconfirmed_ms
            .is_some_and(|at| now_ms.saturating_sub(at) < UNCONFIRMED_WATCH_MS);
    }
    let mut wait = interval_s;
    if fill_wait {
        wait = wait.min(NO_POSITION_RECHECK_MS.div_ceil(1_000));
    }
    if unconfirmed {
        wait = wait.min(UNCONFIRMED_SETTLE_MS.div_ceil(1_000) + 1);
    }
    wait
}

/// Needs you, for a stop whose id another order holds (#332). The order is named the way the
/// orders alert names one (market, side, size, price, time); one that can't be read in full is
/// left out of the sentence, never shown as a placeholder.
pub(crate) fn stop_id_in_use_sentence(state: &Path, intent: &Intent) -> String {
    let coin = checked_preview(state, intent).map_or_else(|| "perp".to_string(), |p| p.coin);
    let order = intent
        .blocked_by
        .as_ref()
        .filter(|f| f.side.is_some() && f.size.is_some() && f.price.is_some() && f.time_ms != 0)
        .and_then(crate::hl_monitor::Foreign::line)
        .map(|l| format!(": {l}"))
        .unwrap_or_default();
    format!(
        "Another order on your Hyperliquid account is in the way of the stop-loss for your {coin} position{order}. Orbit doesn't place its stop while that order is open, so this position has no stop-loss from Orbit until it is gone. Check your open orders on Hyperliquid."
    )
}

/// What a pass hands its caller besides its step (#332).
pub(crate) struct PassHooks<'a> {
    /// Saves the intent with a new send record, before anything is signed. `false`: not saved,
    /// and nothing is sent.
    pub record: &'a (dyn Fn(&Intent) -> bool + Send + Sync),
    /// Held from the send until the caller has recorded the order id, so the order watch waits
    /// for it. Taken only when something is sent.
    pub placing: Option<crate::hl_monitor::Placing>,
    /// The order holding this stop's id, when the pass waits on `stop_id_in_use`.
    pub blocked_by: Option<crate::hl_monitor::Foreign>,
    /// Set when this pass sent the stop and Hyperliquid refused it: its words, if any.
    pub refusal: Option<Option<String>>,
    /// After a refusal, no new send for this long: the background pace, so at most one a pass.
    pub refused_gap_ms: u64,
}

impl<'a> PassHooks<'a> {
    pub(crate) fn new(record: &'a (dyn Fn(&Intent) -> bool + Send + Sync)) -> Self {
        Self {
            record,
            placing: None,
            blocked_by: None,
            refusal: None,
            refused_gap_ms: 0,
        }
    }
}

/// The row with this generation's id that this intent recorded sending (#332): [`ours_own`], at a
/// trigger the intent signed for that id. An intent saved before 0.1.19 has no records and keeps
/// the earlier rule.
fn ours_recorded<'a>(
    book: &'a [OpenRow],
    intent: &Intent,
    generation: u32,
    coin: &str,
    close_is_buy: bool,
) -> Option<&'a OpenRow> {
    let row = ours_own(
        book,
        stop_cloid_gen(&intent.intent_id, generation),
        coin,
        close_is_buy,
    )?;
    let Some(sends) = &intent.sends else {
        return Some(row);
    };
    sends
        .iter()
        .any(|s| {
            s.generation == generation
                && s.coin == coin
                && s.is_buy == close_is_buy
                && row
                    .trigger_px
                    .as_ref()
                    .zip(WireDecimal::parse(&s.trigger).ok())
                    .is_some_and(|(t, r)| t.value_cmp(&r).is_eq())
        })
        .then_some(row)
}

/// A row with this generation's id that is not this intent's own (#332).
fn held_by_another<'a>(
    book: &'a [OpenRow],
    intent: &Intent,
    generation: u32,
    coin: &str,
    close_is_buy: bool,
) -> Option<&'a OpenRow> {
    if ours_recorded(book, intent, generation, coin, close_is_buy).is_some() {
        return None;
    }
    let id = cloid_text(stop_cloid_gen(&intent.intent_id, generation));
    book.iter()
        .find(|r| r.cloid.as_deref() == Some(id.as_str()))
}

/// The ids a placement under `to_generation` steps over that no earlier send of this intent
/// stepped over already (#332).
fn new_step_overs(intent: &Intent, to_generation: u32) -> u32 {
    let reached = intent
        .sends
        .iter()
        .flatten()
        .map(|s| s.generation)
        .filter(|g| *g > intent.generation)
        .max()
        .unwrap_or(intent.generation);
    to_generation.saturating_sub(reached.max(intent.generation))
}

/// The order holding a stop's id, as the order watch writes an order.
fn blocking_row(row: &OpenRow) -> crate::hl_monitor::Foreign {
    crate::hl_monitor::Foreign {
        kind: "open_order".into(),
        coin: row.coin.clone(),
        oid: Some(row.oid),
        tid: None,
        side: Some(if row.is_buy { "B" } else { "A" }.into()),
        size: Some(row.size.clone()),
        price: row.trigger_px.as_ref().map(|t| t.as_str().to_owned()),
        time_ms: row.placed_ms.unwrap_or(0),
    }
}

/// What this pass sends, to tell its own stop from any other row with the same client id.
struct SentStop {
    coin: String,
    is_buy: bool,
    size: WireDecimal,
    trigger: WireDecimal,
}

/// The row with this client id that is exactly the stop this pass would send: coin, side, size,
/// trigger, a reduce-only stop-loss trigger. Only such a row is taken as Orbit's own.
fn ours_matching<'a>(book: &'a [OpenRow], cloid: u128, sent: &SentStop) -> Option<&'a OpenRow> {
    let id = cloid_text(cloid);
    book.iter().find(|r| {
        r.cloid.as_deref() == Some(id.as_str())
            && r.coin == sent.coin
            && r.reduce_only
            && r.is_trigger
            && r.kind == Some(ProtectiveKind::StopLoss)
            && r.is_buy == sent.is_buy
            && WireDecimal::parse(&r.size).is_ok_and(|z| z.value_cmp(&sent.size).is_eq())
            && r.trigger_px
                .as_ref()
                .is_some_and(|t| t.value_cmp(&sent.trigger).is_eq())
    })
}

/// While paused, no older stop is cancelled for a newer one. It is of an earlier generation from
/// then on, so the first pass after the pause sweeps it, and so does the cleanup after a close.
async fn older_may_go(auth: &Authority<'_>) -> bool {
    auth.pause.own() == Pause::Off && auth.pause.either().await == Pause::Off
}

/// The stop of the old size, once the new one is on the book.
async fn retire_replaced<V: Venue>(
    venue: &V,
    auth: &Authority<'_>,
    preview: &StopPreview,
    replaces: &Option<(u64, Option<WireDecimal>)>,
    signer: &(dyn alloy::signers::Signer + Send + Sync),
    nonces: &crate::hl_agent::Nonces,
) {
    if let Some((old, _)) = replaces
        && older_may_go(auth).await
    {
        let _ = cancel_rows(
            venue,
            auth,
            &preview.coin,
            preview.asset,
            &[*old],
            signer,
            nonces,
        )
        .await;
    }
}

fn ours(book: &[OpenRow], cloid: u128) -> Option<&OpenRow> {
    let id = cloid_text(cloid);
    book.iter()
        .find(|r| r.cloid.as_deref() == Some(id.as_str()) && r.reduce_only && r.is_trigger)
}

/// What a pass result does to the intent's record, and the refusal shape for a preview.
/// Returns false when the record could not be written; the caller then reports
/// the stop as unconfirmed, so a lost write never hides a stop that needs the user.
pub(crate) fn settle(state: &Path, intent: &Intent, step: &Step, now_ms: u64) -> bool {
    // The first "no position" read is remembered; any other outcome forgets it.
    let mut intent_now = intent.clone();
    intent_now.no_position_seen_ms = match step {
        Step::Waiting(why) if *why == POSITION_NOT_SEEN || *why == FILL_NOT_SEEN => {
            Some(intent.no_position_seen_ms.unwrap_or(now_ms))
        }
        _ => None,
    };
    intent_now.crossed_seen_ms = match step {
        Step::Waiting(why) if *why == CROSSED_RECHECK => {
            Some(intent.crossed_seen_ms.unwrap_or(now_ms))
        }
        _ => None,
    };
    // The last unconfirmed send is remembered while the stop waits; a stop on the book clears it.
    intent_now.unconfirmed_ms = match step {
        Step::Unconfirmed => Some(now_ms),
        Step::Waiting(_) => intent.unconfirmed_ms,
        _ => None,
    };
    // The order holding the stop's id is kept only while the stop waits on it (#332).
    intent_now.blocked_by = match step {
        Step::Waiting(why) if *why == STOP_ID_IN_USE => intent.blocked_by.clone(),
        _ => None,
    };
    let marked = intent_now != *intent;
    let base = intent;
    let intent = &intent_now;
    let next = match step {
        Step::Dropped => {
            close_intent(state, intent);
            return true;
        }
        // The intent stays open while the stop is on the book, so a later fill or a partial
        // close brings the stop to the position's size.
        Step::Placed {
            oid, generation, ..
        } => {
            let mut next = intent.clone();
            next.state = "guarding".into();
            next.reason = None;
            next.stop_oid = Some(*oid);
            next.generation = *generation;
            if next == *base && !marked {
                return true;
            }
            next
        }
        // A guarded position that is gone or turned: the stop is left to the exchange's
        // reduce-only, and the intent is done.
        Step::Stale(_) | Step::Refused(_) if intent.state == "guarding" => {
            close_intent(state, intent);
            return true;
        }
        Step::Waiting(why) => {
            let mut next = intent.clone();
            if next.state != "guarding" {
                next.state = waiting();
            }
            next.reason = Some((*why).into());
            if next == *base && !marked {
                return true;
            }
            next
        }
        Step::Unconfirmed => {
            let mut next = intent.clone();
            next.reason = Some("unconfirmed".into());
            next
        }
        Step::Stale(why) | Step::Refused(why) => {
            let mut next = intent.clone();
            next.state = if matches!(step, Step::Stale(_)) {
                "stale".into()
            } else {
                "refused".into()
            };
            next.reason = Some((*why).into());
            next
        }
    };
    match save_intent(state, &next) {
        Ok(()) => true,
        Err(e) => {
            tracing::warn!(intent_id = %intent.intent_id, error = %e.kind(), "perp stop record not written");
            false
        }
    }
}

/// A refusal at the preview, in the protective path's shape.
pub(crate) fn preview_refusal(state: &'static str, sentence: String) -> Refusal {
    Refusal {
        state,
        sentence,
        next: None,
    }
}

// ── wiring ──────────────────────────────────────────────────────────────────

/// How long the confirming call of a market entry waits for its fill before it returns; the
/// acting Orbit's pass is the backup. A wait bound, not a policy number.
pub(crate) const CONFIRM_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// An intent a stop pass works on: one that waits, guards or waits on a review, and one an earlier
/// release left as stale or refused, which the pass ends as not placed. An unreadable record is
/// left as it is (Needs you keeps saying so).
pub(crate) fn passes_over(i: &Intent) -> bool {
    matches!(i.state.as_str(), "waiting" | "guarding" | "in_review")
        || (matches!(i.state.as_str(), "stale" | "refused") && !ended_as_is(i))
}

/// A record the pass never ends: one it couldn't read.
fn ended_as_is(i: &Intent) -> bool {
    i.reason.as_deref() == Some("intent_unreadable")
}

/// The waiting intents of every HyperEVM Safe this Orbit knows.
pub(crate) fn waiting_intents(
    state: &Path,
    settings: &crate::settings::Settings,
) -> Vec<(String, Intent)> {
    settings
        .machines
        .iter()
        .filter(|(_, c)| crate::chain::chain_id_for(&c.chain) == Some(999))
        .flat_map(|(m, c)| {
            intents(state, c.safe)
                .into_iter()
                .filter(passes_over)
                .map(move |i| (m.clone(), i))
        })
        .collect()
}

impl super::Service {
    /// One pass over one Safe's waiting intents (or only `only`), repeated until each is settled or
    /// `budget` runs out. Only the acting process, or a bounded pass that took the acting role,
    /// calls this.
    pub(crate) async fn perp_stop_pass_for(
        &self,
        machine: &str,
        only: Option<&str>,
        budget: std::time::Duration,
    ) -> Vec<(Intent, Step)> {
        let started = std::time::Instant::now();
        // After a refusal, the next send waits for the background pace (less a little, so the next
        // background pass sends): at most one send a pass.
        let refused_gap_ms = {
            let settings = self.settings();
            let mode = crate::rpc_usage::effective_mode(
                &self
                    .inner
                    .indexer
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
                settings.mcp.rpc_usage_mode,
            );
            crate::rpc_usage::background_interval_s(
                settings.mcp.poll_interval_set,
                settings.mcp.poll_interval_s,
                mode,
            )
            .saturating_mul(1_000)
            .saturating_sub(2_000)
        };
        let state = self.settings().state_dir();
        let Ok(cfg) = self.machine_cfg(machine) else {
            return vec![];
        };
        let mut done = vec![];
        tracing::debug!(only = ?only, "perp stop pass for a Safe: start");
        // Left stale or refused by an earlier release: ends as not placed now, so Needs you shows it
        // for a week instead of for good. Local files only, so it runs even when Orbit can't act on
        // Hyperliquid here (its key stopped, no signer).
        for intent in intents(&state, cfg.safe).into_iter().filter(|i| {
            matches!(i.state.as_str(), "stale" | "refused")
                && !ended_as_is(i)
                && only.is_none_or(|o| o == i.intent_id)
        }) {
            // Without its confirmed preview the coin isn't known: "your perp order".
            let coin = checked_preview(&state, &intent).map_or_else(|| "perp".into(), |p| p.coin);
            let why = intent
                .reason
                .clone()
                .unwrap_or_else(|| intent.state.clone());
            self.stop_not_placed(machine, &cfg.chain, &state, &intent, &coin, &why);
            done.push((intent, Step::Dropped));
        }
        let local = match self.protective_local(machine, cfg.safe, 999).await {
            Ok(Ok(l)) => l,
            _ => return done,
        };
        tracing::debug!(
            elapsed_ms = started.elapsed().as_millis() as u64,
            "perp stop pass for a Safe: signer and registration read"
        );
        let (declared, coverage) = self.protective_declared(&local.machine);
        let owner_stop_slippage_bps =
            super::protective_orders::owner_stop_slippage(&state, local.cfg.safe)
                .ok()
                .flatten();
        let gate_fn = || self.protective_gate(&local.machine, local.cfg.safe, true);
        let ctx = self.pipeline();
        let now_fn = crate::reads::hypercore::now;
        let auth = Authority {
            account: local.cfg.safe,
            chain_id: 999,
            declared,
            covered_assets: coverage.assets,
            listed_assets: coverage.listed,
            operator: local.operator,
            gates: &gate_fn,
            now: &now_fn,
            owner_stop_slippage_bps,
            pause: Asks::Wallet(&ctx, &local.cfg),
        };
        let venue = super::protective_orders::HttpVenue {
            safe: local.cfg.safe,
        };
        let nonces = crate::hl_agent::Nonces::for_agent(&state, local.operator);
        loop {
            let open: Vec<Intent> = intents(&state, local.cfg.safe)
                .into_iter()
                .filter(|i| matches!(i.state.as_str(), "waiting" | "guarding" | "in_review"))
                .filter(|i| only.is_none_or(|o| o == i.intent_id))
                .collect();
            if open.is_empty() {
                break;
            }
            let mut settled_all = true;
            for mut intent in open {
                // One pass per intent at a time; the record is read again under the lock, so a
                // pass never acts on what another pass has already done.
                let _held = match lock_intent(&state, local.cfg.safe, &intent.intent_id) {
                    IntentLock::Busy => {
                        // Seen in the log only: the record stays the holder's to write.
                        tracing::debug!(intent_id = %intent.intent_id, elapsed_ms = started.elapsed().as_millis() as u64, "perp stop intent lock busy (another pass holds it); skipped");
                        settled_all = false;
                        done.push((intent, Step::Waiting(IN_PROGRESS)));
                        continue;
                    }
                    held => held,
                };
                match intent_now(&state, local.cfg.safe, &intent.intent_id) {
                    Some(now)
                        if now.state == "waiting"
                            || now.state == "guarding"
                            || now.state == "in_review" =>
                    {
                        intent = now;
                    }
                    // Closed or ended by the other pass meanwhile: nothing left to do here.
                    _ => {
                        tracing::debug!(intent_id = %intent.intent_id, "perp stop intent ended by another pass; skipped");
                        continue;
                    }
                }
                // Kept after a send with an unknown outcome: once its operation is proven never
                // sent, it goes quietly (the agent had execute's error; nothing was promised).
                // While that send can still arrive, its stop-loss waits for it.
                let (not_sent, may_arrive) = {
                    let guard = match self.inner.indexer.lock() {
                        Ok(g) => g,
                        Err(p) => p.into_inner(),
                    };
                    let key = intent
                        .review_id
                        .as_deref()
                        .or(intent.idempotency_key.as_deref());
                    (
                        proven_not_sent(&intent, &guard),
                        key.is_some_and(|k| may_still_arrive(&guard, k, now_fn())),
                    )
                };
                if not_sent {
                    close_not_sent(&state, &intent);
                    continue;
                }
                let preview = checked_preview(&state, &intent);
                let coin = preview.as_ref().map(|p| p.coin.clone()).unwrap_or_default();
                // An entry held for review is not judged by the arrival clock: it waits for the
                // review, then follows its send, or ends with a notice when the review sent nothing.
                if intent.state == "in_review" {
                    match review_or_its_send(self.review_next_for(&intent), may_arrive) {
                        ReviewNext::Waiting => {
                            settled_all = false;
                            done.push((intent, Step::Waiting("in_review")));
                            continue;
                        }
                        ReviewNext::Ended(why) => {
                            self.stop_not_placed(
                                &local.machine,
                                &local.cfg.chain,
                                &state,
                                &intent,
                                &coin,
                                why,
                            );
                            done.push((intent, Step::Dropped));
                            continue;
                        }
                        next @ (ReviewNext::Sent | ReviewNext::SentUnknown) => {
                            follow_review_send(&mut intent, &next, now_fn());
                            if save_intent(&state, &intent).is_err() {
                                settled_all = false;
                                done.push((intent, Step::Unconfirmed));
                                continue;
                            }
                        }
                    }
                }
                if wait_for_late_entry(&mut intent, may_arrive, now_fn())
                    && save_intent(&state, &intent).is_err()
                {
                    settled_all = false;
                    done.push((intent, Step::Unconfirmed));
                    continue;
                }
                // The send records the pass saves (#332) become this intent's, so the settle
                // below never writes over them.
                let recorded: std::sync::Mutex<Option<Intent>> = std::sync::Mutex::new(None);
                let record = |i: &Intent| {
                    let saved = save_intent(&state, i).is_ok();
                    if saved {
                        *recorded.lock().unwrap_or_else(|e| e.into_inner()) = Some(i.clone());
                    }
                    saved
                };
                // The pass holds the order watch's wait only from a send until its order id is
                // recorded below.
                let mut hooks = PassHooks::new(&record);
                hooks.refused_gap_ms = refused_gap_ms;
                // The token the market settles profit and loss in, for the fill sentence: read
                // (once per dex) before the send, never between a send and its record.
                if let Some(p) = &preview {
                    let _ = crate::writes::in_words::quote_for_coin(&p.coin).await;
                }
                let step = pass_one(
                    &venue,
                    &auth,
                    &intent,
                    preview.as_ref(),
                    local.signer.as_ref(),
                    &nonces,
                    &mut hooks,
                )
                .await;
                if let Some(saved) = recorded.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    intent.sends = saved.sends;
                    intent.step_overs = saved.step_overs;
                }
                intent.blocked_by = hooks.blocked_by.take();
                // Refusals in a row (agent-only words); a stop on the book or a send that wasn't
                // refused clears them. Past REFUSED_MAX_MS from the first, a stop not yet placed
                // ends as not placed.
                let refused_before = intent.refused.clone();
                let step = note_refusal(&mut intent, hooks.refusal.take(), step, now_fn());
                if intent.refused != refused_before && save_intent(&state, &intent).is_err() {
                    tracing::warn!(intent_id = %intent.intent_id, "perp stop refusal record not written");
                }
                if let (Step::Placed { oid, .. }, Some(p)) = (&step, &preview) {
                    // Recorded for the monitor, so it is never taken for an order Orbit didn't send.
                    if intent.stop_oid != Some(*oid) {
                        let _ = super::protective_orders::registry_add(
                            &self.placed_registry(local.cfg.safe),
                            p.asset,
                            &[*oid],
                            crate::reads::hypercore::now(),
                        );
                    }
                }
                // The placing row the fills watch reads (#280): the first stop's, and one for each
                // stop placed in place of another, whose old row is marked replaced.
                if let (Step::Placed { oid, crossed, .. }, Some(p)) = (&step, &preview)
                    && let Some(replacing) = placing_row_for(&intent, *oid)
                {
                    if let Some(old) = replacing {
                        crate::hl_protective_fills::mark_replaced(
                            &self.inner.indexer,
                            &intent.intent_id,
                            old,
                            *oid,
                        );
                    }
                    // Kept from the read before the send: no network read here.
                    let quote = crate::writes::in_words::quote_known(&p.coin);
                    self.record_protective(
                        &local.machine,
                        &local.cfg.chain,
                        crate::hl_protective_fills::perp_stop_row_id(
                            &intent.intent_id,
                            replacing,
                            *oid,
                        ),
                        "placed",
                        &placed_after_fill_line(&p.coin, *crossed),
                        serde_json::json!({"market": format!("{}-PERP", p.coin), "kind": "sl", "oid": oid, "intent_id": intent.intent_id, "quote": quote}),
                    );
                }
                // A stop-loss the owner asked for that ends without a stop on the book is said, never
                // silent: the record (activity and Needs you), then the intent closes.
                // A stop that can't be placed (the position closed or turned, its price is on the
                // profit side, no price Hyperliquid accepts, a record that doesn't match) ends the
                // same way: said once, shown for a week, never left in Needs you for good.
                if let (Step::Stale(why) | Step::Refused(why), false) =
                    (&step, intent.state == "guarding")
                {
                    self.stop_not_placed(
                        &local.machine,
                        &local.cfg.chain,
                        &state,
                        &intent,
                        &coin,
                        why,
                    );
                    done.push((intent, step));
                    continue;
                }
                if step == Step::Dropped && intent.state != "guarding" {
                    self.stop_not_placed(
                        &local.machine,
                        &local.cfg.chain,
                        &state,
                        &intent,
                        &coin,
                        "entry_not_filled",
                    );
                    done.push((intent, step));
                    continue;
                }
                // A record that couldn't be saved after a step that sent nothing stays a wait on
                // the record (N9): "unconfirmed" is only for a send that may be out.
                let step = if settle(&state, &intent, &step, now_fn()) {
                    step
                } else {
                    unsettled(step)
                };
                if keeps_call_open(&step) {
                    settled_all = false;
                }
                done.push((intent, step));
            }
            if settled_all || started.elapsed() + std::time::Duration::from_secs(1) >= budget {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
        done
    }

    /// After the entry of an order previewed with a stop-loss was executed: a market entry waits
    /// for its fill (bounded) and gets its stop in this call; a resting one is left to the pass.
    /// The answer's `stop_loss` part.
    pub(crate) async fn stop_after_entry(
        &self,
        machine: &str,
        state: &Path,
        intent: &Intent,
        executed: &Value,
    ) -> Value {
        // Mined and failed: nothing reached Hyperliquid.
        if executed["status"].as_str() == Some("reverted") {
            close_unless_guarding(state, intent).await;
            return serde_json::json!({"state": "not_sent"});
        }
        // Not seen any more, which isn't proof: while its nonce is unused it can still arrive.
        if executed["status"].as_str() == Some("dropped") {
            let now = crate::reads::hypercore::now();
            let may_arrive = {
                let guard = match self.inner.indexer.lock() {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
                intent
                    .idempotency_key
                    .as_deref()
                    .is_some_and(|k| may_still_arrive(&guard, k, now))
            };
            if may_arrive {
                return keep_after_unknown_send(state, intent, now).await;
            }
            close_unless_guarding(state, intent).await;
            return serde_json::json!({"state": "not_sent"});
        }
        // Held for review: the stop waits for the review, not for the arrival clock.
        if executed["status"].as_str() == Some("pending_confirmation") {
            let review_id = executed["pending_id"].as_str().map(str::to_owned);
            let held = change_intent_now(state, intent, |i| {
                wait_for_review(i, review_id);
            })
            .await;
            return review_mark_answer(held, &intent.intent_id);
        }
        // Sent now: the arrival clock starts here, not at the intent.
        let sent = record_sent(state, intent, crate::reads::hypercore::now()).await;
        let intent = &sent;
        let resting = checked_preview(state, intent).is_some_and(|p| p.entry_tif != "ioc");
        if resting {
            // A resting order: the stop waits for the fill. What already keeps Orbit from placing
            // it (the package, the market; no read here) is said now, not after the fill (#390).
            // Orbit's key is read by the pass after the fill; a key gone by then shows in Needs you.
            let (declared, coverage) = self.protective_declared(machine);
            let block = checked_preview(state, intent)
                .and_then(|p| stop_block(&declared, &coverage.assets, p.asset, true, true));
            return match block {
                Some(block) => serde_json::json!({
                    "state": "after_fill",
                    "reason": block.waiting_reason(),
                    "intent_id": intent.intent_id,
                    "sentence": sent_blocked_sentence(block),
                }),
                None => serde_json::json!({
                    "state": "after_fill",
                    "intent_id": intent.intent_id,
                    "sentence": RESTING_STOP_SENTENCE,
                }),
            };
        }
        let steps = self
            .perp_stop_pass_for(machine, Some(&intent.intent_id), CONFIRM_WAIT)
            .await;
        match steps.last() {
            Some((i, s)) => placed_answer(i, s),
            None => step_json(None, &intent.intent_id),
        }
    }

    /// Every Safe's waiting intents, once each, within `budget`.
    pub(crate) async fn perp_stop_pass_all(&self, budget: std::time::Duration) {
        let started = std::time::Instant::now();
        let state = self.settings().state_dir();
        let mut machines: Vec<String> = waiting_intents(&state, &self.settings())
            .into_iter()
            .map(|(m, _)| m)
            .collect();
        machines.dedup();
        for m in machines {
            let left = budget.saturating_sub(started.elapsed());
            if left.is_zero() {
                break;
            }
            // One look per Safe here; the next pass comes back to what still waits.
            let _ = self
                .perp_stop_pass_for(&m, None, left.min(std::time::Duration::from_millis(1)))
                .await;
        }
    }

    /// The review an intent waits on, read from the pending-confirmations store.
    fn review_next_for(&self, intent: &Intent) -> ReviewNext {
        let Some(id) = intent.review_id.as_deref() else {
            return ReviewNext::Ended("review_missing");
        };
        let guard = match self.inner.indexer.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        match guard.get_pending(id) {
            Ok(Some(p)) => review_next(
                Some(&p.status),
                p.expires_unix,
                chrono::Utc::now().timestamp(),
            ),
            Ok(None) => review_next(None, 0, 0),
            // The store didn't answer: wait, never guess, until the backstop.
            Err(_) => review_unreadable(intent, crate::reads::hypercore::now()),
        }
    }

    /// A stop-loss that ends without a stop on the book: kept for Needs you, one activity line,
    /// then the intent closes. If the record can't be written the intent stays, and the next pass
    /// tries again.
    fn stop_not_placed(
        &self,
        machine: &str,
        chain: &str,
        state: &Path,
        intent: &Intent,
        coin: &str,
        reason: &str,
    ) {
        if end_without_stop(state, intent, coin, reason, crate::reads::hypercore::now()).is_err() {
            tracing::warn!(intent_id = %intent.intent_id, "perp stop not-placed record not written");
            return;
        }
        self.record_protective(
            machine,
            chain,
            format!("hl-perp-stop-{}", intent.intent_id),
            "stop_not_placed",
            &not_placed_sentence(coin, reason),
            not_placed_detail(intent, coin, reason),
        );
    }

    /// The bounded pass a one-shot call or the owner page runs: only when nobody else acts for
    /// this state directory, exactly the claim pass's rule, and never when nothing waits.
    pub async fn perp_stops_once(&self, kind: crate::single_instance::HolderKind) -> &'static str {
        let state = self.settings().state_dir();
        if waiting_intents(&state, &self.settings()).is_empty() {
            return "nothing_waiting";
        }
        let already_acting = self
            .inner
            .lock_role
            .read()
            .unwrap()
            .as_ref()
            .is_some_and(crate::single_instance::Role::is_acting);
        let budget = std::time::Duration::from_secs(crate::bridges::claim_pass::PASS_BUDGET_S);
        if already_acting {
            self.perp_stop_pass_all(budget).await;
            return "ran";
        }
        let role = crate::single_instance::acquire_as(&state, Some(kind));
        if matches!(role, crate::single_instance::Role::Observing { .. }) {
            return "other_process_acts";
        }
        // Given back on every way out, unwinding included.
        struct Held(crate::single_instance::Role);
        impl Drop for Held {
            fn drop(&mut self) {
                crate::single_instance::release(&self.0);
            }
        }
        let _held = Held(role);
        let _ = tokio::time::timeout(budget, self.perp_stop_pass_all(budget)).await;
        "ran"
    }

    /// The pass for the life of a long-lived process, at the background pace.
    pub fn spawn_perp_stop_watch(&self, kind: crate::single_instance::HolderKind) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let svc = self.clone();
        handle.spawn(async move {
            // After a review sends an order, the passes that follow come quickly, until its fill
            // is seen and nothing waits; then the background pace again.
            let mut follow_up: Option<usize> = None;
            let mut leftovers_due = tokio::time::Instant::now();
            loop {
                let outcome = svc.perp_stops_once(kind).await;
                tracing::debug!(outcome, "perp stop pass");
                if outcome != "other_process_acts" && tokio::time::Instant::now() >= leftovers_due {
                    svc.settle_checked_leftovers().await;
                    leftovers_due = tokio::time::Instant::now() + LEFTOVERS_EVERY;
                }
                if outcome == "nothing_waiting" {
                    follow_up = None;
                }
                let settings = svc.settings();
                let mode = crate::rpc_usage::effective_mode(
                    &svc.inner
                        .indexer
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()),
                    settings.mcp.rpc_usage_mode,
                );
                let wait = crate::rpc_usage::background_interval_s(
                    settings.mcp.poll_interval_set,
                    settings.mcp.poll_interval_s,
                    mode,
                );
                let waiting = waiting_intents(&settings.state_dir(), &settings);
                let wait = next_pass_in_s(
                    wait,
                    waiting.iter().map(|(_, i)| i),
                    crate::reads::hypercore::now(),
                );
                let sleep = stop_pass_wait(wait, follow_up);
                follow_up = follow_up.map(|i| i + 1);
                tokio::select! {
                    () = tokio::time::sleep(sleep) => {}
                    () = crate::pipeline::reviewed_send_waited() => {
                        svc.spawn_protection_sweeps_after_reviews();
                        follow_up = Some(0);
                    }
                }
            }
        });
    }
}

/// How often the stop watch looks again whether an order it warned about is gone.
const LEFTOVERS_EVERY: std::time::Duration = std::time::Duration::from_secs(600);

/// The plain state of a stop-loss not yet on Hyperliquid, from its intent file and the local stop
/// on Orbit's key (`key_stopped`): `in_review` (its order waits on a review), `waiting_for_fill`,
/// `waiting_key_stopped` (Orbit's Hyperliquid key is stopped), `waiting` (another wait: `reason`
/// says which), `refused` or `stale` (it won't be placed). `None` for a stop on the book.
pub(crate) fn waiting_state(intent: &Intent, key_stopped: bool) -> Option<&'static str> {
    match intent.state.as_str() {
        "guarding" => None,
        "in_review" => Some("in_review"),
        "refused" => Some("refused"),
        "stale" => Some("stale"),
        _ if key_stopped => Some("waiting_key_stopped"),
        _ => match intent.reason.as_deref() {
            // `fill_not_seen`: the order filled, but Hyperliquid's read doesn't show it yet (#328).
            None | Some("entry_not_seen_yet" | "entry_open" | "fill_not_seen") => {
                Some("waiting_for_fill")
            }
            Some(_) => Some("waiting"),
        },
    }
}

/// Needs you for a guarding stop Hyperliquid refused to resize to the grown position (#376):
/// while Orbit retries, and after it stopped trying. `others_cover`: another of Orbit's stop-losses
/// covers the whole position.
pub(crate) fn resize_refused_sentence(coin: &str, ended: bool, others_cover: bool) -> String {
    let mut s = if ended {
        format!(
            "Your {coin} position grew, and Hyperliquid refused to enlarge Orbit's earlier stop-loss to match. Orbit has stopped trying: that stop-loss stays at its old size, so part of the position may have no stop-loss from that order. Ask your agent whether the position is covered."
        )
    } else {
        format!(
            "Your {coin} position grew, and Hyperliquid refused to enlarge Orbit's earlier stop-loss to match, so that one covers only part of the position. Orbit keeps trying."
        )
    };
    if others_cover {
        s.push_str(" Your other stop-losses on this position aren't affected.");
    }
    s
}

/// The agent's `next` for the same.
pub(crate) fn resize_refused_next(ended: bool) -> &'static str {
    if ended {
        "Orbit stopped trying to enlarge its earlier stop-loss after Hyperliquid refused; it stays at its old size. If `get_portfolio` shows the position `partly_protected`, tell the owner, and if they want it covered, place a stop-loss for the position with `protect_position`."
    } else {
        "Hyperliquid refused to enlarge Orbit's earlier stop-loss after the position grew; Orbit retries each pass. `perp_stops` shows `partly_protected` until it lands. Tell the owner; don't place another stop-loss for this position while Orbit retries."
    }
}

/// A guarding stop whose resize Hyperliquid refused: `Some(ended)`, else `None`.
pub(crate) fn resize_refused(i: &Intent) -> Option<bool> {
    if i.state != "guarding" {
        return None;
    }
    if i.resize_ended_ms.is_some() {
        Some(true)
    } else {
        i.refused.as_ref().map(|_| false)
    }
}

/// Whether another of Orbit's guarding stops on this market and side, not refused, covers the
/// whole position.
pub(crate) fn others_cover(
    state: &Path,
    safe: Address,
    me: &Intent,
    coin: &str,
    is_buy: bool,
) -> bool {
    intents(state, safe).iter().any(|i| {
        i.intent_id != me.intent_id
            && i.state == "guarding"
            && resize_refused(i).is_none()
            && checked_preview(state, i)
                .is_some_and(|p| p.coin == coin && p.entry_is_buy == is_buy && p.whole_position)
    })
}

/// Rows for get_portfolio's waiting stops: a guarding stop whose resize Hyperliquid refused.
pub(crate) fn resize_refused_rows(state: &Path, machine: &str, safe: Address) -> Vec<Value> {
    intents(state, safe)
        .into_iter()
        .filter_map(|i| {
            let ended = resize_refused(&i)?;
            let p = checked_preview(state, &i)?;
            let cover = others_cover(state, safe, &i, &p.coin, p.entry_is_buy);
            let mut row = serde_json::json!({
                "safe": machine,
                "state": if ended { "resize_ended" } else { "resize_refused_retrying" },
                "coin": p.coin.clone(),
                "intent_id": i.intent_id.clone(),
                "since_ms": i.refused.as_ref().map_or(i.created_at_ms, |r| r.first_ms),
                "sentence": resize_refused_sentence(&p.coin, ended, cover),
                "next": resize_refused_next(ended),
            });
            if let Some(text) = i.refused.as_ref().and_then(|r| r.text.clone()) {
                row["hyperliquid_said"] = text.into();
            }
            Some(row)
        })
        .collect()
}

/// One row per stop-loss of this Safe that isn't on Hyperliquid yet, from the intent files only (no
/// read): the wallet's name, the coin, the stop as given, its plain state, and the order it goes
/// with. A record that can't be read is listed as such, never dropped.
pub(crate) fn waiting_stops(state: &Path, machine: &str, safe: Address) -> Vec<Value> {
    let key_stopped = crate::hl_agent::LocalStop::for_safe(state, safe).engaged();
    intents(state, safe)
        .into_iter()
        .filter_map(|i| {
            let plain = waiting_state(&i, key_stopped)?;
            // A placement Hyperliquid turned down, or one whose answer didn't confirm it, is tried
            // again: never read as a review's outcome.
            let reason = i.reason.as_deref().map(|r| match r {
                "rejected" => "placement_rejected_retrying",
                "unconfirmed" => "placement_unconfirmed_checking",
                other => other,
            });
            let mut row = serde_json::json!({
                "safe": machine,
                "state": plain,
                "reason": reason,
                "since_ms": i.created_at_ms,
                "intent_id": i.intent_id,
            });
            if reason == Some("placement_rejected_retrying")
                && let Some(text) = i.refused.as_ref().and_then(|r| r.text.clone())
            {
                row["hyperliquid_said"] = text.into();
            }
            // #390: a stop that waits on the owner or the agent says why and the way on; the agent
            // reads it here (get_portfolio is where waiting stops are listed).
            if plain == "waiting"
                && let Some(block) = reason.and_then(StopBlock::of_waiting)
            {
                row["sentence"] = block.sent_sentence("the Orbit page").into();
                row["next"] = block.sent_next().into();
            }
            match checked_preview(state, &i) {
                Some(p) => {
                    row["readable"] = true.into();
                    row["coin"] = p.coin.clone().into();
                    row["stop_price"] = serde_json::json!(p.stop_price);
                    row["stop_percent"] = serde_json::json!(
                        p.stop_percent_bps.map(super::protective_orders::percent)
                    );
                    row["whole_position"] = p.whole_position.into();
                    row["order"] = serde_json::json!({
                        "side": if p.entry_is_buy { "buy" } else { "sell" },
                        "client_order_id": p.entry_cloid,
                        "time_in_force": p.entry_tif,
                    });
                }
                None => row["readable"] = false.into(),
            }
            Some(row)
        })
        .collect()
}

/// The passes after a review sent an order: seconds after the wake, until its fill is seen.
pub(crate) const AFTER_REVIEW_SEND_S: [u64; 4] = [2, 5, 15, 30];

/// How long the stop watch sleeps: the background pace (`base_s`), or the next quick look after a
/// review's send (`follow_up`: how many quick looks came already), never longer than the pace.
pub(crate) fn stop_pass_wait(base_s: u64, follow_up: Option<usize>) -> std::time::Duration {
    let base = base_s.max(1);
    let secs = follow_up
        .and_then(|i| AFTER_REVIEW_SEND_S.get(i).copied())
        .map_or(base, |s| s.min(base));
    std::time::Duration::from_secs(secs)
}

/// The activity line for a stop placed after the fill by a background pass. A stop already past
/// the price goes off as soon as it is placed; the line says so (#328).
pub(crate) fn placed_after_fill_line(coin: &str, crossed: bool) -> String {
    if crossed {
        format!(
            "Stop-loss on {coin} placed after the fill. The price was already past it, so it has most likely gone off already."
        )
    } else {
        format!("Stop-loss on {coin} placed after the fill")
    }
}

/// A pass result for an answer: a state code, the order id when placed, the reason otherwise.
/// The size Orbit sent for this intent's stop of `generation`, from its own send record.
pub(crate) fn placed_size(intent: &Intent, generation: u32) -> Option<String> {
    intent
        .sends
        .as_ref()?
        .iter()
        .rev()
        .find(|s| s.generation == generation)
        .map(|s| s.size.clone())
}

/// The stop-loss part of an answer: [`step_json`], and for a placed stop the size Orbit sent for
/// it (`size`, as sent to the venue: Orbit says what it sent, never compared to the position).
pub(crate) fn placed_answer(intent: &Intent, step: &Step) -> Value {
    let mut v = step_json(Some(step), &intent.intent_id);
    with_refusal_text(&mut v, intent);
    if let Step::Placed { generation, .. } = step
        && let Some(size) = placed_size(intent, *generation)
    {
        v["size"] = Value::String(size);
    }
    v
}

/// The detail of the "stop-loss wasn't placed" operation row, which an agent reads with
/// `list_operations` (and the owner page as activity, from the row's sentence only). For an end
/// by Hyperliquid's refusals, its last words go beside reason "rejected" as `hyperliquid_said`.
pub(crate) fn not_placed_detail(intent: &Intent, coin: &str, reason: &str) -> Value {
    let mut detail = serde_json::json!({"market": format!("{coin}-PERP"), "kind": "sl", "intent_id": intent.intent_id, "reason": reason});
    with_refusal_text(&mut detail, intent);
    detail
}

/// Hyperliquid's words for a refused stop (`hyperliquid_said`: whose words, read as data), beside
/// reason "rejected", for the agent (never the
/// owner page).
pub(crate) fn with_refusal_text(v: &mut Value, intent: &Intent) {
    if v["reason"] == "rejected"
        && let Some(text) = intent.refused.as_ref().and_then(|r| r.text.clone())
    {
        v["hyperliquid_said"] = Value::String(text);
    }
}

/// The step an answer reports when `settle` could not save it. A wait sent nothing: it stays a
/// wait, on the record. Anything else may have something of Orbit's on the book: unconfirmed.
/// This rests on no `Waiting` return following an accepted send (after submit, only "busy", an
/// HTTP 429, and "rejected", an explicit refusal, wait; `hl_exchange::outcome_of`). If that
/// ever changes, this must change with it.
pub(crate) fn unsettled(step: Step) -> Step {
    match step {
        Step::Waiting(_) => Step::Waiting("record_unwritable"),
        _ => Step::Unconfirmed,
    }
}

/// Execute's answer once it tried to mark the intent in review. Nothing was sent in any case.
/// - Marked: in review.
/// - The record couldn't be written: a wait on the record (N9).
/// - The intent already ended (another writer closed it, or it ended stale or refused): not
///   placed, so the agent never expects a stop after the review approves the order. The reason
///   is the one the intent recorded when it is still there; a closed intent's file is gone, so
///   its reason is the intent's end state, `stale`.
pub(crate) fn review_mark_answer(held: Result<Option<Intent>, ()>, intent_id: &str) -> Value {
    use serde_json::json;
    match held {
        Ok(Some(i)) if i.state == "in_review" => {
            json!({"state": "in_review", "intent_id": intent_id, "sentence": IN_REVIEW_SENTENCE})
        }
        Err(()) => step_json(Some(&Step::Waiting("record_unwritable")), intent_id),
        // Unreachable today (no entry was sent), but the text never denies a stop on the book.
        Ok(Some(i)) if i.state == "guarding" => {
            let mut v = json!({"state": "placed", "intent_id": intent_id});
            if let Some(size) = placed_size(&i, i.generation) {
                v["size"] = Value::String(size);
            }
            v
        }
        Ok(Some(i)) => {
            let reason = i.reason.clone().unwrap_or(i.state);
            json!({"state": "not_placed", "reason": reason})
        }
        Ok(None) => json!({"state": "not_placed", "reason": "stale"}),
    }
}

pub(crate) fn step_json(step: Option<&Step>, intent_id: &str) -> Value {
    use serde_json::json;
    match step {
        Some(Step::Placed { oid, crossed, .. }) => {
            json!({"state": "placed", "oid": oid, "triggered_at_once": crossed})
        }
        Some(Step::Dropped) => json!({"state": "entry_not_filled"}),
        Some(Step::Stale(why)) => json!({"state": "not_placed", "reason": why}),
        Some(Step::Refused(why)) => json!({"state": "refused", "reason": why}),
        Some(Step::Waiting("in_review")) => {
            json!({"state": "in_review", "intent_id": intent_id, "sentence": IN_REVIEW_SENTENCE})
        }
        Some(Step::Waiting(why)) => {
            let mut v = json!({"state": "after_fill", "reason": why, "intent_id": intent_id});
            // #390: a wait on the owner says so, in words the person can be told.
            if let Some(block) = StopBlock::of_waiting(why) {
                v["sentence"] = json!(sent_blocked_sentence(block));
            }
            v
        }
        Some(Step::Unconfirmed) => json!({"state": "unconfirmed", "intent_id": intent_id}),
        None => json!({"state": "after_fill", "intent_id": intent_id}),
    }
}
