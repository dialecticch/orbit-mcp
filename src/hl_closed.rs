//! How a Hyperliquid perp position that is gone was closed.
//!
//! The order check (`hl_monitor::check`) reads the account's fills every minute and decides which
//! are Orbit's. After its verdict is saved, the fill that brought a position to zero is kept here,
//! one per market, with what that verdict says about it. `get_portfolio` and `what_changed` read
//! only this file: no request of their own, and nothing here changes a verdict.
//!
//! What isn't shown is said as such: `cant_tell`, never a guess.
use std::path::{Path, PathBuf};

use alloy::primitives::Address;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// How long a closed position is kept and shown.
#[cfg(feature = "write")]
const KEPT_MS: u64 = 14 * 24 * 3600 * 1000;
/// The most markets kept, newest closing first.
#[cfg(feature = "write")]
const KEPT: usize = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum How {
    StopLoss,
    TakeProfit,
    /// Another order Orbit sent.
    OrbitOrder,
    Liquidated,
    NotThroughOrbit,
    CantTell,
}

impl How {
    pub fn words(self) -> &'static str {
        match self {
            Self::StopLoss => "The stop-loss Orbit placed closed it.",
            Self::TakeProfit => "The take-profit Orbit placed closed it.",
            Self::OrbitOrder => "An order sent through Orbit closed it.",
            Self::Liquidated => "Hyperliquid liquidated it.",
            Self::NotThroughOrbit => "It was closed, but not through Orbit.",
            Self::CantTell => "It was closed, and Orbit can't tell how.",
        }
    }
}

/// The last fill of a position that is gone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Closed {
    pub coin: String,
    pub closed_ms: u64,
    pub how: How,
    pub oid: Option<u64>,
    pub tid: Option<u64>,
    /// The fill goes beyond what Orbit's order was for: judged once, never again.
    #[serde(default)]
    pub excess: bool,
}

impl Closed {
    /// Whether nothing a later check finds can change how it was closed.
    #[cfg(feature = "write")]
    fn settled(&self) -> bool {
        self.excess || self.how == How::Liquidated
    }

    #[cfg(feature = "write")]
    fn same_fill(&self, other: &Closed) -> bool {
        (&self.coin, self.tid, self.closed_ms) == (&other.coin, other.tid, other.closed_ms)
    }

    pub fn shown(&self, safe: &str) -> Value {
        let at = i64::try_from(self.closed_ms / 1000)
            .ok()
            .and_then(|s| chrono::DateTime::from_timestamp(s, 0))
            .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true));
        json!({"safe": safe, "coin": self.coin, "closed_at": at,
               "how": self.how, "words": self.how.words()})
    }
}

fn path(state: &Path, safe: Address) -> PathBuf {
    state
        .join("hyperliquid")
        .join(format!("closed-{safe:x}.json"))
}

/// The positions known to be closed, newest first. Missing or unreadable: none.
pub fn load(state: &Path, safe: Address) -> Vec<Closed> {
    std::fs::read(path(state, safe))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// How the position in `coin`, open in a reading made at `seen_ms`, was closed. An earlier closing
/// was another position's: this one was opened after it.
pub fn since<'a>(all: &'a [Closed], coin: &str, seen_ms: u64) -> Option<&'a Closed> {
    all.iter()
        .find(|c| c.coin == coin && c.closed_ms >= seen_ms)
}

/// What the order check decided, for one fill's order.
#[cfg(feature = "write")]
pub struct Verdict<'a> {
    /// The account's own address.
    pub account: Address,
    /// Orbit's stop-loss (`sl`) and take-profit (`tp`) orders, by id.
    pub protective: &'a std::collections::BTreeMap<u64, String>,
    /// Every order that is shown to be Orbit's.
    pub ours: &'a std::collections::BTreeSet<u64>,
    /// Fills beyond what Orbit's order was for, by trade id.
    pub excess: &'a std::collections::BTreeSet<u64>,
    /// Rows judged not to be Orbit's.
    pub foreign: Vec<&'a crate::hl_monitor::Foreign>,
}

#[cfg(feature = "write")]
impl Verdict<'_> {
    fn how(&self, oid: Option<u64>, tid: Option<u64>) -> How {
        // Beyond what Orbit's order was for: not Orbit's, whether or not its row is still there.
        if tid.is_some_and(|t| self.excess.contains(&t)) {
            return How::NotThroughOrbit;
        }
        // A row about one fill says nothing about the order's other fills.
        if self.foreign.iter().any(|f| match f.tid {
            Some(_) => f.tid == tid,
            None => oid.is_some() && f.oid == oid,
        }) {
            return How::NotThroughOrbit;
        }
        match oid {
            Some(oid) => match self.protective.get(&oid).map(String::as_str) {
                Some("sl") => How::StopLoss,
                Some("tp") => How::TakeProfit,
                _ if self.ours.contains(&oid) => How::OrbitOrder,
                _ => How::CantTell,
            },
            None => How::CantTell,
        }
    }
}

/// A perp market's plain name (`ETH`, `xyz:NVDA`); spot pairs and anything else are left out.
#[cfg(feature = "write")]
fn perp_coin(coin: &str) -> bool {
    let plain = |s: &str| {
        !s.is_empty() && s.len() <= 32 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    match coin.split_once(':') {
        Some((dex, name)) => plain(dex) && plain(name),
        None => plain(coin),
    }
}

/// The fills that each brought a perp position to zero.
#[cfg(feature = "write")]
fn closing(fills: &Value, verdict: &Verdict<'_>) -> Vec<Closed> {
    use crate::hl_protective_fills::fixed;
    let mut out = Vec::new();
    for f in fills.as_array().into_iter().flatten() {
        let number = |k: &str| f[k].as_str().and_then(fixed);
        let (Some(coin), Some(before), Some(size), Some(closed_ms)) = (
            f["coin"].as_str().filter(|c| perp_coin(c)),
            number("startPosition"),
            number("sz"),
            f["time"].as_u64(),
        ) else {
            continue;
        };
        let change = match f["side"].as_str() {
            Some("B") => size,
            Some("A") => -size,
            _ => continue,
        };
        if before == 0 || before.checked_add(change) != Some(0) {
            continue;
        }
        let (oid, tid) = (f["oid"].as_u64(), f["tid"].as_u64());
        // The other side of someone else's liquidation carries the same object.
        let liquidated = f["liquidation"]["liquidatedUser"]
            .as_str()
            .and_then(|u| u.parse::<Address>().ok())
            == Some(verdict.account);
        let how = if liquidated {
            How::Liquidated
        } else {
            verdict.how(oid, tid)
        };
        out.push(Closed {
            coin: coin.to_owned(),
            closed_ms,
            how,
            oid,
            tid,
            excess: tid.is_some_and(|t| verdict.excess.contains(&t)),
        });
    }
    out
}

/// Keeps the newest closing of each market. Each is judged again, as the order check may know its
/// order only later, or take a row off its alert. A verdict stays when this check can't tell, or
/// when it is settled.
#[cfg(feature = "write")]
pub fn merge(
    mut known: Vec<Closed>,
    fills: &Value,
    verdict: &Verdict<'_>,
    now_ms: u64,
) -> Vec<Closed> {
    for c in known.iter_mut().filter(|c| !c.settled()) {
        let how = verdict.how(c.oid, c.tid);
        if how != How::CantTell {
            c.how = how;
        }
    }
    // The same fill, read again: the kept entry was judged again above. Only a new mark counts.
    let mut all = Vec::new();
    for new in closing(fills, verdict) {
        match known.iter_mut().find(|k| k.same_fill(&new)) {
            Some(kept) if !kept.settled() && new.settled() => {
                kept.excess = new.excess;
                if new.how != How::CantTell {
                    kept.how = new.how;
                }
            }
            Some(_) => {}
            None => all.push(new),
        }
    }
    all.extend(known);
    all.retain(|c| c.closed_ms.saturating_add(KEPT_MS) >= now_ms);
    // Newest first.
    all.sort_by_key(|c| std::cmp::Reverse(c.closed_ms));
    let mut seen = std::collections::BTreeSet::new();
    all.retain(|c| seen.insert(c.coin.clone()));
    all.truncate(KEPT);
    all
}

/// Held while the record is read and written, as two Orbits can check the same Safe.
#[cfg(feature = "write")]
fn hold(record: &Path) -> std::io::Result<crate::file_lock::ExclusiveFileLock> {
    if let Some(dir) = record.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).truncate(false).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    for _ in 0..100 {
        let file = opts.open(record.with_extension("lock"))?;
        if let Some(held) = crate::file_lock::ExclusiveFileLock::try_lock(file)? {
            return Ok(held);
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    Err(std::io::ErrorKind::WouldBlock.into())
}

/// [`merge`] into the saved record, written only when it changes. A failure is logged and changes
/// nothing else.
#[cfg(feature = "write")]
pub fn record(state: &Path, safe: Address, fills: &Value, verdict: &Verdict<'_>, now_ms: u64) {
    let file = path(state, safe);
    let Ok(_held) = hold(&file) else {
        tracing::warn!("how a Hyperliquid position was closed couldn't be saved");
        return;
    };
    let known = load(state, safe);
    let all = merge(known.clone(), fills, verdict, now_ms);
    if all == known {
        return;
    }
    let bytes = serde_json::to_vec(&all).unwrap_or_default();
    if crate::perms::write_private(&file, &bytes).is_err() {
        tracing::warn!("how a Hyperliquid position was closed couldn't be saved");
    }
}

#[cfg(all(test, feature = "write"))]
#[path = "hl_closed_tests.rs"]
mod tests;
