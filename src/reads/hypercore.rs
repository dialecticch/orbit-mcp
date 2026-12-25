//! Display-only account reads. The configured HyperEVM Safe controls its own
//! address on Core via CoreWriter; an operator/agent address is never substituted.
//! Subaccounts require the API's explicit matching master relationship.
//! Sources: Hyperliquid Docs, Info endpoint and Interacting with HyperCore.
use super::hypercore_account::{
    AccountIdentity, AccountKind, AccountMode, CoreSnapshot, Freshness, Observation, PerpAccount,
    Provenance, SpotBalance, Surface, TriggerKind, VenueAccount, apply_overlap,
    apply_venue_overlap, parse_account, parse_perps, spot_holds_everything,
};
use alloy::primitives::Address;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, OnceLock};
#[cfg(not(feature = "acceptance-fixtures"))]
const INFO: &str = "https://api.hyperliquid.xyz/info";
/// A test build's (acceptance-fixtures) Info address without a loopback override: a closed port on
/// this computer, so a read fails here and never reaches Hyperliquid.
#[cfg(feature = "acceptance-fixtures")]
pub const FIXTURES_NO_INFO: &str = "http://127.0.0.1:9/info";
/// The Info address when no loopback override is set: Hyperliquid's, or in a test build
/// (acceptance-fixtures) a closed port on this computer.
pub fn info_default() -> &'static str {
    #[cfg(feature = "acceptance-fixtures")]
    return FIXTURES_NO_INFO;
    #[cfg(not(feature = "acceptance-fixtures"))]
    INFO
}
/// The Info endpoint, or the loopback mock `ORBIT_HYPERLIQUID_INFO_URL` points at; never a third value.
pub fn info_url() -> String {
    std::env::var("ORBIT_HYPERLIQUID_INFO_URL")
        .ok()
        .filter(|u| {
            reqwest::Url::parse(u).is_ok_and(|u| {
                u.scheme() == "http" && matches!(u.host_str(), Some("127.0.0.1" | "localhost"))
            })
        })
        .unwrap_or_else(|| info_default().to_owned())
}
/// Serialises every test that points `ORBIT_HYPERLIQUID_INFO_URL` at a loopback mock.
///
/// The variable is process-global and the test binary is multi-threaded, so a test
/// that sets it must hold this for as long as it is set. Poisoning is ignored: a
/// panicking test has already failed.
#[cfg(test)]
pub(crate) static INFO_URL_ENV: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// One Hyperliquid API wallet (agent) listed for an account.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ExtraAgent {
    pub address: Address,
    pub name: String,
    pub valid_until_ms: Option<u64>,
    /// `validUntil` was present but could not be read as a number. Without this,
    /// `valid_until_ms: None` would mean both "never expires" and "expiry unreadable".
    pub expiry_unreadable: bool,
}
/// `extraAgents` for the Safe, bound to the queried account.
/// `Err` is a failed read (busy, timeout, malformed), never an empty list.
pub async fn extra_agents(safe: Address) -> Result<(Vec<ExtraAgent>, u64), &'static str> {
    let http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(4))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "source_unavailable")?;
    let seen = query(&http, &info_url(), "extraAgents", &format!("{safe:#x}"))
        .await
        .map_err(|_| "source_unavailable")?;
    let rows = seen.body.as_array().ok_or("extra_agents_malformed")?;
    let mut out = Vec::with_capacity(rows.len().min(64));
    for row in rows.iter().take(64) {
        let Some(address) = row["address"]
            .as_str()
            .and_then(|a| a.parse::<Address>().ok())
        else {
            return Err("extra_agents_malformed");
        };
        // The zero address is what a removal approves; it is no one's signer. Skipping it
        // can never make a real wallet look absent, while failing the read would block
        // removal of any name still listed.
        if address.is_zero() {
            continue;
        }
        let name = row["name"]
            .as_str()
            .filter(|n| n.len() <= 64 && !n.chars().any(char::is_control))
            .unwrap_or("")
            .to_owned();
        let raw_expiry = &row["validUntil"];
        out.push(ExtraAgent {
            address,
            name,
            valid_until_ms: raw_expiry.as_u64(),
            expiry_unreadable: !raw_expiry.is_null() && raw_expiry.as_u64().is_none(),
        });
    }
    Ok((out, seen.at))
}
const MAX_BODY: usize = 512 * 1024;
/// Inputs for the forwarder the Safe's Core-deposit gas leaves route through, and
/// what this Safe's own successful harvests sent through it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EscrowScope {
    /// Every forwarder the Safe's Core-deposit leaves route through, in
    /// library order; the first names the row, each is read live.
    pub forwarders: Vec<Address>,
    pub attributed_base_units: alloy::primitives::U256,
    pub harvest_count: u64,
}
/// Forwarder escrow, shown beside the account and never added to it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ForwarderEscrow {
    pub forwarder: Address,
    /// HYPE this Safe's harvests sent to HyperCore through the forwarder,
    /// counted from Orbit's own execution ledger against the current root.
    pub attributed_units: String,
    pub harvest_count: u64,
    /// The first forwarder's live Core HYPE; shared by every Safe using it.
    pub forwarder_core_hype_units: Option<String>,
    /// Which field of the Info answer carried it: `evmEscrows` or `balances`.
    pub forwarder_balance_source: Option<&'static str>,
    /// One entry per forwarder in the root, first included.
    pub forwarders: Vec<ForwarderBalance>,
    pub observed_at_ms: Option<u64>,
    pub status: &'static str,
    pub note: &'static str,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ForwarderBalance {
    pub forwarder: Address,
    pub core_hype_units: Option<String>,
    pub source: Option<&'static str>,
    pub observed_at_ms: Option<u64>,
}
pub const ESCROW_NOTE: &str = "Not your Safe's Core balance. Credited to Orbit's forwarder by earlier gas top-ups. No release path is known.";
/// The Core sleeves the chat answer and the owner page both read, split the way
/// the page shows them, with one plain sentence per reason instead of a code.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CoreSleeves {
    pub spot_usd: String,
    pub perps_equity_usd: String,
    /// True when any counted input is missing, stale, cached or unverified.
    pub partial: bool,
    /// Plain sentences naming what is estimated, cached or missing.
    pub notes: Vec<String>,
    /// True when any surface came from the last-good cache.
    pub cached: bool,
    /// Each Core token whose link or quote Orbit couldn't confirm, and whether the
    /// Safe holds a balance of it. Only one with a balance makes the value partial.
    pub unconfirmed_tokens: Vec<UnconfirmedToken>,
    /// True when a balance is left out of the total (no price, or not read), not
    /// only estimated: the total's note then says something is missing.
    #[serde(skip)]
    pub left_out: bool,
    #[serde(skip)]
    pub spot: crate::portfolio::Signed,
    #[serde(skip)]
    pub perps: crate::portfolio::Signed,
}

/// The token link and decimals issues (`hypercore_evm::link` and the capture's
/// per-token read) that an unheld token may carry without making the value
/// partial. Quote issues (`core_quote_*`) and anything else are never exempt.
const LINK_ISSUES: &[&str] = &[
    "core_linked_code_invalid",
    "core_linked_code_unavailable",
    "core_linked_decimals_mismatch",
    "core_linked_decimals_unavailable",
    "core_native_identity_mismatch",
    "core_token_decimals_invalid",
    "core_token_index_unsupported",
    "core_token_info_unavailable",
    "core_token_info_invalid",
    "core_token_info_oversized",
    "core_token_info_metadata_mismatch",
    "core_token_link_metadata_mismatch",
    "core_token_link_unavailable",
    "core_token_identity_unavailable",
    "core_evm_token_read_timed_out",
];

/// The link issues that mean a HyperEVM read got no answer (busy, failing or
/// timed out), not that the token's details disagree.
const UNREACHED_ISSUES: &[&str] = &[
    "core_linked_code_unavailable",
    "core_linked_decimals_unavailable",
    "core_token_info_unavailable",
    "core_evm_token_read_timed_out",
];

/// A Core token Orbit couldn't confirm (decimals, link or quote), and whether the
/// Safe holds any of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct UnconfirmedToken {
    pub token: u64,
    pub coin: Option<String>,
    pub issue: &'static str,
    pub has_balance: bool,
}

fn ago_text(observed_at_ms: Option<u64>, now_ms: u64) -> String {
    let Some(at) = observed_at_ms.filter(|at| *at > 0 && *at <= now_ms) else {
        return "an earlier read".into();
    };
    let seconds = (now_ms - at) / 1000;
    match seconds {
        0..=59 => "moments ago".into(),
        60..=119 => "1 minute ago".into(),
        120..=3599 => format!("{} minutes ago", seconds / 60),
        3600..=7199 => "1 hour ago".into(),
        _ => format!("{} hours ago", seconds / 3600),
    }
}

/// Per sleeve: equity counts, notional never; a missing USD basis, a stale or
/// cached surface, an unpriced counted row, a disagreeing equity check or missing
/// equity with open positions makes the answer partial.
pub fn core_sleeves(scopes: &[ManagedCore], now_ms: u64) -> CoreSleeves {
    use crate::portfolio::Signed;
    let mut spot = Signed::ZERO;
    let mut perps = Signed::ZERO;
    let mut partial = false;
    let mut cached = false;
    let mut left_out = false;
    let mut unconfirmed_tokens: Vec<UnconfirmedToken> = vec![];
    let mut notes: Vec<String> = vec![];
    let mut note = |text: String| {
        if !notes.contains(&text) {
            notes.push(text);
        }
    };
    for scope in scopes {
        // A token's LINK or DECIMALS issue counts only when the Safe holds a balance of
        // that token anywhere: a spot row, or (for USDC, the margin token) perp margin.
        // An unreadable balance counts as held (fail closed). A USD quote issue is never
        // exempt, because the quote values the whole Core sleeve, perp equity included.
        let margin_held = scope.accounts.iter().any(|a| {
            std::iter::once(&a.native_perps)
                .chain(a.venues.iter().map(|v| &v.perps))
                .any(holds_anything)
        });
        let held = |t: &super::hypercore_evm::TokenIssue| {
            (margin_held && (t.token == 0 || t.coin.as_deref() == Some("USDC")))
                || scope.accounts.iter().any(|a| {
                    a.spot.rows.iter().any(|r| {
                        r.token == t.token
                            && super::hypercore_prices::parts(&r.total_units)
                                .is_none_or(|(v, _)| !v.is_zero())
                    })
                })
        };
        for t in &scope.token_issues {
            let has_balance = held(t);
            let entry = UnconfirmedToken {
                token: t.token,
                coin: t.coin.clone(),
                issue: t.issue,
                has_balance,
            };
            if !unconfirmed_tokens.contains(&entry) {
                unconfirmed_tokens.push(entry);
            }
            if has_balance && LINK_ISSUES.contains(&t.issue) {
                // When Hyperliquid's token list couldn't be read, the token is still named from the balance row itself.
                let row_coin = || {
                    scope
                        .accounts
                        .iter()
                        .flat_map(|a| a.spot.rows.iter())
                        .find(|r| r.token == t.token)
                        .map(|r| r.coin.clone())
                };
                let coin = t
                    .coin
                    .clone()
                    .or_else(row_coin)
                    .as_deref()
                    .and_then(crate::onboard::swap_exec::safe_symbol)
                    .unwrap_or_else(|| "A token".into());
                // A read that got no answer says so; it is not a doubt about the token's details.
                note(if UNREACHED_ISSUES.contains(&t.issue) {
                    format!(
                        "{coin} on Hyperliquid has a balance, but Orbit couldn't reach \
                         Hyperliquid's on-chain record of it just now, so the value is partial."
                    )
                } else {
                    format!(
                        "{coin} on Hyperliquid has a balance, but Orbit couldn't confirm its \
                         token details, so the value is partial."
                    )
                });
            }
        }
        let only_unheld = |issue: &str| {
            if !LINK_ISSUES.contains(&issue) {
                return false;
            }
            let mut tokens = scope
                .token_issues
                .iter()
                .filter(|t| t.issue == issue)
                .peekable();
            tokens.peek().is_some() && tokens.all(|t| !held(t))
        };
        if scope.issues.iter().any(|i| !only_unheld(i)) {
            partial = true;
            if scope.issues.iter().any(|i| {
                matches!(
                    *i,
                    "source_unavailable" | "invalid_safe_identity" | "subaccounts_unavailable"
                )
            }) {
                note("Hyperliquid Core could not be fully read.".into());
            }
            if scope.issues.contains(&VENUES_UNREADABLE) {
                note(
                    "Orbit couldn't check which Hyperliquid venues your packages use, so money \
                     on those venues may be missing from the total."
                        .into(),
                );
            }
        }
        for account in &scope.accounts {
            let usd = account
                .quote_usd
                .as_ref()
                .is_some_and(|q| q.source == "configured_module_oracle_reference_usd");
            let fresh = |p: &Option<Provenance>| {
                p.as_ref().is_some_and(|p| p.freshness == Freshness::Fresh)
            };
            match account.spot.source {
                "cached" => {
                    partial = true;
                    cached = true;
                    note(format!(
                        "Hyperliquid was busy; spot figures are from {}.",
                        ago_text(
                            account.spot.provenance.as_ref().map(|p| p.observed_at_ms),
                            now_ms
                        )
                    ));
                }
                "fresh" if !fresh(&account.spot.provenance) => {
                    partial = true;
                    note("Spot figures are from an earlier read.".into());
                }
                "fresh" => {}
                _ => {
                    partial = true;
                    left_out = true;
                    note("Hyperliquid is busy right now; spot balances are missing.".into());
                }
            }
            // An answer that came back with a balance Orbit can't read has dropped that balance.
            if account.spot.source == "fresh"
                && account.spot.issues.iter().any(|i| {
                    matches!(
                        *i,
                        "spot_balances_unavailable"
                            | "invalid_spot_balance"
                            | "duplicate_spot_identity"
                    )
                })
            {
                partial = true;
                left_out = true;
                note(
                    "Some Hyperliquid spot balances couldn't be read, so the total leaves them out."
                        .into(),
                );
            }
            if account
                .spot
                .rows
                .iter()
                .any(|r| !r.counts_toward_nav && !is_zero_units(&r.total_units))
            {
                partial = true;
                left_out = true;
                note(
                    if account.mode == AccountMode::Unknown {
                        "Orbit couldn't read your Hyperliquid account mode, so the total leaves \
                         out your spot USDC there rather than count it twice."
                    } else {
                        "Your Hyperliquid account mode may already count your spot USDC in perp \
                         equity, so the total leaves it out rather than count it twice."
                    }
                    .into(),
                );
            }
            for row in account.spot.rows.iter().filter(|r| r.counts_toward_nav) {
                match (usd, row.value_usd.as_deref().and_then(counted_usd)) {
                    (true, Some(v)) => spot = Signed::sum([spot, v]),
                    _ => {
                        partial = true;
                        left_out = true;
                        note(format!(
                            "{} has no price right now, so the total leaves it out.",
                            row.coin
                        ));
                    }
                }
            }
            let perp = &account.native_perps;
            match perp.positions.source {
                "cached" => {
                    partial = true;
                    cached = true;
                    note(format!(
                        "Hyperliquid was busy; perp figures are from {}.",
                        ago_text(perp.positions_observed_at_ms, now_ms)
                    ));
                }
                "fresh" if !fresh(&perp.positions.provenance) => {
                    partial = true;
                    note("Perp figures are from an earlier read.".into());
                }
                "fresh" => {}
                _ => {
                    partial = true;
                    note("Hyperliquid is busy right now; perp positions are missing.".into());
                }
            }
            if perp.counts_toward_nav {
                let disagree = perp
                    .equity_check
                    .as_ref()
                    .is_some_and(|c| c.status == "disagrees");
                match perp
                    .reported_equity_usd
                    .as_deref()
                    .filter(|_| !disagree)
                    .and_then(|v| Signed::parse_humanized(v, 18).ok())
                {
                    Some(v) => perps = Signed::sum([perps, v]),
                    None if disagree => {
                        partial = true;
                        note("Perp equity on Hyperliquid could not be verified.".into());
                    }
                    None if perp.reported_equity_usd.is_some()
                        || !perp.positions.rows.is_empty() =>
                    {
                        partial = true;
                        note("Perp equity is unavailable while positions are open.".into());
                    }
                    None => {}
                }
            }
            for venue in &account.venues {
                let label = venue_label(venue);
                let perp = &venue.perps;
                match perp.positions.source {
                    "cached" => {
                        partial = true;
                        cached = true;
                        note(format!(
                            "Hyperliquid was busy; figures for {label} are from {}.",
                            ago_text(perp.positions_observed_at_ms, now_ms)
                        ));
                    }
                    "fresh" if !fresh(&perp.positions.provenance) => {
                        partial = true;
                        note(format!("Figures for {label} are from an earlier read."));
                    }
                    "fresh" => {}
                    _ => {
                        partial = true;
                        left_out = true;
                        note(format!(
                            "Orbit couldn't read {label} on Hyperliquid just now, so the total \
                             leaves out its money and positions."
                        ));
                    }
                }
                if !perp.counts_toward_nav {
                    // Shown, never added. In the unified modes the spot balance above holds it, so
                    // nothing is missing; in the others the mode can't say.
                    if holds_anything(perp) && !spot_holds_everything(&account.mode) {
                        partial = true;
                        left_out = true;
                        note(format!(
                            "Your Hyperliquid account mode may already count {label} in your \
                             main account, so the total leaves it out rather than count it twice."
                        ));
                    }
                    continue;
                }
                match perp
                    .reported_equity_usd
                    .as_deref()
                    .and_then(|v| Signed::parse_humanized(v, 18).ok())
                {
                    Some(v) => perps = Signed::sum([perps, v]),
                    None if perp.reported_equity_usd.is_some()
                        || !perp.positions.rows.is_empty() =>
                    {
                        partial = true;
                        note(format!(
                            "Money on {label} is unavailable while positions are open."
                        ));
                    }
                    None => {}
                }
            }
        }
    }
    CoreSleeves {
        spot_usd: spot.humanize(18),
        perps_equity_usd: perps.humanize(18),
        partial,
        notes,
        cached,
        unconfirmed_tokens,
        left_out,
        spot,
        perps,
    }
}

/// Whether a perp account holds anything: an open position, or a non-zero (or unreadable)
/// account value.
pub(super) fn holds_anything(p: &PerpAccount) -> bool {
    !p.positions.rows.is_empty()
        || p.reported_equity_usd.as_deref().is_some_and(|v| {
            super::hypercore_prices::parts(v.trim_start_matches('-'))
                .is_none_or(|(v, _)| !v.is_zero())
        })
}

/// A readable zero amount; an unreadable one is not zero.
fn is_zero_units(units: &str) -> bool {
    super::hypercore_prices::parts(units).is_some_and(|(v, _)| v.is_zero())
}

/// A venue in plain words: "the xyz venue", or "venue 1" when the exchange's name for it could not
/// be read.
pub(crate) fn venue_label(venue: &VenueAccount) -> String {
    if venue.venue.is_empty() {
        format!("venue {}", venue.dex)
    } else {
        format!("the {} venue", venue.venue)
    }
}

/// A counted spot row's USD value on the NAV's 18-decimal basis. A value with more
/// digits (an older cached read) is rounded down rather than dropped, so whether
/// a row counts never depends on the last digit of a price.
pub(crate) fn counted_usd(value: &str) -> Option<crate::portfolio::Signed> {
    let value = super::hypercore_prices::signed(value.trim(), |v| {
        super::hypercore_prices::truncate_scale(v, super::hypercore_evm::USD_DECIMALS)
    })?;
    crate::portfolio::Signed::parse_humanized(&value, 18).ok()
}

/// What the page counts from these accounts, in USD at the global 18-decimal basis,
/// and whether any counted input is missing or stale. The same flags the page
/// reads; nothing is re-derived here.
pub fn counted_core_usd(scopes: &[ManagedCore]) -> (Option<crate::portfolio::Signed>, bool) {
    let sleeves = core_sleeves(scopes, now());
    (
        Some(crate::portfolio::Signed::sum([sleeves.spot, sleeves.perps])),
        sleeves.partial,
    )
}

/// Whether any of these accounts keeps all its money in spot, so releases that added the perp side
/// counted it wrongly. `None` when a mode isn't known.
pub fn spot_is_all(scopes: &[ManagedCore]) -> Option<bool> {
    let modes = || scopes.iter().flat_map(|s| &s.accounts).map(|a| &a.mode);
    if modes().any(spot_holds_everything) {
        return Some(true);
    }
    let known = |m: &AccountMode| matches!(m, AccountMode::Disabled | AccountMode::Default);
    (modes().next().is_some() && modes().all(known)).then_some(false)
}

/// The Core entries `list_known_positions` carries beside the indexer's EVM rows:
/// one per open perp position (exposure, never value) and one per priced, counted
/// spot balance. The second value says where the perp entries came from: `fresh`,
/// `cached` or `unavailable`.
pub fn known_positions(scopes: &[ManagedCore]) -> (Vec<Value>, &'static str) {
    let mut out = vec![];
    let mut source = "unavailable";
    for scope in scopes {
        for account in &scope.accounts {
            let perps = &account.native_perps;
            if perps.positions_source == "fresh"
                || (perps.positions_source == "cached" && source != "fresh")
            {
                source = perps.positions_source;
            }
            // The default dex first, then each declared HIP-3 venue (named in `perp_venue`).
            let books = std::iter::once((None, perps))
                .chain(account.venues.iter().map(|v| (Some(v), &v.perps)));
            for (venue, perps) in books {
                let observed = perps.positions_observed_at_ms;
                for p in &perps.positions.rows {
                    if super::hypercore_prices::parts(p.signed_size.trim_start_matches('-'))
                        .is_none_or(|(v, _)| v.is_zero())
                    {
                        continue;
                    }
                    let mut row = json!({
                        "venue": "hypercore",
                        "kind": "perp",
                        "safe": scope.safe,
                        "account": account.account.address(),
                        "coin": p.coin,
                        "market": format!("{}-PERP", p.coin),
                        "signed_size": p.signed_size,
                        "notional_usd": p.notional_usd,
                        "equity_share_usd": p.margin_used_usd,
                        "unrealized_pnl_usd": p.unrealized_pnl_usd,
                        "leverage": p.leverage,
                        "account_equity_usd": perps.reported_equity_usd,
                        "source": perps.positions_source,
                        "observed_at_ms": observed,
                        "note": "Size and notional are exposure; only the account equity counts toward portfolio value.",
                    });
                    if let Some(v) = venue {
                        row["perp_venue"] = json!(v.venue);
                        row["perp_dex"] = json!(v.dex);
                    }
                    out.push(row);
                }
            }
            let usd = account
                .quote_usd
                .as_ref()
                .is_some_and(|q| q.source == "configured_module_oracle_reference_usd");
            for row in account.spot.rows.iter().filter(|r| r.counts_toward_nav) {
                let Some(value) = row.value_usd.as_deref().filter(|_| usd) else {
                    continue;
                };
                out.push(json!({
                    "venue": "hypercore",
                    "kind": "spot",
                    "safe": scope.safe,
                    "account": account.account.address(),
                    "coin": row.coin,
                    "token": row.token,
                    "units": row.total_units,
                    "value_usd": value,
                    "source": account.spot.source,
                    "observed_at_ms": account.spot.provenance.as_ref().map(|p| p.observed_at_ms),
                }));
            }
        }
    }
    (out, source)
}

/// The account's resting orders, those on its venues included.
fn every_order(
    account: &CoreSnapshot,
) -> impl Iterator<Item = &super::hypercore_account::OpenOrder> {
    let venues = account.venues.iter().flat_map(|v| &v.open_orders.rows);
    account.open_orders.rows.iter().chain(venues)
}

/// The one plain sentence the portfolio summary and the fleet answer both add,
/// from the already-read `open_orders` surface on each account: no new read, no
/// "$", never touches the NAV figures. Counts top-level orders only (a child, such
/// as an attached TP/SL, is nested under its parent); only a stop-loss trigger is
/// counted as a "stop", never a take-profit (see `hypercore_account::trigger_kind`).
///
/// A row the shared parser could not read is counted separately and named, never
/// folded into or hidden by the readable count. `None` only when there is nothing
/// open to report, readable or not.
///
/// A market or venue with a position whose orders weren't read is named, so the count never passes for all.
pub fn open_orders_line(scopes: &[ManagedCore]) -> Option<String> {
    let unread = orders_unread(scopes);
    let missing = (!unread.is_empty()).then(|| {
        format!(
            "Orbit couldn't read the open orders on {} just now.",
            unread.join(", ")
        )
    });
    let said: Vec<String> = counted_orders(scopes).into_iter().chain(missing).collect();
    (!said.is_empty()).then(|| said.join(" "))
}

/// Where a position is held and the open orders weren't read, by name.
pub fn orders_unread(scopes: &[ManagedCore]) -> Vec<String> {
    let accounts = scopes.iter().flat_map(|scope| &scope.accounts);
    let mut names: Vec<String> = accounts
        .flat_map(|account| {
            let main = (!account.native_perps.positions.rows.is_empty()
                && account.open_orders.provenance.is_none())
            .then(|| "Hyperliquid's main market".to_owned());
            let venues = account
                .venues
                .iter()
                .filter(|v| !v.perps.positions.rows.is_empty())
                .filter(|v| v.open_orders.provenance.is_none())
                .map(venue_label);
            main.into_iter().chain(venues).collect::<Vec<_>>()
        })
        .collect();
    names.sort();
    names.dedup();
    names
}

/// The perp dexes of each Safe, by name (`""` is the main one), and whether every account's
/// positions there were read in full just now.
pub fn perp_dexes_read(
    scopes: &[ManagedCore],
) -> std::collections::BTreeMap<(String, String), bool> {
    let mut out = std::collections::BTreeMap::new();
    for scope in scopes {
        for account in &scope.accounts {
            let books = std::iter::once((String::new(), &account.native_perps)).chain(
                account.venues.iter().map(|v| {
                    let name = if v.venue.is_empty() {
                        venue_label(v)
                    } else {
                        v.venue.clone()
                    };
                    (name, &v.perps)
                }),
            );
            for (dex, perps) in books {
                let read = perps.positions_source == "fresh" && perps.positions.complete;
                *out.entry((scope.safe.clone(), dex)).or_insert(true) &= read;
            }
        }
    }
    out
}

fn counted_orders(scopes: &[ManagedCore]) -> Option<String> {
    let mut readable = 0usize;
    let mut stops = 0usize;
    let mut unreadable = 0usize;
    for scope in scopes {
        for account in &scope.accounts {
            for row in every_order(account) {
                match &row.order {
                    Some(order) => {
                        readable += 1;
                        if order.trigger_kind == Some(TriggerKind::StopLoss) {
                            stops += 1;
                        }
                    }
                    None => unreadable += 1,
                }
            }
        }
    }
    if readable == 0 && unreadable == 0 {
        return None;
    }
    if readable == 0 {
        let orders = if unreadable == 1 { "order" } else { "orders" };
        return Some(format!(
            "{unreadable} open {orders} on Hyperliquid that Orbit can't read."
        ));
    }
    let orders = if readable == 1 { "order" } else { "orders" };
    let mut line = if stops == 0 {
        format!("{readable} open {orders} on Hyperliquid")
    } else {
        let word = if stops == 1 { "stop" } else { "stops" };
        format!("{readable} open {orders} on Hyperliquid ({stops} {word})")
    };
    if unreadable == 0 {
        line.push('.');
    } else {
        line.push_str(&format!(", and {unreadable} Orbit can't read."));
    }
    Some(line)
}

/// Whether an open perp's stop-losses cover it, from the already-read positions and open orders.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StopState {
    /// Reduce-only stop-losses on the same coin, closing side, cover the whole size.
    Protected,
    /// They cover part of it.
    PartlyProtected,
    /// None on this coin.
    NoStop,
    /// The orders (or the position) could not be read now, so Orbit can't say.
    CantTell,
}

impl StopState {
    pub fn words(self) -> &'static str {
        match self {
            Self::Protected => "Protected",
            Self::PartlyProtected => "Partly protected",
            Self::NoStop => "No stop",
            Self::CantTell => "Can't tell",
        }
    }
}

/// A decimal string at a fixed 36-place scale, for comparing sizes exactly.
fn scaled(text: &str) -> Option<alloy::primitives::U256> {
    let (value, places) = super::hypercore_prices::parts(text)?;
    let up = 36usize.checked_sub(places)?;
    value.checked_mul(alloy::primitives::U256::from(10u8).pow(alloy::primitives::U256::from(up)))
}

/// The stop state of one position from one account's open-orders surface. Only top-level, readable,
/// reduce-only stop-loss triggers on the same coin and the closing side count; a whole-position
/// order (`isPositionTpsl`, size 0) covers the whole position. A failed or substituted read is
/// "can't tell", never "no stop" or "protected"; with unreadable rows, only a full cover from the
/// readable ones is still "protected".
pub fn stop_state(
    coin: &str,
    signed_size: &str,
    positions_source: &str,
    orders: &Surface<super::hypercore_account::OpenOrder>,
) -> StopState {
    if positions_source != "fresh" || orders.source != "fresh" {
        return StopState::CantTell;
    }
    let (long, magnitude) = match signed_size.strip_prefix('-') {
        Some(m) => (false, m),
        None => (true, signed_size),
    };
    let Some(size) = scaled(magnitude).filter(|s| !s.is_zero()) else {
        return StopState::CantTell;
    };
    let Ok(market) = super::hypercore_account::classify_market(coin) else {
        return StopState::CantTell;
    };
    let closing = if long { "sell" } else { "buy" };
    let mut covered = alloy::primitives::U256::ZERO;
    let mut whole = false;
    let mut unreadable = !orders.complete;
    for row in &orders.rows {
        let Some(order) = &row.order else {
            unreadable = true;
            continue;
        };
        if order.market != market
            || !order.reduce_only
            || order.side != closing
            || order.trigger_kind != Some(TriggerKind::StopLoss)
        {
            continue;
        }
        if order.whole_position {
            whole = true;
            continue;
        }
        match scaled(&order.size) {
            Some(s) => covered = covered.saturating_add(s),
            None => unreadable = true,
        }
    }
    if whole || covered >= size {
        StopState::Protected
    } else if unreadable {
        StopState::CantTell
    } else if covered.is_zero() {
        StopState::NoStop
    } else {
        StopState::PartlyProtected
    }
}

/// One entry per open Hyperliquid order, from the orders already read (no new read). An attached
/// stop-loss/take-profit is its own entry with `parent_oid`. `placed` answers "did Orbit place it"
/// for a Safe and an order id ([`crate::hl_monitor::placed_by`]). A row Orbit couldn't read is
/// listed as such, never dropped.
pub fn open_orders_list(
    scopes: &[ManagedCore],
    placed: &dyn Fn(Address, Option<u64>) -> &'static str,
) -> Vec<Value> {
    fn push(
        out: &mut Vec<Value>,
        safe: &str,
        address: Address,
        row: &super::hypercore_account::OpenOrder,
        parent: Option<u64>,
        placed: &dyn Fn(Address, Option<u64>) -> &'static str,
    ) {
        let Some(o) = &row.order else {
            // Who placed it is answered from the order id alone: an unreadable row of Orbit's (or
            // one the owner answered for) says so. No id read: can't tell.
            let by = row
                .unreadable_oid
                .map_or("cant_tell", |oid| placed(address, Some(oid)));
            out.push(
                json!({"safe": safe, "readable": false, "words": row.words, "placed_by_orbit": by}),
            );
            return;
        };
        let trigger = match (o.is_trigger, o.trigger_kind) {
            (false, _) => Value::Null,
            (true, Some(TriggerKind::StopLoss)) => json!("stop_loss"),
            (true, Some(TriggerKind::TakeProfit)) => json!("take_profit"),
            (true, None) => json!("other_trigger"),
        };
        let mut v = json!({
            "safe": safe,
            "readable": true,
            "coin": o.coin,
            "side": o.side,
            "size": o.size,
            "limit_price": o.limit_price,
            "trigger": trigger,
            "trigger_price": o.trigger_price,
            "reduce_only": o.reduce_only,
            "oid": o.oid,
            "placed_by_orbit": placed(address, o.oid),
        });
        if let Some(p) = parent {
            v["parent_oid"] = json!(p);
        }
        out.push(v);
        for child in &o.children {
            push(out, safe, address, child, o.oid, placed);
        }
    }
    let mut out = vec![];
    for scope in scopes {
        for account in &scope.accounts {
            for row in every_order(account) {
                push(&mut out, &scope.safe, scope.safe_address, row, None, placed);
            }
        }
    }
    out
}

/// One entry per open perp: its stop state, machine-readable, with the plain label. A perp on a
/// HIP-3 venue is judged by the orders on that venue.
pub fn perp_stops(scopes: &[ManagedCore]) -> Vec<Value> {
    let mut out = vec![];
    for scope in scopes {
        for account in &scope.accounts {
            let books = std::iter::once((None, &account.native_perps))
                .chain(account.venues.iter().map(|v| (Some(v), &v.perps)));
            for (venue, perps) in books {
                for p in &perps.positions.rows {
                    if super::hypercore_prices::parts(p.signed_size.trim_start_matches('-'))
                        .is_none_or(|(v, _)| v.is_zero())
                    {
                        continue;
                    }
                    let state = stop_state(
                        &p.coin,
                        &p.signed_size,
                        perps.positions_source,
                        venue.map_or(&account.open_orders, |v| &v.open_orders),
                    );
                    let mut row = json!({
                        "safe": scope.safe,
                        "coin": p.coin,
                        "signed_size": p.signed_size,
                        "stop": state,
                        "stop_words": state.words(),
                        "read_at_ms": perps.positions_observed_at_ms,
                    });
                    if let Some(v) = venue {
                        row["perp_venue"] = json!(v.venue);
                    }
                    out.push(row);
                }
            }
        }
    }
    out
}

/// One open position's margin settings, straight from `clearinghouseState`, for the
/// account-settings rows and the read-back after an action. Display and
/// confirmation only; never a policy input.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PositionBrief {
    pub coin: String,
    pub signed_size: String,
    pub leverage: Option<super::hypercore_account::Leverage>,
    pub margin_used_usd: Option<String>,
    pub notional_usd: Option<String>,
}
pub async fn position_briefs(safe: Address) -> Result<(Vec<PositionBrief>, u64), &'static str> {
    position_briefs_in(safe, "").await
}

/// [`position_briefs`] on one named perp dex (`""` is the default dex). A HIP-3 dex margins
/// separately, so its positions are only in its own `clearinghouseState{dex}`.
pub async fn position_briefs_in(
    safe: Address,
    dex: &str,
) -> Result<(Vec<PositionBrief>, u64), &'static str> {
    let http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(4))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "source_unavailable")?;
    let address = format!("{safe:#x}");
    let body = if dex.is_empty() {
        json!({"type":"clearinghouseState","user":address})
    } else {
        json!({"type":"clearinghouseState","user":address,"dex":dex})
    };
    let seen = query_body(&http, &info_url(), body).await.map_err(|r| {
        if r.status == Some(429) {
            "busy"
        } else {
            "source_unavailable"
        }
    })?;
    let account = AccountIdentity::configured(&address, AccountKind::Master)
        .map_err(|_| "invalid_safe_identity")?;
    let parsed = parse_account(
        account,
        None,
        None,
        Some(&Observation {
            queried_account: &address,
            observed_at_ms: seen.at,
            body: &seen.body,
        }),
        now(),
        60_000,
    );
    if parsed.native_perps.positions.provenance.is_none() {
        return Err("source_unavailable");
    }
    Ok((
        parsed
            .native_perps
            .positions
            .rows
            .into_iter()
            .map(|p| PositionBrief {
                coin: p.coin,
                signed_size: p.signed_size,
                leverage: p.leverage,
                margin_used_usd: p.margin_used_usd,
                notional_usd: p.notional_usd,
            })
            .collect(),
        seen.at,
    ))
}
/// The perp universe: coin → (asset index, exchange max leverage) from the
/// Info `meta` universe order. Used to name markets and to bound leverage
/// inputs; the precompile remains the source for displayed max leverage.
pub async fn perp_universe() -> Result<BTreeMap<String, (u32, u64)>, &'static str> {
    let http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(4))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "source_unavailable")?;
    let seen = query_body(&http, &info_url(), json!({"type":"meta"}))
        .await
        .map_err(|r| {
            if r.status == Some(429) {
                "busy"
            } else {
                "source_unavailable"
            }
        })?;
    let Some(universe) = seen.body["universe"].as_array() else {
        return Err("meta_malformed");
    };
    let mut out = BTreeMap::new();
    let mut duplicates = BTreeSet::new();
    for (index, market) in universe.iter().enumerate().take(4096) {
        let Some(name) = market["name"]
            .as_str()
            .filter(|n| !n.is_empty() && n.len() <= 64)
        else {
            continue;
        };
        let max = market["maxLeverage"].as_u64().unwrap_or(0);
        if out.insert(name.to_owned(), (index as u32, max)).is_some() {
            duplicates.insert(name.to_owned());
        }
    }
    for name in duplicates {
        out.remove(&name);
    }
    Ok(out)
}
/// The account's current margin setting on one market, whether or not a
/// position is open (`activeAssetData`).
pub async fn active_asset_leverage(
    safe: Address,
    coin: &str,
) -> Result<Option<super::hypercore_account::Leverage>, &'static str> {
    let http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(4))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "source_unavailable")?;
    let seen = query_body(
        &http,
        &info_url(),
        json!({"type":"activeAssetData","user":format!("{safe:#x}"),"coin":coin}),
    )
    .await
    .map_err(|r| {
        if r.status == Some(429) {
            "busy"
        } else {
            "source_unavailable"
        }
    })?;
    Ok(
        match (
            seen.body["leverage"]["type"].as_str(),
            seen.body["leverage"]["value"].as_u64(),
        ) {
            (Some("cross"), Some(v)) if v > 0 => Some(super::hypercore_account::Leverage {
                kind: "cross",
                value: v,
            }),
            (Some("isolated"), Some(v)) if v > 0 => Some(super::hypercore_account::Leverage {
                kind: "isolated",
                value: v,
            }),
            _ => None,
        },
    )
}

/// Chat money text: cents, half-up, thousands grouped, ASCII sign.
pub fn usd_text(value: &crate::portfolio::Signed) -> String {
    use alloy::primitives::U256;
    let unit = U256::from(10u64).pow(U256::from(18));
    let cents = (value.abs() * U256::from(100) + unit / U256::from(2)) / unit;
    let whole = (cents / U256::from(100)).to_string();
    let frac = (cents % U256::from(100)).to_string();
    let mut grouped = String::new();
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(c);
    }
    format!(
        "{}${grouped}.{frac:0>2}",
        if value.is_negative() && !cents.is_zero() {
            "-"
        } else {
            ""
        }
    )
}

/// Base units (18 decimals) as a decimal string, trailing zeros trimmed.
pub fn units_18(value: alloy::primitives::U256) -> String {
    let raw = format!("{value:0>19}");
    let (whole, frac) = raw.split_at(raw.len() - 18);
    let frac = frac.trim_end_matches('0');
    if frac.is_empty() {
        whole.to_owned()
    } else {
        format!("{whole}.{frac}")
    }
}
fn hype_row_total(rows: &Value) -> Option<String> {
    rows.as_array()?.iter().find_map(|row| {
        (row["coin"] == "HYPE" && row["token"] == 150)
            .then(|| row["total"].as_str())?
            .filter(|t| {
                !t.is_empty()
                    && t.len() <= 64
                    && t.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                    && t.matches('.').count() <= 1
            })
            .map(str::to_owned)
    })
}
/// The HYPE total (Core token 150) from a spotClearinghouseState body's
/// `balances`.
pub fn hype_total_units(body: &Value) -> Option<String> {
    hype_row_total(&body["balances"])
}
/// Where a contract's HYPE sits on Core. The forwarder's live answer carries it
/// under `evmEscrows` with empty `balances`; `balances` stays the secondary source.
/// Says which one answered.
pub fn escrowed_hype_units(body: &Value) -> Option<(String, &'static str)> {
    hype_row_total(&body["evmEscrows"])
        .map(|u| (u, "evmEscrows"))
        .or_else(|| hype_total_units(body).map(|u| (u, "balances")))
}
/// The Safe's own Core HYPE (token 150) right now; a balances list without
/// a HYPE row reads as zero, an unreadable answer as `None`.
pub async fn safe_core_hype_units(safe: Address) -> Option<(String, u64)> {
    let http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(3))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .ok()?;
    let seen = query(
        &http,
        &info_url(),
        "spotClearinghouseState",
        &format!("{safe:#x}"),
    )
    .await
    .ok()?;
    let units = hype_total_units(&seen.body)
        .or_else(|| seen.body["balances"].as_array().map(|_| "0".to_owned()))?;
    Some((units, seen.at))
}
/// The Safe's Core spot USDC (token 0) and HYPE (token 150) now; a balances list
/// without a row reads as zero, an unreadable answer as `None`.
pub async fn safe_core_spot(safe: Address) -> Option<(String, String, u64)> {
    safe_core_spot_and_escrow(safe).await.map(|(spot, _)| spot)
}

/// [`safe_core_spot`] plus the HYPE still on its way from HyperEVM to Core (`evmEscrows`, A3),
/// from the same answer. The escrow is `Some("0")` when the answer has none, `None` when it
/// carries an escrow list Orbit cannot read.
pub async fn safe_core_spot_and_escrow(
    safe: Address,
) -> Option<((String, String, u64), Option<String>)> {
    let http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(3))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .ok()?;
    let seen = query(
        &http,
        &info_url(),
        "spotClearinghouseState",
        &format!("{safe:#x}"),
    )
    .await
    .ok()?;
    let spot = core_spot_from_body(&seen.body, seen.at)?;
    Some((spot, escrowed_hype_in_transit(&seen.body)))
}

/// A3: the HYPE in a spotClearinghouseState answer's `evmEscrows`. No list (or no HYPE row in
/// it) is zero; a list that is not an array, or a HYPE row whose amount does not read, is `None`.
pub fn escrowed_hype_in_transit(body: &Value) -> Option<String> {
    let rows = &body["evmEscrows"];
    if rows.is_null() {
        return Some("0".to_owned());
    }
    let list = rows.as_array()?;
    let has_row = list
        .iter()
        .any(|row| row["coin"] == "HYPE" && row["token"] == 150);
    if !has_row {
        return Some("0".to_owned());
    }
    hype_row_total(rows)
}

fn core_spot_from_body(body: &Value, at: u64) -> Option<(String, String, u64)> {
    let rows = body["balances"].as_array()?;
    let total = |token: u64, coin: &str| -> Option<String> {
        rows.iter()
            .find(|row| row["token"] == token && row["coin"] == coin)
            .map(|row| row["total"].as_str().map(str::to_owned))
            .unwrap_or_else(|| Some("0".to_owned()))
            .filter(|t| {
                !t.is_empty() && t.len() <= 64 && t.bytes().all(|b| b.is_ascii_digit() || b == b'.')
            })
    };
    Some((total(0, "USDC")?, total(150, "HYPE")?, at))
}
/// Whether this address holds anything on Hyperliquid, in its spot or its perp account. `None`
/// when an answer is missing or can't be read, and nothing was found in the other.
pub async fn holds(user: Address) -> Option<bool> {
    let http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(3))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .ok()?;
    let (url, user) = (info_url(), format!("{user:#x}"));
    let (spot, perp) = futures::join!(
        query(&http, &url, "spotClearinghouseState", &user),
        query(&http, &url, "clearinghouseState", &user),
    );
    holds_from(
        spot.ok().as_ref().map(|s| &s.body),
        perp.ok().as_ref().map(|p| &p.body),
    )
}

fn holds_from(spot: Option<&Value>, perp: Option<&Value>) -> Option<bool> {
    let zero = |v: &Value| v.as_str().filter(|t| !t.is_empty()).map(is_zero_units);
    let spot = spot.and_then(|body| {
        let zeros: Option<Vec<bool>> = body["balances"]
            .as_array()?
            .iter()
            .map(|row| zero(&row["total"]))
            .collect();
        let on_its_way = escrowed_hype_in_transit(body)?;
        Some(zeros?.contains(&false) || !is_zero_units(&on_its_way))
    });
    let perp = perp.and_then(|body| {
        let open = !body["assetPositions"].as_array()?.is_empty();
        Some(open || !zero(&body["marginSummary"]["accountValue"])?)
    });
    match (spot, perp) {
        (Some(true), _) | (_, Some(true)) => Some(true),
        (Some(false), Some(false)) => Some(false),
        _ => None,
    }
}
/// Whether this Safe's Core account has ever sent a transfer out (full ledger
/// history, `startTime` 0). `None` when the ledger could not be read; the caller
/// then holds back the activation fee (fail closed).
pub async fn safe_core_sent_before(safe: Address) -> Option<bool> {
    let http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(3))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .ok()?;
    let seen = query_body(
        &http,
        &info_url(),
        json!({"type":"userNonFundingLedgerUpdates","user":format!("{safe:#x}"),"startTime":0}),
    )
    .await
    .ok()?;
    super::hypercore_transfers::outbound_send_seen(safe, &seen.body)
}
/// HYPE's spot mark in USDC (spot token 150, verified by name), to price Core gas
/// in USDC. `None` when unreadable; never a default.
pub async fn hype_mark_usdc() -> Option<String> {
    let http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(3))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .ok()?;
    let seen = query_body(&http, &info_url(), json!({"type":"spotMetaAndAssetCtxs"}))
        .await
        .ok()?;
    let prices = super::hypercore_prices::SpotPrices::parse(Some(&seen.body), seen.at, now());
    prices.usdc_mark(150, "HYPE").map(str::to_owned)
}
/// The perp account's withdrawable USDC and account value from `clearinghouseState`,
/// as validated decimal strings, for the class-transfer preflight. `None` when
/// unreadable; never zero by default.
pub async fn safe_core_perp(safe: Address) -> Option<(String, String, u64)> {
    let http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(3))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .ok()?;
    let seen = query(
        &http,
        &info_url(),
        "clearinghouseState",
        &format!("{safe:#x}"),
    )
    .await
    .ok()?;
    let valid = |v: &Value| -> Option<String> {
        v.as_str()
            .filter(|t| {
                !t.is_empty() && t.len() <= 64 && t.bytes().all(|b| b.is_ascii_digit() || b == b'.')
            })
            .map(str::to_owned)
    };
    Some((
        valid(&seen.body["withdrawable"])?,
        valid(&seen.body["marginSummary"]["accountValue"])?,
        seen.at,
    ))
}
/// Decimal-string comparison without floats: `a > b` for validated units.
pub fn units_gt(a: &str, b: &str) -> bool {
    fn split(s: &str) -> (String, String) {
        let (w, f) = s.split_once('.').unwrap_or((s, ""));
        (
            w.trim_start_matches('0').to_owned(),
            f.trim_end_matches('0').to_owned(),
        )
    }
    let (aw, af) = split(a);
    let (bw, bf) = split(b);
    if aw.len() != bw.len() {
        return aw.len() > bw.len();
    }
    if aw != bw {
        return aw > bw;
    }
    let width = af.len().max(bf.len());
    format!("{af:0<width$}") > format!("{bf:0<width$}")
}
/// `observed` pairs with `scope.forwarders` by position.
pub fn forwarder_escrow(
    scope: &EscrowScope,
    observed: &[Option<(&Value, u64)>],
) -> ForwarderEscrow {
    let forwarders: Vec<ForwarderBalance> = scope
        .forwarders
        .iter()
        .enumerate()
        .map(|(i, forwarder)| {
            let seen = observed.get(i).copied().flatten();
            let live = seen.and_then(|(body, _)| escrowed_hype_units(body));
            ForwarderBalance {
                forwarder: *forwarder,
                core_hype_units: live.as_ref().map(|(u, _)| u.clone()),
                source: live.as_ref().map(|(_, s)| *s),
                observed_at_ms: seen.map(|(_, at)| at),
            }
        })
        .collect();
    let first = forwarders.first();
    let live = first.and_then(|f| f.core_hype_units.clone());
    ForwarderEscrow {
        forwarder: scope.forwarders.first().copied().unwrap_or(Address::ZERO),
        attributed_units: units_18(scope.attributed_base_units),
        harvest_count: scope.harvest_count,
        forwarder_core_hype_units: live.clone(),
        forwarder_balance_source: first.and_then(|f| f.source),
        observed_at_ms: first.and_then(|f| f.observed_at_ms),
        forwarders,
        status: if live.is_some() {
            "observed"
        } else {
            "forwarder_balance_unavailable"
        },
        note: ESCROW_NOTE,
    }
}
#[derive(Serialize)]
pub struct ManagedCore {
    #[serde(skip)]
    price_source: Option<super::hypercore_prices::SpotPrices>,
    pub safe: String,
    pub safe_address: Address,
    pub chain_id: u64,
    pub source: &'static str,
    pub ownership_basis: &'static str,
    pub accounts: Vec<CoreSnapshot>,
    pub transfer_observations: Vec<super::hypercore_transfers::TransferObservations>,
    /// Present only when this Safe's root routes gas to HyperCore.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub forwarder_escrow: Option<ForwarderEscrow>,
    pub issues: Vec<&'static str>,
    /// The same link and quote issues, each named by its Core token.
    pub token_issues: Vec<super::hypercore_evm::TokenIssue>,
}
struct Observed {
    body: Value,
    at: u64,
}
/// Why one Info query produced no body: the HTTP status when there was one,
/// and the retry hint Hyperliquid attached to a 429, as an absolute time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Refusal {
    status: Option<u16>,
    retry_after_ms: Option<u64>,
    /// The body was over `MAX_BODY`; the same request is over it again.
    too_large: bool,
}
/// The oversize refusal `query_once` returns, named.
const TOO_LARGE: Refusal = Refusal {
    status: None,
    retry_after_ms: None,
    too_large: true,
};
type Fetched = Result<Observed, Refusal>;
pub(crate) fn now() -> u64 {
    u64::try_from(chrono::Utc::now().timestamp_millis()).unwrap_or(0)
}
async fn query(http: &reqwest::Client, endpoint: &str, kind: &str, user: &str) -> Fetched {
    query_body(http, endpoint, json!({"type":kind,"user":user})).await
}
async fn ledger(
    http: &reqwest::Client,
    endpoint: &str,
    user: Address,
    end: u64,
) -> super::hypercore_transfers::TransferObservations {
    match query_bytes(http, endpoint, json!({"type":"userNonFundingLedgerUpdates","user":user,"startTime":end.saturating_sub(super::hypercore_transfers::WINDOW_MS),"endTime":end})).await {
        Ok((bytes, at)) => super::hypercore_transfers::parse_bytes(user, end, at, &bytes),
        Err(_) => super::hypercore_transfers::TransferObservations::unavailable(user, end),
    }
}
/// Why a public Info read gave no body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InfoFailure {
    /// The HTTP status when there was one (429: Hyperliquid asked for less
    /// traffic), else none (no answer, or an unreadable one).
    Refused(Option<u16>),
    /// The body was over the size bound every Info read has; asking the
    /// same thing again gets the same body.
    TooLarge,
}
/// One public Info read for the perp market-data tool, with the same retry rules
/// and size bound as every other read here.
pub(crate) async fn public_info(
    http: &reqwest::Client,
    endpoint: &str,
    body: Value,
) -> Result<(Value, u64), InfoFailure> {
    query_body(http, endpoint, body)
        .await
        .map(|o| (o.body, o.at))
        .map_err(|r| {
            if r.too_large {
                InfoFailure::TooLarge
            } else {
                InfoFailure::Refused(r.status)
            }
        })
}
async fn query_body(http: &reqwest::Client, endpoint: &str, body: Value) -> Fetched {
    let (bytes, at) = query_bytes(http, endpoint, body).await?;
    Ok(Observed {
        body: serde_json::from_slice(&bytes).map_err(|_| Refusal::default())?,
        at,
    })
}
/// One read is not evidence of an empty account: a reset connection or a 502 from
/// the edge must not collapse into the same `Refusal` as a real answer.
///
/// Three attempts, reads only, and only for failures a second attempt could change:
/// a transport error or a 5xx. A 4xx is the request being wrong, and a 429 is the
/// server asking for less traffic (its `retry_after_ms` reaches the caller's
/// cooldown intact). Bounded at 450 ms of extra waiting so a dead endpoint still
/// answers inside the caller's budget.
const READ_ATTEMPTS: usize = 3;
const READ_BACKOFF_MS: [u64; 2] = [150, 300];

async fn query_bytes(
    http: &reqwest::Client,
    endpoint: &str,
    body: Value,
) -> Result<(Vec<u8>, u64), Refusal> {
    let mut last = Refusal::default();
    for attempt in 0..READ_ATTEMPTS {
        match query_once(http, endpoint, body.clone()).await {
            Ok(v) => return Ok(v),
            Err((refusal, retryable)) => {
                if !retryable {
                    return Err(refusal);
                }
                last = refusal;
            }
        }
        if let Some(ms) = READ_BACKOFF_MS.get(attempt) {
            tokio::time::sleep(std::time::Duration::from_millis(*ms)).await;
        }
    }
    Err(last)
}

/// The `bool` is whether a second attempt could change the answer: `false` for a
/// deterministic failure (an oversized body is oversized every time), which returns at once.
async fn query_once(
    http: &reqwest::Client,
    endpoint: &str,
    body: Value,
) -> Result<(Vec<u8>, u64), (Refusal, bool)> {
    let mut response = http
        .post(endpoint)
        .json(&body)
        .send()
        .await
        .map_err(|_| (Refusal::default(), true))?;
    let status = response.status();
    if !status.is_success() {
        let retry_after_ms = (status.as_u16() == 429)
            .then(|| {
                response
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.trim().parse::<u64>().ok())
                    .filter(|s| *s <= 86_400)
                    .map(|s| now() + s * 1000)
            })
            .flatten();
        return Err((
            Refusal {
                status: Some(status.as_u16()),
                retry_after_ms,
                too_large: false,
            },
            status.is_server_error(),
        ));
    }
    if response
        .content_length()
        .is_some_and(|n| n > MAX_BODY as u64)
    {
        return Err((TOO_LARGE, false));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| (Refusal::default(), true))?
    {
        if bytes.len() + chunk.len() > MAX_BODY {
            return Err((TOO_LARGE, false));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok((bytes, now()))
}
fn observation<'a>(account: &'a str, value: &'a Fetched) -> Option<Observation<'a>> {
    value.as_ref().ok().map(|v| Observation {
        queried_account: account,
        observed_at_ms: v.at,
        body: &v.body,
    })
}
/// The Info perp universe with each market's context mark, so a position row can
/// carry its mark and its perp index. Joined by array position (the documented
/// universe order) and confirmed by coin name when the precompile is read; never
/// by a metadata file.
struct PerpMark {
    index: u64,
    mark: Option<String>,
}
fn perp_marks(body: Option<&Value>) -> BTreeMap<String, PerpMark> {
    let mut out = BTreeMap::new();
    let Some(body) = body else {
        return out;
    };
    let Some(universe) = body[0]["universe"].as_array() else {
        return out;
    };
    let contexts = body[1].as_array();
    let mut duplicates = BTreeSet::new();
    for (index, market) in universe.iter().enumerate().take(4096) {
        let Some(name) = market["name"]
            .as_str()
            .filter(|n| !n.is_empty() && n.len() <= 64)
        else {
            continue;
        };
        let mark = contexts
            .and_then(|c| c.get(index))
            .and_then(|c| c["markPx"].as_str())
            .filter(|m| super::hypercore_prices::parts(m).is_some_and(|(v, _)| !v.is_zero()))
            .map(str::to_owned);
        if out
            .insert(
                name.to_owned(),
                PerpMark {
                    index: index as u64,
                    mark,
                },
            )
            .is_some()
        {
            duplicates.insert(name.to_owned());
        }
    }
    for name in duplicates {
        out.remove(&name);
    }
    out
}
fn apply_perp_marks(perps: &mut PerpAccount, marks: &BTreeMap<String, PerpMark>) {
    for row in &mut perps.positions.rows {
        if let Some(mark) = marks.get(&row.coin) {
            row.mark_price_usd = mark.mark.clone();
            row.perp_index = Some(mark.index);
        }
    }
}
/// Account leverage (gross notional ÷ equity, two decimals; absent when the equity
/// is not positive) and cumulative funding across the open positions, both from the
/// same Info observation as the rows. Display only: not the `max_perp_leverage` cap
/// evaluation, which uses the pinned-block precompile reads in
/// `pipeline::core_perp`; never wire this figure into policy.
pub(super) fn derive_account_figures(perps: &mut PerpAccount) {
    use crate::portfolio::Signed;
    use alloy::primitives::U256;
    perps.account_leverage = None;
    perps.funding_paid_usd = None;
    if !perps.positions.rows.is_empty() {
        let funding: Option<Vec<Signed>> = perps
            .positions
            .rows
            .iter()
            .map(|p| {
                p.funding_paid_usd
                    .as_deref()
                    .and_then(|f| Signed::parse_humanized(f, 18).ok())
            })
            .collect();
        perps.funding_paid_usd = funding.map(|f| Signed::sum(f).humanize(18));
    }
    let equity = perps
        .reported_equity_usd
        .as_deref()
        .and_then(|v| Signed::parse_humanized(v, 18).ok())
        .filter(Signed::is_positive);
    let gross = perps
        .gross_notional_usd
        .as_deref()
        .and_then(|v| Signed::parse_humanized(v, 18).ok());
    if let (Some(equity), Some(gross)) = (equity, gross) {
        let hundredths = gross
            .abs()
            .checked_mul(U256::from(100))
            .map(|n| n / equity.abs());
        if let Some(h) = hundredths.filter(|h| *h < U256::from(1_000_000u64)) {
            let h: u64 = h.to();
            perps.account_leverage = Some(format!("{}.{:02}", h / 100, h % 100));
        }
    }
}
/// The last complete surfaces per account, kept in memory so a 429 or a timeout
/// returns the previous rows marked cached and stale instead of an empty account
/// that reads as flat.
#[derive(Clone, Default)]
pub(super) struct LastGood {
    mode: Option<(AccountMode, Provenance)>,
    spot: Option<Surface<SpotBalance>>,
    quote_usd: Option<super::hypercore_evm::QuoteUsd>,
    perps: Option<PerpAccount>,
    /// Cached the same way as `spot`/`perps`, and substituted independently of them.
    orders: Option<Surface<super::hypercore_account::OpenOrder>>,
    /// Each HIP-3 venue's last complete read, by dex index, substituted per venue.
    venues: BTreeMap<u32, VenueAccount>,
}
fn last_good() -> &'static Mutex<BTreeMap<String, LastGood>> {
    static CACHE: OnceLock<Mutex<BTreeMap<String, LastGood>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(BTreeMap::new()))
}
fn stale(p: &mut Option<Provenance>) {
    if let Some(p) = p {
        p.freshness = Freshness::Stale;
    }
}
/// Substitute cached surfaces for the ones this read could not fetch, then
/// remember the surfaces this read fetched completely. A cached surface is
/// never `complete`, never `fresh`, and says which read it came from.
pub(super) fn reconcile(
    result: &mut ManagedCore,
    cache: &mut BTreeMap<String, LastGood>,
    scope_key: &str,
) {
    for account in &mut result.accounts {
        let key = format!("{scope_key}|{}", account.account.address());
        let entry = cache.entry(key).or_default();
        let unavailable = |issues: &[&'static str], provenance: &Option<Provenance>| {
            provenance.is_none() && issues.contains(&"source_unavailable")
        };
        if unavailable(&account.mode_issues, &account.mode_provenance)
            && let Some((mode, provenance)) = &entry.mode
        {
            account.mode = mode.clone();
            let mut provenance = Some(provenance.clone());
            stale(&mut provenance);
            account.mode_provenance = provenance;
            account.mode_issues = vec!["account_mode_from_last_good_read"];
        }
        if unavailable(&account.spot.issues, &account.spot.provenance)
            && let Some(cached) = &entry.spot
        {
            let mut spot = cached.clone();
            stale(&mut spot.provenance);
            spot.source = "cached";
            spot.complete = false;
            spot.issues = vec!["spot_from_last_good_read"];
            account.spot = spot;
            if account.quote_usd.is_none() {
                account.quote_usd = entry.quote_usd.clone();
            }
        }
        if unavailable(
            &account.native_perps.positions.issues,
            &account.native_perps.positions.provenance,
        ) && let Some(cached) = &entry.perps
        {
            let mut perps = cached.clone();
            stale(&mut perps.positions.provenance);
            perps.positions.source = "cached";
            perps.positions_source = "cached";
            perps.positions.complete = false;
            perps.positions.issues = vec!["perps_from_last_good_read"];
            perps.rate_limited_until_ms = account.native_perps.rate_limited_until_ms;
            account.native_perps = perps;
        }
        if unavailable(&account.open_orders.issues, &account.open_orders.provenance)
            && let Some(cached) = &entry.orders
        {
            let mut orders = cached.clone();
            stale(&mut orders.provenance);
            orders.source = "cached";
            orders.complete = false;
            orders.issues = vec!["open_orders_from_last_good_read"];
            account.open_orders = orders;
        }
        for venue in &mut account.venues {
            if unavailable(
                &venue.perps.positions.issues,
                &venue.perps.positions.provenance,
            ) && let Some(cached) = entry.venues.get(&venue.dex)
            {
                let mut perps = cached.perps.clone();
                stale(&mut perps.positions.provenance);
                perps.positions.source = "cached";
                perps.positions_source = "cached";
                perps.positions.complete = false;
                perps.positions.issues = vec!["perps_from_last_good_read"];
                perps.rate_limited_until_ms = venue.perps.rate_limited_until_ms;
                if venue.venue.is_empty() {
                    venue.venue = cached.venue.clone();
                }
                venue.perps = perps;
            }
        }
        // The mode may have come from the cache above; every cached surface takes today's rule.
        apply_overlap(
            &account.mode,
            &mut account.spot.rows,
            &mut account.native_perps,
        );
        apply_venue_overlap(&account.mode, &mut account.venues);
        if account.mode_provenance.is_some() && account.mode_issues.is_empty() {
            entry.mode = Some((
                account.mode.clone(),
                account.mode_provenance.clone().expect("checked"),
            ));
        }
        if account.spot.source == "fresh" && account.spot.complete {
            entry.spot = Some(account.spot.clone());
            entry.quote_usd = account.quote_usd.clone();
        }
        if account.native_perps.positions.source == "fresh"
            && account.native_perps.positions.complete
            && account.native_perps.reported_equity_usd.is_some()
        {
            entry.perps = Some(account.native_perps.clone());
        }
        if account.open_orders.source == "fresh" && account.open_orders.complete {
            entry.orders = Some(account.open_orders.clone());
        }
        for venue in &account.venues {
            if venue.perps.positions.source == "fresh"
                && venue.perps.positions.complete
                && venue.perps.reported_equity_usd.is_some()
                && !venue.venue.is_empty()
            {
                entry.venues.insert(venue.dex, venue.clone());
            }
        }
    }
}
/// A Safe's HyperCore read that didn't answer within its budget: no accounts read,
/// said as an issue, so the other Safes are reported.
pub fn timed_out(name: &str, safe: Address) -> ManagedCore {
    ManagedCore {
        price_source: None,
        safe: name.to_string(),
        safe_address: safe,
        chain_id: 999,
        source: "hypercore_info",
        ownership_basis: "safe_address",
        accounts: Vec::new(),
        transfer_observations: Vec::new(),
        forwarder_escrow: None,
        issues: vec![READ_TIMED_OUT],
        token_issues: Vec::new(),
    }
}

/// The issue a timed-out HyperCore read carries.
pub const READ_TIMED_OUT: &str = "read_timed_out";

/// The HIP-3 venues (dex index 1 and up) the installed packages' signed `hyperliquid` block
/// declares for HyperEVM, or why that could not be established (an unreadable package store, two
/// packages declaring different blocks). The default dex is `native_perps`, never listed here.
pub type DeclaredVenues = Result<Vec<u32>, &'static str>;

/// [`DeclaredVenues`] from [`crate::packages::declared_hyperliquid`]'s answer.
pub fn declared_venues(
    block: Result<Option<crate::packages::HyperliquidBlock>, &'static str>,
) -> DeclaredVenues {
    block.map(|b| {
        b.map(|b| b.dex_indices().into_iter().filter(|d| *d != 0).collect())
            .unwrap_or_default()
    })
}

/// The scope issue a [`DeclaredVenues`] error carries: the total may leave out venue money.
pub const VENUES_UNREADABLE: &str = "venues_unreadable";

pub async fn read_safe(
    name: &str,
    safe: Address,
    evm: Option<super::hypercore_evm::EvmScope>,
    escrow: Option<EscrowScope>,
    venues: DeclaredVenues,
) -> ManagedCore {
    let info = info_url();
    let mut result = read_at_in(name, safe, &info, escrow, venues).await;
    if let Some(prices) = result.price_source.take() {
        let pinned = evm
            .as_ref()
            .map(|s| (s.provider.clone(), s.endpoints.clone(), s.state_dir.clone()));
        super::hypercore_evm::enrich(&mut result, evm, &prices).await;
        if let Some((provider, urls, state_dir)) = pinned {
            let ep = super::pinned_call::PinnedEndpoints {
                primary: &provider,
                urls: &urls,
                cooldown_dir: state_dir.as_deref(),
            };
            equity_checks(&mut result, &ep).await;
            max_leverages(&mut result, &provider).await;
        }
    }
    let key = format!("{info}|{safe:#x}");
    match last_good().lock() {
        Ok(mut cache) => reconcile(&mut result, &mut cache, &key),
        Err(poisoned) => reconcile(&mut result, &mut poisoned.into_inner(), &key),
    }
    super::hypercore_holdings::remember(&result, now());
    result
}

alloy::sol! {
    struct PerpAssetInfo { string coin; uint32 marginTableId; uint8 szDecimals; uint8 maxLeverage; bool onlyIsolated; }
}

/// Each open position's exchange maximum leverage from the L1Read precompile at the
/// block the EVM enrichment pinned, accepted only when the precompile names the
/// same coin as the position.
async fn max_leverages(result: &mut ManagedCore, provider: &crate::chain::provider::RootProvider) {
    use alloy::{providers::Provider, sol_types::SolValue};
    for account in &mut result.accounts {
        let Some(block) = account.quote_usd.as_ref().map(|q| q.block) else {
            continue;
        };
        for row in account.native_perps.positions.rows.iter_mut().take(32) {
            let Some(index) = row.perp_index.and_then(|i| u32::try_from(i).ok()) else {
                continue;
            };
            let call = provider
                .call(
                    alloy::rpc::types::TransactionRequest::default()
                        .to(alloy::primitives::address!(
                            "000000000000000000000000000000000000080a"
                        ))
                        .input(alloy::primitives::Bytes::from(index.abi_encode()).into()),
                )
                .block(block.into());
            let Ok(Ok(bytes)) = tokio::time::timeout(std::time::Duration::from_secs(4), call).await
            else {
                continue;
            };
            if let Ok(info) = PerpAssetInfo::abi_decode(&bytes)
                && info.coin == row.coin
                && info.maxLeverage > 0
            {
                row.max_leverage = Some(u64::from(info.maxLeverage));
            }
        }
    }
}

/// The check's status and, when it could not decide, why.
pub(crate) fn equity_status(agrees: Option<bool>) -> (&'static str, Option<&'static str>) {
    match agrees {
        Some(true) => ("agrees", None),
        Some(false) => ("disagrees", None),
        None => ("unavailable", Some("equity_unparsable")),
    }
}
/// Info's equity against the margin precompile at the block the EVM enrichment
/// pinned (the quote block). Disagreement beyond one cent is a finding on the row,
/// never a substituted number.
async fn equity_checks(result: &mut ManagedCore, ep: &super::pinned_call::PinnedEndpoints<'_>) {
    use crate::portfolio::Signed;
    for account in &mut result.accounts {
        let Some(block) = account.quote_usd.as_ref().map(|q| q.block) else {
            account.native_perps.equity_check = Some(super::hypercore_account::EquityCheck {
                status: "unavailable",
                precompile_usd: None,
                block: None,
                reason: Some("quote_unavailable"),
            });
            continue;
        };
        let Ok(address) = account.account.address().parse::<Address>() else {
            continue;
        };
        let check = match super::hypercore_margin::read_at(ep, address, 0, block).await {
            Ok(margin) => {
                let precompile = margin.amounts.account_value;
                let precompile_usd = format!(
                    "{}{}",
                    if precompile < 0 { "-" } else { "" },
                    units_6(precompile.unsigned_abs())
                );
                let agrees = account
                    .native_perps
                    .reported_equity_usd
                    .as_deref()
                    .and_then(|v| Signed::parse_humanized(v, 18).ok())
                    .zip(Signed::parse_humanized(&precompile_usd, 18).ok())
                    .map(|(info, pre)| {
                        let diff = Signed::sum([
                            info,
                            Signed::with_is_debt(pre.abs(), !pre.is_negative()),
                        ]);
                        diff.abs() <= alloy::primitives::U256::from(10_000_000_000_000_000u128)
                    });
                let (status, reason) = equity_status(agrees);
                super::hypercore_account::EquityCheck {
                    status,
                    precompile_usd: Some(precompile_usd),
                    block: Some(margin.evm_block),
                    reason,
                }
            }
            Err(_) => super::hypercore_account::EquityCheck {
                status: "unavailable",
                precompile_usd: None,
                block: Some(block),
                reason: Some("precompile_read_failed"),
            },
        };
        account.native_perps.equity_check = Some(check);
    }
}

/// Six-decimal USDC base units as a decimal string, trailing zeros trimmed.
pub fn units_6(value: u64) -> String {
    let raw = format!("{value:0>7}");
    let (whole, frac) = raw.split_at(raw.len() - 6);
    let frac = frac.trim_end_matches('0');
    if frac.is_empty() {
        whole.to_owned()
    } else {
        format!("{whole}.{frac}")
    }
}
/// Info answers `subAccounts` with a literal `null` for an account that has none:
/// an answer ("no subaccounts"), not a failed read. Only a body that is neither a
/// list nor null stays `subaccounts_unavailable`; transport errors are the `Err`
/// arm of the caller.
fn subaccount_rows(body: &Value) -> Option<&[Value]> {
    match body {
        Value::Null => Some(&[]),
        Value::Array(rows) => Some(rows.as_slice()),
        _ => None,
    }
}
/// [`read_at_in`] with no HIP-3 venue declared.
#[cfg(test)]
async fn read_at(
    name: &str,
    safe: Address,
    endpoint: &str,
    escrow: Option<EscrowScope>,
) -> ManagedCore {
    read_at_in(name, safe, endpoint, escrow, Ok(vec![])).await
}

/// How long the exchange's venue names (`perpDexs`) are reused. A listed venue keeps its index
/// and name; the window only bounds how long a newly declared index waits for its first read.
const VENUE_NAMES_TTL_MS: u64 = 3_600_000;

/// The exchange's venue names by dex index from a `perpDexs` answer (index 0, the default dex, is
/// `null`). A row whose name fails `check_dex_name` is `None`. Pure.
fn venue_name_list(body: &Value) -> Option<Vec<Option<String>>> {
    let rows = body
        .as_array()
        .filter(|r| !r.is_empty() && r.len() <= 256 && r[0].is_null())?;
    Some(
        rows.iter()
            .map(|r| {
                r["name"]
                    .as_str()
                    .filter(|n| !n.is_empty() && crate::perp_markets::check_dex_name(n).is_ok())
                    .map(str::to_owned)
            })
            .collect(),
    )
}

fn venue_names_cache() -> &'static Mutex<BTreeMap<String, (u64, Vec<Option<String>>)>> {
    static CACHE: OnceLock<Mutex<BTreeMap<String, (u64, Vec<Option<String>>)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// The exchange's name for each declared venue: from the in-memory list while it is under
/// [`VENUE_NAMES_TTL_MS`] old and names every declared venue, else one `perpDexs` read. A failed
/// read falls back to the last list held. A venue with no name is left out (read as unavailable).
async fn venue_names(
    http: &reqwest::Client,
    endpoint: &str,
    dexes: &[u32],
) -> BTreeMap<u32, String> {
    let pick = |list: &[Option<String>]| -> BTreeMap<u32, String> {
        dexes
            .iter()
            .filter_map(|d| Some((*d, list.get(*d as usize)?.clone()?)))
            .collect()
    };
    let held = venue_names_cache()
        .lock()
        .ok()
        .and_then(|c| c.get(endpoint).cloned());
    if let Some((at, list)) = &held
        && now().saturating_sub(*at) < VENUE_NAMES_TTL_MS
        && pick(list).len() == dexes.len()
    {
        return pick(list);
    }
    match query_body(http, endpoint, json!({"type":"perpDexs"}))
        .await
        .ok()
        .and_then(|o| venue_name_list(&o.body))
    {
        Some(list) => {
            let names = pick(&list);
            if let Ok(mut c) = venue_names_cache().lock() {
                c.insert(endpoint.to_owned(), (now(), list));
            }
            names
        }
        None => held.map(|(_, list)| pick(&list)).unwrap_or_default(),
    }
}

/// Each declared venue's perp account from its `clearinghouseState{dex}` answer (`None` for a
/// venue with no name or no answer), in the same shape as `native_perps`, then the mode's
/// counting rule. Pure over the answers.
fn venue_accounts(
    account: &AccountIdentity,
    mode: &AccountMode,
    dexes: &[u32],
    names: &BTreeMap<u32, String>,
    answers: &BTreeMap<u32, &Fetched>,
    now_ms: u64,
) -> Vec<VenueAccount> {
    let mut out: Vec<VenueAccount> = dexes
        .iter()
        .map(|dex| {
            let fetched = answers.get(dex).copied();
            let observed = fetched.and_then(|f| observation(account.address(), f));
            let mut perps = parse_perps(account, observed.as_ref(), now_ms, 60_000);
            perps.rate_limited_until_ms = fetched
                .and_then(|f| f.as_ref().err())
                .and_then(|r| r.retry_after_ms);
            if !names.contains_key(dex) {
                perps.positions.issues.push("venue_name_unavailable");
            }
            derive_account_figures(&mut perps);
            VenueAccount {
                venue: names.get(dex).cloned().unwrap_or_default(),
                dex: *dex,
                perps,
                open_orders: super::hypercore_account::orders_not_read(),
            }
        })
        .collect();
    apply_venue_overlap(mode, &mut out);
    out
}

/// How long the venues' orders may take together, so that they never cost the caller the figures
/// read before them.
const VENUE_ORDERS_WITHIN: std::time::Duration = std::time::Duration::from_secs(3);

/// The orders of each venue that holds a position, one request per such venue: they rest on the
/// venue's own dex. What isn't read stays unread.
async fn read_venue_orders(
    http: &reqwest::Client,
    endpoint: &str,
    address: &str,
    account: &mut CoreSnapshot,
) {
    let in_use: Vec<(usize, String)> = account
        .venues
        .iter()
        .enumerate()
        .filter(|(_, v)| !v.venue.is_empty() && !v.perps.positions.rows.is_empty())
        .map(|(i, v)| (i, v.venue.clone()))
        .collect();
    let reads = futures::future::join_all(in_use.iter().map(|(_, venue)| {
        let body = json!({"type":"frontendOpenOrders","user":address,"dex":venue});
        query_body(http, endpoint, body)
    }));
    let Ok(answers) = tokio::time::timeout(VENUE_ORDERS_WITHIN, reads).await else {
        return;
    };
    for ((i, _), fetched) in in_use.iter().zip(&answers) {
        account.venues[*i].open_orders = super::hypercore_account::venue_orders(
            &account.account,
            observation(address, fetched).as_ref(),
            now(),
            60_000,
        );
    }
}

async fn read_at_in(
    name: &str,
    safe: Address,
    endpoint: &str,
    escrow: Option<EscrowScope>,
    venues: DeclaredVenues,
) -> ManagedCore {
    let mut result = ManagedCore {
        price_source: None,
        safe: name.into(),
        safe_address: safe,
        chain_id: 999,
        source: info_default(),
        ownership_basis: "configured_safe_corewriter_account_and_verified_subaccount_master",
        accounts: vec![],
        transfer_observations: vec![],
        forwarder_escrow: None,
        issues: vec![],
        token_issues: vec![],
    };
    let address = format!("{safe:#x}");
    let Ok(account) = AccountIdentity::configured(&address, AccountKind::Master) else {
        result.issues.push("invalid_safe_identity");
        return result;
    };
    let Ok(http) = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(3))
        .redirect(reqwest::redirect::Policy::none())
        .build()
    else {
        result.issues.push("source_unavailable");
        return result;
    };
    let end = now();
    let forwarders: Vec<String> = escrow
        .as_ref()
        .map(|e| e.forwarders.iter().map(|f| format!("{f:#x}")).collect())
        .unwrap_or_default();
    // HIP-3 venues: their names (held in memory, so usually no read), then one
    // `clearinghouseState{dex}` per declared venue alongside the reads below. None declared: no
    // read at all, as before.
    let dexes = venues.unwrap_or_else(|_| {
        result.issues.push(VENUES_UNREADABLE);
        vec![]
    });
    let names = if dexes.is_empty() {
        BTreeMap::new()
    } else {
        venue_names(&http, endpoint, &dexes).await
    };
    let (mode, spot, perps, sub, transfers, prices, perp_meta, forwarder_spot, venue_reads) = tokio::join!(
        query(&http, endpoint, "userAbstraction", &address),
        query(&http, endpoint, "spotClearinghouseState", &address),
        query(&http, endpoint, "clearinghouseState", &address),
        query(&http, endpoint, "subAccounts", &address),
        ledger(&http, endpoint, safe, end),
        query_body(&http, endpoint, json!({"type":"spotMetaAndAssetCtxs"})),
        query_body(&http, endpoint, json!({"type":"metaAndAssetCtxs"})),
        futures::future::join_all(forwarders.iter().map(|user| query(
            &http,
            endpoint,
            "spotClearinghouseState",
            user
        )),),
        futures::future::join_all(names.iter().map(|(dex, venue)| {
            let http = &http;
            let address = &address;
            async move {
                (
                    *dex,
                    query_body(
                        http,
                        endpoint,
                        json!({"type":"clearinghouseState","user":address,"dex":venue}),
                    )
                    .await,
                )
            }
        }))
    );
    if let Some(scope) = &escrow {
        let seen: Vec<Option<(&Value, u64)>> = forwarder_spot
            .iter()
            .map(|o| o.as_ref().ok().map(|o| (&o.body, o.at)))
            .collect();
        result.forwarder_escrow = Some(forwarder_escrow(scope, &seen));
    }
    result.transfer_observations.push(transfers);
    let marks = perp_marks(perp_meta.as_ref().ok().map(|p| &p.body));
    let mut master = parse_account(
        account,
        observation(&address, &mode).as_ref(),
        observation(&address, &spot).as_ref(),
        observation(&address, &perps).as_ref(),
        now(),
        60_000,
    );
    master.native_perps.rate_limited_until_ms = [spot.as_ref().err(), perps.as_ref().err()]
        .into_iter()
        .flatten()
        .filter_map(|r| r.retry_after_ms)
        .max();
    apply_perp_marks(&mut master.native_perps, &marks);
    derive_account_figures(&mut master.native_perps);
    let answers: BTreeMap<u32, &Fetched> = venue_reads.iter().map(|(d, f)| (*d, f)).collect();
    master.venues = venue_accounts(
        &master.account,
        &master.mode,
        &dexes,
        &names,
        &answers,
        now(),
    );
    // Resolves an `@<index>` spot order's base/quote names. Captured now, before
    // `prices` below is shadowed by the parsed `SpotPrices` it feeds.
    let spot_meta_body = prices.as_ref().ok().map(|p| &p.body);
    // Fetched only after every value read above has landed in
    // `mode`/`spot`/`perps`, so this extra call never shares a rate-limit budget with
    // the figures NAV depends on, and its own failure is isolated to `open_orders`
    // alone. `reconcile` (via `read_safe`) substitutes the last-good orders on a failure.
    //
    // Skipped outright when the value reads above already show trouble (a 429 retry
    // hint, or spot/perps unavailable): firing it anyway would spend more of the same
    // budget when it is tightest.
    let skip_orders = master.native_perps.rate_limited_until_ms.is_some()
        || master.spot.source == "unavailable"
        || master.native_perps.positions.source == "unavailable";
    let orders = if skip_orders {
        Err(Refusal::default())
    } else {
        query(&http, endpoint, "frontendOpenOrders", &address).await
    };
    // Seeds the subaccount loop below, so a master 429 (the retry hint on the value
    // reads above, or the master's own orders read coming back 429) stops every
    // subaccount's orders read too. Read before `master` moves into `result.accounts`.
    let master_rate_limited = master.native_perps.rate_limited_until_ms.is_some()
        || matches!(&orders, Err(r) if r.status == Some(429));
    master.open_orders = super::hypercore_account::open_orders_surface(
        &master.account,
        observation(&address, &orders).as_ref(),
        now(),
        60_000,
        spot_meta_body,
    );
    if !skip_orders && !master_rate_limited {
        read_venue_orders(&http, endpoint, &address, &mut master).await;
    }
    result.accounts.push(master);
    let prices = super::hypercore_prices::SpotPrices::parse(
        prices.as_ref().ok().map(|p| &p.body),
        prices.as_ref().ok().map(|p| p.at).unwrap_or(0),
        now(),
    );
    prices.apply(&mut result.accounts[0]);
    result.price_source = Some(prices);
    let Ok(sub) = sub else {
        result.issues.push("subaccounts_unavailable");
        return result;
    };
    let Some(rows) = subaccount_rows(&sub.body) else {
        result.issues.push("subaccounts_unavailable");
        return result;
    };
    let mut seen = BTreeSet::new();
    seen.insert(safe);
    let mut children = vec![];
    let mut duplicates = BTreeSet::new();
    for row in rows {
        let master = row["master"]
            .as_str()
            .and_then(|s| s.parse::<Address>().ok());
        let child = row["subAccountUser"]
            .as_str()
            .and_then(|s| s.parse::<Address>().ok());
        if master != Some(safe) || child.is_none_or(|a| a.is_zero() || a == safe) {
            result.issues.push("subaccount_relationship_invalid");
            continue;
        }
        if !seen.insert(child.unwrap()) {
            duplicates.insert(child.unwrap());
            result.issues.push("duplicate_subaccount_identity");
            continue;
        }
        children.push((child.unwrap(), row));
    }
    children.retain(|(child, _)| !duplicates.contains(child));
    if children.len() > 8 {
        result.issues.push("subaccount_limit_reached");
        children.truncate(8);
    }
    let snapshots = futures::future::join_all(children.into_iter().map(|(child, row)| {
        let http = &http;
        async move {
            let address = format!("{child:#x}");
            let account = AccountIdentity::configured(&address, AccountKind::Subaccount)
                .expect("validated address");
            let (mode, transfers) = tokio::join!(
                query(http, endpoint, "userAbstraction", &address),
                ledger(http, endpoint, child, end)
            );
            let spot = Observation {
                queried_account: &address,
                observed_at_ms: sub.at,
                body: &row["spotState"],
            };
            let perps = Observation {
                queried_account: &address,
                observed_at_ms: sub.at,
                body: &row["clearinghouseState"],
            };
            (
                parse_account(
                    account,
                    observation(&address, &mode).as_ref(),
                    Some(&spot),
                    Some(&perps),
                    now(),
                    60_000,
                ),
                transfers,
            )
        }
    }))
    .await;
    for (mut account, transfers) in snapshots {
        apply_perp_marks(&mut account.native_perps, &marks);
        derive_account_figures(&mut account.native_perps);
        result
            .price_source
            .as_ref()
            .expect("stored prices")
            .apply(&mut account);
        result.accounts.push(account);
        result.transfer_observations.push(transfers);
    }
    // Subaccount orders too, one query per already-enumerated subaccount, after the
    // concurrent batch above. Strictly sequential so a 429 can be noticed and
    // respected: the first one stops every read after it, and every later account
    // gets an explicit, named reason rather than a bare "unavailable". Seeded from
    // the master's own rate-limit state (captured above).
    let mut stopped_after_rate_limit = master_rate_limited;
    for idx in 1..result.accounts.len() {
        let address = result.accounts[idx].account.address().to_owned();
        let (orders, skipped) = if stopped_after_rate_limit {
            (Err(Refusal::default()), true)
        } else {
            let fetched = query(&http, endpoint, "frontendOpenOrders", &address).await;
            if matches!(&fetched, Err(r) if r.status == Some(429)) {
                stopped_after_rate_limit = true;
            }
            (fetched, false)
        };
        result.accounts[idx].open_orders = super::hypercore_account::open_orders_surface(
            &result.accounts[idx].account,
            observation(&address, &orders).as_ref(),
            now(),
            60_000,
            spot_meta_body,
        );
        if skipped {
            result.accounts[idx]
                .open_orders
                .issues
                .push("orders_not_read_after_rate_limit");
        }
    }
    result.issues.sort_unstable();
    result.issues.dedup();
    result
}

#[cfg(all(test, feature = "write"))]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    /// Escrow is reported from Orbit's own ledger plus the forwarder's live Core
    /// balance, and never enters an account.
    #[test]
    fn forwarder_escrow_reports_attributed_and_live_units_without_joining_the_account() {
        use alloy::primitives::U256;
        assert_eq!(units_18(U256::from(10_000_000_000_000_000u128)), "0.01");
        assert_eq!(units_18(U256::ZERO), "0");
        assert_eq!(units_18(U256::from(1_500_000_000_000_000_000u128)), "1.5");
        let scope = EscrowScope {
            forwarders: vec![Address::repeat_byte(0x9d), Address::repeat_byte(0x9e)],
            attributed_base_units: U256::from(30_000_000_000_000_000u128),
            harvest_count: 3,
        };
        let body = json!({"balances":[{"coin":"USDC","token":0,"total":"1","hold":"0"},{"coin":"HYPE","token":150,"total":"0.0312","hold":"0"}]});
        // The forwarder's live shape: empty balances, the HYPE under evmEscrows; the second forwarder unread.
        let live =
            json!({"balances":[],"evmEscrows":[{"coin":"HYPE","token":150,"total":"0.007"}]});
        let seen = forwarder_escrow(&scope, &[Some((&body, 7)), None]);
        assert_eq!(seen.attributed_units, "0.03");
        assert_eq!(seen.forwarder_core_hype_units.as_deref(), Some("0.0312"));
        assert_eq!(seen.forwarder_balance_source, Some("balances"));
        assert_eq!(seen.forwarders.len(), 2);
        assert!(seen.forwarders[1].core_hype_units.is_none());
        assert_eq!(seen.status, "observed");
        let escrowed = forwarder_escrow(&scope, &[Some((&live, 8)), Some((&live, 8))]);
        assert_eq!(escrowed.forwarder_core_hype_units.as_deref(), Some("0.007"));
        assert_eq!(escrowed.forwarder_balance_source, Some("evmEscrows"));
        assert_eq!(escrowed.forwarders[1].source, Some("evmEscrows"));
        assert!(units_gt("0.05", "0.001"));
        assert!(units_gt("1", "0.999999"));
        assert!(!units_gt("0.0500", "0.05"));
        assert!(!units_gt("0.001", "0.05"));
        assert!(units_gt("10", "9.9"));
        assert_eq!(units_6(1_000_000), "1");
        assert_eq!(units_6(1_234_567), "1.234567");
        assert_eq!(units_6(0), "0");
        assert_eq!(seen.observed_at_ms, Some(7));
        assert_eq!(seen.note, ESCROW_NOTE);
        let unseen = forwarder_escrow(&scope, &[None, None]);
        assert_eq!(unseen.status, "forwarder_balance_unavailable");
        assert!(unseen.forwarder_core_hype_units.is_none());
        assert!(
            hype_total_units(&json!({"balances":[{"coin":"HYPE","token":151,"total":"9"}]}))
                .is_none()
        );
        assert!(
            hype_total_units(&json!({"balances":[{"coin":"HYPE","token":150,"total":"1e5"}]}))
                .is_none()
        );
    }
    /// A counting Info endpoint that fails `fail_with` for the first
    /// `fail_times` calls and then answers, so a test can assert how many
    /// attempts a refusal actually cost.
    async fn flaky_info(
        fail_with: u16,
        fail_times: usize,
    ) -> (String, Arc<Mutex<usize>>, tokio::task::JoinHandle<()>) {
        let calls = Arc::new(Mutex::new(0usize));
        let seen = calls.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let handler = move |axum::Json(_): axum::Json<Value>| {
            let seen = seen.clone();
            async move {
                let mut n = seen.lock().unwrap();
                *n += 1;
                let failing = *n <= fail_times;
                drop(n);
                let status = if failing {
                    axum::http::StatusCode::from_u16(fail_with).unwrap()
                } else {
                    axum::http::StatusCode::OK
                };
                (status, axum::Json(json!({"ok": !failing})))
            }
        };
        let app = axum::Router::new().route("/", axum::routing::post(handler));
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (endpoint, calls, server)
    }

    /// A 502 from the edge must not reach the HyperCore transfer preflight as "balance
    /// unreadable": one blip is not evidence of an empty account.
    #[tokio::test]
    async fn a_transient_server_error_is_retried_rather_than_reported_as_an_answer() {
        let (endpoint, calls, server) = flaky_info(502, 2).await;
        let http = reqwest::Client::new();
        let got = query_bytes(&http, &endpoint, json!({"type": "clearinghouseState"})).await;
        server.abort();
        assert!(got.is_ok(), "a 502 that clears should not surface at all");
        assert_eq!(*calls.lock().unwrap(), 3);
    }

    /// Repeating a request the server has already judged wrong cannot change its mind,
    /// and repeating a 429 is the opposite of listening to it.
    #[tokio::test]
    async fn a_bad_request_and_a_rate_limit_are_each_asked_exactly_once() {
        for status in [400u16, 422, 429] {
            let (endpoint, calls, server) = flaky_info(status, 99).await;
            let http = reqwest::Client::new();
            let got = query_bytes(&http, &endpoint, json!({"type": "clearinghouseState"})).await;
            server.abort();
            assert_eq!(got.unwrap_err().status, Some(status));
            assert_eq!(*calls.lock().unwrap(), 1, "status {status} was repeated");
        }
    }

    /// The budget makes this safe on a read path a preflight waits on: three
    /// attempts, two sleeps, and nothing open-ended.
    #[test]
    fn the_whole_retry_budget_stays_under_half_a_second() {
        assert_eq!(READ_BACKOFF_MS.len(), READ_ATTEMPTS - 1);
        assert!(READ_BACKOFF_MS.iter().sum::<u64>() <= 500);
    }

    #[tokio::test]
    async fn core_reads_bind_actual_safe_and_subaccount_and_preserve_partial_surfaces() {
        let safe = Address::repeat_byte(2);
        let child = Address::repeat_byte(3);
        let requests = Arc::new(Mutex::new(Vec::<Value>::new()));
        let seen = requests.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let handler = move |axum::Json(request): axum::Json<Value>| {
            let seen = seen.clone();
            async move {
                seen.lock().unwrap().push(request.clone());
                if request["type"] == "spotMetaAndAssetCtxs" {
                    assert!(request.get("user").is_none());
                    return (
                        axum::http::StatusCode::OK,
                        axum::Json(super::super::hypercore_prices::test_market()),
                    );
                }
                if request["type"] == "metaAndAssetCtxs" {
                    assert!(request.get("user").is_none());
                    return (
                        axum::http::StatusCode::OK,
                        axum::Json(
                            json!([{"universe":[{"name":"BTC","szDecimals":5,"maxLeverage":40},{"name":"ETH","szDecimals":4,"maxLeverage":25}]},[{"markPx":"60000"},{"markPx":"3050.5","funding":"0.0000125"}]]),
                        ),
                    );
                }
                let user = request["user"]
                    .as_str()
                    .unwrap()
                    .parse::<Address>()
                    .unwrap();
                assert!(
                    user == safe || user == child,
                    "must never query an operator or unbound account"
                );
                let perp = json!({"time":now(),"marginSummary":{"accountValue":"12.00","totalNtlPos":"4500"},"assetPositions":[{"type":"oneWay","position":{"coin":"ETH","szi":"-1.5","positionValue":"4500","entryPx":"3000","leverage":{"type":"cross","value":20},"marginUsed":"225","cumFunding":{"allTime":"1.25"},"returnOnEquity":"-0.0523"}}]});
                let value = match request["type"].as_str().unwrap() {
                    "userAbstraction" => json!("unifiedAccount"),
                    "userNonFundingLedgerUpdates" => {
                        assert_eq!(
                            request["endTime"].as_u64().unwrap()
                                - request["startTime"].as_u64().unwrap(),
                            super::super::hypercore_transfers::WINDOW_MS
                        );
                        json!([{"time":request["endTime"],"hash":alloy::primitives::B256::repeat_byte(4),"delta":{"type":"spotTransfer","user":user,"destination":Address::repeat_byte(8),"token":"HYPE","amount":0.0005}}])
                    }
                    "spotClearinghouseState" => {
                        return (
                            axum::http::StatusCode::SERVICE_UNAVAILABLE,
                            axum::Json(json!({"error":"spot unavailable"})),
                        );
                    }
                    "clearinghouseState" => perp.clone(),
                    "subAccounts" => json!([
      {"master":safe,"subAccountUser":child,"spotState":{"balances":[{"coin":"HYPE","token":150,"total":"0.0005","hold":"0.0001"}]},"clearinghouseState":perp},
      {"master":Address::repeat_byte(9),"subAccountUser":Address::repeat_byte(8)}]),
                    // Asked for both the master Safe and, once its own value reads succeed, the subaccount too.
                    "frontendOpenOrders" => json!([]),
                    other => panic!("unexpected method {other}"),
                };
                (axum::http::StatusCode::OK, axum::Json(value))
            }
        };
        let app = axum::Router::new().route("/", axum::routing::post(handler));
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let result = read_at("hyper-safe", safe, &endpoint, None).await;
        server.abort();
        assert_eq!(result.accounts.len(), 2);
        assert_eq!(result.accounts[0].account.address(), format!("{safe:#x}"));
        assert!(!result.accounts[0].spot.complete);
        assert_eq!(
            result.accounts[0].native_perps.positions.rows[0].signed_size,
            "-1.5"
        );
        assert_eq!(result.accounts[1].spot.rows[0].total_units, "0.0005");
        assert_eq!(result.accounts[1].spot.rows[0].held_units, "0.0001");
        assert_eq!(
            result.accounts[1].spot.rows[0]
                .valuation
                .as_ref()
                .unwrap()
                .amount_quote,
            "0.0387175"
        );
        assert!(result.accounts[0].spot.rows.is_empty());
        assert!(result.accounts.iter().all(|a| a.combined_nav_usd.is_none()));
        assert!(result.issues.contains(&"subaccount_relationship_invalid"));
        // Twelve requests: this fixture answers the safe's spot query with a 503, and a
        // 5xx is asked three times before it is believed (two extra requests). The
        // master's own orders read is skipped (its spot read failed), but the
        // subaccount's orders are read once its value reads succeed.
        assert_eq!(requests.lock().unwrap().len(), 12);
        let position = &result.accounts[0].native_perps.positions.rows[0];
        assert_eq!(position.mark_price_usd.as_deref(), Some("3050.5"));
        assert_eq!(position.perp_index, Some(1));
        assert_eq!(
            position.leverage.as_ref().map(|l| (l.kind, l.value)),
            Some(("cross", 20))
        );
        assert_eq!(position.margin_used_usd.as_deref(), Some("225"));
        assert_eq!(position.return_on_equity_pct.as_deref(), Some("-5.23"));
        assert!(
            position.max_leverage.is_none(),
            "no precompile in this test"
        );
        let perps = &result.accounts[0].native_perps;
        assert_eq!(perps.account_leverage.as_deref(), Some("375.00"));
        assert_eq!(perps.funding_paid_usd.as_deref(), Some("1.25"));
        assert_eq!(perps.positions_source, "fresh");
        assert_eq!(result.accounts[0].spot.source, "unavailable");
        assert_eq!(result.accounts[1].spot.source, "fresh");
        assert_eq!(result.transfer_observations.len(), 2);
        assert_eq!(result.transfer_observations[0].account, safe);
        assert_eq!(result.transfer_observations[1].account, child);
        for observation in &result.transfer_observations {
            assert_eq!(observation.rows[0].amount_units.as_deref(), Some("0.0005"));
            assert_eq!(observation.rows[0].evm_settlement, "unverified");
        }
        // The master's own spot read failed (503), so the extra orders call is skipped
        // rather than spending more of the same busy budget.
        assert_eq!(result.accounts[0].open_orders.source, "unavailable");
        // The subaccount's own value reads succeeded, so ITS orders are read.
        assert!(
            result.accounts[1].open_orders.complete,
            "{:?}",
            result.accounts[1].open_orders.issues
        );
        assert!(result.accounts[1].open_orders.rows.is_empty());
    }

    /// A 429 on the MASTER's own orders read (distinct from a 429 on its value reads,
    /// which `skip_orders` already reacts to) must stop every subaccount's orders read too.
    #[tokio::test]
    async fn a_master_orders_rate_limit_stops_every_subaccount_orders_read() {
        let safe = Address::repeat_byte(6);
        let child = Address::repeat_byte(7);
        let requests = Arc::new(Mutex::new(Vec::<Value>::new()));
        let seen = requests.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let handler = move |axum::Json(request): axum::Json<Value>| {
            let seen = seen.clone();
            async move {
                seen.lock().unwrap().push(request.clone());
                if request["type"] == "spotMetaAndAssetCtxs" {
                    return (
                        axum::http::StatusCode::OK,
                        axum::Json(super::super::hypercore_prices::test_market()),
                    );
                }
                if request["type"] == "metaAndAssetCtxs" {
                    return (
                        axum::http::StatusCode::OK,
                        axum::Json(json!([{"universe": []}, []])),
                    );
                }
                let empty_perp = json!({"time":now(),"marginSummary":{"accountValue":"10.00"},"assetPositions":[]});
                let value = match request["type"].as_str().unwrap() {
                    "userAbstraction" => json!("unifiedAccount"),
                    "userNonFundingLedgerUpdates" => json!([]),
                    "spotClearinghouseState" => json!({"balances": []}),
                    "clearinghouseState" => empty_perp.clone(),
                    "subAccounts" => json!([
                        {"master":safe,"subAccountUser":child,
                         "spotState":{"balances":[]},"clearinghouseState":empty_perp}
                    ]),
                    "frontendOpenOrders" => {
                        // The master's own value reads succeeded (no retry hint), so only its OWN orders
                        // read carries the 429. A subaccount's orders read must never be attempted after that.
                        assert_eq!(
                            request["user"].as_str().unwrap(),
                            format!("{safe:#x}"),
                            "a rate-limited master's own 429 must stop every subaccount's orders read too"
                        );
                        return (
                            axum::http::StatusCode::TOO_MANY_REQUESTS,
                            axum::Json(json!({"error": "busy"})),
                        );
                    }
                    other => panic!("unexpected method {other}"),
                };
                (axum::http::StatusCode::OK, axum::Json(value))
            }
        };
        let app = axum::Router::new().route("/", axum::routing::post(handler));
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let result = read_at("hyper-safe", safe, &endpoint, None).await;
        server.abort();
        assert_eq!(result.accounts.len(), 2);
        // The master's value reads are untouched by its own orders 429: only `open_orders` is affected.
        assert!(
            result.accounts[0].spot.complete,
            "{:?}",
            result.accounts[0].spot.issues
        );
        assert_eq!(result.accounts[0].open_orders.source, "unavailable");
        assert_eq!(
            result.accounts[0].open_orders.issues,
            vec!["source_unavailable"]
        );
        assert!(!result.accounts[1].open_orders.complete);
        assert!(
            result.accounts[1]
                .open_orders
                .issues
                .contains(&"orders_not_read_after_rate_limit"),
            "{:?}",
            result.accounts[1].open_orders.issues
        );
        assert_eq!(
            requests
                .lock()
                .unwrap()
                .iter()
                .filter(|r| r["type"] == "frontendOpenOrders")
                .count(),
            1,
            "the subaccount's own orders read must never be attempted once the master's came back 429"
        );
    }
}

#[cfg(test)]
mod spec1_tests {
    use super::super::hypercore_evm::QuoteUsd;
    use super::*;
    use crate::portfolio::Signed;
    const SAFE: &str = "0x2222222222222222222222222222222222222222";
    fn observation(body: &Value, at: u64) -> Observation<'_> {
        Observation {
            queried_account: SAFE,
            observed_at_ms: at,
            body,
        }
    }
    fn quote() -> QuoteUsd {
        QuoteUsd {
            quote_token: 0,
            quote_token_id: "0x06".into(),
            quote_contract: Address::repeat_byte(7),
            module: Address::repeat_byte(8),
            usd_per_quote_unit: "1.00".into(),
            block: 100,
            block_hash: alloy::primitives::B256::ZERO,
            observed_at_ms: 1,
            source: "configured_module_oracle_reference_usd",
            basis: "core_linked_contract",
        }
    }
    fn perps_body(time: u64) -> Value {
        json!({"time":time,"marginSummary":{"accountValue":"1.00","totalNtlPos":"4500"},"withdrawable":"1.00","assetPositions":[
            {"type":"oneWay","position":{"coin":"ETH","szi":"-1.5","positionValue":"4500","entryPx":"3000","unrealizedPnl":"-55.00","leverage":{"type":"cross","value":20},"marginUsed":"225","cumFunding":{"allTime":"1.25"},"returnOnEquity":"-0.0523"}}]})
    }
    fn spot_body() -> Value {
        json!({"balances":[{"coin":"USDC","token":0,"total":"5.0","hold":"0"},{"coin":"HYPE","token":150,"total":"0.0134","hold":"0"}]})
    }
    fn scope(accounts: Vec<CoreSnapshot>, issues: Vec<&'static str>) -> ManagedCore {
        ManagedCore {
            price_source: None,
            safe: "hyper".into(),
            safe_address: Address::repeat_byte(2),
            chain_id: 999,
            source: info_default(),
            ownership_basis: "configured",
            accounts,
            transfer_observations: vec![],
            forwarder_escrow: None,
            issues,
            token_issues: vec![],
        }
    }
    fn good(now: u64) -> CoreSnapshot {
        let mode = json!("default");
        let spot = spot_body();
        let perps = perps_body(now - 1000);
        let mut account = parse_account(
            AccountIdentity::configured(SAFE, AccountKind::Master).unwrap(),
            Some(&observation(&mode, now - 1000)),
            Some(&observation(&spot, now - 1000)),
            Some(&observation(&perps, now - 1000)),
            now,
            60_000,
        );
        apply_perp_marks(
            &mut account.native_perps,
            &perp_marks(Some(
                &json!([{"universe":[{"name":"ETH"}]},[{"markPx":"3050.5"}]]),
            )),
        );
        derive_account_figures(&mut account.native_perps);
        account.quote_usd = Some(quote());
        account.spot.rows[0].value_usd = Some("5.00".into());
        account.spot.rows[0].usd_value_issue = None;
        account
    }
    fn failed(now: u64) -> CoreSnapshot {
        let mut account = parse_account(
            AccountIdentity::configured(SAFE, AccountKind::Master).unwrap(),
            None,
            None,
            None,
            now,
            60_000,
        );
        account.native_perps.rate_limited_until_ms = Some(now + 10_000);
        account
    }

    #[test]
    fn a_first_failure_is_unavailable_never_flat_and_a_later_failure_serves_the_last_good_read() {
        let now = 1_000_000_000;
        let mut cache = BTreeMap::new();
        let mut first = scope(vec![failed(now)], vec![]);
        reconcile(&mut first, &mut cache, "k");
        let a = &first.accounts[0];
        assert_eq!(a.native_perps.positions_source, "unavailable");
        assert_eq!(a.spot.source, "unavailable");
        assert!(!a.native_perps.positions.complete && a.native_perps.positions.rows.is_empty());
        let sleeves = core_sleeves(std::slice::from_ref(&first), now);
        assert!(sleeves.partial && !sleeves.cached);
        assert!(
            sleeves
                .notes
                .iter()
                .any(|n| n == "Hyperliquid is busy right now; perp positions are missing.")
        );

        let mut second = scope(vec![good(now)], vec![]);
        reconcile(&mut second, &mut cache, "k");
        assert!(cache[&format!("k|{SAFE}")].perps.is_some());
        assert!(cache[&format!("k|{SAFE}")].spot.is_some());
        let fresh = core_sleeves(std::slice::from_ref(&second), now);
        assert_eq!(fresh.spot_usd, "5.00");
        assert_eq!(fresh.perps_equity_usd, "1.00");
        // HYPE is unpriced: left out of the total, said so in one named note (#83).
        assert!(fresh.partial && !fresh.cached && fresh.left_out);
        assert_eq!(
            fresh.notes,
            vec!["HYPE has no price right now, so the total leaves it out.".to_string()]
        );

        let later = now + 3 * 60_000;
        let mut third = scope(vec![failed(later)], vec![]);
        reconcile(&mut third, &mut cache, "k");
        let a = &third.accounts[0];
        assert_eq!(a.native_perps.positions_source, "cached");
        assert_eq!(a.native_perps.positions.source, "cached");
        assert_eq!(a.spot.source, "cached");
        assert_eq!(a.native_perps.positions.rows.len(), 1);
        assert_eq!(a.native_perps.reported_equity_usd.as_deref(), Some("1.00"));
        assert!(!a.native_perps.positions.complete);
        assert_eq!(
            a.native_perps
                .positions
                .provenance
                .as_ref()
                .unwrap()
                .freshness,
            Freshness::Stale
        );
        assert_eq!(a.native_perps.positions_observed_at_ms, Some(now - 1000));
        assert_eq!(a.native_perps.rate_limited_until_ms, Some(later + 10_000));
        assert_eq!(a.spot.rows[0].value_usd.as_deref(), Some("5.00"));
        assert_eq!(a.mode, AccountMode::Default);
        assert!(
            a.spot.rows[0].counts_toward_nav,
            "cached default mode re-applies the overlap rule"
        );
        let cached = core_sleeves(std::slice::from_ref(&third), later);
        assert!(cached.partial && cached.cached);
        assert_eq!(cached.perps_equity_usd, "1.00");
        assert!(
            cached
                .notes
                .iter()
                .any(|n| n == "Hyperliquid was busy; perp figures are from 3 minutes ago.")
        );
        // The (spot + perps) pair the wrapper still reports.
        let (counted, partial) = counted_core_usd(std::slice::from_ref(&third));
        assert_eq!(counted.unwrap().humanize(18), "6.00");
        assert!(partial);
    }

    /// On a later failure, the orders surface is substituted from its OWN last-good
    /// cache entry, same as spot/perps above, and never touches theirs.
    #[test]
    fn orders_last_good_cache_substitutes_on_failure_without_touching_spot_or_perps() {
        let now = 1_000_000_000;
        let mut cache = BTreeMap::new();

        let mut first = good(now);
        let rows = json!([{"coin":"ETH","side":"B","limitPx":"1","sz":"1","oid":1,
            "isTrigger":false,"triggerPx":"0.0","reduceOnly":false,"isPositionTpsl":false,
            "children":[]}]);
        first.open_orders = super::super::hypercore_account::open_orders_surface(
            &first.account,
            Some(&observation(&rows, now)),
            now,
            60_000,
            None,
        );
        assert!(first.open_orders.complete, "{:?}", first.open_orders.issues);
        let mut scoped_first = scope(vec![first], vec![]);
        reconcile(&mut scoped_first, &mut cache, "k-orders");
        assert_eq!(scoped_first.accounts[0].open_orders.source, "fresh");
        assert!(cache[&format!("k-orders|{SAFE}")].orders.is_some());

        let later = now + 3 * 60_000;
        // `failed()` leaves open_orders at its bare parse_account default (empty, no
        // issue recorded); a real failed HTTP read goes through
        // `open_orders_surface(_, None, ..)`, which records "source_unavailable" for
        // `reconcile` to act on.
        let mut second = failed(later);
        second.open_orders = super::super::hypercore_account::open_orders_surface(
            &second.account,
            None,
            later,
            60_000,
            None,
        );
        let mut scoped_second = scope(vec![second], vec![]);
        reconcile(&mut scoped_second, &mut cache, "k-orders");
        let a = &scoped_second.accounts[0];
        assert_eq!(a.open_orders.source, "cached");
        assert_eq!(a.open_orders.rows.len(), 1);
        assert_eq!(a.open_orders.rows[0].words, "Buy 1 ETH at 1 USDC");
        assert!(!a.open_orders.complete);
        assert_eq!(
            a.open_orders.issues,
            vec!["open_orders_from_last_good_read"]
        );
        // Spot/perps are substituted from their own, separate cache entries; orders never
        // borrowed or displaced either one.
        assert_eq!(a.native_perps.positions_source, "cached");
        assert_eq!(a.spot.source, "cached");
    }

    #[test]
    fn a_disagreeing_equity_check_is_unverified_and_never_counted() {
        let now = 1_000_000_000;
        let mut account = good(now);
        account.native_perps.equity_check = Some(super::super::hypercore_account::EquityCheck {
            status: "disagrees",
            precompile_usd: Some("2.0".into()),
            block: Some(100),
            reason: None,
        });
        let sleeves = core_sleeves(&[scope(vec![account], vec![])], now);
        assert_eq!(sleeves.perps_equity_usd, "0.00");
        assert!(sleeves.partial);
        assert!(
            sleeves
                .notes
                .iter()
                .any(|n| n == "Perp equity on Hyperliquid could not be verified.")
        );
    }

    #[test]
    fn account_figures_and_row_details_come_from_the_same_observation() {
        let a = good(1_000_000_000);
        let p = &a.native_perps.positions.rows[0];
        assert_eq!(p.mark_price_usd.as_deref(), Some("3050.5"));
        assert_eq!(p.perp_index, Some(0));
        assert_eq!(p.leverage.as_ref().unwrap().value, 20);
        assert_eq!(p.return_on_equity_pct.as_deref(), Some("-5.23"));
        assert_eq!(a.native_perps.account_leverage.as_deref(), Some("4500.00"));
        let mut flat = a.native_perps.clone();
        flat.reported_equity_usd = Some("-1".into());
        derive_account_figures(&mut flat);
        assert!(
            flat.account_leverage.is_none(),
            "no leverage without positive equity"
        );
        let marks = perp_marks(Some(
            &json!([{"universe":[{"name":"ETH"},{"name":"ETH"}]},[{"markPx":"1"},{"markPx":"2"}]]),
        ));
        assert!(
            marks.is_empty(),
            "a duplicated universe name maps to nothing"
        );
        assert!(
            perp_marks(Some(
                &json!([{"universe":[{"name":"BTC"}]},[{"markPx":"0"}]])
            ))["BTC"]
                .mark
                .is_none()
        );
    }

    #[test]
    fn known_positions_carry_the_perp_and_priced_spot_entries_and_their_source() {
        let now = 1_000_000_000;
        let managed = scope(vec![good(now)], vec![]);
        let (entries, source) = known_positions(std::slice::from_ref(&managed));
        assert_eq!(source, "fresh");
        assert_eq!(entries.len(), 2, "{entries:?}");
        assert_eq!(entries[0]["kind"], "perp");
        assert_eq!(entries[0]["market"], "ETH-PERP");
        assert_eq!(entries[0]["signed_size"], "-1.5");
        assert_eq!(entries[0]["leverage"]["type"], "cross");
        assert_eq!(entries[1]["kind"], "spot");
        assert_eq!(entries[1]["coin"], "USDC");
        assert_eq!(entries[1]["value_usd"], "5.00");
        let (none, source) = known_positions(&[scope(vec![failed(now)], vec![])]);
        assert!(none.is_empty());
        assert_eq!(source, "unavailable");
    }

    /// The portfolio summary's one plain sentence about open orders: no new read, no
    /// "$", generic "stop" wording for any trigger order.
    #[test]
    fn open_orders_line_counts_readable_top_level_orders_and_their_triggers() {
        let now = 1_000_000_000;
        // A spot row with no spot meta resolves unreadable ("order_quote_token_unresolved"),
        // used both counted alone and alongside readable rows, never silently dropped.
        let unreadable_row = json!(
            {"coin": "@591", "side": "A", "limitPx": "1", "sz": "1", "oid": 3,
             "isTrigger": false, "children": []}
        );
        let surface_of = |rows: Value| {
            super::super::hypercore_account::open_orders_surface(
                &good(now).account,
                Some(&observation(&rows, now)),
                now,
                60_000,
                None,
            )
        };

        // Read, and none open: nothing to say. Not read, with a position: said.
        let mut none_open = good(now);
        none_open.open_orders = surface_of(json!([]));
        assert_eq!(open_orders_line(&[scope(vec![none_open], vec![])]), None);
        assert_eq!(
            open_orders_line(&[scope(vec![good(now)], vec![])]).as_deref(),
            Some("Orbit couldn't read the open orders on Hyperliquid's main market just now.")
        );

        // Readable orders only (1 plain, 1 trigger).
        let readable_rows = json!([
            {"coin": "ETH", "side": "B", "limitPx": "2324.2", "sz": "1.8189",
             "oid": 1, "isTrigger": false, "children": []},
            {"coin": "BTC", "side": "A", "limitPx": "81000.0", "sz": "0.0",
             "oid": 2, "isTrigger": true, "triggerPx": "81346.0",
             "triggerCondition": "Price above 81346",
             "isPositionTpsl": true, "reduceOnly": true, "children": []},
        ]);
        let mut readable_only = good(now);
        readable_only.open_orders = surface_of(readable_rows.clone());
        assert_eq!(readable_only.open_orders.rows.len(), 2);
        // The trigger is a sell above the price: a take-profit, never counted as a stop.
        assert_eq!(
            open_orders_line(&[scope(vec![readable_only], vec![])]).as_deref(),
            Some("2 open orders on Hyperliquid.")
        );
        let mut readable_rows = readable_rows.as_array().unwrap().clone();
        readable_rows.push(json!(
            {"coin": "BTC", "side": "A", "limitPx": "79000.0", "sz": "0.0",
             "oid": 4, "isTrigger": true, "triggerPx": "79000.0",
             "triggerCondition": "Price below 79000", "orderType": "Stop Market",
             "isPositionTpsl": true, "reduceOnly": true, "children": []}
        ));
        let readable_rows = json!(readable_rows);
        let mut with_stop = good(now);
        with_stop.open_orders = surface_of(readable_rows.clone());
        assert_eq!(
            open_orders_line(&[scope(vec![with_stop], vec![])]).as_deref(),
            Some("3 open orders on Hyperliquid (1 stop).")
        );

        // Readable plus unreadable: the unreadable row is counted separately and named.
        let mut rows = readable_rows.as_array().unwrap().clone();
        rows.push(unreadable_row.clone());
        let mut mixed = good(now);
        mixed.open_orders = surface_of(json!(rows));
        assert_eq!(
            mixed.open_orders.rows.len(),
            4,
            "{:?}",
            mixed.open_orders.rows
        );
        assert_eq!(
            open_orders_line(&[scope(vec![mixed], vec![])]).as_deref(),
            Some("3 open orders on Hyperliquid (1 stop), and 1 Orbit can't read.")
        );

        // Readable, no triggers, plus unreadable: no parenthetical, but the unreadable count appears.
        let mut plain_and_unreadable = good(now);
        plain_and_unreadable.open_orders = surface_of(json!([
            {"coin": "ETH", "side": "B", "limitPx": "2324.2", "sz": "1.8189",
             "oid": 1, "isTrigger": false, "children": []},
            unreadable_row.clone(),
        ]));
        assert_eq!(
            open_orders_line(&[scope(vec![plain_and_unreadable], vec![])]).as_deref(),
            Some("1 open order on Hyperliquid, and 1 Orbit can't read.")
        );

        // Every row unreadable, singular.
        let mut all_unreadable = good(now);
        all_unreadable.open_orders = surface_of(json!([unreadable_row.clone()]));
        assert_eq!(
            open_orders_line(&[scope(vec![all_unreadable], vec![])]).as_deref(),
            Some("1 open order on Hyperliquid that Orbit can't read.")
        );

        // Every row unreadable, plural.
        let mut all_unreadable_plural = good(now);
        all_unreadable_plural.open_orders =
            surface_of(json!([unreadable_row.clone(), unreadable_row]));
        assert_eq!(
            open_orders_line(&[scope(vec![all_unreadable_plural], vec![])]).as_deref(),
            Some("2 open orders on Hyperliquid that Orbit can't read.")
        );
    }

    fn with_orders(now: u64, rows: Value) -> CoreSnapshot {
        let mut account = good(now);
        account.open_orders = super::super::hypercore_account::open_orders_surface(
            &account.account,
            Some(&observation(&rows, now)),
            now,
            60_000,
            None,
        );
        account
    }

    /// A reduce-only stop on the short ETH position (-1.5): a buy that triggers above.
    fn eth_stop(oid: u64, size: &str, whole: bool) -> Value {
        json!({"coin": "ETH", "side": "B", "limitPx": "3300", "sz": size, "oid": oid,
               "isTrigger": true, "triggerPx": "3300", "triggerCondition": "Price above 3300",
               "orderType": "Stop Market", "isPositionTpsl": whole, "reduceOnly": true,
               "children": []})
    }

    fn eth_state(account: CoreSnapshot) -> Value {
        let stops = perp_stops(&[scope(vec![account], vec![])]);
        assert_eq!(stops.len(), 1, "{stops:?}");
        assert_eq!(stops[0]["coin"], "ETH");
        stops[0]["stop"].clone()
    }

    /// A row Orbit can't put into words (here a trigger with no readable direction) still answers
    /// "who placed it" from its order id: Orbit's own stop says yes. Only a row with no id is
    /// can't tell.
    #[test]
    fn an_unreadable_order_still_says_who_placed_it_from_its_id() {
        let now = 1_000_000_000;
        let odd = |oid: Value| {
            json!({"coin": "ETH", "side": "A", "limitPx": "3300", "sz": "1.5", "oid": oid,
               "isTrigger": true, "triggerPx": "3300", "triggerCondition": "N/A",
               "orderType": "Stop Market", "isPositionTpsl": false, "reduceOnly": true,
               "children": []})
        };
        let account = with_orders(now, json!([odd(json!(8)), odd(json!(10))]));
        let placed = |_: Address, oid: Option<u64>| match oid {
            Some(8) => "yes",
            Some(_) => "owner_confirmed",
            None => "cant_tell",
        };
        let list = open_orders_list(&[scope(vec![account], vec![])], &placed);
        assert_eq!(list.len(), 2, "{list:?}");
        assert_eq!(list[0]["readable"], false);
        assert_eq!(list[0]["placed_by_orbit"], "yes");
        assert_eq!(list[1]["placed_by_orbit"], "owner_confirmed");
        assert!(
            list[0].get("oid").is_none(),
            "no facts invented for an unreadable row"
        );
    }

    #[test]
    fn open_orders_are_listed_one_by_one_with_who_placed_them() {
        let now = 1_000_000_000;
        let limit = json!({"coin": "ETH", "side": "A", "limitPx": "3500", "sz": "0.5", "oid": 7,
            "isTrigger": false, "reduceOnly": false, "orderType": "Limit", "children": []});
        let account = with_orders(
            now,
            json!([
                limit,
                eth_stop(8, "1.5", false),
                json!({"coin": "ETH", "side": "B", "limitPx": "3200", "sz": "0.1", "oid": 9, "isTrigger": false, "reduceOnly": false, "orderType": "Limit", "children": []})
            ]),
        );
        let placed = |_: Address, oid: Option<u64>| match oid {
            Some(7) | Some(8) => "yes",
            Some(9) => "no",
            _ => "cant_tell",
        };
        let list = open_orders_list(&[scope(vec![account], vec![])], &placed);
        assert_eq!(list.len(), 3, "{list:?}");
        assert_eq!(list[0]["coin"], "ETH");
        assert_eq!(list[0]["side"], "sell");
        assert_eq!(list[0]["size"], "0.5");
        assert_eq!(list[0]["limit_price"], "3500");
        assert_eq!(list[0]["trigger"], Value::Null);
        assert_eq!(list[0]["reduce_only"], false);
        assert_eq!(list[0]["oid"], 7);
        assert_eq!(list[0]["placed_by_orbit"], "yes");
        assert_eq!(list[1]["trigger"], "stop_loss");
        assert_eq!(list[1]["reduce_only"], true);
        assert_eq!(list[1]["placed_by_orbit"], "yes");
        assert_eq!(list[2]["placed_by_orbit"], "no");
        // Orders that couldn't be read: nothing invented.
        let mut unread = good(now);
        unread.open_orders = super::super::hypercore_account::open_orders_surface(
            &unread.account,
            None,
            now,
            60_000,
            None,
        );
        assert!(open_orders_list(&[scope(vec![unread], vec![])], &placed).is_empty());
    }

    #[test]
    fn who_placed_an_order_comes_from_orbits_own_records() {
        use crate::hl_monitor::{Watch, placed_by};
        let registry: std::collections::BTreeSet<u64> = [8].into();
        let mut w = Watch::default();
        w.claimed.insert(7, Default::default());
        w.foreign.push(crate::hl_monitor::Foreign {
            kind: "open_order".into(),
            coin: "ETH".into(),
            oid: Some(9),
            tid: None,
            side: None,
            size: None,
            price: None,
            time_ms: 0,
        });
        assert_eq!(placed_by(Some(&registry), Some(&w), Some(8)), "yes");
        assert_eq!(placed_by(Some(&registry), Some(&w), Some(7)), "yes");
        assert_eq!(placed_by(Some(&registry), Some(&w), Some(9)), "no");
        assert_eq!(placed_by(Some(&registry), Some(&w), Some(10)), "cant_tell");
        // "I placed these" is never read as "not Orbit's": under 0.1.16 it covered Orbit's own too.
        let mut answered = w.foreign[0].clone();
        answered.oid = Some(11);
        w.answered.push(answered.clone());
        assert_eq!(
            placed_by(Some(&registry), Some(&w), Some(11)),
            "owner_confirmed"
        );
        // Orbit's own record wins over the owner's answer.
        answered.oid = Some(7);
        w.answered.push(answered);
        assert_eq!(placed_by(Some(&registry), Some(&w), Some(7)), "yes");
        assert_eq!(placed_by(None, None, Some(8)), "cant_tell");
        assert_eq!(placed_by(Some(&registry), Some(&w), None), "cant_tell");
    }

    #[test]
    fn perp_stop_state_has_four_answers() {
        let now = 1_000_000_000;
        // A whole-position stop (size 0) covers the whole position.
        assert_eq!(
            eth_state(with_orders(now, json!([eth_stop(1, "0.0", true)]))),
            "protected"
        );
        // Sized stops adding up to the position.
        assert_eq!(
            eth_state(with_orders(
                now,
                json!([eth_stop(1, "1.0", false), eth_stop(2, "0.5", false)])
            )),
            "protected"
        );
        // A stop smaller than the position.
        assert_eq!(
            eth_state(with_orders(now, json!([eth_stop(1, "1.0", false)]))),
            "partly_protected"
        );
        // No orders at all.
        assert_eq!(eth_state(with_orders(now, json!([]))), "no_stop");
        // The orders couldn't be read: can't tell, never "no stop".
        let mut unread = good(now);
        unread.open_orders = super::super::hypercore_account::open_orders_surface(
            &unread.account,
            None,
            now,
            60_000,
            None,
        );
        assert_eq!(eth_state(unread), "cant_tell");
        let stops = perp_stops(&[scope(vec![with_orders(now, json!([]))], vec![])]);
        assert_eq!(stops[0]["stop_words"], "No stop");
    }

    #[test]
    fn a_take_profit_or_an_opening_trigger_is_never_a_stop() {
        let now = 1_000_000_000;
        // A buy below on a short is a take-profit, whatever its size.
        let tp = json!({"coin": "ETH", "side": "B", "limitPx": "2500", "sz": "0.0", "oid": 1,
            "isTrigger": true, "triggerPx": "2500", "triggerCondition": "Price below 2500",
            "orderType": "Take Profit Market", "isPositionTpsl": true, "reduceOnly": true,
            "children": []});
        assert_eq!(eth_state(with_orders(now, json!([tp]))), "no_stop");
        // The label and the direction disagree: not counted.
        let mut odd = eth_stop(1, "0.0", true);
        odd["orderType"] = json!("Take Profit Market");
        assert_eq!(eth_state(with_orders(now, json!([odd]))), "no_stop");
        // Not reduce-only: it could open, so it is not a stop.
        let mut opening = eth_stop(1, "1.5", false);
        opening["reduceOnly"] = json!(false);
        assert_eq!(eth_state(with_orders(now, json!([opening]))), "no_stop");
        // A stop on another coin does not cover ETH.
        let mut btc = eth_stop(1, "0.0", true);
        btc["coin"] = json!("BTC");
        assert_eq!(eth_state(with_orders(now, json!([btc]))), "no_stop");
    }

    #[test]
    fn an_unreadable_row_makes_an_uncovered_perp_cant_tell() {
        let now = 1_000_000_000;
        let unreadable = json!({"coin": "@591", "side": "A", "limitPx": "1", "sz": "1",
            "oid": 3, "isTrigger": false, "children": []});
        assert_eq!(
            eth_state(with_orders(now, json!([unreadable.clone()]))),
            "cant_tell"
        );
        assert_eq!(
            eth_state(with_orders(
                now,
                json!([unreadable, eth_stop(1, "0.0", true)])
            )),
            "protected"
        );
    }

    #[test]
    fn two_perps_on_different_coins_each_get_their_own_state() {
        let now = 1_000_000_000;
        let perps = json!({"time": now - 1000, "marginSummary": {"accountValue": "1.00", "totalNtlPos": "4500"},
            "withdrawable": "1.00", "assetPositions": [
            {"type":"oneWay","position":{"coin":"ETH","szi":"-1.5","positionValue":"4500","entryPx":"3000","unrealizedPnl":"0","leverage":{"type":"cross","value":20},"marginUsed":"225","cumFunding":{"allTime":"0"},"returnOnEquity":"0"}},
            {"type":"oneWay","position":{"coin":"BTC","szi":"0.1","positionValue":"8000","entryPx":"80000","unrealizedPnl":"0","leverage":{"type":"cross","value":20},"marginUsed":"400","cumFunding":{"allTime":"0"},"returnOnEquity":"0"}}]});
        let mode = json!("default");
        let spot = spot_body();
        let mut account = parse_account(
            AccountIdentity::configured(SAFE, AccountKind::Master).unwrap(),
            Some(&observation(&mode, now - 1000)),
            Some(&observation(&spot, now - 1000)),
            Some(&observation(&perps, now - 1000)),
            now,
            60_000,
        );
        let btc_stop = json!({"coin": "BTC", "side": "A", "limitPx": "75000", "sz": "0.0",
            "oid": 9, "isTrigger": true, "triggerPx": "75000",
            "triggerCondition": "Price below 75000", "orderType": "Stop Market",
            "isPositionTpsl": true, "reduceOnly": true, "children": []});
        let rows = json!([btc_stop]);
        account.open_orders = super::super::hypercore_account::open_orders_surface(
            &account.account,
            Some(&observation(&rows, now)),
            now,
            60_000,
            None,
        );
        let stops = perp_stops(&[scope(vec![account], vec![])]);
        let state = |coin: &str| {
            stops
                .iter()
                .find(|s| s["coin"] == coin)
                .map(|s| s["stop"].clone())
        };
        assert_eq!(state("BTC"), Some(json!("protected")));
        assert_eq!(state("ETH"), Some(json!("no_stop")));
    }

    #[test]
    fn chat_money_text_rounds_to_cents_and_groups_thousands() {
        let usd = |s: &str| usd_text(&Signed::parse_humanized(s, 18).unwrap());
        assert_eq!(usd("4575"), "$4,575.00");
        assert_eq!(usd("0.005"), "$0.01");
        assert_eq!(usd("-55"), "-$55.00");
        assert_eq!(usd("-0.001"), "$0.00");
        assert_eq!(usd("1234567.891"), "$1,234,567.89");
        assert_eq!(ago_text(Some(1_000), 61_000), "1 minute ago");
        assert_eq!(ago_text(Some(1_000), 20_000), "moments ago");
        assert_eq!(ago_text(None, 20_000), "an earlier read");
    }

    /// USDC (Core token 0) is always read for the USD quote, and its linked contract
    /// fails at `decimals()`. With the quote from the package's declared reference and
    /// no USDC held, that issue must not make the valuation partial.
    fn usdc_decimals_unconfirmed(usdc_total: &str) -> ManagedCore {
        let now = 1_000_000_000;
        let mut account = good(now);
        account.spot.rows.retain(|r| r.token == 0);
        account.spot.rows[0].total_units = usdc_total.into();
        // No perp margin either (margin is a USDC balance).
        account.native_perps.positions.rows.clear();
        account.native_perps.reported_equity_usd = None;
        let mut scope = scope(vec![account], vec!["core_linked_decimals_unavailable"]);
        scope.token_issues = vec![super::super::hypercore_evm::TokenIssue {
            token: 0,
            coin: Some("USDC".into()),
            issue: "core_linked_decimals_unavailable",
        }];
        scope
    }

    #[test]
    fn unconfirmed_decimals_on_a_token_with_no_balance_never_make_the_value_partial() {
        let now = 1_000_000_000;
        for zero in ["0", "0.0", "0.00000000"] {
            let sleeves = core_sleeves(&[usdc_decimals_unconfirmed(zero)], now);
            assert!(!sleeves.partial, "{zero}: {:?}", sleeves.notes);
            assert_eq!(
                sleeves.unconfirmed_tokens,
                vec![UnconfirmedToken {
                    token: 0,
                    coin: Some("USDC".into()),
                    issue: "core_linked_decimals_unavailable",
                    has_balance: false,
                }]
            );
        }
        // Not held at all: no row for it.
        let mut none = usdc_decimals_unconfirmed("0");
        none.accounts[0].spot.rows.clear();
        let sleeves = core_sleeves(&[none], now);
        assert!(!sleeves.partial, "{:?}", sleeves.notes);
    }

    #[test]
    fn unconfirmed_decimals_on_a_token_with_a_balance_still_make_it_partial_and_say_which() {
        let now = 1_000_000_000;
        let sleeves = core_sleeves(&[usdc_decimals_unconfirmed("5.0")], now);
        assert!(sleeves.partial);
        assert!(sleeves.unconfirmed_tokens[0].has_balance);
        assert!(
            sleeves.notes.iter().any(|n| n
                == "USDC on Hyperliquid has a balance, but Orbit couldn't reach Hyperliquid's \
                    on-chain record of it just now, so the value is partial."),
            "{:?}",
            sleeves.notes
        );
        // An unreadable balance counts as held: fail closed.
        let sleeves = core_sleeves(&[usdc_decimals_unconfirmed("?")], now);
        assert!(sleeves.partial);
        // An issue not tied to a token still makes it partial.
        let mut other = usdc_decimals_unconfirmed("0");
        other.issues.push("core_evm_rpc_unavailable");
        assert!(core_sleeves(&[other], now).partial);
    }

    /// USDC held only as perp margin counts as held, and a USD quote failure is never
    /// exempt, held or not.
    #[test]
    fn a_quote_failure_or_usdc_held_as_perp_margin_keeps_the_value_partial() {
        let now = 1_000_000_000;
        let quote_failure = |issue: &'static str, equity: Option<&str>| {
            let mut scope = usdc_decimals_unconfirmed("0");
            scope.accounts[0].spot.rows.clear();
            scope.accounts[0].native_perps.positions.rows.clear();
            scope.accounts[0].native_perps.reported_equity_usd = equity.map(Into::into);
            scope.issues = vec![issue];
            scope.token_issues[0].issue = issue;
            scope
        };
        // No spot USDC, perp margin of 25 USDC, the USDC/USD oracle read failed.
        let sleeves = core_sleeves(
            &[quote_failure(
                "core_quote_usd_oracle_unavailable",
                Some("25.0"),
            )],
            now,
        );
        assert!(sleeves.partial, "{:?}", sleeves.notes);
        assert!(sleeves.unconfirmed_tokens[0].has_balance);
        // A quote failure with nothing held at all is still partial.
        for code in [
            "core_quote_usd_oracle_unavailable",
            "core_quote_read_timed_out",
            "core_quote_erc20_link_unverified",
        ] {
            assert!(
                core_sleeves(&[quote_failure(code, None)], now).partial,
                "{code}"
            );
        }
        // A decimals issue on USDC held only as perp margin is partial too.
        let sleeves = core_sleeves(
            &[quote_failure(
                "core_linked_decimals_unavailable",
                Some("25.0"),
            )],
            now,
        );
        assert!(sleeves.partial);
        assert!(sleeves.unconfirmed_tokens[0].has_balance);
        // With no margin and no spot balance, the decimals issue is exempt.
        let sleeves = core_sleeves(
            &[quote_failure(
                "core_linked_decimals_unavailable",
                Some("0.0"),
            )],
            now,
        );
        assert!(!sleeves.partial, "{:?}", sleeves.notes);
    }
}

/// HyperCore read tests that run in both builds (axum is a dev-dependency of both).
#[cfg(test)]
mod w5_core_read_tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn a_null_subaccounts_body_is_an_empty_list_and_other_shapes_stay_unavailable() {
        assert_eq!(subaccount_rows(&Value::Null).map(<[Value]>::len), Some(0));
        let list = json!([{"master": "0x0000000000000000000000000000000000000002"}]);
        assert_eq!(subaccount_rows(&list).map(<[Value]>::len), Some(1));
        for bad in [json!({"error": "x"}), json!("null"), json!(0), json!(true)] {
            assert!(subaccount_rows(&bad).is_none(), "{bad}");
        }
    }

    /// An Info mock for one Safe with no subaccounts; `sub` is what the
    /// `subAccounts` query answers.
    async fn info(sub: Value) -> (String, tokio::task::JoinHandle<()>) {
        let sub = Arc::new(Mutex::new(sub));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let handler = move |axum::Json(request): axum::Json<Value>| {
            let sub = sub.clone();
            async move {
                let value = match request["type"].as_str().unwrap() {
                    "spotMetaAndAssetCtxs" => super::super::hypercore_prices::test_market(),
                    "metaAndAssetCtxs" => json!([{"universe": []}, []]),
                    "userAbstraction" => json!("unifiedAccount"),
                    "spotClearinghouseState" => json!({"balances": []}),
                    "clearinghouseState" => {
                        json!({"time": now(), "marginSummary": {"accountValue": "0"}, "assetPositions": []})
                    }
                    "userNonFundingLedgerUpdates" => json!([]),
                    "subAccounts" => sub.lock().unwrap().clone(),
                    "frontendOpenOrders" => json!([]),
                    other => panic!("unexpected method {other}"),
                };
                (axum::http::StatusCode::OK, axum::Json(value))
            }
        };
        let app = axum::Router::new().route("/", axum::routing::post(handler));
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (endpoint, server)
    }

    #[tokio::test]
    async fn a_null_subaccounts_answer_leaves_the_core_read_complete() {
        let safe = Address::repeat_byte(2);
        let (endpoint, server) = info(Value::Null).await;
        let result = read_at("hyper-safe", safe, &endpoint, None).await;
        server.abort();
        assert_eq!(result.accounts.len(), 1);
        assert!(
            !result.issues.contains(&"subaccounts_unavailable"),
            "{:?}",
            result.issues
        );
        let (endpoint, server) = info(json!({"unexpected": true})).await;
        let result = read_at("hyper-safe", safe, &endpoint, None).await;
        server.abort();
        assert!(result.issues.contains(&"subaccounts_unavailable"));
    }
}

/// Open orders, read in both builds (display only, no `pipeline` dependency).
#[cfg(test)]
mod open_orders_read_tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// An Info mock for one Safe with no subaccounts; `orders` is what
    /// `frontendOpenOrders` answers: `Ok(body)` for a 200, `Err(status)`
    /// for a failing status (a 429, in the test that needs one).
    async fn info(orders: Result<Value, u16>) -> (String, tokio::task::JoinHandle<()>) {
        let orders = Arc::new(Mutex::new(orders));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let handler = move |axum::Json(request): axum::Json<Value>| {
            let orders = orders.clone();
            async move {
                match request["type"].as_str().unwrap() {
                    "spotMetaAndAssetCtxs" => (
                        axum::http::StatusCode::OK,
                        axum::Json(super::super::hypercore_prices::test_market()),
                    ),
                    "metaAndAssetCtxs" => (
                        axum::http::StatusCode::OK,
                        axum::Json(json!([{"universe": []}, []])),
                    ),
                    "userAbstraction" => (axum::http::StatusCode::OK, axum::Json(json!("default"))),
                    "spotClearinghouseState" => (
                        axum::http::StatusCode::OK,
                        axum::Json(json!({"balances": []})),
                    ),
                    "clearinghouseState" => (
                        axum::http::StatusCode::OK,
                        axum::Json(
                            json!({"time": now(), "marginSummary": {"accountValue": "10.00"}, "assetPositions": []}),
                        ),
                    ),
                    "userNonFundingLedgerUpdates" => {
                        (axum::http::StatusCode::OK, axum::Json(json!([])))
                    }
                    "subAccounts" => (axum::http::StatusCode::OK, axum::Json(Value::Null)),
                    "frontendOpenOrders" => match orders.lock().unwrap().clone() {
                        Ok(body) => (axum::http::StatusCode::OK, axum::Json(body)),
                        Err(status) => (
                            axum::http::StatusCode::from_u16(status).unwrap(),
                            axum::Json(json!({"error": "busy"})),
                        ),
                    },
                    other => panic!("unexpected method {other}"),
                }
            }
        };
        let app = axum::Router::new().route("/", axum::routing::post(handler));
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (endpoint, server)
    }

    /// The extra call must never make the value read partial: a 429 on
    /// `frontendOpenOrders` alone leaves spot and perps exactly as fresh and complete.
    #[tokio::test]
    async fn an_orders_429_leaves_the_value_read_untouched() {
        let safe = Address::repeat_byte(4);
        let (endpoint, server) = info(Err(429)).await;
        let result = read_at("hyper-safe", safe, &endpoint, None).await;
        server.abort();
        let a = &result.accounts[0];
        assert!(a.spot.complete, "{:?}", a.spot.issues);
        assert!(
            a.native_perps.positions.complete,
            "{:?}",
            a.native_perps.positions.issues
        );
        assert_eq!(a.native_perps.reported_equity_usd.as_deref(), Some("10.00"));
        assert_eq!(a.open_orders.source, "unavailable");
        assert!(!a.open_orders.complete);
        assert_eq!(a.open_orders.issues, vec!["source_unavailable"]);
    }

    #[tokio::test]
    async fn open_orders_appear_on_the_master_account_with_their_words() {
        let safe = Address::repeat_byte(5);
        let rows = json!([{
            "coin": "ETH", "side": "B", "limitPx": "2324.2", "sz": "1.8189",
            "oid": 1, "isTrigger": false, "triggerPx": "0.0",
            "reduceOnly": false, "isPositionTpsl": false, "children": []
        }]);
        let (endpoint, server) = info(Ok(rows)).await;
        let result = read_at("hyper-safe", safe, &endpoint, None).await;
        server.abort();
        let a = &result.accounts[0];
        assert!(a.open_orders.complete, "{:?}", a.open_orders.issues);
        assert_eq!(a.open_orders.rows.len(), 1);
        assert_eq!(a.open_orders.rows[0].words, "Buy 1.8189 ETH at 2324.2 USDC");
    }
}

#[cfg(test)]
#[path = "hypercore_nav_determinism_tests.rs"]
pub(crate) mod hypercore_nav_determinism_tests;
#[cfg(test)]
#[path = "hypercore_v18i_tests.rs"]
mod hypercore_v18i_tests;
#[cfg(test)]
#[path = "hypercore_venue_tests.rs"]
mod hypercore_venue_tests;
#[cfg(test)]
#[path = "zz_acceptance_r28_11.rs"]
mod zz_acceptance_r28_11;

#[cfg(test)]
mod acceptance_extra_agents {
    //! Registered state is read back only from Hyperliquid's `extraAgents`: the
    //! loopback URL is honoured, a real agent parses, an empty list is a genuine "no
    //! agents" (Ok, not Err), and any malformed answer is Err, never a silent empty list.
    use super::*;
    use std::sync::{Arc, Mutex};

    async fn serve(body: Arc<Mutex<Value>>) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let handler = move |axum::Json(req): axum::Json<Value>| {
            let body = body.clone();
            async move {
                assert_eq!(req["type"], "extraAgents");
                (
                    axum::http::StatusCode::OK,
                    axum::Json(body.lock().unwrap().clone()),
                )
            }
        };
        let app = axum::Router::new().route("/", axum::routing::post(handler));
        let handle = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (endpoint, handle)
    }

    #[allow(clippy::await_holding_lock)] // the variable must stay set across the awaited work; that is the lock
    #[tokio::test]
    async fn registered_state_comes_only_from_a_well_formed_hyperliquid_list() {
        let safe = Address::repeat_byte(2);
        let agent = Address::repeat_byte(0xa1);
        let body = Arc::new(Mutex::new(json!([
            {"address": format!("{agent:#x}"), "name": "dialectic-safe-signer", "validUntil": 1_900_000_000_000u64}
        ])));
        let (endpoint, server) = serve(body.clone()).await;
        // Held for as long as this test sets the process-global variable.
        let _env = super::INFO_URL_ENV
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        // A non-loopback URL is refused by the guard: info_url falls back to the
        // real Info endpoint, never a caller-supplied host.
        unsafe {
            std::env::set_var("ORBIT_HYPERLIQUID_INFO_URL", "https://evil.example/info");
        }
        assert_eq!(info_url(), info_default());
        // Nor one whose name or user part only starts like a loopback address.
        for url in [
            "http://localhost.example.com/info",
            "http://127.0.0.1@evil.example/info",
        ] {
            unsafe { std::env::set_var("ORBIT_HYPERLIQUID_INFO_URL", url) };
            assert_eq!(info_url(), info_default(), "{url}");
        }

        // Honour the loopback mock.
        unsafe {
            std::env::set_var("ORBIT_HYPERLIQUID_INFO_URL", &endpoint);
        }
        assert_eq!(info_url(), endpoint);

        // A well-formed list yields the agent, its name and expiry.
        let (agents, _) = extra_agents(safe).await.expect("well-formed list");
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0].address, agent);
        assert_eq!(agents[0].name, "dialectic-safe-signer");
        assert_eq!(agents[0].valid_until_ms, Some(1_900_000_000_000));

        // An empty list is a genuine "no signer", Ok(empty) — not a failure.
        *body.lock().unwrap() = json!([]);
        let (empty, _) = extra_agents(safe).await.expect("empty is Ok");
        assert!(empty.is_empty());

        // A malformed shape (object, not array) is Err, never an empty list.
        *body.lock().unwrap() = json!({"agents": []});
        assert!(
            extra_agents(safe).await.is_err(),
            "object body must be a failed read"
        );

        // A zero-address row is no one's signer and is skipped; the rest of the list is kept.
        *body.lock().unwrap() = json!([
            {"address": format!("{:#x}", Address::ZERO), "name": "safe-operator"},
            {"address": format!("{agent:#x}"), "name": "dialectic-safe"}
        ]);
        let (agents, _) = extra_agents(safe).await.expect("a zero row is skipped");
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0].address, agent);
        *body.lock().unwrap() = json!([{"address": format!("{:#x}", Address::ZERO), "name": "x"}]);
        assert!(extra_agents(safe).await.expect("ok").0.is_empty());

        // An unparseable address is still Err, never a silent skip that
        // would shrink the list and read as a deregistration.
        *body.lock().unwrap() = json!([{"address": "0x12", "name": "x"}]);
        assert!(
            extra_agents(safe).await.is_err(),
            "an invalid address must fail the whole read"
        );

        unsafe {
            std::env::remove_var("ORBIT_HYPERLIQUID_INFO_URL");
        }
        server.abort();
    }

    /// "Nothing" needs both answers, complete and zero.
    #[test]
    fn an_account_holds_nothing_only_after_two_full_answers() {
        let spot = |rows: Value| json!({"balances": rows});
        let perp = |equity: &str, open: Value| json!({"assetPositions": open, "marginSummary": {"accountValue": equity}});
        let (empty, flat) = (spot(json!([])), perp("0.0", json!([])));
        let says = |s: Option<&Value>, p: Option<&Value>| super::holds_from(s, p);
        assert_eq!(says(Some(&empty), Some(&flat)), Some(false));
        let zero = spot(json!([{"coin": "USDC", "token": 0, "total": "0.0"}]));
        assert_eq!(says(Some(&zero), Some(&flat)), Some(false));
        let other = spot(json!([{"coin": "XYZ", "token": 77, "total": "0.5"}]));
        assert_eq!(says(Some(&other), Some(&flat)), Some(true));
        assert_eq!(says(Some(&other), None), Some(true));
        assert_eq!(says(None, Some(&perp("12.5", json!([])))), Some(true));
        assert_eq!(says(None, Some(&perp("0.0", json!([{}])))), Some(true));
        let odd = spot(json!([{"coin": "USDC", "token": 0, "total": null}]));
        for (s, p) in [
            (None, Some(&flat)),
            (Some(&empty), None),
            (Some(&odd), Some(&flat)),
            (Some(&json!({})), Some(&flat)),
            (Some(&empty), Some(&json!({}))),
        ] {
            assert_eq!(says(s, p), None, "{s:?} {p:?}");
        }
    }
}
#[cfg(test)]
#[path = "hypercore_unified_tests.rs"]
mod hypercore_unified_tests;
