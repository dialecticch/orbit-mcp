//! May the agent renew this period on the owner's standing consent? Pure: the caller supplies
//! the signed consent and the fresh, signature-verified quote. The renewal itself is the
//! existing one-period path; nothing here approves or collects.

use crate::onboard::subscription_consent::Quote;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Renew,
    /// Stop: the plan or the price is outside what the owner signed.
    AskOwner(Ask),
    /// This period already has its one payment. Nothing to do and nothing to ask: the next
    /// renewal may run from `from` (unix seconds).
    NotYet {
        from: i64,
    },
}

/// Why the owner is asked: a typed cause beside the plain sentence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ask {
    pub code: &'static str,
    pub reason: String,
}

impl Ask {
    pub fn new(code: &'static str, reason: impl Into<String>) -> Self {
        Self {
            code,
            reason: reason.into(),
        }
    }
    /// No payment on record for this plan.
    pub fn first_renewal() -> Self {
        Self::new(FIRST_RENEWAL, FIRST_NEEDS_OWNER)
    }
    /// Orbit's payment record cannot be read.
    pub fn record_unreadable() -> Self {
        Self::new(RECORD_UNREADABLE, UNREADABLE_RECORD)
    }
}

pub use super::paid_progress::OWNER_ROUTE;

pub const PERIOD_CHANGED: &str = "period_changed";
pub const PRICE_CHANGED: &str = "price_changed";
pub const TIER_CHANGED: &str = "tier_changed";
pub const CURRENCY_CHANGED: &str = "currency_changed";
pub const ABOVE_SIGNED_MAX: &str = "above_signed_max";
pub const FIRST_RENEWAL: &str = "first_renewal";
pub const RECORD_UNREADABLE: &str = "record_unreadable";
pub const PERIOD_UNUSABLE: &str = "period_unusable";
/// The mandate stopped consenting to automatic renewal while a renewal ran.
pub const CONSENT_WITHDRAWN: &str = "consent_withdrawn";

pub fn decide(consent_tier: &str, consent_max: &str, quote: &Quote) -> Decision {
    if quote.terms.tier_id != consent_tier {
        return Decision::AskOwner(Ask::new(
            TIER_CHANGED,
            format!(
                "The signed automatic renewal is for the {consent_tier} plan; this renewal is for \
                 {}. Ask the owner before paying.",
                quote.terms.tier_id
            ),
        ));
    }
    if quote.terms.token.parse::<alloy::primitives::Address>().ok()
        != Some(crate::onboard::subscribe::USDC)
    {
        return Decision::AskOwner(Ask::new(
            CURRENCY_CHANGED,
            "This renewal is priced in a different currency than the signed automatic renewal. \
             Ask the owner before paying.",
        ));
    }
    let (Ok(max), Ok(price)) = (
        crate::portfolio::Signed::parse_units(consent_max, 6),
        quote.terms.amount_raw.parse::<alloy::primitives::U256>(),
    ) else {
        return Decision::AskOwner(Ask::new(
            ABOVE_SIGNED_MAX,
            "The renewal price could not be compared with the signed maximum. Ask the owner \
             before paying.",
        ));
    };
    if price > max {
        return Decision::AskOwner(Ask::new(
            ABOVE_SIGNED_MAX,
            format!(
                "One period now costs {} {}, above the {consent_max} the owner signed for. Ask \
                 the owner before paying.",
                quote.terms.amount_human, quote.terms.token_symbol
            ),
        ));
    }
    Decision::Renew
}

/// Said when Orbit's own payment record is unreadable.
pub const UNREADABLE_RECORD: &str = "Orbit's record of past payments for this plan cannot be read. \
     Ask the owner before paying.";

/// Said when Orbit has no payment record for this plan.
pub const FIRST_NEEDS_OWNER: &str = "The first renewal after this update needs your approval. \
     Later renewals are automatic.";

/// A period in plain days, hours or minutes.
pub fn plain_period(s: u64) -> String {
    let (n, unit) = if s.is_multiple_of(86_400) {
        (s / 86_400, "day")
    } else if s.is_multiple_of(3_600) {
        (s / 3_600, "hour")
    } else if s.is_multiple_of(60) {
        (s / 60, "minute")
    } else {
        (s, "second")
    };
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
}

/// How a quote's terms compare with the payment Orbit last recorded for the plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TermsChange {
    Same,
    /// A longer or equal period at the same or a lower price: the renewal stays automatic.
    Automatic,
    /// A shorter period or a higher price: the owner decides.
    Owner(Ask),
}

/// Compare the quoted period and price with the stored ones. A price that cannot be read as a
/// number counts as higher.
pub fn terms_change(
    terms: &crate::onboard::subscribe::QuotedTier,
    l: &crate::onboard::paid_progress::SendLedger,
) -> TermsChange {
    use alloy::primitives::U256;
    if terms.period_s < l.period_s {
        return TermsChange::Owner(Ask::new(
            PERIOD_CHANGED,
            format!(
                "The {} plan now renews every {} instead of every {}. Ask the owner before paying.",
                terms.tier_id,
                plain_period(terms.period_s),
                plain_period(l.period_s)
            ),
        ));
    }
    let not_higher = terms.amount_raw == l.amount_raw
        || matches!(
            (terms.amount_raw.parse::<U256>(), l.amount_raw.parse::<U256>()),
            (Ok(now), Ok(before)) if now <= before
        );
    if !not_higher {
        return TermsChange::Owner(Ask::new(
            PRICE_CHANGED,
            format!(
                "The {} plan's price changed since the last payment (now {} {}). Ask the owner \
                 before paying.",
                terms.tier_id, terms.amount_human, terms.token_symbol
            ),
        ));
    }
    if terms.period_s == l.period_s && terms.amount_raw == l.amount_raw {
        TermsChange::Same
    } else {
        TermsChange::Automatic
    }
}

/// Orbit's own payment record narrows the renewal; the curator's billing status never widens it.
///
/// - No record (a plan never paid, a new curator endpoint, a payment made outside Orbit, a
///   deleted record): never renew automatically. The owner approves the first renewal by hand,
///   which writes the record; later ones are automatic. (The signed consent names no period or
///   endpoint, so it cannot stand in for the record.)
/// - The record stores the signed period and price of the payment that anchored it. A quote at a
///   shorter period (it buys less time) or a higher price is the owner's decision. A longer
///   period, or a lower price, is not ([`terms_change`]).
/// - Time is cut into windows of the STORED period anchored at the first recorded send, whatever
///   period the quote names; a collection is allowed only if no send is recorded in the current
///   window (no backlog after a lapse; a late payer renews normally afterwards). A longer quoted
///   period therefore never opens a payment early; the payment made at it re-anchors the record
///   (`record_send`), and the windows are cut with the new period from then on.
/// - The windows are shifted earlier by the renewal lead (one day, capped at half the period),
///   the same lead the billing picture opens renewal with. A payment up to one day before a
///   window starts counts for that window, and a retry later in the same window is
///   [`Decision::NotYet`], never a second payment.
pub fn guard_history(
    quote: &Quote,
    ledger: Option<&crate::onboard::paid_progress::SendLedger>,
    now: i64,
) -> Decision {
    let Some(l) = ledger else {
        return Decision::AskOwner(Ask::first_renewal());
    };
    if quote.terms.period_s == 0 || l.period_s == 0 {
        return Decision::AskOwner(Ask::new(
            PERIOD_UNUSABLE,
            "The plan's period is not usable. Ask the owner before paying.",
        ));
    }
    if let TermsChange::Owner(ask) = terms_change(&quote.terms, l) {
        return Decision::AskOwner(ask);
    }
    let period = i64::try_from(l.period_s).unwrap_or(i64::MAX);
    let lead = crate::onboard::paid_progress::renewal_lead_s(period);
    let window = |t: i64| {
        t.saturating_add(lead)
            .saturating_sub(l.first_sent_unix)
            .max(0)
            / period
    };
    let paid = window(l.last_sent_unix);
    if paid >= window(now) {
        let from = l
            .first_sent_unix
            .saturating_add(paid.saturating_add(1).saturating_mul(period))
            .saturating_sub(lead);
        return Decision::NotYet { from };
    }
    Decision::Renew
}

/// The moment a [`Decision::NotYet`] opens, in plain words (UTC).
pub fn plain_moment(t: i64) -> String {
    chrono::DateTime::from_timestamp(t, 0)
        .map(|d| d.format("%-d %b %Y, %H:%M UTC").to_string())
        .unwrap_or_else(|| "a later date".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::onboard::subscribe::{QuotedTier, USDC};
    use crate::onboard::subscription_consent::{Payer, Quote, VERSION};
    use alloy::primitives::Address;

    fn quote(tier: &str, amount_raw: &str, amount_human: &str) -> Quote {
        Quote {
            schema_version: VERSION,
            revision: 0,
            payer: Payer {
                safe: "base-safe".into(),
                chain: "base".into(),
                chain_id: 8453,
                safe_address: Address::repeat_byte(1),
                module_address: Address::repeat_byte(2),
            },
            curator: "test".into(),
            endpoint: "https://issuer.example".into(),
            catalog_digest: "c".into(),
            terms: QuotedTier {
                package_id: "test/subscription".into(),
                tier_id: tier.into(),
                amount_raw: amount_raw.into(),
                amount_human: amount_human.into(),
                period_s: 172_800,
                token: USDC.to_string(),
                token_symbol: "USDC".into(),
                spender: Address::repeat_byte(3).to_string(),
                source: "signed_catalog".into(),
            },
            issued_at: 0,
            expires_at: 900,
            quote_digest: String::new(),
        }
    }

    #[test]
    fn a_price_at_or_below_the_signed_maximum_renews() {
        assert_eq!(
            decide("pro", "20.00", &quote("pro", "20000000", "20.00")),
            Decision::Renew
        );
        assert_eq!(
            decide("pro", "20.00", &quote("pro", "19000000", "19.00")),
            Decision::Renew
        );
    }

    /// A price above the owner's maximum stops and asks.
    #[test]
    fn a_price_above_the_signed_maximum_stops_and_asks() {
        match decide("pro", "20.00", &quote("pro", "20000001", "20.000001")) {
            Decision::AskOwner(Ask { code, reason: why }) => {
                assert_eq!(code, ABOVE_SIGNED_MAX);
                assert!(why.contains("20.000001") && why.contains("20.00"), "{why}");
                assert!(why.contains("Ask the owner"), "{why}");
            }
            other => panic!("must ask, got {other:?}"),
        }
    }

    use crate::onboard::paid_progress::SendLedger;

    /// A plan with no payment record never renews automatically, whatever the curator says,
    /// and the owner is told the first renewal needs them.
    #[test]
    fn without_a_payment_record_the_owner_is_asked_first() {
        let mut q = quote("pro", "20000000", "20.00");
        q.terms.period_s = 86_400; // even a one-day period
        assert_eq!(
            guard_history(&q, None, 1_000),
            Decision::AskOwner(Ask::new("first_renewal", FIRST_NEEDS_OWNER))
        );
    }

    /// Someone who once paid late inside the grace window renews normally afterwards. 30-day
    /// period, first payment day 0, late payment day 32, next due day 60.
    #[test]
    fn a_late_payer_renews_normally_afterwards() {
        let mut q = quote("pro", "20000000", "20.00");
        let day = 86_400;
        q.terms.period_s = 30 * day as u64;
        let ledger = SendLedger {
            first_sent_unix: 0,
            last_sent_unix: 32 * day,
            sends: 2,
            period_s: 30 * day as u64,
            amount_raw: "20000000".into(),
        };
        assert_eq!(
            guard_history(&q, Some(&ledger), 60 * day),
            Decision::Renew,
            "28 days after a late payment, but the third period has begun"
        );
        // From one day before the third period begins, the third period's one payment may
        // run...
        assert_eq!(guard_history(&q, Some(&ledger), 59 * day), Decision::Renew);
        // ...and the same ledger still refuses a third payment inside period two.
        assert_eq!(
            guard_history(&q, Some(&ledger), 59 * day - 1),
            Decision::NotYet { from: 59 * day }
        );
    }

    /// A daily routine against a curator that always says "due" collects at most once per
    /// elapsed signed period, counted from Orbit's own first payment for the plan.
    #[test]
    fn a_daily_routine_collects_at_most_once_per_elapsed_period() {
        let q = quote("pro", "20000000", "20.00"); // two-day period
        let day = 86_400;
        // The owner paid by hand on day 0, which wrote the record.
        let mut ledger: Option<SendLedger> = Some(SendLedger {
            first_sent_unix: 0,
            last_sent_unix: 0,
            sends: 1,
            period_s: 172_800,
            amount_raw: "20000000".into(),
        });
        let mut renewals = 0;
        for d in 0..30 {
            let now = d * day;
            // No last-send fallback: the ledger decides once it exists.
            if guard_history(&q, ledger.as_ref(), now) == Decision::Renew {
                renewals += 1;
                ledger = Some(match ledger {
                    None => SendLedger {
                        first_sent_unix: now,
                        last_sent_unix: now,
                        sends: 1,
                        period_s: 172_800,
                        amount_raw: "20000000".into(),
                    },
                    Some(l) => SendLedger {
                        first_sent_unix: l.first_sent_unix,
                        last_sent_unix: now,
                        sends: l.sends + 1,
                        period_s: l.period_s,
                        amount_raw: l.amount_raw,
                    },
                });
            }
        }
        // Windows open one day early, so day 1 already starts the second window: days 1, 3,
        // ..., 29 — one payment in each of the 15 windows that open in these 30 days.
        assert_eq!(
            renewals, 15,
            "30 days of a two-day period, the first paid by hand"
        );
    }

    /// A plan that lapsed for five periods gets exactly one collection now and the next only in
    /// the following window: no backlog, however often the curator says "due".
    #[test]
    fn a_lapsed_plan_collects_once_now_and_builds_no_backlog() {
        let q = quote("pro", "20000000", "20.00"); // two-day period
        let period = 172_800_i64;
        let mut ledger = SendLedger {
            first_sent_unix: 0,
            last_sent_unix: 0,
            sends: 1,
            period_s: 172_800,
            amount_raw: "20000000".into(),
        };
        let mut renewals = 0;
        // Hourly through window 5 (lapsed since window 0), which ends one day before the sixth
        // period begins.
        let lead = crate::onboard::paid_progress::renewal_lead_s(period);
        let mut now = 5 * period + 60;
        while now < 6 * period - lead {
            if guard_history(&q, Some(&ledger), now) == Decision::Renew {
                renewals += 1;
                ledger.last_sent_unix = now;
                ledger.sends += 1;
            }
            now += 3_600;
        }
        assert_eq!(
            renewals, 1,
            "exactly one collection in the lapsed plan's current window"
        );
        assert_eq!(
            guard_history(&q, Some(&ledger), 6 * period - lead),
            Decision::Renew,
            "the next one only in the following window"
        );
    }

    fn ledger(first: i64, last: i64, period_s: u64) -> SendLedger {
        SendLedger {
            first_sent_unix: first,
            last_sent_unix: last,
            sends: 2,
            period_s,
            amount_raw: "20000000".into(),
        }
    }

    /// A longer period at the same price is not an owner question. The window check runs on
    /// the stored period, so the paid window stays paid and nothing is collected early.
    #[test]
    fn a_longer_period_at_the_same_price_renews_on_the_stored_windows() {
        let day = 86_400_i64;
        let l = ledger(0, 0, 2 * day as u64);
        let mut q = quote("pro", "20000000", "20.00");
        q.terms.period_s = 30 * day as u64;
        assert_eq!(terms_change(&q.terms, &l), TermsChange::Automatic);
        assert_eq!(
            guard_history(&q, Some(&l), day - 1),
            Decision::NotYet { from: day },
            "the stored two-day window is paid"
        );
        assert_eq!(guard_history(&q, Some(&l), day), Decision::Renew);
        assert_eq!(guard_history(&q, Some(&l), 2 * day), Decision::Renew);
    }

    /// The payment at the longer period re-anchors the record: a retry inside the new window is
    /// not yet, and the next renewal opens one new period later.
    #[test]
    fn the_payment_at_a_longer_period_re_anchors_and_a_retry_is_not_yet() {
        let day = 86_400_i64;
        let d = tempfile::tempdir().unwrap();
        let safe = Address::repeat_byte(7);
        let key = (safe, "test", "https://issuer.example", "pro");
        let record = |now: i64, period: u64, amount: &str| {
            crate::onboard::paid_progress::record_send(
                d.path(),
                key.0,
                key.1,
                key.2,
                key.3,
                now,
                period,
                amount,
            )
            .unwrap();
            crate::onboard::paid_progress::load_sends(d.path(), key.0, key.1, key.2, key.3)
                .unwrap()
                .unwrap()
        };
        let l = record(0, 2 * day as u64, "20000000");
        let mut q = quote("pro", "20000000", "20.00");
        q.terms.period_s = 30 * day as u64;
        let paid_at = 2 * day;
        assert_eq!(guard_history(&q, Some(&l), paid_at), Decision::Renew);
        let l = record(paid_at, q.terms.period_s, &q.terms.amount_raw);
        assert_eq!(
            (l.first_sent_unix, l.last_sent_unix, l.period_s, l.sends),
            (paid_at, paid_at, 30 * day as u64, 2)
        );
        assert_eq!(l.amount_raw, "20000000");
        let opens = paid_at + 29 * day;
        for retry in [
            paid_at,
            paid_at + 1,
            paid_at + day,
            paid_at + 2 * day,
            opens - 1,
        ] {
            assert_eq!(
                guard_history(&q, Some(&l), retry),
                Decision::NotYet { from: opens },
                "retry at {retry}"
            );
        }
        assert_eq!(guard_history(&q, Some(&l), opens), Decision::Renew);
    }

    /// A longer period at a lower price, and the same period at a lower price, renew too.
    #[test]
    fn a_lower_price_renews_at_the_same_or_a_longer_period() {
        let day = 86_400_i64;
        let l = ledger(0, 0, 2 * day as u64);
        let mut longer = quote("pro", "19000000", "19.00");
        longer.terms.period_s = 30 * day as u64;
        assert_eq!(terms_change(&longer.terms, &l), TermsChange::Automatic);
        assert_eq!(guard_history(&longer, Some(&l), 2 * day), Decision::Renew);
        let cheaper = quote("pro", "19000000", "19.00");
        assert_eq!(terms_change(&cheaper.terms, &l), TermsChange::Automatic);
        assert_eq!(guard_history(&cheaper, Some(&l), 2 * day), Decision::Renew);
        assert!(matches!(
            guard_history(&cheaper, Some(&l), day - 1),
            Decision::NotYet { .. }
        ));
    }

    /// A higher price than the last payment asks, at any period, even inside the signed maximum.
    #[test]
    fn a_higher_price_asks_even_with_a_longer_period() {
        let day = 86_400_i64;
        let l = ledger(0, 0, 2 * day as u64);
        let mut longer = quote("pro", "20000001", "20.000001");
        assert_eq!(decide("pro", "25.00", &longer), Decision::Renew);
        longer.terms.period_s = 30 * day as u64;
        for q in [longer, quote("pro", "20000001", "20.000001")] {
            match guard_history(&q, Some(&l), 2 * day) {
                Decision::AskOwner(Ask { code, reason: why }) => {
                    assert_eq!(code, "price_changed");
                    assert!(why.contains("20.000001"), "{why}");
                    assert!(why.contains("Ask the owner"), "{why}");
                }
                other => panic!("must ask, got {other:?}"),
            }
        }
        let mut odd = quote("pro", "not a number", "?");
        odd.terms.period_s = 30 * day as u64;
        assert!(matches!(
            guard_history(&odd, Some(&l), 2 * day),
            Decision::AskOwner(_)
        ));
    }

    /// A shorter period asks, at the same or a lower price, and says both periods in days.
    #[test]
    fn a_shorter_period_asks() {
        let day = 86_400_i64;
        let l = ledger(0, 0, 30 * day as u64);
        for amount in ["20000000", "10000000"] {
            let mut q = quote("pro", amount, "x");
            q.terms.period_s = 29 * day as u64;
            match guard_history(&q, Some(&l), 30 * day) {
                Decision::AskOwner(Ask { code, reason: why }) => {
                    assert_eq!(code, "period_changed");
                    assert!(why.contains("29 days") && why.contains("30 days"), "{why}");
                    assert!(!why.contains(" s "), "no seconds: {why}");
                }
                other => panic!("must ask, got {other:?}"),
            }
        }
        let mut same = quote("pro", "20000000", "20.00");
        same.terms.period_s = 30 * day as u64;
        assert_eq!(terms_change(&same.terms, &l), TermsChange::Same);
        assert_eq!(guard_history(&same, Some(&l), 30 * day), Decision::Renew);
    }

    /// Re-signing a slightly longer period again and again never collects before the stored
    /// window opens.
    #[test]
    fn repeated_period_re_signs_never_collect_early() {
        let day = 86_400_i64;
        let l = ledger(0, 30 * day, 30 * day as u64);
        for k in 1..29 {
            let mut q = quote("pro", "20000000", "20.00");
            q.terms.period_s = (30 + k) as u64 * day as u64;
            assert_eq!(
                guard_history(&q, Some(&l), (30 + k) * day),
                Decision::NotYet { from: 59 * day },
                "day {}",
                30 + k
            );
        }
    }

    /// A plan whose stored window ended long ago renews once at the longer period, then waits
    /// for the new window: no backlog.
    #[test]
    fn a_lapsed_plan_at_a_longer_period_collects_once() {
        let day = 86_400_i64;
        let mut l = ledger(0, 0, 2 * day as u64);
        let mut q = quote("pro", "20000000", "20.00");
        q.terms.period_s = 30 * day as u64;
        let mut renewals = 0;
        let mut now = 40 * day;
        while now < 60 * day {
            if guard_history(&q, Some(&l), now) == Decision::Renew {
                renewals += 1;
                // What `record_send` writes for a payment at other terms.
                l = SendLedger {
                    first_sent_unix: now,
                    last_sent_unix: now,
                    sends: l.sends + 1,
                    period_s: q.terms.period_s,
                    amount_raw: q.terms.amount_raw.clone(),
                };
            }
            now += 3_600;
        }
        assert_eq!(renewals, 1);
        assert_eq!(l.first_sent_unix, 40 * day);
    }

    #[test]
    fn periods_read_in_days_or_hours() {
        assert_eq!(plain_period(30 * 86_400), "30 days");
        assert_eq!(plain_period(86_400), "1 day");
        assert_eq!(plain_period(7_200), "2 hours");
        assert_eq!(plain_period(120), "2 minutes");
    }

    #[test]
    fn a_different_plan_stops_and_asks() {
        assert!(matches!(
            decide("basic", "20.00", &quote("pro", "2000000", "2.00")),
            Decision::AskOwner(Ask {
                code: "tier_changed",
                ..
            })
        ));
    }

    /// Every cause has its own code beside the sentence.
    #[test]
    fn each_cause_is_typed() {
        let code = |d: Decision| match d {
            Decision::AskOwner(a) => {
                assert!(!a.reason.is_empty());
                a.code
            }
            other => panic!("must ask, got {other:?}"),
        };
        let mut other_currency = quote("pro", "20000000", "20.00");
        other_currency.terms.token = Address::repeat_byte(9).to_string();
        assert_eq!(
            code(decide("pro", "20.00", &other_currency)),
            "currency_changed"
        );
        assert_eq!(
            code(decide("pro", "20.00", &quote("pro", "x", "x"))),
            "above_signed_max"
        );
        let q = quote("pro", "20000000", "20.00");
        assert_eq!(code(guard_history(&q, None, 0)), "first_renewal");
        assert_eq!(
            code(guard_history(&q, Some(&ledger(0, 0, 0)), 0)),
            "period_unusable"
        );
        assert_eq!(Ask::record_unreadable().code, "record_unreadable");
        assert_eq!(Ask::record_unreadable().reason, UNREADABLE_RECORD);
    }
}
