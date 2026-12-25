use super::*;

#[test]
fn only_the_offered_choices_are_recorded_and_there_is_no_default() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(
        load(dir.path(), 8453),
        None,
        "no choice means none, never a default"
    );
    assert_eq!(chosen_seconds(dir.path(), "base"), None);
    assert_eq!(OPTIONS_SECONDS, [30, 120, 600, 1800]);
    for bad in [0, 1, 5, 60, 300, 900, 3600] {
        assert!(save(dir.path(), 8453, bad).is_err(), "{bad}");
    }
    assert_eq!(load(dir.path(), 8453), None);
    for choice in OPTIONS_SECONDS {
        save(dir.path(), 8453, choice).unwrap();
        assert_eq!(chosen_seconds(dir.path(), "base"), Some(choice));
    }
    // Per network: another network still has no choice.
    assert_eq!(chosen_seconds(dir.path(), "mainnet"), None);
}

#[test]
fn a_damaged_or_foreign_choice_is_no_choice() {
    let dir = tempfile::tempdir().unwrap();
    let file = path(dir.path(), 8453);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let write = |v: serde_json::Value| std::fs::write(&file, v.to_string()).unwrap();
    write(serde_json::json!({"seconds": 120}));
    assert_eq!(load(dir.path(), 8453), None);
    // Another network's file, a value that is not a choice, the old format.
    write(serde_json::json!({"schema_version":2,"chain_id":1,"seconds":120,"chosen_at":0}));
    assert_eq!(load(dir.path(), 8453), None);
    write(serde_json::json!({"schema_version":2,"chain_id":8453,"seconds":300,"chosen_at":0}));
    assert_eq!(load(dir.path(), 8453), None);
    write(serde_json::json!({"schema_version":1,"chain_id":8453,"minutes":5,"chosen_at":0}));
    assert_eq!(load(dir.path(), 8453), None);
    write(serde_json::json!({"schema_version":2,"chain_id":8453,"seconds":600,"chosen_at":0}));
    assert_eq!(load(dir.path(), 8453), Some(600));
}

#[test]
fn the_owner_words_name_the_wait_plainly() {
    assert_eq!(
        sentence(120),
        "At most one swap every 2 minutes, and the same action on the same position at most once every 2 minutes. Steps inside one action aren't slowed."
    );
    assert!(sentence(30).starts_with("At most one swap every 30 seconds,"));
    assert_eq!(duration_words(600), "10 minutes");
    assert_eq!(duration_words(1800), "30 minutes");
    for text in [QUESTION, &sentence(600)] {
        assert!(!text.contains("cooldown") && !text.contains('_'), "{text}");
    }
    assert!(QUESTION.contains("30 seconds, 2 minutes, 10 minutes or 30 minutes"));
    let data = choice_needed_data("base");
    assert_eq!(data["code"], CHOICE_NEEDED);
    assert_eq!(
        data["options_seconds"],
        serde_json::json!([30, 120, 600, 1800])
    );
}

fn call(to: Address, sig: &str, args: &[&str]) -> crate::owner_tx::OwnerCall {
    crate::owner_tx::OwnerCall {
        to,
        sig: sig.into(),
        args: args.iter().map(|a| a.to_string()).collect(),
        summary: String::new(),
    }
}
const SWAP: &str = "setSwapCooldownDuration(uint256)";
const INSTR: &str = "setInstrCooldownDuration(uint256)";

#[test]
fn the_planned_values_are_read_from_the_batch_itself() {
    let module = Address::repeat_byte(9);
    assert_eq!(planned_waits(&[], module), Ok(None));
    let calls = [
        call(module, "setMaxSwapLossBps(uint256)", &["50"]),
        call(Address::repeat_byte(1), SWAP, &["1"]),
        call(module, SWAP, &["600"]),
    ];
    let planned = planned_waits(&calls, module).unwrap().unwrap();
    assert_eq!(
        planned,
        PlannedWaits {
            swap: Some(600),
            instruction: None
        }
    );
    let section = settings_section(&planned, Origin::UNKNOWN);
    assert_eq!(section.kind, crate::settings_consent::Kind::ModuleCooldowns);
    assert_eq!(section.title, TITLE);
    // One setter alone is described alone .
    assert_eq!(
        section.rows[0].text,
        "At most one swap every 10 minutes. Steps inside one action aren't slowed."
    );
}

/// Shown = signed: two different values are each described as set.
#[test]
fn different_values_are_described_separately() {
    let module = Address::repeat_byte(9);
    let calls = [call(module, SWAP, &["30"]), call(module, INSTR, &["1800"])];
    let planned = planned_waits(&calls, module).unwrap().unwrap();
    assert_eq!(
        sentence_for(&planned),
        "At most one swap every 30 seconds, and the same action on the same position at most once every 30 minutes. Steps inside one action aren't slowed."
    );
    // The same value on both: one plain sentence.
    let same = [call(module, SWAP, &["120"]), call(module, INSTR, &["120"])];
    assert_eq!(
        sentence_for(&planned_waits(&same, module).unwrap().unwrap()),
        sentence(120)
    );
    assert_eq!(
        sentence_for(&PlannedWaits {
            swap: None,
            instruction: Some(120)
        }),
        "The same action on the same position at most once every 2 minutes. Steps inside one action aren't slowed."
    );
}

/// A setter that appears twice, or can't be decoded, refuses the review.
#[test]
fn a_duplicate_or_undecodable_setter_refuses_the_review() {
    let module = Address::repeat_byte(9);
    for bad in [
        vec![call(module, SWAP, &["30"]), call(module, SWAP, &["1800"])],
        vec![call(module, INSTR, &["not-a-number"])],
        vec![call(module, SWAP, &[])],
        vec![call(module, SWAP, &["30", "1"])],
    ] {
        assert_eq!(planned_waits(&bad, module), Err(WAITS_UNREADABLE));
        let review = settings_only_review(&bad, module, None).unwrap();
        assert!(review["owner_text"].is_null(), "fail closed: {review}");
    }
}

/// A settings-only update (no root) that sets the waits shows
/// them in its settings review, from its own calls.
#[test]
fn a_settings_only_review_shows_the_wait_it_sets() {
    let module = Address::repeat_byte(9);
    let setter = crate::owner_tx::OwnerCall {
        to: module,
        sig: "setInstrCooldownDuration(uint256)".into(),
        args: vec!["1800".into()],
        summary: String::new(),
    };
    assert_eq!(settings_only_review(&[], module, None), None);
    let review = settings_only_review(std::slice::from_ref(&setter), module, None).unwrap();
    assert_eq!(review["entries"], serde_json::json!([]));
    let section = &review["owner_text"]["sections"][0];
    assert_eq!(section["kind"], "module_cooldowns");
    assert_eq!(
        section["rows"][0]["text"],
        sentence_for(&PlannedWaits {
            swap: None,
            instruction: Some(1800)
        })
    );
    // A setter on another contract is not this module's wait.
    let other = crate::owner_tx::OwnerCall {
        to: Address::repeat_byte(1),
        ..setter
    };
    assert_eq!(settings_only_review(&[other], module, None), None);
}

/// A wait of 0 is fixed by answering one question inside the next
/// permissions update (compose_root `module_cooldown_seconds`, or Pending
/// changes on the owner page), never by two standalone Safe-app calls, and
/// the words say that one choice sets both waits.
#[test]
fn a_missing_wait_points_to_the_next_permissions_update_and_explains_both_waits() {
    let module = Address::repeat_byte(0x11);
    for kind in CooldownKind::ALL {
        for chosen in [None, Some(120)] {
            let fix = verify_fix(kind, chosen, module);
            assert_eq!(fix.owner, crate::setup::Fixer::SafeOwner);
            assert_eq!(fix.where_, "your next permissions update");
            assert!(fix.action.contains(BOTH_WAITS), "{}", fix.action);
            assert!(fix.action.contains("Pending changes"), "{}", fix.action);
            let text = serde_json::to_string(&fix.params).unwrap() + &fix.action;
            for standalone in [
                "setSwapCooldownDuration",
                "setInstrCooldownDuration",
                "Safe app",
            ] {
                assert!(!text.contains(standalone), "{standalone}: {text}");
            }
            assert_eq!(
                fix.params["answer_with"],
                "compose_root module_cooldown_seconds"
            );
            assert_eq!(
                fix.params["covers"],
                serde_json::json!(["swap", "instruction"])
            );
            assert_eq!(fix.params["wait"], kind.label());
            assert_eq!(fix.params["chosen_seconds"], serde_json::json!(chosen));
            assert!(
                crate::onboard::owner_words::jargon(&fix.action, &[]).is_empty(),
                "{}",
                fix.action
            );
        }
    }
    assert!(
        verify_fix(CooldownKind::Swap, None, module)
            .action
            .starts_with(QUESTION)
    );
    assert!(
        verify_fix(CooldownKind::Swap, Some(120), module)
            .action
            .starts_with("Your chosen wait of 2 minutes goes into your next permissions update.")
    );
}

/// The wait line says where once, in a sentence that reads.
#[test]
fn the_wait_line_names_the_permissions_update_once() {
    let module = Address::repeat_byte(0x11);
    for kind in CooldownKind::ALL {
        for chosen in [None, Some(30)] {
            let line = crate::setup::instruction_line(&verify_fix(kind, chosen, module));
            assert!(!line.contains("In the your"), "{line}");
            assert_eq!(line.matches(WHERE).count(), 1, "{line}");
            assert!(line.contains("Pending changes"), "{line}");
        }
    }
    let line = crate::setup::instruction_line(&verify_fix(CooldownKind::Swap, Some(30), module));
    assert!(
        line.starts_with("Your chosen wait of 30 seconds goes into your next permissions update."),
        "{line}"
    );
}

/// The care level sets the wait; the values are the existing
/// choices, and 30 minutes is not a care level.
#[test]
fn the_care_level_sets_the_wait() {
    use crate::presets::RiskTier;
    assert_eq!(wait_for_care_level(RiskTier::Cautious), 600);
    assert_eq!(wait_for_care_level(RiskTier::Balanced), 120);
    assert_eq!(wait_for_care_level(RiskTier::Active), 30);
    for tier in [RiskTier::Cautious, RiskTier::Balanced, RiskTier::Active] {
        assert!(OPTIONS_SECONDS.contains(&wait_for_care_level(tier)));
    }
    assert_eq!(wait_for_care_level_name("Balanced"), Some(120));
    assert_eq!(wait_for_care_level_name("conservative"), Some(600));
    assert_eq!(wait_for_care_level_name("reckless"), None);
}

/// A new network copies the source wait only when both waits are
/// equal and an offered choice.
#[test]
fn only_an_equal_offered_wait_is_copied() {
    assert_eq!(copyable_wait(120, 120), Some(120));
    assert_eq!(copyable_wait(1800, 1800), Some(1800));
    assert_eq!(copyable_wait(120, 600), None);
    assert_eq!(copyable_wait(0, 0), None);
    assert_eq!(copyable_wait(300, 300), None);
}

/// An explicit or copied wait is never replaced by a care level;
/// a care-level wait may be; an older file counts as the owner's choice.
#[test]
fn a_care_level_never_replaces_an_explicit_wait() {
    let dir = tempfile::tempdir().unwrap();
    assert!(care_level_may_set(dir.path(), 8453));
    save_from(dir.path(), 8453, 600, WaitSource::CareLevel).unwrap();
    assert_eq!(load_source(dir.path(), 8453), Some(WaitSource::CareLevel));
    assert!(care_level_may_set(dir.path(), 8453));
    save(dir.path(), 8453, 1800).unwrap();
    assert!(!care_level_may_set(dir.path(), 8453));
    save_from(dir.path(), 8453, 120, WaitSource::SourceSafe).unwrap();
    assert!(!care_level_may_set(dir.path(), 8453));
    let file = path(dir.path(), 8453);
    std::fs::write(
        &file,
        serde_json::json!({"schema_version":2,"chain_id":8453,"seconds":600,"chosen_at":0})
            .to_string(),
    )
    .unwrap();
    assert_eq!(load(dir.path(), 8453), Some(600));
    assert_eq!(load_source(dir.path(), 8453), Some(WaitSource::Owner));
}

/// The choice file keeps its format, so an older build still
/// reads it; the source sits beside it and speaks only for its own choice.
#[test]
fn the_choice_file_stays_readable_by_older_builds() {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    struct Rc3ChoiceFile {
        schema_version: u32,
        chain_id: u64,
        seconds: u64,
        chosen_at: i64,
    }
    let dir = tempfile::tempdir().unwrap();
    save_from(dir.path(), 8453, 600, WaitSource::CareLevel).unwrap();
    let bytes = std::fs::read(path(dir.path(), 8453)).unwrap();
    let old: Rc3ChoiceFile = serde_json::from_slice(&bytes).expect("rc.3 reads it");
    assert_eq!(old.seconds, 600);
    assert_eq!(load_source(dir.path(), 8453), Some(WaitSource::CareLevel));
    // An older build rewrites the choice (no source update): the owner's.
    std::fs::write(
        path(dir.path(), 8453),
        serde_json::json!({"schema_version":2,"chain_id":8453,"seconds":1800,"chosen_at":1})
            .to_string(),
    )
    .unwrap();
    assert_eq!(load_source(dir.path(), 8453), Some(WaitSource::Owner));
    assert!(!care_level_may_set(dir.path(), 8453));
}
