//! A catalog version whose only change is its wording is not offered as an update.

use super::update_available;
use crate::packages::{
    PackageManifest,
    registry::InstalledPackage,
    test_support::{VECTORS_KEY, demo_manifest, sign_manifest},
};

fn manifest(edit: impl FnOnce(&mut serde_json::Value)) -> PackageManifest {
    let mut v = demo_manifest("test/texts", None);
    v["verification"]["manifest_sig"] = serde_json::json!("");
    edit(&mut v);
    serde_json::from_value(v).unwrap()
}

fn installed(m: PackageManifest) -> InstalledPackage {
    InstalledPackage {
        package_id: m.package_id.clone(),
        version: m.version.clone(),
        installed_at_unix: 1_753_000_000,
        api_key: None,
        manifest: m,
        content_hash: None,
        signed_manifest: None,
    }
}

#[test]
fn a_newer_version_that_only_rewords_is_not_an_update() {
    let have = installed(manifest(|_| {}));
    let next = manifest(|v| {
        v["version"] = "1.0.1".into();
        v["metadata"]["name"] = "Renamed".into();
        v["metadata"]["description"] = "New words.".into();
        v["metadata"]["owner_summary"] = "One plain sentence.".into();
    });
    assert!(!update_available(&next, &have));
    assert_eq!(
        next.metadata.owner_summary.as_deref(),
        Some("One plain sentence.")
    );
}

#[test]
fn a_newer_version_that_changes_directions_is_an_update() {
    let have = installed(manifest(|_| {}));
    let next = manifest(|v| {
        v["version"] = "1.0.1".into();
        v["directions"] = serde_json::json!({ "deposit": "Deposit first." });
    });
    assert!(update_available(&next, &have));
}

#[test]
fn a_newer_version_that_changes_other_metadata_is_an_update() {
    let have = installed(manifest(|_| {}));
    let next = manifest(|v| {
        v["version"] = "1.0.1".into();
        v["metadata"]["risk_profile"] = "aggressive".into();
    });
    assert!(update_available(&next, &have));
}

#[test]
fn a_release_is_newer_than_its_own_pre_releases() {
    use super::version_newer;
    for (newer, older) in [
        ("0.4.0", "0.4.0-rc.1"),
        ("0.4.0-rc.10", "0.4.0-rc.2"),
        ("0.4.0-rc.1", "0.3.9"),
        ("0.10.0", "0.9.0"),
    ] {
        assert!(version_newer(newer, older), "{newer} over {older}");
        assert!(!version_newer(older, newer), "{older} over {newer}");
    }
    assert!(!version_newer("0.4.0", "0.4.0"));
}

#[test]
fn the_same_or_an_older_version_is_never_an_update() {
    let have = installed(manifest(|v| v["version"] = "1.0.1".into()));
    let older = manifest(|v| v["metadata"]["risk_profile"] = "aggressive".into());
    assert!(!update_available(&older, &have));
    assert!(!update_available(&have.manifest.clone(), &have));
}

#[test]
fn separately_signed_versions_that_only_reword_are_not_an_update() {
    let signed = |edit: &dyn Fn(&mut serde_json::Value)| {
        let mut v = demo_manifest("test/texts", None);
        edit(&mut v);
        sign_manifest(&mut v, VECTORS_KEY);
        serde_json::from_value::<PackageManifest>(v).unwrap()
    };
    let have = installed(signed(&|_| {}));
    let next = signed(&|v| {
        v["version"] = "1.0.1".into();
        v["metadata"]["description"] = "New words.".into();
    });
    assert_ne!(
        serde_json::to_value(&have.manifest).unwrap()["verification"],
        serde_json::to_value(&next).unwrap()["verification"]
    );
    assert!(!update_available(&next, &have));
}
