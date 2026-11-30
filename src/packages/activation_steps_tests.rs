//! Tests for the activation-step rules.
use super::*;
use crate::compose::CaliberPosition;
use crate::packages::{PackageManifest, validate_permission_template};

const FIXTURE: &str =
    include_str!("../../tests/fixtures/hyperliquid-markets/prototype-signer-step.json");

fn fixture() -> PackageManifest {
    serde_json::from_str(FIXTURE).unwrap()
}

fn edited(edit: impl FnOnce(&mut serde_json::Value)) -> PackageManifest {
    let mut v: serde_json::Value = serde_json::from_str(FIXTURE).unwrap();
    edit(&mut v);
    serde_json::from_value(v).unwrap()
}

fn step(v: &mut serde_json::Value) -> &mut serde_json::Value {
    &mut v["chains"]["999"]["activation_steps"]["hyperliquid-signer"][0]
}

fn installed(m: PackageManifest) -> InstalledPackage {
    InstalledPackage {
        package_id: m.package_id.clone(),
        version: m.version.clone(),
        installed_at_unix: 0,
        api_key: None,
        manifest: m,
        content_hash: None,
        signed_manifest: None,
    }
}

fn position(id: &str, key: &str, label: &str) -> CaliberPosition {
    CaliberPosition {
        position_id: id.into(),
        group_id: "0".into(),
        description: label.into(),
        instruction_key: key.into(),
        vars: [("label".to_string(), label.to_string())].into(),
        position_tokens: vec![],
        tags: vec![],
        source: crate::perp_markets::SOURCE.into(),
        also_from: vec![],
    }
}

#[test]
fn the_fixture_declares_one_consistent_step_with_the_exact_owner_words() {
    let m = fixture();
    assert_eq!(validate(&m), Ok(()));
    validate_permission_template(&m).expect("the reviewed signer template validates");
    let steps = &m.chain_section(999).unwrap().activation_steps;
    let s = &steps["hyperliquid-signer"][0];
    assert_eq!(s.verb, "add_api_wallet");
    let t = s.owner_text.as_ref().unwrap();
    assert_eq!(t.title, "Orbit's signer on your Hyperliquid account");
    assert!(t.text.contains("a Safe smart wallet that you control"));
    assert!(!t.text.to_lowercase().contains("co-owner"));
}

#[test]
fn absent_is_legal_and_older_manifests_parse_without_steps() {
    let m: PackageManifest = serde_json::from_str(include_str!(
        "../../tests/fixtures/hyperliquid-markets/prototype.json"
    ))
    .unwrap();
    assert!(m.chains.values().all(|s| s.activation_steps.is_empty()));
    assert_eq!(validate(&m), Ok(()));
    // An absent field serializes to nothing, so older bytes are unchanged.
    let out = serde_json::to_value(m.chain_section(999).unwrap()).unwrap();
    assert!(out.get("activation_steps").is_none());
}

type Edit = Box<dyn Fn(&mut serde_json::Value)>;

#[test]
fn every_rule_refuses_by_name() {
    let cases: Vec<(&str, Edit)> = vec![
        // Rule 1: an unknown key, two steps for one key, none.
        (
            "no position",
            Box::new(|v| {
                let s = v["chains"]["999"]["activation_steps"]["hyperliquid-signer"].clone();
                v["chains"]["999"]["activation_steps"] = serde_json::json!({ "made-up": s });
            }),
        ),
        (
            "more than one step",
            Box::new(|v| {
                let s = step(v).clone();
                v["chains"]["999"]["activation_steps"]["hyperliquid-signer"] =
                    serde_json::json!([s.clone(), s]);
            }),
        ),
        (
            "declares no step",
            Box::new(|v| {
                v["chains"]["999"]["activation_steps"]["hyperliquid-signer"] =
                    serde_json::json!([]);
            }),
        ),
        // Rule 2: increase, decrease, missing, egress.
        (
            "must be `neutral`",
            Box::new(|v| v["directions"]["add_api_wallet"] = "increase".into()),
        ),
        (
            "must be `neutral`",
            Box::new(|v| v["directions"]["add_api_wallet"] = "decrease".into()),
        ),
        (
            "no direction declared",
            Box::new(|v| step(v)["verb"] = "unknown_verb".into()),
        ),
        (
            "egress",
            Box::new(|v| v["egress"] = serde_json::json!(["add_api_wallet"])),
        ),
        // Rule 4: no expect; a foreign argument; an unencodable check.
        (
            "no `expect`",
            Box::new(|v| {
                step(v)["when"][0].as_object_mut().unwrap().remove("expect");
            }),
        ),
        (
            "only the Safe and the operator",
            Box::new(|v| {
                step(v)["when"][0]["args"] = serde_json::json!(["${config.guardian_address}"])
            }),
        ),
        (
            "can't be encoded",
            Box::new(|v| step(v)["when"][0]["fn"] = "coreUserExists(address".into()),
        ),
        // Rule 5: missing, empty, raw or placeholder words; over length.
        (
            "has no owner_text",
            Box::new(|v| {
                step(v).as_object_mut().unwrap().remove("owner_text");
            }),
        ),
        (
            "title is empty",
            Box::new(|v| step(v)["owner_text"]["title"] = " ".into()),
        ),
        (
            "raw value",
            Box::new(|v| {
                step(v)["owner_text"]["text"] = "Adds 0x1234567890abcdef as a signer.".into()
            }),
        ),
        (
            "placeholder",
            Box::new(|v| step(v)["owner_text"]["text"] = "Adds ${config.operator_address}.".into()),
        ),
        (
            "longer than 80",
            Box::new(|v| step(v)["owner_text"]["title"] = "a".repeat(81).into()),
        ),
        (
            "longer than 600",
            Box::new(|v| step(v)["owner_text"]["text"] = "a".repeat(601).into()),
        ),
    ];
    for (needle, edit) in cases {
        let m = edited(|v| edit(v));
        let e = validate(&m).expect_err(needle);
        assert!(e.contains(needle), "{needle}: {e}");
        // Wherever a manifest is verified, the same refusal.
        assert!(validate_permission_template(&m).is_err(), "{needle}");
    }
}

#[test]
fn unknown_step_fields_refuse_at_parse() {
    let mut v: serde_json::Value = serde_json::from_str(FIXTURE).unwrap();
    step(&mut v)["agent"] = "0x0000000000000000000000000000000000000001".into();
    assert!(serde_json::from_value::<PackageManifest>(v).is_err());
}

#[test]
fn the_audit_and_compose_refuse_an_inconsistent_step() {
    let bad = edited(|v| {
        v["directions"]["add_api_wallet"] = "increase".into();
    });
    let issues = crate::packages::audit::l1_hygiene(&bad);
    assert!(
        issues
            .issues
            .iter()
            .any(|i| i.code == "activation_steps_inconsistent"),
        "{:?}",
        issues.issues
    );
    let pkgs = vec![installed(bad)];
    let msg = compose_refusal(&pkgs, &["dialectic/hyperliquid-perps".into()]).unwrap();
    assert!(msg.contains("add_api_wallet"), "{msg}");
    assert!(compose_refusal(&pkgs, &[]).is_none(), "not selected");
    // A self-inconsistent package never speaks for a step.
    assert!(declarations_for(&pkgs, 999).is_empty());
}

#[test]
fn the_native_template_admits_the_signer_only_under_the_reviewed_signer_source() {
    let good = fixture();
    validate_permission_template(&good).unwrap();
    // The fifth prototype under an old reviewed source: refused.
    let old = edited(|v| {
        v["metadata"]["integrations_ref"] = crate::perp_markets::REVIEWED_SOURCES[1].into();
    });
    assert!(validate_permission_template(&old).is_err());
    // The signer prototype without its step, or the step without it.
    let no_step = edited(|v| {
        v["chains"]["999"]["activation_steps"] = serde_json::json!({});
    });
    assert!(validate_permission_template(&no_step).is_err());
    let no_prototype = edited(|v| {
        v["chains"]["999"]["positions"]
            .as_array_mut()
            .unwrap()
            .pop();
    });
    assert!(validate_permission_template(&no_prototype).is_err());
    // The ninth direction without the prototype: refused (eight exactly).
    let extra_direction = edited(|v| {
        v["chains"]["999"]["positions"]
            .as_array_mut()
            .unwrap()
            .pop();
        v["chains"]["999"]["activation_steps"] = serde_json::json!({});
    });
    assert!(validate_permission_template(&extra_direction).is_err());
    // A var beyond the label on the signer prototype: refused.
    let extra_var = edited(|v| {
        v["chains"]["999"]["positions"][4]["vars"]["agent"] =
            "0x0000000000000000000000000000000000000001".into();
    });
    assert!(validate_permission_template(&extra_var).is_err());
    // The same package without the signer still validates under the new source.
    let plain = edited(|v| {
        v["chains"]["999"]["positions"]
            .as_array_mut()
            .unwrap()
            .pop();
        v["chains"]["999"]["activation_steps"] = serde_json::json!({});
        v["directions"]
            .as_object_mut()
            .unwrap()
            .remove("add_api_wallet");
    });
    validate_permission_template(&plain).unwrap();
}

#[test]
fn declarations_cover_only_their_packages_positions() {
    let pkgs = vec![installed(fixture())];
    let d = declarations_for(&pkgs, 999);
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].instruction_key, "hyperliquid-signer");
    assert!(declarations_for(&pkgs, 8453).is_empty());
    let signer = position(
        "1104",
        "hyperliquid-signer",
        "Orbit's signer on your Hyperliquid account",
    );
    assert!(d[0].covers(&signer));
    let mut other = signer.clone();
    other.source = "package:dialectic/other".into();
    assert!(!d[0].covers(&other));
    assert!(declares_steps(&pkgs[0].manifest, 999));
}

#[test]
fn the_approval_scope_and_settings_rows_carry_the_signed_words_verbatim() {
    let pkgs = vec![installed(fixture())];
    let d = declarations_for(&pkgs, 999);
    let text = d[0].text().unwrap().clone();
    let cash = position(
        "1100",
        "hyperliquid-cash",
        "Hyperliquid USDC funding and withdrawal",
    );
    let signer = position(
        "1104",
        "hyperliquid-signer",
        "Orbit's signer on your Hyperliquid account",
    );
    let both = vec![cash.clone(), signer.clone()];
    // Added by this root.
    let also = also_for_package(&d, crate::perp_markets::PACKAGE, &[], &both);
    assert_eq!(
        also,
        vec![AlsoItem {
            title: text.title.clone(),
            text: text.text.clone(),
            new: true
        }]
    );
    let mut scope = crate::compose::approval_scope(&[], &both, &Default::default()).unwrap();
    annotate_scope(&mut scope, &d, &[], &both);
    assert_eq!(scope[0].also[0].text, text.text);
    assert!(
        scope[0]
            .positions
            .contains(&"Orbit's signer on your Hyperliquid account".to_string())
    );
    let rows = settings_rows(&d, &[], &both);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].status, crate::settings_consent::RowStatus::Added);
    assert_eq!(rows[0].text, text.title);
    assert_eq!(rows[0].detail.as_deref(), Some(text.text.as_str()));
    // Kept: no tag; dropped: Removed.
    let kept = settings_rows(
        &d,
        std::slice::from_ref(&signer),
        std::slice::from_ref(&signer),
    );
    assert_eq!(kept[0].status, crate::settings_consent::RowStatus::Kept);
    let dropped = settings_rows(
        &d,
        std::slice::from_ref(&signer),
        std::slice::from_ref(&cash),
    );
    assert_eq!(
        dropped[0].status,
        crate::settings_consent::RowStatus::Removed
    );
    assert!(
        also_for_package(
            &d,
            crate::perp_markets::PACKAGE,
            &[],
            std::slice::from_ref(&cash)
        )
        .is_empty()
    );
    let field = composed_steps(&d, &[], &both);
    assert_eq!(field[0]["title"], text.title);
    assert_eq!(field[0]["new"], true);
}

/// The step words carry no co-owners and no technical text.
#[test]
fn the_owner_words_are_plain() {
    let t = fixture();
    let s = &t.chain_section(999).unwrap().activation_steps["hyperliquid-signer"][0];
    let text = s.owner_text.as_ref().unwrap();
    for w in [&text.title, &text.text] {
        let lower = w.to_lowercase();
        for banned in ["co-owner", "coowner", " api", "corewriter", "0x", "${"] {
            assert!(!lower.contains(banned), "{banned} in {w}");
        }
    }
}
