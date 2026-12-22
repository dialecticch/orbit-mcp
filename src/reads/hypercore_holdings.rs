//! What each Safe holds on Hyperliquid as of the last reading this Orbit made, for the paired
//! page's snapshot. Kept in memory by [`super::hypercore::read_safe`], so the snapshot makes no
//! read of its own. Which row counts is the reading's own answer (`counts_toward_nav`), the same
//! flag the owner page and the totals use.

use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

use alloy::primitives::Address;

use super::hypercore::{ManagedCore, core_sleeves, counted_usd, holds_anything};
use super::hypercore_account::{CoreSnapshot, Freshness, PerpAccount, Provenance};
use crate::portfolio::Signed;

/// One counted-or-not money line of one Hyperliquid account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HlRow {
    pub account: String,
    pub item: HlItem,
    pub name: String,
    pub asset: String,
    /// Units held; `None` for an account's equity.
    pub units: Option<String>,
    /// US dollars; below zero only for equity. `None`: not valued.
    pub value: Option<Signed>,
    /// The value comes from an earlier read or an estimate, not a current price.
    pub last_known: bool,
    pub counted: bool,
    pub at_unix: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HlItem {
    Spot { token: u64 },
    Equity { dex: u32 },
}

/// One Safe's last Hyperliquid reading. An account is in `rows` or in `not_read`, never in both.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HlReading {
    pub rows: Vec<HlRow>,
    pub not_read: Vec<String>,
    /// The total over these rows leaves something out or uses an older figure.
    pub partial: bool,
}

/// How long Hyperliquid and HyperEVM get to both show a move between them: only a reading made
/// this long after it counts as after it.
#[cfg(feature = "write")]
pub(crate) const MOVE_SETTLE_S: i64 = 60;

#[cfg(feature = "write")]
impl HlReading {
    /// When the oldest part was read; `None` when nothing was.
    pub(crate) fn read_at(&self) -> Option<i64> {
        self.rows.iter().map(|r| r.at_unix).min()
    }

    /// Whether it shows anything of value, or something it couldn't value.
    pub(crate) fn holds(&self) -> bool {
        self.rows
            .iter()
            .any(|r| r.value.is_none_or(|v| !v.is_zero()))
    }
}

#[cfg(feature = "write")]
fn moved_key(safe: Address) -> String {
    format!("hyperliquid_moved_at:{safe:#x}")
}

/// Record that Orbit moved money between `safe`'s Hyperliquid account and HyperEVM. Kept in the
/// store, so every Orbit process that shows the two together knows. Best effort.
#[cfg(feature = "write")]
pub(crate) fn note_move(store: &Mutex<crate::indexer::IndexerStore>, safe: Address, at: i64) {
    let store = store.lock().unwrap_or_else(|p| p.into_inner());
    if let Err(e) = store.set_flag(&moved_key(safe), &at.to_string()) {
        tracing::warn!(error = %e, "Hyperliquid move not noted");
    }
}

/// When Orbit last moved money between the two, if it did.
#[cfg(feature = "write")]
pub(crate) fn last_move(store: &Mutex<crate::indexer::IndexerStore>, safe: Address) -> Option<i64> {
    let store = store.lock().unwrap_or_else(|p| p.into_inner());
    store.get_flag(&moved_key(safe)).ok()??.parse().ok()
}

#[cfg(all(test, feature = "write"))]
pub(crate) fn put_reading(safe: Address, reading: HlReading) {
    readings()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(safe, reading);
}

fn readings() -> &'static Mutex<BTreeMap<Address, HlReading>> {
    static LAST: OnceLock<Mutex<BTreeMap<Address, HlReading>>> = OnceLock::new();
    LAST.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// Keep `core` as its Safe's last reading.
pub(super) fn remember(core: &ManagedCore, now_ms: u64) {
    let reading = reading(core, now_ms);
    readings()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(core.safe_address, reading);
}

/// The last reading this Orbit made for `safe`, or `None` when it has made none since it started.
pub fn last_reading(safe: Address) -> Option<HlReading> {
    readings()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&safe)
        .cloned()
}

fn seconds(p: &Option<Provenance>, now_ms: u64) -> i64 {
    let ms = p.as_ref().map_or(now_ms, |p| p.observed_at_ms);
    i64::try_from(ms / 1_000).unwrap_or(i64::MAX)
}

fn is_fresh(p: &Option<Provenance>) -> bool {
    p.as_ref().is_some_and(|p| p.freshness == Freshness::Fresh)
}

/// `reported_equity_usd`, unless the on-chain check disagrees with it.
fn equity(p: &PerpAccount) -> Option<Signed> {
    let disagrees = p
        .equity_check
        .as_ref()
        .is_some_and(|c| c.status == "disagrees");
    p.reported_equity_usd
        .as_deref()
        .filter(|_| !disagrees)
        .and_then(|v| Signed::parse_humanized(v, 18).ok())
}

fn unread(source: &str) -> bool {
    !matches!(source, "fresh" | "cached")
}

/// The owner page's rows for one reading (web/src/console/coreRows.ts), without positions: a
/// position's value is already inside its account's equity.
pub fn reading(core: &ManagedCore, now_ms: u64) -> HlReading {
    let mut out = HlReading {
        partial: core_sleeves(std::slice::from_ref(core), now_ms).partial,
        ..Default::default()
    };
    if core.accounts.is_empty() {
        out.not_read.push(format!("{:#x}", core.safe_address));
    }
    for account in &core.accounts {
        let address = account.account.address().to_ascii_lowercase();
        if unread(account.spot.source) || unread(account.native_perps.positions.source) {
            out.not_read.push(address);
            continue;
        }
        account_rows(account, &address, now_ms, &mut out.rows);
    }
    out.partial |= !out.not_read.is_empty();
    out
}

fn account_rows(account: &CoreSnapshot, address: &str, now_ms: u64, rows: &mut Vec<HlRow>) {
    let rate = account
        .quote_usd
        .as_ref()
        .filter(|q| q.source == "configured_module_oracle_reference_usd")
        .map(|q| q.usd_per_quote_unit.as_str());
    let spot_fresh = is_fresh(&account.spot.provenance);
    for r in &account.spot.rows {
        if super::hypercore_prices::parts(&r.total_units).is_some_and(|(v, _)| v.is_zero()) {
            continue;
        }
        let exact = rate.and(r.value_usd.as_deref()).and_then(counted_usd);
        // Without a verified value, the mark at the module's own dollar rate: an estimate.
        let estimate = || {
            let quote = counted_usd(&r.valuation.as_ref()?.amount_quote)?;
            let rate = counted_usd(rate?)?;
            let one = alloy::primitives::U256::from(10u64).pow(alloy::primitives::U256::from(18));
            let usd = quote.abs().checked_mul(rate.abs())? / one;
            // Borrowed USDC is a negative balance: it lowers the total.
            rate.is_positive()
                .then(|| Signed::with_is_debt(usd, quote.is_negative()))
        };
        let value = exact.or_else(estimate);
        rows.push(HlRow {
            account: address.to_owned(),
            item: HlItem::Spot { token: r.token },
            name: r.coin.clone(),
            asset: r.coin.clone(),
            units: Some(r.total_units.clone()),
            value,
            last_known: value.is_some() && (exact.is_none() || !spot_fresh),
            counted: r.counts_toward_nav,
            at_unix: seconds(&account.spot.provenance, now_ms),
        });
    }
    let mut perp = |p: &PerpAccount, dex: u32, name: String, venue: String| {
        let read = !unread(p.positions.source);
        let empty = read && !holds_anything(p);
        // A venue that was read and is empty has no row; one that wasn't read keeps its row, not
        // valued. The account's own row is always there: its absence would read as "not read".
        if empty && dex != 0 {
            return;
        }
        let value = if empty {
            Some(Signed::ZERO)
        } else {
            read.then(|| equity(p)).flatten()
        };
        rows.push(HlRow {
            account: address.to_owned(),
            item: HlItem::Equity { dex },
            name,
            asset: venue,
            units: None,
            value,
            last_known: value.is_some() && !is_fresh(&p.positions.provenance),
            counted: p.counts_toward_nav,
            at_unix: p.positions_observed_at_ms.map_or_else(
                || seconds(&p.positions.provenance, now_ms),
                |ms| i64::try_from(ms / 1_000).unwrap_or(i64::MAX),
            ),
        });
    };
    perp(
        &account.native_perps,
        0,
        "Perp account".into(),
        String::new(),
    );
    for v in &account.venues {
        let title = if v.venue.is_empty() {
            format!("Venue {} account", v.dex)
        } else {
            format!("{} venue account", v.venue)
        };
        perp(&v.perps, v.dex, title, v.venue.clone());
    }
}

#[cfg(test)]
#[path = "hypercore_holdings_tests.rs"]
mod tests;
