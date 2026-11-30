//! The five-question profile → one global mandate.
//!
//! ## The questions
//!
//! Money caps are decimal strings at `GLOBAL_SCALE`, so each absolute cap is
//! computed in code from the intended deposit and the risk tier; nothing is
//! left to the agent to convert.
//!
//! | question | drives |
//! |---|---|
//! | intent — yield / trading / borrow+leverage | cadence, package shortlist |
//! | **allow debt** | **`allow_debt_positions`** — asked DIRECTLY, never inferred |
//! | assets | package filter, feed routes (pre-filled from chain by holdings discovery) |
//! | **intended deposit** | **every absolute cap** — mandatory, because NAV is zero during the interview |
//! | risk appetite — conservative / balanced / active | the percentages applied to the above |
//!
//! An unanswered debt question is refused with the question, never defaulted.
//!
//! [`pct_of_deposit`] is integer arithmetic on U256 at `GLOBAL_SCALE`;
//! percentage and absolute are shown together in the consequence preview.
//!
//! ## The mapping table
//!
//! All percentages are of the **intended deposit**:
//!
//! | field | conservative | balanced | active |
//! |---|---|---|---|
//! | `per_tx` | 10% | 25% | 50% |
//! | `daily_deployment` | 25% | 50% | 100% |
//! | `review.above_per_tx` | 5% | 15% | 30% |
//! | `review.above_daily` | 15% | 35% | 70% |
//! | `max_position_concentration_pct` | 25 | 40 | 60 |
//! | `max_protocol_concentration_pct` | 40 | 60 | 80 |
//! | `review.window_s` | 8h | 4h | 2h |
//! | breaker `max_bleeding_actions` | 2 | 3 | 5 |
//! | breaker `max_window_loss_bps_of_nav` | 50 | 100 | 200 |
//!
//! `above_per_tx < per_tx` and `above_daily < daily_deployment` at every tier,
//! so the dead-rail validation never fires against a profile-derived document
//! and the review rail always binds before the hard cap. The tiers scale
//! monotonically.

use alloy::primitives::U256;

use crate::{
    error::{Error, Result},
    policy::global::GlobalMandate,
    portfolio::exposure::GLOBAL_SCALE,
    presets::table,
};

/// What the user wants the agent to do.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Intent {
    Yield,
    Trading,
    BorrowLeverage,
}

/// The preset tiers, defined in the ungated [`crate::presets`] module and
/// re-exported here. The enforcement that consumes them (`answers*`) stays in
/// this write-gated module.
pub use crate::presets::RiskTier;

/// The four answers. Everything else is derived.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
pub struct Profile {
    pub intent: Intent,
    /// Legacy optional input, retained for older clients. This field does not
    /// affect the signed mandate. Do not ask the user to retype package tokens;
    /// token permissions come from the reviewed root and feed configuration.
    #[serde(default)]
    pub assets: Vec<String>,
    /// Humanized decimal in the accounting currency — "how much will the agent
    /// manage". Mandatory: with funding last (D2), NAV is zero during the
    /// interview, and this is the number every absolute cap is sized from.
    pub intended_deposit: String,
    pub risk: RiskTier,
    /// **May the agent open DEBT positions?** Its own question, because it is
    /// not a facet of any other one.
    ///
    /// (This doc comment is a SHIPPED STRING: `Profile` derives `JsonSchema`,
    /// so it becomes the field's description in the tool schema and lands in
    /// the binary. It explains the field, never which ticket produced it.)
    ///
    /// `intent` is a single enum, and only `borrow_leverage` derived debt — so
    /// a user who wants "yield AND borrow" had no way to say it, and choosing
    /// `yield` silently wrote `allow_debt_positions = false` into the document
    /// they were asked to cryptographically sign. It happened twice, to two
    /// agents, on two Safes. **A question whose wrong answer is cheap can be a
    /// single enum; this one costs three ceremonies to undo** — install the
    /// package, re-compose, and a NEW owner signature for the new root.
    ///
    /// `None` means the owner has not said, and that is NOT a denial. Silence
    /// and refusal are different states, and collapsing them is the same
    /// mistake as `AccessDeclaration::Absent` reading as `false` — here on the
    /// path whose entire job is to be the thing the owner knowingly signed.
    /// An unanswered profile is REFUSED with the question, never defaulted:
    /// defaulting to `true` would trade a silent restriction for a silent
    /// permission, which is not an improvement on the same path.
    ///
    /// `intent: borrow_leverage` is itself an affirmative answer, so it needs
    /// no second one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_debt: Option<bool>,
    /// Set to `true` only when the owner has explicitly chosen to have no
    /// review: nothing waits for a person, and the agent acts on its own
    /// within the limits. The limits, the loss brake and the data-age rules
    /// still apply. Leave it out otherwise — it is never a default, and no
    /// other answer implies it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_review: bool,
}

/// The profile's answer to "may the agent borrow", or the question to ask.
///
/// Explicit wins; `borrow_leverage` affirms it by its own meaning; anything
/// else with no answer is UNANSWERED, and the caller must ask rather than
/// pick.
pub fn may_borrow_from(profile: &Profile) -> std::result::Result<bool, String> {
    if let Some(explicit) = profile.allow_debt {
        return Ok(explicit);
    }
    if matches!(profile.intent, Intent::BorrowLeverage) {
        return Ok(true);
    }
    Err(UNANSWERED_DEBT_QUESTION.to_string())
}

/// The question returned for an unanswered debt answer, with what a wrong
/// answer costs.
pub const UNANSWERED_DEBT_QUESTION: &str = "\
REFUSED: this profile does not say whether the agent may open DEBT positions, and Orbit will not \
decide that for you. `intent` is a single choice and only `borrow_leverage` implies debt — so a \
setup that is BOTH yield and borrow cannot be expressed by intent alone, and inferring \"no\" from \
your silence would write `allow_debt_positions = false` into a document you are about to sign.

Answer `allow_debt` on the profile: `true` if the agent may borrow (Morpho market debt, Aave \
borrow, any leveraged position), `false` if it may not.

WHY THIS ONE IS WORTH A MOMENT: getting it wrong is not a config edit. Adding debt later means \
installing the package, re-composing the root, and a NEW SAFE-OWNER SIGNATURE for that root, plus a \
new mandate version. It is the most expensive part of onboarding, repeated.";

/// `pct` (in bps) of `deposit`.
///
/// Parses at `GLOBAL_SCALE`, multiplies in U256, humanizes back. No floats: a
/// float path would round differently from the evaluation path.
pub fn pct_of_deposit(deposit: &str, bps: u64) -> Result<String> {
    // `parse_units` rejects negatives and over-precision; it is the parser the
    // evaluation path uses.
    let raw = crate::portfolio::Signed::parse_units(deposit, GLOBAL_SCALE).map_err(|e| {
        Error::InvalidParams(format!("intended_deposit {deposit:?} is unparseable: {e}"))
    })?;
    let scaled = raw * U256::from(bps) / U256::from(10_000u64);
    Ok(crate::portfolio::humanize_u256(scaled, GLOBAL_SCALE))
}

/// The full answer set the profile derives — one entry per interview field.
///
/// The profile does not construct a `GlobalMandate` directly: it answers the
/// same interview as every other path, and `global_from_answers` builds the
/// document. Its exhaustive destructure (`g1_interview.rs`) makes a new schema
/// field a compile error until a question and a mapping row exist.
pub fn answers(
    profile: &Profile,
    safes: &[String],
) -> Result<std::collections::BTreeMap<String, String>> {
    answers_with_installed(profile, safes, &[])
}

/// [`answers`] with installed-package evidence.
///
/// Debt precedence: explicit answer > package requirement > preset column. An
/// installed debt package flips `allow_debt_positions` to yes over a silent
/// profile, shown on review as required by the package. An explicit no over a
/// debt package is a conflict the caller surfaces
/// (`scope_contradicts_installed`). Resolved at proposal time, never stored.
pub fn answers_with_installed(
    profile: &Profile,
    safes: &[String],
    installed_debt: &[InstalledDebtPosition],
) -> Result<std::collections::BTreeMap<String, String>> {
    let t = table(profile.risk);

    let deposit_raw =
        crate::portfolio::Signed::parse_units(&profile.intended_deposit, GLOBAL_SCALE).map_err(
            |e| {
                Error::InvalidParams(format!(
                    "intended_deposit {:?} is unparseable: {e}",
                    profile.intended_deposit
                ))
            },
        )?;
    if deposit_raw.is_zero() {
        return Err(Error::InvalidParams(
            "intended_deposit must be greater than zero — every absolute cap is sized from it, \
             and a zero deposit derives a mandate in which nothing can ever run"
                .into(),
        ));
    }

    let pct = |bps: u64| pct_of_deposit(&profile.intended_deposit, bps);
    // An explicit `allow_debt` wins in both directions; `intent:
    // borrow_leverage` affirms it; otherwise picking a preset answers debt
    // from the tier column. `may_borrow_from` still refuses silence on paths
    // with no preset.
    let may_borrow = match may_borrow_from(profile) {
        Ok(explicit) => explicit,
        // Silence: an installed debt package answers before the column does;
        // a preset default must not silently forbid it.
        Err(_) if !installed_debt.is_empty() => true,
        Err(_) => t.allow_debt,
    };

    let mut a = std::collections::BTreeMap::new();
    let mut put = |k: &str, v: String| {
        a.insert(k.to_string(), v);
    };

    put("global.caps.per_tx", pct(t.per_tx_bps)?);
    put("global.caps.per_token", "none".into());
    // Per-target caps are answered in the long form only; a target added later
    // is refused at execution until a mandate names it.
    put("global.caps.per_target", "none".into());
    put("global.caps.per_target_daily", "none".into());
    put("global.caps.daily_deployment", pct(t.daily_bps)?);
    put(
        "global.caps.max_position_concentration_pct",
        t.position_concentration_pct.to_string(),
    );
    put(
        "global.caps.max_protocol_concentration_pct",
        t.protocol_concentration_pct.to_string(),
    );
    // From the tier column, never the debt answer: "none" would read as no
    // limit the moment an edit allows debt.
    put(
        "global.caps.max_group_leverage",
        t.group_leverage.to_string(),
    );
    // The preset column bounds perp leverage (1x/2x/5x). First adoption only:
    // on a revision the caller keeps the active cap (`keep_active_perp_cap`),
    // and an explicit override wins.
    put("global.caps.max_perp_leverage", t.perp_leverage.to_string());
    // Renewal consent is never a preset value; "none" unless asked (on a
    // revision the caller keeps the active consent).
    put("global.auto_renew", "none".into());
    put(
        "global.caps.exit_capacity_pct",
        t.exit_capacity_pct.to_string(),
    );

    // The review rail: mode and thresholds from the tier column, below the cap
    // by construction. No review only when chosen by name; then the other
    // review fields are answered "none".
    if profile.no_review {
        put(
            "global.review.mode",
            crate::policy::g1_interview::NO_REVIEW.into(),
        );
        for k in [
            "global.review.above_per_tx",
            "global.review.above_daily",
            "global.review.window_s",
            "global.review.quiet_hours",
            "global.review.expiry_multiplier",
        ] {
            put(k, "none".into());
        }
    } else {
        put("global.review.mode", t.review_mode.into());
        put("global.review.above_per_tx", pct(t.review_per_tx_bps)?);
        put("global.review.above_daily", pct(t.review_daily_bps)?);
        put("global.review.window_s", t.review_window_s.to_string());
        put("global.review.quiet_hours", "none".into());
        put("global.review.expiry_multiplier", "3".into());
    }

    put(
        "global.scope.allow_debt_positions",
        if may_borrow { "yes" } else { "no" }.into(),
    );
    put("global.scope.denied_position_ids", "none".into());

    // Staleness from the tier column; the tiers differ here on purpose
    // (cautious fails closed fastest and requires market data; active holds
    // through tier-2 rather than exit-only).
    put("global.staleness.l1_after_s", t.staleness_l1_s.to_string());
    put("global.staleness.l2_after_s", t.staleness_l2_s.to_string());
    put("global.staleness.l2_policy", t.staleness_l2_policy.into());
    put(
        "global.staleness.require_market_data",
        t.require_market_data.into(),
    );

    // The breaker is never off in a preset.
    put("global.circuit_breaker.enabled", "yes".into());
    put(
        "global.circuit_breaker.bleed_threshold",
        t.breaker_bleed_threshold.into(),
    );
    put(
        "global.circuit_breaker.window_cooldown_multiple",
        t.breaker_cooldown_multiple.to_string(),
    );
    put(
        "global.circuit_breaker.max_bleeding_actions",
        t.breaker_max_bleeding.to_string(),
    );
    put(
        "global.circuit_breaker.max_window_loss_bps_of_nav",
        t.breaker_window_loss_bps.to_string(),
    );
    put(
        "global.circuit_breaker.retrip_escalation_window_s",
        t.breaker_retrip_s.to_string(),
    );

    // Fleet-wide cadence, from the tier; the per-safe overlay slots below are
    // "none", which would otherwise leave no action-count limit.
    put(
        "global.cadence.max_actions_per_hour",
        t.actions_per_hour.to_string(),
    );
    put(
        "global.cadence.max_actions_per_day",
        t.actions_per_day.to_string(),
    );

    // Per-safe overlays: "none" for every slot, explicitly. Overlays exist only
    // when a user makes a chain stricter in `customize`, but the tool path walks
    // the draft, which refuses undecided fields.
    for safe in safes {
        // Every safe may hold the whole NAV until one is tightened; per-chain
        // tightening is an edit, not a preset.
        a.insert(
            format!("chains.{safe}.max_nav_allocation_pct"),
            "100".into(),
        );
        for suffix in [
            "max_actions_per_hour",
            "max_actions_per_day",
            "allow_debt_positions",
            "denied_position_ids",
            "max_position_concentration_pct",
            "max_protocol_concentration_pct",
        ] {
            a.insert(format!("chains.{safe}.{suffix}"), "none".into());
        }
    }

    Ok(a)
}

/// A preset's perp column applies on first adoption only. On a revision the
/// active document's perp cap is carried into the derived answers.
/// Called before overrides are applied, so an explicit override still wins.
pub fn keep_active_perp_cap(
    derived: &mut std::collections::BTreeMap<String, String>,
    active: Option<&GlobalMandate>,
) {
    if let Some(active) = active {
        derived.insert(
            "global.caps.max_perp_leverage".into(),
            crate::policy::g1_interview::render_perp_cap(&active.global.caps.max_perp_leverage),
        );
    }
}

/// A revision through a preset keeps the active renewal consent, which is not a
/// preset value. An explicit override still wins (applied after).
pub fn keep_active_auto_renew(
    derived: &mut std::collections::BTreeMap<String, String>,
    active: Option<&GlobalMandate>,
) {
    if let Some(active) = active {
        derived.insert(
            "global.auto_renew".into(),
            crate::policy::global::render_auto_renew(&active.global.auto_renew),
        );
    }
}

/// One installed position whose instruction template DECLARES a debt leg.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledDebtPosition {
    pub package_id: String,
    pub position_id: String,
    pub instruction_key: String,
}

/// Refuse a mandate whose derived scope contradicts what is installed:
/// `allow_debt_positions = false` while an installed package ships debt
/// positions.
///
/// `None` when there is no contradiction.
pub fn scope_contradicts_installed(
    allow_debt: bool,
    debt_positions: &[InstalledDebtPosition],
) -> Option<String> {
    if allow_debt || debt_positions.is_empty() {
        return None;
    }
    let mut packages: Vec<&str> = debt_positions
        .iter()
        .map(|p| p.package_id.as_str())
        .collect();
    packages.sort_unstable();
    packages.dedup();

    let mut lines = vec![format!(
        "REFUSED: this mandate sets `allow_debt_positions = no`, but {} installed position(s) \
         across {} ARE debt positions. Signing it would forbid the capability you installed and \
         are paying for.",
        debt_positions.len(),
        packages.join(", ")
    )];
    for p in debt_positions.iter().take(12) {
        lines.push(format!(
            "  - {} ({}) via `{}`",
            p.position_id, p.package_id, p.instruction_key
        ));
    }
    if debt_positions.len() > 12 {
        lines.push(format!("  … and {} more", debt_positions.len() - 12));
    }
    lines.push(
        "\nIf you answered the profile, this is the debt question: `allow_debt` was answered \
         `false` (or `intent` alone was given, which the profile REFUSES rather than reading as \
         a denial), while an installed package holds debt positions.\n\nEither answer \
         `allow_debt: true`, or set `global.scope.allow_debt_positions` explicitly through \
         `answers`, or remove the debt package. Passing `accept_scope_contradiction: true` \
         proposes it as written — do that only if forbidding debt is what the owner actually \
         means."
            .to_string(),
    );
    Some(lines.join("\n"))
}

/// Derive the one global document from the profile answers, through the
/// interview path.
///
/// `safes` is every configured safe: one document for the whole fleet. Overlays
/// start empty; a chain is made stricter by an overlay in `customize`.
pub fn derive(profile: &Profile, safes: Vec<String>, version: u64) -> Result<GlobalMandate> {
    derive_with_installed(profile, safes, version, &[])
}

/// [`derive`] with installed-package evidence — see [`answers_with_installed`].
pub fn derive_with_installed(
    profile: &Profile,
    safes: Vec<String>,
    version: u64,
    installed_debt: &[InstalledDebtPosition],
) -> Result<GlobalMandate> {
    let a = answers_with_installed(profile, &safes, installed_debt)?;
    let m = crate::policy::g1_interview::global_from_answers(&safes, &a, version)?;
    // The deposit-coherence check runs while the deposit is in hand.
    coherence_check(&m, &profile.intended_deposit)?;
    Ok(m)
}

/// Reject any per-action cap or per-action review threshold above the
/// intended deposit, since such a rail cannot fire. Daily figures are turnover
/// and are not compared.
///
/// Separate from `validate_global` because it needs the deposit, which is not
/// stored in the schema; it runs at derivation and at proposal.
pub fn coherence_check(m: &GlobalMandate, intended_deposit: &str) -> Result<()> {
    let deposit = crate::portfolio::Signed::parse_units(intended_deposit, GLOBAL_SCALE)
        .map_err(|e| Error::InvalidParams(format!("intended_deposit: {e}")))?;

    let parse = |name: &str, v: &str| -> Result<U256> {
        crate::portfolio::Signed::parse_units(v, GLOBAL_SCALE)
            .map_err(|e| Error::InvalidParams(format!("{name} {v:?}: {e}")))
    };

    // Only per-action figures are measured against the deposit; a daily budget
    // is turnover, which legitimately exceeds capital (a swap followed by a
    // deposit counts twice).
    let mut checks: Vec<(&str, U256)> =
        vec![("caps.per_tx", parse("caps.per_tx", &m.global.caps.per_tx)?)];
    if let Some(r) = m
        .global
        .review
        .as_ref()
        .filter(|r| r.mode != crate::policy::mandate::ReviewMode::None)
    {
        checks.push((
            "review.above_per_tx",
            parse("review.above_per_tx", &r.above_per_tx)?,
        ));
    }

    for (name, v) in checks {
        if v > deposit {
            return Err(Error::InvalidParams(format!(
                "INCOHERENT MANDATE: `{name}` exceeds the intended deposit ({} > {}). A cap or \
                 review threshold above the money it governs can never bind — the first real \
                 user's mandate had a review rail at 13.7× NAV, which meant no action could ever \
                 be reviewed. State the number as a fraction of what you will actually deposit.",
                crate::portfolio::humanize_u256(v, GLOBAL_SCALE),
                crate::portfolio::humanize_u256(deposit, GLOBAL_SCALE),
            )));
        }
    }
    Ok(())
}

/// 5–8 concrete example actions with allow / review / deny, shown before
/// signing so the user reads consequences, not parameters.
pub fn consequence_preview(m: &GlobalMandate, deposit: &str) -> Vec<serde_json::Value> {
    let Ok(dep) = crate::portfolio::Signed::parse_units(deposit, GLOBAL_SCALE) else {
        return Vec::new();
    };
    let pct = |bps: u64| dep * U256::from(bps) / U256::from(10_000u64);
    let human = |v: U256| crate::portfolio::humanize_u256(v, GLOBAL_SCALE);

    let per_tx = crate::portfolio::Signed::parse_units(&m.global.caps.per_tx, GLOBAL_SCALE)
        .unwrap_or_default();
    // Under no review nothing is held, so the preview never says so.
    let reviewing = m
        .global
        .review
        .as_ref()
        .filter(|r| r.mode != crate::policy::mandate::ReviewMode::None);
    let review_at = match reviewing {
        Some(r) => {
            crate::portfolio::Signed::parse_units(&r.above_per_tx, GLOBAL_SCALE).unwrap_or_default()
        }
        None => U256::MAX,
    };

    // A spread of sizes around the thresholds, so every verdict appears.
    let samples = [
        ("deposit 2% into a vault", pct(200)),
        ("deposit 8% into a vault", pct(800)),
        ("swap 20% into another asset", pct(2_000)),
        ("deploy 40% in one action", pct(4_000)),
        ("deploy 75% in one action", pct(7_500)),
        ("withdraw everything back to the Safe", dep),
    ];

    let mut rows: Vec<serde_json::Value> = samples
        .iter()
        .map(|(what, amount)| {
            let verdict = if *what == "withdraw everything back to the Safe" {
                // The asymmetry, previewed: exits are never capped by these.
                "allow (exits are never blocked by caps)"
            } else if *amount > per_tx {
                "deny (exceeds per_tx)"
            } else if *amount >= review_at {
                "review (held for your veto window)"
            } else {
                "allow"
            };
            serde_json::json!({
                "action": what,
                "amount": human(*amount),
                "verdict": verdict,
            })
        })
        .collect();

    // A two-step plan and what it does to the daily budget; placed before the
    // closing exit row, which stays last. An unparsable daily cap reads as 0
    // on purpose: the row then says the second step waits.
    let daily =
        crate::portfolio::Signed::parse_units(&m.global.caps.daily_deployment, GLOBAL_SCALE)
            .unwrap_or_default();
    // The engine also holds an increase for review when the rolling 24h sum
    // crosses `review.above_daily` (strictly above, as the engine compares).
    let review_daily = reviewing
        .and_then(|r| crate::portfolio::Signed::parse_units(&r.above_daily, GLOBAL_SCALE).ok());
    let step = pct(800);
    let used = step * U256::from(2u64);
    let verdict = if step > per_tx {
        "deny (exceeds per_tx)"
    } else if used > daily {
        "the second step waits: together the two steps exceed the daily limit"
    } else if step >= review_at || review_daily.is_some_and(|d| used > d) {
        "review (held for your veto window)"
    } else {
        "allow"
    };
    let row = serde_json::json!({
        "action": "swap 8% into another asset, then deposit it",
        "amount": human(step),
        "daily_budget_used": human(used),
        "verdict": verdict,
        "note": "each step counts toward the daily limit, so a swap followed by a deposit uses the daily budget twice",
    });
    let at = rows.len().saturating_sub(1);
    rows.insert(at, row);
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn omitted_legacy_assets_produces_the_same_signed_policy() {
        let original = profile("1000", RiskTier::Cautious);
        let mut input = serde_json::to_value(&original).unwrap();
        input.as_object_mut().unwrap().remove("assets");
        let without: Profile = serde_json::from_value(input).unwrap();
        assert!(without.assets.is_empty());
        let safes = vec!["base-safe".into()];
        assert_eq!(
            answers_with_installed(&original, &safes, &[]).unwrap(),
            answers_with_installed(&without, &safes, &[]).unwrap()
        );
    }

    /// Every preset allows perps, bounded by its tier leverage.
    #[test]
    fn every_preset_allows_perps_with_its_ruled_leverage() {
        for (tier, want) in [
            (RiskTier::Cautious, "1.00"),
            (RiskTier::Balanced, "2.00"),
            (RiskTier::Active, "5.00"),
        ] {
            let m = derive(&profile("10000", tier), vec!["s".into()], 1).unwrap();
            let raw = m
                .global
                .caps
                .max_perp_leverage
                .as_deref()
                .expect("a preset sets a perp cap");
            assert_eq!(raw, want, "{tier:?}");
            assert!(
                crate::policy::global::perp_leverage_cap(raw)
                    .unwrap()
                    .is_some(),
                "{tier:?}: perps allowed and bounded, never \"no perps\""
            );
        }
    }

    /// A preset used to revise a mandate keeps the active perp cap; the
    /// consequence line then says nothing about perps.
    #[test]
    fn a_preset_revision_keeps_the_active_perp_cap() {
        let safes = vec!["s".to_string()];
        let mut active = derive(&profile("10000", RiskTier::Active), safes.clone(), 1).unwrap();
        active.global.caps.max_perp_leverage = Some("3.00".into());

        let mut derived = answers(&profile("10000", RiskTier::Balanced), &safes).unwrap();
        assert_eq!(derived["global.caps.max_perp_leverage"], "2.00");
        keep_active_perp_cap(&mut derived, Some(&active));
        assert_eq!(derived["global.caps.max_perp_leverage"], "3.00");
        let revised =
            crate::policy::g1_interview::global_from_answers(&safes, &derived, 1).unwrap();
        assert_eq!(
            revised.global.caps.max_perp_leverage.as_deref(),
            Some("3.00")
        );
        assert!(
            crate::policy::global::mandate_consequence_line(Some(&active), &revised).is_none(),
            "a revision that keeps the perp cap has no perp sentence"
        );

        active.global.caps.max_perp_leverage = None;
        let mut derived = answers(&profile("10000", RiskTier::Balanced), &safes).unwrap();
        keep_active_perp_cap(&mut derived, Some(&active));
        assert_eq!(
            derived["global.caps.max_perp_leverage"],
            crate::policy::g1_interview::NO_PERP_CAP,
            "an active document with no perp cap keeps no cap"
        );

        active.global.caps.max_perp_leverage = Some("no perps".into());
        let mut derived = answers(&profile("10000", RiskTier::Active), &safes).unwrap();
        keep_active_perp_cap(&mut derived, Some(&active));
        assert_eq!(
            derived["global.caps.max_perp_leverage"], "no perps",
            "an active no-perps cap is kept, never re-opened by a preset"
        );

        let mut derived = answers(&profile("10000", RiskTier::Cautious), &safes).unwrap();
        keep_active_perp_cap(&mut derived, None);
        assert_eq!(
            derived["global.caps.max_perp_leverage"], "1.00",
            "first adoption takes the column"
        );
    }

    fn profile(deposit: &str, risk: RiskTier) -> Profile {
        Profile {
            intent: Intent::Yield,
            assets: vec!["USDC".into()],
            intended_deposit: deposit.into(),
            risk,
            // These tests are about cap sizing; debt is answered explicitly
            // because an unanswered profile is refused.
            allow_debt: Some(false),
            no_review: false,
        }
    }

    /// A "$50 deposit, conservative" profile produces a document whose review
    /// rail can fire: `above_per_tx < deposit`.
    #[test]
    fn a_50_dollar_conservative_profile_has_a_firable_review_rail() {
        let m = derive(
            &profile("50", RiskTier::Cautious),
            vec!["my-safe".into()],
            1,
        )
        .expect("a $50 conservative profile is the base case");
        let r = m.global.review.as_ref().expect("review is mandatory");

        let above: f64 = r.above_per_tx.parse().unwrap();
        assert!(
            above < 50.0,
            "the review rail must be BELOW the deposit or it can never fire: {above}"
        );
        assert!(above > 0.0, "and non-zero, or everything reviews");
        // The exact table row: 5% of $50.
        assert_eq!(r.above_per_tx, "2.50");
        assert_eq!(m.global.caps.per_tx, "5.00");
        assert_eq!(m.global.caps.daily_deployment, "12.50");
    }

    /// Caps far above the deposit ($36.57 with per_tx=1000, above_per_tx=500)
    /// are refused.
    #[test]
    fn the_27x_nav_document_is_unproposable() {
        let mut m = derive(
            &profile("36.57", RiskTier::Cautious),
            vec!["my-safe".into()],
            1,
        )
        .unwrap();
        // Overwrite with oversized caps.
        m.global.caps.per_tx = "1000".into();
        m.global.caps.daily_deployment = "2500".into();
        if let Some(r) = &mut m.global.review {
            r.above_per_tx = "500".into();
            r.above_daily = "2500".into();
        }

        let err = coherence_check(&m, "36.57").expect_err("27× NAV must be refused");
        let msg = err.to_string();
        assert!(msg.contains("INCOHERENT"), "{msg}");
        assert!(
            msg.contains("can never bind") || msg.contains("can never fire"),
            "the refusal must say WHY, not just no: {msg}"
        );
    }

    /// The conversion is code, and it is integer-exact.
    #[test]
    fn pct_of_deposit_is_exact_integer_arithmetic() {
        assert_eq!(pct_of_deposit("1000", 1_000).unwrap(), "100.00");
        assert_eq!(pct_of_deposit("36.57", 500).unwrap(), "1.8285");
        assert_eq!(pct_of_deposit("0.01", 1_000).unwrap(), "0.001");
        assert!(pct_of_deposit("not-a-number", 1_000).is_err());
        assert!(pct_of_deposit("-5", 1_000).is_err());
    }

    /// The three preset columns, cell by cell. Failing means a preset value
    /// changed. Money cells are asserted at B = 10000 so the multiplier is
    /// legible in the expected value (0.10×B = 1000, and so on).
    #[test]
    fn the_three_preset_columns_are_the_ruled_ones() {
        // (field, CAUTIOUS, BALANCED, ACTIVE)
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
            // The headline cell: the profiles below are silent on debt so this
            // row is exercised through the column read.
            ("global.scope.allow_debt_positions", "no", "no", "yes"),
        ];

        for (tier, col) in [
            (RiskTier::Cautious, 1usize),
            (RiskTier::Balanced, 2),
            (RiskTier::Active, 3),
        ] {
            // Silent on debt: picking the preset is the answer, and an explicit
            // value here would mask the debt row.
            let mut silent = profile("10000", tier);
            silent.allow_debt = None;
            let a = answers(&silent, &["s".into()]).expect("derives");
            // Money cells pass through the humanizer (B×multiplier at
            // GLOBAL_SCALE renders "1000.00"); both sides are parsed at the
            // same scale, so this pins the value, not a formatting.
            let money: std::collections::BTreeSet<&str> = [
                "global.caps.per_tx",
                "global.caps.daily_deployment",
                "global.review.above_per_tx",
                "global.review.above_daily",
            ]
            .into();
            for row in ruled {
                let expected = [row.0, row.1, row.2, row.3][col];
                let got = a.get(row.0).map(String::as_str);
                if money.contains(row.0) {
                    let parse = |v: &str| {
                        crate::portfolio::Signed::parse_units(v, GLOBAL_SCALE).expect("parses")
                    };
                    assert_eq!(
                        got.map(parse),
                        Some(parse(expected)),
                        "{tier:?} {}: the ruled cell moved — a preset value change is a \
                         re-ruling, not a refactor",
                        row.0
                    );
                } else {
                    assert_eq!(
                        got,
                        Some(expected),
                        "{tier:?} {}: the ruled cell moved — a preset value change is a \
                         re-ruling, not a refactor",
                        row.0
                    );
                }
            }
            // A preset never names addresses.
            for owner_specific in [
                "global.caps.per_token",
                "global.caps.per_target",
                "global.caps.per_target_daily",
                "global.review.quiet_hours",
                "global.scope.denied_position_ids",
            ] {
                assert_eq!(
                    a.get(owner_specific).map(String::as_str),
                    Some("none"),
                    "{tier:?}: {owner_specific} must stay owner-specific"
                );
            }
            // The single-safe start.
            assert_eq!(
                a.get("chains.s.max_nav_allocation_pct").map(String::as_str),
                Some("100")
            );
        }
    }

    /// An explicit debt answer beats the preset column in both directions.
    #[test]
    fn an_explicit_debt_answer_beats_the_column_in_both_directions() {
        // Explicit no on the yes-column: the user wins.
        let mut p = profile("10000", RiskTier::Active);
        p.allow_debt = Some(false);
        let a = answers(&p, &["s".into()]).expect("derives");
        assert_eq!(
            a.get("global.scope.allow_debt_positions")
                .map(String::as_str),
            Some("no"),
            "explicit false must beat ACTIVE's yes-column"
        );

        // Explicit yes on the no-column: the user wins, and the caps still apply.
        let mut p = profile("10000", RiskTier::Cautious);
        p.allow_debt = Some(true);
        let a = answers(&p, &["s".into()]).expect("derives");
        assert_eq!(
            a.get("global.scope.allow_debt_positions")
                .map(String::as_str),
            Some("yes"),
            "explicit true must beat CAUTIOUS's no-column"
        );
    }

    /// The column answers only where a preset is in play; `may_borrow_from`
    /// itself still refuses silence on every long-form path.
    #[test]
    fn the_long_form_refusal_is_untouched_by_the_column() {
        let mut p = profile("10000", RiskTier::Balanced);
        p.allow_debt = None;
        p.intent = Intent::Yield;
        let err = may_borrow_from(&p).expect_err("silence still refuses outside the preset path");
        assert!(err.contains("REFUSED"), "{err}");
    }

    /// Package requirement beats the column on silence (explicit>column is
    /// tested separately above).
    #[test]
    fn a_package_requirement_beats_the_column_on_silence() {
        let debt = vec![InstalledDebtPosition {
            package_id: "dialectic/borrow".into(),
            position_id: "morpho-1".into(),
            instruction_key: "morpho.borrow.USDC".into(),
        }];
        // The cautious column says no; the installed package wins on silence.
        let mut p = profile("10000", RiskTier::Cautious);
        p.allow_debt = None;
        let a = answers_with_installed(&p, &["s".into()], &debt).expect("derives");
        assert_eq!(
            a.get("global.scope.allow_debt_positions")
                .map(String::as_str),
            Some("yes"),
            "an installed debt package answers silence before the column does"
        );

        // No package, same silence: the column's answer.
        let a = answers_with_installed(&p, &["s".into()], &[]).expect("derives");
        assert_eq!(
            a.get("global.scope.allow_debt_positions")
                .map(String::as_str),
            Some("no"),
            "with nothing installed the column still answers"
        );
    }

    /// An explicit no stays a surfaced conflict, not an override: the derivation
    /// honours the user and the caller surfaces the contradiction
    /// (`scope_contradicts_installed`).
    #[test]
    fn an_explicit_no_is_not_overridden_by_a_package_and_the_conflict_is_detectable() {
        let debt = vec![InstalledDebtPosition {
            package_id: "dialectic/borrow".into(),
            position_id: "morpho-1".into(),
            instruction_key: "morpho.borrow.USDC".into(),
        }];
        let mut p = profile("10000", RiskTier::Active);
        p.allow_debt = Some(false);
        let a = answers_with_installed(&p, &["s".into()], &debt).expect("derives");
        assert_eq!(
            a.get("global.scope.allow_debt_positions")
                .map(String::as_str),
            Some("no"),
            "the user outranks the package; the package outranks only the column"
        );
        // The conflict the caller must surface is detectable.
        assert!(
            scope_contradicts_installed(false, &debt).is_some(),
            "the surfaced-conflict path exists for exactly this state"
        );
    }

    /// The receipt-side preset spellings are the enum's own serde names: every
    /// variant's wire name normalizes to itself, and every normalized value
    /// parses back into the enum.
    #[test]
    fn preset_spellings_match_the_enum() {
        for tier in [RiskTier::Cautious, RiskTier::Balanced, RiskTier::Active] {
            let wire = serde_json::to_value(tier).unwrap();
            let name = wire.as_str().expect("serde name");
            let normalized = crate::onboard::quick_setup::normalize_preset(name)
                .unwrap_or_else(|| panic!("`{name}` must be an accepted preset spelling"));
            assert_eq!(normalized, name, "the enum's own name normalizes to itself");
            let back: RiskTier =
                serde_json::from_value(serde_json::Value::String(normalized)).unwrap();
            assert_eq!(back, tier);
        }
        // The alias is accepted by both the record boundary and the enum.
        assert_eq!(
            crate::onboard::quick_setup::normalize_preset("conservative").as_deref(),
            Some("cautious")
        );
        let t: RiskTier = serde_json::from_str("\"conservative\"").unwrap();
        assert_eq!(t, RiskTier::Cautious);
    }

    /// Cautious is the default, as a property of the type.
    #[test]
    fn the_default_preset_is_cautious() {
        assert_eq!(RiskTier::default(), RiskTier::Cautious);
        // The alias "conservative" means the same column.
        let t: RiskTier = serde_json::from_str("\"conservative\"").expect("alias parses");
        assert_eq!(t, RiskTier::Cautious);
        let t: RiskTier = serde_json::from_str("\"cautious\"").expect("the ruled name parses");
        assert_eq!(t, RiskTier::Cautious);
    }

    /// The dead-rail orderings hold at every tier: `above_per_tx < per_tx`.
    #[test]
    fn every_tier_produces_a_rail_below_its_cap() {
        for risk in [RiskTier::Cautious, RiskTier::Balanced, RiskTier::Active] {
            let t = table(risk);
            assert!(
                t.review_per_tx_bps < t.per_tx_bps,
                "{risk:?}: the review rail must bind before the hard cap"
            );
            assert!(
                t.review_daily_bps < t.daily_bps,
                "{risk:?}: same for the daily pair"
            );
            // And the derived document validates end to end.
            let m = derive(&profile("500000", risk), vec!["a".into(), "b".into()], 1)
                .expect("every tier must derive a valid document");
            assert_eq!(m.mandate.safes.len(), 2, "one document, N safes");
        }
    }

    /// A zero deposit cannot size anything.
    #[test]
    fn a_zero_deposit_is_refused_with_the_reason() {
        let err = derive(&profile("0", RiskTier::Balanced), vec!["s".into()], 1)
            .expect_err("zero deposit must be refused");
        assert!(err.to_string().contains("sized from it"), "{err}");
    }

    /// A derived scope that forbids debt while a debt package is installed is
    /// refused.
    #[test]
    fn a_derived_scope_that_contradicts_an_installed_package_is_refused() {
        let debt = vec![
            InstalledDebtPosition {
                package_id: "dialectic/borrow".into(),
                position_id: "324760".into(),
                instruction_key: "morpho-market-borrow".into(),
            },
            InstalledDebtPosition {
                package_id: "dialectic/borrow".into(),
                position_id: "329739".into(),
                instruction_key: "morpho-market-borrow".into(),
            },
        ];

        let refusal = scope_contradicts_installed(false, &debt)
            .expect("forbidding debt while a debt package is installed is a contradiction");
        assert!(refusal.contains("dialectic/borrow"), "{refusal}");
        assert!(
            refusal.contains("324760") && refusal.contains("329739"),
            "{refusal}"
        );
        // The refusal names the cause, `allow_debt`, not `intent`.
        assert!(refusal.contains("allow_debt"), "{refusal}");
        assert!(
            !refusal.contains("borrow_leverage"),
            "the intent-collapse explanation is retired; naming it now misdirects: {refusal}"
        );
        // An escape that is never named does not exist.
        assert!(refusal.contains("accept_scope_contradiction"), "{refusal}");

        // The three non-contradictions.
        assert!(
            scope_contradicts_installed(true, &debt).is_none(),
            "allowing debt with debt installed is the CORRECT pairing"
        );
        assert!(
            scope_contradicts_installed(false, &[]).is_none(),
            "forbidding debt with no debt package installed is a legitimate mandate"
        );
        assert!(
            scope_contradicts_installed(true, &[]).is_none(),
            "allowing debt with nothing installed yet is not a contradiction either"
        );
    }

    /// The precedence, stated: an explicit `allow_debt` IS the answer;
    /// `intent` only supplies one when none was given. `borrow_leverage`
    /// affirms debt by its own meaning, so it needs no second answer.
    #[test]
    fn the_explicit_debt_answer_wins_and_intent_only_fills_a_gap() {
        // Explicit "no" holds.
        let m = derive(&profile("1000", RiskTier::Balanced), vec!["s".into()], 1).unwrap();
        assert!(!m.global.scope.allow_debt_positions);

        // Intent alone affirms debt.
        let mut p = profile("1000", RiskTier::Balanced);
        p.intent = Intent::BorrowLeverage;
        p.allow_debt = None;
        let m2 = derive(&p, vec!["s".into()], 1).unwrap();
        assert!(
            m2.global.scope.allow_debt_positions,
            "borrow+leverage intent permits debt with no second question"
        );
        assert!(m2.global.caps.max_group_leverage.is_some());
    }

    /// A yield profile can also affirm debt.
    #[test]
    fn a_profile_can_express_both_yield_and_borrow() {
        let mut p = profile("1000", RiskTier::Balanced);
        p.intent = Intent::Yield;
        p.allow_debt = Some(true);
        let m = derive(&p, vec!["s".into()], 1).unwrap();
        assert!(
            m.global.scope.allow_debt_positions,
            "a yield profile that affirms debt must permit it — the capability was never \
             missing, the profile could not say it"
        );
        // The leverage bound follows the debt capability, not the intent.
        assert!(
            m.global.caps.max_group_leverage.is_some(),
            "permitting debt without a leverage cap is a worse mandate than the one this fixes"
        );
    }

    /// On the preset path, silence takes the column's headline debt cell: picking
    /// the preset answers the question. The refusal still holds where no preset
    /// is in play, and an explicit answer still beats the column.
    #[test]
    fn silence_on_the_preset_path_takes_the_columns_answer() {
        let mut p = profile("1000", RiskTier::Balanced);
        p.intent = Intent::Yield;
        p.allow_debt = None;
        let m = derive(&p, vec!["s".into()], 1)
            .expect("a picked preset answers the debt question — ruling (a)");
        assert!(
            !m.global.scope.allow_debt_positions,
            "BALANCED's column says no debt"
        );
    }

    /// An explicit "no debt" is still honoured.
    #[test]
    fn an_owner_who_explicitly_forbids_debt_still_gets_allow_debt_positions_false() {
        let mut p = profile("1000", RiskTier::Balanced);
        p.intent = Intent::Yield;
        p.allow_debt = Some(false);
        let m = derive(&p, vec!["s".into()], 1).unwrap();
        assert!(!m.global.scope.allow_debt_positions);
        // The leverage bound is the preset column's (1/2/3), not keyed on the
        // debt answer, so it survives a later edit that allows debt.
        assert_eq!(
            m.global.caps.max_group_leverage.as_deref(),
            Some("2"),
            "the BALANCED column states its leverage bound even with debt forbidden"
        );
    }

    /// The unanswered-debt question states what a wrong answer costs.
    #[test]
    fn the_profile_question_states_the_cost_of_a_wrong_answer() {
        let q = UNANSWERED_DEBT_QUESTION.to_ascii_lowercase();
        assert!(
            q.contains("new safe-owner signature"),
            "{UNANSWERED_DEBT_QUESTION}"
        );
        assert!(q.contains("re-composing"), "{UNANSWERED_DEBT_QUESTION}");
        assert!(
            q.contains("allow_debt"),
            "it must name the field to answer, not merely refuse"
        );
    }

    /// An ordinary yield-plus-borrow setup does not need the scope-contradiction
    /// override flag.
    #[test]
    fn allow_scope_contradiction_is_not_required_for_an_ordinary_yield_plus_borrow_setup() {
        let mut p = profile("1000", RiskTier::Balanced);
        p.intent = Intent::Yield;
        p.allow_debt = Some(true);
        let m = derive(&p, vec!["s".into()], 1).unwrap();
        let installed = [InstalledDebtPosition {
            package_id: "dialectic/borrow".into(),
            position_id: "1".into(),
            instruction_key: "morpho-market-debt".into(),
        }];
        assert!(
            scope_contradicts_installed(m.global.scope.allow_debt_positions, &installed).is_none(),
            "yield + borrow with the debt package installed is an ORDINARY setup and must \
             not need an override flag"
        );
        // Deliberately forbidding debt still contradicts.
        assert!(
            scope_contradicts_installed(false, &installed).is_some(),
            "deliberately forbidding debt while a debt package is installed is still the \
             contradiction the flag exists for"
        );
    }

    /// The preview shows consequences at both ends: something allowed,
    /// something reviewed or denied, and the exit always allowed.
    #[test]
    fn the_preview_spans_allow_review_deny_and_exits_are_free() {
        let m = derive(&profile("1000", RiskTier::Cautious), vec!["s".into()], 1).unwrap();
        let preview = consequence_preview(&m, "1000");
        assert!(preview.len() >= 5, "5–8 concrete examples");

        let verdicts: Vec<String> = preview
            .iter()
            .map(|p| p["verdict"].as_str().unwrap_or("").to_string())
            .collect();
        assert!(verdicts.iter().any(|v| v.starts_with("allow")));
        assert!(verdicts.iter().any(|v| v.starts_with("review")));
        assert!(verdicts.iter().any(|v| v.starts_with("deny")));
        assert!(
            verdicts.last().unwrap().contains("exits are never blocked"),
            "the fund-trap asymmetry must be visible in the preview itself"
        );
    }

    /// Turnover can exceed capital. A daily budget above the
    /// deposit is coherent; a single action above it still is not.
    #[test]
    fn a_daily_budget_above_the_deposit_is_coherent_turnover() {
        let mut m = derive(&profile("100", RiskTier::Cautious), vec!["s".into()], 1).unwrap();
        m.global.caps.daily_deployment = "500".into();
        if let Some(r) = &mut m.global.review {
            r.above_daily = "300".into();
        }
        coherence_check(&m, "100").expect("turnover above capital is coherent (D-4)");
        m.global.caps.per_tx = "150".into();
        let err = coherence_check(&m, "100").expect_err("one action above the deposit cannot bind");
        assert!(err.to_string().contains("caps.per_tx"), "{err}");
    }

    /// The preview shows a swap followed by a deposit using the daily
    /// budget twice, before anyone signs.
    #[test]
    fn the_preview_shows_a_swap_then_deposit_using_the_budget_twice() {
        let m = derive(&profile("1000", RiskTier::Balanced), vec!["s".into()], 1).unwrap();
        let rows = consequence_preview(&m, "1000");
        let row = rows
            .iter()
            .find(|r| r["action"] == "swap 8% into another asset, then deposit it")
            .expect("the two-step row");
        assert_eq!(row["amount"], "80.00");
        assert_eq!(row["daily_budget_used"], "160.00");
        assert_eq!(row["verdict"], "allow");
        assert!(row["note"].as_str().unwrap().contains("each step counts"));
    }

    /// Where the engine would hold the second step for review
    /// (the two steps cross `review.above_daily`), the preview must not say
    /// "allow".
    #[test]
    fn the_two_step_row_shows_review_when_the_daily_review_line_is_crossed() {
        let mut m = derive(&profile("1000", RiskTier::Balanced), vec!["s".into()], 1).unwrap();
        if let Some(r) = &mut m.global.review {
            r.above_daily = "100".into();
        }
        let rows = consequence_preview(&m, "1000");
        let row = rows
            .iter()
            .find(|r| r["action"] == "swap 8% into another asset, then deposit it")
            .expect("the two-step row");
        assert_eq!(row["daily_budget_used"], "160.00");
        assert_eq!(
            row["verdict"], "review (held for your veto window)",
            "{row}"
        );
    }
}
