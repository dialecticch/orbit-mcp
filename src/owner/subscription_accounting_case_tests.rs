//! An empty active subscription accounting is one of two cases. The
//! Safe's active permissions were composed from an older package version
//! (the next permissions update brings the installed one in), or the
//! installed package composes the same thing (only its publisher's update
//! helps).

use super::*;
use crate::compose::{CaliberDoc, CaliberPosition, StoredCaliber};

const SOURCE: &str = "makinalabs/makinax-integrations";

fn manifest(amount: &str) -> crate::packages::PackageManifest {
    let mut m = crate::packages::test_support::demo_manifest(BASIC_OPS, None);
    m["chains"]["8453"]["positions"] = serde_json::json!([{
        "instructionKey": "approve", "positionId": "1001", "groupId": "0",
        "vars": {"amount": amount, "label": "Subscription — basic"}
    }]);
    m["verification"]["manifest_sig"] = serde_json::json!("");
    serde_json::from_value(m).unwrap()
}

fn stored(integrations_ref: &str, amount: &str) -> StoredCaliber {
    StoredCaliber {
        produced_root: format!("0x{}", "a".repeat(64)),
        integrations_ref: integrations_ref.into(),
        doc: CaliberDoc {
            chain_id: 8453,
            caliber_address: format!("0x{}", "2".repeat(40)),
            positions: vec![CaliberPosition {
                position_id: "1001".into(),
                group_id: "0".into(),
                description: "Subscription — basic".into(),
                instruction_key: "approve".into(),
                vars: [("amount", amount), ("label", "Subscription — basic")]
                    .into_iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
                position_tokens: vec![],
                tags: vec![],
                source: "package:dialectic/basic-ops-subscribe".into(),
                also_from: vec![],
            }],
            package_config: Default::default(),
        },
    }
}

#[test]
fn active_permissions_from_an_older_package_need_a_permissions_update() {
    let pin = format!("{SOURCE}@{}", "b".repeat(40));
    let installed = manifest("2000");
    // Composed at an older integrations pin (where the accounting was empty).
    let older_pin = stored(&format!("{SOURCE}@{}", "c".repeat(40)), "2000");
    assert!(composed_from_other_version(
        Some(&older_pin),
        &installed,
        &pin,
        SOURCE
    ));
    // Composed from an older version's positions.
    let older_vars = stored(&pin, "1000");
    assert!(composed_from_other_version(
        Some(&older_vars),
        &installed,
        &pin,
        SOURCE
    ));
}

#[test]
fn active_permissions_from_the_installed_package_need_its_publishers_update() {
    let sha = "b".repeat(40);
    let pin = format!("{SOURCE}@{sha}");
    let installed = manifest("2000");
    // Nothing to compare: the publisher's case stands.
    assert!(!composed_from_other_version(None, &installed, &pin, SOURCE));
    assert!(!composed_from_other_version(
        Some(&stored(&pin, "2000")),
        &installed,
        &pin,
        SOURCE
    ));
    // A legacy bare-SHA record and a multi-source record name the same pin.
    assert!(!composed_from_other_version(
        Some(&stored(&sha, "2000")),
        &installed,
        &pin,
        SOURCE
    ));
    assert!(!composed_from_other_version(
        Some(&stored(
            &format!("other/repo@{}+{pin}", "d".repeat(40)),
            "2000"
        )),
        &installed,
        &pin,
        SOURCE
    ));
}
