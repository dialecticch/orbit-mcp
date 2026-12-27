//! The rule engine. Pure: chain data arrives pre-gathered in `ActionFacts`
//! (the pipeline layer does valuation/counters). First deny wins; confirm
//! thresholds are checked only after every deny rule passes; every rule that
//! ran is listed for transparency. Each denial carries rule, explanation,
//! remediation.

use alloy::primitives::U256;
use serde::Serialize;

use crate::policy::{
    mandate::{Mandate, parse_amount},
    matrix::MatrixOutcome,
    room,
    sources::{Severity, StalenessTier},
};
use crate::writes::{BuiltCall, CallSpec, SimulationResult};

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum Verdict {
    Allow,
    /// Above a review threshold: how it proceeds depends on `mode` —
    /// veto_window auto-executes at the deadline unless objected;
    /// explicit_approval waits for a recorded approval.
    NeedsReview {
        mode: crate::policy::mandate::ReviewMode,
        reason: String,
    },
    Deny {
        rule: String,
        explanation: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        remediation: Option<String>,
    },
}

/// A decision the engine has reached but that cannot yet be reported.
///
/// Deliberately not `Serialize` on its own: the engine cannot tell what governed
/// the decision, so a draft becomes a reportable [`PolicyResult`] only by being
/// stamped. `Serialize` is derived only because `PolicyResult` flattens it; the
/// guard `a_policy_result_can_only_be_built_by_stamping_a_draft` keeps direct
/// serialization out.
#[derive(Debug, Clone, Serialize)]
pub struct PolicyDraft {
    /// Exact authorized accounting amount, captured before any broadcast.
    /// Post-send RPC failures must not erase deployment-budget consumption.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spend_notional_raw: Option<U256>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spend_recipient: Option<alloy::primitives::Address>,
    /// Captured at authorization; Core bookkeeping must not reprice after sending.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub core_order_notional_raw: Option<U256>,
    #[serde(flatten)]
    pub verdict: Verdict,
    pub rules_evaluated: Vec<String>,
    /// Deprecated alias read by operator notes and the shipped skills. Under G1 this
    /// is the global document's version; `governance` says which document.
    pub mandate_version: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remaining_daily_budget: Option<String>,
    pub staleness_tier: StalenessTier,
    pub severity: Severity,
    /// true in OPEN/FENCED: the chain runs no position value checks (FENCED
    /// still caps swaps and bridges); this engine is the primary guardrail.
    pub policy_is_primary: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matrix: Option<MatrixOutcome>,
    pub classification: &'static str,
    /// A declared exit with evidence it reduces something, the same predicate that
    /// spares it the hourly cadence (`cadence_exempt_exit`). Such an exit passes
    /// Orbit's own soft pause: exits are never blocked by Orbit. Serialized only
    /// when true.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub declared_exit_evidenced: bool,
    /// Advisory notes that do NOT affect the verdict (e.g. a curator/vault
    /// capacity heuristic that the authoritative simulation overrides).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// Set when Orbit's own reference connections could not be reached, so the
    /// facts this decision used are the network connection's own, not
    /// double-checked (`pipeline::reference_unavailable`). Serialized only when set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub facts_unconfirmed: Option<String>,
    /// A refusal by a counted limit, in the user's words with the value hit and the
    /// limit, the same sentence whatever else the result says. Serialized only when
    /// set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit_in_words: Option<String>,
}

impl PolicyDraft {
    /// Says what governed this decision, and thereby makes it reportable.
    ///
    /// The only way to build a [`PolicyResult`]. A `GovernanceStamp` has one producer
    /// (`pipeline::governing_mandate`), so a record's caps and provenance come from a
    /// single resolution.
    pub fn stamp(self, governance: crate::governance::GovernanceStamp) -> PolicyResult {
        PolicyResult {
            draft: self,
            governance,
        }
    }
}

/// A policy decision that CAN be reported: a draft plus what governed it.
///
/// Serializes flat, so the shape a consumer already reads is unchanged, with
/// `governance` (and the alias keys the stamp owns) added beside it.
#[derive(Debug, Clone, Serialize)]
pub struct PolicyResult {
    #[serde(flatten)]
    pub draft: PolicyDraft,
    /// What governed this decision: schema, version, and the signer and activation
    /// digest of the document the caps came from. Not optional.
    pub governance: crate::governance::GovernanceStamp,
}

/// Draft fields are reachable directly (`p.verdict`, `p.rules_evaluated`, …).
impl std::ops::Deref for PolicyResult {
    type Target = PolicyDraft;
    fn deref(&self) -> &Self::Target {
        &self.draft
    }
}

/// Everything the rules need, pre-gathered. All raw amounts are in
/// accounting-currency raw units at `ccy_decimals`.
pub struct ActionFacts<'a> {
    /// Exact fork intent overrides neutral reward-claim fallback for Core orders.
    pub core_order_direction: Option<Direction>,
    pub call: &'a CallSpec,
    pub built: &'a BuiltCall,
    pub sim: &'a SimulationResult,
    /// Action notional; None = unpriceable (invariant 4 applies to increases).
    pub notional_raw: Option<U256>,
    pub is_debt_position: bool,
    pub position_id: Option<String>,
    /// Signed NAV: the sign travels with the number and the checks branch on it.
    /// `None` means "no snapshot / unparseable", a different refusal from "NAV is
    /// non-positive".
    pub nav_raw: Option<crate::portfolio::Signed>,
    pub nav_unavailable_reason: Option<&'static str>,
    pub position_value_after_raw: Option<U256>,
    pub ccy_decimals: u8,
    /// True when a swap's output token IS the machine's accounting currency —
    /// swapping into the accounting currency is derisking (exit treatment).
    /// For a HARVEST: every one of its swap orders ends in the accounting
    /// currency (true with none, on any machine) — read only by the cadence
    /// exemption. For a SWAP it is always false on address(0)
    /// reference-currency machines (no token equals the reference).
    pub swap_into_accounting: bool,
    /// WALLED-matrix mirror outcome, precomputed by the pipeline (it holds
    /// the machine's real loss-bps guardrails). Informational: attached to
    /// the result, never enforced here — the chain enforces.
    pub matrix: Option<MatrixOutcome>,
    /// Curator data-feed facts for the position this action touches
    /// (data-feed spec v1 §6). `None` = no feed configured for this machine.
    pub feed: Option<FeedFacts>,
    /// Risk direction resolved from the CURATOR-SIGNED manifest of the
    /// position's governing package (`instructions::direction::resolve_direction`),
    /// filled by the pipeline. `Some` outranks the compiled-in verb table in
    /// `classify` — the manifest is the authority; the table is the
    /// transition fallback. `None` = no governing package declares it (or the
    /// facts were built by a path that has no package registry, e.g. tests).
    ///
    /// For a HARVEST call this is the MACHINE-level declaration (every
    /// installed package on the chain, keyed by the action verb) — a harvest
    /// governs no position. `Some(Increase)` puts the harvest on the SAME
    /// increase arm ManagePosition uses; `None` (manifest silent) leaves it
    /// neutral — unless [`Self::harvest_refusal`] says otherwise.
    pub manifest_direction: Option<Direction>,
    /// A HARVEST call the manifests forbid classifying at all (contract:
    /// package-manifest-schema.md, "top-level `egress`", Orbit-side semantics 2
    /// and 3): the verb is listed as an EGRESS by an installed package and
    /// either no direction is declared for it (`direction.undeclared_egress`)
    /// or installed packages DISAGREE about it (`direction.conflicting_egress`).
    /// A makinaX egress is a harvest with no on-chain brake, so the fallback
    /// (harvest ⇒ neutral) is the harm; policy refuses instead of inferring.
    /// Filled by `pipeline::harvest_refusal`; `None` for every other call.
    pub harvest_refusal: Option<HarvestRefusal>,
    /// The recipient of an OWNER-COMPOSED egress leaf (`owner:<label>`), from
    /// the caliber's provenance — the key the per-target caps are matched on.
    /// `None` for every call that is not such a leaf.
    pub leaf_recipient: Option<alloy::primitives::Address>,
    /// Who receives the money, when the signed permission fixes it (Token Transfers, a gas
    /// top-up, a bridge to a recipient the owner set). Read from the permission. A limit the
    /// owner signed for this address binds; without one nothing is checked or refused.
    pub fixed_recipient: Option<alloy::primitives::Address>,
    /// An address with a signed limit that this action names while its recipient can't be read.
    pub unread_recipient: Option<alloy::primitives::Address>,
    /// The verb is declared as a `request` in its package's `async_actions`: it
    /// starts an exit, so the gates that spare exits (L2 staleness, curator exit-only
    /// severity) spare it too. Filled by `pipeline::starts_declared_exit`.
    pub starts_exit: bool,
    /// `Some(open)` when the verb is the declared `collect` of its position's
    /// governing, validate-passing package; `open` says whether Orbit holds a
    /// pending request record for it. Filled by `pipeline::declared_collect_record`.
    pub collect_record_open: Option<bool>,
    /// For a HyperCore order, whether the Safe holds an open position on that market
    /// at the pinned block. `None` = not a Core order, or the position could not be
    /// read (no evidence).
    pub core_open_position: Option<bool>,
    /// The HyperCore order is a checked close (reduce-only and immediate) whose position couldn't be
    /// read, or that two connections answer differently.
    pub core_close_unread: bool,
    /// Age in seconds of the market data that governs this action's position (the
    /// same `FeedView::age_s` the staleness tier was computed from). `None` = no data
    /// has arrived. Read only to word a staleness refusal with the age and the limit.
    pub feed_age_s: Option<u64>,
}

/// Why a Harvest call cannot be classified — see [`ActionFacts::harvest_refusal`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarvestRefusal {
    /// `direction.undeclared_egress` | `direction.conflicting_egress` |
    /// `direction.egress_not_increase`.
    pub rule: &'static str,
    /// Names the verb and the package(s); shown verbatim.
    pub message: String,
}

/// The feed's binding inputs, already resolved against this machine's
/// accounting currency by the caller.
#[derive(Debug, Clone, Default)]
pub struct FeedFacts {
    /// `capacity.deposit_open`. `None` = the curator published no capacity.
    pub deposit_open: Option<bool>,
    /// `liquidity.exit_capacity_24h` in ACCOUNTING-CURRENCY raw units.
    /// `None` covers three cases the gate treats identically — field absent,
    /// JSON null, or a currency that does not match this machine — and all
    /// three mean "no data", never "zero".
    pub exit_capacity_raw: Option<U256>,
    /// The curator rates their own product (agent cross-check duty, §6.5).
    pub self_issued: bool,
    /// The position is in our rootfile but absent from the feed.
    pub missing: bool,
}

pub struct Counters {
    pub spent_24h_raw: U256,
    /// Rolling-24h spend to the recipient of the OWNER-COMPOSED egress leaf
    /// under evaluation, netted from the same ledger. `None` = the action is
    /// not such a leaf (or the reading was not taken) — a per-target daily
    /// cap that finds `None` fails CLOSED, it never assumes zero.
    pub spent_24h_to_recipient: Option<U256>,
    /// That total holds sends which could not be matched to an address and are counted in full.
    /// The last one leaves the window at this time.
    pub unmatched_until: Option<i64>,
    /// `Some(reason)` when `spent_24h_raw` is KNOWN to be a partial reading —
    /// e.g. a G1 fleet aggregate that had to drop a governed safe with no
    /// recorded accounting scale, or a global aggregation that errored and
    /// fell back to the per-safe counter. A cap bound against a knowingly
    /// smaller number is a cap that stopped binding, so the daily-deployment
    /// gate fails CLOSED for increases on an incomplete reading instead of
    /// comparing against it. Exits are never blocked by this (the caps block
    /// is increase-only).
    pub spend_incomplete: Option<String>,
    pub actions_last_hour: u64,
    pub actions_last_day: u64,
    /// Circuit-breaker state (v0.2), computed by the consumer from the
    /// shared detection core. None = breaker not evaluated (no store).
    pub breaker: Option<crate::policy::bleed::BleedState>,
    /// An earlier deposit or withdrawal on this action's position whose loss could
    /// not be measured. Holds increases on that position; exits are never held.
    /// None = nothing outstanding (or no position).
    pub unmeasured: Option<LossHold>,
}

/// Why increases on a position are held (see `pipeline::breaker::
/// unmeasured_holds` for what lifts each kind).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LossHold {
    /// The unmeasured action (or why the loss ledger could not be read).
    pub ref_id: String,
    /// Only the Safe owner resetting the loss check lifts it.
    pub owner_reset_only: bool,
    /// Only a successful re-check or the Safe owner's reset lifts it, never
    /// a later withdrawal.
    pub remeasure_only: bool,
}

impl LossHold {
    /// The plain-language refusal and what lifts it — exactly what the code
    /// does (`pipeline::breaker::{remeasure_holds, unmeasured_holds,
    /// owner_reset}`).
    pub fn explain(&self) -> (String, &'static str) {
        if self.owner_reset_only {
            (
                format!(
                    "an earlier change to this position ({}) cannot be checked for losses: it did \
                     not value this position, or it differed from the call that was checked. \
                     Adding to it is on hold",
                    self.ref_id
                ),
                "only you, the Safe owner, can lift this hold: use \"Lift the hold\" on your \
                 owner page. Withdrawals from this position stay open.",
            )
        } else if self.remeasure_only {
            (
                format!(
                    "an earlier change to this position ({}) could not yet be checked for losses, \
                     so adding to it is on hold",
                    self.ref_id
                ),
                "Orbit checks again before each new action, but if what left the Safe has no \
                 price this cannot succeed by itself: then only you, the Safe owner, can lift the \
                 hold: tell your agent to clear it, or use \"Lift the hold\" on your owner page. Withdrawals from this position \
                 stay open.",
            )
        } else {
            (
                format!(
                    "an earlier change to this position ({}) could not yet be checked for losses, \
                     so adding to it is on hold",
                    self.ref_id
                ),
                "Orbit retries the check before each new action and lifts the hold once it \
                 succeeds; a checked withdrawal from this position, or the Safe owner resetting \
                 the loss check, also lifts it. Withdrawals from this position stay open.",
            )
        }
    }
}

// `Direction` and `declared_direction` live in `instructions::direction`, which
// compose also needs; re-exported here for policy call sites.
pub use crate::instructions::direction::{Direction, declared_direction};

/// "exit" iff the position value decreases with token inflow to the Safe.
/// "neutral" = a harvest the manifest says nothing about (receive-only, e.g.
/// a reward claim). Everything else is an "increase".
///
/// A harvest is classified by the manifest first, and only then neutral: a
/// harvest-typed egress leaf has no on-chain brake (no value check, accounting or
/// cooldown; the amount is free), so a harvest whose manifest declares `increase`
/// takes the same increase arm ManagePosition takes (pricing, caps.per_tx,
/// per-token cap, daily_deployment, review). Contract: package-manifest-schema.md,
/// "top-level `egress`", Orbit-side semantics 1.
///
/// Machines whose rootfile has no accounting instruction (empty-acct sentinel,
/// `built.has_real_accounting == false`) return a structural (0,0) from
/// managePosition, so classification falls back to fork balance diffs:
/// inflow-only ⇒ exit, any outflow ⇒ increase, no evidence ⇒ increase
/// (conservative).
pub fn classify(facts: &ActionFacts) -> &'static str {
    if let Some(direction) = facts.core_order_direction {
        return match direction {
            Direction::Increase => "increase",
            Direction::Decrease => "exit",
            Direction::Neutral => "neutral",
        };
    }
    match facts.call {
        CallSpec::Harvest { .. } => match facts.manifest_direction {
            Some(Direction::Increase) => "increase",
            Some(Direction::Decrease) => "exit",
            Some(Direction::Neutral) | None => "neutral",
        },
        CallSpec::Swap { .. } => {
            if facts.swap_into_accounting {
                "exit"
            } else {
                "increase"
            }
        }
        CallSpec::ManagePosition { mgmt_action, .. } => {
            // Direction authority order: (1) the governing package's curator-signed
            // manifest (resolved by the pipeline into `manifest_direction`), (2) the
            // built-in verb table, a fallback, (3) effect inference.
            if let Some(d) = facts
                .manifest_direction
                .or_else(|| declared_direction(mgmt_action))
            {
                return match d {
                    Direction::Increase => "increase",
                    Direction::Decrease => "exit",
                    Direction::Neutral => "neutral",
                };
            }
            let diffs = &facts.sim.balance_diffs;
            let any_inflow = diffs
                .iter()
                .any(|d| d.delta.parse::<i128>().map(|v| v > 0).unwrap_or(false));
            let any_outflow = diffs
                .iter()
                .any(|d| d.delta.parse::<i128>().map(|v| v < 0).unwrap_or(false));

            if facts.built.has_real_accounting {
                match facts
                    .sim
                    .expected
                    .as_ref()
                    .and_then(|e| e.change.parse::<i128>().ok())
                {
                    Some(c) if c < 0 => {
                        // Inflow evidence when diffs exist; eth_call sims have
                        // none — accept change<0 alone (the whitelisted root
                        // bounds shapes).
                        if diffs.is_empty() || any_inflow {
                            "exit"
                        } else {
                            "increase"
                        }
                    }
                    Some(_) => "increase",
                    None => {
                        // An unreadable accounting change is not evidence of an
                        // increase. Fall back to flow shape: inflow-only is exit-shaped
                        // (do not block the exit); any outflow (or no evidence) still
                        // classifies increase, which caps can only over-restrict.
                        tracing::warn!(
                            action = %mgmt_action,
                            "risk direction undeterminable (no declared direction, unreadable accounting change) — classifying from token flows"
                        );
                        if any_inflow && !any_outflow {
                            "exit"
                        } else {
                            "increase"
                        }
                    }
                }
            } else {
                // Structural zero change: flows are the only signal.
                if any_inflow && !any_outflow {
                    "exit"
                } else {
                    "increase"
                }
            }
        }
        _ => "increase",
    }
}

/// The entry a per-address cap table has for `to`, whatever the letter case of its key.
pub(super) fn per_address(
    caps: &std::collections::BTreeMap<String, String>,
    to: alloy::primitives::Address,
) -> Option<String> {
    let key = to.to_checksum(None);
    caps.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(&key))
        .map(|(_, v)| v.clone())
}

/// Why a day's total to one address may be higher than what went there, and when that ends.
fn unmatched_words(until: i64) -> String {
    let when = chrono::DateTime::from_timestamp(until, 0)
        .map(|t| t.format("%-d %b %Y, %H:%M UTC").to_string())
        .unwrap_or_else(|| "24 hours after the last such send".into());
    format!(
        "Orbit can't tell which address some transfers of the last 24 hours went to, so it counts \
         them in full towards the limit you signed for this address. That ends by {when}"
    )
}

/// Names the address and what the owner signed for it, so the refusal can be understood.
fn unread_words(to: alloy::primitives::Address, caps: &crate::policy::mandate::Caps) -> String {
    let signed: Vec<String> = [
        (per_address(&caps.per_target, to), "per transfer"),
        (per_address(&caps.per_target_daily, to), "per day"),
    ]
    .into_iter()
    .filter_map(|(cap, per)| Some(format!("{} {per}", cap?)))
    .collect();
    format!(
        "you signed a limit for {} ({}), and Orbit can't tell how much this action sends there, \
         so nothing was sent",
        to.to_checksum(None),
        signed.join(", ")
    )
}

fn humanize(raw: U256, decimals: u8) -> String {
    crate::portfolio::humanize_u256(raw, decimals)
}

/// An age or a limit in plain words: "45 seconds", "10 minutes", "1 hour",
/// "2 hours 5 minutes". Rounds down.
pub(crate) fn age_words(s: u64) -> String {
    let plural = |n: u64, unit: &str| {
        if n == 1 {
            format!("1 {unit}")
        } else {
            format!("{n} {unit}s")
        }
    };
    match s {
        s if s < 120 => plural(s, "second"),
        s if s % 3_600 == 0 => plural(s / 3_600, "hour"),
        s if s < 7_200 => plural(s / 60, "minute"),
        s if (s % 3_600) / 60 == 0 => plural(s / 3_600, "hour"),
        s => format!(
            "{} {}",
            plural(s / 3_600, "hour"),
            plural((s % 3_600) / 60, "minute")
        ),
    }
}

/// The sentence a staleness refusal ends with: the data's age and the limit
/// it is over. When both round to the same minute ("60 minutes old, and the
/// limit is 1 hour") the words would hide the difference, so both are given
/// in seconds.
fn age_and_limit(age_s: Option<u64>, limit_s: u64) -> String {
    match age_s {
        None => format!(
            "No market data has arrived yet, and the limit is {}.",
            age_words(limit_s)
        ),
        Some(a) if a != limit_s && a / 60 == limit_s / 60 => {
            format!("It is {a} seconds old, and the limit is {limit_s} seconds.")
        }
        Some(a) => format!(
            "It is {} old, and the limit is {}.",
            age_words(a),
            age_words(limit_s)
        ),
    }
}

/// The limit for one action: the signed one, or the one of its own a token going out has.
pub(super) fn per_tx_limit(mandate: &Mandate, facts: &ActionFacts) -> Option<U256> {
    let d = facts.ccy_decimals;
    let mut limit = parse_amount(&mandate.caps.per_tx, d).ok();
    for (token, amount) in &mandate.caps.per_token {
        let outflow_token = facts
            .sim
            .balance_diffs
            .iter()
            .any(|bd| bd.delta.starts_with('-') && bd.token.eq_ignore_ascii_case(token));
        if outflow_token {
            limit = parse_amount(amount, d).ok();
        }
    }
    limit
}

/// The per-action cap refusal, with the value and the limit, both in the Safe's
/// accounting currency as the mandate states it.
pub(crate) fn per_action_words(value: &str, limit: &str) -> String {
    format!(
        "This action is worth {value}, more than your limit of {limit} for one action. Make it \
         smaller, or ask the owner to change the limit."
    )
}

/// The action-count refusal, the same words for the same rule.
pub(crate) fn cadence_words(done: u64, limit: u64, per: &str) -> String {
    let (window, rate) = if per == "day" {
        ("24 hours", "a day")
    } else {
        ("hour", "an hour")
    };
    format!(
        "{done} actions ran in the last {window}, and your limit is {limit} {rate}. It can go \
         once fewer than {limit} have run in the last {window}."
    )
}

fn deny(rule: &str, explanation: String, remediation: Option<&str>) -> Verdict {
    Verdict::Deny {
        rule: rule.to_string(),
        explanation,
        remediation: remediation.map(String::from),
    }
}

/// Exits are exempt from the action-count limits. An exit here is Orbit's own
/// classification from a declared direction, never the agent's claim and never
/// flow inference: a package-declared (or compiled-table / name-rule) decrease, a
/// reduce-only HyperCore order, or a swap into the accounting currency. A declared
/// collect step is exempt only while its request record is open.
///
/// The exit must also carry evidence that it reduces something, by sign or
/// presence only: an open position on the order's market for a reduce-only order;
/// otherwise a falling accounting change or a positive inflow to the Safe. A no-op
/// exit (reduce-only with nothing open, a zero redeem, a `cancel_approval`, a swap
/// with no inflow) stays rate-limited.
///
/// The number of actions, Orbit's own pause and protection before the first action all ask this.
fn cadence_exempt_exit(facts: &ActionFacts, is_exit: bool) -> bool {
    if !is_exit {
        return false;
    }
    if let Some(open) = facts.collect_record_open {
        // The open request record is the evidence there is something to collect.
        return open;
    }
    if facts.core_order_direction == Some(Direction::Decrease) {
        // A close doesn't wait for a reading that fails: it can only close.
        return facts.core_open_position == Some(true) || facts.core_close_unread;
    }
    let declared = match facts.call {
        CallSpec::Swap { .. } => facts.swap_into_accounting,
        // Like a plain swap, a decreasing harvest is exempt only when its swap orders
        // end in the accounting currency.
        CallSpec::Harvest { .. } => {
            facts.manifest_direction == Some(Direction::Decrease) && facts.swap_into_accounting
        }
        CallSpec::ManagePosition { mgmt_action, .. } => {
            facts
                .manifest_direction
                .or_else(|| declared_direction(mgmt_action))
                == Some(Direction::Decrease)
        }
        _ => false,
    };
    declared && reduces_something(facts)
}

/// Evidence an exit reduces something: the accounting change falls (on a machine
/// with real accounting) or a token flows into the Safe. Sign only. On a machine
/// with no accounting instruction a declared ManagePosition decrease may move
/// tokens only out (a repay, a payout to an owner), so any nonzero balance
/// movement is the evidence there; a no-op (zero redeem, `cancel_approval`) moves
/// nothing.
fn reduces_something(facts: &ActionFacts) -> bool {
    if !facts.built.has_real_accounting
        && matches!(facts.call, CallSpec::ManagePosition { .. })
        && facts
            .sim
            .balance_diffs
            .iter()
            .any(|d| d.delta.parse::<i128>().is_ok_and(|v| v != 0))
    {
        return true;
    }
    let change_falls = facts.built.has_real_accounting
        && facts
            .sim
            .expected
            .as_ref()
            .and_then(|e| e.change.parse::<i128>().ok())
            .is_some_and(|c| c < 0);
    let inflow = facts
        .sim
        .balance_diffs
        .iter()
        .any(|d| d.delta.parse::<i128>().is_ok_and(|v| v > 0));
    change_falls || inflow
}

/// The remedy when the curator refused a governing feed: the poll can't succeed
/// until the plan allows it, so the reader is sent to billing.
pub const REFUSED_REMEDY: &str = "the curator refuses this feed until the plan allows it, so \
     waiting for a poll won't help: read get_billing_status for what the plan needs. Exits, \
     repays and closes are never blocked by staleness";

/// The refusal for an increase into a position a current feed is silent about.
pub const NOT_COVERED_SENTENCE: &str = "Orbit doesn't have current information for this position, so it won't add money to it for now. Taking money out still works.";

/// The refusal for an increase into a position the curator served a caution for.
pub const SERVED_CAUTION_SENTENCE: &str = "Dialectic has flagged this position, so Orbit won't add money to it until that clears. Taking money out still works.";

pub fn evaluate(
    mandate: &Mandate,
    facts: &ActionFacts,
    counters: &Counters,
    tier: StalenessTier,
    severity: Severity,
    operating_mode: &str,
) -> PolicyDraft {
    evaluate_with_severity_reason(
        mandate,
        facts,
        counters,
        tier,
        severity,
        None,
        operating_mode,
    )
}

/// `evaluate` with the severity's provenance. `severity_unverified` is
/// `Some(reason)` when the caution is a fail-closed no-verified-data default
/// rather than a curator signal; it changes only the deny code and wording.
pub fn evaluate_with_severity_reason(
    mandate: &Mandate,
    facts: &ActionFacts,
    counters: &Counters,
    tier: StalenessTier,
    severity: Severity,
    severity_unverified: Option<&str>,
    operating_mode: &str,
) -> PolicyDraft {
    evaluate_with_reasons(
        mandate,
        facts,
        counters,
        tier,
        severity,
        severity_unverified,
        false,
        None,
        operating_mode,
    )
}

/// As [`evaluate_with_severity_reason`], with the curator's refusal of a governing
/// feed (HTTP 402) when there is one. It changes only the wording of a staleness
/// deny: the cause and the billing pointer. `severity_not_covered` marks a
/// caution that is a current feed's silence about the position, not a status the
/// curator served ([`crate::policy::SeverityResolution::NotCovered`]); it changes
/// only the wording of that deny.
#[allow(clippy::too_many_arguments)]
pub fn evaluate_with_reasons(
    mandate: &Mandate,
    facts: &ActionFacts,
    counters: &Counters,
    tier: StalenessTier,
    severity: Severity,
    severity_unverified: Option<&str>,
    severity_not_covered: bool,
    feed_refused: Option<&str>,
    operating_mode: &str,
) -> PolicyDraft {
    let mut rules: Vec<String> = Vec::new();
    let classification = classify(facts);
    let is_exit = classification == "exit";
    let is_increase = classification == "increase";
    let declared_exit_evidenced = cadence_exempt_exit(facts, is_exit);
    // A starter-kit swap is not a curator-feed increase: a machine-wide FeedView +
    // L2 Hold (or Caution / no_verified_data) must not block swaps. Caps, pause,
    // cadence, and the circuit breaker still bind. Positioned ManagePosition
    // increases still take L2 Hold.
    let skip_curator_feed = matches!(facts.call, CallSpec::Swap { .. });
    let d = facts.ccy_decimals;

    // A cap is validated at a nominal 18 decimals when the mandate is written but
    // converted here at the safe's real accounting decimals, so it can fail to parse.
    // Every gate below is `if let Some(cap)`, so a cap we cannot interpret is a deny,
    // never an absent cap. The shared detector (`policy::mandate::cap_parse_failure`)
    // is the one the reporting surface calls.
    let cap_parse_error = crate::policy::mandate::cap_parse_failure(mandate, d);
    let daily_cap = parse_amount(&mandate.caps.daily_deployment, d).ok();
    let remaining_daily = daily_cap.map(|cap| cap.saturating_sub(counters.spent_24h_raw));

    let matrix = if operating_mode == "WALLED" {
        facts.matrix.clone()
    } else {
        None
    };
    let policy_is_primary = operating_mode != "WALLED";

    // Advisory warnings, computed up front and attached to every result.
    // deposit_open is a capacity heuristic, not a revert oracle (some vaults report
    // maxDeposit(safe)=0 while the deposit succeeds), so it never hard-denies; the
    // simulation is the authoritative revert-check.
    let mut warnings: Vec<String> = Vec::new();
    if is_increase
        && let Some(feed) = &facts.feed
        && feed.deposit_open == Some(false)
    {
        warnings.push(
            "curator/vault reports deposit capacity 0 for this position \
                     (capacity.deposit_open = false); advisory only — the simulation \
                     is the authoritative revert-check"
                .into(),
        );
    }

    let base = |verdict: Verdict, rules: Vec<String>, remaining: Option<U256>| PolicyDraft {
        spend_notional_raw: if is_increase || matches!(facts.call, CallSpec::Swap { .. }) {
            facts.notional_raw
        } else {
            None
        },
        spend_recipient: facts.fixed_recipient.or(facts.leaf_recipient),
        // A Core order's own charge, keyed on the order itself.
        core_order_notional_raw: if is_increase && facts.core_order_direction.is_some() {
            facts.notional_raw
        } else {
            None
        },
        verdict,
        rules_evaluated: rules,
        mandate_version: mandate.mandate.version,
        remaining_daily_budget: remaining.map(|r| humanize(r, d)),
        staleness_tier: tier,
        severity,
        policy_is_primary,
        matrix: matrix.clone(),
        classification,
        declared_exit_evidenced,
        warnings: warnings.clone(),
        facts_unconfirmed: None,
        limit_in_words: None,
    };

    // Refuse before any gate runs: a harvest the manifests say is an egress but do
    // not (or do not agree on how to) classify. The "neutral" fallback would skip
    // cap, pause and review on an action with no on-chain brake. The message names
    // the verb and the package(s), verbatim.
    if let Some(refusal) = &facts.harvest_refusal {
        rules.push(refusal.rule.into());
        let hint = if refusal.rule == crate::gas_top_up::CORE_CREDIT_VIA_FORWARDER {
            "prepare the Safe-direct Core HYPE top-up for owner review instead; nothing was sent"
        } else if refusal.rule == "packages.records_unreadable" {
            "nothing was sent; this clears once Orbit can read its package records again"
        } else {
            "have the curator publish a manifest that declares this verb's direction (an egress \
             is `increase`), or have the owner sign a root without this action; nothing runs \
             until then"
        };
        return base(
            deny(refusal.rule, refusal.message.clone(), Some(hint)),
            rules,
            remaining_daily,
        );
    }

    // Refuse before any gate runs: an uninterpretable cap means we cannot say what
    // this mandate permits, and "cannot say" is never "permitted".
    if let Some((field, why)) = cap_parse_error {
        let rule = if field.starts_with("review.") {
            "mandate.unparseable_review_threshold"
        } else {
            "mandate.unparseable_cap"
        };
        rules.push(rule.into());
        return base(
            deny(
                rule,
                format!(
                    "mandate cap `{field}` does not parse at this safe's accounting decimals ({d}): {why}. \
                     The cap is therefore UNENFORCEABLE — every action is refused until the mandate is corrected \
                     (it was accepted at activation because caps are validated at a nominal 18 decimals)"
                ),
                Some(
                    "re-run propose_global_mandate with an amount the safe's accounting currency can represent, and have the owner sign it",
                ),
            ),
            rules,
            remaining_daily,
        );
    }

    // 1. scope: debt positions
    rules.push("scope.allow_debt_positions".into());
    if !mandate.scope.allow_debt_positions && facts.is_debt_position && !is_exit {
        return base(
            deny(
                "scope.allow_debt_positions",
                "this mandate denies debt-position increases (exits/deleveraging remain allowed)"
                    .into(),
                Some("propose a mandate change if debt positions should be in scope"),
            ),
            rules,
            remaining_daily,
        );
    }

    // 2. scope: denied position ids (untouchable in BOTH directions)
    rules.push("scope.denied_position_ids".into());
    if let Some(pid) = &facts.position_id
        && mandate.scope.denied_position_ids.contains(pid)
    {
        return base(
            deny(
                "scope.denied_position_ids",
                format!("position {} is explicitly denied by the mandate", pid),
                None,
            ),
            rules,
            remaining_daily,
        );
    }

    // 3. circuit breaker: a tripped breaker denies everything that deploys value
    // (increases and outbound swaps; classify() folds both into "increase") while
    // exits into the accounting currency stay open. WARN states never block.
    if mandate.circuit_breaker_enabled() {
        rules.push("circuit_breaker".into());
    }
    if let Some(crate::policy::bleed::BleedState::Tripped { evidence }) = &counters.breaker
        && is_increase
        && mandate.circuit_breaker_enabled()
    {
        let offenders: Vec<String> = evidence.actions.iter().map(|a| a.ref_id.clone()).collect();
        return base(
            deny(
                "circuit_breaker",
                format!(
                    "loss circuit breaker is TRIPPED ({}): increases and outbound swaps are denied; offending actions: [{}]",
                    evidence.reason,
                    offenders.join(", "),
                ),
                Some(
                    "exits into the accounting currency remain allowed (derisk if needed). The breaker \
                         resets automatically when the detection window slides clean, or via the owner page \
                         (required after an escalated re-trip).",
                ),
            ),
            rules,
            remaining_daily,
        );
    }

    // 3b. an earlier action on this position could not be checked for loss: hold
    // adding to it (never exits).
    if let Some(hold) = &counters.unmeasured
        && is_increase
        && mandate.circuit_breaker_enabled()
    {
        rules.push("circuit_breaker.unmeasured".into());
        let (explanation, remedy) = hold.explain();
        return base(
            deny("circuit_breaker.unmeasured", explanation, Some(remedy)),
            rules,
            remaining_daily,
        );
    }

    // 4. severity (hard-coded semantics)
    rules.push("severity".into());
    if skip_curator_feed {
        // Curator-feed severity is not a swap deny (see `skip_curator_feed`).
    } else {
        match severity {
            Severity::Caution if is_increase => {
                // A fail-closed no-verified-data caution is not a curator signal: say
                // which, in code and wording, so the reader knows whether to wait
                // (market) or check the feed/poller.
                let (code, detail, remedy) = match severity_unverified {
                    // A held restriction has its own plain words.
                    Some(reason) if crate::packages::retired::is_held_reason(reason) => (
                        "severity.held",
                        format!("Adding to this position is paused. {reason}."),
                        "Exits still run. This clears when the owner signs a new root without this \
                     position, or when the curator sends a new status for it.",
                    ),
                    Some(reason) => (
                        "severity.no_verified_data",
                        format!(
                            "increases paused (fail-closed): {reason}. This is NOT a curator risk signal — the safety default fires because no verified feed data is available. Remedy: ensure the feed poller is running (a long-lived `orbit-mcp` server, not a one-shot CLI call), the subscription is active, and the feed is reachable; then re-check."
                        ),
                        "exits and maintenance remain allowed; this clears when the feed delivers a verified payload",
                    ),
                    // A current feed is silent about this position.
                    None if severity_not_covered => (
                        "severity.caution",
                        NOT_COVERED_SENTENCE.into(),
                        "exits and maintenance remain allowed; re-check severity later",
                    ),
                    // The curator served a caution for this position.
                    None => (
                        "severity.caution",
                        SERVED_CAUTION_SENTENCE.into(),
                        "exits and maintenance remain allowed; re-check severity later",
                    ),
                };
                return base(deny(code, detail, Some(remedy)), rules, remaining_daily);
            }
            Severity::Exit | Severity::Blacklist
                if !is_exit && !(facts.starts_exit && !is_increase) =>
            {
                return base(
                    deny(
                        // Named `curator_exit_only` so it is not confused with
                        // mandate `l2_policy = "exit_only"`.
                        "severity.curator_exit_only",
                        // A held restriction says why, not "curator".
                        match severity_unverified {
                            Some(reason) => format!("{reason}: only exits are permitted"),
                            None => format!(
                                "curator severity is {:?}: only exits are permitted",
                                severity
                            ),
                        },
                        None,
                    ),
                    rules,
                    remaining_daily,
                );
            }
            _ => {}
        }
    }

    // 4b. curator feed: capacity + the exit-capacity gate (data-feed spec v1 §6).
    // Binds only on increases: nothing the curator publishes may block an exit.
    //
    // deposit_open is advisory (warning attached above, never a deny): the
    // pre-execution simulation is the authoritative revert-check. The exit-capacity
    // gate below is binding: it is forward-looking exitability the simulation
    // cannot see.
    //
    // Swaps skip this block: a machine-wide curator feed must not treat a
    // starter-kit swap as a venue increase.
    rules.push("feed.capacity".into());
    if !skip_curator_feed && let Some(feed) = &facts.feed {
        rules.push("feed.exit_capacity".into());
        if is_increase
            && let (Some(cap), Some(after)) =
                (feed.exit_capacity_raw, facts.position_value_after_raw)
        {
            // post-increase position ≤ pct% × 24h exit capacity
            let limit = room::share(cap, u64::from(mandate.caps.exit_capacity_pct));
            if !room::fits(after, Some(limit)) {
                return base(
                    deny(
                        "feed.exit_capacity",
                        format!(
                            "post-increase position {} exceeds {}% of the curator's 24h exit-capacity estimate {} (limit {})",
                            humanize(after, d),
                            mandate.caps.exit_capacity_pct,
                            humanize(cap, d),
                            humanize(limit, d),
                        ),
                        Some(
                            "a position you cannot exit within a day is not a position you own at that size: \
                                 reduce the increase, or raise caps.exit_capacity_pct if you accept the exit risk",
                        ),
                    ),
                    rules,
                    remaining_daily,
                );
            }
        }
        // Absent estimate ⇒ the gate passes; the warning lives in policy.derived and
        // market context.
    }

    // 5. staleness tiers
    rules.push("staleness".into());
    if !skip_curator_feed {
        match tier {
            StalenessTier::L1 if is_increase => {
                let limit = age_and_limit(facts.feed_age_s, mandate.staleness.l1_after_s);
                return base(
                    match feed_refused {
                        Some(cause) => deny(
                            "staleness.l1",
                            format!("market data is stale (L1) because {cause}. {limit}"),
                            Some(REFUSED_REMEDY),
                        ),
                        None => deny(
                            "staleness.l1",
                            format!(
                                "market data is stale (L1): no position increases; \
                                 rebalance/exit remains allowed. {limit}"
                            ),
                            Some("wait for fresh data or pass an exit action"),
                        ),
                    },
                    rules,
                    remaining_daily,
                );
            }
            StalenessTier::L2 => {
                // Invariant 2: exits, repayments and closes are never blocked by a
                // stale (or unpolled) feed, including when the Orbit host cannot open a
                // socket. Hold and ExitOnly both spare is_exit; both still deny
                // increases and harvests while L2-stale.
                let blocked = match mandate.staleness.l2_policy {
                    crate::policy::mandate::L2Policy::Hold
                    | crate::policy::mandate::L2Policy::ExitOnly => {
                        !is_exit && !(facts.starts_exit && !is_increase)
                    }
                };
                if blocked {
                    let limit = age_and_limit(facts.feed_age_s, mandate.staleness.l2_after_s);
                    return base(
                        match feed_refused {
                            Some(cause) => deny(
                                "staleness.l2",
                                format!(
                                    "market data is stale (L2) because {cause}: {}. {limit}",
                                    crate::policy::l2_staleness_effect()
                                ),
                                Some(REFUSED_REMEDY),
                            ),
                            None => deny(
                                "staleness.l2",
                                format!(
                                    "market data is stale (L2): {}. {limit}",
                                    crate::policy::l2_staleness_effect()
                                ),
                                Some(
                                    "wait for a successful feed poll, or pass an exit/repay/close — \
                                     those are never blocked by L2",
                                ),
                            ),
                        },
                        rules,
                        remaining_daily,
                    );
                }
            }
            _ => {}
        }
    }

    // A transfer to an address with a signed limit that would run on an arm without caps is refused:
    // its amount would be neither checked nor counted.
    if !is_increase
        && let Some(to) = facts.fixed_recipient
        && (per_address(&mandate.caps.per_target, to).is_some()
            || per_address(&mandate.caps.per_target_daily, to).is_some())
    {
        rules.push("caps.per_target".into());
        return base(
            deny(
                "caps.per_target.unevaluable",
                unread_words(to, &mandate.caps),
                Some(
                    "reinstall the package this transfer comes from, or have the owner sign a permissions update",
                ),
            ),
            rules,
            remaining_daily,
        );
    }

    // The same for a harvest nobody declares a direction for that names such an address while its
    // recipient can't be read. Declared actions, reward claims and every way back stay free.
    if classification == "neutral"
        && matches!(facts.call, CallSpec::Harvest { .. })
        && facts.manifest_direction.is_none()
        && let Some(capped) = facts.unread_recipient
    {
        rules.push("caps.per_target".into());
        return base(
            deny(
                "caps.per_target.unevaluable",
                unread_words(capped, &mandate.caps),
                Some(
                    "install the package that declares this action, or have the owner remove the limit",
                ),
            ),
            rules,
            remaining_daily,
        );
    }

    // Caps apply to deployments (increases). Exits and neutral actions skip
    // value caps — the conservative direction is to always allow derisking —
    // but still count toward cadence below.
    if is_increase {
        // 5. pricing (invariant 4)
        rules.push("pricing".into());
        let notional = match facts.notional_raw {
            Some(n) => n,
            None if crate::pipeline::flow_unmeasured(
                facts.call,
                &facts.sim.balance_diffs,
                crate::pipeline::accounting_measured(facts.built, facts.sim),
            ) =>
            {
                return base(
                    deny(
                        "pricing.unpriceable",
                        "the simulation measured no balance change for an action that moves value, so its value is unknown; it is never counted as zero".into(),
                        Some("Simulate again. If it keeps measuring no change, do not execute: the simulation did not observe this action. A position whose shape always measures zero here (a flash-loan loop, a routed borrow, a native-value deposit) needs an accounting instruction so its value can be measured directly"),
                    ),
                    rules,
                    remaining_daily,
                );
            }
            None => {
                return base(
                    deny(
                        "pricing.unpriceable",
                        "cannot price this action in the accounting currency (no oracle feed route / receipt-token mapping)".into(),
                        Some("register an oracle feed route or a tracked_positions mapping; unpriceable deployments are never waved through"),
                    ),
                    rules,
                    remaining_daily,
                );
            }
        };

        // 6. per-tx cap (with per-token override on the outflow token)
        rules.push("caps.per_tx".into());
        if let Some(cap) = per_tx_limit(mandate, facts)
            && !room::fits(notional, room::left(cap, U256::ZERO))
        {
            let mut draft = base(
                deny(
                    "caps.per_tx",
                    format!(
                        "action notional {} exceeds the per-tx cap {}",
                        humanize(notional, d),
                        humanize(cap, d)
                    ),
                    Some("reduce the size or propose a mandate change"),
                ),
                rules,
                remaining_daily,
            );
            draft.limit_in_words =
                Some(per_action_words(&humanize(notional, d), &humanize(cap, d)));
            return draft;
        }

        // 6b. per-target caps. An owner-composed egress leaf is money leaving the Safe to a named
        // recipient, and the per-tx cap is not a bound on that: one whose recipient has no
        // `per_target` entry is refused (fail closed). Any other transfer whose permission fixes
        // the recipient is bound by what the owner signed for that address, and by nothing when
        // nothing was signed.
        if let Some(recipient) = facts.fixed_recipient.or(facts.leaf_recipient) {
            let key = recipient.to_checksum(None);
            let cap_s = per_address(&mandate.caps.per_target, recipient);
            let daily_s = per_address(&mandate.caps.per_target_daily, recipient);
            if cap_s.is_some() || facts.leaf_recipient.is_some() {
                rules.push("caps.per_target".into());
            }
            if cap_s.is_none() && facts.leaf_recipient.is_some() {
                return base(
                    deny(
                        "caps.per_target.unset",
                        format!(
                            "this is a transfer to an owner-added target ({key}) and the mandate has no per-target cap for it — refused: the per-tx cap alone is not a bound on money leaving the Safe to a named recipient"
                        ),
                        Some(
                            "propose a mandate that names this recipient under caps.per_target (and per_target_daily if it should be bounded per day), then sign it",
                        ),
                    ),
                    rules,
                    remaining_daily,
                );
            }
            if let Some(cap_s) = cap_s {
                let cap = match parse_amount(&cap_s, d) {
                    Ok(c) => c,
                    Err(e) => {
                        return base(
                            deny(
                                "caps.per_target.unevaluable",
                                format!("caps.per_target.{key} = `{cap_s}` does not parse: {e}"),
                                Some("fix the mandate value and re-sign"),
                            ),
                            rules,
                            remaining_daily,
                        );
                    }
                };
                if !room::fits(notional, room::left(cap, U256::ZERO)) {
                    return base(
                        deny(
                            "caps.per_target",
                            format!(
                                "transfer of {} to {key} exceeds the per-transfer cap {} signed for that address",
                                humanize(notional, d),
                                humanize(cap, d)
                            ),
                            Some("reduce the size or propose a mandate change"),
                        ),
                        rules,
                        remaining_daily,
                    );
                }
            }
            if let Some(daily_s) = daily_s {
                rules.push("caps.per_target_daily".into());
                let daily = match parse_amount(&daily_s, d) {
                    Ok(c) => c,
                    Err(e) => {
                        return base(
                            deny(
                                "caps.per_target_daily.unevaluable",
                                format!(
                                    "caps.per_target_daily.{key} = `{daily_s}` does not parse: {e}"
                                ),
                                Some("fix the mandate value and re-sign"),
                            ),
                            rules,
                            remaining_daily,
                        );
                    }
                };
                let Some(sent) = counters.spent_24h_to_recipient else {
                    return base(
                        deny(
                            "caps.per_target_daily.unevaluable",
                            format!(
                                "the rolling-24h total sent to {key} was not read — a per-target daily cap cannot bind against an unknown sum, so this transfer is refused (fail-closed), not a cap breach"
                            ),
                            Some(
                                "retry; if it persists the ledger read failed — check the indexer store",
                            ),
                        ),
                        rules,
                        remaining_daily,
                    );
                };
                if let Some(why) = &counters.spend_incomplete {
                    return base(
                        deny(
                            "caps.per_target_daily.unevaluable",
                            format!(
                                "the rolling-24h total sent to {key} cannot be fully computed: {why} — refused (fail-closed), not a cap breach"
                            ),
                            Some("restore the ledger reading, then retry"),
                        ),
                        rules,
                        remaining_daily,
                    );
                }
                if !room::fits(notional, room::left(daily, sent)) {
                    let mut draft = base(
                        deny(
                            "caps.per_target_daily",
                            format!(
                                "per-target daily cap {} for {key} would be exceeded: {} sent in the last 24h, {} remaining, this transfer is {}",
                                humanize(daily, d),
                                humanize(sent, d),
                                humanize(daily.saturating_sub(sent), d),
                                humanize(notional, d)
                            ),
                            Some("wait for the rolling window or reduce the size"),
                        ),
                        rules,
                        remaining_daily,
                    );
                    if let Some(until) = counters.unmatched_until {
                        let words = unmatched_words(until);
                        if let Verdict::Deny { explanation, .. } = &mut draft.verdict {
                            explanation.push_str(". ");
                            explanation.push_str(&words);
                        }
                        draft.limit_in_words = Some(words);
                    }
                    return draft;
                }
            }
        }

        if let Some(capped) = facts.unread_recipient {
            rules.push("caps.per_target".into());
            return base(
                deny(
                    "caps.per_target.unevaluable",
                    unread_words(capped, &mandate.caps),
                    Some(
                        "use Token Transfers for this address, or have the owner remove its limit",
                    ),
                ),
                rules,
                remaining_daily,
            );
        }

        // 7. daily deployment (rolling 24h)
        rules.push("caps.daily_deployment".into());
        // An incomplete 24h reading never binds the cap: it fails closed, since
        // comparing against a knowingly smaller sum would let the cap stop binding.
        if daily_cap.is_some()
            && let Some(why) = &counters.spend_incomplete
        {
            return base(
                deny(
                    "caps.daily_deployment.unevaluable",
                    format!(
                        "the rolling-24h deployment total cannot be fully computed: {why}. A daily cap cannot bind against a partial sum, so increases are paused (fail-closed) — this is NOT a cap breach"
                    ),
                    // A refreshed snapshot can't help a Safe this computer no longer
                    // has.
                    Some(
                        if why.starts_with(
                            crate::policy::g1_runtime::REMOVED_SAFE_STILL_SIGNED
                                .trim_end_matches('.'),
                        ) {
                            "propose limits without the removed wallet (propose_global_mandate) and have the owner sign them, then retry"
                        } else {
                            "restore the missing reading: call get_portfolio with fresh: true for each named Safe (that records a snapshot with its accounting scale), then retry"
                        },
                    ),
                ),
                rules,
                remaining_daily,
            );
        }
        if let Some(cap) = daily_cap
            && !room::fits(notional, room::left(cap, counters.spent_24h_raw))
        {
            let remaining = cap.saturating_sub(counters.spent_24h_raw);
            return base(
                deny(
                    "caps.daily_deployment",
                    format!(
                        "daily deployment cap {} would be exceeded: {} deployed in the last 24h, {} remaining, action needs {}",
                        humanize(cap, d),
                        humanize(counters.spent_24h_raw, d),
                        humanize(remaining, d),
                        humanize(notional, d)
                    ),
                    Some("wait for the rolling window or reduce the size"),
                ),
                rules,
                Some(remaining),
            );
        }

        // 8. concentration: a position-scoped cap ("post-action position value /
        // NAV"). Actions without a position (swaps, harvests) are governed by
        // pricing/per-tx/daily caps; the cap does not apply. For positions,
        // unverifiable NAV/value still denies (invariant 4).
        if let Some(max_pct) = mandate
            .caps
            .max_position_concentration_pct
            .filter(|_| facts.position_id.is_some())
        {
            rules.push("caps.concentration".into());
            // The numerator is not `position_value_after_raw` for a debt position:
            // that is the unsigned magnitude `managePosition` returns, and growing a
            // borrow can only reduce net exposure to the venue. A borrow is still
            // governed by per-tx, daily deployment, pricing, cadence, staleness, the
            // WALLED matrix and `allow_debt_positions`; the concentration exemption is
            // named in `rules_evaluated`. A looped credit position is measured gross,
            // i.e. over-blocked, which is the safe direction.
            if facts.is_debt_position {
                rules.push("caps.concentration.debt_exempt".into());
            } else {
                match (facts.nav_raw, facts.position_value_after_raw) {
                    (Some(nav), Some(after)) if nav.is_positive() => {
                        // after / nav > pct/100  ⟺  after * 100 > nav * pct
                        if !room::fits(after, Some(room::share(nav.abs(), u64::from(max_pct)))) {
                            return base(
                                deny(
                                    "caps.concentration",
                                    format!(
                                        "post-action position value {} would exceed {}% of NAV {}",
                                        humanize(after, d),
                                        max_pct,
                                        nav.humanize(d)
                                    ),
                                    Some("reduce the size or diversify first"),
                                ),
                                rules,
                                remaining_daily,
                            );
                        }
                    }
                    // A measured non-positive NAV: concentration against a zero or
                    // negative denominator is undefined, never permissive. The refusal
                    // says what it knows rather than "unverifiable", since the remedies
                    // differ.
                    (Some(nav), _) if !nav.is_positive() => {
                        return base(
                            deny(
                                "caps.concentration.nav_non_positive",
                                format!(
                                    "NAV is {} ({}) — a concentration cap divides by NAV, and against a non-positive NAV every position is undefined or infinite concentration. This is a MEASURED value, not a missing one: increases are refused while NAV is non-positive. Exits, repays and other de-risking are unaffected and remain available.",
                                    nav.humanize(d),
                                    if nav.is_zero() { "zero" } else { "negative" }
                                ),
                                Some(
                                    "repay debt or add collateral to bring NAV positive; de-risking actions are not gated by this",
                                ),
                            ),
                            rules,
                            remaining_daily,
                        );
                    }
                    _ => {
                        let dir = if is_exit {
                            crate::truth::ExposureDirection::Decrease
                        } else if is_increase {
                            crate::truth::ExposureDirection::Increase
                        } else {
                            crate::truth::ExposureDirection::Neutral
                        };
                        if facts.nav_raw.is_none() {
                            let nav = crate::truth::Tri::<()>::unknown(
                                facts
                                    .nav_unavailable_reason
                                    .unwrap_or("the portfolio snapshot did not yield a NAV"),
                            );
                            if let Some(explanation) = crate::truth::nav_unknown_denial(&nav, dir) {
                                return base(
                                    deny(
                                        "concentration.unverifiable",
                                        explanation,
                                        Some(
                                            "ensure the portfolio snapshot is fresh and the position is priceable",
                                        ),
                                    ),
                                    rules,
                                    remaining_daily,
                                );
                            }
                            // Exit / neutral (invariant 2): do not trap the position
                            // behind a NAV-relative cap.
                        } else {
                            return base(
                                deny(
                                    "concentration.unverifiable",
                                    "the mandate caps position concentration but the post-action position value is unavailable — cannot verify, therefore refused".into(),
                                    Some("ensure the portfolio snapshot is fresh and the position is priceable"),
                                ),
                                rules,
                                remaining_daily,
                            );
                        }
                    }
                }
            }
        }
    }

    // 8b. the breaker's cumulative-loss limit is a share of the Safe's value. When
    // that value is unknown or not positive the limit cannot be measured (the
    // agent's connection can make it unknown on purpose), so risk-increasing
    // actions are refused. Exits and decreases stay open. After the concentration
    // cap, so its own, more specific words come first.
    if mandate.circuit_breaker_enabled() && is_increase {
        let measured = facts.nav_raw.filter(|n| n.is_positive());
        if measured.is_none() {
            // An unread value is a reading refusal (its rule ends like the other reading
            // rules, so a reviewed send is kept for another approval); a value read as zero or
            // below is not.
            let rule = match facts.nav_raw {
                Some(_) => "circuit_breaker.nav_unknown",
                None => "circuit_breaker.nav_unknown.nav_unread_safe",
            };
            rules.push(rule.into());
            let explanation = match facts.nav_raw {
                Some(_) => "your Safe's value is zero or below, so recent losses cannot be \
                            measured against it. Adding to positions and swaps out are paused"
                    .to_string(),
                None => "Orbit could not work out your Safe's value for this action, so it \
                         cannot check recent losses against it. Adding to positions and swaps \
                         out are paused"
                    .to_string(),
            };
            return base(
                deny(
                    rule,
                    explanation,
                    Some(
                        "exits and withdrawals still run. Try again in a moment; if it keeps \
                         happening, check your Safe's holdings: ask your agent, or look on your owner page.",
                    ),
                ),
                rules,
                remaining_daily,
            );
        }
    }

    // 9. cadence: declared exits are exempt at every severity; at Exit/Blacklist
    // severity every exit is. Exempt actions still count (the counters are real
    // on-chain activity); an on-chain module cooldown is unaffected.
    let declared_exit = cadence_exempt_exit(facts, is_exit);
    if declared_exit {
        rules.push("cadence.exit_exempt".into());
    }
    let cadence_exempt =
        declared_exit || (is_exit && matches!(severity, Severity::Exit | Severity::Blacklist));
    if !cadence_exempt {
        rules.push("cadence.hourly".into());
        if counters.actions_last_hour + 1 > mandate.cadence.max_actions_per_hour as u64 {
            let mut draft = base(
                deny(
                    "cadence.hourly",
                    format!(
                        "{} actions in the last hour; the mandate allows {} per hour{}",
                        counters.actions_last_hour,
                        mandate.cadence.max_actions_per_hour,
                        // Say plainly why a swap waits, including one into USDC on a
                        // Safe that counts value in US dollars.
                        if matches!(facts.call, CallSpec::Swap { .. }) {
                            ". A swap, including one into USDC, isn't counted as an exit, so it \
                             waits for the hourly limit"
                        } else {
                            ""
                        }
                    ),
                    Some("wait — this cap doubles as the gas-runaway guard"),
                ),
                rules,
                remaining_daily,
            );
            draft.limit_in_words = Some(cadence_words(
                counters.actions_last_hour,
                mandate.cadence.max_actions_per_hour as u64,
                "hour",
            ));
            return draft;
        }
        rules.push("cadence.daily".into());
        if counters.actions_last_day + 1 > mandate.cadence.max_actions_per_day as u64 {
            let mut draft = base(
                deny(
                    "cadence.daily",
                    format!(
                        "{} actions in the last 24h; the mandate allows {} per day",
                        counters.actions_last_day, mandate.cadence.max_actions_per_day
                    ),
                    None,
                ),
                rules,
                remaining_daily,
            );
            draft.limit_in_words = Some(cadence_words(
                counters.actions_last_day,
                mandate.cadence.max_actions_per_day as u64,
                "day",
            ));
            return draft;
        }
    }

    if is_increase && let Some(reason) = &mandate.g1_overlay_scope_error {
        rules.push(super::overlay_scope::RULE.into());
        return base(
            deny(
                super::overlay_scope::RULE,
                reason.clone(),
                Some("review a corrective chain-scoped proposal and re-sign"),
            ),
            rules,
            remaining_daily,
        );
    }

    // 10. review thresholds (increases only; only when configured and the
    // mode reviews at all)
    if is_increase {
        let review = mandate
            .effective_review()
            .filter(|r| r.mode != crate::policy::mandate::ReviewMode::None);
        if let (Some(review), Some(notional)) = (review, facts.notional_raw) {
            rules.push("review.above_per_tx".into());
            // Unparseable thresholds are caught up-front by the shared detector
            // (mandate::cap_parse_failure), so by here both parse.
            let per_tx_threshold = parse_amount(&review.above_per_tx, d);
            let daily_threshold = parse_amount(&review.above_daily, d);
            if let Ok(threshold) = per_tx_threshold
                && notional > threshold
            {
                return base(
                    Verdict::NeedsReview {
                        mode: review.mode,
                        reason: format!(
                            "notional {} exceeds the review threshold {} ({})",
                            humanize(notional, d),
                            humanize(threshold, d),
                            review.mode.label()
                        ),
                    },
                    rules,
                    remaining_daily,
                );
            }
            rules.push("review.above_daily".into());
            if let Ok(threshold) = daily_threshold
                && counters.spent_24h_raw + notional > threshold
            {
                return base(
                    Verdict::NeedsReview {
                        mode: review.mode,
                        reason: format!(
                            "24h deployment would reach {} (review threshold {}, {})",
                            humanize(counters.spent_24h_raw + notional, d),
                            humanize(threshold, d),
                            review.mode.label()
                        ),
                    },
                    rules,
                    remaining_daily,
                );
            }
        }
    }

    base(Verdict::Allow, rules, remaining_daily)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::mandate::parse_mandate;
    use crate::writes::{BuiltCall, CallSpec, SimReceipt, SimulationResult};
    use alloy::primitives::{Address, Bytes};

    fn mandate() -> Mandate {
        parse_mandate(
            r#"
[mandate]
version = 7
machine = "m"
[caps]
per_tx = "500"
daily_deployment = "2000"
max_position_concentration_pct = 25
[cadence]
max_actions_per_hour = 4
max_actions_per_day = 12
[review]
mode = "explicit_approval"
above_per_tx = "250"
above_daily = "1000"
[scope]
allow_debt_positions = false
denied_position_ids = ["9"]
"#,
        )
        .unwrap()
    }

    fn spec() -> CallSpec {
        CallSpec::ManagePosition {
            mgmt_action: "aavev3.add_collateral.USDC".into(),
            mgmt_params: Default::default(),
            acct_action: None,
            acct_params: Default::default(),
        }
    }

    fn built() -> BuiltCall {
        BuiltCall {
            to: Address::repeat_byte(2),
            data: Bytes::from(vec![1, 2, 3, 4]),
            value: alloy::primitives::U256::ZERO,
            label: "manage_position",
            summary_json: "{}".into(),
            affected_tokens: vec![],
            is_manage_position: true,
            has_real_accounting: true,
        }
    }

    #[test]
    fn classify_without_real_accounting_uses_flows() {
        let mut h = f(0); // structural zero change
        // An undeclared verb: a declared one short-circuits before the flows are read.
        h.call = spec_named("venue.place_limit_order.USDC");
        h.built.has_real_accounting = false;
        // inflow-only → exit
        h.sim.balance_diffs = vec![crate::writes::simulate::BalanceDiff {
            token: "0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48".into(),
            before: Some("0".into()),
            after: Some("50".into()),
            delta: "50".into(),
        }];
        assert_eq!(classify(&facts(&h, Some(1))), "exit");
        // any outflow → increase
        h.sim.balance_diffs[0].delta = "-50".into();
        assert_eq!(classify(&facts(&h, Some(1))), "increase");
        // no evidence → increase (conservative)
        h.sim.balance_diffs.clear();
        assert_eq!(classify(&facts(&h, Some(1))), "increase");
    }

    #[test]
    fn classify_matches_the_compiled_direction_table() {
        for (verb, want) in [
            ("add_collateral", "increase"),
            ("redeem_vault", "exit"),
            ("repay_asset", "exit"),
            ("account_vault", "neutral"),
        ] {
            let mut h = f(0);
            h.call = spec_named(&format!("p.{verb}.USDC"));
            assert_eq!(
                classify(&facts(&h, Some(1))),
                want,
                "{verb} must classify as {want}"
            );
        }
    }

    /// Recorded-fixture parity: the Tenderly facts-sim path (parse asset changes →
    /// Safe deltas) must classify identically to the anvil path's balance diffs on
    /// the same scenario (Aave supply: 300 USDC out of the Safe, 300 aEthUSDC minted
    /// to it).
    #[test]
    fn tenderly_flow_evidence_classifies_like_the_anvil_path() {
        let fixture = include_str!("../../tests/fixtures/tenderly_sim_response.json");
        let parsed = crate::simulation::tenderly::parse_simulate_response(fixture).unwrap();
        assert!(parsed.success);
        let safe: Address = "0xe599729C2EF323B5758211ee4908CF384Eb18E44"
            .parse()
            .unwrap();
        let tenderly_diffs =
            crate::writes::simulate::diffs_from_asset_changes(safe, &parsed.asset_changes);

        // The anvil path measures the same flows as before/after balances.
        let anvil_diffs = vec![
            crate::writes::simulate::BalanceDiff {
                token: "0x98c23e9d8f34fefb1b7bd6a91b7ff122f4e16f5c".into(),
                before: Some("0".into()),
                after: Some("300000000".into()),
                delta: "300000000".into(),
            },
            crate::writes::simulate::BalanceDiff {
                token: "0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48".into(),
                before: Some("300000000".into()),
                after: Some("0".into()),
                delta: "-300000000".into(),
            },
        ];

        // Same tokens, same signed deltas.
        let key = |d: &crate::writes::simulate::BalanceDiff| (d.token.clone(), d.delta.clone());
        assert_eq!(
            tenderly_diffs.iter().map(key).collect::<Vec<_>>(),
            anvil_diffs.iter().map(key).collect::<Vec<_>>(),
            "tenderly asset changes must reduce to the anvil path's deltas"
        );

        // And identical policy classification on an empty-accounting machine.
        let mut h = f(0);
        h.built.has_real_accounting = false;
        h.sim.balance_diffs = anvil_diffs;
        let anvil_class = classify(&facts(&h, Some(1)));
        h.sim.balance_diffs = tenderly_diffs;
        let tenderly_class = classify(&facts(&h, Some(1)));
        assert_eq!(anvil_class, tenderly_class);
        assert_eq!(anvil_class, "increase"); // outflow present → increase
    }

    fn sim(change: i128) -> SimulationResult {
        SimulationResult {
            core_writer: None,
            gas_budget: None,
            fork_state: None,
            fork_state_note: None,
            sim_receipt: SimReceipt {
                id: "sim_t".into(),
                issued_block: 1,
                expires_block: 21,
            },
            success: true,
            operating_mode: "OPEN".into(),
            block: 1,
            backend: "eth_call".into(),
            gas_estimate: Some(100_000),
            expected: Some(crate::writes::simulate::ExpectedChange {
                value: "1000".into(),
                change: change.to_string(),
            }),
            balance_diffs: vec![],
            error: None,
            backend_override_ignored: None,
            sim_backend_fallback_from: None,
            fidelity_note: None,
            call: crate::writes::simulate::CallEcho {
                from: "0x".into(),
                to: "0x".into(),
                data: "0x".into(),
                value: "0".into(),
            },
            policy: None,
            timings: None,
            ready_to_execute: None,
            next: None,
        }
    }

    struct F {
        call: CallSpec,
        built: BuiltCall,
        sim: SimulationResult,
    }

    fn f(change: i128) -> F {
        // Negative change means the test intends an exit, so the action is named like
        // one: the rootfile's verb is authoritative in the direction table.
        F {
            call: if change < 0 {
                spec_named("aavev3.withdraw_collateral.USDC")
            } else {
                spec()
            },
            built: built(),
            sim: sim(change),
        }
    }

    /// A spec whose management action is named — for tests that care which way
    /// the action declares itself.
    fn spec_named(mgmt_action: &str) -> CallSpec {
        CallSpec::ManagePosition {
            mgmt_action: mgmt_action.into(),
            mgmt_params: Default::default(),
            acct_action: None,
            acct_params: Default::default(),
        }
    }

    fn facts<'a>(h: &'a F, notional: Option<u64>) -> ActionFacts<'a> {
        ActionFacts {
            nav_unavailable_reason: None,
            core_order_direction: None,
            call: &h.call,
            built: &h.built,
            sim: &h.sim,
            notional_raw: notional.map(|n| U256::from(n) * U256::from(1_000_000u64)), // 6dp ccy
            is_debt_position: false,
            position_id: Some("1".into()),
            nav_raw: Some(crate::portfolio::Signed::credit(
                U256::from(4_000u64) * U256::from(1_000_000u64),
            )),
            position_value_after_raw: Some(U256::from(500u64) * U256::from(1_000_000u64)),
            ccy_decimals: 6,
            swap_into_accounting: false,
            matrix: None,
            feed: None,
            manifest_direction: None,
            harvest_refusal: None,
            leaf_recipient: None,
            fixed_recipient: None,
            unread_recipient: None,
            starts_exit: false,
            collect_record_open: None,
            core_open_position: None,
            core_close_unread: false,
            feed_age_s: None,
        }
    }

    fn zero_counters() -> Counters {
        Counters {
            spent_24h_raw: U256::ZERO,
            spent_24h_to_recipient: None,
            unmatched_until: None,
            spend_incomplete: None,
            actions_last_hour: 0,
            actions_last_day: 0,
            breaker: None,
            unmeasured: None,
        }
    }

    fn verdict_rule(r: &PolicyDraft) -> Option<&str> {
        match &r.verdict {
            Verdict::Deny { rule, .. } => Some(rule.as_str()),
            _ => None,
        }
    }

    #[test]
    fn unresolved_overlay_refuses_increases_without_overriding_other_guards() {
        let mut m = mandate();
        m.g1_overlay_scope_error = Some("ambiguous legacy chain scope".into());
        let h = f(100);
        let run = |amount| {
            evaluate(
                &m,
                &facts(&h, Some(amount)),
                &zero_counters(),
                StalenessTier::None,
                Severity::Normal,
                "OPEN",
            )
        };
        assert_eq!(verdict_rule(&run(100)), Some("global.overlay_scope"));
        assert_eq!(verdict_rule(&run(600)), Some("caps.per_tx"));
        // The value and the limit, in the user's words.
        let words = run(600).limit_in_words.unwrap();
        assert!(
            words.starts_with("This action is worth 600")
                && words.contains("more than your limit of 500"),
            "{words}"
        );
        let exit = f(-100);
        let result = evaluate(
            &m,
            &facts(&exit, Some(100)),
            &zero_counters(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert_eq!(result.classification, "exit");
        assert!(matches!(result.verdict, Verdict::Allow));
    }

    #[test]
    fn explicit_g1_breaker_off_skips_only_the_breaker_and_on_restores_denial() {
        let mut m = mandate();
        let h = f(100);
        let mut counters = zero_counters();
        counters.breaker = Some(crate::policy::bleed::BleedState::Tripped {
            evidence: crate::policy::bleed::TripEvidence {
                reason: "loss window".into(),
                trigger: "strikes".into(),
                window_s: 600,
                actions: vec![],
                total_window_loss_raw: "300".into(),
            },
        });
        let evaluate_at = |m: &Mandate, amount| {
            evaluate(
                m,
                &facts(&h, Some(amount)),
                &counters,
                StalenessTier::None,
                Severity::Normal,
                "OPEN",
            )
        };
        assert_eq!(verdict_rule(&evaluate_at(&m, 100)), Some("circuit_breaker"));
        m.g1_circuit_breaker_disabled = true;
        assert!(matches!(evaluate_at(&m, 100).verdict, Verdict::Allow));
        assert_eq!(verdict_rule(&evaluate_at(&m, 600)), Some("caps.per_tx"));
        m.g1_circuit_breaker_disabled = false;
        assert_eq!(verdict_rule(&evaluate_at(&m, 100)), Some("circuit_breaker"));
    }

    /// Mandate-governance still applies to swaps. `notional_raw` for a swap is the
    /// priced input leg (`pipeline::gather_facts` maps `CallSpec::Swap → swap_value`),
    /// and a swap is never in `Raw`'s never-policy-priceable class.
    #[test]
    fn a_swap_over_per_tx_denies_and_under_review_allows() {
        let swap_call = CallSpec::Swap {
            quote_id: None,
            order: Some(crate::writes::SwapOrderArgs {
                swapper_id: 1,
                input_token: "0x1111111111111111111111111111111111111111".into(),
                output_token: "0x2222222222222222222222222222222222222222".into(),
                input_amount: "600000000".into(),
                min_output_amount: "1".into(),
                data: "0x".into(),
            }),
        };
        let h = F {
            call: swap_call,
            built: built(),
            sim: sim(0),
        };
        let m = mandate(); // per_tx = 500, review above 250

        // Over the cap → DENY, by the same rule as any other action.
        let over = evaluate(
            &m,
            &facts(&h, Some(600)),
            &zero_counters(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert_eq!(
            verdict_rule(&over),
            Some("caps.per_tx"),
            "a swap over per_tx must deny on the cap's own rule: {:?}",
            over.verdict
        );

        // Under every threshold → allowed. The mirror, so the deny above
        // cannot pass by the engine refusing swaps categorically.
        let under = evaluate(
            &m,
            &facts(&h, Some(100)),
            &zero_counters(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert!(
            matches!(under.verdict, Verdict::Allow | Verdict::NeedsReview { .. })
                && verdict_rule(&under).is_none(),
            "a small swap must not be denied: {:?}",
            under.verdict
        );
    }

    /// A cap that does not parse at the safe's real accounting decimals is denied,
    /// not dropped: `daily_deployment = "2000.1234567"` on a 6-decimal USDC safe
    /// must not leave the daily cap absent.
    #[test]
    fn an_uninterpretable_cap_denies_instead_of_disappearing() {
        let over_precise = |field: &str| {
            let mut m = mandate();
            match field {
                "per_tx" => m.caps.per_tx = "500.1234567".into(),
                "daily" => m.caps.daily_deployment = "2000.1234567".into(),
                _ => {
                    m.caps.per_token.insert(
                        "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913".into(),
                        "100.7654321".into(),
                    );
                }
            }
            m
        };
        // The syntactic validator passes (nominal 18 decimals, pure: its callers have
        // no chain access). Activation (`validate_mandate_for_safe`) refuses this; see
        // `an_over_precise_cap_cannot_be_activated_on_a_safe_that_cannot_hold_it`.
        for field in ["per_tx", "daily", "per_token"] {
            let m = over_precise(field);
            crate::policy::mandate::validate_mandate(&m, "OPEN")
                .unwrap_or_else(|e| panic!("{field} must still pass the SYNTACTIC check: {e}"));

            // …and at the safe's real 6 decimals it must refuse, not allow.
            let h = f(100);
            let r = evaluate(
                &m,
                &facts(&h, Some(1)),
                &zero_counters(),
                StalenessTier::None,
                Severity::Normal,
                "OPEN",
            );
            match &r.verdict {
                Verdict::Deny {
                    rule, explanation, ..
                } => {
                    assert_eq!(rule, "mandate.unparseable_cap", "{field}: {explanation}");
                    assert!(explanation.contains("UNENFORCEABLE"), "{explanation}");
                }
                other => panic!("{field}: an unenforceable cap must DENY, got {other:?}"),
            }
        }

        // A malformed review threshold must not disable the review rail either.
        let mut m = mandate();
        m.confirm = None;
        m.review = Some(crate::policy::mandate::Review {
            mode: crate::policy::mandate::ReviewMode::ExplicitApproval,
            above_per_tx: "250.1234567".into(),
            above_daily: "1000".into(),
            window_s: 900,
            quiet_hours: None,
            expiry_multiplier: 4,
        });
        let h = f(100);
        let r = evaluate(
            &m,
            &facts(&h, Some(1)),
            &zero_counters(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        match &r.verdict {
            Verdict::Deny { rule, .. } => assert_eq!(rule, "mandate.unparseable_review_threshold"),
            other => panic!("an unenforceable review threshold must DENY, got {other:?}"),
        }

        // Control: the same mandate at representable precision still allows.
        let r = evaluate(
            &mandate(),
            &facts(&h, Some(1)),
            &zero_counters(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert!(matches!(r.verdict, Verdict::Allow), "{:?}", r.verdict);
    }

    /// The engine and the reporting surface agree about an unparseable cap: the
    /// engine denies `mandate.unparseable_cap` and the agent's policy block explains
    /// it.
    #[test]
    fn an_unenforceable_mandate_is_explained_not_just_denied() {
        let mut m = mandate();
        m.caps.daily_deployment = "2000.1234567".into(); // 7dp on a 6dp safe

        // Detector: one implementation, both consumers.
        let failure = crate::policy::mandate::cap_parse_failure(&m, 6);
        assert!(failure.is_some(), "the shared detector must see it");
        assert_eq!(failure.as_ref().unwrap().0, "caps.daily_deployment");
        assert!(
            crate::policy::mandate::cap_parse_failure(&m, 18).is_none(),
            "…and only at the real decimals"
        );

        // Consumer 1 — the engine denies.
        let h = f(100);
        let r = evaluate(
            &m,
            &facts(&h, Some(1)),
            &zero_counters(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert!(
            matches!(&r.verdict, Verdict::Deny { rule, .. } if rule == "mandate.unparseable_cap"),
            "{:?}",
            r.verdict
        );

        // Consumer 2 — the agent-visible policy block EXPLAINS it.
        let state = crate::pipeline::derive_policy_state(
            &m,
            None,
            Some(6),
            None,
            Some(0),
            Some(0),
            None,
            1_800_000_000,
        );
        let warnings = state["warnings"].as_array().cloned().unwrap_or_default();
        let joined = warnings
            .iter()
            .filter_map(|w| w.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            joined.contains("MANDATE UNENFORCEABLE"),
            "policy block must say so: {state}"
        );
        assert!(
            joined.contains("caps.daily_deployment"),
            "and name the field: {joined}"
        );

        // A healthy mandate says nothing of the sort.
        let ok = crate::pipeline::derive_policy_state(
            &mandate(),
            None,
            Some(6),
            None,
            Some(0),
            Some(0),
            None,
            1_800_000_000,
        );
        let ok_joined = ok["warnings"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .filter_map(|w| w.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!ok_joined.contains("UNENFORCEABLE"), "{ok}");
    }

    #[test]
    fn small_action_allows_with_rules_listed() {
        let h = f(100);
        let r = evaluate(
            &mandate(),
            &facts(&h, Some(100)),
            &zero_counters(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert!(matches!(r.verdict, Verdict::Allow), "{:?}", r.verdict);
        assert!(r.policy_is_primary);
        assert_eq!(r.mandate_version, 7);
        assert!(r.rules_evaluated.iter().any(|x| x == "caps.per_tx"));
        assert_eq!(r.remaining_daily_budget.as_deref(), Some("2000.00"));
        assert_eq!(r.classification, "increase");
    }

    #[test]
    fn per_tx_boundary() {
        let h = f(100);
        // exactly at the cap → allowed... 500 > review 250 → needs review, not deny
        let r = evaluate(
            &mandate(),
            &facts(&h, Some(500)),
            &zero_counters(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert!(matches!(r.verdict, Verdict::NeedsReview { .. }));
        // one over the cap → deny
        let r = evaluate(
            &mandate(),
            &facts(&h, Some(501)),
            &zero_counters(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert_eq!(verdict_rule(&r), Some("caps.per_tx"));
    }

    #[test]
    fn daily_cap_reports_remaining() {
        let h = f(100);
        let counters = Counters {
            spent_24h_raw: U256::from(1_950u64) * U256::from(1_000_000u64),
            spent_24h_to_recipient: None,
            unmatched_until: None,
            spend_incomplete: None,
            actions_last_hour: 0,
            actions_last_day: 0,
            breaker: None,
            unmeasured: None,
        };
        let r = evaluate(
            &mandate(),
            &facts(&h, Some(100)),
            &counters,
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert_eq!(verdict_rule(&r), Some("caps.daily_deployment"));
        assert_eq!(r.remaining_daily_budget.as_deref(), Some("50.00"));
        if let Verdict::Deny { explanation, .. } = &r.verdict {
            assert!(explanation.contains("50.00"), "{}", explanation);
        }
    }

    /// An incomplete 24h reading fails increases closed, never binding the cap
    /// against the partial sum. Exits are untouched: the caps block is
    /// increase-only.
    #[test]
    fn an_incomplete_spend_reading_fails_increases_closed_not_exits() {
        // Partial sum far under the 2000 daily cap: the signal alone makes the
        // increase fail closed.
        let counters = Counters {
            spent_24h_raw: U256::from(10u64) * U256::from(1_000_000u64),
            spent_24h_to_recipient: None,
            unmatched_until: None,
            spend_incomplete: Some(
                "governed safe(s) with no recorded accounting scale were dropped: base_safe".into(),
            ),
            actions_last_hour: 0,
            actions_last_day: 0,
            breaker: None,
            unmeasured: None,
        };
        let h = f(100);
        let r = evaluate(
            &mandate(),
            &facts(&h, Some(100)),
            &counters,
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert_eq!(verdict_rule(&r), Some("caps.daily_deployment.unevaluable"));
        if let Verdict::Deny {
            explanation,
            remediation,
            ..
        } = &r.verdict
        {
            assert!(explanation.contains("base_safe"), "{explanation}");
            assert!(explanation.contains("NOT a cap breach"), "{explanation}");
            let fix = remediation.as_deref().unwrap_or_default();
            assert!(
                fix.contains("get_portfolio") && !fix.contains("refresh_state"),
                "{fix}"
            );
        }
        // The same incomplete reading never blocks an exit.
        let ex = f(-100);
        let r = evaluate(
            &mandate(),
            &facts(&ex, Some(100)),
            &counters,
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert!(matches!(r.verdict, Verdict::Allow), "{:?}", r.verdict);
        assert_eq!(r.classification, "exit");
    }

    /// A fork simulation whose snapshot another fork user reverted mid-flight
    /// measures no balance change. An egress, swap or bridge is expected to move
    /// value, so an all-zero measurement is unpriceable and the increase is denied.
    #[test]
    fn an_all_zero_measured_flow_is_unpriceable_never_zero() {
        use crate::instructions::direction::Direction;
        use crate::writes::simulate::BalanceDiff;
        let token = format!("0x{}", "33".repeat(20));
        let zero = vec![BalanceDiff {
            token: token.clone(),
            before: Some("20000000".into()),
            after: Some("20000000".into()),
            delta: "0".into(),
        }];
        let transfer = CallSpec::Harvest {
            action: "erc20-transfers.transfer.usdc".into(),
            params: Default::default(),
            swap_orders: vec![],
        };
        // A measured zero.
        assert_eq!(
            crate::pipeline::compose_notional(
                &transfer,
                &zero,
                false,
                Some(U256::ZERO),
                None,
                None,
                None
            ),
            None,
            "an egress that moved nothing on the fork was not measured"
        );
        let mut h = F {
            call: transfer.clone(),
            built: {
                let mut b = built();
                b.label = "harvest";
                b.is_manage_position = false;
                b.has_real_accounting = false;
                b
            },
            sim: sim(0),
        };
        h.sim.backend = "fork".into();
        h.sim.balance_diffs = zero.clone();
        let mut hf = facts(&h, None);
        hf.notional_raw = crate::pipeline::compose_notional(
            &transfer,
            &zero,
            false,
            Some(U256::ZERO),
            None,
            None,
            None,
        );
        hf.manifest_direction = Some(Direction::Increase);
        let r = evaluate(
            &mandate(),
            &hf,
            &zero_counters(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert_eq!(
            verdict_rule(&r),
            Some("pricing.unpriceable"),
            "{:?}",
            r.verdict
        );
        // The reason is the unmeasured flow, not a missing oracle.
        match &r.verdict {
            Verdict::Deny {
                explanation,
                remediation,
                ..
            } => {
                assert!(
                    explanation.contains("measured no balance change"),
                    "{explanation}"
                );
                assert!(!explanation.contains("oracle"), "{explanation}");
                assert!(
                    remediation
                        .as_deref()
                        .unwrap_or_default()
                        .contains("Simulate again"),
                    "{remediation:?}"
                );
                // A shape that always measures zero is not fixed by simulating again;
                // the remedy names the accounting instruction.
                assert!(
                    remediation
                        .as_deref()
                        .unwrap_or_default()
                        .contains("accounting instruction"),
                    "{remediation:?}"
                );
            }
            other => panic!("{other:?}"),
        }

        // A measured outflow is still priced as before.
        let moved = vec![BalanceDiff {
            token: token.clone(),
            before: Some("20000000".into()),
            after: Some("12000000".into()),
            delta: "-8000000".into(),
        }];
        let eight = Some(U256::from(8_000_000u64));
        assert_eq!(
            crate::pipeline::compose_notional(&transfer, &moved, false, eight, None, None, None),
            eight
        );

        // Swaps and bridges: an all-zero flow is unpriceable too, whatever the
        // priced input leg says.
        let swap = CallSpec::Swap {
            quote_id: None,
            order: None,
        };
        let ten = Some(U256::from(10_000_000u64));
        assert_eq!(
            crate::pipeline::compose_notional(
                &swap,
                &zero,
                false,
                Some(U256::ZERO),
                None,
                ten,
                None
            ),
            None
        );
        assert_eq!(
            crate::pipeline::compose_notional(&swap, &moved, false, eight, None, ten, None),
            ten
        );
        // A backend with no flow evidence at all (eth_call) is unchanged: no
        // diffs is not an all-zero measurement.
        assert_eq!(
            crate::pipeline::compose_notional(&swap, &[], false, None, None, ten, None),
            ten
        );
        // A position increase that moves tokens (add_collateral here) and has no
        // accounting instruction is priced only from the flow, so an all-zero flow is
        // unknown too.
        assert_eq!(
            crate::pipeline::compose_notional(
                &spec(),
                &zero,
                false,
                Some(U256::ZERO),
                None,
                None,
                None
            ),
            None
        );
        // With real accounting the pre-send change prices it; no race zeroes that.
        let five = Some(U256::from(5_000_000u64));
        assert_eq!(
            crate::pipeline::compose_notional(
                &spec(),
                &zero,
                false,
                Some(U256::ZERO),
                five,
                None,
                None
            ),
            five
        );
        // An approval legitimately moves nothing, and stays priced at zero.
        assert_eq!(
            crate::pipeline::compose_notional(
                &spec_named("morpho.approve_spender.USDC"),
                &zero,
                false,
                Some(U256::ZERO),
                None,
                None,
                None
            ),
            Some(U256::ZERO)
        );
    }

    /// A harvest-typed egress leaf whose manifest declares `increase` is an increase,
    /// the same arm ManagePosition takes: caps.per_tx denies it, and under the cap
    /// the review threshold pauses it.
    #[test]
    fn a_harvest_egress_declared_increase_runs_the_increase_arm() {
        use crate::instructions::direction::Direction;
        let harvest = |notional: u64| F {
            call: CallSpec::Harvest {
                action: "ops.transfer_to_address.USDC".into(),
                params: Default::default(),
                swap_orders: vec![],
            },
            built: {
                let mut b = built();
                b.label = "harvest";
                b.is_manage_position = false;
                b
            },
            sim: sim(-(notional as i128)),
        };
        let counters = zero_counters();

        // Over the per-tx cap: denied on caps.per_tx.
        let big = harvest(5_000);
        let mut hf = facts(&big, Some(5_000));
        hf.manifest_direction = Some(Direction::Increase);
        assert_eq!(classify(&hf), "increase");
        let r = evaluate(
            &mandate(),
            &hf,
            &counters,
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert!(
            matches!(&r.verdict, Verdict::Deny { rule, .. } if rule == "caps.per_tx"),
            "{:?}",
            r.verdict
        );
        assert_eq!(r.classification, "increase");
        assert!(
            r.rules_evaluated.iter().any(|x| x == "pricing"),
            "{:?}",
            r.rules_evaluated
        );
        assert!(
            r.rules_evaluated.iter().any(|x| x == "caps.per_tx"),
            "{:?}",
            r.rules_evaluated
        );

        // Under the cap but over the review threshold (250): PAUSED for review.
        let mid = harvest(300);
        let mut hf = facts(&mid, Some(300));
        hf.manifest_direction = Some(Direction::Increase);
        let r = evaluate(
            &mandate(),
            &hf,
            &counters,
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert!(
            matches!(r.verdict, Verdict::NeedsReview { .. }),
            "{:?}",
            r.verdict
        );
        assert!(
            r.rules_evaluated.iter().any(|x| x == "review.above_per_tx"),
            "{:?}",
            r.rules_evaluated
        );
        assert!(
            r.rules_evaluated
                .iter()
                .any(|x| x == "caps.daily_deployment"),
            "{:?}",
            r.rules_evaluated
        );
    }

    fn owner_leaf(notional: u64) -> F {
        F {
            call: CallSpec::Harvest {
                action: "ops.transfer_to_address.USDC".into(),
                params: Default::default(),
                swap_orders: vec![],
            },
            built: {
                let mut b = built();
                b.label = "harvest";
                b.is_manage_position = false;
                b
            },
            sim: sim(-(notional as i128)),
        }
    }

    const RECIPIENT: Address =
        alloy::primitives::address!("0xd8dA6BF26964aF9D7eEd9e03E53415D37aA96045");

    fn mandate_with_targets(per_target: &str, per_target_daily: &str) -> Mandate {
        parse_mandate(&format!(
            r#"
[mandate]
version = 7
machine = "m"
[caps]
per_tx = "500"
daily_deployment = "2000"
max_position_concentration_pct = 25
{per_target}
{per_target_daily}
[cadence]
max_actions_per_hour = 4
max_actions_per_day = 12
[review]
mode = "explicit_approval"
above_per_tx = "250"
above_daily = "1000"
[scope]
allow_debt_positions = false
"#
        ))
        .unwrap()
    }

    fn eval_owner_leaf(m: &Mandate, notional: u64, counters: &Counters) -> PolicyDraft {
        use crate::instructions::direction::Direction;
        let h = owner_leaf(notional);
        let mut hf = facts(&h, Some(notional));
        hf.manifest_direction = Some(Direction::Increase);
        hf.leaf_recipient = Some(RECIPIENT);
        assert_eq!(classify(&hf), "increase");
        evaluate(
            m,
            &hf,
            counters,
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        )
    }

    /// For every amount limit of a Safe's own rules: the room named for it is what the check allows,
    /// to the smallest unit.
    #[test]
    fn the_room_named_passes_the_check_and_one_unit_more_is_refused() {
        use crate::{instructions::direction::Direction, policy::what_fits};
        let units = |n: u64| U256::from(n) * U256::from(1_000_000u64);
        let to = RECIPIENT.to_checksum(None);
        let m = mandate_with_targets(
            &format!("per_target = {{ \"{to}\" = \"120\" }}"),
            &format!("per_target_daily = {{ \"{to}\" = \"200\" }}"),
        );
        for (rule, room) in [
            ("caps.per_tx", 500),
            ("caps.daily_deployment", 100),
            ("caps.concentration", 110),
            ("feed.exit_capacity", 110),
            ("caps.per_target", 120),
            ("caps.per_target_daily", 50),
        ] {
            let leaf = rule.starts_with("caps.per_target");
            let h = if leaf { owner_leaf(10) } else { f(10) };
            let mut hf = facts(&h, Some(10));
            hf.manifest_direction = Some(Direction::Increase);
            hf.leaf_recipient = leaf.then_some(RECIPIENT);
            let mut counters = zero_counters();
            counters.spent_24h_to_recipient = leaf.then_some(U256::ZERO);
            match rule {
                "caps.daily_deployment" => counters.spent_24h_raw = units(1_900),
                "caps.concentration" => hf.position_value_after_raw = Some(units(900)),
                "feed.exit_capacity" => hf.feed = Some(feed_facts(Some(true), Some(2_400))),
                "caps.per_target_daily" => {
                    counters.spent_24h_to_recipient = Some(units(150));
                }
                _ => {}
            }
            let rooms = what_fits::rooms(&m, &hf, &counters, None).unwrap();
            let tight = what_fits::Room {
                rule,
                left: units(room),
            };
            assert_eq!(rooms[0], tight, "{rooms:?}");
            let mut run = |amount| {
                hf.position_value_after_raw = what_fits::position_after(&hf, amount);
                hf.notional_raw = Some(amount);
                evaluate(
                    &m,
                    &hf,
                    &counters,
                    StalenessTier::Fresh,
                    Severity::Normal,
                    "OPEN",
                )
            };
            let over = run(units(room) + U256::from(1u64));
            assert_eq!(verdict_rule(&over), Some(rule));
            assert_eq!(verdict_rule(&run(units(room))), None, "{rule}");
        }
    }

    /// A figure that is missing gives no amount at all.
    #[test]
    fn a_missing_figure_names_no_room() {
        use crate::policy::what_fits::rooms;
        let (m, h) = (mandate(), f(10));
        assert!(rooms(&m, &facts(&h, Some(10)), &zero_counters(), None).is_some());
        let mut unread = zero_counters();
        unread.spend_incomplete = Some("unread".into());
        assert_eq!(rooms(&m, &facts(&h, Some(10)), &unread, None), None);
        let mut no_value = facts(&h, Some(10));
        no_value.position_value_after_raw = None;
        assert_eq!(rooms(&m, &no_value, &zero_counters(), None), None);
        let mut no_total = facts(&h, Some(10));
        no_total.nav_raw = None;
        assert_eq!(rooms(&m, &no_total, &zero_counters(), None), None);
    }

    /// An owner-composed egress leaf whose recipient the mandate does not name under
    /// `caps.per_target` is refused (fail closed): the per-tx cap alone does not
    /// bound money leaving the Safe to that recipient.
    #[test]
    fn owner_leaf_with_no_per_target_entry_is_refused() {
        let r = eval_owner_leaf(&mandate(), 100, &zero_counters());
        assert!(
            matches!(&r.verdict, Verdict::Deny { rule, .. } if rule == "caps.per_target.unset"),
            "{:?}",
            r.verdict
        );
        // The per-tx cap is evaluated first (an over-cap transfer is still
        // caps.per_tx), then the per-target gate refuses.
        assert!(r.rules_evaluated.iter().any(|x| x == "caps.per_tx"));
        assert!(r.rules_evaluated.iter().any(|x| x == "caps.per_target"));
        // The message names the recipient in full.
        if let Verdict::Deny { explanation, .. } = &r.verdict {
            assert!(
                explanation.contains(&RECIPIENT.to_checksum(None)),
                "{explanation}"
            );
        }
    }

    /// With an entry, the leaf is bound by it: over ⇒ Deny caps.per_target, under ⇒
    /// proceeds (and, over the review threshold, pauses for review like any
    /// increase). The key is matched case-insensitively.
    #[test]
    fn owner_leaf_is_bound_by_its_per_target_cap() {
        let m = mandate_with_targets(
            &format!(
                "[caps.per_target]\n\"{}\" = \"300\"",
                RECIPIENT.to_string().to_lowercase()
            ),
            "",
        );
        let over = eval_owner_leaf(&m, 301, &zero_counters());
        assert!(
            matches!(&over.verdict, Verdict::Deny { rule, .. } if rule == "caps.per_target"),
            "{:?}",
            over.verdict
        );
        let under = eval_owner_leaf(&m, 100, &zero_counters());
        assert!(
            !matches!(&under.verdict, Verdict::Deny { .. }),
            "{:?}",
            under.verdict
        );
        assert!(under.rules_evaluated.iter().any(|x| x == "caps.per_target"));
        // No daily entry for the recipient: only the machine daily is evaluated.
        assert!(
            !under
                .rules_evaluated
                .iter()
                .any(|x| x == "caps.per_target_daily")
        );
        assert!(
            under
                .rules_evaluated
                .iter()
                .any(|x| x == "caps.daily_deployment")
        );
        // Over the review threshold but under the cap: paused for review.
        let review = eval_owner_leaf(&m, 260, &zero_counters());
        assert!(
            matches!(review.verdict, Verdict::NeedsReview { .. }),
            "{:?}",
            review.verdict
        );
    }

    /// The per-target DAILY cap nets against the recipient's own 24h window:
    /// a reading that would overflow it denies; a reading that was NOT taken
    /// (`None`) fails closed rather than assuming zero.
    #[test]
    fn owner_leaf_per_target_daily_nets_the_recipient_window() {
        let key = RECIPIENT.to_checksum(None);
        let m = mandate_with_targets(
            &format!("[caps.per_target]\n\"{key}\" = \"300\""),
            &format!("[caps.per_target_daily]\n\"{key}\" = \"400\""),
        );
        let mut counters = zero_counters();
        // 350 already sent today to this recipient; 100 more overflows 400.
        counters.spent_24h_to_recipient = Some(U256::from(350u64) * U256::from(1_000_000u64));
        let r = eval_owner_leaf(&m, 100, &counters);
        assert!(
            matches!(&r.verdict, Verdict::Deny { rule, .. } if rule == "caps.per_target_daily"),
            "{:?}",
            r.verdict
        );
        // 50 more fits.
        let r = eval_owner_leaf(&m, 50, &counters);
        assert!(
            !matches!(&r.verdict, Verdict::Deny { .. }),
            "{:?}",
            r.verdict
        );
        assert!(
            r.rules_evaluated
                .iter()
                .any(|x| x == "caps.per_target_daily")
        );
        // Reading not taken: fail closed.
        let r = eval_owner_leaf(&m, 50, &zero_counters());
        assert!(
            matches!(&r.verdict, Verdict::Deny { rule, .. } if rule == "caps.per_target_daily.unevaluable"),
            "{:?}",
            r.verdict
        );
    }

    /// An action whose recipient can't be read and that names a limited address: refused when it
    /// puts money out, never when it brings money back.
    #[test]
    fn an_unread_recipient_refuses_money_out_and_never_a_way_back() {
        use crate::instructions::direction::Direction;
        let key = RECIPIENT.to_checksum(None);
        let m = mandate_with_targets(&format!("[caps.per_target]\n\"{key}\" = \"300\""), "");
        let h = f(100);
        for (direction, refused) in [
            (Direction::Increase, true),
            (Direction::Decrease, false),
            (Direction::Neutral, false),
        ] {
            let mut fx = facts(&h, Some(100));
            fx.manifest_direction = Some(direction);
            fx.unread_recipient = Some(RECIPIENT);
            let r = evaluate(
                &m,
                &fx,
                &zero_counters(),
                StalenessTier::None,
                Severity::Normal,
                "OPEN",
            );
            match &r.verdict {
                Verdict::Deny {
                    rule, explanation, ..
                } if refused => {
                    assert_eq!(rule, "caps.per_target.unevaluable");
                    assert!(explanation.contains(&key), "{explanation}");
                    assert!(explanation.contains("300 per transfer"), "{explanation}");
                }
                v => assert!(
                    !refused && matches!(v, Verdict::Allow),
                    "{direction:?}: {v:?}"
                ),
            }
        }
    }

    /// A leaf that is not owner-composed (`leaf_recipient` = None) never sees the
    /// per-target gate.
    #[test]
    fn a_package_harvest_is_not_gated_by_per_target() {
        use crate::instructions::direction::Direction;
        let h = owner_leaf(100);
        let mut hf = facts(&h, Some(100));
        hf.manifest_direction = Some(Direction::Increase);
        let r = evaluate(
            &mandate(),
            &hf,
            &zero_counters(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert!(
            !matches!(&r.verdict, Verdict::Deny { .. }),
            "{:?}",
            r.verdict
        );
        assert!(!r.rules_evaluated.iter().any(|x| x == "caps.per_target"));
    }

    /// A harvest the manifests say nothing about (a reward claim) is still neutral,
    /// and a declared `neutral` is honoured as neutral.
    #[test]
    fn a_harvest_the_manifest_is_silent_about_stays_neutral() {
        use crate::instructions::direction::Direction;
        let h = F {
            call: CallSpec::Harvest {
                action: "merkl.claim.USDC".into(),
                params: Default::default(),
                swap_orders: vec![],
            },
            built: built(),
            sim: sim(5_000),
        };
        let mut hf = facts(&h, Some(5_000));
        assert_eq!(classify(&hf), "neutral");
        let r = evaluate(
            &mandate(),
            &hf,
            &zero_counters(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert!(matches!(r.verdict, Verdict::Allow), "{:?}", r.verdict);
        assert!(
            !r.rules_evaluated.iter().any(|x| x == "caps.per_tx"),
            "{:?}",
            r.rules_evaluated
        );
        hf.manifest_direction = Some(Direction::Neutral);
        assert_eq!(classify(&hf), "neutral");
        hf.manifest_direction = Some(Direction::Decrease);
        assert_eq!(
            classify(&hf),
            "exit",
            "a declared decrease on a harvest is an exit"
        );
    }

    /// A harvest the pipeline flagged (egress verb with no direction, or disagreeing
    /// packages) is denied before any gate, with the pipeline's message verbatim.
    #[test]
    fn a_flagged_harvest_egress_is_denied_before_any_gate() {
        let h = F {
            call: CallSpec::Harvest {
                action: "ops.transfer_to_address.USDC".into(),
                params: Default::default(),
                swap_orders: vec![],
            },
            built: built(),
            sim: sim(-1),
        };
        for rule in [
            "direction.undeclared_egress",
            "direction.conflicting_egress",
            "direction.egress_not_increase",
        ] {
            let mut hf = facts(&h, Some(1));
            hf.harvest_refusal = Some(HarvestRefusal {
                rule,
                message: format!("the pipeline's own words for {rule}"),
            });
            let r = evaluate(
                &mandate(),
                &hf,
                &zero_counters(),
                StalenessTier::None,
                Severity::Normal,
                "OPEN",
            );
            match &r.verdict {
                Verdict::Deny {
                    rule: got,
                    explanation,
                    ..
                } => {
                    assert_eq!(got, rule);
                    assert_eq!(explanation, &format!("the pipeline's own words for {rule}"));
                }
                other => panic!("{other:?}"),
            }
            assert_eq!(
                r.rules_evaluated,
                vec![rule.to_string()],
                "refused BEFORE any other gate"
            );
        }
    }

    /// The governing package's manifest is the direction authority: a declared
    /// `decrease` classifies as an exit even when the verb is novel and the effects
    /// look increase-shaped.
    #[test]
    fn a_manifest_declared_direction_outranks_table_and_inference() {
        use crate::instructions::direction::Direction;
        let h = f(100); // positive change: inference would say increase
        let mut facts = facts(&h, Some(100));
        facts.manifest_direction = Some(Direction::Decrease);
        assert_eq!(classify(&facts), "exit");
        facts.manifest_direction = Some(Direction::Neutral);
        assert_eq!(classify(&facts), "neutral");
        facts.manifest_direction = None;
        assert_eq!(classify(&facts), "increase", "back to inference");
    }

    #[test]
    fn confirmation_threshold_crossing() {
        let h = f(100);
        let r = evaluate(
            &mandate(),
            &facts(&h, Some(251)),
            &zero_counters(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert!(matches!(r.verdict, Verdict::NeedsReview { .. }));
        // above_daily crossing: 900 spent + 200 = 1100 > 1000
        let counters = Counters {
            spent_24h_raw: U256::from(900u64) * U256::from(1_000_000u64),
            spent_24h_to_recipient: None,
            unmatched_until: None,
            spend_incomplete: None,
            actions_last_hour: 0,
            actions_last_day: 0,
            breaker: None,
            unmeasured: None,
        };
        let r = evaluate(
            &mandate(),
            &facts(&h, Some(200)),
            &counters,
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert!(
            matches!(r.verdict, Verdict::NeedsReview { .. }),
            "{:?}",
            r.verdict
        );
    }

    #[test]
    fn core_harvest_position_identity_keeps_concentration_binding() {
        let mut h = f(0);
        h.call = CallSpec::Harvest {
            action: "hyperliquid.place_limit_order.BTC".into(),
            params: Default::default(),
            swap_orders: vec![],
        };
        h.built.has_real_accounting = false;
        let mut facts = facts(&h, Some(100));
        facts.manifest_direction = None;
        facts.core_order_direction = Some(Direction::Increase);
        assert_eq!(classify(&facts), "increase");
        facts.position_id = Some("1101".into());
        facts.position_value_after_raw = Some(U256::from(4_000_000_000u64));
        facts.nav_raw = None;
        facts.nav_unavailable_reason =
            Some("Core perp concentration requires verified combined Core/EVM NAV");
        let result = evaluate(
            &mandate(),
            &facts,
            &zero_counters(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert_eq!(verdict_rule(&result), Some("concentration.unverifiable"));
        assert!(
            serde_json::to_string(&result.verdict)
                .unwrap()
                .contains("Core/EVM NAV")
        );
        let mut absolute = mandate();
        absolute.caps.max_position_concentration_pct = None;
        // With no concentration cap, an unknown NAV still refuses the increase at the
        // breaker (its loss limit is a share of NAV). With a measured NAV the absolute
        // caps decide.
        assert_eq!(
            verdict_rule(&evaluate(
                &absolute,
                &facts,
                &zero_counters(),
                StalenessTier::None,
                Severity::Normal,
                "OPEN",
            )),
            Some("circuit_breaker.nav_unknown.nav_unread_safe")
        );
        facts.nav_raw = Some(crate::portfolio::Signed::credit(U256::from(
            40_000_000_000u64,
        )));
        let result = evaluate(
            &absolute,
            &facts,
            &zero_counters(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert!(matches!(result.verdict, Verdict::Allow));
        assert_eq!(result.core_order_notional_raw, facts.notional_raw);
        assert!(crate::pipeline::retry_policy_gate(Some(&result.verdict)).is_ok());
        // Fresh authorization has its own charge, and cannot reuse an older allow.
        facts.notional_raw = Some(U256::from(200_000_000u64));
        let refreshed = evaluate(
            &absolute,
            &facts,
            &zero_counters(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert!(crate::pipeline::retry_policy_gate(Some(&refreshed.verdict)).is_ok());
        assert_eq!(refreshed.core_order_notional_raw, facts.notional_raw);
        assert_ne!(
            refreshed.core_order_notional_raw,
            result.core_order_notional_raw
        );
        facts.notional_raw = Some(U256::from(501_000_000u64));
        assert_eq!(
            verdict_rule(&evaluate(
                &absolute,
                &facts,
                &zero_counters(),
                StalenessTier::None,
                Severity::Normal,
                "OPEN"
            )),
            Some("caps.per_tx")
        );
    }

    #[test]
    fn verified_core_close_preserves_derisking_policy_without_manifest() {
        let mut h = f(0);
        h.call = CallSpec::Harvest {
            action: "hyperliquid.close_position.BTC".into(),
            params: Default::default(),
            swap_orders: vec![],
        };
        h.built.has_real_accounting = false;
        let mut facts = facts(&h, None);
        facts.manifest_direction = None;
        facts.core_order_direction = Some(Direction::Decrease);
        for severity in [Severity::Exit, Severity::Blacklist] {
            let result = evaluate(
                &mandate(),
                &facts,
                &zero_counters(),
                StalenessTier::L2,
                severity,
                "OPEN",
            );
            assert_eq!(result.classification, "exit");
            assert!(
                matches!(result.verdict, Verdict::Allow),
                "{:?}",
                result.verdict
            );
        }
        facts.core_order_direction = Some(Direction::Increase);
        let mixed = evaluate(
            &mandate(),
            &facts,
            &zero_counters(),
            StalenessTier::L2,
            Severity::Exit,
            "OPEN",
        );
        assert!(matches!(mixed.verdict, Verdict::Deny { .. }));
        assert!(crate::pipeline::retry_policy_gate(Some(&mixed.verdict)).is_err());
        let review = Verdict::NeedsReview {
            mode: crate::policy::mandate::ReviewMode::VetoWindow,
            reason: "fresh risk changed".into(),
        };
        assert!(crate::pipeline::retry_policy_gate(Some(&review)).is_err());
    }

    #[test]
    fn unpriceable_increase_denied_exit_allowed() {
        let inc = f(100);
        let r = evaluate(
            &mandate(),
            &facts(&inc, None),
            &zero_counters(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert_eq!(verdict_rule(&r), Some("pricing.unpriceable"));
        // exit (change < 0) with no notional: allowed (derisking never blocked on price)
        let ex = f(-100);
        let r = evaluate(
            &mandate(),
            &facts(&ex, None),
            &zero_counters(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert!(matches!(r.verdict, Verdict::Allow), "{:?}", r.verdict);
        assert_eq!(r.classification, "exit");
    }

    #[test]
    fn staleness_tiers() {
        let inc = f(100);
        let ex = f(-100);
        // L1 blocks increases, allows exits
        let r = evaluate(
            &mandate(),
            &facts(&inc, Some(100)),
            &zero_counters(),
            StalenessTier::L1,
            Severity::Normal,
            "OPEN",
        );
        assert_eq!(verdict_rule(&r), Some("staleness.l1"));
        let r = evaluate(
            &mandate(),
            &facts(&ex, Some(100)),
            &zero_counters(),
            StalenessTier::L1,
            Severity::Normal,
            "OPEN",
        );
        assert!(matches!(r.verdict, Verdict::Allow));
        // L2 Hold must spare exits (Invariant 2): Hold and ExitOnly both spare
        // is_exit; increases still deny.
        let r = evaluate(
            &mandate(),
            &facts(&ex, Some(100)),
            &zero_counters(),
            StalenessTier::L2,
            Severity::Normal,
            "OPEN",
        );
        assert!(
            matches!(r.verdict, Verdict::Allow),
            "L2 Hold must not deny an exit: {:?}",
            r.verdict
        );
        let r = evaluate(
            &mandate(),
            &facts(&inc, Some(100)),
            &zero_counters(),
            StalenessTier::L2,
            Severity::Normal,
            "OPEN",
        );
        assert_eq!(verdict_rule(&r), Some("staleness.l2"));
        // L2 exit_only allows exits
        let mut m2 = mandate();
        m2.staleness.l2_policy = crate::policy::mandate::L2Policy::ExitOnly;
        let r = evaluate(
            &m2,
            &facts(&ex, Some(100)),
            &zero_counters(),
            StalenessTier::L2,
            Severity::Normal,
            "OPEN",
        );
        assert!(matches!(r.verdict, Verdict::Allow));
    }

    /// Hold and ExitOnly deny the same increases with the same sentence.
    #[test]
    fn l2_deny_copy_is_the_same_for_hold_and_exit_only() {
        let inc = f(100);
        let hold = evaluate(
            &mandate(),
            &facts(&inc, Some(100)),
            &zero_counters(),
            StalenessTier::L2,
            Severity::Normal,
            "OPEN",
        );
        let mut m2 = mandate();
        m2.staleness.l2_policy = crate::policy::mandate::L2Policy::ExitOnly;
        let exit_only = evaluate(
            &m2,
            &facts(&inc, Some(100)),
            &zero_counters(),
            StalenessTier::L2,
            Severity::Normal,
            "OPEN",
        );
        let expl = |r: &PolicyDraft| match &r.verdict {
            Verdict::Deny { explanation, .. } => explanation.clone(),
            other => panic!("expected deny, got {other:?}"),
        };
        assert_eq!(expl(&hold), expl(&exit_only));
        let blob = expl(&hold);
        assert!(
            blob.contains(crate::policy::l2_staleness_effect()),
            "{blob}"
        );
        assert!(
            !blob.to_lowercase().contains("hold") && !blob.contains("ExitOnly"),
            "L2 deny must not name the policy variant: {blob}"
        );
    }

    /// A repay classified as exit is not denied by staleness.l2 while l2_policy is
    /// Hold. Debt must be repayable on a stale (or unpolled) feed, including when
    /// the Orbit host cannot open a socket.
    #[test]
    fn l2_hold_allows_a_repay_exit_and_still_denies_an_increase() {
        let mut repay = f(-100);
        repay.call = spec_named("aavev3.repay.USDC");
        let fx = facts(&repay, Some(100));
        assert_eq!(classify(&fx), "exit");
        let r = evaluate(
            &mandate(),
            &fx,
            &zero_counters(),
            StalenessTier::L2,
            Severity::Normal,
            "OPEN",
        );
        assert!(
            matches!(r.verdict, Verdict::Allow),
            "repay/exit under L2 Hold must Allow: {:?}",
            r.verdict
        );
        assert_eq!(r.classification, "exit");

        let inc = f(100);
        let blocked = evaluate(
            &mandate(),
            &facts(&inc, Some(100)),
            &zero_counters(),
            StalenessTier::L2,
            Severity::Normal,
            "OPEN",
        );
        assert_eq!(verdict_rule(&blocked), Some("staleness.l2"));
        assert_eq!(blocked.classification, "increase");
    }

    /// A starter-kit swap must not be denied because an unrelated curator feed is
    /// L2-stale under `l2_policy = hold`. Caps still bind.
    #[test]
    fn a_swap_is_not_denied_by_curator_feed_l2_hold() {
        let mut h = f(100);
        h.call = CallSpec::Swap {
            quote_id: Some("q".into()),
            order: None,
        };
        let mut fx = facts(&h, Some(100));
        fx.position_id = None;
        fx.position_value_after_raw = None;

        let r = evaluate(
            &mandate(),
            &fx,
            &zero_counters(),
            StalenessTier::L2,
            Severity::Caution,
            "OPEN",
        );
        assert!(
            matches!(r.verdict, Verdict::Allow),
            "L2 Hold + curator caution must not brick a swap: {:?}",
            r.verdict
        );
        let blob = format!("{:?}", r.verdict);
        assert!(
            !blob.to_lowercase().contains("renew") && !blob.to_lowercase().contains("subscription"),
            "host copy must not say renew the subscription before this swap: {blob}"
        );

        let inc = f(100);
        let blocked = evaluate(
            &mandate(),
            &facts(&inc, Some(100)),
            &zero_counters(),
            StalenessTier::L2,
            Severity::Normal,
            "OPEN",
        );
        assert_eq!(
            verdict_rule(&blocked),
            Some("staleness.l2"),
            "a positioned increase still takes L2 Hold: {:?}",
            blocked.verdict
        );

        let over = evaluate(
            &mandate(),
            &facts(&h, Some(600)),
            &zero_counters(),
            StalenessTier::L2,
            Severity::Normal,
            "OPEN",
        );
        assert_eq!(
            verdict_rule(&over),
            Some("caps.per_tx"),
            "caps still bind a swap under L2: {:?}",
            over.verdict
        );
    }

    /// A fail-closed no-verified-data caution is a different deny (code + wording)
    /// from a curator-flagged caution: same fail-closed level, opposite remediation
    /// (check the feed vs wait for the market).
    #[test]
    fn no_verified_data_caution_is_distinct_from_a_curator_caution() {
        let inc = f(100);
        // Curator-flagged: reason is None.
        let curator = evaluate(
            &mandate(),
            &facts(&inc, Some(100)),
            &zero_counters(),
            StalenessTier::None,
            Severity::Caution,
            "OPEN",
        );
        assert_eq!(verdict_rule(&curator), Some("severity.caution"));
        let curator_msg = format!("{curator:?}");
        assert!(
            curator_msg.contains(SERVED_CAUTION_SENTENCE),
            "{curator_msg}"
        );

        // No verified data: Some(reason) → distinct code + wording.
        let nodata = evaluate_with_severity_reason(
            &mandate(),
            &facts(&inc, Some(100)),
            &zero_counters(),
            StalenessTier::None,
            Severity::Caution,
            Some("no verified curator payload for `p` yet — feed not polled"),
            "OPEN",
        );
        assert_eq!(verdict_rule(&nodata), Some("severity.no_verified_data"));
        let nodata_msg = format!("{nodata:?}");
        assert!(
            nodata_msg.contains("NOT a curator risk signal"),
            "{nodata_msg}"
        );
        assert!(
            nodata_msg.contains("feed not polled"),
            "the reason is carried: {nodata_msg}"
        );
    }

    #[test]
    fn severity_semantics() {
        let inc = f(100);
        let ex = f(-100);
        let r = evaluate(
            &mandate(),
            &facts(&inc, Some(100)),
            &zero_counters(),
            StalenessTier::None,
            Severity::Caution,
            "OPEN",
        );
        assert_eq!(verdict_rule(&r), Some("severity.caution"));
        let r = evaluate(
            &mandate(),
            &facts(&ex, Some(100)),
            &zero_counters(),
            StalenessTier::None,
            Severity::Caution,
            "OPEN",
        );
        assert!(matches!(r.verdict, Verdict::Allow));
        let r = evaluate(
            &mandate(),
            &facts(&inc, Some(100)),
            &zero_counters(),
            StalenessTier::None,
            Severity::Blacklist,
            "OPEN",
        );
        assert_eq!(verdict_rule(&r), Some("severity.curator_exit_only"));
        // blacklist: exits are cadence-EXEMPT
        let counters = Counters {
            spent_24h_raw: U256::ZERO,
            spent_24h_to_recipient: None,
            unmatched_until: None,
            spend_incomplete: None,
            actions_last_hour: 99,
            actions_last_day: 99,
            breaker: None,
            unmeasured: None,
        };
        let r = evaluate(
            &mandate(),
            &facts(&ex, Some(100)),
            &counters,
            StalenessTier::None,
            Severity::Blacklist,
            "OPEN",
        );
        assert!(matches!(r.verdict, Verdict::Allow), "{:?}", r.verdict);
        // A declared exit is exempt at every severity.
        let r = evaluate(
            &mandate(),
            &facts(&ex, Some(100)),
            &counters,
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert!(matches!(r.verdict, Verdict::Allow), "{:?}", r.verdict);
        assert!(r.rules_evaluated.iter().any(|x| x == "cadence.exit_exempt"));
    }

    fn at_hourly_cap() -> Counters {
        Counters {
            spent_24h_raw: U256::ZERO,
            spent_24h_to_recipient: None,
            unmatched_until: None,
            spend_incomplete: None,
            actions_last_hour: 4,
            actions_last_day: 4,
            breaker: None,
            unmeasured: None,
        }
    }

    /// A package-declared decrease runs at the hourly cap; an
    /// increase at the same counters is still refused.
    #[test]
    fn a_declared_exit_runs_at_the_hourly_cap_and_an_increase_does_not() {
        use crate::instructions::direction::Direction;
        let ex = F {
            call: spec_named("made.unclassified_verb.WETH"),
            built: built(),
            sim: sim(-100),
        };
        let mut fx = facts(&ex, Some(100));
        fx.manifest_direction = Some(Direction::Decrease);
        let r = evaluate(
            &mandate(),
            &fx,
            &at_hourly_cap(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert!(matches!(r.verdict, Verdict::Allow), "{:?}", r.verdict);
        assert!(r.rules_evaluated.iter().any(|x| x == "cadence.exit_exempt"));

        let inc = f(100);
        let r = evaluate(
            &mandate(),
            &facts(&inc, Some(100)),
            &at_hourly_cap(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert_eq!(verdict_rule(&r), Some("cadence.hourly"));
        assert!(!r.rules_evaluated.iter().any(|x| x == "cadence.exit_exempt"));
        // The count and the limit, in one sentence.
        let words = r.limit_in_words.clone().unwrap();
        assert_eq!(
            words,
            cadence_words(at_hourly_cap().actions_last_hour, 4, "hour")
        );
        assert!(words.contains("your limit is 4 an hour"), "{words}");
    }

    /// A declared collect with an open request record runs at the hourly cap.
    #[test]
    fn a_collect_with_an_open_record_runs_at_the_hourly_cap() {
        use crate::instructions::direction::Direction;
        let h = F {
            call: spec_named("made.emergency_redeem_vault_v2.WETH"),
            built: built(),
            sim: sim(-100),
        };
        let mut fx = facts(&h, Some(100));
        fx.manifest_direction = Some(Direction::Decrease);
        fx.collect_record_open = Some(true);
        let r = evaluate(
            &mandate(),
            &fx,
            &at_hourly_cap(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert!(matches!(r.verdict, Verdict::Allow), "{:?}", r.verdict);
    }

    /// The loop guard: without an open record, a collect is rate-limited.
    #[test]
    fn a_collect_without_a_record_is_still_rate_limited() {
        use crate::instructions::direction::Direction;
        let h = F {
            call: spec_named("made.emergency_redeem_vault_v2.WETH"),
            built: built(),
            sim: sim(-100),
        };
        let mut fx = facts(&h, Some(100));
        fx.manifest_direction = Some(Direction::Decrease);
        fx.collect_record_open = Some(false);
        let r = evaluate(
            &mandate(),
            &fx,
            &at_hourly_cap(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert_eq!(verdict_rule(&r), Some("cadence.hourly"));
    }

    /// A curator-declared increase is never exempt, even if it is also the collect
    /// verb or carries an exit-sounding name; and an exit Orbit only inferred from
    /// token flows (no declared direction) is not exempt either. The exemption reads
    /// only Orbit-filled facts.
    #[test]
    fn only_declared_exits_are_exempt() {
        use crate::instructions::direction::Direction;
        let h = F {
            call: spec_named("made.emergency_redeem_vault_v2.WETH"),
            built: built(),
            sim: sim(-100),
        };
        let mut fx = facts(&h, Some(100));
        fx.manifest_direction = Some(Direction::Increase);
        fx.collect_record_open = Some(true);
        let r = evaluate(
            &mandate(),
            &fx,
            &at_hourly_cap(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert_eq!(verdict_rule(&r), Some("cadence.hourly"));

        // An exit-sounding verb the curator declares as an increase.
        let named = F {
            call: spec_named("made.withdraw_collateral.WETH"),
            built: built(),
            sim: sim(-100),
        };
        let mut fx = facts(&named, Some(100));
        fx.manifest_direction = Some(Direction::Increase);
        let r = evaluate(
            &mandate(),
            &fx,
            &at_hourly_cap(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert_eq!(verdict_rule(&r), Some("cadence.hourly"));

        let inferred = F {
            call: spec_named("made.unclassified_verb.WETH"),
            built: built(),
            sim: sim(-100),
        };
        let fx = facts(&inferred, Some(100));
        let r = evaluate(
            &mandate(),
            &fx,
            &at_hourly_cap(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert_eq!(r.classification, "exit", "classified from flows");
        assert_eq!(
            verdict_rule(&r),
            Some("cadence.hourly"),
            "an inferred exit is not exempt"
        );
    }

    /// The policy result says when an action is a declared exit with evidence of
    /// reduction, which lets it pass Orbit's soft pause. A swap into the accounting
    /// currency with an inflow is one; the same swap without an inflow, or into
    /// another asset, is not.
    #[test]
    fn an_evidenced_exit_is_marked_for_the_pause() {
        let mut h = f(0);
        h.call = CallSpec::Swap {
            quote_id: Some("q".into()),
            order: None,
        };
        h.sim.balance_diffs = vec![inflow(5)];
        let run = |h: &F, into_accounting: bool| {
            let mut fx = facts(h, Some(100));
            fx.position_id = None;
            fx.position_value_after_raw = None;
            fx.swap_into_accounting = into_accounting;
            evaluate(
                &mandate(),
                &fx,
                &at_hourly_cap(),
                StalenessTier::None,
                Severity::Normal,
                "OPEN",
            )
        };
        let r = run(&h, true);
        assert!(r.declared_exit_evidenced);
        assert_eq!(
            serde_json::to_value(&r).unwrap()["declared_exit_evidenced"],
            serde_json::json!(true)
        );
        assert!(!run(&h, false).declared_exit_evidenced, "another asset");
        h.sim.balance_diffs = vec![];
        let r = run(&h, true);
        assert!(!r.declared_exit_evidenced, "no evidence of reduction");
        assert!(
            serde_json::to_value(&r)
                .unwrap()
                .get("declared_exit_evidenced")
                .is_none()
        );
    }

    /// What a mixed fleet runs is what this classifies as "exit"
    /// (`pipeline::mixed_fleet_permits`). A harvest no manifest gives a direction is
    /// "neutral", and a manifest-declared increase harvest is an "increase": neither
    /// is an exit.
    #[test]
    fn a_harvest_is_an_exit_only_when_its_manifest_says_decrease() {
        let mut h = f(0);
        h.call = CallSpec::Harvest {
            action: "ops.claim_rewards".into(),
            params: Default::default(),
            swap_orders: vec![],
        };
        let mut fx = facts(&h, Some(100));
        fx.core_order_direction = None;
        for (declared, class) in [
            (None, "neutral"),
            (Some(Direction::Neutral), "neutral"),
            (Some(Direction::Increase), "increase"),
            (Some(Direction::Decrease), "exit"),
        ] {
            fx.manifest_direction = declared;
            assert_eq!(classify(&fx), class, "{declared:?}");
        }
    }

    /// A swap back into the accounting currency is a declared exit; a swap
    /// into any other asset moves exposure elsewhere and stays rate-limited.
    #[test]
    fn a_swap_into_the_accounting_currency_is_exempt() {
        let mut h = f(0);
        h.call = CallSpec::Swap {
            quote_id: Some("q".into()),
            order: None,
        };
        // Evidence it reduces something: the accounting currency flows IN.
        h.sim.balance_diffs = vec![inflow(5)];
        let mut fx = facts(&h, Some(100));
        fx.position_id = None;
        fx.position_value_after_raw = None;
        fx.swap_into_accounting = true;
        let r = evaluate(
            &mandate(),
            &fx,
            &at_hourly_cap(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert!(matches!(r.verdict, Verdict::Allow), "{:?}", r.verdict);

        fx.swap_into_accounting = false;
        let r = evaluate(
            &mandate(),
            &fx,
            &at_hourly_cap(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert_eq!(verdict_rule(&r), Some("cadence.hourly"));
        // The hold says plainly why.
        match &r.verdict {
            Verdict::Deny { explanation, .. } => assert!(
                explanation.contains("isn't counted as an exit, so it waits for the hourly limit"),
                "{explanation}"
            ),
            other => panic!("{other:?}"),
        }
    }

    fn inflow(delta: i128) -> crate::writes::simulate::BalanceDiff {
        crate::writes::simulate::BalanceDiff {
            token: "0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48".into(),
            before: None,
            after: None,
            delta: delta.to_string(),
        }
    }

    fn at_cap_rule(fx: &ActionFacts) -> Option<String> {
        let r = evaluate(
            &mandate(),
            fx,
            &at_hourly_cap(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        verdict_rule(&r).map(String::from)
    }

    /// The cadence exemption needs evidence the exit reduces something (sign or
    /// presence only, never a size). A dust or zero exit that changes nothing stays
    /// rate-limited.
    #[test]
    fn a_zero_redeem_at_the_cap_is_rate_limited() {
        use crate::instructions::direction::Direction;
        let zero = F {
            call: spec_named("made.withdraw_collateral.WETH"),
            built: built(),
            sim: sim(0),
        };
        let mut fx = facts(&zero, Some(100));
        fx.manifest_direction = Some(Direction::Decrease);
        assert_eq!(at_cap_rule(&fx).as_deref(), Some("cadence.hourly"));

        // The same declared exit with evidence runs at the cap.
        let real = F {
            call: spec_named("made.withdraw_collateral.WETH"),
            built: built(),
            sim: sim(-100),
        };
        let mut fx = facts(&real, Some(100));
        fx.manifest_direction = Some(Direction::Decrease);
        assert_eq!(at_cap_rule(&fx), None);

        // A cancel_approval moves nothing: no evidence, rate-limited.
        let cancel = F {
            call: spec_named("ops.cancel_approval.USDC"),
            built: built(),
            sim: sim(0),
        };
        let mut fx = facts(&cancel, Some(100));
        fx.manifest_direction = Some(Direction::Decrease);
        assert_eq!(at_cap_rule(&fx).as_deref(), Some("cadence.hourly"));
    }

    /// On a machine with no accounting instruction, a declared decrease that only
    /// moves tokens out (a repay, a payout to an owner) still has evidence it
    /// reduced something: a balance moved.
    #[test]
    fn a_repay_without_accounting_runs_at_the_cap() {
        use crate::instructions::direction::Direction;
        let mut h = F {
            call: spec_named("made.repay.USDC"),
            built: built(),
            sim: sim(0),
        };
        h.built.has_real_accounting = false;
        h.sim.balance_diffs = vec![inflow(-100)];
        let mut fx = facts(&h, Some(100));
        fx.manifest_direction = Some(Direction::Decrease);
        assert_eq!(at_cap_rule(&fx), None);

        // Nothing moved: still rate-limited.
        h.sim.balance_diffs = vec![inflow(0)];
        let mut fx = facts(&h, Some(100));
        fx.manifest_direction = Some(Direction::Decrease);
        assert_eq!(at_cap_rule(&fx).as_deref(), Some("cadence.hourly"));
    }

    /// A reduce-only perp order is exempt only while there is an open
    /// position on that market to reduce.
    #[test]
    fn a_reduce_only_order_with_no_position_is_rate_limited() {
        use crate::instructions::direction::Direction;
        let h = F {
            call: spec_named("venue.close_position.ETH"),
            built: built(),
            sim: sim(0),
        };
        let mut fx = facts(&h, Some(100));
        fx.core_order_direction = Some(Direction::Decrease);
        fx.core_open_position = Some(false);
        assert_eq!(at_cap_rule(&fx).as_deref(), Some("cadence.hourly"));
        fx.core_open_position = None;
        assert_eq!(
            at_cap_rule(&fx).as_deref(),
            Some("cadence.hourly"),
            "an unread position is not evidence"
        );
        fx.core_open_position = Some(true);
        assert_eq!(at_cap_rule(&fx), None);
    }

    /// A swap into the accounting currency with no measurable inflow stays
    /// rate-limited.
    #[test]
    fn a_swap_with_no_inflow_is_rate_limited() {
        let mut h = f(0);
        h.call = CallSpec::Swap {
            quote_id: Some("q".into()),
            order: None,
        };
        let mut fx = facts(&h, Some(100));
        fx.position_id = None;
        fx.position_value_after_raw = None;
        fx.swap_into_accounting = true;
        assert_eq!(at_cap_rule(&fx).as_deref(), Some("cadence.hourly"));
    }

    /// A Harvest declared Decrease whose swap orders end in a non-accounting asset
    /// is not exempt (consistent with a plain Swap).
    #[test]
    fn a_harvest_that_swaps_out_of_the_accounting_currency_is_rate_limited() {
        use crate::instructions::direction::Direction;
        let mut h = f(0);
        h.call = CallSpec::Harvest {
            action: "made.harvest.WETH".into(),
            params: Default::default(),
            swap_orders: vec![],
        };
        h.sim.balance_diffs = vec![inflow(5)];
        let mut fx = facts(&h, Some(100));
        fx.position_id = None;
        fx.position_value_after_raw = None;
        fx.manifest_direction = Some(Direction::Decrease);
        fx.swap_into_accounting = false;
        assert_eq!(at_cap_rule(&fx).as_deref(), Some("cadence.hourly"));
        fx.swap_into_accounting = true;
        assert_eq!(at_cap_rule(&fx), None);
    }

    #[test]
    fn cadence_boundaries() {
        let h = f(100);
        let at_cap = Counters {
            spent_24h_raw: U256::ZERO,
            spent_24h_to_recipient: None,
            unmatched_until: None,
            spend_incomplete: None,
            actions_last_hour: 3,
            actions_last_day: 3,
            breaker: None,
            unmeasured: None,
        };
        let r = evaluate(
            &mandate(),
            &facts(&h, Some(100)),
            &at_cap,
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert!(matches!(r.verdict, Verdict::Allow)); // 4th of 4 allowed
        let over = Counters {
            spent_24h_raw: U256::ZERO,
            spent_24h_to_recipient: None,
            unmatched_until: None,
            spend_incomplete: None,
            actions_last_hour: 4,
            actions_last_day: 4,
            breaker: None,
            unmeasured: None,
        };
        let r = evaluate(
            &mandate(),
            &facts(&h, Some(100)),
            &over,
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert_eq!(verdict_rule(&r), Some("cadence.hourly"));
    }

    #[test]
    fn swaps_are_not_subject_to_position_concentration() {
        // A swap has no position: with a concentration cap in the mandate and no
        // post-action position value, the cap must not fire.
        let mut h = f(0);
        h.call = CallSpec::Swap {
            quote_id: Some("q".into()),
            order: None,
        };
        let mut fx = facts(&h, Some(100));
        fx.position_id = None;
        fx.position_value_after_raw = None;
        let r = evaluate(
            &mandate(),
            &fx,
            &zero_counters(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert_ne!(
            verdict_rule(&r),
            Some("concentration.unverifiable"),
            "verdict: {:?}",
            r.verdict
        );
        // …while a positioned action with unverifiable value still denies.
        let mut fx = facts(&h, Some(100));
        fx.position_value_after_raw = None;
        let r = evaluate(
            &mandate(),
            &fx,
            &zero_counters(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert_eq!(verdict_rule(&r), Some("concentration.unverifiable"));
    }

    #[test]
    fn concentration_and_unverifiable_nav() {
        let h = f(100);
        let mut fx = facts(&h, Some(100));
        // 1200 of 4000 NAV = 30% > 25%
        fx.position_value_after_raw = Some(U256::from(1_200u64) * U256::from(1_000_000u64));
        let r = evaluate(
            &mandate(),
            &fx,
            &zero_counters(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert_eq!(verdict_rule(&r), Some("caps.concentration"));
        // NAV unavailable + concentration configured → refuse (invariant 4)
        let mut fx = facts(&h, Some(100));
        fx.nav_raw = None;
        let r = evaluate(
            &mandate(),
            &fx,
            &zero_counters(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert_eq!(verdict_rule(&r), Some("concentration.unverifiable"));
    }

    #[test]
    fn unknown_nav_does_not_trap_an_exit() {
        let h = f(-100);
        let mut fx = facts(&h, Some(100));
        fx.nav_raw = None;
        let r = evaluate(
            &mandate(),
            &fx,
            &zero_counters(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert_eq!(r.classification, "exit");
        assert_ne!(
            verdict_rule(&r),
            Some("concentration.unverifiable"),
            "Invariant 2: an unknown NAV must not block an exit: {:?}",
            r.verdict
        );
    }

    /// The sign survives into policy evaluation, and a non-positive NAV denies
    /// increases while leaving de-risking alone: a NAV of `-4000` must not present
    /// as 4000 of headroom.
    #[test]
    fn a_negative_nav_denies_increases_and_never_loosens_a_cap() {
        let neg = crate::portfolio::Signed::debt(U256::from(4_000u64) * U256::from(1_000_000u64));

        // Increase with a negative NAV: denied, and named as measured rather than
        // unverifiable, since the remedies differ.
        let h = f(100);
        let mut fx = facts(&h, Some(100));
        fx.nav_raw = Some(neg);
        let r = evaluate(
            &mandate(),
            &fx,
            &zero_counters(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert_eq!(
            verdict_rule(&r),
            Some("caps.concentration.nav_non_positive")
        );
        match &r.verdict {
            Verdict::Deny { explanation, .. } => {
                assert!(explanation.contains("-4000.00"), "{explanation}");
                assert!(
                    explanation.contains("MEASURED"),
                    "must not masquerade as missing data: {explanation}"
                );
            }
            v => panic!("expected deny, got {v:?}"),
        }

        // Zero NAV is the same class of answer: dividing by it is undefined.
        let mut fx = facts(&h, Some(100));
        fx.nav_raw = Some(crate::portfolio::Signed::ZERO);
        let r = evaluate(
            &mandate(),
            &fx,
            &zero_counters(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert_eq!(
            verdict_rule(&r),
            Some("caps.concentration.nav_non_positive")
        );

        // The exit of the same magnitude, same negative NAV, is not blocked: value
        // caps apply to deployments only, so de-risking stays available.
        let ex = f(-100);
        let mut fx = facts(&ex, Some(100));
        fx.nav_raw = Some(neg);
        let r = evaluate(
            &mandate(),
            &fx,
            &zero_counters(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert_eq!(r.classification, "exit");
        assert_eq!(
            verdict_rule(&r),
            None,
            "an exit must never be gated by a non-positive NAV: {:?}",
            r.verdict
        );

        // |−4000| must not be spendable as 4000: 1200 is 30% of 4000, over the
        // mandate's 25% cap.
        let mut fx = facts(&h, Some(100));
        fx.nav_raw = Some(neg);
        fx.position_value_after_raw = Some(U256::from(1_200u64) * U256::from(1_000_000u64));
        let r = evaluate(
            &mandate(),
            &fx,
            &zero_counters(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert!(
            matches!(r.verdict, Verdict::Deny { .. }),
            "a negative NAV must never fund a concentration budget: {:?}",
            r.verdict
        );
    }

    /// Increasing a debt position does not consume concentration budget: debt is
    /// negative exposure, so growing it reduces net exposure to the venue.
    ///
    /// The exemption is narrow and named: every other cap still applies, and
    /// `rules_evaluated` records it.
    #[test]
    fn increasing_a_debt_position_does_not_consume_concentration() {
        // 1200 of 4000 NAV = 30%, over the mandate's 25% cap.
        let over = U256::from(1_200u64) * U256::from(1_000_000u64);
        let h = f(100);

        let mut fx = facts(&h, Some(100));
        fx.position_value_after_raw = Some(over);
        let credit = evaluate(
            &mandate(),
            &fx,
            &zero_counters(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert_eq!(
            verdict_rule(&credit),
            Some("caps.concentration"),
            "a credit position over the cap must still deny"
        );

        // Same numbers, but the position is debt. Debt is permitted in this mandate,
        // so what remains is the concentration question.
        let mut m = mandate();
        m.scope.allow_debt_positions = true;
        let mut fx = facts(&h, Some(100));
        fx.position_value_after_raw = Some(over);
        fx.is_debt_position = true;
        let debt = evaluate(
            &m,
            &fx,
            &zero_counters(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert_ne!(
            verdict_rule(&debt),
            Some("caps.concentration"),
            "a borrow must not be charged as positive gross exposure: {:?}",
            debt.verdict
        );
        assert!(
            debt.rules_evaluated
                .iter()
                .any(|r| r == "caps.concentration.debt_exempt"),
            "the exemption must be visible in rules_evaluated, not silent: {:?}",
            debt.rules_evaluated
        );

        // …and the borrow is still governed by everything else (per_tx is 500).
        let mut fx = facts(&h, Some(10_000));
        fx.position_value_after_raw = Some(over);
        fx.is_debt_position = true;
        let big = evaluate(
            &m,
            &fx,
            &zero_counters(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert_eq!(
            verdict_rule(&big),
            Some("caps.per_tx"),
            "concentration is exempt; the other caps are NOT: {:?}",
            big.verdict
        );
    }

    #[test]
    fn scope_rules() {
        let h = f(100);
        let mut fx = facts(&h, Some(100));
        fx.is_debt_position = true;
        let r = evaluate(
            &mandate(),
            &fx,
            &zero_counters(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert_eq!(verdict_rule(&r), Some("scope.allow_debt_positions"));
        // debt EXIT is allowed (deleveraging)
        let ex = f(-100);
        let mut fx = facts(&ex, Some(100));
        fx.is_debt_position = true;
        let r = evaluate(
            &mandate(),
            &fx,
            &zero_counters(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert!(matches!(r.verdict, Verdict::Allow));
        // denied id blocks both directions
        let mut fx = facts(&ex, Some(100));
        fx.position_id = Some("9".into());
        let r = evaluate(
            &mandate(),
            &fx,
            &zero_counters(),
            StalenessTier::None,
            Severity::Normal,
            "OPEN",
        );
        assert_eq!(verdict_rule(&r), Some("scope.denied_position_ids"));
    }

    #[test]
    fn walled_mode_is_not_primary() {
        let h = f(100);
        let r = evaluate(
            &mandate(),
            &facts(&h, Some(100)),
            &zero_counters(),
            StalenessTier::None,
            Severity::Normal,
            "WALLED",
        );
        assert!(!r.policy_is_primary);
    }

    // ── curator data feed (data-feed spec v1 §6) ────────────────────────────

    fn feed_facts(deposit_open: Option<bool>, exit_cap_units: Option<u64>) -> FeedFacts {
        FeedFacts {
            deposit_open,
            // helper facts() use a 6-decimal accounting currency
            exit_capacity_raw: exit_cap_units.map(|u| U256::from(u) * U256::from(1_000_000u64)),
            self_issued: false,
            missing: false,
        }
    }

    /// An increase (positive accounted change, outflow).
    fn increase_h() -> F {
        f(100)
    }

    /// An exit: value decreases and tokens flow back to the Safe.
    fn exit_h() -> F {
        let mut h = f(-100);
        h.sim.balance_diffs = vec![crate::writes::simulate::BalanceDiff {
            token: "0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48".into(),
            before: Some("0".into()),
            after: Some("50".into()),
            delta: "50".into(),
        }];
        h
    }

    /// A position that is left through a withdrawal queue has no exit figure, and a deposit into it
    /// goes through. As a figure of zero it would be refused, so it must stay absent.
    #[test]
    fn a_deposit_into_a_position_with_a_withdrawal_queue_is_not_refused() {
        let m = mandate();
        let h = increase_h();
        let judged = |exit_cap: Option<u64>| {
            let mut inc = facts(&h, Some(1));
            inc.position_value_after_raw = Some(U256::from(1_000_000u64));
            inc.feed = Some(feed_facts(None, exit_cap));
            evaluate(
                &m,
                &inc,
                &zero_counters(),
                StalenessTier::Fresh,
                Severity::Normal,
                "OPEN",
            )
        };
        let queue = judged(None);
        assert!(
            matches!(queue.verdict, Verdict::Allow),
            "{:?}",
            queue.verdict
        );
        assert!(
            queue
                .rules_evaluated
                .iter()
                .any(|x| x == "feed.exit_capacity")
        );
        assert_eq!(verdict_rule(&judged(Some(0))), Some("feed.exit_capacity"));
    }

    /// `deposit_open: false` is advisory: vaults can report maxDeposit(safe)=0 while
    /// the deposit succeeds on-chain. An increase must pass to the sim/mandate stage
    /// carrying a warning; an exit out of a "closed" vault must always be allowed.
    #[test]
    fn feed_capacity_closed_warns_but_never_denies() {
        let m = mandate();
        let h = increase_h();
        let mut inc = facts(&h, Some(1));
        inc.feed = Some(feed_facts(Some(false), None));
        let r = evaluate(
            &m,
            &inc,
            &zero_counters(),
            StalenessTier::Fresh,
            Severity::Normal,
            "OPEN",
        );
        assert!(
            matches!(r.verdict, Verdict::Allow),
            "deposit_open=false must not deny an increase (the sim is the revert-check): {:?}",
            r.verdict
        );
        assert!(
            r.warnings
                .iter()
                .any(|w| w.contains("advisory") && w.contains("simulation")),
            "the advisory warning must be attached: {:?}",
            r.warnings
        );
        assert!(
            r.rules_evaluated.iter().any(|x| x == "feed.capacity"),
            "feed.capacity must still be recorded as evaluated"
        );

        let he = exit_h();
        let mut ex = facts(&he, Some(1));
        ex.feed = Some(feed_facts(Some(false), None));
        assert_eq!(classify(&ex), "exit");
        let r = evaluate(
            &m,
            &ex,
            &zero_counters(),
            StalenessTier::Fresh,
            Severity::Normal,
            "OPEN",
        );
        assert!(
            matches!(r.verdict, Verdict::Allow),
            "exits must survive a closed vault: {:?}",
            r.verdict
        );
        assert!(
            r.warnings.is_empty(),
            "the advisory is increase-only: {:?}",
            r.warnings
        );
    }

    /// Only `deposit_open` is advisory: with the same deposit_open=false facts,
    /// curator severity and the exit-capacity gate still hard-deny an increase.
    #[test]
    fn demotion_did_not_leak_into_severity_or_exit_capacity() {
        let m = mandate();
        let h = increase_h();

        let mut inc = facts(&h, Some(1));
        inc.feed = Some(feed_facts(Some(false), None));
        match evaluate(
            &m,
            &inc,
            &zero_counters(),
            StalenessTier::Fresh,
            Severity::Blacklist,
            "OPEN",
        )
        .verdict
        {
            Verdict::Deny { rule, .. } => assert_eq!(rule, "severity.curator_exit_only"),
            other => panic!("blacklist must still deny an increase, got {other:?}"),
        }

        // capacity 1000 ⇒ limit 250 < the 500-unit post-increase position ⇒ deny,
        // even though deposit_open=false does not deny on its own.
        let mut tight = facts(&h, Some(1));
        tight.feed = Some(feed_facts(Some(false), Some(1_000)));
        match evaluate(
            &m,
            &tight,
            &zero_counters(),
            StalenessTier::Fresh,
            Severity::Normal,
            "OPEN",
        )
        .verdict
        {
            Verdict::Deny { rule, .. } => assert_eq!(rule, "feed.exit_capacity"),
            other => panic!("exit-capacity gate must still bind, got {other:?}"),
        }
    }

    /// The mark-to-exit gate: post-increase position ≤ pct% of the curator's
    /// 24h exit-capacity estimate. (facts() posts a 500-unit position.)
    #[test]
    fn exit_capacity_gate_binds_at_the_mandate_percentage() {
        let m = mandate();
        assert_eq!(m.caps.exit_capacity_pct, 25, "spec default");
        let h = increase_h();

        // capacity 4000 ⇒ limit 1000 ≥ 500 ⇒ allow
        let mut ok = facts(&h, Some(1));
        ok.feed = Some(feed_facts(Some(true), Some(4_000)));
        assert!(matches!(
            evaluate(
                &m,
                &ok,
                &zero_counters(),
                StalenessTier::Fresh,
                Severity::Normal,
                "OPEN"
            )
            .verdict,
            Verdict::Allow
        ));

        // capacity 1000 ⇒ limit 250 < 500 ⇒ deny
        let mut bad = facts(&h, Some(1));
        bad.feed = Some(feed_facts(Some(true), Some(1_000)));
        match evaluate(
            &m,
            &bad,
            &zero_counters(),
            StalenessTier::Fresh,
            Severity::Normal,
            "OPEN",
        )
        .verdict
        {
            Verdict::Deny {
                rule, explanation, ..
            } => {
                assert_eq!(rule, "feed.exit_capacity");
                assert!(explanation.contains("25%"), "{explanation}");
            }
            other => panic!("expected exit-capacity deny, got {other:?}"),
        }
    }

    /// Absent estimate ⇒ the gate PASSES (a v1 optional field must never
    /// brick a machine). A published `"0"` ⇒ the gate BINDS at zero. `null`
    /// and `"0"` are not the same fact.
    #[test]
    fn absent_capacity_passes_but_published_zero_binds() {
        let m = mandate();
        let h = increase_h();

        let mut unknown = facts(&h, Some(1));
        unknown.feed = Some(feed_facts(Some(true), None));
        assert!(
            matches!(
                evaluate(
                    &m,
                    &unknown,
                    &zero_counters(),
                    StalenessTier::Fresh,
                    Severity::Normal,
                    "OPEN"
                )
                .verdict,
                Verdict::Allow
            ),
            "absent estimate must pass"
        );

        let mut zero = facts(&h, Some(1));
        zero.feed = Some(feed_facts(Some(true), Some(0)));
        match evaluate(
            &m,
            &zero,
            &zero_counters(),
            StalenessTier::Fresh,
            Severity::Normal,
            "OPEN",
        )
        .verdict
        {
            Verdict::Deny { rule, .. } => assert_eq!(rule, "feed.exit_capacity"),
            other => panic!("a published zero must bind, got {other:?}"),
        }
    }

    /// No feed configured ⇒ the rules run but are inert.
    #[test]
    fn no_feed_means_no_feed_rules() {
        let m = mandate();
        let h = increase_h();
        let inc = facts(&h, Some(1));
        assert!(inc.feed.is_none());
        let r = evaluate(
            &m,
            &inc,
            &zero_counters(),
            StalenessTier::Fresh,
            Severity::Normal,
            "OPEN",
        );
        assert!(matches!(r.verdict, Verdict::Allow));
        assert!(r.rules_evaluated.iter().any(|x| x == "feed.capacity"));
    }

    /// Orbit's own increase-only gates (L1 staleness, curator caution, the loss
    /// breaker, the value caps, concentration) never refuse a verb the governing
    /// manifest declares `neutral` or `decrease`. Each gate is first shown to bite
    /// the same facts declared `increase`, so a pass is never vacuous. Made-up verbs:
    /// no protocol is named.
    #[test]
    fn increase_only_gates_never_refuse_a_declared_neutral_or_decrease_verb() {
        let tripped = || crate::policy::bleed::BleedState::Tripped {
            evidence: crate::policy::bleed::TripEvidence {
                reason: "loss window".into(),
                trigger: "strikes".into(),
                window_s: 600,
                actions: vec![],
                total_window_loss_raw: "300".into(),
            },
        };
        // (rule that bites the increase, tier, severity, notional, breaker tripped, position after)
        let gates: [(&str, StalenessTier, Severity, u64, bool, u64); 5] = [
            (
                "staleness.l1",
                StalenessTier::L1,
                Severity::Normal,
                100,
                false,
                500,
            ),
            (
                "severity.caution",
                StalenessTier::None,
                Severity::Caution,
                100,
                false,
                500,
            ),
            (
                "circuit_breaker",
                StalenessTier::None,
                Severity::Normal,
                100,
                true,
                500,
            ),
            (
                "caps.per_tx",
                StalenessTier::None,
                Severity::Normal,
                10_000,
                false,
                500,
            ),
            (
                "caps.concentration",
                StalenessTier::None,
                Severity::Normal,
                100,
                false,
                3_900,
            ),
        ];
        for (rule, tier, severity, notional, breaker, after) in gates {
            for (verb, direction) in [
                ("made.put_in.T", Direction::Increase),
                ("made.ask_out.T", Direction::Neutral),
                ("made.take_out.T", Direction::Decrease),
            ] {
                let h = F {
                    call: spec_named(verb),
                    built: built(),
                    sim: sim(100),
                };
                let mut fx = facts(&h, Some(notional));
                fx.manifest_direction = Some(direction);
                fx.position_value_after_raw = Some(U256::from(after) * U256::from(1_000_000u64));
                let mut counters = zero_counters();
                if breaker {
                    counters.breaker = Some(tripped());
                }
                let r = evaluate(&mandate(), &fx, &counters, tier, severity, "OPEN");
                if direction == Direction::Increase {
                    assert_eq!(
                        verdict_rule(&r),
                        Some(rule),
                        "{rule} must bite an increase on these facts"
                    );
                } else {
                    assert!(
                        !matches!(r.verdict, Verdict::Deny { .. }),
                        "{rule} refused {verb} declared {direction:?}: {:?}",
                        r.verdict
                    );
                }
            }
        }
    }

    /// A perp increase whose Hyperliquid account was verified (value known, no
    /// "unknown" reason) still meets every per-action gate. Each gate is shown to
    /// pass on clean facts first, so a refusal below is that gate's and nothing
    /// else's.
    #[test]
    fn a_verified_perp_increase_still_meets_every_per_action_gate() {
        let tripped = || crate::policy::bleed::BleedState::Tripped {
            evidence: crate::policy::bleed::TripEvidence {
                reason: "loss window".into(),
                trigger: "strikes".into(),
                window_s: 600,
                actions: vec![],
                total_window_loss_raw: "300".into(),
            },
        };
        let mut h = f(0);
        h.call = CallSpec::Harvest {
            action: "made.place_order.T".into(),
            params: Default::default(),
            swap_orders: vec![],
        };
        h.built.has_real_accounting = false;
        let usdc = |v: u64| U256::from(v) * U256::from(1_000_000u64);
        // $4,000 on the Safe + $1,000 in the account; $400 of margin after.
        let perp = |notional: u64, margin: u64| {
            let mut fx = facts(&h, Some(notional));
            fx.manifest_direction = None;
            fx.core_order_direction = Some(Direction::Increase);
            fx.position_id = Some("1101".into());
            fx.nav_unavailable_reason = None;
            fx.nav_raw = Some(crate::portfolio::Signed::credit(usdc(5_000)));
            fx.position_value_after_raw = Some(usdc(margin));
            fx
        };
        let run = |fx: &ActionFacts<'_>, counters: &Counters, tier, severity| {
            evaluate(&mandate(), fx, counters, tier, severity, "OPEN")
        };
        let clean = run(
            &perp(100, 400),
            &zero_counters(),
            StalenessTier::None,
            Severity::Normal,
        );
        assert!(
            matches!(clean.verdict, Verdict::Allow),
            "{:?}",
            clean.verdict
        );
        assert_eq!(
            clean.core_order_notional_raw,
            Some(usdc(100)),
            "the order is charged"
        );

        let mut spent = zero_counters();
        spent.spent_24h_raw = usdc(1_950);
        let mut busy = zero_counters();
        busy.actions_last_hour = 4;
        let mut broken = zero_counters();
        broken.breaker = Some(tripped());
        let cases: [(&str, ActionFacts<'_>, Counters, StalenessTier, Severity); 8] = [
            (
                "caps.per_tx",
                perp(600, 400),
                zero_counters(),
                StalenessTier::None,
                Severity::Normal,
            ),
            (
                "caps.daily_deployment",
                perp(100, 400),
                spent,
                StalenessTier::None,
                Severity::Normal,
            ),
            (
                "cadence.hourly",
                perp(100, 400),
                busy,
                StalenessTier::None,
                Severity::Normal,
            ),
            // Machine-level concentration on the combined value: 1,300 of
            // 5,000 is 26% > 25%.
            (
                "caps.concentration",
                perp(100, 1_300),
                zero_counters(),
                StalenessTier::None,
                Severity::Normal,
            ),
            (
                "staleness.l1",
                perp(100, 400),
                zero_counters(),
                StalenessTier::L1,
                Severity::Normal,
            ),
            (
                "staleness.l2",
                perp(100, 400),
                zero_counters(),
                StalenessTier::L2,
                Severity::Normal,
            ),
            (
                "severity.caution",
                perp(100, 400),
                zero_counters(),
                StalenessTier::None,
                Severity::Caution,
            ),
            (
                "circuit_breaker",
                perp(100, 400),
                broken,
                StalenessTier::None,
                Severity::Normal,
            ),
        ];
        for (rule, fx, counters, tier, severity) in cases {
            assert_eq!(
                verdict_rule(&run(&fx, &counters, tier, severity)),
                Some(rule)
            );
        }
        // Review thresholds still ask: $300 is above the $250 review line.
        let review = run(
            &perp(300, 400),
            &zero_counters(),
            StalenessTier::None,
            Severity::Normal,
        );
        assert!(
            matches!(review.verdict, Verdict::NeedsReview { .. }),
            "{:?}",
            review.verdict
        );
        // An unpriceable order is still refused, never valued at zero.
        let mut unpriced = perp(100, 400);
        unpriced.notional_raw = None;
        assert!(matches!(
            run(
                &unpriced,
                &zero_counters(),
                StalenessTier::None,
                Severity::Normal
            )
            .verdict,
            Verdict::Deny { .. }
        ));
    }

    /// An earlier unmeasured action on this position holds increases on it and never
    /// holds an exit.
    #[test]
    fn an_unmeasured_action_holds_increases_never_exits() {
        for (verb, direction) in [
            ("made.put_in.T", Direction::Increase),
            ("made.take_out.T", Direction::Decrease),
        ] {
            let h = F {
                call: spec_named(verb),
                built: built(),
                sim: sim(100),
            };
            let mut fx = facts(&h, Some(100));
            fx.manifest_direction = Some(direction);
            fx.position_value_after_raw = Some(U256::from(500u64) * U256::from(1_000_000u64));
            let mut counters = zero_counters();
            let clean = evaluate(
                &mandate(),
                &fx,
                &counters,
                StalenessTier::None,
                Severity::Normal,
                "OPEN",
            );
            assert!(
                !matches!(clean.verdict, Verdict::Deny { .. }),
                "{:?}",
                clean.verdict
            );
            counters.unmeasured = Some(LossHold {
                ref_id: "0xabc".into(),
                owner_reset_only: false,
                remeasure_only: false,
            });
            let r = evaluate(
                &mandate(),
                &fx,
                &counters,
                StalenessTier::None,
                Severity::Normal,
                "OPEN",
            );
            if direction == Direction::Increase {
                assert_eq!(verdict_rule(&r), Some("circuit_breaker.unmeasured"));
            } else {
                assert!(
                    !matches!(r.verdict, Verdict::Deny { .. }),
                    "{:?}",
                    r.verdict
                );
            }
        }
    }

    /// A verb its package declares as an `async_actions` request starts an exit, so
    /// neither L2 staleness nor curator exit-only severity refuses it; the same verb
    /// without the declaration is still refused. Made-up verbs: no protocol is
    /// named.
    #[test]
    fn a_declared_exit_request_passes_the_gates_that_spare_exits() {
        let h = F {
            call: spec_named("made.ask_out.T"),
            built: built(),
            sim: sim(100),
        };
        let cases: [(StalenessTier, Severity, &str); 3] = [
            (StalenessTier::L2, Severity::Normal, "staleness.l2"),
            (
                StalenessTier::None,
                Severity::Exit,
                "severity.curator_exit_only",
            ),
            (
                StalenessTier::None,
                Severity::Blacklist,
                "severity.curator_exit_only",
            ),
        ];
        for (tier, severity, rule) in cases {
            let mut fx = facts(&h, Some(100));
            fx.manifest_direction = Some(Direction::Neutral);
            fx.starts_exit = false;
            let r = evaluate(&mandate(), &fx, &zero_counters(), tier, severity, "OPEN");
            assert_eq!(verdict_rule(&r), Some(rule), "undeclared: still refused");
            fx.starts_exit = true;
            let r = evaluate(&mandate(), &fx, &zero_counters(), tier, severity, "OPEN");
            assert!(
                !matches!(r.verdict, Verdict::Deny { .. }),
                "{tier:?}/{severity:?}: {:?}",
                r.verdict
            );
        }
    }

    /// `starts_exit` must never spare an actual increase: a verb `classify` resolves
    /// to `increase` is still refused by L2 staleness and by curator exit-only
    /// severity even when `starts_exit` is `true`.
    #[test]
    fn starts_exit_never_spares_an_actual_increase() {
        let h = F {
            call: spec_named("made.put_in.T"),
            built: built(),
            sim: sim(100),
        };
        let cases: [(StalenessTier, Severity, &str); 2] = [
            (StalenessTier::L2, Severity::Normal, "staleness.l2"),
            (
                StalenessTier::None,
                Severity::Exit,
                "severity.curator_exit_only",
            ),
        ];
        for (tier, severity, rule) in cases {
            let mut fx = facts(&h, Some(100));
            fx.manifest_direction = Some(Direction::Increase);
            fx.starts_exit = true;
            let r = evaluate(&mandate(), &fx, &zero_counters(), tier, severity, "OPEN");
            assert_eq!(
                verdict_rule(&r),
                Some(rule),
                "an increase must never be spared by starts_exit"
            );
        }
    }

    // The "no review" mode against the shared fixtures above.
    mod no_review_engine_tests;
    // Held restrictions against the shared fixtures above.
    mod held_restriction_tests;
    // A staleness deny caused by a refused feed.
    mod feed_refused_tests;
    // A staleness deny states the data's age and the allowed age.
    mod staleness_limit_tests;
    // A position whose signed manifest declares no curator data by design.
    mod no_market_data_tests;
}

/// A redeem is an exit, always.
#[cfg(test)]
mod direction_tests {
    use super::*;

    /// A vault redeem is classified an exit, not denied by
    /// `global.caps.concentration`.
    #[test]
    fn a_morpho_vault_redeem_is_an_exit() {
        assert_eq!(
            declared_direction("clearstar.redeem_vault.USDC"),
            Some(Direction::Decrease),
            "the action that was denied on concentration must read as an exit"
        );
        // Its siblings, which the same rootfiles carry.
        for v in [
            "redeem_vault_relative",
            "emergency_redeem_vault",
            "withdraw_vault",
        ] {
            assert_eq!(
                declared_direction(&format!("clearstar.{v}.USDC")),
                Some(Direction::Decrease),
                "`{v}` removes exposure"
            );
        }
    }

    /// The table is exact-match; this rule is stem-based and written independently
    /// from the semantics (supply/deposit/borrow = increase; redeem/withdraw/repay =
    /// decrease). Two encodings of the same fact, so a typo in either is caught by
    /// the other.
    #[test]
    fn every_declared_verb_agrees_with_its_semantic_direction() {
        // Every verb observed in the live rootfile corpus.
        const LIVE_VERBS: &[&str] = &[
            "harvest",
            "withdraw_collateral",
            "add_collateral",
            "redeem_vault",
            "deposit_vault",
            "account_vault",
            "redeem_vault_relative",
            "account",
            "loop_in",
            "deposit",
            "loop_out",
            "close_loop",
            "repay_asset",
            "borrow",
            "withdraw_vault",
            "emergency_redeem_vault",
            "withdraw_balanced_relative",
            "withdraw_balanced",
            "account_cl",
            "account_in_coin",
            "account_equity",
            "withdraw",
        ];

        // The semantic rule, by stem, deliberately not the table.
        fn semantic(verb: &str) -> Direction {
            if verb.starts_with("account") || verb == "harvest" {
                Direction::Neutral
            } else if verb.starts_with("withdraw")
                || verb.starts_with("redeem")
                || verb.starts_with("repay")
                || verb.contains("emergency_redeem")
                || verb == "loop_out"
                || verb == "close_loop"
            {
                Direction::Decrease
            } else {
                // deposit, add_collateral, borrow, loop_in, supply, mint
                Direction::Increase
            }
        }

        let mut missing = Vec::new();
        let mut disagree = Vec::new();
        for v in LIVE_VERBS {
            let qn = format!("proto.{v}.TOKEN");
            match declared_direction(&qn) {
                None => missing.push(*v),
                Some(d) if d != semantic(v) => disagree.push(format!(
                    "{v}: table says {d:?}, semantics say {:?}",
                    semantic(v)
                )),
                Some(_) => {}
            }
        }
        assert!(
            missing.is_empty(),
            "verbs in the LIVE rootfiles with no declared direction — they fall back to the \
             effect-based inference, whose default is `increase`, which BLOCKS EXITS: {missing:?}"
        );
        assert!(
            disagree.is_empty(),
            "the direction table and the semantic rule disagree:\n  {}",
            disagree.join("\n  ")
        );
    }

    /// The asymmetry this exists to protect: an unknown verb still falls back,
    /// but a KNOWN de-risking verb can never be read as an increase.
    #[test]
    fn no_de_risking_verb_can_read_as_an_increase() {
        for v in [
            "withdraw_collateral",
            "redeem_vault",
            "redeem_vault_relative",
            "emergency_redeem_vault",
            "withdraw_vault",
            "withdraw_balanced",
            "withdraw_balanced_relative",
            "withdraw",
            "repay_asset",
            "loop_out",
            "close_loop",
        ] {
            assert_ne!(
                declared_direction(&format!("p.{v}.T")),
                Some(Direction::Increase),
                "`{v}` classified as an increase would let concentration, staleness or NAV \
                 degradation block a de-risking action — the fund trap this design forbids"
            );
        }
    }

    /// A verb nobody declared keeps the fallback rather than getting a guess. The
    /// table narrows the guessing; it is not total.
    #[test]
    fn an_undeclared_verb_falls_back_rather_than_guessing() {
        assert_eq!(declared_direction("p.place_limit_order.T"), None);
        assert_eq!(declared_direction("p.cancel_order_by_oid.T"), None);
        assert_eq!(declared_direction("p.flashloan_request.T"), None);
        assert_eq!(declared_direction("p.some_future_verb.T"), None);
        // A malformed name is not a direction either.
        assert_eq!(declared_direction("nodots"), None);
    }
}
