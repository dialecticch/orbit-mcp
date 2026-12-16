//! The settings snapshot seal, leaf digest, store and ledger.
use super::*;
use crate::instructions::InstructionLibrary;

const VAULT_A: &str = "139413950872178327618780794029720272648";
const VAULT_B: &str = "124950897666043067778490963210168271104";

async fn library(edit: impl FnOnce(String) -> String) -> (tempfile::TempDir, InstructionLibrary) {
    let dir = tempfile::tempdir().unwrap();
    let raw = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/base_rootfile.toml"
    ))
    .unwrap();
    let path = dir.path().join("root.toml");
    std::fs::write(&path, edit(raw)).unwrap();
    let lib = InstructionLibrary::load(&crate::settings::RootfileSource::Local(path))
        .await
        .unwrap();
    (dir, lib)
}

fn entry(lib: &InstructionLibrary, ids: &[&str]) -> Entry {
    let ids: Vec<String> = ids.iter().map(|s| s.to_string()).collect();
    Entry {
        kind: Kind::GasTopUp,
        chain: "base".into(),
        chain_id: 8453,
        safe: Address::repeat_byte(1),
        revision: "0xrev".into(),
        approval: Approval::WithThisBatch,
        values: serde_json::json!({"amount": "1"}),
        leaf_digest: leaf_digest(lib, &ids),
        position_ids: ids,
        removed_position_ids: Vec::new(),
    }
}

fn text() -> OwnerText {
    OwnerText {
        heading: HEADING.into(),
        lead: LEAD.into(),
        sections: vec![Section {
            kind: Kind::GasTopUp,
            title: Kind::GasTopUp.title("Base"),
            rows: vec![Row {
                text: "0.0005 ETH each time to your agent wallet 0x1".into(),
                status: RowStatus::Added,
                address: Some(Address::repeat_byte(2)),
                token: None,
                detail: None,
            }],
            note: None,
        }],
    }
}

#[tokio::test]
async fn the_seal_covers_the_shown_text_and_every_entry() {
    let (_d, lib) = library(|s| s).await;
    let sealed = Snapshot::seal(lib.root(), vec![entry(&lib, &[VAULT_A])], text()).unwrap();
    sealed.verify_seal().unwrap();
    let mut words = sealed.clone();
    words.owner_text.sections[0].rows[0].text = "1 ETH each time".into();
    assert!(words.verify_seal().is_err(), "text is sealed");
    let mut values = sealed.clone();
    values.entries[0].values = serde_json::json!({"amount": "2"});
    assert!(values.verify_seal().is_err(), "values are sealed");
    let mut revision = sealed.clone();
    revision.entries[0].revision = "0xother".into();
    assert!(revision.verify_seal().is_err(), "revision is sealed");
    let mut root = sealed.clone();
    root.root = B256::repeat_byte(9);
    assert!(root.verify_seal().is_err(), "root is sealed");
    // The wire review never carries the bound values.
    let review = sealed.review();
    assert!(review["entries"][0].get("values").is_none());
    assert_eq!(review["digest"], serde_json::json!(sealed.digest));
    assert_eq!(review["relay"], RELAY);
}

#[tokio::test]
async fn the_leaf_digest_is_order_free_and_moves_with_any_leaf_change() {
    let (_d, lib) = library(|s| s).await;
    let both = leaf_digest(&lib, &[VAULT_A.into(), VAULT_B.into()]);
    assert_eq!(both, leaf_digest(&lib, &[VAULT_B.into(), VAULT_A.into()]));
    assert_ne!(both, leaf_digest(&lib, &[VAULT_A.into()]));
    assert_ne!(
        leaf_digest(&lib, &[VAULT_A.into()]),
        leaf_digest(&lib, &[VAULT_B.into()])
    );
    for edit in [
        // commands
        |s: String| {
            s.replacen(
                "0x4cdad5060102ff0000000000fefec3",
                "0x4cdad5060102ff0000000001fefec3",
                1,
            )
        },
        // state
        |s: String| {
            s.replacen(
                "0x000000000000000000000000e599729C2EF323B5758211ee4908CF384Eb18E44",
                "0x000000000000000000000000e599729C2EF323B5758211ee4908CF384Eb18E45",
                1,
            )
        },
        // bitmap
        |s: String| {
            s.replacen(
                "127605887595351923798765477786913079296",
                "127605887595351923798765477786913079297",
                1,
            )
        },
    ] {
        let (_d, changed) = library(edit).await;
        assert_ne!(
            leaf_digest(&changed, &[VAULT_A.into(), VAULT_B.into()]),
            both
        );
    }
}

#[tokio::test]
async fn verify_live_needs_every_leaf_and_no_removed_position() {
    let (_d, lib) = library(|s| s).await;
    let mut e = entry(&lib, &[VAULT_A]);
    verify_live(&e, &lib).unwrap();
    e.removed_position_ids = vec![VAULT_B.into()];
    assert!(verify_live(&e, &lib).is_err(), "a removed id is still live");
    let mut absent = entry(&lib, &[VAULT_A]);
    absent.position_ids.push("1".into());
    absent.leaf_digest = leaf_digest(&lib, &absent.position_ids);
    assert!(verify_live(&absent, &lib).is_err(), "an id is absent");
    let mut forged = entry(&lib, &[VAULT_A]);
    forged.leaf_digest = B256::repeat_byte(3);
    assert!(verify_live(&forged, &lib).is_err(), "a leaf differs");
}

#[tokio::test]
async fn the_root_store_refuses_another_safe_chain_root_or_a_broken_seal() {
    let (_d, lib) = library(|s| s).await;
    let state = tempfile::tempdir().unwrap();
    let snap = Snapshot::seal(lib.root(), vec![entry(&lib, &[VAULT_A])], text()).unwrap();
    record_for_root(state.path(), "base-safe", &snap).unwrap();
    record_for_root(state.path(), "base-safe", &snap).unwrap();
    let safe = Address::repeat_byte(1);
    assert_eq!(
        load_for_root(state.path(), "base-safe", lib.root(), safe, 8453).unwrap(),
        Some(snap.clone())
    );
    assert!(
        load_for_root(
            state.path(),
            "base-safe",
            lib.root(),
            Address::repeat_byte(2),
            8453
        )
        .is_err()
    );
    assert!(load_for_root(state.path(), "base-safe", lib.root(), safe, 1).is_err());
    assert_eq!(
        load_for_root(state.path(), "base-safe", B256::repeat_byte(7), safe, 8453).unwrap(),
        None
    );
    assert_eq!(
        load_for_root(state.path(), "other", lib.root(), safe, 8453).unwrap(),
        None
    );
    let mut broken = snap.clone();
    broken.owner_text.lead = "something else".into();
    assert!(record_for_root(state.path(), "base-safe", &broken).is_err());
    let path = state
        .path()
        .join("settings-by-root")
        .join(hex::encode("base-safe"))
        .join(format!("{:x}.json", lib.root()));
    std::fs::write(&path, serde_json::to_vec(&broken).unwrap()).unwrap();
    assert!(load_for_root(state.path(), "base-safe", lib.root(), safe, 8453).is_err());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        record_for_root(state.path(), "base-safe", &snap).unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

#[test]
fn the_ledger_round_trips_per_safe_kind_and_chain() {
    let state = tempfile::tempdir().unwrap();
    let safe = Address::repeat_byte(1);
    assert_eq!(
        read_ledger(state.path(), safe, Kind::GasTopUp, "base").unwrap(),
        None
    );
    let row = LedgerRow {
        revision: "0xr".into(),
        how: How::SignedBatch,
        safe_tx_hash: Some(B256::repeat_byte(4)),
        root: Some(B256::repeat_byte(5)),
        at: 7,
        draft_moved_on: false,
    };
    write_ledger(state.path(), safe, Kind::GasTopUp, "base", &row).unwrap();
    assert_eq!(
        read_ledger(state.path(), safe, Kind::GasTopUp, "base").unwrap(),
        Some(row)
    );
    assert_eq!(
        read_ledger(state.path(), safe, Kind::TokenTransfers, "base").unwrap(),
        None
    );
    assert_eq!(
        read_ledger(state.path(), safe, Kind::GasTopUp, "eth").unwrap(),
        None
    );
    assert_eq!(
        read_ledger(
            state.path(),
            Address::repeat_byte(2),
            Kind::GasTopUp,
            "base"
        )
        .unwrap(),
        None
    );
    assert!(
        write_ledger(
            state.path(),
            safe,
            Kind::GasTopUp,
            "../x",
            &LedgerRow {
                revision: String::new(),
                how: How::AlreadyActive,
                safe_tx_hash: None,
                root: None,
                at: 0,
                draft_moved_on: false,
            }
        )
        .is_err()
    );
}

#[test]
fn owner_words_say_the_safe_plainly_and_never_mention_co_owners() {
    assert!(LEAD.contains("a Safe smart wallet that you control"));
    for line in [
        HEADING,
        LEAD,
        ALL_ACTIVE,
        CHANGED_SINCE,
        NOT_MATCHED,
        STATUS_SAVED,
        STATUS_WAITING,
        STATUS_APPROVED,
        STATUS_CHANGED,
        UNREADABLE,
        CHANGED_AFTER_COMPOSE,
    ] {
        let lower = line.to_lowercase();
        assert!(
            !lower.contains("co-owner")
                && !lower.contains("coowner")
                && !lower.contains("co owner"),
            "{line}"
        );
        assert!(!line.contains('_') && !line.contains("0x"), "{line}");
    }
}

#[test]
fn the_summary_names_the_worst_outcome_and_nothing_for_legacy() {
    let row = |outcome| AdoptionRow {
        kind: Some(Kind::GasTopUp),
        revision: Some("r".into()),
        outcome,
        ledger_write_failed: false,
    };
    assert_eq!(owner_settings_summary(&[]), None);
    assert_eq!(
        owner_settings_summary(&[AdoptionRow {
            kind: None,
            revision: None,
            outcome: AdoptOutcome::LegacyBinding,
            ledger_write_failed: false,
        }]),
        None
    );
    assert_eq!(
        owner_settings_summary(&[
            row(AdoptOutcome::Adopted),
            row(AdoptOutcome::AlreadyAdopted)
        ]),
        Some(ALL_ACTIVE)
    );
    assert_eq!(
        owner_settings_summary(&[row(AdoptOutcome::Adopted), row(AdoptOutcome::DraftChanged)]),
        Some(CHANGED_SINCE)
    );
    assert_eq!(
        owner_settings_summary(&[
            row(AdoptOutcome::DraftChanged),
            row(AdoptOutcome::NotInLiveRoot)
        ]),
        Some(NOT_MATCHED)
    );
    assert_eq!(
        serde_json::to_value(AdoptOutcome::DraftChanged).unwrap(),
        "draft_changed_since"
    );
    assert_eq!(
        serde_json::to_value(AdoptOutcome::AlreadyAdopted).unwrap(),
        "already"
    );
}

#[tokio::test]
async fn a_legacy_binding_or_a_foreign_root_never_adopts() {
    let (_d, lib) = library(|s| s).await;
    let state = tempfile::tempdir().unwrap();
    let ctx = AdoptContext {
        how: How::SignedBatch,
        safe_tx_hash: None,
        root: lib.root(),
        at: 0,
    };
    assert_eq!(
        adopt_all(
            state.path(),
            None,
            &lib,
            Address::repeat_byte(1),
            8453,
            &ctx
        )[0]
        .outcome,
        AdoptOutcome::LegacyBinding
    );
    let other =
        Snapshot::seal(B256::repeat_byte(8), vec![entry(&lib, &[VAULT_A])], text()).unwrap();
    assert_eq!(
        adopt_all(
            state.path(),
            Some(&other),
            &lib,
            Address::repeat_byte(1),
            8453,
            &ctx
        )[0]
        .outcome,
        AdoptOutcome::NotInLiveRoot
    );
}

#[test]
fn native_amounts_read_as_plain_decimals() {
    assert_eq!(native_amount("500000000000000"), "0.0005");
    assert_eq!(native_amount("1000000000000000000"), "1");
    assert_eq!(native_amount("1200000000000000000"), "1.2");
    assert_eq!(native_amount("1"), "0.000000000000000001");
    assert_eq!(native_amount("0"), "0");
    assert_eq!(native_amount("abc"), "abc");
}

/// The approval read, in its precedence order, never writing.
#[test]
fn the_approval_read_says_where_saved_values_stand() {
    let state = tempfile::tempdir().unwrap();
    let safe = Address::repeat_byte(0x5a);
    let read =
        |w: Option<Waiting<'_>>| approval_state(state.path(), Kind::GasTopUp, "base", safe, w);
    assert_eq!(read(None)["state"], "not_saved");
    let draft = crate::gas_top_up::save_scoped(
        state.path(),
        "base",
        crate::gas_top_up::defaults("base").unwrap(),
        Some(safe),
    )
    .unwrap();
    assert_eq!(read(None)["state"], "saved");
    assert_eq!(read(None)["sentence"], STATUS_SAVED);
    let waiting = |revision: &str| {
        Snapshot::seal(
            B256::repeat_byte(4),
            vec![Entry {
                kind: Kind::GasTopUp,
                chain: "base".into(),
                chain_id: 8453,
                safe,
                revision: revision.into(),
                approval: Approval::WithThisBatch,
                values: serde_json::json!({}),
                position_ids: vec![],
                removed_position_ids: vec![],
                leaf_digest: B256::ZERO,
            }],
            text(),
        )
        .unwrap()
    };
    let same = waiting(&draft.revision);
    let w = Some(Waiting {
        snapshot: &same,
        safe_tx_hash: Some(B256::repeat_byte(9)),
    });
    assert_eq!(read(w)["state"], "in_waiting_batch");
    assert_eq!(read(w)["sentence"], STATUS_WAITING);
    assert_eq!(
        read(w)["safe_tx_hash"],
        serde_json::json!(B256::repeat_byte(9))
    );
    let older = waiting("0xolder");
    let w_old = Some(Waiting {
        snapshot: &older,
        safe_tx_hash: None,
    });
    assert_eq!(read(w_old)["state"], "changed_after_batch");
    assert_eq!(read(w_old)["sentence"], STATUS_CHANGED);
    let row = |revision: &str, how, moved| LedgerRow {
        revision: revision.into(),
        how,
        safe_tx_hash: None,
        root: Some(B256::repeat_byte(4)),
        at: 1,
        draft_moved_on: moved,
    };
    write_ledger(
        state.path(),
        safe,
        Kind::GasTopUp,
        "base",
        &row(&draft.revision, How::SignedBatch, false),
    )
    .unwrap();
    assert_eq!(
        read(w)["state"],
        "approved_with_batch",
        "the ledger outranks a waiting batch"
    );
    assert_eq!(read(None)["sentence"], STATUS_APPROVED);
    write_ledger(
        state.path(),
        safe,
        Kind::GasTopUp,
        "base",
        &row(&draft.revision, How::AlreadyActive, false),
    )
    .unwrap();
    assert_eq!(read(None)["state"], "already_active");
    write_ledger(
        state.path(),
        safe,
        Kind::GasTopUp,
        "base",
        &row("0xolder", How::SignedBatch, true),
    )
    .unwrap();
    assert_eq!(read(None)["state"], "changed_after_batch");
    write_ledger(
        state.path(),
        safe,
        Kind::GasTopUp,
        "base",
        &row(&draft.revision, How::ConfirmedInChat, false),
    )
    .unwrap();
    // No state names a chat confirmation: there is no confirm step.
    assert_eq!(read(None)["state"], "saved");
    crate::gas_top_up::skip_scoped(state.path(), "base", Some(safe)).unwrap();
    assert_eq!(read(None)["state"], "skipped");
    std::fs::write(
        state
            .path()
            .join("settings-approvals")
            .join(format!("{safe:x}"))
            .join("gas_top_up-base.json"),
        b"not json",
    )
    .unwrap();
    assert_eq!(
        read(None)["state"],
        "unknown",
        "unreadable is never approved"
    );
}

/// Adoption re-checks every entry's Safe and network against the binding.
#[tokio::test]
async fn adoption_refuses_entries_for_another_safe_or_network() {
    let (_d, lib) = library(|s| s).await;
    let state = tempfile::tempdir().unwrap();
    let ctx = AdoptContext {
        how: How::SignedBatch,
        safe_tx_hash: None,
        root: lib.root(),
        at: 0,
    };
    let snap = Snapshot::seal(lib.root(), vec![entry(&lib, &[VAULT_A])], text()).unwrap();
    for (safe, chain_id) in [
        (Address::repeat_byte(2), 8453),
        (Address::repeat_byte(1), 1),
    ] {
        assert_eq!(
            adopt_all(state.path(), Some(&snap), &lib, safe, chain_id, &ctx)[0].outcome,
            AdoptOutcome::NotInLiveRoot
        );
    }
}

/// Network names come from the one shared source.
#[test]
fn network_names_come_from_kit_chain() {
    for chain in ["mainnet", "base", "hyperevm"] {
        let ctx = RowsContext {
            chain: chain.into(),
            ..Default::default()
        };
        assert_eq!(ctx.network(), crate::kit_chain::display_name(chain));
    }
}

/// A later signed batch with the same revision refreshes the
/// Safe transaction hash; an unchanged-root record never replaces it.
#[test]
fn a_later_signed_batch_refreshes_the_recorded_transaction() {
    let state = tempfile::tempdir().unwrap();
    let safe = Address::repeat_byte(1);
    let row = |how, hash: Option<B256>| LedgerRow {
        revision: "0xr".into(),
        how,
        safe_tx_hash: hash,
        root: None,
        at: 1,
        draft_moved_on: false,
    };
    let first = row(How::SignedBatch, Some(B256::repeat_byte(1)));
    record_adoption(state.path(), safe, Kind::GasTopUp, "base", &first).unwrap();
    let later = row(How::SignedBatch, Some(B256::repeat_byte(2)));
    record_adoption(state.path(), safe, Kind::GasTopUp, "base", &later).unwrap();
    assert_eq!(
        read_ledger(state.path(), safe, Kind::GasTopUp, "base").unwrap(),
        Some(later.clone())
    );
    record_adoption(
        state.path(),
        safe,
        Kind::GasTopUp,
        "base",
        &row(How::AlreadyActive, None),
    )
    .unwrap();
    assert_eq!(
        read_ledger(state.path(), safe, Kind::GasTopUp, "base").unwrap(),
        Some(later)
    );
}

/// The generic "Also approved with this transaction" section. It binds
/// no draft: a root that carries only a package step still gets words, the
/// signed text is sealed and relayed, and nothing is adopted for it.
#[tokio::test]
async fn package_steps_get_their_own_sealed_section() {
    let (_d, lib) = library(|s| s).await;
    let row = Row {
        text: "Orbit's signer on your Hyperliquid account".into(),
        status: RowStatus::Added,
        address: None,
        token: None,
        detail: Some("Only Orbit's wallet can be added.".into()),
    };
    let snap = build_snapshot(Composition {
        root: lib.root(),
        chain_id: 999,
        safe: Address::repeat_byte(1),
        existing: &[],
        composed: &[],
        library: &lib,
        bound: vec![],
        skipped: vec![],
        agent_skipped_markets: false,
        ctx: RowsContext::default(),
        also: vec![row.clone()],
    })
    .unwrap()
    .expect("a step alone still shows");
    snap.verify_seal().unwrap();
    assert!(snap.entries.is_empty(), "no draft is bound");
    let section = &snap.owner_text.sections[0];
    assert_eq!(section.kind, Kind::ActivationSteps);
    assert_eq!(section.title, ALSO_APPROVED);
    assert_eq!(section.rows, vec![row]);
    let lines = snap.plain_lines();
    assert!(lines.contains(&"Also approved with this transaction".to_string()));
    assert!(lines.contains(&"New: Orbit's signer on your Hyperliquid account".to_string()));
    assert!(lines.contains(&"Only Orbit's wallet can be added.".to_string()));
    let mut tampered = snap.clone();
    tampered.owner_text.sections[0].rows[0].detail = Some("Anything.".into());
    assert!(
        tampered.verify_seal().is_err(),
        "the step's words are sealed"
    );
    assert!(store_for(Kind::ActivationSteps).is_none());
    assert_eq!(Kind::ActivationSteps.title("HyperEVM"), ALSO_APPROVED);
    // Nothing at all: no snapshot.
    assert!(
        build_snapshot(Composition {
            root: lib.root(),
            chain_id: 999,
            safe: Address::repeat_byte(1),
            existing: &[],
            composed: &[],
            library: &lib,
            bound: vec![],
            skipped: vec![],
            agent_skipped_markets: false,
            ctx: RowsContext::default(),
            also: vec![],
        })
        .unwrap()
        .is_none()
    );
}

/// A market list the agent skipped, with no market trading: the review says so in the owner's
/// approved words. The owner's own skip (Cancel changes), or a market still trading, keeps the
/// plain "not changed".
#[tokio::test]
async fn an_agent_skip_with_no_market_says_the_agent_skipped_choosing() {
    let (_d, lib) = library(|s| s).await;
    let btc = crate::compose::CaliberPosition {
        position_id: "0".into(),
        group_id: "0".into(),
        description: "BTC perpetual (USDC margin)".into(),
        instruction_key: "hyperliquid-perp".into(),
        vars: [("asset".to_string(), "0".to_string())].into(),
        position_tokens: vec![],
        tags: vec![],
        source: crate::perp_markets::SOURCE.into(),
        also_from: Vec::new(),
    };
    let note = |live: &[crate::compose::CaliberPosition], agent: bool| {
        build_snapshot(Composition {
            root: lib.root(),
            chain_id: 999,
            safe: Address::repeat_byte(1),
            existing: live,
            composed: live,
            library: &lib,
            bound: vec![],
            skipped: vec![Kind::PerpMarkets],
            agent_skipped_markets: agent,
            ctx: RowsContext::default(),
            also: vec![],
        })
        .unwrap()
        .expect("a skipped kind still shows")
        .owner_text
        .sections[0]
            .note
            .clone()
    };
    assert_eq!(
        note(&[], true).as_deref(),
        Some(
            "Your agent skipped choosing Hyperliquid markets. It can't trade there until you add some."
        )
    );
    assert_eq!(note(&[], false).as_deref(), Some(NOT_CHANGED));
    assert_eq!(
        note(std::slice::from_ref(&btc), true).as_deref(),
        Some(NOT_CHANGED)
    );
}
