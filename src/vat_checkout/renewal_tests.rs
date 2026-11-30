use super::super::tests::{TERMS_URL, fake_billing, scope};
use super::*;

fn renewal_quote(
    tier: &str,
    human: &str,
    raw: &str,
    period_s: u64,
) -> crate::onboard::subscribe::QuotedTier {
    crate::onboard::subscribe::QuotedTier {
        package_id: "dialectic/billing".into(),
        tier_id: tier.into(),
        amount_raw: raw.into(),
        amount_human: human.into(),
        period_s,
        token: format!("{:#x}", crate::onboard::subscribe::USDC),
        token_symbol: "USDC".into(),
        spender: "0x0000000000000000000000000000000000000004".into(),
        source: "test".into(),
    }
}

fn consent(tier: &str, max: &str) -> crate::policy::global::AutoRenew {
    crate::policy::global::AutoRenew {
        tier: tier.into(),
        max_price_per_period: max.into(),
    }
}

/// The counsel-fixed and owner-approved strings, with the plan, price and
/// period filled from the signed plan.
#[test]
fn the_renewal_offer_says_the_plan_price_and_period_of_the_signed_plan() {
    let o = RenewalOffer {
        tier: "pro".into(),
        max_price_per_period: "0.02".into(),
        period_s: 30 * 86_400,
        question_id: "q-1".into(),
        replaces: None,
    };
    assert_eq!(
        renewal_offer_words(&o),
        "Renew Pro automatically? Your agent then pays 0.02 USDC every 30 days from your Base \
         wallet, and never more than 0.02 USDC a period. You sign this once and can turn it off \
         any time. Reply \"yes\" to sign it, or \"no, ask me each time\"."
    );
    let other = RenewalOffer {
        replaces: Some("basic".into()),
        ..o.clone()
    };
    assert_eq!(
        renewal_offer_words(&other),
        "Automatic renewal is signed for Basic. Change it to Pro? Your agent then pays 0.02 \
         USDC every 30 days from your Base wallet, and never more than 0.02 USDC a period. You \
         sign this once and can turn it off any time. Reply \"yes\" to sign it, or \"no, ask me \
         each time\"."
    );
    assert_eq!(
        renewal_on_words("pro", "0.02"),
        "Automatic renewal is on for Pro, up to 0.02 USDC a period."
    );
    assert_eq!(
        RENEWAL_DECLINED,
        "Okay, I'll ask you before each payment. You can turn on automatic renewal later under \
         Billing."
    );
    let a = renewal_offer_answer(&o, None);
    assert_eq!(a["state"], "renewal_offer");
    assert_eq!(a["renewal"]["tier"], "pro");
    assert_eq!(a["renewal"]["max_price_per_period"], "0.02");
    assert_eq!(a["renewal"]["period"], "30 days");
    assert_eq!(a["question_id"], "q-1");
    assert!(
        a["next"]
            .as_str()
            .unwrap()
            .contains("record_renewal_choice")
    );
    // Nothing a person or the agent reads here names the grace days.
    for text in [
        renewal_offer_words(&o),
        renewal_offer_words(&other),
        a.to_string(),
    ] {
        assert!(!text.to_lowercase().contains("grace"), "{text}");
        assert!(!text.contains("paid_until"), "{text}");
    }
}

/// The maximum is the plan's signed price for one period, never another
/// number; a quote a consent can't name offers nothing.
#[test]
fn the_offered_maximum_is_the_signed_price() {
    let q = renewal_quote("pro", "0.02", "20000", 120);
    let t = renewal_offer_terms("pro", None, &q, false).expect("offered");
    assert_eq!(t.max_price_per_period, q.amount_human);
    assert_eq!(t.period_s, 120);
    assert_eq!(t.replaces, None);
    // A grant is never paid: nothing to renew.
    assert_eq!(renewal_offer_terms("pro", None, &q, true), None);
    // Another plan's quote, a free price, no period, another token, or words
    // that don't state the raw price: nothing offered.
    assert_eq!(renewal_offer_terms("basic", None, &q, false), None);
    assert_eq!(
        renewal_offer_terms("pro", None, &renewal_quote("pro", "0", "0", 120), false),
        None
    );
    assert_eq!(
        renewal_offer_terms(
            "pro",
            None,
            &renewal_quote("pro", "0.02", "20000", 0),
            false
        ),
        None
    );
    assert_eq!(
        renewal_offer_terms(
            "pro",
            None,
            &renewal_quote("pro", "0.03", "20000", 120),
            false
        ),
        None
    );
    let mut other_token = q.clone();
    other_token.token = "0x0000000000000000000000000000000000000009".into();
    assert_eq!(renewal_offer_terms("pro", None, &other_token, false), None);
}

/// Signed for this plan at its price: no offer. Signed for another plan: the
/// "change it" offer. Signed below today's price: offered again at the price.
#[test]
fn a_signed_consent_decides_whether_and_what_is_offered() {
    let q = renewal_quote("pro", "0.02", "20000", 120);
    assert_eq!(
        renewal_offer_terms("pro", Some(&consent("pro", "0.02")), &q, false),
        None
    );
    assert_eq!(
        renewal_offer_terms("pro", Some(&consent("pro", "20.00")), &q, false),
        None
    );
    let other = renewal_offer_terms("pro", Some(&consent("basic", "0.002")), &q, false).unwrap();
    assert_eq!(other.replaces.as_deref(), Some("basic"));
    assert_eq!(other.max_price_per_period, "0.02");
    let raised = renewal_offer_terms("pro", Some(&consent("pro", "0.01")), &q, false).unwrap();
    assert_eq!(raised.replaces, None);
    assert_eq!(raised.max_price_per_period, "0.02");
}

#[test]
fn the_offer_needs_signed_limits_no_decline_and_no_waiting_proposal() {
    assert!(renewal_may_be_offered(true, false, false));
    assert!(
        !renewal_may_be_offered(false, false, false),
        "no limits name the Safe"
    );
    assert!(
        !renewal_may_be_offered(true, true, false),
        "declined for this plan"
    );
    assert!(
        !renewal_may_be_offered(true, false, true),
        "a limits proposal waits"
    );
}

/// Only the person's own plain yes or no counts; a question, a hedge, a
/// condition or anything else is asked again.
#[test]
fn the_renewal_reply_is_read_as_yes_no_or_unclear() {
    use RenewalReply::*;
    for yes in [
        "yes",
        "Yes.",
        "YES",
        "yes please",
        "Yes, sign it",
        "ok",
        "Okay, yes",
        "sure",
        "yep",
        "yes, turn that on",
    ] {
        assert_eq!(read_renewal_reply(yes), Yes, "{yes}");
    }
    for no in [
        "no",
        "No.",
        "no, ask me each time",
        "No, ask me each time.",
        "nope",
        "no thanks",
        "don't",
        "do not renew it",
    ] {
        assert_eq!(read_renewal_reply(no), No, "{no}");
    }
    for unclear in [
        "",
        "  ",
        "yes?",
        "what does that mean",
        "what is a period?",
        "maybe",
        "yes but only for a month",
        "yes if it's cheaper",
        "I'm not sure",
        "not yes",
        "I don't want yes",
        "no wait, yes",
        "later",
        "how much is it",
        "sign it",
        "renew",
        "I guess yes",
        "yes, and upgrade me to the yearly plan",
    ] {
        assert_eq!(read_renewal_reply(unclear), Unclear, "{unclear:?}");
    }
}

/// A no is remembered per Safe and per plan, in the checkout state file; a
/// later yes for that plan lifts it.
#[test]
fn a_decline_is_remembered_per_plan() {
    let dir = tempfile::tempdir().unwrap();
    let other = Scope {
        safe: "0x00000000000000000000000000000000000000b2"
            .parse()
            .unwrap(),
        chain_id: 8453,
    };
    let terms = |tier: &str| RenewalTerms {
        tier: tier.into(),
        max_price_per_period: "0.02".into(),
        period_s: 120,
        replaces: None,
    };
    let first = offer_renewal(dir.path(), scope(), terms("pro")).unwrap();
    // The same offer asked again keeps its question; another plan gets its own.
    let again = offer_renewal(dir.path(), scope(), terms("pro")).unwrap();
    assert_eq!(first["question_id"], again["question_id"]);
    assert!(open_renewal_offer(dir.path(), scope()).is_some());
    decline_renewal(dir.path(), scope(), "pro", 7).unwrap();
    assert!(renewal_declined(dir.path(), scope(), "pro"));
    assert!(!renewal_declined(dir.path(), scope(), "basic"), "per plan");
    assert!(!renewal_declined(dir.path(), other, "pro"), "per Safe");
    assert!(
        open_renewal_offer(dir.path(), scope()).is_none(),
        "answered"
    );
    let raw = std::fs::read_to_string(path(dir.path())).unwrap();
    assert!(raw.contains("renewal_declined"), "{raw}");
    accept_renewal(dir.path(), scope(), "pro").unwrap();
    assert!(!renewal_declined(dir.path(), scope(), "pro"));
}

/// An install that upgrades with a checkout open: the older state file (no
/// renewal fields) reads as before, the open checkout stays, and the first
/// renewal offer doesn't disturb it.
#[test]
fn an_older_state_file_with_an_open_checkout_still_reads() {
    let dir = tempfile::tempdir().unwrap();
    let old = json!({"safes": {scope().key(): {
        "checkout": {
            "checkout_id": "c-open", "tier": "pro", "terms_version": 1, "terms_url": TERMS_URL,
            "owner_words": "Pro plan", "text_hash": hash_of("Pro plan"), "started_at": 5,
            "question_id": "q-open"
        },
        "attestations": {}
    }}});
    std::fs::write(path(dir.path()), serde_json::to_vec(&old).unwrap()).unwrap();
    let c = checkout(dir.path(), scope()).expect("the open checkout is kept");
    assert_eq!(c.checkout_id, "c-open");
    assert!(!c.auto_renew);
    assert!(!renewal_declined(dir.path(), scope(), "pro"));
    assert!(open_renewal_offer(dir.path(), scope()).is_none());
    offer_renewal(
        dir.path(),
        scope(),
        RenewalTerms {
            tier: "pro".into(),
            max_price_per_period: "0.02".into(),
            period_s: 120,
            replaces: None,
        },
    )
    .unwrap();
    let c = checkout(dir.path(), scope()).expect("still open beside the offer");
    assert_eq!(c.question_id.as_deref(), Some("q-open"));
}

/// Once the consent is signed, the checkout start carries it: billing gets
/// `auto_renew {max_price}` and the order ask says the payment repeats.
#[tokio::test]
async fn after_signing_the_start_carries_auto_renew_and_the_ask_says_it_repeats() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_k").unwrap();
    let opts = StartOpts {
        country: None,
        auto_renew_max: Some("0.02".into()),
        purpose: Purpose::Plan,
    };
    let s = start(Some(&b), dir.path(), scope(), "pro", &opts, 1).await;
    assert_eq!(s["state"], "started", "{s}");
    let seen = fake.seen.lock().unwrap();
    let (_, _, body) = seen
        .iter()
        .find(|(p, _, _)| p == "/v1/checkout/start")
        .expect("started at billing");
    assert_eq!(body["auto_renew"]["max_price"], "0.02", "{body}");
    drop(seen);
    let id = s["checkout_id"].as_str().unwrap();
    let q = set_shown_terms(
        dir.path(),
        scope(),
        id,
        renewal_quote("pro", "0.02", "20000", 30 * 86_400),
    )
    .unwrap();
    assert!(
        q.ends_with("To order, reply Subscribe and pay. You will pay 0.02 USDC now, and every 30 days until you stop."),
        "{q}"
    );
}
