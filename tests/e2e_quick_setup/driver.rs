//! The driver against real chains: what it asks for, in what order, and the
//! cross-chain address claim the completion output makes.
//!
//! Checks that the evidence gathering produces the verdicts `driver::next_action`
//! consumes, from a real chain.

use alloy::network::EthereumWallet;
use alloy::primitives::{Address, U256};
use alloy::providers::{Provider, ProviderBuilder};
use alloy::signers::local::PrivateKeySigner;

use orbit_mcp::onboard::deploy::{
    SAFE_L2_SINGLETON, SAFE_PROXY_FACTORY, SafeSeed, predict_safe_address,
};
use orbit_mcp::onboard::driver::{NextAction, next_action};
use orbit_mcp::onboard::evidence::gather;
use orbit_mcp::onboard::quick_setup::{QuickSetupInputs, QuickSetupState, Receipt, Store};

alloy::sol! {
    #[sol(rpc)]
    #[allow(missing_docs)]
    interface IFactory {
        function createProxyWithNonce(address singleton, bytes initializer, uint256 saltNonce)
            external returns (address);
        function proxyCreationCode() external pure returns (bytes);
    }
}

struct Fork {
    _anvil: alloy::node_bindings::AnvilInstance,
    provider: alloy::providers::DynProvider,
}

async fn fork(rpc: &str, operator: Address) -> Fork {
    let anvil = alloy::node_bindings::Anvil::new()
        .fork(rpc)
        .try_spawn()
        .expect("anvil spawn (foundry installed?)");
    let provider = ProviderBuilder::new()
        .with_simple_nonce_management()
        .connect_http(anvil.endpoint().parse().expect("endpoint"))
        .erased();
    provider
        .raw_request::<_, ()>(
            "anvil_setBalance".into(),
            (operator, U256::from(10u64).pow(U256::from(20u64))),
        )
        .await
        .expect("fund operator");
    Fork {
        _anvil: anvil,
        provider,
    }
}

fn receipt(state: QuickSetupState, chain: &str, actual: Option<Address>) -> Receipt {
    Receipt {
        state,
        chain: chain.into(),
        predicted: actual,
        actual,
        detail: Default::default(),
        expected_owners: None,
        inputs: None,
    }
}

/// The machine starts at the beginning and advances one step at a time as
/// evidence arrives — with the Safe deployment gated on a real chain read.
#[tokio::test]
#[ignore = "spawns an anvil fork of Base"]
async fn the_driver_walks_the_machine_from_a_blank_operator() {
    let key = PrivateKeySigner::random();
    let operator = key.address();
    let f = fork("https://base.gateway.tenderly.co", operator).await;
    let http = reqwest::Client::new();
    let dir = tempfile::tempdir().expect("tempdir");
    let store = Store::new(dir.path());

    // 1. Nothing recorded, nothing on chain: start at the start.
    let v = gather(
        &f.provider,
        &http,
        &store,
        8453,
        "base",
        operator,
        None,
        &orbit_mcp::onboard::quick_setup::SkipDecision::nothing(),
    )
    .await;
    assert_eq!(
        next_action(&v),
        NextAction::Run(QuickSetupState::CollectInputs),
        "a blank run did not begin at the first step"
    );

    // 2. The two non-addressable preliminaries are recorded. Step 1 records the
    //    owner's wallets and threshold; the Safe is created owned by them (never
    //    by the agent key), so its address comes from those recorded inputs.
    let owner_wallet = PrivateKeySigner::random().address();
    let mut inputs_receipt = receipt(QuickSetupState::CollectInputs, "base", None);
    inputs_receipt.inputs = Some(QuickSetupInputs::d3_only(vec![owner_wallet], 1));
    store.put(&inputs_receipt).expect("put");
    store
        .put(&receipt(QuickSetupState::OperatorReady, "base", None))
        .expect("put");
    let v = gather(
        &f.provider,
        &http,
        &store,
        8453,
        "base",
        operator,
        None,
        &orbit_mcp::onboard::quick_setup::SkipDecision::nothing(),
    )
    .await;
    assert_eq!(
        next_action(&v),
        NextAction::Run(QuickSetupState::SafeDeployed),
        "with the preliminaries recorded the driver should ask for the Safe"
    );

    // 3. Deploy the Safe for real, the way production does (owned by the
    //    recorded wallets, the agent key only sends), and record it.
    let seed = SafeSeed::new(vec![owner_wallet], 1, operator).expect("a valid owner set");
    let signed = ProviderBuilder::new()
        .with_simple_nonce_management()
        .wallet(EthereumWallet::from(key))
        .connect_http(f._anvil.endpoint().parse().expect("endpoint"))
        .erased();
    let factory = IFactory::new(SAFE_PROXY_FACTORY, &signed);
    let creation_code = factory
        .proxyCreationCode()
        .call()
        .await
        .expect("creation code");
    let (initializer, salt_nonce) = seed.creation(&creation_code);
    let call = factory.createProxyWithNonce(SAFE_L2_SINGLETON, initializer.into(), salt_nonce);
    let safe = call.call().await.expect("predicted");
    call.send()
        .await
        .expect("deploy")
        .watch()
        .await
        .expect("mined");
    store
        .put(&receipt(QuickSetupState::SafeDeployed, "base", Some(safe)))
        .expect("put");

    // 4. The step the driver asks for is the module, read from the chain.
    let v = gather(
        &f.provider,
        &http,
        &store,
        8453,
        "base",
        operator,
        Some(safe),
        &orbit_mcp::onboard::quick_setup::SkipDecision::nothing(),
    )
    .await;
    assert_eq!(
        next_action(&v),
        NextAction::Run(QuickSetupState::ModuleDeployed),
        "the driver did not advance past a Safe that is really deployed"
    );

    // 5. A receipt claiming the Safe exists, judged against a chain where it
    //    does not, must never advance and is not treated as "do it again": it
    //    is a contradiction.
    let elsewhere = tempfile::tempdir().expect("tempdir");
    let other_store = Store::new(elsewhere.path());
    for state in [
        QuickSetupState::CollectInputs,
        QuickSetupState::OperatorReady,
    ] {
        other_store.put(&receipt(state, "base", None)).expect("put");
    }
    // A receipt for a Safe belonging to a DIFFERENT operator, so the address
    // this run predicts holds no code.
    let stranger = PrivateKeySigner::random().address();
    let creation_code = IFactory::new(SAFE_PROXY_FACTORY, &f.provider)
        .proxyCreationCode()
        .call()
        .await
        .expect("creation code");
    let never_deployed = predict_safe_address(
        &creation_code,
        SAFE_L2_SINGLETON,
        &crate::agent_owned_initializer(stranger),
        crate::AGENT_OWNED_SALT_NONCE,
    );
    other_store
        .put(&receipt(
            QuickSetupState::SafeDeployed,
            "base",
            Some(never_deployed),
        ))
        .expect("put");
    let v = gather(
        &f.provider,
        &http,
        &other_store,
        8453,
        "base",
        stranger,
        None,
        &orbit_mcp::onboard::quick_setup::SkipDecision::nothing(),
    )
    .await;
    let action = next_action(&v);
    assert!(
        !action.runs_the_step(),
        "a receipt whose Safe does not exist let the machine advance: {action:?}"
    );
}

/// The same owner wallets and agent key reach the same Safe address on
/// Ethereum and on Base, deployed independently on two forks and compared.
#[tokio::test]
#[ignore = "spawns anvil forks of BOTH Ethereum and Base"]
async fn the_same_operator_reaches_the_same_safe_address_on_both_chains() {
    let key = PrivateKeySigner::random();
    let operator = key.address();
    let owner_wallet = PrivateKeySigner::random().address();
    let seed = SafeSeed::new(vec![owner_wallet], 1, operator).expect("a valid owner set");

    let mut deployed = Vec::new();
    for rpc in [
        "https://base.gateway.tenderly.co",
        "https://mainnet.gateway.tenderly.co",
    ] {
        let f = fork(rpc, operator).await;
        let chain_id = f.provider.get_chain_id().await.expect("chain id");
        let signed = ProviderBuilder::new()
            .with_simple_nonce_management()
            .wallet(EthereumWallet::from(key.clone()))
            .connect_http(f._anvil.endpoint().parse().expect("endpoint"))
            .erased();
        let f2 = IFactory::new(SAFE_PROXY_FACTORY, &signed);
        let code = f2.proxyCreationCode().call().await.expect("creation code");
        let (initializer, salt_nonce) = seed.creation(&code);
        let call = f2.createProxyWithNonce(SAFE_L2_SINGLETON, initializer.into(), salt_nonce);
        let safe = call.call().await.expect("predicted");
        call.send()
            .await
            .expect("deploy")
            .watch()
            .await
            .expect("mined");
        assert!(
            !signed.get_code_at(safe).await.expect("code").is_empty(),
            "the Safe did not deploy on chain {chain_id}"
        );
        eprintln!("  chain {chain_id}: safe {safe}");
        deployed.push((chain_id, safe));
    }

    assert_ne!(
        deployed[0].0, deployed[1].0,
        "both forks were the same chain"
    );
    assert_eq!(
        deployed[0].1, deployed[1].1,
        "the same owner wallets produced DIFFERENT Safe addresses on {} and {} — the completion \
         output's cross-chain promise is false",
        deployed[0].0, deployed[1].0
    );
}
