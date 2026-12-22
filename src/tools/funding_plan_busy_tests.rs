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
        &f.ctx, &route, "optimism", operator, None, need,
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
