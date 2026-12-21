//! The sleeves the chat answer and the owner page both read, computed once so
//! both say the same numbers. NAV = EVM DeFi + spot we can price + perp account
//! equity (+ transfers in flight); perp notional is exposure and is never added.
use super::{ORACLE_REFERENCE_CURRENCY, PortfolioDoc, Signed};
use crate::reads::hypercore::{ManagedCore, core_sleeves, usd_text};
use serde_json::{Value, json};

fn negate(value: Signed) -> Signed {
    if value.is_negative() {
        Signed::credit(value.abs())
    } else {
        Signed::debt(value.abs())
    }
}

/// The EVM side of the sleeves for the given Safe documents. DeFi is the
/// verified NAV minus priced idle balances minus the in-flight credit, so the
/// three always sum to the NAV the document reports; a document that is not
/// on the USD basis or not fully priced contributes nothing and one sentence.
pub struct EvmSleeves {
    pub defi: Signed,
    pub spot: Signed,
    pub bridges: Signed,
    /// False when any document could not be included exactly.
    pub verified: bool,
    /// Why not: a document on another accounting basis is exact in its own
    /// currency; an unpriced one has no exact total.
    pub non_usd: Option<String>,
    pub unpriced: bool,
    pub notes: Vec<String>,
}

pub fn evm_sleeves(docs: &[PortfolioDoc]) -> EvmSleeves {
    let mut out = EvmSleeves {
        defi: Signed::ZERO,
        spot: Signed::ZERO,
        bridges: Signed::ZERO,
        verified: true,
        non_usd: None,
        unpriced: false,
        notes: vec![],
    };
    for doc in docs {
        let chain = crate::kit_chain::canonicalize(&doc.chain);
        if doc.nav.currency != ORACLE_REFERENCE_CURRENCY || doc.nav.decimals != Some(18) {
            out.verified = false;
            out.non_usd.get_or_insert_with(|| doc.nav.currency.clone());
            out.notes
                .push(format!("Values on {chain} are not on the USD basis."));
            continue;
        }
        let Ok(nav) = Signed::parse_humanized(&doc.nav.amount, 18) else {
            out.verified = false;
            out.unpriced = true;
            out.notes
                .push(format!("Some holdings on {chain} are not priced yet."));
            continue;
        };
        let spot = Signed::sum(
            doc.idle_balances
                .iter()
                .filter_map(|b| b.value.as_deref())
                .filter_map(|v| Signed::parse_humanized(v, 18).ok()),
        );
        let bridges = Signed::sum(doc.bridges_in_flight.iter().filter_map(|b| b.value_raw));
        out.defi = Signed::sum([out.defi, nav, negate(spot), negate(bridges)]);
        out.spot = Signed::sum([out.spot, spot]);
        out.bridges = Signed::sum([out.bridges, bridges]);
    }
    out
}

pub struct Sleeves {
    pub defi: Signed,
    pub spot: Signed,
    pub perps: Signed,
    pub bridges: Signed,
    /// DeFi + spot + perp equity + in transit, when the EVM side is exact.
    pub total: Option<Signed>,
    /// Some counted input is estimated, stale, cached or missing.
    pub partial: bool,
    pub cached: bool,
    pub notes: Vec<String>,
    /// The EVM side is exact but in this other currency.
    pub evm_non_usd: Option<String>,
    /// Some EVM holding is not priced: there is no exact EVM total.
    pub evm_unpriced: bool,
    /// The Hyperliquid part is estimated, cached or missing.
    pub core_partial: bool,
    /// Some Hyperliquid balance is left out of the total (no price, or not read).
    pub core_left_out: bool,
    /// Core tokens Orbit could not confirm, each with whether the Safe holds a
    /// balance of it (only a held one makes the value partial).
    pub unconfirmed_tokens: Vec<crate::reads::hypercore::UnconfirmedToken>,
}

pub fn sleeves(docs: &[PortfolioDoc], core: &[ManagedCore], now_ms: u64) -> Sleeves {
    let evm = evm_sleeves(docs);
    let hl = core_sleeves(core, now_ms);
    let spot = Signed::sum([evm.spot, hl.spot]);
    let total = evm
        .verified
        .then(|| Signed::sum([evm.defi, spot, hl.perps, evm.bridges]));
    let mut notes = evm.notes;
    notes.extend(hl.notes);
    Sleeves {
        defi: evm.defi,
        spot,
        perps: hl.perps,
        bridges: evm.bridges,
        total,
        partial: !evm.verified || hl.partial,
        cached: hl.cached,
        notes,
        evm_non_usd: evm.non_usd,
        evm_unpriced: evm.unpriced,
        core_partial: hl.partial,
        core_left_out: hl.left_out,
        unconfirmed_tokens: hl.unconfirmed_tokens,
    }
}

impl Sleeves {
    pub fn to_json(&self) -> Value {
        json!({
            "defi_usd": self.defi.humanize(18),
            "spot_usd": self.spot.humanize(18),
            "perps_equity_usd": self.perps.humanize(18),
            "bridges_usd": self.bridges.humanize(18),
            "total_usd": self.total.map(|t| t.humanize(18)),
            "partial": self.partial,
            "cached": self.cached,
            "unverified": self.notes,
            "unconfirmed_tokens": self.unconfirmed_tokens,
            "rule": "Portfolio value = DeFi positions + spot balances we can price + perp account equity. Perp position sizes are exposure and are not added.",
        })
    }
}

/// What the fleet headline becomes and whether Hyperliquid Core's value is inside it.
///
/// The headline is replaced by the sleeve total only when the EVM side is exact
/// (`total` is `Some`) and the roll-up is verifiable; otherwise `nav.amount` stays
/// the EVM figure or `unverifiable` and Core sits outside it.
pub struct Headline {
    /// `Some` when `nav.amount` should be replaced by the sleeve total.
    pub amount: Option<String>,
    /// True only when Core was read AND its value landed in the headline.
    pub core_included: bool,
    /// Present when Core was read and stayed outside the headline: the one
    /// sentence that says so, for the answer's warnings.
    pub core_outside: Option<&'static str>,
}

pub fn headline(sleeves: &Sleeves, roll_up_verifiable: bool, core_read: bool) -> Headline {
    let amount = sleeves
        .total
        .filter(|_| roll_up_verifiable)
        .map(|t| t.humanize(18));
    let core_included = core_read && amount.is_some();
    Headline {
        core_outside: (core_read && !core_included).then_some(
            "Hyperliquid Core is NOT in the headline figure: the EVM side is not an exact USD \
             total. Core's own counted value is reported separately under `sleeves`.",
        ),
        amount,
        core_included,
    }
}

/// Whether this answer read Hyperliquid Core at all, and whether any of it could be counted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoreRead {
    /// No HyperEVM Safe in scope, so there is no Core to count.
    None,
    /// Core was asked and nothing came back (busy, unreachable, no account
    /// read): counting it would show its value as zero.
    Unavailable,
    /// At least one Core surface (spot or perps) was read, fresh or cached.
    Counted,
}

/// The pure half of [`core_read`]: `scopes` Safes were asked; each pair is
/// one account's (spot source, perp positions source).
pub fn core_read_from<'a>(
    scopes: usize,
    sources: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> CoreRead {
    if scopes == 0 {
        return CoreRead::None;
    }
    let read = |s: &str| matches!(s, "fresh" | "cached");
    if sources
        .into_iter()
        .any(|(spot, perps)| read(spot) || read(perps))
    {
        CoreRead::Counted
    } else {
        CoreRead::Unavailable
    }
}

pub fn core_read(core: &[ManagedCore]) -> CoreRead {
    core_read_from(
        core.len(),
        core.iter().flat_map(|scope| {
            scope
                .accounts
                .iter()
                .map(|a| (a.spot.source, a.native_perps.positions.source))
        }),
    )
}

/// What `nav.conservative` covers once the headline counts Hyperliquid.
pub const CONSERVATIVE_SCOPE: &str = "conservative is evm_amount minus the in-flight double count; \
     Hyperliquid is left out on purpose, so a limit that divides by NAV never uses the larger figure.";

/// One headline for a portfolio answer, single Safe or fleet. `target` is the
/// JSON object holding `nav` and `warnings`.
///
/// - `nav.amount` becomes the sleeve total (EVM + Hyperliquid perp equity +
///   priced spot) when the EVM side is exact;
/// - `nav.evm_amount` keeps the EVM-only figure;
/// - `nav.partial` says some counted input is estimated, cached or missing;
/// - `nav.core_included` is true only when Core's value is actually inside;
/// - `value_note` is one plain sentence whenever the figure needs one.
///
/// Display only: the `PortfolioDoc` policy reads is never touched.
pub fn apply_headline(target: &mut Value, sleeves: &Sleeves, core: CoreRead) -> Headline {
    let evm_amount = target["nav"]["amount"].clone();
    let verifiable = evm_amount != super::exposure::UNVERIFIABLE;
    let head = headline(sleeves, verifiable, core == CoreRead::Counted);
    if let Some(amount) = &head.amount {
        target["nav"]["amount"] = json!(amount);
    }
    let unpriced = sleeves.evm_unpriced || !verifiable;
    let replaced = head.amount.is_some();
    // "partial" and "estimate" only when part of the figure really is estimated,
    // cached, missing or unpriced; never beside an exact figure in another currency.
    let estimated = replaced && sleeves.core_partial;
    let partial = unpriced || estimated || core == CoreRead::Unavailable;
    target["nav"]["evm_amount"] = evm_amount;
    // `conservative` stays the EVM-only figure minus the in-flight double count: it
    // is the denominator every cap that divides by NAV uses, and the smaller figure
    // is the safe one. Said beside it so the two figures are not read as one scope.
    if head.core_included && target["nav"].get("conservative").is_some() {
        target["nav"]["conservative_scope"] = json!(CONSERVATIVE_SCOPE);
    }
    target["nav"]["partial"] = json!(partial);
    target["nav"]["core_included"] = json!(head.core_included);
    if let Some(outside) = head.core_outside
        && let Some(warnings) = target["warnings"].as_array_mut()
    {
        warnings.push(json!(outside));
    }
    let currency = sleeves
        .evm_non_usd
        .clone()
        .or_else(|| target["nav"]["currency"].as_str().map(str::to_owned))
        .unwrap_or_default();
    let note = if unpriced {
        Some(if core == CoreRead::Counted {
            "Some holdings are not priced yet, so there is no exact total; Hyperliquid's value \
             is listed separately."
                .to_owned()
        } else {
            "Some holdings are not priced yet, so there is no exact total.".to_owned()
        })
    } else if head.core_outside.is_some() {
        Some(format!(
            "This total is in {currency}, so Hyperliquid (valued in USD) is listed separately."
        ))
    } else if core == CoreRead::Unavailable {
        Some("Hyperliquid could not be read just now, so this total leaves it out.".to_owned())
    } else if estimated && sleeves.core_left_out {
        Some(
            "This total leaves out some Hyperliquid balances that have no price or could not \
             be read right now."
                .to_owned(),
        )
    } else if estimated {
        Some(
            "Part of this total is an estimate: some Hyperliquid figures could not be priced \
             exactly or come from an earlier read."
                .to_owned(),
        )
    } else {
        None
    };
    if let Some(note) = note {
        target["value_note"] = json!(note);
    }
    head
}

fn units(text: &str) -> String {
    let text = text.trim_start_matches('-');
    match text.split_once('.') {
        Some((whole, fraction)) => {
            let fraction = fraction.trim_end_matches('0');
            if fraction.is_empty() {
                whole.to_owned()
            } else {
                format!("{whole}.{fraction}")
            }
        }
        None => text.to_owned(),
    }
}

fn signed_usd(text: &str) -> Option<String> {
    let value = Signed::parse_humanized(text, 18).ok()?;
    Some(if value.is_negative() {
        usd_text(&value)
    } else {
        format!("+{}", usd_text(&value))
    })
}

/// The sentences the agent relays verbatim. The numbers are the sleeves above,
/// so chat and the owner page agree.
pub fn summary(sleeves: &Sleeves, core: &[ManagedCore]) -> Vec<String> {
    let mut positions = vec![];
    let mut notional = Signed::ZERO;
    let mut margin_only = false;
    // A unified account: the perp margin is part of the spot figure.
    let mut margin_in_spot = false;
    for scope in core {
        for account in &scope.accounts {
            if account.native_perps.counts_toward_nav {
                margin_only |= account.native_perps.reported_equity_usd.is_some();
            } else {
                margin_in_spot = true;
            }
            // The default dex, then each declared HIP-3 venue (its coins carry the venue's
            // prefix, e.g. `xyz:NVDA`).
            let books = std::iter::once(&account.native_perps)
                .chain(account.venues.iter().map(|v| &v.perps));
            for p in books.flat_map(|b| &b.positions.rows) {
                let size = units(&p.signed_size);
                if size == "0" {
                    continue;
                }
                let side = if p.signed_size.starts_with('-') {
                    "short"
                } else {
                    "long"
                };
                let mut text = format!("{} {side} {size} {}", p.coin, p.coin);
                if let Some(l) = &p.leverage {
                    text.push_str(&format!(" at {} {}×", l.kind, l.value));
                }
                if let Some(pnl) = p.unrealized_pnl_usd.as_deref().and_then(signed_usd) {
                    text.push_str(&format!(", PnL {pnl}"));
                }
                positions.push(text);
                if let Some(n) = p
                    .notional_usd
                    .as_deref()
                    .and_then(|n| Signed::parse_humanized(n, 18).ok())
                {
                    notional = Signed::sum([notional, n]);
                }
            }
        }
    }
    let total = match &sleeves.total {
        Some(t) if sleeves.partial => format!("about {}", usd_text(t)),
        Some(t) => usd_text(t),
        None => "not fully verified".to_owned(),
    };
    let defi = usd_text(&sleeves.defi);
    let spot = usd_text(&sleeves.spot);
    let perps = usd_text(&sleeves.perps);
    let mut first = if core.is_empty() {
        format!("Your portfolio is {total}: {defi} in DeFi and {spot} in spot.")
    } else if positions.is_empty() {
        if margin_only {
            format!(
                "Your portfolio is {total}: {defi} in DeFi, {spot} in spot and no open perp positions; {perps} sits as perp margin."
            )
        } else {
            format!(
                "Your portfolio is {total}: {defi} in DeFi, {spot} in spot and {perps} of perp equity on Hyperliquid."
            )
        }
    } else {
        format!(
            "Your portfolio is {total}: {defi} in DeFi, {spot} in spot and {perps} of perp equity on Hyperliquid ({} open position{}: {}). Perp notional {} is exposure, not value.",
            positions.len(),
            if positions.len() == 1 { "" } else { "s" },
            positions.join("; "),
            usd_text(&notional)
        )
    };
    if margin_in_spot && !positions.is_empty() {
        first.push_str(
            " Your Hyperliquid account is unified, so the margin behind its perp positions is \
             counted in spot.",
        );
    }
    if !sleeves.bridges.is_zero() {
        first.push_str(&format!(
            " {} is in transit between chains.",
            usd_text(&sleeves.bridges)
        ));
    }
    let mut out = vec![first];
    out.extend(sleeves.notes.iter().cloned());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn doc(nav: &str, idle: &str) -> PortfolioDoc {
        serde_json::from_value(json!({"machine":"a","chain":"base","as_of":"2026-09-17T00:00:00Z",
            "block":1,"data_age_seconds":0,"nav":{"amount":nav,"currency":ORACLE_REFERENCE_CURRENCY,"decimals":18},
            "idle_balances":[{"token":"USDC","amount":"2","value":idle}],"positions":[],"guardrails":{"operating_mode":"OPEN","max_swap_loss_bps":0,"paused":false,"suspended":false,
            "max_pos_increase_loss_bps":0,"max_pos_decrease_loss_bps":0,"instr_cooldown_s":0,"root":"0x0","root_matches_local_rootfile":true},
            "bridges_in_flight":[],"warnings":[]})).unwrap()
    }
    #[test]
    fn evm_sleeves_always_sum_to_the_reported_nav_and_name_what_they_skip() {
        let s = evm_sleeves(&[doc("10.5", "2"), doc("-1", "0")]);
        assert!(s.verified);
        assert_eq!(s.defi.humanize(18), "7.50");
        assert_eq!(s.spot.humanize(18), "2.00");
        assert_eq!(
            Signed::sum([s.defi, s.spot, s.bridges]).humanize(18),
            "9.50"
        );
        let u = evm_sleeves(&[doc("unverifiable", "2")]);
        assert!(!u.verified);
        assert_eq!(u.notes, vec!["Some holdings on base are not priced yet."]);
        let all = sleeves(&[doc("10.5", "2")], &[], 0);
        assert_eq!(all.total.unwrap().humanize(18), "10.50");
        assert!(!all.partial);
        assert_eq!(
            summary(&all, &[]),
            vec!["Your portfolio is $10.50: $8.50 in DeFi and $2.00 in spot."]
        );
        let json = all.to_json();
        assert_eq!(json["total_usd"], "10.50");
        assert_eq!(json["unverified"], json!([]));
    }

    // Where the headline is not replaced, Core is not reported as included.
    #[test]
    fn core_is_in_the_headline_only_when_the_headline_was_actually_replaced() {
        let exact = sleeves(&[doc("10.5", "2")], &[], 0);
        let unpriced = sleeves(&[doc("unverifiable", "2")], &[], 0);
        assert!(exact.total.is_some() && unpriced.total.is_none());

        // Exact EVM side, verifiable roll-up, Core read: it is in, and there
        // is nothing to warn about.
        let h = headline(&exact, true, true);
        assert_eq!(h.amount.as_deref(), Some("10.50"));
        assert!(h.core_included);
        assert!(h.core_outside.is_none());

        // The EVM side is not exact: the headline keeps the EVM figure, so
        // Core is outside it and the answer says so.
        let h = headline(&unpriced, true, true);
        assert!(h.amount.is_none() && !h.core_included);
        assert!(
            h.core_outside
                .is_some_and(|s| s.contains("NOT in the headline"))
        );

        // A sibling Safe could not be read, so the roll-up is unverifiable.
        // Even though this Safe's own sleeves are exact, nothing is folded in.
        let h = headline(&exact, false, true);
        assert!(h.amount.is_none() && !h.core_included);
        assert!(h.core_outside.is_some());

        // No HyperEVM Safe at all: not included, and no sentence about Core —
        // there is no Core to be outside anything.
        let h = headline(&exact, true, false);
        assert_eq!(h.amount.as_deref(), Some("10.50"));
        assert!(!h.core_included);
        assert!(h.core_outside.is_none());
    }

    fn with_core(evm_nav: &str, perps: &str, core_spot: &str, partial: bool) -> Sleeves {
        let mut s = sleeves(&[doc(evm_nav, "2")], &[], 0);
        let usd = |v: &str| Signed::parse_humanized(v, 18).unwrap();
        s.perps = usd(perps);
        s.spot = Signed::sum([s.spot, usd(core_spot)]);
        s.total = s
            .total
            .map(|t| Signed::sum([t, usd(perps), usd(core_spot)]));
        s.partial = s.partial || partial;
        s.core_partial = partial;
        s
    }
    fn single(nav: &str) -> Value {
        json!({"nav":{"amount":nav,"currency":ORACLE_REFERENCE_CURRENCY,"decimals":18},"warnings":[]})
    }

    // The single-Safe headline includes Hyperliquid (perp equity + priced spot);
    // the EVM-only figure stays as nav.evm_amount.
    #[test]
    fn the_single_safe_headline_counts_hyperliquid_and_keeps_the_evm_figure() {
        let mut v = single("10.5");
        let s = with_core("10.5", "1.00", "5.00", false);
        let h = apply_headline(&mut v, &s, CoreRead::Counted);
        assert_eq!(v["nav"]["amount"], "16.50");
        assert_eq!(v["nav"]["evm_amount"], "10.5");
        assert_eq!(v["nav"]["core_included"], true);
        assert_eq!(v["nav"]["partial"], false);
        assert!(h.core_included);
        assert!(v.get("value_note").is_none(), "nothing to explain: {v}");
        assert_eq!(v["warnings"], json!([]));
        // A single Safe has no conservative figure, so nothing is said of it.
        assert!(v["nav"].get("conservative_scope").is_none(), "{v}");
        // Display only: the currency and decimals stay as policy reads them.
        assert_eq!(v["nav"]["currency"], ORACLE_REFERENCE_CURRENCY);
        assert_eq!(v["nav"]["decimals"], 18);
    }

    // The fleet's conservative figure keeps its EVM-only scope (the denominator
    // caps use) and says so once Hyperliquid is counted.
    #[test]
    fn the_conservative_figure_keeps_its_scope_and_says_so() {
        let mut v = json!({"nav":{"amount":"10.5","conservative":"10.5","currency":ORACLE_REFERENCE_CURRENCY,"decimals":18},"warnings":[]});
        let s = with_core("10.5", "1.00", "5.00", false);
        apply_headline(&mut v, &s, CoreRead::Counted);
        assert_eq!(v["nav"]["amount"], "16.50");
        assert_eq!(v["nav"]["conservative"], "10.5", "never widened");
        assert_eq!(v["nav"]["conservative_scope"], CONSERVATIVE_SCOPE);
        // Without Hyperliquid in the headline the two share a scope: no note.
        let mut v = json!({"nav":{"amount":"10.5","conservative":"10.5","currency":ORACLE_REFERENCE_CURRENCY,"decimals":18},"warnings":[]});
        apply_headline(&mut v, &with_core("10.5", "0", "0", false), CoreRead::None);
        assert!(v["nav"].get("conservative_scope").is_none(), "{v}");
    }

    // Sleeves count unified spot once; the headline must be exactly the sleeve
    // total, never a second sum.
    #[test]
    fn the_headline_is_the_sleeve_total_and_never_adds_core_again() {
        let mut v = single("10.5");
        let s = with_core("10.5", "0", "5.00", false);
        apply_headline(&mut v, &s, CoreRead::Counted);
        assert_eq!(v["nav"]["amount"], s.total.unwrap().humanize(18));
        assert_eq!(v["nav"]["amount"], "15.50");
    }

    // Marked partial when something is unpriced, with one plain note.
    #[test]
    fn an_unpriced_part_marks_the_headline_partial_with_a_plain_note() {
        let mut v = single("10.5");
        let s = with_core("10.5", "1.00", "0", true);
        apply_headline(&mut v, &s, CoreRead::Counted);
        assert_eq!(v["nav"]["amount"], "11.50");
        assert_eq!(v["nav"]["partial"], true);
        assert_eq!(v["nav"]["core_included"], true);
        let note = v["value_note"].as_str().unwrap();
        assert!(note.contains("estimate"), "{note}");
        assert!(
            !note.contains('`') && !note.contains("nav"),
            "plain: {note}"
        );
    }

    // A Hyperliquid balance with no price is left out of the total, not estimated:
    // the note says something is missing, never "estimate" (#83).
    #[test]
    fn a_left_out_balance_says_it_is_missing_not_an_estimate() {
        let mut v = single("10.5");
        let mut s = with_core("10.5", "1.00", "0", true);
        s.core_left_out = true;
        apply_headline(&mut v, &s, CoreRead::Counted);
        assert_eq!(v["nav"]["amount"], "11.50");
        assert_eq!(v["nav"]["partial"], true);
        let note = v["value_note"].as_str().unwrap();
        assert!(note.contains("leaves out"), "{note}");
        assert!(!note.contains("estimate"), "{note}");
    }

    // A rate-limited Hyperliquid read counted nothing: the headline never claims
    // Core is in it, and never shows a bare figure.
    #[test]
    fn an_unreadable_hyperliquid_is_never_shown_as_included() {
        let mut v = single("10.5");
        let s = with_core("10.5", "0", "0", true);
        let h = apply_headline(&mut v, &s, CoreRead::Unavailable);
        assert!(!h.core_included);
        assert_eq!(v["nav"]["core_included"], false);
        assert_eq!(v["nav"]["amount"], "10.50");
        assert_eq!(v["nav"]["partial"], true);
        let note = v["value_note"].as_str().unwrap();
        assert!(note.contains("Hyperliquid"), "{note}");
        assert!(note.contains("leaves it out"), "{note}");
    }

    // The EVM side is not exact: nav.amount keeps the EVM answer, Core stays
    // outside it, and both the warning and the note say so.
    #[test]
    fn an_inexact_evm_side_keeps_core_outside_and_says_so() {
        let mut v = single("unverifiable");
        let mut s = with_core("10.5", "1.00", "0", false);
        s.total = None;
        s.partial = true;
        apply_headline(&mut v, &s, CoreRead::Counted);
        assert_eq!(v["nav"]["amount"], "unverifiable");
        assert_eq!(v["nav"]["evm_amount"], "unverifiable");
        assert_eq!(v["nav"]["core_included"], false);
        assert!(
            v["warnings"][0]
                .as_str()
                .unwrap()
                .contains("NOT in the headline")
        );
        assert!(v["value_note"].as_str().unwrap().contains("Hyperliquid"));
    }

    // A Safe on any other chain: the headline is its own exact total and
    // nothing mentions Hyperliquid.
    #[test]
    fn a_safe_without_hyperliquid_gets_no_core_wording() {
        let mut v = single("10.5");
        let s = sleeves(&[doc("10.5", "2")], &[], 0);
        apply_headline(&mut v, &s, CoreRead::None);
        assert_eq!(v["nav"]["amount"], "10.50");
        assert_eq!(v["nav"]["core_included"], false);
        assert!(v.get("value_note").is_none());
        assert_eq!(v["warnings"], json!([]));
    }

    /// An exact figure in another accounting currency is never called partial or an
    /// estimate; with Hyperliquid read, the note gives the reason it is listed separately.
    #[test]
    fn an_exact_figure_in_another_currency_is_never_an_estimate() {
        let mut usdc = doc("10.5", "2");
        usdc.nav.currency = "USDC".into();
        usdc.nav.decimals = Some(6);
        let s = sleeves(std::slice::from_ref(&usdc), &[], 0);
        let mut v = json!({"nav":{"amount":"10.5","currency":"USDC","decimals":6},"warnings":[]});
        apply_headline(&mut v, &s, CoreRead::None);
        assert_eq!(v["nav"]["amount"], "10.5");
        assert_eq!(v["nav"]["partial"], false, "{v}");
        assert!(v.get("value_note").is_none(), "{v}");

        let mut v = json!({"nav":{"amount":"10.5","currency":"USDC","decimals":6},"warnings":[]});
        apply_headline(&mut v, &s, CoreRead::Counted);
        assert_eq!(v["nav"]["amount"], "10.5");
        assert_eq!(v["nav"]["partial"], false, "{v}");
        assert_eq!(v["nav"]["core_included"], false);
        let note = v["value_note"].as_str().unwrap();
        assert_eq!(
            note,
            "This total is in USDC, so Hyperliquid (valued in USD) is listed separately."
        );
        assert!(!note.contains("estimate"));
    }

    /// A USDC-basis HyperEVM Safe whose Hyperliquid read failed still says the
    /// Hyperliquid part could not be read.
    #[test]
    fn another_currency_with_an_unreadable_hyperliquid_says_so() {
        let mut usdc = doc("10.5", "2");
        usdc.nav.currency = "USDC".into();
        usdc.nav.decimals = Some(6);
        let s = sleeves(std::slice::from_ref(&usdc), &[], 0);
        let mut v = json!({"nav":{"amount":"10.5","currency":"USDC","decimals":6},"warnings":[]});
        apply_headline(&mut v, &s, CoreRead::Unavailable);
        assert_eq!(v["nav"]["amount"], "10.5");
        assert_eq!(v["nav"]["core_included"], false);
        assert_eq!(
            v["value_note"],
            "Hyperliquid could not be read just now, so this total leaves it out."
        );
    }

    /// No total at all is "not priced yet", never "estimate".
    #[test]
    fn an_unverifiable_figure_says_there_is_no_exact_total() {
        let s = sleeves(&[doc("unverifiable", "2")], &[], 0);
        let mut v = single("unverifiable");
        apply_headline(&mut v, &s, CoreRead::None);
        assert_eq!(v["nav"]["amount"], "unverifiable");
        assert_eq!(v["nav"]["partial"], true);
        let note = v["value_note"].as_str().unwrap();
        assert_eq!(
            note,
            "Some holdings are not priced yet, so there is no exact total."
        );
        assert!(!note.contains("estimate"));
    }

    /// An exact figure is never accompanied by an estimate note.
    #[test]
    fn no_note_or_partial_flag_beside_an_exact_figure() {
        for core in [CoreRead::None, CoreRead::Counted] {
            let mut v = single("10.5");
            let s = with_core("10.5", "1.00", "0", false);
            apply_headline(&mut v, &s, core);
            assert_eq!(v["nav"]["partial"], false);
            assert!(v.get("value_note").is_none(), "{v}");
        }
    }

    #[test]
    fn core_counts_only_when_some_surface_was_actually_read() {
        assert_eq!(core_read_from(0, []), CoreRead::None);
        // A Safe whose Core read found no account at all was still asked.
        assert_eq!(core_read_from(1, []), CoreRead::Unavailable);
        assert_eq!(
            core_read_from(1, [("unavailable", "unavailable")]),
            CoreRead::Unavailable
        );
        assert_eq!(
            core_read_from(1, [("unavailable", "cached")]),
            CoreRead::Counted
        );
        assert_eq!(
            core_read_from(1, [("fresh", "unavailable")]),
            CoreRead::Counted
        );
    }
}
