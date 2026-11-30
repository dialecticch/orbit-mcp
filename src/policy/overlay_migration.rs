//! Read-only proposals for legacy G1 overlay keys. Never edits signed bytes,
//! merges values, supplies defaults, authorizes execution, or signs a mandate.
//!
//! Call with bindings projected from the caller-validated governed Safe scope,
//! not every configured Safe, and the `overlay_scope::canonical_chain`
//! resolver. A ready proposal is ONLY an interview prefill: the caller must
//! still show the delta, keep its baseline revision/CAS checks, and obtain a
//! fresh signature through the normal mandate flow.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct GovernedSafe {
    pub name: String,
    pub chain: String,
    pub chain_id: u64,
    pub address: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Destination {
    pub chain: String,
    pub chain_id: u64,
    /// All governed Safes that would receive this chain-level overlay.
    pub safes: Vec<GovernedSafe>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ReviewIssue {
    InvalidScope {
        detail: String,
    },
    SignedScopeChanged,
    UnknownKey,
    NoGovernedSafe,
    AmbiguousKey,
    /// A legacy Safe alias would become a chain limit on additional Safes.
    AdditionalSafes {
        names: Vec<String>,
    },
    /// Equal values still require a decision: no silent deduplication/merge.
    DestinationCollision {
        source_keys: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OverlayDelta<V> {
    pub source_key: String,
    /// Exact original value; present even for unresolved rows.
    pub value: V,
    /// Possible destinations are evidence for owner review, not approval.
    pub candidates: Vec<Destination>,
    pub proposed_destination: Option<Destination>,
    pub issues: Vec<ReviewIssue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MigrationProposal<V> {
    pub rows: Vec<OverlayDelta<V>>,
    pub issues: Vec<ReviewIssue>,
    /// Absent if ANY row/scope is unresolved. Never a partial replacement map.
    pub proposed_overlays: Option<BTreeMap<String, V>>,
}

fn normalized_scope<F>(
    scope: &[GovernedSafe],
    canonical_chain: &F,
) -> Result<Vec<GovernedSafe>, String>
where
    F: Fn(&str) -> Result<(String, u64), String>,
{
    if scope.is_empty() {
        return Err("No governed Safe identities were supplied".into());
    }
    let mut names = BTreeSet::new();
    let mut identities = BTreeSet::new();
    let mut chain_names = BTreeMap::new();
    let mut chain_ids = BTreeMap::new();
    let mut normalized = Vec::with_capacity(scope.len());
    for binding in scope {
        if binding.name.is_empty()
            || binding.name.trim() != binding.name
            || !names.insert(binding.name.clone())
        {
            return Err(format!("Invalid or duplicate Safe name `{}`", binding.name));
        }
        if canonical_chain(&binding.chain)? != (binding.chain.clone(), binding.chain_id)
            || binding.chain_id == 0
        {
            return Err(format!(
                "Noncanonical chain identity for `{}`",
                binding.name
            ));
        }
        let bytes = binding
            .address
            .strip_prefix("0x")
            .ok_or_else(|| format!("Invalid deployed address for `{}`", binding.name))?;
        if bytes.len() != 40
            || !bytes.bytes().all(|b| b.is_ascii_hexdigit())
            || bytes.bytes().all(|b| b == b'0')
        {
            return Err(format!("Invalid deployed address for `{}`", binding.name));
        }
        let mut binding = binding.clone();
        binding.address = binding.address.to_ascii_lowercase();
        if !identities.insert((binding.chain_id, binding.address.clone())) {
            return Err(format!(
                "Duplicate governed Safe identity for `{}`",
                binding.name
            ));
        }
        if chain_names
            .insert(binding.chain.clone(), binding.chain_id)
            .is_some_and(|id| id != binding.chain_id)
            || chain_ids
                .insert(binding.chain_id, binding.chain.clone())
                .is_some_and(|name| name != binding.chain)
        {
            return Err("Inconsistent canonical chain identities".into());
        }
        normalized.push(binding);
    }
    normalized.sort();
    Ok(normalized)
}

/// `signed_scope` is None ONLY when the original signed document has no scope
/// field. A malformed scope/version must be rejected by the caller, never
/// converted to None. Ownership and signature validity are caller preconditions;
/// syntactically valid addresses are not proof of either.
pub fn propose<V: Clone, F>(
    original: &BTreeMap<String, V>,
    signed_scope: Option<&[GovernedSafe]>,
    governed: &[GovernedSafe],
    canonical_chain: F,
) -> MigrationProposal<V>
where
    F: Fn(&str) -> Result<(String, u64), String>,
{
    let mut proposal = MigrationProposal {
        rows: original
            .iter()
            .map(|(key, value)| OverlayDelta {
                source_key: key.clone(),
                value: value.clone(),
                candidates: vec![],
                proposed_destination: None,
                issues: vec![],
            })
            .collect(),
        issues: vec![],
        proposed_overlays: None,
    };
    let scope = match normalized_scope(governed, &canonical_chain) {
        Ok(scope) => scope,
        Err(detail) => {
            proposal.issues.push(ReviewIssue::InvalidScope { detail });
            return proposal;
        }
    };
    if let Some(signed) = signed_scope {
        match normalized_scope(signed, &canonical_chain) {
            Ok(signed) if signed == scope => {}
            Ok(_) => proposal.issues.push(ReviewIssue::SignedScopeChanged),
            Err(detail) => proposal.issues.push(ReviewIssue::InvalidScope { detail }),
        }
    }
    let mut destinations: BTreeMap<String, Destination> = BTreeMap::new();
    for safe in &scope {
        destinations
            .entry(safe.chain.clone())
            .or_insert_with(|| Destination {
                chain: safe.chain.clone(),
                chain_id: safe.chain_id,
                safes: vec![],
            })
            .safes
            .push(safe.clone());
    }
    for row in &mut proposal.rows {
        let named_safe = scope.iter().find(|s| s.name == row.source_key);
        let chain = canonical_chain(&row.source_key).ok();
        let mut candidates = BTreeMap::new();
        if let Some(safe) = named_safe {
            candidates.insert(safe.chain.clone(), destinations[&safe.chain].clone());
        }
        if let Some((chain_name, chain_id)) = &chain {
            match destinations.get(chain_name) {
                Some(destination) if destination.chain_id == *chain_id => {
                    candidates.insert(chain_name.clone(), destination.clone());
                }
                Some(_) => row.issues.push(ReviewIssue::InvalidScope {
                    detail: format!(
                        "Resolver returned inconsistent identity for `{}`",
                        row.source_key
                    ),
                }),
                None => row.issues.push(ReviewIssue::NoGovernedSafe),
            }
        }
        row.candidates = candidates.into_values().collect();
        if let (Some(safe), Some((name, id))) = (named_safe, chain.as_ref())
            && (safe.chain != *name || safe.chain_id != *id)
        {
            row.issues.push(ReviewIssue::AmbiguousKey);
        }
        if row.candidates.is_empty() && chain.is_none() && named_safe.is_none() {
            row.issues.push(ReviewIssue::UnknownKey);
        }
        if row.candidates.len() == 1 && row.issues.is_empty() {
            let destination = row.candidates[0].clone();
            if let Some(safe) = named_safe
                && chain.is_none()
            {
                let additional: Vec<_> = destination
                    .safes
                    .iter()
                    .filter(|s| s.name != safe.name)
                    .map(|s| s.name.clone())
                    .collect();
                if !additional.is_empty() {
                    row.issues
                        .push(ReviewIssue::AdditionalSafes { names: additional });
                }
            }
            if row.issues.is_empty() {
                row.proposed_destination = Some(destination);
            }
        }
    }
    // Check all candidate destinations, including unresolved aliases: a ready
    // row must not silently absorb another row that requires owner choice.
    let mut sources: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for row in &proposal.rows {
        for destination in &row.candidates {
            sources
                .entry(destination.chain.clone())
                .or_default()
                .push(row.source_key.clone());
        }
    }
    for row in &mut proposal.rows {
        for destination in &row.candidates {
            let keys = &sources[&destination.chain];
            if keys.len() > 1 {
                row.issues.push(ReviewIssue::DestinationCollision {
                    source_keys: keys.clone(),
                });
                row.proposed_destination = None;
            }
        }
        if !proposal.issues.is_empty() {
            row.proposed_destination = None;
        }
    }
    if proposal.issues.is_empty()
        && proposal
            .rows
            .iter()
            .all(|row| row.issues.is_empty() && row.proposed_destination.is_some())
    {
        proposal.proposed_overlays = Some(
            proposal
                .rows
                .iter()
                .map(|row| {
                    (
                        row.proposed_destination
                            .as_ref()
                            .expect("checked above")
                            .chain
                            .clone(),
                        row.value.clone(),
                    )
                })
                .collect(),
        );
    }
    proposal
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn chain(raw: &str) -> Result<(String, u64), String> {
        match raw {
            "base" | "8453" => Ok(("base".into(), 8453)),
            "ethereum" | "mainnet" | "1" => Ok(("ethereum".into(), 1)),
            "hyperevm" | "999" => Ok(("hyperevm".into(), 999)),
            _ => Err("unknown".into()),
        }
    }
    fn safe(name: &str, chain_name: &str, suffix: u8) -> GovernedSafe {
        let (chain, chain_id) = chain(chain_name).unwrap();
        GovernedSafe {
            name: name.into(),
            chain,
            chain_id,
            address: format!("0x{suffix:040x}"),
        }
    }
    fn scope() -> Vec<GovernedSafe> {
        vec![
            safe("base-safe", "base", 1),
            safe("mainnet-safe", "ethereum", 2),
            safe("hyper-safe", "hyperevm", 3),
        ]
    }
    fn values(keys: &[&str]) -> BTreeMap<String, Value> {
        keys.iter()
            .enumerate()
            .map(|(i, k)| {
                (
                    (*k).into(),
                    json!({
                        "max_actions_per_day": 0, "allow_debt_positions": false,
                        "denied_position_ids": ["a", "b"], "max_nav_allocation_pct": i + 1,
                        "future_field": {"exact": "0.000000000000000001"}
                    }),
                )
            })
            .collect()
    }
    #[test]
    fn three_chain_aliases_preserve_every_value_and_original_bytes() {
        let original = values(&["base-safe", "mainnet-safe", "hyper-safe"]);
        let before = serde_json::to_vec(&original).unwrap();
        let plan = propose(&original, None, &scope(), chain);
        let mapped = plan.proposed_overlays.unwrap();
        for (alias, target) in [
            ("base-safe", "base"),
            ("mainnet-safe", "ethereum"),
            ("hyper-safe", "hyperevm"),
        ] {
            assert_eq!(mapped[target], original[alias]);
            let row = plan.rows.iter().find(|r| r.source_key == alias).unwrap();
            assert_eq!(row.value, original[alias]);
            assert_eq!(row.proposed_destination.as_ref().unwrap().chain, target);
        }
        assert_eq!(serde_json::to_vec(&original).unwrap(), before);
    }
    #[test]
    fn canonical_and_numeric_chain_keys_are_explicit_prefills() {
        let original = values(&["base", "1", "999"]);
        let plan = propose(&original, None, &scope(), chain);
        assert_eq!(plan.proposed_overlays.unwrap()["ethereum"], original["1"]);
    }
    #[test]
    fn unknown_alias_preserved_and_blocks_whole_map() {
        let original = values(&["base", "old-name"]);
        let plan = propose(&original, None, &scope(), chain);
        assert!(plan.proposed_overlays.is_none());
        assert_eq!(plan.rows[1].value, original["old-name"]);
        assert_eq!(plan.rows[1].issues, vec![ReviewIssue::UnknownKey]);
    }
    #[test]
    fn collisions_never_merge_even_equal_values() {
        for equal in [false, true] {
            let mut original = values(&["base", "base-safe"]);
            if equal {
                original.insert("base-safe".into(), original["base"].clone());
            }
            let plan = propose(&original, None, &scope(), chain);
            assert!(plan.proposed_overlays.is_none());
            for row in plan.rows {
                assert!(row.proposed_destination.is_none());
                assert!(
                    row.issues
                        .iter()
                        .any(|i| matches!(i, ReviewIssue::DestinationCollision { .. }))
                );
            }
        }
    }
    #[test]
    fn alias_to_multi_safe_chain_requires_scope_choice() {
        let mut governed = scope();
        governed.push(safe("other", "base", 4));
        let plan = propose(&values(&["base-safe"]), None, &governed, chain);
        assert!(plan.proposed_overlays.is_none());
        assert_eq!(plan.rows[0].candidates[0].safes.len(), 2);
        assert_eq!(
            plan.rows[0].issues,
            vec![ReviewIssue::AdditionalSafes {
                names: vec!["other".into()]
            }]
        );
        assert!(
            propose(&values(&["base"]), None, &governed, chain)
                .proposed_overlays
                .is_some()
        );
    }
    #[test]
    fn canonical_key_that_is_safe_on_other_chain_is_ambiguous() {
        let mut governed = scope();
        governed[1].name = "base".into();
        let plan = propose(&values(&["base"]), None, &governed, chain);
        assert!(plan.proposed_overlays.is_none());
        assert_eq!(plan.rows[0].candidates.len(), 2);
        assert!(plan.rows[0].issues.contains(&ReviewIssue::AmbiguousKey));
    }
    #[test]
    fn chain_without_governed_safe_cannot_be_added_implicitly() {
        let governed = vec![safe("base-safe", "base", 1)];
        let plan = propose(&values(&["ethereum"]), None, &governed, chain);
        assert!(plan.proposed_overlays.is_none());
        assert_eq!(plan.rows[0].issues, vec![ReviewIssue::NoGovernedSafe]);
    }
    #[test]
    fn changed_signed_scope_never_retargets_even_identical_chain_key() {
        let previous = scope();
        let mut current = previous.clone();
        current[0].address = format!("0x{:040x}", 99);
        let plan = propose(&values(&["base"]), Some(&previous), &current, chain);
        assert!(plan.proposed_overlays.is_none());
        assert_eq!(plan.issues, vec![ReviewIssue::SignedScopeChanged]);
        assert!(plan.rows[0].proposed_destination.is_none());
    }
    #[test]
    fn scope_order_and_address_case_are_not_identity_changes() {
        let mut previous = scope();
        previous[0].address = format!("0x{:040x}", 0xaa);
        let mut current = previous.clone();
        current.reverse();
        current[2].address = current[2].address.replace("aa", "AA");
        assert!(
            propose(&values(&["base"]), Some(&previous), &current, chain)
                .proposed_overlays
                .is_some()
        );
    }
    #[test]
    fn invalid_scope_preserves_rows_but_never_suggests_replacement() {
        let mut variants = vec![vec![]];
        for bad in [
            "0x0",
            "0x0000000000000000000000000000000000000000",
            "0xgg00000000000000000000000000000000000000",
        ] {
            let mut s = scope();
            s[0].address = bad.into();
            variants.push(s);
        }
        let mut s = scope();
        s[0].chain_id = 1;
        variants.push(s);
        let mut s = scope();
        s.push(s[0].clone());
        variants.push(s);
        let mut s = scope();
        let mut duplicate = s[0].clone();
        duplicate.name = "another-name".into();
        s.push(duplicate);
        variants.push(s);
        for s in variants {
            let original = values(&["base-safe"]);
            let plan = propose(&original, None, &s, chain);
            assert!(plan.proposed_overlays.is_none());
            assert!(matches!(plan.issues[0], ReviewIssue::InvalidScope { .. }));
            assert_eq!(plan.rows[0].value, original["base-safe"]);
        }
    }
    #[test]
    fn malformed_existing_scope_is_not_treated_as_legacy_without_scope() {
        let plan = propose(&values(&["base"]), Some(&[]), &scope(), chain);
        assert!(plan.proposed_overlays.is_none());
        assert!(matches!(plan.issues[0], ReviewIssue::InvalidScope { .. }));
    }
    #[test]
    fn empty_overlays_propose_empty_not_new_defaults() {
        let plan = propose(&BTreeMap::<String, Value>::new(), None, &scope(), chain);
        assert_eq!(plan.proposed_overlays, Some(BTreeMap::new()));
    }
    #[test]
    fn ungoverned_chain_alias_name_cannot_hide_chain_ambiguity() {
        let governed = vec![safe("base", "ethereum", 1)];
        let plan = propose(&values(&["base"]), None, &governed, chain);
        assert!(plan.proposed_overlays.is_none());
        assert!(plan.rows[0].issues.contains(&ReviewIssue::NoGovernedSafe));
        assert!(plan.rows[0].issues.contains(&ReviewIssue::AmbiguousKey));
    }
}
