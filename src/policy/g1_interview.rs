//! The G1 interview: the one way a global mandate gets populated.
//!
//! Everyone answers the same questions; there is no per-chain → G1 translation.
//! The no-pass-through machinery is shared by the two modes below.
//!
//! ## The two modes, chosen by state
//!
//! - **Adoption** (no G1 document active): questions with no baseline. Nothing
//!   is pre-filled, because there is nothing in force to pre-fill from.
//! - **Revision** (a G1 document is active): the same questions, baselined with
//!   that document's values, verbatim.
//!
//! Neither is selectable by a caller flag, so a fleet editing a live mandate
//! cannot ask for the blank form and lose sight of what it is changing.
//!
//! ## Completeness is a compile error
//!
//! [`body_fields`] and [`overlay_fields`] destructure `GlobalBody`,
//! `GlobalCaps`, `Scope`, `Staleness`, `Review`, `CircuitBreaker` and
//! `ChainOverlay` exhaustively. A field added to the schema stops this module
//! compiling until someone says which question covers it, including the answer
//! "none", said by binding it to `_` with a reason.

use std::collections::BTreeMap;

use crate::policy::{
    bleed::CircuitBreaker,
    global::{ChainOverlay, GlobalBody, GlobalCaps, GlobalMandate},
    mandate::{L2Policy, Review, ReviewMode, Scope, Staleness},
};

/// One field the owner must decide.
///
/// `baseline` is a starting point, never a default that flows through: the field is
/// unusable until `owner_value` is set, and no constructor fills it in (see
/// [`InterviewDraft::into_values`]).
#[derive(Debug, Clone, PartialEq)]
pub struct InterviewField {
    pub field: String,
    /// The question, in the second person, as an operator reads it.
    pub question: String,
    /// The answer vocabulary — what a valid answer looks like.
    pub accepts: String,
    /// Why this field exists and what changes if you move it.
    pub rationale: String,
    /// The active document's value, in revision mode. `None` in adoption mode.
    pub baseline: Option<String>,
    /// `None` until the owner supplies a value. Not defaulted, ever.
    pub owner_value: Option<String>,
    /// The smallest whole number Orbit accepts, where a decided one exists (the
    /// re-trip escalation window), for the owner page and chat.
    pub minimum: Option<u64>,
    /// The field this one must stay strictly below, where activation checks the pair
    /// (a review threshold under its hard cap, the first price age under the second),
    /// for the owner page and chat to check before signing.
    pub must_be_below: Option<&'static str>,
}

impl InterviewField {
    fn new(
        field: &str,
        question: &str,
        accepts: &str,
        rationale: &str,
        baseline: Option<String>,
    ) -> Self {
        Self {
            field: field.into(),
            question: question.into(),
            accepts: accepts.into(),
            rationale: rationale.into(),
            baseline,
            owner_value: None,
            minimum: None,
            must_be_below: None,
        }
    }

    fn with_minimum(mut self, minimum: u64) -> Self {
        self.minimum = Some(minimum);
        self
    }

    fn with_must_be_below(mut self, field: &'static str) -> Self {
        self.must_be_below = Some(field);
        self
    }

    /// Taking the active document's value forward is still an explicit act: it
    /// records exactly the way a changed value does.
    ///
    /// Returns `false` when there is nothing to take (adoption mode), so the caller
    /// is told the field is still undecided rather than handed a value nobody chose.
    pub fn accept_baseline(&mut self) -> bool {
        match &self.baseline {
            Some(b) => {
                self.owner_value = Some(b.clone());
                true
            }
            None => false,
        }
    }

    pub fn set(&mut self, v: &str) {
        self.owner_value = Some(v.to_string());
    }

    pub fn is_decided(&self) -> bool {
        self.owner_value.is_some()
    }
}

/// An interview awaiting owner decisions. It cannot become a mandate until every
/// field is decided: [`Self::into_values`] returns the undecided field names
/// instead of a document.
#[derive(Debug, Clone, PartialEq)]
pub struct InterviewDraft {
    pub fields: Vec<InterviewField>,
}

impl InterviewDraft {
    pub fn undecided(&self) -> Vec<&str> {
        self.fields
            .iter()
            .filter(|f| !f.is_decided())
            .map(|f| f.field.as_str())
            .collect()
    }

    /// `Ok(values)` only when the owner has decided EVERY field.
    pub fn into_values(self) -> std::result::Result<BTreeMap<String, String>, Vec<String>> {
        let missing: Vec<String> = self
            .fields
            .iter()
            .filter(|f| !f.is_decided())
            .map(|f| f.field.clone())
            .collect();
        if !missing.is_empty() {
            return Err(missing);
        }
        Ok(self
            .fields
            .into_iter()
            .map(|f| (f.field, f.owner_value.expect("checked above")))
            .collect())
    }
}

/// Which mode the interview runs in: a property of state, never a parameter a
/// caller chooses.
pub enum Baseline<'a> {
    /// No G1 document is active. Nothing in force, so nothing to baseline.
    Adoption,
    /// This document is governing right now; its values are the starting point.
    Revision(&'a GlobalMandate),
}

/// The sentinel answer meaning "no limit / not set". One spelling for every
/// optional field, so an owner never has to guess whether this one wants
/// `""`, `"none"` or `"0"`.
pub const NONE: &str = "none";

/// The review-mode answer for "no human checkpoint". Its own word, so the "not
/// set" answer [`NONE`] can never choose it.
pub const NO_REVIEW: &str = "no_review";

fn is_none_answer(v: &str) -> bool {
    v.trim().is_empty() || v.trim().eq_ignore_ascii_case(NONE)
}

/// A body used only to enumerate fields in adoption mode.
///
/// Its values are unreachable: adoption passes a renderer that discards its
/// argument (`|_| None`), so nothing here can become a baseline. The exhaustive
/// destructure needs a value to destructure, and one shape of it avoids a second
/// field list.
fn field_enumeration_body() -> GlobalBody {
    GlobalBody {
        circuit_breaker_enabled: None,
        caps: GlobalCaps {
            per_tx: String::new(),
            per_token: BTreeMap::new(),
            per_target: BTreeMap::new(),
            per_target_daily: BTreeMap::new(),
            daily_deployment: String::new(),
            max_position_concentration_pct: None,
            max_protocol_concentration_pct: None,
            max_group_leverage: None,
            max_perp_leverage: None,
            exit_capacity_pct: 0,
        },
        cadence: crate::policy::mandate::Cadence {
            max_actions_per_hour: 0,
            max_actions_per_day: 0,
        },
        review: None,
        scope: Scope::default(),
        staleness: Staleness::default(),
        circuit_breaker: None,
        auto_renew: None,
    }
}

fn render_pct(v: Option<u8>) -> String {
    v.map(|p| p.to_string()).unwrap_or_else(|| NONE.into())
}

fn render_opt(v: &Option<String>) -> String {
    v.clone().unwrap_or_else(|| NONE.into())
}

/// Absent means no cap, which must not read as the "none" answer (that one
/// disallows perps).
pub const NO_PERP_CAP: &str = "no cap";
pub(crate) fn render_perp_cap(v: &Option<String>) -> String {
    v.clone().unwrap_or_else(|| NO_PERP_CAP.into())
}

/// "none" is an answer here (perps disallowed), so it is kept verbatim;
/// only an absent or empty or "no cap" answer means no cap.
fn opt_perp_cap(values: &BTreeMap<String, String>, k: &str) -> Option<String> {
    values
        .get(k)
        .map(|v| v.trim())
        .filter(|v| !v.is_empty() && !v.eq_ignore_ascii_case(NO_PERP_CAP))
        .map(|v| {
            if v.eq_ignore_ascii_case(crate::policy::global::NO_PERPS) {
                crate::policy::global::NO_PERPS.to_string()
            } else {
                v.to_string()
            }
        })
}

fn render_list(v: &[String]) -> String {
    if v.is_empty() {
        NONE.into()
    } else {
        v.join(",")
    }
}

fn render_bool(v: bool) -> String {
    if v { "yes".into() } else { "no".into() }
}

fn render_token_map(m: &BTreeMap<String, String>) -> String {
    if m.is_empty() {
        NONE.into()
    } else {
        m.iter()
            .map(|(t, a)| format!("{t}={a}"))
            .collect::<Vec<_>>()
            .join(",")
    }
}

/// Every question about the global body, with the active document's values when
/// there is one. The destructures below are the completeness guarantee.
fn body_fields(body: &GlobalBody, base: &dyn Fn(String) -> Option<String>) -> Vec<InterviewField> {
    let GlobalBody {
        circuit_breaker_enabled,
        caps,
        cadence,
        review,
        scope,
        staleness,
        circuit_breaker,
        auto_renew,
    } = body;

    let GlobalCaps {
        per_tx,
        per_token,
        per_target,
        per_target_daily,
        daily_deployment,
        max_position_concentration_pct,
        max_protocol_concentration_pct,
        max_group_leverage,
        max_perp_leverage,
        exit_capacity_pct,
    } = caps;

    let mut f = vec![
        InterviewField::new(
            "global.caps.per_tx",
            "What is the most a single action may move?",
            "an amount in your accounting currency, e.g. \"5000\"",
            "Per ACTION, and it applies on every safe — this is not a budget that gets \
             divided between them. Any single action above it is refused outright.",
            base(per_tx.clone()),
        ),
        InterviewField::new(
            "global.caps.per_token",
            "Should any specific token have a tighter per-action cap than the general one?",
            "\"none\", or a list like \"0xTOKEN=1000,0xOTHER=250\"",
            "Use this for a token you want held on a shorter leash than the rest — an \
             illiquid one, or one you are winding down. Addresses, not symbols.",
            base(render_token_map(per_token)),
        ),
        InterviewField::new(
            "global.caps.per_target",
            "For each transfer target YOU added (a recipient Orbit composes an egress leaf \
             for), what is the most a single transfer to it may move?",
            "\"none\", or a list like \"0xRECIPIENT=1000,0xOTHER=250\" — the recipient \
             address in checksum case exactly as recorded",
            "An owner-added target is money LEAVING the Safe with no on-chain brake on the \
             amount: the recipient is fixed by your signature, the amount is not. This cap and \
             the review threshold are the only brakes. A target with NO entry here is REFUSED \
             at execution — fail closed — so name every recipient you added.",
            base(render_token_map(per_target)),
        ),
        InterviewField::new(
            "global.caps.per_target_daily",
            "And per rolling 24 hours, per transfer target?",
            "\"none\", or a list like \"0xRECIPIENT=5000\"",
            "Optional per recipient: without an entry, only the per-transfer cap and the \
             portfolio-wide daily budget bound it. Set it where a recipient should never \
             receive more than so much in a day, whatever the size of each transfer.",
            base(render_token_map(per_target_daily)),
        ),
        InterviewField::new(
            "global.caps.daily_deployment",
            "How much may be deployed into risk across the WHOLE portfolio in any rolling \
             24 hours?",
            "an amount in your accounting currency",
            "Under G1 this is ONE budget shared by every safe: spending it on one chain \
             consumes the others' headroom. That is the point of the global schema. Exits \
             never consume it, and a transfer between your own safes does not either.",
            base(daily_deployment.clone()),
        ),
        InterviewField::new(
            "global.caps.max_position_concentration_pct",
            "What is the largest share of GLOBAL NAV a single position may reach?",
            "a whole percent like \"25\", or \"none\" for no limit",
            "Measured against the whole portfolio, not against whichever safe the position \
             happens to sit on — that artifact is the defect the global schema exists to \
             remove. Measured at NET, so a collateral position with a debt sibling counts \
             at the group's net exposure. \"none\" is a decision and is recorded as one.",
            base(render_pct(*max_position_concentration_pct)),
        ),
        InterviewField::new(
            "global.caps.max_protocol_concentration_pct",
            "What is the largest share of GLOBAL NAV that may sit with ONE protocol, summed \
             across every chain?",
            "a whole percent, or \"none\"",
            "This cap does not exist in the per-chain schema at all. It answers \"what does \
             a single venue failing cost me\" — four positions on four chains, each locally \
             fine, can be four times the venue exposure you intended, and no per-safe \
             mandate can see it.",
            base(render_pct(*max_protocol_concentration_pct)),
        ),
        InterviewField::new(
            "global.caps.max_group_leverage",
            "How levered may one protocol-and-chain group get — gross credit ÷ net exposure?",
            "a ratio like \"2\" or \"2.50\", or \"none\"",
            "An unlevered deposit is 1.00, so a bound below that would deny everything and \
             is refused. Concentration asks what a venue failure costs; this asks how \
             liquidatable you are. A portfolio that never borrows can answer \"none\".",
            base(render_opt(max_group_leverage)),
        ),
        InterviewField::new(
            "global.caps.max_perp_leverage",
            "How much perpetual leverage may your agent run on HyperCore, gross notional ÷ \
             verified equity of the same margin account?",
            "a ratio like \"2\" or \"3.00\", or \"no perps\" to disallow perps",
            "Resting orders count as if filled, except reduce-only orders, which cannot \
             increase exposure and are not counted. Longs and shorts are never netted. This \
             is separate from the lending limit above: that one measures borrowing against \
             collateral; this one measures open notional against equity. No perp leverage \
             cap today when the baseline reads \"no cap\"; setting a value adds a new cap.",
            base(render_perp_cap(max_perp_leverage)),
        ),
        InterviewField::new(
            "global.caps.exit_capacity_pct",
            "At most what share of a position's 24h exit capacity may your position be?",
            "a whole percent, e.g. \"25\"",
            "The mark-to-exit gate. If your curator publishes a 24h exit-capacity estimate, \
             an increase is refused when the resulting position would exceed this share of \
             it — a position you cannot exit within a day is not a position you own at the \
             size you think you do. With no estimate published the gate passes with a \
             warning.",
            base(exit_capacity_pct.to_string()),
        ),
        // ── cadence ─────────────────────────────────────────────────────
        //
        // Fleet-wide, and required: volume is a portfolio property. Neither question
        // accepts "none".
        InterviewField::new(
            "global.cadence.max_actions_per_hour",
            "At most how many actions per hour, across ALL your safes?",
            "a whole number, e.g. \"4\"",
            "The rolling-hour ceiling on write executions, counted across every chain — and \
             the gas-runaway guard. Not per chain: an agent that may act four times an hour \
             may act four times an hour, not four times on each of them.",
            base(cadence.max_actions_per_hour.to_string()),
        ),
        InterviewField::new(
            "global.cadence.max_actions_per_day",
            "At most how many actions per day, across ALL your safes?",
            "a whole number, e.g. \"20\"",
            "The rolling-day ceiling, counted the same way. It bounds a bad day that the \
             hourly cap alone would let run for twenty-four of them.",
            base(cadence.max_actions_per_day.to_string()),
        ),
    ];

    // ── review ──────────────────────────────────────────────────────────
    //
    // Mandatory on a G1 document: it governs safes whose operating modes can differ
    // and change after signing, so "is review required?" has no single answer at
    // activation time.
    let (r_mode, r_per_tx, r_daily, r_window, r_quiet, r_expiry) = match review {
        Some(Review {
            mode,
            above_per_tx,
            above_daily,
            window_s,
            quiet_hours,
            expiry_multiplier,
        }) if *mode == ReviewMode::None => {
            // Under no review the other review fields have no meaning, so their
            // baseline is the "not set" answer.
            let _ = (
                above_per_tx,
                above_daily,
                window_s,
                quiet_hours,
                expiry_multiplier,
            );
            (
                NO_REVIEW.to_string(),
                NONE.to_string(),
                NONE.to_string(),
                NONE.to_string(),
                NONE.to_string(),
                NONE.to_string(),
            )
        }
        Some(Review {
            mode,
            above_per_tx,
            above_daily,
            window_s,
            quiet_hours,
            expiry_multiplier,
        }) => (
            match mode {
                ReviewMode::None => NO_REVIEW.to_string(),
                ReviewMode::VetoWindow => "veto_window".to_string(),
                ReviewMode::ExplicitApproval => "explicit_approval".to_string(),
            },
            above_per_tx.clone(),
            above_daily.clone(),
            window_s.to_string(),
            quiet_hours.clone().unwrap_or_else(|| NONE.into()),
            expiry_multiplier.to_string(),
        ),
        None => (
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
        ),
    };
    f.extend([
        InterviewField::new(
            "global.review.mode",
            "How should above-threshold actions be reviewed?",
            "\"veto_window\" (you get time to object, then it executes), \
             \"explicit_approval\" (nothing executes until you approve) or \
             \"no_review\" (nothing waits for you; only when the owner chooses it by name)",
            "A G1 document REQUIRES a review block — stricter than the per-chain schema. \
             \"no_review\" means there is no human checkpoint: the agent acts alone within \
             the hard caps, and the caps, the loss brake and the staleness rules still apply. \
             It is never a default and never inferred — \"none\" or a blank answer is not \
             this choice. Under no_review the other review questions take \"none\".",
            base(r_mode),
        ),
        InterviewField::new(
            "global.review.above_per_tx",
            "Above what single-action size should an action pause for review?",
            "an amount in your accounting currency",
            "Below your per_tx cap, or it never fires. This is the rail that catches agent \
             misjudgment; caps catch the rest.",
            base(r_per_tx),
        )
        .with_must_be_below("global.caps.per_tx"),
        InterviewField::new(
            "global.review.above_daily",
            "Once 24h deployment across the portfolio would cross what total, should \
             further deployments pause for review?",
            "an amount in your accounting currency",
            "The cumulative counterpart: many small actions that add up to something you \
             would have wanted to see.",
            base(r_daily),
        )
        .with_must_be_below("global.caps.daily_deployment"),
        InterviewField::new(
            "global.review.window_s",
            "How long is your objection window, in seconds?",
            "a whole number, e.g. \"14400\" for four hours",
            "In veto_window mode the action executes automatically after this unless you \
             object. In explicit_approval mode items expire after 6× this instead.",
            base(r_window),
        ),
        InterviewField::new(
            "global.review.quiet_hours",
            "During which hours should the review clock PAUSE?",
            "\"HH:MM-HH:MM\" on your local clock, or \"none\"",
            "The veto-window clock stops during these hours, so nothing resolves by \
             default while you are asleep. Irrelevant under explicit_approval, where \
             nothing resolves without you anyway.",
            base(r_quiet),
        ),
        InterviewField::new(
            "global.review.expiry_multiplier",
            "In explicit_approval mode, after how many objection-windows should an \
             unanswered item expire?",
            "a whole number, e.g. \"3\"",
            "An item you never got to becomes `review_expired` rather than executing. \
             Higher means more patience; the action still never runs unattended.",
            base(r_expiry),
        ),
    ]);

    // ── scope ───────────────────────────────────────────────────────────
    let Scope {
        allow_debt_positions,
        denied_position_ids,
    } = scope;
    f.extend([
        InterviewField::new(
            "global.scope.allow_debt_positions",
            "May the agent open or increase DEBT positions anywhere in the portfolio?",
            "\"yes\" to allow borrowing, \"no\" to deny it everywhere",
            "The global answer. You can still deny debt on individual chains below while \
             allowing it here — that is the usual shape: borrowing where you have watched \
             the venue, not everywhere at once.",
            // No `!`: the question asks "MAY the agent", the field is named for the
            // same direction, and the stored value is the answer as given.
            base(render_bool(*allow_debt_positions)),
        ),
        InterviewField::new(
            "global.scope.denied_position_ids",
            "Are there specific positions the agent must never touch, portfolio-wide?",
            "\"none\", or a comma-separated list of position ids",
            "A hard denylist that outranks everything else. Use it for an instrument you \
             are exiting by hand, or one you never want automated.",
            base(render_list(denied_position_ids)),
        ),
    ]);

    // ── staleness ───────────────────────────────────────────────────────
    let Staleness {
        l1_after_s,
        l2_after_s,
        l2_policy,
        require_market_data,
    } = staleness;
    f.extend([
        InterviewField::new(
            "global.staleness.l1_after_s",
            "After how many seconds of stale market data should new position INCREASES \
             stop?",
            "a whole number of seconds, e.g. \"900\"",
            "Tier 1. Rebalancing and exits still run — the agent stops adding risk it can \
             no longer price, not everything.",
            base(l1_after_s.to_string()),
        )
        .with_must_be_below("global.staleness.l2_after_s"),
        InterviewField::new(
            "global.staleness.l2_after_s",
            "After how many seconds should the portfolio go L2 (no increases; exits still run)?",
            "a whole number of seconds, e.g. \"3600\"",
            "Tier 2. Must be larger than tier 1. Increases stop; exits, repayments and closes still run (Invariant 2).",
            base(l2_after_s.to_string()),
        ),
        InterviewField::new(
            "global.staleness.l2_policy",
            "At L2, hold and exit_only have the same effect. Which label should the signed document use?",
            "\"hold\" or \"exit_only\"",
            "Both deny increases and harvests while L2-stale; both spare exits, repayments and \
             closes (Invariant 2). The values remain distinct in the signed TOML.",
            base(l2_policy.as_str().to_string()),
        ),
        InterviewField::new(
            "global.staleness.require_market_data",
            "If NO market-data feed is configured at all, should that count as tier-2 \
             stale?",
            "\"yes\" or \"no\"",
            "\"yes\" means an UNGOVERNED position with no curator feed is treated as L2 \
             (no increases; exits still run). A GOVERNED feed that has never been polled \
             is always L2, even when this is \"no\" — silence from a curator that owes \
             data is not inert.",
            base(render_bool(*require_market_data)),
        ),
    ]);

    // ── circuit breaker ─────────────────────────────────────────────────
    //
    // Optional as a whole, so it gets a presence question. The five parameters are
    // always asked, so turning the breaker on later does not invent numbers.
    let defaults = CircuitBreaker::default();
    let CircuitBreaker {
        bleed_threshold,
        window_cooldown_multiple,
        max_bleeding_actions,
        max_window_loss_bps_of_nav,
        retrip_escalation_window_s,
    } = circuit_breaker.as_ref().unwrap_or(&defaults);
    let (b_thresh, b_window, b_actions, b_loss, b_retrip) = (
        bleed_threshold.to_string(),
        window_cooldown_multiple.to_string(),
        max_bleeding_actions.to_string(),
        max_window_loss_bps_of_nav.to_string(),
        retrip_escalation_window_s.to_string(),
    );
    f.extend([
        InterviewField::new(
            "global.circuit_breaker.enabled",
            "Should a loss circuit breaker watch the portfolio?",
            "\"yes\" or \"no\"",
            "It counts actions that lose close to what the chain would have allowed, and \
             trips when too many land in one window. Tripped means increases and outbound \
             swaps are denied while exits into your accounting currency stay open — \
             derisking never locks itself out. No disables only this agent-policy breaker; \
             guardian watchdog and on-chain protections remain independent.",
            base(render_bool(circuit_breaker_enabled.unwrap_or(true))),
        ),
        InterviewField::new(
            "global.circuit_breaker.bleed_threshold",
            "At what fraction of an action's ALLOWED maximum loss does it count as \
             \"bleeding\"?",
            "a number between 0 and 1, e.g. \"0.5\"",
            "0.5 means an action that lost half of what the chain would have permitted is \
             a strike. Lower is more sensitive. Profitable actions are always 0.",
            base(b_thresh),
        ),
        InterviewField::new(
            "global.circuit_breaker.window_cooldown_multiple",
            "How long is the detection window, in multiples of the module's instruction \
             cooldown?",
            "a whole number, e.g. \"10\"",
            "The window strikes and cumulative loss are counted over. Expressed in \
             cooldowns rather than seconds so it scales with how fast the module lets you \
             act.",
            base(b_window),
        ),
        InterviewField::new(
            "global.circuit_breaker.max_bleeding_actions",
            "How many bleeding actions within that window should TRIP the breaker?",
            "a whole number, e.g. \"3\"",
            "The strikes trigger. Set it to the number of bad outcomes in a row that would \
             make you want to stop and look.",
            base(b_actions),
        ),
        InterviewField::new(
            "global.circuit_breaker.max_window_loss_bps_of_nav",
            "How much TOTAL realized loss within the window should trip it, in basis \
             points of NAV?",
            "a whole number of bps, e.g. \"50\"",
            "The cumulative trigger — it catches many small cuts that each stay under the \
             per-action radar.",
            base(b_loss),
        ),
        InterviewField::new(
            "global.circuit_breaker.retrip_escalation_window_s",
            "If it trips again within how many seconds should automatic reset be disabled?",
            "a whole number of seconds, at least 5, e.g. \"86400\"",
            "A re-trip soon after the last one stops resetting itself and waits for you. \
             Twice in a day is a different fact from twice in a quarter.",
            base(b_retrip),
        )
        .with_minimum(crate::policy::bleed::RETRIP_ESCALATION_MIN_S),
    ]);

    // ── subscription renewal ────────────────────────────────────────────
    //
    // Opt-in consent, pre-decided: "none" on adoption, the active value on
    // revision, so silence means "no change". Changing it is still an explicit
    // answer, and the owner signs the document that carries it.
    let mut renew = InterviewField::new(
        "global.auto_renew",
        "Should the agent renew your subscription automatically, one period at a time?",
        "\"none\", or a plan and the most one period may cost, e.g. \"pro up to 20.00\" (USDC)",
        "When a period ends, the agent renews exactly one period from your Safe, with no new \
         signature from you, but only for this plan and only up to this price. If the plan \
         changes or the price is higher, it stops and asks you.",
        base(crate::policy::global::render_auto_renew(auto_renew)),
    );
    renew.owner_value = Some(renew.baseline.clone().unwrap_or_else(|| NONE.into()));
    f.push(renew);

    f
}

/// Every question about one safe's chain overlay.
///
/// Overlays make a per-chain risk statement without per-chain denominators (e.g.
/// "Base may not open debt even though the portfolio allows it"). Skipping a field
/// is an explicit `none`, so an overlay is never absent by accident.
fn overlay_fields(
    safe: &str,
    o: &ChainOverlay,
    base: &dyn Fn(String) -> Option<String>,
) -> Vec<InterviewField> {
    let ChainOverlay {
        max_nav_allocation_pct,
        max_actions_per_hour,
        max_actions_per_day,
        allow_debt_positions,
        denied_position_ids,
        max_position_concentration_pct,
        max_protocol_concentration_pct,
    } = o;
    let q = |suffix: &str,
             question: String,
             accepts: &str,
             rationale: String,
             baseline: Option<String>| {
        InterviewField::new(
            &format!("chains.{safe}.{suffix}"),
            &question,
            accepts,
            &rationale,
            baseline,
        )
    };
    vec![
        q(
            "max_nav_allocation_pct",
            format!("At most what share of GLOBAL NAV may sit on {safe}?"),
            "a whole percent, or \"none\"",
            format!(
                "The honest per-chain risk statement: chain and bridge risk, said out loud \
                 instead of leaking out of concentration maths. \"how much am I willing to \
                 have on {safe} at all\"."
            ),
            base(render_pct(*max_nav_allocation_pct)),
        ),
        q(
            "max_actions_per_hour",
            format!("At most how many actions per hour on {safe}?"),
            "a whole number, or \"none\"",
            "Cadence, per chain. Also the gas-runaway guard for that chain.".to_string(),
            base(
                max_actions_per_hour
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| NONE.into()),
            ),
        ),
        q(
            "max_actions_per_day",
            format!("At most how many actions per day on {safe}?"),
            "a whole number, or \"none\"",
            "The daily ceiling for that chain.".to_string(),
            base(
                max_actions_per_day
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| NONE.into()),
            ),
        ),
        q(
            "allow_debt_positions",
            format!("May the agent open or increase DEBT positions on {safe}?"),
            "\"yes\", \"no\", or \"none\" to inherit the global answer",
            format!(
                "This is the field that lets you allow borrowing portfolio-wide while \
                 keeping {safe} debt-free — or the reverse. \"none\" means whatever \
                 `global.scope.allow_debt_positions` says."
            ),
            base(
                // No `!` here either: the per-chain field is named for the same
                // direction as the global one.
                allow_debt_positions
                    .map(render_bool)
                    .unwrap_or_else(|| NONE.into()),
            ),
        ),
        q(
            "denied_position_ids",
            format!("Any positions on {safe} the agent must never touch?"),
            "\"none\", or a comma-separated list of position ids",
            "Adds to the global denylist for this chain only.".to_string(),
            base(
                denied_position_ids
                    .as_deref()
                    .map(render_list)
                    .unwrap_or_else(|| NONE.into()),
            ),
        ),
        q(
            "max_position_concentration_pct",
            format!("A TIGHTER single-position limit for {safe} than the global one?"),
            "a whole percent, or \"none\" to use the global limit",
            "Still measured against GLOBAL NAV — an overlay tightens, it never changes the \
             denominator. That is the whole reason overlays are safe."
                .to_string(),
            base(render_pct(*max_position_concentration_pct)),
        ),
        q(
            "max_protocol_concentration_pct",
            format!("A TIGHTER per-protocol limit for {safe} than the global one?"),
            "a whole percent, or \"none\" to use the global limit",
            "Same rule: tightens only, same global denominator.".to_string(),
            base(render_pct(*max_protocol_concentration_pct)),
        ),
    ]
}

/// The interview, in whichever mode the state puts it in.
pub fn interview(baseline: Baseline<'_>, safes: &[String]) -> InterviewDraft {
    // Adoption's renderer discards its argument, so no value from the enumeration
    // body can reach a question: `|_| None` has no branch that returns a value.
    let show: &dyn Fn(String) -> Option<String> = match baseline {
        Baseline::Adoption => &|_| None,
        Baseline::Revision(_) => &Some,
    };
    let enumeration = field_enumeration_body();
    let (body, overlays) = match &baseline {
        Baseline::Adoption => (&enumeration, None),
        Baseline::Revision(m) => (&m.global, Some(&m.chains)),
    };

    let mut fields = body_fields(body, show);
    let empty = ChainOverlay::default();
    for safe in safes {
        let o = overlays.and_then(|m| m.get(safe)).unwrap_or(&empty);
        fields.extend(overlay_fields(safe, o, show));
    }
    InterviewDraft { fields }
}

/// New authoring uses chain keys once per chain, while retaining every Safe
/// in the signed scope. Unresolved prior entries remain in the old document
/// and are not copied into an answer for a different namespace.
pub fn interview_scoped(
    baseline: Baseline<'_>,
    scope: &super::overlay_scope::OverlayScope,
    unresolved: bool,
) -> InterviewDraft {
    let mut draft = interview(baseline, &scope.chains());
    if unresolved {
        for field in &mut draft.fields {
            if field.field.starts_with("chains.") {
                field.baseline = None;
                field.owner_value = None;
            }
        }
    }
    draft
}

// ─────────────────────────── answers → document ───────────────────────────

fn get(values: &BTreeMap<String, String>, k: &str) -> crate::error::Result<String> {
    values.get(k).cloned().ok_or_else(|| {
        crate::error::Error::InvalidParams(format!(
            "missing owner value for `{k}` — every interview field must be an explicit \
             decision before a G1 document can be built. \"{NONE}\" is a valid answer where \
             the field is optional; leaving it out is not."
        ))
    })
}

fn opt_str(values: &BTreeMap<String, String>, k: &str) -> Option<String> {
    values
        .get(k)
        .filter(|v| !is_none_answer(v))
        .map(|v| v.trim().to_string())
}

fn opt_pct(values: &BTreeMap<String, String>, k: &str) -> crate::error::Result<Option<u8>> {
    match opt_str(values, k) {
        None => Ok(None),
        Some(v) => v.parse::<u8>().map(Some).map_err(|_| {
            crate::error::Error::InvalidParams(format!(
                "`{k}` = `{v}` is not a whole percent (0-100), and is not \"{NONE}\""
            ))
        }),
    }
}

fn opt_num<T: std::str::FromStr>(
    values: &BTreeMap<String, String>,
    k: &str,
) -> crate::error::Result<Option<T>> {
    match opt_str(values, k) {
        None => Ok(None),
        Some(v) => v.parse::<T>().map(Some).map_err(|_| {
            crate::error::Error::InvalidParams(format!("`{k}` = `{v}` is not a number"))
        }),
    }
}

fn req_num<T: std::str::FromStr>(
    values: &BTreeMap<String, String>,
    k: &str,
) -> crate::error::Result<T> {
    let raw = get(values, k)?;
    raw.trim()
        .parse::<T>()
        .map_err(|_| crate::error::Error::InvalidParams(format!("`{k}` = `{raw}` is not a number")))
}

/// "yes"/"no" and nothing else: a typo must not silently become the permissive
/// answer.
fn yes_no(values: &BTreeMap<String, String>, k: &str) -> crate::error::Result<bool> {
    let raw = get(values, k)?;
    match raw.trim().to_ascii_lowercase().as_str() {
        "yes" | "true" => Ok(true),
        "no" | "false" => Ok(false),
        other => Err(crate::error::Error::InvalidParams(format!(
            "`{k}` = `{other}` is not a yes/no answer — say \"yes\" or \"no\" so nobody has \
             to guess which way an unrecognised value should fall"
        ))),
    }
}

fn opt_yes_no(values: &BTreeMap<String, String>, k: &str) -> crate::error::Result<Option<bool>> {
    match opt_str(values, k) {
        None => Ok(None),
        Some(_) => yes_no(values, k).map(Some),
    }
}

fn list(values: &BTreeMap<String, String>, k: &str) -> Vec<String> {
    opt_str(values, k)
        .map(|v| {
            v.split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn token_map(
    values: &BTreeMap<String, String>,
    k: &str,
) -> crate::error::Result<BTreeMap<String, String>> {
    let Some(raw) = opt_str(values, k) else {
        return Ok(BTreeMap::new());
    };
    let mut out = BTreeMap::new();
    for entry in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let (token, amount) = entry.split_once('=').ok_or_else(|| {
            crate::error::Error::InvalidParams(format!(
                "`{k}` entry `{entry}` is not `TOKEN=amount` (or answer \"{NONE}\")"
            ))
        })?;
        out.insert(token.trim().to_string(), amount.trim().to_string());
    }
    Ok(out)
}

fn review_from(values: &BTreeMap<String, String>) -> crate::error::Result<Review> {
    let mode_raw = get(values, "global.review.mode")?;
    let mode = match mode_raw.trim() {
        "veto_window" => ReviewMode::VetoWindow,
        "explicit_approval" => ReviewMode::ExplicitApproval,
        // Chosen by name only. The other review fields have no meaning here and are
        // not written; the document says plainly that nothing waits for a person.
        NO_REVIEW => {
            // A value given for a review setting would read as if something
            // still waited; refuse it rather than drop it.
            for k in [
                "global.review.above_per_tx",
                "global.review.above_daily",
                "global.review.window_s",
                "global.review.quiet_hours",
                "global.review.expiry_multiplier",
            ] {
                if let Some(v) = opt_str(values, k) {
                    return Err(crate::error::Error::InvalidParams(format!(
                        "`{k}` = `{v}`, but the review mode is \"no_review\", so nothing ever \
                         waits for your review. Answer \"{NONE}\", or choose \"veto_window\" or \
                         \"explicit_approval\"."
                    )));
                }
            }
            return Ok(Review {
                mode: ReviewMode::None,
                above_per_tx: String::new(),
                above_daily: String::new(),
                window_s: Review::default_window_s(),
                quiet_hours: None,
                expiry_multiplier: Review::default_expiry_multiplier(),
            });
        }
        other => {
            return Err(crate::error::Error::InvalidParams(format!(
                "`global.review.mode` = `{other}` is not a review mode: use \"veto_window\", \
                 \"explicit_approval\" or, only when the owner chooses it by name, \
                 \"no_review\". \"none\" and a blank answer never mean no review — the \
                 safes it governs can run in different operating modes, and can change mode \
                 after you sign, so dropping the human checkpoint must be a decision, not a \
                 default."
            )));
        }
    };
    Ok(Review {
        mode,
        above_per_tx: get(values, "global.review.above_per_tx")?,
        above_daily: get(values, "global.review.above_daily")?,
        window_s: req_num(values, "global.review.window_s")?,
        quiet_hours: opt_str(values, "global.review.quiet_hours"),
        expiry_multiplier: req_num(values, "global.review.expiry_multiplier")?,
    })
}

fn breaker_from(values: &BTreeMap<String, String>) -> crate::error::Result<Option<CircuitBreaker>> {
    Ok(Some(CircuitBreaker {
        bleed_threshold: req_num(values, "global.circuit_breaker.bleed_threshold")?,
        window_cooldown_multiple: req_num(
            values,
            "global.circuit_breaker.window_cooldown_multiple",
        )?,
        max_bleeding_actions: req_num(values, "global.circuit_breaker.max_bleeding_actions")?,
        max_window_loss_bps_of_nav: req_num(
            values,
            "global.circuit_breaker.max_window_loss_bps_of_nav",
        )?,
        retrip_escalation_window_s: req_num(
            values,
            "global.circuit_breaker.retrip_escalation_window_s",
        )?,
    }))
}

fn overlay_from(
    values: &BTreeMap<String, String>,
    safe: &str,
) -> crate::error::Result<Option<ChainOverlay>> {
    let k = |s: &str| format!("chains.{safe}.{s}");
    let o = ChainOverlay {
        max_nav_allocation_pct: opt_pct(values, &k("max_nav_allocation_pct"))?,
        max_actions_per_hour: opt_num(values, &k("max_actions_per_hour"))?,
        max_actions_per_day: opt_num(values, &k("max_actions_per_day"))?,
        // Asked as "MAY the agent open debt" and stored as may.
        allow_debt_positions: opt_yes_no(values, &k("allow_debt_positions"))?,
        denied_position_ids: {
            let l = list(values, &k("denied_position_ids"));
            if l.is_empty() { None } else { Some(l) }
        },
        max_position_concentration_pct: opt_pct(values, &k("max_position_concentration_pct"))?,
        max_protocol_concentration_pct: opt_pct(values, &k("max_protocol_concentration_pct"))?,
    };
    Ok((o != ChainOverlay::default()).then_some(o))
}

/// The answer set that re-proposes the active document with newly configured
/// Safes added. A field with a baseline keeps it verbatim; a field with none (the
/// new chain's overlay questions) is answered "none", which adds no tightening.
/// Built from the revision interview, so the completeness guarantee still decides
/// what is asked.
pub fn coverage_answers(draft: &InterviewDraft) -> BTreeMap<String, String> {
    draft
        .fields
        .iter()
        .map(|f| {
            (
                f.field.clone(),
                f.baseline.clone().unwrap_or_else(|| NONE.to_string()),
            )
        })
        .collect()
}

/// How the document these answers build would differ from the active one, without
/// proposing anything. The same one builder as a proposal uses, so a preview can never
/// be built another way than the document that is then signed.
pub fn revision_preview(
    active: &GlobalMandate,
    safes: &[String],
    scope: super::overlay_scope::OverlayScope,
    values: &BTreeMap<String, String>,
) -> crate::error::Result<crate::policy::mandate::MandateDiff> {
    let chains = scope.chains();
    let doc =
        global_from_scoped_answers(safes, &chains, Some(scope), values, active.mandate.version)?;
    Ok(crate::policy::global::diff_global(Some(active), &doc))
}

/// Build the G1 document from decided answers.
///
/// The one builder: both modes end here, and `validate_global` gets the last word.
pub fn global_from_answers(
    safes: &[String],
    values: &BTreeMap<String, String>,
    version_floor: u64,
) -> crate::error::Result<GlobalMandate> {
    global_from_scoped_answers(safes, safes, None, values, version_floor)
}

pub fn global_from_scoped_answers(
    safes: &[String],
    chains_to_answer: &[String],
    scope: Option<super::overlay_scope::OverlayScope>,
    values: &BTreeMap<String, String>,
    version_floor: u64,
) -> crate::error::Result<GlobalMandate> {
    if let Some(scope) = &scope
        && chains_to_answer != scope.chains()
    {
        return Err(crate::error::Error::InvalidParams(
            "overlay questions do not match the signed canonical chain scope".into(),
        ));
    }
    let mut chains = BTreeMap::new();
    for safe in chains_to_answer {
        if let Some(o) = overlay_from(values, safe)? {
            chains.insert(safe.clone(), o);
        }
    }
    let m = GlobalMandate {
        overlay_scope: scope,
        mandate: crate::policy::global::GlobalHeader {
            schema: crate::policy::global::SchemaTag::G1,
            version: version_floor + 1,
            safes: safes.to_vec(),
            activated_at: None,
            caps_unvalidated: None,
            // A proposal is unsigned by construction; provenance is stamped by the
            // owner endpoint after the signature verifies.
            activated_by: None,
            activation_keccak: None,
        },
        global: GlobalBody {
            circuit_breaker_enabled: Some(yes_no(values, "global.circuit_breaker.enabled")?),
            caps: GlobalCaps {
                per_tx: get(values, "global.caps.per_tx")?,
                per_token: token_map(values, "global.caps.per_token")?,
                per_target: token_map(values, "global.caps.per_target")?,
                per_target_daily: token_map(values, "global.caps.per_target_daily")?,
                daily_deployment: get(values, "global.caps.daily_deployment")?,
                max_position_concentration_pct: opt_pct(
                    values,
                    "global.caps.max_position_concentration_pct",
                )?,
                max_protocol_concentration_pct: opt_pct(
                    values,
                    "global.caps.max_protocol_concentration_pct",
                )?,
                max_group_leverage: opt_str(values, "global.caps.max_group_leverage"),
                max_perp_leverage: opt_perp_cap(values, "global.caps.max_perp_leverage"),
                exit_capacity_pct: req_num(values, "global.caps.exit_capacity_pct")?,
            },
            cadence: crate::policy::mandate::Cadence {
                max_actions_per_hour: req_num(values, "global.cadence.max_actions_per_hour")?,
                max_actions_per_day: req_num(values, "global.cadence.max_actions_per_day")?,
            },
            review: Some(review_from(values)?),
            scope: Scope {
                // Asked as "MAY the agent", stored as MAY.
                allow_debt_positions: yes_no(values, "global.scope.allow_debt_positions")?,
                denied_position_ids: list(values, "global.scope.denied_position_ids"),
            },
            staleness: Staleness {
                l1_after_s: req_num(values, "global.staleness.l1_after_s")?,
                l2_after_s: req_num(values, "global.staleness.l2_after_s")?,
                l2_policy: {
                    let raw = get(values, "global.staleness.l2_policy")?;
                    L2Policy::from_wire(&raw).ok_or_else(|| {
                        crate::error::Error::InvalidParams(format!(
                            "`global.staleness.l2_policy` = `{raw}` — use \"hold\" or \
                             \"exit_only\""
                        ))
                    })?
                },
                require_market_data: yes_no(values, "global.staleness.require_market_data")?,
            },
            circuit_breaker: breaker_from(values)?,
            auto_renew: crate::policy::global::parse_auto_renew_answer(
                values
                    .get("global.auto_renew")
                    .map(String::as_str)
                    .unwrap_or(NONE),
            )
            .map_err(|e| crate::error::Error::InvalidParams(format!("global.auto_renew {e}")))?,
        },
        chains,
    };
    crate::policy::global::validate_global(&m)?;
    // New or changed rules only; signed rules keep loading.
    crate::policy::mandate::refuse_unworkable(
        m.global.review.as_ref(),
        m.global.circuit_breaker.as_ref(),
    )?;
    if m.overlay_scope.is_some() {
        super::overlay_scope::validate_document(&m).map_err(crate::error::Error::InvalidParams)?;
    }
    Ok(m)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The consent field is pre-decided ("none" on adoption, the active value on
    /// revision), so no caller is asked one more question.
    #[test]
    fn the_renewal_consent_is_pre_decided_in_both_modes() {
        let safes = vec!["a".to_string()];
        let draft = interview(Baseline::Adoption, &safes);
        let f = draft
            .fields
            .iter()
            .find(|f| f.field == "global.auto_renew")
            .unwrap();
        assert_eq!(f.owner_value.as_deref(), Some("none"));
        assert!(!draft.undecided().contains(&"global.auto_renew"));

        let profile = crate::policy::profile::Profile {
            intent: crate::policy::profile::Intent::Yield,
            assets: vec![],
            intended_deposit: "1000".into(),
            risk: crate::policy::profile::RiskTier::Balanced,
            allow_debt: Some(false),
            no_review: false,
        };
        let mut active = crate::policy::profile::derive(&profile, safes.clone(), 1).unwrap();
        active.global.auto_renew = Some(crate::policy::global::AutoRenew {
            tier: "pro".into(),
            max_price_per_period: "20.00".into(),
        });
        let draft = interview(Baseline::Revision(&active), &safes);
        let f = draft
            .fields
            .iter()
            .find(|f| f.field == "global.auto_renew")
            .unwrap();
        assert_eq!(f.owner_value.as_deref(), Some("pro up to 20.00"));
    }
    use crate::policy::global::{GlobalHeader, SchemaTag};

    fn safes() -> Vec<String> {
        vec!["base_safe".to_string(), "mainnet_safe".to_string()]
    }

    /// The coverage revision keeps every signed value and adds the new Safe with no
    /// tightening.
    #[test]
    fn coverage_answers_keep_every_value_and_add_the_new_safe() {
        let one = vec!["base-safe".to_string()];
        let profile = crate::policy::profile::Profile {
            intent: crate::policy::profile::Intent::Yield,
            assets: vec![],
            intended_deposit: "1000".into(),
            risk: crate::policy::profile::RiskTier::Balanced,
            allow_debt: Some(false),
            no_review: false,
        };
        let active = crate::policy::profile::derive(&profile, one, 3).unwrap();
        let two = vec!["base-safe".to_string(), "hyperevm-safe".to_string()];
        let draft = interview(Baseline::Revision(&active), &two);
        let answers = coverage_answers(&draft);
        let revised = global_from_answers(&two, &answers, active.mandate.version).unwrap();
        assert_eq!(
            revised.global, active.global,
            "every portfolio-wide value is carried"
        );
        assert_eq!(revised.mandate.safes, two);
        let diff = crate::policy::global::diff_global(Some(&active), &revised);
        let fields: Vec<&str> = diff.changes.iter().map(|c| c.field.as_str()).collect();
        assert_eq!(fields, vec!["mandate.safes"], "{:?}", diff.changes);
    }

    /// A hand-placed mandate, as the round-trip target.
    ///
    /// Concentration 40, protocol 50, leverage 2.00, debt allowed globally but denied
    /// on Base, review at 153.28…, staleness 900/3600 exit-only with market data
    /// required. The interview must be able to express it from answers alone.
    const MINI_MANDATE: &str = r#"
[mandate]
schema = "g1"
version = 3
safes = ["base_safe", "mainnet_safe"]

[global]
circuit_breaker_enabled = false

[global.circuit_breaker]
bleed_threshold = 0.5
window_cooldown_multiple = 10
max_bleeding_actions = 3
max_window_loss_bps_of_nav = 50
retrip_escalation_window_s = 86400

[global.cadence]
max_actions_per_hour = 4
max_actions_per_day = 20

[global.caps]
per_tx = "500"
daily_deployment = "2000"
max_position_concentration_pct = 40
max_protocol_concentration_pct = 50
max_group_leverage = "2.00"
exit_capacity_pct = 25

[global.review]
mode = "explicit_approval"
above_per_tx = "153.28"
above_daily = "613.12"
window_s = 14400
expiry_multiplier = 3

[global.scope]
allow_debt_positions = true
denied_position_ids = []

[global.staleness]
l1_after_s = 900
l2_after_s = 3600
l2_policy = "exit_only"
require_market_data = true

[chains.base_safe]
allow_debt_positions = false
"#;

    fn mini() -> GlobalMandate {
        crate::policy::global::parse_global(MINI_MANDATE).expect("fixture parses")
    }

    /// The re-trip escalation window carries its minimum (5 seconds) for the owner
    /// page and chat to read; no other field invents one.
    #[test]
    fn the_retrip_window_carries_its_minimum() {
        let draft = interview(Baseline::Adoption, &safes());
        for f in &draft.fields {
            let want = (f.field == "global.circuit_breaker.retrip_escalation_window_s")
                .then_some(crate::policy::bleed::RETRIP_ESCALATION_MIN_S);
            assert_eq!(f.minimum, want, "`{}`", f.field);
        }
        assert_eq!(crate::policy::bleed::RETRIP_ESCALATION_MIN_S, 5);
    }

    /// Exactly the pairs activation refuses carry `must_be_below`, and each names a
    /// field the same interview asks.
    #[test]
    fn the_pairs_activation_checks_carry_must_be_below() {
        let draft = interview(Baseline::Adoption, &safes());
        let pairs = [
            ("global.review.above_per_tx", "global.caps.per_tx"),
            ("global.review.above_daily", "global.caps.daily_deployment"),
            ("global.staleness.l1_after_s", "global.staleness.l2_after_s"),
        ];
        for f in &draft.fields {
            let want = pairs.iter().find(|(a, _)| *a == f.field).map(|(_, b)| *b);
            assert_eq!(f.must_be_below, want, "`{}`", f.field);
        }
        for (a, b) in pairs {
            for k in [a, b] {
                assert!(draft.fields.iter().any(|f| f.field == k), "`{k}` is asked");
            }
        }
    }

    /// Adoption: every question, no baselines, nothing acceptable into existence.
    #[test]
    fn adoption_shows_questions_and_never_a_baseline() {
        let draft = interview(Baseline::Adoption, &safes());
        assert!(!draft.fields.is_empty());
        for f in &draft.fields {
            assert!(
                f.baseline.is_none(),
                "`{}` carries a baseline with nothing in force to baseline from",
                f.field
            );
            assert!(!f.question.is_empty(), "`{}` has no question", f.field);
            assert!(
                !f.accepts.is_empty(),
                "`{}` says nothing about answers",
                f.field
            );
            assert!(!f.rationale.is_empty(), "`{}` has no rationale", f.field);
            // The renewal consent is the one pre-decided field ("none" on adoption),
            // so it is decided without a baseline.
            if f.field != "global.auto_renew" {
                assert!(!f.is_decided(), "`{}`", f.field);
            }
        }
        // Structurally unable to pass through: there is nothing to accept.
        let mut probe = draft.clone();
        for f in probe.fields.iter_mut() {
            assert!(
                !f.accept_baseline(),
                "`{}` accepted a nonexistent baseline",
                f.field
            );
        }
        // Every field but the pre-decided renewal consent.
        assert_eq!(probe.undecided().len(), draft.fields.len() - 1);
    }

    /// Revision: the same questions, baselined with the active document's values
    /// verbatim. An absent perp cap baselines as "no cap", never as the "none"
    /// answer that disallows perps; both answers round-trip verbatim.
    #[test]
    fn perp_cap_baseline_and_answers_keep_no_cap_and_none_apart() {
        let m = mini();
        let draft = interview(Baseline::Revision(&m), &safes());
        let f = draft
            .fields
            .iter()
            .find(|f| f.field == "global.caps.max_perp_leverage")
            .unwrap();
        assert_eq!(f.baseline.as_deref(), Some(NO_PERP_CAP));
        assert!(
            f.rationale.contains("reduce-only orders")
                && f.rationale.contains("separate from the lending limit"),
            "{}",
            f.rationale
        );
        let mut values = BTreeMap::new();
        values.insert(
            "global.caps.max_perp_leverage".to_string(),
            "no cap".to_string(),
        );
        assert_eq!(opt_perp_cap(&values, "global.caps.max_perp_leverage"), None);
        values.insert("global.caps.max_perp_leverage".into(), "No Perps".into());
        assert_eq!(
            opt_perp_cap(&values, "global.caps.max_perp_leverage").as_deref(),
            Some("no perps")
        );
        values.insert("global.caps.max_perp_leverage".into(), " 3.00 ".into());
        assert_eq!(
            opt_perp_cap(&values, "global.caps.max_perp_leverage").as_deref(),
            Some("3.00")
        );
        assert_eq!(render_perp_cap(&Some("no perps".into())), "no perps");
    }

    #[test]
    fn revision_baselines_the_active_document_verbatim() {
        let m = mini();
        let draft = interview(Baseline::Revision(&m), &safes());
        let by = |k: &str| {
            draft
                .fields
                .iter()
                .find(|f| f.field == k)
                .unwrap_or_else(|| panic!("no field {k}"))
        };
        assert_eq!(by("global.caps.per_tx").baseline.as_deref(), Some("500"));
        assert_eq!(
            by("global.caps.max_position_concentration_pct")
                .baseline
                .as_deref(),
            Some("40")
        );
        assert_eq!(
            by("global.caps.max_group_leverage").baseline.as_deref(),
            Some("2.00"),
            "verbatim — not normalised, not re-rendered"
        );
        assert_eq!(
            by("global.review.above_per_tx").baseline.as_deref(),
            Some("153.28"),
            "the exact string in force, decimals and all"
        );
        assert_eq!(
            by("global.staleness.l2_policy").baseline.as_deref(),
            Some("exit_only")
        );
        // The overlay in force shows up on the safe that carries it, and the
        // one without an overlay shows the inherit answer rather than a value.
        assert_eq!(
            by("chains.base_safe.allow_debt_positions")
                .baseline
                .as_deref(),
            Some("no"),
            "Base denies debt, so the answer to \"may the agent open debt\" is no"
        );
        assert_eq!(
            by("chains.mainnet_safe.allow_debt_positions")
                .baseline
                .as_deref(),
            Some(NONE),
            "mainnet has no overlay — it inherits, and says so"
        );
        // Every field is baselined in this mode. A `None` here would be a
        // field the destructure reached but did not render.
        for f in &draft.fields {
            assert!(
                f.baseline.is_some(),
                "`{}` has no baseline in revision mode",
                f.field
            );
        }
    }

    /// The round trip: answers alone reproduce the mandate in force.
    #[test]
    fn the_interview_can_express_the_live_hand_placed_mandate() {
        let target = mini();

        // Take the interview in revision mode against the target and accept every
        // baseline ("keep what I have"). If the questions cannot carry the document,
        // this is where it shows.
        let mut draft = interview(Baseline::Revision(&target), &safes());
        for f in draft.fields.iter_mut() {
            assert!(
                f.accept_baseline(),
                "`{}` had no baseline to accept",
                f.field
            );
        }
        let values = draft.into_values().expect("all decided");
        let rebuilt = global_from_answers(&safes(), &values, target.mandate.version - 1)
            .expect("answers build a valid document");

        assert_eq!(
            rebuilt.global, target.global,
            "the interview must reproduce the governing body EXACTLY — any drift here is a \
             field the questions cannot express"
        );
        assert_eq!(
            rebuilt.chains, target.chains,
            "including the Base deny-debt overlay, which is the live need"
        );
        assert_eq!(rebuilt.mandate.version, target.mandate.version);
        crate::policy::global::validate_global(&rebuilt).expect("valid");
    }

    /// The same policy, expressed from scratch: no document to baseline from, just
    /// answers.
    #[test]
    fn a_new_user_can_reach_the_same_policy_from_answers_alone() {
        let answers: BTreeMap<String, String> = [
            ("global.caps.per_tx", "500"),
            ("global.caps.per_token", "none"),
            ("global.caps.per_target", "none"),
            ("global.caps.per_target_daily", "none"),
            ("global.caps.daily_deployment", "2000"),
            ("global.caps.max_position_concentration_pct", "40"),
            ("global.caps.max_protocol_concentration_pct", "50"),
            ("global.caps.max_group_leverage", "2.00"),
            ("global.caps.max_perp_leverage", "no cap"),
            ("global.caps.exit_capacity_pct", "25"),
            ("global.cadence.max_actions_per_hour", "4"),
            ("global.cadence.max_actions_per_day", "20"),
            ("global.review.mode", "explicit_approval"),
            ("global.review.above_per_tx", "153.28"),
            ("global.review.above_daily", "613.12"),
            ("global.review.window_s", "14400"),
            ("global.review.quiet_hours", "none"),
            ("global.review.expiry_multiplier", "3"),
            ("global.scope.allow_debt_positions", "yes"),
            ("global.scope.denied_position_ids", "none"),
            ("global.staleness.l1_after_s", "900"),
            ("global.staleness.l2_after_s", "3600"),
            ("global.staleness.l2_policy", "exit_only"),
            ("global.staleness.require_market_data", "yes"),
            ("global.circuit_breaker.enabled", "no"),
            ("global.circuit_breaker.bleed_threshold", "0.5"),
            ("global.circuit_breaker.window_cooldown_multiple", "10"),
            ("global.circuit_breaker.max_bleeding_actions", "3"),
            ("global.circuit_breaker.max_window_loss_bps_of_nav", "50"),
            ("global.circuit_breaker.retrip_escalation_window_s", "86400"),
            ("global.auto_renew", "none"),
            ("chains.base_safe.max_nav_allocation_pct", "none"),
            ("chains.base_safe.max_actions_per_hour", "none"),
            ("chains.base_safe.max_actions_per_day", "none"),
            ("chains.base_safe.allow_debt_positions", "no"),
            ("chains.base_safe.denied_position_ids", "none"),
            ("chains.base_safe.max_position_concentration_pct", "none"),
            ("chains.base_safe.max_protocol_concentration_pct", "none"),
            ("chains.mainnet_safe.max_nav_allocation_pct", "none"),
            ("chains.mainnet_safe.max_actions_per_hour", "none"),
            ("chains.mainnet_safe.max_actions_per_day", "none"),
            ("chains.mainnet_safe.allow_debt_positions", "none"),
            ("chains.mainnet_safe.denied_position_ids", "none"),
            ("chains.mainnet_safe.max_position_concentration_pct", "none"),
            ("chains.mainnet_safe.max_protocol_concentration_pct", "none"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();

        // The answer set and the question set must correspond exactly.
        let asked: std::collections::BTreeSet<String> = interview(Baseline::Adoption, &safes())
            .fields
            .iter()
            .map(|f| f.field.clone())
            .collect();
        let answered: std::collections::BTreeSet<String> = answers.keys().cloned().collect();
        assert_eq!(
            asked, answered,
            "the interview asks exactly what this fixture answers — a difference is either a \
             question with no answer or an answer with no question"
        );

        let built = global_from_answers(&safes(), &answers, 2).expect("builds");
        assert_eq!(
            built.global,
            mini().global,
            "a new user answering from scratch reaches the same governing body as the \
             hand-placed file"
        );
        assert_eq!(built.chains, mini().chains);
    }

    /// Live copy must not contrast HOLD vs EXIT-ONLY as if they differed on exits.
    /// The question may keep both labels; it must not teach a false split.
    #[test]
    fn l2_policy_question_does_not_imply_hold_blocks_exits() {
        let draft = interview(Baseline::Adoption, &safes());
        let f = draft
            .fields
            .iter()
            .find(|f| f.field == "global.staleness.l2_policy")
            .expect("l2_policy is asked");
        let blob = format!("{} {} {}", f.question, f.accepts, f.rationale).to_lowercase();
        assert!(
            blob.contains("same") && blob.contains("invariant 2"),
            "must say the values share an L2 effect: {blob}"
        );
        assert!(
            !f.question.to_lowercase().contains("exit-only"),
            "question must not contrast HOLD vs EXIT-ONLY as the L2 choice: {}",
            f.question
        );
        let req = draft
            .fields
            .iter()
            .find(|f| f.field == "global.staleness.require_market_data")
            .expect("require_market_data is asked");
        assert!(
            req.rationale.to_lowercase().contains("governed"),
            "must distinguish governed never-polled from ungoverned: {}",
            req.rationale
        );
    }

    /// Runtime spec coverage, over both modes: every field the schema has is a field
    /// the interview asks, as a real, answerable question rather than a name with no
    /// prose.
    #[test]
    fn every_schema_field_is_asked_in_both_modes() {
        let m = mini();
        for (mode, draft) in [
            ("adoption", interview(Baseline::Adoption, &safes())),
            ("revision", interview(Baseline::Revision(&m), &safes())),
        ] {
            let ids: Vec<&str> = draft.fields.iter().map(|f| f.field.as_str()).collect();
            for required in [
                "global.caps.per_tx",
                "global.caps.per_token",
                "global.caps.daily_deployment",
                "global.caps.max_position_concentration_pct",
                "global.caps.max_protocol_concentration_pct",
                "global.caps.max_group_leverage",
                "global.caps.exit_capacity_pct",
                "global.review.mode",
                "global.review.above_per_tx",
                "global.review.above_daily",
                "global.review.window_s",
                "global.review.quiet_hours",
                "global.review.expiry_multiplier",
                "global.scope.allow_debt_positions",
                "global.scope.denied_position_ids",
                "global.staleness.l1_after_s",
                "global.staleness.l2_after_s",
                "global.staleness.l2_policy",
                "global.staleness.require_market_data",
                "global.circuit_breaker.enabled",
                "global.circuit_breaker.bleed_threshold",
                "global.circuit_breaker.window_cooldown_multiple",
                "global.circuit_breaker.max_bleeding_actions",
                "global.circuit_breaker.max_window_loss_bps_of_nav",
                "global.circuit_breaker.retrip_escalation_window_s",
            ] {
                assert!(
                    ids.contains(&required),
                    "{mode}: `{required}` is never asked"
                );
            }
            // Overlays: every safe, every overlay field.
            for safe in safes() {
                for suffix in [
                    "max_nav_allocation_pct",
                    "max_actions_per_hour",
                    "max_actions_per_day",
                    "allow_debt_positions",
                    "denied_position_ids",
                    "max_position_concentration_pct",
                    "max_protocol_concentration_pct",
                ] {
                    let want = format!("chains.{safe}.{suffix}");
                    assert!(
                        ids.contains(&want.as_str()),
                        "{mode}: `{want}` is never asked"
                    );
                }
            }
            // No duplicates: two questions writing one field would be last-one-wins.
            let unique: std::collections::BTreeSet<&&str> = ids.iter().collect();
            assert_eq!(unique.len(), ids.len(), "{mode}: a field is asked twice");
        }
    }

    /// A new proposal through the interview refuses a value that cannot work (a
    /// re-trip window under 5 s, an approval window or expiry of 0 with
    /// explicit_approval); 5 s builds.
    #[test]
    fn a_proposal_with_an_unworkable_value_is_refused() {
        let base: BTreeMap<String, String> = interview(Baseline::Revision(&mini()), &safes())
            .fields
            .into_iter()
            .map(|f| (f.field, f.baseline.unwrap_or_else(|| NONE.into())))
            .collect();
        let with = |pairs: &[(&str, &str)]| {
            let mut a = base.clone();
            for (k, v) in pairs {
                a.insert((*k).into(), (*v).into());
            }
            global_from_answers(&safes(), &a, 0)
        };
        let retrip = "global.circuit_breaker.retrip_escalation_window_s";
        for v in ["0", "4"] {
            let err = with(&[(retrip, v)]).unwrap_err().to_string();
            assert_eq!(
                err,
                "The wait after the loss limit trips again is too short. Enter at least 5 seconds.",
                "{v}"
            );
        }
        with(&[(retrip, "5")]).expect("5 seconds builds");
        for (field, v) in [
            ("global.review.window_s", "0"),
            ("global.review.expiry_multiplier", "0"),
        ] {
            let err = with(&[("global.review.mode", "explicit_approval"), (field, v)])
                .unwrap_err()
                .to_string();
            assert!(err.contains("can't work"), "{field}: {err}");
        }
    }

    /// A yes/no field must never let an unrecognised answer fall to the
    /// permissive side.
    #[test]
    fn an_ambiguous_yes_no_is_refused_rather_than_guessed() {
        let mut answers: BTreeMap<String, String> =
            interview(Baseline::Revision(&mini()), &safes())
                .fields
                .into_iter()
                .map(|f| (f.field, f.baseline.unwrap_or_else(|| NONE.into())))
                .collect();
        answers.insert("global.scope.allow_debt_positions".into(), "maybe".into());
        let err = global_from_answers(&safes(), &answers, 0)
            .unwrap_err()
            .to_string();
        assert!(err.contains("yes/no"), "{err}");
        assert!(
            err.contains("guess which way"),
            "the refusal must say WHY it will not interpret it: {err}"
        );
    }

    /// A missing field names itself rather than being defaulted.
    #[test]
    fn a_missing_answer_names_the_field_rather_than_defaulting() {
        let mut answers: BTreeMap<String, String> =
            interview(Baseline::Revision(&mini()), &safes())
                .fields
                .into_iter()
                .map(|f| (f.field, f.baseline.unwrap_or_else(|| NONE.into())))
                .collect();
        answers.remove("global.caps.daily_deployment");
        let err = global_from_answers(&safes(), &answers, 0)
            .unwrap_err()
            .to_string();
        assert!(err.contains("global.caps.daily_deployment"), "{err}");
        assert!(err.contains("explicit decision"), "{err}");
    }

    /// A G1 document cannot be built without a review block, and `none` is not a
    /// mode here: no review is chosen only by its own name.
    #[test]
    fn review_cannot_be_disabled_on_a_global_document() {
        let mut answers: BTreeMap<String, String> =
            interview(Baseline::Revision(&mini()), &safes())
                .fields
                .into_iter()
                .map(|f| (f.field, f.baseline.unwrap_or_else(|| NONE.into())))
                .collect();
        answers.insert("global.review.mode".into(), "none".into());
        let err = global_from_answers(&safes(), &answers, 0)
            .unwrap_err()
            .to_string();
        assert!(err.contains("veto_window"), "{err}");
        assert!(err.contains("no_review"), "{err}");
        assert!(err.contains("can change mode"), "{err}");
    }

    /// An overlay that answers `none` everywhere is ABSENT from the document
    /// rather than present-and-empty — an empty table would read as "this
    /// chain has an overlay" to anyone diffing the file.
    #[test]
    fn an_all_none_overlay_is_absent_not_empty() {
        let mut answers: BTreeMap<String, String> =
            interview(Baseline::Revision(&mini()), &safes())
                .fields
                .into_iter()
                .map(|f| (f.field, f.baseline.unwrap_or_else(|| NONE.into())))
                .collect();
        answers.insert("chains.base_safe.allow_debt_positions".into(), NONE.into());
        let built = global_from_answers(&safes(), &answers, 0).expect("builds");
        assert!(
            built.chains.is_empty(),
            "with every overlay field answered `none`, no chain table should be written: {:?}",
            built.chains
        );
    }

    /// The version floor is respected: a revision numbers above what it edits.
    #[test]
    fn a_revision_numbers_above_the_document_it_edits() {
        let m = mini();
        let answers: BTreeMap<String, String> = interview(Baseline::Revision(&m), &safes())
            .fields
            .into_iter()
            .map(|f| (f.field, f.baseline.unwrap_or_else(|| NONE.into())))
            .collect();
        let next = global_from_answers(&safes(), &answers, m.mandate.version).unwrap();
        assert_eq!(next.mandate.version, m.mandate.version + 1);
        assert_eq!(
            next.mandate,
            GlobalHeader {
                schema: SchemaTag::G1,
                version: m.mandate.version + 1,
                safes: safes(),
                activated_at: None,
                caps_unvalidated: None,
                activated_by: None,
                activation_keccak: None,
            }
        );
    }
}

/// The owner flow end to end, at library level.
///
/// Covers everything from the interview to a governed fleet and back, including the
/// file lifecycle. The one live call in the middle (`getOwners()` against a real
/// Safe) is not covered, so the signature half is exercised at the level that
/// decides it, the message, with a real key and real ecrecover.
#[cfg(test)]
mod owner_flow_e2e {
    use super::tests_support::*;
    use super::*;
    use crate::policy::g1_runtime::SchemaState;
    use alloy::signers::{SignerSync, local::PrivateKeySigner};

    #[tokio::test]
    async fn explicit_breaker_off_is_signed_persisted_projected_and_does_not_clear_history() {
        use crate::owner::activation::{global_activation_message, verify_eoa_activation};
        use crate::policy::{bleed, g1_runtime::project_for_action};
        let dir = tempfile::tempdir().unwrap();
        let settings = settings_two_safes_in(dir.path());
        let path = dir.path().join("global.toml");
        let reg =
            crate::policy::registry::MandateRegistry::with_global_path(&settings, path.clone());
        let safes = vec!["base_safe".into(), "mainnet_safe".into()];
        let off = global_from_answers(&safes, &mini_answers(), 0).unwrap();
        assert_eq!(off.global.circuit_breaker_enabled, Some(false));
        let raw = toml::to_string_pretty(&off).unwrap();
        assert!(raw.contains("circuit_breaker_enabled = false"));
        let message = global_activation_message(&safes, &raw);
        let signer = PrivateKeySigner::random();
        let signature = signer.sign_message_sync(message.as_bytes()).unwrap();
        verify_eoa_activation(&message, &signature.as_bytes(), &[signer.address()]).unwrap();
        let on_raw = raw.replace(
            "circuit_breaker_enabled = false",
            "circuit_breaker_enabled = true",
        );
        assert!(
            verify_eoa_activation(
                &global_activation_message(&safes, &on_raw),
                &signature.as_bytes(),
                &[signer.address()]
            )
            .is_err()
        );
        let rows =
            crate::owner::rows::mandate_rows(&raw, &crate::owner::rows::SigningCurrency::Dollars)
                .unwrap();
        assert!(
            rows.iter()
                .any(|r| r.label == "Loss guard" && r.value == "Off")
        );
        reg.activate_global(&off).unwrap();
        let restarted = crate::policy::registry::MandateRegistry::with_global_path(&settings, path);
        let active = restarted.active_global().unwrap();
        assert_eq!(active.global, off.global);
        let ctx = crate::tools::tests::offline_service(dir.path())
            .await
            .pipeline();
        let now = 1000;
        let evidence = bleed::TripEvidence {
            reason: "recorded loss".into(),
            trigger: "strikes".into(),
            window_s: 600,
            actions: vec![],
            total_window_loss_raw: "3".into(),
        };
        ctx.indexer
            .lock()
            .unwrap()
            .insert_breaker_trip(
                "base_safe",
                now - 1,
                "recorded loss",
                &serde_json::to_string(&evidence).unwrap(),
                true,
            )
            .unwrap();
        let saved = format!(
            "{:?}",
            ctx.indexer
                .lock()
                .unwrap()
                .latest_breaker_trip("base_safe")
                .unwrap(),
        );
        for (machine, chain) in [("base_safe", "base"), ("mainnet_safe", "mainnet")] {
            let projected = project_for_action(&active, chain, machine);
            assert!(!projected.circuit_breaker_enabled());
            assert!(
                crate::pipeline::breaker_for(&ctx, machine, &projected, None, now)
                    .unwrap()
                    .is_none()
            );
            // Runtime authority cannot be introduced by a legacy file/JSON parse.
            let reparsed: crate::policy::Mandate =
                serde_json::from_value(serde_json::to_value(&projected).unwrap()).unwrap();
            assert!(reparsed.circuit_breaker_enabled());
        }
        assert_eq!(
            format!(
                "{:?}",
                ctx.indexer
                    .lock()
                    .unwrap()
                    .latest_breaker_trip("base_safe")
                    .unwrap()
            ),
            saved
        );
        let mut answers = mini_answers();
        answers.insert("global.circuit_breaker.enabled".into(), "yes".into());
        let on = global_from_answers(&safes, &answers, 1).unwrap();
        restarted.activate_global(&on).unwrap();
        let on_projected =
            project_for_action(&restarted.active_global().unwrap(), "base", "base_safe");
        assert!(on_projected.circuit_breaker_enabled());
        let status = crate::pipeline::breaker_for(&ctx, "base_safe", &on_projected, None, now)
            .unwrap()
            .unwrap();
        assert!(
            status.owner_reset_required,
            "turning On must not erase a prior escalated trip"
        );
        assert!(matches!(status.state, bleed::BleedState::Tripped { .. }));
        assert_eq!(
            project_for_action(&active, "base", "base_safe").scope,
            on_projected.scope
        );
        // Existing chain-keyed overlays retain their tightening semantics.
        let mut chain_scoped = active.clone();
        let overlay = chain_scoped.chains.remove("base_safe").unwrap();
        chain_scoped.chains.insert("base".into(), overlay);
        assert!(
            !project_for_action(&chain_scoped, "base", "base_safe")
                .scope
                .allow_debt_positions
        );
        chain_scoped.global.circuit_breaker_enabled = Some(true);
        assert!(
            !project_for_action(&chain_scoped, "base", "base_safe")
                .scope
                .allow_debt_positions
        );
    }

    #[test]
    fn legacy_absence_stays_on_and_old_signatures_do_not_authorize_explicit_off() {
        use crate::owner::activation::{global_activation_message, verify_eoa_activation};
        let safes = vec!["base_safe".into(), "mainnet_safe".into()];
        let mut legacy = global_from_answers(&safes, &mini_answers(), 0).unwrap();
        legacy.global.circuit_breaker_enabled = None;
        legacy.global.circuit_breaker = None;
        let raw = toml::to_string_pretty(&legacy).unwrap();
        assert!(!raw.contains("circuit_breaker"));
        let decoded = crate::policy::global::parse_global(&raw).unwrap();
        assert_eq!(toml::to_string_pretty(&decoded).unwrap(), raw);
        for (machine, chain) in [("base_safe", "base"), ("mainnet_safe", "mainnet")] {
            let projected = crate::policy::g1_runtime::project_for_action(&decoded, chain, machine);
            assert!(projected.circuit_breaker_enabled());
            assert_eq!(
                projected.effective_circuit_breaker(),
                CircuitBreaker::default()
            );
        }
        let revision = interview(Baseline::Revision(&decoded), &safes);
        assert_eq!(
            revision
                .fields
                .iter()
                .find(|f| f.field == "global.circuit_breaker.enabled")
                .unwrap()
                .baseline
                .as_deref(),
            Some("yes")
        );
        let owner = PrivateKeySigner::random();
        let old_message = global_activation_message(&safes, &raw);
        let signature = owner.sign_message_sync(old_message.as_bytes()).unwrap();
        verify_eoa_activation(&old_message, &signature.as_bytes(), &[owner.address()]).unwrap();
        legacy.global.circuit_breaker_enabled = Some(false);
        let changed = toml::to_string_pretty(&legacy).unwrap();
        assert!(
            verify_eoa_activation(
                &global_activation_message(&safes, &changed),
                &signature.as_bytes(),
                &[owner.address()]
            )
            .is_err()
        );
        // The new decision is a top-level G1 field: old strict readers reject
        // it rather than silently treating a new Off document as legacy.
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct OldBody {
            caps: serde_json::Value,
            cadence: serde_json::Value,
            review: serde_json::Value,
            scope: serde_json::Value,
            staleness: serde_json::Value,
            circuit_breaker: Option<serde_json::Value>,
        }
        let old: OldBody =
            serde_json::from_value(serde_json::to_value(&decoded.global).unwrap()).unwrap();
        let _ = (
            old.caps,
            old.cadence,
            old.review,
            old.scope,
            old.staleness,
            old.circuit_breaker,
        );
        assert!(
            serde_json::from_value::<OldBody>(serde_json::to_value(&legacy.global).unwrap())
                .is_err()
        );
    }

    /// Adopt from a blank slate, govern the fleet, roll back, each in one act.
    #[test]
    fn adoption_and_rollback_are_each_one_atomic_act() {
        let dir = tempfile::tempdir().unwrap();
        // Per-chain mandate paths in the temp dir too: this test reads a proposal
        // floor, and `MandateRegistry::new` would otherwise resolve them to the
        // developer's installed mandates.
        let settings = settings_two_safes_in(dir.path());
        let path = dir.path().join("mandates").join("global.toml");
        let reg =
            crate::policy::registry::MandateRegistry::with_global_path(&settings, path.clone());
        let safes = vec!["base_safe".to_string(), "mainnet_safe".to_string()];

        assert_eq!(reg.schema_state(), SchemaState::PerChain);
        assert!(!path.exists());
        assert_eq!(reg.global_version_floor(), None);

        // Adoption mode is what a fleet with no G1 document gets.
        let draft = interview(Baseline::Adoption, &safes);
        assert!(draft.fields.iter().all(|f| f.baseline.is_none()));

        let doc = global_from_answers(&safes, &mini_answers(), 0).unwrap();
        reg.activate_global(&doc).expect("activates");
        assert_eq!(reg.schema_state(), SchemaState::Global);
        assert_eq!(reg.global_version_floor(), Some(1));

        // And now the same tool is in revision mode, baselined from what it just
        // activated: the mode followed the state, with nothing passed.
        let active = reg.active_global().expect("active");
        let revision = interview(Baseline::Revision(&active), &safes);
        assert!(revision.fields.iter().all(|f| f.baseline.is_some()));

        let v2 = global_from_answers(&safes, &mini_answers(), 1).unwrap();
        assert_eq!(v2.mandate.version, 2);
        reg.activate_global(&v2).expect("a revision activates");

        let removed = reg.deactivate_global().expect("rolls back");
        assert_eq!(removed.mandate.version, 2);
        assert!(!path.exists());
        assert_eq!(
            reg.schema_state(),
            SchemaState::PerChain,
            "every safe returned together; a Mixed result would mean the fleet split"
        );
        assert!(
            reg.deactivate_global()
                .unwrap_err()
                .to_string()
                .contains("nothing to roll back")
        );

        // And the fleet can come back. The re-proposal numbers above the document
        // that was rolled back, not above the per-chain files that rollback restored.
        let back = global_from_answers(&safes, &mini_answers(), reg.global_proposal_floor(&safes))
            .unwrap();
        assert_eq!(back.mandate.version, 3, "v2 was rolled back, not un-issued");
        reg.activate_global(&back).expect("re-adoption activates");
        assert_eq!(reg.schema_state(), SchemaState::Global);
    }

    /// The version floor survives the rollback that removes the document: numbering
    /// must not fall back to per-chain versions and re-issue a number that already
    /// governed. The floor is what has governed this fleet, not which file exists
    /// now.
    #[test]
    fn a_re_proposal_after_rollback_numbers_above_the_document_it_rolled_back() {
        let dir = tempfile::tempdir().unwrap();
        let settings = settings_two_safes_in(dir.path());
        let safes = vec!["base_safe".to_string(), "mainnet_safe".to_string()];
        // The per-chain mandates the fleet came from. Rollback restores these; they
        // are what numbering would fall back to once the global document was gone.
        for safe in &safes {
            std::fs::write(
                dir.path().join(format!("{safe}.toml")),
                per_chain_mandate(safe, 3),
            )
            .unwrap();
        }
        let path = dir.path().join("mandates").join("global.toml");
        let reg =
            crate::policy::registry::MandateRegistry::with_global_path(&settings, path.clone());

        // Adoption numbers above the per-chain files it supersedes.
        let adopted =
            global_from_answers(&safes, &mini_answers(), reg.global_proposal_floor(&safes))
                .unwrap();
        assert_eq!(adopted.mandate.version, 4);
        reg.activate_global(&adopted).expect("adoption activates");
        assert_eq!(reg.global_version_floor(), Some(4));

        // The signed rollback: one removal, the whole fleet back on per-chain.
        assert_eq!(reg.deactivate_global().unwrap().mandate.version, 4);
        assert!(!path.exists());
        assert_eq!(reg.schema_state(), SchemaState::PerChain);

        // The property.
        assert_eq!(
            reg.global_version_floor(),
            Some(4),
            "the floor did not survive the rollback, so the next proposal re-uses a version that \
             has already governed real funds — v4 would name two different documents"
        );

        let reproposed =
            global_from_answers(&safes, &mini_answers(), reg.global_proposal_floor(&safes))
                .unwrap();
        assert_eq!(
            reproposed.mandate.version, 5,
            "a re-proposal after rollback must number ABOVE the document it rolled back, not \
             above the per-chain files it restored"
        );

        // Numbering is not increment-per-call: asking twice before anyone
        // signs yields the same version, and supersession discards the first.
        let again = global_from_answers(&safes, &mini_answers(), reg.global_proposal_floor(&safes))
            .unwrap();
        assert_eq!(again.mandate.version, 5);

        // And the check side agrees with the numbering side. A proposal numbered by
        // the tool activates; the number the rolled-back document used cannot be
        // re-used.
        let rolled_back_number =
            global_from_answers(&safes, &mini_answers(), 3).expect("builds a v4 document");
        assert_eq!(rolled_back_number.mandate.version, 4);
        assert!(
            reg.activate_global(&rolled_back_number).is_err(),
            "v4 governed this fleet once already; re-using the number would make the version \
             counter ambiguous about which document an evaluation record refers to"
        );
        reg.activate_global(&reproposed)
            .expect("the re-proposal the tool numbered activates");
        assert_eq!(reg.global_version_floor(), Some(5));
    }

    /// The signature that ACTIVATES must not roll the fleet back.
    #[test]
    fn an_activation_signature_cannot_roll_the_fleet_back() {
        use crate::owner::activation::{
            activation_message, global_activation_message, global_deactivation_message,
            verify_eoa_activation,
        };

        let owner = PrivateKeySigner::random();
        let owners = vec![owner.address()];
        let safes = vec!["base_safe".to_string(), "mainnet_safe".to_string()];
        let doc = global_from_answers(&safes, &mini_answers(), 0).unwrap();
        let toml_s = toml::to_string_pretty(&doc).unwrap();

        let activate = global_activation_message(&safes, &toml_s);
        let deactivate = global_deactivation_message(&safes, &toml_s);
        let a_sig = owner.sign_message_sync(activate.as_bytes()).unwrap();
        let d_sig = owner.sign_message_sync(deactivate.as_bytes()).unwrap();

        assert_eq!(
            verify_eoa_activation(&activate, &a_sig.as_bytes(), &owners).unwrap(),
            owner.address()
        );
        assert_eq!(
            verify_eoa_activation(&deactivate, &d_sig.as_bytes(), &owners).unwrap(),
            owner.address()
        );
        assert!(
            verify_eoa_activation(&deactivate, &a_sig.as_bytes(), &owners).is_err(),
            "an ACTIVATION signature rolled the fleet back — a loosening obtained by replaying \
             an authorization for a tightening"
        );
        assert!(verify_eoa_activation(&activate, &d_sig.as_bytes(), &owners).is_err());

        // A per-chain signature over the same bytes verifies on neither.
        let pc = activation_message("base_safe", &toml_s);
        let pc_sig = owner.sign_message_sync(pc.as_bytes()).unwrap();
        assert!(verify_eoa_activation(&activate, &pc_sig.as_bytes(), &owners).is_err());
        assert!(verify_eoa_activation(&deactivate, &pc_sig.as_bytes(), &owners).is_err());

        // A raised cap invalidates the owner's signature.
        let tampered = toml_s.replace("per_tx = \"500\"", "per_tx = \"500000\"");
        assert_ne!(tampered, toml_s, "the fixture must actually change");
        assert!(
            verify_eoa_activation(
                &global_activation_message(&safes, &tampered),
                &a_sig.as_bytes(),
                &owners
            )
            .is_err()
        );
    }
}

#[cfg(test)]
mod tests_support {
    use super::*;

    /// The two-safe fleet, with its per-chain mandate files in a temp directory,
    /// so `MandateRegistry::new` does not resolve to the operator's real state
    /// directory.
    pub fn settings_two_safes_in(mandate_dir: &std::path::Path) -> crate::settings::Settings {
        let mandate_path = |name: &str| {
            format!(
                "mandate_path = \"{}\"\n",
                mandate_dir.join(format!("{name}.toml")).display()
            )
        };
        let toml = format!(
            r#"
[mcp]
[rpc_urls]
mainnet = "http://127.0.0.1:1"
base = "http://127.0.0.1:1"
[safes.mainnet_safe]
chain = "mainnet"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000b001"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
guardian_address = "0x28C6c06298d514Db089934071355E5743bf21d60"
{mainnet_mandate}[safes.base_safe]
chain = "base"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000b001"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
guardian_address = "0x28C6c06298d514Db089934071355E5743bf21d60"
{base_mandate}"#,
            root = env!("CARGO_MANIFEST_DIR"),
            mainnet_mandate = mandate_path("mainnet_safe"),
            base_mandate = mandate_path("base_safe"),
        );
        ::config::Config::builder()
            .add_source(::config::File::from_str(&toml, ::config::FileFormat::Toml))
            .build()
            .unwrap()
            .try_deserialize()
            .unwrap()
    }

    /// A minimal per-chain mandate at a given version — enough to parse, which
    /// is all the version floor reads.
    pub fn per_chain_mandate(machine: &str, version: u64) -> String {
        format!(
            r#"
[mandate]
version = {version}
machine = "{machine}"

[caps]
per_tx = "500"
daily_deployment = "2000"

[cadence]
max_actions_per_hour = 4
max_actions_per_day = 12
"#
        )
    }

    /// The full answer set reproducing a real fleet policy — every field, with
    /// `none` where the owner declines a limit.
    pub fn mini_answers() -> BTreeMap<String, String> {
        let safes = vec!["base_safe".to_string(), "mainnet_safe".to_string()];
        let mut a: BTreeMap<String, String> = [
            ("global.caps.per_tx", "500"),
            ("global.caps.per_token", "none"),
            ("global.caps.per_target", "none"),
            ("global.caps.per_target_daily", "none"),
            ("global.caps.daily_deployment", "2000"),
            ("global.caps.max_position_concentration_pct", "40"),
            ("global.caps.max_protocol_concentration_pct", "50"),
            ("global.caps.max_group_leverage", "2.00"),
            ("global.caps.max_perp_leverage", "no cap"),
            ("global.caps.exit_capacity_pct", "25"),
            ("global.cadence.max_actions_per_hour", "4"),
            ("global.cadence.max_actions_per_day", "20"),
            ("global.review.mode", "explicit_approval"),
            ("global.review.above_per_tx", "153.28"),
            ("global.review.above_daily", "613.12"),
            ("global.review.window_s", "14400"),
            ("global.review.quiet_hours", "none"),
            ("global.review.expiry_multiplier", "3"),
            ("global.scope.allow_debt_positions", "yes"),
            ("global.scope.denied_position_ids", "none"),
            ("global.staleness.l1_after_s", "900"),
            ("global.staleness.l2_after_s", "3600"),
            ("global.staleness.l2_policy", "exit_only"),
            ("global.staleness.require_market_data", "yes"),
            ("global.circuit_breaker.enabled", "no"),
            ("global.circuit_breaker.bleed_threshold", "0.5"),
            ("global.circuit_breaker.window_cooldown_multiple", "10"),
            ("global.circuit_breaker.max_bleeding_actions", "3"),
            ("global.circuit_breaker.max_window_loss_bps_of_nav", "50"),
            ("global.circuit_breaker.retrip_escalation_window_s", "86400"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        for s in &safes {
            for f in [
                "max_nav_allocation_pct",
                "max_actions_per_hour",
                "max_actions_per_day",
                "denied_position_ids",
                "max_position_concentration_pct",
                "max_protocol_concentration_pct",
            ] {
                a.insert(format!("chains.{s}.{f}"), NONE.into());
            }
        }
        // Base denies debt while the portfolio allows it — the live need.
        a.insert("chains.base_safe.allow_debt_positions".into(), "no".into());
        a.insert(
            "chains.mainnet_safe.allow_debt_positions".into(),
            NONE.into(),
        );
        a
    }
}
