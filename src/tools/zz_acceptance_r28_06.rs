//! Adversarial cases for handoff status, credential binding and quote rails.
use super::onboard_tools::{credential_state, handoff_state};
use crate::credentials::{CredentialRead, CredentialStore};
use crate::onboard::last_run::BroadcastRecord;
use alloy::primitives::Address;

fn broadcast(step: &str, state: &str) -> BroadcastRecord {
    BroadcastRecord {
        step: step.into(),
        state: state.into(),
        tx_hash: Some("0xabc".into()),
        detail: String::new(),
        at_unix: 1,
        nonce: None,
    }
}

/// Case 1: a typed failure persisted for another step is filtered before the
/// handoff fact is derived (the status tool keeps only `ownership_transferred`
/// records), so it can never read as a pending handoff.
#[test]
fn stale_record_for_another_step_never_reads_as_pending_handoff() {
    let stale = broadcast("mandate_signed", "unconfirmed");
    let filtered = Some(&stale).filter(|b| b.step == "ownership_transferred");
    assert!(filtered.is_none());
    assert_eq!(
        handoff_state(false, true, filtered, Some(true)),
        "not_started"
    );
    // And a receipt always wins over any record.
    assert_eq!(
        handoff_state(
            true,
            true,
            Some(&broadcast("ownership_transferred", "unconfirmed")),
            Some(false)
        ),
        "confirmed"
    );
}

/// Case 2: the process died while waiting; the transfer then mined. On reload
/// no receipt was ever written, the sidecar still says `unconfirmed`, but the
/// live owner read shows the operator is no longer an owner. The status must
/// advance, never hold the person at "do not send it again" forever.
#[test]
fn finding_live_owner_evidence_must_advance_a_stale_unconfirmed_broadcast() {
    let state = handoff_state(
        false,
        true,
        Some(&broadcast("ownership_transferred", "unconfirmed")),
        Some(false),
    );
    assert_eq!(
        state, "confirmed",
        "operator is no longer an owner: the chain outranks the stale record"
    );
}

/// Case 3: a key bound to another Safe is `wrong_safe_only`; a legacy unscoped
/// key is not an exact binding, so reuse is not assumed.
#[test]
fn wrong_safe_key_is_never_reuse() {
    assert_eq!(
        credential_state(&CredentialRead::Missing, true, false),
        "wrong_safe_only"
    );
}
#[test]
fn finding_legacy_unscoped_key_is_not_this_safes_entitlement() {
    assert_eq!(
        credential_state(&CredentialRead::LegacyUnscoped, false, false),
        "legacy_unscoped",
        "legacy unscoped scope must never read as this Safe's credential"
    );
}

/// Case 4: a corrupt credential file for this exact Safe. The store says a
/// corrupt file is an error, never an absence; the status seam must not turn
/// it into `missing`, because `missing` opens the quote review (a purchase).
#[test]
fn corrupt_scoped_credential_is_typed_unreadable_by_the_store() {
    let dir = tempfile::tempdir().unwrap();
    let store = CredentialStore::new(dir.path().to_path_buf());
    let safe = Address::repeat_byte(0x11);
    let path = dir.path().join(format!(
        "dialectic__{}.json",
        format!("{safe:?}").to_lowercase()
    ));
    std::fs::write(&path, b"{not json").unwrap();
    assert!(
        store.get_for_safe("dialectic", safe).is_err(),
        "the store reports corruption"
    );
    // The bare key lookup still answers None; the typed read keeps the corruption.
    assert!(store.key_for_safe("dialectic", safe).is_none());
    assert!(store.any_credential().is_none());
    assert!(matches!(
        store.read_for_safe("dialectic", safe),
        CredentialRead::Unreadable(_)
    ));
    assert_eq!(
        credential_state(&CredentialRead::Missing, false, false),
        "missing"
    );
}
#[test]
fn finding_corrupt_credential_must_be_typed_not_missing() {
    let dir = tempfile::tempdir().unwrap();
    let store = CredentialStore::new(dir.path().to_path_buf());
    let safe = Address::repeat_byte(0x11);
    let path = dir.path().join(format!(
        "dialectic__{}.json",
        format!("{safe:?}").to_lowercase()
    ));
    std::fs::write(&path, b"{not json").unwrap();
    let read = store.read_for_safe("dialectic", safe);
    let any_other = store.any_credential().is_some();
    assert_eq!(
        credential_state(&read, any_other, false),
        "unreadable",
        "an unreadable credential for this Safe must not open the quote review"
    );
}

/// Case 5: a Safe on a network without a credential rail asks for a quote.
/// Chat (native tool) and the wizard (HTTP) both reach `get_credential_quote`
/// on the same Service; the answer must be the typed no-rail status with the
/// person-facing sentence, nothing requested or paid, and the same sentence
/// the wizard shows as `issuance_unavailable`.
#[cfg(feature = "write")]
#[tokio::test]
async fn no_rail_network_quote_is_typed_and_identical_on_every_surface() {
    use crate::tools::Service;
    use rmcp::handler::server::wrapper::Parameters;
    let dir = tempfile::tempdir().unwrap();
    let mut settings: crate::settings::Settings = toml::from_str(&format!(
        "[mcp]\nposition_index_db = {:?}\naudit_log = {:?}\n[rpc_urls]\nhyperevm = \"http://127.0.0.1:1\"\n[safes.demo]\nchain = \"hyperevm\"\nsafe = \"0x1111111111111111111111111111111111111111\"\nmodule = \"0x2222222222222222222222222222222222222222\"\n",
        dir.path().join("t.db"),
        dir.path().join("audit.jsonl")
    ))
    .unwrap();
    settings.state_dir = Some(dir.path().to_path_buf());
    settings.owner.token_file = dir.path().join("owner-token");
    settings.config_path = Some(dir.path().join("config.toml"));
    let svc = Service::new(settings).await.unwrap();
    let identity = crate::watchdog_settings::Identity {
        safe: "demo".into(),
        expected_safe: Address::repeat_byte(0x11),
        expected_chain_id: 999,
    };
    let r = svc
        .get_credential_quote(Parameters(identity))
        .await
        .expect("a no-rail network is an answer, not an error");
    let text = r.content[0].as_text().unwrap().text.clone();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["status"], "unavailable_on_chain", "{v}");
    assert_eq!(v["credential_available"], false);
    assert_eq!(v["issuance_chain"], "base");
    let notice = crate::credentials::unavailable_on_chain_notice("hyperevm").unwrap();
    assert_eq!(
        v["reason"], notice,
        "chat and wizard read the same sentence"
    );
    assert!(
        v["next"]
            .as_str()
            .unwrap()
            .contains("Nothing was requested or paid"),
        "{v}"
    );
    for key in ["amount", "recipient", "pay", "acquire"] {
        assert!(
            v.get(key).is_none(),
            "no payment field `{key}` on a no-rail quote: {v}"
        );
    }
    // Wrong expected Safe for the same machine is refused before any notice.
    let wrong = crate::watchdog_settings::Identity {
        safe: "demo".into(),
        expected_safe: Address::repeat_byte(0x99),
        expected_chain_id: 999,
    };
    assert!(svc.get_credential_quote(Parameters(wrong)).await.is_err());
}
