//! The integrations-ref alignment republish (basic-ops-subscribe 0.2.7 → 0.2.8,
//! erc20-transfers 0.1.2 → 0.1.3, `makina-test-integrations` 3fccfefa → e0fd2f47)
//! leaves an existing Safe's instruction root unchanged.
//!
//! The manifests are the published, curator-signed bytes
//! (`tests/fixtures/ref-align/SOURCE.md`). The root test composes through
//! Orbit's own path: the composition preflight picks one revision per source,
//! each source is staged with `ensure_integrations_for` (a fetch of the public
//! repo at the pinned sha), the trees are unioned as `union_integrations_for`
//! does, and the caliber is rendered and run through the pinned transpiler.
//!
//! The root test fetches `MakinaHQ/makina-integrations` and
//! `MakinaHQ/makina-test-integrations`, so it is opt-in:
//!   cargo test --test ref_align_root -- --ignored --nocapture

use alloy::primitives::Address;
use orbit_mcp::{
    compose::{self, CaliberDoc, CaliberPosition, SubscriberIdentity},
    erc20_allowlist::{self, Erc20AllowlistEntry},
    held_addresses::HeldAddresses,
    packages::{self, PackageManifest},
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const TEST_SOURCE: &str = "MakinaHQ/makina-test-integrations";
const OLD_SHA: &str = "3fccfefa7c8ea5fd028917536837c19777ecf874";
const NEW_SHA: &str = "e0fd2f4721e13a22c2a393c6767d4ecec3c46549";
const BASE: u64 = 8453;

const BASIC_OPS_OLD: &str =
    include_str!("fixtures/ref-align/basic-ops-subscribe-0.2.7.manifest.json");
const BASIC_OPS_NEW: &str =
    include_str!("fixtures/ref-align/basic-ops-subscribe-0.2.8.manifest.json");
const TRANSFERS_OLD: &str = include_str!("fixtures/ref-align/erc20-transfers-0.1.2.manifest.json");
const TRANSFERS_NEW: &str = include_str!("fixtures/ref-align/erc20-transfers-0.1.3.manifest.json");
const GAS_TOP_UP: &str = include_str!("fixtures/ref-align/gas-top-up-0.1.6.manifest.json");

/// Repo placeholders: the test Safe, a module, and a transfer recipient.
const SAFE: &str = "0x5aFE00000000000000000000000000000000A001";
const USDC_BASE: &str = "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913";

/// A signed manifest, verified against the SHIPPED curator pin (never re-signed).
fn signed(raw: &str) -> PackageManifest {
    let manifest = packages::verify_manifest(&serde_json::from_str(raw).unwrap()).unwrap();
    let pin = packages::catalog::BUILTIN_CURATOR_PINS
        .iter()
        .find(|(id, _)| *id == manifest.curator.id)
        .unwrap()
        .1;
    assert_eq!(format!("{:?}", manifest.curator.pubkey), pin);
    manifest
}

fn sources(manifests: &[&PackageManifest]) -> Result<BTreeMap<String, String>, String> {
    packages::composition_sources(
        manifests.iter().copied(),
        &compose::default_source(),
        compose::REVIEWED_INTEGRATIONS_REF,
    )
}

/// The republish changed the version, the integrations ref and therefore the
/// signature, and nothing else.
#[test]
fn the_republish_changes_only_version_and_integrations_ref() {
    for (old, new) in [
        (BASIC_OPS_OLD, BASIC_OPS_NEW),
        (TRANSFERS_OLD, TRANSFERS_NEW),
    ] {
        let strip = |raw: &str| {
            let mut v: serde_json::Value = serde_json::from_str(raw).unwrap();
            let o = v.as_object_mut().unwrap();
            o.remove("version");
            o.remove("verification");
            v["metadata"]
                .as_object_mut()
                .unwrap()
                .remove("integrations_ref");
            v
        };
        assert_eq!(strip(old), strip(new));
        let (old, new) = (signed(old), signed(new));
        assert_eq!(
            old.metadata.integrations_ref.as_deref(),
            Some(format!("{TEST_SOURCE}@{OLD_SHA}").as_str())
        );
        assert_eq!(
            new.metadata.integrations_ref.as_deref(),
            Some(format!("{TEST_SOURCE}@{NEW_SHA}").as_str())
        );
    }
}

/// The composition preflight: each aligned set composes, and any mix of the two
/// revisions of `makina-test-integrations` is a REF MISMATCH. Gas Top Up 0.1.6
/// (already at e0fd2f47) composes only beside the new pair.
#[test]
fn the_preflight_takes_one_revision_per_source() {
    let (bo_old, bo_new) = (signed(BASIC_OPS_OLD), signed(BASIC_OPS_NEW));
    let (tr_old, tr_new) = (signed(TRANSFERS_OLD), signed(TRANSFERS_NEW));
    let gas = signed(GAS_TOP_UP);

    assert_eq!(sources(&[&bo_old, &tr_old]).unwrap()[TEST_SOURCE], OLD_SHA);
    assert_eq!(sources(&[&bo_new, &tr_new]).unwrap()[TEST_SOURCE], NEW_SHA);
    assert_eq!(
        sources(&[&bo_new, &tr_new, &gas]).unwrap()[TEST_SOURCE],
        NEW_SHA
    );
    for mixed in [
        vec![&bo_new, &tr_old],
        vec![&bo_old, &tr_new],
        vec![&bo_old, &tr_old, &gas],
    ] {
        let e = sources(&mixed).unwrap_err();
        assert!(
            e.contains("REF MISMATCH") && e.contains("conflicts with"),
            "{e}"
        );
        assert!(e.contains(OLD_SHA) && e.contains(NEW_SHA), "{e}");
    }
}

/// Stage every source the preflight pinned, production first, and union them,
/// as `Service::union_integrations_for` does.
fn stage(state: &Path, pins: &BTreeMap<String, String>) -> tempfile::TempDir {
    let default = compose::default_source();
    let mut staged: Vec<(PathBuf, String)> = vec![(
        compose::transpile::ensure_integrations_for(state, &default, &pins[&default]).unwrap(),
        default.clone(),
    )];
    for (source, sha) in pins {
        if *source != default {
            staged.push((
                compose::transpile::ensure_integrations_for(state, source, sha).unwrap(),
                source.clone(),
            ));
        }
    }
    let work = tempfile::tempdir().unwrap();
    compose::transpile::merge_instruction_union(work.path(), &staged).unwrap();
    work
}

fn package_positions(manifest: &PackageManifest) -> Vec<CaliberPosition> {
    manifest.chains[&BASE.to_string()]
        .positions
        .iter()
        .map(|p| compose::package_leaf(&manifest.package_id, p))
        .collect()
}

/// The Token Transfers leaves for one confirmed (token, recipient), through the
/// composer compose_root uses for the `erc20_allowlist_v1` template.
fn transfer_positions(union: &str) -> Vec<CaliberPosition> {
    let state = tempfile::tempdir().unwrap();
    let safe: Address = SAFE.parse().unwrap();
    let draft = erc20_allowlist::save_scoped(
        state.path(),
        "base",
        vec![Erc20AllowlistEntry {
            token_address: USDC_BASE.into(),
            recipient: Address::repeat_byte(0x42).to_checksum(None),
        }],
        Some(safe),
    )
    .unwrap();
    erc20_allowlist::compose_positions(
        &draft,
        "base",
        "demo",
        safe,
        Address::with_last_byte(2),
        union,
        &HeldAddresses::default(),
    )
    .unwrap()
}

/// Compose the selected packages from the staged union; returns the root and
/// every leaf hash by qualified action name.
async fn compose_root(
    state: &Path,
    manifests: &[&PackageManifest],
) -> (String, BTreeMap<String, String>) {
    let pins = sources(manifests).unwrap();
    let union = stage(state, &pins);
    let union = union.path().to_str().unwrap().to_owned();
    let mut add = Vec::new();
    for m in manifests {
        if m.metadata.permission_template.is_some() && m.package_id == "dialectic/erc20-transfers" {
            add.extend(transfer_positions(&union));
        } else {
            add.extend(package_positions(m));
        }
    }
    let empty = CaliberDoc {
        chain_id: BASE,
        caliber_address: SAFE.into(),
        positions: vec![],
        package_config: BTreeMap::new(),
    };
    let (doc, _) = compose::merge(&empty, add, &BTreeSet::new(), false).unwrap();
    let yaml = compose::render_caliber_yaml(&doc, &union, &SubscriberIdentity::for_package_audit())
        .unwrap();
    let work = tempfile::tempdir().unwrap();
    let (lib, _) = compose::transpile::transpile(&union, &yaml, work.path())
        .await
        .expect("pinned transpiler");
    let leaves = lib
        .iter()
        .map(|a| (a.qualified_name.clone(), format!("{:?}", a.leaf_hash)))
        .collect();
    (format!("{:?}", lib.root()), leaves)
}

/// (b) The old pair at 3fccfefa and the new pair at e0fd2f47 compose to the
/// byte-identical root, so an existing Safe has nothing new to sign. With Gas
/// Top Up 0.1.6 beside the new pair, the pair's leaves are unchanged.
#[tokio::test]
#[ignore = "network: stages the public MakinaHQ integrations repos at pinned shas"]
async fn the_aligned_pair_composes_the_same_root() {
    let state = tempfile::tempdir().unwrap();
    let (bo_old, bo_new) = (signed(BASIC_OPS_OLD), signed(BASIC_OPS_NEW));
    let (tr_old, tr_new) = (signed(TRANSFERS_OLD), signed(TRANSFERS_NEW));
    let gas = signed(GAS_TOP_UP);

    let (old_root, old_actions) = compose_root(state.path(), &[&bo_old, &tr_old]).await;
    let (new_root, new_actions) = compose_root(state.path(), &[&bo_new, &tr_new]).await;
    let (gas_root, gas_actions) = compose_root(state.path(), &[&bo_new, &tr_new, &gas]).await;
    println!("old pair @ {OLD_SHA}: root {old_root}");
    println!("new pair @ {NEW_SHA}: root {new_root}");
    println!("new pair + Gas Top Up 0.1.6 @ {NEW_SHA}: root {gas_root}");

    println!("pair leaves: {old_actions:#?}");
    assert!(!old_actions.is_empty());
    assert_eq!(old_root, new_root, "the republish must not change the root");
    assert_eq!(old_actions, new_actions);
    assert_ne!(gas_root, new_root, "Gas Top Up adds its own leaves");
    for (action, leaf) in &new_actions {
        assert_eq!(
            gas_actions.get(action),
            Some(leaf),
            "{action} is unchanged beside Gas Top Up"
        );
    }
}
