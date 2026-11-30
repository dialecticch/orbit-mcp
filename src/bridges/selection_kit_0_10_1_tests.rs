//! Starter Kit 0.10.1, the published bytes (sha256 c0bbeacc…): the 0x2967 registry entry gains
//! the WETH Across lanes Ethereum <-> Base. They parse, are selected for a 0x2967 module only,
//! and compose into the owner's batch (the loss cap and the recipient) while Makina's own
//! `addRoute` stays Makina's.
use super::*;
use crate::packages::registry::InstalledPackage;
use crate::setup::{
    CheckStatus,
    requirements::{BridgeLane, Requirement, derive_bridge_recipients, derive_declared},
};
use std::collections::BTreeMap;

const KIT_0_10_1: &str =
    include_str!("../../tests/fixtures/dialectic-starter-kit-0.10.1.manifest.json");
const KIT_0_10_1_SHA256: &str = "c0bbeaccd6715352cff2c82f6682a7bfab3836e16e8342098ba9d272a261a630";
const NEW: &str = "0x2967ef24c780e22fd794c0f6dba91f4643fbb447";
const OLD: &str = "0xd91567af9d2792cb5760a73a7fc526c7c634876a";
const WETH_MAINNET: &str = "0xc02aaa39b223fe8d0a0e5c4f27ead9083c756cc2";
const WETH_BASE: &str = "0x4200000000000000000000000000000000000006";
/// The Across encoder the WETH lanes' `addRoute` targets.
const ACROSS_ENCODER: &str = "0x7cb4b323881c21fbc14da7b01c7119147f0c8a7f";

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

fn kit() -> InstalledPackage {
    use sha2::Digest as _;
    assert_eq!(
        hex::encode(sha2::Sha256::digest(KIT_0_10_1.as_bytes())),
        KIT_0_10_1_SHA256,
        "the fixture must be the published bytes, unchanged"
    );
    let v: serde_json::Value = serde_json::from_str(KIT_0_10_1).unwrap();
    let manifest = crate::packages::verify_manifest(&v).expect("0.10.1 verifies");
    InstalledPackage {
        package_id: manifest.package_id.clone(),
        version: manifest.version.clone(),
        installed_at_unix: 0,
        api_key: None,
        manifest,
        content_hash: None,
        signed_manifest: Some(KIT_0_10_1.to_string()),
    }
}

fn weth_lane(from: u64, to: u64) -> BridgeLane {
    BridgeLane {
        bridge_id: 1,
        from_chain: from,
        to_chain: to,
        token: Some(a(if from == 1 { WETH_MAINNET } else { WETH_BASE })),
    }
}

#[test]
fn the_published_0_10_1_parses_with_weth_across_lanes_in_the_0x2967_entry() {
    let pkg = kit();
    assert_eq!(pkg.manifest.version, "0.10.1");
    let entries = pkg.manifest.additional_registries.entries();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].registry, a(NEW));
    let s = select(&pkg.manifest, &BridgeScope::Module(a(NEW)));
    assert_eq!(s.origin, Origin::Registry(a(NEW)));
    // 0.10.0's six CCTP lanes plus the two WETH Across lanes.
    assert_eq!(s.bridges.len(), 8);
    let across: Vec<_> = s
        .bridges
        .iter()
        .filter(|b| b.bridge_id == 1)
        .map(|b| {
            (
                b.from_chain,
                b.to_chain,
                b.protocol.clone(),
                b.token.as_deref().map(a),
            )
        })
        .collect();
    assert_eq!(
        across,
        vec![
            (1, 8453, Some("across-v4".into()), Some(a(WETH_MAINNET))),
            (8453, 1, Some("across-v4".into()), Some(a(WETH_BASE))),
        ]
    );
    // A 0xd915 module keeps the top level, unchanged by 0.10.1.
    let top = select(&pkg.manifest, &BridgeScope::Module(a(OLD)));
    assert_eq!(top.origin, Origin::TopLevel);
    assert_eq!(top.bridges.len(), 8);
}

/// The WETH lane's declared requirements reach the owner's batch on both
/// chains: the loss cap at the curator's suggestion and the recipient on
/// the other side, in one batch; Makina's `addRoute` is never the owner's.
#[test]
fn the_0_10_1_weth_lane_composes_into_the_owners_batch() {
    let pkg = kit();
    let on_new = BridgeScope::Module(a(NEW));
    let settings = crate::setup::requirements::tests_support::demo_settings(false);
    for (chain, to) in [(1u64, 8453u64), (8453, 1)] {
        let mut reqs = derive_declared(chain, std::slice::from_ref(&pkg), None, &on_new);
        let lane = weth_lane(chain, to);
        let on_lane: Vec<&Requirement> = reqs
            .iter()
            .filter(|r| matches!(r, Requirement::Declared { lane: Some(l), .. } if *l == lane))
            .collect();
        let types: Vec<&str> = on_lane
            .iter()
            .map(|r| match r {
                Requirement::Declared { req, .. } => req.req_type.as_str(),
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(
            types,
            ["bridge_encoder", "encoder_route", "bridge_loss_cap"],
            "chain {chain}"
        );
        let route = on_lane
            .iter()
            .find_map(|r| match r {
                Requirement::Declared { req, .. } if req.req_type == "encoder_route" => Some(req),
                _ => None,
            })
            .unwrap();
        assert_eq!(route.who, "makina");
        assert_eq!(route.check.target, Some(a(ACROSS_ENCODER)));
        let caps = crate::packages::reconcile_loss_caps(&pkg.manifest, chain, &on_new);
        let across_cap = caps.iter().find(|c| c.bridge_id == 1).expect("Across cap");
        assert_eq!(across_cap.bps, 3, "the curator's suggestion, chain {chain}");

        let mut cfg = settings.machines["demo"].clone();
        cfg.chain = if chain == 1 { "mainnet" } else { "base" }.into();
        let recipients = derive_bridge_recipients(
            &cfg,
            &settings,
            std::slice::from_ref(&pkg),
            chain,
            &reqs,
            &on_new,
        );
        assert!(
            recipients.iter().any(|r| matches!(
                r,
                Requirement::BridgeRecipient { dest_chain_id, .. } if *dest_chain_id == to
            )),
            "chain {chain}: {recipients:?}"
        );
        reqs.extend(recipients);
        // Nothing is in place yet: the owner's batch for this chain.
        let pairs: Vec<_> = reqs
            .into_iter()
            .map(|r| (r, CheckStatus::Missing))
            .collect();
        let plan = crate::onboard::plan_calls(
            "demo",
            &cfg,
            Some(true),
            None,
            None,
            &pairs,
            &Default::default(),
            false,
            &caps,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &crate::chain::module_factory::CreationRoute::Free,
            &crate::onboard::setup_batch::ModulePrediction::NotRead,
        );
        assert!(plan.module_refusal.is_none(), "{:?}", plan.module_refusal);
        let sigs: Vec<(String, Vec<String>)> = plan
            .calls
            .iter()
            .map(|c| (c.sig.clone(), c.args.clone()))
            .collect();
        assert!(
            sigs.iter()
                .any(|(sig, args)| sig.starts_with("setMaxBridgeLossBps(")
                    && args.first().map(String::as_str) == Some("1")
                    && args.get(1).map(String::as_str) == Some("3")),
            "chain {chain}: {sigs:?}"
        );
        assert!(
            sigs.iter()
                .any(|(sig, args)| sig.starts_with("addRecipient(")
                    && args.first().map(String::as_str) == Some(&to.to_string())),
            "chain {chain}: {sigs:?}"
        );
        assert!(
            !sigs.iter().any(|(sig, _)| sig.starts_with("addRoute(")),
            "Makina's addRoute is never the owner's: {sigs:?}"
        );
        assert!(
            plan.dropped
                .iter()
                .any(|d| d.label.contains("encoder_route") || d.label.contains("addRoute")),
            "chain {chain}: Makina's route is coordination, not dropped silently: {:?}",
            plan.dropped
        );
    }
}
