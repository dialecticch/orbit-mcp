//! Owner words for Orbit's records.

use super::*;

/// Words an owner never reads in a title or line.
fn plain(s: &str) -> bool {
    !s.contains('_')
        && !s.contains("0x")
        && ![
            "mandate",
            "module",
            "root",
            "calldata",
            "notional",
            "swapper",
            "harvest",
            "manage position",
        ]
        .iter()
        .any(|w| s.to_ascii_lowercase().contains(w))
}

#[test]
fn every_known_rule_has_plain_words_with_or_without_the_global_prefix() {
    for rule in [
        "caps.per_tx",
        "global.caps.daily_deployment",
        "caps.per_target_daily",
        "global.caps.max_perp_leverage",
        "scope.allow_debt_positions",
        "global.cadence.max_actions_per_hour",
        "cadence.exit_exempt",
        "global.caps.max_protocol_concentration_pct",
        "circuit_breaker",
        "facts.reference",
    ] {
        let words = rule_words(rule).unwrap_or_else(|| panic!("{rule} has no words"));
        assert!(plain(words), "{rule}: {words}");
    }
    assert_eq!(rule_words("something.new"), None);
    assert_eq!(
        stopped_line(Some("something.new")),
        "Stopped by your limits"
    );
    assert_eq!(
        stopped_line(Some("global.caps.per_tx")),
        "Stopped by your limits: larger than your limit for one action"
    );
    assert_eq!(stopped_line(None), "Stopped by your limits");
}

#[test]
fn action_titles_are_short_plain_verbs() {
    let cases = [
        (
            Some("manage_position"),
            Some("deposit"),
            Some("USDC"),
            "Put in USDC",
        ),
        (
            Some("manage_position"),
            Some("withdraw"),
            Some("USDC"),
            "Take out USDC",
        ),
        (
            Some("manage_position"),
            Some("repay"),
            Some("USDC"),
            "Repay USDC",
        ),
        (
            Some("manage_position"),
            Some("borrow"),
            Some("USDC"),
            "Borrow USDC",
        ),
        (
            Some("manage_position"),
            Some("add_collateral"),
            Some("cbBTC"),
            "Add loan backing in cbBTC",
        ),
        (
            Some("manage_position"),
            Some("remove_collateral"),
            Some("cbBTC"),
            "Take back loan backing in cbBTC",
        ),
        (
            Some("harvest"),
            Some("claim_rewards"),
            None,
            "Collect rewards",
        ),
        (
            Some("manage_position"),
            Some("deposit"),
            None,
            "Put money in",
        ),
        (Some("swap"), None, None, "Swap"),
        (Some("bridge"), None, None, "Move money to another network"),
        (Some("gas_top_up"), None, None, "Gas top-up"),
        (Some("erc20_transfer"), None, Some("USDC"), "Send USDC"),
        (
            Some("manage_position"),
            Some("rebalance_weights"),
            Some("ETH"),
            "Rebalance weights · ETH",
        ),
        (Some("manage_position"), None, None, "Action"),
    ];
    for (kind, action, token, want) in cases {
        let got = action_title(kind, action, token);
        assert_eq!(got, want, "{kind:?} {action:?}");
        assert!(plain(&got), "{got}");
    }
    // A token that is only an address is left out rather than shown.
    assert_eq!(
        action_title(
            Some("manage_position"),
            Some("deposit"),
            Some("0x833589fcd6edb6e08f4c7c32d4f71b54bda02913")
        ),
        "Put money in"
    );
}

#[test]
fn recorded_labels_are_re_said() {
    assert_eq!(
        title_from_label(Some("manage_position"), Some("deposit · USDC")),
        "Put in USDC"
    );
    assert_eq!(
        title_from_label(None, Some("withdraw · WETH")),
        "Take out WETH"
    );
    assert_eq!(title_from_label(Some("swap"), Some("Swap")), "Swap");
    assert_eq!(
        title_from_label(Some("gas_top_up"), Some("Gas top-up")),
        "Gas top-up"
    );
    assert_eq!(title_from_label(None, None), "Action");
    assert!(plain(&title_from_label(
        Some("harvest"),
        Some("Harvest · claim_x")
    )));
}

#[test]
fn review_reasons_become_one_plain_line() {
    assert_eq!(
        review_why("notional 400 exceeds the review threshold 250 (veto window)"),
        "Above your review line of $250 per action"
    );
    assert_eq!(
        review_why("24h deployment would reach 900 (review threshold 800, explicit approval)"),
        "Above your review line of $800 a day"
    );
    assert_eq!(
        review_why("fresh risk changed"),
        "Something changed since your agent checked it"
    );
    assert_eq!(
        review_why("retry.requires_review: …"),
        "It retries something that didn't finish"
    );
    assert_eq!(review_why("anything else"), "Your rules ask you first");
}

#[test]
fn swap_titles_name_what_is_known() {
    assert_eq!(
        swap_title(Some("300 USDC".into()), Some("NVDAc".into())),
        "Swap 300 USDC for NVDAc"
    );
    assert_eq!(swap_title(None, Some("NVDAc".into())), "Swap into NVDAc");
    assert_eq!(swap_title(Some("300 USDC".into()), None), "Swap 300 USDC");
    assert_eq!(swap_title(None, None), "Swap");
}

/// An approval reads as what it allows, never as the
/// instruction's name; other names are said in words, never raw.
#[test]
fn approvals_read_as_what_they_allow_and_no_raw_action_name_shows() {
    for kind in [Some("harvest"), Some("manage_position"), None] {
        let t = title_from_label(kind, Some("approve spender · Subscription — pro"));
        assert_eq!(t, "Allow payment for your Pro plan");
        assert!(!t.contains("spender") && !t.contains('—'), "{t}");
    }
    assert_eq!(
        title_from_label(Some("harvest"), Some("approve spender · USDC")),
        "Allow spending of USDC"
    );
    let other = title_from_label(
        Some("manage_position"),
        Some("rebalance_vault_shares · USDC"),
    );
    assert!(!other.contains('_'), "{other}");
}

/// #336: a refusal by a limit the owner can change names its Rules row; amount, transfer and
/// pace limits each have one, and a refusal that isn't a limit the owner sets has none.
#[test]
fn a_limit_refusal_names_its_rules_row() {
    use super::{place_words, rule_place};
    let key = |r: &str| rule_place(r).map(|p| p.key);
    // amounts
    assert_eq!(key("caps.per_tx"), Some("caps.per_tx"));
    assert_eq!(
        key("global.caps.daily_deployment"),
        Some("caps.daily_deployment")
    );
    assert_eq!(key("caps.per_token"), Some("caps.per_token"));
    assert_eq!(
        key("global.caps.concentration"),
        Some("caps.max_position_concentration_pct")
    );
    assert_eq!(
        key("global.caps.protocol_concentration"),
        Some("caps.max_protocol_concentration_pct")
    );
    assert_eq!(
        key("global.caps.max_group_leverage"),
        Some("caps.max_group_leverage")
    );
    // transfers
    assert_eq!(key("caps.per_target"), Some("caps.per_target"));
    assert_eq!(key("caps.per_target.unset"), Some("caps.per_target"));
    assert_eq!(key("caps.per_target_daily"), Some("caps.per_target_daily"));
    // pace
    assert_eq!(key("cadence.hourly"), Some("cadence.max_actions_per_hour"));
    assert_eq!(key("cadence.daily"), Some("cadence.max_actions_per_day"));
    // not a limit the owner can raise: no route
    for r in [
        "staleness.l1",
        "pricing.unpriceable",
        "caps.per_target_daily.unevaluable",
        "global.caps.concentration.nav_unverifiable",
        "circuit_breaker",
        "exit_only",
        "core_quote.quote_undeclared",
        "facts.reference",
        "caps.daily_deployment.unevaluable",
    ] {
        assert_eq!(key(r), None, "{r}");
    }
    assert_eq!(
        place_words(rule_place("caps.per_tx").unwrap()),
        "Rules on your Orbit page, Most it can put in one action"
    );
}

/// The page opens on exactly the keys the server names, and shows each label as named.
#[test]
fn the_page_knows_every_rule_place() {
    let nav = include_str!("web/src/console/ownerNavigation.ts");
    let model = include_str!("web/src/console/rulesModel.ts");
    let page_src = include_str!("web/src/console/RulesPage.tsx");
    let list = nav
        .split("RULE_ROUTE_KEYS = [")
        .nth(1)
        .unwrap()
        .split(']')
        .next()
        .unwrap();
    let page: Vec<&str> = list
        .split(',')
        .map(|k| k.trim().trim_matches('\''))
        .collect();
    let ours: Vec<&str> = super::RULE_PLACES.iter().map(|p| p.key).collect();
    assert_eq!(page, ours);
    for p in super::RULE_PLACES {
        let shown = match p.key {
            "perp-markets" => page_src.contains("title=\"Perp markets\""),
            "caps.per_target" => page_src.contains("'Most per transfer, by wallet'"),
            "caps.per_target_daily" => page_src.contains("'Most per day, by wallet'"),
            k => model.lines().any(|l| {
                l.contains(&format!("key:'{k}'")) && l.contains(&format!("label:'{}'", p.label))
            }),
        };
        assert!(shown, "{}", p.key);
    }
}
