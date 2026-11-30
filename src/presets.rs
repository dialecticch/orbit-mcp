//! The ruled preset columns and the block that serves them.
//!
//! This module sits outside `policy` (write-gated) because `/api/config` is served
//! by both builds. `policy::profile` consumes [`table`] for its derivations and
//! re-exports [`RiskTier`]; [`served`] projects the same cells for the wire.
//!
//! [`served`] is spec, not advice: every cell is the raw ruled column, including
//! `allow_debt` (no/no/yes). The precedence that resolves the real debt answer
//! (explicit answer > installed package requirement > this column) runs at
//! proposal time in `policy::profile::answers_with_installed` and is never
//! reflected here.

/// How aggressively the caps are sized — the D5 PRESET, by its ruled name.
///
/// The three columns and every cell in them are ALE-RULED (PRESETS-SPEC,
/// approved 2026-08-28): a value change here goes back through Ale, and the
/// `the_three_preset_columns_are_the_ruled_ones` fixture fails until it has.
#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum RiskTier {
    /// The corridor's default: the safest answer-set — NO DEBT, explicit
    /// approval on every review, fail-closed on stale or missing market data.
    #[default]
    #[serde(alias = "conservative")]
    Cautious,
    /// Middle column — NO DEBT, veto-window reviews at moderate caps.
    Balanced,
    /// The one preset that ALLOWS DEBT positions — the headline difference
    /// from the other two; everything else is magnitude. Say `allow_debt` to
    /// override in either direction on any preset.
    Active,
}

/// One preset column, verbatim from the ruled table. Money fields in basis
/// points OF THE ANCHOR B (`intended_deposit`) so the arithmetic stays
/// integral; everything else literal.
pub(crate) struct TierTable {
    pub(crate) per_tx_bps: u64,
    pub(crate) daily_bps: u64,
    /// Fleet-wide action counts, scaled with the tier like the value caps.
    pub(crate) actions_per_hour: u32,
    pub(crate) actions_per_day: u32,
    pub(crate) review_mode: &'static str,
    pub(crate) review_per_tx_bps: u64,
    pub(crate) review_daily_bps: u64,
    pub(crate) position_concentration_pct: u8,
    pub(crate) protocol_concentration_pct: u8,
    /// Set per column (1/2/3) rather than derived from the debt answer: a leverage
    /// bound of 1 is the right value for a no-debt preset, and "none" would mean no limit.
    pub(crate) group_leverage: u8,
    /// Perpetuals are allowed on every preset; this is the leverage bound (1x, 2x,
    /// 5x) as a ratio at 2 decimals, the spelling `policy::global::perp_leverage_cap`
    /// accepts. Applies on first adoption only: a revision keeps the active cap
    /// (`policy::profile::keep_active_perp_cap`).
    pub(crate) perp_leverage: &'static str,
    /// The headline risk switch: the one cell where the columns disagree on a
    /// yes/no. It answers the debt question when the profile is silent; an explicit answer wins.
    pub(crate) allow_debt: bool,
    pub(crate) exit_capacity_pct: u8,
    pub(crate) review_window_s: u64,
    pub(crate) staleness_l1_s: u32,
    pub(crate) staleness_l2_s: u32,
    pub(crate) staleness_l2_policy: &'static str,
    pub(crate) require_market_data: &'static str,
    pub(crate) breaker_bleed_threshold: &'static str,
    pub(crate) breaker_cooldown_multiple: u32,
    pub(crate) breaker_max_bleeding: u32,
    pub(crate) breaker_window_loss_bps: u32,
    pub(crate) breaker_retrip_s: u32,
}

pub(crate) const fn table(risk: RiskTier) -> TierTable {
    match risk {
        RiskTier::Cautious => TierTable {
            per_tx_bps: 1_000, // 0.10×B
            daily_bps: 2_500,  // 0.25×B
            actions_per_hour: 2,
            actions_per_day: 10,
            // Fail-closed scales with caution: every review is an explicit
            // yes, stale data closes, missing market data closes.
            review_mode: "explicit_approval",
            review_per_tx_bps: 500,  // 0.05×B
            review_daily_bps: 1_000, // 0.10×B
            position_concentration_pct: 20,
            protocol_concentration_pct: 30,
            group_leverage: 1,
            perp_leverage: "1.00",
            allow_debt: false,
            exit_capacity_pct: 5,
            review_window_s: 7_200,
            staleness_l1_s: 600,
            staleness_l2_s: 1_800,
            staleness_l2_policy: "exit_only",
            require_market_data: "yes",
            breaker_bleed_threshold: "0.3",
            breaker_cooldown_multiple: 4,
            breaker_max_bleeding: 2,
            breaker_window_loss_bps: 25,
            breaker_retrip_s: 172_800,
        },
        RiskTier::Balanced => TierTable {
            per_tx_bps: 2_500,
            daily_bps: 5_000,
            actions_per_hour: 6,
            actions_per_day: 30,
            review_mode: "veto_window",
            review_per_tx_bps: 1_000,
            review_daily_bps: 2_500,
            position_concentration_pct: 35,
            protocol_concentration_pct: 50,
            group_leverage: 2,
            perp_leverage: "2.00",
            allow_debt: false,
            exit_capacity_pct: 10,
            review_window_s: 3_600,
            staleness_l1_s: 900,
            staleness_l2_s: 3_600,
            staleness_l2_policy: "exit_only",
            require_market_data: "no",
            breaker_bleed_threshold: "0.5",
            breaker_cooldown_multiple: 4,
            breaker_max_bleeding: 3,
            breaker_window_loss_bps: 50,
            breaker_retrip_s: 86_400,
        },
        RiskTier::Active => TierTable {
            per_tx_bps: 5_000,
            daily_bps: 10_000,
            actions_per_hour: 12,
            actions_per_day: 60,
            review_mode: "veto_window",
            review_per_tx_bps: 2_500,
            review_daily_bps: 5_000,
            position_concentration_pct: 50,
            protocol_concentration_pct: 70,
            group_leverage: 3,
            perp_leverage: "5.00",
            allow_debt: true,
            exit_capacity_pct: 20,
            review_window_s: 1_800,
            staleness_l1_s: 1_800,
            staleness_l2_s: 7_200,
            // Active serializes `hold` as the signed-document label. At L2, hold and
            // exit_only have the same effect (deny increases, spare exits). The breaker stays on.
            staleness_l2_policy: "hold",
            require_market_data: "no",
            breaker_bleed_threshold: "0.7",
            breaker_cooldown_multiple: 6,
            breaker_max_bleeding: 5,
            breaker_window_loss_bps: 100,
            breaker_retrip_s: 43_200,
        },
    }
}

/// The revision marker every served block carries, so a consumer holding a stale
/// block can be told apart from one holding the current spec. Bumped alongside
/// any change to the cells.
pub const SPEC_REVISION: &str = "PRESETS-SPEC-2026-10-09";

/// The three preset columns as one serializable block, the single producer behind
/// every surface that shows preset cards.
///
/// Served byte-identically on `/api/config` and on `propose_global_mandate`'s
/// no-args interview response. Money cells are `{"bps": N}` objects, not strings:
/// a preset cell is a fraction of the intended deposit, while interview fields
/// take absolute amounts, so a pasted bare string would mis-scale silently.
pub fn served() -> serde_json::Value {
    let tiers: Vec<serde_json::Value> = [RiskTier::Cautious, RiskTier::Balanced, RiskTier::Active]
        .into_iter()
        .map(|tier| {
            let t = table(tier);
            serde_json::json!({
                // The enum's own serde name — not a second spelling of it.
                "id": serde_json::to_value(tier).expect("unit variant serializes"),
                // The wait between actions this care level sets.
                "wait_seconds": crate::setup::cooldowns::wait_for_care_level(tier),
                "values": {
                    "global.caps.per_tx": {"bps": t.per_tx_bps},
                    "global.caps.daily_deployment": {"bps": t.daily_bps},
                    "global.caps.max_position_concentration_pct": t.position_concentration_pct.to_string(),
                    "global.caps.max_protocol_concentration_pct": t.protocol_concentration_pct.to_string(),
                    "global.caps.max_group_leverage": t.group_leverage.to_string(),
                    "global.caps.max_perp_leverage": t.perp_leverage,
                    "global.caps.exit_capacity_pct": t.exit_capacity_pct.to_string(),
                    "global.cadence.max_actions_per_hour": t.actions_per_hour.to_string(),
                    "global.cadence.max_actions_per_day": t.actions_per_day.to_string(),
                    "global.review.mode": t.review_mode,
                    "global.review.above_per_tx": {"bps": t.review_per_tx_bps},
                    "global.review.above_daily": {"bps": t.review_daily_bps},
                    "global.review.window_s": t.review_window_s.to_string(),
                    // Constant across the ruled columns, but still a cell of the fixture.
                    "global.review.expiry_multiplier": "3",
                    "global.staleness.l1_after_s": t.staleness_l1_s.to_string(),
                    "global.staleness.l2_after_s": t.staleness_l2_s.to_string(),
                    "global.staleness.l2_policy": t.staleness_l2_policy,
                    "global.staleness.require_market_data": t.require_market_data,
                    "global.circuit_breaker.enabled": "yes",
                    "global.circuit_breaker.bleed_threshold": t.breaker_bleed_threshold,
                    "global.circuit_breaker.window_cooldown_multiple": t.breaker_cooldown_multiple.to_string(),
                    "global.circuit_breaker.max_bleeding_actions": t.breaker_max_bleeding.to_string(),
                    "global.circuit_breaker.max_window_loss_bps_of_nav": t.breaker_window_loss_bps.to_string(),
                    "global.circuit_breaker.retrip_escalation_window_s": t.breaker_retrip_s.to_string(),
                    // The raw column cell, never derivation-resolved (see the module doc).
                    "global.scope.allow_debt_positions": if t.allow_debt { "yes" } else { "no" },
                }
            })
        })
        .collect();
    serde_json::json!({
        "spec_revision": SPEC_REVISION,
        "money_unit": "bps_of_intended_deposit",
        "tiers": tiers,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The served block equals the ruled fixture: every expected value is a literal,
    /// never computed from `table()`. Row 24 asserts the raw column cells
    /// `no`/`no`/`yes` (not precedence-resolved) and money cells assert the exact
    /// `{"bps": N}` object. Runs in both builds.
    #[test]
    fn each_served_tier_carries_its_wait() {
        let v = served();
        let waits: Vec<u64> = v["tiers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["wait_seconds"].as_u64().unwrap())
            .collect();
        assert_eq!(waits, [600, 120, 30]);
    }

    #[test]
    fn the_served_block_is_the_ruled_fixture() {
        // (field, CAUTIOUS, BALANCED, ACTIVE), one row per row of the spec table.
        let ruled: &[(&str, &str, &str, &str)] = &[
            ("global.caps.per_tx", "1000", "2500", "5000"),
            ("global.caps.daily_deployment", "2500", "5000", "10000"),
            (
                "global.caps.max_position_concentration_pct",
                "20",
                "35",
                "50",
            ),
            (
                "global.caps.max_protocol_concentration_pct",
                "30",
                "50",
                "70",
            ),
            ("global.caps.max_group_leverage", "1", "2", "3"),
            // Perps allowed on every preset; the column is the leverage bound.
            ("global.caps.max_perp_leverage", "1.00", "2.00", "5.00"),
            ("global.caps.exit_capacity_pct", "5", "10", "20"),
            ("global.cadence.max_actions_per_hour", "2", "6", "12"),
            ("global.cadence.max_actions_per_day", "10", "30", "60"),
            (
                "global.review.mode",
                "explicit_approval",
                "veto_window",
                "veto_window",
            ),
            ("global.review.above_per_tx", "500", "1000", "2500"),
            ("global.review.above_daily", "1000", "2500", "5000"),
            ("global.review.window_s", "7200", "3600", "1800"),
            ("global.review.expiry_multiplier", "3", "3", "3"),
            ("global.staleness.l1_after_s", "600", "900", "1800"),
            ("global.staleness.l2_after_s", "1800", "3600", "7200"),
            (
                "global.staleness.l2_policy",
                "exit_only",
                "exit_only",
                "hold",
            ),
            ("global.staleness.require_market_data", "yes", "no", "no"),
            ("global.circuit_breaker.enabled", "yes", "yes", "yes"),
            (
                "global.circuit_breaker.bleed_threshold",
                "0.3",
                "0.5",
                "0.7",
            ),
            (
                "global.circuit_breaker.window_cooldown_multiple",
                "4",
                "4",
                "6",
            ),
            ("global.circuit_breaker.max_bleeding_actions", "2", "3", "5"),
            (
                "global.circuit_breaker.max_window_loss_bps_of_nav",
                "25",
                "50",
                "100",
            ),
            (
                "global.circuit_breaker.retrip_escalation_window_s",
                "172800",
                "86400",
                "43200",
            ),
            // The raw column cells, not precedence-resolved.
            ("global.scope.allow_debt_positions", "no", "no", "yes"),
        ];
        let money: std::collections::BTreeSet<&str> = [
            "global.caps.per_tx",
            "global.caps.daily_deployment",
            "global.review.above_per_tx",
            "global.review.above_daily",
        ]
        .into();

        let v = served();
        // A stale-tab consumer distinguishes revisions by this marker, so it is pinned to the exact string.
        assert_eq!(v["spec_revision"], "PRESETS-SPEC-2026-10-09");
        assert_eq!(v["money_unit"], "bps_of_intended_deposit");

        let tiers = v["tiers"].as_array().expect("tiers is an array");
        let ids: Vec<&str> = tiers
            .iter()
            .map(|t| t["id"].as_str().expect("tier id"))
            .collect();
        assert_eq!(
            ids,
            ["cautious", "balanced", "active"],
            "the columns, in the spec's order, under the enum's serde names"
        );

        for (col, tier) in tiers.iter().enumerate() {
            let values = tier["values"].as_object().expect("values object");
            // Key-set equality in both directions: a served cell the fixture does not
            // rule fails just as a ruled cell the block drops does.
            let served_keys: std::collections::BTreeSet<&str> =
                values.keys().map(String::as_str).collect();
            let ruled_keys: std::collections::BTreeSet<&str> = ruled.iter().map(|r| r.0).collect();
            assert_eq!(served_keys, ruled_keys, "one cell per ruled row, exactly");

            for row in ruled {
                let expected = [row.1, row.2, row.3][col];
                let got = &values[row.0];
                if money.contains(row.0) {
                    let bps: u64 = expected.parse().expect("ruled money literal");
                    assert_eq!(
                        got,
                        &serde_json::json!({ "bps": bps }),
                        "`{}` ({}) must be the ruled bps as the object shape",
                        row.0,
                        ids[col],
                    );
                } else {
                    assert_eq!(
                        got,
                        &serde_json::json!(expected),
                        "`{}` ({}) must be the ruled literal",
                        row.0,
                        ids[col],
                    );
                }
            }
        }
    }
}
