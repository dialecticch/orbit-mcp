//! The Pro perps layer id `dialectic/orbit-pro-perps` is accepted
//! exactly like `dialectic/hyperliquid-perps`, and only as an AND with every
//! template check; any other id is refused.
use super::*;
use crate::packages::{PackageManifest, validate_permission_template};

const FIXTURE: &str =
    include_str!("../tests/fixtures/hyperliquid-markets/prototype-signer-step.json");

fn under(id: &str, edit: impl FnOnce(&mut serde_json::Value)) -> PackageManifest {
    let mut v: serde_json::Value = serde_json::from_str(FIXTURE).unwrap();
    v["package_id"] = id.into();
    edit(&mut v);
    serde_json::from_value(v).unwrap()
}

#[test]
fn both_ids_are_the_template_and_nothing_else_is() {
    assert!(is_template_package(PACKAGE));
    assert!(is_template_package(ORBIT_PRO_PERPS));
    for other in [
        "dialectic/orbit-pro-perps2",
        "other-curator/orbit-pro-perps",
        "orbit-pro-perps",
        "dialectic/orbit-pro",
        "dialectic/orbit-pro-trading",
        "",
    ] {
        assert!(!is_template_package(other), "{other}");
    }
    assert!(is_template_source("package:dialectic/orbit-pro-perps"));
    assert!(is_template_source(SOURCE));
    assert!(!is_template_source("dialectic/orbit-pro-perps"));
    assert!(!is_template_source("package:dialectic/orbit-pro-perps2"));
}

#[test]
fn the_new_id_passes_every_template_check_a_conforming_manifest_passes() {
    for id in PERP_TEMPLATE_PACKAGES {
        validate_permission_template(&under(id, |_| {})).unwrap_or_else(|e| panic!("{id}: {e}"));
    }
}

#[test]
fn a_non_conforming_manifest_is_refused_the_same_under_either_id() {
    let breaks: [fn(&mut serde_json::Value); 3] = [
        |v| v["metadata"]["integrations_ref"] = "someone/else@0000".into(),
        |v| {
            v["chains"]["999"]["activation_steps"] = serde_json::json!({});
        },
        |v| {
            v["chains"]["999"]["positions"][4]["vars"]["agent"] =
                "0x0000000000000000000000000000000000000001".into();
        },
    ];
    for brk in breaks {
        let old = validate_permission_template(&under(PACKAGE, brk));
        let new = validate_permission_template(&under(ORBIT_PRO_PERPS, brk));
        assert!(old.is_err() && new.is_err());
        assert_eq!(old, new, "refused exactly as under the old id");
    }
}

#[test]
fn an_unknown_id_is_refused_by_the_template_check() {
    for id in [
        "dialectic/orbit-pro-perps2",
        "other-curator/orbit-pro-perps",
    ] {
        assert!(
            validate_permission_template(&under(id, |_| {})).is_err(),
            "{id}"
        );
    }
}

#[cfg(feature = "write")]
#[test]
fn the_reviewed_template_check_takes_either_id_only_with_a_pin() {
    use alloy::primitives::Address;
    let m = under(ORBIT_PRO_PERPS, |_| {});
    let pins = std::collections::BTreeMap::from([(m.curator.id.clone(), m.curator.pubkey)]);
    assert!(crate::tools::perp_order::is_reviewed_template(&m, &pins));
    // The id never stands in for the pin.
    let strangers =
        std::collections::BTreeMap::from([(m.curator.id.clone(), Address::repeat_byte(0x99))]);
    assert!(!crate::tools::perp_order::is_reviewed_template(
        &m, &strangers
    ));
    let other = under("dialectic/orbit-pro-perps2", |_| {});
    assert!(!crate::tools::perp_order::is_reviewed_template(
        &other, &pins
    ));
}

#[test]
fn the_compose_hint_names_the_installed_id() {
    const SRC: &str = include_str!("tools/perp_tools.rs");
    // save_perp_markets' next step names the installed id: a compose that
    // names no package never binds a changed market list.
    assert!(SRC.contains("add_packages only {} and keep_existing:true"));
    assert!(SRC.contains("draft.revision, package_id"));
    assert!(!SRC.contains("only dialectic/hyperliquid-perps and"));
    // Every site reads the one allow-list.
    for (file, src) in [
        ("perp_tools", SRC),
        ("perp_order", include_str!("tools/perp_order.rs")),
        ("compose_tools", include_str!("tools/compose_tools.rs")),
        ("packages", include_str!("packages/mod.rs")),
    ] {
        let prod = src.split("#[cfg(test)]").next().unwrap();
        assert!(!prod.contains("== crate::perp_markets::PACKAGE"), "{file}");
        assert!(!prod.contains("== crate::perp_markets::SOURCE"), "{file}");
        assert!(!prod.contains("p.package_id == PACKAGE"), "{file}");
    }
}

#[test]
fn two_template_packages_installed_at_once_are_refused() {
    let one = |id: &str| crate::packages::registry::InstalledPackage {
        package_id: id.into(),
        version: "1".into(),
        installed_at_unix: 0,
        api_key: None,
        manifest: under(id, |_| {}),
        content_hash: None,
        signed_manifest: None,
    };
    let both = [one(PACKAGE), one(ORBIT_PRO_PERPS)];
    assert!(crate::tools::perp_tools::installed_template(&both).is_err());
    let single = [one(ORBIT_PRO_PERPS)];
    assert_eq!(
        crate::tools::perp_tools::installed_template(&single)
            .unwrap()
            .map(|p| p.package_id.as_str()),
        Some(ORBIT_PRO_PERPS)
    );
}

/// A settings-only compose that would change the saved market list is
/// refused, and the retry it asks for names the perps layer this Safe has
/// installed. With no perps package found, it names the original id.
#[test]
fn the_settings_only_refusal_names_the_installed_layer() {
    use crate::tools::compose_tools::defaulted_market_change_refusal;
    let one = |id: &str| crate::packages::registry::InstalledPackage {
        package_id: id.into(),
        version: "1".into(),
        installed_at_unix: 0,
        api_key: None,
        manifest: under(id, |_| {}),
        content_hash: None,
        signed_manifest: None,
    };
    let naming = |id: &str| format!("compose again naming {id} in add_packages");
    let pro = defaulted_market_change_refusal(true, &[one(ORBIT_PRO_PERPS)]).unwrap();
    assert!(pro.contains(&naming(ORBIT_PRO_PERPS)), "{pro}");
    assert!(!pro.contains(PACKAGE), "{pro}");
    let original = defaulted_market_change_refusal(true, &[one(PACKAGE)]).unwrap();
    assert!(original.contains(&naming(PACKAGE)), "{original}");
    let none = defaulted_market_change_refusal(true, &[]).unwrap();
    assert!(none.contains(&naming(PACKAGE)), "{none}");
    assert_eq!(
        defaulted_market_change_refusal(false, &[one(ORBIT_PRO_PERPS)]),
        None
    );
}
