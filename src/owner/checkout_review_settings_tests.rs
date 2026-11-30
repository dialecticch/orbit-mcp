//! A checkout review shows the settings its frozen root binding carries.
use super::*;
use crate::settings_consent::{Approval, Entry, Kind, OwnerText, Snapshot};

fn snapshot(root: B256) -> Snapshot {
    Snapshot::seal(
        root,
        vec![Entry {
            kind: Kind::TokenTransfers,
            chain: "base".into(),
            chain_id: 8453,
            safe: alloy::primitives::Address::repeat_byte(1),
            revision: "0xr".into(),
            approval: Approval::WithThisBatch,
            values: json!({}),
            position_ids: vec![],
            removed_position_ids: vec![],
            leaf_digest: B256::ZERO,
        }],
        OwnerText {
            heading: crate::settings_consent::HEADING.into(),
            lead: crate::settings_consent::LEAD.into(),
            sections: vec![],
        },
    )
    .unwrap()
}

#[test]
fn the_review_carries_the_bound_settings_and_fails_closed_on_a_bad_record() {
    let root = B256::repeat_byte(4);
    let s = snapshot(root);
    let binding = json!({"settings": s});
    let shown = settings_review(Some(&binding), Some(root));
    assert_eq!(shown["digest"], json!(s.digest));
    assert_eq!(
        shown["owner_text"]["heading"],
        crate::settings_consent::HEADING
    );
    assert!(shown["entries"][0].get("values").is_none());
    // No binding, or a binding without settings: nothing to show or block.
    assert!(settings_review(None, Some(root)).is_null());
    assert!(settings_review(Some(&json!({})), Some(root)).is_null());
    // A broken seal or another root: no words, so the page refuses to approve.
    let mut tampered = s.clone();
    tampered.owner_text.lead = "something else".into();
    for (binding, root) in [
        (json!({"settings": tampered}), Some(root)),
        (json!({"settings": s}), Some(B256::repeat_byte(5))),
        (json!({"settings": {"version": 1}}), Some(root)),
    ] {
        let blocked = settings_review(Some(&binding), root);
        assert!(blocked["owner_text"].is_null());
        assert_eq!(blocked["entries"], json!([]));
    }
}
