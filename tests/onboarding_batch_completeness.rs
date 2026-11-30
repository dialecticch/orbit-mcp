//! One batch per chain contains everything the owner must sign, including the
//! module loss caps (`LossCapKind`), so `verify_setup` and `plan_calls` can see them.

use orbit_mcp::setup::requirements::{LossCapKind, Requirement, label};

/// Every module-level loss cap is a requirement, so `covered` and the post-state
/// re-check can see its calls.
#[test]
fn all_three_module_loss_caps_are_requirements() {
    let labels: Vec<String> = LossCapKind::ALL
        .into_iter()
        .map(|kind| label(&Requirement::PositionLossCap { kind }))
        .collect();

    assert_eq!(
        labels,
        vec![
            "position_loss_cap:position_increase",
            "position_loss_cap:position_decrease",
            "position_loss_cap:swap",
        ],
        "all three caps must be distinct, nameable requirements"
    );
}

/// Each kind maps to the setter the migration path already emits. A typo here
/// produces a batch that simulates clean and configures nothing.
#[test]
fn each_cap_names_the_setter_the_module_actually_exposes() {
    assert_eq!(
        LossCapKind::PositionIncrease.setter(),
        "setMaxPositionIncreaseLossBps(uint256)"
    );
    assert_eq!(
        LossCapKind::PositionDecrease.setter(),
        "setMaxPositionDecreaseLossBps(uint256)"
    );
    assert_eq!(LossCapKind::Swap.setter(), "setMaxSwapLossBps(uint256)");
}

/// The default cap must be non-zero and bounded.
// Pins DEFAULT_BPS inside the (0, 100] band: 0 bps refuses every position and
// more than 1% is not a ratifiable default.
#[allow(clippy::assertions_on_constants)]
#[test]
fn the_default_cap_is_nonzero_and_conservative() {
    assert!(
        LossCapKind::DEFAULT_BPS > 0,
        "0 bps is the trap this whole wave exists to delete — it tolerates no \
         loss and reverts every action"
    );
    assert!(
        LossCapKind::DEFAULT_BPS <= 100,
        "a default above 1% is not a conservative starting point for a value the \
         owner ratifies rather than chooses"
    );
}

/// A fourth cap added to the module must not be silently omitted from
/// onboarding. `ALL` is what the derivation and the planner both iterate.
#[test]
fn the_cap_set_is_closed_and_iterable() {
    assert_eq!(
        LossCapKind::ALL.len(),
        3,
        "if the module gains a fourth loss cap, ALL is the one place that must \
         change — and this assertion is what tells you"
    );
    let mut seen: Vec<&str> = LossCapKind::ALL.iter().map(|k| k.label()).collect();
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(seen.len(), 3, "every kind must have a distinct label");
}
