//! The mandate: user-owned, deterministic policy config. This file's schema
//! is the mandate spec of record (prose in docs/mandate.md).
//!
//! File edits on disk are human by definition (hot-reloaded with validation
//! and a version-bump check). MCP proposals are inactive until approved on the
//! owner endpoint. The agent can never loosen its own constraints.

use std::{collections::BTreeMap, path::PathBuf};

use alloy::primitives::U256;
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Mandate {
    pub mandate: MandateHeader,
    pub caps: Caps,
    pub cadence: Cadence,
    #[serde(default)]
    pub staleness: Staleness,
    /// Review rail (comfort rail against agent misjudgment). Required with
    /// mode != "none" outside WALLED mode, where the chain runs no value checks.
    #[serde(default)]
    pub review: Option<Review>,
    /// Retired section. Still deserialized so a leftover file can be named and
    /// refused; `effective_review()` ignores it.
    #[serde(default)]
    pub confirm: Option<Confirm>,
    #[serde(default)]
    pub scope: Scope,
    /// Loss circuit breaker (cumulative-loss detection). Absent: defaults apply.
    #[serde(default)]
    pub circuit_breaker: Option<crate::policy::bleed::CircuitBreaker>,
    /// Runtime-only projection of explicit signed G1 Off. No legacy mandate
    /// file, JSON input or watchdog configuration can deserialize this flag.
    #[serde(skip)]
    pub(crate) g1_circuit_breaker_disabled: bool,
    #[serde(skip)]
    pub(crate) g1_overlay_scope_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MandateHeader {
    /// Monotonic; MUST increase on every change (registry enforces).
    pub version: u64,
    pub machine: String,
    /// Set on activation (owner approval or first valid file load), not proposal.
    #[serde(default)]
    pub activated_at: Option<String>,
    /// Set when this mandate was activated without its caps being checked
    /// against the safe's real accounting decimals (the chain read failed).
    /// Cleared on the next successful decimals read; the agent-visible policy
    /// block carries it until then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caps_unvalidated: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Caps {
    /// Accounting-currency units, decimal string (e.g. "500").
    pub per_tx: String,
    /// Per-token overrides of per_tx, keyed by token address (0x…) or symbol.
    #[serde(default)]
    pub per_token: BTreeMap<String, String>,
    /// Per-recipient per-tx caps for owner-added transfer targets (Orbit-composed
    /// egress leaves), keyed by recipient address in checksum case. A target
    /// with no entry here is refused at execution (`caps.per_target.unset`):
    /// per_tx alone is not a bound on egress to a named recipient.
    #[serde(default)]
    pub per_target: BTreeMap<String, String>,
    /// Rolling-24h cap per recipient, same key. Optional per recipient (a
    /// missing entry leaves only the per-tx cap and the global daily).
    #[serde(default)]
    pub per_target_daily: BTreeMap<String, String>,
    /// Rolling 24h: position increases + swaps out of idle.
    pub daily_deployment: String,
    /// % of NAV, checked on increases only.
    #[serde(default)]
    pub max_position_concentration_pct: Option<u8>,
    /// Exit-capacity gate: a post-increase position may not exceed this
    /// percentage of the curator's 24h exit-capacity estimate. Absent
    /// estimate: the gate passes with a warning.
    #[serde(default = "Caps::default_exit_capacity_pct")]
    pub exit_capacity_pct: u32,
}

impl Caps {
    pub fn default_exit_capacity_pct() -> u32 {
        25
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Cadence {
    /// All write executions; doubles as the gas-runaway guard.
    pub max_actions_per_hour: u32,
    pub max_actions_per_day: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Staleness {
    #[serde(default = "Staleness::default_l1")]
    pub l1_after_s: u64,
    #[serde(default = "Staleness::default_l2")]
    pub l2_after_s: u64,
    #[serde(default)]
    pub l2_policy: L2Policy,
    /// true once a market-data feed is configured: no feed then counts as L2.
    #[serde(default)]
    pub require_market_data: bool,
}

impl Staleness {
    fn default_l1() -> u64 {
        3_600
    }
    fn default_l2() -> u64 {
        21_600
    }
}

impl Default for Staleness {
    fn default() -> Self {
        Self {
            l1_after_s: Self::default_l1(),
            l2_after_s: Self::default_l2(),
            l2_policy: L2Policy::default(),
            require_market_data: false,
        }
    }
}

/// What L2-stale market data does to **increases** (and harvests).
///
/// Exits, repayments and closes are never blocked by either variant: both
/// `Hold` and `ExitOnly` spare `is_exit` at the machine gate and deny
/// increases and harvests while L2-stale. Both are kept because signed
/// documents carry them.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum L2Policy {
    /// Default. Deny increases and harvests while L2-stale. Exits always run.
    #[default]
    Hold,
    /// Same exit exemption as [`Self::Hold`]. Deny increases and harvests
    /// while L2-stale; keep unwinding.
    ExitOnly,
}

impl L2Policy {
    /// Mandate-file tokens. The engine treats both variants the same at L2.
    pub fn from_wire(s: &str) -> Option<Self> {
        match s.trim() {
            "hold" => Some(Self::Hold),
            "exit_only" => Some(Self::ExitOnly),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hold => "hold",
            Self::ExitOnly => "exit_only",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Confirm {
    /// Actions above this notional queue for human confirmation.
    pub above_per_tx: String,
    /// 24h spend crossing this queues for human confirmation.
    pub above_daily: String,
}

/// Review modes, ordered by strictness (loosening = moving DOWN this list):
/// explicit_approval > veto_window > no_review.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewMode {
    /// No human checkpoint. The agent acts alone within the hard caps; caps,
    /// the loss brake and staleness rules all still apply. Written `no_review`;
    /// the per-chain spelling `none` also reads as this.
    /// Never a default and never inferred: an owner chooses it by name.
    #[serde(rename = "no_review", alias = "none")]
    None,
    VetoWindow,
    ExplicitApproval,
}

impl ReviewMode {
    /// Strictness rank for loosening classification.
    pub fn rank(self) -> u8 {
        match self {
            ReviewMode::None => 0,
            ReviewMode::VetoWindow => 1,
            ReviewMode::ExplicitApproval => 2,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            ReviewMode::None => "no_review",
            ReviewMode::VetoWindow => "veto_window",
            ReviewMode::ExplicitApproval => "explicit_approval",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Review {
    pub mode: ReviewMode,
    /// Actions above this notional are subject to review. Empty (absent) only
    /// in `no_review` mode.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub above_per_tx: String,
    /// 24h spend crossing this subjects the action to review. Empty (absent)
    /// only in `no_review` mode.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub above_daily: String,
    /// veto_window: objection window before auto-execution.
    #[serde(default = "Review::default_window_s")]
    pub window_s: u64,
    /// "HH:MM-HH:MM" (owner-local clock) during which the veto-window clock
    /// pauses. Optional.
    #[serde(default)]
    pub quiet_hours: Option<String>,
    /// explicit_approval items expire after window_s × this.
    #[serde(default = "Review::default_expiry_multiplier")]
    pub expiry_multiplier: u32,
}

impl Review {
    pub(crate) fn default_window_s() -> u64 {
        14_400
    }
    pub(crate) fn default_expiry_multiplier() -> u32 {
        6
    }
}

impl Mandate {
    pub fn circuit_breaker_enabled(&self) -> bool {
        !self.g1_circuit_breaker_disabled
    }
    /// The review config in effect. None = no rail configured (only valid in
    /// WALLED). A `[confirm]` block is not mapped; validation refuses it.
    pub fn effective_review(&self) -> Option<Review> {
        self.review.clone()
    }
}

/// `Default` is derived: the fail-closed default for `allow_debt_positions`
/// (deny) is `false`, the zero value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Scope {
    /// May the agent open or increase DEBT positions?
    ///
    /// DEFAULTS TO FALSE: an absent field never reads as permission to borrow.
    #[serde(default = "Scope::default_allow_debt")]
    pub allow_debt_positions: bool,
    #[serde(default)]
    pub denied_position_ids: Vec<String>,
}

impl Scope {
    fn default_allow_debt() -> bool {
        false
    }
}

/// A document carrying the retired `deny_debt_positions` key is refused,
/// never migrated and never defaulted.
///
/// The rename inverts the meaning, so either reading could silently revoke or
/// grant a borrowing permission the owner signed. The user re-answers one
/// question instead.
pub fn refuse_retired_debt_key(toml_str: &str) -> Result<()> {
    let Ok(v) = toml_str.parse::<toml::Value>() else {
        return Ok(()); // a parse failure is the caller's to report, verbatim
    };
    let mut found: Vec<String> = Vec::new();
    let has = |t: Option<&toml::Value>| t.and_then(|s| s.get("deny_debt_positions")).is_some();
    if has(v.get("scope")) {
        found.push("scope.deny_debt_positions".into());
    }
    if has(v.get("global").and_then(|g| g.get("scope"))) {
        found.push("global.scope.deny_debt_positions".into());
    }
    if let Some(chains) = v.get("chains").and_then(|c| c.as_table()) {
        for (name, o) in chains {
            if o.get("deny_debt_positions").is_some() {
                found.push(format!("chains.{name}.deny_debt_positions"));
            }
        }
    }
    if found.is_empty() {
        return Ok(());
    }
    Err(Error::Config(format!(
        "this mandate uses the retired key `deny_debt_positions` ({}). It was renamed to \
         `allow_debt_positions` and THE MEANING IS INVERTED: `deny_debt_positions = true` is now \
         `allow_debt_positions = false`. Orbit will not translate it for you — reading it \
         wrongly would either revoke a permission you signed or grant one you did not, and this \
         is the field that decides whether the agent may borrow. Re-run the mandate interview, or \
         edit the key by hand and re-sign: the activation signature covers the document bytes, so \
         a renamed document needs a new signature either way.",
        found.join(", ")
    )))
}

pub fn parse_mandate(toml_str: &str) -> Result<Mandate> {
    refuse_retired_debt_key(toml_str)?;
    // A per-chain document that already carries G1 tables but not the G1 tag
    // is refused: `Mandate` ignores unknown fields (see `looks_like_global`),
    // so the tables would otherwise be dropped silently.
    if crate::policy::global::looks_like_global(toml_str) {
        return Err(Error::Config(
            crate::policy::global::LOOKS_LIKE_G1.to_string(),
        ));
    }
    // A document with the G1 tag and no tables is refused after the check
    // above, which gives the more specific message when both are present.
    if crate::policy::global::declares_g1_schema_tag(toml_str) {
        return Err(Error::Config(
            crate::policy::global::G1_TAG_WITHOUT_TABLES.to_string(),
        ));
    }
    toml::from_str(toml_str).map_err(|e| Error::Config(format!("mandate parse: {}", e)))
}

/// Mode-aware validation. `operating_mode` = "OPEN" | "FENCED" | "WALLED" | "UNKNOWN".
impl Mandate {
    /// The effective breaker params: configured section or the defaults.
    pub fn effective_circuit_breaker(&self) -> crate::policy::bleed::CircuitBreaker {
        self.circuit_breaker.clone().unwrap_or_default()
    }
}

/// The mandate-cap parse check at a safe's real accounting decimals.
///
/// Returns `Some((field, why))` when a cap or review threshold cannot be
/// interpreted. The engine (which denies) and the reporting surface (which
/// explains) both call this so they cannot diverge.
pub fn cap_parse_failure(m: &Mandate, decimals: u8) -> Option<(String, String)> {
    let mut fields: Vec<(String, String)> = vec![
        ("caps.per_tx".to_string(), m.caps.per_tx.clone()),
        (
            "caps.daily_deployment".to_string(),
            m.caps.daily_deployment.clone(),
        ),
    ];
    fields.extend(
        m.caps
            .per_token
            .iter()
            .map(|(t, v)| (format!("caps.per_token.{t}"), v.clone())),
    );
    fields.extend(
        m.caps
            .per_target
            .iter()
            .map(|(t, v)| (format!("caps.per_target.{t}"), v.clone())),
    );
    fields.extend(
        m.caps
            .per_target_daily
            .iter()
            .map(|(t, v)| (format!("caps.per_target_daily.{t}"), v.clone())),
    );
    if let Some(r) = m.effective_review().filter(|r| r.mode != ReviewMode::None) {
        fields.push(("review.above_per_tx".to_string(), r.above_per_tx.clone()));
        fields.push(("review.above_daily".to_string(), r.above_daily.clone()));
    }
    fields.into_iter().find_map(|(field, raw)| {
        parse_amount(&raw, decimals)
            .err()
            .map(|e| (field, e.to_string()))
    })
}

/// Activation-time check that `validate_mandate` cannot do.
///
/// `validate_mandate` is pure and parses amounts at a nominal 18 decimals;
/// caps are converted at evaluation with the safe's real decimals, so a cap
/// like `"2000.1234567"` is uninterpretable on a 6-decimal USDC safe. This
/// runs at activation, where the decimals are known, and delegates to
/// `cap_parse_failure`, the same detector the engine denies on.
pub fn validate_mandate_for_safe(m: &Mandate, decimals: u8) -> Result<()> {
    match cap_parse_failure(m, decimals) {
        None => Ok(()),
        Some((field, why)) => Err(Error::Config(format!(
            "refusing to activate: `{field}` does not parse at this safe's accounting decimals \
             ({decimals}): {why}. The mandate is syntactically valid but UNENFORCEABLE here — \
             every action would be denied `mandate.unparseable_cap`. Re-run get_interview_spec → \
             propose_global_mandate with an amount the accounting currency can represent, and sign that."
        ))),
    }
}

pub fn validate_mandate(m: &Mandate, operating_mode: &str) -> Result<()> {
    if m.mandate.version < 1 {
        return Err(Error::Config("mandate version must be >= 1".into()));
    }
    if m.mandate.machine.is_empty() {
        return Err(Error::Config("mandate.machine must be set".into()));
    }
    // Amount fields must parse (decimals checked with a nominal 18 here; real
    // conversion happens at evaluation with the machine's ccy decimals).
    parse_amount(&m.caps.per_tx, 18).map_err(|e| Error::Config(format!("caps.per_tx: {}", e)))?;
    parse_amount(&m.caps.daily_deployment, 18)
        .map_err(|e| Error::Config(format!("caps.daily_deployment: {}", e)))?;
    for (k, v) in &m.caps.per_token {
        parse_amount(v, 18).map_err(|e| Error::Config(format!("caps.per_token.{}: {}", k, e)))?;
    }
    // A per-target key IS a recipient address: anything else can never match
    // a leaf and would be a cap that silently binds nothing.
    for (k, v) in &m.caps.per_target {
        k.parse::<alloy::primitives::Address>().map_err(|_| {
            Error::Config(format!(
                "caps.per_target.{k}: the key must be the recipient's address (0x…, 40 hex)"
            ))
        })?;
        parse_amount(v, 18).map_err(|e| Error::Config(format!("caps.per_target.{}: {}", k, e)))?;
    }
    for (k, v) in &m.caps.per_target_daily {
        k.parse::<alloy::primitives::Address>().map_err(|_| {
            Error::Config(format!(
                "caps.per_target_daily.{k}: the key must be the recipient's address (0x…, 40 hex)"
            ))
        })?;
        parse_amount(v, 18)
            .map_err(|e| Error::Config(format!("caps.per_target_daily.{}: {}", k, e)))?;
    }
    if let Some(pct) = m.caps.max_position_concentration_pct
        && (pct == 0 || pct > 100)
    {
        return Err(Error::Config(
            "caps.max_position_concentration_pct must be 1..=100".into(),
        ));
    }
    if m.caps.exit_capacity_pct == 0 || m.caps.exit_capacity_pct > 100 {
        return Err(Error::Config(
            "caps.exit_capacity_pct must be 1..=100".into(),
        ));
    }
    if m.cadence.max_actions_per_hour == 0 || m.cadence.max_actions_per_day == 0 {
        return Err(Error::Config("cadence limits must be >= 1".into()));
    }
    if m.staleness.l1_after_s >= m.staleness.l2_after_s {
        return Err(Error::Config(
            "staleness.l1_after_s must be < l2_after_s".into(),
        ));
    }
    if let Some(cb) = &m.circuit_breaker {
        cb.validate().map_err(Error::Config)?;
    }
    if m.confirm.is_some() {
        return Err(Error::Config(
            "[confirm] is gone — rename the section to [review] and set mode = \
             \"explicit_approval\" (or veto_window). The 0.6.x mapping is not applied."
                .into(),
        ));
    }
    match (m.effective_review(), operating_mode) {
        (Some(r), mode) if r.mode == ReviewMode::None => {
            // No review: nothing is reviewed, so there are no thresholds to
            // check. Still WALLED-only on this schema.
            if let Some(q) = &r.quiet_hours {
                crate::policy::review::parse_quiet_hours(q)
                    .map_err(|e| Error::Config(format!("review.quiet_hours: {}", e)))?;
            }
            if mode != "WALLED" {
                return Err(Error::Config(format!(
                    "mandate invalid for {} mode: review.mode = \"no_review\" is only allowed in WALLED mode on a per-chain mandate (the chain runs no value checks — the review rail is not optional)",
                    mode
                )));
            }
        }
        (Some(r), _) => {
            let r_tx = parse_amount(&r.above_per_tx, 18)
                .map_err(|e| Error::Config(format!("review.above_per_tx: {}", e)))?;
            let r_daily = parse_amount(&r.above_daily, 18)
                .map_err(|e| Error::Config(format!("review.above_daily: {}", e)))?;
            // A review threshold at (or above) its hard cap is a dead review
            // rail: everything reviewable is already refused by the cap.
            // Refuse the contradiction on both rails.
            let cap_tx = parse_amount(&m.caps.per_tx, 18).unwrap_or_default();
            let cap_daily = parse_amount(&m.caps.daily_deployment, 18).unwrap_or_default();
            if r_tx >= cap_tx {
                return Err(Error::Config(format!(
                    "review.above_per_tx ({}) must be strictly below caps.per_tx ({}): at or above the hard cap the review rail can never trigger — lower the threshold or raise the cap",
                    r.above_per_tx, m.caps.per_tx
                )));
            }
            if r_daily >= cap_daily {
                return Err(Error::Config(format!(
                    "review.above_daily ({}) must be strictly below caps.daily_deployment ({}): at or above the hard cap the review rail can never trigger — lower the threshold or raise the cap",
                    r.above_daily, m.caps.daily_deployment
                )));
            }
            if r.window_s == 0 && r.mode == ReviewMode::VetoWindow {
                return Err(Error::Config(
                    "review.window_s must be > 0 for veto_window".into(),
                ));
            }
            if let Some(q) = &r.quiet_hours {
                crate::policy::review::parse_quiet_hours(q)
                    .map_err(|e| Error::Config(format!("review.quiet_hours: {}", e)))?;
            }
        }
        (None, "WALLED") => {} // on-chain value checks are the backstop
        (None, mode) => {
            return Err(Error::Config(format!(
                "mandate invalid for {} mode: a [review] section (mode, above_per_tx, above_daily) is mandatory when the chain runs no value checks — the policy engine is the PRIMARY guardrail",
                mode
            )));
        }
    }
    Ok(())
}

/// A rule value that cannot work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unworkable {
    /// `review.window_s = 0` with explicit_approval: approvals expire at
    /// `window_s × expiry_multiplier`, so each one as it is created.
    ApprovalWindowZero,
    /// `review.expiry_multiplier = 0` with explicit_approval: the same.
    ApprovalExpiryZero,
    /// `circuit_breaker.retrip_escalation_window_s` under
    /// [`crate::policy::bleed::RETRIP_ESCALATION_MIN_S`]: a re-trip would never
    /// wait for the owner.
    RetripTooShort(u64),
}

/// The values in these rules that cannot work.
pub fn unworkable_values(
    review: Option<&Review>,
    breaker: Option<&crate::policy::bleed::CircuitBreaker>,
) -> Vec<Unworkable> {
    let mut out = Vec::new();
    if let Some(r) = review.filter(|r| r.mode == ReviewMode::ExplicitApproval) {
        if r.window_s == 0 {
            out.push(Unworkable::ApprovalWindowZero);
        }
        if r.expiry_multiplier == 0 {
            out.push(Unworkable::ApprovalExpiryZero);
        }
    }
    if let Some(b) = breaker
        && b.retrip_escalation_window_s < crate::policy::bleed::RETRIP_ESCALATION_MIN_S
    {
        out.push(Unworkable::RetripTooShort(b.retrip_escalation_window_s));
    }
    out
}

impl Unworkable {
    /// The agent-data code of its refusal.
    pub fn code(self) -> &'static str {
        match self {
            Unworkable::ApprovalWindowZero => "approval_wait_zero",
            Unworkable::ApprovalExpiryZero => "approval_expiry_zero",
            Unworkable::RetripTooShort(_) => "retrip_wait_too_short",
        }
    }

    /// The rule's field, for agent data only (never in owner text).
    pub fn field(self, global: bool) -> &'static str {
        match (self, global) {
            (Unworkable::ApprovalWindowZero, true) => "global.review.window_s",
            (Unworkable::ApprovalWindowZero, false) => "review.window_s",
            (Unworkable::ApprovalExpiryZero, true) => "global.review.expiry_multiplier",
            (Unworkable::ApprovalExpiryZero, false) => "review.expiry_multiplier",
            (Unworkable::RetripTooShort(_), true) => {
                "global.circuit_breaker.retrip_escalation_window_s"
            }
            (Unworkable::RetripTooShort(_), false) => "circuit_breaker.retrip_escalation_window_s",
        }
    }

    /// The field for an agent-data code (see [`Self::code`]).
    pub fn field_for_code(code: &str, global: bool) -> Option<&'static str> {
        [
            Unworkable::ApprovalWindowZero,
            Unworkable::ApprovalExpiryZero,
            Unworkable::RetripTooShort(0),
        ]
        .into_iter()
        .find(|u| u.code() == code)
        .map(|u| u.field(global))
    }

    /// What the owner is told when a new proposal carries it.
    pub fn refusal(self) -> String {
        match self {
            Unworkable::ApprovalWindowZero => "An approval wait of 0 can't work: every request would expire the moment it is made, so nothing that needs your approval could run. Choose a longer wait.".into(),
            Unworkable::ApprovalExpiryZero => "Approval requests that expire at once can't work: nothing that needs your approval could run. Choose a later expiry.".into(),
            Unworkable::RetripTooShort(_) => format!(
                "The wait after the loss limit trips again is too short. Enter at least {} seconds.",
                crate::policy::bleed::RETRIP_ESCALATION_MIN_S
            ),
        }
    }

    /// The same value in signed rules, in the health_check advisory.
    fn advisory_part(self) -> String {
        match self {
            Unworkable::ApprovalWindowZero => "an approval wait of 0".into(),
            Unworkable::ApprovalExpiryZero => "approval requests that expire at once".into(),
            Unworkable::RetripTooShort(_) => format!(
                "a wait after the loss limit trips again of under {} seconds",
                crate::policy::bleed::RETRIP_ESCALATION_MIN_S
            ),
        }
    }
}

/// Refuse those values on rules being proposed or changed
/// (propose_global_mandate, the rules interview, the owner page's edits).
/// Never in [`validate_mandate`] or `validate_global`, which also run on load:
/// rules already signed keep loading, and health_check names the value
/// ([`unworkable_advisory`]). The refusal is plain words
/// (`Error::InputRefused`); the code names it and [`Unworkable::field`]
/// gives the field for agent data.
pub fn refuse_unworkable(
    review: Option<&Review>,
    breaker: Option<&crate::policy::bleed::CircuitBreaker>,
) -> Result<()> {
    match unworkable_values(review, breaker).into_iter().next() {
        None => Ok(()),
        Some(u) => Err(Error::InputRefused {
            code: u.code(),
            message: u.refusal(),
        }),
    }
}

/// The plain health_check advisory for signed rules that carry a
/// value [`refuse_unworkable`] would refuse on a new proposal. Not blocking.
pub fn unworkable_advisory(
    review: Option<&Review>,
    breaker: Option<&crate::policy::bleed::CircuitBreaker>,
) -> Option<String> {
    let mut parts: Vec<String> = unworkable_values(review, breaker)
        .into_iter()
        .map(Unworkable::advisory_part)
        .collect();
    let last = parts.pop()?;
    let list = if parts.is_empty() {
        last
    } else {
        format!("{} and {last}", parts.join(", "))
    };
    Some(format!("Your rules have {list}; set new rules to fix it."))
}

/// Decimal amount string → raw units at `decimals`. Rejects negatives, junk,
/// and more fractional digits than `decimals`.
///
/// The implementation lives on `portfolio::Signed`, which is in both builds
/// (this module is write-gated); one implementation serves both callers.
pub fn parse_amount(s: &str, decimals: u8) -> Result<U256> {
    crate::portfolio::Signed::parse_units(s, decimals)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FieldChange {
    pub field: String,
    pub from: String,
    pub to: String,
    pub loosening: bool,
    pub tightening: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MandateDiff {
    pub changes: Vec<FieldChange>,
    pub loosenings: Vec<String>,
    pub tightenings: Vec<String>,
}

/// Diff a proposal against the active mandate. Loosening = raising any
/// cap/threshold/cadence/staleness-window, or removing a scope deny. First
/// activation (no active mandate) lists changes with neither flag.
pub fn diff_mandates(active: Option<&Mandate>, proposed: &Mandate) -> MandateDiff {
    let mut changes: Vec<FieldChange> = Vec::new();

    // Amount-valued fields where HIGHER = looser
    let amount_fields: Vec<(&str, Option<String>, String)> = vec![
        (
            "caps.per_tx",
            active.map(|a| a.caps.per_tx.clone()),
            proposed.caps.per_tx.clone(),
        ),
        (
            "caps.daily_deployment",
            active.map(|a| a.caps.daily_deployment.clone()),
            proposed.caps.daily_deployment.clone(),
        ),
        (
            "review.above_per_tx",
            active
                .and_then(|a| a.effective_review())
                .map(|r| r.above_per_tx),
            proposed
                .effective_review()
                .map(|r| r.above_per_tx)
                .unwrap_or_default(),
        ),
        (
            "review.above_daily",
            active
                .and_then(|a| a.effective_review())
                .map(|r| r.above_daily),
            proposed
                .effective_review()
                .map(|r| r.above_daily)
                .unwrap_or_default(),
        ),
    ];
    for (field, from, to) in amount_fields {
        push_numeric_change(&mut changes, active.is_some(), field, from, to);
    }

    // Integer fields where HIGHER = looser
    let int_fields: Vec<(&str, Option<u64>, u64)> = vec![
        (
            "cadence.max_actions_per_hour",
            active.map(|a| a.cadence.max_actions_per_hour as u64),
            proposed.cadence.max_actions_per_hour as u64,
        ),
        (
            "cadence.max_actions_per_day",
            active.map(|a| a.cadence.max_actions_per_day as u64),
            proposed.cadence.max_actions_per_day as u64,
        ),
        (
            "caps.max_position_concentration_pct",
            active
                .and_then(|a| a.caps.max_position_concentration_pct)
                .map(|v| v as u64),
            proposed.caps.max_position_concentration_pct.unwrap_or(100) as u64,
        ),
        (
            "staleness.l1_after_s",
            active.map(|a| a.staleness.l1_after_s),
            proposed.staleness.l1_after_s,
        ),
        (
            "staleness.l2_after_s",
            active.map(|a| a.staleness.l2_after_s),
            proposed.staleness.l2_after_s,
        ),
    ];
    for (field, from, to) in int_fields {
        match from {
            Some(f) if f != to => changes.push(FieldChange {
                field: field.into(),
                from: f.to_string(),
                to: to.to_string(),
                loosening: to > f,
                tightening: to < f,
            }),
            None if active.is_none() => changes.push(FieldChange {
                field: field.into(),
                from: "<none>".into(),
                to: to.to_string(),
                loosening: false,
                tightening: false,
            }),
            _ => {}
        }
    }

    // Review mode: decreasing strictness (explicit > veto > none) = loosening.
    {
        let a_mode = active.and_then(|a| a.effective_review()).map(|r| r.mode);
        let p_mode = proposed.effective_review().map(|r| r.mode);
        match (a_mode, p_mode) {
            (Some(am), Some(pm)) if am != pm => changes.push(FieldChange {
                field: "review.mode".into(),
                from: am.label().into(),
                to: pm.label().into(),
                loosening: pm.rank() < am.rank(),
                tightening: pm.rank() > am.rank(),
            }),
            (None, Some(pm)) if active.is_some() => changes.push(FieldChange {
                field: "review.mode".into(),
                from: "<none>".into(),
                to: pm.label().into(),
                loosening: false,
                tightening: true,
            }),
            (Some(am), None) => changes.push(FieldChange {
                field: "review.mode".into(),
                from: am.label().into(),
                to: "<none>".into(),
                loosening: true,
                tightening: false,
            }),
            _ => {}
        }
        // A shorter veto window = loosening (less time to object).
        let a_w = active
            .and_then(|a| a.effective_review())
            .map(|r| r.window_s);
        let p_w = proposed.effective_review().map(|r| r.window_s);
        if let (Some(aw), Some(pw)) = (a_w, p_w)
            && aw != pw
        {
            changes.push(FieldChange {
                field: "review.window_s".into(),
                from: aw.to_string(),
                to: pw.to_string(),
                loosening: pw < aw,
                tightening: pw > aw,
            });
        }
    }

    // Circuit breaker: compared on effective values so an absent section
    // (= defaults) diffs against explicit params. Less sensitivity =
    // loosening: higher threshold / more allowed strikes / higher window
    // loss, or a smaller detection window / shorter escalation memory.
    if let Some(a) = active {
        let acb = a.effective_circuit_breaker();
        let pcb = proposed.effective_circuit_breaker();
        let mut cb_change = |field: &str, from: String, to: String, loosening: bool| {
            changes.push(FieldChange {
                field: format!("circuit_breaker.{field}"),
                from,
                to,
                loosening,
                tightening: !loosening,
            });
        };
        if a.circuit_breaker_enabled() != proposed.circuit_breaker_enabled() {
            cb_change(
                "enabled",
                a.circuit_breaker_enabled().to_string(),
                proposed.circuit_breaker_enabled().to_string(),
                !proposed.circuit_breaker_enabled(),
            );
        }
        if acb.bleed_threshold != pcb.bleed_threshold {
            cb_change(
                "bleed_threshold",
                acb.bleed_threshold.to_string(),
                pcb.bleed_threshold.to_string(),
                pcb.bleed_threshold > acb.bleed_threshold,
            );
        }
        if acb.max_bleeding_actions != pcb.max_bleeding_actions {
            cb_change(
                "max_bleeding_actions",
                acb.max_bleeding_actions.to_string(),
                pcb.max_bleeding_actions.to_string(),
                pcb.max_bleeding_actions > acb.max_bleeding_actions,
            );
        }
        if acb.max_window_loss_bps_of_nav != pcb.max_window_loss_bps_of_nav {
            cb_change(
                "max_window_loss_bps_of_nav",
                acb.max_window_loss_bps_of_nav.to_string(),
                pcb.max_window_loss_bps_of_nav.to_string(),
                pcb.max_window_loss_bps_of_nav > acb.max_window_loss_bps_of_nav,
            );
        }
        if acb.window_cooldown_multiple != pcb.window_cooldown_multiple {
            cb_change(
                "window_cooldown_multiple",
                acb.window_cooldown_multiple.to_string(),
                pcb.window_cooldown_multiple.to_string(),
                pcb.window_cooldown_multiple < acb.window_cooldown_multiple,
            );
        }
        if acb.retrip_escalation_window_s != pcb.retrip_escalation_window_s {
            cb_change(
                "retrip_escalation_window_s",
                acb.retrip_escalation_window_s.to_string(),
                pcb.retrip_escalation_window_s.to_string(),
                pcb.retrip_escalation_window_s < acb.retrip_escalation_window_s,
            );
        }
    }

    // scope: granting permission to borrow is the loosening.
    let active_allow_debt = active.map(|a| a.scope.allow_debt_positions);
    if let Some(f) = active_allow_debt
        && f != proposed.scope.allow_debt_positions
    {
        changes.push(FieldChange {
            field: "scope.allow_debt_positions".into(),
            from: f.to_string(),
            to: proposed.scope.allow_debt_positions.to_string(),
            loosening: !f && proposed.scope.allow_debt_positions,
            tightening: f && !proposed.scope.allow_debt_positions,
        });
    }
    if let Some(a) = active {
        for id in &a.scope.denied_position_ids {
            if !proposed.scope.denied_position_ids.contains(id) {
                changes.push(FieldChange {
                    field: format!("scope.denied_position_ids[{}]", id),
                    from: "denied".into(),
                    to: "allowed".into(),
                    loosening: true,
                    tightening: false,
                });
            }
        }
        for id in &proposed.scope.denied_position_ids {
            if !a.scope.denied_position_ids.contains(id) {
                changes.push(FieldChange {
                    field: format!("scope.denied_position_ids[{}]", id),
                    from: "allowed".into(),
                    to: "denied".into(),
                    loosening: false,
                    tightening: true,
                });
            }
        }
        // l2_policy: both variants spare exits. Recorded as a change with
        // neither loosening nor tightening flag.
        if a.staleness.l2_policy != proposed.staleness.l2_policy {
            changes.push(FieldChange {
                field: "staleness.l2_policy".into(),
                from: format!("{:?}", a.staleness.l2_policy).to_lowercase(),
                to: format!("{:?}", proposed.staleness.l2_policy).to_lowercase(),
                loosening: false,
                tightening: false,
            });
        }
    }

    let loosenings = changes
        .iter()
        .filter(|c| c.loosening)
        .map(|c| c.field.clone())
        .collect();
    let tightenings = changes
        .iter()
        .filter(|c| c.tightening)
        .map(|c| c.field.clone())
        .collect();
    MandateDiff {
        changes,
        loosenings,
        tightenings,
    }
}

fn push_numeric_change(
    changes: &mut Vec<FieldChange>,
    has_active: bool,
    field: &str,
    from: Option<String>,
    to: String,
) {
    // Compare as raw amounts at 18dp for direction.
    let to_v = parse_amount(&to, 18).ok();
    match from {
        Some(f) => {
            if f != to {
                let from_v = parse_amount(&f, 18).ok();
                let (loosening, tightening) = match (from_v, to_v) {
                    (Some(a), Some(b)) => (b > a, b < a),
                    _ => (false, false),
                };
                changes.push(FieldChange {
                    field: field.into(),
                    from: f,
                    to,
                    loosening,
                    tightening,
                });
            }
        }
        None if !has_active => {
            changes.push(FieldChange {
                field: field.into(),
                from: "<none>".into(),
                to,
                loosening: false,
                tightening: false,
            });
        }
        None => {
            // Active mandate lacked the section (WALLED); adding thresholds = tightening.
            if !to.is_empty() {
                changes.push(FieldChange {
                    field: field.into(),
                    from: "<none>".into(),
                    to,
                    loosening: false,
                    tightening: true,
                });
            }
        }
    }
}

/// The per-chain mandate under an explicit state dir.
pub fn default_mandate_path_in(state_dir: &std::path::Path, machine: &str) -> PathBuf {
    state_dir.join("mandates").join(format!("{machine}.toml"))
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) const SPEC_EXAMPLE: &str = r#"
[mandate]
version = 3
machine = "uniswap-x-filler"

[caps]
per_tx = "500"
daily_deployment = "2000"
max_position_concentration_pct = 25

[cadence]
max_actions_per_hour = 4
max_actions_per_day = 12

[staleness]
l1_after_s = 3600
l2_after_s = 21600
l2_policy = "hold"
require_market_data = false

[review]
mode = "veto_window"
above_per_tx = "250"
above_daily = "1000"
window_s = 14400
quiet_hours = "23:00-07:00"

[scope]
allow_debt_positions = false
denied_position_ids = []
"#;

    #[test]
    fn parses_spec_example() {
        let m = parse_mandate(SPEC_EXAMPLE).unwrap();
        assert_eq!(m.mandate.version, 3);
        assert_eq!(m.caps.per_tx, "500");
        assert_eq!(m.caps.max_position_concentration_pct, Some(25));
        assert_eq!(m.cadence.max_actions_per_hour, 4);
        assert_eq!(m.staleness.l2_policy, L2Policy::Hold);
        let r = m.effective_review().unwrap();
        assert_eq!(r.above_per_tx, "250");
        assert_eq!(r.mode, ReviewMode::VetoWindow);
        assert!(!m.scope.allow_debt_positions, "the document denies debt");
        validate_mandate(&m, "OPEN").unwrap();
    }

    #[test]
    fn open_mode_requires_review_section() {
        let mut m = parse_mandate(SPEC_EXAMPLE).unwrap();
        m.review = None;
        m.confirm = None;
        let err = validate_mandate(&m, "OPEN").unwrap_err();
        assert!(err.to_string().contains("review"), "{}", err);
        // WALLED tolerates its absence (chain checks are the backstop).
        validate_mandate(&m, "WALLED").unwrap();
        // mode = "none" is likewise WALLED-only.
        let mut m2 = parse_mandate(SPEC_EXAMPLE).unwrap();
        if let Some(r) = &mut m2.review {
            r.mode = ReviewMode::None;
        }
        assert!(validate_mandate(&m2, "OPEN").is_err());
        validate_mandate(&m2, "WALLED").unwrap();
    }

    /// Signed rules with an approval window or expiry of 0 (explicit_approval)
    /// or a re-trip window under 5 s still load (`validate_mandate`), with an
    /// advisory; only a new proposal is refused (`refuse_unworkable`), in
    /// plain words (no field path).
    #[test]
    fn unworkable_values_are_refused_on_proposals_only() {
        let base = parse_mandate(SPEC_EXAMPLE).unwrap();
        let cases: [(fn(&mut Mandate), &str, &str); 4] = [
            (
                |m| {
                    let r = m.review.as_mut().unwrap();
                    r.mode = ReviewMode::ExplicitApproval;
                    r.window_s = 0;
                },
                "An approval wait of 0 can't work",
                "Your rules have an approval wait of 0; set new rules to fix it.",
            ),
            (
                |m| {
                    let r = m.review.as_mut().unwrap();
                    r.mode = ReviewMode::ExplicitApproval;
                    r.expiry_multiplier = 0;
                },
                "Approval requests that expire at once can't work",
                "Your rules have approval requests that expire at once; set new rules to fix it.",
            ),
            (
                |m| {
                    m.circuit_breaker = Some(crate::policy::bleed::CircuitBreaker {
                        retrip_escalation_window_s: 0,
                        ..Default::default()
                    })
                },
                "The wait after the loss limit trips again is too short. Enter at least 5 seconds.",
                "Your rules have a wait after the loss limit trips again of under 5 seconds; set new rules to fix it.",
            ),
            (
                |m| {
                    m.circuit_breaker = Some(crate::policy::bleed::CircuitBreaker {
                        retrip_escalation_window_s: 4,
                        ..Default::default()
                    })
                },
                "The wait after the loss limit trips again is too short. Enter at least 5 seconds.",
                "Your rules have a wait after the loss limit trips again of under 5 seconds; set new rules to fix it.",
            ),
        ];
        for (set, refusal, advisory) in cases {
            let mut m = base.clone();
            set(&mut m);
            validate_mandate(&m, "OPEN").expect("signed rules still load");
            let err = refuse_unworkable(m.effective_review().as_ref(), m.circuit_breaker.as_ref())
                .unwrap_err()
                .to_string();
            assert!(err.contains(refusal), "{err}");
            // Plain words only: the field path is agent data.
            assert!(
                !err.contains("window_s")
                    && !err.contains("expiry_multiplier")
                    && !err.contains("circuit_breaker"),
                "{err}"
            );
            assert_eq!(
                unworkable_advisory(m.effective_review().as_ref(), m.circuit_breaker.as_ref())
                    .as_deref(),
                Some(advisory)
            );
        }
        // The veto window at 0 is refused on load.
        let mut veto = base.clone();
        veto.review.as_mut().unwrap().window_s = 0;
        assert!(validate_mandate(&veto, "OPEN").is_err());
        // Workable values: nothing refused, no advisory; 5 s is allowed.
        let mut ok = base.clone();
        ok.review.as_mut().unwrap().mode = ReviewMode::ExplicitApproval;
        ok.circuit_breaker = Some(crate::policy::bleed::CircuitBreaker {
            retrip_escalation_window_s: 5,
            ..Default::default()
        });
        refuse_unworkable(ok.effective_review().as_ref(), ok.circuit_breaker.as_ref()).unwrap();
        assert!(
            unworkable_advisory(ok.effective_review().as_ref(), ok.circuit_breaker.as_ref())
                .is_none()
        );
        // The field for agent data, per code.
        assert_eq!(
            Unworkable::field_for_code("retrip_wait_too_short", true),
            Some("global.circuit_breaker.retrip_escalation_window_s")
        );
        assert_eq!(
            Unworkable::field_for_code("approval_wait_zero", false),
            Some("review.window_s")
        );
        assert_eq!(Unworkable::field_for_code("other", true), None);
        // Two at once: both named.
        let mut both = base.clone();
        let r = both.review.as_mut().unwrap();
        r.mode = ReviewMode::ExplicitApproval;
        r.window_s = 0;
        both.circuit_breaker = Some(crate::policy::bleed::CircuitBreaker {
            retrip_escalation_window_s: 0,
            ..Default::default()
        });
        assert_eq!(
            unworkable_advisory(
                both.effective_review().as_ref(),
                both.circuit_breaker.as_ref()
            )
            .as_deref(),
            Some(
                "Your rules have an approval wait of 0 and a wait after the loss limit trips again of under 5 seconds; set new rules to fix it."
            )
        );
    }

    /// A leftover [confirm] mandate is refused; write [review].
    #[test]
    fn leftover_confirm_is_refused() {
        let legacy = SPEC_EXAMPLE.replace("[review]\nmode = \"veto_window\"", "[confirm]");
        let legacy = legacy
            .replace("window_s = 14400\n", "")
            .replace("quiet_hours = \"23:00-07:00\"\n", "");
        let m = parse_mandate(&legacy).unwrap();
        assert!(m.review.is_none() && m.confirm.is_some());
        let err = validate_mandate(&m, "OPEN").unwrap_err().to_string();
        assert!(err.contains("[confirm]"), "{err}");
        assert!(err.contains("[review]"), "{err}");
        assert!(m.effective_review().is_none());

        let mut both = parse_mandate(SPEC_EXAMPLE).unwrap();
        both.confirm = Some(Confirm {
            above_per_tx: "1".into(),
            above_daily: "2".into(),
        });
        assert!(validate_mandate(&both, "OPEN").is_err());
    }

    #[test]
    fn parse_amount_cases() {
        assert_eq!(parse_amount("500", 6).unwrap(), U256::from(500_000_000u64));
        assert_eq!(parse_amount("0.25", 6).unwrap(), U256::from(250_000u64));
        assert_eq!(parse_amount("0.000001", 6).unwrap(), U256::from(1u64));
        assert!(parse_amount("0.0000001", 6).is_err()); // too many decimals
        assert!(parse_amount("-5", 6).is_err());
        assert!(parse_amount("1e5", 6).is_err());
        assert!(parse_amount("", 6).is_err());
    }

    /// A document carrying the retired debt key refuses to load, with any
    /// value, on either schema: no silent reading is safe because the rename
    /// inverts the meaning, and the per-chain `Mandate` would otherwise ignore
    /// the unknown key.
    #[test]
    fn a_document_with_the_retired_debt_key_refuses_to_load() {
        for value in ["true", "false"] {
            let doc = format!(
                "[mandate]\nversion = 1\nmachine = \"m\"\n\n[caps]\nper_tx = \"1\"\ndaily_deployment = \"1\"\n\n[cadence]\nmax_actions_per_hour = 1\nmax_actions_per_day = 1\n\n[scope]\ndeny_debt_positions = {value}\n"
            );
            let err = parse_mandate(&doc)
                .expect_err("a retired-key document must not load")
                .to_string();
            assert!(
                err.contains("deny_debt_positions") && err.contains("allow_debt_positions"),
                "the refusal must name BOTH spellings so the reader can act: {err}"
            );
            assert!(
                err.contains("INVERTED"),
                "the refusal must say the meaning flipped — a reader who renames the key by hand without flipping the value gets the opposite of what they signed: {err}"
            );
        }
        // And the same key on a per-chain overlay of a G1 document.
        let g1 = "[mandate]\nschema = \"g1\"\nversion = 1\nsafes = [\"s\"]\n\n[global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\n[global.caps]\nper_tx = \"1\"\ndaily_deployment = \"1\"\n\n[chains.s]\ndeny_debt_positions = true\n";
        let err = crate::policy::global::parse_global(g1)
            .expect_err("a retired key in an overlay must not load")
            .to_string();
        assert!(err.contains("chains.s.deny_debt_positions"), "{err}");
    }

    /// Pins the direction of the debt field, not its spelling: the values
    /// mean permission end to end.
    #[test]
    fn the_debt_field_means_permission_everywhere_it_is_read() {
        // 1. Absence is denial: an absent field never reads as permission to borrow.
        let bare = "[mandate]\nversion = 1\nmachine = \"m\"\n\n[caps]\nper_tx = \"1\"\ndaily_deployment = \"1\"\n\n[cadence]\nmax_actions_per_hour = 1\nmax_actions_per_day = 1\n";
        let m = parse_mandate(bare).expect("a document without the field is valid");
        assert!(
            !m.scope.allow_debt_positions,
            "an ABSENT allow_debt_positions must mean DENY — absence-reads-as-permission is the \
             worst possible direction for the field that governs borrowing"
        );
        assert!(
            !Scope::default().allow_debt_positions,
            "the Default impl agrees"
        );

        // 2. `true` means the agent MAY borrow, `false` means it may not,
        //    read straight out of the document with no negation.
        let with = |v: &str| {
            let doc = format!(
                "[mandate]\nversion = 1\nmachine = \"m\"\n\n[caps]\nper_tx = \"1\"\ndaily_deployment = \"1\"\n\n[cadence]\nmax_actions_per_hour = 1\nmax_actions_per_day = 1\n\n[scope]\nallow_debt_positions = {v}\n"
            );
            parse_mandate(&doc)
                .expect("parses")
                .scope
                .allow_debt_positions
        };
        assert!(with("true"), "`= true` must mean the agent MAY open debt");
        assert!(!with("false"), "`= false` must mean it may not");

        // 3. Granting permission is the loosening, revoking it the tightening.
        let base = parse_mandate(bare).unwrap();
        let mut granted = base.clone();
        granted.scope.allow_debt_positions = true;
        let d = diff_mandates(Some(&base), &granted);
        assert!(
            d.loosenings
                .iter()
                .any(|f| f.contains("allow_debt_positions")),
            "granting debt must be classified as a LOOSENING: {:?}",
            d.loosenings
        );
        let d2 = diff_mandates(Some(&granted), &base);
        assert!(
            !d2.loosenings
                .iter()
                .any(|f| f.contains("allow_debt_positions")),
            "revoking debt is a tightening, never a loosening: {:?}",
            d2.loosenings
        );
    }

    #[test]
    fn diff_flags_loosening_and_tightening() {
        let active = parse_mandate(SPEC_EXAMPLE).unwrap();
        let mut proposed = active.clone();
        proposed.mandate.version = 4;
        proposed.caps.per_tx = "1000".into(); // loosening
        proposed.cadence.max_actions_per_day = 6; // tightening
        proposed.scope.denied_position_ids = vec!["7".into()]; // tightening
        let d = diff_mandates(Some(&active), &proposed);
        assert!(d.loosenings.contains(&"caps.per_tx".to_string()));
        assert!(
            d.tightenings
                .contains(&"cadence.max_actions_per_day".to_string())
        );
        assert!(
            d.tightenings
                .iter()
                .any(|f| f.contains("denied_position_ids[7]"))
        );

        // Granting debt later = loosening
        let mut looser = proposed.clone();
        looser.scope.denied_position_ids = vec![];
        looser.scope.allow_debt_positions = true;
        let d2 = diff_mandates(Some(&proposed), &looser);
        assert!(
            d2.loosenings
                .iter()
                .any(|f| f.contains("denied_position_ids[7]"))
        );
        assert!(
            d2.loosenings
                .contains(&"scope.allow_debt_positions".to_string())
        );
    }

    /// The unvalidated notice survives activation and is re-checked, not
    /// reported once.
    #[test]
    fn the_unvalidated_notice_is_persisted_and_round_trips() {
        let base = r#"
[mandate]
version = 1
machine = "m"
[caps]
per_tx = "500"
daily_deployment = "2000"
[cadence]
max_actions_per_hour = 4
max_actions_per_day = 12
[staleness]
l1_after_s = 3600
l2_after_s = 21600
[review]
mode = "explicit_approval"
above_per_tx = "250"
above_daily = "1000"
"#;
        let mut m = parse_mandate(base).unwrap();
        assert!(m.mandate.caps_unvalidated.is_none(), "clean by default");

        // Activation with the decimals read down stamps the notice.
        m.mandate.caps_unvalidated = Some("could not read accounting decimals: rpc timeout".into());

        // It must survive the registry's serialize/reload round trip (the
        // registry writes TOML and re-reads it).
        let toml_s = toml::to_string_pretty(&m).unwrap();
        let back = parse_mandate(&toml_s).unwrap();
        assert_eq!(
            back.mandate.caps_unvalidated.as_deref(),
            Some("could not read accounting decimals: rpc timeout"),
            "the notice must survive the file round trip"
        );

        // The re-check is answerable: the same caps are fine at 6dp.
        assert!(cap_parse_failure(&back, 6).is_none());

        // A mandate whose caps genuinely do not fit stays unenforceable.
        let bad = parse_mandate(&base.replace("\"2000\"", "\"2000.1234567\"")).unwrap();
        assert!(cap_parse_failure(&bad, 6).is_some());
    }

    /// A syntactically valid mandate can be unenforceable on a safe: caps are
    /// validated at a nominal 18 decimals but converted at evaluation with the
    /// safe's real decimals. Activation uses the decimals-aware check, which
    /// delegates to the same `cap_parse_failure` as the engine.
    #[test]
    fn an_over_precise_cap_cannot_be_activated_on_a_safe_that_cannot_hold_it() {
        let base = r#"
[mandate]
version = 1
machine = "m"
[caps]
per_tx = "500"
daily_deployment = "DAILY"
[cadence]
max_actions_per_hour = 4
max_actions_per_day = 12
[staleness]
l1_after_s = 3600
l2_after_s = 21600
[review]
mode = "explicit_approval"
above_per_tx = "250"
above_daily = "1000"
"#;
        let over_precise = parse_mandate(&base.replace("DAILY", "2000.1234567")).unwrap();
        let representable = parse_mandate(&base.replace("DAILY", "2000.12")).unwrap();

        // Syntactic check: both pass (the interview and hot-reload run it, with no safe).
        validate_mandate(&over_precise, "OPEN").expect("syntactically valid");
        validate_mandate(&representable, "OPEN").expect("syntactically valid");

        // On an 18-decimal safe the precise one is fine,
        validate_mandate_for_safe(&over_precise, 18).expect("18dp can hold 7 fractional digits");

        // and on a 6-decimal USDC safe it is refused at activation, naming the
        // field and the decimals.
        let err = validate_mandate_for_safe(&over_precise, 6)
            .unwrap_err()
            .to_string();
        assert!(err.contains("caps.daily_deployment"), "{err}");
        assert!(err.contains("UNENFORCEABLE"), "{err}");
        assert!(
            err.contains('6'),
            "must name the decimals it checked against: {err}"
        );

        // A representable cap activates on the same safe.
        validate_mandate_for_safe(&representable, 6).expect("2000.12 fits 6dp");

        // Activation agrees with the engine's detector.
        assert_eq!(
            cap_parse_failure(&over_precise, 6).map(|(f, _)| f),
            Some("caps.daily_deployment".to_string())
        );
        assert!(cap_parse_failure(&representable, 6).is_none());
    }

    #[test]
    fn first_activation_is_neutral() {
        let m = parse_mandate(SPEC_EXAMPLE).unwrap();
        let d = diff_mandates(None, &m);
        assert!(!d.changes.is_empty());
        assert!(d.loosenings.is_empty());
        assert!(d.tightenings.is_empty());
    }
}
