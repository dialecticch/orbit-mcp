//! The confirmation sites, against chains that do not answer instantly.
//!
//! The agent sends neither the module creation nor a handover, so the sites are
//! the Safe deployment and the proposer registration.
//!
//! Every other e2e lane runs against an anvil that mines on demand, so a read
//! taken right after a broadcast always sees the result. On a real chain a
//! successful deploy is not readable at the next instant. This harness is slow
//! on purpose: anvil with interval mining for the broadcast sites, and a
//! tx-service stub that lists a delegate only after several polls.
//!
//! No fork: the canonical Safe 1.4.1 contracts are planted with
//! `anvil_setCode` from a committed fixture, so this needs no network. That
//! works because the factory and MultiSend hold no configuration, and the
//! singleton and fallback handler are only reached by delegatecall from a proxy
//! whose storage is real.
//!
//! `ModuleDeployed` is not here: the module factory and its registry are
//! ERC-1967 proxies with namespaced storage, and `anvil_setCode` copies code
//! only. That site is covered by the fork harness.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use alloy::network::EthereumWallet;
use alloy::primitives::{Address, U256};
use alloy::providers::{Provider, ProviderBuilder};
use alloy::signers::local::PrivateKeySigner;

use orbit_mcp::chain::provider::RootProvider;
use orbit_mcp::onboard::deploy;
use orbit_mcp::onboard::executor::{perform_proposer_registration, perform_safe_deployment};
use orbit_mcp::onboard::quick_setup::Receipt;

alloy::sol! {
    #[sol(rpc)]
    #[allow(missing_docs)]
    interface IProxyFactoryRead {
        function proxyCreationCode() external pure returns (bytes);
    }
}

/// Runtime code for the canonical Safe deployments, captured from Base.
const PLANTED: &str = include_str!("../fixtures/planted-chain/base-safe-runtime-code.json");

/// A chain with a block time, so a broadcast is not readable at the next
/// instant.
fn slow_anvil() -> alloy::node_bindings::AnvilInstance {
    alloy::node_bindings::Anvil::new()
        .chain_id(8453)
        .block_time(2)
        .try_spawn()
        .expect("anvil spawn (foundry installed?)")
}

/// Plant the Safe contracts, then read them back, so the fixture cannot
/// quietly become empty.
async fn plant_the_safe_contracts(provider: &RootProvider) {
    let spec: serde_json::Value =
        serde_json::from_str(PLANTED).expect("the planted-chain fixture is JSON");
    let contracts = spec["contracts"]
        .as_object()
        .expect("the fixture lists contracts");
    assert!(!contracts.is_empty(), "the fixture would plant nothing");

    for (name, c) in contracts {
        let address = c["address"].as_str().expect("an address");
        let code = c["code"].as_str().expect("runtime code");
        provider
            .raw_request::<_, ()>("anvil_setCode".into(), (address, code))
            .await
            .unwrap_or_else(|e| panic!("anvil_setCode for {name}: {e}"));
    }
    for (name, c) in contracts {
        let address: Address = c["address"].as_str().unwrap().parse().expect("an address");
        let expected = c["bytes"].as_u64().expect("a byte count") as usize;
        let on_chain = provider.get_code_at(address).await.expect("code read");
        assert_eq!(
            on_chain.len(),
            expected,
            "{name} is not on the planted chain — everything below would be measuring an empty \
             address rather than the executor"
        );
    }
}

/// This no-fork fixture mocks only the module factory permission getter.
/// It cannot deploy a module; every other selector reverts.
async fn plant_module_permission(provider: &RootProvider, enabled: bool) {
    use alloy::sol_types::SolCall;
    use orbit_mcp::chain::module_factory::{IModuleFactory, measured_factory_for_chain};
    let factory = measured_factory_for_chain(8453).unwrap();
    let selector = alloy::hex::encode(IModuleFactory::freeDeploymentCall::SELECTOR);
    let code = format!(
        "0x60003560e01c63{selector}14601357600080fd5b60{:02x}60005260206000f3",
        u8::from(enabled)
    );
    provider
        .raw_request::<_, ()>("anvil_setCode".into(), (factory, code))
        .await
        .expect("plant explicit permission fixture");
    assert_eq!(
        IModuleFactory::new(factory, provider)
            .freeDeployment()
            .call()
            .await
            .unwrap(),
        enabled
    );
}

/// The harness proving it is measuring something: if this chain answers in the
/// same instant as the send, the file cannot tell a confirmation wait from no
/// wait at all.
async fn assert_the_chain_does_not_answer_instantly(signed: &RootProvider, from: Address) {
    let tx = alloy::rpc::types::TransactionRequest::default()
        .from(from)
        .to(Address::ZERO)
        .value(U256::from(1u64));
    let pending = signed.send_transaction(tx).await.expect("send");
    let hash = *pending.tx_hash();
    let immediately = signed
        .get_transaction_receipt(hash)
        .await
        .expect("the receipt read itself must succeed");
    assert!(
        immediately.is_none(),
        "THIS HARNESS CANNOT FAIL: the receipt was readable in the same instant as the send, so \
         the chain is mining on demand and no site below is being tested for a wait"
    );
    pending
        .get_receipt()
        .await
        .expect("the control tx must mine");
}

/// Let the chain settle, whatever the step under test returned, so each site
/// is judged on its own result.
async fn settle(provider: &RootProvider) {
    let start = provider.get_block_number().await.expect("block number");
    for _ in 0..60 {
        tokio::time::sleep(Duration::from_millis(500)).await;
        if provider.get_block_number().await.unwrap_or(start) >= start + 2 {
            return;
        }
    }
    panic!("the chain stopped producing blocks, so nothing below is a fair test");
}

/// Where the Safe will be, derived here rather than taken from the step under
/// test.
async fn predicted_safe(reader: &RootProvider, seed: &deploy::SafeSeed) -> Address {
    let creation_code = IProxyFactoryRead::new(deploy::SAFE_PROXY_FACTORY, reader)
        .proxyCreationCode()
        .call()
        .await
        .expect("proxyCreationCode() from the planted factory");
    seed.predict_pinned(&creation_code)
        .expect("the planted factory is the pinned one")
}

fn providers(endpoint: &str, key: PrivateKeySigner) -> (RootProvider, RootProvider) {
    let url: alloy::transports::http::reqwest::Url = endpoint.parse().expect("endpoint");
    let reader = ProviderBuilder::new().connect_http(url.clone()).erased();
    let signed = ProviderBuilder::new()
        .with_simple_nonce_management()
        .wallet(EthereumWallet::from(key))
        .connect_http(url)
        .erased();
    (reader, signed)
}

async fn funded_operator(signed: &RootProvider, operator: Address) {
    signed
        .raw_request::<_, ()>(
            "anvil_setBalance".into(),
            (operator, U256::from(10u64).pow(U256::from(20u64))),
        )
        .await
        .expect("fund the operator");
}

fn report(results: &[(&str, Result<Receipt, String>)]) {
    for (site, outcome) in results {
        match outcome {
            Ok(_) => println!("SITE {site}: CONFIRMED"),
            Err(why) => println!("SITE {site}: REFUSED — {why}"),
        }
    }
    let refused: Vec<&str> = results
        .iter()
        .filter(|(_, r)| r.is_err())
        .map(|(s, _)| *s)
        .collect();
    assert!(
        refused.is_empty(),
        "these sites did not confirm on a chain with a block time: {refused:?}"
    );
}

/// Sites 1 and 3: broadcast, then read. The failure mechanism is block time.
#[tokio::test]
#[ignore = "spawns a local anvil"]
async fn the_broadcast_sites_confirm_on_a_chain_that_does_not_mine_instantly() {
    // This chain carries Makina's factory only, so the test names that route.
    orbit_mcp::chain::module_factory::install_module_sources(
        orbit_mcp::chain::module_factory::ModuleSources {
            global: orbit_mcp::chain::module_factory::ModuleSourceSetting::Makina,
            per_chain: Default::default(),
        },
    );
    let anvil = slow_anvil();
    let key = PrivateKeySigner::random();
    let operator = key.address();
    let signers: Vec<Address> = (0..2)
        .map(|_| PrivateKeySigner::random().address())
        .collect();
    let (reader, signed) = providers(&anvil.endpoint(), key);

    funded_operator(&signed, operator).await;
    plant_the_safe_contracts(&signed).await;
    plant_module_permission(&signed, true).await;
    assert_the_chain_does_not_answer_instantly(&signed, operator).await;

    // Created owned by the owner's wallets.
    let seed = deploy::SafeSeed::new(signers.clone(), 2, operator).expect("a valid owner set");
    let safe = predicted_safe(&reader, &seed).await;
    let mut results: Vec<(&str, Result<Receipt, String>)> = Vec::new();
    plant_module_permission(&signed, false).await;
    let refused = perform_safe_deployment(&signed, &reader, "base", &seed, &[])
        .await
        .unwrap_err();
    assert!(
        refused
            .message
            .contains("permissionless module deployment is disabled"),
        "{refused}"
    );
    assert!(reader.get_code_at(safe).await.unwrap().is_empty());
    plant_module_permission(&signed, true).await;

    results.push((
        "safe_deployed",
        perform_safe_deployment(&signed, &reader, "base", &seed, &[])
            .await
            .map_err(|e| e.message),
    ));
    settle(&reader).await;
    assert!(
        !signed
            .get_code_at(safe)
            .await
            .expect("code read")
            .is_empty(),
        "the Safe never appeared"
    );

    report(&results);
}

/// A Safe Queue Service that accepts a registration and lists it only later
/// (indexer lag), with no transaction involved.
///
/// `list_after` is the number of the GET that first returns the delegate;
/// `usize::MAX` is a service that never lists it.
fn stub_tx_service(list_after: usize) -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let gets = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&gets);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut sock) = stream else { continue };
            let mut buf = [0u8; 8192];
            let n = sock.read(&mut buf).unwrap_or(0);
            let text = String::from_utf8_lossy(&buf[..n]).to_string();
            let is_post = text.starts_with("POST");
            let (status, body) = if is_post {
                (201, "{}".to_string())
            } else if counter.fetch_add(1, Ordering::SeqCst) + 1 >= list_after {
                (
                    200,
                    r#"{"count":1,"results":[{"delegate":"0x0","delegator":"0x0","label":"Orbit operator"}]}"#
                        .to_string(),
                )
            } else {
                (200, r#"{"count":0,"results":[]}"#.to_string())
            };
            let _ = sock.write_all(
                format!(
                    "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            );
        }
    });
    (endpoint, gets)
}

/// Site 4: write, then list. The failure mechanism is indexer lag.
///
/// Both arms are one test because they set process-global variables the code
/// under test reads, and parallel test threads would race them.
#[tokio::test]
#[ignore = "spawns a local anvil"]
async fn the_proposer_registration_waits_for_the_service_and_the_wait_is_bounded() {
    let anvil = slow_anvil();
    let key = PrivateKeySigner::random();
    let operator = key.address();
    let (reader, signed) = providers(&anvil.endpoint(), key.clone());

    funded_operator(&signed, operator).await;
    plant_the_safe_contracts(&signed).await;
    plant_module_permission(&signed, true).await;

    // The Safe is a precondition here, so its address is derived rather than
    // taken from a step that may have refused to say.
    // FIXTURE: registration is the operator's only when it owns the Safe; the
    // site is pinned on an agent-owned fixture Safe.
    let safe = crate::agent_owned_safe_fixture(&signed, &reader, operator).await;
    settle(&reader).await;
    assert!(
        !signed
            .get_code_at(safe)
            .await
            .expect("code read")
            .is_empty(),
        "no Safe at {safe}, so nothing below would be exercising the delegate registration"
    );

    let http = reqwest::Client::new();
    let keys = tempfile::tempdir().expect("tempdir");

    // ARM 1 — the service lists it on the third ask (the first ask is the
    // check for a delegate already there).
    let (endpoint, gets) = stub_tx_service(3);
    unsafe {
        std::env::set_var("ORBIT_TX_SERVICE_URL", &endpoint);
        std::env::set_var("ORBIT_DELEGATE_WAIT_S", "20");
    }
    let listed = perform_proposer_registration(
        &signed,
        &http,
        keys.path(),
        "base",
        8453,
        operator,
        safe,
        &key,
        1_786_987_777,
    )
    .await;
    let asks = gets.load(Ordering::SeqCst);
    println!("SITE proposer_set (lists on the 3rd ask): {listed:?} after {asks} asks");
    assert!(
        listed.is_ok(),
        "a delegate the service lists a few seconds later must be CONFIRMED: {listed:?}"
    );
    assert!(
        asks >= 3,
        "the registration must have POLLED the list; it asked {asks} time(s)"
    );

    // ARM 2 — the service never lists it, and the wait must still END.
    let (never, _) = stub_tx_service(usize::MAX);
    unsafe {
        std::env::set_var("ORBIT_TX_SERVICE_URL", &never);
        std::env::set_var("ORBIT_DELEGATE_WAIT_S", "5");
    }
    let started = Instant::now();
    let refused = perform_proposer_registration(
        &signed,
        &http,
        keys.path(),
        "base",
        8453,
        operator,
        safe,
        &key,
        1_786_987_777,
    )
    .await;
    let elapsed = started.elapsed();
    unsafe {
        std::env::remove_var("ORBIT_TX_SERVICE_URL");
        std::env::remove_var("ORBIT_DELEGATE_WAIT_S");
    }

    let failure = refused.expect_err("a delegate that is never listed cannot be confirmed");
    // Accepted but never listed is a wait, by kind.
    assert_eq!(failure.kind, orbit_mcp::onboard::runner::StopKind::Wait);
    let why = failure.message;
    println!("SITE proposer_set (never listed): REFUSED after {elapsed:?} — {why}");
    assert!(why.contains("WAIT"), "{why}");
    assert!(
        elapsed < Duration::from_secs(60),
        "indexer lag with no ceiling is a hang in a corridor a user is sitting in front of; this \
         took {elapsed:?}"
    );
}
