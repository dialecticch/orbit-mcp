//! Before the module exists, missing settings come with the setup approval,
//! and the configuration-only path refuses a delivered batch like the ordinary
//! path does.
use super::{settings_only_answer, settings_with_setup_approval};

fn planned(n: usize) -> crate::onboard::PlannedCalls {
    crate::onboard::PlannedCalls {
        module_refusal: None,
        calls: (0..n)
            .map(|_| crate::owner_tx::OwnerCall {
                to: alloy::primitives::Address::repeat_byte(2),
                sig: "setFeedRoute(address,address,uint256,address,uint256)".into(),
                args: vec![],
                summary: "Price route for USDC".into(),
            })
            .collect(),
        covered: vec![],
        notes: vec![],
        dropped: vec![],
        nothing_to_do: false,
        aggregator_conflicts: vec![],
        cooldown_choice_needed: false,
        cooldown_unreadable: false,
    }
}

#[test]
fn settings_before_the_module_exists_come_with_the_setup_approval() {
    let module = alloy::primitives::Address::repeat_byte(2);
    let answer = settings_with_setup_approval(settings_only_answer("0x01", module, &planned(1)));
    let message = answer["message"].as_str().unwrap();
    assert!(
        message.contains("come with your setup approval"),
        "{message}"
    );
    assert!(!message.contains("Pending changes"), "{message}");
    assert_eq!(answer["next_action"]["tool"], "generate_onboarding_batch");
    assert_eq!(answer["settings"][0], "Price route for USDC");
    // Nothing to sign stays nothing to sign.
    let nothing = settings_only_answer("0x01", module, &planned(0));
    assert_eq!(settings_with_setup_approval(nothing.clone()), nothing);
}

#[test]
fn the_root_unchanged_path_uses_the_setup_wording_when_the_module_is_missing() {
    const SRC: &str = include_str!("compose_tools.rs");
    let at = SRC
        .find("let unchanged = settings_only_answer(")
        .expect("the root-unchanged answer");
    let arm = &SRC[at..at + 400];
    assert!(arm.contains("if module_missing"), "{arm}");
    assert!(
        arm.contains("settings_with_setup_approval(unchanged)"),
        "{arm}"
    );
}

#[test]
fn the_configuration_only_path_refuses_a_missing_module_too() {
    const SRC: &str = include_str!("compose_tools.rs");
    let start = SRC
        .find("async fn compose_runtime_only(")
        .expect("the path");
    let body = &SRC[start..];
    let end = body.find("\n    }\n").unwrap();
    let body = &body[..end];
    let installing = body
        .find("let installing = live_root == alloy::primitives::B256::ZERO && !from_zero;")
        .expect("installing");
    let refusal = body
        .find("if module_missing && !installing {")
        .expect("the refusal");
    assert!(installing < refusal);
    let next = body[refusal..].lines().nth(1).unwrap_or_default().trim();
    assert_eq!(next, "return Err(module_not_created_yet());");
}
