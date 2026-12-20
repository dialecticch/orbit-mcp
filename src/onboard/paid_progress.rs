//! Collection attempts are durable before HTTP POST. A stale billing picture
//! cannot turn an uncertain/successful payment into permission to collect again.
use alloy::primitives::Address;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaymentPeriod {
    pub last_payment_at: i64,
    pub next_payment_due: i64,
    pub paid_until: i64,
}
/// A renewal may run from this long before `next_payment_due`, as well as when it is due or in
/// grace.
pub const RENEWAL_LEAD_S: i64 = 86_400;

/// The renewal lead for a period of `period_s`, capped at half the period so it always stays below
/// the period length. The cap is the curator's own collection rule (`early = min(pre_grace_s,
/// period_s / 2)`), so Orbit never asks earlier than the curator would collect.
pub fn renewal_lead_s(period_s: i64) -> i64 {
    RENEWAL_LEAD_S.min(period_s.max(0) / 2)
}

impl PaymentPeriod {
    /// When renewing this period may start: `next_payment_due` less the lead for the curator's own
    /// period (`next_payment_due - last_payment_at`).
    pub fn renewal_opens_at(&self) -> i64 {
        self.next_payment_due
            .saturating_sub(renewal_lead_s(self.next_payment_due - self.last_payment_at))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Progress {
    pub safe: Address,
    pub curator: String,
    pub endpoint: String,
    pub tier: String,
    pub confirmation_unix: i64,
    pub started_unix: i64,
    pub state: String,
    pub tx_hash: Option<String>,
    pub indexed_as_of: Option<String>,
    #[serde(default)]
    pub entitled_until: Option<i64>,
    #[serde(default)]
    pub observed_unix: i64,
    #[serde(default)]
    pub renewal_period: Option<PaymentPeriod>,
    /// When the curator's index showed this record's payment settled (the record became `active`
    /// with the index at or after the layer's `last_payment_at`). `None` while the payment is
    /// unconfirmed; every new send clears it.
    #[serde(default)]
    pub paid_at: Option<i64>,
}
fn path(state: &Path, safe: Address, curator: &str, endpoint: &str, tier: &str) -> PathBuf {
    let id = alloy::primitives::keccak256(format!("{safe}:{curator}:{endpoint}:{tier}"));
    state
        .join("subscription-progress")
        .join(format!("{id:x}.json"))
}
pub fn load(
    state: &Path,
    safe: Address,
    curator: &str,
    endpoint: &str,
    tier: &str,
) -> Result<Option<Progress>, String> {
    match std::fs::read(path(state, safe, curator, endpoint, tier)) {
        Ok(b) => serde_json::from_slice(&b)
            .map(Some)
            .map_err(|_| "Payment progress is unreadable; reconcile before collection".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err("Payment progress cannot be read; reconcile before collection".into()),
    }
}
/// The one billing decision. The status line, the renewal block's `due` and `next`, and whether the
/// paying Safe's funds are worth checking are all read from it, so they cannot disagree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    /// Orbit saw a payment collected that the curator has not indexed yet. `paid` is the reported
    /// period, when there is one.
    Activating {
        paid: Option<(String, PaymentPeriod)>,
    },
    /// The picture is bound to another Safe (or to none).
    NotThisSafe,
    /// The curator's index is missing or behind the last payment it reports:
    /// "due" and "ended" are not knowable yet, and nothing may be paid.
    Unconfirmed {
        tier: String,
        period: PaymentPeriod,
    },
    /// Paid and not yet due.
    Current {
        tier: String,
        period: PaymentPeriod,
    },
    /// Past due, current or in grace, and indexed: renewal is due.
    Due {
        tier: String,
        period: PaymentPeriod,
    },
    /// The paid layer has lapsed; `paid` is its last period, when reported.
    /// `grant` is a curator grant that still stands after the paid layer
    /// lapsed; it is never paid and never asks for renewal.
    Ended {
        paid: Option<(String, PaymentPeriod)>,
        grant: Option<Grant>,
    },
    /// Access the curator grants without a payment.
    Granted(Grant),
    Free,
}

/// A curator grant: the effective tier it gives and where it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    /// The tier id, when the curator's answer names one consistent with the
    /// granted rank (as `verified_access_rank` checks); else `None`.
    pub tier: Option<String>,
    /// `effective_tier.grant_source`, e.g. `access_code`.
    pub source: Option<String>,
}

/// The standing grant in a billing answer, if any.
fn grant(body: &Value) -> Option<Grant> {
    let e = &body["effective_tier"];
    let rank = e["granted_rank"].as_u64().filter(|r| *r > 0)?;
    let tier = e["id"]
        .as_str()
        .filter(|id| crate::packages::tier_rank(id).is_some_and(|r| r as u64 == rank))
        .map(str::to_owned);
    Some(Grant {
        tier,
        source: e["grant_source"].as_str().map(str::to_owned),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Billing {
    pub plan: Plan,
    /// The owner's signed automatic renewal: (tier, max price per period).
    pub consent: Option<(String, String)>,
    pub now: i64,
}

/// The curator has not indexed up to the last payment it reports, or says nothing about its index.
fn index_behind(body: &Value, last_payment_at: i64) -> bool {
    timestamp(&body["indexed_as_of"]).is_none_or(|indexed| indexed < last_payment_at)
}

/// Decide the plan's state once, at `now`.
pub fn decide(
    body: &Value,
    safe: Address,
    activating: bool,
    consent: Option<(&str, &str)>,
    now: i64,
) -> Billing {
    let consent_owned = consent.map(|(t, m)| (t.to_owned(), m.to_owned()));
    let done = |plan| Billing {
        plan,
        consent: consent_owned.clone(),
        now,
    };
    // Describe the consented plan first, then the higher.
    let paid = consent
        .map(|(t, _)| t)
        .into_iter()
        .chain(["pro", "basic"])
        .find_map(|t| payment_period(body, safe, t).map(|p| (t.to_owned(), p)));
    if activating {
        return done(Plan::Activating { paid });
    }
    if !bound(body, safe) {
        return done(Plan::NotThisSafe);
    }
    let layers = body["layers"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    let Some((tier, period)) = paid else {
        let granted = grant(body);
        let ended_layers: Vec<&Value> = layers
            .iter()
            .filter(|l| matches!(l["state"].as_str(), Some("lapsed" | "expired")))
            .collect();
        let ended = !ended_layers.is_empty();
        // #67: a plan that ended reads as ended unless the curator's grant gives at least the
        // tier that ended; then the person still has it, and it reads as granted. A lapsed tier
        // whose rank Orbit doesn't know counts as not covered, as a missing granted_rank does.
        let ended_rank = ended_layers
            .iter()
            .filter_map(|l| l["tier"].as_str().and_then(crate::packages::tier_rank))
            .max();
        let grant_covers = granted.is_some()
            && match ended_rank {
                Some(r) => body["effective_tier"]["granted_rank"]
                    .as_u64()
                    .is_some_and(|g| g >= r as u64),
                None => false,
            };
        return done(if ended && !grant_covers {
            Plan::Ended {
                paid: None,
                grant: granted,
            }
        } else if let Some(g) = granted {
            Plan::Granted(g)
        } else {
            Plan::Free
        });
    };
    let state = layers
        .iter()
        .find(|l| l["tier"] == tier.as_str())
        .and_then(|l| l["state"].as_str())
        .unwrap_or_default();
    done(match state {
        _ if index_behind(body, period.last_payment_at) => Plan::Unconfirmed { tier, period },
        "current" | "grace" if period.next_payment_due > now => Plan::Current { tier, period },
        "current" | "grace" => Plan::Due { tier, period },
        _ => Plan::Ended {
            paid: Some((tier, period)),
            grant: grant(body),
        },
    })
}

pub const RECEIVED: &str = "Payment received, still being confirmed; nothing to do.";
const UNCONFIRMED: &str = "The curator hasn't confirmed its latest records yet; check again later.";
const ENDED: &str = "Your paid plan has ended. Renew to get paid access back.";
const FREE: &str = "You're on the free plan; there is nothing to pay.";
const GRANTED: &str = "Your access is provided by the curator; there is nothing to pay.";
const NOT_THIS_SAFE: &str = "Orbit could not confirm that this plan belongs to this Safe.";

fn day(t: i64) -> String {
    chrono::DateTime::from_timestamp(t, 0)
        .map(|d| d.format("%-d %b %Y").to_string())
        .unwrap_or_else(|| "an unknown date".into())
}

impl Billing {
    fn automatic(&self, tier: &str) -> bool {
        self.consent.as_ref().is_some_and(|(t, _)| t == tier)
    }

    /// The plan and its period, when one is reported.
    fn paid(&self) -> Option<(&str, &PaymentPeriod)> {
        match &self.plan {
            Plan::Unconfirmed { tier, period }
            | Plan::Current { tier, period }
            | Plan::Due { tier, period } => Some((tier, period)),
            Plan::Activating { paid } | Plan::Ended { paid, .. } => {
                paid.as_ref().map(|(t, p)| (t.as_str(), p))
            }
            _ => None,
        }
    }

    /// The one plain line for the person.
    pub fn status_line(&self) -> String {
        match &self.plan {
            Plan::Activating { .. } => RECEIVED.into(),
            Plan::NotThisSafe => NOT_THIS_SAFE.into(),
            Plan::Unconfirmed { .. } => UNCONFIRMED.into(),
            // The one date a person sees is the end of the period paid for, which is when the
            // next payment is due. The curator's later date (its retry days) is never shown or
            // named: a plan's end is the end of the paid period.
            Plan::Current { tier, period } => {
                let due = day(period.next_payment_due);
                if self.automatic(tier) {
                    format!("Next payment due {due}; it renews automatically.")
                } else {
                    format!("Next payment due {due}.")
                }
            }
            Plan::Due { tier, period } => {
                let due = day(period.next_payment_due);
                if self.automatic(tier) {
                    format!("Your next payment was due on {due}; it renews automatically.")
                } else {
                    format!("Your next payment was due on {due}. Renew to keep your plan.")
                }
            }
            Plan::Ended { .. } => ENDED.into(),
            Plan::Granted(_) => GRANTED.into(),
            Plan::Free => FREE.into(),
        }
    }

    /// The line once Orbit knows whether the first automatic renewal still needs the owner's
    /// approval (no payment on record yet). Then the plan never reads "it renews automatically":
    /// it says the owner approves the next one. Otherwise the plain [`Self::status_line`].
    pub fn status_line_with(&self, first_needs_owner: bool) -> String {
        match &self.plan {
            Plan::Due { tier, period } if first_needs_owner && self.automatic(tier) => {
                let due = day(period.next_payment_due);
                format!("Your next payment was due on {due}. This renewal needs your approval.")
            }
            Plan::Current { tier, period } if first_needs_owner && self.automatic(tier) => {
                let due = day(period.next_payment_due);
                format!("Next payment due {due}. The next renewal needs your approval once.")
            }
            _ => self.status_line(),
        }
    }

    /// The plan line says there is nothing to pay: the free plan or a curator grant. `Some(true)`
    /// for a grant, `Some(false)` for free.
    pub fn nothing_to_pay(&self) -> Option<bool> {
        match self.plan {
            Plan::Granted(_) => Some(true),
            Plan::Free => Some(false),
            _ => None,
        }
    }

    /// Renewal is due now (the predicate `renew_subscription` acts on): past due, ended, or a
    /// current plan whose renewal window has opened, one day before the next payment is due.
    pub fn due(&self) -> bool {
        match &self.plan {
            Plan::Due { .. } | Plan::Ended { paid: Some(_), .. } => true,
            Plan::Current { period, .. } => period.renewal_opens_at() <= self.now,
            _ => false,
        }
    }

    /// The renewal window is open while the plan is still current.
    fn early(&self) -> bool {
        matches!(self.plan, Plan::Current { .. }) && self.due()
    }

    /// What the agent may do about renewal; agrees with [`Self::status_line`].
    pub fn next(&self) -> String {
        let Some((tier, _)) = self.paid() else {
            return "No action needed yet.".into();
        };
        match (&self.plan, &self.consent) {
            (Plan::Activating { .. }, _) => "A payment was collected and the curator is still \
                 confirming it. Do not renew or pay again; check the billing status again later."
                .into(),
            (Plan::Unconfirmed { .. }, _) => "The curator is still recording the last payment, \
                 so do not pay again. Check the billing status again later."
                .into(),
            (_, Some((t, _))) if t != tier => format!(
                "The signed automatic renewal is for the {t} plan, not {tier}. Ask the owner \
                 before renewing."
            ),
            (_, Some((t, max))) if self.early() => format!(
                "Renewal can run now, ahead of the due date. The owner signed automatic renewal \
                 of the {t} plan up to {max} USDC per period: call renew_subscription for this \
                 Safe."
            ),
            (_, Some((t, max))) if self.due() => format!(
                "Renewal is due. The owner signed automatic renewal of the {t} plan up to {max} \
                 USDC per period: call renew_subscription for this Safe."
            ),
            (_, Some(_)) => "The owner signed automatic renewal. Call renew_subscription on your \
                 routine (daily is enough); it does nothing until the period is due."
                .into(),
            (_, None) if self.early() => "Renewal can run now, ahead of the due date. Ask the \
                 owner whether to renew. To stop asking each period, the owner can turn on \
                 automatic renewal in their rules, with a plan and a most-per-period price they \
                 sign."
                .into(),
            (_, None) if self.due() => "Renewal is due. Ask the owner whether to renew. To stop \
                 asking each period, the owner can turn on automatic renewal in their rules, with \
                 a plan and a most-per-period price they sign."
                .into(),
            (_, None) => "No action needed yet.".into(),
        }
    }

    /// The renewal block. `Null` when no paid period is reported.
    pub fn renewal_block(&self) -> Value {
        let Some((tier, period)) = self.paid() else {
            return Value::Null;
        };
        json!({
            "tier": tier,
            "next_payment_due": period.next_payment_due,
            "due": self.due(),
            "auto_renew": self.consent.as_ref().map(|(t, m)| json!({"tier": t, "max_price_per_period": m})),
            "next": self.next(),
        })
    }

    /// The plan that will renew, as (tier, next_payment_due): current or due,
    /// confirmed, and no payment already on its way. Only then is the paying
    /// Safe's balance worth comparing.
    pub fn renewal_ahead(&self) -> Option<(String, i64)> {
        match &self.plan {
            Plan::Current { tier, period } | Plan::Due { tier, period } => {
                Some((tier.clone(), period.next_payment_due))
            }
            _ => None,
        }
    }
}

/// How the owner answers a renewal that needs them, said to the agent after "tell the owner".
pub const OWNER_ROUTE: &str = "In chat: show them the plan with present_subscription_quote and, \
     on their yes, call confirm_subscription with that quote's tier and payment reference, then \
     follow its next (the one approval and check_now). Or they renew on the owner page under \
     Billing.";

/// When the next period is due, and what the owner's signed renewal consent (plan, max price) lets
/// the agent do about it. `Null` when the curator reports no paid period for this Safe. Derived
/// from [`decide`].
pub fn renewal_block(
    body: &Value,
    safe: Address,
    consent: Option<(&str, &str)>,
    activating: bool,
    now: i64,
) -> Value {
    decide(body, safe, activating, consent, now).renewal_block()
}

/// The one plain line for the plan. Derived from [`decide`].
pub fn status_line(
    body: &Value,
    safe: Address,
    activating: bool,
    consent: Option<(&str, &str)>,
    now: i64,
) -> String {
    decide(body, safe, activating, consent, now).status_line()
}

/// The signed catalog term for this curator's plan in force when the renewal happens: at
/// `next_payment_due`, or now when that has passed. The price is only ever the curator's own.
pub fn renewal_terms(
    index: &Value,
    curator: &str,
    tier: &str,
    next_payment_due: i64,
    now: i64,
) -> Result<super::subscribe::QuotedTier, String> {
    if index["curator"]["id"].as_str() != Some(curator) {
        return Err("the catalog belongs to another curator".into());
    }
    let at = next_payment_due.max(now).max(0) as u64;
    super::subscribe::quote_catalog(index, tier, at)?
        .into_iter()
        .next()
        .ok_or_else(|| "no terms for this plan".into())
}

/// Six-decimal USDC base units in plain words: "0.40", "5.00", "1.234567".
pub fn usdc_text(raw: alloy::primitives::U256) -> String {
    let unit = alloy::primitives::U256::from(1_000_000u64);
    let whole = raw / unit;
    let fraction = format!("{:06}", (raw % unit).to::<u64>());
    let mut fraction = fraction.trim_end_matches('0').to_owned();
    while fraction.len() < 2 {
        fraction.push('0');
    }
    format!("{whole}.{fraction}")
}

/// The paying Safe's USDC against the renewal price. Exact: short only when `balance < amount`; no
/// margin. `None` (the read failed) is never a warning.
pub fn renewal_funds(
    balance: Option<alloy::primitives::U256>,
    amount: alloy::primitives::U256,
    amount_human: &str,
    next_payment_due: i64,
    now: i64,
) -> Value {
    let when = if next_payment_due > now {
        format!("on {}", day(next_payment_due))
    } else {
        "now".to_owned()
    };
    match balance {
        None => json!({
            "status": "unchecked",
            "note": "Orbit couldn't check the paying Safe's balance.",
        }),
        Some(b) if b < amount => json!({
            "status": "short",
            "balance": usdc_text(b),
            "amount": amount_human,
            "next_payment_due": next_payment_due,
            "note": format!(
                "Renewing {when} needs {amount_human} USDC; the Safe on Base that pays for your \
                 plan has {} USDC. Add funds to renew.",
                usdc_text(b),
            ),
        }),
        Some(b) => json!({
            "status": "enough",
            "balance": usdc_text(b),
            "amount": amount_human,
            "next_payment_due": next_payment_due,
        }),
    }
}

/// The status line, plus the funds warning when (and only when) funds are
/// short.
pub fn with_funds(line: String, funds: &Value) -> String {
    match funds["note"].as_str() {
        Some(note) if funds["status"] == "short" => format!("{line} {note}"),
        _ => line,
    }
}

/// `renewal.next` once the facts the plain decision cannot see are known, so it never contradicts
/// the status line or the call it names.
///
/// - `funds` short: the owner must add funds first, whatever else is true, because nothing can
///   renew until then.
/// - `first_needs_owner`: the signed automatic renewal applies and is due, but Orbit has no payment
///   record yet, so `renew_subscription` would stop with `needs_owner`; the agent asks the owner
///   directly.
///
/// Otherwise `next` is returned unchanged.
pub fn renewal_next(
    next: String,
    billing: &Billing,
    first_needs_owner: bool,
    funds: Option<&Value>,
) -> String {
    let consented = billing
        .paid()
        .is_some_and(|(tier, _)| billing.automatic(tier));
    let due = billing.due();
    let first = consented && first_needs_owner;
    let ask_first = first && due;
    if funds.is_some_and(|f| f["status"] == "short") {
        let then = if ask_first {
            " The first automatic renewal after this update also needs the owner's approval: \
             ask them whether to renew once it is funded. Later renewals are automatic."
        } else if consented && due {
            " Once it is funded, call renew_subscription for this Safe."
        } else if consented {
            " Once it is funded, the signed automatic renewal goes ahead on your routine."
        } else if due {
            " Once it is funded, ask the owner whether to renew."
        } else {
            ""
        };
        return format!(
            "The Safe on Base that pays for the plan holds less USDC than the renewal costs \
             (renewal_funds says how much): free that much USDC from your positions within your limits, or ask the owner to add funds.{then}"
        );
    }
    if ask_first {
        return format!(
            "Renewal is due. The first automatic renewal after this update needs the owner's \
             approval: ask the owner whether to renew now. {OWNER_ROUTE} Later renewals are \
             automatic."
        );
    }
    if first {
        return "No action needed yet. When the renewal is due, the first automatic renewal \
                after this update needs the owner's approval once, and renew_subscription \
                answers needs_owner then. Later renewals are automatic."
            .into();
    }
    next
}

#[cfg(feature = "write")]
/// The plan's terms now beside the ones of the last recorded payment, when they differ.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TermsNote {
    /// The cause when the owner's yes is needed once; `None` when the renewal stays automatic.
    pub owner: Option<&'static str>,
    pub paid_period_s: u64,
    pub paid_amount: String,
    pub period_s: u64,
    pub amount: String,
    pub symbol: String,
}

#[cfg(feature = "write")]
/// Compare the plan's current terms with the record, by the rule `renew_subscription` applies.
/// `None` when they are the same or a period is unusable.
pub fn terms_note(terms: &super::subscribe::QuotedTier, l: &SendLedger) -> Option<TermsNote> {
    use super::auto_renew::{TermsChange, terms_change};
    if terms.period_s == 0 || l.period_s == 0 {
        return None;
    }
    let owner = match terms_change(terms, l) {
        TermsChange::Same => return None,
        TermsChange::Automatic => None,
        TermsChange::Owner(ask) => Some(ask.code),
    };
    Some(TermsNote {
        owner,
        paid_period_s: l.period_s,
        paid_amount: l
            .amount_raw
            .parse::<alloy::primitives::U256>()
            .map(usdc_text)
            .unwrap_or_default(),
        period_s: terms.period_s,
        amount: terms.amount_human.clone(),
        symbol: terms.token_symbol.clone(),
    })
}

#[cfg(feature = "write")]
impl TermsNote {
    fn words(&self, amount: &str, period_s: u64) -> String {
        let every = super::auto_renew::plain_period(period_s);
        if amount.is_empty() {
            format!("every {every}")
        } else {
            format!("{amount} {} every {every}", self.symbol)
        }
    }
    /// "20.00 USDC every 30 days".
    pub fn now_words(&self) -> String {
        self.words(&self.amount, self.period_s)
    }
    pub fn paid_words(&self) -> String {
        self.words(&self.paid_amount, self.paid_period_s)
    }
    /// `renewal.terms_change`: both sets of terms, and whether the owner is needed.
    pub fn block(&self) -> Value {
        json!({
            "owner_needed": self.owner.is_some(),
            "reason_code": self.owner,
            "paid": {
                "price": self.paid_amount,
                "period_s": self.paid_period_s,
                "period": super::auto_renew::plain_period(self.paid_period_s),
            },
            "now": {
                "price": self.amount,
                "period_s": self.period_s,
                "period": super::auto_renew::plain_period(self.period_s),
            },
            "currency": self.symbol,
        })
    }
}

#[cfg(feature = "write")]
impl Billing {
    /// The line for a plan under signed automatic renewal whose terms differ from the last
    /// payment's: it shows both, and says whether the next renewal needs the owner once. `None`
    /// for any other plan.
    pub fn status_line_terms(&self, n: &TermsNote) -> Option<String> {
        let (tier, period, passed) = match &self.plan {
            Plan::Current { tier, period } => (tier, period, false),
            Plan::Due { tier, period } => (tier, period, true),
            _ => return None,
        };
        if !self.automatic(tier) {
            return None;
        }
        let due = day(period.next_payment_due);
        let dates = if passed {
            format!("Your next payment was due on {due}.")
        } else {
            format!("Next payment due {due}.")
        };
        let (now, paid) = (n.now_words(), n.paid_words());
        Some(match n.owner {
            Some(_) => format!(
                "{dates} The plan is now {now} (you last paid {paid}), so the next renewal \
                 needs your approval once."
            ),
            None => {
                format!("{dates} It renews automatically, now at {now} (you last paid {paid}).")
            }
        })
    }
}

#[cfg(feature = "write")]
/// `renewal.next` for a plan under signed automatic renewal whose terms differ from the last
/// payment's. A change the owner decides names their route and never the call that would only
/// answer `needs_owner`; an automatic one keeps `next` and mentions what changed.
pub fn renewal_next_terms(
    next: String,
    billing: &Billing,
    n: &TermsNote,
    funds: Option<&Value>,
) -> String {
    if !billing
        .paid()
        .is_some_and(|(tier, _)| billing.automatic(tier))
    {
        return next;
    }
    if n.owner.is_none() {
        let what = if n.period_s == n.paid_period_s {
            "The plan's price went down since the last payment; the renewal goes through at \
             the new price."
                .to_string()
        } else {
            format!(
                "The plan now renews every {} instead of every {}; the renewal goes through at \
                 the new period.",
                super::auto_renew::plain_period(n.period_s),
                super::auto_renew::plain_period(n.paid_period_s)
            )
        };
        return format!("{next} {what}");
    }
    let lead = if billing.due() {
        "Renewal is due, but the"
    } else {
        "The"
    };
    let short = if funds.is_some_and(|f| f["status"] == "short") {
        " The Safe on Base that pays for the plan also holds less USDC than the renewal costs \
         (renewal_funds says how much): ask them to add funds too."
    } else {
        ""
    };
    format!(
        "{lead} plan's terms changed since the last payment (renewal.terms_change shows both), \
         so the owner's yes is needed once; renew_subscription would only answer needs_owner. \
         Tell the owner. {} Later renewals are automatic again.{short}",
        super::auto_renew::OWNER_ROUTE
    )
}

/// What the user and agent are told while a collected payment waits for the issuer's index.
pub const ACTIVATING: &str = "Payment received; access is activating. No new payment is needed; \
     check billing again in a little while to see access confirmed.";

/// Orbit saw this payment collected (a transaction on record) and the issuer's index has not caught
/// up. For at most one paid period after it was sent, "lapsed" is not the truth and a new quote
/// must not be offered.
pub fn activating(p: &Progress, now: i64, period_s: u64) -> bool {
    p.state == "awaiting_index"
        && p.tx_hash.is_some()
        && now.saturating_sub(p.started_unix) <= period_s as i64
}

/// Every record for `safe` with this issuer (`(curator, endpoint)`) that is [`activating`] now.
/// `period_for` gives a tier's paid period from the reviewed quote; `None` makes no claim.
pub fn activating_for(
    state: &Path,
    safe: Address,
    issuer: (&str, &str),
    now: i64,
    period_for: impl Fn(&str) -> Option<u64>,
) -> Vec<Progress> {
    let Ok(files) = std::fs::read_dir(state.join("subscription-progress")) else {
        return Vec::new();
    };
    files
        .flatten()
        .filter_map(|f| std::fs::read(f.path()).ok())
        .filter_map(|b| serde_json::from_slice::<Progress>(&b).ok())
        .filter(|p| {
            p.safe == safe
                && p.curator == issuer.0
                && p.endpoint == issuer.1
                && period_for(&p.tier).is_some_and(|s| activating(p, now, s))
        })
        .collect()
}

/// The paid-install refusal while a payment is activating. "No new payment is needed" is said only
/// when the activating plan covers the package; the agent is pointed at `get_billing_status` and
/// told how long to wait (the package's own status cadence), never to retry at once.
pub fn activating_install_refusal(
    package_id: &str,
    min_tier: Option<&str>,
    activating_tier: &str,
    retry_after_s: u64,
) -> (String, Value) {
    // No plan named (or an unknown one) claims nothing.
    let covers = min_tier.and_then(|m| crate::packages::tier_satisfies(activating_tier, m));
    let msg = if covers.is_none() {
        format!(
            "`{package_id}` is not installed yet. A payment for the {activating_tier} plan was \
             received and is activating. Read get_billing_status (access_note) before installing \
             again."
        )
    } else if covers == Some(true) {
        format!(
            "`{package_id}` is not installed yet. {ACTIVATING} Read get_billing_status \
             (access_note) before installing again."
        )
    } else {
        format!(
            "`{package_id}` is not installed. A payment for the {activating_tier} plan was \
             received and is activating, and that plan does not include this package{}. Read \
             get_billing_status before any new payment.",
            min_tier
                .map(|m| format!(" (it needs the {m} plan)"))
                .unwrap_or_default()
        )
    };
    (
        msg,
        json!({
            "code": "access_activating",
            "covers_package": covers,
            "retry_after_s": retry_after_s,
            "next": "get_billing_status",
        }),
    )
}

/// A paid package refused for want of its plan names the plan and the call that gets it. `None` for
/// a tier Orbit cannot quote (unknown, or `free`), where the caller keeps its general refusal.
pub fn plan_required_refusal(
    package_id: &str,
    min_tier: &str,
    machine: &str,
) -> Option<(String, Value)> {
    if !matches!(min_tier, "basic" | "pro") {
        return None;
    }
    Some((
        format!(
            "REFUSED: `{package_id}` was not installed — it needs the {min_tier} plan, and \
             current issuer-granted access for this Safe at that plan is not verified. To get \
             it, call present_subscription_quote with tier={min_tier} for safe `{machine}` and \
             show the owner the quote. If a payment was already made, read get_billing_status \
             first and do not pay again. No subscription collection was requested."
        ),
        json!({
            "code": "plan_required",
            "package_id": package_id,
            "min_tier": min_tier,
            "next": {
                "tool": "present_subscription_quote",
                "args": {"safe": machine, "tier": min_tier},
            },
        }),
    ))
}

/// The highest plan the given packages need above `access_rank`, with the packages that need it.
/// Each entry is `(package_id, min_tier)`; a tier Orbit does not know is left out rather than
/// guessed.
pub fn plan_needed<'a>(
    needs: impl IntoIterator<Item = (&'a str, &'a str)>,
    access_rank: usize,
) -> Option<(String, Vec<String>)> {
    let mut best: Option<(usize, String, Vec<String>)> = None;
    for (package, tier) in needs {
        let Some(rank) = crate::packages::tier_rank(tier) else {
            continue;
        };
        if rank <= access_rank {
            continue;
        }
        match &mut best {
            Some((r, _, pkgs)) if *r == rank => {
                if !pkgs.iter().any(|p| p == package) {
                    pkgs.push(package.to_string());
                }
            }
            Some((r, _, _)) if *r > rank => {}
            _ => best = Some((rank, tier.to_string(), vec![package.to_string()])),
        }
    }
    best.map(|(_, tier, pkgs)| (tier, pkgs))
}

/// The plan line when a package for this Safe needs a higher plan than it has. Never "nothing to
/// pay". `granted` says the current access is the curator's grant rather than the free plan.
pub fn plan_needed_line(tier: &str, granted: bool) -> String {
    let now = if granted {
        "Your access is provided by the curator"
    } else {
        "You're on the free plan"
    };
    format!(
        "{now}, and a package you chose needs the {tier} plan. Your agent can show you its price."
    )
}

/// The plan line when no curator was asked at all: no feed-bearing package is installed for this
/// Safe, so there is nothing to read billing from. Never claims the Safe is on the free plan, since
/// that was never checked.
pub fn plan_needed_line_unread(tier: &str) -> String {
    format!("A package you chose needs the {tier} plan. Your agent can show you its price.")
}

/// The call that gets the needed plan, for the agent.
pub fn plan_needed_block(machine: &str, tier: &str, packages: &[String]) -> Value {
    json!({
        "tier": tier,
        "packages": packages,
        "next": {
            "tool": "present_subscription_quote",
            "args": {"safe": machine, "tier": tier},
        },
        "next_action": format!(
            "Call present_subscription_quote with tier={tier} for safe `{machine}` and show the \
             owner the quote; nothing is collected until they approve it."
        ),
    })
}

/// True when `get_billing_status`'s own per-curator read for `curator` just refused the key or did
/// not answer, so the state is not definite. Checked from billing_status's already-computed output
/// only.
pub fn billing_unconfirmed_for_curator(billing_status: &Value, curator: &str) -> bool {
    billing_status["curators"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|c| {
            c["curator"].as_str() == Some(curator)
                && matches!(c["read"].as_str(), Some("refused") | Some("unanswered"))
        })
}

/// True when the curator's billing read is unconfirmed, or could not be parsed at all (fail closed:
/// unreadable output is not "fine").
pub fn billing_unconfirmed_or_unreadable(billing_status: Option<&Value>, curator: &str) -> bool {
    match billing_status {
        Some(body) => billing_unconfirmed_for_curator(body, curator),
        None => true,
    }
}

/// The refusal when `present_subscription_quote` is asked to stage a quote while this curator's
/// billing read is unconfirmed (or unreadable). The Safe's current plan is unconfirmed, not absent;
/// staging a quote now risks a second payment.
///
/// The owner sees `message` verbatim on the owner page, so it names no tool and uses no technical
/// wording. The agent's step lives only in `data.next`.
pub fn billing_unconfirmed_refusal(min_tier: &str) -> (String, Value) {
    (
        format!(
            "Orbit couldn't confirm this Safe's current plan just now, so no price for the \
             {min_tier} plan was prepared and nothing was charged. Try again in a moment."
        ),
        json!({
            "code": "billing_unconfirmed",
            "next": format!(
                "Read get_billing_status first; if it already shows the {min_tier} plan, do \
                 not pay again. Otherwise retry present_subscription_quote once the curator \
                 answers."
            ),
        }),
    )
}

#[cfg(test)]
#[path = "paid_progress_plan_tests.rs"]
mod plan_tests;

/// Orbit's own count of collections it has sent for one plan, and when it sent the first. Local and
/// durable: a curator's billing status never writes it, and a restart never resets it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendLedger {
    pub first_sent_unix: i64,
    /// When the latest collection was sent; the window rule's input.
    pub last_sent_unix: i64,
    pub sends: u64,
    /// The signed period and price of the payment that anchored these windows. Windows are cut with
    /// this period; a quote at other terms is a change the owner decides.
    pub period_s: u64,
    pub amount_raw: String,
}
fn sends_path(state: &Path, safe: Address, curator: &str, endpoint: &str, tier: &str) -> PathBuf {
    let id = alloy::primitives::keccak256(format!("{safe}:{curator}:{endpoint}:{tier}"));
    state
        .join("subscription-sends")
        .join(format!("{id:x}.json"))
}
pub fn load_sends(
    state: &Path,
    safe: Address,
    curator: &str,
    endpoint: &str,
    tier: &str,
) -> Result<Option<SendLedger>, String> {
    match std::fs::read(sends_path(state, safe, curator, endpoint, tier)) {
        Ok(b) => serde_json::from_slice(&b)
            .map(Some)
            .map_err(|_| "The local payment count is unreadable; ask the owner".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err("The local payment count cannot be read; ask the owner".into()),
    }
}
/// Count one collection request Orbit is about to send for this plan, at these signed terms.
///
/// - Same terms: one more send in the existing windows.
/// - Other terms (an owner-approved payment at a new period or price): the windows re-anchor here,
///   cut with the new period.
/// - An unreadable record: a fresh record starts here, a new window that already holds this send.
#[allow(clippy::too_many_arguments)]
pub fn record_send(
    state: &Path,
    safe: Address,
    curator: &str,
    endpoint: &str,
    tier: &str,
    now: i64,
    period_s: u64,
    amount_raw: &str,
) -> Result<(), String> {
    let fresh = SendLedger {
        first_sent_unix: now,
        last_sent_unix: now,
        sends: 1,
        period_s,
        amount_raw: amount_raw.to_string(),
    };
    let next = match load_sends(state, safe, curator, endpoint, tier) {
        Ok(Some(l)) if l.period_s == period_s && l.amount_raw == amount_raw => SendLedger {
            last_sent_unix: now,
            sends: l.sends.saturating_add(1),
            ..l
        },
        Ok(Some(l)) => SendLedger {
            sends: l.sends.saturating_add(1),
            ..fresh
        },
        Ok(None) | Err(_) => fresh,
    };
    crate::perms::write_private(
        &sends_path(state, safe, curator, endpoint, tier),
        &serde_json::to_vec(&next).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())
}
/// A collection request the curator turned away with a rate limit or its cooldown: still this
/// period's attempt, to be asked about again no earlier than `not_before_unix`.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Retry {
    started_unix: i64,
    not_before_unix: i64,
}
fn retry_path(state: &Path, p: &Progress) -> PathBuf {
    path(state, p.safe, &p.curator, &p.endpoint, &p.tier).with_extension("retry.json")
}
/// Notes that the attempt `p` describes is to be asked about again.
pub fn save_retry(state: &Path, p: &Progress, not_before_unix: i64) -> Result<(), String> {
    let retry = Retry {
        started_unix: p.started_unix,
        not_before_unix,
    };
    crate::perms::write_private(
        &retry_path(state, p),
        &serde_json::to_vec(&retry).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())
}
/// How long after its wait an attempt may still be asked about again as the same attempt.
pub const RETRY_OPEN_S: i64 = 86_400;
/// When the attempt `p` describes may be asked about again: the note was written for this
/// attempt, nothing has settled it since, and it is not older than [`RETRY_OPEN_S`]. `None`
/// otherwise.
pub fn open_retry(state: &Path, p: &Progress, now: i64) -> Option<i64> {
    let retry: Retry = serde_json::from_slice(&std::fs::read(retry_path(state, p)).ok()?).ok()?;
    ((unresolved(p) || p.state == "not_collected")
        && retry.started_unix == p.started_unix
        && now <= retry.not_before_unix.saturating_add(RETRY_OPEN_S))
    .then_some(retry.not_before_unix)
}
pub fn clear_retry(state: &Path, p: &Progress) {
    let _ = std::fs::remove_file(retry_path(state, p));
}
pub fn save(state: &Path, p: &Progress) -> Result<(), String> {
    crate::perms::write_private(
        &path(state, p.safe, &p.curator, &p.endpoint, &p.tier),
        &serde_json::to_vec(p).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())
}
/// Why the curator refused a plan's collection request before anything was pulled, kept beside
/// the payment record for the owner page.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct CollectRefusal {
    code: String,
    confirmation_unix: i64,
    started_unix: i64,
}
fn refusal_path(state: &Path, p: &Progress) -> PathBuf {
    path(state, p.safe, &p.curator, &p.endpoint, &p.tier).with_extension("refusal.json")
}
/// Forgets a recorded refusal: the person asked for the plan again.
pub fn clear_refusal(state: &Path, safe: Address, curator: &str, endpoint: &str, tier: &str) {
    let _ = std::fs::remove_file(
        path(state, safe, curator, endpoint, tier).with_extension("refusal.json"),
    );
}
/// Records `code` for the attempt `p` describes. A later attempt (a new `started_unix`) makes
/// it stale without any further write.
pub fn save_refusal(state: &Path, p: &Progress, code: &str) -> Result<(), String> {
    let refusal = CollectRefusal {
        code: code.into(),
        confirmation_unix: p.confirmation_unix,
        started_unix: p.started_unix,
    };
    crate::perms::write_private(
        &refusal_path(state, p),
        &serde_json::to_vec(&refusal).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())
}
/// The refusal code that still describes `p`: `p` is the refused attempt itself, nothing was
/// collected, and `confirmation_unix` is the confirmation that attempt ran under.
pub fn standing_refusal(state: &Path, p: &Progress, confirmation_unix: i64) -> Option<String> {
    let refusal: CollectRefusal =
        serde_json::from_slice(&std::fs::read(refusal_path(state, p)).ok()?).ok()?;
    (p.state == "not_collected"
        && refusal.started_unix == p.started_unix
        && refusal.confirmation_unix == p.confirmation_unix
        && refusal.confirmation_unix == confirmation_unix)
        .then_some(refusal.code)
}
pub fn bound(body: &Value, safe: Address) -> bool {
    body["safe"]
        .as_str()
        .and_then(|s| s.parse::<Address>().ok())
        == Some(safe)
}
fn timestamp(v: &Value) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(v.as_str()?)
        .ok()
        .map(|d| d.timestamp())
}
fn entitlement_until(body: &Value, safe: Address, tier: &str, now: i64) -> Option<i64> {
    let rank = |s: &str| match s {
        "pro" => Some(2),
        "basic" => Some(1),
        _ => None,
    };
    let required = rank(tier)?;
    if !bound(body, safe) {
        return None;
    }
    body["layers"]
        .as_array()?
        .iter()
        .filter_map(|layer| {
            let until = timestamp(&layer["paid_until"])?;
            (matches!(layer["state"].as_str(), Some("current" | "grace"))
                && layer["entitled"] == true
                && rank(layer["tier"].as_str()?).is_some_and(|r| r >= required)
                && until > now)
                .then_some(until)
        })
        .max()
}
pub fn active(body: &Value, safe: Address, tier: &str) -> bool {
    entitlement_until(body, safe, tier, chrono::Utc::now().timestamp()).is_some()
}
// Access lasts through grace; payment currentness ends at next_payment_due.
pub fn payment_current(body: &Value, safe: Address, tier: &str) -> bool {
    current_until(body, safe, tier, chrono::Utc::now().timestamp(), false)
}
/// Paid, and the renewal window has not opened yet, so there is nothing to collect.
/// [`payment_current`] with the window's opening (one day before `next_payment_due`) in place of
/// `next_payment_due`.
pub fn renewal_window_closed(body: &Value, safe: Address, tier: &str) -> bool {
    current_until(body, safe, tier, chrono::Utc::now().timestamp(), true)
}
fn current_until(body: &Value, safe: Address, tier: &str, now: i64, windowed: bool) -> bool {
    bound(body, safe)
        && body["layers"].as_array().is_some_and(|layers| {
            layers.iter().any(|layer| {
                let covers = layer["tier"] == tier || (tier == "basic" && layer["tier"] == "pro");
                covers
                    && layer["state"] == "current"
                    && layer["entitled"] == true
                    && if layer.get("next_payment_due").is_some() {
                        timestamp(&layer["next_payment_due"]).is_some_and(|due| {
                            let lead = match timestamp(&layer["last_payment_at"]) {
                                Some(last) if windowed => renewal_lead_s(due - last),
                                _ => 0,
                            };
                            due.saturating_sub(lead) > now
                        })
                    } else {
                        timestamp(&layer["paid_until"]).is_some_and(|until| until > now)
                    }
            })
        })
}
pub fn payment_period(body: &Value, safe: Address, tier: &str) -> Option<PaymentPeriod> {
    if !bound(body, safe) {
        return None;
    }
    let layer = body["layers"]
        .as_array()?
        .iter()
        .find(|l| l["tier"] == tier)?;
    let period = PaymentPeriod {
        last_payment_at: timestamp(&layer["last_payment_at"])?,
        next_payment_due: timestamp(&layer["next_payment_due"])?,
        paid_until: timestamp(&layer["paid_until"])?,
    };
    (period.last_payment_at < period.next_payment_due
        && period.next_payment_due <= period.paid_until)
        .then_some(period)
}
/// The one "renewal is due" predicate, shared by `renewal_block` and `renew_subscription`.
pub fn renewal_due(body: &Value, safe: Address, tier: &str) -> bool {
    due_period(body, safe, tier).is_some()
}
pub fn due_period(body: &Value, safe: Address, tier: &str) -> Option<PaymentPeriod> {
    due_period_at(body, safe, tier, chrono::Utc::now().timestamp())
}
/// [`due_period`] at an injected clock.
pub fn due_period_at(body: &Value, safe: Address, tier: &str, now: i64) -> Option<PaymentPeriod> {
    let period = payment_period(body, safe, tier)?;
    // From the renewal window's opening, one day before it is due.
    (period.renewal_opens_at() <= now
        && timestamp(&body["indexed_as_of"])
            .is_some_and(|indexed| indexed >= period.last_payment_at))
    .then_some(period)
}
/// Fresh consent may renew a proven prior period, never an unresolved send.
pub fn renewal_allowed(p: &Progress, confirmation: i64, period: Option<&PaymentPeriod>) -> bool {
    p.state == "active"
        && confirmation > p.confirmation_unix
        && period.is_some_and(|period| {
            period.last_payment_at < period.next_payment_due
                && period.next_payment_due <= period.paid_until
                && period.renewal_opens_at() <= chrono::Utc::now().timestamp()
                && p.entitled_until
                    .is_some_and(|until| period.paid_until >= until)
        })
}
pub fn blocks(p: &Progress, confirmation_unix: i64) -> bool {
    // A new confirmation must never override an unresolved send. Successful
    // prior periods may be renewed only after a new explicit confirmation.
    matches!(
        p.state.as_str(),
        "sending" | "pending" | "awaiting_index" | "unknown" | "active"
    ) || p.confirmation_unix == confirmation_unix
        && matches!(p.state.as_str(), "active" | "expired")
}
/// Only for the direct response to the tier-bearing POST sent in this process.
/// Reconciliation after a crash cannot prove the original send was skipped.
pub fn observe_collection(p: &mut Progress, body: &Value) {
    // The issuer explicitly reports that its tier-bearing handler did not run.
    // This only resolves this fresh unsent attempt, never an older uncertain send.
    if bound(body, p.safe)
        && p.state == "sending"
        && p.tx_hash.is_none()
        && p.entitled_until.is_none()
        && body["checked"] == false
        && body.get("collect").is_none()
        && body["retry_after_s"]
            .as_u64()
            .is_some_and(|seconds| seconds > 0)
    {
        p.state = "not_collected".into();
        return;
    }
    // A renewal sent inside the renewal window that the curator answers `not_due` (its own early
    // window is shorter) reports no transaction, and the period it renews is still the one on
    // record. Resolved as not collected, so this progress record does not wait for an index that
    // will never move. Orbit's own payment record still counts the send.
    if bound(body, p.safe)
        && p.state == "sending"
        && p.renewal_period.is_some()
        && p.tx_hash.is_none()
        && p.entitled_until.is_none()
        && crate::feed::billing::collect_outcome(body) == Some("not_due")
        && body["collect"]["tx_hash"].is_null()
    {
        p.state = "not_collected".into();
        return;
    }
    observe(p, body);
}
pub fn observe(p: &mut Progress, body: &Value) {
    // A read with no collection answer carries no evidence about a payment. It may move a record on
    // along the curator's verified picture, but it never turns a settled or ended record into
    // "unknown", which means a payment may be under way.
    let passive = body.get("collect").is_none();
    if !bound(body, p.safe) {
        if !(passive && matches!(p.state.as_str(), "active" | "expired" | "not_collected")) {
            p.state = "unknown".into();
        }
        return;
    }
    // A passive answer older than one this record already reflects says nothing new. It must not
    // move `active` back to `awaiting_index`.
    if body.get("collect").is_none()
        && let (Some(seen), Some(served)) = (
            p.indexed_as_of.as_ref().and_then(|s| timestamp(&json!(s))),
            timestamp(&body["indexed_as_of"]),
        )
        && served < seen
    {
        return;
    }
    p.observed_unix = chrono::Utc::now().timestamp();
    p.indexed_as_of = body["indexed_as_of"].as_str().map(str::to_owned);
    if let Some(hash) = body["collect"]["tx_hash"].as_str() {
        p.tx_hash = Some(hash.into());
    }
    // A passive account read cannot erase a previously proven unsent attempt.
    // New collection evidence still follows the normal reconciliation path.
    if p.state == "not_collected"
        && p.tx_hash.is_none()
        && p.entitled_until.is_none()
        && body.get("collect").is_none()
    {
        return;
    }
    // An "unknown" record whose own latest payment the curator showed settled (`paid_at`; every new
    // send clears it), on a picture whose index has reached that payment, shows no newer one for
    // the tier and nothing pulled: the uncertainty is resolved on the curator's own record.
    if p.state == "unknown"
        && p.tx_hash.is_some()
        && p.entitled_until.is_some()
        && p.paid_at.is_some_and(|paid| {
            timestamp(&body["indexed_as_of"]).is_some_and(|indexed| indexed >= paid)
                && payment_period(body, p.safe, &p.tier)
                    .is_none_or(|current| current.last_payment_at == paid)
        })
        && nothing_pulled(body)
    {
        p.state = "active".into();
    }
    let settled = if let Some(prior) = &p.renewal_period {
        payment_period(body, p.safe, &p.tier).is_some_and(|current| {
            current.last_payment_at > prior.last_payment_at
                && current.next_payment_due > prior.next_payment_due
                && timestamp(&body["indexed_as_of"])
                    .is_some_and(|indexed| indexed >= current.last_payment_at)
        })
    } else {
        payment_current(body, p.safe, &p.tier) || p.state == "active"
    };
    let indexed = timestamp(&body["indexed_as_of"]);
    let entitled = entitlement_until(body, p.safe, &p.tier, p.observed_unix);
    if let Some(until) = entitled.filter(|_| settled) {
        p.entitled_until = Some(until);
        // The payment this record entitles, once the index covers it.
        if let Some(paid) = payment_period(body, p.safe, &p.tier)
            .map(|period| period.last_payment_at)
            .filter(|paid| indexed.is_some_and(|indexed| indexed >= *paid))
        {
            p.paid_at = Some(p.paid_at.map_or(paid, |seen| seen.max(paid)));
        }
        p.state = "active".into();
        return;
    }
    // The curator's own clock decides when a confirmed plan ended. Its verified picture shows no
    // current layer for the tier, the payment on record was seen settled (`paid_at`), and the index
    // has reached that payment: the plan has ended, and a fresh subscription may start. An
    // unconfirmed payment, or an index older than it, keeps the record awaiting the index, so
    // nothing is paid twice. Orbit's own `entitled_until` is only the fallback when no payment time
    // is on record.
    if matches!(p.state.as_str(), "active" | "awaiting_index")
        && entitled.is_none()
        && p.entitled_until.is_some()
        && p.paid_at
            .is_some_and(|paid| indexed.is_some_and(|indexed| indexed >= paid))
        && nothing_pulled(body)
    {
        p.state = "expired".into();
        return;
    }
    if p.entitled_until.is_some_and(|until| {
        p.observed_unix >= until
            && timestamp(&body["indexed_as_of"]).is_some_and(|indexed| indexed >= until)
    }) {
        p.state = "expired".into();
        return;
    }
    p.state = match crate::feed::billing::collect_outcome(body) {
        Some("pulled" | "not_due") => "awaiting_index",
        Some("pending" | "in_flight" | "cooldown") => "pending",
        // Retryable: the curator's own checks were unavailable. Never unknown.
        Some(o) if o == crate::feed::billing::COLLECT_CHECKS_UNAVAILABLE => "pending",
        Some(
            "approval_missing"
            | "approval_too_large"
            | "balance_insufficient"
            | "disabled"
            | "module_unavailable",
        ) if p.state == "sending" && p.tx_hash.is_none() && p.entitled_until.is_none() => {
            "not_collected"
        }
        // A later renewal-funding refusal does not undo an earlier payment or
        // resolve an uncertain send. Preserve the reconciliation requirement.
        Some(
            "approval_missing"
            | "approval_too_large"
            | "balance_insufficient"
            | "disabled"
            | "module_unavailable",
        ) => "awaiting_index",
        Some(o) if o == crate::feed::billing::COLLECT_REFUSED => {
            if p.state == "sending" && p.tx_hash.is_none() && p.entitled_until.is_none() {
                "not_collected"
            } else {
                "awaiting_index"
            }
        }
        // A plain read of an ended plan is no payment: it stays ended.
        None if passive && p.state == "expired" => "expired",
        // Failure may follow submission. Never infer that it is safe to send again.
        _ if matches!(p.state.as_str(), "active" | "awaiting_index") => "awaiting_index",
        _ => "unknown",
    }
    .into();
}
/// The typed code of the refusal while an earlier plan payment may still be under way (a collection
/// sent, and its outcome not settled).
pub const EARLIER_PAYMENT_UNCONFIRMED: &str = "earlier_payment_unconfirmed";

/// An earlier collection that may still be under way. A record that is settled, ended or proven
/// unsent is not one.
pub fn unresolved(p: &Progress) -> bool {
    matches!(
        p.state.as_str(),
        "sending" | "pending" | "awaiting_index" | "unknown"
    )
}

/// An unresolved record whose latest payment the curator already showed settled (`paid_at`, cleared
/// by every new send). The curator's current record can settle it (see [`observe`]), so a
/// reconciling read is worth making before a new plan is refused over it.
pub fn settles_on_read(p: &Progress) -> bool {
    matches!(p.state.as_str(), "unknown" | "awaiting_index")
        && p.tx_hash.is_some()
        && p.paid_at.is_some()
        && p.entitled_until.is_some()
}

/// Whether `safe` has a record that [`settles_on_read`].
pub fn any_settles_on_read(state: &Path, safe: Address) -> bool {
    let Ok(files) = std::fs::read_dir(state.join("subscription-progress")) else {
        return false;
    };
    files.flatten().any(|f| {
        std::fs::read(f.path())
            .ok()
            .and_then(|b| serde_json::from_slice::<Progress>(&b).ok())
            .is_some_and(|p| p.safe == safe && settles_on_read(&p))
    })
}

/// The refusal when a new plan, or a new price for one, waits for an earlier payment's outcome. It
/// names the step, never "reconcile" or "try again": billing status asks the curator to settle the
/// record, and that is all there is to do until the curator confirms it.
pub fn earlier_payment_refusal(machine: &str, tier: &str) -> (String, Value) {
    (
        format!(
            "REFUSED: an earlier {tier} plan payment from this Safe isn't confirmed yet, so a new \
             plan or price can't be prepared until it is. This is what stops a payment being \
             made twice. Nothing new was charged. Call get_billing_status for safe `{machine}` \
             (it asks the curator to settle the record), then present_subscription_quote again. \
             If the payment still isn't settled, tell the owner their earlier payment is still \
             being confirmed and do not pay again. If it stays unsettled for more than a day, \
             write a support bundle (orbit-mcp support-bundle) and ask Dialectic support to \
             check that payment."
        ),
        json!({
            "code": EARLIER_PAYMENT_UNCONFIRMED,
            "tier": tier,
            "next": {"tool": "get_billing_status", "args": {"safe": machine}},
        }),
    )
}
/// This answer carries no sign of a payment taken or under way: no collection answer at all, or one
/// that says nothing was pulled. Any other outcome, or a transaction hash, keeps the record
/// waiting.
fn nothing_pulled(body: &Value) -> bool {
    if !body["collect"]["tx_hash"].is_null() {
        return false;
    }
    match crate::feed::billing::collect_outcome(body) {
        None => body.get("collect").is_none(),
        Some(o) => {
            o == crate::feed::billing::COLLECT_REFUSED
                || matches!(
                    o,
                    "not_due"
                        | "approval_missing"
                        | "approval_too_large"
                        | "balance_insufficient"
                        | "disabled"
                        | "module_unavailable"
                )
        }
    }
}
/// Plain next step when the curator refused to collect. Neutral on purpose:
/// the owner is never told why (the internal reason stays in structured fields).
pub const COLLECT_REFUSED_NEXT: &str =
    "This payment wasn't taken. Nothing was charged. Paid access can't be set up for this wallet.";
/// Plain next step when the curator could not finish its payment checks.
pub const COLLECT_CHECKS_UNAVAILABLE_NEXT: &str =
    "Orbit couldn't finish the payment checks right now. Nothing was charged; try again later.";

/// `next`, with a plain sentence of its own when the latest collection answer
/// was a refusal or an unavailable check.
pub fn next_with_collect(p: &Progress, body: &Value) -> Value {
    let mut v = next(p);
    let sentence = match crate::feed::billing::collect_outcome(body) {
        Some(o) if o == crate::feed::billing::COLLECT_REFUSED && p.state == "not_collected" => {
            Some(COLLECT_REFUSED_NEXT)
        }
        Some(o)
            if o == crate::feed::billing::COLLECT_CHECKS_UNAVAILABLE && p.state == "pending" =>
        {
            Some(COLLECT_CHECKS_UNAVAILABLE_NEXT)
        }
        _ => None,
    };
    if let Some(s) = sentence {
        v["next"] = json!(s);
    }
    v
}
/// A payment whose outcome is not settled yet. It is read inside get_billing_status, so it never
/// tells the agent to read that tool.
pub const PAYMENT_UNSETTLED_NEXT: &str = "The last payment's outcome isn't settled yet. Do not \
     approve or pay again (check_now included) until the billing status shows it settled or \
     ended. The renewal balance and allowance don't show whether the paid period is valid. \
     Check again on your next routine, not in a loop; if it is still not settled after a day, \
     tell the owner.";
/// The typed code an unsettled payment carries, the same one the quote and approval refusals use.
pub const PAYMENT_UNSETTLED_CODE: &str = "earlier_payment_unconfirmed";
/// The step once the curator shows the paid plan ended.
pub const PLAN_ENDED_NEXT: &str = "The paid plan has ended and nothing is waiting to be paid. To subscribe again, show the owner the price with present_subscription_quote, then call confirm_subscription once they agree.";
pub fn next(p: &Progress) -> Value {
    let mut v = next_untyped(p);
    if v["next"] == PAYMENT_UNSETTLED_NEXT {
        v["code"] = json!(PAYMENT_UNSETTLED_CODE);
    }
    v
}
fn next_untyped(p: &Progress) -> Value {
    json!({"state":p.state,"tx_hash":p.tx_hash,"indexed_as_of":p.indexed_as_of,
        "next":if p.state=="active" {"Paid access is reported active. Install the requested paid packages and resume setup; no collection is needed for this confirmed period."} else if p.state=="not_collected" {"The curator did not collect this attempt. Check its retry delay or funding refusal, then obtain a fresh quote and confirmation before retrying."} else if p.state=="expired" {PLAN_ENDED_NEXT} else {PAYMENT_UNSETTLED_NEXT}})
}
pub fn summary(
    state: &Path,
    safe: Option<Address>,
    tier: &str,
    confirmation_unix: i64,
) -> Result<Option<Value>, String> {
    let directory = state.join("subscription-progress");
    let files = match std::fs::read_dir(directory) {
        Ok(v) => v,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("Payment progress unavailable".into()),
    };
    let mut progress = Vec::new();
    for file in files {
        let p: Progress = serde_json::from_slice(
            &std::fs::read(file.map_err(|e| e.to_string())?.path()).map_err(|e| e.to_string())?,
        )
        .map_err(|_| "Payment progress unreadable")?;
        if safe.is_none_or(|s| s == p.safe)
            && p.tier == tier
            && (p.confirmation_unix == confirmation_unix || blocks(&p, confirmation_unix))
        {
            progress.push(p);
        }
    }
    if progress.is_empty() {
        return Ok(None);
    }
    let now = chrono::Utc::now().timestamp();
    let active = progress.iter().all(|p| {
        p.state == "active"
            && p.entitled_until.is_some_and(|until| until > now)
            && (0..=60).contains(&(now - p.observed_unix))
    });
    Ok(Some(
        json!({"step":if active {"active"} else {"verify_payment"},"progress":progress.iter().map(next).collect::<Vec<_>>(),
        "next":if active {"Read get_billing_status for current entitlement, then install the requested paid packages. Do not repeat collection."} else {"Reconcile the recorded payment with get_billing_status and the curator. Do not collect or re-approve again while payment is unresolved."}}),
    ))
}
#[cfg(test)]
mod tests {
    use super::*;
    fn sent(state: &str, tx: bool, started: i64) -> Progress {
        Progress {
            safe: Address::repeat_byte(1),
            curator: "test".into(),
            endpoint: "https://issuer.example".into(),
            tier: "pro".into(),
            confirmation_unix: 1,
            started_unix: started,
            state: state.into(),
            tx_hash: tx.then(|| format!("0x{}", "ab".repeat(32))),
            indexed_as_of: None,
            entitled_until: None,
            observed_unix: 0,
            renewal_period: None,
            paid_at: None,
        }
    }

    /// Orbit's own count of collections sent for a plan survives a restart (it is a file, read
    /// fresh every time).
    #[test]
    fn a_collection_refusal_stands_only_for_the_attempt_it_was_recorded_for() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = Progress {
            safe: Address::repeat_byte(1),
            curator: "dialectic".into(),
            endpoint: "https://feed.example".into(),
            tier: "pro".into(),
            confirmation_unix: 100,
            started_unix: 110,
            state: "not_collected".into(),
            tx_hash: None,
            indexed_as_of: None,
            entitled_until: None,
            observed_unix: 0,
            renewal_period: None,
            paid_at: None,
        };
        assert_eq!(standing_refusal(dir.path(), &p, 100), None);
        save_refusal(dir.path(), &p, "paid_unavailable").unwrap();
        assert_eq!(
            standing_refusal(dir.path(), &p, 100).as_deref(),
            Some("paid_unavailable")
        );
        // Another confirmation, a later attempt, or anything but "nothing collected".
        assert_eq!(standing_refusal(dir.path(), &p, 101), None);
        let mut later = p.clone();
        later.started_unix = 120;
        assert_eq!(standing_refusal(dir.path(), &later, 100), None);
        let mut sending = p.clone();
        sending.state = "sending".into();
        assert_eq!(standing_refusal(dir.path(), &sending, 100), None);
        p.state = "active".into();
        assert_eq!(standing_refusal(dir.path(), &p, 100), None);
        p.state = "not_collected".into();
        clear_refusal(dir.path(), p.safe, &p.curator, &p.endpoint, &p.tier);
        assert_eq!(standing_refusal(dir.path(), &p, 100), None);
    }

    #[test]
    fn collect_refused_with_nothing_sent_is_not_collected_with_its_sentence() {
        let mut p = sent("sending", false, 1);
        let body = json!({"safe":p.safe,"collect":{"outcome":"refused","reason":"sanctioned"},"layers":[]});
        observe(&mut p, &body);
        assert_eq!(p.state, "not_collected");
        let n = next_with_collect(&p, &body);
        assert_eq!(n["next"], COLLECT_REFUSED_NEXT);
        assert_eq!(n["state"], "not_collected");
    }
    /// An unsettled payment's step names no tool.
    #[test]
    fn an_unsettled_payment_never_says_read_get_billing_status() {
        let p = sent("awaiting_index", true, 1);
        let n = next(&p);
        assert_eq!(n["next"], PAYMENT_UNSETTLED_NEXT);
        assert_eq!(
            n["code"], PAYMENT_UNSETTLED_CODE,
            "typed, so an agent stops polling"
        );
        assert!(PAYMENT_UNSETTLED_NEXT.contains("not in a loop"));
        assert!(!PAYMENT_UNSETTLED_NEXT.contains("get_billing_status"));
    }
    #[test]
    fn collect_refused_after_a_send_keeps_reconciliation() {
        let mut p = sent("sending", true, 1);
        observe(
            &mut p,
            &json!({"safe":Address::repeat_byte(1),"collect":{"outcome":"refused","reason":"sanctioned"},"layers":[]}),
        );
        assert_eq!(p.state, "awaiting_index");
    }
    #[test]
    fn collect_checks_unavailable_is_pending_never_unknown() {
        let mut p = sent("sending", false, 1);
        let body = json!({"safe":p.safe,"collect":{"outcome":"screen_unavailable","tier":"pro"},"layers":[]});
        observe(&mut p, &body);
        assert_eq!(p.state, "pending");
        assert_eq!(
            next_with_collect(&p, &body)["next"],
            COLLECT_CHECKS_UNAVAILABLE_NEXT
        );
    }
    #[test]
    fn new_collect_sentences_stay_neutral() {
        for s in [COLLECT_REFUSED_NEXT, COLLECT_CHECKS_UNAVAILABLE_NEXT] {
            let l = s.to_lowercase();
            for bad in ["sanction", "screening", "http", "facilitator", "x402"] {
                assert!(!l.contains(bad), "{s}");
            }
        }
    }
    #[test]
    fn the_send_ledger_counts_sends_and_survives_a_restart() {
        let d = tempfile::tempdir().unwrap();
        let safe = Address::repeat_byte(1);
        let key = (safe, "test", "https://issuer.example", "pro");
        assert!(
            load_sends(d.path(), key.0, key.1, key.2, key.3)
                .unwrap()
                .is_none()
        );
        record_send(d.path(), key.0, key.1, key.2, key.3, 1_000, 600, "20000").unwrap();
        record_send(d.path(), key.0, key.1, key.2, key.3, 5_000, 600, "20000").unwrap();
        // A "restart": nothing in memory, only the file.
        let l = load_sends(d.path(), key.0, key.1, key.2, key.3)
            .unwrap()
            .unwrap();
        assert_eq!(
            l,
            SendLedger {
                first_sent_unix: 1_000,
                last_sent_unix: 5_000,
                sends: 2,
                period_s: 600,
                amount_raw: "20000".into(),
            }
        );
        assert!(
            load_sends(d.path(), key.0, key.1, key.2, "basic")
                .unwrap()
                .is_none(),
            "per plan"
        );
        // An owner-approved payment at new terms re-anchors the windows with the new period and
        // price.
        record_send(d.path(), key.0, key.1, key.2, key.3, 9_000, 900, "30000").unwrap();
        let l = load_sends(d.path(), key.0, key.1, key.2, key.3)
            .unwrap()
            .unwrap();
        assert_eq!((l.first_sent_unix, l.last_sent_unix), (9_000, 9_000));
        assert_eq!((l.period_s, l.amount_raw.as_str()), (900, "30000"));
    }

    /// A corrupt record never blocks a payment for good: the next recorded send starts a fresh
    /// record.
    #[test]
    fn a_corrupt_send_record_is_replaced_by_the_next_send() {
        let d = tempfile::tempdir().unwrap();
        let safe = Address::repeat_byte(1);
        let key = (safe, "test", "https://issuer.example", "pro");
        let file = sends_path(d.path(), key.0, key.1, key.2, key.3);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, b"{not json").unwrap();
        assert!(load_sends(d.path(), key.0, key.1, key.2, key.3).is_err());
        record_send(d.path(), key.0, key.1, key.2, key.3, 7_000, 600, "20000").unwrap();
        let l = load_sends(d.path(), key.0, key.1, key.2, key.3)
            .unwrap()
            .unwrap();
        assert_eq!(
            (l.first_sent_unix, l.last_sent_unix, l.sends),
            (7_000, 7_000, 1)
        );
    }

    /// The block and renew_subscription share one "due" predicate (an index that has not caught up
    /// is not due), and the consented plan's layer is the one described.
    #[test]
    fn the_renewal_block_agrees_with_the_tool_and_prefers_the_consented_plan() {
        let safe = Address::repeat_byte(1);
        let now = chrono::Utc::now().timestamp();
        let stamp = |t: i64| chrono::DateTime::from_timestamp(t, 0).unwrap().to_rfc3339();
        let layer = |tier: &str| {
            serde_json::json!({
                "tier": tier, "state": "current",
                "last_payment_at": stamp(now - 200_000), "next_payment_due": stamp(now - 10),
                "paid_until": stamp(now + 100_000)})
        };
        let lagging = serde_json::json!({"safe": safe, "indexed_as_of": stamp(now - 300_000),
            "layers": [layer("pro")]});
        assert_eq!(
            renewal_block(&lagging, safe, Some(("pro", "20.00")), false, now)["due"],
            false
        );
        assert!(!renewal_due(&lagging, safe, "pro"));
        let both = serde_json::json!({"safe": safe, "indexed_as_of": stamp(now),
            "layers": [layer("basic"), layer("pro")]});
        assert_eq!(
            renewal_block(&both, safe, Some(("pro", "20.00")), false, now)["tier"],
            "pro"
        );
        assert!(renewal_due(&both, safe, "pro"));
    }

    /// A package that names no plan gets no coverage claim.
    #[test]
    fn an_install_refusal_for_a_package_with_no_plan_claims_nothing() {
        let (msg, data) = activating_install_refusal("acme/x", None, "pro", 60);
        assert!(!msg.contains("does not include"), "{msg}");
        assert!(!msg.contains("no new payment is needed"), "{msg}");
        assert!(
            msg.contains("activating") && msg.contains("get_billing_status"),
            "{msg}"
        );
        assert!(data["covers_package"].is_null(), "{data}");
    }

    #[test]
    fn the_renewal_block_says_what_the_agent_may_do() {
        let safe = Address::repeat_byte(1);
        let now = chrono::Utc::now().timestamp();
        let stamp = |t: i64| chrono::DateTime::from_timestamp(t, 0).unwrap().to_rfc3339();
        let body = serde_json::json!({"safe": safe, "indexed_as_of": stamp(now), "layers": [{
            "tier": "pro", "state": "current",
            "last_payment_at": stamp(now - 200_000), "next_payment_due": stamp(now - 10),
            "paid_until": stamp(now + 100_000)}]});
        let consented = renewal_block(&body, safe, Some(("pro", "20.00")), false, now);
        assert_eq!(consented["due"], true);
        assert!(
            consented["next"]
                .as_str()
                .unwrap()
                .contains("renew_subscription")
        );
        let none = renewal_block(&body, safe, None, false, now);
        assert!(none["next"].as_str().unwrap().contains("Ask the owner"));
        let other = renewal_block(&body, safe, Some(("basic", "5.00")), false, now);
        assert!(other["next"].as_str().unwrap().contains("not pro"));
        assert!(
            renewal_block(
                &serde_json::json!({"safe": safe, "layers": []}),
                safe,
                None,
                false,
                now
            )
            .is_null()
        );
    }

    /// Only a collected payment (a transaction on record) not yet indexed, and only for one paid
    /// period after it was sent.
    #[test]
    fn a_collected_unindexed_payment_is_activating_for_one_period() {
        assert!(activating(&sent("awaiting_index", true, 1_000), 1_500, 600));
        assert!(
            !activating(&sent("awaiting_index", false, 1_000), 1_500, 600),
            "no tx: not proven"
        );
        assert!(
            !activating(&sent("awaiting_index", true, 1_000), 1_601, 600),
            "older than a period"
        );
        assert!(
            !activating(&sent("active", true, 1_000), 1_500, 600),
            "already active"
        );
        assert!(
            !activating(&sent("pending", true, 1_000), 1_500, 600),
            "outcome not known"
        );
    }

    #[test]
    fn activating_for_reads_the_safe_s_records_with_the_tier_s_period() {
        let d = tempfile::tempdir().unwrap();
        save(d.path(), &sent("awaiting_index", true, 1_000)).unwrap();
        let issuer = ("test", "https://issuer.example");
        let found = activating_for(d.path(), Address::repeat_byte(1), issuer, 1_500, |t| {
            (t == "pro").then_some(600)
        });
        assert_eq!(found.len(), 1);
        assert!(
            activating_for(d.path(), Address::repeat_byte(1), issuer, 1_500, |_| None).is_empty(),
            "no period, no claim"
        );
        assert!(
            activating_for(d.path(), Address::repeat_byte(2), issuer, 1_500, |_| Some(
                600
            ))
            .is_empty(),
            "other Safe"
        );
        // Another curator's or endpoint's payment is not this one's.
        assert!(
            activating_for(
                d.path(),
                Address::repeat_byte(1),
                ("other", "https://issuer.example"),
                1_500,
                |_| Some(600)
            )
            .is_empty(),
            "other curator"
        );
        assert!(
            activating_for(
                d.path(),
                Address::repeat_byte(1),
                ("test", "https://other.example"),
                1_500,
                |_| Some(600)
            )
            .is_empty(),
            "other endpoint"
        );
    }

    /// The install refusal says "no new payment is needed" only when the activating plan covers the
    /// package, and points at get_billing_status with a wait instead of an immediate retry.
    #[test]
    fn the_activating_install_refusal_is_accurate_and_paced() {
        let (msg, data) = activating_install_refusal("acme/pro-pack", Some("basic"), "pro", 60);
        assert!(msg.contains(ACTIVATING), "{msg}");
        assert_eq!(data["code"], "access_activating");
        assert_eq!(data["retry_after_s"], 60);
        assert!(data.get("retry").is_none(), "no bare retry flag: {data}");
        assert!(msg.contains("get_billing_status"), "{msg}");
        assert!(!msg.contains("again shortly"), "{msg}");

        let (msg, data) = activating_install_refusal("acme/pro-pack", Some("pro"), "basic", 60);
        assert!(!msg.contains("no new payment is needed"), "{msg}");
        assert!(msg.contains("basic") && msg.contains("pro"), "{msg}");
        assert_eq!(data["code"], "access_activating");
        assert_eq!(data["covers_package"], false);
    }

    #[test]
    fn explicit_precollection_cooldown_does_not_resolve_older_unknown_send() {
        let safe = Address::repeat_byte(1);
        let body = json!({"safe":safe,"checked":false,"retry_after_s":10,"layers":[]});
        let mut p = Progress {
            safe,
            curator: "test".into(),
            endpoint: "test".into(),
            tier: "pro".into(),
            confirmation_unix: 1,
            started_unix: 1,
            state: "sending".into(),
            tx_hash: None,
            indexed_as_of: None,
            entitled_until: None,
            observed_unix: 0,
            renewal_period: None,
            paid_at: None,
        };
        observe_collection(&mut p, &body);
        assert_eq!(p.state, "not_collected");
        let dir = tempfile::tempdir().unwrap();
        let passive = json!({"safe":safe,"layers":[]});
        observe(&mut p, &passive);
        assert_eq!(p.state, "not_collected");
        observe(&mut p, &passive);
        save(dir.path(), &p).unwrap();
        p = load(dir.path(), safe, "test", "test", "pro")
            .unwrap()
            .unwrap();
        assert_eq!(p.state, "not_collected");
        assert!(!blocks(&p, 2));
        p.state = "sending".into();
        observe(&mut p, &body);
        assert_eq!(p.state, "unknown");
        assert!(blocks(&p, 2));
    }
    #[test]
    fn renewal_requires_advanced_payment_even_when_collector_says_pulled() {
        let safe = Address::repeat_byte(1);
        let now = chrono::Utc::now().timestamp();
        let stamp = |n| chrono::DateTime::from_timestamp(n, 0).unwrap().to_rfc3339();
        let mut body = json!({"safe":safe,"indexed_as_of":stamp(now-180),"collect":{"outcome":"pulled"},
            "layers":[{"tier":"pro","state":"grace","entitled":true,"last_payment_at":stamp(now-240),
            "next_payment_due":stamp(now-120),"paid_until":stamp(now+600)}]});
        assert!(active(&body, safe, "pro"));
        assert!(!payment_current(&body, safe, "pro"));
        let mut p = Progress {
            safe,
            curator: "test".into(),
            endpoint: "test".into(),
            tier: "pro".into(),
            confirmation_unix: now,
            started_unix: now,
            state: "sending".into(),
            tx_hash: None,
            indexed_as_of: None,
            entitled_until: None,
            observed_unix: 0,
            renewal_period: due_period(&body, safe, "pro"),
            paid_at: None,
        };
        observe(&mut p, &body);
        assert_eq!(p.state, "awaiting_index");
        assert!(blocks(&p, now + 1));
        body["layers"][0]["state"] = json!("current");
        body["layers"][0]["next_payment_due"] = json!(stamp(now));
        assert!(!payment_current(&body, safe, "pro"));
        observe(&mut p, &body);
        assert_eq!(p.state, "awaiting_index");
        body["layers"][0]["last_payment_at"] = json!(stamp(now));
        body["layers"][0]["next_payment_due"] = json!(stamp(now + 120));
        body["indexed_as_of"] = json!(stamp(now));
        observe(&mut p, &body);
        assert_eq!(p.state, "active");
    }
    #[test]
    fn paid_then_stale_free_never_recollects_or_uses_future_allowance_as_entitlement() {
        let dir = tempfile::tempdir().unwrap();
        let safe = Address::repeat_byte(1);
        let mut p = Progress {
            safe,
            curator: "test".into(),
            endpoint: "http://127.0.0.1:1".into(),
            tier: "pro".into(),
            confirmation_unix: 1,
            started_unix: 2,
            state: "sending".into(),
            tx_hash: None,
            indexed_as_of: None,
            entitled_until: None,
            observed_unix: 0,
            renewal_period: None,
            paid_at: None,
        };
        save(dir.path(), &p).unwrap();
        assert!(blocks(
            &load(dir.path(), safe, "test", &p.endpoint, "pro")
                .unwrap()
                .unwrap(),
            1
        ));
        observe(
            &mut p,
            &json!({"safe":safe,"collect":{"outcome":"pulled","tx_hash":"0xfixture"},"layers":[]}),
        );
        assert_eq!(p.state, "awaiting_index");
        assert!(blocks(&p, 99));
        observe(
            &mut p,
            &json!({"safe":safe,"layers":[{"tier":"pro","state":"current","entitled":true,"paid_until":"2099-01-01T00:00:00Z"}],"allowance":"0","balance":"0"}),
        );
        assert_eq!(p.state, "active");
        assert!(blocks(&p, 1));
        assert!(blocks(&p, 99));
        observe(
            &mut p,
            &json!({"safe":safe,"layers":[],"effective_tier":{"id":"free"},"indexed_as_of":"old"}),
        );
        assert_eq!(p.state, "awaiting_index");
        assert!(blocks(&p, 99));
        for outcome in ["balance_insufficient", "approval_missing", "disabled"] {
            observe(
                &mut p,
                &json!({"safe":safe,"collect":{"outcome":outcome},"layers":[]}),
            );
            assert_eq!(p.state, "awaiting_index");
            assert!(
                blocks(&p, 99),
                "later {outcome} cannot authorize a second payment"
            );
        }
        assert!(!active(
            &json!({"safe":Address::repeat_byte(2),"layers":[{"tier":"pro","state":"current","entitled":true,"paid_until":"2099-01-01T00:00:00Z"}]}),
            safe,
            "pro"
        ));
        assert!(!active(
            &json!({"safe":safe,"layers":[{"tier":"basic","state":"current","entitled":true,"paid_until":"2099-01-01T00:00:00Z"}]}),
            safe,
            "pro"
        ));
    }
    #[test]
    fn expired_unbound_and_stale_progress_never_claim_current_access() {
        let dir = tempfile::tempdir().unwrap();
        let safe = Address::repeat_byte(1);
        let now = chrono::Utc::now().timestamp();
        let mut p = Progress {
            safe,
            curator: "test".into(),
            endpoint: "http://127.0.0.1:1".into(),
            tier: "pro".into(),
            confirmation_unix: 1,
            started_unix: now,
            state: "active".into(),
            tx_hash: Some("0xfixture".into()),
            indexed_as_of: None,
            entitled_until: Some(now + 600),
            observed_unix: now - 61,
            renewal_period: None,
            paid_at: None,
        };
        save(dir.path(), &p).unwrap();
        assert_eq!(
            summary(dir.path(), Some(safe), "pro", 1).unwrap().unwrap()["step"],
            "verify_payment"
        );
        assert!(
            summary(dir.path(), Some(Address::repeat_byte(2)), "pro", 1)
                .unwrap()
                .is_none()
        );
        assert!(!active(
            &json!({"safe":safe,"layers":[{"tier":"pro","state":"current","entitled":true,"paid_until":"2000-01-01T00:00:00Z"}]}),
            safe,
            "pro"
        ));
        assert!(!active(
            &json!({"safe":safe,"layers":[{"tier":"pro","state":"current","entitled":false,"paid_until":"2099-01-01T00:00:00Z"}]}),
            safe,
            "pro"
        ));
        p.entitled_until = Some(now - 10);
        observe(
            &mut p,
            &json!({"safe":safe,"indexed_as_of":chrono::Utc::now().to_rfc3339(),"layers":[{"tier":"pro","state":"lapsed","entitled":false,"paid_until":"2000-01-01T00:00:00Z"}]}),
        );
        assert_eq!(p.state, "expired");
        // Renewal requires another explicit confirmation, including after expiry.
        assert!(blocks(&p, 1));
        assert!(!blocks(&p, 2));
    }

    const DAY: i64 = 86_400;
    fn stamp(t: i64) -> String {
        chrono::DateTime::from_timestamp(t, 0).unwrap().to_rfc3339()
    }
    /// A Pro period paid at `paid`, indexed by the curator, with Orbit's own `entitled_until` still
    /// ahead.
    fn paid_pro(safe: Address, paid: i64, now: i64) -> (Progress, Value) {
        let mut p = Progress {
            safe,
            curator: "test".into(),
            endpoint: "http://127.0.0.1:1".into(),
            tier: "pro".into(),
            confirmation_unix: 1,
            started_unix: paid - 5,
            state: "sending".into(),
            tx_hash: None,
            indexed_as_of: None,
            entitled_until: None,
            observed_unix: 0,
            renewal_period: None,
            paid_at: None,
        };
        observe(
            &mut p,
            &json!({"safe":safe,"collect":{"outcome":"pulled","tx_hash":"0xpaid"},"layers":[]}),
        );
        assert_eq!(p.state, "awaiting_index");
        let current = json!({"safe":safe,"indexed_as_of":stamp(paid + 60),"layers":[{
            "tier":"pro","state":"current","entitled":true,
            "last_payment_at":stamp(paid),"next_payment_due":stamp(now + 3_600),
            "paid_until":stamp(now + 4 * DAY)}]});
        observe(&mut p, &current);
        assert_eq!(p.state, "active");
        assert_eq!(p.paid_at, Some(paid));
        (p, current)
    }
    fn free(safe: Address, indexed: i64) -> Value {
        json!({"safe":safe,"indexed_as_of":stamp(indexed),"layers":[],
            "effective_tier":{"id":"free"}})
    }
    /// The curator drops the plan; the payment on record is settled and the index is past it. The
    /// record ends at once, on the curator's clock, not Orbit's own `entitled_until`, and a fresh
    /// subscription is free to start.
    #[test]
    fn a_dropped_plan_with_a_settled_indexed_payment_has_ended() {
        let safe = Address::repeat_byte(1);
        let now = chrono::Utc::now().timestamp();
        for from in ["active", "awaiting_index"] {
            let (mut p, _) = paid_pro(safe, now - 2 * DAY, now);
            p.state = from.into();
            assert!(p.entitled_until.is_some_and(|until| until > now));
            observe(&mut p, &free(safe, now));
            assert_eq!(p.state, "expired", "from {from}");
            assert!(!blocks(&p, 2), "a fresh confirmation may start");
            assert_eq!(next(&p)["next"], PLAN_ENDED_NEXT);
            let words = next(&p)["next"].as_str().unwrap().to_string();
            assert!(words.contains("plan has ended"), "{words}");
            assert!(words.contains("present_subscription_quote"), "{words}");
            assert!(!words.contains("reconcile"), "{words}");
        }
        // A collection answer that took nothing changes nothing.
        let (mut p, _) = paid_pro(safe, now - 2 * DAY, now);
        let mut body = free(safe, now);
        body["collect"] = json!({"outcome":"not_due"});
        observe(&mut p, &body);
        assert_eq!(p.state, "expired");
        // One that took (or may be taking) a payment keeps the record waiting.
        for collect in [
            json!({"outcome":"pulled","tx_hash":"0xnew"}),
            json!({"outcome":"pending"}),
            json!({"outcome":"in_flight"}),
            json!({"outcome":"something_new"}),
        ] {
            let (mut p, _) = paid_pro(safe, now - 2 * DAY, now);
            let mut body = free(safe, now);
            body["collect"] = collect.clone();
            observe(&mut p, &body);
            assert_ne!(p.state, "expired", "{collect}");
            assert!(blocks(&p, 2), "{collect}");
        }
    }
    /// A payment the curator never showed settled (a renewal sent and not yet indexed) stays
    /// awaiting the index when the curator says free: it may still settle, and must never be paid
    /// twice.
    #[test]
    fn a_dropped_plan_with_an_unconfirmed_payment_stays_waiting() {
        let safe = Address::repeat_byte(1);
        let now = chrono::Utc::now().timestamp();
        let (mut p, _) = paid_pro(safe, now - 2 * DAY, now);
        // A new send clears what the last payment proved (as check_now does).
        p.state = "sending".into();
        p.tx_hash = None;
        p.indexed_as_of = None;
        p.entitled_until = None;
        p.paid_at = None;
        p.observed_unix = 0;
        observe(
            &mut p,
            &json!({"safe":safe,"collect":{"outcome":"pulled","tx_hash":"0xrenewal"},"layers":[]}),
        );
        assert_eq!(p.state, "awaiting_index");
        observe(&mut p, &free(safe, now));
        assert_eq!(p.state, "awaiting_index");
        assert!(blocks(&p, 2));
        // An entitlement once seen, with no settled payment time on record,
        // keeps Orbit's own clock as the fallback.
        p.entitled_until = Some(now + DAY);
        observe(&mut p, &free(safe, now));
        assert_eq!(p.state, "awaiting_index");
        assert!(blocks(&p, 2));
    }
    /// An index older than the payment has not seen it yet; the record waits.
    #[test]
    fn a_dropped_plan_indexed_before_the_payment_stays_waiting() {
        let safe = Address::repeat_byte(1);
        let now = chrono::Utc::now().timestamp();
        let paid = now - 2 * DAY;
        let (mut p, _) = paid_pro(safe, paid, now);
        // Passive older answers are ignored outright; one carrying a collection answer is read, and
        // still may not end the plan.
        let mut body = free(safe, paid - 60);
        body["collect"] = json!({"outcome":"not_due"});
        observe(&mut p, &body);
        assert_eq!(p.state, "awaiting_index");
        assert!(blocks(&p, 2));
        let mut body = json!({"safe":safe,"layers":[],"effective_tier":{"id":"free"}});
        body["collect"] = json!({"outcome":"not_due"});
        observe(&mut p, &body);
        assert_eq!(p.state, "awaiting_index", "no index at all");
    }
    /// An ended plan read again with no collection answer (a free picture with no index, an answer
    /// that doesn't name the Safe, the lapsed layer again) stays ended, not "unknown".
    #[test]
    fn n_s9_a_plain_read_never_turns_an_ended_plan_unknown() {
        let safe = Address::repeat_byte(1);
        let now = chrono::Utc::now().timestamp();
        let (mut p, _) = paid_pro(safe, now - 2 * DAY, now);
        observe(&mut p, &free(safe, now));
        assert_eq!(p.state, "expired");
        for body in [
            json!({"safe":safe,"layers":[],"effective_tier":{"id":"free"},"indexed_as_of":null}),
            json!({"safe":null,"layers":[]}),
            json!({"checked":false,"retry_after_s":30}),
            free(safe, now + 60),
        ] {
            observe(&mut p, &body);
            assert_eq!(p.state, "expired", "{body}");
            assert!(!unresolved(&p), "{body}");
        }
        // A settled plan read through an answer that doesn't name the Safe
        // stays settled too.
        let (mut active, _) = paid_pro(safe, now - DAY, now);
        observe(&mut active, &json!({"checked":false,"retry_after_s":30}));
        assert_eq!(active.state, "active");
        // A collection answer is evidence, and its uncertainty is kept.
        let mut body = free(safe, now + 120);
        body["collect"] = json!({"outcome":"something_new"});
        observe(&mut p, &body);
        assert_eq!(p.state, "unknown");
        assert!(unresolved(&p));
        // A send's unbound answer is still unknown (nothing is assumed).
        let mut sending = p.clone();
        sending.state = "sending".into();
        observe(&mut sending, &json!({"error":"x"}));
        assert_eq!(sending.state, "unknown");
    }
    /// A record left "unknown" whose payment was seen settled (`paid_at`, cleared by every new
    /// send) settles on the curator's own record: ended when the layer lapsed, active while it is
    /// current or in grace. Never when the index hasn't reached the payment, a newer payment shows,
    /// or something may have been pulled.
    #[test]
    fn n_s9_a_stale_unknown_record_settles_on_the_curators_record() {
        let safe = Address::repeat_byte(1);
        let now = chrono::Utc::now().timestamp();
        let paid = now - 5 * DAY;
        let layer = |state: &str, last: i64, until: i64| {
            json!({"tier":"pro","state":state,"entitled":state != "lapsed",
                "last_payment_at":stamp(last),"next_payment_due":stamp(last + 2 * DAY),
                "paid_until":stamp(until)})
        };
        let stale = || {
            let (mut p, _) = paid_pro(safe, paid, now);
            p.state = "unknown".into();
            p
        };
        let lapsed = json!({"safe":safe,"indexed_as_of":stamp(now - 60),
            "layers":[layer("lapsed", paid, paid + 4 * DAY)]});
        let mut p = stale();
        observe(&mut p, &lapsed);
        assert_eq!(p.state, "expired");
        assert!(!unresolved(&p));
        let mut p = stale();
        observe(&mut p, &free(safe, now));
        assert_eq!(
            p.state, "expired",
            "no layer at all: nothing newer was paid"
        );
        let grace = json!({"safe":safe,"indexed_as_of":stamp(now - 60),
            "layers":[layer("grace", paid, now + DAY)]});
        let mut p = stale();
        observe(&mut p, &grace);
        assert_eq!(p.state, "active");
        assert_eq!(p.entitled_until, Some(now + DAY));
        // Not proven: each keeps the record unknown.
        let mut behind = lapsed.clone();
        behind["indexed_as_of"] = json!(stamp(paid - 60));
        let mut pulled = lapsed.clone();
        pulled["collect"] = json!({"outcome":"pulled","tx_hash":"0xnew"});
        let mut pending = lapsed.clone();
        pending["collect"] = json!({"outcome":"pending"});
        let newer = json!({"safe":safe,"indexed_as_of":stamp(now - 60),
            "layers":[layer("lapsed", paid + DAY, paid + 5 * DAY)]});
        let no_index = json!({"safe":safe,"layers":[layer("lapsed", paid, paid + 4 * DAY)]});
        for body in [behind, pulled, pending, newer, no_index] {
            let mut p = stale();
            observe(&mut p, &body);
            assert!(unresolved(&p), "{body} -> {}", p.state);
        }
        // A send never seen settled (no `paid_at`) stays unknown.
        let mut open = stale();
        open.paid_at = None;
        observe(&mut open, &lapsed);
        assert_eq!(open.state, "unknown");
        assert!(unresolved(&open));
    }
    /// One clock. The curator's period and grace decide when the plan ends; Orbit's own later
    /// `entitled_until` never extends it.
    #[test]
    fn the_curators_period_wins_over_orbits_own_clock() {
        let safe = Address::repeat_byte(1);
        let now = chrono::Utc::now().timestamp();
        let paid = now - 5 * DAY;
        let (mut p, mut current) = paid_pro(safe, paid, now);
        // Orbit's own estimate runs days past the curator's grace end.
        p.entitled_until = Some(now + 3 * DAY);
        // In the curator's grace: still active, on the curator's date.
        current["indexed_as_of"] = json!(stamp(now));
        current["layers"][0]["state"] = json!("grace");
        current["layers"][0]["next_payment_due"] = json!(stamp(now - DAY));
        current["layers"][0]["paid_until"] = json!(stamp(now + 600));
        observe(&mut p, &current);
        assert_eq!(p.state, "active");
        assert_eq!(p.entitled_until, Some(now + 600), "the curator's grace end");
        // The curator's grace ends: the layer lapses and the plan has ended,
        // with Orbit's own date nowhere near.
        p.entitled_until = Some(now + 3 * DAY);
        current["indexed_as_of"] = json!(stamp(now + 1));
        current["layers"][0]["state"] = json!("lapsed");
        current["layers"][0]["entitled"] = json!(false);
        current["layers"][0]["paid_until"] = json!(stamp(now - 1));
        observe(&mut p, &current);
        assert_eq!(p.state, "expired");
        assert!(!blocks(&p, 2));
    }
}

#[cfg(test)]
mod status_line_tests {
    use super::*;
    use alloy::primitives::U256;

    const DAY: i64 = 86_400;

    fn stamp(t: i64) -> String {
        chrono::DateTime::from_timestamp(t, 0).unwrap().to_rfc3339()
    }
    fn date(t: i64) -> String {
        chrono::DateTime::from_timestamp(t, 0)
            .unwrap()
            .format("%-d %b %Y")
            .to_string()
    }
    /// One paid `pro` layer in `state`, its payment indexed (or not).
    fn picture(safe: Address, state: &str, now: i64, due: i64, indexed: bool) -> Value {
        json!({"safe": safe, "indexed_as_of": stamp(if indexed { now } else { now - 40 * DAY }),
            "layers": [{"tier": "pro", "rank": 2, "state": state, "entitled": state != "lapsed",
                "last_payment_at": stamp(now - 30 * DAY), "next_payment_due": stamp(due),
                "paid_until": stamp(due + 3 * DAY)}]})
    }

    /// The real contradiction check: the line and `renewal.next` must say
    /// the same thing about what to do. "Nothing to do" / "do not pay" in one
    /// and "renew" in the other is a disagreement.
    fn agree(line: &str, next: &str) -> Result<(), String> {
        let hold = |s: &str| {
            let s = s.to_lowercase();
            s.contains("nothing to do")
                || s.contains("do not pay again")
                || s.contains("do not renew")
                || s.contains("check again later")
        };
        let renew = |s: &str| {
            let s = s.to_lowercase();
            (s.contains("renewal is due")
                || s.contains("renew to keep it")
                || s.contains("renew to get paid access back")
                || s.contains("ask the owner whether to renew"))
                && !hold(&s)
        };
        let auto_now = |s: &str| s.contains("call renew_subscription for this Safe");
        if hold(line) && (renew(next) || auto_now(next)) {
            return Err(format!("line holds, next renews: {line} | {next}"));
        }
        if renew(line) && hold(next) {
            return Err(format!("line renews, next holds: {line} | {next}"));
        }
        if line.starts_with("Next payment due") && (renew(next) || auto_now(next)) {
            return Err(format!("paid ahead but next renews: {line} | {next}"));
        }
        Ok(())
    }

    /// Every (layer state x index x payment progress x consent) case, at one injected clock, gets
    /// one line, and the renewal block's `next` and `due` derive from the same decision and never
    /// contradict it.

    #[test]
    fn one_decision_drives_the_line_and_the_renewal_block_in_every_case() {
        let safe = Address::repeat_byte(1);
        let now = 1_800_000_000;
        let ahead = now + 5 * DAY;
        let behind = now - DAY;
        let consents = [None, Some(("pro", "20.00")), Some(("basic", "5.00"))];
        let mut cases = 0;
        for state in ["current", "grace", "lapsed"] {
            for due in [ahead, behind] {
                for indexed in [true, false] {
                    for activating in [false, true] {
                        for consent in consents {
                            let body = picture(safe, state, now, due, indexed);
                            let b = decide(&body, safe, activating, consent, now);
                            let line = b.status_line();
                            let block = b.renewal_block();
                            // Wrappers are the same decision.
                            assert_eq!(line, status_line(&body, safe, activating, consent, now));
                            assert_eq!(block, renewal_block(&body, safe, consent, activating, now));
                            let next = block["next"].as_str().unwrap();
                            // Read inside get_billing_status, it never sends the agent back to that
                            // tool or names a mandate field.
                            assert!(!next.contains("get_billing_status"), "{next}");
                            assert!(!next.contains("global.auto_renew"), "{next}");
                            agree(&line, next).unwrap_or_else(|e| {
                                panic!("{state} due={due} indexed={indexed} activating={activating} consent={consent:?}: {e}")
                            });
                            // `due` is never true while the line holds.
                            if line.contains("nothing to do") || line.contains("check again later")
                            {
                                assert_eq!(block["due"], false, "{line}");
                            }
                            // "Paid" is only ever said for a confirmed period.
                            if line.starts_with("Paid") {
                                assert!(indexed && !activating, "{line}");
                            }
                            cases += 1;
                        }
                    }
                }
            }
        }
        assert_eq!(cases, 72);
    }

    #[cfg(feature = "write")]
    fn quoted(
        amount_raw: &str,
        amount_human: &str,
        period_s: u64,
    ) -> crate::onboard::subscribe::QuotedTier {
        crate::onboard::subscribe::QuotedTier {
            package_id: "test/subscription".into(),
            tier_id: "pro".into(),
            amount_raw: amount_raw.into(),
            amount_human: amount_human.into(),
            period_s,
            token: crate::onboard::subscribe::USDC.to_string(),
            token_symbol: "USDC".into(),
            spender: Address::repeat_byte(3).to_string(),
            source: "signed_catalog".into(),
        }
    }

    #[cfg(feature = "write")]
    fn paid(period_s: u64, amount_raw: &str) -> SendLedger {
        SendLedger {
            first_sent_unix: 0,
            last_sent_unix: 0,
            sends: 1,
            period_s,
            amount_raw: amount_raw.into(),
        }
    }

    #[cfg(feature = "write")]
    /// A due plan under signed renewal whose price went up since the last payment: the line and
    /// `next` say the owner's yes is needed once, show both terms and the route, and never say
    /// "renews automatically" or name the call that would only answer needs_owner as the step.
    #[test]
    fn changed_terms_the_owner_decides_are_said_with_both_terms_and_the_route() {
        let safe = Address::repeat_byte(1);
        let now = 1_800_000_000;
        let consent = Some(("pro", "30.00"));
        let n = terms_note(
            &quoted("25000000", "25.00", 30 * 86_400),
            &paid(2 * 86_400, "20000000"),
        )
        .unwrap();
        assert_eq!(n.owner, Some("price_changed"));
        assert_eq!(n.block()["owner_needed"], true);
        assert_eq!(n.block()["paid"]["period"], "2 days");
        assert_eq!(n.block()["now"]["period"], "30 days");
        assert_eq!(n.block()["paid"]["price"], "20.00");
        assert_eq!(n.block()["now"]["price"], "25.00");
        for (state, due) in [("grace", now - DAY), ("current", now + 5 * DAY)] {
            let b = decide(
                &picture(safe, state, now, due, true),
                safe,
                false,
                consent,
                now,
            );
            let line = b.status_line_terms(&n).unwrap();
            assert!(line.contains("needs your approval once"), "{line}");
            assert!(
                line.contains("25.00 USDC every 30 days")
                    && line.contains("20.00 USDC every 2 days"),
                "{line}"
            );
            assert!(!line.contains("renews automatically"), "{line}");
            for w in ["renew_subscription", "needs_owner", "_"] {
                assert!(!line.contains(w), "{line}");
            }
            let next = renewal_next_terms(b.next(), &b, &n, None);
            for part in [
                "owner's yes is needed once",
                "present_subscription_quote",
                "confirm_subscription",
                "owner page under Billing",
                "terms_change",
            ] {
                assert!(next.contains(part), "{part}: {next}");
            }
            assert!(!next.contains("call renew_subscription"), "{next}");
            let short = serde_json::json!({"status": "short"});
            assert!(
                renewal_next_terms(b.next(), &b, &n, Some(&short)).contains("add funds"),
                "{next}"
            );
        }
        // Without the signed renewal, or for a plan that is not paid ahead or due, nothing changes.
        let b = decide(
            &picture(safe, "grace", now, now - DAY, true),
            safe,
            false,
            None,
            now,
        );
        assert_eq!(b.status_line_terms(&n), None);
        assert_eq!(renewal_next_terms(b.next(), &b, &n, None), b.next());
    }

    #[cfg(feature = "write")]
    /// A longer period at the same price stays automatic: the line says so with the new period,
    /// and `next` still names renew_subscription.
    #[test]
    fn changed_terms_that_stay_automatic_keep_the_call_and_mention_the_period() {
        let safe = Address::repeat_byte(1);
        let now = 1_800_000_000;
        let consent = Some(("pro", "30.00"));
        let n = terms_note(
            &quoted("20000000", "20.00", 30 * 86_400),
            &paid(2 * 86_400, "20000000"),
        )
        .unwrap();
        assert_eq!(n.owner, None);
        assert_eq!(n.block()["owner_needed"], false);
        let b = decide(
            &picture(safe, "grace", now, now - DAY, true),
            safe,
            false,
            consent,
            now,
        );
        let line = b.status_line_terms(&n).unwrap();
        assert!(
            line.contains("It renews automatically, now at 20.00 USDC every 30 days"),
            "{line}"
        );
        assert!(!line.contains("approval"), "{line}");
        let next = renewal_next_terms(b.next(), &b, &n, None);
        assert!(next.contains("call renew_subscription"), "{next}");
        assert!(
            next.contains("every 30 days instead of every 2 days"),
            "{next}"
        );
        assert_eq!(
            terms_note(
                &quoted("20000000", "20.00", 2 * 86_400),
                &paid(2 * 86_400, "20000000")
            ),
            None
        );
    }

    /// The renewal was collected at the due date and the curator has not indexed it, while its
    /// index is still past the previous payment (so the plain predicate says "due").
    #[test]
    fn a_collected_unindexed_payment_past_due_says_received_and_never_renew() {
        let safe = Address::repeat_byte(1);
        let now = 1_800_000_000;
        let body = picture(safe, "grace", now, now - DAY, true);
        assert!(
            due_period_at(&body, safe, "pro", now).is_some(),
            "the predicate says due"
        );
        for consent in [None, Some(("pro", "20.00"))] {
            let b = decide(&body, safe, true, consent, now);
            assert_eq!(
                b.status_line(),
                "Payment received, still being confirmed; nothing to do."
            );
            let block = b.renewal_block();
            assert_eq!(block["due"], false);
            let next = block["next"].as_str().unwrap();
            assert!(next.contains("Do not renew or pay again"), "{next}");
            assert!(
                !next.contains("call renew_subscription for this Safe"),
                "{next}"
            );
        }
    }

    /// A signed consent for another plan while a payment is being confirmed still says "do not
    /// renew", not "ask the owner before renewing".
    #[test]
    fn another_plans_consent_while_activating_still_holds() {
        let safe = Address::repeat_byte(1);
        let now = 1_800_000_000;
        for due in [now + 5 * DAY, now - DAY] {
            let body = picture(safe, "grace", now, due, true);
            let b = decide(&body, safe, true, Some(("basic", "5.00")), now);
            assert_eq!(b.status_line(), RECEIVED);
            let block = b.renewal_block();
            assert_eq!(block["due"], false);
            let next = block["next"].as_str().unwrap();
            assert!(next.contains("Do not renew or pay again"), "{next}");
            assert!(!next.contains("Ask the owner before renewing"), "{next}");
        }
    }

    /// No payment on record under signed automatic renewal: the line and `renewal.next` say what
    /// `renew_subscription` will answer, before the renewal opens, once it is open, and past due.
    #[test]
    fn a_first_renewal_is_never_said_to_be_automatic() {
        let safe = Address::repeat_byte(1);
        let now = 1_800_000_000;
        let consent = Some(("pro", "20.00"));
        for (state, due_at, open) in [
            ("current", now + 5 * DAY, false),
            ("current", now + DAY / 2, true),
            ("grace", now - DAY, true),
        ] {
            let body = picture(safe, state, now, due_at, true);
            let b = decide(&body, safe, false, consent, now);
            assert_eq!(b.due(), open, "{state}");
            let line = b.status_line_with(true);
            assert!(!line.contains("renews automatically"), "{line}");
            assert!(line.contains("needs your approval"), "{line}");
            assert!(line.contains(&date(due_at)), "{line}");
            let next = renewal_next(b.next(), &b, true, None);
            assert!(!next.contains("call renew_subscription"), "{next}");
            assert!(!next.contains("Call renew_subscription"), "{next}");
            assert!(next.contains("first automatic renewal"), "{next}");
            assert_eq!(next.contains(OWNER_ROUTE), open, "{next}");
            // With a payment on record nothing changes.
            assert!(b.status_line_with(false).contains("renews automatically"));
            assert_eq!(renewal_next(b.next(), &b, false, None), b.next());
            // Without the signed consent the first-renewal rule says nothing.
            let plain = decide(&body, safe, false, None, now);
            assert_eq!(plain.status_line_with(true), plain.status_line());
            assert_eq!(renewal_next(plain.next(), &plain, true, None), plain.next());
        }
    }

    #[test]
    fn each_state_reads_plainly() {
        let safe = Address::repeat_byte(1);
        let now = 1_800_000_000;
        let ahead = now + 5 * DAY;
        let behind = now - DAY;
        let consent = Some(("pro", "20.00"));
        let line = |body: &Value, activating: bool, consent: Option<(&str, &str)>| {
            status_line(body, safe, activating, consent, now)
        };
        let current = picture(safe, "current", now, ahead, true);
        assert_eq!(
            line(&current, false, None),
            format!("Next payment due {}.", date(ahead))
        );
        assert_eq!(
            line(&current, false, consent),
            format!("Next payment due {}; it renews automatically.", date(ahead))
        );
        let grace = picture(safe, "grace", now, behind, true);
        assert_eq!(
            line(&grace, false, None),
            format!(
                "Your next payment was due on {}. Renew to keep your plan.",
                date(behind)
            )
        );
        let gc = line(&grace, false, consent);
        assert_eq!(
            gc,
            format!(
                "Your next payment was due on {}; it renews automatically.",
                date(behind)
            )
        );
        // One date only: the end of the period paid for. The curator's later
        // date (three days on in these pictures) is never shown or named.
        for (said, later) in [
            (line(&current, false, None), ahead + 3 * DAY),
            (line(&current, false, consent), ahead + 3 * DAY),
            (line(&grace, false, None), behind + 3 * DAY),
            (gc.clone(), behind + 3 * DAY),
        ] {
            assert!(!said.contains(&date(later)), "{said}");
            let lower = said.to_lowercase();
            assert!(
                !lower.contains("stays on") && !lower.contains("grace"),
                "{said}"
            );
        }
        // An index behind (or missing) is never "Paid".
        let unconfirmed = "The curator hasn't confirmed its latest records yet; check again later.";
        assert_eq!(
            line(&picture(safe, "grace", now, behind, false), false, None),
            unconfirmed
        );
        let mut missing = picture(safe, "current", now, ahead, true);
        missing.as_object_mut().unwrap().remove("indexed_as_of");
        assert_eq!(line(&missing, false, None), unconfirmed);
        assert_eq!(
            line(
                &picture(safe, "lapsed", now, now - 10 * DAY, true),
                false,
                None
            ),
            "Your paid plan has ended. Renew to get paid access back."
        );
        assert_eq!(
            line(&json!({"safe": safe, "layers": []}), false, None),
            "You're on the free plan; there is nothing to pay."
        );
        let granted = json!({"safe": safe, "layers": [],
            "effective_tier": {"id": "pro", "rank": 2, "granted_rank": 2, "paid_rank": null}});
        assert_eq!(
            line(&granted, false, None),
            "Your access is provided by the curator; there is nothing to pay."
        );
        // #67: a lapsed layer with no paid period reported, and a curator grant beside it. A
        // grant below the lapsed tier: ended (the grant carried), never "nothing to pay". A grant
        // of that tier or above: the person still has it, so it reads as granted.
        let lapsed_with = |lapsed: &str, id: &str, rank: u64| {
            json!({"safe": safe,
                "layers": [{"tier": lapsed, "state": "lapsed", "entitled": false}],
                "effective_tier": {"id": id, "rank": rank, "granted_rank": rank, "paid_rank": null}})
        };
        let below = lapsed_with("pro", "basic", 1);
        assert_eq!(
            line(&below, false, None),
            "Your paid plan has ended. Renew to get paid access back."
        );
        let b = decide(&below, safe, false, None, now);
        assert!(matches!(
            &b.plan,
            Plan::Ended {
                paid: None,
                grant: Some(_)
            }
        ));
        assert_eq!(b.nothing_to_pay(), None);
        // An ended tier Orbit doesn't know: not covered, as a missing granted_rank.
        assert!(matches!(
            decide(&lapsed_with("gold", "pro", 2), safe, false, None, now).plan,
            Plan::Ended { .. }
        ));
        for (case, covered) in [
            ("equal", lapsed_with("pro", "pro", 2)),
            ("above", lapsed_with("basic", "pro", 2)),
        ] {
            assert!(
                matches!(
                    decide(&covered, safe, false, None, now).plan,
                    Plan::Granted(_)
                ),
                "{case}"
            );
            assert_eq!(
                line(&covered, false, None),
                "Your access is provided by the curator; there is nothing to pay.",
                "{case}"
            );
        }
        let other = picture(Address::repeat_byte(2), "current", now, ahead, true);
        assert_eq!(
            line(&other, false, None),
            "Orbit could not confirm that this plan belongs to this Safe."
        );
        assert_eq!(
            renewal_block(&current, safe, None, false, now)["next"],
            "No action needed yet."
        );
    }

    // The price is the term in force when the renewal is due, not today's.
    fn pricing() -> Value {
        let r = "0x4f9503ca72a22785832fef0ecc91e8c77770a388";
        json!({"curator":{"id":"test"},"tiers":[
            {"id":"free","rank":0},
            {"id":"basic","rank":1,"hub_chain":8453,"currency":crate::onboard::subscribe::USDC,"decimals":6,"terms":[{"from_ts":0,"receiver":r,"amount":"0.0020","period_s":120,"grace_s":30},{"from_ts":100,"receiver":r,"amount":"0.003001","period_s":240,"grace_s":60}]},
            {"id":"pro","rank":2,"hub_chain":8453,"currency":crate::onboard::subscribe::USDC,"decimals":6,"terms":[{"from_ts":0,"receiver":"0x542fb86d43a18455578001293f01c8ac22b28463","amount":"0.0040","period_s":120,"grace_s":30}]}
        ]})
    }
    #[test]
    fn the_renewal_price_is_the_term_in_force_when_it_is_due() {
        let p = pricing();
        assert_eq!(
            renewal_terms(&p, "test", "basic", 150, 50)
                .unwrap()
                .amount_raw,
            "3001"
        );
        assert_eq!(
            renewal_terms(&p, "test", "basic", 50, 20)
                .unwrap()
                .amount_raw,
            "2000"
        );
        // Already due: the renewal happens now, at today's term.
        assert_eq!(
            renewal_terms(&p, "test", "basic", 50, 150)
                .unwrap()
                .amount_raw,
            "3001"
        );
        // Another curator's catalog never prices this curator's plan.
        assert!(renewal_terms(&p, "other", "basic", 150, 50).is_err());
    }

    /// An exact comparison, no margin, and a failed read is never a warning. The wording does not
    /// imply an automatic attempt, and a past due date reads "now".
    #[test]
    fn the_funds_check_compares_exactly_and_never_warns_on_a_failed_read() {
        let now = 1_800_000_000;
        let due = now + 5 * DAY;
        let five = U256::from(5_000_000u64);
        let short = renewal_funds(Some(U256::from(400_000u64)), five, "5", due, now);
        assert_eq!(short["status"], "short");
        let note = short["note"].as_str().unwrap();
        assert_eq!(
            note,
            format!(
                "Renewing on {} needs 5 USDC; the Safe on Base that pays for your plan has 0.40 \
                 USDC. Add funds to renew.",
                date(due)
            )
        );
        let late = renewal_funds(Some(U256::ZERO), five, "5", now - DAY, now);
        assert!(
            late["note"]
                .as_str()
                .unwrap()
                .starts_with("Renewing now needs 5 USDC")
        );
        let equal = renewal_funds(Some(five), five, "5", due, now);
        assert_eq!(equal["status"], "enough");
        assert!(equal.get("note").is_none());
        let failed = renewal_funds(None, five, "5", due, now);
        assert_eq!(failed["status"], "unchecked");
        let n = failed["note"].as_str().unwrap();
        assert!(!n.contains("Add funds"), "{n}");
        assert!(n.contains("couldn't check"), "{n}");
        let base = "Next payment due 18 Oct 2026.".to_string();
        assert_eq!(with_funds(base.clone(), &short), format!("{base} {note}"));
        assert_eq!(with_funds(base.clone(), &equal), base);
        assert_eq!(with_funds(base.clone(), &failed), base);
    }

    /// The funds check runs only for a plan that will renew: current or due,
    /// confirmed, with no payment already on its way.
    #[test]
    fn funds_are_checked_only_for_a_plan_that_will_renew() {
        let safe = Address::repeat_byte(1);
        let now = 1_800_000_000;
        let ahead = now + 5 * DAY;
        let check = |body: &Value, activating: bool| {
            decide(body, safe, activating, None, now).renewal_ahead()
        };
        let current = picture(safe, "current", now, ahead, true);
        assert_eq!(check(&current, false), Some(("pro".to_string(), ahead)));
        let grace = picture(safe, "grace", now, now - DAY, true);
        assert_eq!(check(&grace, false), Some(("pro".to_string(), now - DAY)));
        assert_eq!(check(&current, true), None, "a payment is on its way");
        assert_eq!(
            check(&picture(safe, "grace", now, now - DAY, false), false),
            None
        );
        assert_eq!(
            check(&picture(safe, "lapsed", now, now - DAY, true), false),
            None
        );
        assert_eq!(check(&json!({"safe": safe, "layers": []}), false), None);
        let other = picture(Address::repeat_byte(2), "current", now, ahead, true);
        assert_eq!(check(&other, false), None);
    }

    #[test]
    fn usdc_amounts_read_plainly() {
        assert_eq!(usdc_text(U256::from(400_000u64)), "0.40");
        assert_eq!(usdc_text(U256::from(5_000_000u64)), "5.00");
        assert_eq!(usdc_text(U256::from(1_234_567u64)), "1.234567");
        assert_eq!(usdc_text(U256::ZERO), "0.00");
    }
}
