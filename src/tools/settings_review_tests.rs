//! The snapshot a composition seals.
use super::*;
use crate::compose::CaliberPosition;
use crate::settings_consent::{Approval, Bound, Composition, How, RowStatus, RowsContext};
use alloy::primitives::Address;

const VAULT_A: &str = "139413950872178327618780794029720272648";
const VAULT_B: &str = "124950897666043067778490963210168271104";
const OP: &str = "0x0000000000000000000000000000000000000011";
const GUARD: &str = "0x0000000000000000000000000000000000000022";

async fn library() -> crate::instructions::InstructionLibrary {
    crate::instructions::InstructionLibrary::load(&crate::settings::RootfileSource::Local(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/base_rootfile.toml"
        )
        .into(),
    ))
    .await
    .unwrap()
}
fn gas(id: &str, to: &str, amount: &str) -> CaliberPosition {
    CaliberPosition {
        position_id: id.into(),
        group_id: "0".into(),
        description: "Gas".into(),
        instruction_key: "gas-top-up".into(),
        vars: [("to".into(), to.into()), ("amount".into(), amount.into())].into(),
        position_tokens: vec![],
        tags: vec![],
        source: "package:dialectic/gas-top-up".into(),
        also_from: Vec::new(),
    }
}
fn safe() -> Address {
    Address::repeat_byte(0x5a)
}
fn ctx() -> RowsContext {
    RowsContext {
        chain: "base".into(),
        chain_id: 8453,
        operator: OP.parse().ok(),
        guardian: GUARD.parse().ok(),
        ..Default::default()
    }
}

#[tokio::test]
async fn the_owner_text_and_entries_come_from_the_composed_positions() {
    let lib = library().await;
    let state = tempfile::tempdir().unwrap();
    let draft = crate::gas_top_up::save_scoped(
        state.path(),
        "base",
        crate::gas_top_up::defaults("base").unwrap(),
        Some(safe()),
    )
    .unwrap();
    let (values, approval) = crate::gas_top_up::bind_for_batch(&draft, "base", OP, GUARD).unwrap();
    assert_eq!(
        approval,
        Approval::WithThisBatch,
        "no chat confirmation needed"
    );
    let existing = vec![gas("1", "0x0000000000000000000000000000000000000044", "1")];
    let composed = vec![
        gas(VAULT_A, "${config.operator_address}", "500000000000000"),
        gas(VAULT_B, "${config.guardian_address}", "250000000000000"),
    ];
    let snap = crate::settings_consent::build_snapshot(Composition {
        root: lib.root(),
        chain_id: 8453,
        safe: safe(),
        existing: &existing,
        composed: &composed,
        library: &lib,
        bound: vec![Bound::gas(&values, approval)],
        skipped: vec![Kind::TokenTransfers],
        agent_skipped_markets: false,
        ctx: ctx(),
        also: Vec::new(),
    })
    .unwrap()
    .unwrap();
    snap.verify_seal().unwrap();
    let e = &snap.entries[0];
    assert_eq!(e.revision, draft.revision);
    assert_eq!(
        e.position_ids,
        vec![VAULT_B.to_string(), VAULT_A.to_string()]
    );
    assert_eq!(e.removed_position_ids, vec!["1".to_string()]);
    assert_eq!(
        e.leaf_digest,
        crate::settings_consent::leaf_digest(&lib, &e.position_ids)
    );
    crate::settings_consent::verify_live(e, &lib).unwrap();
    let text = &snap.owner_text;
    assert_eq!(text.heading, "Settings you approve with this transaction");
    assert!(text.lead.contains("a Safe smart wallet that you control"));
    assert_eq!(text.sections.len(), 2);
    let gas_rows = &text.sections[0].rows;
    assert_eq!(
        gas_rows.len(),
        3,
        "one row per composed position plus the removal"
    );
    assert!(
        gas_rows[0]
            .text
            .starts_with("0.0005 ETH each time to your agent wallet")
    );
    assert!(
        gas_rows[1]
            .text
            .starts_with("0.00025 ETH each time to your protection wallet")
    );
    assert_eq!(gas_rows[2].status, RowStatus::Removed);
    // The title is not repeated in the note.
    assert_eq!(text.sections[1].title, "Token transfers on Base");
    assert_eq!(
        text.sections[1].note.as_deref(),
        Some("Not changed by this approval.")
    );
    let review = snap.review();
    assert_eq!(review["entries"][0]["approval"], "with_this_batch");
    assert!(review["entries"][0].get("values").is_none());
    // A composition with no settings kind carries no snapshot.
    assert!(
        crate::settings_consent::build_snapshot(Composition {
            root: lib.root(),
            chain_id: 8453,
            safe: safe(),
            existing: &[],
            composed: &composed,
            library: &lib,
            bound: vec![],
            skipped: vec![],
            agent_skipped_markets: false,
            ctx: ctx(),
            also: Vec::new(),
        })
        .unwrap()
        .is_none()
    );
    let lines = snap.plain_lines();
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("Removed: No more gas top-ups to"))
    );
    assert!(lines.iter().any(|l| l.starts_with("New: 0.0005 ETH")));
}

#[test]
fn defaults_never_ride_without_a_saved_draft() {
    let refused = require_saved(Kind::GasTopUp, Ok(false)).unwrap_err();
    assert_eq!(refused.data.as_ref().unwrap()["code"], "settings_not_saved");
    assert_eq!(
        refused.data.as_ref().unwrap()["next_action"]["tool"],
        "save_gas_top_up_draft"
    );
    assert!(!refused.message.contains("confirm"));
    require_saved(Kind::TokenTransfers, Ok(true)).unwrap();
    assert!(
        require_saved(
            Kind::PerpMarkets,
            Err(crate::Error::InvalidParams("x".into()))
        )
        .is_err()
    );
}

#[tokio::test]
async fn an_unchanged_root_adopts_already_active_only_on_a_leaf_match() {
    let lib = library().await;
    let state = tempfile::tempdir().unwrap();
    let draft = crate::gas_top_up::save_scoped(
        state.path(),
        "base",
        crate::gas_top_up::defaults("base").unwrap(),
        Some(safe()),
    )
    .unwrap();
    let (values, approval) = crate::gas_top_up::bind_for_batch(&draft, "base", OP, GUARD).unwrap();
    let composed = vec![gas(
        VAULT_A,
        "${config.operator_address}",
        "500000000000000",
    )];
    let mut snap = crate::settings_consent::build_snapshot(Composition {
        root: lib.root(),
        chain_id: 8453,
        safe: safe(),
        existing: &composed,
        composed: &composed,
        library: &lib,
        bound: vec![Bound::gas(&values, approval)],
        skipped: vec![],
        agent_skipped_markets: false,
        ctx: ctx(),
        also: Vec::new(),
    })
    .unwrap()
    .unwrap();
    let mut mismatch = snap.clone();
    mismatch.entries[0].leaf_digest = alloy::primitives::B256::repeat_byte(1);
    assert!(adopt_already_active(state.path(), Some(&mismatch), &lib).is_empty());
    assert!(adopt_already_active(state.path(), None, &lib).is_empty());
    let rows = adopt_already_active(state.path(), Some(&snap), &lib);
    assert_eq!(
        rows[0].outcome,
        crate::settings_consent::AdoptOutcome::Adopted
    );
    let row = crate::settings_consent::read_ledger(state.path(), safe(), Kind::GasTopUp, "base")
        .unwrap()
        .unwrap();
    assert_eq!(row.how, How::AlreadyActive);
    let mut answer = serde_json::json!({"root_unchanged": true});
    with_adoption(&mut answer, &rows);
    assert_eq!(
        answer["owner_settings_summary"],
        "Your settings are active."
    );
    assert_eq!(answer["settings_adoption"][0]["outcome"], "adopted");
    snap.entries.clear();
    assert_eq!(next_with_relay("Next.".into(), Some(&snap)), "Next.");
}

fn snapshot_for(
    root: alloy::primitives::B256,
    chain: &str,
    chain_id: u64,
    safe: Address,
    revision: &str,
) -> crate::settings_consent::Snapshot {
    crate::settings_consent::Snapshot::seal(
        root,
        vec![crate::settings_consent::Entry {
            kind: Kind::GasTopUp,
            chain: chain.into(),
            chain_id,
            safe,
            revision: revision.into(),
            approval: Approval::WithThisBatch,
            values: serde_json::json!({}),
            position_ids: vec![],
            removed_position_ids: vec![],
            leaf_digest: alloy::primitives::B256::ZERO,
        }],
        crate::settings_consent::OwnerText {
            heading: crate::settings_consent::HEADING.into(),
            lead: crate::settings_consent::LEAD.into(),
            sections: vec![crate::settings_consent::Section {
                kind: Kind::GasTopUp,
                title: "Gas top-ups on Ethereum".into(),
                rows: vec![crate::settings_consent::Row {
                    text: "0.005 ETH each time to your agent wallet 0x1".into(),
                    status: RowStatus::Added,
                    address: None,
                    token: None,
                    detail: None,
                }],
                note: None,
            }],
        },
    )
    .unwrap()
}

/// Settings edited between compose and batch generation refuse, and the
/// refusal sends the caller back to compose.
#[tokio::test]
async fn a_batch_refuses_settings_that_moved_on_after_compose() {
    let dir = tempfile::tempdir().unwrap();
    let svc = super::super::tests::offline_service(dir.path()).await;
    let cfg = svc.machine_cfg("demo").unwrap();
    let state = svc.settings().state_dir();
    let draft = crate::gas_top_up::save_scoped(
        &state,
        "mainnet",
        crate::gas_top_up::defaults("mainnet").unwrap(),
        Some(cfg.safe),
    )
    .unwrap();
    let root = alloy::primitives::B256::repeat_byte(7);
    let snap = snapshot_for(root, "eth", 1, cfg.safe, &draft.revision);
    crate::settings_consent::record_for_root(&state, "demo", &snap).unwrap();
    let zero = Some(alloy::primitives::B256::ZERO);
    assert_eq!(
        svc.batch_settings_snapshot("demo", &cfg, zero, Some(root))
            .unwrap(),
        Some(snap.clone())
    );
    // Not an installation, or no composed root: nothing embedded.
    assert_eq!(
        svc.batch_settings_snapshot("demo", &cfg, Some(root), Some(root))
            .unwrap(),
        None
    );
    assert_eq!(
        svc.batch_settings_snapshot("demo", &cfg, zero, None)
            .unwrap(),
        None
    );
    let mut values = crate::gas_top_up::defaults("mainnet").unwrap();
    values.operator_amount = "0.007".into();
    crate::gas_top_up::save_scoped(&state, "mainnet", values, Some(cfg.safe)).unwrap();
    let refused = svc
        .batch_settings_snapshot("demo", &cfg, zero, Some(root))
        .unwrap_err();
    assert_eq!(
        refused.message,
        crate::settings_consent::CHANGED_AFTER_COMPOSE
    );
    let data = refused.data.unwrap();
    assert_eq!(data["code"], "settings_changed_after_compose");
    assert_eq!(data["next_action"]["tool"], "compose_root");
    // The file description carries the same plain words.
    let lines = description_lines(Some(&snap));
    assert!(lines.starts_with(" Settings you approve with this transaction"));
    assert!(lines.contains("a Safe smart wallet that you control"));
    assert!(lines.contains("New: 0.005 ETH each time"));
    assert_eq!(description_lines(None), "");
}

#[test]
fn quick_setup_defaults_to_the_saved_revisions_only() {
    let state = tempfile::tempdir().unwrap();
    let safe = Address::repeat_byte(1);
    assert_eq!(
        saved_revisions(state.path(), "base", Some(safe), (None, None, None)),
        (None, None, None),
        "nothing saved: compose answers settings_not_saved"
    );
    let gas = crate::gas_top_up::save_scoped(
        state.path(),
        "base",
        crate::gas_top_up::defaults("base").unwrap(),
        Some(safe),
    )
    .unwrap();
    let erc20 =
        crate::erc20_allowlist::save_scoped(state.path(), "base", vec![], Some(safe)).unwrap();
    assert_eq!(
        saved_revisions(state.path(), "base", Some(safe), (None, None, None)),
        (
            Some(gas.revision.clone()),
            Some(erc20.revision.clone()),
            None
        )
    );
    assert_eq!(
        saved_revisions(
            state.path(),
            "base",
            Some(safe),
            (Some("given".into()), None, None)
        )
        .0,
        Some("given".into()),
        "an explicit revision stays the freshness guard"
    );
    assert_eq!(
        saved_revisions(state.path(), "base", None, (None, None, None)),
        (None, None, None)
    );
}

/// The queue and file hand-offs carry the owner text and tell the
/// agent to relay it first.
#[cfg(feature = "write")]
#[test]
fn queue_and_file_handoffs_carry_the_settings_words() {
    use super::super::finalize_setup::{ReviewedKind, ReviewedTarget};
    use crate::onboard::batch_show;
    let preimage = batch_show::BatchPreimage {
        safe: Address::with_last_byte(1),
        chain_id: 8453,
        nonce: 4,
        calls: vec![],
        value_route: false,
    };
    let text = serde_json::json!({"heading": crate::settings_consent::HEADING});
    let t = ReviewedTarget {
        machine: "base-safe".into(),
        chain: "base".into(),
        chain_id: 8453,
        safe: preimage.safe,
        safe_tx_hash: alloy::primitives::B256::repeat_byte(1),
        preimage,
        kind: ReviewedKind::Setup,
        tx_builder_json: Some("{}".into()),
        from_block: 1,
        settings: text.clone(),
    };
    let proposed =
        super::super::checkout_proposal::reviewed_view(&t, "proposed", "proposed", false);
    assert_eq!(proposed["settings"], text);
    assert!(
        proposed["next"]
            .as_str()
            .unwrap()
            .starts_with(super::super::queue_route::SETTINGS_FIRST)
    );
    let export = super::super::checkout_proposal::reviewed_view(&t, "refused", "refused", true);
    assert!(
        export["next"]
            .as_str()
            .unwrap()
            .starts_with(super::super::queue_route::SETTINGS_FIRST)
    );
    let mut plain = t;
    plain.settings = serde_json::Value::Null;
    let none =
        super::super::checkout_proposal::reviewed_view(&plain, "proposed", "proposed", false);
    assert!(!none["next"].as_str().unwrap().contains("settings"));
}

fn transfer(id: &str, to: u8) -> CaliberPosition {
    CaliberPosition {
        position_id: id.into(),
        group_id: "0".into(),
        description: String::new(),
        instruction_key: "transfer".into(),
        vars: [
            (
                "asset_address".into(),
                "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913".into(),
            ),
            ("to".into(), Address::from([to; 20]).to_checksum(None)),
        ]
        .into(),
        position_tokens: vec![],
        tags: vec![],
        source: crate::erc20_allowlist::SOURCE.into(),
        also_from: Vec::new(),
    }
}

/// A skipped kind whose live positions the batch removes
/// (keep_existing:false, or remove_position_ids) shows those removals, never
/// "not changed".
#[tokio::test]
async fn a_skipped_kind_shows_the_removals_its_batch_makes() {
    let lib = library().await;
    let existing = crate::compose::CaliberDoc {
        chain_id: 8453,
        caliber_address: safe().to_checksum(None),
        positions: vec![
            transfer(VAULT_A, 2),
            transfer(VAULT_B, 3),
            gas("9", "${config.operator_address}", "500000000000000"),
        ],
        package_config: Default::default(),
    };
    let snap = |composed: &crate::compose::CaliberDoc| {
        crate::settings_consent::build_snapshot(Composition {
            root: lib.root(),
            chain_id: 8453,
            safe: safe(),
            existing: &existing.positions,
            composed: &composed.positions,
            library: &lib,
            bound: vec![],
            skipped: vec![Kind::TokenTransfers, Kind::GasTopUp],
            agent_skipped_markets: false,
            ctx: ctx(),
            also: Vec::new(),
        })
        .unwrap()
        .unwrap()
    };
    let removing = |remove: &[&str], keep: bool| {
        crate::compose::merge(
            &existing,
            vec![],
            &remove.iter().map(|s| s.to_string()).collect(),
            keep,
        )
        .unwrap()
        .0
    };
    // Kept as they are: unchanged, and said so once.
    let kept = snap(&removing(&[], true));
    for s in &kept.owner_text.sections {
        assert!(s.rows.is_empty(), "{s:?}");
        assert_eq!(
            s.note.as_deref(),
            Some(crate::settings_consent::NOT_CHANGED)
        );
    }
    // remove_position_ids on a skipped kind: that transfer reads as removed.
    let one = snap(&removing(&[VAULT_B], true));
    let transfers = &one.owner_text.sections[1];
    assert_eq!(transfers.kind, Kind::TokenTransfers);
    assert!(transfers.rows.iter().any(|r| r.status == RowStatus::Removed
        && r.text.starts_with("Your agent can no longer send USDC")));
    assert!(transfers.rows.iter().any(|r| r.status == RowStatus::Kept));
    assert_eq!(
        one.owner_text.sections[0].note.as_deref(),
        Some(crate::settings_consent::NOT_CHANGED)
    );
    // keep_existing:false: every live gas and transfer permission goes, and the words say so.
    let none = snap(&removing(&[], false));
    let gas_section = &none.owner_text.sections[0];
    assert_eq!(
        gas_section.rows[0].text,
        "None. Your agent won't be able to top up gas."
    );
    assert!(
        gas_section
            .rows
            .iter()
            .any(|r| r.status == RowStatus::Removed)
    );
    let transfers = &none.owner_text.sections[1];
    assert_eq!(
        transfers.rows[0].text,
        "None. Your agent can't send tokens from your Safe with this setting."
    );
    assert_eq!(
        transfers
            .rows
            .iter()
            .filter(|r| r.status == RowStatus::Removed)
            .count(),
        2
    );
    assert!(
        none.owner_text
            .sections
            .iter()
            .all(|s| s.note.as_deref() != Some(crate::settings_consent::NOT_CHANGED))
    );
}

/// The quick-setup answer lifts the owner text and the agent
/// relays it before any link or file, on every route, exactly once.
#[cfg(feature = "write")]
#[test]
fn quick_setup_relays_the_settings_words_before_the_link_or_file() {
    use super::super::queue_route::{SETTINGS_FIRST, owner_batch_settings, with_settings_first};
    let text = serde_json::json!({"heading": crate::settings_consent::HEADING});
    let file_route = serde_json::json!({"generated": {"ok": true, "result": {
        "tx_builder_json": {"transactions": []}, "settings_review": {"owner_text": text}}}});
    assert_eq!(owner_batch_settings(&file_route), text);
    // The resume (review_exists) shape is tested from the real error data in
    // finalize_setup/settings_finalize_tests.rs.
    let none = serde_json::json!({"generated": {"ok": true, "result": {"tx_builder_json": {}}}});
    assert!(owner_batch_settings(&none).is_null());
    assert!(owner_batch_settings(&serde_json::json!({"generated": {"ok": false}})).is_null());
    let next = with_settings_first("Paste the link.".into(), &text);
    assert!(next.starts_with(SETTINGS_FIRST) && next.ends_with("Paste the link."));
    assert_eq!(
        with_settings_first(next.clone(), &text),
        next,
        "never twice"
    );
    assert_eq!(
        with_settings_first("Paste the link.".into(), &serde_json::Value::Null),
        "Paste the link."
    );
    // The quick-setup answer and the headless presentation wire it.
    let src = include_str!("write_tools.rs");
    assert!(src.contains("\"settings\": settings_text,"));
    assert!(src.contains("super::queue_route::with_settings_first(next, &settings_text)"));
    assert!(src.contains("), &settings_text),"));
}

/// An unchanged-root compose that cannot adopt a proven entry
/// says so in its own outcome, and never overwrites a signed approval.
#[tokio::test]
async fn an_unchanged_root_keeps_the_signed_record_and_names_a_failed_adoption() {
    let lib = library().await;
    let state = tempfile::tempdir().unwrap();
    let draft = crate::gas_top_up::save_scoped(
        state.path(),
        "base",
        crate::gas_top_up::defaults("base").unwrap(),
        Some(safe()),
    )
    .unwrap();
    let (values, approval) = crate::gas_top_up::bind_for_batch(&draft, "base", OP, GUARD).unwrap();
    let composed = vec![gas(
        VAULT_A,
        "${config.operator_address}",
        "500000000000000",
    )];
    let snap = crate::settings_consent::build_snapshot(Composition {
        root: lib.root(),
        chain_id: 8453,
        safe: safe(),
        existing: &composed,
        composed: &composed,
        library: &lib,
        bound: vec![Bound::gas(&values, approval)],
        skipped: vec![],
        agent_skipped_markets: false,
        ctx: ctx(),
        also: Vec::new(),
    })
    .unwrap()
    .unwrap();
    let signed = crate::settings_consent::LedgerRow {
        revision: draft.revision.clone(),
        how: How::SignedBatch,
        safe_tx_hash: Some(alloy::primitives::B256::repeat_byte(6)),
        root: Some(lib.root()),
        at: 1,
        draft_moved_on: false,
    };
    crate::settings_consent::write_ledger(state.path(), safe(), Kind::GasTopUp, "base", &signed)
        .unwrap();
    let rows = adopt_already_active(state.path(), Some(&snap), &lib);
    assert_eq!(
        rows[0].outcome,
        crate::settings_consent::AdoptOutcome::Adopted
    );
    assert_eq!(
        crate::settings_consent::read_ledger(state.path(), safe(), Kind::GasTopUp, "base").unwrap(),
        Some(signed),
        "the signed approval and its transaction hash are kept"
    );
    // A proven entry whose bound values do not match the draft: adopt_failed.
    let mut entries = snap.entries.clone();
    entries[0].values["operator_amount"] = serde_json::json!("1");
    let forged =
        crate::settings_consent::Snapshot::seal(snap.root, entries, snap.owner_text.clone())
            .unwrap();
    let rows = adopt_already_active(state.path(), Some(&forged), &lib);
    assert_eq!(
        rows[0].outcome,
        crate::settings_consent::AdoptOutcome::AdoptFailed
    );
    assert_eq!(
        serde_json::to_value(rows[0].outcome).unwrap(),
        "adopt_failed"
    );
    assert_eq!(
        crate::settings_consent::owner_settings_summary(&rows),
        Some(crate::settings_consent::NOT_MATCHED)
    );
}

/// A stale first-setup approval is recognised by its code, and the
/// re-preparation composes the selected, installed packages with the saved
/// settings, as run_quick_setup's own preparation does.
#[cfg(feature = "write")]
#[test]
fn a_stale_first_setup_is_prepared_again_from_the_saved_settings() {
    use crate::settings_consent::is_changed_after_compose;
    assert!(is_changed_after_compose(Some(
        &serde_json::json!({"code": crate::settings_consent::CHANGED_AFTER_COMPOSE_CODE})
    )));
    assert!(!is_changed_after_compose(Some(
        &serde_json::json!({"code": "first_root_outside_selection"})
    )));
    assert!(!is_changed_after_compose(None));
    let selected = vec![
        "dialectic/starter-kit".to_string(),
        "dialectic/orbit-basic".to_string(),
    ];
    let installed = vec!["dialectic/starter-kit".to_string()];
    let args = super::first_setup_compose_args(
        "demo",
        &selected,
        &installed,
        (Some("0xg".into()), None, None),
    );
    assert_eq!(args.machine.as_deref(), Some("demo"));
    assert_eq!(args.gas_top_up_revision.as_deref(), Some("0xg"));
    assert_eq!(args.probe, Some(false));
    let ids: Vec<_> = args
        .add_packages
        .unwrap()
        .into_iter()
        .map(|p| p.package_id)
        .collect();
    assert_eq!(ids, ["dialectic/starter-kit"], "only what is installed");
    // Nothing installed: no package list at all, as the run passes it.
    let none = super::first_setup_compose_args("demo", &selected, &[], (None, None, None));
    assert!(none.add_packages.is_none());
}
