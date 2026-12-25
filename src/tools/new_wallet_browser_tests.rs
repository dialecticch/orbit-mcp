//! The browser connection right after setup: Orbit's references' settled block doesn't have the
//! wallet yet. The sign-in, the report and the pause then compare Orbit's own setup record with a
//! recent block; nothing else does.
use alloy::primitives::Address;

use super::super::owner_chat_steps_tests::{NORTH, owner, sign, signed_service_stub, stranger};
use super::*;
use crate::onboard::owner_pin::{self, OwnerPin, PinSource};
use crate::onboard::reference_rpc::set_test_references;
use crate::onboard::rpc_stub_tests_support::{self as rpc, Stub};
use crate::portal::pairing::Refusal;

const LOGIN: &str = "a sign-in text";

fn just_made(stub: &Stub) {
    let mut st = stub.lock().unwrap();
    st.head = 100;
    st.made_at = Some((NORTH, 95));
    st.final_block = Some((90, 1_080));
    st.timestamp = chrono::Utc::now().timestamp().unsigned_abs();
}

fn record(dir: &std::path::Path, owners: &[Address], threshold: u64, source: PinSource) {
    let pin = OwnerPin::new(8453, NORTH, owners, threshold, source).unwrap();
    owner_pin::save_first(dir, "base", &pin).unwrap();
}

/// Orbit with a wallet made after the settled block and this record of it.
async fn orbit(
    dir: &std::path::Path,
    recorded: &[Address],
    threshold: u64,
    source: PinSource,
) -> (Service, Stub) {
    record(dir, recorded, threshold, source);
    let (svc, stub) = signed_service_stub(dir, &[("north", NORTH, vec![owner().address()])]).await;
    just_made(&stub);
    (svc, stub)
}

async fn sign_in(svc: &Service) -> Result<Address, Refusal> {
    let sig = hex::decode(&sign(&owner(), LOGIN).await[2..]).unwrap();
    svc.portal_owner(LOGIN, &sig, None).await
}

async fn refused_everywhere(svc: &Service) {
    assert_eq!(sign_in(svc).await, Err(Refusal::OwnersUnread));
    assert_eq!(svc.portal_owned_safes(owner().address()).await, Err(()));
    assert!(matches!(
        svc.portal_unconfirmed().await,
        Some(Unconfirmed::TooNew {
            settled_age_s: Some(1_080..1_200)
        })
    ));
}

#[tokio::test]
async fn a_browser_connects_right_after_setup() {
    for source in [PinSource::SetupBatch, PinSource::QuickSetupReceipt] {
        let dir = tempfile::tempdir().unwrap();
        let (svc, _) = orbit(dir.path(), &[owner().address()], 1, source).await;
        assert_eq!(svc.portal_unconfirmed().await, None);
        assert_eq!(sign_in(&svc).await, Ok(owner().address()));
        // What the report and the pause ask first.
        assert_eq!(
            svc.portal_owned_safes(owner().address()).await,
            Ok(vec!["north".to_owned()])
        );
        assert_eq!(
            svc.portal_owned_safes(stranger().address()).await,
            Ok(Vec::new())
        );
        let sig = hex::decode(&sign(&stranger(), LOGIN).await[2..]).unwrap();
        assert_eq!(
            svc.portal_owner(LOGIN, &sig, None).await,
            Err(Refusal::NotOwner)
        );
    }
}

/// The report and the pause both ask `portal_owned_safes`, so what holds for it holds for them.
#[test]
fn the_report_and_the_pause_ask_the_same_check() {
    for src in [
        include_str!("portal_link.rs"),
        include_str!("portal_pause.rs"),
    ] {
        assert_eq!(
            src.matches("self.portal_owned_safes(owner).await").count(),
            1
        );
    }
}

#[tokio::test]
async fn a_record_that_differs_does_not_connect() {
    let (o, s) = (owner().address(), stranger().address());
    for (recorded, threshold) in [(vec![s], 1), (vec![o, s], 1), (vec![o, s], 2)] {
        let dir = tempfile::tempdir().unwrap();
        let (svc, _) = orbit(dir.path(), &recorded, threshold, PinSource::SetupBatch).await;
        refused_everywhere(&svc).await;
    }
}

/// The same owner, but the chain asks for more approvals than the record.
#[tokio::test]
async fn another_number_of_approvals_does_not_connect() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, stub) = orbit(dir.path(), &[owner().address()], 1, PinSource::SetupBatch).await;
    stub.lock()
        .unwrap()
        .owners
        .insert(NORTH, (vec![owner().address()], 2));
    refused_everywhere(&svc).await;
}

/// Only a wallet this Orbit set up itself.
#[tokio::test]
async fn a_wallet_not_set_up_here_does_not_connect_early() {
    for source in [PinSource::Reference, PinSource::OwnerPage] {
        let dir = tempfile::tempdir().unwrap();
        let (svc, _) = orbit(dir.path(), &[owner().address()], 1, source).await;
        refused_everywhere(&svc).await;
    }
    // And one with no record at all.
    let dir = tempfile::tempdir().unwrap();
    let (svc, _) = orbit(dir.path(), &[owner().address()], 1, PinSource::SetupBatch).await;
    std::fs::remove_file(owner_pin::path(dir.path(), 8453, NORTH)).unwrap();
    refused_everywhere(&svc).await;
}

#[tokio::test]
async fn one_reference_alone_does_not_connect() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, stub) = orbit(dir.path(), &[owner().address()], 1, PinSource::SetupBatch).await;
    set_test_references(vec![rpc::serve(stub).await]);
    refused_everywhere(&svc).await;
}

/// Once the settled block has the wallet, only that block counts, also when a newer one would
/// agree with the record.
#[tokio::test]
async fn the_settled_block_decides_once_it_has_the_wallet() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, stub) = orbit(dir.path(), &[owner().address()], 1, PinSource::SetupBatch).await;
    {
        let mut st = stub.lock().unwrap();
        st.made_at = Some((NORTH, 80));
        st.owners.insert(NORTH, (vec![stranger().address()], 1));
        st.owners_from = Some((95, vec![owner().address()]));
    }
    assert_eq!(sign_in(&svc).await, Err(Refusal::OwnersUnread));
    assert_eq!(svc.portal_owned_safes(owner().address()).await, Err(()));
    assert_eq!(svc.portal_unconfirmed().await, Some(Unconfirmed::Unread));
}

/// The step that changes connections from chat keeps the settled block.
#[tokio::test]
async fn other_approvals_still_wait_for_the_settled_block() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, _) = orbit(dir.path(), &[owner().address()], 1, PinSource::SetupBatch).await;
    let named = svc.named_safes(&["north".to_owned()]).unwrap();
    assert_eq!(
        svc.owners_of(&named, true).await.unwrap_err().code,
        OWNERS_UNREADABLE.code
    );
}

/// No link is made, and an earlier one is left as it is.
#[tokio::test]
async fn no_link_is_made_for_a_wallet_not_confirmed_yet() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, stub) = orbit(dir.path(), &[owner().address()], 1, PinSource::SetupBatch).await;
    set_test_references(vec![rpc::serve(stub).await]);
    let e = svc
        .portal_link(rmcp::handler::server::wrapper::Parameters(
            Default::default(),
        ))
        .await
        .unwrap_err();
    assert!(
        e.message.starts_with(
            "Orbit can't confirm this wallet yet, so I can't give you a link right now."
        )
    );
    let d = e.data.unwrap();
    assert_eq!(d["code"], "wallet_not_confirmed");
    assert_eq!(d["link_created"], false);
    assert!(d["try_again_minutes"].as_u64().unwrap() >= 18);
    assert!(crate::portal::pairing::leftover_code(dir.path()).is_none());
}
