//! The owner page runs every setup step itself, so setup never waits on
//! an agent chat. The page records the answers and the package choice, then
//! Continue runs `run_quick_setup` (which installs the chosen packages,
//! drafts the limits from the recorded answers and composes; the order is
//! pinned by `the_setup_mandate_is_drafted_between_config_and_compose`), and
//! it generates the setup batch for the owner's signature.
use super::ConsoleAction;

#[test]
fn the_page_can_run_every_setup_step_without_an_agent() {
    for step in [
        "record_quick_setup_inputs",
        "select_setup_packages",
        "run_quick_setup",
        "generate_onboarding_batch",
    ] {
        assert!(
            ConsoleAction::from_name(step).is_some(),
            "the owner page cannot run {step}"
        );
    }
}

#[test]
fn the_page_run_waits_for_the_whole_corridor() {
    const SRC: &str = include_str!("console.rs");
    let arm = SRC.find("ConsoleAction::RunQuickSetup =>").unwrap();
    let line = &SRC[arm..arm + 200];
    assert!(
        line.contains("run_quick_setup_to_completion"),
        "the page's Continue must run setup to its stop, not start it and leave: {line}"
    );
}
