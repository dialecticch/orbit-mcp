//! Request-then-collect exits, declared by the curator in the signed manifest
//! (top-level `async_actions`, keyed by `instructionKey`). Orbit knows no
//! protocol here: a package names which verbs START an exit that has to be
//! collected later and which verb COLLECTS it; `crate::pending_collect` tracks
//! it generically. Contract: docs/package-manifest-schema.md, "top-level
//! `async_actions`".

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{PackageManifest, PackagePosition, registry::InstalledPackage};

/// One request/collect pair for an instruction key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AsyncAction {
    /// Verbs that start the exit (the middle segment of `protocol.verb.TOKEN`).
    pub request: Vec<String>,
    /// The verb that completes it. Must be declared `decrease` in `directions`.
    pub collect: String,
}

/// `instructionKey` → its request/collect pairs.
pub type AsyncActions = BTreeMap<String, Vec<AsyncAction>>;

/// THE consistency rule. Run by `audit_package` (L1, Hard: blocks
/// `install_package` unless `accept_issues`) and by `compose_root`
/// (always). A collect verb moves value out of a position, so the package
/// must call it a `decrease`; anything else is a package that contradicts
/// itself. So does a request declared `increase`, a pair with no request, a
/// verb that is both a request and a collect under one key, and a request
/// verb listed twice under one key.
pub fn validate(m: &PackageManifest) -> Result<(), String> {
    let mut problems: Vec<String> = Vec::new();
    for (key, pairs) in &m.async_actions {
        // A verb that is both a request and a collect under one key would
        // re-record on a successful collect (`pair_for_request` wins), so the
        // position would read "being processed" forever; a request verb named
        // twice binds silently to the first pair. A collect shared by two
        // pairs is fine (`collect_verbs` dedups it).
        let collects: Vec<&str> = pairs.iter().map(|p| p.collect.as_str()).collect();
        let mut requested: Vec<&str> = Vec::new();
        for verb in pairs.iter().flat_map(|p| p.request.iter()) {
            if collects.contains(&verb.as_str()) {
                problems.push(format!(
                    "`{key}`: verb `{verb}` is both a request and a collect"
                ));
            }
            if requested.contains(&verb.as_str()) {
                problems.push(format!(
                    "`{key}`: request verb `{verb}` is listed more than once"
                ));
            } else {
                requested.push(verb);
            }
        }
        for pair in pairs {
            if pair.request.is_empty() {
                problems.push(format!("`{key}`: a pair names no request verb"));
            }
            // A request STARTS an exit, so a package that also calls it an
            // increase contradicts itself.
            for verb in &pair.request {
                if m.directions.get(verb).map(String::as_str) == Some("increase") {
                    problems.push(format!(
                        "`{key}`: request verb `{verb}` is declared `increase`; a request starts an exit"
                    ));
                }
            }
            match m.directions.get(&pair.collect).map(String::as_str) {
                Some("decrease") => {}
                Some(other) => problems.push(format!(
                    "`{key}`: collect verb `{}` is declared `{other}` in directions; it must be `decrease`",
                    pair.collect
                )),
                None => problems.push(format!(
                    "`{key}`: collect verb `{}` has no direction declared; it must be `decrease`",
                    pair.collect
                )),
            }
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "async_actions is inconsistent: {}",
            problems.join("; ")
        ))
    }
}

/// compose_root's refusal for the first SELECTED installed package whose
/// `async_actions` fail [`validate`]. `None` when every selected one is
/// consistent.
pub fn compose_refusal(installed: &[InstalledPackage], selected: &[String]) -> Option<String> {
    installed
        .iter()
        .filter(|p| selected.iter().any(|s| s == &p.package_id))
        .find_map(|p| {
            validate(&p.manifest).err().map(|reason| {
                format!(
                    "REFUSED — package `{}` cannot be composed: {reason}. Its curator must publish a \
                     corrected version; accepting the audit's issues at install does not make it \
                     composable.",
                    p.package_id
                )
            })
        })
}

/// The pair whose `request` list contains `verb`, for this instruction key.
pub fn pair_for_request<'a>(
    actions: &'a AsyncActions,
    instruction_key: &str,
    verb: &str,
) -> Option<&'a AsyncAction> {
    actions
        .get(instruction_key)?
        .iter()
        .find(|a| a.request.iter().any(|r| r == verb))
}

/// The pair whose `collect` is `verb`, for this instruction key.
pub fn pair_for_collect<'a>(
    actions: &'a AsyncActions,
    instruction_key: &str,
    verb: &str,
) -> Option<&'a AsyncAction> {
    actions
        .get(instruction_key)?
        .iter()
        .find(|a| a.collect == verb)
}

/// Every collect verb declared for this instruction key, once each, in
/// declaration order.
pub fn collect_verbs<'a>(actions: &'a AsyncActions, instruction_key: &str) -> Vec<&'a str> {
    let mut out: Vec<&'a str> = Vec::new();
    for a in actions.get(instruction_key).into_iter().flatten() {
        if !out.contains(&a.collect.as_str()) {
            out.push(a.collect.as_str());
        }
    }
    out
}

/// A position's async declaration: its instruction key, its curator label and
/// its package's pairs.
#[derive(Debug, Clone, Copy)]
pub struct PositionDeclaration<'a> {
    pub instruction_key: &'a str,
    pub label: Option<&'a str>,
    pub actions: &'a AsyncActions,
}

/// `None` when no installed package declares the position on this chain, or
/// its package declares no pairs for the position's instruction key.
pub fn declaration_for<'a>(
    installed: &'a [InstalledPackage],
    chain_id: u64,
    position_id: &str,
) -> Option<PositionDeclaration<'a>> {
    declaration_among(installed.iter(), chain_id, position_id)
}

/// [`declaration_for`], scoped the way every gate that ACTS on a declaration
/// must be: only a package that GOVERNS the position (`governors`, the same
/// authority the direction resolver consults) and whose `async_actions` passes
/// its own consistency rule ([`validate`]) may speak for it. A non-governing
/// package's declaration never counts, nor does a self-inconsistent one.
pub fn governing_declaration<'a>(
    installed: &'a [InstalledPackage],
    governors: &[super::provenance::PackageRef],
    chain_id: u64,
    position_id: &str,
) -> Option<PositionDeclaration<'a>> {
    declaration_among(
        installed.iter().filter(|p| {
            governors.iter().any(|g| g.package_id == p.package_id) && validate(&p.manifest).is_ok()
        }),
        chain_id,
        position_id,
    )
}

/// Does any of `packages` declare a request-then-collect exit on this chain?
/// A package counts only when its `async_actions` passes its own consistency
/// rule ([`validate`]) and names the instruction key of one of its positions
/// on `chain_id`. Decides whether a COMPOSE batch carries the Safe-health fix
/// (`safe_fallback`): only such a package's exit hands the Safe a receipt.
pub fn declares_async_exits(packages: &[InstalledPackage], chain_id: u64) -> bool {
    packages.iter().any(|p| {
        let m = &p.manifest;
        validate(m).is_ok()
            && m.chain_section(chain_id).is_some_and(|c| {
                c.positions.iter().any(|pos| {
                    m.async_actions
                        .get(&pos.instruction_key)
                        .is_some_and(|pairs| !pairs.is_empty())
                })
            })
    })
}

/// The installed package that declares `position_id` on this chain, and the
/// position itself — no filter on whether the package's `async_actions` has
/// any pairs for the position's instruction key. [`declaration_among`] adds
/// that filter for ITS OWN callers (every consumer that acts on a
/// request-then-collect declaration); a position's curator `label` is a
/// property of the manifest's position vars regardless of whether the
/// package declares any async exit at all, so `pending_collect::curator_label`
/// calls this directly instead of going through a declaration.
pub fn position_for<'a>(
    mut packages: impl Iterator<Item = &'a InstalledPackage>,
    chain_id: u64,
    position_id: &str,
) -> Option<(&'a InstalledPackage, &'a PackagePosition)> {
    packages.find_map(|pkg| {
        let pos = pkg
            .manifest
            .chain_section(chain_id)?
            .positions
            .iter()
            .find(|p| p.position_id == position_id)?;
        Some((pkg, pos))
    })
}

fn declaration_among<'a>(
    packages: impl Iterator<Item = &'a InstalledPackage>,
    chain_id: u64,
    position_id: &str,
) -> Option<PositionDeclaration<'a>> {
    let (pkg, pos) = position_for(packages, chain_id, position_id)?;
    let m = &pkg.manifest;
    m.async_actions
        .get(&pos.instruction_key)
        .filter(|pairs| !pairs.is_empty())?;
    Some(PositionDeclaration {
        instruction_key: &pos.instruction_key,
        label: pos.vars.get("label").and_then(|v| v.as_str()),
        actions: &m.async_actions,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packages::test_support::{VECTORS_KEY, demo_manifest, sign_manifest};

    fn manifest(edit: impl FnOnce(&mut serde_json::Value)) -> PackageManifest {
        let mut v = demo_manifest("dialectic/made-up", None);
        edit(&mut v);
        sign_manifest(&mut v, VECTORS_KEY);
        serde_json::from_value(v).unwrap()
    }

    fn declared(collect_direction: Option<&str>) -> PackageManifest {
        manifest(|v| {
            v["async_actions"] = serde_json::json!({
                "morpho-vault-v1": [{ "request": ["ask_out", "ask_out_part"], "collect": "take_out" }]
            });
            if let Some(d) = collect_direction {
                v["directions"] = serde_json::json!({ "take_out": d });
            }
        })
    }

    fn installed(m: PackageManifest) -> InstalledPackage {
        InstalledPackage {
            package_id: m.package_id.clone(),
            version: m.version.clone(),
            installed_at_unix: 0,
            api_key: None,
            manifest: m,
            content_hash: None,
            signed_manifest: None,
        }
    }

    #[test]
    fn absent_is_legal_and_parses_empty() {
        let m = manifest(|_| {});
        assert!(m.async_actions.is_empty());
        assert_eq!(validate(&m), Ok(()));
    }

    #[test]
    fn a_collect_verb_declared_decrease_is_consistent() {
        let m = declared(Some("decrease"));
        assert_eq!(validate(&m), Ok(()));
        assert_eq!(
            m.async_actions["morpho-vault-v1"][0],
            AsyncAction {
                request: vec!["ask_out".into(), "ask_out_part".into()],
                collect: "take_out".into()
            }
        );
    }

    #[test]
    fn a_collect_verb_not_declared_decrease_is_inconsistent_and_named() {
        for direction in [Some("neutral"), Some("increase"), None] {
            let err = validate(&declared(direction)).expect_err("must refuse");
            assert!(
                err.contains("take_out") && err.contains("decrease"),
                "{direction:?}: {err}"
            );
        }
    }

    #[test]
    fn a_pair_with_no_request_verb_is_inconsistent() {
        let m = manifest(|v| {
            v["async_actions"] =
                serde_json::json!({ "k": [{ "request": [], "collect": "take_out" }] });
            v["directions"] = serde_json::json!({ "take_out": "decrease" });
        });
        assert!(validate(&m).unwrap_err().contains("no request verb"));
    }

    #[test]
    fn a_request_verb_declared_increase_is_inconsistent() {
        let m = manifest(|v| {
            v["async_actions"] =
                serde_json::json!({ "k": [{ "request": ["ask_out"], "collect": "take_out" }] });
            v["directions"] = serde_json::json!({ "take_out": "decrease", "ask_out": "increase" });
        });
        let err = validate(&m).unwrap_err();
        assert!(err.contains("ask_out") && err.contains("increase"), "{err}");
    }

    /// A verb that is both a request and the collect would re-record on a
    /// successful collect (`pair_for_request` wins), so the position would read
    /// "being processed" forever; a request verb listed twice binds silently to
    /// the first pair. A collect shared by two pairs stays legal.
    #[test]
    fn a_verb_both_requested_and_collected_or_requested_twice_is_inconsistent() {
        let dirs = serde_json::json!({ "take_out": "decrease", "take_out_too": "decrease" });
        let refused = |actions: serde_json::Value, verb: &str| {
            let d = dirs.clone();
            let m = manifest(move |v| {
                v["async_actions"] = actions;
                v["directions"] = d;
            });
            let err = validate(&m).expect_err("must refuse");
            assert!(err.contains(verb), "{err}");
        };
        // The same pair: request and collect name one verb.
        refused(
            serde_json::json!({ "k": [{ "request": ["take_out"], "collect": "take_out" }] }),
            "take_out",
        );
        // Across pairs under one key: a request here, the collect there.
        refused(
            serde_json::json!({ "k": [
                { "request": ["ask_out"], "collect": "take_out" },
                { "request": ["take_out"], "collect": "take_out_too" }
            ] }),
            "take_out",
        );
        // A request verb in two pairs (and twice in one pair).
        refused(
            serde_json::json!({ "k": [
                { "request": ["ask_out"], "collect": "take_out" },
                { "request": ["ask_out"], "collect": "take_out_too" }
            ] }),
            "ask_out",
        );
        refused(
            serde_json::json!({ "k": [{ "request": ["ask_out", "ask_out"], "collect": "take_out" }] }),
            "ask_out",
        );
        // Legal: one collect shared by two pairs; the same verb under two keys.
        let d = dirs.clone();
        let ok = manifest(move |v| {
            v["async_actions"] = serde_json::json!({
                "k": [
                    { "request": ["ask_out"], "collect": "take_out" },
                    { "request": ["ask_out_part"], "collect": "take_out" }
                ],
                "j": [{ "request": ["ask_out"], "collect": "take_out" }]
            });
            v["directions"] = d;
        });
        assert_eq!(validate(&ok), Ok(()));
    }

    #[test]
    fn lookups_find_the_pair_by_request_or_collect_verb() {
        let m = declared(Some("decrease"));
        let a = &m.async_actions;
        assert_eq!(
            pair_for_request(a, "morpho-vault-v1", "ask_out_part")
                .unwrap()
                .collect,
            "take_out"
        );
        assert!(pair_for_request(a, "morpho-vault-v1", "take_out").is_none());
        assert!(pair_for_request(a, "other-key", "ask_out").is_none());
        assert!(pair_for_collect(a, "morpho-vault-v1", "take_out").is_some());
        assert_eq!(collect_verbs(a, "morpho-vault-v1"), vec!["take_out"]);
        assert!(collect_verbs(a, "other-key").is_empty());
    }

    #[test]
    fn compose_refusal_names_only_a_selected_inconsistent_package() {
        let bad = installed(declared(Some("neutral")));
        let ok = installed(manifest(|v| {
            v["package_id"] = serde_json::json!("dialectic/fine")
        }));
        let pkgs = vec![bad, ok];
        assert!(compose_refusal(&pkgs, &["dialectic/fine".into()]).is_none());
        let msg = compose_refusal(
            &pkgs,
            &["dialectic/made-up".into(), "dialectic/fine".into()],
        )
        .unwrap();
        assert!(
            msg.contains("dialectic/made-up") && msg.contains("take_out"),
            "{msg}"
        );
    }

    #[test]
    fn a_position_declaration_comes_from_its_installed_package() {
        let pkgs = vec![installed(declared(Some("decrease")))];
        let d = declaration_for(&pkgs, 8453, "dialectic/made-up-pos-a").expect("declared");
        assert_eq!(
            (d.instruction_key, d.label),
            ("morpho-vault-v1", Some("Vault A"))
        );
        assert!(
            declaration_for(&pkgs, 1, "dialectic/made-up-pos-a").is_none(),
            "other chain"
        );
        assert!(declaration_for(&pkgs, 8453, "unknown").is_none());
        let plain = vec![installed(manifest(|_| {}))];
        assert!(
            declaration_for(&plain, 8453, "dialectic/made-up-pos-a").is_none(),
            "no pairs, no declaration"
        );
    }
}
