use super::*;

#[test]
fn only_the_corridor_packages_stay_mandate_free() {
    assert_eq!(selection_need([STARTER_KIT, BASIC_OPS]), MandateNeed::None);
    assert_eq!(selection_need([STARTER_KIT]), MandateNeed::None);
    for extra in [
        "dialectic/erc20-transfers",
        "dialectic/gas-top-up",
        "dialectic/tokenized-stocks",
    ] {
        assert_eq!(
            selection_need([STARTER_KIT, BASIC_OPS, extra]),
            MandateNeed::Required,
            "{extra}"
        );
    }
    assert_eq!(
        optional_ids([STARTER_KIT, "dialectic/gas-top-up", BASIC_OPS]),
        vec!["dialectic/gas-top-up".to_string()]
    );
}

#[test]
fn the_why_is_plain_and_names_the_signature() {
    assert!(WHY_LIMITS.contains("one more signature"));
    for word in [
        "mandate",
        "root",
        "compose",
        "co-owner",
        "safe owner",
        "you chose",
    ] {
        assert!(!WHY_LIMITS.to_lowercase().contains(word), "{word}");
    }
    let next = limits_not_answered_next("base-safe");
    assert!(next.contains(WHY_LIMITS) && next.contains("propose_global_mandate"));
}

#[test]
fn the_reason_is_served_only_for_optional_packages() {
    assert_eq!(why_for([STARTER_KIT, BASIC_OPS]), None);
    assert_eq!(
        why_for([STARTER_KIT, "dialectic/gas-top-up"]),
        Some(WHY_LIMITS)
    );
}

#[test]
fn a_finished_setup_owes_no_limits_step_for_optional_packages() {
    let ids = [STARTER_KIT, BASIC_OPS, "dialectic/gas-top-up"];
    assert_eq!(need_while_setting_up(false, ids), MandateNeed::Required);
    assert_eq!(why_while_setting_up(false, ids), Some(WHY_LIMITS));
    assert_eq!(need_while_setting_up(true, ids), MandateNeed::None);
    assert_eq!(why_while_setting_up(true, ids), None);
    assert_eq!(
        need_while_setting_up(false, [STARTER_KIT, BASIC_OPS]),
        MandateNeed::None
    );
}
