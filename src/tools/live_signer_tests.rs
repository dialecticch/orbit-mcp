//! The portfolio poller reads the operator signer live, not a copy taken at start.

use alloy::primitives::Address;

use super::tests::offline_service;

/// A signer configured after the poller started is used by the next poll's valuation call
/// (as `from`) and by the claim leg (as its wallet).
#[cfg(feature = "write")]
#[tokio::test]
async fn a_signer_configured_after_the_poller_started_is_used_by_the_next_poll() {
    use alloy::{network::EthereumWallet, signers::local::PrivateKeySigner};

    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;
    // The handle `spawn_poller` passes, taken while no signer is configured.
    let live = svc.live_signer();
    let cfg = svc.settings().machines["demo"].clone();
    assert_eq!(
        cfg.operator_address, None,
        "fixture has no configured operator"
    );
    assert_eq!(live.read_operator(&cfg), None);
    assert!(live.cctp_claim_wallet().is_none());

    // The keystore is created later in the same process, the way
    // `refresh_state` swaps the signer cell.
    let key = PrivateKeySigner::random();
    let operator = key.address();
    {
        let mut cell = svc.inner.signer.write().unwrap();
        cell.wallet = Some(EthereumWallet::from(key));
        cell.operator_address = Some(operator);
    }

    assert_eq!(
        live.read_operator(&cfg),
        Some(operator),
        "the next poll's valuation call carries the new operator as `from`"
    );
    let wallet = live
        .cctp_claim_wallet()
        .expect("the claim leg gets the new wallet");
    assert_eq!(
        <EthereumWallet as alloy::network::NetworkWallet<alloy::network::Ethereum>>::default_signer_address(&wallet),
        operator
    );

    // A configured operator still wins over the signer.
    let configured = Address::repeat_byte(0x44);
    let mut pinned = cfg.clone();
    pinned.operator_address = Some(configured);
    assert_eq!(live.read_operator(&pinned), Some(configured));
}

/// The read-only build has no signer, now or later.
#[cfg(not(feature = "write"))]
#[tokio::test]
async fn the_read_only_build_never_has_a_poller_signer() {
    let dir = tempfile::tempdir().unwrap();
    let svc = offline_service(dir.path()).await;
    let live = svc.live_signer();
    let mut cfg = svc.settings().machines["demo"].clone();
    assert_eq!(live.read_operator(&cfg), None);
    // A configured operator is still used for the reads.
    let configured = Address::repeat_byte(0x44);
    cfg.operator_address = Some(configured);
    assert_eq!(live.read_operator(&cfg), Some(configured));
}
