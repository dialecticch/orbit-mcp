//! The binding carries the settings snapshot; the saved review must show exactly it;
//! the status read reports it without writing.
use super::*;
use crate::settings_consent::{Approval, Entry, How, Kind, OwnerText, Section, Snapshot};

fn snapshot(root: B256) -> Snapshot {
    Snapshot::seal(
        root,
        vec![Entry {
            kind: Kind::GasTopUp,
            chain: "base".into(),
            chain_id: 8453,
            safe: Address::repeat_byte(0x5a),
            revision: "0xrev".into(),
            approval: Approval::WithThisBatch,
            values: serde_json::json!({}),
            position_ids: vec![],
            removed_position_ids: vec![],
            leaf_digest: B256::ZERO,
        }],
        OwnerText {
            heading: consent::HEADING.into(),
            lead: consent::LEAD.into(),
            sections: vec![Section {
                kind: Kind::GasTopUp,
                title: "Gas top-ups on Base".into(),
                rows: vec![],
                note: None,
            }],
        },
    )
    .unwrap()
}

#[test]
fn the_saved_review_must_show_exactly_the_bound_settings() {
    let s = snapshot(B256::repeat_byte(1));
    let shown = serde_json::to_string(&s.review()).unwrap();
    validate_review(None, None).unwrap();
    validate_review(Some("null"), None).unwrap();
    validate_review(Some(&shown), Some(&s)).unwrap();
    let other = snapshot(B256::repeat_byte(2));
    assert!(
        validate_review(Some(&shown), Some(&other)).is_err(),
        "digest mismatch"
    );
    assert!(
        validate_review(None, Some(&s)).is_err(),
        "bound settings never shown"
    );
    assert!(validate_review(Some("null"), Some(&s)).is_err());
    assert!(
        validate_review(Some(&shown), None).is_err(),
        "shown settings never bound"
    );
}

#[test]
fn a_legacy_binding_keeps_its_exact_bytes_and_reads_as_no_settings() {
    let legacy = super::super::tests::binding_for_tests();
    assert!(legacy.settings.is_none());
    let bytes = serde_json::to_vec(&legacy).unwrap();
    assert!(
        serde_json::from_slice::<serde_json::Value>(&bytes)
            .unwrap()
            .get("settings")
            .is_none()
    );
    let back: super::super::Binding = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(serde_json::to_vec(&back).unwrap(), bytes);
    let mut carried = legacy;
    carried.settings = Some(snapshot(B256::repeat_byte(1)));
    let back: super::super::Binding =
        serde_json::from_slice(&serde_json::to_vec(&carried).unwrap()).unwrap();
    assert_eq!(back.settings, carried.settings);
}

#[test]
fn the_status_reports_pending_adoption_without_writing() {
    let state = tempfile::tempdir().unwrap();
    assert!(status(state.path(), None).is_null());
    let safe = Address::repeat_byte(0x5a);
    let draft = crate::gas_top_up::save_scoped(
        state.path(),
        "base",
        crate::gas_top_up::defaults("base").unwrap(),
        Some(safe),
    )
    .unwrap();
    let mut s = snapshot(B256::repeat_byte(1));
    s.entries[0].revision = draft.revision.clone();
    let before = std::fs::read_dir(state.path()).unwrap().count();
    let read = status(state.path(), Some(&s));
    assert_eq!(read["kinds"], serde_json::json!(["gas_top_up"]));
    assert_eq!(read["adoption_pending"], true);
    assert_eq!(read["digest"], serde_json::json!(s.digest));
    assert_eq!(
        std::fs::read_dir(state.path()).unwrap().count(),
        before,
        "a read never writes"
    );
    consent::write_ledger(
        state.path(),
        safe,
        Kind::GasTopUp,
        "base",
        &consent::LedgerRow {
            revision: draft.revision,
            how: How::SignedBatch,
            safe_tx_hash: None,
            root: None,
            at: 0,
            draft_moved_on: false,
        },
    )
    .unwrap();
    assert_eq!(status(state.path(), Some(&s))["adoption_pending"], false);
}

#[test]
fn a_tampered_or_foreign_root_record_refuses_the_binding() {
    let state = tempfile::tempdir().unwrap();
    let safe = Address::repeat_byte(0x5a);
    let s = snapshot(B256::repeat_byte(1));
    consent::record_for_root(state.path(), "base-safe", &s).unwrap();
    assert_eq!(
        composed_settings(state.path(), "base-safe", s.root, safe, 8453).unwrap(),
        Some(s.clone())
    );
    assert!(
        composed_settings(
            state.path(),
            "base-safe",
            s.root,
            Address::repeat_byte(1),
            8453
        )
        .is_err()
    );
    assert_eq!(
        composed_settings(state.path(), "base-safe", B256::repeat_byte(9), safe, 8453).unwrap(),
        None
    );
}

/// The shown words themselves must be the sealed ones, not just the digest.
#[test]
fn a_review_with_the_right_digest_but_other_words_is_refused() {
    let s = snapshot(B256::repeat_byte(1));
    let mut shown = s.review();
    shown["owner_text"]["lead"] = serde_json::json!("Something else.");
    assert!(validate_review(Some(&shown.to_string()), Some(&s)).is_err());
    let mut entries = s.review();
    entries["entries"][0]["revision"] = serde_json::json!("0xother");
    assert!(validate_review(Some(&entries.to_string()), Some(&s)).is_err());
}

/// Adoption runs only after the "binding changed" re-check.
#[test]
fn adoption_follows_the_binding_recheck() {
    let src = include_str!("../finalize_setup.rs");
    let check = src
        .find("if finalized && !b.finalized && std::fs::read(&path).map_err(err)? != bytes")
        .unwrap();
    let adopt = src
        .find("self.adopt_bound_settings(machine, &b, &lib)")
        .unwrap();
    assert!(check < adopt);
}
