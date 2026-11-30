//! Automatic renewal, offered before the plan details: what is offered (the
//! plan's signed price for one period, never another number), the words, the
//! person's answer, and what is kept per Safe and plan in the checkout state
//! file. The signature itself is a limits revision (`tools::write_tools`).
use super::*;

/// What an offer would name, before it is asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenewalTerms {
    pub tier: String,
    pub max_price_per_period: String,
    pub period_s: u64,
    pub replaces: Option<String>,
}

/// Said once the person declines.
pub const RENEWAL_DECLINED: &str = "Okay, I'll ask you before each payment. You can turn on \
     automatic renewal later under Billing.";
/// Asked again when the reply is neither a yes nor a no.
pub const RENEWAL_UNCLEAR: &str =
    "Please reply \"yes\" to sign automatic renewal, or \"no, ask me each time\".";

fn plan_name(tier: &str) -> &'static str {
    crate::owner::rules_read::tier_words(tier)
}

/// "every 30 days" / "every day", as the plan details say it.
fn every(period_s: u64) -> String {
    format!("every {}", period_words(period_s))
}

/// The chat offer, with the plan, price and period from the signed plan.
pub fn renewal_offer_words(o: &RenewalOffer) -> String {
    let plan = plan_name(&o.tier);
    let price = &o.max_price_per_period;
    let lead = match o.replaces.as_deref() {
        Some(other) => format!(
            "Automatic renewal is signed for {}. Change it to {plan}?",
            plan_name(other)
        ),
        None => format!("Renew {plan} automatically?"),
    };
    format!(
        "{lead} Your agent then pays {price} USDC {} from your Base wallet, and never more than \
         {price} USDC a period. You sign this once and can turn it off any time. Reply \"yes\" \
         to sign it, or \"no, ask me each time\".",
        every(o.period_s)
    )
}

/// Said once the consent is signed.
pub fn renewal_on_words(tier: &str, max_price_per_period: &str) -> String {
    format!(
        "Automatic renewal is on for {}, up to {max_price_per_period} USDC a period.",
        plan_name(tier)
    )
}

/// The decisions Orbit holds itself: the active limits name the paying Safe,
/// the person didn't decline for this plan, and no limits proposal waits.
pub fn renewal_may_be_offered(limits_name_safe: bool, declined: bool, pending: bool) -> bool {
    limits_name_safe && !declined && !pending
}

/// What to offer for `tier`, from the signed consent (if any) and the plan's
/// signed quote. `None`: nothing to offer. The consent already covers this
/// plan at this price, the plan is granted (never paid), or the quote isn't
/// one a consent can name (not Base USDC, no price, no period).
pub fn renewal_offer_terms(
    tier: &str,
    consent: Option<&crate::policy::global::AutoRenew>,
    quote: &crate::onboard::subscribe::QuotedTier,
    granted: bool,
) -> Option<RenewalTerms> {
    if granted || quote.tier_id != tier || quote.period_s == 0 {
        return None;
    }
    let usdc = quote.token.parse::<Address>().ok() == Some(crate::onboard::subscribe::USDC);
    let price = quote.amount_raw.parse::<alloy::primitives::U256>().ok()?;
    if !usdc || price.is_zero() {
        return None;
    }
    let wanted = crate::policy::global::AutoRenew {
        tier: tier.to_string(),
        max_price_per_period: quote.amount_human.clone(),
    };
    crate::policy::global::validate_auto_renew(&wanted).ok()?;
    // The maximum offered is the signed price itself, to the last unit.
    if crate::portfolio::Signed::parse_units(&wanted.max_price_per_period, 6).ok()? != price {
        return None;
    }
    let replaces = match consent {
        Some(c) if c.tier == tier => {
            let max = crate::portfolio::Signed::parse_units(&c.max_price_per_period, 6).ok();
            if max.is_some_and(|max| price <= max) {
                return None;
            }
            None
        }
        Some(c) => Some(c.tier.clone()),
        None => None,
    };
    Some(RenewalTerms {
        tier: wanted.tier,
        max_price_per_period: wanted.max_price_per_period,
        period_s: quote.period_s,
        replaces,
    })
}

/// Whether the person said "no, ask me each time" for this plan.
pub fn renewal_declined(state_dir: &Path, scope: Scope, tier: &str) -> bool {
    load_file(state_dir)
        .safes
        .get(&scope.key())
        .is_some_and(|e| e.renewal_declined.contains_key(tier))
}

/// Remember the person's no for this plan; the open offer is closed.
pub fn decline_renewal(
    state_dir: &Path,
    scope: Scope,
    tier: &str,
    now: i64,
) -> std::io::Result<()> {
    edit(state_dir, scope, |e| {
        e.renewal_declined.insert(tier.to_string(), now);
        e.renewal_offer = None;
    })
}

/// The person asked for automatic renewal of this plan: an earlier no for it
/// no longer stands, and the offer is answered.
pub fn accept_renewal(state_dir: &Path, scope: Scope, tier: &str) -> std::io::Result<()> {
    edit(state_dir, scope, |e| {
        e.renewal_declined.remove(tier);
        e.renewal_offer = None;
    })
}

pub fn open_renewal_offer(state_dir: &Path, scope: Scope) -> Option<RenewalOffer> {
    load_file(state_dir)
        .safes
        .get(&scope.key())
        .and_then(|e| e.renewal_offer.clone())
}

/// Keep the offer and answer `state: renewal_offer`. The same offer asked
/// again keeps its question id.
pub fn offer_renewal(state_dir: &Path, scope: Scope, terms: RenewalTerms) -> Option<Value> {
    let same = open_renewal_offer(state_dir, scope).filter(|o| {
        o.tier == terms.tier
            && o.max_price_per_period == terms.max_price_per_period
            && o.period_s == terms.period_s
            && o.replaces == terms.replaces
    });
    let offer = match same {
        Some(o) => o,
        None => {
            let o = RenewalOffer {
                question_id: new_question_id(&format!("renewal:{}", terms.tier)),
                tier: terms.tier,
                max_price_per_period: terms.max_price_per_period,
                period_s: terms.period_s,
                replaces: terms.replaces,
            };
            edit(state_dir, scope, |e| e.renewal_offer = Some(o.clone())).ok()?;
            o
        }
    };
    Some(renewal_offer_answer(&offer, None))
}

/// `state: renewal_offer`. `asked_again`: the line said in place of the
/// offer when the reply was unclear.
pub fn renewal_offer_answer(o: &RenewalOffer, asked_again: Option<&str>) -> Value {
    let mut v = json!({
        "needed": true,
        "state": "renewal_offer",
        "tier": o.tier,
        "owner_words": asked_again.map(str::to_string).unwrap_or_else(|| renewal_offer_words(o)),
        "renewal": {
            "tier": o.tier,
            "max_price_per_period": o.max_price_per_period,
            "period": period_words(o.period_s),
            "period_s": o.period_s,
        },
        "question_id": o.question_id,
        "next": "Before the plan details: ask owner_words exactly as written and wait for the \
                 person's own reply. Pass it whole to record_renewal_choice with this tier and \
                 question_id; never answer for them. Nothing is paid or signed by this question, \
                 and no checkout has started yet.",
    });
    if let Some(other) = &o.replaces {
        v["renewal"]["replaces"] = json!(other);
    }
    if asked_again.is_some() {
        v["reason"] = json!("unclear_reply");
    }
    v
}

/// The person's answer to the offer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenewalReply {
    Yes,
    No,
    Unclear,
}

/// Read the person's own reply to the offer. A question, a hedge or a
/// condition is unclear, whatever word it also has. A no opens the reply
/// ("no", "no, ask me each time", "nope", "don't"). A yes is the whole word
/// yes / yeah / yep / ok / okay / sure in a plain sentence, never negated.
pub fn read_renewal_reply(user_reply: &str) -> RenewalReply {
    let r = user_reply.trim().to_lowercase().replace(['’', '‘'], "'");
    if r.is_empty() || reply_unsure(&r) {
        return RenewalReply::Unclear;
    }
    let words: Vec<&str> = r
        .split(|c: char| !(c.is_alphanumeric() || c == '\''))
        .filter(|w| !w.is_empty())
        .collect();
    let first = words.first().copied().unwrap_or_default();
    let no = matches!(first, "no" | "nope" | "never" | "don't" | "dont")
        || (first == "do" && words.get(1) == Some(&"not"));
    if no {
        // "No, ask me each time" and "no thanks"; a no that goes on to ask
        // for it after all ("no wait, yes") is asked again.
        const AFTER_NO: [&str; 22] = [
            "no", "nope", "never", "don't", "dont", "do", "not", "ask", "me", "each", "every",
            "time", "thanks", "thank", "you", "please", "i", "want", "to", "renew", "it", "that",
        ];
        return if words.iter().all(|w| AFTER_NO.contains(w)) {
            RenewalReply::No
        } else {
            RenewalReply::Unclear
        };
    }
    const ALSO_PLAIN: [&str; 9] = [
        "sign",
        "renew",
        "renewal",
        "automatic",
        "automatically",
        "on",
        "turn",
        "that",
        "this",
    ];
    if YES
        .iter()
        .any(|y| reply_says_with(user_reply, &[y], &ALSO_PLAIN))
    {
        RenewalReply::Yes
    } else {
        RenewalReply::Unclear
    }
}

/// Each sentence of a reply to the offer
/// must be either plain agreement (only the words in `PLAIN` and
/// `also_plain`) or an acknowledgement of the refund or Terms line with no
/// deferral or condition in it. Anything else is asked again.
fn reply_conditional(lowered: &str, also_plain: &[&str]) -> bool {
    for clause in lowered.split(['.', '!', '?', ';', ',', ':', '\n', '—', '–', '(', ')']) {
        let w = words(clause);
        if w.is_empty() {
            continue;
        }
        if w.iter().any(|x| DEFER.contains(x)) {
            return true;
        }
        let do_it = w[0] == "do" && w.get(1) == Some(&"it");
        if ASKS.contains(&w[0]) && !do_it {
            return true;
        }
        let plain = w
            .iter()
            .all(|x| PLAIN.contains(x) || also_plain.contains(x));
        let consent_word = w.iter().any(|x| matches!(*x, "subscribe" | "confirm"));
        let ack = !consent_word && w.iter().any(|x| ACK.contains(x));
        if !plain && !ack {
            return true;
        }
    }
    false
}

/// The reply says `said` (lower case, whole words, one after the other) in
/// plain sentences (`also_plain`: more words a plain answer to this question
/// may have) and isn't a refusal. The automatic-renewal offer's reading.
fn reply_says_with(user_reply: &str, said: &[&str], also_plain: &[&str]) -> bool {
    let r = user_reply.trim().to_lowercase().replace(['’', '‘'], "'");
    if reply_unsure(&r) || reply_conditional(&r, also_plain) {
        return false;
    }
    let all = words(&r);
    let first = all.first().copied().unwrap_or_default();
    if OPENS_REFUSING.contains(&first) || (first == "do" && all.get(1) == Some(&"not")) {
        return false;
    }
    let mut says = false;
    for clause in r.split(['.', '!', '?', ';', ',', '\n']) {
        let w = words(clause);
        for (i, phrase) in w.windows(said.len()).enumerate() {
            if phrase != said {
                continue;
            }
            if w[..i].iter().any(|x| NEGATORS.contains(x)) {
                return false;
            }
            says = true;
        }
    }
    says
}

#[cfg(test)]
#[path = "renewal_tests.rs"]
mod tests;
