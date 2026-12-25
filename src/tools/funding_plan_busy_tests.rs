//! Carrying out an approved plan while Relay answers only five price requests a minute.
use super::*;
use crate::gas_route::relay_pace::tests::{asked, pass, plan, setup};
use crate::onboard::funding_plan as fp;

const TWO: [&str; 2] = ["mainnet", "optimism"];

fn route_line(chain: &str, operator: Address) -> Line {
    Line {
        id: format!("gas_route:{chain}"),
        kind: Kind::GasRoute,
        chain: chain.into(),
        chain_id: crate::chain::chain_id_for(chain).unwrap(),
        from_chain: BASE.into(),
        recipient: Some(operator),
        endpoint: None,
        safe_address: Some(Address::repeat_byte(8)),
        amount_cap: U256::MAX,
        deliver_cap: Some(U256::MAX),
        fee_cap: U256::MAX,
        reserve_kept: U256::ZERO,
        gas_ceiling: None,
        relay_fee_cap: None,
        top_up: None,
    }
}

/// The plan is priced (2 requests) and approved at once, so carrying it out (2 more per network)
/// meets the limit at the second network's send. That network waits with a plain reason and
/// nothing signed; the next run, a minute later, sends it once and never repeats the first.
#[tokio::test]
async fn a_send_refused_for_now_waits_and_the_next_run_finishes_it() {
    let (f, relay) = setup(true).await;
    f.count_base_sends_in_the_nonce();
    f.mine_base_sends();
    let svc = &f.service;
    let operator = f.ctx.operator.unwrap();
    // Base is set up, and the route is the signed one.
    {
        let mut s = svc.inner.settings.write().unwrap();
        s.machines.get_mut("demo").unwrap().chain = BASE.into();
        s.rpc_urls.extend(f.ctx.settings.rpc_urls.clone());
        s.packages.catalog_url = Some(format!("{}/catalog", f.routes.api_base));
    }
    *svc.pipeline_handle().write().unwrap() = f.ctx.clone();
    svc.serve_catalog_route(f.routes.clone());
    assert!(svc.first_setup_complete_for_chain(BASE), "Base is set up");

    assert_eq!(plan(&f, &TWO).await, Ok(()));
    assert_eq!(asked(&relay), 2);
    let token = alloy::primitives::hex::encode([0x5e; 32]);
    std::fs::write(&svc.settings().owner.token_file, &token).unwrap();
    let key = crate::owner::derive_funding_plan_key(token.as_bytes()).to_vec();
    let state = svc.settings().state_dir();
    let lines = TWO.iter().map(|c| route_line(c, operator)).collect();
    let mut record = Record::new(fp::Terms::new(operator, lines, now())).unwrap();
    let digest = record.digest;
    record.approve(digest, now(), &key).unwrap();
    fp::replace(&state, &key, &record, |_| Ok(())).unwrap();

    let out = svc.funding_plan_run().await.unwrap();
    assert_eq!(out["steps"][0]["state"], "sent", "{out}");
    assert_eq!(out["steps"][1]["state"], "waiting", "{out}");
    assert_eq!(
        out["steps"][1]["why"],
        crate::gas_route::relay::BUSY,
        "{out}"
    );
    assert_eq!(out["status"], "active", "{out}");
    assert_eq!(asked(&relay), 6, "the sixth was refused");
    assert_eq!(f.base_send_count(), 1);

    // Until then nobody is asked for money, on any surface the agent or the owner reads.
    let route = crate::tools::gas_route_tools::GasRoute::Catalog(f.routes.clone());
    let need = Some(U256::from(10u128.pow(16)));
    let mut offer = crate::tools::operator_funding::route_offer(
        &f.ctx, &route, "optimism", operator, None, need, None,
    )
    .await;
    assert_eq!(offer["reason"], "route_price_pending", "{offer}");
    svc.note_plan_on_offer("optimism", &mut offer);
    let mut status = json!({
        "current": "deploy",
        "operator_funding": {"address": operator, "balance_wei": "0", "added_network": true,
            "known_shortfall_wei": "10000000000000000", "gas_route_offer": offer},
        "quick_setup": {"optimism": {"next": {"kind": "needs_person", "state": "operator_ready"}}},
    });
    crate::onboard::funding::align_chat_next(&mut status, "optimism");
    let next = status["next"].as_str().unwrap();
    assert!(
        next.contains("`run_funding_plan` again in a minute"),
        "{next}"
    );
    assert!(
        next.contains("ask nobody to approve or send anything"),
        "{next}"
    );
    assert_eq!(
        status["quick_setup"]["optimism"]["next"]["next_action"],
        next
    );
    assert!(status["tell_the_user"].is_null(), "{status}");
    let said = status.to_string().to_lowercase();
    for ask in ["please send", "send it themselves", "add gas", "you: "] {
        assert!(!said.contains(ask), "{ask}: {said}");
    }

    pass(&f, 60);
    let out = svc.funding_plan_run().await.unwrap();
    assert_eq!(out["steps"].as_array().unwrap().len(), 1, "{out}");
    assert_eq!(out["steps"][0]["id"], "gas_route:optimism", "{out}");
    assert_eq!(out["steps"][0]["state"], "sent", "{out}");
    assert_eq!(out["status"], "complete", "{out}");
    assert_eq!(asked(&relay), 8);
    assert_eq!(f.base_send_count(), 2);

    svc.funding_plan_run().await.unwrap();
    assert_eq!(f.base_send_count(), 2, "nothing is sent twice");
}

/// An approved plan for `lines`, on a Base that is set up.
async fn approved(f: &crate::gas_route::tests::Fixture, lines: Vec<Line>) -> B256 {
    let svc = &f.service;
    {
        let mut s = svc.inner.settings.write().unwrap();
        s.machines.get_mut("demo").unwrap().chain = BASE.into();
        s.rpc_urls.extend(f.ctx.settings.rpc_urls.clone());
        s.packages.catalog_url = Some(format!("{}/catalog", f.routes.api_base));
    }
    *svc.pipeline_handle().write().unwrap() = f.ctx.clone();
    svc.serve_catalog_route(f.routes.clone());
    let token = alloy::primitives::hex::encode([0x5e; 32]);
    std::fs::write(&svc.settings().owner.token_file, &token).unwrap();
    let key = crate::owner::derive_funding_plan_key(token.as_bytes()).to_vec();
    let mut record = Record::new(fp::Terms::new(f.ctx.operator.unwrap(), lines, now())).unwrap();
    let digest = record.digest;
    record.approve(digest, now(), &key).unwrap();
    fp::replace(&svc.settings().state_dir(), &key, &record, |_| Ok(())).unwrap();
    digest
}

/// Relay's price is above the plan on three networks: the plan stays approved, one request goes
/// out after 1, 2 and 5 minutes, runs in between ask nothing, and once the price fits again every
/// network gets its gas under the same approval.
#[tokio::test]
async fn a_price_above_the_plan_waits_and_goes_on_without_a_new_approval() {
    use crate::gas_route::relay_pace::tests::set_value;
    let (f, relay) = setup(false).await;
    f.count_base_sends_in_the_nonce();
    f.mine_base_sends();
    let fits = U256::from(10u128.pow(15));
    let lines = ["mainnet", "optimism", "robinhood"]
        .map(|c| Line {
            amount_cap: fits * U256::from(2u8),
            ..route_line(c, f.ctx.operator.unwrap())
        })
        .to_vec();
    let digest = approved(&f, lines).await;
    set_value(&relay, fits * U256::from(3u8));

    for (n, minutes) in [1, 2, 5, 5].into_iter().enumerate() {
        let out = f.service.funding_plan_run().await.unwrap();
        assert_eq!(asked(&relay), n + 1, "{out}");
        assert_eq!(out["status"], "active", "{out}");
        for step in out["steps"].as_array().unwrap() {
            assert_eq!(step["state"], "waiting", "{out}");
            assert_eq!(step["waits_for"], "lower_fees", "{out}");
            assert!(
                step["why"].as_str().unwrap().contains("Next check at"),
                "{out}"
            );
        }
        let wait = &out["waiting_for_lower_fees"];
        assert_eq!(wait["valid_until"], out["expires_at"], "{out}");
        assert_eq!(wait["chains"].as_array().unwrap().len(), 3, "{out}");
        assert_eq!(out["note"], wait["sentence"], "the page shows it too");
        super::super::plan_fee_wait::pass(digest, minutes * 60 - 5);
        f.service.funding_plan_run().await.unwrap();
        assert_eq!(asked(&relay), n + 1, "too early: nothing is asked");
        super::super::plan_fee_wait::pass(digest, 5);
    }
    // The page asks for a fresh plan just by being opened: the approved one is kept.
    let read = f
        .service
        .funding_plan_read(GetFundingPlanArgs {
            refresh: Some(true),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(read["digest"], json!(digest), "{read}");
    assert!(read["waiting_for_lower_fees"].is_object(), "{read}");
    assert_eq!(f.base_send_count(), 0);

    set_value(&relay, fits);
    let out = f.service.funding_plan_run().await.unwrap();
    assert_eq!(out["status"], "complete", "{out}");
    assert_eq!(out["digest"], json!(digest), "the same approval");
    assert!(out["waiting_for_lower_fees"].is_null(), "{out}");
    assert_eq!(f.base_send_count(), 3);
}

/// What has to arrive is above the line: known without Relay, so it isn't asked.
#[tokio::test]
async fn a_need_above_the_plan_waits_without_asking_relay() {
    let (f, relay) = setup(false).await;
    let line = Line {
        deliver_cap: Some(U256::from(1u8)),
        ..route_line("optimism", f.ctx.operator.unwrap())
    };
    approved(&f, vec![line]).await;
    let out = f.service.funding_plan_run().await.unwrap();
    assert_eq!(out["steps"][0]["waits_for"], "lower_fees", "{out}");
    assert!(out["steps"][0]["next_check_at"].is_null(), "{out}");
    assert_eq!(out["status"], "active", "{out}");
    assert_eq!((asked(&relay), f.base_send_count()), (0, 0));
}

/// Another receiving wallet ends the plan, also while the price is above it.
#[tokio::test]
async fn another_wallet_ends_the_plan_also_while_costs_are_high() {
    let (f, relay) = setup(false).await;
    crate::gas_route::relay_pace::tests::set_value(&relay, U256::from(10u128.pow(16)));
    let line = Line {
        amount_cap: U256::from(1u8),
        ..route_line("optimism", Address::repeat_byte(0x99))
    };
    approved(&f, vec![line]).await;
    let out = f.service.funding_plan_run().await.unwrap();
    assert_eq!(out["status"], "stopped", "{out}");
    assert_eq!(out["stopped"], fp::STOPPED_CHANGED, "{out}");
    assert_eq!((asked(&relay), f.base_send_count()), (0, 0));
}

/// Only the plan that waits for lower costs may be replaced while approved, and only on request.
#[test]
fn a_waiting_plan_is_replaced_only_when_asked() {
    let me = Address::repeat_byte(7);
    let mut r = Record::new(fp::Terms::new(me, vec![route_line("optimism", me)], now())).unwrap();
    r.approve(r.digest, now(), &[1; 32]).unwrap();
    let ask = |digest: Option<B256>| GetFundingPlanArgs {
        refresh: Some(true),
        replace_waiting: digest.map(|d| d.to_string()),
        ..Default::default()
    };
    assert!(
        !replaces_waiting(&r, &ask(Some(r.digest))),
        "it isn't waiting"
    );
    super::super::plan_fee_wait::note_run(r.digest, vec![("optimism".into(), true)]);
    assert!(replaces_waiting(&r, &ask(Some(r.digest))));
    assert!(
        !replaces_waiting(&r, &ask(Some(B256::ZERO))),
        "another plan"
    );
    assert!(
        !replaces_waiting(&r, &ask(None)),
        "a refresh alone keeps it"
    );
    assert!(may_replace(Some(&r), &[], None, now()).is_err());
    assert!(may_replace(Some(&r), &[], Some(B256::ZERO), now()).is_err());
    assert!(may_replace(Some(&r), &[], Some(r.digest), now()).is_ok());
}

/// While the plan waited, the person sent the gas by hand: the step ends as not needed, Relay
/// isn't asked and nothing goes out, although the price fits again.
#[tokio::test]
async fn a_wallet_filled_by_hand_while_the_plan_waited_gets_nothing_more() {
    use crate::gas_route::relay_pace::tests::{fill, set_value};
    let (f, relay) = setup(false).await;
    f.count_base_sends_in_the_nonce();
    f.mine_base_sends();
    let fits = U256::from(10u128.pow(15));
    let line = Line {
        amount_cap: fits * U256::from(2u8),
        ..route_line("optimism", f.ctx.operator.unwrap())
    };
    let digest = approved(&f, vec![line]).await;
    set_value(&relay, fits * U256::from(3u8));
    let out = f.service.funding_plan_run().await.unwrap();
    assert_eq!(out["steps"][0]["waits_for"], "lower_fees", "{out}");

    fill(&relay, U256::from(10u128.pow(18)));
    set_value(&relay, fits);
    super::super::plan_fee_wait::pass(digest, 60);
    let out = f.service.funding_plan_run().await.unwrap();
    assert_eq!(out["steps"][0]["state"], "not_needed", "{out}");
    assert_eq!(out["status"], "complete", "{out}");
    assert_eq!((asked(&relay), f.base_send_count()), (1, 0));
    f.service.funding_plan_run().await.unwrap();
    assert_eq!(f.base_send_count(), 0);
}

/// The saved plan as it would be `seconds` after it was made, with its steps as they are.
fn aged(f: &crate::gas_route::tests::Fixture, seconds: i64) -> Record {
    let state = f.service.settings().state_dir();
    let key = f.service.funding_plan_key().unwrap();
    let old = fp::load(&state, &key).unwrap().unwrap();
    let made = now() - seconds;
    let terms = fp::Terms::new(old.terms.operator, old.terms.lines.clone(), made);
    let mut record = Record::new(terms).unwrap();
    record.approve(record.digest, made, &key).unwrap();
    record.states = old.states;
    fp::replace(&state, &key, &record, |_| Ok(())).unwrap();
    record
}

/// One network got its gas, the other waits for lower costs. After 61 minutes the plan goes on
/// with the open step only; after 25 hours it sends nothing, and a new plan carries nothing over.
#[tokio::test]
async fn a_wait_of_an_hour_goes_on_and_one_past_the_end_sends_nothing() {
    use crate::gas_route::relay_pace::tests::set_value;
    let fits = U256::from(10u128.pow(15));
    for (seconds, goes_on) in [(61 * 60, true), (25 * 60 * 60, false)] {
        let (f, relay) = setup(false).await;
        f.count_base_sends_in_the_nonce();
        f.mine_base_sends();
        let line = |chain, times: u8| Line {
            amount_cap: fits * U256::from(times),
            ..route_line(chain, f.ctx.operator.unwrap())
        };
        approved(&f, vec![line("mainnet", 4), line("optimism", 2)]).await;
        set_value(&relay, fits * U256::from(3u8));
        let out = f.service.funding_plan_run().await.unwrap();
        assert_eq!(out["steps"][0]["state"], "sent", "{out}");
        assert_eq!(out["steps"][1]["waits_for"], "lower_fees", "{out}");
        assert_eq!(f.base_send_count(), 1);

        let record = aged(&f, seconds);
        set_value(&relay, fits);
        let out = f.service.funding_plan_run().await.unwrap();
        if goes_on {
            let steps = out["steps"].as_array().unwrap();
            assert_eq!(steps.len(), 1, "the finished step isn't taken again: {out}");
            assert_eq!(steps[0]["id"], "gas_route:optimism", "{out}");
            assert_eq!(out["status"], "complete", "{out}");
            assert_eq!(f.base_send_count(), 2);
        } else {
            assert_eq!(out["status"], "expired", "{out}");
            assert_eq!(out["refused"], fp::EXPIRED, "{out}");
            assert!(out["waiting_for_lower_fees"].is_null(), "{out}");
            assert_eq!(f.base_send_count(), 1);
            assert!(open_attempts(&record).is_empty(), "nothing to carry over");
        }
    }
}

/// Ending an approval for a new plan leaves both digests in the audit log.
#[tokio::test]
async fn a_replaced_waiting_plan_is_in_the_audit_log() {
    let (f, _relay) = setup(false).await;
    let (ended, new) = (B256::repeat_byte(0xe1), B256::repeat_byte(0xe2));
    f.service.note_plan_replaced(ended, new);
    let log = std::fs::read_to_string(&f.service.settings().mcp.audit_log).unwrap();
    let line = log
        .lines()
        .find(|l| l.contains("replace_waiting_funding_plan"))
        .unwrap();
    assert!(
        line.contains(&ended.to_string()) && line.contains(&new.to_string()),
        "{line}"
    );
}
