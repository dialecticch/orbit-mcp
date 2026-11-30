//! Proposal-time feed context, never an execution permission or live lookup.
//! Only explicit feed token declarations and selected position tokens enter
//! this snapshot. Runtime price dependencies do not imply tradable tokens.

use std::collections::BTreeSet;

use alloy::primitives::{Address, B256};
use serde::{Deserialize, Serialize};

use crate::packages::registry::InstalledPackage;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeedReview {
    pub machines: Vec<MachineFeedReview>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineFeedReview {
    pub safe: String,
    pub chain_id: u64,
    pub tokens: Vec<String>,
    pub excluded_position_ids: Vec<String>,
    pub sources: Vec<FeedSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeedSource {
    pub package_id: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_hash: Option<String>,
    pub tokens: Vec<String>,
    pub status: String,
}

/// Stored alongside the proposal, never within its signed policy document.
/// The hash prevents accidentally displaying another proposal's context; it
/// does not make this metadata signed or grant execution authority.
pub fn for_proposal(proposal: &crate::indexer::MandateProposal) -> Option<FeedReview> {
    let record: serde_json::Value = serde_json::from_str(&proposal.diff_json).ok()?;
    let review = record.get("feed_review")?;
    let expected = format!(
        "{:?}",
        crate::owner::activation::mandate_hash(&proposal.mandate_toml)
    );
    if review.get("mandate_keccak")?.as_str()? != expected {
        return None;
    }
    serde_json::from_value(review.get("context")?.clone()).ok()
}

/// `selected` is the explicit setup plan when present; otherwise installation
/// itself records selection. `root_positions` narrows already-rooted safes to
/// their retained positions. A new unrooted setup has no such restriction.
pub fn for_machine(
    safe: &str,
    chain_id: u64,
    installed: &[InstalledPackage],
    selected: Option<&[String]>,
    excluded: &BTreeSet<String>,
    root_positions: Option<&BTreeSet<String>>,
) -> MachineFeedReview {
    let mut sources = Vec::new();
    let mut tokens = BTreeSet::new();
    for package in installed {
        if selected.is_some_and(|ids| !ids.contains(&package.package_id)) {
            continue;
        }
        let Some(section) = package.manifest.chain_section(chain_id) else {
            continue;
        };
        let Some(feed) = &section.feed else {
            continue;
        };
        let mut source = FeedSource {
            package_id: package.package_id.clone(),
            version: package.version.clone(),
            manifest_hash: package.content_hash.clone(),
            tokens: Vec::new(),
            status: "recorded".into(),
        };
        if !package
            .content_hash
            .as_deref()
            .is_some_and(|hash| hash.parse::<B256>().is_ok())
        {
            source.status = "manifest_hash_unavailable".into();
        } else {
            let declared: Vec<&str> = match feed.kind.as_str() {
                "prices" => feed.tokens.iter().map(String::as_str).collect(),
                "full" => section
                    .positions
                    .iter()
                    .filter(|p| !excluded.contains(&p.position_id))
                    .filter(|p| root_positions.is_none_or(|ids| ids.contains(&p.position_id)))
                    .flat_map(|p| p.position_tokens.iter().map(String::as_str))
                    .collect(),
                _ => Vec::new(),
            };
            let addresses: Result<BTreeSet<Address>, _> = declared
                .iter()
                .map(|token| token.parse::<Address>())
                .collect();
            match addresses {
                Ok(addresses) if !addresses.contains(&Address::ZERO) => {
                    source.tokens = addresses.into_iter().map(|a| a.to_checksum(None)).collect();
                    if source.tokens.is_empty() {
                        source.status = "no_declared_tokens".into();
                    }
                    tokens.extend(source.tokens.iter().cloned());
                }
                _ => source.status = "invalid_token_declaration".into(),
            }
        }
        sources.push(source);
    }
    sources.sort_by(|a, b| {
        a.package_id
            .cmp(&b.package_id)
            .then(a.version.cmp(&b.version))
    });
    MachineFeedReview {
        safe: safe.into(),
        chain_id,
        tokens: tokens.into_iter().collect(),
        excluded_position_ids: excluded.iter().cloned().collect(),
        sources,
        unavailable: None,
    }
}

pub fn unavailable(safe: &str, chain_id: u64) -> MachineFeedReview {
    MachineFeedReview {
        safe: safe.into(),
        chain_id,
        tokens: Vec::new(),
        sources: Vec::new(),
        excluded_position_ids: Vec::new(),
        unavailable: Some(
            "Selected feed context could not be read. Check the saved package selection.".into(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package(id: &str, kind: &str, chain: u64, tokens: &[&str]) -> InstalledPackage {
        let mut manifest: serde_json::Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/hyperliquid-markets/prototype.json"
        ))
        .unwrap();
        manifest["chains"] = serde_json::json!({chain.to_string(): {
            "positions": [{"instructionKey":"test", "positionId":"1", "positionTokens":tokens}],
            "feed":{"kind":kind,"endpoint":"https://example.invalid/feed", "signer_pubkey":"0x0000000000000000000000000000000000000001", "tokens":tokens},
            "runtime_requirements": []
        }});
        InstalledPackage {
            package_id: id.into(),
            version: "1.0.0".into(),
            installed_at_unix: 0,
            api_key: None,
            manifest: serde_json::from_value(manifest).unwrap(),
            content_hash: Some(format!("0x{}", "11".repeat(32))),
            signed_manifest: None,
        }
    }

    const A: &str = "0x0000000000000000000000000000000000000011";
    const B: &str = "0x0000000000000000000000000000000000000022";

    #[test]
    fn explicit_packages_chain_and_addresses_bound_the_review() {
        let packages = vec![
            package("test/a", "prices", 8453, &[A, A]),
            package("test/b", "prices", 8453, &[A, B]),
            package("test/unselected", "prices", 8453, &[B]),
            package("test/other-chain", "prices", 1, &[B]),
        ];
        let selected = vec!["test/a".into(), "test/b".into(), "test/other-chain".into()];
        let review = for_machine(
            "safe",
            8453,
            &packages,
            Some(&selected),
            &BTreeSet::new(),
            None,
        );
        assert_eq!(review.tokens, vec![A, B]);
        assert_eq!(review.sources.len(), 2);
        assert_eq!(review.sources[0].tokens, vec![A]);
        let mainnet = for_machine(
            "safe",
            1,
            &packages,
            Some(&selected),
            &BTreeSet::new(),
            None,
        );
        assert_eq!(mainnet.tokens, vec![B]);
        assert_eq!(mainnet.chain_id, 1);
    }

    #[test]
    fn exclusions_and_retained_root_positions_narrow_full_feeds() {
        let packages = vec![package("test/full", "full", 8453, &[A])];
        let excluded = BTreeSet::from(["1".into()]);
        assert!(
            for_machine("safe", 8453, &packages, None, &excluded, None)
                .tokens
                .is_empty()
        );
        assert!(
            for_machine(
                "safe",
                8453,
                &packages,
                None,
                &BTreeSet::new(),
                Some(&BTreeSet::new())
            )
            .tokens
            .is_empty()
        );
        assert_eq!(
            for_machine(
                "safe",
                8453,
                &packages,
                None,
                &BTreeSet::new(),
                Some(&excluded)
            )
            .tokens,
            vec![A]
        );
    }

    #[test]
    fn missing_provenance_or_tokens_never_invents_scope() {
        let mut p = package("test/a", "prices", 8453, &[A]);
        p.content_hash = None;
        let review = for_machine("safe", 8453, &[p], None, &BTreeSet::new(), None);
        assert!(review.tokens.is_empty());
        assert_eq!(review.sources[0].status, "manifest_hash_unavailable");
        let review = for_machine(
            "safe",
            8453,
            &[package("test/a", "prices", 8453, &[])],
            None,
            &BTreeSet::new(),
            None,
        );
        assert!(review.tokens.is_empty());
        assert_eq!(review.sources[0].status, "no_declared_tokens");
    }
}
