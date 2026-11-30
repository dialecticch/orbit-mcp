//! Before initial owner review, selected optional permissions must be present in the exact composed
//! preimage with the saved draft's bindings, which the owner approves with the batch signature.
use super::setup_plan::SetupPlan;
use crate::compose::CaliberDoc;
use alloy::primitives::{Address, U256};
use std::{collections::BTreeSet, path::Path};

const ERC20: &str = "dialectic/erc20-transfers";
const GAS: &str = "dialectic/gas-top-up";

/// The prepared permissions name a package the owner did not choose.
pub const NOT_CHOSEN: &str = "The prepared permissions include packages that were not chosen. Prepare the chosen packages again.";
/// The prepared permissions have no stored record to check against the choice.
pub const UNCHECKABLE: &str = "The prepared permissions cannot be checked against the chosen packages. Prepare the chosen packages again.";

/// A first root may only carry positions of packages in the confirmed setup plan. The binding is
/// the root's stored preimage, never which file is newest. Positions from non-package sources are
/// not judged here.
pub fn only_selected_packages(
    doc: Option<&CaliberDoc>,
    plan: &SetupPlan,
) -> Result<(), &'static str> {
    let doc = doc.ok_or(UNCHECKABLE)?;
    let outside = doc.positions.iter().any(|p| {
        p.source
            .strip_prefix("package:")
            .is_some_and(|id| !plan.package_ids.iter().any(|chosen| chosen == id))
    });
    if outside { Err(NOT_CHOSEN) } else { Ok(()) }
}

pub fn validate(
    state: &Path,
    chain: &str,
    plan: &SetupPlan,
    doc: &CaliberDoc,
    safe: Address,
    operator: Option<Address>,
    guardian: Option<Address>,
) -> Result<(), String> {
    if crate::chain::chain_id_for(chain) != Some(doc.chain_id)
        || doc.caliber_address.parse::<Address>().ok() != Some(safe)
    {
        return Err("Initial composition belongs to a different Safe or chain.".into());
    }
    for package in [ERC20, GAS] {
        let selected = plan.package_ids.iter().any(|p| p == package);
        let source = format!("package:{package}");
        let positions: Vec<_> = doc
            .positions
            .iter()
            .filter(|p| p.source == source)
            .collect();
        if !selected {
            if !positions.is_empty() {
                return Err(format!(
                    "Initial root includes unselected package `{package}`. Review package selection before composing."
                ));
            }
            continue;
        }
        if package == ERC20 {
            // Existing reviewed artifacts use the exact-preimage check; new compositions only
            // consume persisted Safe-bound drafts.
            let scope = crate::erc20_allowlist::scoped_exists(state, chain, safe)
                .map_err(|e| e.to_string())?
                .then_some(safe);
            let draft = crate::erc20_allowlist::load_scoped(state, chain, scope)
                .map_err(|e| e.to_string())?;
            let (confirmed, _) =
                crate::erc20_allowlist::bind_for_batch(&draft, chain).map_err(|e| e.to_string())?;
            if confirmed.entries.is_empty() {
                return Err("Token Transfers is selected but has no destinations. Add destinations, or skip the package before owner review.".into());
            }
            let expected: BTreeSet<_> = confirmed
                .entries
                .iter()
                .map(|e| {
                    (
                        e.token_address.parse::<Address>().unwrap(),
                        e.recipient.parse::<Address>().unwrap(),
                    )
                })
                .collect();
            let actual: BTreeSet<_> = positions
                .iter()
                .map(|p| {
                    if p.instruction_key != "transfer" {
                        return Err(
                            "Unexpected token transfer permission in initial root.".to_string()
                        );
                    }
                    let address = |key| {
                        p.vars
                            .get(key)
                            .and_then(|v| v.parse::<Address>().ok())
                            .ok_or_else(|| {
                                format!("Initial token transfer permission has no fixed {key}.")
                            })
                    };
                    Ok((address("asset_address")?, address("to")?))
                })
                .collect::<Result<_, String>>()?;
            if actual != expected || positions.len() != expected.len() {
                return Err("Initial root does not contain exactly the saved Token Transfers token/recipient permissions. Recompose all selected packages before owner review.".into());
            }
        } else {
            let operator = operator.ok_or("Gas Top Up operator identity is unavailable.")?;
            let guardian = guardian.ok_or("Gas Top Up guardian identity is unavailable.")?;
            // Existing reviewed artifacts use the exact-preimage check; new compositions only
            // consume persisted Safe-bound drafts.
            let scope = crate::gas_top_up::scoped_exists(state, chain, safe)
                .map_err(|e| e.to_string())?
                .then_some(safe);
            let draft =
                crate::gas_top_up::load_scoped(state, chain, scope).map_err(|e| e.to_string())?;
            let (confirmed, _) = crate::gas_top_up::bind_for_batch(
                &draft,
                chain,
                &operator.to_checksum(None),
                &guardian.to_checksum(None),
            )
            .map_err(|e| e.to_string())?;
            let expected: BTreeSet<(Address, U256)> = match &confirmed.recipients {
                Some(rows) => rows
                    .iter()
                    .map(|r| (r.recipient.parse().unwrap(), r.amount.parse().unwrap()))
                    .collect(),
                None => [
                    (operator, confirmed.operator_amount.parse().unwrap()),
                    (guardian, confirmed.guardian_amount.parse().unwrap()),
                ]
                .into(),
            };
            if expected.is_empty() {
                return Err("Gas Top Up is selected with no recipients. Configure it or explicitly remove it from initial selection.".into());
            }
            let actual: BTreeSet<_> = positions
                .iter()
                .map(|p| {
                    if p.instruction_key != "gas-top-up" {
                        return Err("Unexpected Gas Top Up permission in initial root.".to_string());
                    }
                    let to = match p.vars.get("to").map(String::as_str) {
                        Some("${config.operator_address}") => Some(operator),
                        Some("${config.guardian_address}") => Some(guardian),
                        Some(value) => value.parse().ok(),
                        None => None,
                    }
                    .ok_or("Initial gas permission has no fixed recipient.")?;
                    let amount = p
                        .vars
                        .get("amount")
                        .and_then(|v| v.parse::<U256>().ok())
                        .ok_or("Initial gas permission has no fixed amount.")?;
                    Ok((to, amount))
                })
                .collect::<Result<_, String>>()?;
            if actual != expected || positions.len() != expected.len() {
                return Err("Initial root does not contain exactly the saved Gas Top Up recipients and amounts. Recompose all selected packages before owner review.".into());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{compose::CaliberPosition, erc20_allowlist as erc20, gas_top_up as gas};
    fn position(source: &str, key: &str, vars: &[(&str, &str)]) -> CaliberPosition {
        CaliberPosition {
            source: format!("package:{source}"),
            also_from: Vec::new(),
            instruction_key: key.into(),
            vars: vars
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            position_id: "1".into(),
            group_id: "1".into(),
            description: String::new(),
            position_tokens: vec![],
            tags: vec![],
        }
    }
    /// The first root is bound to the confirmed selection by its stored preimage, never by which
    /// file is newest.
    #[test]
    fn a_first_root_carries_only_the_confirmed_selection() {
        let plan = SetupPlan {
            package_ids: vec!["dialectic/starter-kit".into(), "dialectic/usd-yield".into()],
            proposal_transport: super::super::setup_plan::ProposalTransport::OwnerExport,
        };
        let doc = |sources: &[&str]| CaliberDoc {
            chain_id: 1,
            caliber_address: Address::repeat_byte(1).to_checksum(None),
            positions: sources.iter().map(|s| position(s, "k", &[])).collect(),
            package_config: Default::default(),
        };
        assert_eq!(
            only_selected_packages(Some(&doc(&["dialectic/usd-yield"])), &plan),
            Ok(())
        );
        let mut manual = doc(&["dialectic/usd-yield"]);
        manual.positions[0].source = "manual".into();
        assert_eq!(only_selected_packages(Some(&manual), &plan), Ok(()));
        let wider = only_selected_packages(Some(&doc(&["dialectic/perps"])), &plan).unwrap_err();
        assert_eq!(wider, NOT_CHOSEN);
        let missing = only_selected_packages(None, &plan).unwrap_err();
        assert_eq!(missing, UNCHECKABLE);
        for message in [NOT_CHOSEN, UNCHECKABLE] {
            assert!(
                !message.contains('_') && !message.contains("dialectic/"),
                "{message}"
            );
        }
    }

    #[test]
    fn initial_root_must_include_exactly_each_selected_optional_permission() {
        let state = tempfile::tempdir().unwrap();
        let safe = Address::repeat_byte(1);
        let op = Address::repeat_byte(2);
        let guardian = Address::repeat_byte(3);
        let token = Address::repeat_byte(4).to_checksum(None);
        let recipient = Address::repeat_byte(5).to_checksum(None);
        let draft = erc20::save(
            state.path(),
            "base",
            vec![erc20::Erc20AllowlistEntry {
                token_address: token.clone(),
                recipient: recipient.clone(),
            }],
        )
        .unwrap();
        erc20::confirm(state.path(), "base", &draft.revision).unwrap();
        let gd = gas::load(state.path(), "base").unwrap();
        gas::confirm(
            state.path(),
            "base",
            &op.to_checksum(None),
            &guardian.to_checksum(None),
            &gd.revision,
        )
        .unwrap();
        let transfer = position(
            ERC20,
            "transfer",
            &[("asset_address", &token), ("to", &recipient)],
        );
        let op_gas = position(
            GAS,
            "gas-top-up",
            &[
                ("to", "${config.operator_address}"),
                ("amount", "500000000000000"),
            ],
        );
        let guard_gas = position(
            GAS,
            "gas-top-up",
            &[
                ("to", "${config.guardian_address}"),
                ("amount", "250000000000000"),
            ],
        );
        for (erc20_selected, gas_selected) in
            [(false, false), (true, false), (false, true), (true, true)]
        {
            let mut plan = SetupPlan {
                package_ids: vec!["dialectic/starter-kit".into()],
                proposal_transport: super::super::setup_plan::ProposalTransport::OwnerExport,
            };
            let mut doc = CaliberDoc {
                chain_id: 8453,
                caliber_address: safe.to_checksum(None),
                positions: vec![],
                package_config: Default::default(),
            };
            if erc20_selected {
                plan.package_ids.push(ERC20.into());
                doc.positions.push(transfer.clone());
            }
            if gas_selected {
                plan.package_ids.push(GAS.into());
                doc.positions.extend([op_gas.clone(), guard_gas.clone()]);
            }
            assert!(
                validate(
                    state.path(),
                    "base",
                    &plan,
                    &doc,
                    safe,
                    Some(op),
                    Some(guardian)
                )
                .is_ok()
            );
            if !doc.positions.is_empty() {
                let mut missing = doc.clone();
                missing.positions.pop();
                assert!(
                    validate(
                        state.path(),
                        "base",
                        &plan,
                        &missing,
                        safe,
                        Some(op),
                        Some(guardian)
                    )
                    .is_err()
                );
                let mut changed = doc.clone();
                changed.positions[0]
                    .vars
                    .insert("to".into(), Address::repeat_byte(6).to_checksum(None));
                assert!(
                    validate(
                        state.path(),
                        "base",
                        &plan,
                        &changed,
                        safe,
                        Some(op),
                        Some(guardian)
                    )
                    .is_err()
                );
                let mut duplicate = doc.clone();
                duplicate.positions.push(doc.positions[0].clone());
                assert!(
                    validate(
                        state.path(),
                        "base",
                        &plan,
                        &duplicate,
                        safe,
                        Some(op),
                        Some(guardian)
                    )
                    .is_err()
                );
            } else {
                doc.positions.push(transfer.clone());
                assert!(
                    validate(
                        state.path(),
                        "base",
                        &plan,
                        &doc,
                        safe,
                        Some(op),
                        Some(guardian)
                    )
                    .is_err()
                );
            }
        }
    }
    #[test]
    fn selected_empty_or_skipped_transfer_draft_cannot_silently_omit_permission() {
        let state = tempfile::tempdir().unwrap();
        let safe = Address::repeat_byte(1);
        let plan = SetupPlan {
            package_ids: vec![ERC20.into()],
            proposal_transport: super::super::setup_plan::ProposalTransport::SafeService,
        };
        let doc = CaliberDoc {
            chain_id: 8453,
            caliber_address: safe.to_checksum(None),
            positions: vec![],
            package_config: Default::default(),
        };
        let draft = erc20::save(state.path(), "base", vec![]).unwrap();
        erc20::confirm(state.path(), "base", &draft.revision).unwrap();
        assert!(
            validate(state.path(), "base", &plan, &doc, safe, None, None)
                .unwrap_err()
                .contains("has no destinations")
        );
        erc20::skip(state.path(), "base").unwrap();
        assert!(validate(state.path(), "base", &plan, &doc, safe, None, None).is_err());
    }
    #[test]
    fn initial_review_prefers_exact_safe_confirmation_over_legacy_values() {
        let dir = tempfile::tempdir().unwrap();
        let safe = Address::repeat_byte(1);
        let token = Address::repeat_byte(2).to_checksum(None);
        let legacy_recipient = Address::repeat_byte(3).to_checksum(None);
        let recipient = Address::repeat_byte(4).to_checksum(None);
        let legacy = erc20::save(
            dir.path(),
            "base",
            vec![erc20::Erc20AllowlistEntry {
                token_address: token.clone(),
                recipient: legacy_recipient.clone(),
            }],
        )
        .unwrap();
        erc20::confirm(dir.path(), "base", &legacy.revision).unwrap();
        let scoped = erc20::save_scoped(
            dir.path(),
            "base",
            vec![erc20::Erc20AllowlistEntry {
                token_address: token.clone(),
                recipient: recipient.clone(),
            }],
            Some(safe),
        )
        .unwrap();
        erc20::confirm_scoped(dir.path(), "base", &scoped.revision, Some(safe)).unwrap();
        let plan = SetupPlan {
            package_ids: vec![ERC20.into()],
            proposal_transport: super::super::setup_plan::ProposalTransport::OwnerExport,
        };
        let mut doc = CaliberDoc {
            chain_id: 8453,
            caliber_address: safe.to_checksum(None),
            positions: vec![position(
                ERC20,
                "transfer",
                &[("asset_address", &token), ("to", &recipient)],
            )],
            package_config: Default::default(),
        };
        assert!(validate(dir.path(), "base", &plan, &doc, safe, None, None).is_ok());
        assert!(
            validate(
                dir.path(),
                "base",
                &plan,
                &doc,
                Address::repeat_byte(5),
                None,
                None
            )
            .is_err()
        );
        doc.positions[0].vars.insert("to".into(), legacy_recipient);
        assert!(validate(dir.path(), "base", &plan, &doc, safe, None, None).is_err());
    }
}

#[cfg(test)]
#[path = "initial_permissions_settings_tests.rs"]
mod settings_tests;
