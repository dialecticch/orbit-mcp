//! Protection consent refresh and the guardian's two levels at completion. A child of
//! `protection_recovery_tests`, so it reuses that module's fixture.
use super::*;

/// A plan the owner approved keeps that approval when gas rises within its disclosed funding
/// cap: enabling the same revision goes ahead with that plan. (Execution is paused here
/// so the run stops just before signing.)
#[tokio::test]
async fn a_refresh_within_the_disclosed_cap_keeps_the_owners_approval() {
    let mut f = fixture().await;
    f.rpc.lock().unwrap().root = B256::ZERO;
    let plan = f.service.protection_plan(f.identity.clone()).await.unwrap();
    assert_eq!(plan["route"], "operator_native", "{plan}");
    let approved: B256 = serde_json::from_value(plan["revision"].clone()).unwrap();
    let reserve = crate::setup::gas_floor_wei(crate::setup::GasRole::Guardian, 1_000_000_000);
    // The cap is the same reserve priced at the reviewed ceiling (twice the plan price); the plan
    // funds to it, so the guardian has headroom over today's reserve.
    let cap = crate::setup::gas_floor_wei(crate::setup::GasRole::Guardian, 2_000_000_000);
    assert_eq!(plan["amountBaseUnits"], json!(cap.to_string()));
    assert_eq!(plan["fundingCapBaseUnits"], json!(cap.to_string()));
    assert_eq!(plan["approved"], false);

    // Gas rises half way to the ceiling before the owner's approval runs.
    f.rpc.lock().unwrap().gas_price = 1_500_000_000;
    f.ctx.settings.mcp.execution_paused = true;
    f.apply_context();
    let answer = f.recover(approved).await.unwrap();
    assert_eq!(answer["revision"], json!(approved), "{answer}");
    assert_eq!(answer["approved"], true, "{answer}");
    let reason = answer["reason"].as_str().unwrap();
    assert!(!reason.contains("increased"), "{reason}");
    assert!(
        reason.contains("unpaused"),
        "it reached the send step: {reason}"
    );
    // Nothing the owner approved changed (the amount is priced at the reviewed ceiling, and
    // the send is priced within it), so the approved plan itself goes ahead: no new revision.
    let (current, record) = latest(&f.ctx, &f.identity).unwrap().unwrap();
    assert_eq!(current, approved, "the approved plan was not replaced");
    assert_eq!(consent_revision(&record).unwrap(), approved);
    assert!(record.review.amount > reserve && record.review.amount <= cap);
    assert!(f.rpc.lock().unwrap().sends.is_empty());
}

/// Past the disclosed cap, the refreshed plan is a new review: a new revision, not approved,
/// sends nothing, and the old revision no longer enables.
#[tokio::test]
async fn a_refresh_beyond_the_disclosed_cap_asks_again() {
    let f = fixture().await;
    f.rpc.lock().unwrap().root = B256::ZERO;
    let plan = f.service.protection_plan(f.identity.clone()).await.unwrap();
    let approved: B256 = serde_json::from_value(plan["revision"].clone()).unwrap();
    f.rpc.lock().unwrap().gas_price = 3_000_000_000;
    let answer = f.recover(approved).await.unwrap();
    assert_ne!(answer["revision"], json!(approved), "{answer}");
    assert_eq!(answer["approved"], false);
    assert_eq!(answer["available"], true);
    assert!(
        answer["next"]
            .as_str()
            .unwrap()
            .contains("after they approve it"),
        "{answer}"
    );
    assert!(f.rpc.lock().unwrap().sends.is_empty());
    let again = f.recover(approved).await.unwrap_err();
    assert!(again.contains("get_protection_plan"), "{again}");
    assert!(f.rpc.lock().unwrap().sends.is_empty());
}

/// The consent rule itself: the funding cap, the fee budget and the gas
/// ceiling are each enforced; a plan that sends nothing always fits; a
/// change of source or scope never does.
#[test]
fn the_consent_holds_only_within_every_disclosed_limit() {
    let review = |amount: u64, fee: u64, price: u128, bid: u128| Review {
        identity: Identity {
            safe: "demo".into(),
            expected_safe: Address::repeat_byte(1),
            expected_chain_id: 1,
        },
        module: Address::repeat_byte(2),
        chain: "mainnet".into(),
        operator: Address::repeat_byte(4),
        guardian: Address::repeat_byte(3),
        native_symbol: "ETH".into(),
        source: Source::OperatorNative {
            plan_id: B256::repeat_byte(amount as u8),
        },
        amount: U256::from(amount),
        operator_balance: U256::from(10u64.pow(18)),
        reserve: U256::from(1u64),
        shortfall: U256::ZERO,
        fee: U256::from(fee),
        gas_price: price,
        gas_bid: Some(bid),
        steps: vec![],
        issued_at: 1,
        expires_at: 2,
        reason: String::new(),
        amount_cap: Some(U256::from(amount * 2)),
        steps_expire_at: None,
        replaces: None,
        guardian_balance: None,
        closable: false,
    };
    let original = review(100, 10, 2, 1);
    assert!(within_consent(&original, &review(200, 10, 2, 2)));
    assert!(!within_consent(&original, &review(201, 10, 2, 2)), "cap");
    assert!(!within_consent(&original, &review(150, 11, 2, 2)), "fee");
    assert!(
        !within_consent(&original, &review(150, 10, 3, 2)),
        "ceiling"
    );
    assert!(!within_consent(&original, &review(150, 10, 2, 3)), "bid");
    // What changed is named: fees before the amount (gas past the ceiling also raises the amount;
    // the fees are the cause).
    let gap = |r: &Review| consent_gap(&original, r);
    assert_eq!(gap(&review(201, 10, 2, 2)), Some(ConsentGap::Amount));
    assert_eq!(gap(&review(150, 11, 2, 2)), Some(ConsentGap::Fees));
    assert_eq!(gap(&review(300, 10, 3, 2)), Some(ConsentGap::Fees));
    assert_eq!(gap(&review(150, 10, 2, 3)), Some(ConsentGap::Fees));
    assert!(new_approval_next(Some(ConsentGap::Fees)).starts_with("Network fees moved"));
    assert!(new_approval_next(Some(ConsentGap::Amount)).contains("funding cap"));
    for g in [
        None,
        Some(ConsentGap::Changed),
        Some(ConsentGap::Fees),
        Some(ConsentGap::Amount),
    ] {
        assert!(new_approval_next(g).ends_with(NEEDS_NEW_APPROVAL_NEXT));
    }
    let mut funded = review(0, 0, 2, 1);
    funded.source = Source::AlreadyFunded;
    assert!(within_consent(&original, &funded));
    let mut moved = review(150, 10, 2, 2);
    moved.guardian = Address::repeat_byte(9);
    assert!(!within_consent(&original, &moved));
    let mut safe = review(150, 10, 2, 2);
    safe.source = Source::SafePermission {
        root: B256::ZERO,
        action: "a".into(),
        wrapped: Address::ZERO,
        amount: U256::from(150),
        conversion: None,
    };
    assert!(!within_consent(&original, &safe));
    // An already-funded original discloses no cap: any send needs consent.
    let mut nothing = review(0, 0, 2, 1);
    nothing.source = Source::AlreadyFunded;
    nothing.amount_cap = None;
    assert!(!within_consent(&nothing, &review(1, 0, 2, 1)));
}

/// At completion, a guardian that can still pay for a pause after a gas rise is funded (below
/// its reserve is an advisory), so the funded review waits for the watchdog instead of asking for gas again.
#[tokio::test]
async fn a_guardian_below_its_reserve_but_able_to_pause_is_not_asked_for_gas_again() {
    let f = fixture().await;
    let one = crate::setup::one_pause_wei(1_000_000_000);
    f.rpc.lock().unwrap().guardian_balance = Some(one * U256::from(2u64));
    let mut started = f.record(Source::AlreadyFunded, vec![], "funded");
    started.start = Some(Start {
        made: true,
        ..Start::default()
    });
    let revision = f.seed(&started);
    let answer = f.recover(revision).await.unwrap();
    let reason = answer["reason"].as_str().unwrap();
    assert!(!reason.contains("needs a little more gas"), "{reason}");
    assert!(reason.contains("Try again in a minute"), "{reason}");
    // One wei short of one pause is the real alert.
    f.rpc.lock().unwrap().guardian_balance = Some(one - U256::from(1u64));
    let revision = f.seed(&f.record(Source::AlreadyFunded, vec![], "funded"));
    let answer = f.recover(revision).await.unwrap();
    assert!(
        answer["reason"]
            .as_str()
            .unwrap()
            .contains("needs a little more gas"),
        "{answer}"
    );
    assert!(f.rpc.lock().unwrap().sends.is_empty());
}

const GWEI: u128 = 1_000_000_000;

fn reserve_at(price: u128) -> U256 {
    crate::setup::gas_floor_wei(crate::setup::GasRole::Guardian, price)
}

async fn fresh_plan(f: &Fixture) -> B256 {
    let plan = f.service.protection_plan(f.identity.clone()).await.unwrap();
    assert_eq!(plan["route"], "operator_native", "{plan}");
    serde_json::from_value(plan["revision"].clone()).unwrap()
}

/// Re-save the latest record with its quote already expired, as if the
/// owner waited. Its consent (if any) is kept; returns the new record id.
fn expire_latest(f: &Fixture) -> B256 {
    let (_, mut record) = latest(&f.ctx, &f.identity).unwrap().unwrap();
    record.review.issued_at -= 600;
    record.review.expires_at -= 600;
    f.seed(&record)
}

fn latest_review(f: &Fixture) -> Review {
    latest(&f.ctx, &f.identity).unwrap().unwrap().1.review
}

/// A plan that can never carry consent (here an expired Safe top-up review) is rebuilt at its
/// usual ceiling of twice the current price, not the old review's ceiling.
#[tokio::test]
async fn an_expired_safe_route_plan_is_rebuilt_at_its_usual_ceiling() {
    let f = fixture().await;
    let mut safe = f.record(f.source(), vec![f.step(0x11)], "prepared");
    safe.review.issued_at -= 600;
    safe.review.expires_at -= 600;
    let old = f.seed(&safe);
    assert_eq!(safe.review.gas_price, 2 * GWEI);
    {
        let mut rpc = f.rpc.lock().unwrap();
        rpc.root = B256::ZERO;
        rpc.gas_price = 19 * GWEI / 10;
    }
    let plan = f.service.protection_plan(f.identity.clone()).await.unwrap();
    assert_ne!(plan["revision"], json!(old), "{plan}");
    assert_eq!(plan["approved"], false);
    assert_eq!(latest_review(&f).gas_price, 2 * 19 * GWEI / 10);
    assert!(f.rpc.lock().unwrap().sends.is_empty());
}

/// Unpaused, a refresh within the cap gets past the strict pre-send check and sends exactly one
/// transfer, of the refreshed amount, within the cap. (The fixture mines it as reverted so the
/// run stops there.)
#[tokio::test]
async fn an_in_cap_refresh_sends_exactly_one_transfer_within_the_cap() {
    let f = fixture().await;
    f.rpc.lock().unwrap().root = B256::ZERO;
    let approved = fresh_plan(&f).await;
    {
        let mut rpc = f.rpc.lock().unwrap();
        rpc.gas_price = 3 * GWEI / 2;
        rpc.revert_sends = true;
    }
    let answer = f.recover(approved).await.unwrap();
    assert_eq!(answer["revision"], json!(approved), "{answer}");
    let sends = f.rpc.lock().unwrap().sends.clone();
    assert_eq!(sends.len(), 1, "{answer}");
    use alloy::eips::Decodable2718 as _;
    let tx = alloy::consensus::TxEnvelope::decode_2718(&mut sends[0].as_ref()).unwrap();
    // The headroom target at the kept ceiling, not today's reserve.
    assert_eq!(tx.value(), reserve_at(2 * GWEI));
    assert!(tx.value() > reserve_at(GWEI) && tx.value() <= reserve_at(2 * GWEI));
    assert_eq!(
        tx.gas_price(),
        Some(3 * GWEI / 2 + 3 * GWEI / 16),
        "today's price with headroom, within the reviewed ceiling"
    );
    assert!(
        answer["reason"].as_str().unwrap().contains("reverted"),
        "{answer}"
    );
}

fn pauses(n: u64, price: u128) -> U256 {
    crate::setup::one_pause_wei(price) * U256::from(n)
}

/// The protection wallet was paid for a plan at one price, then the price moved a little and the
/// wallet is 0.09% under its full reserve. Protection starts with what it holds: nothing is sent,
/// no new approval is asked, and the plan says a top-up is advised.
#[tokio::test]
async fn a_wallet_just_under_its_full_reserve_starts_protection_without_a_top_up() {
    let f = fixture().await;
    f.rpc.lock().unwrap().root = B256::ZERO;
    let approved = fresh_plan(&f).await;
    let full = reserve_at(GWEI);
    f.rpc.lock().unwrap().guardian_balance =
        Some(full - full * U256::from(9u64) / U256::from(10_000u64));
    let answer = f.recover(approved).await.unwrap();
    assert_eq!(answer["nothing_to_send"], true, "{answer}");
    assert_eq!(
        answer["revision"],
        json!(approved),
        "same approval: {answer}"
    );
    assert_eq!(answer["approved"], true, "{answer}");
    assert_eq!(latest_review(&f).amount, U256::ZERO);
    assert!(f.rpc.lock().unwrap().sends.is_empty());

    let plan = fixture().await;
    plan.rpc.lock().unwrap().guardian_balance = Some(full - U256::from(1u64));
    let shown = plan
        .service
        .protection_plan(plan.identity.clone())
        .await
        .unwrap();
    assert_eq!(shown["route"], "already_funded", "{shown}");
    assert!(
        shown["reason"]
            .as_str()
            .unwrap()
            .contains("top-up is advised"),
        "{shown}"
    );
}

/// The price the plan was made at is not the price protection is judged at: one that fell since
/// lets the wallet start, one that really rose asks for the full top-up.
#[tokio::test]
async fn protection_starts_at_todays_price_not_the_plans() {
    // Paid at 2 gwei, two pauses' worth; at 1 gwei that is four.
    let f = fixture().await;
    {
        let mut rpc = f.rpc.lock().unwrap();
        rpc.root = B256::ZERO;
        rpc.gas_price = 2 * GWEI;
        rpc.guardian_balance = Some(pauses(2, 2 * GWEI));
    }
    let approved = fresh_plan(&f).await;
    f.rpc.lock().unwrap().gas_price = GWEI;
    let answer = f.recover(approved).await.unwrap();
    assert_eq!(answer["nothing_to_send"], true, "{answer}");
    assert!(f.rpc.lock().unwrap().sends.is_empty());

    // Four pauses when the plan was made, two once the price doubled: not started.
    let g = fixture().await;
    {
        let mut rpc = g.rpc.lock().unwrap();
        rpc.root = B256::ZERO;
        rpc.guardian_balance = Some(pauses(4, GWEI));
    }
    let plan = g.service.protection_plan(g.identity.clone()).await.unwrap();
    assert_eq!(plan["route"], "already_funded", "{plan}");
    let revision: B256 = serde_json::from_value(plan["revision"].clone()).unwrap();
    g.rpc.lock().unwrap().gas_price = 2 * GWEI;
    let answer = g.recover(revision).await.unwrap();
    assert_eq!(answer["route"], "operator_native", "{answer}");
    assert_eq!(answer["approved"], false, "{answer}");
    assert_ne!(answer["completion_confirmed"], true, "{answer}");
    // The usual full amount, not the difference to three pauses.
    assert_eq!(
        latest_review(&g).amount,
        reserve_at(4 * GWEI) - pauses(4, GWEI)
    );
    assert!(g.rpc.lock().unwrap().sends.is_empty());
}

/// Exactly three pauses start; one base unit less asks for the top-up.
#[tokio::test]
async fn three_pauses_start_protection_and_one_unit_less_does_not() {
    for (balance, route) in [
        (pauses(3, GWEI), "already_funded"),
        (pauses(3, GWEI) - U256::from(1u64), "operator_native"),
    ] {
        let f = fixture().await;
        {
            let mut rpc = f.rpc.lock().unwrap();
            rpc.root = B256::ZERO;
            rpc.guardian_balance = Some(balance);
        }
        let plan = f.service.protection_plan(f.identity.clone()).await.unwrap();
        assert_eq!(plan["route"], route, "{balance}: {plan}");
    }
    assert!(!crate::setup::protection_can_start(U256::MAX, 0));
}

/// A price that can't be read is neither enough nor empty: protection doesn't start, the approval
/// stays as it was, and the same press works once the network answers.
#[tokio::test]
async fn an_unread_price_starts_nothing_and_keeps_the_approval() {
    let f = fixture().await;
    f.rpc.lock().unwrap().guardian_balance = Some(pauses(4, GWEI));
    let plan = f.service.protection_plan(f.identity.clone()).await.unwrap();
    let revision: B256 = serde_json::from_value(plan["revision"].clone()).unwrap();
    f.rpc.lock().unwrap().gas_price = 0;
    let e = f.recover(revision).await.unwrap_err();
    assert_eq!(e, GUARDIAN_GAS_UNREAD);
    assert_eq!(
        latest(&f.ctx, &f.identity).unwrap().unwrap().1.status,
        "prepared"
    );
    f.rpc.lock().unwrap().gas_price = GWEI;
    let answer = f.recover(revision).await.unwrap();
    assert_eq!(answer["revision"], json!(revision), "{answer}");
    assert_eq!(answer["approved"], true, "{answer}");
}

/// The same for a balance that can't be read.
#[tokio::test]
async fn an_unread_balance_starts_nothing_and_keeps_the_approval() {
    let f = fixture().await;
    f.rpc.lock().unwrap().guardian_balance = Some(pauses(4, GWEI));
    let plan = f.service.protection_plan(f.identity.clone()).await.unwrap();
    let revision: B256 = serde_json::from_value(plan["revision"].clone()).unwrap();
    f.rpc.lock().unwrap().guardian_unread = true;
    assert_eq!(f.recover(revision).await.unwrap_err(), GUARDIAN_GAS_UNREAD);
    let (current, record) = latest(&f.ctx, &f.identity).unwrap().unwrap();
    assert_eq!((current, record.status.as_str()), (revision, "prepared"));
    f.rpc.lock().unwrap().guardian_unread = false;
    let answer = f.recover(revision).await.unwrap();
    assert_eq!(answer["revision"], json!(revision), "{answer}");
    assert_eq!(answer["approved"], true, "{answer}");
}

/// Protection can start at four pauses, and the owner can still choose to fill the wallet up.
#[tokio::test]
async fn a_chosen_top_up_at_four_pauses_is_still_offered() {
    let f = fixture().await;
    f.rpc.lock().unwrap().guardian_balance = Some(pauses(4, GWEI));
    let quote = writes::guardian_funding::prepare(&f.ctx, &f.identity)
        .await
        .unwrap();
    assert_eq!(quote["status"], "review_required", "{quote}");
}

/// A refresh from get_protection_plan keeps the approved revision and shows the original cap;
/// every later refresh is judged against that original cap, not the previous refresh's own, and
/// once outside it is rebuilt at its usual ceiling. The plan funds to its cap, so the
/// guardian's balance is what moves the amount.
#[tokio::test]
async fn refreshes_chain_against_the_original_cap_only() {
    let f = fixture().await;
    let held = U256::from(10u64.pow(14));
    let step = U256::from(10u64.pow(13));
    {
        let mut rpc = f.rpc.lock().unwrap();
        rpc.root = B256::ZERO;
        rpc.guardian_balance = Some(held);
    }
    fresh_plan(&f).await;
    let approved = expire_latest(&f);
    let cap0 = reserve_at(2 * GWEI) - held;
    assert_eq!(latest_review(&f).amount, cap0);

    // The guardian gains a little; gas is unchanged. The refresh needs less, keeps the revision
    // and shows the cap it really uses, with the approved one beside it.
    f.rpc.lock().unwrap().guardian_balance = Some(held + step);
    let first = f.service.protection_plan(f.identity.clone()).await.unwrap();
    assert_eq!(first["revision"], json!(approved), "{first}");
    assert_eq!(
        first["fundingCapBaseUnits"],
        json!((cap0 - step).to_string())
    );
    assert_eq!(first["approvedCapBaseUnits"], json!(cap0.to_string()));
    let r1 = latest_review(&f);
    assert_eq!(r1.amount, cap0 - step);
    assert!(
        r1.amount_cap.unwrap() < cap0,
        "the refresh's own cap is smaller"
    );

    // Back where it was, with gas higher but under the ceiling: past the
    // first refresh's own cap, within the original. Still the same approval.
    expire_latest(&f);
    {
        let mut rpc = f.rpc.lock().unwrap();
        rpc.guardian_balance = Some(held);
        rpc.gas_price = 19 * GWEI / 10;
    }
    let second = f.service.protection_plan(f.identity.clone()).await.unwrap();
    assert_eq!(second["revision"], json!(approved), "{second}");
    assert_eq!(latest_review(&f).amount, cap0);

    // The guardian spends: past the original cap. A new review, at its
    // usual ceiling, not approved, nothing sent.
    expire_latest(&f);
    f.rpc.lock().unwrap().guardian_balance = Some(held - step);
    let third = f.service.protection_plan(f.identity.clone()).await.unwrap();
    let r3 = latest_review(&f);
    assert!(r3.amount > cap0);
    assert_ne!(third["revision"], json!(approved), "{third}");
    assert_eq!(third["approved"], false);
    assert_eq!(r3.gas_price, 2 * 19 * GWEI / 10);
    assert!(f.rpc.lock().unwrap().sends.is_empty());
}

/// The fixture on Base, where the fee includes the data fee the fee oracle
/// reports (doubled in a plan's budget) and that fee moves every block.
async fn base_fixture(l1_fee: U256) -> Fixture {
    let mut f = fixture().await;
    let url = f.ctx.settings.rpc_urls["mainnet"].clone();
    f.ctx.settings.rpc_urls.insert("base".into(), url);
    f.ctx.settings.machines.get_mut("demo").unwrap().chain = "base".into();
    f.ctx.providers = crate::chain::Providers::from_settings(&f.ctx.settings)
        .await
        .unwrap();
    f.identity.expected_chain_id = 8453;
    {
        let mut rpc = f.rpc.lock().unwrap();
        rpc.chain_id = 8453;
        rpc.root = B256::ZERO;
        rpc.l1_fee = l1_fee;
    }
    f.apply_context();
    f
}

/// Approved, then 58 s later the gas price was 0.16 % higher and Base's data fee a little
/// higher: under the same approval the refresh keeps the reviewed gas ceiling and fee budget, so
/// it goes ahead: the same revision, one transfer, within the disclosed cap.
#[tokio::test]
async fn a_small_gas_and_data_fee_rise_on_base_keeps_the_approval() {
    let l1 = U256::from(10u64.pow(9));
    let f = base_fixture(l1).await;
    let approved = fresh_plan(&f).await;
    let reviewed = latest_review(&f);
    let cap = reviewed.amount_cap.unwrap();
    assert_eq!(reviewed.chain, "base");
    assert_eq!(
        reviewed.fee,
        U256::from(21_000u64) * U256::from(2 * GWEI) + l1 * U256::from(2u64),
        "the budget doubles the data fee"
    );
    {
        let mut rpc = f.rpc.lock().unwrap();
        rpc.gas_price = GWEI + GWEI * 16 / 10_000;
        rpc.l1_fee = l1 + l1 / U256::from(100u64);
        rpc.revert_sends = true;
    }
    let answer = f.recover(approved).await.unwrap();
    assert_eq!(answer["revision"], json!(approved), "{answer}");
    let sends = f.rpc.lock().unwrap().sends.clone();
    assert_eq!(sends.len(), 1, "{answer}");
    use alloy::eips::Decodable2718 as _;
    let tx = alloy::consensus::TxEnvelope::decode_2718(&mut sends[0].as_ref()).unwrap();
    assert!(tx.value() <= cap, "never above the disclosed cap");
    let price = GWEI + GWEI * 16 / 10_000;
    assert_eq!(tx.gas_price(), Some(price + price / 8), "with headroom");
}

/// Re-approved, then the price ticked up 0.16 % while the guardian's need fell (it now holds a
/// little), and Base's data fee rose a little. The refresh stays under the same approval: the
/// amount is lower, and the fee budget is the reviewed one.
#[tokio::test]
async fn a_price_tick_with_a_lower_amount_stays_under_the_approval() {
    let l1 = U256::from(10u64.pow(9));
    let mut f = base_fixture(l1).await;
    let approved = fresh_plan(&f).await;
    let reviewed = latest_review(&f);
    let held = U256::from(10u64.pow(12));
    {
        let mut rpc = f.rpc.lock().unwrap();
        rpc.gas_price = GWEI + GWEI * 16 / 10_000;
        rpc.guardian_balance = Some(held);
        rpc.l1_fee = l1 + l1 / U256::from(100u64);
    }
    f.ctx.settings.mcp.execution_paused = true;
    f.apply_context();
    let answer = f.recover(approved).await.unwrap();
    assert_eq!(answer["revision"], json!(approved), "{answer}");
    assert_eq!(answer["approved"], true, "{answer}");
    let reason = answer["reason"].as_str().unwrap();
    assert!(
        reason.contains("unpaused"),
        "reached the send step: {reason}"
    );
    let (_, record) = latest(&f.ctx, &f.identity).unwrap().unwrap();
    assert_eq!(consent_revision(&record).unwrap(), approved);
    assert!(record.review.amount < reviewed.amount);
    assert!(record.review.amount <= reviewed.amount_cap.unwrap());
    assert_eq!(
        record.review.gas_price, reviewed.gas_price,
        "the reviewed ceiling"
    );
    assert!(
        record.review.fee <= reviewed.fee,
        "within the reviewed budget"
    );
    assert!(f.rpc.lock().unwrap().sends.is_empty());
}

/// Base's data fee past the whole reviewed budget is a real fee rise: a new
/// review, nothing sent, and the agent is told the fees moved.
#[tokio::test]
async fn a_data_fee_past_the_reviewed_budget_asks_again_and_says_fees_moved() {
    let l1 = U256::from(10u64.pow(9));
    let f = base_fixture(l1).await;
    let approved = fresh_plan(&f).await;
    let reviewed = latest_review(&f);
    // Today's fee, counted once, is one wei over the reviewed budget.
    let execution = U256::from(21_000u64) * U256::from(2 * GWEI);
    f.rpc.lock().unwrap().l1_fee = reviewed.fee - execution + U256::from(1u64);
    let answer = f.recover(approved).await.unwrap();
    assert_ne!(answer["revision"], json!(approved), "{answer}");
    assert_eq!(answer["approved"], false);
    let next = answer["next"].as_str().unwrap();
    assert!(
        next.starts_with("Network fees moved beyond what the user approved"),
        "{next}"
    );
    assert!(next.contains("after they approve it"), "{next}");
    assert!(f.rpc.lock().unwrap().sends.is_empty());
}

/// Gas past the reviewed ceiling still needs a new approval, says the fees
/// moved, and the new plan is priced at its usual ceiling.
#[tokio::test]
async fn gas_past_the_reviewed_ceiling_asks_again_and_says_fees_moved() {
    let f = base_fixture(U256::from(10u64.pow(9))).await;
    let approved = fresh_plan(&f).await;
    let reviewed = latest_review(&f);
    f.rpc.lock().unwrap().gas_price = reviewed.gas_price + 1;
    let answer = f.recover(approved).await.unwrap();
    assert_ne!(answer["revision"], json!(approved), "{answer}");
    assert_eq!(answer["approved"], false);
    assert!(
        answer["next"]
            .as_str()
            .unwrap()
            .starts_with("Network fees moved"),
        "{answer}"
    );
    assert_eq!(latest_review(&f).gas_price, 2 * (reviewed.gas_price + 1));
    assert!(f.rpc.lock().unwrap().sends.is_empty());
}

/// Through enable, a fee budget above the original's asks again.
#[tokio::test]
async fn a_higher_fee_budget_asks_again_through_enable() {
    let f = fixture().await;
    f.rpc.lock().unwrap().root = B256::ZERO;
    fresh_plan(&f).await;
    let (_, mut record) = latest(&f.ctx, &f.identity).unwrap().unwrap();
    record.review.fee -= U256::from(1u64);
    // Its quote expired, so enable prices it again.
    record.review.issued_at -= 600;
    record.review.expires_at -= 600;
    let approved = f.seed(&record);
    f.rpc.lock().unwrap().revert_sends = true;
    let answer = f.recover(approved).await.unwrap();
    assert_ne!(answer["revision"], json!(approved), "{answer}");
    assert_eq!(answer["approved"], false);
    assert!(
        answer["next"]
            .as_str()
            .unwrap()
            .contains("after they approve it"),
        "{answer}"
    );
    assert!(f.rpc.lock().unwrap().sends.is_empty());
}

/// Through enable, a guardian balance drop that pushes the amount past the original cap asks
/// again, and the new review is priced at its usual ceiling rather than the old one.
#[tokio::test]
async fn a_balance_drop_past_the_cap_asks_again_at_the_usual_ceiling() {
    let f = fixture().await;
    let held = U256::from(2 * 10u64.pow(14));
    {
        let mut rpc = f.rpc.lock().unwrap();
        rpc.root = B256::ZERO;
        rpc.guardian_balance = Some(held);
    }
    let approved = fresh_plan(&f).await;
    {
        let mut rpc = f.rpc.lock().unwrap();
        rpc.guardian_balance = None;
        rpc.gas_price = 19 * GWEI / 10;
    }
    // With the balance kept this would fit: reserve at 1.9 gwei less the
    // balance is under the cap. Without it, it does not.
    assert!(reserve_at(19 * GWEI / 10) - held <= reserve_at(2 * GWEI) - held);
    assert!(reserve_at(19 * GWEI / 10) > reserve_at(2 * GWEI) - held);
    let answer = f.recover(approved).await.unwrap();
    assert_ne!(answer["revision"], json!(approved), "{answer}");
    assert_eq!(answer["approved"], false);
    assert!(
        answer["next"]
            .as_str()
            .unwrap()
            .starts_with("The guardian now needs more than the funding cap"),
        "gas was within the ceiling; the guardian's need moved: {answer}"
    );
    assert_eq!(latest_review(&f).gas_price, 2 * 19 * GWEI / 10);
    assert!(f.rpc.lock().unwrap().sends.is_empty());
}

/// The plan was reviewed at the headroom amount, then the agent wallet spent a little. One wei
/// short of paying it, its fee and its own reserve, enabling refreshes under the same approval
/// to plain funding and sends that; it never asks the owner to fund the agent wallet.
#[tokio::test]
async fn an_agent_wallet_one_wei_short_falls_back_and_never_asks_the_owner() {
    let f = fixture().await;
    f.rpc.lock().unwrap().root = B256::ZERO;
    let approved = fresh_plan(&f).await;
    let review = latest_review(&f);
    assert_eq!(
        review.amount,
        reserve_at(2 * GWEI),
        "reviewed with headroom"
    );
    let operator_reserve = crate::setup::gas_floor_wei(crate::setup::GasRole::Operator, GWEI);
    {
        let mut rpc = f.rpc.lock().unwrap();
        rpc.operator_balance =
            Some(review.amount + review.fee + operator_reserve - U256::from(1u64));
        rpc.revert_sends = true;
    }
    let answer = f.recover(approved).await.unwrap();
    assert!(
        !answer.to_string().contains("Fund the operator"),
        "{answer}"
    );
    assert_eq!(
        answer["revision"],
        json!(approved),
        "same approval: {answer}"
    );
    let sends = f.rpc.lock().unwrap().sends.clone();
    assert_eq!(sends.len(), 1, "{answer}");
    use alloy::eips::Decodable2718 as _;
    let tx = alloy::consensus::TxEnvelope::decode_2718(&mut sends[0].as_ref()).unwrap();
    assert_eq!(
        tx.value(),
        reserve_at(GWEI),
        "plain funding, within the approval"
    );
}

/// A cap from a review at a much higher price: under the same approval the cap follows gas down
/// to the reserve at twice today's price, shown with the approved cap beside it; gas rising
/// again brings it back to, never past, the approved cap; and past the approved ceiling it
/// needs a new approval. Nothing is sent.
#[tokio::test]
async fn the_cap_falls_with_gas_and_never_rises_past_the_approved_one() {
    let f = fixture().await;
    f.rpc.lock().unwrap().root = B256::ZERO;
    fresh_plan(&f).await;
    let approved = expire_latest(&f);
    let cap0 = reserve_at(2 * GWEI);
    assert_eq!(latest_review(&f).amount_cap, Some(cap0));

    // Gas falls to a quarter: the cap is the reserve at twice today's price.
    f.rpc.lock().unwrap().gas_price = GWEI / 4;
    let low = f.service.protection_plan(f.identity.clone()).await.unwrap();
    assert_eq!(low["revision"], json!(approved), "same approval: {low}");
    let cap_low = reserve_at(GWEI / 2);
    assert!(cap_low < cap0);
    assert_eq!(
        low["fundingCapBaseUnits"],
        json!(cap_low.to_string()),
        "{low}"
    );
    assert_eq!(
        low["approvedCapBaseUnits"],
        json!(cap0.to_string()),
        "{low}"
    );
    let r = latest_review(&f);
    assert_eq!(r.gas_price, GWEI / 2, "the ceiling fell with gas");
    assert!(r.amount <= cap_low);

    // Gas rises again within the approved ceiling: back to the approved
    // cap, never above it, and no second figure.
    expire_latest(&f);
    f.rpc.lock().unwrap().gas_price = 19 * GWEI / 10;
    let back = f.service.protection_plan(f.identity.clone()).await.unwrap();
    assert_eq!(back["revision"], json!(approved), "{back}");
    assert_eq!(back["fundingCapBaseUnits"], json!(cap0.to_string()));
    assert!(back.get("approvedCapBaseUnits").is_none(), "{back}");
    assert_eq!(
        latest_review(&f).gas_price,
        2 * GWEI,
        "never past the approved ceiling"
    );

    // Past the approved ceiling: a new review that needs a new approval.
    expire_latest(&f);
    f.rpc.lock().unwrap().gas_price = 5 * GWEI / 2;
    let high = f.service.protection_plan(f.identity.clone()).await.unwrap();
    assert_ne!(high["revision"], json!(approved), "{high}");
    assert_eq!(high["approved"], false);
    assert!(high.get("approvedCapBaseUnits").is_none(), "{high}");
    assert_eq!(latest_review(&f).gas_price, 5 * GWEI);
    assert!(f.rpc.lock().unwrap().sends.is_empty());
}

/// `plain.atMost` is the cap the send is checked against: on a first plan, after gas fell under
/// the same revision (where the plan's own cap is lower), and absent when nothing is sent.
#[tokio::test]
async fn the_most_an_approval_can_send_is_shown() {
    let f = fixture().await;
    f.rpc.lock().unwrap().root = B256::ZERO;
    fresh_plan(&f).await;
    let approved = expire_latest(&f);
    let checked = latest_review(&f).amount_cap.unwrap();
    let shown = json!(plain_native(checked, "ETH"));
    let (id_, record) = latest(&f.ctx, &f.identity).unwrap().unwrap();
    assert_eq!(public(id_, &record, None)["plain"]["atMost"], shown);

    f.rpc.lock().unwrap().gas_price = GWEI / 4;
    let low = f.service.protection_plan(f.identity.clone()).await.unwrap();
    assert_eq!(low["revision"], json!(approved), "{low}");
    assert_ne!(low["plain"]["fundingCap"], shown, "its own cap fell: {low}");
    assert_eq!(low["plain"]["atMost"], shown, "{low}");
    let (_, record) = latest(&f.ctx, &f.identity).unwrap().unwrap();
    assert_eq!(record.consent.unwrap().original.amount_cap, Some(checked));

    f.rpc.lock().unwrap().guardian_balance = Some(reserve_at(10 * GWEI));
    let funded = f.service.protection_plan(f.identity.clone()).await.unwrap();
    assert_eq!(funded["amountBaseUnits"], json!("0"), "{funded}");
    assert!(funded["plain"]["atMost"].is_null(), "{funded}");
}

/// Through enable, after gas fell, the refresh stays under the approval and sends one transfer
/// within the lower cap, signed at today's bid; never more than the approved cap.
#[tokio::test]
async fn after_gas_falls_enable_sends_within_the_lower_cap() {
    let f = fixture().await;
    f.rpc.lock().unwrap().root = B256::ZERO;
    let approved = fresh_plan(&f).await;
    {
        let mut rpc = f.rpc.lock().unwrap();
        rpc.gas_price = GWEI / 4;
        rpc.revert_sends = true;
    }
    let answer = f.recover(approved).await.unwrap();
    assert_eq!(answer["revision"], json!(approved), "{answer}");
    let sends = f.rpc.lock().unwrap().sends.clone();
    assert_eq!(sends.len(), 1, "{answer}");
    use alloy::eips::Decodable2718 as _;
    let tx = alloy::consensus::TxEnvelope::decode_2718(&mut sends[0].as_ref()).unwrap();
    assert!(tx.value() <= reserve_at(GWEI / 2), "within the lower cap");
    assert!(tx.value() < reserve_at(2 * GWEI));
    assert_eq!(
        tx.gas_price(),
        Some(GWEI / 4 + GWEI / 32),
        "today's price with headroom"
    );
}

/// The disclosed cap is the cap a refresh really uses, never above the approved one; with
/// nothing of its own to send it is the approved one.
#[test]
fn the_effective_cap_never_exceeds_the_approved_cap() {
    let mut original = latest_review_stub();
    original.amount_cap = Some(U256::from(100u64));
    let o = Some(&original);
    assert_eq!(
        effective_cap(o, Some(U256::from(40u64))),
        Some(U256::from(40u64))
    );
    assert_eq!(
        effective_cap(o, Some(U256::from(100u64))),
        Some(U256::from(100u64))
    );
    assert_eq!(
        effective_cap(o, Some(U256::from(101u64))),
        Some(U256::from(100u64))
    );
    assert_eq!(effective_cap(o, None), Some(U256::from(100u64)));
    assert_eq!(
        effective_cap(None, Some(U256::from(7u64))),
        Some(U256::from(7u64))
    );
    assert_eq!(effective_cap(None, None), None);
}

/// [`most_sent`] against the check itself: for every mix of amounts and caps, never below the
/// record's own amount nor below any refresh the consent accepts, and never above both.
#[test]
fn the_most_an_approval_can_send_is_what_the_check_accepts() {
    let n = |v: u64| U256::from(v);
    let caps = [None, Some(n(1)), Some(n(3)), Some(n(5)), Some(n(7))];
    let review = |amount: u64, amount_cap: Option<U256>| Review {
        amount: n(amount),
        amount_cap,
        ..latest_review_stub()
    };
    for own in 1..=6u64 {
        for own_cap in caps {
            for original in std::iter::once(None).chain(
                (1..=6u64)
                    .flat_map(|a| caps.map(|c| Some(review(a, c))))
                    .filter(|o| within_consent(o.as_ref().unwrap(), &review(own, own_cap))),
            ) {
                let record = Record {
                    review: review(own, own_cap),
                    status: "prepared".into(),
                    message: None,
                    completed_steps: 0,
                    next: None,
                    consent: original.clone().map(|original| Consent {
                        original,
                        approved: false,
                        approved_by: None,
                        text: None,
                    }),
                    start: None,
                };
                let anchor = original.as_ref().unwrap_or(&record.review);
                let accepted = (1..=9u64)
                    .filter(|a| within_consent(anchor, &review(*a, None)))
                    .max()
                    .unwrap_or(0);
                assert_eq!(
                    most_sent(&record),
                    n(accepted.max(own)),
                    "amount {own}, cap {own_cap:?}, original {:?}",
                    original.map(|o| (o.amount, o.amount_cap))
                );
            }
        }
    }
}

/// Along a plan's life (first, fees down, back up, past the ceiling, expired in between), the most
/// shown covers the amount shown and the cap the send is checked against.
#[tokio::test]
async fn the_most_shown_covers_every_plan_of_a_scope() {
    let f = fixture().await;
    f.rpc.lock().unwrap().root = B256::ZERO;
    for (step, price) in [
        ("first", GWEI),
        ("down", GWEI / 4),
        ("back up", 19 * GWEI / 10),
        ("past the ceiling", 5 * GWEI / 2),
        ("a little down", 2 * GWEI),
    ] {
        f.rpc.lock().unwrap().gas_price = price;
        let plan = f.service.protection_plan(f.identity.clone()).await.unwrap();
        let (_, record) = latest(&f.ctx, &f.identity).unwrap().unwrap();
        let most = most_sent(&record);
        assert_eq!(
            plan["plain"]["atMost"],
            json!(plain_native(most, "ETH")),
            "{step}: {plan}"
        );
        assert!(most >= record.review.amount, "{step}: {plan}");
        let anchor = record
            .consent
            .as_ref()
            .map_or(&record.review, |c| &c.original);
        assert!(most >= anchor.amount_cap.unwrap(), "{step}: {plan}");
        expire_latest(&f);
    }
    assert!(f.rpc.lock().unwrap().sends.is_empty());
}

fn latest_review_stub() -> Review {
    Review {
        identity: Identity {
            safe: "demo".into(),
            expected_safe: Address::repeat_byte(1),
            expected_chain_id: 1,
        },
        module: Address::repeat_byte(2),
        chain: "mainnet".into(),
        operator: Address::repeat_byte(4),
        guardian: Address::repeat_byte(3),
        native_symbol: "ETH".into(),
        source: Source::OperatorNative {
            plan_id: B256::repeat_byte(1),
        },
        amount: U256::from(1u64),
        operator_balance: U256::from(10u64.pow(18)),
        reserve: U256::from(1u64),
        shortfall: U256::ZERO,
        fee: U256::from(1u64),
        gas_price: 2,
        gas_bid: Some(1),
        steps: vec![],
        issued_at: 1,
        expires_at: 2,
        reason: String::new(),
        amount_cap: None,
        steps_expire_at: None,
        replaces: None,
        guardian_balance: None,
        closable: false,
    }
}

/// An unreadable gas price (here zero) never sizes a cap: the refresh fails closed, the
/// approved plan and its cap stand, and enable sends nothing.
#[tokio::test]
async fn an_unreadable_gas_price_keeps_the_approved_cap() {
    let f = fixture().await;
    f.rpc.lock().unwrap().root = B256::ZERO;
    fresh_plan(&f).await;
    let approved = expire_latest(&f);
    let cap0 = reserve_at(2 * GWEI);
    f.rpc.lock().unwrap().gas_price = 0;
    let why = f
        .service
        .protection_plan(f.identity.clone())
        .await
        .unwrap_err();
    assert!(why.contains("gas price"), "{why}");
    let (current, record) = latest(&f.ctx, &f.identity).unwrap().unwrap();
    assert_eq!(current, approved, "the approved plan stands");
    assert_eq!(record.review.amount_cap, Some(cap0));
    assert!(f.recover(approved).await.is_err());
    assert!(f.rpc.lock().unwrap().sends.is_empty());
}

/// The guardian's need falls between enable's last check and the send itself (Frontend's
/// "Add fees" after a ten-minute wait, 19 Dec). The send refuses before signing, the smaller
/// transfer is refreshed under the same approval and sent in the same press: one transfer, of
/// the smaller amount, and never a second press.
#[tokio::test]
async fn a_need_that_falls_just_before_the_send_goes_through_in_the_same_press() {
    // Which guardian-balance read of a plain enable is the send's own check of the need: the last
    // but one. The last one, after the number, only stops money that came since.
    let probe = fixture().await;
    probe.rpc.lock().unwrap().root = B256::ZERO;
    let approved = fresh_plan(&probe).await;
    let review = latest_review(&probe);
    let operator_reserve = crate::setup::gas_floor_wei(crate::setup::GasRole::Operator, GWEI);
    let tight = review.amount + review.fee + operator_reserve - U256::from(1u64);
    {
        let mut rpc = probe.rpc.lock().unwrap();
        rpc.operator_balance = Some(tight);
        rpc.revert_sends = true;
        rpc.guardian_reads = 0;
    }
    probe.recover(approved).await.unwrap();
    let (reads, plain_sends) = {
        let rpc = probe.rpc.lock().unwrap();
        (rpc.guardian_reads - 1, rpc.sends.len())
    };
    assert_eq!(plain_sends, 1);

    let f = fixture().await;
    f.rpc.lock().unwrap().root = B256::ZERO;
    let approved = fresh_plan(&f).await;
    let review = latest_review(&f);
    // The guardian gains a little from the send's own check on, so it needs less than reviewed,
    // and the agent wallet can't pay the reviewed amount with its reserve at the ceiling.
    let gained = U256::from(1_000u64);
    {
        let mut rpc = f.rpc.lock().unwrap();
        rpc.operator_balance = Some(tight);
        rpc.revert_sends = true;
        rpc.guardian_reads = 0;
        rpc.guardian_balance_from_read = Some((reads, gained));
    }
    let answer = f.recover(approved).await.unwrap();
    let sends = f.rpc.lock().unwrap().sends.clone();
    assert_eq!(sends.len(), 1, "one press, one transfer: {answer}");
    assert!(
        !answer.to_string().contains("needs less than reviewed"),
        "{answer}"
    );
    use alloy::eips::Decodable2718 as _;
    let tx = alloy::consensus::TxEnvelope::decode_2718(&mut sends[0].as_ref()).unwrap();
    assert!(tx.value() < review.amount, "the smaller amount");
    assert!(tx.value() > U256::ZERO);
    // Still the owner's approval: the refreshed record names the approved revision.
    let (sent_id, latest) = latest(&f.ctx, &f.identity).unwrap().unwrap();
    assert_eq!(consent_revision(&latest).unwrap(), approved);
    // The record whose send refused (neither the approved original nor the refreshed one that
    // sent) was never saved back as an unsent plan another enable could run.
    let state = f.ctx.settings.state_dir();
    let refused: Vec<_> = std::fs::read_dir(dir(&state))
        .unwrap()
        .filter_map(|e| {
            let name = e.unwrap().file_name().into_string().ok()?;
            name.strip_suffix(".json")?.parse::<B256>().ok()
        })
        .filter(|id| *id != approved && *id != sent_id)
        .collect();
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_eq!(load(&state, refused[0]).unwrap().status, "unknown");
}

/// Gas eases between the plan and the press while the agent wallet holds only what setup asks
/// for. One press sends one transfer, never more than approved: a little lower, by more than
/// half, and down before the plan is read again and part of the way back up at the press.
#[tokio::test]
async fn a_fee_that_eases_before_the_press_still_sends_once() {
    use alloy::eips::Decodable2718 as _;
    for (label, eased, at_press) in [
        ("a little", GWEI, 999 * GWEI / 1000),
        ("past half", GWEI, 2 * GWEI / 5),
        ("down and back up", 3 * GWEI / 5, 4 * GWEI / 5),
    ] {
        let f = fixture().await;
        f.rpc.lock().unwrap().root = B256::ZERO;
        let operator_reserve = crate::setup::gas_floor_wei(crate::setup::GasRole::Operator, GWEI);
        // What setup asks for: both reserves at today's price and the fee budget.
        let asked = {
            let g = fixture().await;
            g.rpc.lock().unwrap().root = B256::ZERO;
            fresh_plan(&g).await;
            reserve_at(GWEI) + latest_review(&g).fee + operator_reserve
        };
        f.rpc.lock().unwrap().operator_balance = Some(asked);
        let mut approved = fresh_plan(&f).await;
        let review = latest_review(&f);
        assert_eq!(review.amount, reserve_at(GWEI), "{label}: plain funding");
        if eased != GWEI {
            // Ageing the plan saves it under its own revision, the one the owner then sees.
            approved = expire_latest(&f);
            f.rpc.lock().unwrap().gas_price = eased;
            let read = f.service.protection_plan(f.identity.clone()).await.unwrap();
            assert_eq!(read["revision"], json!(approved), "{label}: {read}");
        }
        {
            let mut rpc = f.rpc.lock().unwrap();
            rpc.gas_price = at_press;
            rpc.revert_sends = true;
        }
        let answer = f.recover(approved).await.unwrap();
        assert!(
            !answer.to_string().contains("needs less than reviewed"),
            "{label}: {answer}"
        );
        assert_eq!(answer["revision"], json!(approved), "{label}: {answer}");
        let sends = f.rpc.lock().unwrap().sends.clone();
        assert_eq!(sends.len(), 1, "{label}: one press, one transfer: {answer}");
        let tx = alloy::consensus::TxEnvelope::decode_2718(&mut sends[0].as_ref()).unwrap();
        assert!(tx.value() > U256::ZERO, "{label}");
        assert!(
            tx.value() <= review.amount,
            "{label}: never more than approved"
        );
        assert!(
            tx.max_fee_per_gas() <= review.gas_price,
            "{label}: within the approved ceiling"
        );
        let left = asked - tx.value() - review.fee;
        assert!(
            left >= crate::setup::gas_floor_wei(crate::setup::GasRole::Operator, at_press),
            "{label}: the agent wallet keeps its reserve"
        );
    }
}

/// When the guardian needs more than reviewed at the send, nothing changes: the press refuses
/// as before and nothing is sent.
#[tokio::test]
async fn a_need_that_rises_just_before_the_send_still_refuses() {
    let f = fixture().await;
    f.rpc.lock().unwrap().root = B256::ZERO;
    let approved = fresh_plan(&f).await;
    {
        let mut rpc = f.rpc.lock().unwrap();
        rpc.revert_sends = true;
        rpc.gas_price = 3 * GWEI;
    }
    let answer = f.recover(approved).await.unwrap();
    assert!(f.rpc.lock().unwrap().sends.is_empty(), "{answer}");
}

/// C7P row 3c: an enable swapped USDC for WETH, then refused the top-up as "review expired",
/// because the whole review was cut to the swap quote's life. The swap step stays held to the quote;
/// the top-up after it keeps the review's own expiry.
#[test]
fn the_top_up_after_a_slow_swap_keeps_the_reviews_own_expiry() {
    let mut r = latest_review_stub();
    r.issued_at = 1_000;
    r.steps_expire_at = Some(1_300);
    r.expires_at = 1_060;
    let swap = CallSpec::Swap {
        quote_id: Some("q".into()),
        order: None,
    };
    let top_up = CallSpec::Harvest {
        action: "gas_top_up".into(),
        params: Default::default(),
        swap_orders: vec![],
    };
    assert_eq!(
        step_expires_at(&r, &swap),
        1_060,
        "the swap: its quote's life"
    );
    assert_eq!(
        step_expires_at(&r, &top_up),
        1_300,
        "the top-up: the review's own"
    );
    // A plan without a conversion: one expiry for every step.
    r.steps_expire_at = None;
    assert_eq!(step_expires_at(&r, &top_up), 1_060);
}

/// C7P (a): a plan ready to enable that nothing the owner approved covers tells the agent to ask
/// first, naming the token a conversion really uses; a plan with its own next keeps it.
#[test]
fn a_plan_the_owner_hasnt_approved_tells_the_agent_to_ask_first() {
    let plain = serde_json::json!({"available": true, "next": null, "conversion": null});
    assert_eq!(ask_first_next(&plain).as_deref(), Some(ASK_FIRST_NEXT));
    let converting = serde_json::json!({"available": true, "next": null,
        "conversion": {"asset": "WETH", "input_asset": "USDC"}});
    let next = ask_first_next(&converting).unwrap();
    assert!(next.starts_with("This top-up first converts some of the wallet's USDC to wrapped ETH, which the setup's approval doesn't cover. "), "{next}");
    assert!(next.ends_with(ASK_FIRST_NEXT));
    let waiting = serde_json::json!({"available": true, "next": "Read get_protection_plan again."});
    assert_eq!(ask_first_next(&waiting), None, "its own next stays");
    let unavailable = serde_json::json!({"available": false, "next": null});
    assert_eq!(ask_first_next(&unavailable), None);
}

/// C7P (b): when the Safe top-up (1 action, 2 with a conversion) doesn't fit the hourly limit,
/// the plan says when it does: an hour after enough of the oldest counted actions.
#[test]
fn the_hourly_limit_frees_an_hour_after_enough_of_the_oldest_actions() {
    use crate::pipeline::free_from;
    assert_eq!(free_from(&[], 2, 2), None, "nothing counted: both fit");
    assert_eq!(free_from(&[100], 2, 1), None);
    assert_eq!(
        free_from(&[100, 200], 2, 1),
        Some(100 + 3_600),
        "the oldest leaves first"
    );
    assert_eq!(
        free_from(&[100, 200], 2, 2),
        Some(200 + 3_600),
        "a conversion needs both gone"
    );
    assert_eq!(free_from(&[100], 2, 2), Some(100 + 3_600));
    assert_eq!(
        free_from(&[], 1, 2),
        Some(i64::MAX),
        "never fits under this limit"
    );
}

/// C7P (b): the held plan never says "now": no preapproval (the page sends nothing by itself), the
/// time it can go, and the true status sentence for each watchdog state.
#[test]
fn a_plan_held_by_the_hourly_limit_says_when_and_the_true_status() {
    let at = 1_797_670_800; // 09:00 UTC
    for (watching, status) in [
        (false, "Protection is off."),
        (
            true,
            "Protection is still on, but its wallet can't pay for an emergency pause.",
        ),
    ] {
        let mut v = serde_json::json!({"route": "safe_permission", "available": true,
            "already_approved_by": "setup_permission", "plain": {"amount": "0.00025 ETH"},
            "next": "call enable now"});
        hold_for_hourly_limit(&mut v, at, 2, 1, watching);
        assert_eq!(v["already_approved_by"], serde_json::Value::Null);
        assert_eq!(v["safe_top_up_possible_at"], at);
        assert_eq!(
            v["plain"]["hourly_limit"],
            format!(
                "Your wallet can top up the protection wallet again at 09:00 UTC: your agent's limit of 2 actions an hour is used up until then. {status}"
            )
        );
        let next = v["next"].as_str().unwrap();
        assert!(
            next.starts_with(
                "The Safe top-up doesn't fit the agent's hourly action limit until 09:00 UTC"
            ),
            "{next}"
        );
        assert!(!next.contains("now"), "{next}");
    }
}

/// Security N1 on 307: a limit below what the top-up needs never frees, so no time is named; the
/// facts that would let it go are, and the owner's page isn't (a press meets the same limit).
#[test]
fn a_limit_below_the_need_names_no_time_and_no_way_round_it() {
    let mut v = serde_json::json!({"route": "safe_permission", "available": true,
        "already_approved_by": "setup_permission", "plain": {}, "next": "call enable now",
        "conversion": {"input_asset": "ETH"}});
    hold_for_hourly_limit(&mut v, i64::MAX, 1, 2, false);
    assert_eq!(v["already_approved_by"], serde_json::Value::Null);
    assert!(v.get("safe_top_up_possible_at").is_none());
    assert_eq!(
        v["plain"]["hourly_limit"],
        "Your agent's limit of 1 action an hour is too low for this top-up, which needs 2 (a conversion and the top-up). Protection is off."
    );
    let next = v["next"].as_str().unwrap();
    assert_eq!(
        next,
        "The Safe top-up needs 2 actions in one hour, more than the agent's hourly limit allows. Show the owner the plan's plain figures. It can go through when the wallet holds wrapped ETH, so no conversion is needed, or when the hourly limit allows 2 actions."
    );
    assert!(!next.contains("page") && !next.contains("raise"), "{next}");
}

/// Product's wording pass (0.1.19): without a conversion in the plan, neither line names one.
#[test]
fn a_limit_below_the_need_without_a_conversion_names_none() {
    let mut v = serde_json::json!({"route": "safe_permission", "available": true,
        "already_approved_by": "setup_permission", "plain": {}, "next": "call enable now"});
    hold_for_hourly_limit(&mut v, i64::MAX, 1, 2, false);
    assert_eq!(
        v["plain"]["hourly_limit"],
        "Your agent's limit of 1 action an hour is too low for this top-up, which needs 2. Protection is off."
    );
    assert_eq!(
        v["next"],
        "The Safe top-up needs 2 actions in one hour, more than the agent's hourly limit allows. Show the owner the plan's plain figures. It can go through when the hourly limit allows 2 actions."
    );
}
