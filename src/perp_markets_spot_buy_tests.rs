//! The bounded HYPE spot buy that lets an agent pay the
//! HyperCore gas a Core->EVM withdraw needs. Source pin, position identity,
//! compose gating and the shared next-step sentence. Pure, no network.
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

/// The reviewed hypercore-integrations main; 0a6fd23..422659a only adds the
/// buy, so it carries the sale too.
const PINNED: &str = "Meph1587/hypercore-integrations@422659a89409b562b7ce795845021bddd552f5a0";

#[test]
fn the_buy_is_pinned_to_the_reviewed_tree_and_an_unlisted_ref_is_refused() {
    assert_eq!(SPOT_BUY_SOURCES, [PINNED]);
    assert!(is_spot_buy_source(PINNED));
    // The same tree carries the sale, and the reviewed base prototypes.
    assert!(is_spot_sale_source(PINNED));
    assert!(SPOT_SALE_SOURCES.contains(&SPOT_SALE_SOURCES[0]));
    assert!(is_spot_sale_source(
        "Meph1587/hypercore-integrations@0a6fd239cac28903dfa01a43eb8e044be8c23cf9"
    ));
    assert!(is_reviewed_source(PINNED));
    // An unlisted ref (another sha, a branch, a fork) carries nothing.
    for other in [
        "Meph1587/hypercore-integrations@422659a89409b562b7ce795845021bddd552f5a1",
        "Meph1587/hypercore-integrations@main",
        "someone/hypercore-integrations@422659a89409b562b7ce795845021bddd552f5a0",
    ] {
        assert!(!is_spot_buy_source(other), "{other}");
        assert!(!is_spot_sale_source(other), "{other}");
        assert!(!is_reviewed_source(other), "{other}");
    }
    // The older reviewed trees never carry the buy.
    for s in REVIEWED_SOURCES
        .iter()
        .chain(SPOT_SALE_SOURCES.iter().filter(|s| **s != PINNED))
    {
        assert!(!is_spot_buy_source(s), "{s}");
    }
}

#[test]
fn the_buy_is_hype_usdc_declared_increase() {
    assert_eq!(SPOT_BUY_VERB, "buy_spot");
    assert_eq!(SPOT_BUY_DIRECTION, "increase");
    assert_eq!(SPOT_BUY_MARKETS, [("10107", "1000000")]);
    assert_ne!(SPOT_BUY_KEY, SPOT_SALE_KEY);
}

#[test]
fn only_a_template_packages_buy_prototype_is_a_spot_buy_position() {
    assert!(is_spot_buy_position(&proto(SPOT_BUY_KEY, "1105", SOURCE)));
    assert!(is_spot_buy_position(&proto(
        SPOT_BUY_KEY,
        "1105",
        "package:dialectic/orbit-pro-perps"
    )));
    assert!(!is_spot_buy_position(&proto(
        SPOT_BUY_KEY,
        "77",
        "package:someone/else"
    )));
    assert!(!is_spot_buy_position(&proto(SPOT_SALE_KEY, "1104", SOURCE)));
}

#[test]
fn the_buy_composes_like_the_sale_and_never_takes_the_cash_scope() {
    let buy = proto(SPOT_BUY_KEY, "1105", SOURCE);
    assert!(keep_template_prototype(&buy, true, true, true));
    assert!(keep_template_prototype(&buy, false, true, true));
    assert!(!keep_template_prototype(&buy, true, false, true));
    assert!(!keep_template_prototype(&buy, true, true, false));
    // A root holding only the spot prototypes is still a first use of cash.
    assert!(initialize_cash(std::slice::from_ref(&buy)));
    assert!(initialize_cash(&[
        buy,
        proto(SPOT_SALE_KEY, "1104", SOURCE)
    ]));
    assert!(!initialize_cash(&[proto(
        "hyperliquid-cash",
        "1100",
        SOURCE
    )]));
}

#[test]
fn the_top_up_action_is_the_rooted_buy_on_a_composed_buy_position() {
    let composed = vec![
        proto(SPOT_BUY_KEY, "1105", SOURCE),
        proto(SPOT_SALE_KEY, "1104", SOURCE),
        proto(SPOT_BUY_KEY, "77", "package:someone/else"),
    ];
    let actions = [
        (
            "hyperliquid.sell_spot.HYPE",
            "hyperliquid",
            "sell_spot",
            "1104",
        ),
        ("other.buy_spot.HYPE", "hyperliquid", "buy_spot", "77"),
        (
            "hyperliquid.buy_spot.HYPE",
            "hyperliquid",
            "buy_spot",
            "1105",
        ),
    ];
    let rows = || {
        actions
            .iter()
            .map(|(q, p, a, id)| (*q, *p, *a, id.to_string()))
    };
    assert_eq!(
        spot_buy_action_in(rows(), &composed).as_deref(),
        Some("hyperliquid.buy_spot.HYPE")
    );
    // Another package's look-alike, the sale, or a buy without its composed
    // position is never named.
    let only_lookalike = [("other.buy_spot.HYPE", "hyperliquid", "buy_spot", "77")];
    assert_eq!(
        spot_buy_action_in(
            only_lookalike
                .iter()
                .map(|(q, p, a, id)| (*q, *p, *a, id.to_string())),
            &composed
        ),
        None
    );
    assert_eq!(spot_buy_action_in(rows(), &[]), None);
    // Another protocol's verb of the same name is not it.
    let foreign = [("x.buy_spot", "uniswap", "buy_spot", "1105")];
    assert_eq!(
        spot_buy_action_in(
            foreign
                .iter()
                .map(|(q, p, a, id)| (*q, *p, *a, id.to_string())),
            &composed
        ),
        None
    );
}

#[test]
fn the_core_hype_step_names_the_top_up_or_the_owner_in_plain_words() {
    let with = core_hype_step(Some("hyperliquid.buy_spot.HYPE"));
    assert!(with.contains("hyperliquid.buy_spot.HYPE"), "{with}");
    assert!(with.contains("simulate_action") && with.contains("execute_action"));
    assert!(
        with.contains("buy_spot") && with.contains("small amount"),
        "{with}"
    );
    // The agent chooses the amount: the step states no number.
    let step = core_hype_step(Some("x"));
    assert!(!step.bytes().any(|b| b.is_ascii_digit()), "{step}");
    assert!(!with.contains("Ask the owner"), "{with}");
    let without = core_hype_step(None);
    assert!(without.contains("owner") && without.contains("Hyperliquid spot"));
    for s in [&with, &without] {
        assert!(!s.contains("0x") && !s.contains("CoreWriter"), "{s}");
    }
}

#[test]
fn signed_amounts_parse_as_plain_decimals_only() {
    assert_eq!(decimal_8("0.50"), Some(50_000_000));
    assert_eq!(decimal_8("10"), Some(1_000_000_000));
    assert_eq!(decimal_8("0.00000001"), Some(1));
    for bad in [
        "",
        ".5",
        "5.",
        "-1",
        "1e3",
        "0.000000001",
        "${x}",
        "1,5",
        " 1",
    ] {
        assert_eq!(decimal_8(bad), None, "{bad}");
    }
}
