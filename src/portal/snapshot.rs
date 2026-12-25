//! The snapshot Orbit leaves in a pairing's inbox for the paired browser
//! (relay-protocol-v1 §4.1a(d), §4.3): a fixed, named set of fields, sealed
//! with `k_o2p`, with a `seq` that only goes up, also across restarts.
//!
//! Built from named parts ([`Parts`]), never by copying route output: each part
//! is cleaned here before it is serialized. Everything that leaves goes through
//! two scrubs: URLs in any string become `[url removed]` (a failed call's reason
//! can hold a keyed RPC URL), and fields whose name says secret, recovery,
//! access code, RPC or key are dropped wherever they sit. Activity rows lose
//! `review_id`, `dismiss_id` and `technical.review`: the page can't approve,
//! reject or clear anything.
//!
//! Versioned: `v` and `pv` lead the body, and the page ignores fields it does not
//! know, so a later read-write portal adds fields under a new `pv`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::keys::PairingKeys;

/// The whole sealed body, nonce and tag included (the relay's `o2p` cap and the page's).
pub const SNAPSHOT_MAX: usize = 128 * 1024;
/// Activity rows at most, newest first.
pub const ACTIVITY_MAX: usize = 50;
/// Holdings rows sent at most; the rest is named by [`Holdings::more`].
pub const HOLDINGS_MAX: usize = 250;
/// Longest name, symbol or protocol a holdings row carries.
const LABEL_MAX: usize = 80;
/// How often a snapshot is replaced while Orbit is awake.
pub const REFRESH_S: u64 = 15 * 60;
/// The last `seq` per pairing, kept across restarts (owner-only).
pub const SEQ_FILE: &str = "portal-snapshot-seq.json";
/// Snapshot format version (`v`).
pub const SNAPSHOT_V: u32 = 1;
const SEAL_OVERHEAD: usize = 12 + 16;
const URL_REMOVED: &str = "[url removed]";

/// The AAD of an inbox message (portal-core.js `inboxAad`):
/// "orbit-portal-v1|" ‖ m ‖ "|" dir "|" ‖ u32be(seq).
pub fn inbox_aad(m: &[u8; 16], dir: &str, seq: u32) -> Vec<u8> {
    let mut a = b"orbit-portal-v1|".to_vec();
    a.extend_from_slice(m);
    a.extend_from_slice(format!("|{dir}|").as_bytes());
    a.extend_from_slice(&seq.to_be_bytes());
    a
}

/// One Needs-you line: title and count only.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct NeedLine {
    pub title: String,
    pub count: u32,
}

/// What the overview says beside the list: the same answer Orbit's own page gets.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct OverviewPart {
    /// False when the list couldn't be read: an empty `needs_you` then says nothing.
    pub needs_read: bool,
    /// `on`, `off`, `unread`, or null when there is nothing to say yet.
    pub protection: Option<&'static str>,
    /// `open` while Orbit's Terms wait to be accepted, `accepted`, or null when that couldn't be read.
    pub terms: Option<&'static str>,
    /// What couldn't be read, per wallet ([`NotRead::what`]). Never left out.
    pub not_read: Vec<NotRead>,
}

/// One pending change: title only.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Titled {
    pub title: String,
}

/// The on-chain pause of one Orbit module, as read.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct OnchainPause {
    pub chain: u64,
    pub paused: bool,
    pub read_at: u64,
}

/// What Orbit did with a pause the page sent (part 5 fills these).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PauseReceipt {
    pub pause_id: String,
    pub applied_at: u64,
    /// `soft` | `onchain` | `waiting_owner`.
    pub done: String,
    pub note: String,
}

/// One wallet the page reads on chain (§4.8), with Orbit's protection verdict.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Wallet {
    pub chain: u64,
    /// The Safe's address (checksummed).
    pub safe: String,
    /// The Orbit module's address, or none.
    pub module: Option<String>,
    /// The Safe's name here.
    pub name: String,
    /// Connected, and Orbit can't confirm it is the user's: the page never shows its address in full.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub not_confirmed: bool,
    /// The owner page's protection entry for it, cleaned.
    pub status: Value,
}

/// The named parts a snapshot is built from (gathered in `owner/portal_snapshot.rs`).
#[derive(Clone, Debug, Default)]
pub struct Parts {
    pub orbit_version: String,
    pub hyperliquid_account: Option<String>,
    /// `/api/owner/home`'s agent summary and limits.
    pub home: Value,
    pub needs_you: Vec<NeedLine>,
    pub overview: Option<OverviewPart>,
    /// Owner Activity entries, newest first.
    pub activity: Vec<crate::owner::activity_feed::Entry>,
    /// The rules per Safe name, as the owner page reads them.
    pub rules: BTreeMap<String, Value>,
    pub paused: bool,
    pub onchain_pause: Vec<OnchainPause>,
    pub pending_changes: Vec<Titled>,
    /// Positions only Orbit can value (§4.7), each with its own time.
    pub orbit_valued: Vec<Value>,
    pub holdings: Option<Holdings>,
    pub protection: Vec<Wallet>,
    pub pause_receipts: Vec<PauseReceipt>,
}

/// What the paired owner's wallets hold, from the readings Orbit already has.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Holdings {
    pub v: u32,
    pub rows: Vec<Holding>,
    /// Wallets or accounts with no reading. Never shown as zero, never left out silently.
    pub not_read: Vec<NotRead>,
    /// Wallets of this owner that aren't set up with Orbit: not in `rows`, and no failed reading.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub left_out: Vec<crate::portfolio::left_out::LeftOut>,
    /// Transfers without a known outcome, one entry per wallet.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub transfer_checks: Vec<WalletCheck>,
    /// Rows left out for size.
    pub more: usize,
    /// False when the total over `rows` leaves something out or uses an older price.
    pub complete: bool,
}

/// One holding. A field name containing any of [`excluded_key`]'s words would be dropped by
/// [`clean`]; rows are typed and never pass through it.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Holding {
    pub id: String,
    pub chain: u64,
    pub safe: String,
    pub wallet: String,
    /// The Hyperliquid account, on `hl_spot` and `hl_equity` rows.
    pub account: Option<String>,
    pub kind: HoldingKind,
    pub name: String,
    pub asset: Option<String>,
    pub asset_address: Option<String>,
    /// Plain decimal, never negative.
    pub amount: Option<String>,
    pub protocol: Option<String>,
    /// Links a loan to its collateral.
    pub group: Option<String>,
    /// US dollars, plain decimal; `None` = not valued. Below zero only on `hl_equity`, and on `hl_spot` for a borrowed balance.
    pub value_usd: Option<String>,
    pub priced: Priced,
    /// Whether the total adds this row (a `loan` is subtracted).
    pub counted: bool,
    /// Unix seconds of the reading, not of the snapshot.
    pub as_of: i64,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HoldingKind {
    Token,
    Position,
    Loan,
    HlSpot,
    HlEquity,
    InTransit,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Priced {
    Now,
    LastKnown,
    No,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct NotRead {
    pub chain: u64,
    pub safe: String,
    pub wallet: String,
    pub account: Option<String>,
    /// `wallet`, `hyperliquid` or `transfers` in holdings, `setup`, `plan`, `wallet`
    /// (who controls it) or `earlier_address` in the overview; the
    /// page words it.
    pub what: &'static str,
}

/// What Orbit can say about a transfer from or to this wallet whose outcome isn't known.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct WalletCheck {
    pub chain: u64,
    pub safe: String,
    pub state: crate::bridges::transfer_check::TransferCheck,
}

impl Holdings {
    /// Text cleaned and cut to length, rows in the order they are kept: loans and rows without a
    /// value first (never cut before a valued one), then by value, largest first.
    fn prepare(&mut self) {
        let label = |s: &mut String| {
            clean_str(s);
            if s.chars().count() > LABEL_MAX {
                *s = s.chars().take(LABEL_MAX).collect();
            }
        };
        for r in &mut self.rows {
            label(&mut r.wallet);
            label(&mut r.name);
            r.asset.iter_mut().for_each(label);
            r.protocol.iter_mut().for_each(label);
        }
        for n in &mut self.not_read {
            label(&mut n.wallet);
        }
        for l in &mut self.left_out {
            label(&mut l.safe);
            l.display_name.iter_mut().for_each(label);
        }
        let size = |r: &Holding| match (&r.value_usd, r.kind) {
            (None, _) | (_, HoldingKind::Loan) => alloy::primitives::U256::MAX,
            (Some(v), _) => crate::portfolio::Signed::parse_humanized(v, 18)
                .map_or(alloy::primitives::U256::MAX, |v| v.abs()),
        };
        self.rows.sort_by_key(|r| std::cmp::Reverse(size(r)));
        while self.rows.len() > HOLDINGS_MAX {
            self.cut_one();
        }
    }

    /// Leave out the last row and say so. `false` when there is none left.
    fn cut_one(&mut self) -> bool {
        if self.rows.pop().is_none() {
            return false;
        }
        self.more += 1;
        self.complete = false;
        true
    }
}

/// An activity row as the page gets it.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct ActivityRow {
    pub id: String,
    pub time: i64,
    pub category: &'static str,
    pub kind: &'static str,
    pub title: String,
    pub line: String,
    pub network: Option<String>,
    pub technical: Value,
}

impl From<&crate::owner::activity_feed::Entry> for ActivityRow {
    fn from(e: &crate::owner::activity_feed::Entry) -> Self {
        let mut technical = e.technical.clone();
        if let Some(t) = technical.as_object_mut() {
            t.remove("review");
        }
        Self {
            id: e.id.clone(),
            time: e.time,
            category: e.category,
            kind: e.kind,
            title: e.title.clone(),
            line: e.line.clone(),
            network: e.network.clone(),
            technical,
        }
    }
}

#[derive(Serialize)]
struct Agent {
    paused: bool,
}

/// The body, in the order of §4.1a(d).
#[derive(Serialize)]
struct Body<'a> {
    v: u32,
    pv: u32,
    seq: u32,
    created_at: u64,
    orbit_version: &'a str,
    pairing_id: &'a str,
    hyperliquid_account: Option<&'a str>,
    home: &'a Value,
    needs_you: &'a [NeedLine],
    #[serde(skip_serializing_if = "Option::is_none")]
    overview: Option<&'a OverviewPart>,
    activity: &'a [ActivityRow],
    rules: &'a BTreeMap<String, Value>,
    agent: Agent,
    onchain_pause: &'a [OnchainPause],
    pending_changes: &'a [Titled],
    orbit_valued: &'a [Value],
    #[serde(skip_serializing_if = "Option::is_none")]
    holdings: Option<&'a Holdings>,
    protection: &'a [Wallet],
    pause_receipts: &'a [PauseReceipt],
}

/// Field names that never leave, wherever they sit (§4.3 "never in it").
fn excluded_key(k: &str) -> bool {
    let k = k.to_ascii_lowercase();
    [
        "recovery",
        "access_code",
        "accesscode",
        "rpc",
        "url",
        "endpoint",
        "secret",
        "private",
        "mnemonic",
        "seed",
        "password",
        "api_key",
        "apikey",
        "bearer",
        "signing_request",
        "calldata",
    ]
    .iter()
    .any(|x| k.contains(x))
        || k == "key"
        || k.ends_with("_key")
        || k == "token"
        || k == "review"
}

/// Replace every URL in `s` (scheme://… or a bare host with a path that carries a
/// key-like segment) with `[url removed]`.
pub fn strip_urls(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find("://") {
        // Back up over the scheme.
        let start = rest[..i]
            .char_indices()
            .rev()
            .take_while(|(_, c)| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
            .last()
            .map_or(i, |(j, _)| j);
        let end = rest[i + 3..]
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | '`'))
            .map_or(rest.len(), |j| i + 3 + j);
        if start == i {
            // "://" with no scheme: keep the text, drop what follows it.
            out.push_str(&rest[..i]);
            out.push_str(URL_REMOVED);
        } else {
            out.push_str(&rest[..start]);
            out.push_str(URL_REMOVED);
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// Both scrubs, in place, over a whole value.
pub fn clean(v: &mut Value) {
    match v {
        Value::String(s) => {
            if s.contains("://") {
                *s = strip_urls(s);
            }
        }
        Value::Array(a) => a.iter_mut().for_each(clean),
        Value::Object(o) => {
            o.retain(|k, _| !excluded_key(k));
            o.values_mut().for_each(clean);
        }
        _ => {}
    }
}

fn clean_str(s: &mut String) {
    if s.contains("://") {
        *s = strip_urls(s);
    }
}

/// Why no snapshot was sealed.
#[derive(Debug, PartialEq, Eq)]
pub enum SealError {
    /// Over [`SNAPSHOT_MAX`] even with no activity and no holdings rows.
    TooBig,
}

/// Build, cut to size (activity first, then holdings rows, counted in `more`) and seal one snapshot
/// for `seq`.
pub fn seal(
    keys: &PairingKeys,
    inbox: &[u8; 16],
    pairing_id: &str,
    pv: u32,
    seq: u32,
    created_at: u64,
    parts: &Parts,
) -> Result<Vec<u8>, SealError> {
    let mut p = parts.clone();
    clean(&mut p.home);
    p.rules.values_mut().for_each(clean);
    p.orbit_valued.iter_mut().for_each(clean);
    if let Some(h) = &mut p.holdings {
        h.prepare();
    }
    for w in &mut p.protection {
        clean(&mut w.status);
    }
    for n in &mut p.needs_you {
        clean_str(&mut n.title);
    }
    for n in p.overview.iter_mut().flat_map(|o| &mut o.not_read) {
        clean_str(&mut n.wallet);
    }
    for c in &mut p.pending_changes {
        clean_str(&mut c.title);
    }
    for r in &mut p.pause_receipts {
        clean_str(&mut r.note);
    }
    let mut activity: Vec<ActivityRow> = p
        .activity
        .iter()
        .take(ACTIVITY_MAX)
        .map(ActivityRow::from)
        .collect();
    for a in &mut activity {
        clean_str(&mut a.title);
        clean_str(&mut a.line);
        clean(&mut a.technical);
    }
    loop {
        let body = Body {
            v: SNAPSHOT_V,
            pv,
            seq,
            created_at,
            orbit_version: &p.orbit_version,
            pairing_id,
            hyperliquid_account: p.hyperliquid_account.as_deref(),
            home: &p.home,
            needs_you: &p.needs_you,
            overview: p.overview.as_ref(),
            activity: &activity,
            rules: &p.rules,
            agent: Agent { paused: p.paused },
            onchain_pause: &p.onchain_pause,
            pending_changes: &p.pending_changes,
            orbit_valued: &p.orbit_valued,
            holdings: p.holdings.as_ref(),
            protection: &p.protection,
            pause_receipts: &p.pause_receipts,
        };
        let plain = serde_json::to_vec(&body).unwrap_or_default();
        if plain.len() + SEAL_OVERHEAD <= SNAPSHOT_MAX {
            return Ok(keys.seal_o2p(&inbox_aad(inbox, "o2p", seq), &plain));
        }
        if activity.pop().is_none() && !p.holdings.as_mut().is_some_and(Holdings::cut_one) {
            return Err(SealError::TooBig);
        }
    }
}

fn seq_path(state_dir: &Path) -> PathBuf {
    state_dir.join(SEQ_FILE)
}

fn read_seqs(state_dir: &Path) -> BTreeMap<String, u32> {
    std::fs::read(seq_path(state_dir))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// The next `seq` for a pairing, written down before it is used, so a restart
/// never repeats one. `None` at u32 max: the pairing ends (§4.1a(d)).
pub fn next_seq(state_dir: &Path, pairing_id: &str) -> std::io::Result<Option<u32>> {
    let _guard = SEQ_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut seqs = read_seqs(state_dir);
    let last = seqs.get(pairing_id).copied().unwrap_or(0);
    let Some(next) = last.checked_add(1) else {
        return Ok(None);
    };
    seqs.insert(pairing_id.to_owned(), next);
    super::pairing::write_private(&seq_path(state_dir), &serde_json::to_vec(&seqs)?)?;
    Ok(Some(next))
}

/// Forget an ended pairing's `seq`.
pub fn forget_seq(state_dir: &Path, pairing_id: &str) -> std::io::Result<()> {
    let _guard = SEQ_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut seqs = read_seqs(state_dir);
    if seqs.remove(pairing_id).is_some() {
        super::pairing::write_private(&seq_path(state_dir), &serde_json::to_vec(&seqs)?)?;
    }
    Ok(())
}

static SEQ_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
#[path = "snapshot_tests.rs"]
mod tests;
