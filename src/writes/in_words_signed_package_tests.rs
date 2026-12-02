//! A package action whose name the display filter refuses reads in
//! Orbit's words for its kind plus its signed package, never "unverified".
use super::*;
use crate::packages::registry::InstalledPackage;
use crate::packages::test_support::{OTHER_KEY, VECTORS_ADDR, VECTORS_KEY, sign_manifest};

async fn lib() -> crate::instructions::InstructionLibrary {
    let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/hyperliquid-native-orders.root.toml");
    crate::instructions::InstructionLibrary::load(&crate::settings::RootfileSource::Local(file))
        .await
        .unwrap()
}

/// The reviewed perps prototype, re-signed by `key` under `package_id`.
fn install(package_id: &str, key: &str, keep_bytes: bool) -> InstalledPackage {
    let mut v: serde_json::Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/hyperliquid-markets/prototype.json"
    ))
    .unwrap();
    v["package_id"] = serde_json::json!(package_id);
    v["curator"]["pubkey"] = serde_json::json!(VECTORS_ADDR);
    sign_manifest(&mut v, key);
    let manifest: crate::packages::PackageManifest = serde_json::from_value(v.clone()).unwrap();
    InstalledPackage {
        package_id: package_id.into(),
        version: manifest.version.clone(),
        installed_at_unix: 0,
        api_key: None,
        manifest,
        content_hash: None,
        signed_manifest: keep_bytes.then(|| serde_json::to_string(&v).unwrap()),
    }
}

/// The composition that produced the root: the cancel action's position
/// (1101, BTC), composed from `source` with the manifest's own key and label.
fn composed(source: &str) -> Vec<crate::compose::CaliberPosition> {
    vec![crate::compose::CaliberPosition {
        position_id: "1101".into(),
        group_id: "0".into(),
        description: "BTC perpetual (USDC margin)".into(),
        instruction_key: "hyperliquid-perp".into(),
        vars: [
            ("asset".to_string(), "0".to_string()),
            (
                "label".to_string(),
                "BTC perpetual (USDC margin)".to_string(),
            ),
            ("sz_scale_factor".to_string(), "1000".to_string()),
        ]
        .into(),
        position_tokens: vec![],
        tags: vec![],
        source: source.into(),
        also_from: vec![],
    }]
}

const PERPS: &str = "dialectic/hyperliquid-perps";

fn pin() -> std::collections::BTreeMap<String, Address> {
    [("dialectic".to_owned(), VECTORS_ADDR.parse().unwrap())].into()
}

fn cancel_call(lib: &crate::instructions::InstructionLibrary) -> CallSpec {
    let name = lib
        .iter()
        .find(|a| a.action == "cancel_order" && a.instruction.position_id.to_string() == "1101")
        .unwrap()
        .qualified_name
        .clone();
    serde_json::from_value(serde_json::json!({ "kind": "harvest", "action": name, "params": {} }))
        .unwrap()
}

fn words(call: &CallSpec, trust: &ActionTrust) -> String {
    let e = Evidence {
        gate: Gate::Ready,
        kind: kind_of(call, "hyperevm"),
        amounts_seen: true,
        movements: vec![],
        core: Core::Absent,
        native: None,
    };
    render(&trust.apply(e)).in_words
}

/// The reviewed perps actions are keyed `hyperliquid.cancel_order.BTC perpetual (USDC margin)`,
/// which the filter refuses (the parentheses); they read as their kind plus the signed package,
/// not "Run a package action (unverified name)".
#[tokio::test]
async fn a_refused_name_from_a_signed_package_reads_as_its_kind_and_package() {
    let lib = lib().await;
    let call = cancel_call(&lib);
    let CallSpec::Harvest { action, .. } = &call else {
        unreachable!()
    };
    assert_eq!(
        safe_label(action),
        None,
        "the filter still refuses {action}"
    );

    let signed = signed_package_action(
        &call,
        &[install(PERPS, VECTORS_KEY, true)],
        &pin(),
        &lib,
        Some((999, &composed(&format!("package:{PERPS}")))),
    )
    .expect("the exact, signed, single match resolves");
    assert_eq!(signed.package_id, "dialectic/hyperliquid-perps");
    let text = words(
        &call,
        &ActionTrust {
            reviewed_funding: false,
            signed: Some(signed),
            ..Default::default()
        },
    );
    assert_eq!(
        text,
        "Ready to send.\nRun an action on a position from the package dialectic/hyperliquid-perps. Orbit couldn't list every token this moves."
    );
    assert!(
        !text.contains("unverified") && !text.contains("perpetual (USDC"),
        "{text}"
    );

    // Not resolved: the generic words, still without "unverified".
    let text = words(&call, &ActionTrust::default());
    assert_eq!(
        text,
        "Ready to send.\nRun a package action (its name isn't shown). Orbit couldn't list every token this moves."
    );
}

/// Only the exact, signed, single match earns the package
/// words. Every other case falls back to the generic words.
#[tokio::test]
async fn only_the_exact_signed_single_match_earns_the_words() {
    let lib = lib().await;
    let call = cancel_call(&lib);
    let ok = install(PERPS, VECTORS_KEY, true);
    let from_perps = composed(&format!("package:{PERPS}"));
    let resolve =
        |pkgs: &[InstalledPackage], composed: &[crate::compose::CaliberPosition], chain| {
            signed_package_action(&call, pkgs, &pin(), &lib, Some((chain, composed)))
        };
    assert!(resolve(std::slice::from_ref(&ok), &from_perps, 999).is_some());

    // Two installed packages claim the same position.
    let twin = install("dialectic/hyperliquid-twin", VECTORS_KEY, true);
    assert!(
        resolve(&[ok.clone(), twin.clone()], &from_perps, 999).is_none(),
        "two claimants"
    );
    // An untrusted record claims it too, even beside the signed one.
    let unpinned = install("someone/hyperliquid-perps", OTHER_KEY, true);
    assert!(
        resolve(&[ok.clone(), unpinned.clone()], &from_perps, 999).is_none(),
        "untrusted claimant beside"
    );
    // The only claimant is untrusted or an earlier-Orbit record.
    assert!(
        resolve(&[install(PERPS, OTHER_KEY, true)], &from_perps, 999).is_none(),
        "not the pinned key"
    );
    assert!(
        resolve(&[install(PERPS, VECTORS_KEY, false)], &from_perps, 999).is_none(),
        "no signed bytes"
    );
    assert!(
        signed_package_action(
            &call,
            std::slice::from_ref(&ok),
            &Default::default(),
            &lib,
            Some((999, &from_perps))
        )
        .is_none(),
        "no pin"
    );
    // The composition's instruction key or label doesn't match the signed declaration.
    let mut wrong_key = from_perps.clone();
    wrong_key[0].instruction_key = "hyperliquid-cash".into();
    assert!(
        resolve(std::slice::from_ref(&ok), &wrong_key, 999).is_none(),
        "mismatched instruction_key"
    );
    // Another var differs (a root composed from an older version).
    let mut wrong_var = from_perps.clone();
    wrong_var[0]
        .vars
        .insert("sz_scale_factor".into(), "100".into());
    assert!(
        resolve(std::slice::from_ref(&ok), &wrong_var, 999).is_none(),
        "mismatched var"
    );
    let mut extra_var = from_perps.clone();
    extra_var[0]
        .vars
        .insert("vault_address".into(), "0x1".into());
    assert!(
        resolve(std::slice::from_ref(&ok), &extra_var, 999).is_none(),
        "a var the declaration doesn't have"
    );
    let mut wrong_label = from_perps.clone();
    wrong_label[0]
        .vars
        .insert("label".into(), "ETH perpetual (USDC margin)".into());
    assert!(
        resolve(std::slice::from_ref(&ok), &wrong_label, 999).is_none(),
        "mismatched label"
    );
    // The composition records another source, or a second one.
    assert!(
        resolve(std::slice::from_ref(&ok), &composed("existing"), 999).is_none(),
        "not a package source"
    );
    assert!(
        resolve(
            std::slice::from_ref(&ok),
            &composed("package:dialectic/hyperliquid-twin"),
            999
        )
        .is_none(),
        "the source names another package"
    );
    let mut shared = from_perps.clone();
    shared[0].also_from = vec!["package:dialectic/other".into()];
    assert!(
        resolve(std::slice::from_ref(&ok), &shared, 999).is_none(),
        "two sources"
    );
    // No composition for this root, or one for another chain.
    assert!(signed_package_action(&call, std::slice::from_ref(&ok), &pin(), &lib, None).is_none());
    assert!(
        resolve(std::slice::from_ref(&ok), &from_perps, 8453).is_none(),
        "another chain"
    );
    // Not in the root under that name.
    let unknown: CallSpec = serde_json::from_value(serde_json::json!({
        "kind": "harvest", "action": "hyperliquid.nope.x", "params": {}
    }))
    .unwrap();
    assert!(
        signed_package_action(
            &unknown,
            std::slice::from_ref(&ok),
            &pin(),
            &lib,
            Some((999, &from_perps))
        )
        .is_none()
    );
    // An id that can't be shown.
    let odd = install("dialectic/Hyper Perps", VECTORS_KEY, true);
    assert!(
        resolve(
            std::slice::from_ref(&odd),
            &composed("package:dialectic/Hyper Perps"),
            999
        )
        .is_none()
    );

    // Each fallback reads as the generic words.
    let generic = words(
        &call,
        &ActionTrust {
            reviewed_funding: false,
            signed: resolve(&[ok, twin], &from_perps, 999),
            ..Default::default()
        },
    );
    assert!(
        generic.contains("Run a package action (its name isn't shown)."),
        "{generic}"
    );
}

/// A name the filter accepts is shown as itself, signed package or not, and
/// the reviewed funding words still win.
#[test]
fn an_accepted_name_and_the_funding_words_are_unchanged() {
    let signed = SignedPackageAction {
        package_id: "dialectic/x".into(),
        kind: crate::instructions::ActionKind::Management,
        direction: None,
    };
    let e = |name: &str| Evidence {
        gate: Gate::Ready,
        kind: Kind::Action { name: name.into() },
        amounts_seen: true,
        movements: vec![],
        core: Core::Absent,
        native: None,
    };
    let trust = ActionTrust {
        reviewed_funding: true,
        signed: Some(signed),
        ..Default::default()
    };
    assert_eq!(
        render(&trust.apply(e("lend.supply.USDC"))).in_words,
        "Ready to send.\nRun lend supply USDC. Orbit couldn't list every token this moves."
    );
    assert_eq!(
        render(&trust.apply(e(
            "hyperliquid.deposit_usdc_for_perp.Hyperliquid USDC funding and withdrawal"
        )))
        .in_words,
        "Ready to send.\nMove USDC from your Safe to your Hyperliquid trading account. Orbit couldn't list every token this moves."
    );
    assert_eq!(
        render(&trust.apply(e("lend.supply.US\u{202E}DC"))).in_words,
        "Ready to send.\nRun a position change from the package dialectic/x. Orbit couldn't list every token this moves."
    );
}

/// A management action whose signed
/// package declares its direction reads as an addition or a reduction, so a
/// simulated exit reads as one; with no declaration the words stay generic.
#[test]
fn a_declared_direction_names_which_way_the_position_moves() {
    use crate::instructions::direction::Direction;
    let e = Evidence {
        gate: Gate::Ready,
        kind: Kind::Action {
            name: "x\nWon't go through".into(),
        },
        amounts_seen: true,
        movements: vec![],
        core: Core::Absent,
        native: None,
    };
    let render_with = |direction: Option<Direction>| {
        let signed = SignedPackageAction {
            package_id: "dialectic/x".into(),
            kind: crate::instructions::ActionKind::Management,
            direction,
        };
        render(&with_signed_package(e.clone(), Some(&signed))).in_words
    };
    assert!(
        render_with(Some(Direction::Decrease))
            .contains("Run a change that reduces a position from the package dialectic/x."),
        "{}",
        render_with(Some(Direction::Decrease))
    );
    assert!(
        render_with(Some(Direction::Increase))
            .contains("Run a change that adds to a position from the package dialectic/x."),
        "{}",
        render_with(Some(Direction::Increase))
    );
    for d in [None, Some(Direction::Neutral)] {
        assert!(
            render_with(d).contains("Run a position change from the package dialectic/x."),
            "{}",
            render_with(d)
        );
    }
}
