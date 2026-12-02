//! One namespace for authoring, local projection and global overlay evaluation.
//! Legacy machine-keyed documents are evidence, never inputs to an automatic
//! re-key or merge. New signatures bind each Safe to its chain identity.

use std::collections::{BTreeMap, BTreeSet};

use alloy::primitives::Address;
use serde::{Deserialize, Serialize};

use super::global::{ChainOverlay, GlobalMandate};

pub const RULE: &str = "global.overlay_scope";

pub fn canonical_chain(raw: &str) -> Result<(String, u64), String> {
    let id =
        crate::chain::chain_id_for(raw).ok_or_else(|| refusal(format!("unknown chain `{raw}`")))?;
    if let Some(network) = crate::kit_chain::SUPPORTED
        .iter()
        .chain(crate::kit_chain::EXISTING_SAFE_NETWORKS.iter())
        .find(|n| n.chain_id == id)
    {
        return Ok((network.key.into(), id));
    }
    let named = alloy_chains::NamedChain::try_from(id).map_err(|_| {
        refusal(format!(
            "chain `{raw}` has no recognized canonical identity"
        ))
    })?;
    Ok((named.to_string(), id))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SafeBinding {
    pub chain: String,
    pub chain_id: u64,
    pub safe: Address,
    /// A Safe not created yet, signed at the address the user's wallets
    /// create it at. In the signed bytes (`predicted = true`); never
    /// written for an ordinary entry, so a version 1 document keeps its
    /// exact bytes. Orbit never changes it after signing: the entry covers
    /// the Safe only once one is configured at exactly this identity, and
    /// until then it governs nothing and counts nothing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub predicted: bool,
}

/// The scope version a document carries when it names a Safe not created
/// yet. An older Orbit refuses it (an unknown field and an unknown version),
/// so a downgrade fails closed: increases refuse, exits still run.
pub const PREDICTED_SCOPE_VERSION: u32 = 2;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OverlayScope {
    pub version: u32,
    pub safes: BTreeMap<String, SafeBinding>,
    /// In memory only: predicted entries the registry's canonical
    /// view set aside because no configured Safe has their identity yet.
    /// They govern nothing and count nothing; they still say which network
    /// an overlay is for. Always empty in a document read from disk.
    #[serde(skip)]
    pub pending: BTreeMap<String, SafeBinding>,
}

/// One configured Safe's identity, as the canonical view matches a
/// predicted entry: by (chain id, address), never by name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfiguredIdentity {
    pub name: String,
    pub chain_id: u64,
    pub safe: Address,
}

/// Every configured Safe with an address on a known chain.
pub fn configured_identities(settings: &crate::settings::Settings) -> Vec<ConfiguredIdentity> {
    let mut v: Vec<ConfiguredIdentity> = settings
        .machines
        .iter()
        .filter(|(_, c)| !c.safe.is_zero())
        .filter_map(|(name, c)| {
            Some(ConfiguredIdentity {
                name: name.clone(),
                chain_id: canonical_chain(&c.chain).ok()?.1,
                safe: c.safe,
            })
        })
        .collect();
    v.sort_by(|a, b| a.name.cmp(&b.name));
    v
}

fn seen_marker(state: &std::path::Path, b: &SafeBinding) -> std::path::PathBuf {
    state
        .join("mandates")
        .join("predicted-seen")
        .join(format!("{}-{:#x}", b.chain_id, b.safe))
}

/// A predicted Safe once seen configured at its signed identity is recorded
/// durably, so its entry never reads as "not created yet" after it leaves config.
fn record_seen(state: &std::path::Path, b: &SafeBinding) {
    let path = seen_marker(state, b);
    if std::fs::symlink_metadata(&path).is_ok() {
        return;
    }
    let written = path
        .parent()
        .map(std::fs::create_dir_all)
        .unwrap_or(Ok(()))
        .and_then(|_| crate::perms::write_private(&path, b"seen configured\n"));
    if let Err(e) = written {
        tracing::warn!(error = %e, "could not record that a predicted Safe exists");
    }
}

/// The write half of the seen-record, run only where a Safe lands:
/// the activation commit (`MandateRegistry::activate_global`) and the
/// reload that brings a Safe into config (`tools::apply_refresh`). Every
/// predicted entry of `m` (set aside or not) configured now at exactly its
/// signed (chain id, address) is recorded as seen. Reading the policy view
/// ([`resolve_predicted`]) never writes.
pub fn record_landed(
    state: &std::path::Path,
    m: &GlobalMandate,
    configured: &[ConfiguredIdentity],
) {
    let Some(scope) = m.overlay_scope.as_ref() else {
        return;
    };
    for (_, b) in scope.all_bindings().filter(|(_, b)| b.predicted) {
        if configured
            .iter()
            .any(|c| c.chain_id == b.chain_id && c.safe == b.safe)
        {
            record_seen(state, b);
        }
    }
}

/// Whether a Safe signed before it existed may ever have been created: seen
/// configured at its signed identity, or created by this install's setup (a
/// Safe-deployed receipt at that address on that network). Matched on
/// (chain id, address), never the address alone: a fresh install's Safe has
/// one address on every network. Anything
/// Orbit can't read counts as created (fail closed: it then reads as a
/// removed Safe, never as one that counts zero), and so does a receipt
/// whose network doesn't resolve, at that address.
pub fn predicted_ever_created(state: &std::path::Path, b: &SafeBinding) -> bool {
    match std::fs::symlink_metadata(seen_marker(state, b)) {
        Ok(_) => return true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return true,
    }
    match crate::onboard::quick_setup::Store::new(state.join("quick-setup"))
        .safes_created_on_chains()
    {
        Ok(created) => created
            .iter()
            .any(|(chain_id, safe)| *safe == b.safe && chain_id.is_none_or(|id| id == b.chain_id)),
        Err(_) => true,
    }
}

/// The canonical view's handling of predicted entries. An entry
/// whose name is configured stays (its identity is compared exactly by
/// [`validate_settings`]; a different one refuses increases fleet-wide). An
/// entry whose name is not configured but whose identity is, under exactly
/// one other key, reads as that key. An entry with no configured identity
/// that was never created is set aside in `pending`: it governs nothing and
/// counts nothing. One that may have been created stays as written and
/// reads exactly as a removed Safe. Any other case is left as
/// written, and validation refuses it.
///
/// A pure read. It never writes (see [`record_landed`]).
pub fn resolve_predicted(
    m: &mut GlobalMandate,
    configured: &[ConfiguredIdentity],
    state: &std::path::Path,
) {
    let Some(scope) = m.overlay_scope.as_mut() else {
        return;
    };
    let predicted: Vec<String> = scope
        .safes
        .iter()
        .filter(|(_, b)| b.predicted)
        .map(|(n, _)| n.clone())
        .collect();
    for name in predicted {
        let Some(binding) = scope.safes.get(&name).cloned() else {
            continue;
        };
        let hits: Vec<&ConfiguredIdentity> = configured
            .iter()
            .filter(|c| c.chain_id == binding.chain_id && c.safe == binding.safe)
            .collect();
        if configured.iter().any(|c| c.name == name) {
            continue;
        }
        match hits.as_slice() {
            [] if !predicted_ever_created(state, &binding) => {
                scope.safes.remove(&name);
                scope.pending.insert(name.clone(), binding);
                m.mandate.safes.retain(|s| *s != name);
            }
            [one]
                if !m.mandate.safes.contains(&one.name) && !scope.safes.contains_key(&one.name) =>
            {
                scope.safes.remove(&name);
                scope.safes.insert(one.name.clone(), binding);
                for s in m.mandate.safes.iter_mut() {
                    if *s == name {
                        *s = one.name.clone();
                    }
                }
            }
            _ => {}
        }
    }
}

fn refusal(detail: impl std::fmt::Display) -> String {
    format!(
        "G1 overlay scope unresolved: {detail}. Review canonical chain limits and Safe identities in a fresh proposal and re-sign; existing signed entries have not been changed."
    )
}

impl OverlayScope {
    pub fn from_settings(
        safes: &[String],
        settings: &crate::settings::Settings,
    ) -> Result<Self, String> {
        let mut bindings = BTreeMap::new();
        for name in safes {
            let cfg = settings
                .machines
                .get(name)
                .ok_or_else(|| refusal(format!("Safe `{name}` is missing from configuration")))?;
            let (chain, chain_id) = canonical_chain(&cfg.chain)?;
            if cfg.safe.is_zero() {
                return Err(refusal(format!("Safe `{name}` has no deployed address")));
            }
            if bindings
                .insert(
                    name.clone(),
                    SafeBinding {
                        chain,
                        chain_id,
                        safe: cfg.safe,
                        predicted: false,
                    },
                )
                .is_some()
            {
                return Err(refusal(format!("Safe `{name}` is listed twice")));
            }
        }
        Ok(Self {
            version: 1,
            safes: bindings,
            pending: BTreeMap::new(),
        })
    }

    /// The same scope, also naming Safes not created yet at their
    /// predicted identity (version 2). A name already in the scope refuses.
    pub fn with_predicted(
        mut self,
        predicted: impl IntoIterator<Item = (String, SafeBinding)>,
    ) -> Result<Self, String> {
        for (name, mut b) in predicted {
            if b.safe.is_zero() || canonical_chain(&b.chain)? != (b.chain.clone(), b.chain_id) {
                return Err(refusal(format!(
                    "invalid predicted identity for Safe `{name}`"
                )));
            }
            b.predicted = true;
            if self.safes.insert(name.clone(), b).is_some() {
                return Err(refusal(format!("Safe `{name}` is listed twice")));
            }
            self.version = PREDICTED_SCOPE_VERSION;
        }
        Ok(self)
    }

    /// Every entry, the set-aside predicted ones included.
    pub fn all_bindings(&self) -> impl Iterator<Item = (&String, &SafeBinding)> {
        self.safes.iter().chain(self.pending.iter())
    }

    pub fn chains(&self) -> Vec<String> {
        self.all_bindings()
            .map(|(_, b)| b.chain.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    fn validate(&self, names: &[String]) -> Result<(), String> {
        let any_predicted = self.all_bindings().any(|(_, b)| b.predicted);
        let version_fits = match self.version {
            1 => !any_predicted,
            PREDICTED_SCOPE_VERSION => any_predicted,
            _ => false,
        };
        if !version_fits {
            return Err(refusal(format!(
                "unsupported scope version {}",
                self.version
            )));
        }
        if self
            .pending
            .iter()
            .any(|(n, b)| !b.predicted || self.safes.contains_key(n))
        {
            return Err(refusal("set-aside entries are not predicted Safes"));
        }
        if names.iter().collect::<BTreeSet<_>>() != self.safes.keys().collect::<BTreeSet<_>>()
            || names.len() != self.safes.len()
        {
            return Err(refusal("signed scope does not match mandate.safes"));
        }
        for (name, b) in &self.safes {
            if canonical_chain(&b.chain)? != (b.chain.clone(), b.chain_id) || b.safe.is_zero() {
                return Err(refusal(format!(
                    "invalid signed identity for Safe `{name}`"
                )));
            }
        }
        Ok(())
    }
}

/// Validate the signed namespace without changing any document bytes.
pub fn validate_document(m: &GlobalMandate) -> Result<(), String> {
    if let Some(scope) = &m.overlay_scope {
        scope.validate(&m.mandate.safes)?;
    }
    for key in m.chains.keys() {
        if canonical_chain(key)?.0 != *key {
            return Err(refusal(format!(
                "overlay `{key}` is not a canonical chain key"
            )));
        }
        if let Some(scope) = &m.overlay_scope
            && !scope.all_bindings().any(|(_, b)| b.chain == *key)
        {
            return Err(refusal(format!("overlay `{key}` has no governed Safe")));
        }
    }
    Ok(())
}

/// Configuration aliases may normalize to the same identity; retargeting may
/// not. Loaded invalid documents remain G1 and cannot fall back to per-Safe.
pub fn validate_settings(
    m: &GlobalMandate,
    settings: &crate::settings::Settings,
) -> Result<(), String> {
    validate_document(m)?;
    // Legacy documents without overlays have no scope decision to resolve.
    if m.overlay_scope.is_none() && m.chains.is_empty() {
        return Ok(());
    }
    if let Some(signed) = &m.overlay_scope {
        // Entry by entry, so a Safe not created yet can be skipped.
        // Every other entry must equal its configured identity exactly.
        let identities = configured_identities(settings);
        for (name, b) in &signed.safes {
            match settings.machines.get(name) {
                None if b.predicted => {
                    // Not created yet: governs nothing, counts nothing. The
                    // same identity configured under another name is the
                    // canonical view's to resolve; on a raw document, or
                    // when ambiguous, it refuses.
                    if identities
                        .iter()
                        .any(|c| c.chain_id == b.chain_id && c.safe == b.safe)
                    {
                        return Err(refusal(format!(
                            "the Safe signed as `{name}` is configured under another name"
                        )));
                    }
                }
                None => {
                    return Err(refusal(format!(
                        "Safe `{name}` is missing from configuration"
                    )));
                }
                // A setup placeholder (no address yet) under a predicted
                // entry's name: still not created; governs nothing.
                Some(cfg) if b.predicted && cfg.safe.is_zero() => {}
                Some(cfg) => {
                    let (chain, chain_id) = canonical_chain(&cfg.chain)?;
                    if cfg.safe.is_zero() {
                        return Err(refusal(format!("Safe `{name}` has no deployed address")));
                    }
                    if (chain.as_str(), chain_id, cfg.safe)
                        != (b.chain.as_str(), b.chain_id, b.safe)
                    {
                        return Err(refusal(
                            "configured Safe/chain identities differ from the signed scope",
                        ));
                    }
                }
            }
        }
    } else {
        let actual = OverlayScope::from_settings(&m.mandate.safes, settings)?;
        for key in m.chains.keys() {
            if !actual.safes.values().any(|b| b.chain == *key) {
                return Err(refusal(format!(
                    "legacy overlay `{key}` has no governed chain"
                )));
            }
            if actual.safes.get(key).is_some_and(|b| b.chain != *key) {
                return Err(refusal(format!(
                    "legacy overlay `{key}` also names a Safe on another chain"
                )));
            }
        }
    }
    Ok(())
}

/// Both evaluators use this exact lookup. Unknown/legacy machine keys never
/// become `None` (which would silently remove their tighter limits).
pub fn resolve<'a>(m: &'a GlobalMandate, chain: &str) -> Result<Option<&'a ChainOverlay>, String> {
    validate_document(m)?;
    let chain = canonical_chain(chain)?.0;
    Ok(m.chains.get(&chain))
}

/// Propose only a new review. Neither this projection nor its caller
/// changes the active mandate or its signed serialization.
pub fn migration_proposal(
    active: &GlobalMandate,
    settings: &crate::settings::Settings,
    authoring: &OverlayScope,
) -> Result<super::overlay_migration::MigrationProposal<ChainOverlay>, String> {
    use super::overlay_migration::{GovernedSafe, ReviewIssue};
    let governed = OverlayScope::from_settings(&active.mandate.safes, settings)?;
    let project = |scope: &OverlayScope| {
        scope
            .safes
            .iter()
            .map(|(name, b)| GovernedSafe {
                name: name.clone(),
                chain: b.chain.clone(),
                chain_id: b.chain_id,
                address: format!("{:#x}", b.safe),
            })
            .collect::<Vec<_>>()
    };
    let signed = active.overlay_scope.as_ref().map(project);
    let mut proposal = super::overlay_migration::propose(
        &active.chains,
        signed.as_deref(),
        &project(&governed),
        canonical_chain,
    );
    if let Some(signed) = &active.overlay_scope
        && let Err(detail) = signed.validate(&active.mandate.safes)
    {
        proposal.issues.push(ReviewIssue::InvalidScope { detail });
    }
    if authoring != &governed {
        proposal.issues.push(ReviewIssue::InvalidScope{detail:"The proposed governed Safe scope also changes. Review the full scope and chain limits explicitly.".into()});
    }
    if !proposal.issues.is_empty() {
        proposal.proposed_overlays = None;
        for row in &mut proposal.rows {
            row.proposed_destination = None;
        }
    }
    Ok(proposal)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::{g1_interview, g1_runtime, global_eval, profile};

    fn settings() -> crate::settings::Settings {
        ::config::Config::builder()
            .add_source(::config::File::from_str(
                r#"
[mcp]
[rpc_urls]
base = "http://127.0.0.1:1"
mainnet = "http://127.0.0.1:1"
[safes.alpha]
chain = "base"
safe = "0x0000000000000000000000000000000000000011"
module = "0x0000000000000000000000000000000000000012"
[safes.beta]
chain = "base"
safe = "0x0000000000000000000000000000000000000021"
module = "0x0000000000000000000000000000000000000022"
[safes.gamma]
chain = "ethereum"
safe = "0x0000000000000000000000000000000000000031"
module = "0x0000000000000000000000000000000000000032"
"#,
                ::config::FileFormat::Toml,
            ))
            .build()
            .unwrap()
            .try_deserialize()
            .unwrap()
    }

    fn document() -> (GlobalMandate, crate::settings::Settings) {
        let settings = settings();
        let names = vec!["alpha".into(), "beta".into(), "gamma".into()];
        let scope = OverlayScope::from_settings(&names, &settings).unwrap();
        let profile: profile::Profile = serde_json::from_value(serde_json::json!({
            "intent":"yield", "intended_deposit":"10000", "risk":"balanced", "allow_debt":true,
        }))
        .unwrap();
        let mut answers = profile::answers(&profile, &scope.chains()).unwrap();
        answers.insert("chains.base.allow_debt_positions".into(), "no".into());
        answers.insert("chains.base.max_actions_per_hour".into(), "1".into());
        answers.insert("chains.base.denied_position_ids".into(), "blocked".into());
        answers.insert("chains.base.max_nav_allocation_pct".into(), "30".into());
        let doc = g1_interview::global_from_scoped_answers(
            &names,
            &scope.chains(),
            Some(scope),
            &answers,
            0,
        )
        .unwrap();
        (doc, settings)
    }

    fn facts(chain: &str) -> global_eval::GlobalFacts<'_> {
        global_eval::GlobalFacts {
            global_nav: Some(crate::portfolio::Signed::credit(
                crate::portfolio::Signed::parse_units("100", 18).unwrap(),
            )),
            basis: global_eval::NavBasis::Conservative,
            deployments: &[],
            chain,
            chain_nav: Some(crate::portfolio::Signed::credit(
                crate::portfolio::Signed::parse_units("50", 18).unwrap(),
            )),
            protocol: None,
            position_id: None,
            is_debt_position: false,
            position_after: None,
            is_increase: true,
            is_core_order: false,
            core_spot: false,
            perp: None,
        }
    }

    #[test]
    fn new_authoring_groups_two_safes_once_and_both_evaluators_apply_the_overlay() {
        let (mut doc, settings) = document();
        validate_settings(&doc, &settings).unwrap();
        let scope = doc.overlay_scope.as_ref().unwrap();
        assert_eq!(scope.chains(), ["base", "mainnet"]);
        assert_eq!(scope.safes.len(), 3);
        let draft =
            g1_interview::interview_scoped(g1_interview::Baseline::Revision(&doc), scope, false);
        assert_eq!(
            draft
                .fields
                .iter()
                .filter(|f| f.field == "chains.base.max_actions_per_hour")
                .count(),
            1
        );
        assert!(
            !draft
                .fields
                .iter()
                .any(|f| f.field.starts_with("chains.alpha."))
        );
        for name in ["alpha", "beta"] {
            let projected = g1_runtime::project_for_action(&doc, "base", name);
            assert!(!projected.scope.allow_debt_positions);
            assert_eq!(projected.cadence.max_actions_per_hour, 1);
            assert!(
                projected
                    .scope
                    .denied_position_ids
                    .contains(&"blocked".into())
            );
            assert!(projected.g1_overlay_scope_error.is_none());
        }
        doc.global.caps.max_position_concentration_pct = None;
        doc.global.caps.max_protocol_concentration_pct = None;
        doc.global.caps.max_group_leverage = None;
        assert_eq!(
            global_eval::evaluate_global(&doc, &facts("base"))
                .0
                .unwrap()
                .rule,
            "chains.max_nav_allocation_pct"
        );
        assert!(
            global_eval::evaluate_global(&doc, &facts("ethereum"))
                .0
                .is_none()
        );
    }

    #[test]
    fn scope_is_in_the_signed_bytes_and_visible_to_the_owner() {
        use crate::owner::activation::{global_activation_message, verify_eoa_activation};
        use alloy::signers::{SignerSync, local::PrivateKeySigner};
        let (mut doc, _) = document();
        let raw = toml::to_string_pretty(&doc).unwrap();
        let signer = PrivateKeySigner::random();
        let message = global_activation_message(&doc.mandate.safes, &raw);
        let signature = signer.sign_message_sync(message.as_bytes()).unwrap();
        verify_eoa_activation(&message, &signature.as_bytes(), &[signer.address()]).unwrap();
        let rows =
            crate::owner::rows::mandate_rows(&raw, &crate::owner::rows::SigningCurrency::Dollars)
                .unwrap();
        // The owner sees the network and the full address of the Safe the scope binds.
        let alpha = doc.overlay_scope.as_ref().unwrap().safes["alpha"]
            .safe
            .to_string();
        assert!(
            rows.iter()
                .any(|r| r.label.starts_with("Wallet on Base") && r.value.starts_with(&alpha)),
            "{rows:?}"
        );
        doc.overlay_scope
            .as_mut()
            .unwrap()
            .safes
            .get_mut("alpha")
            .unwrap()
            .chain_id = 1;
        let changed = toml::to_string_pretty(&doc).unwrap();
        assert!(
            verify_eoa_activation(
                &global_activation_message(&doc.mandate.safes, &changed),
                &signature.as_bytes(),
                &[signer.address()]
            )
            .is_err()
        );
        // Old strict readers refuse the extension instead of dropping scope.
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        #[allow(dead_code)]
        struct OldDocument {
            mandate: super::super::global::GlobalHeader,
            global: super::super::global::GlobalBody,
            chains: BTreeMap<String, ChainOverlay>,
        }
        assert!(toml::from_str::<OldDocument>(&raw).is_err());
    }

    #[test]
    fn signed_identity_survives_equivalent_alias_but_never_retargets() {
        let (doc, mut settings) = document();
        settings.machines.get_mut("gamma").unwrap().chain = "mainnet".into();
        validate_settings(&doc, &settings).unwrap();
        settings.machines.get_mut("alpha").unwrap().chain = "mainnet".into();
        assert!(
            validate_settings(&doc, &settings)
                .unwrap_err()
                .contains("differ")
        );
        settings.machines.get_mut("alpha").unwrap().chain = "base".into();
        settings.machines.get_mut("alpha").unwrap().safe = Address::ZERO;
        assert!(validate_settings(&doc, &settings).is_err());
    }

    #[test]
    fn unresolved_legacy_is_preserved_refused_for_increases_and_reasked_without_merge() {
        let (mut doc, settings) = document();
        doc.overlay_scope = None;
        let overlay = doc.chains.remove("base").unwrap();
        doc.chains.insert("alpha".into(), overlay.clone());
        let bytes = toml::to_string_pretty(&doc).unwrap();
        let parsed = crate::policy::global::parse_global(&bytes).unwrap();
        assert_eq!(bytes, toml::to_string_pretty(&parsed).unwrap());
        assert!(!bytes.contains("overlay_scope"));
        assert!(
            validate_settings(&parsed, &settings)
                .unwrap_err()
                .contains("alpha")
        );
        assert!(
            g1_runtime::project_for_action(&parsed, "base", "alpha")
                .g1_overlay_scope_error
                .is_some()
        );
        assert_eq!(
            global_eval::evaluate_global(&parsed, &facts("base"))
                .0
                .unwrap()
                .rule,
            RULE
        );
        let mut exit = facts("base");
        exit.is_increase = false;
        assert!(global_eval::evaluate_global(&parsed, &exit).0.is_none());
        let scope = OverlayScope::from_settings(&parsed.mandate.safes, &settings).unwrap();
        let draft =
            g1_interview::interview_scoped(g1_interview::Baseline::Revision(&parsed), &scope, true);
        assert!(
            draft
                .fields
                .iter()
                .filter(|f| f.field.starts_with("chains."))
                .all(|f| f.baseline.is_none())
        );
        assert_eq!(parsed.chains.get("alpha"), Some(&overlay));
        // Even a simultaneous canonical entry cannot authorize merging alpha.
        doc.chains.insert("base".into(), overlay);
        assert!(resolve(&doc, "base").is_err());
    }

    #[test]
    fn legacy_canonical_keys_keep_semantics_but_cross_chain_name_collision_requires_resigning() {
        let (mut doc, mut settings) = document();
        doc.overlay_scope = None;
        validate_settings(&doc, &settings).unwrap();
        assert!(resolve(&doc, "base").unwrap().is_some());
        let cfg = settings.machines.remove("gamma").unwrap();
        settings.machines.insert("base".into(), cfg);
        doc.mandate.safes.retain(|s| s != "gamma");
        doc.mandate.safes.push("base".into());
        assert!(
            validate_settings(&doc, &settings)
                .unwrap_err()
                .contains("another chain")
        );
    }
}

/// A Safe signed before it is created (`predicted`): absent, present and matching, present at
/// another identity, configured under another name, and v1 unchanged.
#[cfg(test)]
mod predicted_tests {
    use super::*;
    use crate::policy::global::parse_global;

    const ALPHA: &str = "0x0000000000000000000000000000000000000011";
    const PREDICTED: &str = "0x00000000000000000000000000000000000000a9";
    const OTHER: &str = "0x00000000000000000000000000000000000000b7";

    fn settings(extra: &str) -> crate::settings::Settings {
        ::config::Config::builder()
            .add_source(::config::File::from_str(
                &format!(
                    r#"
[mcp]
[rpc_urls]
base = "http://127.0.0.1:1"
[safes.alpha]
chain = "base"
safe = "{ALPHA}"
module = "0x0000000000000000000000000000000000000012"
{extra}
"#
                ),
                ::config::FileFormat::Toml,
            ))
            .build()
            .unwrap()
            .try_deserialize::<crate::settings::Settings>()
            .map(|mut s| {
                s.state_dir = Some(tempfile::tempdir().unwrap().keep());
                s
            })
            .unwrap()
    }

    fn hyperevm_safe(address: &str, name: &str) -> String {
        format!(
            "[safes.{name}]\nchain = \"hyperevm\"\nsafe = \"{address}\"\nmodule = \"0x0000000000000000000000000000000000000013\"\n"
        )
    }

    fn predicted_binding() -> SafeBinding {
        SafeBinding {
            chain: "hyperevm".into(),
            chain_id: 999,
            safe: PREDICTED.parse().unwrap(),
            predicted: true,
        }
    }

    /// The signed document: alpha (configured) and `hyperevm-safe`, not
    /// created yet, at its predicted address. Round-tripped through its
    /// signed bytes.
    fn doc() -> GlobalMandate {
        let body = "[mandate]\nschema = \"g1\"\nversion = 2\nsafes = [\"alpha\", \"hyperevm-safe\"]\n\
             [global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\
             [global.caps]\nper_tx = \"500\"\ndaily_deployment = \"2000\"\n\
             [global.review]\nmode = \"veto_window\"\nabove_per_tx = \"100\"\nabove_daily = \"500\"\n";
        let mut d = parse_global(body).unwrap();
        d.overlay_scope = Some(
            OverlayScope::from_settings(&["alpha".into()], &settings(""))
                .unwrap()
                .with_predicted([("hyperevm-safe".to_string(), predicted_binding())])
                .unwrap(),
        );
        parse_global(&toml::to_string_pretty(&d).unwrap()).unwrap()
    }

    fn view(d: &GlobalMandate, s: &crate::settings::Settings) -> GlobalMandate {
        crate::policy::registry::canonical_view_in(d, s)
    }

    /// Once seen configured at its identity (or created by this
    /// install's setup), a predicted Safe that leaves config reads exactly
    /// as a removed Safe, never as one not created yet.
    #[test]
    fn a_predicted_safe_that_existed_and_left_config_reads_as_removed() {
        let present = settings(&hyperevm_safe(PREDICTED, "hyperevm-safe"));
        let state = present.state_dir();
        let v = view(&doc(), &present);
        assert!(crate::policy::g1_runtime::names_safe(&v, "hyperevm-safe"));
        // Reading the view writes nothing; the Safe is
        // recorded where it lands (the reload that configured it).
        assert!(!state.join("mandates").exists());
        assert!(!predicted_ever_created(&state, &predicted_binding()));
        record_landed(&state, &doc(), &configured_identities(&present));
        let mut gone = present.clone();
        gone.machines.remove("hyperevm-safe");
        let v = view(&doc(), &gone);
        assert_eq!(v.mandate.safes, ["alpha", "hyperevm-safe"]);
        assert!(v.overlay_scope.as_ref().unwrap().pending.is_empty());
        assert!(predicted_ever_created(&state, &predicted_binding()));
    }

    fn safe_deployed_receipt(state: &std::path::Path, chain: &str, at: &str) {
        crate::onboard::quick_setup::Store::new(state.join("quick-setup"))
            .put(&crate::onboard::quick_setup::Receipt {
                state: crate::onboard::quick_setup::QuickSetupState::SafeDeployed,
                chain: chain.into(),
                predicted: Some(at.parse().unwrap()),
                actual: Some(at.parse().unwrap()),
                detail: Default::default(),
                expected_owners: None,
                inputs: None,
            })
            .unwrap();
    }

    /// A fresh install's Safe has one address on every network. The Base
    /// Safe's receipt at that address never makes the new network's Safe, not
    /// created yet, read as created (or removed): it is set aside and counts
    /// nothing. Only a receipt on the same network does.
    #[test]
    fn a_receipt_at_the_same_address_on_another_network_is_not_this_safe() {
        let s = settings("");
        let state = s.state_dir();
        safe_deployed_receipt(&state, "base", PREDICTED);
        assert!(!predicted_ever_created(&state, &predicted_binding()));
        let v = view(&doc(), &s);
        assert_eq!(v.mandate.safes, ["alpha"]);
        assert!(
            v.overlay_scope
                .as_ref()
                .unwrap()
                .pending
                .contains_key("hyperevm-safe")
        );
        // The same address created on HyperEVM is this Safe: it stays and
        // reads as a removed Safe while it is out of config.
        safe_deployed_receipt(&state, "hyperevm", PREDICTED);
        assert!(predicted_ever_created(&state, &predicted_binding()));
        let v = view(&doc(), &s);
        assert_eq!(v.mandate.safes, ["alpha", "hyperevm-safe"]);
        assert!(v.overlay_scope.as_ref().unwrap().pending.is_empty());
    }

    /// Loading and reading the active limits never writes;
    /// the reload that brings the Safe into config records it.
    #[test]
    fn reading_the_limits_writes_nothing_and_landing_records_the_safe() {
        let present = settings(&hyperevm_safe(PREDICTED, "hyperevm-safe"));
        let state = present.state_dir();
        let registry = crate::policy::MandateRegistry::new(&present);
        let path = registry.global_mandate_path().to_path_buf();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, toml::to_string_pretty(&doc()).unwrap()).unwrap();
        let seen = state.join("mandates").join("predicted-seen");
        let v = registry.active_global().unwrap();
        assert!(crate::policy::g1_runtime::names_safe(&v, "hyperevm-safe"));
        let _ = crate::policy::registry::canonical_view_in(&doc(), &present);
        assert!(!seen.exists(), "a read wrote a marker");
        registry.record_landed_predicted(&present);
        assert!(predicted_ever_created(&state, &predicted_binding()));
        // Not configured at its identity: nothing recorded.
        let elsewhere = settings(&hyperevm_safe(OTHER, "hyperevm-safe"));
        crate::policy::MandateRegistry::new(&elsewhere).record_landed_predicted(&elsewhere);
        assert!(
            !elsewhere
                .state_dir()
                .join("mandates/predicted-seen")
                .exists()
        );
    }

    #[test]
    fn the_mark_is_in_the_signed_bytes_and_a_v1_document_keeps_its_bytes() {
        let raw = toml::to_string_pretty(&doc()).unwrap();
        assert!(raw.contains("predicted = true"), "{raw}");
        assert!(raw.contains("version = 2"), "{raw}");
        // Orbit never changes the mark: flipping it changes the bytes, so
        // the signature over them no longer verifies.
        let mut flipped = doc();
        flipped
            .overlay_scope
            .as_mut()
            .unwrap()
            .safes
            .get_mut("hyperevm-safe")
            .unwrap()
            .predicted = false;
        assert_ne!(raw, toml::to_string_pretty(&flipped).unwrap());
        // A scope with no predicted entry is version 1 with no mark at all.
        let v1 = OverlayScope::from_settings(&["alpha".into()], &settings("")).unwrap();
        let v1_raw = toml::to_string(&v1).unwrap();
        assert!(!v1_raw.contains("predicted"), "{v1_raw}");
        assert_eq!(v1.version, 1);
    }

    /// An Orbit without predicted-Safe support reads the
    /// binding with `deny_unknown_fields` and no `predicted`, so a v2
    /// document doesn't load there (fail closed through `ever_governed`).
    #[test]
    fn an_older_reader_refuses_a_v2_scope() {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        #[allow(dead_code)]
        struct OldBinding {
            chain: String,
            chain_id: u64,
            safe: Address,
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        #[allow(dead_code)]
        struct OldScope {
            version: u32,
            safes: BTreeMap<String, OldBinding>,
        }
        let scope = doc().overlay_scope.unwrap();
        let raw = toml::to_string(&scope).unwrap();
        assert!(toml::from_str::<OldScope>(&raw).is_err());
        let v1 = toml::to_string(
            &OverlayScope::from_settings(&["alpha".into()], &settings("")).unwrap(),
        )
        .unwrap();
        assert!(toml::from_str::<OldScope>(&v1).is_ok(), "v1 still loads");
    }

    #[test]
    fn version_and_mark_must_agree() {
        let mut d = doc();
        d.overlay_scope.as_mut().unwrap().version = 1;
        assert!(validate_document(&d).is_err(), "a predicted entry needs v2");
        let mut d = doc();
        d.overlay_scope
            .as_mut()
            .unwrap()
            .safes
            .get_mut("hyperevm-safe")
            .unwrap()
            .predicted = false;
        assert!(
            validate_document(&d).is_err(),
            "v2 without a predicted entry"
        );
        validate_document(&doc()).unwrap();
    }

    /// Absent from config: skipped, governs nothing, counts nothing, and
    /// the Safe's own setup is covered.
    #[test]
    fn absent_it_governs_nothing_and_its_setup_is_covered() {
        let s = settings("");
        validate_settings(&doc(), &s).unwrap();
        let v = view(&doc(), &s);
        assert_eq!(v.mandate.safes, ["alpha"]);
        let scope = v.overlay_scope.as_ref().unwrap();
        assert!(scope.pending.contains_key("hyperevm-safe"));
        assert!(!scope.safes.contains_key("hyperevm-safe"));
        validate_settings(&v, &s).unwrap();
        assert_eq!(scope.chains(), ["base", "hyperevm"]);
        // Covered by address. With no record that the recorded
        // wallets make the signed address, the setup step is still owed.
        assert!(matches!(
            crate::onboard::add_chain::may_skip_mandate(
                Some(&activated(v.clone())),
                "hyperevm-safe"
            ),
            crate::onboard::add_chain::MandateSkip::Required(_)
        ));
        assert!(matches!(
            crate::onboard::add_chain::may_skip_mandate_in(
                Some(&activated(v.clone())),
                "hyperevm-safe",
                Some((
                    &s.state_dir(),
                    alloy::primitives::Address::with_last_byte(0x99)
                )),
            ),
            crate::onboard::add_chain::MandateSkip::Required(_)
        ));
        // With the approval recorded for these wallets and
        // this agent key, the current key covers it; no known key, or
        // another key, never does.
        use crate::onboard::quick_setup::{QuickSetupInputs, QuickSetupState, Receipt, Store};
        let state = s.state_dir();
        let operator = alloy::primitives::Address::with_last_byte(0x99);
        let seed = crate::onboard::deploy::SafeSeed::new(
            vec![alloy::primitives::Address::with_last_byte(0x51)],
            1,
            operator,
        )
        .unwrap();
        Store::new(state.join("quick-setup"))
            .put(&Receipt {
                state: QuickSetupState::CollectInputs,
                chain: "hyperevm".into(),
                predicted: None,
                actual: None,
                detail: Default::default(),
                expected_owners: None,
                inputs: Some(QuickSetupInputs {
                    signers: seed.owners.clone(),
                    threshold: seed.threshold,
                    tier: None,
                    preset: Some("cautious".into()),
                    balance_anchor: Some("10000".into()),
                    allow_debt: Some(false),
                }),
            })
            .unwrap();
        let b = &scope.pending["hyperevm-safe"];
        crate::onboard::setup_approval::record_predicted_approved(
            &state,
            b.chain_id,
            b.safe,
            &seed,
            &[0x60u8; 64],
        )
        .unwrap();
        let skip = |st: Option<(&std::path::Path, alloy::primitives::Address)>| {
            crate::onboard::add_chain::may_skip_mandate_in(
                Some(&activated(v.clone())),
                "hyperevm-safe",
                st,
            )
        };
        assert_eq!(
            skip(Some((&state, operator))),
            crate::onboard::add_chain::MandateSkip::Covered
        );
        assert!(matches!(
            skip(None),
            crate::onboard::add_chain::MandateSkip::Required(_)
        ));
        assert!(matches!(
            skip(Some((
                &state,
                alloy::primitives::Address::with_last_byte(0x98)
            ))),
            crate::onboard::add_chain::MandateSkip::Required(_)
        ));
        assert!(!crate::policy::g1_runtime::names_safe(&v, "hyperevm-safe"));
        assert!(
            crate::policy::g1_runtime::project_for_action(&v, "base", "alpha")
                .g1_overlay_scope_error
                .is_none()
        );
    }

    fn activated(mut m: GlobalMandate) -> GlobalMandate {
        m.mandate.activated_at = Some("2026-11-18T00:00:00Z".into());
        m
    }

    /// Present at exactly the signed identity: governed like any Safe.
    #[test]
    fn present_and_matching_it_is_governed() {
        let s = settings(&hyperevm_safe(PREDICTED, "hyperevm-safe"));
        validate_settings(&doc(), &s).unwrap();
        let v = view(&doc(), &s);
        assert_eq!(v.mandate.safes, ["alpha", "hyperevm-safe"]);
        assert!(v.overlay_scope.as_ref().unwrap().pending.is_empty());
        validate_settings(&v, &s).unwrap();
        assert!(crate::policy::g1_runtime::names_safe(&v, "hyperevm-safe"));
    }

    /// Present at another address: refusal on increases, fleet-wide.
    #[test]
    fn present_at_another_identity_refuses_increases() {
        let s = settings(&hyperevm_safe(OTHER, "hyperevm-safe"));
        assert!(
            validate_settings(&doc(), &s)
                .unwrap_err()
                .contains("differ")
        );
        let v = view(&doc(), &s);
        assert!(validate_settings(&v, &s).is_err());
        assert!(
            crate::policy::g1_runtime::project_for_action(&v, "base", "alpha")
                .g1_overlay_scope_error
                .is_none(),
            "the projection alone has no settings; the pipeline adds the error"
        );
    }

    /// Configured under another name at the signed identity: matched by
    /// identity, never by name. The raw document refuses (ambiguous), the
    /// canonical view reads it as the configured key.
    #[test]
    fn a_renamed_key_is_matched_by_identity() {
        let s = settings(&hyperevm_safe(PREDICTED, "hyper-main"));
        assert!(validate_settings(&doc(), &s).is_err());
        let v = view(&doc(), &s);
        assert_eq!(v.mandate.safes, ["alpha", "hyper-main"]);
        assert!(v.overlay_scope.as_ref().unwrap().safes["hyper-main"].predicted);
        validate_settings(&v, &s).unwrap();
        assert!(crate::policy::g1_runtime::names_safe(&v, "hyper-main"));
        // Another name at ANOTHER identity: not matched, set aside; that
        // configured Safe isn't covered (its setup makes the fleet Mixed).
        let s = settings(&hyperevm_safe(OTHER, "hyper-main"));
        let v = view(&doc(), &s);
        assert!(!crate::policy::g1_runtime::names_safe(&v, "hyper-main"));
    }

    /// A v1 document reads unchanged.
    #[test]
    fn a_v1_document_is_unchanged() {
        let s = settings(&hyperevm_safe(PREDICTED, "hyperevm-safe"));
        let mut d = doc();
        d.overlay_scope = Some(
            OverlayScope::from_settings(&["alpha".into(), "hyperevm-safe".into()], &s).unwrap(),
        );
        validate_settings(&d, &s).unwrap();
        assert_eq!(view(&d, &s), d);
        let mut s2 = s.clone();
        s2.machines.get_mut("hyperevm-safe").unwrap().safe = OTHER.parse().unwrap();
        assert!(validate_settings(&d, &s2).is_err());
        s2.machines.remove("hyperevm-safe");
        assert!(validate_settings(&d, &s2).unwrap_err().contains("missing"));
    }

    #[test]
    fn with_predicted_refuses_a_name_twice_or_a_zero_address() {
        let s = settings(&hyperevm_safe(PREDICTED, "hyperevm-safe"));
        let base = OverlayScope::from_settings(&["hyperevm-safe".into()], &s).unwrap();
        assert!(
            base.clone()
                .with_predicted([("hyperevm-safe".to_string(), predicted_binding())])
                .is_err()
        );
        let mut zero = predicted_binding();
        zero.safe = Address::ZERO;
        assert!(base.with_predicted([("x".to_string(), zero)]).is_err());
    }
}
