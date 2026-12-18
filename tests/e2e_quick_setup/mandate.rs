//! Who may sign the mandate, once the Safe has changed hands.
//!
//! `MANDATE_SIGNED` comes after `OWNERSHIP_TRANSFERRED`, and mandate
//! verification reads `getOwners()` live, so after the transfer only the user's
//! signers can activate a mandate; the operator, formerly sole owner, cannot.
//! Both directions are asserted, so a refusal cannot pass because the verifier
//! refuses everything.

use alloy::network::EthereumWallet;
use alloy::primitives::{Address, U256};
use alloy::providers::{Provider, ProviderBuilder};
use alloy::signers::{Signer, local::PrivateKeySigner};

use orbit_mcp::onboard::deploy::SafeSeed;
use orbit_mcp::owner::activation::{global_activation_message, verify_signature_over};

#[allow(clippy::too_many_arguments)]
mod abi {
    alloy::sol! {
        #[sol(rpc)]
        #[allow(missing_docs)]
        interface ISafe {
            function getOwners() external view returns (address[]);
            function execTransaction(
                address to, uint256 value, bytes data, uint8 operation,
                uint256 safeTxGas, uint256 baseGas, uint256 gasPrice,
                address gasToken, address refundReceiver, bytes signatures
            ) external returns (bool);
        }
    }
}
use abi::ISafe;

const MANDATE_TOML: &str = r#"
[mandate]
schema = "g1"
version = 1
safes = ["quick-setup"]

[global.cadence]
max_actions_per_hour = 4
max_actions_per_day = 20

[global.caps]
per_tx = "100"
daily_deployment = "500"
max_position_concentration_pct = 20
max_protocol_concentration_pct = 40

[global.review]
mode = "explicit_approval"
above_per_tx = "50"
above_daily = "200"
"#;

/// Deploy a quick-setup Safe, hand it to `signers`, and return the Safe.
async fn safe_handed_over(
    endpoint: &str,
    operator_key: PrivateKeySigner,
    signers: &[Address],
) -> (alloy::providers::DynProvider, Address) {
    let operator = operator_key.address();
    let provider = ProviderBuilder::new()
        .with_simple_nonce_management()
        .wallet(EthereumWallet::from(operator_key))
        .connect_http(endpoint.parse().expect("endpoint"))
        .erased();
    provider
        .raw_request::<_, ()>(
            "anvil_setBalance".into(),
            (operator, U256::from(10u64).pow(U256::from(20u64))),
        )
        .await
        .expect("fund");

    // Created owned by the user's wallets, as production does.
    let seed = SafeSeed::new(signers.to_vec(), 1, operator).expect("a valid owner set");
    let safe = orbit_mcp::onboard::executor::perform_safe_deployment(
        &provider,
        &provider,
        "base",
        &seed,
        &[],
    )
    .await
    .expect("deploy")
    .actual
    .expect("address");

    // Precondition: the Safe is the users'. Without this the refusal below
    // could pass for another reason.
    let owners = ISafe::new(safe, &provider)
        .getOwners()
        .call()
        .await
        .expect("getOwners");
    assert!(
        !owners.contains(&operator),
        "the operator is an owner, so this test would be measuring the wrong Safe"
    );
    for s in signers {
        assert!(owners.contains(s), "signer {s} is not an owner");
    }

    (provider, safe)
}

/// After the handover the operator cannot activate a mandate, and one of the
/// new signers can. Both against the live owner read.
#[tokio::test]
#[ignore = "spawns an anvil fork of Base"]
async fn the_operator_cannot_sign_the_mandate_once_the_safe_is_the_users() {
    let anvil = alloy::node_bindings::Anvil::new()
        .fork(
            std::env::var("ORBIT_E2E_RPC_BASE")
                .unwrap_or_else(|_| "https://base.gateway.tenderly.co".into()),
        )
        .try_spawn()
        .expect("anvil spawn (foundry installed?)");

    let operator_key = PrivateKeySigner::random();
    let operator = operator_key.address();
    let signer_key = PrivateKeySigner::random();
    let signer = signer_key.address();

    let (provider, safe) =
        safe_handed_over(&anvil.endpoint(), operator_key.clone(), &[signer]).await;

    let message = global_activation_message(&["quick-setup".into()], MANDATE_TOML);

    // Negative: the operator still holds its key but must be refused.
    let by_operator = operator_key
        .sign_message(message.as_bytes())
        .await
        .expect("sign");
    let refused = verify_signature_over(
        &provider,
        None,
        &live_owners(&provider, safe).await,
        &message,
        &by_operator.as_bytes(),
        None,
        "mandate activation",
    )
    .await;
    let err = refused.expect_err(
        "the OPERATOR was allowed to activate the user's mandate — Orbit would be authorising \
         its own spending limits",
    );
    assert!(
        format!("{err}").contains("NOT a Safe owner"),
        "refused for the wrong reason: {err}"
    );

    // Positive control: without this, the refusal above would also pass if the
    // verifier rejected everything.
    let by_signer = signer_key
        .sign_message(message.as_bytes())
        .await
        .expect("sign");
    let accepted = verify_signature_over(
        &provider,
        None,
        &live_owners(&provider, safe).await,
        &message,
        &by_signer.as_bytes(),
        None,
        "mandate activation",
    )
    .await
    .expect("a NEW owner's signature was refused — the mandate could never be activated");
    assert_eq!(accepted, signer);

    // The operator can still sign things; the owner set refuses it, not a
    // broken key.
    assert_ne!(operator, signer);
    assert!(
        !ISafe::new(safe, &provider)
            .getOwners()
            .call()
            .await
            .expect("getOwners")
            .contains(&operator)
    );
}

/// `activation::verify_eoa_activation` takes the owner list as a parameter, so
/// with an owner list captured before the transfer it accepts the operator's
/// signature. The production path must call `verify_signature_over` over the
/// pinned set, only after the live `getOwners()` agreed with it.
#[tokio::test]
#[ignore = "spawns an anvil fork of Base"]
async fn a_stale_owner_list_would_let_the_operator_sign_which_is_why_it_is_never_used() {
    use orbit_mcp::owner::activation::verify_eoa_activation;

    let anvil = alloy::node_bindings::Anvil::new()
        .fork(
            std::env::var("ORBIT_E2E_RPC_BASE")
                .unwrap_or_else(|_| "https://base.gateway.tenderly.co".into()),
        )
        .try_spawn()
        .expect("anvil spawn");

    let operator_key = PrivateKeySigner::random();
    let operator = operator_key.address();
    let signer = PrivateKeySigner::random().address();

    // The owner set before the handover.
    let stale_owners = vec![operator];

    let (provider, safe) =
        safe_handed_over(&anvil.endpoint(), operator_key.clone(), &[signer]).await;

    let message = global_activation_message(&["quick-setup".into()], MANDATE_TOML);
    let by_operator = operator_key
        .sign_message(message.as_bytes())
        .await
        .expect("sign");

    // Against the stale list, the operator passes.
    let accepted = verify_eoa_activation(&message, &by_operator.as_bytes(), &stale_owners)
        .expect("this is the hazard being pinned, not a bug in the test");
    assert_eq!(
        accepted, operator,
        "a stale owner list accepted the operator — which is exactly why the mandate path reads \
         getOwners() live instead"
    );

    // Against the chain, the same signature is refused.
    assert!(
        verify_signature_over(
            &provider,
            None,
            &live_owners(&provider, safe).await,
            &message,
            &by_operator.as_bytes(),
            None,
            "mandate activation",
        )
        .await
        .is_err(),
        "the live-reading verifier accepted the operator"
    );
}

/// Production verifies against the pinned owner set, which activation only
/// uses after the live chain agreed with it; these tests stand in the agreed
/// live read.
async fn live_owners<P: alloy::providers::Provider>(
    provider: &P,
    safe: alloy::primitives::Address,
) -> Vec<alloy::primitives::Address> {
    orbit_mcp::chain::module::ISafe::new(safe, provider)
        .getOwners()
        .call()
        .await
        .expect("getOwners")
}
