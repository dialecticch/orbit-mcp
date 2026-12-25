//! A chosen module wait flows into the batch that is signed, a batch without a choice
//! stops at one plain question, and the value appears in the batch's settings review.
use super::*;
use crate::onboard::plan_calls;
use crate::setup::{
    CheckStatus,
    cooldowns::{CooldownKind, QUESTION},
    requirements::{Requirement, tests_support::demo_settings},
};

fn plan(chosen: Option<u64>, status: CheckStatus, root: bool) -> crate::onboard::PlannedCalls {
    plan_on(chosen, status, root, Some(false))
}

fn plan_on(
    chosen: Option<u64>,
    status: CheckStatus,
    root: bool,
    module_enabled: Option<bool>,
) -> crate::onboard::PlannedCalls {
    let cfg = demo_settings(false).machines["demo"].clone();
    let mut pairs = vec![(Requirement::ModuleExists, CheckStatus::Ok)];
    for kind in CooldownKind::ALL {
        pairs.push((
            Requirement::ModuleCooldown {
                kind,
                chosen_seconds: chosen,
            },
            status,
        ));
    }
    if root {
        pairs.push((Requirement::RootMatches, CheckStatus::Missing));
    }
    plan_calls(
        "demo",
        &cfg,
        module_enabled,
        Some(B256::ZERO),
        root.then(|| B256::repeat_byte(7)),
        &pairs,
        &Default::default(),
        false,
        &[],
        &Default::default(),
        &Default::default(),
        &crate::chain::module_factory::CreationRoute::Restricted,
        &crate::onboard::setup_batch::ModulePrediction::NotRead,
    )
}

#[test]
fn a_choice_flows_into_the_batch_as_both_setters_before_the_root() {
    let cfg = demo_settings(false).machines["demo"].clone();
    for status in [CheckStatus::Missing, CheckStatus::Unverified] {
        let planned = plan(Some(600), status, true);
        assert!(!planned.cooldown_choice_needed);
        let setters: Vec<_> = planned
            .calls
            .iter()
            .filter(|c| CooldownKind::is_setter(&c.sig))
            .collect();
        assert_eq!(setters.len(), 2, "{:?}", planned.calls);
        for call in &setters {
            assert_eq!(call.to, cfg.module);
            assert_eq!(call.args, vec!["600".to_string()]);
        }
        let root = planned
            .calls
            .iter()
            .position(|c| c.sig == "setAllowedInstrRoot(bytes32)")
            .unwrap();
        assert!(
            planned
                .calls
                .iter()
                .take(root)
                .filter(|c| CooldownKind::is_setter(&c.sig))
                .count()
                == 2,
            "the waits are set before the root"
        );
        assert!(planned.dropped.is_empty(), "{:?}", planned.dropped);
        assert_eq!(
            crate::setup::cooldowns::planned_waits(&planned.calls, cfg.module),
            Ok(Some(crate::setup::cooldowns::PlannedWaits {
                swap: Some(600),
                instruction: Some(600)
            }))
        );
    }
}

#[test]
fn no_choice_stops_the_step_and_nothing_is_invented() {
    for status in [CheckStatus::Missing, CheckStatus::Unverified] {
        let planned = plan(None, status, true);
        assert!(planned.cooldown_choice_needed);
        assert!(
            !planned
                .calls
                .iter()
                .any(|c| CooldownKind::is_setter(&c.sig)),
            "no value Orbit picked"
        );
    }
    let stop = choice_refusal("base");
    assert_eq!(stop.message, QUESTION);
    let data = stop.data.unwrap();
    assert_eq!(data["code"], crate::setup::cooldowns::CHOICE_NEEDED);
    assert_eq!(
        data["options_seconds"],
        serde_json::json!([30, 120, 600, 1800])
    );
}

#[test]
fn a_wait_already_on_chain_needs_nothing() {
    for chosen in [None, Some(30)] {
        let planned = plan(chosen, CheckStatus::Ok, false);
        assert!(!planned.cooldown_choice_needed);
        assert!(
            !planned
                .calls
                .iter()
                .any(|c| CooldownKind::is_setter(&c.sig))
        );
    }
}

#[test]
fn the_chosen_value_appears_in_the_settings_review() {
    let state = tempfile::tempdir().unwrap();
    let cfg = demo_settings(false).machines["demo"].clone();
    let root = B256::repeat_byte(7);
    let planned = plan(Some(120), CheckStatus::Missing, true);
    // A composition with no other settings still shows the wait.
    let snapshot = with_settings(
        state.path(),
        "demo",
        "base",
        None,
        &planned.calls,
        cfg.module,
        Some(root),
    )
    .unwrap()
    .unwrap();
    snapshot.verify_seal().unwrap();
    let review = snapshot.review();
    let sections = review["owner_text"]["sections"].as_array().unwrap();
    assert_eq!(sections.len(), 1);
    assert_eq!(sections[0]["kind"], "module_cooldowns");
    assert_eq!(
        sections[0]["rows"][0]["text"],
        crate::setup::cooldowns::sentence(120)
    );
    // Recorded for the root, so the bound batch reads the same sealed words.
    let loaded = consent::load_for_root(state.path(), "demo", root, cfg.safe, 8453)
        .unwrap()
        .unwrap();
    assert_eq!(loaded, snapshot);
    // Preparing again replaces the section, never stacks it.
    let again = with_settings(
        state.path(),
        "demo",
        "base",
        Some(snapshot.clone()),
        &plan(Some(1800), CheckStatus::Missing, true).calls,
        cfg.module,
        Some(root),
    )
    .unwrap()
    .unwrap();
    let text = again.owner_text.sections;
    assert_eq!(text.len(), 1);
    assert_eq!(
        text[0].rows[0].text,
        crate::setup::cooldowns::sentence(1800)
    );
    // No setter, or no root: unchanged.
    assert_eq!(
        with_settings(
            state.path(),
            "demo",
            "base",
            None,
            &[],
            cfg.module,
            Some(root)
        )
        .unwrap(),
        None
    );
    assert_eq!(
        with_settings(
            state.path(),
            "demo",
            "base",
            None,
            &planned.calls,
            cfg.module,
            None
        )
        .unwrap(),
        None
    );
}

#[test]
fn chat_choices_are_recorded_only_from_the_offered_list() {
    let state = tempfile::tempdir().unwrap();
    record_choice(state.path(), "base", None).unwrap();
    assert_eq!(
        crate::setup::cooldowns::chosen_seconds(state.path(), "base"),
        None
    );
    let refused = record_choice(state.path(), "base", Some(300)).unwrap_err();
    assert_eq!(
        refused.data.unwrap()["code"],
        crate::setup::cooldowns::CHOICE_NEEDED
    );
    record_choice(state.path(), "base", Some(600)).unwrap();
    assert_eq!(
        crate::setup::cooldowns::chosen_seconds(state.path(), "base"),
        Some(600)
    );
}

/// An unread wait on a live module stops the batch plainly: nothing is
/// planned over it, nothing is dropped, and the refusal is immediate.
#[test]
fn an_unread_wait_on_a_live_module_stops_plainly() {
    for chosen in [None, Some(120)] {
        let planned = plan_on(chosen, CheckStatus::Unverified, false, Some(true));
        assert!(planned.cooldown_unreadable);
        assert!(
            !planned
                .calls
                .iter()
                .any(|c| CooldownKind::is_setter(&c.sig))
        );
        assert!(
            !planned
                .dropped
                .iter()
                .any(|d| d.label.starts_with("module_cooldown")),
            "an unread wait is a stop, not a drop"
        );
        let stop = stop(&planned, "base").expect("the batch stops");
        assert_eq!(
            stop.message,
            "Orbit couldn't read this Safe's wait setting; nothing was prepared. Try again."
        );
        assert_eq!(
            stop.data.unwrap()["code"],
            crate::setup::cooldowns::UNREADABLE
        );
    }
    // On a module this batch enables the unread wait is a fresh 0: planned.
    let fresh = plan_on(Some(120), CheckStatus::Unverified, false, Some(false));
    assert!(!fresh.cooldown_unreadable);
    assert!(stop(&fresh, "base").is_none());
    // On a live module whose wait reads 0, the choice is still asked for.
    let zero = plan_on(None, CheckStatus::Missing, false, Some(true));
    assert!(zero.cooldown_choice_needed && !zero.cooldown_unreadable);
    assert_eq!(
        stop(&zero, "base").unwrap().data.unwrap()["code"],
        crate::setup::cooldowns::CHOICE_NEEDED
    );
}

/// run_quick_setup relays the wait stop with its code and choices, and
/// without the unrelated fallback line.
#[cfg(feature = "write")]
#[test]
fn the_setup_run_keeps_the_wait_question_intact() {
    let ask = crate::tools::write_tools::generated_from_error(&choice_refusal("base"));
    assert_eq!(ask["code"], crate::setup::cooldowns::CHOICE_NEEDED);
    assert_eq!(
        ask["options_seconds"],
        serde_json::json!([30, 120, 600, 1800])
    );
    assert!(ask.get("fallback").is_none(), "{ask}");
    let unread = crate::tools::write_tools::generated_from_error(&unreadable_refusal("base"));
    assert_eq!(unread["code"], crate::setup::cooldowns::UNREADABLE);
    assert!(unread.get("fallback").is_none(), "{unread}");
}

/// Only the removal flow, and only when it adds nothing and removes
/// something, skips the wait question.
#[test]
fn only_a_removal_only_flow_skips_the_wait_question() {
    let args =
        |add: serde_json::Value, remove: serde_json::Value| -> super::super::ComposeRootArgs {
            serde_json::from_value(serde_json::json!({
                "safe": "demo", "add_packages": add, "remove_position_ids": remove,
            }))
            .unwrap()
        };
    let removal = args(serde_json::json!([]), serde_json::json!(["1"]));
    assert!(removal_only(true, &removal));
    assert!(!removal_only(false, &removal), "caller input never exempts");
    let adding = args(
        serde_json::json!([{"package_id": "dialectic/starter-kit"}]),
        serde_json::json!(["1"]),
    );
    assert!(!removal_only(true, &adding));
    let nothing_removed = args(serde_json::json!([]), serde_json::json!([]));
    assert!(!removal_only(true, &nothing_removed));
}

/// The source Safe's module wait is copied only when both waits
/// read equal and are an offered choice; an unread module copies nothing.
#[tokio::test]
async fn the_source_wait_is_copied_only_when_equal_and_offered() {
    use crate::onboard::rpc_stub_tests_support as rpc;
    use alloy::sol_types::{SolCall as _, SolValue as _};
    let module = Address::repeat_byte(0x3c);
    let serve = |swap: u64, instr: u64| async move {
        let stub = rpc::state(16, 0x11);
        {
            let mut s = stub.lock().unwrap();
            for (data, value) in [
                (
                    crate::chain::module::IMakinaXModule::swapCooldownDurationCall {}.abi_encode(),
                    swap,
                ),
                (
                    crate::chain::module::IMakinaXModule::instrCooldownDurationCall {}.abi_encode(),
                    instr,
                ),
            ] {
                let bytes = alloy::primitives::U256::from(value).abi_encode();
                s.calls.insert((module, data.clone()), bytes.clone());
                s.latest_calls.insert((module, data), bytes);
            }
        }
        let url = rpc::serve(stub).await;
        crate::chain::provider_from_endpoints(&[url], "rpc_urls").unwrap()
    };
    let p = serve(120, 120).await;
    assert_eq!(source_wait(&p, module).await, Some(120));
    let p = serve(120, 600).await;
    assert_eq!(source_wait(&p, module).await, None);
    let p = serve(0, 0).await;
    assert_eq!(source_wait(&p, module).await, None);
    let dead =
        crate::chain::provider_from_endpoints(&["http://127.0.0.1:1".to_string()], "rpc_urls")
            .unwrap();
    assert_eq!(source_wait(&dead, module).await, None);
}
