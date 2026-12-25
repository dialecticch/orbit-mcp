//! One funding plan, approved once on the page, covering every setup spend paid from the agent's
//! gas.
//!
//! The plan lists per network each spend (gas routes, guardian gas, package access, the Safe-paid
//! top-up) with its destination, caps and reserve. Approval is bound to the plan's digest and
//! tagged with a key derived from the owner page's token. Each step is priced again by its own
//! planner and authorised only inside its line; anything else stops the plan. It expires after 24
//! hours or when every line is done. Every cap is the planner's own figure; this module never
//! invents one.
use alloy::primitives::{Address, B256, U256, keccak256};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const VERSION: u32 = 2;
/// The plan's lifetime: 24 hours from when it was made.
pub const TTL: i64 = 24 * 60 * 60;
const DOMAIN: &[u8] = b"orbit-funding-plan/2\n";
const APPROVAL_DOMAIN: &[u8] = b"orbit-funding-plan-approval/1\n";
pub const DIR: &str = "funding-plan";

/// The agent's next step while an approved plan covers a setup spend.
pub const RUN_NEXT: &str = "The spending plan the owner approved covers this. Call `run_funding_plan`; ask nobody to approve or send anything. Then continue setup.";

/// Owner words, shown on the page and returned to the agent.
pub const EXPIRED: &str =
    "This spending plan has expired, so nothing more is sent under it. Review a new one.";
pub const CHANGED: &str = "This spending plan changed since it was shown. Review the current one.";
pub const NOT_APPROVED: &str = "This spending plan isn't approved yet, so nothing was sent.";
/// Shown only when a cost actually went above what was approved.
pub const STOPPED_COST: &str = "A cost went above what you approved, so Orbit paused and sent nothing more. Review the updated plan.";
/// Shown for any other change since the approval.
pub const STOPPED_CHANGED: &str = "Something changed since you approved, so Orbit paused and sent nothing more. Review the updated plan.";
pub const COMPLETE: &str = "Everything in this spending plan is done.";
/// Every step ended, and at least one didn't go through.
pub const UNFINISHED: &str =
    "Some steps didn't go through, so nothing more is sent under this plan. Review a new one.";
pub const UNVERIFIED_APPROVAL: &str =
    "The approval of this spending plan couldn't be verified, so nothing was sent.";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// Agent gas moved from `from_chain` to the agent's wallet on `chain`.
    GasRoute,
    /// The guardian's gas on `chain`, from the agent's gas there; never a Safe top-up.
    Guardian,
    /// Package access for the Safe on `chain`, from the agent's gas.
    PackageAccess,
    /// The Base Safe tops up the agent's Base wallet through its Gas Top Up permission (swapping
    /// into wrapped native first when it holds too little). Always the plan's first line.
    SafeTopUp,
}

/// The one top-up line's id.
pub const TOP_UP_ID: &str = "safe_top_up:base";

/// What the Safe-paid top-up sends: `calls` sends of the signed Gas Top Up
/// amount `per_call` (the permission's own figure) through `action`, after
/// a swap into `wrapped` when the Safe holds too little of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TopUpTerms {
    pub action: String,
    pub wrapped: Address,
    pub per_call: U256,
    pub calls: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swap: Option<SwapTerms>,
}

/// The swap before a top-up: from `token`, never more than `max_in` of it (twice the module's
/// priced need at planning).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SwapTerms {
    pub token: Address,
    pub symbol: String,
    pub decimals: u8,
    pub max_in: U256,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Line {
    /// `<kind>:<chain>`; one line per kind and network.
    pub id: String,
    pub kind: Kind,
    /// The network the money arrives on.
    pub chain: String,
    pub chain_id: u64,
    /// The network the money leaves from (the same as `chain`, except for a
    /// gas route).
    pub from_chain: String,
    /// The destination. `None` only for package access made before its
    /// price could be quoted: the payment goes to the address the package
    /// provider at `endpoint` names when it is due, never more than
    /// `amount_cap`, and the plan says so.
    pub recipient: Option<Address>,
    /// Package access: the provider endpoint the payment terms come from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    /// The Safe this line is for, by address: the configured Safe, or the
    /// address the owner's wallets create it at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub safe_address: Option<Address>,
    /// The most that may leave: a gas route's input, the guardian's funding
    /// cap, or what package access pays.
    pub amount_cap: U256,
    /// A gas route: the most delivered on `chain`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deliver_cap: Option<U256>,
    /// The most paid in network fees on `from_chain`.
    pub fee_cap: U256,
    /// The agent keeps at least this on `from_chain` after the send.
    pub reserve_kept: U256,
    /// The guardian: the gas-price ceiling its caps were priced at. The
    /// planner prices the send at it again while gas stays at or under it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gas_ceiling: Option<U256>,
    /// A gas route: the part of `amount_cap` that is Relay's own fee (twice the planner's quote).
    /// Does not scale with the amount delivered; absent when not recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_fee_cap: Option<U256>,
    /// The Safe-paid top-up's terms (only on that line).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_up: Option<TopUpTerms>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Terms {
    pub schema_version: u32,
    pub operator: Address,
    pub issued_at: i64,
    pub expires_at: i64,
    pub lines: Vec<Line>,
}

impl Terms {
    pub fn new(operator: Address, lines: Vec<Line>, now: i64) -> Self {
        Self {
            schema_version: VERSION,
            operator,
            issued_at: now,
            expires_at: now + TTL,
            lines,
        }
    }

    /// What the owner approves: the canonical terms, domain-separated.
    pub fn digest(&self) -> Result<B256, String> {
        let canonical = serde_jcs::to_vec(self).map_err(|_| CHANGED.to_string())?;
        Ok(keccak256([DOMAIN, canonical.as_slice()].concat()))
    }

    /// The terms are the ones made: their version, a lifetime of at most
    /// [`TTL`], and unique line ids.
    fn intact(&self) -> bool {
        let mut ids: Vec<&str> = self.lines.iter().map(|l| l.id.as_str()).collect();
        ids.sort_unstable();
        let unique = ids.windows(2).all(|w| w[0] != w[1]);
        self.schema_version == VERSION
            && self.expires_at > self.issued_at
            && self.expires_at - self.issued_at <= TTL
            && unique
            && !self.operator.is_zero()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum LineState {
    Waiting,
    /// A send whose outcome isn't known yet: something was signed. It is
    /// recovered under the same reference, never planned or paid again.
    Attempted {
        reference: String,
        at: i64,
    },
    /// Carried out once; `reference` is the send's own record.
    Sent {
        reference: String,
        at: i64,
    },
    /// Nothing was needed when it came due.
    NotNeeded {
        at: i64,
    },
    /// Ended for good without sending (a reverted transfer, a deposit that
    /// never landed, preparation that needs a new price). Not open: the
    /// plan is freed, and the reference stays for the record.
    Failed {
        reference: String,
        at: i64,
        why: String,
        /// Whether network fees were paid on the way (a reverted transfer, preparation that ran).
        #[serde(default)]
        fees_paid: bool,
        /// Relay reported the transfer failed; funds may come back as a refund, so the words say to
        /// check for one.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        refund_check: bool,
    },
}

impl LineState {
    pub fn open(&self) -> bool {
        matches!(self, Self::Waiting | Self::Attempted { .. })
    }
}

/// The owner's approval, tagged with a key derived from the owner page's
/// token (`owner::funding_plan_approval_key`), so a plan file written
/// without that token can't be marked approved.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Approval {
    pub at: i64,
    pub tag: B256,
}

/// Why the plan stopped.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stopped {
    /// A cost went above its approved cap (anything else is a change).
    pub cost_rose: bool,
    /// What moved, for the agent and the audit log; never shown to the owner.
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub terms: Terms,
    pub digest: B256,
    /// An approval on disk that no longer verifies (the owner page's token changed) is void: the
    /// plan reads as needing approval again and can be approved again or replaced.
    #[serde(skip)]
    pub approval_void: bool,
    pub approval: Option<Approval>,
    pub states: BTreeMap<String, LineState>,
    pub stopped: Option<Stopped>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    AwaitingApproval,
    Active,
    Complete,
    /// Every step ended, at least one without going through.
    Unfinished,
    Stopped,
    Expired,
}

fn approval_tag(key: &[u8], digest: B256, at: i64) -> B256 {
    keccak256(
        [
            APPROVAL_DOMAIN,
            &(key.len() as u64).to_be_bytes(),
            key,
            digest.as_slice(),
            &at.to_be_bytes(),
        ]
        .concat(),
    )
}

impl Record {
    pub fn new(terms: Terms) -> Result<Self, String> {
        if !terms.intact() {
            return Err(CHANGED.into());
        }
        let digest = terms.digest()?;
        let states = terms
            .lines
            .iter()
            .map(|l| (l.id.clone(), LineState::Waiting))
            .collect();
        Ok(Self {
            terms,
            digest,
            approval: None,
            states,
            stopped: None,
            approval_void: false,
        })
    }

    /// The stored record is the one made: its digest still matches its
    /// terms, every line has exactly one state, and an approval carries the
    /// tag only the owner page's key gives.
    pub fn validate(&self, key: &[u8]) -> Result<(), String> {
        if !self.terms.intact()
            || self.terms.digest()? != self.digest
            || self.states.len() != self.terms.lines.len()
            || self
                .terms
                .lines
                .iter()
                .any(|l| !self.states.contains_key(&l.id))
        {
            return Err(CHANGED.into());
        }
        // Fail closed: an approval verifies only under a 32-byte key.
        if let Some(a) = &self.approval
            && (key.len() != 32 || approval_tag(key, self.digest, a.at) != a.tag)
        {
            return Err(UNVERIFIED_APPROVAL.into());
        }
        Ok(())
    }

    pub fn has_open_attempt(&self) -> bool {
        self.states
            .values()
            .any(|s| matches!(s, LineState::Attempted { .. }))
    }

    pub fn status(&self, now: i64) -> Status {
        if self.stopped.is_some() {
            Status::Stopped
        } else if self.states.values().all(|s| !s.open()) {
            if self
                .states
                .values()
                .any(|s| matches!(s, LineState::Failed { .. }))
            {
                Status::Unfinished
            } else {
                Status::Complete
            }
        } else if now >= self.terms.expires_at {
            Status::Expired
        } else if self.approval.is_none() {
            Status::AwaitingApproval
        } else {
            Status::Active
        }
    }

    /// The owner's approval of exactly this plan, on the page.
    pub fn approve(&mut self, digest: B256, now: i64, key: &[u8]) -> Result<(), String> {
        if key.len() != 32 {
            return Err(UNVERIFIED_APPROVAL.into());
        }
        self.validate(key)?;
        if digest != self.digest {
            return Err(CHANGED.into());
        }
        match self.status(now) {
            Status::AwaitingApproval => {
                self.approval = Some(Approval {
                    at: now,
                    tag: approval_tag(key, self.digest, now),
                });
                Ok(())
            }
            Status::Active => Ok(()),
            Status::Expired => Err(EXPIRED.into()),
            Status::Stopped => Err(self.stopped_words().into()),
            Status::Complete => Err(COMPLETE.into()),
            Status::Unfinished => Err(UNFINISHED.into()),
        }
    }

    /// Whether `line_id` may be sent now: the plan is approved, intact, not
    /// expired, not stopped, and that line hasn't been carried out.
    pub fn may_send(&self, line_id: &str, now: i64, key: &[u8]) -> Result<&Line, String> {
        self.validate(key)?;
        match self.status(now) {
            Status::Active => {}
            Status::AwaitingApproval => return Err(NOT_APPROVED.into()),
            Status::Expired => return Err(EXPIRED.into()),
            Status::Stopped => return Err(self.stopped_words().into()),
            Status::Complete => return Err(COMPLETE.into()),
            Status::Unfinished => return Err(UNFINISHED.into()),
        }
        if !self.states.get(line_id).is_some_and(LineState::open) {
            return Err("This part of the plan was already carried out.".into());
        }
        self.terms
            .lines
            .iter()
            .find(|l| l.id == line_id)
            .ok_or_else(|| CHANGED.to_string())
    }

    pub fn mark(&mut self, line_id: &str, state: LineState) {
        if let Some(s) = self.states.get_mut(line_id) {
            *s = state;
        }
    }

    /// Whether this plan, in force, still has a spend of `kind` on `chain`
    /// to carry out.
    pub fn covers(&self, kind: Kind, chain: &str, now: i64) -> bool {
        self.status(now) == Status::Active
            && self.terms.lines.iter().any(|l| {
                l.kind == kind
                    && l.chain == chain
                    && self.states.get(&l.id).is_some_and(LineState::open)
            })
    }

    /// Fail closed: a step outside the plan stops all of it.
    pub fn stop(&mut self, outside: Outside) {
        self.stopped.get_or_insert(Stopped {
            cost_rose: outside.cost_rose,
            detail: outside.detail,
        });
    }

    /// The owner's sentence for a stopped plan: the cost line only when a
    /// cost actually went up.
    pub fn stopped_words(&self) -> &'static str {
        match &self.stopped {
            Some(s) if s.cost_rose => STOPPED_COST,
            _ => STOPPED_CHANGED,
        }
    }
}

/// A step outside its line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outside {
    pub cost_rose: bool,
    pub detail: String,
}

impl Outside {
    pub fn changed(detail: impl Into<String>) -> Self {
        Self {
            cost_rose: false,
            detail: detail.into(),
        }
    }
    pub fn cost(detail: impl Into<String>) -> Self {
        Self {
            cost_rose: true,
            detail: detail.into(),
        }
    }
}

/// A step priced again by its own planner just before sending.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fresh {
    /// The network the planner priced it for (from its own answer).
    pub chain_id: u64,
    pub recipient: Address,
    /// Package access: the provider endpoint its terms came from.
    pub endpoint: Option<String>,
    /// The most this step may send under its own approval.
    pub amount: U256,
    /// What leaves the agent's wallet now, in the native unit.
    pub planned: U256,
    pub deliver: Option<U256>,
    /// The most this step may pay in network fees, at the price it is sent.
    pub fee: U256,
    /// The fee cap its own approval allows (what a new line is capped at,
    /// with that planner's own headroom).
    pub fee_cap: U256,
    /// The most a new line lets it deliver (that planner's headroom rule).
    pub deliver_cap: Option<U256>,
    /// The reserve this step's own planner keeps (used only when the
    /// balance isn't known).
    pub reserve_kept: U256,
    /// The agent's real balance the step was priced against.
    pub payer_balance: Option<U256>,
}

/// Is a fresh step inside its line? Same network, destination and payment
/// source; what it may send, deliver and pay in fees each within the line's
/// caps; and the agent's real balance still keeps the reserve the owner was
/// shown after this step (or, when no balance is given, the step's own
/// reserve is at least that). The detail names what moved.
pub fn authorize(line: &Line, fresh: &Fresh) -> Result<(), Outside> {
    let network = crate::kit_chain::display_name(&line.chain);
    let what = |w: &str| format!("{w} on {network} is outside the plan you approved.");
    if fresh.chain_id != line.chain_id {
        return Err(Outside::changed(what("The network")));
    }
    if line.recipient.is_some_and(|r| r != fresh.recipient) || fresh.recipient.is_zero() {
        return Err(Outside::changed(what("Where the money goes")));
    }
    if line.endpoint.is_some() && fresh.endpoint != line.endpoint {
        return Err(Outside::changed(what("Who sets the payment")));
    }
    if fresh.amount > line.amount_cap {
        return Err(Outside::cost(what("The amount")));
    }
    match (line.deliver_cap, fresh.deliver) {
        (Some(cap), Some(d)) if d <= cap => {}
        (None, None) => {}
        (Some(_), Some(_)) => return Err(Outside::cost(what("The amount delivered"))),
        _ => return Err(Outside::changed(what("The amount delivered"))),
    }
    if fresh.fee > line.fee_cap {
        return Err(Outside::cost(what("The network fee")));
    }
    // The reserve is judged on the worst case the send may pay: its own
    // ceiling, held at the line's (each send path enforces that).
    let worst_fee = fresh.fee_cap.max(fresh.fee).min(line.fee_cap);
    let keeps = match fresh.payer_balance {
        Some(balance) => fresh
            .planned
            .checked_add(worst_fee)
            .and_then(|v| v.checked_add(line.reserve_kept))
            .is_some_and(|need| need <= balance),
        None => fresh.reserve_kept >= line.reserve_kept,
    };
    if !keeps {
        return Err(Outside::changed(what("The reserve your agent keeps")));
    }
    Ok(())
}

fn raw(v: &serde_json::Value) -> Option<U256> {
    v.as_str().and_then(|s| s.parse::<U256>().ok())
}
fn address(v: &serde_json::Value) -> Option<Address> {
    v.as_str().and_then(|s| s.parse::<Address>().ok())
}

/// A gas route line's value cap: the planner's own `value_cap_raw`, or its reviewed `max_value`
/// when the planner gives none.
pub fn route_amount_cap(plan: &serde_json::Value) -> Result<U256, String> {
    raw(&plan["value_cap_raw"])
        .or_else(|| raw(&plan["consent"]["max_value_raw"]))
        .ok_or_else(|| "The gas transfer's price couldn't be read; nothing was sent.".to_string())
}

/// A route line's caps, each at least twice the cost at planning: the value cap is the planner's
/// own or twice its reviewed value ceiling, whichever is larger; the network fee cap its budget or
/// twice today's fee, likewise.
pub fn route_line_caps(plan: &serde_json::Value) -> Result<(U256, U256), String> {
    let unreadable = || "The gas transfer's price couldn't be read; nothing was sent.".to_string();
    let two = U256::from(2u8);
    let value = raw(&plan["consent"]["max_value_raw"]).ok_or_else(unreadable)?;
    let fee_cap = raw(&plan["consent"]["fee_cap_raw"]).ok_or_else(unreadable)?;
    let fee_now = raw(&plan["fee_now_raw"]).ok_or_else(unreadable)?;
    let amount = route_amount_cap(plan)?.max(value.saturating_mul(two));
    Ok((amount, fee_cap.max(fee_now.saturating_mul(two))))
}

/// A route line's hold on Relay's own fee, from the planner.
pub fn route_relay_fee_cap(plan: &serde_json::Value) -> Option<U256> {
    raw(&plan["relay_fee_cap_raw"]).filter(|f| !f.is_zero())
}

pub fn fresh_from_gas_route(plan: &serde_json::Value) -> Result<Fresh, String> {
    let c = &plan["consent"];
    let unreadable = || "The gas transfer's price couldn't be read; nothing was sent.".to_string();
    let value = raw(&c["max_value_raw"]).ok_or_else(unreadable)?;
    let deliver = raw(&c["deliver_raw"]).ok_or_else(unreadable)?;
    Ok(Fresh {
        chain_id: plan["to_chain_id"].as_u64().ok_or_else(unreadable)?,
        recipient: address(&c["recipient"]).ok_or_else(unreadable)?,
        endpoint: None,
        amount: value,
        planned: value,
        deliver: Some(deliver),
        deliver_cap: Some(raw(&plan["deliver_cap_raw"]).map_or(deliver, |d| d.max(deliver))),
        fee: raw(&plan["fee_now_raw"]).ok_or_else(unreadable)?,
        fee_cap: raw(&c["fee_cap_raw"]).ok_or_else(unreadable)?,
        reserve_kept: raw(&c["source_reserve_kept_raw"]).ok_or_else(unreadable)?,
        payer_balance: Some(raw(&plan["payer_balance_raw"]).ok_or_else(unreadable)?),
    })
}

/// The agent's own guardian funding plan (`prepare_operator_guardian_funding`'s
/// answer): it sends exactly its amount, and pays at most its fee budget.
pub fn fresh_from_guardian_funding(plan: &serde_json::Value) -> Result<Fresh, String> {
    let unreadable =
        || "The guardian's funding plan couldn't be read; nothing was sent.".to_string();
    let amount = raw(&plan["amount_raw"]).ok_or_else(unreadable)?;
    Ok(Fresh {
        chain_id: plan["identity"]["expected_chain_id"]
            .as_u64()
            .ok_or_else(unreadable)?,
        recipient: address(&plan["guardian"]).ok_or_else(unreadable)?,
        endpoint: None,
        amount,
        planned: amount,
        deliver: None,
        deliver_cap: None,
        fee: raw(&plan["fee_budget_raw"]).ok_or_else(unreadable)?,
        fee_cap: raw(&plan["fee_budget_raw"]).ok_or_else(unreadable)?,
        reserve_kept: raw(&plan["operator_reserve_raw"]).ok_or_else(unreadable)?,
        payer_balance: Some(raw(&plan["operator_balance_raw"]).ok_or_else(unreadable)?),
    })
}

fn units(chain: &str, wei: U256) -> String {
    format!(
        "{} {}",
        super::quick_setup::four_decimals(wei),
        crate::kit_chain::network_by_key(chain)
            .map(|n| n.native_symbol)
            .unwrap_or("gas")
    )
}

/// The owner's sentence for one line: plain words, no addresses.
pub fn line_words(line: &Line) -> String {
    let from = crate::kit_chain::display_name(&line.from_chain);
    let to = crate::kit_chain::display_name(&line.chain);
    let fee = units(&line.from_chain, line.fee_cap);
    match line.kind {
        Kind::GasRoute => format!(
            "Moves up to {} of your agent's gas from {from} to {to}, so setup can continue there. Network fees up to {fee}.",
            units(&line.from_chain, line.amount_cap),
        ),
        Kind::Guardian => format!(
            "Up to {} to your protection wallet on {to}, from your agent's wallet, so it can pause your Safe if something looks wrong. Network fees up to {fee}.",
            units(&line.chain, line.amount_cap),
        ),
        Kind::PackageAccess => format!(
            "Up to {} for package access on {to}, paid from your agent's gas to your package provider.{} Network fees up to {fee}.",
            units(&line.chain, line.amount_cap),
            if line.recipient.is_none() {
                " The provider names where it's paid when it's due; it is never more than this."
            } else {
                ""
            },
        ),
        Kind::SafeTopUp => format!(
            "Your Safe sends up to {} to your agent's wallet on {to} first{}, so it can pay for the gas moves in this plan. Network fees up to {fee}.",
            units(&line.chain, line.amount_cap),
            swap_words(line),
        ),
    }
}

/// ", swapping up to 9.13 USDC first" for a top-up that swaps.
fn swap_words(line: &Line) -> String {
    match line.top_up.as_ref().and_then(|t| t.swap.as_ref()) {
        Some(s) => format!(
            ", swapping up to {} for it",
            token_units(s.max_in, s.decimals, &s.symbol)
        ),
        None => String::new(),
    }
}

/// An amount in a token's own decimals: three significant digits, rounded
/// up (never shows less than the cap), with its symbol.
pub fn token_units(amount: U256, decimals: u8, symbol: &str) -> String {
    format!("{} {symbol}", round_up_text(amount, decimals))
}

fn round_up_text(amount: U256, decimals: u8) -> String {
    let digits = amount.to_string().len();
    let shown = if digits <= 3 {
        amount
    } else {
        let unit = U256::from(10u64).pow(U256::from(digits - 3));
        amount.div_ceil(unit).saturating_mul(unit)
    };
    let text = alloy::primitives::utils::format_units(shown, decimals).unwrap_or_default();
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        text
    }
}

/// The top-up line: from the Base Safe to the plan's own agent wallet there,
/// `terms.calls` sends of `terms.per_call`, the agent paying at most
/// `fee_cap` in network fees for them (and the swap).
pub fn top_up_line(operator: Address, safe: Address, terms: TopUpTerms, fee_cap: U256) -> Line {
    Line {
        id: TOP_UP_ID.into(),
        kind: Kind::SafeTopUp,
        chain: "base".into(),
        chain_id: crate::chain::chain_id_for("base").unwrap_or(8453),
        from_chain: "base".into(),
        recipient: Some(operator),
        endpoint: None,
        safe_address: Some(safe),
        amount_cap: terms.per_call.saturating_mul(U256::from(terms.calls)),
        deliver_cap: None,
        fee_cap,
        reserve_kept: U256::ZERO,
        gas_ceiling: None,
        relay_fee_cap: None,
        top_up: Some(terms),
    }
}

/// How much more the agent's Base wallet needs for the plan's spends from
/// it: each line's signed maxima (what it may send plus its fee cap), the
/// largest reserve any of them keeps, and the top-up's own `top_up_fee`,
/// less what it holds. The top-up line itself never counts.
pub fn base_need<'a>(
    lines: impl IntoIterator<Item = &'a Line>,
    top_up_fee: U256,
    balance: U256,
) -> U256 {
    let (mut spend, mut reserve) = (U256::ZERO, U256::ZERO);
    for l in lines
        .into_iter()
        .filter(|l| l.from_chain == "base" && l.kind != Kind::SafeTopUp)
    {
        spend = spend.saturating_add(l.amount_cap).saturating_add(l.fee_cap);
        reserve = reserve.max(l.reserve_kept);
    }
    spend
        .saturating_add(reserve)
        .saturating_add(top_up_fee)
        .saturating_sub(balance)
}

/// A top-up's size: whole sends of the signed amount, its own fees (one
/// action's fee per send, and one for the swap) and whether it swaps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TopUpSizing {
    pub calls: u64,
    pub fee: U256,
    pub swap: bool,
}

/// The top-up that covers [`base_need`], fees included; `Ok(None)` when the
/// agent already holds enough. `held_wrapped`: the Safe's wrapped native
/// (unknown reads as none, so a swap is planned rather than missed).
/// [`SafeCannot::SendsCostMore`] when one send's fee cap is at least what
/// it sends: more sends never close the gap.
pub fn size_top_up(
    lines: &[Line],
    balance: U256,
    per_call: U256,
    per_action_fee: U256,
    held_wrapped: Option<U256>,
) -> Result<Option<TopUpSizing>, SafeCannot> {
    size_top_up_with_wait(lines, balance, per_call, per_action_fee, held_wrapped, None)
}

/// [`size_top_up`] for a Gas Top Up whose permission makes the wallet wait `min_interval`
/// seconds between two top-ups: one send, or [`SafeCannot::OneSendShort`] naming what one
/// send leaves uncovered. Without a wait, as many sends as cover the need, as before.
pub fn size_top_up_with_wait(
    lines: &[Line],
    balance: U256,
    per_call: U256,
    per_action_fee: U256,
    held_wrapped: Option<U256>,
    min_interval: Option<u64>,
) -> Result<Option<TopUpSizing>, SafeCannot> {
    if base_need(lines.iter(), U256::ZERO, balance).is_zero() {
        return Ok(None);
    }
    if per_call.is_zero() || per_action_fee >= per_call {
        return Err(SafeCannot::SendsCostMore);
    }
    let held = held_wrapped.unwrap_or_default();
    if let Some(interval) = min_interval {
        let swap = held < per_call;
        let fee = per_action_fee.saturating_mul(U256::from(1 + u64::from(swap)));
        let need = base_need(lines.iter(), fee, balance);
        return if need <= per_call {
            Ok(Some(TopUpSizing {
                calls: 1,
                fee,
                swap,
            }))
        } else {
            Err(SafeCannot::OneSendShort {
                interval,
                per_call,
                uncovered: need - per_call,
            })
        };
    }
    let mut calls = 0u64;
    // Each round only adds sends (the fee grows with them), so this settles
    // in a few rounds; the bound is a guard, not a figure.
    for _ in 0..16 {
        let swap = held < per_call.saturating_mul(U256::from(calls));
        let fee = per_action_fee.saturating_mul(U256::from(calls + u64::from(swap)));
        let need = base_need(
            lines.iter(),
            if calls == 0 { U256::ZERO } else { fee },
            balance,
        );
        let want = calls_needed(need, per_call);
        if want <= calls {
            return Ok((calls > 0).then_some(TopUpSizing { calls, fee, swap }));
        }
        calls = want;
    }
    Err(SafeCannot::SendsCostMore)
}

/// How many fixed sends cover `need`, rounded up; 0 for no need or no amount.
pub(crate) fn calls_needed(need: U256, per_call: U256) -> u64 {
    if per_call.is_zero() || need.is_zero() {
        return 0;
    }
    u64::try_from(need.div_ceil(per_call)).unwrap_or(u64::MAX)
}

const TOP_UP_DOMAIN: &[u8] = b"orbit-plan-top-up/1\n";

/// The top-up step's reference: bound to the plan it was first attempted
/// under and the number of sends, kept with the step (and carried into a
/// new plan with it), so every retry reuses the same keys.
pub fn top_up_reference(digest: B256, calls: u64) -> String {
    let id = keccak256([TOP_UP_DOMAIN, digest.as_slice(), TOP_UP_ID.as_bytes()].concat());
    format!("{id:?}/{calls}")
}

pub fn parse_top_up_reference(reference: &str) -> Option<(B256, u64)> {
    let (id, calls) = reference.split_once('/')?;
    Some((id.parse().ok()?, calls.parse().ok()?))
}

/// The swap's key and one key per send: a send under a used key replays
/// what the ledger recorded, never pays again.
pub fn top_up_keys(reference: &str) -> (String, Vec<String>) {
    let (id, calls) = parse_top_up_reference(reference).unwrap_or_default();
    (
        format!("plan-top-up-swap-{id:x}"),
        (0..calls)
            .map(|i| format!("plan-top-up-{id:x}-{i}"))
            .collect(),
    )
}

/// Why the Base Safe can't pay for the agent's gas under a plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SafeCannot {
    /// No Safe on Base is set up here.
    NoSafe,
    /// The Safe has no Gas Top Up permission to the agent's wallet.
    NoGasTopUp,
    /// It holds too little wrapped native and nothing it can swap for it.
    NothingToSwap,
    /// The agent can't pay the fees of the top-up's own sends.
    AgentCannotPayCalls,
    /// Each send would cost the agent more in network fees than it brings.
    SendsCostMore,
    /// The Safe makes this wallet wait `interval` seconds between two top-ups, and one
    /// top-up of `per_call` does not cover the need (`uncovered` is left).
    OneSendShort {
        interval: u64,
        per_call: U256,
        uncovered: U256,
    },
    /// The Safe topped this wallet up less than `interval` seconds ago; `next_at` is when
    /// the next top-up is possible, `None` when that could not be read.
    TopUpWaits { interval: u64, next_at: Option<u64> },
}

impl SafeCannot {
    /// The ways out, in the order the owner reads them.
    pub fn options(self) -> &'static [&'static str] {
        match self {
            Self::NoGasTopUp => &["install_gas_top_up", "send_yourself"],
            Self::NothingToSwap => &["fund_safe", "send_yourself"],
            Self::NoSafe
            | Self::AgentCannotPayCalls
            | Self::SendsCostMore
            | Self::OneSendShort { .. }
            | Self::TopUpWaits { .. } => &["send_yourself"],
        }
    }
}

/// The plan's refusal when the agent is short on Base and the Safe can't
/// pay: the Safe route first when it can be fixed, then sending by hand.
pub fn safe_cannot_pay(why: SafeCannot, need: U256) -> String {
    let amount = units("base", need);
    let short = format!(
        "The agent's wallet on Base needs {amount} more for the gas moves in this plan, including the small amount it always keeps for its own gas."
    );
    let by_hand = format!("send {amount} to the agent's wallet on Base yourself");
    match why {
        SafeCannot::NoGasTopUp => format!(
            "{short} Add Gas Top Up to your Safe on Base so your Safe can pay for it, or {by_hand}."
        ),
        SafeCannot::NothingToSwap => format!(
            "{short} Your Safe on Base holds nothing Orbit can swap for gas. Add some to your Safe so it can pay for it, or {by_hand}."
        ),
        SafeCannot::NoSafe => format!("{short} To continue, {by_hand}."),
        SafeCannot::SendsCostMore => format!(
            "{short} Your Safe can't usefully pay for it right now: each top-up from it would cost more in network fees than it sends. To continue, {by_hand}."
        ),
        SafeCannot::OneSendShort { per_call, .. } => format!(
            "{short} {}",
            crate::gas_top_up::one_top_up_sentence(&units("base", per_call))
        ),
        SafeCannot::TopUpWaits { next_at, .. } => format!(
            "{short} {} To continue now, {by_hand}.",
            match next_at {
                Some(at) => crate::gas_top_up::next_top_up_sentence(
                    at,
                    u64::try_from(chrono::Utc::now().timestamp()).unwrap_or_default()
                ),
                None => crate::gas_top_up::TIMER_UNREAD.into(),
            }
        ),
        SafeCannot::AgentCannotPayCalls => format!(
            "{short} Your Safe can't pay for it yet, because the agent's wallet can't cover the network fees of asking it. To continue, {by_hand}."
        ),
    }
}

/// An amount for the signed text: three significant digits, rounded up (never shows less than the
/// cap), plain decimals, with its unit.
pub fn short_units(chain: &str, wei: U256) -> String {
    let digits = wei.to_string().len();
    let shown = if digits <= 3 {
        wei
    } else {
        let unit = U256::from(10u64).pow(U256::from(digits - 3));
        wei.div_ceil(unit).saturating_mul(unit)
    };
    let text = alloy::primitives::utils::format_units(shown, 18).unwrap_or_default();
    let text = if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        text
    };
    format!(
        "{text} {}",
        crate::kit_chain::network_by_key(chain)
            .map(|n| n.native_symbol)
            .unwrap_or("gas")
    )
}

/// The plan in the signed text, one short line per network: what moves there, the guardian's
/// amount, package access, and the most paid in network fees. Every cap stays bound through the
/// plan's digest.
pub fn signed_lines(lines: &[Line]) -> Vec<String> {
    let mut networks: BTreeMap<String, Vec<&Line>> = BTreeMap::new();
    for l in lines {
        networks.entry(l.chain.clone()).or_default().push(l);
    }
    // Base first, then the others by name.
    let mut order: Vec<String> = networks.keys().cloned().collect();
    order.sort_by_key(|c| (c != "base", c.clone()));
    // At most 5-6 lines in all (with the Safe, the expiry and the digest lines). Past three
    // networks, the networks share one line and the amounts are totals.
    if order.len() > MAX_NETWORK_LINES {
        // Base is always named (fees are paid there).
        if !order.iter().any(|c| c == "base") {
            order.insert(0, "base".into());
        }
        let names: Vec<String> = order
            .iter()
            .map(|c| crate::kit_chain::display_name(c))
            .collect();
        let all: Vec<&Line> = lines.iter().collect();
        return vec![
            format!("Networks: {}", names.join(", ")),
            format!("In total: {}", amounts(&all)),
        ];
    }
    order
        .into_iter()
        .map(|chain| {
            format!(
                "{}: {}",
                crate::kit_chain::display_name(&chain),
                amounts(&networks[&chain])
            )
        })
        .collect()
}

/// At most this many per-network lines in the signed text.
pub const MAX_NETWORK_LINES: usize = 3;

/// The amounts of some lines, by kind, each summed per unit, then the fees
/// summed per network they are paid on.
fn amounts(on: &[&Line]) -> String {
    let sum = |picked: Vec<(&str, U256)>| -> Option<String> {
        let mut by: BTreeMap<&str, U256> = BTreeMap::new();
        for (c, v) in picked {
            let e = by.entry(c).or_default();
            *e = e.saturating_add(v);
        }
        (!by.is_empty()).then(|| {
            by.into_iter()
                .map(|(c, v)| short_units(c, v))
                .collect::<Vec<_>>()
                .join(" + ")
        })
    };
    let mut parts: Vec<String> = vec![];
    for (kind, words) in [
        (Kind::SafeTopUp, "your Safe tops up your agent up to"),
        (Kind::GasRoute, "gas moved to your agent up to"),
        (Kind::Guardian, "guardian up to"),
        (Kind::PackageAccess, "package access to your provider up to"),
    ] {
        let picked = on
            .iter()
            .filter(|l| l.kind == kind)
            .map(|l| {
                let unit = if kind == Kind::GasRoute {
                    l.from_chain.as_str()
                } else {
                    l.chain.as_str()
                };
                (unit, l.amount_cap)
            })
            .collect();
        if let Some(text) = sum(picked) {
            let swaps: String = on
                .iter()
                .filter(|l| l.kind == kind)
                .map(|l| swap_words(l).replace(" for it", ""))
                .collect();
            parts.push(format!("{words} {text}{swaps}"));
        }
    }
    let fees = sum(on
        .iter()
        .map(|l| (l.from_chain.as_str(), l.fee_cap))
        .collect());
    parts.push(format!("fees up to {}", fees.unwrap_or_else(|| "0".into())));
    parts.join(", ")
}

/// The reserve sentence for one network: the largest reserve any line on
/// that source network keeps.
pub fn reserve_words(chain: &str, lines: &[&Line]) -> Option<String> {
    let kept = lines
        .iter()
        .filter(|l| l.from_chain == chain)
        .map(|l| l.reserve_kept)
        .max()?;
    Some(format!(
        "Your agent keeps at least {} on {} for its own gas.",
        units(chain, kept),
        crate::kit_chain::display_name(chain)
    ))
}

/// The plan as the page and the agent see it: per network, its lines and
/// its reserve, the digest to approve, and where it stands.
pub fn public(record: &Record, now: i64) -> serde_json::Value {
    let mut networks: BTreeMap<String, Vec<&Line>> = BTreeMap::new();
    for l in &record.terms.lines {
        networks.entry(l.chain.clone()).or_default().push(l);
        if l.from_chain != l.chain {
            networks.entry(l.from_chain.clone()).or_default();
        }
    }
    let all: Vec<&Line> = record.terms.lines.iter().collect();
    let status = record.status(now);
    let networks: Vec<serde_json::Value> = networks
        .into_iter()
        .map(|(chain, lines)| {
            serde_json::json!({
                "chain": chain,
                "name": crate::kit_chain::display_name(&chain),
                "lines": lines.iter().map(|l| serde_json::json!({
                    "id": l.id,
                    "kind": l.kind,
                    "words": line_words(l),
                    "recipient": l.recipient,
                    "safe_address": l.safe_address,
                    "amount_cap_raw": l.amount_cap.to_string(),
                    "fee_cap_raw": l.fee_cap.to_string(),
                    "reserve_kept_raw": l.reserve_kept.to_string(),
                    "deliver_cap_raw": l.deliver_cap.map(|d| d.to_string()),
                    "from_chain": l.from_chain,
                    "state": record.states.get(&l.id),
                })).collect::<Vec<_>>(),
                "reserve": reserve_words(&chain, &all),
            })
        })
        .collect();
    // The sentence the agent shows before the sign link. A reply in chat approves nothing; the
    // owner signs the plan.
    let chat_sentence = (status == Status::AwaitingApproval).then(|| {
        let lines: Vec<String> = record.terms.lines.iter().map(line_words).collect();
        format!(
            "Approve this spending plan for your agent? {} Each step is priced again just before it is sent and never costs more than shown. This approval ends after 24 hours or once everything is done. To approve it, sign it in your own wallet with the link your agent gives you; a reply in chat doesn't approve it.",
            lines.join(" ")
        )
    });
    serde_json::json!({
        "digest": record.digest,
        "status": status,
        "chat_sentence": chat_sentence,
        "approved": record.approval.is_some(),
        "issued_at": record.terms.issued_at,
        "expires_at": record.terms.expires_at,
        "networks": networks,
        "stopped": record.stopped.as_ref().map(|_| record.stopped_words()),
        "approval_void": record.approval_void,
        "stopped_detail": record.stopped.as_ref().map(|s| s.detail.clone()),
        "note": match status {
            Status::AwaitingApproval if record.approval_void => "Your earlier approval can't be checked any more (your owner page was reset), so nothing is sent until you approve again.",
            Status::AwaitingApproval => "Approve once and Orbit carries this out step by step. Each step is priced again just before it is sent and never costs more than shown. This approval ends after 24 hours or once everything is done.",
            Status::Active => "Approved. Keep Home open on your Orbit page, or ask your agent to go on. Orbit then carries this out step by step.",
            Status::Complete => COMPLETE,
            Status::Unfinished => UNFINISHED,
            Status::Stopped => record.stopped_words(),
            Status::Expired => EXPIRED,
        },
    })
}

fn path(state: &Path) -> PathBuf {
    state.join(DIR).join("current.json")
}

/// The current plan. Missing is `None`; unreadable or altered terms are an error, never `None`. An
/// approval that no longer verifies is void: the plan reads as needing approval again and can be
/// approved again or replaced.
pub fn load(state: &Path, key: &[u8]) -> Result<Option<Record>, String> {
    match std::fs::read(path(state)) {
        Ok(bytes) => {
            let mut record: Record = serde_json::from_slice(&bytes)
                .map_err(|_| "The saved spending plan couldn't be read.".to_string())?;
            if record.validate(key).is_err() && record.approval.is_some() {
                record.approval = None;
                record.approval_void = true;
            }
            record.validate(key)?;
            Ok(Some(record))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err("The saved spending plan couldn't be read.".into()),
    }
}

fn write(state: &Path, record: &Record) -> Result<(), String> {
    let dir = state.join(DIR);
    std::fs::create_dir_all(&dir).map_err(|_| "The spending plan couldn't be saved.")?;
    let _ = crate::perms::harden_dir(&dir);
    let bytes = serde_json::to_vec_pretty(record).map_err(|e| e.to_string())?;
    crate::perms::write_private(&path(state), &bytes)
        .map_err(|_| "The spending plan couldn't be saved.".into())
}

/// Save the progress of the plan on disk: only onto that same plan (same
/// digest), never over a plan that replaced it.
pub fn save(state: &Path, key: &[u8], record: &Record) -> Result<(), String> {
    record.validate(key)?;
    let _guard = record_lock(state)?;
    match load(state, key)? {
        Some(current) if current.digest == record.digest => write(state, record),
        _ => Err(CHANGED.into()),
    }
}

/// Put a new plan in place of the current one, when `allow` agrees with
/// what is there (checked under the same lock as the approval).
pub fn replace(
    state: &Path,
    key: &[u8],
    record: &Record,
    allow: impl FnOnce(Option<&Record>) -> Result<(), String>,
) -> Result<(), String> {
    record.validate(key)?;
    let _guard = record_lock(state)?;
    let current = load(state, key)?;
    allow(current.as_ref())?;
    write(state, record)
}

/// The owner's approval of the current plan with `digest`.
pub fn approve(state: &Path, key: &[u8], digest: B256, now: i64) -> Result<Record, String> {
    let _guard = record_lock(state)?;
    let mut record = load(state, key)?.ok_or(CHANGED)?;
    record.approve(digest, now, key)?;
    write(state, &record)?;
    Ok(record)
}

fn access_marker(state: &Path, chain: &str, safe: Address) -> PathBuf {
    state
        .join(DIR)
        .join(format!("package-access-needed-{chain}-{safe:x}"))
}

/// Package access is bought under a plan only once setup itself stopped for
/// it on `chain` for this Safe (the setup run records that here). A setup
/// that installs without a credential never buys one.
pub fn note_access_needed(state: &Path, chain: &str, safe: Address) {
    let dir = state.join(DIR);
    if std::fs::create_dir_all(&dir).is_ok() {
        let _ = crate::perms::write_private(&access_marker(state, chain, safe), b"1");
    }
}

pub fn access_needed(state: &Path, chain: &str, safe: Address) -> bool {
    access_marker(state, chain, safe).exists()
}

/// Once access exists or the plan is done, the record of the need goes.
pub fn clear_access_needed(state: &Path, chain: &str, safe: Address) {
    let _ = std::fs::remove_file(access_marker(state, chain, safe));
}

/// Whether the approved plan already covers this package-access payment at its live price: the plan
/// is in force, its open package-access line on `chain` is for this Safe, and the fresh quote fits
/// that line by the same test the run applies before it pays ([`authorize`]).
pub fn access_within_plan(
    record: Option<&Record>,
    chain: &str,
    safe: Address,
    fresh: &Fresh,
    now: i64,
) -> bool {
    let Some(r) = record else { return false };
    r.status(now) == Status::Active
        && r.terms.lines.iter().any(|l| {
            l.kind == Kind::PackageAccess
                && l.chain == chain
                && l.safe_address == Some(safe)
                && r.states.get(&l.id).is_some_and(LineState::open)
                && authorize(l, fresh).is_ok()
        })
}

fn chosen_path(state: &Path) -> PathBuf {
    state.join(DIR).join("chosen-networks.json")
}

/// The networks chosen for this setup, as the agent passed them to `get_funding_plan`. `None` when
/// none was ever passed (or it can't be read): the plan then covers the configured networks.
pub fn chosen_networks(state: &Path) -> Option<Vec<String>> {
    let bytes = std::fs::read(chosen_path(state)).ok()?;
    let list = serde_json::from_slice::<Vec<String>>(&bytes).ok()?;
    Some(
        list.into_iter()
            .filter(|c| crate::kit_chain::network_by_key(c).is_some())
            .collect(),
    )
}

/// Record the owner's choice of networks (canonical keys, each once, in
/// order). Whether it differs from the choice recorded before.
pub fn record_chosen_networks(state: &Path, chains: &[String]) -> Result<bool, String> {
    let mut list: Vec<String> = vec![];
    for c in chains {
        let c = crate::kit_chain::canonicalize(c);
        if !list.contains(&c) {
            list.push(c);
        }
    }
    if chosen_networks(state).as_ref() == Some(&list) {
        return Ok(false);
    }
    let dir = state.join(DIR);
    std::fs::create_dir_all(&dir).map_err(|_| "The chosen networks couldn't be saved.")?;
    let _ = crate::perms::harden_dir(&dir);
    let bytes = serde_json::to_vec(&list).map_err(|e| e.to_string())?;
    crate::perms::write_private(&chosen_path(state), &bytes)
        .map_err(|_| "The chosen networks couldn't be saved.")?;
    Ok(true)
}

/// The networks besides Base that a plan and the one gas figure on Base cover: exactly the chosen
/// ones when a choice is recorded, otherwise every configured network.
pub fn plan_networks(
    configured: impl IntoIterator<Item = String>,
    chosen: Option<&[String]>,
) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let all: Vec<String> = match chosen {
        Some(c) => c.to_vec(),
        None => configured.into_iter().collect(),
    };
    for c in all {
        if !out.contains(&c) {
            out.push(c);
        }
    }
    out
}

fn open_lock_file(state: &Path, name: &str) -> Result<std::fs::File, String> {
    use std::os::unix::fs::OpenOptionsExt;
    let dir = state.join(DIR);
    std::fs::create_dir_all(&dir).map_err(|_| "The spending plan is unavailable.")?;
    let _ = crate::perms::harden_dir(&dir);
    std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(dir.join(name))
        .map_err(|_| "The spending plan is unavailable.".into())
}

/// The refusal while another run holds the plan (the agent, a reload, a
/// second tab). Answered with `data.code = "plan_busy"`, `retry: true`.
pub const PLAN_BUSY: &str = "Orbit is already working on the spending plan; try again in a moment.";

/// One run of the plan at a time, across the server and the command line.
pub fn lock(state: &Path) -> Result<crate::file_lock::ExclusiveFileLock, String> {
    match crate::file_lock::ExclusiveFileLock::try_lock(open_lock_file(state, "plan.lock")?) {
        Ok(Some(lock)) => Ok(lock),
        _ => Err(PLAN_BUSY.into()),
    }
}

/// The short lock every change to the saved record takes (a run's progress,
/// a new plan, the owner's approval). Held only around a read and a write,
/// so the owner's approval waits for it briefly instead of failing while a
/// run is sending.
pub(crate) fn record_lock(state: &Path) -> Result<crate::file_lock::ExclusiveFileLock, String> {
    for _ in 0..200 {
        if let Ok(Some(lock)) =
            crate::file_lock::ExclusiveFileLock::try_lock(open_lock_file(state, "record.lock")?)
        {
            return Ok(lock);
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    Err("Orbit is busy with the spending plan; try again in a moment.".into())
}

#[cfg(test)]
#[path = "funding_plan_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "funding_plan_topup_tests.rs"]
mod topup_tests;

#[cfg(test)]
mod plan_busy_tests {
    /// A second run while the plan is held answers the one sentence the tool maps to `plan_busy`.
    #[test]
    fn a_held_plan_answers_plan_busy() {
        let dir = tempfile::tempdir().unwrap();
        let _held = super::lock(dir.path()).unwrap();
        assert_eq!(
            super::lock(dir.path()).err().as_deref(),
            Some(super::PLAN_BUSY)
        );
    }
}
