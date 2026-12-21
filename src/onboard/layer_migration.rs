//! The old packages are retired on one date, after which the curator gives them the Exit status
//! (withdrawals only). A Safe that still has one installed sees "Your plan has a new layout" under
//! Needs you; the notice goes away once none is installed.
#[cfg(feature = "write")]
use crate::owner::needs_you::NeedItem;
use chrono::{DateTime, NaiveDate};

/// Today's packages that the layers replace.
pub const RETIRED_PACKAGES: &[&str] = &[
    "dialectic/usd-yield",
    "dialectic/eth-yield",
    "dialectic/btc-yield",
    "dialectic/borrow",
    "dialectic/tokenized-stocks",
    crate::perp_markets::PACKAGE,
];

/// The release's own retirement date. None until set: no notice is shown unless config sets one.
pub const SHIPPED_RETIREMENT_DATE: Option<&str> = None;

/// An RFC 3339 date (`2027-01-31`) or date-time; anything else is no date.
pub fn parse_date(raw: &str) -> Option<NaiveDate> {
    let raw = raw.trim();
    NaiveDate::parse_from_str(raw, "%Y-%m-%d").ok().or_else(|| {
        DateTime::parse_from_rfc3339(raw)
            .ok()
            .map(|d| d.date_naive())
    })
}

/// The date in force: config's `[packages] layer_retirement_date`, else the
/// release's own. An unreadable setting is treated as unset.
pub fn retirement_date(settings: &crate::settings::Settings) -> Option<NaiveDate> {
    settings
        .packages
        .layer_retirement_date
        .as_deref()
        .or(SHIPPED_RETIREMENT_DATE)
        .and_then(parse_date)
}

/// "31 January 2027".
pub fn date_words(d: NaiveDate) -> String {
    d.format("%-d %B %Y").to_string()
}

/// Whether the date has passed at `now` (unix seconds, UTC).
pub fn passed(d: NaiveDate, now: i64) -> bool {
    DateTime::from_timestamp(now, 0).is_some_and(|t| t.date_naive() >= d)
}

/// The retired packages among `installed`.
pub fn retired_installed(installed: &[String]) -> Vec<&str> {
    installed
        .iter()
        .map(String::as_str)
        .filter(|id| RETIRED_PACKAGES.contains(id))
        .collect()
}

/// The notice for one Safe, or `None` once it has no retired package.
#[cfg(feature = "write")]
pub fn notice(
    machine: &str,
    chain: &str,
    installed: &[String],
    date: NaiveDate,
    now: i64,
) -> Option<NeedItem> {
    if retired_installed(installed).is_empty() {
        return None;
    }
    let network = crate::kit_chain::display_name(chain);
    let when = date_words(date);
    let detail = if passed(date, now) {
        format!(
            "Withdrawals only since {when} for the packages your agent used before. Move to the new layout for your plan and style to keep your agent working. It is one approval on {network}."
        )
    } else {
        format!(
            "Your agent’s packages are being replaced by new ones for your plan and style. Move before {when}; after that the old ones allow withdrawals only. It is one approval on {network}."
        )
    };
    Some(NeedItem {
        title_at: None,
        sign_return: None,
        id: format!("layout:{machine}"),
        kind: "notice",
        title: "Your plan has a new layout".into(),
        detail: Some(detail),
        network: Some(crate::kit_chain::canonicalize(chain)),
        since: now,
        review: None,
        proposal_id: None,
        reset_safe: None,
        batch: None,
        open: Some("layout"),
        open_safe: Some(machine.to_string()),
        technical: serde_json::json!({"retired": retired_installed(installed), "date": date.to_string()}),
    })
}

#[cfg(test)]
#[path = "layer_migration_tests.rs"]
mod tests;
