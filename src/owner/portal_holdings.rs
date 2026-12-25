//! Everything the paired owner's wallets hold, for the portal snapshot: the owner page's own rows
//! (web/src/console/portfolioModel.ts and coreRows.ts) from the readings Orbit already has. Nothing
//! here reads a chain or Hyperliquid: each wallet's saved reading, and the last Hyperliquid reading
//! this Orbit made. What has no reading is named in `not_read`.
//!
//! The two are read at different times, so money moved between them could count twice or not at
//! all. A reading too old for the other is shown as last known, with its own time; one from before
//! a move Orbit made is left out and named in `not_read`.

use std::collections::BTreeSet;

use alloy::primitives::Address;

use crate::bridges::transfer_check::TransferCheck;
use crate::portal::snapshot::{Holding, HoldingKind, Holdings, NotRead, Priced, WalletCheck};
use crate::portfolio::left_out::LeftOut;
use crate::portfolio::{
    ORACLE_REFERENCE_CURRENCY, PortfolioDoc, PositionEntry, Signed, TRANSFERS_UNREADABLE,
    VALUATION_ACCOUNTING, VALUATION_RECEIPT_TOKEN, VALUATION_UNPRICED,
    display_price::IndicativeValue,
};
use crate::reads::hypercore_holdings::{HlItem, HlReading, MOVE_SETTLE_S, last_move, last_reading};
use crate::tools::Service;

/// Hyperliquid and wallet readings further apart than this are not one picture of the money.
pub(crate) const TOGETHER_S: i64 = 300;

/// One configured wallet with its saved reading, `None` when there is none.
pub(crate) struct WalletReading {
    pub name: String,
    pub chain: Option<u64>,
    pub safe: Address,
    pub owned: bool,
    pub doc: Option<PortfolioDoc>,
    /// The last Hyperliquid reading; asked for on HyperEVM only.
    pub hyperliquid: Option<HlReading>,
    /// When Orbit last moved money between Hyperliquid and this wallet.
    pub moved: Option<i64>,
    /// Not set up with Orbit: named beside the total, never a missing reading.
    pub left_out: Option<LeftOut>,
    pub transfer_check: Option<TransferCheck>,
}

pub(crate) async fn gather(service: &Service, owned: &[String], now: i64) -> Holdings {
    let machines = service.settings().machines.clone();
    let left_out = service.left_out_wallets();
    let checks = service.transfer_checks();
    let mut seen = BTreeSet::new();
    let mut wallets = Vec::new();
    // An owned name first, so a second name for the same wallet can't hide it.
    let mut names: Vec<&String> = machines.keys().collect();
    names.sort_by_key(|n| !owned.contains(n));
    for name in names {
        let cfg = &machines[name];
        let chain = crate::chain::chain_id_for(&cfg.chain);
        if cfg.safe.is_zero() || !seen.insert((chain, cfg.chain.clone(), cfg.safe)) {
            continue;
        }
        let doc = service.saved_portfolio(name).await;
        let on_hyperevm = chain == Some(crate::portal::HYPEREVM_CHAIN_ID);
        wallets.push(WalletReading {
            name: name.clone(),
            chain,
            safe: cfg.safe,
            owned: owned.contains(name),
            doc,
            hyperliquid: on_hyperevm.then(|| last_reading(cfg.safe)).flatten(),
            moved: on_hyperevm
                .then(|| last_move(&service.pipeline().indexer, cfg.safe))
                .flatten(),
            left_out: left_out.iter().find(|l| l.safe == *name).cloned(),
            transfer_check: checks.get(name).copied(),
        });
    }
    holdings(&wallets, now)
}

fn usd(v: &str) -> Option<Signed> {
    Signed::parse_humanized(v, 18).ok()
}

fn nonzero(v: Option<&str>) -> bool {
    v.is_some_and(|v| usd(v).is_none_or(|v| !v.is_zero()))
}

/// An unsigned plain decimal, or nothing.
fn amount(v: Option<&str>) -> Option<String> {
    let v = v?;
    let digits = v.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    (digits
        && v.bytes().filter(|b| *b == b'.').count() <= 1
        && !v.starts_with('.')
        && !v.is_empty())
    .then(|| v.to_owned())
}

/// The last good price, used only when there is no current one.
fn last_known(v: Option<&IndicativeValue>, chain: &str, token: Option<&str>) -> Option<Signed> {
    let v = v?;
    let same_token =
        token.is_none_or(|t| t.eq_ignore_ascii_case(&format!("{:#x}", v.price.identity.token)));
    (v.source == "last_good_module_oracle_display_only"
        && v.price.identity.chain == chain
        && v.age_seconds >= 0
        && same_token)
        .then(|| usd(&v.amount))
        .flatten()
        .filter(|v| !v.is_negative())
}

/// A position's value as the owner page reads it: signed, a loan below zero. `Err` when the
/// reported sign contradicts `is_debt`.
fn position_value(p: &PositionEntry) -> Result<Option<Signed>, ()> {
    if p.unit.is_some() || p.valuation_source == VALUATION_UNPRICED {
        return Ok(None);
    }
    let value = match p.exposure_raw {
        Some(raw) => Some(raw),
        None if matches!(
            p.valuation_source.as_str(),
            VALUATION_ACCOUNTING | VALUATION_RECEIPT_TOKEN
        ) =>
        {
            usd(&p.value)
                .filter(|v| !v.is_negative())
                .map(|v| Signed::with_is_debt(v.abs(), p.is_debt))
        }
        None => None,
    };
    match value {
        Some(v) if !v.is_zero() && v.is_negative() != p.is_debt => Err(()),
        v => Ok(v),
    }
}

fn proven_empty(p: &PositionEntry) -> bool {
    p.display
        .holding_evidence
        .as_ref()
        .is_some_and(|e| e.state == "zero")
        && !nonzero(p.display.quantity.as_deref())
        && p.exposure_raw.is_none_or(|v| v.is_zero())
        && !nonzero(Some(&p.value))
}

/// Money on its way counts only when its destination network has none of the configured wallets
/// (web `externalTransitCredit`): otherwise it may already be in one of them.
fn transit_counts(wallets: &[WalletReading], doc: &PortfolioDoc, op_id: &str, dest: u64) -> bool {
    dest > 0
        && doc
            .bridges_in_flight
            .iter()
            .filter(|b| b.op_id == op_id)
            .count()
            == 1
        && wallets
            .iter()
            .all(|w| w.doc.is_some() && w.chain.is_some_and(|c| c != dest))
}

fn read_at(doc: &PortfolioDoc, now: i64) -> i64 {
    chrono::DateTime::parse_from_rfc3339(&doc.as_of)
        .map_or(now.saturating_sub(doc.data_age_seconds), |t| t.timestamp())
}

/// How one wallet's reading and its Hyperliquid reading go together.
#[derive(Debug, Default, PartialEq, Eq)]
struct Apart {
    /// Left out: from before a move the other may already show.
    wallet_out: bool,
    hyperliquid_out: bool,
    /// Counted as last known: too old to add as current.
    wallet_old: bool,
    hyperliquid_old: bool,
}

fn apart(w: &WalletReading, now: i64) -> Apart {
    let Some((hl, hl_at)) = w
        .hyperliquid
        .as_ref()
        .and_then(|hl| Some((hl, hl.read_at()?)))
    else {
        return Apart::default();
    };
    let doc_at = w.doc.as_ref().map(|d| read_at(d, now));
    let before_move = |at: i64| {
        w.moved
            .is_some_and(|m| at < m.saturating_add(MOVE_SETTLE_S))
    };
    // The page adds its own current stablecoin balances, so a Hyperliquid reading from before the
    // move is left out even when Orbit's wallet reading is as old.
    let hyperliquid_out = before_move(hl_at);
    let wallet_out = !hyperliquid_out && doc_at.is_some_and(before_move);
    // An account that holds nothing has nothing to count twice.
    let hyperliquid_old = !hyperliquid_out && hl.holds() && now.saturating_sub(hl_at) > TOGETHER_S;
    let wallet_old = !hyperliquid_out
        && !wallet_out
        && hl.holds()
        && doc_at.is_some_and(|at| hl_at.saturating_sub(at) > TOGETHER_S);
    Apart {
        wallet_out,
        hyperliquid_out,
        wallet_old,
        hyperliquid_old,
    }
}

pub(crate) fn holdings(wallets: &[WalletReading], now: i64) -> Holdings {
    let mut out = Holdings {
        v: 1,
        rows: Vec::new(),
        not_read: Vec::new(),
        left_out: Vec::new(),
        transfer_checks: Vec::new(),
        more: 0,
        complete: true,
    };
    for w in wallets.iter().filter(|w| w.owned) {
        let Some(chain) = w.chain else {
            out.complete = false;
            continue;
        };
        let safe = format!("{:#x}", w.safe);
        let missing = |what: &'static str, account: Option<String>| NotRead {
            chain,
            safe: safe.clone(),
            wallet: w.name.clone(),
            account,
            what,
        };
        if let Some(check) = w.transfer_check {
            out.transfer_checks.push(WalletCheck {
                chain,
                safe: safe.clone(),
                state: check,
            });
            out.complete = false;
        }
        if let Some(left_out) = &w.left_out {
            out.complete &= !left_out.leaves_a_gap();
            out.left_out.push(left_out.clone());
            continue;
        }
        let apart = apart(w, now);
        out.complete &= !apart.wallet_old && !apart.hyperliquid_old;
        match w.doc.as_ref().filter(|_| !apart.wallet_out) {
            Some(doc) => {
                let start = out.rows.len();
                wallet_rows(wallets, w, doc, chain, &safe, now, &mut out);
                if apart.wallet_old {
                    for r in &mut out.rows[start..] {
                        if r.priced == Priced::Now {
                            r.priced = Priced::LastKnown;
                        }
                    }
                }
                if doc.warnings.iter().any(|w| w == TRANSFERS_UNREADABLE) {
                    out.not_read.push(missing("transfers", None));
                }
            }
            None => out.not_read.push(missing("wallet", None)),
        }
        if chain != crate::portal::HYPEREVM_CHAIN_ID {
            continue;
        }
        let Some(hl) = w.hyperliquid.as_ref().filter(|_| !apart.hyperliquid_out) else {
            out.not_read.push(missing("hyperliquid", None));
            continue;
        };
        out.complete &= !hl.partial;
        for account in &hl.not_read {
            out.not_read
                .push(missing("hyperliquid", Some(account.clone())));
        }
        for r in &hl.rows {
            let (kind, item) = match r.item {
                HlItem::Spot { token } => (HoldingKind::HlSpot, format!("spot:{token}")),
                HlItem::Equity { dex } => (HoldingKind::HlEquity, format!("equity:{dex}")),
            };
            out.rows.push(Holding {
                id: format!("{chain}:{safe}:hl:{}:{item}", r.account),
                chain,
                safe: safe.clone(),
                wallet: w.name.clone(),
                account: Some(r.account.clone()),
                kind,
                name: r.name.clone(),
                asset: Some(r.asset.clone()),
                asset_address: None,
                // Borrowed USDC is a negative balance: the value carries the sign, not the size.
                amount: amount(r.units.as_deref().map(|u| u.strip_prefix('-').unwrap_or(u))),
                protocol: None,
                group: None,
                value_usd: r.value.map(|v| v.humanize(18)),
                priced: match (r.value, r.last_known || apart.hyperliquid_old) {
                    (None, _) => Priced::No,
                    (Some(_), true) => Priced::LastKnown,
                    (Some(_), false) => Priced::Now,
                },
                counted: r.counted,
                as_of: r.at_unix,
            });
        }
    }
    out.complete &= out.not_read.is_empty()
        && out
            .rows
            .iter()
            .all(|r| r.kind != HoldingKind::InTransit && (!r.counted || r.priced == Priced::Now));
    out
}

fn wallet_rows(
    wallets: &[WalletReading],
    w: &WalletReading,
    doc: &PortfolioDoc,
    chain: u64,
    safe: &str,
    now: i64,
    out: &mut Holdings,
) {
    let start = out.rows.len();
    let as_of = read_at(doc, now);
    // Values add up only in US dollars.
    let dollars = doc.nav.currency == ORACLE_REFERENCE_CURRENCY && doc.nav.decimals == Some(18);
    if !dollars || doc.nav.amount.parse::<f64>().is_err() {
        out.complete = false;
    }
    let mut ids = BTreeSet::new();
    let mut consistent = true;
    let row = |id: String, kind: HoldingKind, name: String| Holding {
        id: format!("{chain}:{safe}:{id}"),
        chain,
        safe: safe.to_owned(),
        wallet: w.name.clone(),
        account: None,
        kind,
        name,
        asset: None,
        asset_address: None,
        amount: None,
        protocol: None,
        group: None,
        value_usd: None,
        priced: Priced::No,
        counted: true,
        as_of,
    };
    let valued = |r: &mut Holding, now: Option<Signed>, last: Option<Signed>| {
        let (value, priced) = match (now, last) {
            _ if !dollars => return,
            (Some(v), _) => (v, Priced::Now),
            (None, Some(v)) => (v, Priced::LastKnown),
            (None, None) => return,
        };
        // A loan's own kind subtracts it, so its value is never below zero.
        r.value_usd = Some(Signed::credit(value.abs()).humanize(18));
        r.priced = priced;
    };
    for p in doc.positions.iter().filter(|p| !proven_empty(p)) {
        let kind = if p.is_debt {
            HoldingKind::Loan
        } else {
            HoldingKind::Position
        };
        let name = [
            p.display.display_label.as_deref(),
            Some(p.label.as_str()),
            Some(p.position_id.as_str()),
        ]
        .into_iter()
        .flatten()
        .find(|s| !s.is_empty())
        .unwrap_or_default()
        .to_owned();
        let mut r = row(
            format!("position:{}", p.position_id.to_ascii_lowercase()),
            kind,
            name,
        );
        consistent &= ids.insert(r.id.clone());
        r.asset = p.display.quantity_unit.clone();
        r.amount = amount(p.display.quantity.as_deref());
        r.protocol = p.protocol.clone();
        r.group = p
            .display
            .holding_id
            .as_ref()
            .map(|g| format!("{chain}:{safe}:{g}"));
        let value = position_value(p).unwrap_or_else(|()| {
            consistent = false;
            None
        });
        let last = last_known(p.display.indicative_value.as_ref(), &doc.chain, None);
        valued(&mut r, value, last);
        out.rows.push(r);
    }
    for (i, b) in doc.idle_balances.iter().enumerate() {
        let address = b.address.as_ref().map(|a| a.to_ascii_lowercase());
        let id = address.clone().unwrap_or_else(|| i.to_string());
        let mut r = row(format!("token:{id}"), HoldingKind::Token, b.token.clone());
        consistent &= ids.insert(r.id.clone());
        let value = b.value.as_deref().and_then(usd);
        // Nothing held: no row.
        if value.is_some_and(|v| v.is_zero()) && !nonzero(Some(&b.amount)) {
            continue;
        }
        r.asset = Some(b.token.clone());
        r.amount = amount(Some(&b.amount));
        let last = address
            .as_deref()
            .and_then(|a| last_known(b.indicative_value.as_ref(), &doc.chain, Some(a)));
        valued(&mut r, value.filter(|v| !v.is_negative()), last);
        r.asset_address = address;
        out.rows.push(r);
    }
    for b in &doc.bridges_in_flight {
        // Counted at the Safe that received it: no second line with 0. Only if the reading of
        // that network on this page is older does the line stay, with the amount.
        let there = b.counted_there.as_ref();
        if there.is_some_and(|there| {
            !wallets.iter().any(|w| {
                w.chain == Some(b.dest_chain_id)
                    && w.doc.as_ref().is_some_and(|d| d.block < there.block)
            })
        }) {
            continue;
        }
        let mut r = row(
            format!("transfer:{}", b.op_id.to_ascii_lowercase()),
            HoldingKind::InTransit,
            format!(
                "On its way to {}",
                super::onchain_pause::network_name(&b.dest_chain)
            ),
        );
        r.counted = transit_counts(wallets, doc, &b.op_id, b.dest_chain_id);
        valued(&mut r, there.map(|t| t.value).or(b.value_raw), None);
        out.rows.push(r);
    }
    // A reading that contradicts itself is shown, never added (web `displayEligible`).
    if !consistent {
        out.complete = false;
        out.rows[start..].iter_mut().for_each(|r| r.counted = false);
    }
}

#[cfg(test)]
#[path = "portal_holdings_tests.rs"]
mod tests;
