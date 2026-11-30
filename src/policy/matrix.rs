//! Pure mirror of WeirollComponent._managePosition's lockdown validation
//! matrix in the module contract. Predicts what the chain would do in WALLED
//! mode so doomed transactions are explained before sending. Informational:
//! the chain remains the enforcer.

use serde::Serialize;

pub const MAX_BPS: u128 = 10_000;

#[derive(Debug, Clone)]
pub struct MatrixInput {
    pub is_debt: bool,
    /// Aggregate affected-token value change of the Safe (after - before),
    /// accounting-ccy raw units. Negative = outflow.
    pub flow_delta: i128,
    /// Position value change from sim (after - before).
    pub position_change: i128,
    pub max_increase_loss_bps: u64,
    pub max_decrease_loss_bps: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct MatrixOutcome {
    /// "min_delta" | "max_delta" | "none"
    pub check: &'static str,
    /// Taxonomy code of the revert the chain would produce, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub predicted_revert: Option<&'static str>,
    pub explanation: String,
}

fn mul_div_ceil(a: u128, num: u128, den: u128) -> u128 {
    (a * num).div_ceil(den)
}

fn mul_div_floor(a: u128, num: u128, den: u128) -> u128 {
    (a * num) / den
}

pub fn matrix_verdict(i: &MatrixInput) -> MatrixOutcome {
    let outflow = i.flow_delta < 0;
    let is_increase = i.position_change > 0;
    let abs_change = i.position_change.unsigned_abs();
    let max_loss_bps = if is_increase {
        i.max_increase_loss_bps as u128
    } else {
        i.max_decrease_loss_bps as u128
    };

    if outflow {
        let outflow_abs = i.flow_delta.unsigned_abs();
        // change != 0 && isDebt == isPositionIncrease → invalid direction
        if i.position_change != 0 && i.is_debt == is_increase {
            return MatrixOutcome {
                check: "none",
                predicted_revert: Some("invalid_position_change_direction"),
                explanation: format!(
                    "tokens flowed OUT of the Safe but the {} position value {} — the chain rejects this direction outright",
                    if i.is_debt { "debt" } else { "non-debt" },
                    if is_increase {
                        "increased"
                    } else {
                        "decreased"
                    }
                ),
            };
        }
        // minDelta: absChange must be >= ceil(outflow * (MAX_BPS - loss) / MAX_BPS)
        let min_change = mul_div_ceil(outflow_abs, MAX_BPS - max_loss_bps, MAX_BPS);
        if abs_change < min_change {
            return MatrixOutcome {
                check: "min_delta",
                predicted_revert: Some("max_value_loss_exceeded"),
                explanation: format!(
                    "outflow of {} requires a position value change of at least {} ({} bps loss tolerance), but the simulated change is {}",
                    outflow_abs, min_change, max_loss_bps, abs_change
                ),
            };
        }
        MatrixOutcome {
            check: "min_delta",
            predicted_revert: None,
            explanation: format!(
                "min-delta check passes: |change| {} >= required {} for outflow {}",
                abs_change, min_change, outflow_abs
            ),
        }
    } else {
        let inflow_abs = i.flow_delta.unsigned_abs(); // inflow or null
        if i.position_change != 0 && i.is_debt == is_increase {
            // maxDelta: absChange must be <= floor(inflow * (MAX_BPS + loss) / MAX_BPS)
            let max_change = mul_div_floor(inflow_abs, MAX_BPS + max_loss_bps, MAX_BPS);
            if abs_change > max_change {
                return MatrixOutcome {
                    check: "max_delta",
                    predicted_revert: Some("max_value_loss_exceeded"),
                    explanation: format!(
                        "position value moved by {} but only {} flowed into the Safe (max allowed change {} at {} bps) — value would leak",
                        abs_change, inflow_abs, max_change, max_loss_bps
                    ),
                };
            }
            return MatrixOutcome {
                check: "max_delta",
                predicted_revert: None,
                explanation: format!(
                    "max-delta check passes: |change| {} <= allowed {} for inflow {}",
                    abs_change, max_change, inflow_abs
                ),
            };
        }
        MatrixOutcome {
            check: "none",
            predicted_revert: None,
            explanation: "favorable move (inflow/null with favorable or zero position change) — no on-chain value check".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(is_debt: bool, flow: i128, change: i128) -> MatrixInput {
        MatrixInput {
            is_debt,
            flow_delta: flow,
            position_change: change,
            max_increase_loss_bps: 50,
            max_decrease_loss_bps: 50,
        }
    }

    // Table rows
    #[test]
    fn outflow_nondebt_decrease_reverts_direction() {
        let o = matrix_verdict(&input(false, -1_000, -100));
        assert_eq!(
            o.predicted_revert,
            Some("invalid_position_change_direction")
        );
    }

    #[test]
    fn outflow_debt_increase_reverts_direction() {
        let o = matrix_verdict(&input(true, -1_000, 100));
        assert_eq!(
            o.predicted_revert,
            Some("invalid_position_change_direction")
        );
    }

    #[test]
    fn outflow_nondebt_increase_runs_min_delta() {
        // outflow 10_000 at 50bps → min change = ceil(10_000 * 9_950 / 10_000) = 9_950
        let ok = matrix_verdict(&input(false, -10_000, 9_950));
        assert_eq!(ok.check, "min_delta");
        assert!(ok.predicted_revert.is_none());
        let bad = matrix_verdict(&input(false, -10_000, 9_949));
        assert_eq!(bad.predicted_revert, Some("max_value_loss_exceeded"));
    }

    #[test]
    fn outflow_debt_decrease_runs_min_delta() {
        // repaying debt: outflow with debt-position decrease
        let ok = matrix_verdict(&input(true, -10_000, -9_950));
        assert_eq!(ok.check, "min_delta");
        assert!(ok.predicted_revert.is_none());
    }

    #[test]
    fn inflow_nondebt_decrease_runs_max_delta() {
        // withdrew 10_000 into the Safe; position may drop at most floor(10_000*10_050/10_000)=10_050
        let ok = matrix_verdict(&input(false, 10_000, -10_050));
        assert_eq!(ok.check, "max_delta");
        assert!(ok.predicted_revert.is_none());
        let bad = matrix_verdict(&input(false, 10_000, -10_051));
        assert_eq!(bad.predicted_revert, Some("max_value_loss_exceeded"));
    }

    #[test]
    fn inflow_debt_increase_runs_max_delta() {
        // borrowing: tokens in, debt position up
        let ok = matrix_verdict(&input(true, 10_000, 10_050));
        assert_eq!(ok.check, "max_delta");
        assert!(ok.predicted_revert.is_none());
    }

    #[test]
    fn favorable_moves_have_no_check() {
        // inflow + non-debt increase (harvest-like)
        assert_eq!(matrix_verdict(&input(false, 10_000, 100)).check, "none");
        // null flow + null change (approve-style instruction) — the null-flow branch
        assert_eq!(matrix_verdict(&input(false, 0, 0)).check, "none");
        // inflow + debt decrease (favorable)
        assert_eq!(matrix_verdict(&input(true, 10_000, -100)).check, "none");
    }

    #[test]
    fn pure_outflow_predicts_max_value_loss() {
        // direct transfer out: outflow, zero position change → min-delta with
        // absChange 0 → MUST predict MaxValueLossExceeded (the reason naked
        // transfers can't pass WALLED while approvals — null flow — can).
        let o = matrix_verdict(&input(false, -10_000, 0));
        assert_eq!(o.check, "min_delta");
        assert_eq!(o.predicted_revert, Some("max_value_loss_exceeded"));
    }

    #[test]
    fn ceil_rounding_matches_contract() {
        // outflow 999 at 50 bps: ceil(999*9950/10000) = ceil(994.005) = 995
        let bad = matrix_verdict(&input(false, -999, 994));
        assert_eq!(bad.predicted_revert, Some("max_value_loss_exceeded"));
        let ok = matrix_verdict(&input(false, -999, 995));
        assert!(ok.predicted_revert.is_none());
    }
}
