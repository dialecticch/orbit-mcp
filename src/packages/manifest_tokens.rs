//! The tokens a package's signed manifest names, as one flat list
//! per network. Derived from the manifest only, with no protocol knowledge:
//! - each position's curator-declared `positionTokens` are tokens that
//!   position uses;
//! - a `prices` feed's declared `tokens` and each bridge's declared input
//!   `token` are tokens no position uses (`used_by_positions` empty).
//!
//! Only fields the manifest declares AS tokens count. Template `vars` and
//! `config` addresses (pools, routers, vaults, helpers) are never listed and
//! never guessed at: a position that declares no tokens adds nothing.
//! The symbol comes from Orbit's token store and is `null` when Orbit has not
//! seen the token yet; it is never guessed.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use super::PackageManifest;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PackageToken {
    pub chain_id: u64,
    /// Lower-case 0x address from the signed manifest.
    pub address: String,
    pub symbol: Option<String>,
    /// Manifest `positionId`s that use this token.
    pub used_by_positions: Vec<String>,
}

/// A 20-byte hex address, lower-cased; never the zero address.
fn address(value: &str) -> Option<String> {
    let hex = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))?;
    if hex.len() != 40 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    if hex.bytes().all(|b| b == b'0') {
        return None;
    }
    Some(format!("0x{}", hex.to_ascii_lowercase()))
}

/// A chain section key: a decimal chain id, or a chain name Orbit knows.
fn chain_id(key: &str) -> Option<u64> {
    key.parse::<u64>()
        .ok()
        .or_else(|| crate::chain::chain_id_for(key))
}

/// Every token the manifest names, sorted by (chain_id, address).
/// `symbol(chain_id, address)` reads Orbit's token store.
pub fn tokens(
    manifest: &PackageManifest,
    symbol: impl Fn(u64, &str) -> Option<String>,
) -> Vec<PackageToken> {
    let mut found: BTreeMap<(u64, String), BTreeSet<String>> = BTreeMap::new();
    for (key, section) in &manifest.chains {
        let Some(chain) = chain_id(key) else {
            continue;
        };
        for p in &section.positions {
            for token in p.position_tokens.iter().filter_map(|t| address(t)) {
                found
                    .entry((chain, token))
                    .or_default()
                    .insert(p.position_id.clone());
            }
        }
        if let Some(feed) = &section.feed {
            for token in feed.tokens.iter().filter_map(|t| address(t)) {
                found.entry((chain, token)).or_default();
            }
        }
    }
    // The package as published: this list names no Safe.
    for bridge in crate::bridges::selection::select(
        manifest,
        &crate::bridges::selection::BridgeScope::Published,
    )
    .bridges
    {
        if let Some(token) = bridge.token.as_deref().and_then(address) {
            found.entry((bridge.from_chain, token)).or_default();
        }
    }
    found
        .into_iter()
        .map(|((chain_id, address), positions)| PackageToken {
            symbol: symbol(chain_id, &address),
            chain_id,
            address,
            used_by_positions: positions.into_iter().collect(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packages::test_support::*;

    #[test]
    fn manifest_tokens_are_only_the_declared_ones() {
        let mut v = demo_manifest("dialectic/made-up", None);
        let chain = v["chains"]
            .as_object()
            .unwrap()
            .keys()
            .next()
            .unwrap()
            .clone();
        let usdc = "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48";
        let share = "0x00000000000000000000000000000000000000aa";
        let pool = "0x00000000000000000000000000000000000000dd";
        v["chains"][&chain]["positions"] = serde_json::json!([
            {"instructionKey":"k","positionId":"11","vars":{"label":"one","asset":usdc,"pool":pool,"market":format!("0x{}", "ab".repeat(32))},"positionTokens":[share, usdc]},
            {"instructionKey":"k","positionId":"12","vars":{"asset":usdc.to_lowercase(),"router":pool},"positionTokens":[usdc]},
            {"instructionKey":"k","positionId":"13","vars":{"asset":usdc,"pool":pool}}
        ]);
        v["chains"][&chain]["config"] =
            serde_json::json!({"helper":"0x00000000000000000000000000000000000000cc"});
        v["bridges"] = serde_json::json!([
            {"bridgeId":1,"from_chain":8453,"to_chain":1,"token":"0x00000000000000000000000000000000000000bb"}
        ]);
        sign_manifest(&mut v, VECTORS_KEY);
        let m: PackageManifest = serde_json::from_value(v).unwrap();
        let id = chain_id(&chain).unwrap();
        let out = tokens(&m, |c, a| {
            (c == id && a == share).then(|| "vSHARE".to_string())
        });
        let rows: Vec<_> = out
            .iter()
            .map(|t| {
                (
                    t.chain_id,
                    t.address.as_str(),
                    t.symbol.as_deref(),
                    t.used_by_positions.clone(),
                )
            })
            .collect();
        assert!(rows.contains(&(
            id,
            "0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48",
            None,
            vec!["11".to_string(), "12".to_string()]
        )));
        assert!(rows.contains(&(id, share, Some("vSHARE"), vec!["11".to_string()])));
        assert!(rows.contains(&(
            8453,
            "0x00000000000000000000000000000000000000bb",
            None,
            vec![]
        )));
        // Pools, routers, ids and helpers in vars or config are never tokens,
        // and position 13 (no declared tokens) adds nothing.
        assert_eq!(out.len(), 3, "{rows:?}");
        assert!(
            out.iter()
                .all(|t| !t.used_by_positions.contains(&"13".to_string()))
        );
        let json = serde_json::to_value(&out[0]).unwrap();
        assert!(json.get("symbol").is_some(), "symbol is always present");
    }
}
