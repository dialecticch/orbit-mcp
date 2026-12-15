//! The market list a batch carries, approved by signature.
use super::*;
use crate::settings_consent::{
    AdoptContext, AdoptOutcome, Approval, DraftFacts, Entry, How, Kind, RowStatus, RowsContext,
    Store, read_ledger,
};

fn snapshot() -> Snapshot {
    let read = |name: &str| -> Value {
        serde_json::from_str(
            &std::fs::read_to_string(format!(
                "{}/tests/fixtures/hyperliquid-markets/{name}.json",
                env!("CARGO_MANIFEST_DIR")
            ))
            .unwrap(),
        )
        .unwrap()
    };
    parse_snapshot("", &read("perpDexs"), &read("meta"), &read("spotMeta")).unwrap()
}
fn market(s: &Snapshot, name: &str) -> MarketRef {
    s.candidates
        .iter()
        .find(|c| c.market.name == name)
        .unwrap()
        .market
        .clone()
}
fn safe() -> Address {
    Address::repeat_byte(1)
}
fn entry(d: &Draft) -> Entry {
    Entry {
        kind: Kind::PerpMarkets,
        chain: CHAIN.into(),
        chain_id: 999,
        safe: safe(),
        revision: d.revision.clone(),
        approval: Approval::WithThisBatch,
        values: bound_values(d),
        position_ids: vec![],
        removed_position_ids: vec![],
        leaf_digest: B256::ZERO,
    }
}
fn ctx() -> AdoptContext {
    AdoptContext {
        how: How::SignedBatch,
        safe_tx_hash: None,
        root: B256::repeat_byte(3),
        at: 1,
    }
}

#[test]
fn a_saved_list_is_reviewable_without_a_chat_confirmation() {
    let dir = tempfile::tempdir().unwrap();
    let s = snapshot();
    let d = save_at_root(
        dir.path(),
        safe(),
        "hash".into(),
        &[market(&s, "SOL")],
        &s,
        B256::ZERO,
        false,
    )
    .unwrap();
    assert!(require_confirmed(&d).is_err());
    require_reviewable(&d, Some(&d.revision)).unwrap();
    assert!(
        require_reviewable(&d, None).is_err(),
        "the revision stays a freshness guard"
    );
    assert!(require_reviewable(&d, Some("other")).is_err());
    assert_eq!(
        reviewable_revision(dir.path(), safe()),
        Some(d.revision.clone())
    );
    // Baseline and live-metadata checks are unchanged.
    assert!(validate_baseline(&d, B256::repeat_byte(9)).is_err());
    let (dx, mut m, sp) = (
        serde_json::from_str::<Value>(include_str!(
            "../tests/fixtures/hyperliquid-markets/perpDexs.json"
        ))
        .unwrap(),
        serde_json::from_str::<Value>(include_str!(
            "../tests/fixtures/hyperliquid-markets/meta.json"
        ))
        .unwrap(),
        serde_json::from_str::<Value>(include_str!(
            "../tests/fixtures/hyperliquid-markets/spotMeta.json"
        ))
        .unwrap(),
    );
    m["universe"][5]["szDecimals"] = json!(3);
    assert!(validate_current(&d, "hash", &parse_snapshot("", &dx, &m, &sp).unwrap()).is_err());
    skip(dir.path(), safe(), "hash".into(), false).unwrap();
    assert_eq!(reviewable_revision(dir.path(), safe()), None);
    let skipped = load(dir.path(), safe()).unwrap().unwrap();
    assert!(require_reviewable(&skipped, Some(&skipped.revision)).is_err());
}

#[test]
fn adoption_marks_the_signed_revision_once_and_never_a_newer_one() {
    let dir = tempfile::tempdir().unwrap();
    let s = snapshot();
    let d = save_at_root(
        dir.path(),
        safe(),
        "hash".into(),
        &[market(&s, "SOL")],
        &s,
        B256::ZERO,
        false,
    )
    .unwrap();
    assert_eq!(
        STORE.draft_facts(dir.path(), CHAIN, safe()).unwrap(),
        DraftFacts::Saved {
            revision: d.revision.clone(),
        }
    );
    assert_eq!(
        adopt_scoped(dir.path(), &entry(&d), &ctx()).unwrap(),
        AdoptOutcome::Adopted
    );
    require_confirmed(&load(dir.path(), safe()).unwrap().unwrap()).unwrap();
    assert_eq!(
        adopt_scoped(dir.path(), &entry(&d), &ctx()).unwrap(),
        AdoptOutcome::AlreadyAdopted
    );
    assert_eq!(
        read_ledger(dir.path(), safe(), Kind::PerpMarkets, CHAIN)
            .unwrap()
            .unwrap()
            .how,
        How::SignedBatch
    );
    let newer = save_at_root(
        dir.path(),
        safe(),
        "hash".into(),
        &[],
        &s,
        B256::ZERO,
        false,
    )
    .unwrap();
    assert_eq!(
        adopt_scoped(dir.path(), &entry(&d), &ctx()).unwrap(),
        AdoptOutcome::DraftChanged
    );
    assert_eq!(load(dir.path(), safe()).unwrap().unwrap(), newer);
    let mut forged = entry(&newer);
    forged.values["package_hash"] = json!("other");
    assert!(adopt_scoped(dir.path(), &forged, &ctx()).is_err());
}

#[test]
fn rows_name_each_market_and_carry_the_leverage_sentence() {
    let position = |asset: &str, scale: &str, label: &str| CaliberPosition {
        position_id: asset.into(),
        group_id: "0".into(),
        description: label.into(),
        instruction_key: "hyperliquid-perp".into(),
        vars: [
            ("asset".into(), asset.into()),
            ("sz_scale_factor".into(), scale.into()),
            ("label".into(), label.into()),
        ]
        .into(),
        position_tokens: vec![],
        tags: vec![],
        source: SOURCE.into(),
        also_from: Vec::new(),
    };
    let dir = tempfile::tempdir().unwrap();
    let s = snapshot();
    let d = save_at_root(
        dir.path(),
        safe(),
        "hash".into(),
        &[market(&s, "BTC"), market(&s, "SOL")],
        &s,
        B256::ZERO,
        false,
    )
    .unwrap();
    let ctx = RowsContext {
        chain: CHAIN.into(),
        chain_id: 999,
        values: Some(bound_values(&d)),
        leverage_sentence: Some("Leverage is not limited.".into()),
        ..Default::default()
    };
    let mut cash = position("0", "1000", "cash");
    cash.instruction_key = "hyperliquid-deposit".into();
    let section = rows(
        &[
            position("0", "1000", "BTC"),
            position("1", "10000", "ETH perpetual (USDC margin)"),
            cash.clone(),
        ],
        &[
            position("0", "1000", "BTC"),
            position("5", "1000000", "SOL"),
            cash,
        ],
        &ctx,
    );
    assert_eq!(section.title, "Trading markets on HyperEVM");
    let got: Vec<_> = section
        .rows
        .iter()
        .map(|r| (r.text.as_str(), r.status))
        .collect();
    assert_eq!(
        got,
        vec![
            ("BTC perpetual, USDC margin", RowStatus::Kept),
            ("SOL perpetual, USDC margin", RowStatus::Added),
            ("No more trading in ETH.", RowStatus::Removed),
        ]
    );
    assert_eq!(section.note.as_deref(), Some("Leverage is not limited."));
    assert!(!STORE.owns(&{
        let mut c = position("0", "1", "x");
        c.instruction_key = "hyperliquid-deposit".into();
        c
    }));
}

/// The signer choice is a package setting on the market draft. The
/// default keeps every earlier revision; declining changes the revision,
/// rides the batch's bound values and shows as a plain row.
#[test]
fn the_signer_choice_is_bound_into_the_batch_and_keeps_old_revisions() {
    let dir = tempfile::tempdir().unwrap();
    let s = snapshot();
    let with = save_at_root(
        dir.path(),
        safe(),
        "hash".into(),
        &[market(&s, "SOL")],
        &s,
        B256::ZERO,
        false,
    )
    .unwrap();
    // An absent choice is the old shape: no field, the v1 revision.
    let raw = std::fs::read_to_string(
        dir.path()
            .join("perp-market-drafts")
            .join(format!("999-{:x}.json", safe())),
    )
    .unwrap();
    assert!(!raw.contains("without_signer"), "{raw}");
    assert!(bound_values(&with).get("without_signer").is_none());
    assert!(declined_step_packages(Some(&with)).is_empty());
    let without = save_at_root(
        dir.path(),
        safe(),
        "hash".into(),
        &[market(&s, "SOL")],
        &s,
        B256::ZERO,
        true,
    )
    .unwrap();
    assert_ne!(with.revision, without.revision);
    assert_eq!(load(dir.path(), safe()).unwrap().unwrap(), without);
    require_reviewable(&without, Some(&without.revision)).unwrap();
    assert_eq!(bound_values(&without)["without_signer"], true);
    assert_eq!(
        declined_step_packages(Some(&without)),
        // Whichever perps template id is installed.
        [PACKAGE.to_string(), ORBIT_PRO_PERPS.to_string()].into()
    );
    // An agent's skip keeps the owner's decline; the owner's own skip (Cancel changes) declines
    // nothing (it composes nothing).
    skip(dir.path(), safe(), "hash".into(), false).unwrap();
    assert!(!declined_step_packages(load(dir.path(), safe()).unwrap().as_ref()).is_empty());
    skip(dir.path(), safe(), "hash".into(), true).unwrap();
    assert!(declined_step_packages(load(dir.path(), safe()).unwrap().as_ref()).is_empty());
    // The choice is shown.
    let section = rows(
        &[],
        &[],
        &RowsContext {
            chain: CHAIN.into(),
            chain_id: 999,
            values: Some(bound_values(&without)),
            ..Default::default()
        },
    );
    assert_eq!(section.rows.last().unwrap().text, WITHOUT_SIGNER_CHOICE);
    // Adoption checks the bound values, choice included.
    let mut tampered = entry(&without);
    tampered.values["without_signer"] = serde_json::json!(false);
    save_at_root(
        dir.path(),
        safe(),
        "hash".into(),
        &[market(&s, "SOL")],
        &s,
        B256::ZERO,
        true,
    )
    .unwrap();
    assert!(adopt_scoped(dir.path(), &tampered, &ctx()).is_err());
}

/// A list saved before the network had a root stays valid across the
/// add-network setup root, which carries no perps-package position. Any perps
/// position in the new root, or any other baseline, still asks again.
#[test]
fn a_list_saved_before_the_first_root_survives_a_setup_root_without_perps() {
    let position = |source: &str| CaliberPosition {
        position_id: "1".into(),
        group_id: "0".into(),
        description: "x".into(),
        instruction_key: "transfer".into(),
        vars: Default::default(),
        position_tokens: vec![],
        tags: vec![],
        source: source.into(),
        also_from: Vec::new(),
    };
    let dir = tempfile::tempdir().unwrap();
    let s = snapshot();
    let d = save_at_root(
        dir.path(),
        safe(),
        "hash".into(),
        &[market(&s, "SOL")],
        &s,
        B256::ZERO,
        false,
    )
    .unwrap();
    let setup_root = B256::repeat_byte(0x25);
    let setup = [
        position("package:dialectic/erc20-transfers"),
        position("package:dialectic/gas-top-up"),
    ];
    validate_baseline_on(&d, setup_root, &setup).unwrap();
    validate_baseline_on(&d, B256::ZERO, &[]).unwrap();
    // The revision shown is unchanged: nothing to save again.
    require_reviewable(&d, Some(&d.revision)).unwrap();
    // A root that already carries a perps-package position is a change.
    for source in [SOURCE, "package:dialectic/orbit-pro-perps"] {
        let mut with_perps = setup.to_vec();
        with_perps.push(position(source));
        assert!(
            validate_baseline_on(&d, setup_root, &with_perps).is_err(),
            "{source}"
        );
    }
    // A list saved on a real root still needs that exact root.
    let later = save_at_root(
        dir.path(),
        safe(),
        "hash".into(),
        &[market(&s, "SOL")],
        &s,
        setup_root,
        false,
    )
    .unwrap();
    validate_baseline_on(&later, setup_root, &setup).unwrap();
    assert!(validate_baseline_on(&later, B256::repeat_byte(9), &setup).is_err());
    assert!(validate_baseline_on(&later, B256::ZERO, &[]).is_err());
}
