//! verify_setup never offers `addRecipient` calldata for one of
//! Orbit's own wallets, and offers nothing when the wallet list can't be read.
use super::*;
use alloy::primitives::Address;

async fn recipient_check(settings: &Settings, recipient: Address) -> Check {
    use alloy::providers::{Provider, ProviderBuilder};
    let cfg = settings.machines["demo"].clone();
    let lib = crate::instructions::InstructionLibrary::empty("none");
    let providers = crate::chain::Providers::from_settings(settings)
        .await
        .unwrap();
    let asserter = alloy::providers::mock::Asserter::new();
    // isWhitelistedRecipient → false.
    asserter.push_success(&format!("0x{}", "0".repeat(64)));
    let provider = ProviderBuilder::new()
        .connect_mocked_client(asserter.clone())
        .erased();
    let module = IMakinaXModule::new(cfg.module, &provider);
    let oracle = IOracleRegistry::new(cfg.module, &provider);
    check_one(
        &crate::setup::requirements::Requirement::BridgeRecipient {
            bridge_id: 1,
            dest_chain_id: 8453,
            recipient,
        },
        &provider,
        &providers,
        &module,
        &oracle,
        "demo",
        settings,
        &cfg,
        &lib,
        0,
        None,
    )
    .await
}

#[tokio::test]
async fn the_bridge_recipient_fix_never_allows_an_own_wallet() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
    s.state_dir = Some(dir.path().to_path_buf());
    let guardian = s.machines["demo"].guardian_address.unwrap();
    let held = recipient_check(&s, guardian).await;
    assert_eq!(held.status, CheckStatus::Missing);
    let fix = held.fix.unwrap();
    assert_eq!(fix.action, crate::held_addresses::REFUSED_ROLE);
    assert!(fix.params.get("calldata").is_none(), "{:?}", fix.params);
    assert!(!fix.action.contains("addRecipient"));

    let other = recipient_check(&s, Address::repeat_byte(0x77)).await;
    assert!(other.fix.unwrap().params["calldata"].is_string());

    // Unreadable wallet list: nothing is offered.
    std::fs::create_dir_all(dir.path().join("keystore")).unwrap();
    std::fs::write(dir.path().join("keystore").join("operator.json"), "{}").unwrap();
    let unread = recipient_check(&s, Address::repeat_byte(0x77)).await;
    let fix = unread.fix.unwrap();
    assert_eq!(fix.action, crate::held_addresses::UNREADABLE);
    assert!(fix.params.get("calldata").is_none());
}
