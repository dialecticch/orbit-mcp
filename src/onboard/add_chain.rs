//! Add-a-chain: the same operator sets up the same Safe on a second chain.
//! Addresses match where canonical contracts sit at the same code; that is
//! a measurement, restated with its precondition by [`cross_chain_promise`].
//! The operator keystore is the single point of failure for a sole-owner Safe.

use super::quick_setup::QuickSetupState;
use crate::policy::global::GlobalMandate;

/// Whether `MANDATE_SIGNED` may be skipped on this run.
///
/// The only function allowed to produce a skip for the driver, since a skip bypasses
/// evaluation entirely (see `driver::next_action`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MandateSkip {
    /// A signed global mandate already governs this Safe. Skip the ceremony.
    Covered,
    /// Sign it. The reason is carried so the flow can say WHY it is asking
    /// again rather than just asking.
    Required(String),
}

impl MandateSkip {
    /// The `skip` list for [`super::driver::next_action`].
    pub fn skipped_states(&self) -> Vec<QuickSetupState> {
        match self {
            MandateSkip::Covered => vec![QuickSetupState::MandateSigned],
            MandateSkip::Required(_) => vec![],
        }
    }
}

/// Decide whether an existing global mandate covers this Safe.
///
/// An unactivated document covers nothing (`activated_at` absent is
/// hand-placed). A chain missing from `mandate.chains` is still covered:
/// that map holds tightening overlays; the global body applies everywhere.
pub fn may_skip_mandate(mandate: Option<&GlobalMandate>, safe: &str) -> MandateSkip {
    may_skip_mandate_in(mandate, safe, None)
}

/// [`may_skip_mandate`], also covering a Safe not created yet that the signed limits name, by
/// ADDRESS: only while the wallets recorded in `state` still create it at exactly the approved
/// address, for the agent key this Orbit uses now. `state` is the state directory and that
/// key. Without it, such an entry is not covered (sign again).
pub fn may_skip_mandate_in(
    mandate: Option<&GlobalMandate>,
    safe: &str,
    state: Option<(&std::path::Path, alloy::primitives::Address)>,
) -> MandateSkip {
    let Some(m) = mandate else {
        return MandateSkip::Required(
            "there is no global mandate on disk yet, so this run signs the first one".into(),
        );
    };
    if m.mandate.activated_at.is_none() {
        return MandateSkip::Required(format!(
            "the global mandate on disk has never been activated — no owner signature is recorded \
             against it, so it cannot stand in for the signature this step collects (version {})",
            m.mandate.version
        ));
    }
    // Exact: callers pass the registry's canonical view (`active_global`), where a signed
    // spelling matching one configured key uniquely already reads as that key.
    // A Safe not created yet that the signed limits name at its predicted address is covered:
    // the entry governs it once a Safe is configured at exactly that identity (anything else
    // refuses increases fleet-wide), so its setup needs no second limits signature.
    let predicted_here = m.overlay_scope.as_ref().is_some_and(|s| {
        s.pending.get(safe).is_some_and(|b| {
            b.predicted
                && state.is_some_and(|(st, operator)| {
                    crate::onboard::setup_approval::predicted_approval_covers(st, b, operator)
                })
        })
    });
    if !predicted_here && !crate::policy::g1_runtime::names_safe(m, safe) {
        return MandateSkip::Required(format!(
            "the global mandate governs {:?}, which does not include {safe} — a Safe absent from \
             `mandate.safes` is not governed by it",
            m.mandate.safes
        ));
    }
    // Deliberately NOT checking `m.chains.contains_key(chain)`: overlays only
    // tighten, so absence means "the global body applies unmodified".
    MandateSkip::Covered
}

/// Whether two `mandate.safes` entries name the same Safe.
///
/// Compares as addresses when both sides parse as one (a checksum difference must not read as
/// a different Safe), and byte-exactly otherwise: names are not case-normalised. Coverage
/// applies this only in the registry's rename (`registry::canonical_view_in`), and only when
/// exactly one configured key matches; later comparisons are exact (`g1_runtime::names_safe`).
pub(crate) fn same_safe(a: &str, b: &str) -> bool {
    use std::str::FromStr as _;
    match (
        alloy::primitives::Address::from_str(a),
        alloy::primitives::Address::from_str(b),
    ) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

/// The sentence the completion output prints about cross-chain addresses: the one rule
/// (`add_chain_context::SAME_ADDRESS_RULE`) with this Safe's address. The module is not
/// promised: each network's Safe creates it.
pub fn cross_chain_promise(
    safe: alloy::primitives::Address,
    _module: alloy::primitives::Address,
) -> String {
    format!(
        "This Safe is at {safe}. {}",
        super::add_chain_context::SAME_ADDRESS_RULE
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::global::parse_global;

    /// Shaped after the fixture in `policy::global`'s own tests — TOML, with
    /// the caps/review bodies `validate_global` requires.
    fn mandate(activated: bool, safes: &[&str]) -> GlobalMandate {
        let safes_toml = safes
            .iter()
            .map(|s| format!("\"{s}\""))
            .collect::<Vec<_>>()
            .join(", ");
        let activated_line = if activated {
            "activated_at = \"2026-08-17T00:00:00Z\"\n"
        } else {
            ""
        };
        let src = format!(
            r#"
[mandate]
schema = "g1"
version = 1
safes = [{safes_toml}]
{activated_line}
[global.cadence]
max_actions_per_hour = 4
max_actions_per_day = 20

[global.caps]
per_tx = "100"
daily_deployment = "500"
max_position_concentration_pct = 20
max_protocol_concentration_pct = 40

[global.review]
mode = "explicit_approval"
above_per_tx = "50"
above_daily = "200"
"#
        );
        parse_global(&src).expect("fixture parses")
    }

    #[test]
    fn a_signed_mandate_naming_this_safe_covers_it() {
        let m = mandate(true, &["base-main"]);
        assert_eq!(
            may_skip_mandate(Some(&m), "base-main"),
            MandateSkip::Covered
        );
        assert_eq!(
            may_skip_mandate(Some(&m), "base-main").skipped_states(),
            vec![QuickSetupState::MandateSigned]
        );
    }

    /// The guard that stops the ceremony disappearing entirely. An
    /// unactivated document has no signature behind it.
    #[test]
    fn an_unactivated_mandate_covers_nothing() {
        let m = mandate(false, &["base-main"]);
        match may_skip_mandate(Some(&m), "base-main") {
            MandateSkip::Required(why) => assert!(why.contains("never been activated"), "{why}"),
            MandateSkip::Covered => {
                panic!("an unsigned mandate was allowed to skip the signing step")
            }
        }
    }

    /// A checksum difference must not cost the user a redundant signature.
    #[test]
    fn the_same_address_in_a_different_case_is_the_same_safe() {
        let m = mandate(true, &["0x9000000000000000000000000000000000000012"]);
        assert_eq!(
            may_skip_mandate(Some(&m), "0x9000000000000000000000000000000000000012"),
            MandateSkip::Covered,
            "a checksum difference was read as a different Safe"
        );
    }

    /// The check is exact: callers pass the registry's canonical view; a spelling the rename
    /// did not reach (two configured keys collide) asks for a signature rather than skipping.
    #[test]
    fn coverage_is_exact_on_the_canonical_view() {
        let m = mandate(true, &["0xABCDEF0000000000000000000000000000000001"]);
        assert!(matches!(
            may_skip_mandate(Some(&m), "0xabcdef0000000000000000000000000000000001"),
            MandateSkip::Required(_)
        ));
    }

    /// Names are NOT case-folded: two configs differing only in case are two
    /// configs, and only addresses have a canonical form.
    #[test]
    fn names_are_compared_exactly_because_only_addresses_have_a_canonical_form() {
        let m = mandate(true, &["Base_Main"]);
        assert!(matches!(
            may_skip_mandate(Some(&m), "base_main"),
            MandateSkip::Required(_)
        ));
        assert!(!same_safe("Base_Main", "base_main"));
        assert!(same_safe("base_main", "base_main"));
    }

    #[test]
    fn a_mandate_that_does_not_name_this_safe_covers_nothing() {
        let m = mandate(true, &["other-safe"]);
        assert!(matches!(
            may_skip_mandate(Some(&m), "base-main"),
            MandateSkip::Required(_)
        ));
    }

    #[test]
    fn no_mandate_at_all_means_this_run_signs_the_first_one() {
        assert!(matches!(
            may_skip_mandate(None, "base-main"),
            MandateSkip::Required(_)
        ));
    }

    /// `chains` holds tightening overlays, so a chain absent from it is covered by the global
    /// body, not uncovered.
    #[test]
    fn a_chain_with_no_overlay_is_covered_rather_than_uncovered() {
        let m = mandate(true, &["base-main"]);
        assert!(
            m.chains.is_empty(),
            "fixture has no overlays, which is the case under test"
        );
        assert_eq!(
            may_skip_mandate(Some(&m), "base-main"),
            MandateSkip::Covered,
            "an absent per-chain overlay was read as absent coverage"
        );
    }

    /// The completion sentence is the add-chain context's own rule, with the case it does not
    /// cover (a Safe brought to Orbit) and no operator-key claims from before the Safe was
    /// owned by the wallets.
    #[test]
    fn the_cross_chain_promise_is_the_one_rule_with_its_address() {
        let safe = alloy::primitives::address!("03c7FcC12684F805bF6ed3116aF5Dbb10d154658");
        let p = cross_chain_promise(safe, alloy::primitives::Address::ZERO);
        assert!(p.contains(&safe.to_string()), "{p}");
        assert!(
            p.contains(crate::onboard::add_chain_context::SAME_ADDRESS_RULE),
            "{p}"
        );
        assert!(
            p.contains("same owner wallets and approval threshold"),
            "{p}"
        );
        assert!(p.contains("different address"), "{p}");
        assert!(!p.contains("operator key"), "{p}");
        assert!(!p.contains("keystore"), "{p}");
        // Owner text: no tool names, no version jargon.
        assert!(
            !p.contains("get_onboarding_status") && !p.contains("0.1.3"),
            "{p}"
        );
        assert!(
            p.contains("Orbit shows the new address before anything is sent to it."),
            "{p}"
        );
    }
}
