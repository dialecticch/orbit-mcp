use orbit_mcp::{compose, packages};
use std::collections::{BTreeMap, BTreeSet};

#[test]
fn published_borrow_yield_permissions_and_provenance_are_order_independent() {
    let manifests: Vec<_> = [
        include_str!("fixtures/rc18-real-packages/borrow-0.11.7.json"),
        include_str!("fixtures/rc18-real-packages/btc-yield-0.10.1.json"),
        include_str!("fixtures/rc18-real-packages/usd-yield-0.12.1.json"),
    ]
    .into_iter()
    .map(|raw| {
        let manifest = packages::verify_manifest(&serde_json::from_str(raw).unwrap()).unwrap();
        let pin = packages::catalog::BUILTIN_CURATOR_PINS
            .iter()
            .find(|(id, _)| *id == manifest.curator.id)
            .unwrap()
            .1;
        assert_eq!(format!("{:?}", manifest.curator.pubkey), pin);
        manifest
    })
    .collect();
    for (chain, shared_counts) in [(1_u64, [2, 3]), (8453, [1, 1])] {
        let empty = compose::CaliberDoc {
            chain_id: chain,
            caliber_address: "0x0000000000000000000000000000000000000001".into(),
            positions: vec![],
            package_config: BTreeMap::new(),
        };
        let positions = |manifest: &packages::PackageManifest| {
            manifest.chains[&chain.to_string()]
                .positions
                .iter()
                .map(|p| compose::CaliberPosition {
                    position_id: p.position_id.clone(),
                    group_id: p.group_id.clone().unwrap_or_else(|| "0".into()),
                    description: p.position_id.clone(),
                    instruction_key: p.instruction_key.clone(),
                    vars: p
                        .vars
                        .iter()
                        .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned()))
                        .collect(),
                    position_tokens: p.position_tokens.clone(),
                    tags: p.tags.clone(),
                    source: format!("package:{}", manifest.package_id),
                    also_from: Vec::new(),
                })
                .collect::<Vec<_>>()
        };
        for (yield_manifest, expected_shared) in manifests[1..].iter().zip(shared_counts) {
            let mut canonical = None;
            for pair in [
                [&manifests[0], yield_manifest],
                [yield_manifest, &manifests[0]],
            ] {
                let add = pair.into_iter().flat_map(positions).collect();
                let (merged, summary) =
                    compose::merge(&empty, add, &BTreeSet::new(), false).unwrap();
                assert_eq!(summary.shared_sources.len(), expected_shared);
                let expected = vec![
                    "package:dialectic/borrow".to_owned(),
                    format!("package:{}", yield_manifest.package_id),
                ];
                assert!(
                    summary
                        .shared_sources
                        .values()
                        .all(|sources| *sources == expected)
                );
                let value = serde_json::to_value(&merged).unwrap();
                if let Some(previous) = canonical.replace(value.clone()) {
                    assert_eq!(previous, value);
                }
                assert_eq!(
                    merged.positions.len(),
                    positions(pair[0]).len() + positions(pair[1]).len() - expected_shared
                );
                for remaining in pair {
                    let (alone, _) =
                        compose::merge(&empty, positions(remaining), &BTreeSet::new(), false)
                            .unwrap();
                    assert!(
                        alone
                            .positions
                            .iter()
                            .all(|p| p.source == format!("package:{}", remaining.package_id))
                    );
                    assert!(alone.positions.iter().all(|p| {
                        merged
                            .positions
                            .iter()
                            .any(|m| m.position_id == p.position_id)
                    }));
                }
            }
        }
    }
}

#[test]
fn signed_basic_ops_migration_preserves_chain_permissions() {
    let old: serde_json::Value = serde_json::from_str(include_str!(
        "fixtures/rc18-real-packages/basic-ops-subscribe-0.2.0.json"
    ))
    .unwrap();
    let new: serde_json::Value = serde_json::from_str(include_str!(
        "fixtures/rc18-real-packages/basic-ops-subscribe-0.2.1.json"
    ))
    .unwrap();
    for raw in [&old, &new] {
        let manifest = packages::verify_manifest(raw).unwrap();
        let pin = packages::catalog::BUILTIN_CURATOR_PINS
            .iter()
            .find(|(id, _)| *id == manifest.curator.id)
            .unwrap()
            .1;
        assert_eq!(format!("{:?}", manifest.curator.pubkey), pin);
    }
    assert_eq!(old["chains"], new["chains"]);
    assert_eq!(new["version"], "0.2.1");
    assert_eq!(
        new["metadata"]["integrations_ref"],
        "MakinaHQ/makina-test-integrations@ca1d38356b1ea6e8cd964315244e08b207cf54d7"
    );
}

/// The shipped packages never declare two different tolerances for one price
/// source on one chain, so the refusal cannot block any current install.
#[test]
fn shipped_packages_agree_on_every_shared_price_source() {
    use makinax::ext::OwnerCall;
    let manifests: Vec<packages::PackageManifest> = [
        include_str!("fixtures/signed-manifests/dialectic-starter-kit.manifest.json"),
        include_str!("fixtures/signed-manifests/dialectic-borrow.manifest.json"),
        include_str!("fixtures/signed-manifests/dialectic-btc-yield.manifest.json"),
        include_str!("fixtures/signed-manifests/dialectic-eth-yield.manifest.json"),
        include_str!("fixtures/signed-manifests/dialectic-usd-yield.manifest.json"),
    ]
    .into_iter()
    .map(|raw| serde_json::from_str(raw).unwrap())
    .collect();
    let chains: BTreeSet<String> = manifests
        .iter()
        .flat_map(|m| m.chains.keys().cloned())
        .collect();
    let mut checked = 0;
    for chain in chains {
        let calls: Vec<OwnerCall> = manifests
            .iter()
            .filter_map(|m| m.chains.get(&chain))
            .flat_map(|section| section.runtime_requirements.iter())
            .filter_map(|r| r.set.as_ref())
            .filter(|set| set.fn_sig.starts_with("setFeedRoute("))
            .map(|set| OwnerCall {
                to: alloy::primitives::Address::ZERO,
                sig: set.fn_sig.clone(),
                args: set.args.clone(),
                summary: String::new(),
            })
            .collect();
        checked += calls.len();
        let conflicts = orbit_mcp::onboard::shared_aggregator_conflicts(&calls);
        assert!(conflicts.is_empty(), "chain {chain}: {conflicts:?}");
    }
    assert!(checked > 0, "the check must see the shipped price routes");
}
