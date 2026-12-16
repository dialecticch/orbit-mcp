//! Gas Top Up values bound into the batch and adopted at finalize.
use super::*;
use crate::settings_consent::{
    AdoptContext, AdoptOutcome, Approval, DraftFacts, Entry, How, Kind, RowStatus, RowsContext,
    Store, read_ledger,
};
use alloy::primitives::B256;
const OP: &str = "0x0000000000000000000000000000000000000011";
const GUARD: &str = "0x0000000000000000000000000000000000000022";

fn safe() -> Address {
    Address::repeat_byte(0x5a)
}
fn entry(bound: &ConfirmedGasTopUp) -> Entry {
    Entry {
        kind: Kind::GasTopUp,
        chain: "base".into(),
        chain_id: 8453,
        safe: safe(),
        revision: bound.revision.clone(),
        approval: Approval::WithThisBatch,
        values: serde_json::to_value(bound).unwrap(),
        position_ids: vec![],
        removed_position_ids: vec![],
        leaf_digest: B256::ZERO,
    }
}
fn ctx() -> AdoptContext {
    AdoptContext {
        how: How::SignedBatch,
        safe_tx_hash: Some(B256::repeat_byte(1)),
        root: B256::repeat_byte(2),
        at: 1,
    }
}
fn position(to: &str, amount: &str) -> CaliberPosition {
    CaliberPosition {
        position_id: to.into(),
        group_id: "1".into(),
        description: "Gas".into(),
        instruction_key: "gas-top-up".into(),
        vars: [("to".into(), to.into()), ("amount".into(), amount.into())].into(),
        position_tokens: vec![],
        tags: vec![],
        source: "package:dialectic/gas-top-up".into(),
        also_from: Vec::new(),
    }
}

#[test]
fn the_bound_values_equal_what_a_chat_confirmation_records() {
    let dir = tempfile::tempdir().unwrap();
    let mut values = defaults("base").unwrap();
    values.recipients = Some(vec![
        GasRecipient {
            recipient: OP.into(),
            amount: "0.0007".into(),
        },
        GasRecipient {
            recipient: "0x0000000000000000000000000000000000000033".into(),
            amount: "0.001".into(),
        },
    ]);
    let draft = save_scoped(dir.path(), "base", values, Some(safe())).unwrap();
    let (bound, approval) = bind_for_batch(&draft, "base", OP, GUARD).unwrap();
    assert_eq!(approval, Approval::WithThisBatch);
    let confirmed =
        confirm_scoped(dir.path(), "base", OP, GUARD, &draft.revision, Some(safe())).unwrap();
    assert_eq!(confirmed.confirmed.as_ref(), Some(&bound));
    let (again, approval) = bind_for_batch(&confirmed, "base", OP, GUARD).unwrap();
    assert_eq!(again, bound);
    assert_eq!(approval, Approval::ConfirmedEarlier);
    // The chat confirmation is recorded for the reads, never as a gate.
    assert_eq!(
        read_ledger(dir.path(), safe(), Kind::GasTopUp, "base")
            .unwrap()
            .unwrap()
            .how,
        How::ConfirmedInChat
    );
}

#[test]
fn a_skipped_stale_or_invalid_draft_binds_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let draft = save_scoped(dir.path(), "base", defaults("base").unwrap(), Some(safe())).unwrap();
    assert!(
        bind_for_batch(&draft, "eth", OP, GUARD).is_err(),
        "other chain"
    );
    assert!(
        bind_for_batch(&draft, "base", OP, OP).is_err(),
        "same roles"
    );
    let mut stale = draft.clone();
    stale.values.operator_amount = "0.9".into();
    assert!(
        bind_for_batch(&stale, "base", OP, GUARD).is_err(),
        "revision"
    );
    let skipped = skip_scoped(dir.path(), "base", Some(safe())).unwrap();
    assert!(
        bind_for_batch(&skipped, "base", OP, GUARD).is_err(),
        "skipped"
    );
}

#[test]
fn the_core_deposit_address_is_still_refused_when_binding() {
    // A draft carrying it cannot even be saved; a forged one cannot bind.
    let dir = tempfile::tempdir().unwrap();
    let draft = save_scoped(
        dir.path(),
        "hyperevm",
        defaults("hyperevm").unwrap(),
        Some(safe()),
    )
    .unwrap();
    let mut forged = draft.clone();
    forged.values.recipients = Some(vec![GasRecipient {
        recipient: CORE_DEPOSIT_ADDRESS.to_checksum(None),
        amount: "0.01".into(),
    }]);
    forged.revision = revision("hyperevm", &forged.values, forged.safe_address, false).unwrap();
    let refused = bind_for_batch(&forged, "hyperevm", OP, GUARD).unwrap_err();
    assert!(
        matches!(refused, Error::CoreCreditViaForwarder { .. }),
        "{refused:?}"
    );
}

#[test]
fn adoption_sets_the_signed_values_once_and_never_over_a_newer_draft() {
    let dir = tempfile::tempdir().unwrap();
    let draft = save_scoped(dir.path(), "base", defaults("base").unwrap(), Some(safe())).unwrap();
    let (bound, _) = bind_for_batch(&draft, "base", OP, GUARD).unwrap();
    assert!(require_confirmed(&draft, "base", OP, GUARD).is_err());
    assert_eq!(
        adopt_scoped(dir.path(), &entry(&bound), &ctx()).unwrap(),
        AdoptOutcome::Adopted
    );
    let adopted = load_scoped(dir.path(), "base", Some(safe())).unwrap();
    require_confirmed(&adopted, "base", OP, GUARD).unwrap();
    assert_eq!(
        adopt_scoped(dir.path(), &entry(&bound), &ctx()).unwrap(),
        AdoptOutcome::AlreadyAdopted,
        "idempotent"
    );
    let row = read_ledger(dir.path(), safe(), Kind::GasTopUp, "base")
        .unwrap()
        .unwrap();
    assert_eq!(
        (row.how, row.revision.as_str()),
        (How::SignedBatch, bound.revision.as_str())
    );
    // Edited after the batch: the signed values never overwrite the newer draft.
    let mut newer = defaults("base").unwrap();
    newer.operator_amount = "0.0009".into();
    let edited = save_scoped(dir.path(), "base", newer, Some(safe())).unwrap();
    assert_eq!(
        adopt_scoped(dir.path(), &entry(&bound), &ctx()).unwrap(),
        AdoptOutcome::DraftChanged
    );
    assert_eq!(
        load_scoped(dir.path(), "base", Some(safe())).unwrap(),
        edited
    );
    assert!(
        read_ledger(dir.path(), safe(), Kind::GasTopUp, "base")
            .unwrap()
            .unwrap()
            .draft_moved_on
    );
    // A tampered entry for the current revision is refused, not adopted.
    let (current, _) = bind_for_batch(&edited, "base", OP, GUARD).unwrap();
    let mut forged = current.clone();
    forged.operator_amount = "1".into();
    assert!(adopt_scoped(dir.path(), &entry(&forged), &ctx()).is_err());
    assert!(
        load_scoped(dir.path(), "base", Some(safe()))
            .unwrap()
            .confirmed
            .is_none()
    );
    // No saved draft: nothing to adopt into.
    let empty = tempfile::tempdir().unwrap();
    assert_eq!(
        adopt_scoped(empty.path(), &entry(&bound), &ctx()).unwrap(),
        AdoptOutcome::DraftChanged
    );
    assert!(!scoped_exists(empty.path(), "base", safe()).unwrap());
}

#[test]
fn draft_facts_read_not_saved_skipped_and_saved() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(
        STORE.draft_facts(dir.path(), "base", safe()).unwrap(),
        DraftFacts::NotSaved
    );
    let d = save_scoped(dir.path(), "base", defaults("base").unwrap(), Some(safe())).unwrap();
    assert_eq!(
        STORE.draft_facts(dir.path(), "base", safe()).unwrap(),
        DraftFacts::Saved {
            revision: d.revision.clone(),
        }
    );
    skip_scoped(dir.path(), "base", Some(safe())).unwrap();
    assert_eq!(
        STORE.draft_facts(dir.path(), "base", safe()).unwrap(),
        DraftFacts::Skipped
    );
}

#[test]
fn rows_describe_each_recipient_from_the_composed_positions() {
    let op: Address = OP.parse().unwrap();
    let guard: Address = GUARD.parse().unwrap();
    let other = "0x0000000000000000000000000000000000000033";
    let gone = "0x0000000000000000000000000000000000000044";
    let ctx = RowsContext {
        chain: "base".into(),
        chain_id: 8453,
        operator: Some(op),
        guardian: Some(guard),
        ..Default::default()
    };
    let before = vec![
        position("${config.operator_address}", "500000000000000"),
        position("${config.guardian_address}", "250000000000000"),
        position(gone, "1"),
    ];
    let after = vec![
        position("${config.operator_address}", "700000000000000"),
        position("${config.guardian_address}", "250000000000000"),
        position(other, "1000000000000000"),
    ];
    let section = rows(&before, &after, &ctx);
    assert_eq!(section.title, "Gas top-ups on Base");
    let texts: Vec<_> = section
        .rows
        .iter()
        .map(|r| (r.text.as_str(), r.status))
        .collect();
    assert_eq!(
        texts,
        vec![
            (
                format!(
                    "0.0007 ETH each time to your agent wallet {}",
                    op.to_checksum(None)
                )
                .as_str(),
                RowStatus::Changed
            ),
            (
                format!(
                    "0.00025 ETH each time to your protection wallet {}",
                    guard.to_checksum(None)
                )
                .as_str(),
                RowStatus::Kept
            ),
            (
                format!("0.001 ETH each time to the wallet {other}").as_str(),
                RowStatus::Added
            ),
            (
                format!("No more gas top-ups to {gone}.").as_str(),
                RowStatus::Removed
            ),
        ]
    );
    assert!(section.note.unwrap().contains("It is not a total."));
    let none = rows(&before, &[], &ctx);
    assert_eq!(
        none.rows[0].text,
        "None. Your agent won't be able to top up gas."
    );
    assert_eq!(
        none.rows
            .iter()
            .filter(|r| r.status == RowStatus::Removed)
            .count(),
        3
    );
    let hype = rows(
        &[],
        &[position(other, "2500000000000000")],
        &RowsContext {
            chain: "hyperevm".into(),
            chain_id: 999,
            ..Default::default()
        },
    );
    assert_eq!(hype.title, "Gas top-ups on HyperEVM");
    assert!(
        hype.rows[0]
            .text
            .starts_with("0.0025 HYPE each time to the wallet")
    );
}

/// Values persisted but the approval record not written is still an adoption,
/// flagged, never `adopt_failed`.
#[test]
fn a_failed_ledger_write_after_adoption_is_flagged_not_failed() {
    let dir = tempfile::tempdir().unwrap();
    let draft = save_scoped(dir.path(), "base", defaults("base").unwrap(), Some(safe())).unwrap();
    let (bound, _) = bind_for_batch(&draft, "base", OP, GUARD).unwrap();
    // The ledger file's place is taken by a directory, so the write fails.
    std::fs::create_dir_all(
        dir.path()
            .join("settings-approvals")
            .join(format!("{:x}", safe()))
            .join("gas_top_up-base.json"),
    )
    .unwrap();
    let done = adopt_scoped(dir.path(), &entry(&bound), &ctx()).unwrap();
    assert_eq!(done, AdoptOutcome::Adopted);
    assert!(!done.ledger_recorded);
    require_confirmed(
        &load_scoped(dir.path(), "base", Some(safe())).unwrap(),
        "base",
        OP,
        GUARD,
    )
    .unwrap();
}

/// The page re-saves the same gas top-ups on resume as recipient rows, with a
/// different field order, amount spelling or address case: no change, so the
/// draft keeps its revision. A real change still makes a new revision.
#[test]
fn saving_the_same_gas_top_ups_again_keeps_the_revision() {
    let dir = tempfile::tempdir().unwrap();
    let op: Address = OP.parse().unwrap();
    let guard: Address = GUARD.parse().unwrap();
    let roles = (Some(op), Some(guard));
    let first = save_scoped_unless_same(
        dir.path(),
        "base",
        defaults("base").unwrap(),
        Some(safe()),
        roles,
    )
    .unwrap();
    let row = |who: Address, amount: &str| GasRecipient {
        recipient: who.to_checksum(None),
        amount: amount.into(),
    };
    // The same pair as rows, guardian first, with a trailing zero.
    let mut as_rows = defaults("base").unwrap();
    as_rows.recipients = Some(vec![row(guard, "0.000250"), row(op, "0.0005")]);
    let again = save_scoped_unless_same(dir.path(), "base", as_rows, Some(safe()), roles).unwrap();
    assert_eq!(again.revision, first.revision);
    assert_eq!(
        again,
        load_scoped(dir.path(), "base", Some(safe())).unwrap()
    );
    // Saved as rows, then re-sent with lowercase addresses: still no change.
    let dir2 = tempfile::tempdir().unwrap();
    let mut rows = defaults("base").unwrap();
    rows.recipients = Some(vec![row(op, "0.0005"), row(guard, "0.00025")]);
    let first = save_scoped_unless_same(dir2.path(), "base", rows, Some(safe()), roles).unwrap();
    let mut lower = defaults("base").unwrap();
    lower.recipients = Some(vec![
        GasRecipient {
            recipient: format!("{op:#x}"),
            amount: "0.0005".into(),
        },
        row(guard, "0.00025"),
    ]);
    let again = save_scoped_unless_same(dir2.path(), "base", lower, Some(safe()), roles).unwrap();
    assert_eq!(again.revision, first.revision);
    // A different amount is a change.
    let mut more = defaults("base").unwrap();
    more.recipients = Some(vec![row(op, "0.0006"), row(guard, "0.00025")]);
    let changed = save_scoped_unless_same(dir2.path(), "base", more, Some(safe()), roles).unwrap();
    assert_ne!(changed.revision, first.revision);
    // Unknown roles never count as the same: the save goes through.
    let dir3 = tempfile::tempdir().unwrap();
    let first = save_scoped_unless_same(
        dir3.path(),
        "base",
        defaults("base").unwrap(),
        Some(safe()),
        (None, None),
    )
    .unwrap();
    let mut as_rows = defaults("base").unwrap();
    as_rows.recipients = Some(vec![row(op, "0.0005"), row(guard, "0.00025")]);
    let saved =
        save_scoped_unless_same(dir3.path(), "base", as_rows, Some(safe()), (None, None)).unwrap();
    assert_ne!(saved.revision, first.revision);
    // A skipped draft saved again is a change (it is no longer skipped).
    let dir4 = tempfile::tempdir().unwrap();
    save_scoped_unless_same(
        dir4.path(),
        "base",
        defaults("base").unwrap(),
        Some(safe()),
        roles,
    )
    .unwrap();
    let skipped = skip_scoped(dir4.path(), "base", Some(safe())).unwrap();
    let back = save_scoped_unless_same(
        dir4.path(),
        "base",
        defaults("base").unwrap(),
        Some(safe()),
        roles,
    )
    .unwrap();
    assert!(!back.skipped);
    assert_ne!(back.revision, skipped.revision);
}

mod minimum_interval {
    //! The Gas Top Up with a minimum interval between two sends to the same wallet.
    use super::*;
    use crate::instructions::{cooldown_fixture as fx, operational as shape};

    fn op() -> String {
        fx::OPERATOR.to_checksum(None)
    }
    fn guard() -> String {
        fx::GUARDIAN.to_checksum(None)
    }
    fn confirmed(recipients: Option<Vec<GasRecipient>>) -> ConfirmedGasTopUp {
        ConfirmedGasTopUp {
            safe_address: None,
            chain: "base".into(),
            operator_address: op(),
            guardian_address: guard(),
            operator_amount: "2000000000000000".into(),
            guardian_amount: "250000000000000".into(),
            revision: "r".into(),
            recipients,
        }
    }

    #[test]
    fn intervals_read_in_plain_words() {
        for (seconds, words) in [
            (28_800, "8 hours"),
            (3_600, "hour"),
            (86_400, "24 hours"),
            (2_592_000, "720 hours"),
            (5_400, "1 hour 30 minutes"),
            (1_800, "30 minutes"),
            (60, "1 minute"),
            (45, "45 seconds"),
        ] {
            assert_eq!(plain_interval(seconds), words);
        }
        assert_eq!(
            settings_note(Some(28_800)),
            "Each amount is sent per top-up, at most once every 8 hours for each wallet. It is not a total. Receiving gas gives no control over your Safe."
        );
        assert_eq!(
            settings_note(None),
            "Each amount is sent per top-up, as often as needed. It is not a total. Receiving gas gives no control over your Safe."
        );
        assert_eq!(
            agent_amount_rule(Some(28_800)),
            "Each fixed amount is per call and is not a cumulative spending cap. The Safe allows one top-up per wallet every 8 hours."
        );
        assert_eq!(
            agent_amount_rule(None),
            "Each fixed amount is per call, repeatable, and is not a cumulative spending cap."
        );
    }

    /// The default pair keeps the package's keys and interval; only the amounts are the owner's.
    #[test]
    fn the_default_pair_keeps_each_roles_key_and_the_packages_interval() {
        let mut positions = fx::prototypes(8453);
        apply_confirmed(&mut positions, "base", &op(), &guard(), &confirmed(None)).unwrap();
        assert_eq!(
            checked_interval(8453, &positions).unwrap(),
            Some(fx::INTERVAL)
        );
        assert_eq!(positions[0].vars["amount"], "2000000000000000");
        assert_eq!(
            positions[0].vars["cooldown_key"],
            format!("{:#x}", shape::COOLDOWN_KEY_OPERATOR)
        );
        assert_eq!(
            positions[1].vars["cooldown_key"],
            format!("{:#x}", shape::COOLDOWN_KEY_GUARDIAN)
        );
    }

    /// Custom recipients: each gets the key derived from its own address, the roles keep
    /// theirs, and what the transpiler compiles from it decodes with exactly those keys.
    #[test]
    fn every_recipient_carries_its_own_key_and_the_compiled_leaves_decode() {
        let other = Address::repeat_byte(0x33);
        let another = Address::repeat_byte(0x44);
        let rows = vec![
            GasRecipient {
                recipient: op(),
                amount: "2000000000000000".into(),
            },
            GasRecipient {
                recipient: other.to_checksum(None),
                amount: "1000000000000000".into(),
            },
            GasRecipient {
                recipient: guard(),
                amount: "250000000000000".into(),
            },
            GasRecipient {
                recipient: another.to_checksum(None),
                amount: "3000000000000000".into(),
            },
        ];
        let mut positions = fx::prototypes(8453);
        apply_confirmed(
            &mut positions,
            "base",
            &op(),
            &guard(),
            &confirmed(Some(rows)),
        )
        .unwrap();
        assert_eq!(positions.len(), 4);
        assert_eq!(
            checked_interval(8453, &positions).unwrap(),
            Some(fx::INTERVAL)
        );
        let lib = fx::compile_blocking(8453, positions.clone());
        let mut seen = std::collections::BTreeMap::new();
        for action in lib.iter() {
            let t = shape::decode_fixed(action).expect("every composed leaf is the exact shape");
            let c = t.cooldown.expect("with the interval");
            assert_eq!(c.interval, fx::INTERVAL);
            assert!(c.pinned_on(8453));
            seen.insert(t.recipient, (c.key, t.amount));
        }
        let amount = |v: u64| U256::from(v);
        assert_eq!(
            seen,
            [
                (
                    fx::OPERATOR,
                    (shape::COOLDOWN_KEY_OPERATOR, amount(2_000_000_000_000_000))
                ),
                (
                    fx::GUARDIAN,
                    (shape::COOLDOWN_KEY_GUARDIAN, amount(250_000_000_000_000))
                ),
                (
                    other,
                    (
                        shape::cooldown_key_for(other),
                        amount(1_000_000_000_000_000)
                    )
                ),
                (
                    another,
                    (
                        shape::cooldown_key_for(another),
                        amount(3_000_000_000_000_000)
                    )
                ),
            ]
            .into_iter()
            .collect()
        );
        // Four wallets, four timers.
        let keys: std::collections::BTreeSet<_> = seen.values().map(|(k, _)| *k).collect();
        assert_eq!(keys.len(), 4);
    }

    /// The old two-call package composes exactly as before: no new value appears.
    #[test]
    fn the_two_call_package_gains_no_interval_values() {
        let mut positions = vec![
            position("${config.operator_address}", "500000000000000"),
            position("${config.guardian_address}", "250000000000000"),
        ];
        let other = Address::repeat_byte(0x33);
        let rows = vec![GasRecipient {
            recipient: other.to_checksum(None),
            amount: "1".into(),
        }];
        apply_confirmed(
            &mut positions,
            "base",
            &op(),
            &guard(),
            &confirmed(Some(rows)),
        )
        .unwrap();
        assert_eq!(positions.len(), 1);
        for key in shape::COOLDOWN_VARS {
            assert!(!positions[0].vars.contains_key(key), "{key}");
        }
        assert_eq!(checked_interval(8453, &positions).unwrap(), None);
    }

    /// Anything Orbit does not accept refuses before a root exists.
    #[test]
    fn positions_with_a_wrong_interval_value_are_refused() {
        let good = fx::prototypes(8453);
        assert_eq!(checked_interval(8453, &good).unwrap(), Some(fx::INTERVAL));
        // Base's helpers are not Ethereum's or HyperEVM's.
        assert!(checked_interval(1, &good).is_err());
        assert!(checked_interval(999, &good).is_err());
        assert!(checked_interval(10, &good).is_err());
        assert_eq!(
            checked_interval(999, &fx::prototypes(999)).unwrap(),
            Some(fx::INTERVAL)
        );
        let with = |index: usize, key: &str, value: Option<&str>| {
            let mut p = fx::prototypes(8453);
            match value {
                Some(v) => p[index].vars.insert(key.into(), v.into()),
                None => p[index].vars.remove(key),
            };
            checked_interval(8453, &p)
        };
        assert!(with(0, "min_interval", Some("0")).is_err());
        assert!(with(0, "min_interval", Some("2592001")).is_err());
        assert!(
            with(0, "min_interval", Some("3600")).is_err(),
            "the pair must agree"
        );
        assert!(with(1, "min_interval", None).is_err());
        assert!(
            with(
                0,
                "kv_store_address",
                Some("0x00000000000000000000000000000000000000ee")
            )
            .is_err()
        );
        assert!(
            with(
                1,
                "boolean_helper_address",
                Some("0x00c93e3b09ca2f544487d4298339765eadcd8353")
            )
            .is_err()
        );
        // The guardian's key on the operator's position; another wallet's key on a custom one.
        let guardian_key = format!("{:#x}", shape::COOLDOWN_KEY_GUARDIAN);
        assert!(with(0, "cooldown_key", Some(&guardian_key)).is_err());
        let mut custom = fx::prototypes(8453);
        custom[0]
            .vars
            .insert("to".into(), Address::repeat_byte(0x33).to_checksum(None));
        assert!(
            checked_interval(8453, &custom).is_err(),
            "the operator's key on another wallet"
        );
        custom[0].vars.insert(
            "cooldown_key".into(),
            format!("{:#x}", shape::cooldown_key_for(Address::repeat_byte(0x33))),
        );
        assert_eq!(checked_interval(8453, &custom).unwrap(), Some(fx::INTERVAL));
    }

    /// The owner's settings rows: the note says the wait, and a wait added to an unchanged
    /// amount is shown as a change.
    #[test]
    fn the_owner_rows_say_the_wait_and_mark_it_as_a_change() {
        let ctx = RowsContext {
            chain: "base".into(),
            chain_id: 8453,
            operator: Some(fx::OPERATOR),
            guardian: Some(fx::GUARDIAN),
            ..Default::default()
        };
        let before = vec![
            position("${config.operator_address}", "500000000000000"),
            position("${config.guardian_address}", "250000000000000"),
        ];
        let after = fx::prototypes(8453);
        let section = rows(&before, &after, &ctx);
        assert_eq!(
            section.note.as_deref(),
            Some(settings_note(Some(28_800)).as_str())
        );
        assert!(section.rows.iter().all(|r| r.status == RowStatus::Changed));
        assert!(
            section.rows[0]
                .text
                .starts_with("0.0005 ETH each time to your agent wallet")
        );
        let kept = rows(&after, &after, &ctx);
        assert!(kept.rows.iter().all(|r| r.status == RowStatus::Kept));
        let old = rows(&before, &before, &ctx);
        assert_eq!(old.note.as_deref(), Some(settings_note(None).as_str()));
    }

    #[test]
    fn the_timer_says_when_the_next_top_up_is_possible() {
        // Never sent: possible now.
        let never = CooldownStatus::new(28_800, 0, 1_800_000_000);
        assert!(!never.too_early());
        assert_eq!(never.too_early_notice(), None);
        assert_eq!(never.json()["possible_now"], true);
        assert_eq!(never.json()["next_top_up_at"], serde_json::Value::Null);
        // Sent one hour ago: seven hours left.
        let last = 1_800_000_000u64;
        let waiting = CooldownStatus::new(28_800, last, last + 3_600);
        assert!(waiting.too_early());
        assert_eq!(waiting.wait_seconds(), 25_200);
        assert_eq!(
            waiting.too_early_notice().unwrap(),
            "The next gas top-up for this wallet is possible at 16:00 UTC. Nothing was sent."
        );
        assert_eq!(waiting.json()["possible_now"], false);
        assert_eq!(waiting.json()["next_top_up_unix"], last + 28_800);
        assert_eq!(waiting.json()["wait_seconds"], 25_200);
        // One second short is still too early (the leaf reverts while next > now); the exact
        // second is not.
        assert!(CooldownStatus::new(28_800, last, last + 28_799).too_early());
        assert!(!CooldownStatus::new(28_800, last, last + 28_800).too_early());
        assert_eq!(
            CooldownStatus::new(28_800, last, last + 28_799)
                .wait_notice()
                .unwrap(),
            "The next gas top-up for this wallet is possible at 16:00 UTC."
        );
        // More than a day away, the date is said too.
        assert_eq!(
            CooldownStatus::new(2_592_000, last, last + 60)
                .wait_notice()
                .unwrap(),
            "The next gas top-up for this wallet is possible at 14 Feb 2027, 08:00 UTC."
        );
        assert_eq!(
            one_top_up_sentence("0.002 ETH"),
            "One top-up of 0.002 ETH can be sent now. The rest needs gas sent to the wallet directly."
        );
    }
}
