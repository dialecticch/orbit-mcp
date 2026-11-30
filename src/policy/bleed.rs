//! Loss circuit breaker: the shared detection core.
//!
//! On-chain cooldowns cannot bound cumulative loss, so cumulative defense is
//! detection: a pure function over (observations, now, params) → state. Two
//! consumers run it: the policy engine (denies increases and outbound swaps for a
//! bleeding agent) and the standalone guardian watchdog (pauses the module for any
//! operator, including a leaked key).
//!
//! Purity contract: no clocks, no I/O, integer math at decision time.
//!
//! The detection window is `window_cooldown_multiple × instrCooldownDuration` with
//! no lower bound in seconds, so mandates on short-cooldown machines must set a
//! proportionally larger multiple (6 s cooldown ⇒ multiple ≈ 200 for a ~20-minute
//! window).

use alloy::primitives::U256;
use serde::{Deserialize, Serialize};

/// `[circuit_breaker]` params — shared by the mandate schema (consumer A)
/// and the watchdog config (consumer B). Defaults apply when the section is
/// absent, so pre-v0.2 mandates parse unchanged.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CircuitBreaker {
    /// An action is "bleeding" when realized_loss / max_allowed_loss ≥ this.
    /// Profitable actions have ratio 0.
    #[serde(default = "CircuitBreaker::default_bleed_threshold")]
    pub bleed_threshold: f64,
    /// Rolling window = this × the module's instrCooldownDuration.
    #[serde(default = "CircuitBreaker::default_window_cooldown_multiple")]
    pub window_cooldown_multiple: u32,
    /// TRIP (strikes): this many bleeding actions within the window.
    #[serde(default = "CircuitBreaker::default_max_bleeding_actions")]
    pub max_bleeding_actions: u32,
    /// TRIP (cumulative): total realized loss within the window ≥ this many
    /// bps of NAV — catches many small cuts under the per-action radar.
    /// (The watchdog, which cannot compute NAV, derives its absolute
    /// threshold from its own config instead — same core, consumer-derived
    /// denominator.)
    #[serde(default = "CircuitBreaker::default_max_window_loss_bps_of_nav")]
    pub max_window_loss_bps_of_nav: u32,
    /// A re-trip within this window of a previous trip escalates: automatic
    /// reset is disabled and an explicit owner reset is required. At least
    /// [`RETRIP_ESCALATION_MIN_S`].
    #[serde(default = "CircuitBreaker::default_retrip_escalation_window_s")]
    pub retrip_escalation_window_s: u64,
}

/// The shortest re-trip escalation window. Below it (0 included) a re-trip would
/// count trips in an empty range and never wait for the owner. Served on the
/// interview field (`minimum`). Refused only on rules being proposed or changed
/// ([`crate::policy::mandate::refuse_unworkable`]); rules already signed keep
/// loading, with a health_check advisory.
pub const RETRIP_ESCALATION_MIN_S: u64 = 5;

impl CircuitBreaker {
    fn default_bleed_threshold() -> f64 {
        0.5
    }
    fn default_window_cooldown_multiple() -> u32 {
        20
    }
    fn default_max_bleeding_actions() -> u32 {
        3
    }
    fn default_max_window_loss_bps_of_nav() -> u32 {
        150
    }
    fn default_retrip_escalation_window_s() -> u64 {
        86_400
    }

    /// Threshold as integer bps for float-free comparisons (0.5 → 5000).
    pub fn bleed_threshold_bps(&self) -> u64 {
        (self.bleed_threshold * 10_000.0)
            .round()
            .clamp(1.0, 10_000.0) as u64
    }

    pub fn window_s(&self, cooldown_s: u64) -> u64 {
        (self.window_cooldown_multiple as u64).saturating_mul(cooldown_s.max(1))
    }

    pub fn validate(&self) -> Result<(), String> {
        if !(self.bleed_threshold > 0.0 && self.bleed_threshold <= 1.0) {
            return Err(format!(
                "circuit_breaker.bleed_threshold must be in (0, 1], got {}",
                self.bleed_threshold
            ));
        }
        if self.window_cooldown_multiple == 0 {
            return Err("circuit_breaker.window_cooldown_multiple must be ≥ 1".into());
        }
        if self.max_bleeding_actions == 0 {
            return Err("circuit_breaker.max_bleeding_actions must be ≥ 1".into());
        }
        Ok(())
    }
}

impl Default for CircuitBreaker {
    fn default() -> Self {
        Self {
            bleed_threshold: Self::default_bleed_threshold(),
            window_cooldown_multiple: Self::default_window_cooldown_multiple(),
            max_bleeding_actions: Self::default_max_bleeding_actions(),
            max_window_loss_bps_of_nav: Self::default_max_window_loss_bps_of_nav(),
            retrip_escalation_window_s: Self::default_retrip_escalation_window_s(),
        }
    }
}

/// One executed action's realized outcome, in accounting-currency raw units.
/// `realized_loss_raw` is 0 for profitable actions; `max_allowed_loss_raw`
/// is the applicable maxLossBps × the action's notional.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Observation {
    pub ts_unix: i64,
    /// tx hash or idempotency key — whatever lets a human find the action.
    pub ref_id: String,
    /// "swap" | "increase" | "decrease" | … (labeling only; the core does
    /// not branch on kind).
    pub kind: String,
    pub realized_loss_raw: U256,
    pub max_allowed_loss_raw: U256,
}

impl Observation {
    /// bleeding ⇔ realized/allowed ≥ threshold, integer math:
    /// realized × 10 000 ≥ threshold_bps × allowed. Zero-allowed
    /// observations (unpriceable notional) can never be "bleeding" —
    /// consumers must not fabricate an allowance.
    pub fn is_bleeding(&self, threshold_bps: u64) -> bool {
        if self.max_allowed_loss_raw.is_zero() || self.realized_loss_raw.is_zero() {
            return false;
        }
        self.realized_loss_raw * U256::from(10_000u64)
            >= self.max_allowed_loss_raw * U256::from(threshold_bps)
    }
}

/// Why the breaker tripped — carried into policy denials, events, the owner
/// page, and the watchdog webhook.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TripEvidence {
    pub reason: String,
    /// "strikes" | "cumulative" | "accumulated"
    pub trigger: String,
    pub window_s: u64,
    /// The offending observations (all bleeding ones for strikes; every
    /// lossy one for cumulative).
    pub actions: Vec<Observation>,
    pub total_window_loss_raw: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum BleedState {
    Ok,
    /// At least one bleeding action in the window (WARN — digest-worthy,
    /// never blocking).
    Warned {
        bleeding_in_window: u32,
        last_ref: String,
    },
    Tripped {
        evidence: TripEvidence,
    },
}

impl BleedState {
    pub fn is_tripped(&self) -> bool {
        matches!(self, BleedState::Tripped { .. })
    }
}

/// The breaker state for an agent or owner to read. The raw
/// accounting-currency integers (`*_raw`) are replaced by plain amounts
/// ("12.50") using the currency's decimals; with no decimals known the
/// amounts are left out rather than shown as wei. Pure.
pub fn display_state(state: &BleedState, decimals: Option<u8>) -> serde_json::Value {
    let mut v = serde_json::to_value(state).unwrap_or_default();
    let plain = |raw: &serde_json::Value| -> Option<String> {
        let d = decimals?;
        let n: U256 = raw.as_str()?.parse().ok()?;
        Some(crate::portfolio::humanize_u256(n, d))
    };
    let Some(ev) = v.get_mut("evidence").and_then(|e| e.as_object_mut()) else {
        return v;
    };
    if let Some(raw) = ev.remove("total_window_loss_raw") {
        // A marker such as "unverifiable" is not a number: shown as it is.
        let numeric = raw.as_str().is_some_and(|s| s.parse::<U256>().is_ok());
        if let Some(t) = plain(&raw) {
            ev.insert("total_window_loss".into(), t.into());
        } else if !numeric {
            ev.insert("total_window_loss".into(), raw);
        }
    }
    if let Some(actions) = ev.get_mut("actions").and_then(|a| a.as_array_mut()) {
        for a in actions.iter_mut().filter_map(|a| a.as_object_mut()) {
            for (raw_key, key) in [
                ("realized_loss_raw", "realized_loss"),
                ("max_allowed_loss_raw", "max_allowed_loss"),
            ] {
                if let Some(raw) = a.remove(raw_key)
                    && let Some(t) = plain(&raw)
                {
                    a.insert(key.into(), t.into());
                }
            }
        }
    }
    v
}

/// The pure core. `max_window_loss_raw` is the consumer-derived cumulative
/// threshold (policy: bps-of-NAV × snapshot NAV; watchdog: absolute config
/// value); None disables the cumulative trigger (documented consumer
/// limitation, not a silent skip — consumers surface it).
pub fn evaluate(
    observations: &[Observation],
    now_unix: i64,
    cooldown_s: u64,
    params: &CircuitBreaker,
    max_window_loss_raw: Option<U256>,
) -> BleedState {
    let window_s = params.window_s(cooldown_s);
    let cutoff = now_unix - window_s as i64;
    let threshold_bps = params.bleed_threshold_bps();

    let in_window: Vec<&Observation> = observations
        .iter()
        .filter(|o| o.ts_unix > cutoff && o.ts_unix <= now_unix)
        .collect();

    let bleeding: Vec<&Observation> = in_window
        .iter()
        .copied()
        .filter(|o| o.is_bleeding(threshold_bps))
        .collect();
    let total_loss: U256 = in_window
        .iter()
        .fold(U256::ZERO, |acc, o| acc + o.realized_loss_raw);

    // TRIP (strikes)
    if bleeding.len() as u32 >= params.max_bleeding_actions {
        return BleedState::Tripped {
            evidence: TripEvidence {
                reason: format!(
                    "{} bleeding actions within {}s (limit {}): each realized ≥ {:.0}% of its allowed max loss",
                    bleeding.len(),
                    window_s,
                    params.max_bleeding_actions,
                    params.bleed_threshold * 100.0,
                ),
                trigger: "strikes".into(),
                window_s,
                actions: bleeding.iter().map(|o| (*o).clone()).collect(),
                total_window_loss_raw: total_loss.to_string(),
            },
        };
    }

    // TRIP (cumulative) — many small cuts under the per-action radar.
    if let Some(max_loss) = max_window_loss_raw
        && !max_loss.is_zero()
        && total_loss >= max_loss
    {
        let lossy: Vec<Observation> = in_window
            .iter()
            .filter(|o| !o.realized_loss_raw.is_zero())
            .map(|o| (*o).clone())
            .collect();
        return BleedState::Tripped {
            evidence: TripEvidence {
                reason: format!(
                    "cumulative realized loss within {}s reached the limit ({} bps of NAV)",
                    window_s, params.max_window_loss_bps_of_nav,
                ),
                trigger: "cumulative".into(),
                window_s,
                actions: lossy,
                total_window_loss_raw: total_loss.to_string(),
            },
        };
    }

    // TRIP (accumulated): losses under the strike threshold still count toward it,
    // by size. Each lossy action adds its share of its own declared per-action
    // limit, at most one strike's worth (the threshold); when the shares in the
    // window reach what the strike rule tolerates (`max_bleeding_actions ×
    // bleed_threshold` of one limit), the breaker trips. An unpriceable action (no
    // allowance) adds nothing. Counted over the strike window: a shorter window
    // could hold only one swap at some waits and the trigger could never fire.
    let acc_window_s = window_s;
    let acc_window: Vec<&Observation> = in_window.clone();
    let budget_bps = U256::from(params.max_bleeding_actions as u64 * threshold_bps);
    let used_bps: U256 = acc_window
        .iter()
        .filter(|o| !o.max_allowed_loss_raw.is_zero() && !o.realized_loss_raw.is_zero())
        .fold(U256::ZERO, |acc, o| {
            let share = o.realized_loss_raw * U256::from(10_000u64) / o.max_allowed_loss_raw;
            // A strike counts once, at the threshold: large or unmatched
            // losses stay the strike rule's (and the alert's) business.
            acc + share.min(U256::from(threshold_bps))
        });
    if !budget_bps.is_zero() && used_bps >= budget_bps {
        let lossy: Vec<Observation> = acc_window
            .iter()
            .filter(|o| !o.realized_loss_raw.is_zero())
            .map(|o| (*o).clone())
            .collect();
        let acc_total = acc_window
            .iter()
            .fold(U256::ZERO, |acc, o| acc + o.realized_loss_raw);
        return BleedState::Tripped {
            evidence: TripEvidence {
                reason: format!(
                    "losses within {}s add up to {:.2}× the per-action loss limit (limit {:.2}×: {} actions at {:.0}% each)",
                    acc_window_s,
                    u64::try_from(used_bps).unwrap_or(u64::MAX) as f64 / 10_000.0,
                    u64::try_from(budget_bps).unwrap_or(u64::MAX) as f64 / 10_000.0,
                    params.max_bleeding_actions,
                    params.bleed_threshold * 100.0,
                ),
                trigger: "accumulated".into(),
                window_s: acc_window_s,
                actions: lossy,
                total_window_loss_raw: acc_total.to_string(),
            },
        };
    }

    if let Some(last) = bleeding.last() {
        return BleedState::Warned {
            bleeding_in_window: bleeding.len() as u32,
            last_ref: last.ref_id.clone(),
        };
    }
    BleedState::Ok
}

#[cfg(test)]
#[path = "bleed_accumulated_tests.rs"]
mod accumulated_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_state_shows_plain_amounts_not_raw_integers() {
        let state = BleedState::Tripped {
            evidence: TripEvidence {
                reason: "r".into(),
                trigger: "strikes".into(),
                window_s: 60,
                actions: vec![obs(1, 12_500_000, 50_000_000)],
                total_window_loss_raw: "12500000".into(),
            },
        };
        let v = display_state(&state, Some(6));
        assert_eq!(v["evidence"]["total_window_loss"], "12.50");
        assert_eq!(v["evidence"]["actions"][0]["realized_loss"], "12.50");
        assert_eq!(v["evidence"]["actions"][0]["max_allowed_loss"], "50.00");
        assert!(!v.to_string().contains("_raw"));
        // Eighteen decimals.
        let big = BleedState::Tripped {
            evidence: TripEvidence {
                reason: "r".into(),
                trigger: "cumulative".into(),
                window_s: 60,
                actions: vec![],
                total_window_loss_raw: "3250000000000000000".into(),
            },
        };
        assert_eq!(
            display_state(&big, Some(18))["evidence"]["total_window_loss"],
            "3.25"
        );
        // No decimals: no amount, never a raw integer.
        let none = display_state(&big, None);
        assert!(none["evidence"].get("total_window_loss").is_none());
        assert!(!none.to_string().contains("3250000000000000000"));
        assert_eq!(display_state(&BleedState::Ok, Some(6))["state"], "ok");
    }

    fn obs(ts: i64, loss: u64, allowed: u64) -> Observation {
        Observation {
            ts_unix: ts,
            ref_id: format!("tx-{ts}"),
            kind: "swap".into(),
            realized_loss_raw: U256::from(loss),
            max_allowed_loss_raw: U256::from(allowed),
        }
    }

    // Defaults: threshold 0.5, multiple 20. cooldown 60 → window 1200 s.
    const COOLDOWN: u64 = 60;

    fn params() -> CircuitBreaker {
        CircuitBreaker::default()
    }

    #[test]
    fn single_bleed_warns_never_trips() {
        // allowed 100, loss 60 → ratio 0.6 ≥ 0.5 → bleeding.
        let o = vec![obs(1_000, 60, 100)];
        match evaluate(&o, 1_010, COOLDOWN, &params(), None) {
            BleedState::Warned {
                bleeding_in_window: 1,
                ..
            } => {}
            other => panic!("expected warn, got {other:?}"),
        }
    }

    #[test]
    fn two_bleeds_plus_window_slide_do_not_trip() {
        // Two bleeds early; by the time a third lands, the first slid out.
        let o = vec![obs(0, 60, 100), obs(100, 60, 100), obs(1_250, 60, 100)];
        // now = 1260: window (1200 s) covers ts > 60 → obs at 100 and 1250 = 2 bleeding.
        match evaluate(&o, 1_260, COOLDOWN, &params(), None) {
            BleedState::Warned {
                bleeding_in_window: 2,
                ..
            } => {}
            other => panic!("expected warn(2), got {other:?}"),
        }
    }

    #[test]
    fn three_bleeds_spanning_window_edge() {
        // Third strike lands while the first is STILL inside the window edge.
        let o = vec![obs(100, 60, 100), obs(700, 60, 100), obs(1_299, 60, 100)];
        // now = 1300: cutoff = 100 → ts > 100 keeps 700 & 1299 only (edge excluded).
        match evaluate(&o, 1_300, COOLDOWN, &params(), None) {
            BleedState::Warned {
                bleeding_in_window: 2,
                ..
            } => {}
            other => panic!("edge obs must be OUT at exactly window age: {other:?}"),
        }
        // now = 1299: cutoff = 99 → all three inside → trip.
        match evaluate(&o, 1_299, COOLDOWN, &params(), None) {
            BleedState::Tripped { evidence } => {
                assert_eq!(evidence.trigger, "strikes");
                assert_eq!(evidence.actions.len(), 3);
            }
            other => panic!("expected trip, got {other:?}"),
        }
    }

    #[test]
    fn cumulative_trip_with_zero_individual_bleeds() {
        // Each action loses 30% of allowed (below 50% threshold) but the
        // window total crosses the NAV-derived cap. NAV cap: 150.
        let o = vec![
            obs(100, 30, 100),
            obs(200, 30, 100),
            obs(300, 30, 100),
            obs(400, 30, 100),
            obs(500, 30, 100),
            obs(600, 30, 100),
        ];
        let state = evaluate(&o, 700, COOLDOWN, &params(), Some(U256::from(150u64)));
        match state {
            BleedState::Tripped { evidence } => {
                assert_eq!(evidence.trigger, "cumulative");
                assert_eq!(evidence.actions.len(), 6, "every lossy action listed");
                assert_eq!(evidence.total_window_loss_raw, "180");
            }
            other => panic!("expected cumulative trip, got {other:?}"),
        }
    }

    #[test]
    fn profitable_actions_reset_nothing_window_is_time_based() {
        // 2 bleeds, then a stream of profitable actions: the bleeds only
        // leave the picture when TIME slides them out, not when profits land.
        let mut o = vec![obs(100, 60, 100), obs(200, 60, 100)];
        for ts in (300..900).step_by(100) {
            o.push(obs(ts, 0, 100)); // profitable
        }
        match evaluate(&o, 900, COOLDOWN, &params(), None) {
            BleedState::Warned {
                bleeding_in_window: 2,
                ..
            } => {}
            other => panic!("profits must not clear bleeds: {other:?}"),
        }
        // Third bleed while the first two are still in-window → trip,
        // regardless of the profitable stream in between.
        o.push(obs(950, 60, 100));
        assert!(evaluate(&o, 960, COOLDOWN, &params(), None).is_tripped());
    }

    #[test]
    fn threshold_boundary_and_zero_allowance() {
        // ratio exactly == threshold counts as bleeding (≥).
        let exact = obs(10, 50, 100);
        assert!(exact.is_bleeding(5_000));
        // 49% does not.
        assert!(!obs(10, 49, 100).is_bleeding(5_000));
        // Unpriceable allowance can never bleed.
        assert!(!obs(10, 1_000, 0).is_bleeding(5_000));
    }

    #[test]
    fn defaults_and_validation() {
        let p = CircuitBreaker::default();
        assert_eq!(p.bleed_threshold_bps(), 5_000);
        assert_eq!(p.window_s(60), 1_200);
        assert!(p.validate().is_ok());
        let bad = CircuitBreaker {
            bleed_threshold: 0.0,
            ..Default::default()
        };
        assert!(bad.validate().is_err());
        let bad = CircuitBreaker {
            window_cooldown_multiple: 0,
            ..Default::default()
        };
        assert!(bad.validate().is_err());
    }
}
