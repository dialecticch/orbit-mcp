//! Whether a refusal comes from a limit or rule that was measured, or from something Orbit couldn't
//! read or work out. Every rule a refusal can name is in one of the two lists; the test below reads
//! the rules' own source for names that are in neither.

/// Endings that say a figure is missing, whatever rule they follow.
const NOT_MEASURED_ENDS: [&str; 9] = [
    "nav_unknown",
    "unverifiable",
    "unevaluable",
    "nav_unverifiable",
    "nav_unread_safe",
    "nav_stale_safe",
    "stale_holder",
    "group_unreadable",
    "group_unverifiable",
];

const NOT_MEASURED: [&str; 9] = [
    "pricing.unpriceable",
    "mandate.unparseable_cap",
    "mandate.unparseable_review_threshold",
    "packages.records_unreadable",
    "circuit_breaker.unmeasured",
    "facts.reference",
    // Without current data from the curator nothing is added, whatever the amount.
    "severity.no_verified_data",
    "staleness.l1",
    "staleness.l2",
];

const MEASURED: [&str; 31] = [
    "cadence.daily",
    "cadence.hourly",
    "caps.concentration",
    "caps.concentration.nav_non_positive",
    "caps.daily_deployment",
    "caps.per_target",
    "caps.per_target.unset",
    "caps.per_target_daily",
    "caps.per_tx",
    "chains.max_nav_allocation_pct",
    "direction.conflicting_egress",
    "direction.egress_not_increase",
    "direction.undeclared_egress",
    "feed.capacity",
    "feed.exit_capacity",
    "global.caps.concentration",
    "global.caps.concentration.nav_non_positive",
    "global.caps.max_group_leverage",
    "global.caps.max_perp_leverage",
    "global.caps.max_perp_leverage.from_group_leverage",
    "global.caps.max_perp_leverage.per_dex",
    "global.caps.protocol_concentration",
    "global.caps.protocol_concentration.nav_non_positive",
    "global.overlay_scope",
    "ops.claim_rewards",
    "scope.allow_debt_positions",
    "scope.denied_position_ids",
    "severity.caution",
    "severity.curator_exit_only",
    "severity.held",
    "circuit_breaker",
];

/// `false` also for a rule this list doesn't know: then nobody is told that a limit said no.
pub fn is_measured(rule: &str) -> bool {
    let end = rule.rsplit('.').next().unwrap_or(rule);
    !NOT_MEASURED_ENDS.contains(&end) && !NOT_MEASURED.contains(&rule) && MEASURED.contains(&rule)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Notes in `rules_evaluated`, and rules that only ask the owner: no refusal names them.
    const NEVER_REFUSE: [&str; 7] = [
        "cadence.exit_exempt",
        "caps.concentration.debt_exempt",
        "global.caps.leverage.spot_exempt",
        "global.direction.exit_exempt",
        "global.nav.conservative",
        "review.above_daily",
        "review.above_per_tx",
    ];

    #[test]
    fn every_rule_in_the_source_is_in_one_list() {
        let sources = [
            include_str!("engine.rs"),
            include_str!("global_eval.rs"),
            include_str!("overlay_scope.rs"),
        ];
        let families = [
            "cadence.",
            "caps.",
            "chains.",
            "circuit_breaker.",
            "concentration.",
            "direction.",
            "facts.",
            "feed.",
            "global.",
            "mandate.",
            "ops.",
            "packages.",
            "pricing.",
            "review.",
            "scope.",
            "severity.",
            "staleness.",
        ];
        let mut seen = 0;
        for source in sources {
            let prod = source.split("\n#[cfg(test)]\nmod ").next().unwrap();
            for text in prod.split('"') {
                let name = text
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '.');
                if !name || text.ends_with('.') || !families.iter().any(|f| text.starts_with(f)) {
                    continue;
                }
                seen += 1;
                let end = text.rsplit('.').next().unwrap();
                let known = NOT_MEASURED_ENDS.contains(&end)
                    || NOT_MEASURED.contains(&text)
                    || MEASURED.contains(&text)
                    || NEVER_REFUSE.contains(&text);
                assert!(known, "`{text}` is in no list");
            }
        }
        assert!(seen > 40, "{seen}");
    }

    #[test]
    fn a_missing_figure_is_no_limit() {
        for rule in [
            "global.caps.concentration.stale_holder",
            "global.caps.protocol_concentration.group_unreadable",
            "chains.max_nav_allocation_pct.nav_stale_safe",
            "global.caps.concentration.nav_unread_safe",
            "caps.per_target.unevaluable",
            "pricing.unpriceable",
            "a.rule.nobody.listed",
        ] {
            assert!(!is_measured(rule), "{rule}");
        }
        for rule in ["caps.per_tx", "caps.daily_deployment", "severity.caution"] {
            assert!(is_measured(rule), "{rule}");
        }
    }
}
