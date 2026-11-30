//! The mandate interview: how a mandate gets POPULATED (never how it gets
//! enforced). Orbit bundles a default interview covering every mandate field;
//! packages can override it with their own interview.md.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::{
    error::{Error, Result},
    policy::mandate::{
        Cadence, Caps, L2Policy, Mandate, MandateHeader, Review, ReviewMode, Scope, Staleness,
        validate_mandate,
    },
};

#[derive(Debug, Clone, Serialize)]
pub struct InterviewQuestion {
    pub id: String,
    pub question: String,
    pub field: String,
    /// amount | integer | percent | bool | choice | list
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub choices: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    pub help: String,
}

fn q(
    id: &str,
    question: &str,
    field: &str,
    kind: &str,
    default: Option<&str>,
    help: &str,
) -> InterviewQuestion {
    InterviewQuestion {
        id: id.into(),
        question: question.into(),
        field: field.into(),
        kind: kind.into(),
        choices: None,
        default: default.map(String::from),
        help: help.into(),
    }
}

/// Generic DCA/portfolio interview covering EVERY mandate field.
pub fn default_interview() -> Vec<InterviewQuestion> {
    let mut v = vec![
        q(
            "per_tx",
            "What is the most a single transaction should ever move? (accounting currency, e.g. USDC)",
            "caps.per_tx",
            "amount",
            None,
            "Hard per-transaction cap. Any single action above this is refused outright.",
        ),
        q(
            "daily_deployment",
            "How much may be deployed into positions in any rolling 24 hours? Note: a swap followed by a redeposit (a DCA hop) counts TWICE — once per transaction.",
            "caps.daily_deployment",
            "amount",
            None,
            "Counts position increases and swaps out of idle. Exits never consume this budget. A swap-then-deposit sequence consumes it twice (conservative; candidate for netting in a future mandate version).",
        ),
        q(
            "concentration_pct",
            "What is the maximum share of the portfolio a single position may reach? (percent, empty = no limit)",
            "caps.max_position_concentration_pct",
            "percent",
            None,
            "Checked when increasing a position, against NAV after the action. Empty means NO LIMIT — an empty answer never becomes a hidden default.",
        ),
        q(
            "exit_capacity_pct",
            "At most what percentage of a position's 24h exit capacity may your position represent? (curator feed required; default 25)",
            "caps.exit_capacity_pct",
            "percent",
            Some("25"),
            "The mark-to-exit gate. If your curator publishes a 24h exit-capacity estimate, an increase is refused when the resulting position would exceed this share of it. A position you cannot exit within a day is not a position you own at the size you think you do. No estimate published => the gate passes with a warning.",
        ),
        q(
            "actions_per_hour",
            "How many actions per hour at most?",
            "cadence.max_actions_per_hour",
            "integer",
            Some("4"),
            "All write executions count. This doubles as the gas-runaway guard.",
        ),
        q(
            "actions_per_day",
            "How many actions per day at most?",
            "cadence.max_actions_per_day",
            "integer",
            Some("12"),
            "Daily cadence ceiling.",
        ),
        q(
            "review_mode",
            "How should above-threshold actions be reviewed: veto_window (you get time to object, then it executes) or explicit_approval (nothing executes until you approve)?",
            "review.mode",
            "choice",
            Some("veto_window"),
            "The review rail guards against agent misjudgment, not malice (caps and WALLED bound malice). veto_window fits ongoing strategies; explicit_approval fits maximum control. \"none\" is only allowed in WALLED mode.",
        ),
        q(
            "review_above_per_tx",
            "Above what single-transaction size should an action be subject to review?",
            "review.above_per_tx",
            "amount",
            None,
            "Actions above this create a pending review item. Mandatory in OPEN/FENCED mode.",
        ),
        q(
            "review_above_daily",
            "Above what total daily deployment should further actions be subject to review?",
            "review.above_daily",
            "amount",
            None,
            "Once 24h deployment would cross this, further deployments create review items.",
        ),
        q(
            "review_window_s",
            "How long should your objection window be, in seconds? (veto_window mode)",
            "review.window_s",
            "integer",
            Some("14400"),
            "veto_window: the action executes automatically after this window unless you object. explicit_approval: items expire after 6x this.",
        ),
        q(
            "review_quiet_hours",
            "During which hours should the review clock pause? (HH:MM-HH:MM local, empty for none)",
            "review.quiet_hours",
            "string",
            Some(""),
            "The veto-window clock stops during these hours so nothing resolves while you sleep.",
        ),
        q(
            "staleness_l1",
            "After how many seconds of stale market data should new position increases stop? ",
            "staleness.l1_after_s",
            "integer",
            Some("3600"),
            "L1 staleness: no increases; rebalancing/exits still allowed.",
        ),
        q(
            "staleness_l2",
            "After how many seconds of stale data should the machine go L2 (no increases; exits still run)?",
            "staleness.l2_after_s",
            "integer",
            Some("21600"),
            "L2: no position increases or harvests. Exits, repayments and closes still run (Invariant 2).",
        ),
        // POLARITY RULE: every question is phrased in its field's OWN polarity
        // (the answer maps to the field with no negation).
        q(
            "breaker_bleed_threshold",
            "At what fraction of an action's ALLOWED max loss should it count as a 'bleeding' action? (0-1, default 0.5 = half the allowance)",
            "circuit_breaker.bleed_threshold",
            "number",
            Some("0.5"),
            "Loss circuit breaker. Each executed action's realized loss is compared to what the chain would have allowed (maxLossBps x notional); at or above this fraction the action counts as bleeding. Lower = more sensitive.",
        ),
        q(
            "breaker_max_bleeding",
            "How many bleeding actions within the detection window should TRIP the breaker?",
            "circuit_breaker.max_bleeding_actions",
            "integer",
            Some("3"),
            "Strikes trigger. Tripped = increases and outbound swaps are denied; exits into the accounting currency stay allowed (derisking never locks).",
        ),
        q(
            "breaker_window_loss_bps",
            "How much TOTAL realized loss within the window should trip the breaker, in bps of NAV?",
            "circuit_breaker.max_window_loss_bps_of_nav",
            "integer",
            Some("150"),
            "Cumulative trigger: catches many small cuts that each stay under the per-action radar. 150 = 1.5% of NAV.",
        ),
        q(
            "breaker_window_multiple",
            "How long should the detection window be, as a multiple of the machine's on-chain cooldown?",
            "circuit_breaker.window_cooldown_multiple",
            "integer",
            Some("20"),
            "Window = multiple x instrCooldownDuration (read from chain). Larger = longer memory. Short on-chain cooldowns require a proportionally larger multiple: at a 6s cooldown the default 20 gives a 120s window — far too short to catch a bleed pattern. Size the multiple so the window covers at least ~15-20 minutes (6s cooldown => multiple ~200).",
        ),
        q(
            "allow_debt",
            "May the agent open or increase DEBT (borrow) positions? (yes/no — yes sets scope.allow_debt_positions = true)",
            "scope.allow_debt_positions",
            "bool",
            Some("no"),
            "'no' denies opening or increasing debt positions, and is the default. Exits/deleveraging are always allowed either way.",
        ),
        q(
            "denied_ids",
            "Any position ids the agent must never touch? (comma-separated, empty for none)",
            "scope.denied_position_ids",
            "list",
            Some(""),
            "Denied positions are untouchable in BOTH directions.",
        ),
    ];
    v.push(InterviewQuestion {
        id: "l2_policy".into(),
        question: "When data is severely stale (L2), which label should the signed document use?".into(),
        field: "staleness.l2_policy".into(),
        kind: "choice".into(),
        choices: Some(vec!["hold".into(), "exit_only".into()]),
        default: Some("hold".into()),
        help: "hold and exit_only currently have the same L2 effect: both deny increases and harvests, and both spare exits, repayments and closes (Invariant 2). The values remain distinct in the signed TOML.".into(),
    });
    v.push(InterviewQuestion {
        id: "require_market_data".into(),
        question: "Require a live market-data feed before deploying? (yes/no)".into(),
        field: "staleness.require_market_data".into(),
        kind: "bool".into(),
        choices: None,
        default: Some("no".into()),
        help:
            "If yes, an UNGOVERNED position with no curator feed is treated as L2 (no increases; exits still run). A GOVERNED feed that has never been polled is always L2, even when this is no."
                .into(),
    });
    v
}

fn get<'a>(answers: &'a BTreeMap<String, String>, id: &str) -> Option<&'a str> {
    answers.get(id).map(|s| s.trim()).filter(|s| !s.is_empty())
}

fn parse_bool(s: &str) -> Result<bool> {
    match s.to_ascii_lowercase().as_str() {
        "yes" | "true" | "y" => Ok(true),
        "no" | "false" | "n" => Ok(false),
        other => Err(Error::InvalidParams(format!(
            "expected yes/no, got `{}`",
            other
        ))),
    }
}

/// Convert interview answers (keyed by question id) into a validated mandate
/// proposal. Every answer maps to its field in the SAME polarity, with no
/// negations.
pub fn mandate_from_answers(
    machine: &str,
    answers: &BTreeMap<String, String>,
    active_version: u64,
    operating_mode: &str,
) -> Result<Mandate> {
    let need = |id: &str| {
        get(answers, id)
            .ok_or_else(|| Error::InvalidParams(format!("interview answer `{}` is required", id)))
    };

    // Review answers.
    let review = match (
        get(answers, "review_above_per_tx"),
        get(answers, "review_above_daily"),
    ) {
        (Some(a), Some(b)) => {
            let mode = match get(answers, "review_mode").unwrap_or("veto_window") {
                "none" => ReviewMode::None,
                "veto_window" => ReviewMode::VetoWindow,
                "explicit_approval" => ReviewMode::ExplicitApproval,
                other => {
                    return Err(Error::InvalidParams(format!(
                        "review_mode must be none|veto_window|explicit_approval, got `{other}`"
                    )));
                }
            };
            Some(Review {
                mode,
                above_per_tx: a.into(),
                above_daily: b.into(),
                window_s: get(answers, "review_window_s")
                    .unwrap_or("14400")
                    .parse()
                    .map_err(|e| Error::InvalidParams(format!("review_window_s: {e}")))?,
                quiet_hours: get(answers, "review_quiet_hours")
                    .filter(|s| !s.is_empty())
                    .map(String::from),
                expiry_multiplier: 3,
            })
        }
        (None, None) => None,
        _ => {
            return Err(Error::InvalidParams(
                "review_above_per_tx and review_above_daily must be answered together".into(),
            ));
        }
    };

    let m = Mandate {
        mandate: MandateHeader {
            version: active_version + 1,
            machine: machine.to_string(),
            activated_at: None,
            caps_unvalidated: None, // set at activation, never at proposal
        },
        caps: Caps {
            per_tx: need("per_tx")?.to_string(),
            per_token: BTreeMap::new(),
            per_target: BTreeMap::new(),
            per_target_daily: BTreeMap::new(),
            daily_deployment: need("daily_deployment")?.to_string(),
            // Empty means NO LIMIT, exactly as the question promises; a blank
            // answer never becomes a hidden cap.
            max_position_concentration_pct: match get(answers, "concentration_pct") {
                Some(s) => Some(
                    s.parse()
                        .map_err(|e| Error::InvalidParams(format!("concentration_pct: {}", e)))?,
                ),
                None => None,
            },
            exit_capacity_pct: match get(answers, "exit_capacity_pct") {
                Some(s) => s
                    .parse()
                    .map_err(|e| Error::InvalidParams(format!("exit_capacity_pct: {}", e)))?,
                None => Caps::default_exit_capacity_pct(),
            },
        },
        cadence: Cadence {
            max_actions_per_hour: get(answers, "actions_per_hour")
                .unwrap_or("4")
                .parse()
                .map_err(|e| Error::InvalidParams(format!("actions_per_hour: {}", e)))?,
            max_actions_per_day: get(answers, "actions_per_day")
                .unwrap_or("12")
                .parse()
                .map_err(|e| Error::InvalidParams(format!("actions_per_day: {}", e)))?,
        },
        staleness: Staleness {
            l1_after_s: get(answers, "staleness_l1")
                .unwrap_or("3600")
                .parse()
                .map_err(|e| Error::InvalidParams(format!("staleness_l1: {}", e)))?,
            l2_after_s: get(answers, "staleness_l2")
                .unwrap_or("21600")
                .parse()
                .map_err(|e| Error::InvalidParams(format!("staleness_l2: {}", e)))?,
            l2_policy: {
                let raw = get(answers, "l2_policy").unwrap_or("hold");
                L2Policy::from_wire(raw).ok_or_else(|| {
                    Error::InvalidParams(format!("l2_policy must be hold|exit_only, got `{raw}`"))
                })?
            },
            require_market_data: get(answers, "require_market_data")
                .map(parse_bool)
                .transpose()?
                .unwrap_or(false),
        },
        review,
        confirm: None,
        g1_circuit_breaker_disabled: false,
        g1_overlay_scope_error: None,
        circuit_breaker: {
            // Same polarity as the questions; absent answers use defaults.
            let mut cb = crate::policy::bleed::CircuitBreaker::default();
            if let Some(v) = get(answers, "breaker_bleed_threshold") {
                cb.bleed_threshold = v
                    .parse()
                    .map_err(|e| Error::InvalidParams(format!("breaker_bleed_threshold: {e}")))?;
            }
            if let Some(v) = get(answers, "breaker_max_bleeding") {
                cb.max_bleeding_actions = v
                    .parse()
                    .map_err(|e| Error::InvalidParams(format!("breaker_max_bleeding: {e}")))?;
            }
            if let Some(v) = get(answers, "breaker_window_loss_bps") {
                cb.max_window_loss_bps_of_nav = v
                    .parse()
                    .map_err(|e| Error::InvalidParams(format!("breaker_window_loss_bps: {e}")))?;
            }
            if let Some(v) = get(answers, "breaker_window_multiple") {
                cb.window_cooldown_multiple = v
                    .parse()
                    .map_err(|e| Error::InvalidParams(format!("breaker_window_multiple: {e}")))?;
            }
            Some(cb)
        },
        scope: Scope {
            // Same polarity as the question, which asks MAY. Default false =
            // deny: an unanswered question never grants permission to borrow.
            allow_debt_positions: get(answers, "allow_debt")
                .map(parse_bool)
                .transpose()?
                .unwrap_or(false),
            denied_position_ids: get(answers, "denied_ids")
                .map(|s| {
                    s.split(',')
                        .map(|x| x.trim().to_string())
                        .filter(|x| !x.is_empty())
                        .collect()
                })
                .unwrap_or_default(),
        },
    };
    validate_mandate(&m, operating_mode)?;
    // New or changed rules only; signed rules keep loading.
    crate::policy::mandate::refuse_unworkable(
        m.effective_review().as_ref(),
        m.circuit_breaker.as_ref(),
    )?;
    Ok(m)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answers() -> BTreeMap<String, String> {
        [
            ("per_tx", "500"),
            ("daily_deployment", "2000"),
            ("concentration_pct", "25"),
            ("actions_per_hour", "4"),
            ("actions_per_day", "12"),
            ("review_mode", "veto_window"),
            ("review_above_per_tx", "250"),
            ("review_above_daily", "1000"),
            ("allow_debt", "no"),
            ("denied_ids", ""),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
    }

    /// Every bool answer lands in its mandate field UNCHANGED: yes => true,
    /// no => false, no negation anywhere.
    #[test]
    fn bool_answers_map_without_negation() {
        for ans in ["yes", "no"] {
            let expected = ans == "yes";
            let mut answers = answers();
            answers.insert("allow_debt".into(), ans.into());
            answers.insert("require_market_data".into(), ans.into());
            let m = mandate_from_answers("demo", &answers, 0, "WALLED").unwrap();
            assert_eq!(
                m.scope.allow_debt_positions, expected,
                "allow_debt answered {ans}"
            );
            assert_eq!(
                m.staleness.require_market_data, expected,
                "require_market_data answered {ans}"
            );
        }
        // The question TEXT carries its field's polarity: deny-fields ask
        // about denying.
        for q_ in default_interview() {
            if q_.field.contains("deny") {
                assert!(
                    q_.question.to_lowercase().contains("denied")
                        || q_.question.to_lowercase().contains("deny"),
                    "question for {} must be phrased in deny-polarity: {}",
                    q_.field,
                    q_.question
                );
            }
        }
    }

    /// A proposal's TOML is the COMPLETE mandate: scope and staleness sections
    /// serialize even when every value is a default.
    #[test]
    fn proposal_toml_is_the_complete_mandate() {
        let m = mandate_from_answers("demo", &answers(), 0, "WALLED").unwrap();
        let toml_s = toml::to_string_pretty(&m).unwrap();
        for needle in [
            "[caps]",
            "[cadence]",
            "[staleness]",
            "[scope]",
            "allow_debt_positions",
            "l2_policy",
            "require_market_data",
        ] {
            assert!(
                toml_s.contains(needle),
                "complete mandate must contain {needle}:\n{toml_s}"
            );
        }
    }

    #[test]
    fn default_interview_covers_every_mandate_field() {
        let fields: Vec<String> = default_interview().into_iter().map(|q| q.field).collect();
        for expected in [
            "caps.per_tx",
            "caps.daily_deployment",
            "caps.max_position_concentration_pct",
            "cadence.max_actions_per_hour",
            "cadence.max_actions_per_day",
            "staleness.l1_after_s",
            "staleness.l2_after_s",
            "staleness.l2_policy",
            "staleness.require_market_data",
            "review.mode",
            "review.above_per_tx",
            "review.above_daily",
            "review.window_s",
            "scope.allow_debt_positions",
            "scope.denied_position_ids",
        ] {
            assert!(
                fields.iter().any(|f| f == expected),
                "missing interview coverage for {}",
                expected
            );
        }
    }

    /// The default interview produces a valid, activatable mandate (OPEN mode
    /// => review thresholds mandatory and present).
    #[test]
    fn interview_default_produces_activatable_mandate_for_open_mode() {
        let m = mandate_from_answers("uniswap-x-filler", &answers(), 0, "OPEN").unwrap();
        assert_eq!(m.mandate.version, 1);
        assert!(
            m.mandate.activated_at.is_none(),
            "activation timestamp is the owner's, not the proposal's"
        );
        assert!(m.review.is_some());
        assert!(m.confirm.is_none());
        assert!(
            !m.scope.allow_debt_positions,
            "allow_debt=no maps to deny WITHOUT negation"
        );
    }

    #[test]
    fn open_mode_requires_review_answers() {
        let mut a = answers();
        a.remove("review_above_per_tx");
        a.remove("review_above_daily");
        assert!(mandate_from_answers("m", &a, 0, "OPEN").is_err());
        // WALLED tolerates omission
        let m = mandate_from_answers("m", &a, 0, "WALLED").unwrap();
        assert!(m.review.is_none());
        assert!(m.confirm.is_none());
    }

    #[test]
    fn defaults_fill_unanswered_optionals() {
        let mut a = answers();
        a.remove("actions_per_hour");
        a.remove("concentration_pct");
        let m = mandate_from_answers("m", &a, 2, "OPEN").unwrap();
        assert_eq!(m.mandate.version, 3);
        assert_eq!(m.cadence.max_actions_per_hour, 4);
        assert_eq!(
            m.caps.max_position_concentration_pct, None,
            "empty concentration means NO LIMIT, never a hidden default (live finding)"
        );
    }

    /// A review threshold at (or above) its hard cap makes the review rail
    /// dead; the interview refuses the contradiction, per-tx AND daily.
    #[test]
    fn review_threshold_at_or_above_cap_is_refused() {
        let review_answers = |per_tx: &str, daily: &str| {
            let mut a = answers();
            a.remove("review_above_per_tx");
            a.remove("review_above_daily");
            a.insert("review_above_per_tx".into(), per_tx.into());
            a.insert("review_above_daily".into(), daily.into());
            a
        };
        // per_tx cap = 500, daily cap = 2000 (from answers()).
        let err = mandate_from_answers("m", &review_answers("500", "1000"), 0, "OPEN").unwrap_err();
        assert!(err.to_string().contains("review.above_per_tx"), "{err}");
        let err = mandate_from_answers("m", &review_answers("250", "2000"), 0, "OPEN").unwrap_err();
        assert!(err.to_string().contains("review.above_daily"), "{err}");
        // Strictly below both caps is fine.
        assert!(mandate_from_answers("m", &review_answers("250", "1000"), 0, "OPEN").is_ok());
    }
}
