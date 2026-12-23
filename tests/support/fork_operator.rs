//! A test operator for a module on an anvil fork.
//!
//! `accountForPosition` answers only a registered operator, and only while the Safe has the
//! module enabled. A fork test needs no real operator for that: the Safe, impersonated on the
//! fork, registers this address through the module's own setter, as an owner would.
//!
//! Included by path from the integration tests that need it; not a test target of its own.
#![allow(dead_code)]

use alloy::{
    network::Ethereum,
    primitives::{Address, TxKind, U256, address},
    providers::Provider,
    rpc::types::TransactionRequest,
    sol_types::SolCall,
};
use orbit_mcp::chain::module::{IMakinaXModule, ISafe};

/// No key exists for it; it only ever acts on a fork.
pub const FORK_OPERATOR: Address = address!("1111111111111111111111111111111111111111");

async fn send_as<P: Provider<Ethereum>>(provider: &P, from: Address, to: Address, data: Vec<u8>) {
    let _: serde_json::Value = provider
        .raw_request("anvil_impersonateAccount".into(), (from,))
        .await
        .expect("impersonate");
    let _: serde_json::Value = provider
        .raw_request(
            "anvil_setBalance".into(),
            (from, U256::from(10u64).pow(U256::from(18u64))),
        )
        .await
        .expect("fund");
    let tx = TransactionRequest {
        from: Some(from),
        to: Some(TxKind::Call(to)),
        input: data.into(),
        gas: Some(1_000_000),
        ..Default::default()
    };
    let receipt = provider
        .send_transaction(tx)
        .await
        .expect("send")
        .get_receipt()
        .await
        .expect("receipt");
    assert!(receipt.status(), "impersonated tx reverted");
}

/// Enable `module` on its own Safe if it is not, and register [`FORK_OPERATOR`] on it.
/// `provider` must be a fork: the Safe is impersonated.
pub async fn register_fork_operator<P: Provider<Ethereum>>(provider: &P, module: Address) {
    let m = IMakinaXModule::new(module, provider);
    let safe = m.safe().call().await.expect("the module names its Safe");
    let enabled = ISafe::new(safe, provider)
        .isModuleEnabled(module)
        .call()
        .await
        .expect("isModuleEnabled");
    if !enabled {
        send_as(
            provider,
            safe,
            safe,
            ISafe::enableModuleCall { module }.abi_encode(),
        )
        .await;
    }
    send_as(
        provider,
        safe,
        module,
        IMakinaXModule::addOperatorCall {
            newOperator: FORK_OPERATOR,
        }
        .abi_encode(),
    )
    .await;
    assert!(
        m.isOperator(FORK_OPERATOR)
            .call()
            .await
            .expect("isOperator"),
        "setup: the operator registration must be visible"
    );
}
