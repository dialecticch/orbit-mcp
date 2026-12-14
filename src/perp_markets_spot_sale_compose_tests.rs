//! Which perps-template prototypes a compose keeps. The
//! spot sale comes only with perp markets and only on a compose that names
//! the perps package; it never takes the cash prototype's place.
use super::*;

fn proto(key: &str, id: &str, source: &str) -> CaliberPosition {
    CaliberPosition {
        position_id: id.into(),
        group_id: "0".into(),
        description: id.into(),
        instruction_key: key.into(),
        vars: BTreeMap::new(),
        position_tokens: vec![],
        tags: vec![],
        source: source.into(),
        also_from: vec![],
    }
}

fn spot() -> CaliberPosition {
    proto(SPOT_SALE_KEY, "1104", SOURCE)
}
fn cash() -> CaliberPosition {
    proto("hyperliquid-cash", "1100", SOURCE)
}
fn perp() -> CaliberPosition {
    proto("hyperliquid-perp", "1101", SOURCE)
}

#[test]
fn owner_skipped_markets_brings_no_spot_sale() {
    // Skipped draft and no active markets: nothing from the template, the
    // spot sale included, even on a compose naming the package.
    for p in [spot(), cash(), perp()] {
        assert!(
            !keep_template_prototype(&p, false, false, true),
            "{}",
            p.position_id
        );
    }
}

#[test]
fn spot_sale_comes_with_markets_only_on_a_compose_naming_the_package() {
    assert!(keep_template_prototype(&spot(), true, true, true));
    assert!(keep_template_prototype(&spot(), false, true, true));
    // A settings-only compose (defaulted to installed) never adds it.
    assert!(!keep_template_prototype(&spot(), true, true, false));
    // Markets are bound elsewhere; other packages' positions are untouched.
    assert!(!keep_template_prototype(&perp(), true, true, true));
    let other = proto(SPOT_SALE_KEY, "77", "package:someone/else");
    assert!(keep_template_prototype(&other, false, false, false));
}

#[test]
fn spot_sale_present_then_markets_picked_still_adds_the_cash_prototype() {
    // A root that holds only the spot sale (from an earlier compose) is still
    // a first use for the cash scope.
    assert!(initialize_cash(&[spot()]));
    assert!(keep_template_prototype(
        &cash(),
        initialize_cash(&[spot()]),
        true,
        true
    ));
    // Once cash or a market is there, the existing scope is kept as before.
    assert!(!initialize_cash(&[spot(), cash()]));
    assert!(!initialize_cash(&[perp()]));
    assert!(initialize_cash(&[]));
}

#[test]
fn an_approved_empty_list_is_unchanged_and_blocks_no_later_update() {
    let mut d = Draft {
        chain_id: 999,
        safe: Address::ZERO,
        package_hash: String::new(),
        baseline_root: B256::ZERO,
        markets: vec![],
        metadata_snapshot_digest: String::new(),
        revision: String::new(),
        confirmed_revision: None,
        skipped: false,
        without_signer: false,
    };
    d.revision = revision(&d).unwrap();
    assert!(markets_unchanged(&d, &[perp()], &[cash(), spot()]));
    assert!(
        !markets_unchanged(&d, &[perp()], &[cash(), perp()]),
        "it still has a market to remove"
    );
    assert!(
        !markets_unchanged(&d, &[perp()], &[]),
        "the package was never set up here"
    );
}
