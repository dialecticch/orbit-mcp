//! An install upgraded from an older release adds a network.
//!
//! Older installs created the Safe owned by the agent's key and handed it over,
//! so every network they set up has its Safe at one address
//! (`legacy_operator_safe`), and its package access is issued for that address.
//! New installs create the Safe owned by the owner's wallets, at another
//! address. An upgraded install adding Ethereum must get its Safe at the
//! address it already has: the address the plan names, the one shown for money,
//! and the one deployed to are all that one, and nothing is shown for money
//! before the Safe there exists and is the owner's.

use alloy::network::EthereumWallet;
use alloy::primitives::{Address, U256};
use alloy::providers::{Provider, ProviderBuilder};
use alloy::signers::local::PrivateKeySigner;

use orbit_mcp::onboard::deploy::{self, SafeSeed};
use orbit_mcp::onboard::driver::{NextAction, next_action};
use orbit_mcp::onboard::evidence::gather;
use orbit_mcp::onboard::executor::{EARLIER_RELEASE_DETAIL, perform_safe_deployment};
use orbit_mcp::onboard::predicted_safe;
use orbit_mcp::onboard::quick_setup::{
    ChainSays, QuickSetupInputs, QuickSetupState, Receipt, SkipDecision, StepVerdict, Store,
    chain_says, proxy_creation_code, recorded_seed,
};

alloy::sol! {
    #[sol(rpc)]
    interface IUpgradedFactory {
        function createProxyWithNonce(address singleton, bytes initializer, uint256 saltNonce)
            external returns (address);
    }
    #[sol(rpc)]
    interface IUpgradedSafe {
        function getOwners() external view returns (address[]);
        function getThreshold() external view returns (uint256);
    }
}

fn receipt(state: QuickSetupState, chain: &str) -> Receipt {
    Receipt {
        state,
        chain: chain.into(),
        predicted: None,
        actual: None,
        detail: Default::default(),
        expected_owners: None,
        inputs: None,
    }
}

/// What an older install that finished Base leaves in its store, plus the
/// first two steps of adding Ethereum.
fn upgraded_store(dir: &std::path::Path, base_safe: Address, signers: &[Address]) -> Store {
    let tmp = std::env::temp_dir().canonicalize().unwrap();
    assert!(
        dir.canonicalize().unwrap().starts_with(&tmp),
        "not hermetic"
    );
    let store = Store::new(dir);
    let mut base_inputs = receipt(QuickSetupState::CollectInputs, "base");
    base_inputs.inputs = Some(QuickSetupInputs::d3_only(signers.to_vec(), 1));
    store.put(&base_inputs).unwrap();
    let mut deployed = receipt(QuickSetupState::SafeDeployed, "base");
    deployed.predicted = Some(base_safe);
    deployed.actual = Some(base_safe);
    store.put(&deployed).unwrap();
    let mut inputs = receipt(QuickSetupState::CollectInputs, "mainnet");
    inputs.inputs = Some(QuickSetupInputs::d3_only(signers.to_vec(), 1));
    store.put(&inputs).unwrap();
    store
        .put(&receipt(QuickSetupState::OperatorReady, "mainnet"))
        .unwrap();
    store
}

async fn walk(stranger_created_it_first: bool) {
    let anvil = alloy::node_bindings::Anvil::new()
        .fork(
            std::env::var("ORBIT_E2E_RPC_ETHEREUM")
                .unwrap_or_else(|_| "https://mainnet.gateway.tenderly.co".into()),
        )
        .try_spawn()
        .expect("anvil spawn");
    let key = PrivateKeySigner::random();
    let operator = key.address();
    let signers = vec![PrivateKeySigner::random().address()];
    let reader: orbit_mcp::chain::provider::RootProvider = ProviderBuilder::new()
        .with_simple_nonce_management()
        .connect_http(anvil.endpoint().parse().unwrap())
        .erased();
    let signed = ProviderBuilder::new()
        .with_simple_nonce_management()
        .wallet(EthereumWallet::from(key))
        .connect_http(anvil.endpoint().parse().unwrap())
        .erased();
    signed
        .raw_request::<_, ()>(
            "anvil_setBalance".into(),
            (operator, U256::from(10u64).pow(U256::from(20u64))),
        )
        .await
        .unwrap();
    assert!(reader.get_code_at(operator).await.unwrap().is_empty());

    // The address this operator's Safe has on Base, from the live factory on
    // this network.
    let code = proxy_creation_code(&reader).await.unwrap();
    let base_safe = deploy::legacy_operator_safe(&code, operator);
    let dir = tempfile::tempdir().unwrap();
    let store = upgraded_store(dir.path(), base_safe, &signers);

    // 1. The seed for Ethereum predicts the address the install already has.
    let seed = recorded_seed(&store, "mainnet", operator)
        .unwrap()
        .expect("recorded wallets");
    assert!(seed.continues_earlier_release(&code));
    assert_eq!(seed.predict_pinned(&code).unwrap(), base_safe);
    let fresh = SafeSeed::new(signers.clone(), 1, operator).unwrap();
    assert_ne!(
        fresh.predict(&code),
        base_safe,
        "a fresh install keeps owner-wallet seeding"
    );
    assert!(reader.get_code_at(base_safe).await.unwrap().is_empty());

    // 2. The plan names that Safe; nothing is shown for money yet.
    assert_eq!(
        predicted_safe::address(&reader, &seed).await.unwrap(),
        base_safe
    );
    assert_eq!(
        predicted_safe::predict(&reader, &seed).await.unwrap_err(),
        predicted_safe::NOT_YET_IN_YOUR_WALLETS
    );
    // The creation and its handover are priced together.
    let price = reader.get_gas_price().await.unwrap();
    assert!(matches!(
        orbit_mcp::onboard::funding::first_deployment_fee(&reader, &seed, 1, price).await,
        Ok(orbit_mcp::onboard::funding::DeploymentFee::Priced(_))
    ));

    if stranger_created_it_first {
        // Anyone can create the older-style Safe at that address; it is then
        // owned by the agent's key, and Orbit still hands it over.
        let stranger = PrivateKeySigner::random();
        let by = stranger.address();
        let theirs = ProviderBuilder::new()
            .wallet(EthereumWallet::from(stranger))
            .connect_http(anvil.endpoint().parse().unwrap());
        theirs
            .raw_request::<_, ()>(
                "anvil_setBalance".into(),
                (by, U256::from(10u64).pow(U256::from(19u64))),
            )
            .await
            .unwrap();
        IUpgradedFactory::new(deploy::SAFE_PROXY_FACTORY, &theirs)
            .createProxyWithNonce(
                deploy::SAFE_L2_SINGLETON,
                deploy::quick_setup_initializer(operator).into(),
                U256::from(deploy::QUICK_SETUP_SALT_NONCE),
            )
            .send()
            .await
            .unwrap()
            .get_receipt()
            .await
            .unwrap();
        assert!(!reader.get_code_at(base_safe).await.unwrap().is_empty());
        // Still not done, and still not shown for money.
        assert_eq!(
            chain_says(
                &reader,
                QuickSetupState::SafeDeployed,
                Some(&seed),
                "mainnet"
            )
            .await,
            ChainSays::Absent
        );
        assert!(predicted_safe::predict(&reader, &seed).await.is_err());
    }

    // 3. The machine runs the Safe step, which creates and hands over.
    let v = gather(
        &reader,
        &reqwest::Client::new(),
        &store,
        1,
        "mainnet",
        operator,
        None,
        &SkipDecision::nothing(),
    )
    .await;
    assert_eq!(
        next_action(&v),
        NextAction::Run(QuickSetupState::SafeDeployed)
    );
    let before = reader.get_block_number().await.unwrap();
    let done = perform_safe_deployment(&signed, &reader, "mainnet", &seed, &[])
        .await
        .expect("the Safe was created and handed over");
    assert_eq!(done.actual, Some(base_safe), "deployed at the same address");
    assert_eq!(done.predicted, Some(base_safe));
    assert!(done.detail.contains_key(EARLIER_RELEASE_DETAIL));
    let after = reader.get_block_number().await.unwrap();
    for n in before + 1..=after {
        let block = reader.get_block_by_number(n.into()).await.unwrap().unwrap();
        for hash in block.transactions.hashes() {
            let r = reader.get_transaction_receipt(hash).await.unwrap().unwrap();
            eprintln!("  block {n}: tx to {:?} used {} gas", r.to, r.gas_used);
        }
    }
    store.put(&done).unwrap();

    // 4. Owned by exactly the owner's wallets; the agent's key is gone.
    let safe = IUpgradedSafe::new(base_safe, &reader);
    let owners = safe.getOwners().call().await.unwrap();
    assert_eq!(owners, signers);
    assert_eq!(safe.getThreshold().call().await.unwrap(), U256::from(1));
    assert!(!owners.contains(&operator));

    // 5. Shown for money now, at that same address; the setup reads as done.
    assert_eq!(
        predicted_safe::predict(&reader, &seed).await.unwrap(),
        (base_safe, true)
    );
    assert_eq!(
        chain_says(
            &reader,
            QuickSetupState::SafeDeployed,
            Some(&seed),
            "mainnet"
        )
        .await,
        ChainSays::Present(base_safe)
    );
    let v = gather(
        &reader,
        &reqwest::Client::new(),
        &store,
        1,
        "mainnet",
        operator,
        Some(base_safe),
        &SkipDecision::nothing(),
    )
    .await;
    for state in [
        QuickSetupState::SafeDeployed,
        QuickSetupState::OwnershipTransferred,
    ] {
        assert!(
            v.iter()
                .any(|(s, d)| *s == state && *d == StepVerdict::Done),
            "{state:?}: {v:?}"
        );
    }
}

#[tokio::test]
#[ignore = "spawns an anvil fork of Ethereum mainnet"]
async fn an_upgraded_install_adds_a_network_at_the_address_it_already_has() {
    walk(false).await;
}

#[tokio::test]
#[ignore = "spawns an anvil fork of Ethereum mainnet"]
async fn an_earlier_release_safe_someone_else_created_is_still_handed_over() {
    walk(true).await;
}
