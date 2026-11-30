//! Automatic renewal offered at the first purchase, one signature: the offer
//! before the plan details, the person's own answer, the one-row limits
//! revision, and what `start_checkout` does afterwards. Stub curator and
//! billing only; nothing here can sign or pay.

use super::*;
use crate::tools::vat_checkout_tools::{RecordRenewalChoiceArgs, StartCheckoutArgs};
use crate::vat_checkout as vc;

/// A service on Base with signed limits that name the paying Safe and carry
/// `consent` (none: renewal never signed), the stub curator and fake billing.
async fn harness(
    dir: &std::path::Path,
    consent: Option<(&str, &str)>,
) -> (
    Service,
    std::sync::Arc<vc::tests::Fake>,
    tokio::task::JoinHandle<()>,
) {
    let first = offline_service(dir).await;
    let safe = first.machine_cfg("demo").unwrap().safe;
    // Limits scoped to Base, where the paying Safe is, naming that Safe.
    let profile = crate::policy::profile::Profile {
        intent: crate::policy::profile::Intent::Yield,
        assets: vec![],
        intended_deposit: "5000".into(),
        risk: crate::policy::profile::RiskTier::Cautious,
        allow_debt: Some(false),
        no_review: false,
    };
    let mut active =
        crate::policy::profile::derive(&profile, vec!["base".into()], 1).expect("derives");
    active.mandate.safes = vec!["demo".into()];
    active.global.auto_renew = consent.map(|(tier, max)| crate::policy::global::AutoRenew {
        tier: tier.into(),
        max_price_per_period: max.into(),
    });
    first
        .pipeline()
        .mandates
        .activate_global(&active)
        .expect("activates");
    drop(first);
    let (endpoint, _collects, server) = due_curator(safe).await;
    let svc = renewal_service(dir, &endpoint).await;
    let (billing, fake) = vc::tests::fake_billing().await;
    vat_setup(&svc, &endpoint, Some(&billing));
    (svc, fake, server)
}

fn json(r: rmcp::model::CallToolResult) -> serde_json::Value {
    serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap()
}

async fn start(svc: &Service, tier: &str) -> serde_json::Value {
    json(
        svc.start_checkout(Parameters(StartCheckoutArgs {
            machine: Some("demo".into()),
            tier: tier.into(),
            country: None,
        }))
        .await
        .unwrap(),
    )
}

async fn choose(svc: &Service, tier: &str, reply: &str, question_id: &str) -> serde_json::Value {
    json(
        svc.record_renewal_choice(Parameters(RecordRenewalChoiceArgs {
            machine: Some("demo".into()),
            tier: tier.into(),
            user_reply: reply.into(),
            question_id: question_id.into(),
        }))
        .await
        .unwrap(),
    )
}

fn starts_at_billing(fake: &vc::tests::Fake) -> Vec<serde_json::Value> {
    fake.seen
        .lock()
        .unwrap()
        .iter()
        .filter(|(p, _, _)| p == "/v1/checkout/start")
        .map(|(_, _, b)| b.clone())
        .collect()
}

fn pending(svc: &Service) -> Vec<crate::indexer::MandateProposal> {
    svc.pipeline()
        .indexer
        .lock()
        .unwrap()
        .list_proposals(chrono::Utc::now().timestamp())
        .unwrap()
        .into_iter()
        .filter(|p| p.machine == crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY)
        .collect()
}

/// The offer comes before the plan details: nothing is started at billing,
/// the words name the signed plan's price and period, and the maximum is
/// that price.
#[tokio::test(flavor = "multi_thread")]
async fn the_offer_comes_before_the_plan_details() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, fake, server) = harness(dir.path(), None).await;
    let offer = start(&svc, "pro").await;
    assert_eq!(offer["state"], "renewal_offer", "{offer}");
    assert_eq!(
        offer["owner_words"],
        "Renew Pro automatically? Your agent then pays 0.02 USDC every 120 seconds from your \
         Base wallet, and never more than 0.02 USDC a period. You sign this once and can turn \
         it off any time. Reply \"yes\" to sign it, or \"no, ask me each time\".",
        "{offer}"
    );
    let quote = svc.current_subscription_quote("demo", "pro").await.unwrap();
    assert_eq!(
        offer["renewal"]["max_price_per_period"],
        quote.terms.amount_human.as_str()
    );
    assert_eq!(offer["renewal"]["tier"], "pro");
    assert!(offer["question_id"].is_string(), "{offer}");
    assert!(
        starts_at_billing(&fake).is_empty(),
        "no checkout started yet"
    );
    assert!(pending(&svc).is_empty(), "the offer proposes nothing");
    // Asked again before an answer: the same question.
    let again = start(&svc, "pro").await;
    assert_eq!(again["question_id"], offer["question_id"]);
    server.abort();
}

/// "No, ask me each time": remembered for that plan, the checkout then starts
/// as before with no renewal, and the offer doesn't come back for that plan.
#[tokio::test(flavor = "multi_thread")]
async fn a_decline_starts_the_checkout_without_renewal_and_is_not_asked_again() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, fake, server) = harness(dir.path(), None).await;
    let offer = start(&svc, "pro").await;
    let q = offer["question_id"].as_str().unwrap();
    // A question isn't an answer: asked again with the same question id.
    let unclear = choose(&svc, "pro", "what happens if the price goes up?", q).await;
    assert_eq!(unclear["state"], "renewal_offer", "{unclear}");
    assert_eq!(unclear["reason"], "unclear_reply");
    assert_eq!(unclear["owner_words"], vc::RENEWAL_UNCLEAR);
    assert_eq!(unclear["question_id"], q);
    // A reply to another question is not taken.
    let stale = choose(&svc, "pro", "no", "q-other").await;
    assert_eq!(stale["state"], "reply_outdated", "{stale}");
    assert!(!vc::renewal_declined(
        &svc.settings().state_dir(),
        vat_scope(&svc),
        "pro"
    ));
    let no = choose(&svc, "pro", "No, ask me each time", q).await;
    assert_eq!(no["state"], "declined", "{no}");
    assert_eq!(no["owner_words"], vc::RENEWAL_DECLINED);
    assert!(pending(&svc).is_empty(), "a no proposes nothing");
    let started = start(&svc, "pro").await;
    assert_eq!(started["state"], "started", "{started}");
    assert!(
        started["final_question"]
            .as_str()
            .unwrap()
            .ends_with("To order, reply Subscribe and pay. You will pay 0.02 USDC now."),
        "{started}"
    );
    let starts = starts_at_billing(&fake);
    assert_eq!(starts.len(), 1);
    assert!(starts[0].get("auto_renew").is_none(), "{}", starts[0]);
    // Not offered again for Pro; Basic is another plan and still is.
    assert_eq!(start(&svc, "pro").await["state"], "started");
    assert_eq!(start(&svc, "basic").await["state"], "renewal_offer");
    // An answer with nothing waiting says so.
    let none = choose(&svc, "pro", "yes", q).await;
    assert_eq!(none["state"], "no_offer", "{none}");
    server.abort();
}

/// "Yes": one limits revision whose only changed row is the renewal line, at
/// the signed price, shown for one signature. Signed, the checkout start
/// carries auto_renew and the order ask says the payment repeats.
#[tokio::test(flavor = "multi_thread")]
async fn a_yes_proposes_only_the_renewal_row_and_the_signed_start_carries_it() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, fake, server) = harness(dir.path(), None).await;
    let before = svc.pipeline().mandates.active_global().unwrap();
    let offer = start(&svc, "pro").await;
    let q = offer["question_id"].as_str().unwrap();
    let sign = choose(&svc, "pro", "yes", q).await;
    assert_eq!(sign["state"], "sign_renewal", "{sign}");
    for key in [
        "signing_link",
        "presentation_id",
        "tell_the_user",
        "message_to_sign",
    ] {
        assert!(sign[key].is_string(), "{key}: {sign}");
    }
    assert!(
        sign["tell_the_user"]
            .as_str()
            .unwrap()
            .contains(sign["signing_link"].as_str().unwrap())
    );
    assert_eq!(
        sign["when_signed"]["owner_words"],
        "Automatic renewal is on for Pro, up to 0.02 USDC a period."
    );
    let fields: Vec<&str> = sign["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["field"].as_str().unwrap())
        .collect();
    assert_eq!(fields, ["auto_renew"], "{sign}");
    let proposals = pending(&svc);
    assert_eq!(proposals.len(), 1);
    let proposed: crate::policy::global::GlobalMandate =
        toml::from_str(&proposals[0].mandate_toml).unwrap();
    assert_eq!(
        proposed.global.auto_renew,
        Some(crate::policy::global::AutoRenew {
            tier: "pro".into(),
            max_price_per_period: "0.02".into(),
        })
    );
    // Every other signed value is carried.
    let mut same = proposed.clone();
    same.global.auto_renew = None;
    assert_eq!(same.global, before.global);
    assert_eq!(same.chains, before.chains);
    assert_eq!(same.mandate.safes, before.mandate.safes);
    // The waiting proposal is known for what it is: this plan's renewal and
    // nothing else (the page signs the same one again after a cancelled
    // prompt, and withdraws it on a later no).
    let wanted = proposed.global.auto_renew.clone();
    assert_eq!(
        svc.waiting_renewal_revision(&wanted).as_deref(),
        Some(proposals[0].id.as_str())
    );
    assert_eq!(svc.waiting_renewal_revision(&None), None);
    assert_eq!(
        svc.waiting_renewal_revision_for("pro").as_deref(),
        Some(proposals[0].id.as_str())
    );
    assert_eq!(svc.waiting_renewal_revision_for("basic"), None);
    // Nothing is signed yet, so nothing changed and nothing is paid.
    assert_eq!(
        svc.pipeline()
            .mandates
            .active_global()
            .unwrap()
            .global
            .auto_renew,
        None
    );
    assert!(starts_at_billing(&fake).is_empty());
    // While the proposal waits, the checkout goes on as before (no second offer over it).
    let waiting = start(&svc, "pro").await;
    assert_eq!(waiting["state"], "started", "{waiting}");
    assert!(starts_at_billing(&fake)[0].get("auto_renew").is_none());
    // The owner signs (the activation the signature path runs).
    svc.pipeline()
        .mandates
        .activate_global(&proposed)
        .expect("activates");
    svc.pipeline()
        .indexer
        .lock()
        .unwrap()
        .set_proposal_status(&proposals[0].id, "activated")
        .unwrap();
    let started = start(&svc, "pro").await;
    assert_eq!(started["state"], "started", "{started}");
    let starts = starts_at_billing(&fake);
    assert_eq!(starts.last().unwrap()["auto_renew"]["max_price"], "0.02");
    assert!(
        started["final_question"].as_str().unwrap().ends_with(
            "To order, reply Subscribe and pay. You will pay 0.02 USDC now, and every 120 seconds until you stop."
        ),
        "{started}"
    );
    // Signed then abandoned: the consent alone pays nothing. With no payment
    // on record the first renewal still asks the owner.
    let v = renew(&svc).await;
    assert_eq!(v["renewed"], false, "{v}");
    server.abort();
}

/// Not offered: already signed for this plan, no signed limits, limits that
/// don't name the paying Safe, or a limits proposal waiting.
#[tokio::test(flavor = "multi_thread")]
async fn no_offer_when_signed_or_without_limits_or_with_a_proposal_waiting() {
    // Signed for this plan at its price.
    let dir = tempfile::tempdir().unwrap();
    let (svc, fake, server) = harness(dir.path(), Some(("pro", "0.02"))).await;
    let started = start(&svc, "pro").await;
    assert_eq!(started["state"], "started", "{started}");
    assert_eq!(
        starts_at_billing(&fake)[0]["auto_renew"]["max_price"],
        "0.02"
    );
    // A limits proposal waits: never an offer over it.
    let (svc2, _fake2, server2) = {
        let dir = tempfile::tempdir().unwrap();
        let h = harness(dir.path(), None).await;
        std::mem::forget(dir);
        h
    };
    let proposed = svc2
        .propose_renewal_revision(
            Some(crate::policy::global::AutoRenew {
                tier: "basic".into(),
                max_price_per_period: "0.002".into(),
            }),
            "agent_mcp",
        )
        .await;
    assert_eq!(proposed["generated"], true, "{proposed}");
    assert_eq!(start(&svc2, "pro").await["state"], "started");
    // And the helper refuses to stack a second one.
    let second = svc2.propose_renewal_revision(None, "agent_mcp").await;
    assert_eq!(second["generated"], false, "{second}");
    assert!(second["pending_id"].is_string(), "{second}");
    server.abort();
    server2.abort();
}

/// With no signed limits, or limits that can't take the one line alone,
/// nothing is offered: today's flow, unchanged.
#[tokio::test(flavor = "multi_thread")]
async fn no_offer_without_limits_that_can_take_the_one_line() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, _fake, server) = harness(dir.path(), None).await;
    assert!(
        svc.renewal_terms_to_offer("demo", vat_scope(&svc), "pro")
            .await
            .is_some(),
        "offered while the limits name the Safe"
    );
    // No limits signed at all: nothing to revise, so nothing is offered and
    // the checkout starts as it always did.
    let bare_dir = tempfile::tempdir().unwrap();
    let bare = offline_service(bare_dir.path()).await;
    bare.inner
        .settings
        .write()
        .unwrap()
        .machines
        .get_mut("demo")
        .unwrap()
        .chain = "base".into();
    assert!(bare.pipeline().mandates.active_global().is_none());
    assert!(
        bare.renewal_terms_to_offer("demo", vat_scope(&bare), "pro")
            .await
            .is_none()
    );
    let (billing, bare_fake) = vc::tests::fake_billing().await;
    vat_setup(&bare, "https://feed.example", Some(&billing));
    assert_eq!(start(&bare, "pro").await["state"], "started");
    assert_eq!(starts_at_billing(&bare_fake).len(), 1);
    // Limits that would change in more than the renewal line (here: written
    // for another network than the paying Safe's) are never offered it,
    // because a yes could not be kept with one row.
    let mut legacy = svc.pipeline().mandates.active_global().unwrap();
    legacy.mandate.safes = vec!["demo".into()];
    legacy.mandate.version += 1;
    let overlay = legacy.chains.remove("base").expect("the Base overlay");
    legacy.chains.insert("mainnet".into(), overlay);
    svc.pipeline()
        .mandates
        .activate_global(&legacy)
        .expect("activates");
    assert!(
        svc.renewal_terms_to_offer("demo", vat_scope(&svc), "pro")
            .await
            .is_none()
    );
    let refused = svc
        .propose_renewal_revision(
            Some(crate::policy::global::AutoRenew {
                tier: "pro".into(),
                max_price_per_period: "0.02".into(),
            }),
            "agent_mcp",
        )
        .await;
    assert_eq!(refused["generated"], false, "{refused}");
    assert!(pending(&svc).is_empty());
    server.abort();
}

/// Signed for another plan: the "change it" offer, and one signature
/// replaces the consent. Signed below today's price: offered again at the
/// price (the existing stop already keeps the agent from paying more).
#[tokio::test(flavor = "multi_thread")]
async fn a_consent_for_another_plan_or_a_lower_price_is_offered_again() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, _fake, server) = harness(dir.path(), Some(("basic", "0.002"))).await;
    let offer = start(&svc, "pro").await;
    assert_eq!(offer["state"], "renewal_offer", "{offer}");
    assert_eq!(offer["renewal"]["replaces"], "basic");
    assert!(
        offer["owner_words"]
            .as_str()
            .unwrap()
            .starts_with("Automatic renewal is signed for Basic. Change it to Pro?"),
        "{offer}"
    );
    let sign = choose(
        &svc,
        "pro",
        "Yes, sign it",
        offer["question_id"].as_str().unwrap(),
    )
    .await;
    assert_eq!(sign["state"], "sign_renewal", "{sign}");
    let proposals = pending(&svc);
    let proposed: crate::policy::global::GlobalMandate =
        toml::from_str(&proposals[0].mandate_toml).unwrap();
    assert_eq!(proposed.global.auto_renew.as_ref().unwrap().tier, "pro");
    assert_eq!(sign["changes"].as_array().unwrap().len(), 1, "{sign}");
    server.abort();

    let dir = tempfile::tempdir().unwrap();
    let (svc, _fake, server) = harness(dir.path(), Some(("pro", "0.01"))).await;
    let offer = start(&svc, "pro").await;
    assert_eq!(offer["state"], "renewal_offer", "{offer}");
    assert_eq!(offer["renewal"]["max_price_per_period"], "0.02");
    assert!(offer["renewal"].get("replaces").is_none(), "{offer}");
    server.abort();
}

/// The revision helper refuses anything but the one row: no change at all,
/// and limits whose coverage would change with it.
#[tokio::test(flavor = "multi_thread")]
async fn the_revision_changes_only_the_renewal_row_or_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, _fake, server) = harness(dir.path(), Some(("pro", "0.02"))).await;
    // The same consent again changes nothing: refused, nothing proposed.
    let same = svc
        .propose_renewal_revision(
            Some(crate::policy::global::AutoRenew {
                tier: "pro".into(),
                max_price_per_period: "0.02".into(),
            }),
            "agent_mcp",
        )
        .await;
    assert_eq!(same["generated"], false, "{same}");
    assert!(pending(&svc).is_empty());
    // A maximum of zero is no consent.
    let zero = svc
        .propose_renewal_revision(
            Some(crate::policy::global::AutoRenew {
                tier: "pro".into(),
                max_price_per_period: "0".into(),
            }),
            "agent_mcp",
        )
        .await;
    assert_eq!(zero["generated"], false, "{zero}");
    // Turning it off is the same one row.
    let off = svc.propose_renewal_revision(None, "owner_console").await;
    assert_eq!(off["generated"], true, "{off}");
    assert_eq!(off["kind"], "renewal_revision");
    let fields: Vec<&str> = off["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["field"].as_str().unwrap())
        .collect();
    assert_eq!(fields, ["auto_renew"]);
    server.abort();
}

#[test]
fn only_the_renewal_row_passes_the_one_row_check() {
    use crate::policy::mandate::FieldChange;
    let row = |field: &str| FieldChange {
        field: field.into(),
        from: "a".into(),
        to: "b".into(),
        loosening: false,
        tightening: false,
    };
    use crate::tools::write_tools::only_renewal_row;
    assert!(only_renewal_row(&[row("auto_renew")]));
    assert!(!only_renewal_row(&[]));
    assert!(!only_renewal_row(&[row("mandate.safes")]));
    assert!(!only_renewal_row(&[
        row("auto_renew"),
        row("mandate.safes")
    ]));
    assert!(!only_renewal_row(&[row("global.caps.per_tx")]));
}

/// A plan that is on by a grant is never paid: no offer for it. A granted
/// lower plan doesn't stand in for a paid higher one, and an unread plan
/// offers nothing.
#[test]
fn a_granted_plan_is_not_offered_renewal() {
    use crate::tools::vat_checkout_tools::granted_covers;
    let plan = |state: &str, tier: &str| serde_json::json!({"state": state, "tier": tier});
    assert_eq!(granted_covers(&plan("granted", "pro"), "pro"), Some(true));
    assert_eq!(granted_covers(&plan("granted", "pro"), "basic"), Some(true));
    assert_eq!(
        granted_covers(&plan("granted", "basic"), "pro"),
        Some(false)
    );
    assert_eq!(granted_covers(&plan("current", "pro"), "pro"), Some(false));
    assert_eq!(granted_covers(&plan("free", "free"), "pro"), Some(false));
    assert_eq!(granted_covers(&plan("ended", "pro"), "pro"), Some(false));
    assert_eq!(granted_covers(&plan("not_read", "pro"), "pro"), None);
    assert_eq!(granted_covers(&plan("unconfirmed", "pro"), "pro"), None);
}

/// A checkout already open for this Safe and plan (one started before an
/// update, say) goes on as it was: no offer over it. Once it is finished or
/// closed, the next start offers.
#[tokio::test(flavor = "multi_thread")]
async fn no_offer_over_a_checkout_that_is_already_open() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, fake, server) = harness(dir.path(), None).await;
    let state = svc.settings().state_dir();
    let safe = svc.machine_cfg("demo").unwrap().safe;
    let file = vc::path(&state);
    let key = format!("8453:{}", format!("{safe:#x}").to_lowercase());
    let open = |tier: &str| {
        serde_json::json!({"safes": {key.clone(): {
            "checkout": {
                "checkout_id": "c-open", "tier": tier, "terms_version": 1,
                "terms_url": "https://orbit.example.invalid/terms/1",
                "owner_words": "Pro plan", "text_hash": vc::hash_of("Pro plan"),
                "started_at": 5, "question_id": "q-open"
            },
            "attestations": {}
        }}})
    };
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(&file, serde_json::to_vec(&open("pro")).unwrap()).unwrap();
    assert_eq!(
        vc::checkout(&state, vat_scope(&svc)).unwrap().checkout_id,
        "c-open"
    );
    // The open checkout goes on: the checkout answer, never the offer.
    let again = start(&svc, "pro").await;
    assert_eq!(again["state"], "started", "{again}");
    assert!(again["question_id"].is_string(), "{again}");
    assert_eq!(starts_at_billing(&fake).len(), 1);
    assert!(vc::open_renewal_offer(&state, vat_scope(&svc)).is_none());
    assert_eq!(start(&svc, "pro").await["state"], "started");
    // Another plan has no checkout open: it is offered.
    std::fs::write(&file, serde_json::to_vec(&open("basic")).unwrap()).unwrap();
    assert_eq!(start(&svc, "pro").await["state"], "renewal_offer");
    // The checkout finished or was closed: the next start offers.
    std::fs::write(
        &file,
        serde_json::to_vec(&serde_json::json!({"safes": {key.clone(): {"attestations": {}}}}))
            .unwrap(),
    )
    .unwrap();
    assert!(vc::checkout(&state, vat_scope(&svc)).is_none());
    let offer = start(&svc, "pro").await;
    assert_eq!(offer["state"], "renewal_offer", "{offer}");
    server.abort();
}

/// After the renewal signature the answer leads back to the purchase: the
/// owner sentence, and start_checkout again for that plan. Only for the
/// revision record_renewal_choice made; any other signed limits answer as
/// before.
#[tokio::test(flavor = "multi_thread")]
async fn the_renewal_signature_leads_back_to_the_purchase() {
    use crate::tools::vat_checkout_tools::back_to_the_purchase;
    use crate::tools::write_tools::mandate_activated_answer;
    let dir = tempfile::tempdir().unwrap();
    let (svc, _fake, server) = harness(dir.path(), None).await;
    let offer = start(&svc, "pro").await;
    let sign = choose(&svc, "pro", "yes", offer["question_id"].as_str().unwrap()).await;
    assert_eq!(sign["state"], "sign_renewal", "{sign}");
    let proposal = pending(&svc).remove(0);
    let signed = svc
        .chat_renewal_revision(&proposal)
        .expect("the chat renewal revision is known for what it is");
    assert_eq!(signed.tier, "pro");
    assert_eq!(signed.max_price_per_period, "0.02");
    let detail = serde_json::json!({"approved": true, "outcome": "activated",
        "proposal_id": proposal.id, "version": 2, "safes": ["demo"]});
    let plain = mandate_activated_answer(detail.clone(), Some(2), None);
    assert!(
        plain["next"]
            .as_str()
            .unwrap()
            .contains("get_onboarding_status"),
        "{plain}"
    );
    let mut answer = plain.clone();
    back_to_the_purchase(&mut answer, &signed);
    assert_eq!(
        answer["owner_words"],
        "Automatic renewal is on for Pro, up to 0.02 USDC a period."
    );
    let next = answer["next"].as_str().unwrap();
    assert!(
        next.contains("start_checkout again with tier pro"),
        "{next}"
    );
    assert!(next.contains("owner_words"), "{next}");
    assert!(!next.contains("get_onboarding_status"), "{next}");
    assert_eq!(answer["activated"], true);
    assert_eq!(answer["mandate_version"], plain["mandate_version"]);
    // A signature that activated nothing (a newer mandate is in force) says nothing new.
    let mut replaced = mandate_activated_answer(
        serde_json::json!({"approved": true, "outcome": "already_approved",
            "proposal_id": proposal.id, "version": 2, "safes": ["demo"]}),
        Some(3),
        None,
    );
    let before = replaced.clone();
    back_to_the_purchase(&mut replaced, &signed);
    assert_eq!(replaced, before);
    // Other limits proposals are not renewal steps: the page's own revision
    // (another origin) and one that changes more than that line.
    svc.decline_mandate_proposal(&proposal.id).await.unwrap();
    let page = svc
        .propose_renewal_revision(Some(signed.clone()), "owner_console")
        .await;
    assert_eq!(page["generated"], true, "{page}");
    let page_proposal = pending(&svc).remove(0);
    assert!(svc.chat_renewal_revision(&page_proposal).is_none());
    let mut other = page_proposal.clone();
    other.diff_json = serde_json::json!({"changes": [
        {"field": "auto_renew", "from": "<none>", "to": "pro up to 0.02", "loosening": true, "tightening": false},
        {"field": "mandate.safes", "from": "a", "to": "a, b", "loosening": false, "tightening": false}]})
    .to_string();
    assert!(svc.chat_renewal_revision(&other).is_none());
    server.abort();
}
