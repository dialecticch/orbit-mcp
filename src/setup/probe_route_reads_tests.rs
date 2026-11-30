//! A setup report's module route reads (`getFeedRoute`,
//! `getFeedStaleThreshold`) go out as one Multicall3 batch at one block, and
//! the same value is never read twice in one report. The checks it renders
//! are the same as the one-by-one reads give.
use super::*;
use crate::onboard::rpc_stub_tests_support::{self as rpc, Stub};
use alloy::{
    primitives::{Address, U256, address},
    sol_types::{SolCall as _, SolValue as _},
};

const T1: Address = address!("0x833589fcd6edb6e08f4c7c32d4f71b54bda02913");
const T2: Address = address!("0x4200000000000000000000000000000000000006");
const T3: Address = address!("0x2ae3f1ec7f1f5012cfeab0185bfc7aa3cf0dec22");
/// No route answer is served for this token: its read fails.
const T4: Address = address!("0x0000000000000000000000000000000000000ab4");
const FED: Address = address!("0x0000000000000000000000000000000000000fed");
const FED2: Address = address!("0x0000000000000000000000000000000000000fe2");
/// What the module routes T3 through (the declaration says FED2).
const OTHER: Address = address!("0x00000000000000000000000000000000000000ee");

fn route_req(package_id: &str, desc: &str, token: Address, legs: &[(Address, u64)]) -> Requirement {
    let leg = |i: usize| legs.get(i).copied().unwrap_or((Address::ZERO, 0));
    let r: crate::packages::RuntimeRequirement = serde_json::from_value(serde_json::json!({
        "type": "feed_route", "who": "safe_owner",
        "check": { "fn": "isFeedRouteRegistered(address)", "args": [format!("{token:?}")], "expect": "true" },
        "set": { "fn": "setFeedRoute(address,address,uint256,address,uint256)",
                 "args": [format!("{token:?}"),
                          format!("{:?}", leg(0).0), leg(0).1.to_string(),
                          format!("{:?}", leg(1).0), leg(1).1.to_string()] },
        "description": desc,
    }))
    .unwrap();
    Requirement::Declared {
        package_id: package_id.into(),
        index: 0,
        lane: None,
        suspect_vault_share: false,
        req: r,
    }
}

fn reqs() -> Vec<Requirement> {
    vec![
        // T1 declared by two packages (different descriptions, so not one
        // shared probe): the module is asked about T1 once.
        route_req("dialectic/usd-yield", "USDC route", T1, &[(FED, 3600)]),
        route_req("dialectic/starter-kit", "USDC price", T1, &[(FED, 3600)]),
        route_req(
            "dialectic/usd-yield",
            "WETH route",
            T2,
            &[(FED, 3600), (FED2, 86400)],
        ),
        route_req("dialectic/usd-yield", "cbBTC route", T3, &[(FED2, 86400)]),
        route_req("dialectic/usd-yield", "unknown route", T4, &[(FED, 3600)]),
    ]
}

fn stub(no_multicall: bool) -> Stub {
    use crate::chain::module::IOracleRegistry as O;
    let s = rpc::state(1_000, 0x11);
    {
        let mut st = s.lock().unwrap();
        st.no_multicall = no_multicall;
        let module = settings_for("http://unused").machines["demo"].module;
        let mut answer = |data: Vec<u8>, ret: Vec<u8>| {
            st.calls.insert((module, data), ret);
        };
        for (token, f1, f2) in [
            (T1, FED, Address::ZERO),
            (T2, FED, FED2),
            (T3, OTHER, Address::ZERO),
        ] {
            answer(
                O::getFeedRouteCall { token }.abi_encode(),
                (f1, f2).abi_encode_params(),
            );
        }
        for (feed, s) in [(FED, 3600u64), (FED2, 86400), (OTHER, 60)] {
            answer(
                O::getFeedStaleThresholdCall { feed }.abi_encode(),
                U256::from(s).abi_encode(),
            );
        }
    }
    s
}

fn settings_for(url: &str) -> Settings {
    let mut s = crate::setup::requirements::tests_support::demo_settings(false);
    s.rpc_urls.insert("base".into(), url.into());
    s
}

async fn report(no_multicall: bool) -> (serde_json::Value, Stub) {
    let stub = stub(no_multicall);
    let url = rpc::serve(stub.clone()).await;
    let s = settings_for(&url);
    let cfg = s.machines["demo"].clone();
    let lib = crate::instructions::InstructionLibrary::empty("none");
    let providers = crate::chain::Providers::from_settings(&s).await.unwrap();
    stub.lock().unwrap().requests = 0;
    stub.lock().unwrap().call_log.clear();
    let checks = run_checks(&providers, &s, "demo", &cfg, &lib, &reqs()).await;
    (serde_json::to_value(&checks).unwrap(), stub)
}

fn asked(stub: &Stub, selector: [u8; 4]) -> usize {
    stub.lock()
        .unwrap()
        .call_log
        .iter()
        .filter(|(_, d)| d.len() >= 4 && d[..4] == selector)
        .count()
}

#[tokio::test]
async fn route_reads_are_one_batch_and_render_the_same_checks() {
    use crate::chain::module::IOracleRegistry as O;
    let (batched, stub) = report(false).await;
    let (one_by_one, _) = report(true).await;
    assert_eq!(
        batched, one_by_one,
        "the batched reads render exactly the checks the one-by-one reads do"
    );
    // One batch (routes + declared tolerances), one batch for the tolerance of an
    // aggregator only the module names, and T4's failed route asked again on
    // its own so its finding keeps the node's own words.
    let requests = stub.lock().unwrap().requests;
    assert!(requests <= 3, "route reads cost {requests} requests");
    // The same value is never asked twice in one report.
    assert_eq!(asked(&stub, O::getFeedRouteCall::SELECTOR), 4 + 1);
    assert_eq!(asked(&stub, O::getFeedStaleThresholdCall::SELECTOR), 3);
    // And the verdicts are the expected ones.
    let status: Vec<&str> = batched
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["status"].as_str().unwrap())
        .collect();
    assert_eq!(
        status,
        ["ok", "ok", "ok", "missing", "unverified"],
        "{batched:#}"
    );
}

#[tokio::test]
async fn without_multicall_each_route_is_still_read_once() {
    use crate::chain::module::IOracleRegistry as O;
    let (_, stub) = report(true).await;
    assert_eq!(asked(&stub, O::getFeedRouteCall::SELECTOR), 4);
    assert_eq!(asked(&stub, O::getFeedStaleThresholdCall::SELECTOR), 3);
}
