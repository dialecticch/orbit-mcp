//! The value parts of a `get_history` point: EVM, Hyperliquid Core, the
//! total and the amount in flight, plus the all-wallets sum and the change
//! since yesterday. Pure, so the rules are tested without a store.

use crate::indexer::{CorePoint, SnapshotRow};
use crate::portfolio::Signed;

/// The basis every summed amount is held at before it is shown.
const BASIS: u8 = 18;
/// An hourly point takes the Core reading nearest it within this.
const HOURLY_MATCH_S: i64 = 45 * 60;
/// `since_yesterday` needs a reading at least this old.
const YESTERDAY_MIN_AGE_S: i64 = 20 * 3600;
/// ... and takes the one nearest this far back.
const YESTERDAY_S: i64 = 24 * 3600;

/// One point's value parts, at the 18-decimal basis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ValueParts {
    pub at: i64,
    pub evm: Option<Signed>,
    pub core: Option<Signed>,
    pub total: Option<Signed>,
    pub in_flight: Signed,
    pub partial: bool,
    /// Its Hyperliquid money was counted the way earlier releases did, which was wrong for this
    /// account, so it can't be compared with a point that is counted right.
    pub old_count: bool,
}

/// Said in place of a change that would compare the two ways of counting.
pub(crate) const COUNTED_DIFFERENTLY: &str = "Orbit now counts the money in this Hyperliquid account differently. The change since yesterday shows again once there is a day of new history.";
/// For the agent, on a series that holds both.
pub(crate) const OLD_COUNT_NOTE: &str = "Points with old_count true counted the Hyperliquid account another way and aren't comparable with the others. Never report the difference between them as a gain or loss.";

/// The note for a series that holds points counted the old way.
pub(crate) fn old_count_note(points: &[ValueParts]) -> Option<&'static str> {
    points.iter().any(|p| p.old_count).then_some(OLD_COUNT_NOTE)
}

/// The Core reading that belongs to a point at `at`: the nearest within
/// 45 minutes for hourly points, the day's last for daily ones.
pub(crate) fn core_for(points: &[CorePoint], at: i64, bucket_s: i64) -> Option<&CorePoint> {
    if bucket_s >= 86_400 {
        let day = at.div_euclid(86_400);
        points
            .iter()
            .rev()
            .find(|p| p.ts_unix.div_euclid(86_400) == day)
    } else {
        points
            .iter()
            .filter(|p| (p.ts_unix - at).abs() <= HOURLY_MATCH_S)
            .min_by_key(|p| (p.ts_unix - at).abs())
    }
}

fn scaled_raw(raw: Signed, decimals: u8) -> Option<Signed> {
    if decimals > BASIS {
        return None;
    }
    let factor =
        alloy::primitives::U256::from(10u64).pow(alloy::primitives::U256::from(BASIS - decimals));
    let abs = raw.abs().checked_mul(factor)?;
    Some(Signed::with_is_debt(
        abs,
        !raw.is_zero() && !raw.is_positive(),
    ))
}

/// What a snapshot credits for funds in flight, from its stored valuation.
fn in_flight_of(row: &SnapshotRow) -> (Signed, bool) {
    let value: serde_json::Value = serde_json::from_str(&row.guardrails_json).unwrap_or_default();
    let entries = value
        .get("in_flight_valuation")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let unvalued = value
        .get("in_flight_unvalued")
        .and_then(|v| v.as_array())
        .is_some_and(|v| !v.is_empty());
    let mut parts = Vec::new();
    let mut missing = unvalued;
    for e in entries {
        let raw = e
            .get("value_raw")
            .and_then(|v| v.as_str())
            .and_then(|s| Signed::parse_raw(s).ok());
        match (raw, row.nav_decimals) {
            (Some(raw), Some(d)) => match scaled_raw(raw, d) {
                Some(v) => parts.push(v),
                None => missing = true,
            },
            _ => missing = true,
        }
    }
    (Signed::sum(parts), missing)
}

/// The value parts of one snapshot. `has_core` is whether the wallet has a
/// Hyperliquid Core side at all; `usd_reference` whether its EVM value is in
/// USD, so Core (always USD) can be added to it.
pub(crate) fn value_parts(
    row: &SnapshotRow,
    has_core: bool,
    usd_reference: bool,
    core: Option<&CorePoint>,
) -> ValueParts {
    let warned =
        serde_json::from_str::<Vec<String>>(&row.warnings_json).is_ok_and(|w| !w.is_empty());
    let evm = Signed::parse_humanized(&row.nav, BASIS).ok();
    let (in_flight, flight_missing) = in_flight_of(row);
    let mut partial = warned || evm.is_none() || flight_missing;
    let core_value = if has_core {
        match core.and_then(|c| {
            c.usd
                .as_deref()
                .map(|u| (Signed::parse_raw(u).ok(), c.partial))
        }) {
            Some((Some(v), p)) => {
                partial |= p;
                Some(v)
            }
            _ => {
                partial = true;
                None
            }
        }
    } else {
        Some(Signed::ZERO)
    };
    let total = match (evm, core_value) {
        (Some(e), _) if !has_core => Some(e),
        (Some(e), Some(c)) if usd_reference => Some(Signed::sum([e, c])),
        _ => {
            partial = true;
            None
        }
    };
    ValueParts {
        at: row.ts_unix,
        evm,
        core: core_value,
        total,
        in_flight,
        partial,
        old_count: false,
    }
}

/// An amount as shown: two decimals, cut, never rounded up.
pub(crate) fn shown(v: Signed) -> String {
    let text = v.humanize(BASIS);
    let (sign, mag) = match text.strip_prefix('-') {
        Some(m) => ("-", m),
        None => ("", text.as_str()),
    };
    let (int, frac) = mag.split_once('.').unwrap_or((mag, ""));
    let mut cents: String = frac.chars().take(2).collect();
    while cents.len() < 2 {
        cents.push('0');
    }
    if sign == "-" && int.trim_start_matches('0').is_empty() && cents == "00" {
        return format!("{int}.{cents}");
    }
    format!("{sign}{int}.{cents}")
}

/// The JSON fields a point gains.
pub(crate) fn parts_json(p: &ValueParts) -> serde_json::Value {
    serde_json::json!({
        "at": p.at,
        "total": p.total.map(shown),
        "evm": p.evm.map(shown),
        "core": p.core.map(shown),
        "in_flight": shown(p.in_flight),
        "partial": p.partial,
        "old_count": p.old_count,
    })
}

/// Several wallets' points summed per bucket. A bucket some wallet has no reading in gives no
/// amounts: a sum without it would read as a loss and then a gain. A wallet without a total there
/// marks the sum partial.
/// The transfers a saved reading lists with a value under `key`, at the chart's scale.
pub(crate) fn stored_transfers(row: &SnapshotRow, key: &str) -> Vec<(String, Signed)> {
    let Some(decimals) = row.nav_decimals else {
        return Vec::new();
    };
    crate::portfolio::stored_op_values(&row.guardrails_json, key)
        .unwrap_or_default()
        .into_iter()
        .filter(|(_, v)| !v.is_zero())
        .filter_map(|(id, v)| Some((id, scaled_raw(v, decimals)?)))
        .collect()
}

/// Takes a transfer out of the sender's point, for one the receiving wallet's point holds. A
/// negative value puts one back.
pub(crate) fn take_out(p: &mut ValueParts, value: Signed) {
    let less = |v: Signed| Signed::sum([v, negate(value)]);
    p.evm = p.evm.map(less);
    p.total = p.total.map(less);
    p.in_flight = less(p.in_flight);
}

pub(crate) fn sum_wallets(wallets: &[Vec<ValueParts>], bucket_s: i64) -> Vec<ValueParts> {
    let mut buckets: std::collections::BTreeMap<i64, Vec<&ValueParts>> = Default::default();
    for w in wallets {
        for p in w {
            buckets
                .entry(p.at.div_euclid(bucket_s))
                .or_default()
                .push(p);
        }
    }
    buckets
        .into_values()
        .map(|members| {
            let complete = members.len() == wallets.len();
            let at = members.iter().map(|p| p.at).max().unwrap_or_default();
            let add = |f: fn(&ValueParts) -> Option<Signed>| -> Option<Signed> {
                let vals: Option<Vec<Signed>> = members.iter().map(|p| f(p)).collect();
                vals.filter(|_| complete).map(Signed::sum)
            };
            let total = add(|p| p.total);
            ValueParts {
                at,
                evm: add(|p| p.evm),
                core: add(|p| p.core),
                in_flight: Signed::sum(members.iter().map(|p| p.in_flight)),
                partial: !complete || total.is_none() || members.iter().any(|p| p.partial),
                old_count: members.iter().any(|p| p.old_count),
                total,
            }
        })
        .collect()
}

/// The change since the hourly reading nearest a day ago; none when no
/// reading is at least 20 hours old. `points` are oldest first.
pub(crate) fn since_yesterday(points: &[ValueParts], now: i64) -> serde_json::Value {
    let Some(latest) = points.last() else {
        return serde_json::Value::Null;
    };
    let target = now - YESTERDAY_S;
    let Some(from) = points
        .iter()
        .filter(|p| now - p.at >= YESTERDAY_MIN_AGE_S)
        .min_by_key(|p| (p.at - target).abs())
    else {
        return serde_json::Value::Null;
    };
    let recounted = latest.old_count != from.old_count;
    let change = match (latest.total, from.total) {
        (Some(a), Some(b)) if !recounted => Some(Signed::sum([a, negate(b)])),
        _ => None,
    };
    serde_json::json!({
        "change": change.map(shown),
        "from_at": from.at,
        "partial": change.is_none() || latest.partial || from.partial,
        "note": recounted.then_some(COUNTED_DIFFERENTLY),
    })
}

fn negate(v: Signed) -> Signed {
    Signed::with_is_debt(v.abs(), v.is_positive())
}

#[cfg(test)]
#[path = "value_history_tests.rs"]
mod tests;
