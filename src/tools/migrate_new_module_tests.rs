//! A migration target is only a module one of the network's sources created for this Safe.
//! Kept beside the tools (not in `migrate`), because the checks run against the product's RPC stub.

use crate::chain::module_factory::{
    BASE_MODULE_FACTORY, IModuleFactory, IOrbitProvider, ORBIT_PROVIDER,
};
use crate::chain::{RootProvider, module::IMakinaXModule};
use crate::migrate::batch::*;
use crate::onboard::rpc_stub_tests_support as rpc;
use alloy::primitives::Address;
use alloy::{
    primitives::address,
    sol_types::{SolCall as _, SolValue as _},
};

const SAFE: Address = address!("00000000000000000000000000000000000A11CE");
const OTHER_SAFE: Address = address!("00000000000000000000000000000000000B0B00");
const TARGET: Address = address!("805198C3a40c1DBA0521297c0fdffb25afBF8fbd");

/// A Base endpoint where `TARGET` has code and answers `safe()` with `module_safe`; the
/// factory and the provider answer as given (`None`: no answer).
async fn chain(
    factory: Option<bool>,
    provider: Option<bool>,
    module_safe: Address,
    code: bool,
) -> RootProvider {
    let stub = rpc::state(100, 0x11);
    {
        let mut st = stub.lock().unwrap();
        st.chain_id = 8453;
        if code {
            st.code_from = Some((TARGET, 0));
        }
        if let Some(yes) = factory {
            st.calls.insert(
                (
                    BASE_MODULE_FACTORY,
                    IModuleFactory::isMakinaXModuleCall::new((TARGET,)).abi_encode(),
                ),
                yes.abi_encode(),
            );
        }
        if let Some(yes) = provider {
            st.calls.insert(
                (
                    ORBIT_PROVIDER,
                    IOrbitProvider::isOrbitModuleCall::new((TARGET,)).abi_encode(),
                ),
                yes.abi_encode(),
            );
        }
        st.calls.insert(
            (TARGET, IMakinaXModule::safeCall::new(()).abi_encode()),
            module_safe.abi_encode(),
        );
    }
    crate::chain::provider_from_endpoints(&[rpc::serve(stub).await], "reference").unwrap()
}

async fn check(reference: &RootProvider) -> NewModuleCheck {
    check_new_module_on(Some(reference), "base", TARGET, SAFE).await
}

#[tokio::test]
async fn a_contract_that_only_mimics_a_module_is_refused() {
    // Code, and safe() names this Safe, but neither the factory nor the provider made it.
    let mimic = chain(Some(false), Some(false), SAFE, true).await;
    let verdict = check(&mimic).await;
    assert_eq!(verdict, NewModuleCheck::NotThisWallets);
    let (sentence, code) = verdict.refusal().unwrap_err();
    assert_eq!(sentence, NEW_MODULE_NOT_THIS_WALLETS);
    assert_eq!(code, "new_module_not_this_wallets");
    assert!(!sentence.contains("0x"), "no address in the sentence");
}

#[tokio::test]
async fn a_module_the_factory_or_the_provider_created_for_this_safe_passes() {
    let from_factory = chain(Some(true), Some(false), SAFE, true).await;
    assert_eq!(check(&from_factory).await, NewModuleCheck::Genuine);
    let from_provider = chain(Some(false), Some(true), SAFE, true).await;
    assert_eq!(check(&from_provider).await, NewModuleCheck::Genuine);
    assert!(NewModuleCheck::Genuine.refusal().is_ok());
}

#[tokio::test]
async fn another_safes_genuine_module_is_refused() {
    let theirs = chain(Some(true), Some(true), OTHER_SAFE, true).await;
    assert_eq!(check(&theirs).await, NewModuleCheck::NotThisWallets);
}

#[tokio::test]
async fn an_unanswered_read_is_unchecked_never_genuine_and_never_a_no() {
    // No reference connection at all.
    assert!(matches!(
        check_new_module_on(None, "base", TARGET, SAFE).await,
        NewModuleCheck::Unchecked(_)
    ));
    // The reference has not seen the contract yet.
    let not_yet = chain(Some(true), Some(true), SAFE, false).await;
    assert!(matches!(
        check(&not_yet).await,
        NewModuleCheck::Unchecked(_)
    ));
    // One source says no and the other does not answer.
    let half = chain(None, Some(false), SAFE, true).await;
    let verdict = check(&half).await;
    assert!(
        matches!(verdict, NewModuleCheck::Unchecked(_)),
        "{verdict:?}"
    );
    assert_eq!(verdict.refusal().unwrap_err().0, NEW_MODULE_UNCHECKED);
}

#[tokio::test]
async fn a_network_with_no_known_source_cannot_be_checked() {
    let any = chain(Some(true), Some(true), SAFE, true).await;
    let verdict = check_new_module_on(Some(&any), "not-a-network", TARGET, SAFE).await;
    assert_eq!(verdict, NewModuleCheck::NoSource);
    assert_eq!(verdict.refusal().unwrap_err().0, NEW_MODULE_NO_SOURCE);
}

/// The legacy factory and Orbit's provider are both asked on every supported network.
#[test]
fn every_supported_network_asks_the_factory_and_the_provider() {
    for id in [1u64, 8453, 999] {
        let sources = new_module_sources(id);
        assert_eq!(sources.len(), 2, "{id}: {sources:?}");
    }
    assert!(new_module_sources(424242).is_empty());
}
