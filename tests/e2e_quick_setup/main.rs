//! Quick-setup corridor e2e in one binary.
//!
//! Driver, executor, mandate, transfer, proposer signing, and confirmation
//! waits share one binary so alloy links once. The modules keep their own docs
//! and tests; this file is only the crate root.
#![cfg(feature = "write")]

mod driver;
mod executor;
mod mandate;
mod orbit_provider_fork;
mod orbit_provider_proof;
mod proposer;
mod setup_approval;
mod setup_approval_acc;
mod slow_chain;
mod transfer;
mod upgraded;

mod walled;

/// Shared by the fork tests: record step 1's owner wallets and threshold,
/// create the Safe owned by them (the agent key sends and pays, and is never an
/// owner), and record the module's address as created by the owner's setup
/// batch. Returns `(safe, module)`.
pub(crate) async fn owned_safe<P>(
    signed: &P,
    reader: &orbit_mcp::chain::provider::RootProvider,
    store: &orbit_mcp::onboard::quick_setup::Store,
    chain: &str,
    operator: alloy::primitives::Address,
    signers: &[alloy::primitives::Address],
    threshold: u64,
) -> (alloy::primitives::Address, alloy::primitives::Address)
where
    P: alloy::providers::Provider + Clone,
{
    use orbit_mcp::onboard::quick_setup::{QuickSetupInputs, QuickSetupState, Receipt};
    let preliminary = |state, inputs| Receipt {
        state,
        chain: chain.into(),
        predicted: None,
        actual: None,
        detail: Default::default(),
        expected_owners: None,
        inputs,
    };
    store
        .put(&preliminary(
            QuickSetupState::CollectInputs,
            Some(QuickSetupInputs::d3_only(signers.to_vec(), threshold)),
        ))
        .expect("put inputs");
    store
        .put(&preliminary(QuickSetupState::OperatorReady, None))
        .expect("put operator ready");
    let seed = orbit_mcp::onboard::deploy::SafeSeed::new(signers.to_vec(), threshold, operator)
        .expect("a valid owner set");
    let receipt =
        orbit_mcp::onboard::executor::perform_safe_deployment(signed, reader, chain, &seed, &[])
            .await
            .expect("the Safe deployment was not confirmed");
    let safe = receipt.actual.expect("a confirmed Safe address");
    store.put(&receipt).expect("put safe");
    let module = orbit_mcp::onboard::quick_setup::predicted_module(
        reader,
        safe,
        orbit_mcp::onboard::deploy::QUICK_SETUP_MODULE_SALT,
    )
    .await
    .expect("the module's address");
    store
        .put(&orbit_mcp::onboard::quick_setup::module_in_owner_batch_receipt(chain, module, None))
        .expect("put module");
    (safe, module)
}

alloy::sol! {
    #[sol(rpc)]
    interface IFixtureSafeFactory {
        function proxyCreationCode() external pure returns (bytes memory);
        function createProxyWithNonce(address singleton, bytes initializer, uint256 saltNonce) external returns (address proxy);
    }
}

/// FIXTURE ONLY: a Safe the test's agent key owns alone, deployed straight
/// through the factory. For tests that exercise a gate's positive side or
/// drive a Safe directly.
pub(crate) async fn agent_owned_safe_fixture<P>(
    signed: &P,
    reader: &orbit_mcp::chain::provider::RootProvider,
    operator: alloy::primitives::Address,
) -> alloy::primitives::Address
where
    P: alloy::providers::Provider + Clone,
{
    use alloy::providers::Provider as _;
    use orbit_mcp::onboard::deploy;
    let factory = IFixtureSafeFactory::new(deploy::SAFE_PROXY_FACTORY, signed);
    let code = factory
        .proxyCreationCode()
        .call()
        .await
        .expect("creation code");
    let initializer = agent_owned_initializer(operator);
    let safe = deploy::predict_safe_address(
        &code,
        deploy::SAFE_L2_SINGLETON,
        &initializer,
        AGENT_OWNED_SALT_NONCE,
    );
    factory
        .createProxyWithNonce(
            deploy::SAFE_L2_SINGLETON,
            initializer.into(),
            alloy::primitives::U256::from(AGENT_OWNED_SALT_NONCE),
        )
        .send()
        .await
        .expect("send")
        .get_receipt()
        .await
        .expect("receipt");
    assert!(
        !reader.get_code_at(safe).await.expect("code").is_empty(),
        "fixture Safe deployed"
    );
    safe
}

// `execTransaction` takes 10 parameters; that is Safe's ABI, not a choice.
#[allow(clippy::too_many_arguments)]
mod fixture_abi {
    alloy::sol! {
        #[sol(rpc)]
        interface IFixtureSafeExec {
            function execTransaction(
                address to, uint256 value, bytes data, uint8 operation,
                uint256 safeTxGas, uint256 baseGas, uint256 gasPrice,
                address gasToken, address refundReceiver, bytes signatures
            ) external payable returns (bool success);
        }
    }
}
use fixture_abi::IFixtureSafeExec;

/// FIXTURE ONLY: the walled module of an agent-owned fixture Safe, created
/// through that Safe with the same init, salt and referral production puts in
/// the owner's batch. For tests whose subject is the module's behaviour.
/// Returns `(safe, module)`, with Safe and module receipts in `store`.
pub(crate) async fn agent_owned_safe_and_module_fixture<P>(
    signed: &P,
    reader: &orbit_mcp::chain::provider::RootProvider,
    store: &orbit_mcp::onboard::quick_setup::Store,
    chain: &str,
    operator: alloy::primitives::Address,
) -> (alloy::primitives::Address, alloy::primitives::Address)
where
    P: alloy::providers::Provider + Clone,
{
    use alloy::providers::Provider as _;
    use alloy::sol_types::SolCall;
    use orbit_mcp::chain::module_factory as mf;
    use orbit_mcp::onboard::{deploy, quick_setup};
    let safe = agent_owned_safe_fixture(signed, reader, operator).await;
    let chain_id = reader.get_chain_id().await.expect("chain id");
    let factory = mf::measured_factory_for_chain(chain_id).expect("a measured factory");
    let module = quick_setup::predicted_module(
        reader,
        safe,
        orbit_mcp::onboard::deploy::QUICK_SETUP_MODULE_SALT,
    )
    .await
    .expect("the module's address");
    let data = mf::IModuleFactory::createModuleFreeCall {
        params: mf::walled_init(safe),
        salt: deploy::QUICK_SETUP_MODULE_SALT,
        referralKey: deploy::ORBIT_REFERRAL_KEY,
    }
    .abi_encode();
    IFixtureSafeExec::new(safe, signed)
        .execTransaction(
            factory,
            alloy::primitives::U256::ZERO,
            data.into(),
            0,
            alloy::primitives::U256::ZERO,
            alloy::primitives::U256::ZERO,
            alloy::primitives::U256::ZERO,
            alloy::primitives::Address::ZERO,
            alloy::primitives::Address::ZERO,
            deploy::prevalidated_signature(operator).into(),
        )
        .send()
        .await
        .expect("send")
        .get_receipt()
        .await
        .expect("receipt");
    assert!(
        !reader.get_code_at(module).await.expect("code").is_empty(),
        "fixture module created"
    );
    let receipt = |state, addr| quick_setup::Receipt {
        state,
        chain: chain.into(),
        predicted: Some(addr),
        actual: Some(addr),
        detail: std::collections::BTreeMap::from([(
            mf::WALLED_RECEIPT_KEY.to_string(),
            "WALLED".to_string(),
        )]),
        expected_owners: None,
        inputs: None,
    };
    store
        .put(&receipt(quick_setup::QuickSetupState::SafeDeployed, safe))
        .expect("put safe");
    store
        .put(&receipt(
            quick_setup::QuickSetupState::ModuleDeployed,
            module,
        ))
        .expect("put module");
    (safe, module)
}

alloy::sol! {
    function setup(
        address[] owners,
        uint256 threshold,
        address to,
        bytes data,
        address fallbackHandler,
        address paymentToken,
        uint256 payment,
        address paymentReceiver
    );
}

/// FIXTURE ONLY: the salt nonce of an agent-owned fixture Safe.
pub(crate) const AGENT_OWNED_SALT_NONCE: u64 = 1;

/// FIXTURE ONLY: `setup([operator], 1, …)`, a Safe the test key owns alone.
/// Production never builds this; it lives here, not in the crate.
pub(crate) fn agent_owned_initializer(operator: alloy::primitives::Address) -> Vec<u8> {
    use alloy::sol_types::SolCall;
    setupCall {
        owners: vec![operator],
        threshold: alloy::primitives::U256::from(1),
        to: alloy::primitives::Address::ZERO,
        data: Default::default(),
        fallbackHandler: orbit_mcp::onboard::deploy::SAFE_FALLBACK_HANDLER,
        paymentToken: alloy::primitives::Address::ZERO,
        payment: alloy::primitives::U256::ZERO,
        paymentReceiver: alloy::primitives::Address::ZERO,
    }
    .abi_encode()
}
