//! Style picks the asset classes, tier the layers.
use super::*;
use crate::packages::test_support::*;

/// A layer with one position per class in `classes` (None = unmarked).
fn layer(id: &str, tier: &str, classes: &[Option<&str>]) -> PackageManifest {
    let mut raw = demo_manifest(id, None);
    raw.as_object_mut().unwrap().remove("subscription");
    raw["schema_version"] = "4".into();
    raw["access"] = serde_json::json!({ "min_tier": tier });
    let template = raw["chains"]["8453"]["positions"][0].clone();
    let positions: Vec<serde_json::Value> = classes
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let mut p = template.clone();
            p["positionId"] = format!("{id}-{i}").into();
            if let Some(c) = c {
                p["asset_class"] = (*c).into();
            }
            p
        })
        .collect();
    raw["chains"]["8453"]["positions"] = positions.into();
    sign_manifest(&mut raw, VECTORS_KEY);
    crate::packages::verify_manifest(&raw).unwrap()
}

fn utility(id: &str) -> PackageManifest {
    layer(id, "free", &[])
}

fn catalog() -> Vec<PackageManifest> {
    vec![
        utility(crate::onboard::corridor::STARTER_KIT),
        utility(crate::onboard::corridor::BASIC_OPS),
        layer(ORBIT_FREE, "free", &[Some("usd"), Some("stock")]),
        layer(
            ORBIT_BASIC,
            "basic",
            &[Some("usd"), Some("eth"), Some("btc")],
        ),
        layer(ORBIT_PRO, "pro", &[Some("usd"), Some("eth")]),
        layer(ORBIT_PRO_TRADING, "pro", &[Some("tool")]),
    ]
}

fn ids(choices: &[LayerChoice]) -> Vec<&str> {
    choices
        .iter()
        .filter(|c| !c.utility)
        .map(|c| c.package_id.as_str())
        .collect()
}

#[test]
fn the_three_by_three_style_and_tier_matrix() {
    let cat = catalog();
    let cases: &[(&str, Style, &[&str])] = &[
        ("free", Style::Saving, &[ORBIT_FREE]),
        ("free", Style::Investing, &[ORBIT_FREE]),
        ("free", Style::Trading, &[ORBIT_FREE]),
        ("basic", Style::Saving, &[ORBIT_FREE, ORBIT_BASIC]),
        ("basic", Style::Investing, &[ORBIT_FREE, ORBIT_BASIC]),
        ("basic", Style::Trading, &[ORBIT_FREE, ORBIT_BASIC]),
        ("pro", Style::Saving, &[ORBIT_FREE, ORBIT_BASIC, ORBIT_PRO]),
        (
            "pro",
            Style::Investing,
            &[ORBIT_FREE, ORBIT_BASIC, ORBIT_PRO],
        ),
        (
            "pro",
            Style::Trading,
            &[ORBIT_FREE, ORBIT_BASIC, ORBIT_PRO, ORBIT_PRO_TRADING],
        ),
    ];
    for (tier, style, expected) in cases {
        let got = layers_for(tier, *style, &cat);
        assert_eq!(ids(&got), *expected, "{tier} {style:?}");
        // The utilities are always there.
        assert!(
            got.iter()
                .any(|c| c.utility && c.package_id == crate::onboard::corridor::STARTER_KIT)
        );
    }
}

#[test]
fn trading_below_pro_gets_no_trading_layer_and_a_plain_note() {
    let cat = catalog();
    for tier in ["free", "basic"] {
        assert!(!ids(&layers_for(tier, Style::Trading, &cat)).contains(&ORBIT_PRO_TRADING));
        let note = layer_note(tier, Style::Trading).unwrap();
        assert!(note.contains("Pro plan"), "{note}");
    }
    assert!(layer_note("pro", Style::Trading).is_none());
    assert!(layer_note("basic", Style::Saving).is_none());
}

#[test]
fn a_catalog_without_layers_keeps_todays_set() {
    let cat = vec![
        utility(crate::onboard::corridor::STARTER_KIT),
        utility(crate::onboard::corridor::BASIC_OPS),
    ];
    let got = layers_for("pro", Style::Trading, &cat);
    assert!(ids(&got).is_empty());
    assert_eq!(got.len(), 2);
}

#[test]
fn a_layer_is_chosen_only_by_its_own_min_tier() {
    // Entitlement comes from the manifest, never from the id.
    let cat = vec![layer(ORBIT_BASIC, "pro", &[Some("usd")])];
    assert!(ids(&layers_for("basic", Style::Saving, &cat)).is_empty());
    assert_eq!(ids(&layers_for("pro", Style::Saving, &cat)), [ORBIT_BASIC]);
}

#[test]
fn compose_picks_positions_by_style() {
    let m = layer(
        ORBIT_BASIC,
        "basic",
        &[Some("usd"), Some("eth"), Some("tool"), None, Some("gold")],
    );
    let (saving, unknown) = style_positions(&m, Style::Saving);
    let id = |i: usize| format!("{ORBIT_BASIC}-{i}");
    // usd, the unmarked one, and the unknown one (treated as absent).
    assert_eq!(saving, [id(0), id(3), id(4)]);
    assert_eq!(unknown, ["gold"]);
    let (investing, _) = style_positions(&m, Style::Investing);
    assert_eq!(investing, [id(0), id(1), id(3), id(4)]);
    let (trading, _) = style_positions(&m, Style::Trading);
    assert_eq!(trading.len(), 5);
}

#[test]
fn an_installed_manifest_keeps_its_asset_class() {
    let m = layer(ORBIT_FREE, "free", &[Some("stock")]);
    let back: PackageManifest = serde_json::from_value(serde_json::to_value(&m).unwrap()).unwrap();
    let p = &back.chains["8453"].positions[0];
    assert_eq!(p.asset_class.as_deref(), Some("stock"));
    // An unmarked position stays unmarked (no field written).
    let plain = layer(ORBIT_FREE, "free", &[None]);
    let v = serde_json::to_value(&plain).unwrap();
    assert!(
        v["chains"]["8453"]["positions"][0]
            .get("asset_class")
            .is_none()
    );
}

#[test]
fn the_style_is_recorded_apart_from_the_setup_receipt() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(recorded_style(dir.path()), None);
    record_style(dir.path(), Style::Investing).unwrap();
    assert_eq!(recorded_style(dir.path()), Some(Style::Investing));
    assert_eq!(recorded_style_words(dir.path()), Some("Investing"));
    assert_eq!(Style::parse("trading"), Some(Style::Trading));
    assert_eq!(Style::parse("degen"), None);
}

#[test]
fn the_selection_names_what_the_style_and_tier_expect_on_this_network() {
    let cat = catalog();
    let selected = vec![
        crate::onboard::corridor::STARTER_KIT.to_string(),
        ORBIT_FREE.to_string(),
    ];
    let s = selection_summary(Some("basic"), Some(Style::Saving), &cat, 8453, &selected).unwrap();
    assert_eq!(s["style"], "Saving");
    let expected: Vec<&str> = s["expected"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(expected.contains(&ORBIT_FREE) && expected.contains(&ORBIT_BASIC));
    let missing = s["not_selected"].as_array().unwrap();
    assert!(missing.iter().any(|v| v == ORBIT_BASIC));
    assert!(!missing.iter().any(|v| v == ORBIT_FREE));
    assert!(s["note"].is_null());
    // Trading below Pro says so plainly.
    let t = selection_summary(Some("basic"), Some(Style::Trading), &cat, 8453, &selected).unwrap();
    assert!(t["note"].as_str().unwrap().contains("Pro plan"));
    // Never asked: nothing to say. No layers in the catalog: today's set.
    assert!(selection_summary(Some("pro"), None, &cat, 8453, &selected).is_none());
    let bare = vec![utility(crate::onboard::corridor::STARTER_KIT)];
    assert!(selection_summary(Some("pro"), Some(Style::Saving), &bare, 8453, &selected).is_none());
    // A network the layers aren't on expects only what is there.
    let other = selection_summary(Some("pro"), Some(Style::Saving), &cat, 999, &selected).unwrap();
    assert_eq!(other["expected"], serde_json::json!([]));
}

#[test]
fn compose_narrows_only_layer_packages_and_only_with_a_style() {
    let m = layer(
        ORBIT_BASIC,
        "basic",
        &[Some("usd"), Some("eth"), Some("gold"), None],
    );
    let ps = &m.chains["8453"].positions;
    let taken = |pkg: &str, style| -> Vec<bool> {
        ps.iter()
            .map(|p| composed_for_style(pkg, p, style))
            .collect()
    };
    assert_eq!(
        taken(ORBIT_BASIC, Some(Style::Saving)),
        [true, false, true, true]
    );
    assert_eq!(taken(ORBIT_BASIC, None), [true; 4]);
    // Not a layer: never narrowed. The perps template composes whole.
    assert_eq!(
        taken("dialectic/aave-yield", Some(Style::Saving)),
        [true; 4]
    );
    assert_eq!(taken(ORBIT_PRO_PERPS, Some(Style::Saving)), [true; 4]);
    assert_eq!(unknown_class(&ps[2]), Some("gold"));
    assert_eq!(unknown_class(&ps[0]), None);
    assert_eq!(unknown_class(&ps[3]), None);
}

#[test]
fn compose_reports_style_omissions_and_unknown_classes() {
    const SRC: &str = include_str!("../tools/compose_tools.rs");
    let prod = SRC.split("#[cfg(test)]").next().unwrap();
    assert!(prod.contains("crate::onboard::layers::recorded_style(&settings.state_dir())"));
    assert!(prod.contains("ap.position_ids.is_none()"));
    assert!(prod.contains("&& !crate::onboard::layers::composed_for_style("));
    assert!(prod.contains("which Orbit doesn't know; it is composed for every style"));
    assert!(prod.contains(".or(style_reasons.get(pid))"));
}

fn ids_of(v: &serde_json::Value) -> Vec<String> {
    v["adds"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|x| x["package_id"].as_str().unwrap().to_string())
                .collect()
        })
        .unwrap_or_default()
}

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

#[test]
fn an_upgrade_adds_the_next_plans_layer_in_one_update_and_never_a_smaller_plan() {
    let cat = catalog();
    // Basic, Investing: Pro adds exactly its one layer.
    let basic = s(&[ORBIT_FREE, ORBIT_BASIC]);
    let v = plan_layout(&basic, Some("basic"), Some(Style::Investing), &cat, 8453);
    assert_eq!(v["current_tier"], "basic");
    assert_eq!(v["upgrade"]["tier"], "pro");
    assert_eq!(v["upgrade"]["words"], "Move to Pro");
    assert_eq!(ids_of(&v["upgrade"]), [ORBIT_PRO]);
    assert_eq!(v["smaller_plan"], SMALLER_PLAN_NOT_YET);
    assert!(v["layout_move"].is_null());
    // Free: Basic adds its one layer; nothing smaller to mention.
    let free = s(&[ORBIT_FREE]);
    let v = plan_layout(&free, None, Some(Style::Saving), &cat, 8453);
    assert_eq!(v["current_tier"], "free");
    assert_eq!(ids_of(&v["upgrade"]), [ORBIT_BASIC]);
    assert!(v["smaller_plan"].is_null());
    // Pro: nothing above; a smaller plan is not available yet.
    let pro = s(&[ORBIT_FREE, ORBIT_BASIC, ORBIT_PRO]);
    let v = plan_layout(&pro, Some("pro"), Some(Style::Investing), &cat, 8453);
    assert!(v["upgrade"].is_null());
    assert_eq!(v["smaller_plan"], SMALLER_PLAN_NOT_YET);
}

#[test]
fn trading_at_pro_adds_its_tools_in_the_same_update() {
    let cat = catalog();
    let v = plan_layout(
        &s(&[ORBIT_FREE, ORBIT_BASIC]),
        Some("basic"),
        Some(Style::Trading),
        &cat,
        8453,
    );
    assert_eq!(ids_of(&v["upgrade"]), [ORBIT_PRO, ORBIT_PRO_TRADING]);
    assert!(v["upgrade"]["note"].is_null());
}

#[test]
fn the_plan_comes_from_the_installed_layers_then_the_recorded_plan() {
    let cat = catalog();
    // Layers say Basic even when setup recorded Free.
    let v = plan_layout(
        &s(&[ORBIT_BASIC]),
        Some("free"),
        Some(Style::Saving),
        &cat,
        8453,
    );
    assert_eq!(v["current_tier"], "basic");
    // No style recorded: nothing is offered, and it says why.
    let v = plan_layout(&s(&[ORBIT_FREE]), None, None, &cat, 8453);
    assert_eq!(v["style_needed"], true);
    assert!(v["upgrade"].is_null());
}

#[test]
fn the_new_layout_adds_the_current_plans_layers_beside_the_old_packages() {
    let cat = catalog();
    let old = s(&["dialectic/usd-yield", "dialectic/borrow"]);
    let v = plan_layout(&old, Some("basic"), Some(Style::Saving), &cat, 8453);
    assert_eq!(v["current_tier"], "basic");
    assert_eq!(ids_of(&v["layout_move"]), [ORBIT_FREE, ORBIT_BASIC]);
    // The upgrade, if taken, adds the next plan's on top.
    assert_eq!(ids_of(&v["upgrade"]), [ORBIT_FREE, ORBIT_BASIC, ORBIT_PRO]);
    // Each add names its curator and plan for the plan check.
    assert_eq!(v["layout_move"]["adds"][1]["min_tier"], "basic");
    assert!(v["layout_move"]["adds"][0]["curator"].is_string());
    // Without old packages, no move is offered.
    let v = plan_layout(&s(&[ORBIT_FREE]), None, Some(Style::Saving), &cat, 8453);
    assert!(v["layout_move"].is_null());
}

#[test]
fn the_route_is_declared_token_gated_and_checks_the_token_first() {
    const ROUTES: &str = include_str!("../owner/portal_routes.rs");
    let at = ROUTES.find("pub(super) async fn plan_layout_get(").unwrap();
    let body = &ROUTES[at..at + 700];
    let token = body.find("if !authed(&state, &headers)").unwrap();
    let query = body.find("let Ok(Query(q)) = q else").unwrap();
    assert!(token < query);
    const OWNER: &str = include_str!("../owner/mod.rs");
    let at = OWNER
        .find("portal_routes::PLAN_LAYOUT_ROUTE,")
        .expect("declared");
    assert!(OWNER[at..at + 80].contains("Exposure::TokenGated"));
}

/// An install with old packages, no recorded plan and no style whose owner pays for Pro sees Pro,
/// not Free. A style is asked for only when a move needs one; billing that can't be read keeps the
/// layers' reading; a plan above the paid one is never shown.
#[test]
fn the_plan_shown_is_the_plan_paid_for() {
    let cat = catalog();
    let old = s(&["dialectic/usd-yield", "dialectic/borrow"]);
    let v = plan_layout_paid(Some(2), &old, None, None, &cat, 8453);
    assert_eq!(v["current_tier"], "pro");
    assert_eq!(v["current_words"], "Pro");
    assert!(v["upgrade"].is_null(), "nothing above Pro");
    assert_eq!(v["smaller_plan"], SMALLER_PLAN_NOT_YET);
    // The new layout adds Pro's layers, so a style is needed for that move.
    assert_eq!(v["style_needed"], true);
    let v = plan_layout_paid(Some(2), &old, None, Some(Style::Saving), &cat, 8453);
    assert_eq!(
        ids_of(&v["layout_move"]),
        [ORBIT_FREE, ORBIT_BASIC, ORBIT_PRO]
    );
    assert_eq!(v["style_needed"], false);
    // Pro with every layer it needs and nothing old: no move, no style asked.
    let full = s(&[ORBIT_FREE, ORBIT_BASIC, ORBIT_PRO, ORBIT_PRO_TRADING]);
    let v = plan_layout_paid(Some(2), &full, None, None, &cat, 8453);
    assert_eq!(v["current_tier"], "pro");
    assert_eq!(v["style_needed"], false);
    assert!(v["layout_move"].is_null() && v["upgrade"].is_null());
    // Billing unreadable: the layers' reading (no layers, no record: Free).
    let v = plan_layout_paid(None, &old, None, None, &cat, 8453);
    assert_eq!(v["current_tier"], "free");
    assert_eq!(v, plan_layout(&old, None, None, &cat, 8453));
    // Never above what is paid, even when the layers or the record show
    // more; the move up adds only what isn't there.
    let v = plan_layout_paid(Some(1), &full, Some("pro"), Some(Style::Saving), &cat, 8453);
    assert_eq!(v["current_tier"], "basic");
    assert!(v["upgrade"].is_null(), "Pro's layers are all there already");
    let basic = s(&[ORBIT_FREE, ORBIT_BASIC]);
    let v = plan_layout_paid(
        Some(1),
        &basic,
        Some("pro"),
        Some(Style::Saving),
        &cat,
        8453,
    );
    assert_eq!(v["current_tier"], "basic");
    assert_eq!(ids_of(&v["upgrade"]), [ORBIT_PRO]);
}
