//! The Safe's owner set, read against a real Safe on a Base fork.
//!
//! The Safe is created owned by the owner's wallets (`deploy::SafeSeed`), so
//! there is no handover batch. This checks the oracle: the address `chain_says`
//! predicts from the seed is the one the factory deployed, the owner set it
//! reads is exactly the recorded one with the agent key absent, and the verdict
//! is `Done` for this chain and refused for another.

use alloy::network::EthereumWallet;
use alloy::primitives::{Address, U256};
use alloy::providers::{Provider, ProviderBuilder};
use alloy::signers::local::PrivateKeySigner;

use orbit_mcp::onboard::deploy::SafeSeed;
use orbit_mcp::onboard::executor::perform_safe_deployment;
use orbit_mcp::onboard::quick_setup::{
    ChainSays, ExpectedOwners, QuickSetupState, Receipt, StepVerdict, chain_says, step_verdict,
};
use orbit_mcp::onboard::transfer::final_owner_set_is_exact;

fn fork_rpc() -> String {
    // publicnode 403s under fork load; tenderly's public gateway serves it.
    std::env::var("ORBIT_E2E_RPC_BASE")
        .unwrap_or_else(|_| "https://base.gateway.tenderly.co".to_string())
}

#[tokio::test]
#[ignore = "spawns an anvil fork of Base"]
async fn the_chain_reader_and_the_verdict_agree_with_the_chain() {
    let anvil = alloy::node_bindings::Anvil::new()
        .fork(fork_rpc())
        .try_spawn()
        .expect("anvil spawn (foundry installed?)");
    // A fresh key, not one of anvil's defaults (7702-delegated addresses on
    // Base).
    let key = PrivateKeySigner::random();
    let operator = key.address();
    let signers: Vec<Address> = anvil.addresses()[1..4].to_vec();
    let provider = ProviderBuilder::new()
        .with_simple_nonce_management()
        .wallet(EthereumWallet::from(key))
        .connect_http(anvil.endpoint().parse().expect("endpoint"))
        .erased();
    provider
        .raw_request::<_, ()>(
            "anvil_setBalance".into(),
            (operator, U256::from(10u64).pow(U256::from(20u64))),
        )
        .await
        .expect("fund the operator");
    let seed = SafeSeed::new(signers.clone(), 2, operator).expect("a valid owner set");

    // Before anything exists. Absent, not Unreadable: the question was asked.
    assert_eq!(
        chain_says(
            &provider,
            QuickSetupState::SafeDeployed,
            Some(&seed),
            "base"
        )
        .await,
        ChainSays::Absent,
        "a Safe that was never deployed did not read as Absent"
    );
    assert!(matches!(
        step_verdict(
            (QuickSetupState::SafeDeployed, "base"),
            None,
            &ChainSays::Absent
        ),
        StepVerdict::NotDone(_)
    ));

    let receipt = perform_safe_deployment(&provider, &provider, "base", &seed, &[])
        .await
        .expect("the Safe deployment was not confirmed");
    let safe = receipt.actual.expect("a confirmed Safe address");

    match chain_says(
        &provider,
        QuickSetupState::SafeDeployed,
        Some(&seed),
        "base",
    )
    .await
    {
        ChainSays::Present(found) => assert_eq!(
            found, safe,
            "chain_says predicted a different Safe than the factory deployed"
        ),
        other => panic!("expected Present({safe}), got {other:?}"),
    }

    // Owned by the recorded wallets from creation; the agent key absent.
    let owners = chain_says(
        &provider,
        QuickSetupState::OwnershipTransferred,
        Some(&seed),
        "transfer-e2e",
    )
    .await;
    match &owners {
        ChainSays::OwnerSet { owners, threshold } => {
            final_owner_set_is_exact(owners, *threshold, operator, &signers, 2)
                .expect("exactly the recorded wallets at the recorded threshold");
        }
        other => panic!("expected an owner set, got {other:?}"),
    }
    let receipt = Receipt {
        state: QuickSetupState::OwnershipTransferred,
        chain: "base".into(),
        predicted: None,
        actual: None,
        detail: Default::default(),
        expected_owners: Some(ExpectedOwners {
            signers: signers.clone(),
            threshold: 2,
            operator,
        }),
        inputs: None,
    };
    assert_eq!(
        step_verdict(
            (QuickSetupState::OwnershipTransferred, "base"),
            Some(&receipt),
            &owners
        ),
        StepVerdict::Done,
        "the chain reader said {owners:?} for a Safe the fork created owned by the wallets"
    );
    // And the same receipt judged against ANOTHER chain still refuses.
    assert!(
        !step_verdict(
            (QuickSetupState::OwnershipTransferred, "ethereum"),
            Some(&receipt),
            &owners
        )
        .may_advance(),
        "a base receipt was accepted while judging ethereum"
    );
}
