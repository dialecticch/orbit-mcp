//! Exit coverage is mandatory for the composed set, and holdings are
//! classified before the user selects what the agent manages.
//!
//! The module can only execute instructions whose leaves are in the composed
//! root, so a position with a deposit instruction and no withdraw would
//! authorize an entry the agent can never reverse. Composition refuses it,
//! naming the position and what is missing.
//!
//! The exit predicate is [`crate::packages::provenance::resolve_direction`],
//! the same producer the policy engine classifies with: the position's
//! governing curator-signed manifest first, the compiled-in verb table as the
//! transition fallback, the name rule last.

use std::collections::{BTreeMap, BTreeSet};

use crate::instructions::{
    InstructionLibrary,
    direction::{Direction, DirectionSource},
    library::ActionKind,
};
use crate::packages::provenance::{MachineProvenance, resolve_direction};

/// A position in the composed set with no way out.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ExitGap {
    pub position_id: String,
    /// The management actions the root carries for it.
    pub has: Vec<String>,
    pub why: String,
}

/// An exit accepted on the strength of the verb's name, because nothing
/// authoritative declared one. Surfaced so the gap stays visible to curators.
#[derive(Debug, Clone, serde::Serialize)]
pub struct UndeclaredExit {
    pub position_id: String,
    /// The instruction the name rule recognized.
    pub instruction: String,
    /// The package(s) that govern the position and should be declaring it.
    pub governing_packages: Vec<String>,
}

/// What exit coverage found: the refusals, and the exits it had to read from a
/// name because no one declared them.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct ExitCoverage {
    pub gaps: Vec<ExitGap>,
    pub undeclared_exits: Vec<UndeclaredExit>,
}

/// Every management-bearing position must carry at least one
/// close/withdraw/repay instruction, or the composition refuses.
///
/// Positions with only accounting/harvest actions are not managed (the module
/// cannot move money through them) and are exempt.
pub fn exit_gaps(lib: &InstructionLibrary, prov: &MachineProvenance) -> ExitCoverage {
    exit_gaps_over(
        lib.iter().map(|a| {
            (
                a.instruction.position_id.to_string(),
                a.qualified_name.as_str(),
                a.kind,
            )
        }),
        prov,
    )
}

/// The core, over the three facts the check needs plus the provenance that
/// says who governs each position. Generic so the check is testable without
/// full transpiler instructions. With no installed packages
/// (`&MachineProvenance::default()`) the table-and-name-rule behavior applies.
pub fn exit_gaps_over<'a>(
    actions: impl Iterator<Item = (String, &'a str, ActionKind)>,
    prov: &MachineProvenance,
) -> ExitCoverage {
    let mut mgmt: BTreeMap<String, Vec<&'a str>> = BTreeMap::new();
    for (pid, name, kind) in actions {
        if kind == ActionKind::Management {
            mgmt.entry(pid).or_default().push(name);
        }
    }

    let mut out = ExitCoverage::default();
    let mut logged: BTreeSet<String> = BTreeSet::new();
    for (pid, names) in mgmt {
        let governors = prov.governors_of(&pid);
        let mut exit: Option<(&'a str, DirectionSource)> = None;
        // Verbs nothing could resolve. They might be exits, but guessing open
        // would let an unresolved verb satisfy the check that prevents traps.
        // Recorded so the refusal can name the verb that needs declaring.
        let mut unresolved: Vec<&str> = Vec::new();
        for name in &names {
            match resolve_direction(governors, name) {
                Some((Direction::Decrease, src)) => {
                    exit = Some((name, src));
                    break;
                }
                Some((Direction::Neutral, _))
                    if crate::instructions::direction::name_rule_direction(name)
                        == Some(Direction::Decrease) =>
                {
                    // A signed map that calls `cancel_approval` Neutral still
                    // unwinds an allowance, so it counts as an exit.
                    exit = Some((name, DirectionSource::NameRule));
                    break;
                }
                Some(_) => {}
                None => unresolved.push(name),
            }
        }

        match exit {
            Some((name, DirectionSource::NameRule)) => {
                // Once per verb, not once per instruction.
                let verb = name.split('.').nth(1).unwrap_or(name);
                if logged.insert(verb.to_string()) {
                    tracing::debug!(
                        instruction = %name,
                        position = %pid,
                        "exit recognized from the verb's NAME — no governing manifest declares a direction for it"
                    );
                }
                out.undeclared_exits.push(UndeclaredExit {
                    position_id: pid,
                    instruction: name.to_string(),
                    governing_packages: governors.iter().map(|g| g.package_id.clone()).collect(),
                });
            }
            Some(_) => {}
            None => {
                let has: Vec<String> = names.iter().map(|n| n.to_string()).collect();
                let why = if unresolved.is_empty() {
                    format!(
                        "every management instruction for `{pid}` ADDS exposure — the root would \
                         authorize entering this position with no authorized way back out"
                    )
                } else {
                    format!(
                        "no instruction for `{pid}` is a declared exit, and none reads as one. \
                         If {unresolved:?} de-risk, {}",
                        who_declares(governors)
                    )
                };
                out.gaps.push(ExitGap {
                    position_id: pid,
                    has,
                    why,
                });
            }
        }
    }
    out
}

/// Who is on the hook for a missing direction declaration. The refusal points
/// at the curator, or at the fact that no package governs the position, and
/// never tells the user to patch Orbit's source.
fn who_declares(governors: &[crate::packages::provenance::PackageRef]) -> String {
    if governors.is_empty() {
        return "no installed package governs this position, so nothing can declare a direction \
                for it — install the package that declares this position, or exclude the position \
                from the composition."
            .to_string();
    }
    let names: Vec<&str> = governors.iter().map(|g| g.package_id.as_str()).collect();
    format!(
        "the curator of {names:?} must declare each as `\"decrease\"` in the package manifest's \
         `directions` map."
    )
}

/// How a discovered holding relates to what Orbit can operate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Operability {
    /// An installed package declares management instructions for it; it can be
    /// selected into the root and the agent can run it.
    Operable,
    /// Orbit can see it (a tracked position, a known balance) but no installed
    /// package can operate it. Never selectable; it stays outside managed NAV.
    VisibleNotOperable,
}

/// One discovered holding, classified.
///
/// Positions in protocols Orbit has no knowledge of produce no entry at all;
/// `discovery_note` says so.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ClassifiedHolding {
    pub position_id: String,
    pub operability: Operability,
    /// Which installed package can operate it, when one can.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operated_by: Option<String>,
}

/// Classify known holdings against what the installed packages can operate.
///
/// A holding is `Operable` when an installed package declares a management
/// action whose `position_id` matches. The probe runs later, on the selected
/// set, at compose time.
pub fn classify(
    known_position_ids: &BTreeSet<String>,
    package_positions: &BTreeMap<String, String>, // position_id -> package_id
) -> Vec<ClassifiedHolding> {
    known_position_ids
        .iter()
        .map(|pid| match package_positions.get(pid) {
            Some(pkg) => ClassifiedHolding {
                position_id: pid.clone(),
                operability: Operability::Operable,
                operated_by: Some(pkg.clone()),
            },
            None => ClassifiedHolding {
                position_id: pid.clone(),
                operability: Operability::VisibleNotOperable,
                operated_by: None,
            },
        })
        .collect()
}

/// The sentence onboarding must say plainly: scope is per-instruction, not
/// per-amount, and a token balance is not partially protectable.
pub const SCOPE_PRECISION: &str = "Selecting positions scopes the agent; selecting an amount of a token does not. The agent \
     can only act on what the root authorizes — an excluded position is unreachable by the \
     module — but for tokens it CAN act on, it can reach the whole balance, at the rate your \
     caps allow. A user who wants only part of a token balance exposed keeps the rest outside \
     this Safe.";

#[cfg(test)]
mod tests {
    use super::*;

    use crate::packages::provenance::PackageRef;

    fn mg(pid: &str, name: &'static str) -> (String, &'static str, ActionKind) {
        (pid.to_string(), name, ActionKind::Management)
    }
    fn acct(pid: &str, name: &'static str) -> (String, &'static str, ActionKind) {
        (pid.to_string(), name, ActionKind::Accounting)
    }
    /// No installed packages: the ungoverned rootfile case.
    fn ungoverned() -> MachineProvenance {
        MachineProvenance::default()
    }
    /// One governing package declaring the given verb → direction pairs.
    fn governed_by(pid: &str, pkg: &str, dirs: &[(&str, &str)]) -> MachineProvenance {
        let mut p = MachineProvenance::default();
        p.governors.insert(
            pid.to_string(),
            vec![PackageRef {
                package_id: pkg.to_string(),
                has_feed: true,
                directions: dirs
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
                egress: vec![],
            }],
        );
        p
    }

    /// A position whose exit instructions are absent from the composed set
    /// refuses, naming it.
    #[test]
    fn a_position_with_no_exit_path_refuses_composition() {
        let gaps = exit_gaps_over(
            vec![
                mg("p-aave-usdc", "aave.deposit.USDC"),
                acct("p-aave-usdc", "aave.account.USDC"),
            ]
            .into_iter(),
            &ungoverned(),
        )
        .gaps;
        assert_eq!(gaps.len(), 1, "the deposit-only position must be refused");
        assert_eq!(gaps[0].position_id, "p-aave-usdc");
        assert!(
            gaps[0].why.contains("no authorized way back out"),
            "the refusal must say WHAT is missing, not just no: {}",
            gaps[0].why
        );
        assert!(
            gaps[0].has.iter().any(|a| a.contains("deposit")),
            "and what the root DOES carry: {:?}",
            gaps[0].has
        );
    }

    /// The covered case composes: deposit + withdraw is a complete pair, and
    /// a repay counts as the way out for a borrow.
    #[test]
    fn covered_positions_compose() {
        assert!(
            exit_gaps_over(
                vec![mg("p", "aave.deposit.USDC"), mg("p", "aave.withdraw.USDC")].into_iter(),
                &ungoverned(),
            )
            .gaps
            .is_empty()
        );
        assert!(
            exit_gaps_over(
                vec![mg("p", "morpho.borrow.WETH"), mg("p", "morpho.repay.WETH")].into_iter(),
                &ungoverned(),
            )
            .gaps
            .is_empty()
        );
    }

    /// An accounting-only position is not managed and needs no exit.
    #[test]
    fn valuation_only_positions_are_exempt() {
        assert!(
            exit_gaps_over(
                vec![acct("p-tracked", "aave.account.USDC")].into_iter(),
                &ungoverned()
            )
            .gaps
            .is_empty()
        );
    }

    /// An UNRESOLVABLE verb is not silently accepted as coverage — guessing
    /// open on the fund-trap property is the one direction this check must
    /// never fail in. `evacuate` de-risks in English and still does not count:
    /// the name rule reads three words, not intent.
    #[test]
    fn an_unclassified_verb_is_not_coverage_and_is_named() {
        let gaps = exit_gaps_over(
            vec![
                mg("p-new", "newproto.deposit.X"),
                mg("p-new", "newproto.evacuate.X"),
            ]
            .into_iter(),
            &ungoverned(),
        )
        .gaps;
        assert_eq!(gaps.len(), 1);
        assert!(
            gaps[0].why.contains("evacuate"),
            "the refusal must name the verb that needs classifying: {}",
            gaps[0].why
        );
    }

    /// A position whose only exit verb is declared in the governing manifest,
    /// and appears in no compiled table row, composes.
    #[test]
    fn a_manifest_declared_exit_composes_with_no_table_row() {
        let novel = "novel.unstake_points.USDC";
        assert_eq!(
            crate::instructions::direction::declared_direction(novel),
            None,
            "precondition: the compiled table must not know this verb"
        );
        assert_eq!(
            crate::instructions::direction::name_rule_direction(novel),
            None,
            "precondition: the name rule must not know it either — this test \
             isolates the MANIFEST path"
        );
        let cov = exit_gaps_over(
            vec![
                mg("p-novel", "novel.stake_points.USDC"),
                mg("p-novel", novel),
            ]
            .into_iter(),
            &governed_by("p-novel", "a/pkg", &[("unstake_points", "decrease")]),
        );
        assert!(
            cov.gaps.is_empty(),
            "a curator-declared exit is an exit: {:?}",
            cov.gaps
        );
        assert!(
            cov.undeclared_exits.is_empty(),
            "a DECLARED exit is not curator homework"
        );
    }

    /// The two Morpho market verbs on usd-yield 0.8.0, which declares no
    /// `directions` map, resolve as exits from their names and are reported as
    /// name-resolved.
    #[test]
    fn the_morpho_market_verbs_that_blocked_base_now_compose() {
        for verb in ["withdraw_from_market", "redeem_from_market_relative"] {
            let qn = format!("morpho.{verb}.USDC");
            assert_eq!(
                crate::instructions::direction::declared_direction(&qn),
                None,
                "precondition: `{verb}` is absent from the compiled table — that absence \
                 is what refused Hermes"
            );
            let cov = exit_gaps_over(
                vec![
                    (
                        "p-morpho".to_string(),
                        "morpho.lend.USDC",
                        ActionKind::Management,
                    ),
                    ("p-morpho".to_string(), qn.as_str(), ActionKind::Management),
                ]
                .into_iter(),
                // usd-yield 0.8.0: governed, and declaring NOTHING.
                &governed_by("p-morpho", "dialectic/usd-yield", &[]),
            );
            assert!(
                cov.gaps.is_empty(),
                "`{verb}` must read as an exit: {:?}",
                cov.gaps
            );
            assert_eq!(cov.undeclared_exits.len(), 1);
            assert_eq!(cov.undeclared_exits[0].instruction, qn);
            assert_eq!(
                cov.undeclared_exits[0].governing_packages,
                vec!["dialectic/usd-yield"],
                "the report must name who owes the declaration"
            );
        }
    }

    /// A position with no exit anywhere (not declared, not tabled, not
    /// readable from a name) still refuses, governed or not.
    #[test]
    fn a_position_with_no_exit_anywhere_still_refuses() {
        let entries = vec![
            mg("p-trap", "newproto.deposit.X"),
            mg("p-trap", "newproto.loop_in.X"),
            mg("p-trap", "newproto.evacuate.X"),
        ];
        // Ungoverned.
        assert_eq!(
            exit_gaps_over(entries.clone().into_iter(), &ungoverned())
                .gaps
                .len(),
            1
        );
        // Governed by a package that declares the ENTRIES and stays silent on
        // the way out — the shape a careless manifest actually takes.
        let cov = exit_gaps_over(
            entries.into_iter(),
            &governed_by(
                "p-trap",
                "a/pkg",
                &[("deposit", "increase"), ("loop_in", "increase")],
            ),
        );
        assert_eq!(cov.gaps.len(), 1, "{:?}", cov.gaps);
        assert!(
            !cov.gaps[0].why.contains(".rs") && !cov.gaps[0].why.contains("declared_direction"),
            "acceptance 7: the refusal must never send a user into Orbit source: {}",
            cov.gaps[0].why
        );
        assert!(
            cov.gaps[0].why.contains("a/pkg"),
            "it must name the curator on the hook instead: {}",
            cov.gaps[0].why
        );
    }

    /// A manifest declaration beats the name rule, including when they
    /// disagree: a verb declared an increase is not an exit.
    #[test]
    fn a_manifest_declaration_beats_the_name_rule() {
        let cov = exit_gaps_over(
            vec![mg("p", "morpho.withdraw_from_market.USDC")].into_iter(),
            &governed_by("p", "a/pkg", &[("withdraw_from_market", "increase")]),
        );
        assert_eq!(
            cov.gaps.len(),
            1,
            "the curator's `increase` must outrank the name's `decrease`"
        );
        assert!(cov.undeclared_exits.is_empty());
    }

    /// Two governors disagreeing fall through to the next producer, never to a
    /// silently-picked side. Here that is the name rule, which recognizes the
    /// exit and reports it as undeclared.
    #[test]
    fn governor_disagreement_falls_through_to_the_next_producer() {
        let mut prov = MachineProvenance::default();
        let gov = |pkg: &str, d: &str| PackageRef {
            package_id: pkg.to_string(),
            has_feed: true,
            directions: [("withdraw_from_market".to_string(), d.to_string())].into(),
            egress: vec![],
        };
        prov.governors.insert(
            "p".to_string(),
            vec![gov("a/pkg", "increase"), gov("b/pkg", "decrease")],
        );
        let cov = exit_gaps_over(
            vec![mg("p", "morpho.withdraw_from_market.USDC")].into_iter(),
            &prov,
        );
        assert!(
            cov.gaps.is_empty(),
            "the contested declaration is discarded and the name rule answers"
        );
        assert_eq!(cov.undeclared_exits.len(), 1);
    }

    /// One verb over many tokens is one report entry per position, and the
    /// debug log fires once.
    #[test]
    fn undeclared_exits_are_reported_per_position_not_per_token() {
        let cov = exit_gaps_over(
            vec![
                mg("p-a", "morpho.withdraw_from_market.USDC"),
                mg("p-a", "morpho.withdraw_from_market.WETH"),
                mg("p-b", "morpho.withdraw_from_market.USDC"),
            ]
            .into_iter(),
            &governed_by("p-a", "dialectic/usd-yield", &[]),
        );
        assert!(cov.gaps.is_empty());
        assert_eq!(
            cov.undeclared_exits.len(),
            2,
            "one per position with a name-resolved exit: {:?}",
            cov.undeclared_exits
        );
    }

    /// At the leaf level, against a real rootfile: a position absent from the
    /// composed set has no leaf under the root.
    #[tokio::test]
    async fn an_excluded_position_has_no_leaf_in_the_root() {
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/base_rootfile.toml");
        let lib = InstructionLibrary::load(&crate::settings::RootfileSource::Local(fixture))
            .await
            .expect("fixture rootfile loads");

        let pids = lib.position_ids();
        assert!(!pids.is_empty(), "fixture must carry positions");
        let excluded = &pids[0];

        // "Compose" without the excluded position: the surviving action set.
        let surviving: Vec<_> = lib
            .iter()
            .filter(|a| a.instruction.position_id.to_string() != *excluded)
            .collect();
        let excluded_leaves: std::collections::BTreeSet<_> = lib
            .iter()
            .filter(|a| a.instruction.position_id.to_string() == *excluded)
            .map(|a| a.leaf_hash)
            .collect();
        assert!(!excluded_leaves.is_empty());

        // Leaf-level: no surviving action's leaf is one of the excluded
        // No surviving action's leaf is one of the excluded position's leaves,
        // so the module cannot prove any instruction that touches it.
        assert!(
            surviving
                .iter()
                .all(|a| !excluded_leaves.contains(&a.leaf_hash)),
            "an excluded position's leaves must not be provable under the composed root"
        );
    }

    /// Classification: selection candidates are the operable set; the rest is
    /// visible-not-operable and never selectable.
    #[test]
    fn holdings_classify_against_installed_packages() {
        let known: BTreeSet<String> = ["p-aave-usdc", "p-strange"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let pkgs: BTreeMap<String, String> =
            [("p-aave-usdc".to_string(), "dialectic/usd-yield".to_string())].into();

        let classified = classify(&known, &pkgs);
        assert_eq!(classified.len(), 2);
        let by_id: BTreeMap<&str, &ClassifiedHolding> = classified
            .iter()
            .map(|c| (c.position_id.as_str(), c))
            .collect();
        assert_eq!(by_id["p-aave-usdc"].operability, Operability::Operable);
        assert_eq!(
            by_id["p-aave-usdc"].operated_by.as_deref(),
            Some("dialectic/usd-yield")
        );
        assert_eq!(
            by_id["p-strange"].operability,
            Operability::VisibleNotOperable
        );
    }

    #[test]
    fn cancel_approval_covers_approve_spender_even_when_the_map_says_neutral() {
        let cov = exit_gaps_over(
            vec![
                mg("p-allow", "ops.approve_spender.USDC"),
                mg("p-allow", "ops.cancel_approval.USDC"),
            ]
            .into_iter(),
            &governed_by(
                "p-allow",
                "dialectic/basic-ops-subscribe",
                &[
                    ("approve_spender", "neutral"),
                    ("cancel_approval", "neutral"),
                ],
            ),
        );
        assert!(
            cov.gaps.is_empty(),
            "approve + cancel_approval must compose even with Neutral declarations: {:?}",
            cov.gaps
        );
    }

    /// The scope-precision sentence exists as one constant.

    #[test]
    fn the_scope_precision_copy_is_the_designs_sentence() {
        for must in ["scopes the agent", "whole balance", "outside this Safe"] {
            assert!(SCOPE_PRECISION.contains(must), "missing `{must}`");
        }
    }
}
