//! One-time steps the operator takes once a root is active, declared by the
//! curator in the signed manifest (`chains.<id>.activation_steps`, keyed by
//! `instructionKey`). A step names which verb of one of a package's positions
//! the operator runs, when the chain says it is due, and the words shown to
//! the user. The step is a leaf of the signed root, fully bound, so the
//! operator chooses nothing.
//! Contract: docs/package-manifest-schema.md, "`chains.<id>.activation_steps`".
//! The runner is `crate::activation`.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::{PackageManifest, ReqCall, registry::InstalledPackage};

/// The user-facing words for a step, curator-signed and shown verbatim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StepText {
    pub title: String,
    pub text: String,
}

/// One declared step for an instruction key.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActivationStep {
    /// The verb (the middle segment of `protocol.verb.TOKEN`) the operator runs.
    pub verb: String,
    /// Read-only checks, each an `eth_call` that must return `expect`, before
    /// the step is due. Empty: due as soon as the root is active.
    #[serde(default)]
    pub when: Vec<ReqCall>,
    /// Required. Optional on the wire only so a missing text refuses by name.
    #[serde(default)]
    pub owner_text: Option<StepText>,
}

/// `instructionKey` → its step (at most one).
pub type ActivationSteps = BTreeMap<String, Vec<ActivationStep>>;

/// The two subscriber-resolved keys a `when` argument may name. Nothing else
/// is substituted.
pub const WHEN_VOCABULARY: [&str; 2] = ["${config.caliber_address}", "${config.operator_address}"];

pub const TITLE_MAX: usize = 80;
pub const TEXT_MAX: usize = 600;

fn text_problem(what: &str, value: &str, max: usize) -> Option<String> {
    if value.trim().is_empty() {
        return Some(format!("its owner_text {what} is empty"));
    }
    if value.chars().count() > max {
        return Some(format!(
            "its owner_text {what} is longer than {max} characters"
        ));
    }
    if value.contains("${") || crate::compose::looks_raw(value) {
        return Some(format!(
            "its owner_text {what} carries a raw value or a placeholder"
        ));
    }
    None
}

/// The consistency rules for activation steps (rules 1, 2, 4 and 5). Run by
/// the audit, by manifest verification and by `compose_root`. Rule 3 (fully
/// bound) is [`fully_bound_refusal`]; rule 6 (execution identity) is the runner's.
pub fn validate(m: &PackageManifest) -> Result<(), String> {
    let mut problems: Vec<String> = Vec::new();
    for (chain, section) in &m.chains {
        for (key, steps) in &section.activation_steps {
            let at = format!("chain {chain} `{key}`");
            // Rule 1: the key is an instruction key of a position here.
            if !section.positions.iter().any(|p| &p.instruction_key == key) {
                problems.push(format!(
                    "{at}: no position on this chain uses this instruction key"
                ));
            }
            match steps.len() {
                0 => problems.push(format!("{at}: declares no step")),
                1 => {}
                _ => problems.push(format!("{at}: declares more than one step")),
            }
            for step in steps {
                // Rule 2: a step never moves value.
                match m.directions.get(&step.verb).map(String::as_str) {
                    Some("neutral") => {}
                    Some(other) => problems.push(format!(
                        "{at}: verb `{}` is declared `{other}`; a step must be `neutral`",
                        step.verb
                    )),
                    None => problems.push(format!(
                        "{at}: verb `{}` has no direction declared; a step must be `neutral`",
                        step.verb
                    )),
                }
                if m.egress.contains(&step.verb) {
                    problems.push(format!(
                        "{at}: verb `{}` is listed as egress; a step never moves value",
                        step.verb
                    ));
                }
                // Rule 4: declared checks over the closed vocabulary only.
                for check in &step.when {
                    if check.expect.as_deref().is_none_or(|e| e.trim().is_empty()) {
                        problems.push(format!(
                            "{at}: a `when` check on `{}` has no `expect`",
                            check.fn_sig
                        ));
                    }
                    for arg in &check.args {
                        if arg.contains("${") && !WHEN_VOCABULARY.contains(&arg.as_str()) {
                            problems.push(format!(
                                "{at}: a `when` argument names `{arg}`; only the Safe and the operator may be named"
                            ));
                        }
                    }
                    let probe: Vec<String> = check
                        .args
                        .iter()
                        .map(|a| {
                            if WHEN_VOCABULARY.contains(&a.as_str()) {
                                format!("{:#x}", alloy::primitives::Address::ZERO)
                            } else {
                                a.clone()
                            }
                        })
                        .collect();
                    if let Err(e) = crate::setup::dyn_call::encode_call(&check.fn_sig, &probe) {
                        problems.push(format!("{at}: a `when` check can't be encoded ({e})"));
                    }
                }
                // Rule 5: an undisclosed capability never composes.
                match &step.owner_text {
                    None => problems.push(format!("{at}: has no owner_text")),
                    Some(t) => {
                        problems.extend(
                            text_problem("title", &t.title, TITLE_MAX)
                                .map(|p| format!("{at}: {p}")),
                        );
                        problems.extend(
                            text_problem("text", &t.text, TEXT_MAX).map(|p| format!("{at}: {p}")),
                        );
                    }
                }
            }
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "activation_steps is inconsistent: {}",
            problems.join("; ")
        ))
    }
}

/// compose_root's refusal for the first SELECTED installed package whose
/// `activation_steps` fail [`validate`]. `None` when every selected one is
/// consistent.
pub fn compose_refusal(installed: &[InstalledPackage], selected: &[String]) -> Option<String> {
    installed
        .iter()
        .filter(|p| selected.iter().any(|s| s == &p.package_id))
        .find_map(|p| {
            validate(&p.manifest).err().map(|reason| {
                format!(
                    "REFUSED — package `{}` cannot be composed: {reason}. Its curator must publish a \
                     corrected version.",
                    p.package_id
                )
            })
        })
}

/// One declared step, with the package that declares it.
#[derive(Debug, Clone, PartialEq)]
pub struct Declared {
    pub package_id: String,
    pub version: String,
    pub instruction_key: String,
    pub step: ActivationStep,
}

impl Declared {
    /// The composition source of this step's positions.
    pub fn source(&self) -> String {
        format!("package:{}", self.package_id)
    }
    /// Does `p` (a composed position) carry this step?
    pub fn covers(&self, p: &crate::compose::CaliberPosition) -> bool {
        p.instruction_key == self.instruction_key && p.sources().any(|s| s == self.source())
    }
    pub fn text(&self) -> Option<&StepText> {
        self.step.owner_text.as_ref()
    }
}

/// Every step the installed packages declare on `chain_id`, from packages
/// whose declaration passes [`validate`] only (a self-inconsistent package
/// never speaks for a step), in package order.
pub fn declarations_for(installed: &[InstalledPackage], chain_id: u64) -> Vec<Declared> {
    let mut out = Vec::new();
    for p in installed {
        if validate(&p.manifest).is_err() {
            continue;
        }
        let Some(section) = p.manifest.chain_section(chain_id) else {
            continue;
        };
        for (key, steps) in &section.activation_steps {
            for step in steps {
                out.push(Declared {
                    package_id: p.package_id.clone(),
                    version: p.version.clone(),
                    instruction_key: key.clone(),
                    step: step.clone(),
                });
            }
        }
    }
    out
}

/// Does this package declare any step on `chain_id`?
pub fn declares_steps(m: &PackageManifest, chain_id: u64) -> bool {
    m.chain_section(chain_id)
        .is_some_and(|s| s.activation_steps.values().any(|v| !v.is_empty()))
}

/// Rule 3 (fully bound), checked against the library compose produced: every
/// composed position carrying a step has its verb as an action with zero
/// operator-supplied inputs. Orbit never supplies a value to a step, so there
/// is nothing to choose. `None` when every step is fully bound.
pub fn fully_bound_refusal(
    declared: &[Declared],
    composed: &[crate::compose::CaliberPosition],
    lib: &crate::instructions::InstructionLibrary,
) -> Option<String> {
    for d in declared {
        for p in composed.iter().filter(|p| d.covers(p)) {
            let actions: Vec<_> = lib
                .iter()
                .filter(|a| {
                    a.instruction.position_id.to_string() == p.position_id
                        && a.action == d.step.verb
                })
                .collect();
            if actions.is_empty() {
                return Some(format!(
                    "REFUSED — package `{}` declares the step `{}` for `{}`, but the composed root has no such action for position {}. Its curator must publish a corrected version.",
                    d.package_id, d.step.verb, d.instruction_key, p.position_id
                ));
            }
            if actions.iter().any(|a| !a.params.is_empty()) {
                return Some(format!(
                    "REFUSED — package `{}` declares the step `{}` for `{}`, but its instruction takes values at run time. A step must be fully fixed in the root you sign. Its curator must publish a corrected version.",
                    d.package_id, d.step.verb, d.instruction_key
                ));
            }
        }
    }
    None
}

/// What an approval also covers: one item per step in the composed root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AlsoItem {
    pub title: String,
    pub text: String,
    /// The step's leaf is added by this root (not in the live one).
    pub new: bool,
}

/// The steps a package carries in `after`, in the owner's words.
pub fn also_for_package(
    declared: &[Declared],
    package_id: &str,
    before: &[crate::compose::CaliberPosition],
    after: &[crate::compose::CaliberPosition],
) -> Vec<AlsoItem> {
    let mut out = Vec::new();
    for d in declared.iter().filter(|d| d.package_id == package_id) {
        let Some(text) = d.text() else { continue };
        let ids: BTreeSet<&str> = after
            .iter()
            .filter(|p| d.covers(p))
            .map(|p| p.position_id.as_str())
            .collect();
        if ids.is_empty() {
            continue;
        }
        let new = ids
            .iter()
            .any(|id| !before.iter().any(|b| b.position_id == *id && d.covers(b)));
        out.push(AlsoItem {
            title: text.title.clone(),
            text: text.text.clone(),
            new,
        });
    }
    out
}

/// compose_root's `activation_steps` field: every step the composed root
/// carries, by package, in its signed words.
pub fn composed_steps(
    declared: &[Declared],
    before: &[crate::compose::CaliberPosition],
    after: &[crate::compose::CaliberPosition],
) -> serde_json::Value {
    let packages: BTreeSet<&str> = declared.iter().map(|d| d.package_id.as_str()).collect();
    serde_json::json!(
        packages
            .into_iter()
            .flat_map(|id| {
                also_for_package(declared, id, before, after)
                    .into_iter()
                    .map(move |a| serde_json::json!({"package_id": id, "title": a.title, "text": a.text, "new": a.new}))
            })
            .collect::<Vec<_>>()
    )
}

/// Fill each package's `approval_scope.also` from the steps it carries.
pub fn annotate_scope(
    scope: &mut [crate::compose::ApprovalScope],
    declared: &[Declared],
    before: &[crate::compose::CaliberPosition],
    after: &[crate::compose::CaliberPosition],
) {
    for entry in scope.iter_mut() {
        entry.also = also_for_package(declared, &entry.package_id, before, after);
    }
}

/// The generic "Also approved with this transaction" rows: one per step in
/// the composed root (added or kept), and one per step this root drops.
pub fn settings_rows(
    declared: &[Declared],
    before: &[crate::compose::CaliberPosition],
    after: &[crate::compose::CaliberPosition],
) -> Vec<crate::settings_consent::Row> {
    use crate::settings_consent::{Row, RowStatus};
    let mut rows = Vec::new();
    for d in declared {
        let Some(text) = d.text() else { continue };
        let had = before.iter().any(|p| d.covers(p));
        let has = after.iter().any(|p| d.covers(p));
        let status = match (had, has) {
            (false, true) => RowStatus::Added,
            (true, true) => RowStatus::Kept,
            (true, false) => RowStatus::Removed,
            (false, false) => continue,
        };
        rows.push(Row {
            text: text.title.clone(),
            status,
            address: None,
            token: None,
            detail: (status != RowStatus::Removed).then(|| text.text.clone()),
        });
    }
    rows
}

#[cfg(test)]
#[path = "activation_steps_tests.rs"]
mod tests;
