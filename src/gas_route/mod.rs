//! The operator pays Relay from its own gas to fund itself or its guardian on
//! another network. Locked: the recipient (this operator or the configured
//! guardian), both networks, the delivered amount (the recipient's gas-floor
//! shortfall there, never more) and the most that may leave the source (the
//! source operator keeps its own floor). Approved per plan in chat. Quote →
//! checked against Orbit's own request (`relay`) → simulated on the source →
//! reviewed sentence → approval → signed by Orbit's own wallet
//! (`writes::operator_native`) → tracked in its own records and
//! `operator_native` rows, never in the bridge ledger, so it never moves NAV.
//! Relay's status is read until it says delivered or refunded, or that neither
//! can happen any more. "Failed" alone is not the end: Relay can still try
//! again or refund, so Orbit keeps asking and waits a while
//! ([`FAILED_WAIT_SECONDS`]) before it sends to that wallet again.
//!
//! A deposit without a confirmed outcome (no receipt yet, an unreadable
//! receipt, Relay not yet final) keeps blocking further routes to that wallet
//! and is never pruned; a missing receipt is never read as "nothing moved".
//! Closing one positively (it can never land) follows `bridges::absence`
//! observe/decide (every endpoint, positive nulls, a finalized nonce, two
//! observations). One the network dropped can be replaced by a new plan at its
//! own number (`writes::replace_send`), so only one of the two can land.
//!
//! The Relay client is the one approved protocol-specific integration in
//! Orbit.
pub(crate) mod by_hand;
pub(crate) mod finish;
pub mod relay;
pub(crate) mod relay_pace;

use crate::{
    packages::gas_routes::RelayRoutes,
    pipeline::PipelineCtx,
    setup::{GasRole, gas_floor_wei},
    writes::{
        operator_native::{self as native, Attempt, NativeTx},
        replace_send::{self, Replaces},
    },
};
use alloy::{
    network::TransactionBuilder,
    primitives::{Address, B256, U256},
    providers::Provider,
    rpc::types::TransactionRequest,
};
use relay::{Delivery, QuoteRequest, VerifiedQuote};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

type Result<T> = std::result::Result<T, String>;
pub const DIR: &str = "gas-route";
/// The review window guardian funding already uses.
const QUOTE_SECONDS: i64 = 300;
/// What the user is told while a deposit has no confirmed outcome.
pub const UNCONFIRMED: &str = "We can't confirm yet whether this gas transfer went through.";
/// The deposit was proven never to have reached the source network.
pub const NOT_ON_CHAIN: &str = "This gas transfer never went through; nothing was moved. Prepare a new plan if gas is still needed.";
/// Relay could neither deliver nor refund, so it does nothing more on its own.
pub const FAILED_FOR_GOOD: &str = "Relay couldn't deliver this gas and couldn't refund it either. It needs Relay's support, who can look it up by its transaction hash. Prepare a new plan if gas is still needed.";
/// Housekeeping only (not a safety bound): confirmed or never-sent plans this
/// long past their review window are removed.
pub const PRUNE_AFTER_SECONDS: i64 = 7 * 24 * 3600;
/// How long a transfer Relay calls failed keeps another one to the same wallet
/// and network back, from when Orbit first read that word: Relay can still
/// deliver or refund it, and a second one meanwhile could arrive as well. Relay
/// names no time, so this is Orbit's own; afterwards the wallet is free again.
pub const FAILED_WAIT_SECONDS: i64 = 3600;
/// The same for the guardian's wallet, far shorter: a second transfer there costs
/// little and stays the user's, while protection without gas is worse.
pub const GUARDIAN_FAILED_WAIT_SECONDS: i64 = 600;

fn failed_wait(role: Role) -> i64 {
    match role {
        Role::Operator => FAILED_WAIT_SECONDS,
        Role::Guardian => GUARDIAN_FAILED_WAIT_SECONDS,
    }
}

/// [`failed_wait`] in words.
fn failed_wait_words(role: Role) -> &'static str {
    match role {
        Role::Operator => "up to an hour",
        Role::Guardian => "up to 10 minutes",
    }
}
/// What the tools say when no curator-signed Relay route is installed. A route
/// comes from an installed Gas Top Up package or, without one, from the
/// pinned-curator-signed Gas Top Up package in the catalog.
pub const NO_ROUTE: &str = "No signed gas route covers that network; nothing was sent. You can send gas to that network directly instead.";
/// The signed route could not be read just now (a catalog outage), as opposed to
/// there being none.
pub const ROUTE_UNREADABLE: &str =
    "Orbit couldn't read the signed gas route just now; nothing was sent. Try again in a moment.";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Operator,
    Guardian,
}

impl Role {
    pub fn parse(raw: Option<&str>) -> Result<Self> {
        match raw.map(str::trim).unwrap_or("operator") {
            "operator" => Ok(Self::Operator),
            "guardian" => Ok(Self::Guardian),
            other => Err(format!(
                "`{other}` is not a wallet Orbit can fund; use operator or guardian"
            )),
        }
    }
    fn gas_role(self) -> GasRole {
        match self {
            Self::Operator => GasRole::Operator,
            Self::Guardian => GasRole::Guardian,
        }
    }
    pub fn words(self) -> &'static str {
        match self {
            Self::Operator => "the agent's wallet",
            Self::Guardian => "the guardian",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub from_chain: String,
    pub from_chain_id: u64,
    pub to_chain: String,
    pub to_chain_id: u64,
    pub payer: Address,
    pub role: Role,
    pub recipient: Address,
    pub amount_out: U256,
    pub recipient_floor: U256,
    pub recipient_balance: U256,
    pub max_value: U256,
    pub fee_budget: U256,
    pub payer_floor: U256,
    pub payer_balance: U256,
    /// The reviewed gas price ceiling (2x the observed price).
    pub gas_price: u128,
    pub api_base: String,
    pub contracts: Vec<Address>,
    pub issued_at: i64,
    pub expires_at: i64,
    /// The destination's own setup need (its funding estimate's shortfall) when
    /// the agent's wallet is funded for setup. With it, `recipient_floor` is the
    /// reviewed target balance, not the gas floor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stated_need: Option<U256>,
    /// The most the deposit may pay in network fees at the price it was planned
    /// at. The send may pay more when gas rises, never above [`Plan::fee_budget`] or a line's
    /// [`Plan::fee_ceiling`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fee_now: Option<U256>,
    /// The most a spending-plan line may let this route deliver: the same amount
    /// with the recipient's gas floor priced at the reviewed ceiling (twice
    /// today's destination price), the setup need at that ceiling when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deliver_cap: Option<U256>,
    /// An approved spending-plan line's fee ceiling. The send refuses, before
    /// signing, a deposit whose worst case (its gas limit at the price it is
    /// signed at) is above it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fee_ceiling: Option<U256>,
    /// Relay's own fee inside the quoted value, when the quote states it. A
    /// spending-plan line holds it at twice the quote and the rest at the quote's
    /// own tolerance, scaled to the delivery ceiling.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_fee: Option<U256>,
    /// The earlier gas transfers from the payer that never went through and whose number this one
    /// takes, so only one of them can go through.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces: Option<Replaces>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sent {
    pub quote: VerifiedQuote,
    pub tx: NativeTx,
    pub attempt: Attempt,
    /// Set once the route reached a terminal word (delivered, refunded,
    /// failed for good, reverted or dropped), so later checks skip it.
    #[serde(default)]
    pub resolved: bool,
    /// Closed on positive evidence that the deposit can never be on the source
    /// network (`bridges::absence`).
    #[serde(default)]
    pub not_on_chain: bool,
}

pub type Record = native::Record<Plan, Sent>;

/// What the destination needs: the recipient's own gas floor there, less what
/// it holds. Zero means already funded.
pub fn shortfall(floor: U256, balance: U256) -> U256 {
    floor.saturating_sub(balance)
}

/// What a route delivers. The recipient's gas-floor shortfall, raised to the
/// destination's stated setup need when Orbit's own estimate gives one, so one
/// transfer lets setup continue. Never more than that need plus the recipient's
/// own floor.
pub fn route_amount(floor: U256, balance: U256, stated_need: Option<U256>) -> U256 {
    let floor_short = shortfall(floor, balance);
    stated_need.map_or(floor_short, |need| floor_short.max(need))
}

/// How far above the quote Relay's price may move between approval and sending
/// without asking again: 100 bps (1%). A product constant, not derived from any
/// protocol or package. It is shown in the "up to" approval sentence, and a rise
/// above the ceiling it makes still refuses and asks again.
pub const RELAY_PRICE_TOLERANCE_BPS: u64 = 100;

/// The approved ceiling for a quoted value: quote x (1 + tolerance), rounded
/// up. `None` on overflow (the caller keeps the exact quote).
pub fn ceiling_for(value: U256) -> Option<U256> {
    let bps = U256::from(10_000u64);
    let up = value
        .checked_mul(U256::from(RELAY_PRICE_TOLERANCE_BPS))?
        .div_ceil(bps);
    value.checked_add(up)
}

/// What may leave the source: value plus fee budget, and the payer keeps its
/// own floor.
pub fn fits_source(payer_balance: U256, value: U256, fee_budget: U256, payer_floor: U256) -> bool {
    value
        .checked_add(fee_budget)
        .and_then(|v| v.checked_add(payer_floor))
        .is_some_and(|need| need <= payer_balance)
}

/// A fresh quote may cost less than reviewed, never more, and never deliver
/// more than reviewed. This is the cap Relay's `value` meets before anything is
/// signed.
pub fn within_review(value: U256, amount_out: U256, max_value: U256, reviewed_out: U256) -> bool {
    value <= max_value && amount_out <= reviewed_out
}

/// One earlier route blocks a new plan while it is unresolved: same network,
/// same wallet, and either its source transaction is not seen yet, or it
/// succeeded and Relay has not said delivered, refunded or failed for good.
/// Relay's plain "failed" blocks until `failed_wait_over`. A reverted source
/// transaction moved nothing and resolves it.
pub fn blocks_new_plan(
    to_chain_id: u64,
    recipient: Address,
    earlier_chain_id: u64,
    earlier_recipient: Address,
    source_mined: Option<bool>,
    delivery: Delivery,
    failed_wait_over: bool,
) -> bool {
    if to_chain_id != earlier_chain_id || recipient != earlier_recipient {
        return false;
    }
    match source_mined {
        Some(false) => false,
        // Relay's "delivered" is positive evidence the deposit executed, even
        // while its receipt can't be read.
        None => delivery != Delivery::Delivered,
        Some(true) => match delivery {
            Delivery::Pending | Delivery::Waiting | Delivery::Unknown => true,
            Delivery::Failed => !failed_wait_over,
            Delivery::Delivered | Delivery::Refunded | Delivery::FailedForGood => false,
        },
    }
}

/// The networks Base gas will fund later: every other configured network the
/// signed Relay route serves.
pub fn later_chains(
    rpc_chains: impl IntoIterator<Item = String>,
    routes: &RelayRoutes,
    from: &str,
) -> Vec<String> {
    rpc_chains
        .into_iter()
        .filter(|c| c != from && crate::kit_chain::network_by_key(c).is_some())
        .filter(|c| {
            crate::chain::chain_id_for(c)
                .and_then(|id| routes.contracts(id))
                .is_some()
        })
        .collect()
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

fn dir(ctx: &PipelineCtx) -> std::path::PathBuf {
    ctx.settings.state_dir().join(DIR)
}

/// For reading a saved route's status while the signed route can't be read: the
/// plan's own reviewed Relay API and origin contracts. Never used to plan, sign
/// or broadcast; it keeps Relay's word (a sighting) available so a catalog
/// outage can't weaken the absence rule.
pub fn reviewed_routes(ctx: &PipelineCtx, id: B256) -> Option<RelayRoutes> {
    let p = native::load::<Plan, Sent>(&dir(ctx), id).ok()?.plan;
    Some(RelayRoutes {
        api_base: p.api_base,
        chains: [(
            p.from_chain_id.to_string(),
            crate::packages::gas_routes::RelayChain {
                contracts: p.contracts,
            },
        )]
        .into_iter()
        .collect(),
    })
}

/// The send's answer when its worst-case fee is above the approved line.
pub const FEE_ABOVE_PLAN: &str = "Network fees rose above what you approved; nothing was sent.";

/// The send's answer when only the network fee moved above the plan's reviewed
/// budget. The agent's gas still covers the send, so it says no more gas is
/// needed: the next step is a fresh plan, never a top-up.
pub const FEE_ROSE_SINCE_REVIEW: &str = "Network fees rose above the budget reviewed for this plan; nothing was sent. The agent's gas still covers it, so no more gas is needed: prepare the plan again.";

/// The send's answer when the agent's own gas really falls short: the amount,
/// the fee and the reserve it keeps are more than it holds. It names how much
/// more is needed (rounded up), so a real shortage is told apart from a fee that
/// moved.
fn gas_short(chain: &str, balance: U256, value: U256, fee: U256, reserve: U256) -> String {
    let need = value.saturating_add(fee).saturating_add(reserve);
    format!(
        "The agent's gas on {} no longer covers this and its own reserve; nothing was sent. It needs {} more. Prepare the plan again once it has it.",
        crate::kit_chain::display_name(chain),
        native_units(chain, need.saturating_sub(balance)),
    )
}

/// A saved deposit whose review window passed is never sent again: final
/// for that plan.
pub const WINDOW_PASSED: &str = "This plan's review window has passed, so its saved deposit is not sent again. Check get_gas_send_status; prepare a new plan if gas is still needed.";

/// The deposit signed for this route, as saved.
pub(crate) fn saved_send(state: &std::path::Path, id: B256) -> Option<(NativeTx, Attempt)> {
    let sent = native::load::<Plan, Sent>(&state.join(DIR), id)
        .ok()?
        .sent?;
    Some((sent.tx, sent.attempt))
}

/// Whether anything was signed for this route (its deposit is saved before it
/// is broadcast). `false` is a definite "nothing sent".
pub fn was_signed(ctx: &PipelineCtx, id: B256) -> Result<bool> {
    native::load::<Plan, Sent>(&dir(ctx), id).map(|r| r.sent.is_some())
}

/// Whether this route is proven final: nothing was ever signed, or its deposit
/// was proven absent (`not_on_chain`), or Relay's word or the receipt settled it
/// (`resolved`), or Relay called it failed and the wait for it is over. A signed
/// deposit with no such proof is not final, whatever its window says.
pub fn attempt_final(ctx: &PipelineCtx, id: B256) -> Result<bool> {
    native::load::<Plan, Sent>(&dir(ctx), id).map(|r| {
        r.sent
            .as_ref()
            .is_none_or(|s| s.not_on_chain || s.resolved || failed_wait_over(ctx, id, r.plan.role))
    })
}

pub fn is_route(ctx: &PipelineCtx, id: B256) -> bool {
    dir(ctx).join(format!("{id:x}.json")).exists()
}

/// A gas price the floor arithmetic can carry (the bound guardian funding
/// applies), never zero.
fn usable_price(price: u128) -> Result<u128> {
    if price == 0
        || price
            > u128::MAX
                / (crate::setup::ACTION_GAS_UNITS * crate::setup::OPERATOR_ACTION_RESERVE * 2)
    {
        return Err("The network's gas price can't be used right now".into());
    }
    Ok(price)
}

pub(crate) fn native_units(chain: &str, wei: U256) -> String {
    format!(
        "{} {}",
        crate::onboard::quick_setup::four_decimals(wei),
        crate::kit_chain::network_by_key(chain)
            .map(|n| n.native_symbol)
            .unwrap_or("gas")
    )
}

/// An amount delivered, never rounded up (that would promise more than
/// `deliver_raw`): six decimals, the rest cut off, and the exact figure when it
/// is smaller than that.
pub(crate) fn delivered_units(chain: &str, wei: U256) -> String {
    let exact = crate::onboard::swap_exec::units(wei, 18);
    let shown = match exact.split_once('.') {
        Some((whole, frac)) => {
            let cut = frac[..frac.len().min(6)].trim_end_matches('0');
            match (whole, cut.is_empty()) {
                ("0", true) => exact.clone(),
                (_, true) => whole.to_string(),
                _ => format!("{whole}.{cut}"),
            }
        }
        None => exact.clone(),
    };
    format!(
        "{shown} {}",
        crate::kit_chain::network_by_key(chain)
            .map(|n| n.native_symbol)
            .unwrap_or("gas")
    )
}

/// The one sentence the user approves. Relay, not Orbit, carries out the
/// delivery, so the amount stays at what that wallet needs and the sentence says
/// so. It names the amount, the fee cap, the reserve kept on the source and the
/// receiving wallet: everything the one approval covers.
fn sentence(p: &Plan) -> String {
    let mut text = format!(
        "Move up to {} of the agent's gas on {} to deliver {} to {} {} on {}, through Relay. Network fees up to {}. The agent keeps at least {} on {} for its own gas. Relay carries out the delivery, so Orbit only sends what that wallet needs.",
        native_units(&p.from_chain, p.max_value),
        crate::kit_chain::display_name(&p.from_chain),
        delivered_units(&p.to_chain, p.amount_out),
        p.role.words(),
        p.recipient.to_checksum(None),
        crate::kit_chain::display_name(&p.to_chain),
        native_units(&p.from_chain, p.fee_budget),
        native_units(&p.from_chain, p.payer_floor),
        crate::kit_chain::display_name(&p.from_chain),
    );
    if p.replaces.is_some() {
        text.push_str(replace_send::SENTENCE);
    }
    text
}

/// The one approval, as fields: what it covers and nothing else.
fn consent(p: &Plan) -> Value {
    json!({"from_chain": p.from_chain, "to_chain": p.to_chain,
        "recipient": p.recipient, "recipient_role": p.role,
        "deliver_raw": p.amount_out.to_string(),
        "max_value_raw": p.max_value.to_string(),
        "fee_cap_raw": p.fee_budget.to_string(),
        "source_reserve_kept_raw": p.payer_floor.to_string()})
}

/// After sending: what Orbit actually asked Relay for, from the sent quote and
/// transaction, with the reviewed ceiling for context. The reviewed plan's
/// figures are the approval; the execution may have re-quoted a smaller
/// still-needed amount. "Asked Relay to deliver" until the credit is seen.
fn sent_sentence(p: &Plan, sent_value: U256, sent_out: U256) -> String {
    format!(
        "Sent {} of the agent's gas on {}, asking Relay to deliver {} to {} on {} (you approved up to {}).",
        native_units(&p.from_chain, sent_value),
        crate::kit_chain::display_name(&p.from_chain),
        delivered_units(&p.to_chain, sent_out),
        p.role.words(),
        crate::kit_chain::display_name(&p.to_chain),
        native_units(&p.from_chain, p.max_value),
    )
}

/// A funding-plan line holds a fresh quote at its signed totals only: what it
/// pays at most the signed value cap, and what it delivers at most the signed
/// delivery cap. There is no per-unit rule: Relay's fixed part moves with each
/// quote, and a smaller delivery that pays less than was signed must never stop
/// the plan. The caps themselves carry the headroom (twice the cost at
/// planning).
pub fn within_line(value: U256, delivered: U256, cap: &SpendCap) -> bool {
    value <= cap.max_value && delivered <= cap.deliver
}

/// The line's value cap: the quote's ceiling scaled to the delivery ceiling.
/// With Relay's fee stated, only the rest scales, and the fee is held at twice
/// the quote (the twice-today's-price rule the plan uses for network fees), so
/// ordinary movement of Relay's fee or a smaller delivery does not leave the
/// line.
pub fn value_cap(p: &Plan) -> Option<U256> {
    let deliver_cap = p.deliver_cap?;
    let fee = p
        .relay_fee
        .filter(|f| *f <= p.max_value)
        .unwrap_or_default();
    scaled_value_cap(p.max_value - fee, p.amount_out, deliver_cap)?.checked_add(relay_fee_cap(p)?)
}

/// The line's hold on Relay's own fee: twice the quote's.
pub fn relay_fee_cap(p: &Plan) -> Option<U256> {
    p.relay_fee
        .filter(|f| *f <= p.max_value)
        .unwrap_or_default()
        .checked_mul(U256::from(2u8))
}

fn scaled_value_cap(max_value: U256, amount_out: U256, deliver_cap: U256) -> Option<U256> {
    if amount_out.is_zero() || deliver_cap <= amount_out {
        return Some(max_value);
    }
    let (q, r) = max_value.checked_mul(deliver_cap)?.div_rem(amount_out);
    Some(if r.is_zero() { q } else { q + U256::from(1u8) })
}

fn public(id: B256, record: &Record, status: &str) -> Value {
    let p = &record.plan;
    let mut v = json!({"plan_id": id, "kind": "gas_route", "status": status,
        "from_chain": p.from_chain, "to_chain": p.to_chain, "to_chain_id": p.to_chain_id,
        "recipient_role": p.role,
        "fee_now_raw": p.fee_now.map(|f| f.to_string()),
        "deliver_cap_raw": p.deliver_cap.map(|d| d.to_string()),
        "value_cap_raw": value_cap(p).map(|v| v.to_string()),
        "relay_fee_cap_raw": relay_fee_cap(p).filter(|f| !f.is_zero()).map(|v| v.to_string()),
        "payer_balance_raw": p.payer_balance.to_string(),
        "recipient": p.recipient, "amount_out_raw": p.amount_out.to_string(),
        "max_value_raw": p.max_value.to_string(), "fee_budget_raw": p.fee_budget.to_string(),
        "expires_at": p.expires_at, "sentence": sentence(p), "consent": consent(p),
        "gas_price_note": native::gas_price_note(p.expires_at),
        "transaction_hash": record.sent.as_ref().map(|s| s.attempt.tx_hash),
        "next": "Show the user the sentence. Call send_prepared_gas with this plan_id only after they approve it in chat."});
    if let Some(s) = &record.sent {
        // The plan's figures are what was reviewed; the sent ones are what went out.
        let o = v.as_object_mut().expect("object");
        for (from, to) in [
            ("amount_out_raw", "reviewed_amount_out_raw"),
            ("max_value_raw", "reviewed_max_value_raw"),
        ] {
            if let Some(x) = o.remove(from) {
                o.insert(to.into(), x);
            }
        }
        o.insert("sent_value_raw".into(), json!(s.tx.value.to_string()));
        o.insert(
            "sent_amount_out_raw".into(),
            json!(s.quote.amount_out.to_string()),
        );
        o.insert(
            "sentence".into(),
            json!(sent_sentence(p, s.tx.value, s.quote.amount_out)),
        );
        o.insert(
            "next".into(),
            json!("Tell the user the sentence. Call get_gas_send_status for where it stands."),
        );
    }
    v
}

/// The source transaction's confirmed outcome: `Some(true)` mined and
/// succeeded, `Some(false)` mined and reverted (a receipt says so), `None`
/// not confirmed. A wrong chain, a failed read and a `null` receipt are all
/// `None`, which keeps the route blocking.
///
/// A receipt read is a sighting, recorded at once with its block, so a receipt
/// the node prunes later can never let the deposit's own slot read as "used by
/// another transaction".
async fn source_outcome(ctx: &PipelineCtx, id: B256, p: &Plan, sent: &Sent) -> Option<bool> {
    let provider = ctx.providers.get(&p.from_chain).ok()?;
    match provider.get_chain_id().await {
        Ok(id) if id == p.from_chain_id => {}
        _ => return None,
    }
    // A failed read (`Err`) is "not confirmed" (`None`), like a `null`.
    let (ok, block) = native::mined_in_block(provider, sent.attempt.tx_hash)
        .await
        .unwrap_or_default()?;
    let recorded = ctx
        .indexer
        .lock()
        .map_err(|_| ())
        .and_then(|s| s.note_seen(&route_op(id), block, now()).map_err(|_| ()));
    if recorded.is_err() {
        // The ledger row (EXECUTED/REVERTED, written by status) is the second
        // record that it was seen; until one exists the route keeps blocking.
        tracing::warn!(plan = %id, "could not record that a gas deposit was seen");
    }
    Some(ok)
}

fn terminal(mined: Option<bool>, delivery: Delivery) -> bool {
    mined == Some(false)
        || (mined.is_none() && delivery == Delivery::Delivered)
        || (mined == Some(true)
            && matches!(
                delivery,
                Delivery::Delivered | Delivery::Refunded | Delivery::FailedForGood
            ))
}

fn route_op(id: B256) -> String {
    format!("gas_route:{id}")
}

/// `runtime_flags` key: when (unix seconds) Relay was first read calling this
/// landed deposit failed. Beside the record and not in it, so an Orbit version
/// that doesn't know it can still read the record.
pub(crate) fn failed_key(id: B256) -> String {
    format!("gas_route_failed_since:{id}")
}

fn failed_since(ctx: &PipelineCtx, id: B256) -> Option<i64> {
    let store = ctx.indexer.lock().ok()?;
    store.get_flag(&failed_key(id)).ok()??.parse().ok()
}

/// Relay called this landed deposit failed at least [`failed_wait`] ago
/// and wasn't seen working on it since. Without a readable time it isn't over.
fn failed_wait_over(ctx: &PipelineCtx, id: B256, role: Role) -> bool {
    failed_since(ctx, id).is_some_and(|since| now().saturating_sub(since) >= failed_wait(role))
}

/// Relay called this sent transfer failed, can still deliver or refund it, and
/// Orbit still waits for it. From what was last read; asks nobody.
pub(crate) fn may_still_arrive(ctx: &PipelineCtx, id: B256) -> bool {
    failed_since(ctx, id).is_some()
        && native::load::<Plan, Sent>(&dir(ctx), id)
            .is_ok_and(|r| !failed_wait_over(ctx, id, r.plan.role))
}

/// Relay could neither deliver nor refund this sent transfer. From its activity
/// row; asks nobody.
pub(crate) fn failed_for_good(ctx: &PipelineCtx, id: B256) -> bool {
    written_delivery(ctx, id) == Some(json!(Delivery::FailedForGood))
}

/// Relay's word on the transfer's activity row.
fn written_delivery(ctx: &PipelineCtx, id: B256) -> Option<Value> {
    let row = ctx
        .indexer
        .lock()
        .ok()?
        .get_operation(&route_op(id))
        .ok()??;
    let detail: Value = serde_json::from_str(&row.detail_json).ok()?;
    detail["detail"].get("delivery").cloned()
}

/// The source outcome, once Relay called this deposit failed: that was only
/// kept for a receipt that said it landed, so a receipt that can't be read any
/// more doesn't make the route wait for good.
fn landed(ctx: &PipelineCtx, id: B256, mined: Option<bool>) -> Option<bool> {
    mined.or_else(|| failed_since(ctx, id).map(|_| true))
}

/// Relay's word for a deposit whose receipt reads `mined`, with an earlier
/// "failed" kept in mind:
/// - the first "failed" for a landed deposit starts the wait, a later one never
///   restarts it;
/// - a word that shows Relay working on it again ends it;
/// - no answer, or that Relay waits for a deposit it had already seen, changes
///   nothing: the last word was "failed", so it stays that.
async fn followed_delivery(
    ctx: &PipelineCtx,
    routes: Option<&RelayRoutes>,
    id: B256,
    sent: &Sent,
    mined: Option<bool>,
) -> Delivery {
    let word = relay_delivery(routes, sent).await;
    // A settled route waits for nothing.
    if mined != Some(true) || sent.resolved {
        return word;
    }
    let known = failed_since(ctx, id);
    let written = match (word, known) {
        (Delivery::Failed, None) => ctx.indexer.lock().map_err(|_| ()).and_then(|s| {
            s.set_flag(&failed_key(id), &now().to_string())
                .map_err(|_| ())
        }),
        (Delivery::Pending, Some(_)) => ctx
            .indexer
            .lock()
            .map_err(|_| ())
            .and_then(|s| s.clear_flag(&failed_key(id)).map_err(|_| ())),
        (Delivery::Unknown | Delivery::Waiting, Some(_)) => return Delivery::Failed,
        _ => Ok(()),
    };
    if written.is_err() {
        // Without the time the route keeps blocking.
        tracing::warn!(plan = %id, "could not record what Relay says about a gas transfer");
    }
    word
}

/// Relay's word that it delivered this deposit is a sighting: recorded so the
/// deposit can never be closed as absent later (best effort, logged).
fn note_relay_sighting(ctx: &PipelineCtx, id: B256) {
    let recorded = ctx
        .indexer
        .lock()
        .map_err(|_| ())
        .and_then(|s| s.note_seen(&route_op(id), None, now()).map_err(|_| ()));
    if recorded.is_err() {
        tracing::warn!(plan = %id, "could not record that Relay delivered a gas deposit");
    }
}

/// Was this deposit ever seen on the network? A recorded sighting (any receipt
/// read or lookup that found it) or a ledger row that recorded a mined outcome.
/// `Err` when either record can't be read.
///
/// The deposit's outcome from its ledger row (EXECUTED or REVERTED, written by
/// the status read from the receipt or Relay's word); `None` when there is no
/// such row or it can't be read.
fn ledger_outcome(ctx: &PipelineCtx, id: B256) -> Option<bool> {
    let store = ctx.indexer.lock().ok()?;
    match store.get_operation(&route_op(id)).ok()??.status.as_str() {
        crate::reliability::status::EXECUTED => Some(true),
        crate::reliability::status::REVERTED => Some(false),
        _ => None,
    }
}

fn route_seen(ctx: &PipelineCtx, id: B256) -> std::result::Result<bool, ()> {
    let store = ctx.indexer.lock().map_err(|_| ())?;
    let op = route_op(id);
    let seen = store
        .absence(&op)
        .map_err(|_| ())?
        .is_some_and(|a| a.seen_unix.is_some());
    let mined = store.get_operation(&op).map_err(|_| ())?.is_some_and(|o| {
        matches!(
            o.status.as_str(),
            crate::reliability::status::EXECUTED | crate::reliability::status::REVERTED
        )
    });
    Ok(seen || mined)
}

/// May a deposit with no confirmed outcome be closed as never on its source
/// network? Through the one shared helper (`bridges::absence::observe_detailed`
/// + `decide`), and only when all hold:
/// - the route is not resolved, and the deposit was never seen on the network
///   (no receipt read, no lookup that found it, no mined ledger row, no word
///   from Relay that it was delivered, refunded or failed). A seen deposit is
///   treated as executed: it never closes and never frees the wallet;
/// - its saved slot (payer, nonce) is used at the finalized head on every
///   endpoint with both lookups null there (`Evidence::Slot`), in two passes
///   across a finalized advance (`decide`). A pass counts only while the
///   deposit is unseen: a sighting resets it (`note_seen`), and the close
///   itself re-checks that in SQL;
/// - a chain with no finality record never closes;
/// - any read or write error, `null` block or disagreement changes nothing.
///
/// The proof is kept in the absence table (`closed_unix`), so a crash before
/// the record is updated is finished on the next look.
async fn source_absent(
    ctx: &PipelineCtx,
    routes: Option<&RelayRoutes>,
    id: B256,
    sent: &Sent,
) -> bool {
    if sent.not_on_chain {
        return true;
    }
    if sent.resolved {
        return false;
    }
    let op = route_op(id);
    let history = {
        let Ok(store) = ctx.indexer.lock() else {
            return false;
        };
        match store.absence(&op) {
            Ok(h) => h,
            Err(_) => return false,
        }
    };
    if history.as_ref().is_some_and(|h| h.closed_unix.is_some()) {
        return true;
    }
    if !matches!(route_seen(ctx, id), Ok(false)) {
        return false;
    }
    // Relay's word that this deposit was delivered, refunded or failed means
    // Relay saw it: a sighting, so it never closes.
    if matches!(
        relay_delivery(routes, sent).await,
        Delivery::Delivered | Delivery::Refunded | Delivery::Failed | Delivery::FailedForGood
    ) {
        let recorded = ctx
            .indexer
            .lock()
            .map_err(|_| ())
            .and_then(|s| s.note_seen(&route_op(id), None, now()).map_err(|_| ()));
        if recorded.is_err() {
            tracing::warn!(plan = %id, "could not record that Relay saw a gas deposit");
        }
        return false;
    }
    replace_send::never_on_chain(ctx, &op, &sent.tx, &sent.attempt).await
}

/// Relay's word, read only from the signed route's API of today, never from the
/// saved file's. A transfer planned under another address is asked about there
/// too: the request id is Relay's own, whichever address answers. An address that
/// doesn't know it says nothing (`Unknown`), and whether the deposit landed is
/// always the network's to say.
async fn relay_delivery(routes: Option<&RelayRoutes>, sent: &Sent) -> Delivery {
    let Some(routes) = routes else {
        return Delivery::Unknown;
    };
    match relay::status(&routes.api_base, sent.quote.request_id).await {
        Ok(body) => relay::delivery_for(&body, sent.attempt.tx_hash),
        Err(_) => Delivery::Unknown,
    }
}

/// Refuse while an earlier route to the same wallet and network is
/// unresolved. `except` is the plan being sent itself. Returns the routes
/// found settled (a receipt, and Relay's final word when it mined), for the
/// caller to remember under the send lock. One that `replaces` names doesn't
/// block: the new plan takes its number.
async fn earlier_blocks(
    ctx: &PipelineCtx,
    routes: Option<&RelayRoutes>,
    to_chain_id: u64,
    recipient: Address,
    except: Option<B256>,
    replaces: Option<&Replaces>,
) -> Result<Vec<B256>> {
    let mut settled = vec![];
    // A folder that can't be listed may hide an unsettled send to this very
    // wallet, so it blocks like an unreadable record.
    let ids = native::ids(&dir(ctx)).map_err(|_| {
        "An earlier gas transfer record can't be read, so Orbit can't confirm it; nothing was sent. Try again later."
            .to_string()
    })?;
    for id in ids {
        if Some(id) == except {
            continue;
        }
        // A record that can't be read may be an unsettled send to this very
        // wallet: it blocks, never skipped.
        let record = native::load::<Plan, Sent>(&dir(ctx), id).map_err(|_| {
            "An earlier gas transfer record can't be read, so Orbit can't confirm it; nothing was sent. Try again later."
                .to_string()
        })?;
        let Some(sent) = &record.sent else { continue };
        let p = &record.plan;
        if p.to_chain_id != to_chain_id || p.recipient != recipient || sent.resolved {
            continue;
        }
        // A route written under another Relay API than today's is checked like
        // any other; an answer that doesn't know it keeps it blocking.
        let mined = landed(ctx, id, source_outcome(ctx, id, p, sent).await);
        // Relay is asked whenever the deposit did not revert: without a
        // receipt its word can still settle the route (delivered).
        let delivery = if mined != Some(false) {
            followed_delivery(ctx, routes, id, sent, mined).await
        } else {
            Delivery::Unknown
        };
        if mined.is_none() && delivery == Delivery::Delivered {
            note_relay_sighting(ctx, id);
        }
        // No confirmed outcome, but proven never on the source network: settled,
        // and it no longer blocks.
        if mined.is_none()
            && delivery != Delivery::Delivered
            && source_absent(ctx, routes, id, sent).await
        {
            settled.push(id);
            continue;
        }
        if terminal(mined, delivery) {
            settled.push(id);
        }
        // The new plan takes this one's number, so only one of them can go through. Not one the
        // network or Relay ever showed.
        if mined.is_none()
            && matches!(delivery, Delivery::Unknown | Delivery::Waiting)
            && replaces.is_some_and(|r| r.hashes.contains(&sent.attempt.tx_hash))
            && route_seen(ctx, id) == Ok(false)
        {
            continue;
        }
        if blocks_new_plan(
            to_chain_id,
            recipient,
            p.to_chain_id,
            p.recipient,
            mined,
            delivery,
            failed_wait_over(ctx, id, p.role),
        ) {
            if mined == Some(true) && delivery == Delivery::Failed {
                return Err(format!(
                    "Relay couldn't deliver an earlier gas transfer to {} on {}, but it may still arrive or be refunded. To lower the risk of sending it twice, Orbit waits {} before planning another. Check it with get_gas_send_status.",
                    p.role.words(),
                    crate::kit_chain::display_name(&p.to_chain),
                    failed_wait_words(p.role)
                ));
            }
            return Err(format!(
                "An earlier gas transfer to {} on {} is still on its way. Check it with get_gas_send_status before planning another.",
                p.role.words(),
                crate::kit_chain::display_name(&p.to_chain)
            ));
        }
    }
    // A guardian-funding send to this wallet on the destination network that is
    // not confirmed yet would fill the same shortfall: wait for it, as for an
    // earlier route.
    if guardian_funding_pending_to(ctx, to_chain_id, recipient)? {
        return Err(
            "An earlier gas transfer to that wallet on that network is still on its way. Check it with get_operator_guardian_funding_status before planning another."
                .to_string(),
        );
    }
    Ok(settled)
}

/// An operator-to-guardian funding send to `recipient` on `chain_id` that is not
/// confirmed yet (ledger kind `guardian_funding`, pending or unconfirmed). An
/// unreadable ledger blocks.
fn guardian_funding_pending_to(
    ctx: &PipelineCtx,
    chain_id: u64,
    recipient: Address,
) -> Result<bool> {
    let unreadable = || {
        "Orbit can't read its earlier gas transfers, so it can't confirm them; nothing was sent. Try again later."
            .to_string()
    };
    let rows = ctx
        .indexer
        .lock()
        .map_err(|_| unreadable())?
        .pending_operations()
        .map_err(|_| unreadable())?;
    Ok(rows
        .iter()
        .filter(|r| r.kind == "guardian_funding")
        .any(|r| {
            let Ok(d) = serde_json::from_str::<Value>(&r.detail_json) else {
                return true; // unreadable detail: it may be this very send
            };
            let chain_matches = d["chain"]
                .as_str()
                .and_then(crate::chain::chain_id_for)
                .is_none_or(|id| id == chain_id);
            let to = d["guardian"]
                .as_str()
                .and_then(|g| g.parse::<Address>().ok());
            chain_matches && to.is_none_or(|g| g == recipient)
        }))
}

/// Is a gas route that was sent and is not settled on its way to `recipient` on
/// `chain_id`? Guardian funding waits for it. `Err` when the plans can't be read
/// (the caller refuses).
pub fn route_pending_to(ctx: &PipelineCtx, chain_id: u64, recipient: Address) -> Result<bool> {
    pending_route_to(ctx, chain_id, recipient).map(|id| id.is_some())
}

/// The plan_id of a sent, unsettled route to `recipient` on `chain_id`, so a
/// resumed setup checks it instead of planning another. One that Relay called
/// failed counts only while the wait for it lasts.
pub fn pending_route_to(
    ctx: &PipelineCtx,
    chain_id: u64,
    recipient: Address,
) -> Result<Option<B256>> {
    for id in native::ids(&dir(ctx))? {
        let record = native::load::<Plan, Sent>(&dir(ctx), id)?;
        if record.sent.as_ref().is_some_and(|s| !s.resolved)
            && record.plan.to_chain_id == chain_id
            && record.plan.recipient == recipient
            && !failed_wait_over(ctx, id, record.plan.role)
        {
            return Ok(Some(id));
        }
    }
    Ok(None)
}

/// Tests elsewhere: an unsettled route record to `recipient` on `chain_id`.
#[cfg(test)]
pub(crate) fn write_unsettled_route_for_test(ctx: &PipelineCtx, chain_id: u64, recipient: Address) {
    let plan = Plan {
        from_chain: "base".into(),
        from_chain_id: 8453,
        to_chain: "mainnet".into(),
        to_chain_id: chain_id,
        payer: Address::repeat_byte(1),
        role: Role::Guardian,
        recipient,
        amount_out: U256::from(1u64),
        recipient_floor: U256::from(1u64),
        recipient_balance: U256::ZERO,
        max_value: U256::from(1u64),
        fee_budget: U256::from(1u64),
        payer_floor: U256::ZERO,
        payer_balance: U256::ZERO,
        gas_price: 1,
        api_base: "http://127.0.0.1:1".into(),
        contracts: vec![],
        issued_at: 1,
        expires_at: 2,
        stated_need: None,
        fee_now: None,
        deliver_cap: None,
        fee_ceiling: None,
        relay_fee: None,
        replaces: None,
    };
    let (id, mut record) = native::create::<Plan, Sent>(&dir(ctx), plan).unwrap();
    record.sent = Some(Sent {
        quote: VerifiedQuote {
            request_id: B256::ZERO,
            order_id: B256::ZERO,
            to: Address::ZERO,
            data: Default::default(),
            value: U256::ZERO,
            amount_out: U256::ZERO,
            relayer_fee: None,
        },
        tx: NativeTx {
            chain: "base".into(),
            chain_id: 8453,
            from: Address::repeat_byte(1),
            to: Address::ZERO,
            value: U256::ZERO,
            data: Default::default(),
            gas_limit: 1,
            gas_price: 1,
        },
        attempt: native::Attempt {
            nonce: 0,
            tx_hash: B256::repeat_byte(2),
            signed_raw: Default::default(),
            broadcasts: 1,
        },
        resolved: false,
        not_on_chain: false,
    });
    native::save(&dir(ctx), id, &record).unwrap();
}

/// The locks a settle takes: the in-process send lock, then the cross-process
/// send gate, the same pair a send holds. `None` when the gate can't be taken:
/// the caller skips the settle and the route keeps blocking (fails closed).
async fn settle_guards(ctx: &PipelineCtx) -> Option<crate::writes::send_gate::SendGuards> {
    let local = ctx.send_lock.clone().lock_owned().await;
    match ctx.send_gate.lock().await {
        Ok(gate) => Some((local, gate)),
        Err(e) => {
            tracing::warn!(error = %e, "gas route settle skipped: the send gate is unavailable");
            None
        }
    }
}

/// Remember a route as settled. Re-loads the plan and sets only `resolved`; the
/// caller holds both send locks ([`settle_guards`]), so a concurrent send's
/// update, in this process or another, is never lost.
fn mark_resolved(ctx: &PipelineCtx, id: B256) {
    if let Ok(mut record) = native::load::<Plan, Sent>(&dir(ctx), id)
        && let Some(sent) = record.sent.as_mut()
        && !sent.resolved
    {
        sent.resolved = true;
        // Settled by the absence proof, not by a receipt.
        let absent = ctx
            .indexer
            .lock()
            .ok()
            .and_then(|s| s.absence(&route_op(id)).ok().flatten())
            .is_some_and(|a| a.closed_unix.is_some());
        sent.not_on_chain = absent;
        let saved = native::save(&dir(ctx), id, &record).is_ok();
        if saved && let Ok(store) = ctx.indexer.lock() {
            // Nothing waits for it any more.
            let _ = store.clear_flag(&failed_key(id));
        }
        if saved
            && absent
            && let Some(sent) = &record.sent
        {
            let p = &record.plan;
            let mut detail = ledger_detail(p, sent, None);
            detail["evidence"] = json!(
                "it was never seen on the network, and its saved slot was used by another transaction at the finalized head on every endpoint"
            );
            let _ = native::ledger(
                ctx,
                id,
                &machine_for(ctx, p),
                "gas_route",
                &sent.tx,
                &sent.attempt,
                crate::reliability::status::NOT_ON_CHAIN,
                detail,
            );
        }
    }
}

/// Remove plan files whose review window ended long ago and that were never sent
/// or are confirmed settled. `resolved` is only ever set from a receipt plus
/// Relay's final word, a reverted receipt, Relay's "delivered" for this deposit,
/// or proof that the deposit is not on the chain. Never an unconfirmed send.
/// Best effort; the caller holds both send locks.
pub fn prune(ctx: &PipelineCtx, at: i64) {
    for id in native::ids(&dir(ctx)).unwrap_or_default() {
        let Ok(record) = native::load::<Plan, Sent>(&dir(ctx), id) else {
            continue;
        };
        let done = record.sent.as_ref().is_none_or(|s| s.resolved);
        if done && record.plan.expires_at + PRUNE_AFTER_SECONDS < at {
            native::remove(&dir(ctx), id);
        }
    }
}

fn deposit_request(payer: Address, quoted: &VerifiedQuote) -> TransactionRequest {
    TransactionRequest::default()
        .with_from(payer)
        .with_to(quoted.to)
        .with_value(quoted.value)
        .with_input(quoted.data.clone())
}

/// Simulate Relay's deposit from the payer on the source network, then size its
/// gas. A deposit that would revert is refused before anything is signed.
///
/// A failed simulation says why. When the payer holds less than the quote's
/// value plus the deposit's fee, it is [`PlanError::Underfunded`] with how much
/// more the payer needs there (value + fee + the reserve it keeps − balance, all
/// Orbit's own figures). A revert with the funds there keeps its own sentence;
/// an unreachable network is [`PlanError::Transient`].
async fn simulate_and_estimate(
    source: &crate::chain::RootProvider,
    payer: Address,
    quoted: &VerifiedQuote,
    from_chain: &str,
    to_chain: &str,
) -> std::result::Result<u64, PlanError> {
    if let Err(e) = source.call(deposit_request(payer, quoted)).await {
        return Err(failed_simulation(source, payer, quoted, from_chain, to_chain, &e).await);
    }
    // An estimate that fails after the simulation passed is the network's, not
    // the deposit's: worth trying again.
    source
        .estimate_gas(deposit_request(payer, quoted))
        .await
        .map_err(|_| {
            PlanError::Transient(format!(
                "Orbit couldn't work out the cost of the gas transfer on {} just now; nothing was sent. Try again in a moment.",
                crate::kit_chain::display_name(from_chain)
            ))
        })
}

/// The node itself says the call reverted (EIP-1474 code 3, or "revert" in its
/// message). Any other error body (a rate limit, an overload, a missing header)
/// is the node's trouble, not the deposit's.
fn says_reverted(error: &alloy::transports::TransportError) -> bool {
    error
        .as_error_resp()
        .is_some_and(|p| p.code == 3 || p.message.to_ascii_lowercase().contains("revert"))
}

/// Relay's own answers that trying again can help with (unreachable,
/// interrupted, rate-limited or a server error). Its other refusals keep their
/// words as they are.
fn relay_refusal(why: String) -> PlanError {
    let transient = why.starts_with("Relay is unreachable")
        || why.starts_with("Relay's answer was interrupted")
        || why == relay::BUSY
        || why == "Relay answered HTTP 429"
        || why.starts_with("Relay answered HTTP 5");
    if transient {
        PlanError::Transient(why)
    } else {
        PlanError::Other(why)
    }
}

/// Why the deposit's simulation failed. Its fee is priced at one action's gas
/// ([`crate::setup::ACTION_GAS_UNITS`], the unit Orbit's reserves are sized in)
/// at twice today's price, the ceiling the plan itself uses, because a deposit
/// that can't be simulated can't be estimated either.
async fn failed_simulation(
    source: &crate::chain::RootProvider,
    payer: Address,
    quoted: &VerifiedQuote,
    from_chain: &str,
    to_chain: &str,
    error: &alloy::transports::TransportError,
) -> PlanError {
    let from = crate::kit_chain::display_name(from_chain);
    // The network didn't answer.
    let transient = || {
        PlanError::Transient(format!(
            "Orbit couldn't reach {from} to check the gas transfer; nothing was sent. Try again in a moment."
        ))
    };
    // It answered, but its price or fee couldn't be used.
    let unpriced = || {
        PlanError::Transient(format!(
            "Orbit couldn't work out the cost of the gas transfer on {from} just now; nothing was sent. Try again in a moment."
        ))
    };
    let (Ok(price), Ok(balance)) = (
        source.get_gas_price().await,
        source.get_balance(payer).await,
    ) else {
        return transient();
    };
    let Ok(price) = usable_price(price) else {
        return unpriced();
    };
    let Some(from_id) = crate::chain::chain_id_for(from_chain) else {
        return unpriced();
    };
    let Ok(fee) = crate::writes::protection_budget::quote_budget(
        source,
        from_id,
        crate::setup::ACTION_GAS_UNITS as u64,
        quoted.data.len(),
        price.saturating_mul(2),
    )
    .await
    else {
        return unpriced();
    };
    // The fee is one whole action's gas, more than a deposit uses, so a real
    // revert with only a little more than the value there reads as short. That
    // errs towards asking for a little more gas, never towards hiding a
    // shortfall.
    if balance < quoted.value.saturating_add(fee) {
        let reserve = gas_floor_wei(GasRole::Operator, price);
        let need = quoted
            .value
            .saturating_add(fee)
            .saturating_add(reserve)
            .saturating_sub(balance);
        return PlanError::Underfunded(Short {
            message: underfunded(from_chain, to_chain, need),
            balance,
            need,
        });
    }
    if says_reverted(error) {
        PlanError::Other(format!(
            "The gas transfer would fail on {from} right now; nothing was sent."
        ))
    } else {
        transient()
    }
}

/// The agent's wallet on the source holds too little for the deposit; `need` is
/// how much more, its reserve included.
fn underfunded(from_chain: &str, to_chain: &str, need: U256) -> String {
    format!(
        "{} then try again. Nothing was sent.",
        underfunded_read(from_chain, to_chain, need)
            .trim_end_matches('.')
            .to_owned()
            + ","
    )
}

/// The same fact for a read that sends nothing and has nothing to retry: no
/// "nothing was sent", no "try again".
pub fn underfunded_read(from_chain: &str, to_chain: &str, need: U256) -> String {
    let from = crate::kit_chain::display_name(from_chain);
    format!(
        "The agent's wallet on {from} doesn't hold enough to move gas to {}: it needs {} more there, including the small amount it always keeps for its own gas. Add it to the agent's wallet on {from}.",
        crate::kit_chain::display_name(to_chain),
        native_units(from_chain, need),
    )
}

/// The signed origin contracts for exactly this source network (never a union
/// across networks).
fn origin_contracts(routes: &RelayRoutes, from_id: u64) -> Result<Vec<Address>> {
    Ok(routes
        .contracts(from_id)
        .ok_or("The gas package Orbit uses can't move gas from that network")?
        .to_vec())
}

/// Plan one route. Reads both networks, asks Relay and simulates the
/// deposit; sends nothing.
pub async fn prepare(
    ctx: &PipelineCtx,
    routes: &RelayRoutes,
    from_chain: &str,
    to_chain: &str,
    role: Role,
    guardian: Option<Address>,
) -> Result<Value> {
    prepare_with_need(ctx, routes, from_chain, to_chain, role, guardian, None).await
}

/// [`prepare`], delivering up to the destination's stated setup need for the
/// agent's own wallet ([`route_amount`]). The need is Orbit's own funding
/// estimate there, never an agent-supplied figure; a guardian route ignores it.
pub async fn prepare_with_need(
    ctx: &PipelineCtx,
    routes: &RelayRoutes,
    from_chain: &str,
    to_chain: &str,
    role: Role,
    guardian: Option<Address>,
    stated_need: Option<U256>,
) -> Result<Value> {
    prepare_capped(
        ctx,
        routes,
        from_chain,
        to_chain,
        role,
        guardian,
        stated_need,
        None,
    )
    .await
    .map_err(PlanError::into_message)
}

/// What an approved funding-plan line allows a route: the most that may leave
/// the source and the most delivered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpendCap {
    pub max_value: U256,
    pub deliver: U256,
    /// The approved fee ceiling: the signed deposit's own worst case (its
    /// gas limit at the price it is signed at) is held at or under it.
    pub fee: Option<U256>,
}

/// [`prepare_with_need`], typed, and bounded by an approved funding-plan line
/// when `cap` is given: a quote above the line refuses
/// ([`PlanError::AboveCap`]), and the plan's own ceiling (quote plus the
/// tolerance) is held at the line's cap, so the send it makes can never exceed
/// what was approved.
#[allow(clippy::too_many_arguments)]
pub async fn prepare_capped(
    ctx: &PipelineCtx,
    routes: &RelayRoutes,
    from_chain: &str,
    to_chain: &str,
    role: Role,
    guardian: Option<Address>,
    stated_need: Option<U256>,
    cap: Option<SpendCap>,
) -> std::result::Result<Value, PlanError> {
    prepare_capped_within(
        ctx,
        routes,
        from_chain,
        to_chain,
        role,
        guardian,
        stated_need,
        None,
        cap,
        None,
    )
    .await
}

/// [`prepare_capped`], with the setup need at the ceiling for the line's
/// delivery ceiling, and the destination's price the need was read at, so both
/// are judged at one price (`None` reads it).
#[allow(clippy::too_many_arguments)]
pub async fn prepare_capped_within(
    ctx: &PipelineCtx,
    routes: &RelayRoutes,
    from_chain: &str,
    to_chain: &str,
    role: Role,
    guardian: Option<Address>,
    stated_need: Option<U256>,
    need_ceiling: Option<U256>,
    cap: Option<SpendCap>,
    dest_price: Option<u128>,
) -> std::result::Result<Value, PlanError> {
    let plan = plan_route(
        ctx,
        routes,
        from_chain,
        to_chain,
        role,
        guardian,
        stated_need,
        need_ceiling,
        true,
        cap,
        false,
        dest_price,
    )
    .await?;
    let (id, record) = native::create::<Plan, Sent>(&dir(ctx), plan)?;
    Ok(public(
        id,
        &record,
        if record.sent.is_some() {
            "sent"
        } else {
            "prepared"
        },
    ))
}

/// Why a plan could not be made, typed where a caller decides on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanError {
    /// The source can't pay this and keep the agent's own reserve there.
    Reserve(Short),
    /// The receiving wallet already has what it needs.
    NothingToSend(String),
    /// The fresh quote is above the approved funding-plan line.
    AboveCap(String),
    /// What has to arrive is already above the approved line. Relay wasn't asked.
    NeedAboveCap(String),
    /// The source can't pay Relay's deposit at all; the words say how much more
    /// it needs there.
    Underfunded(Short),
    /// The person sends the gas there themselves ([`by_hand`]).
    ByHand(String),
    /// A network read failed; trying again can help.
    Transient(String),
    Other(String),
}

/// A source too short to pay a route, in words and in figures: the payer's
/// balance there and how much more it needs (its reserve included), both
/// Orbit's own figures from the check that refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Short {
    pub message: String,
    pub balance: U256,
    pub need: U256,
}

impl std::ops::Deref for Short {
    type Target = str;
    fn deref(&self) -> &str {
        &self.message
    }
}

impl std::fmt::Display for Short {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl From<String> for Short {
    fn from(message: String) -> Self {
        Self {
            message,
            balance: U256::ZERO,
            need: U256::ZERO,
        }
    }
}

impl From<&str> for Short {
    fn from(message: &str) -> Self {
        message.to_string().into()
    }
}

impl PlanError {
    pub fn into_message(self) -> String {
        match self {
            Self::Reserve(s) | Self::Underfunded(s) => s.message,
            Self::NothingToSend(m)
            | Self::AboveCap(m)
            | Self::NeedAboveCap(m)
            | Self::ByHand(m)
            | Self::Transient(m)
            | Self::Other(m) => m,
        }
    }
}

impl From<String> for PlanError {
    fn from(m: String) -> Self {
        Self::Other(m)
    }
}

impl From<&str> for PlanError {
    fn from(m: &str) -> Self {
        Self::Other(m.to_owned())
    }
}

/// Would a route for the agent's own wallet be planned right now, with the same
/// simulation, fee and reserve checks as [`prepare`], at a price that may be a
/// minute old ([`relay_pace::price_to_offer`])? The add-network
/// stop offers the route only then. Writes and sends nothing.
pub async fn route_would_fit(
    ctx: &PipelineCtx,
    routes: &RelayRoutes,
    from_chain: &str,
    to_chain: &str,
    stated_need: Option<U256>,
    need_ceiling: Option<U256>,
) -> std::result::Result<(), PlanError> {
    plan_route(
        ctx,
        routes,
        from_chain,
        to_chain,
        Role::Operator,
        None,
        stated_need,
        need_ceiling,
        false,
        None,
        true,
        None,
    )
    .await
    .map(|_| ())
}

/// The one plan computation. `settle` also settles and prunes earlier routes
/// first (a real plan); the offer check leaves the records alone. `only_shown`:
/// nothing is planned from the result, so a kept price will do.
#[allow(clippy::too_many_arguments)]
async fn plan_route(
    ctx: &PipelineCtx,
    routes: &RelayRoutes,
    from_chain: &str,
    to_chain: &str,
    role: Role,
    guardian: Option<Address>,
    stated_need: Option<U256>,
    need_ceiling: Option<U256>,
    settle: bool,
    cap: Option<SpendCap>,
    only_shown: bool,
    dest_price: Option<u128>,
) -> std::result::Result<Plan, PlanError> {
    // Only what could be sent: pricing a plan that hands it back stores nothing.
    if role == Role::Operator && by_hand::current(ctx, to_chain).holds() {
        return Err(PlanError::ByHand(by_hand::held_words(to_chain)));
    }
    match plan_route_priced(
        ctx,
        routes,
        from_chain,
        to_chain,
        role,
        guardian,
        stated_need,
        need_ceiling,
        settle,
        cap,
        false,
        only_shown,
        dest_price,
    )
    .await?
    {
        (plan, None) => Ok(plan),
        (_, Some(short)) => Err(short),
    }
}

/// A route priced for a spending-plan line, also when the agent's wallet on the
/// source is short (the plan's Safe-paid top-up covers that). Nothing is stored.
/// A deposit that can't be simulated for want of funds is priced at one
/// action's gas at twice today's price (the rule [`failed_simulation`] uses),
/// and the value at the quote's ceiling. The second part is the refusal
/// [`prepare`] would give for the same route (`Underfunded` or `Reserve`), with
/// its figures.
pub async fn price_for_plan(
    ctx: &PipelineCtx,
    routes: &RelayRoutes,
    from_chain: &str,
    to_chain: &str,
    stated_need: Option<U256>,
    need_ceiling: Option<U256>,
    dest_price: Option<u128>,
) -> std::result::Result<(Value, Option<PlanError>), PlanError> {
    let (plan, short) = plan_route_priced(
        ctx,
        routes,
        from_chain,
        to_chain,
        Role::Operator,
        None,
        stated_need,
        need_ceiling,
        false,
        None,
        true,
        false,
        dest_price,
    )
    .await?;
    let record = Record { plan, sent: None };
    Ok((public(B256::ZERO, &record, "priced"), short))
}

#[allow(clippy::too_many_arguments)]
async fn plan_route_priced(
    ctx: &PipelineCtx,
    routes: &RelayRoutes,
    from_chain: &str,
    to_chain: &str,
    role: Role,
    guardian: Option<Address>,
    stated_need: Option<U256>,
    need_ceiling: Option<U256>,
    settle: bool,
    cap: Option<SpendCap>,
    price_only: bool,
    only_shown: bool,
    dest_price: Option<u128>,
) -> std::result::Result<(Plan, Option<PlanError>), PlanError> {
    let stated_need = stated_need.filter(|_| role == Role::Operator);
    let need_ceiling = need_ceiling
        .filter(|_| role == Role::Operator)
        .zip(stated_need)
        .map(|(c, n)| c.max(n));
    if from_chain == to_chain {
        return Err("Pick two different networks.".into());
    }
    let payer = ctx
        .operator
        .filter(|a| !a.is_zero())
        .ok_or("The agent's wallet isn't set up")?;
    let recipient = match role {
        Role::Operator => payer,
        Role::Guardian => guardian
            .filter(|g| !g.is_zero() && *g != payer)
            .ok_or("No separate guardian is set up for that network")?,
    };
    let from_id = crate::chain::chain_id_for(from_chain).ok_or("Unknown source network")?;
    let to_id = crate::chain::chain_id_for(to_chain).ok_or("Unknown destination network")?;
    // The delivered HYPE never lands on a HyperCore system address.
    crate::gas_top_up::refuse_native_to_core_system(to_id, recipient, U256::from(1u64))?;
    let contracts = origin_contracts(routes, from_id)?;
    routes
        .contracts(to_id)
        .ok_or("The gas package Orbit uses can't move gas to that network")?;
    let source = ctx
        .providers
        .get(from_chain)
        .map_err(|_| "Connect the source network first")?
        .clone();
    let dest = ctx
        .providers
        .get(to_chain)
        .map_err(|_| "Connect the destination network first")?
        .clone();
    if source
        .get_chain_id()
        .await
        .map_err(|_| PlanError::Transient("Source network unreadable".into()))?
        != from_id
        || dest
            .get_chain_id()
            .await
            .map_err(|_| PlanError::Transient("Destination network unreadable".into()))?
            != to_id
    {
        return Err("A network RPC answers for another chain".into());
    }
    let mut replaces = None;
    if settle {
        // One that may still go through is refused at the send, or below for the same wallet.
        replaces = replace_send::replaceable(ctx, from_chain, from_id, payer)
            .await
            .unwrap_or_default();
        let settled =
            earlier_blocks(ctx, Some(routes), to_id, recipient, None, replaces.as_ref()).await?;
        if let Some(_guards) = settle_guards(ctx).await {
            for id in settled {
                mark_resolved(ctx, id);
            }
            prune(ctx, now());
        }
    }
    let dest_price = usable_price(match dest_price {
        Some(price) => price,
        None => crate::setup::going_fee_per_gas(&dest)
            .await
            .map_err(|_| PlanError::Transient("Destination gas price unavailable".into()))?,
    })?;
    let gas_floor = gas_floor_wei(role.gas_role(), dest_price);
    let recipient_balance = dest
        .get_balance(recipient)
        .await
        .map_err(|_| PlanError::Transient("Destination balance unavailable".into()))?;
    let amount_out = route_amount(gas_floor, recipient_balance, stated_need);
    // The line's delivery ceiling is the setup need at the ceiling when the
    // caller has it (twice today's price, applied once to the parts priced at
    // today's price; never to fixed amounts or parts already at the ceiling).
    // Without it a need that rose between approval and send would stop the whole
    // plan. What is sent is still the need at send time.
    let deliver_cap = route_amount(
        gas_floor_wei(role.gas_role(), dest_price.saturating_mul(2)),
        recipient_balance,
        need_ceiling.or(stated_need),
    )
    .max(amount_out);
    // With a stated need the reviewed target is the balance it tops up to.
    let recipient_floor = match stated_need {
        Some(_) => recipient_balance
            .checked_add(amount_out)
            .ok_or("The amount is out of range")?,
        None => gas_floor,
    };
    if amount_out.is_zero() {
        return Err(PlanError::NothingToSend(format!(
            "{} already has enough gas on {}; nothing to send.",
            capitalized(role.words()),
            crate::kit_chain::display_name(to_chain)
        )));
    }
    // Known before Relay is asked: more has to arrive than the approved line allows.
    if cap.is_some_and(|c| amount_out > c.deliver) {
        let name = crate::kit_chain::display_name(to_chain);
        return Err(PlanError::NeedAboveCap(
            if crate::setup::fees_unusually_high(to_chain, dest_price) {
                format!(
                    "Network fees on {name} are unusually high right now, above the plan you approved."
                )
            } else {
                format!(
                    "The network fees needed on {name} are above the plan you approved right now."
                )
            },
        ));
    }
    let request = QuoteRequest {
        user: payer,
        recipient,
        origin_chain_id: from_id,
        destination_chain_id: to_id,
        amount_out,
    };
    let quoted = if only_shown {
        let price = usable_price(
            source
                .get_gas_price()
                .await
                .map_err(|_| PlanError::Transient("Source gas price unavailable".into()))?,
        )?;
        // With nothing above the agent's own reserve the answer is no at any price: Relay, which
        // answers few requests a minute, isn't asked.
        let spare = source
            .get_balance(payer)
            .await
            .map_err(|_| PlanError::Transient("Source balance unavailable".into()))?
            .saturating_sub(gas_floor_wei(GasRole::Operator, price));
        if spare.is_zero() {
            return Err(PlanError::Reserve(
                "The agent's wallet has no gas to spare on the source network.".into(),
            ));
        }
        // Less one action's gas at the plan's ceiling, for the deposit itself.
        let fee = U256::from(crate::setup::ACTION_GAS_UNITS).saturating_mul(U256::from(price * 2));
        relay_pace::price_to_offer(
            &routes.api_base,
            &contracts,
            &request,
            need_ceiling.unwrap_or(amount_out),
            spare.saturating_sub(fee),
        )
        .await
        .map_err(relay_refusal)?
    } else {
        relay::verify_quote(
            &relay::quote(&routes.api_base, &request)
                .await
                .map_err(relay_refusal)?,
            &request,
            &contracts,
        )?
    };
    let price = usable_price(
        source
            .get_gas_price()
            .await
            .map_err(|_| PlanError::Transient("Source gas price unavailable".into()))?,
    )?;
    let ceiling = price * 2;
    // What it would be signed at today: above the transfer it replaces, within the ceiling.
    let price = replaces
        .as_ref()
        .map_or(price, |r| price.max(r.least_price()));
    if price > ceiling {
        return Err(PlanError::Other(replace_send::FEE_TOO_LOW.into()));
    }
    let (gas, mut short) =
        match simulate_and_estimate(&source, payer, &quoted, from_chain, to_chain).await {
            Ok(gas) => (gas, None),
            Err(e @ PlanError::Underfunded(_)) if price_only => {
                (crate::setup::ACTION_GAS_UNITS as u64, Some(e))
            }
            Err(e) => return Err(e),
        };
    let fee_budget = crate::writes::protection_budget::quote_budget(
        &source,
        from_id,
        gas,
        quoted.data.len(),
        ceiling,
    )
    .await
    .map_err(PlanError::Transient)?;
    // What the deposit may pay at today's price, held against a line's fee ceiling below; the send
    // holds its own price against the same ceiling again.
    let fee_now = crate::writes::protection_budget::quote_budget(
        &source,
        from_id,
        gas,
        quoted.data.len(),
        price,
    )
    .await
    .map_err(PlanError::Transient)?;
    let payer_floor = gas_floor_wei(GasRole::Operator, price);
    let payer_balance = source
        .get_balance(payer)
        .await
        .map_err(|_| PlanError::Transient("Source balance unavailable".into()))?;
    // Relay's value is capped by what the payer can spend above its own floor,
    // before anything is reviewed or signed. The approved ceiling is the quote
    // plus the tolerance, and the payer's reserve is checked against that
    // ceiling. A payer that can afford only the exact quote keeps the exact
    // ceiling instead of being refused.
    let max_value = ceiling_for(quoted.value)
        .filter(|c| fits_source(payer_balance, *c, fee_budget, payer_floor))
        .unwrap_or(quoted.value);
    // What it pays today must fit the line's fee ceiling.
    if let Some(ceiling) = cap.and_then(|c| c.fee)
        && fee_now > ceiling
    {
        return Err(PlanError::AboveCap(format!(
            "Network fees to move gas to {} are now above the plan you approved.",
            crate::kit_chain::display_name(to_chain)
        )));
    }
    // Within an approved funding-plan line, never above it.
    let max_value = match cap {
        None => max_value,
        Some(cap) if within_line(quoted.value, amount_out, &cap) => max_value.min(cap.max_value),
        Some(_) => {
            return Err(PlanError::AboveCap(format!(
                "Moving gas to {} now costs more than the plan you approved.",
                crate::kit_chain::display_name(to_chain)
            )));
        }
    };
    if short.is_none() && !fits_source(payer_balance, max_value, fee_budget, payer_floor) {
        // How much more, from the figures just checked.
        let need = max_value
            .saturating_add(fee_budget)
            .saturating_add(payer_floor)
            .saturating_sub(payer_balance);
        short = Some(PlanError::Reserve(Short {
            message: format!(
                "The agent's gas on {} can't cover this and still keep the small amount it always keeps for its own gas: it needs {} more. Add it to the agent's wallet on {}, or send gas from your own wallet straight to {} on {} instead.",
                crate::kit_chain::display_name(from_chain),
                native_units(from_chain, need),
                crate::kit_chain::display_name(from_chain),
                role.words(),
                crate::kit_chain::display_name(to_chain)
            ),
            balance: payer_balance,
            need,
        }));
    }
    // A plan line is priced at the quote's ceiling whatever the payer holds now
    // (its top-up comes first).
    let max_value = if price_only {
        ceiling_for(quoted.value).unwrap_or(quoted.value)
    } else {
        max_value
    };
    let issued_at = now();
    let plan = Plan {
        from_chain: from_chain.into(),
        from_chain_id: from_id,
        to_chain: to_chain.into(),
        to_chain_id: to_id,
        payer,
        role,
        recipient,
        amount_out,
        recipient_floor,
        recipient_balance,
        max_value,
        fee_budget,
        payer_floor,
        payer_balance,
        gas_price: ceiling,
        api_base: routes.api_base.clone(),
        contracts,
        issued_at,
        expires_at: issued_at + QUOTE_SECONDS,
        stated_need,
        fee_now: Some(fee_now),
        deliver_cap: Some(deliver_cap),
        fee_ceiling: cap.and_then(|c| c.fee),
        relay_fee: quoted.relayer_fee,
        replaces,
    };
    Ok((plan, short))
}

fn capitalized(words: &str) -> String {
    let mut c = words.chars();
    c.next()
        .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
        .unwrap_or_default()
}

fn machine_for(ctx: &PipelineCtx, p: &Plan) -> String {
    ctx.settings
        .machines
        .iter()
        .find(|(_, c)| c.chain == p.from_chain)
        .map(|(n, _)| n.clone())
        .unwrap_or_else(|| p.from_chain.clone())
}

fn ledger_detail(p: &Plan, sent: &Sent, delivery: Option<Delivery>) -> Value {
    let mut detail = json!({"to_chain": p.to_chain, "to_chain_id": p.to_chain_id,
        "recipient": p.recipient, "role": p.role, "request_id": sent.quote.request_id});
    if let Some(d) = delivery {
        detail["delivery"] = json!(d);
    }
    detail
}

/// Everything a plan must still be before Orbit signs or rebroadcasts for it,
/// re-derived from live configuration rather than trusted from the file: a
/// signed route is installed and lists exactly this plan's origin contracts and
/// API; the payer is this operator; the recipient is this operator or the
/// configured guardian for that network (never a stored or agent-supplied
/// address); the networks are the named ones; the review window is the standard
/// one.
fn plan_still_authorized(
    ctx: &PipelineCtx,
    p: &Plan,
    routes: Option<&RelayRoutes>,
    guardian: Option<Address>,
) -> Result<()> {
    let routes = routes.ok_or(NO_ROUTE)?;
    const CHANGED: &str =
        "This plan no longer matches Orbit's setup; nothing was sent. Prepare it again.";
    let payer = ctx.operator.filter(|a| !a.is_zero()).ok_or(CHANGED)?;
    let recipient_ok = match p.role {
        Role::Operator => p.recipient == payer,
        Role::Guardian => guardian.is_some_and(|g| !g.is_zero() && g != payer && g == p.recipient),
    };
    if p.payer != payer
        || !recipient_ok
        || p.from_chain == p.to_chain
        || crate::chain::chain_id_for(&p.from_chain) != Some(p.from_chain_id)
        || crate::chain::chain_id_for(&p.to_chain) != Some(p.to_chain_id)
        || p.expires_at != p.issued_at + QUOTE_SECONDS
        || p.gas_price == 0
        // A setup need is only ever the agent's own wallet's, and its target is
        // exactly the reviewed balance plus the reviewed amount.
        || p.stated_need.is_some()
            && (p.role != Role::Operator
                || p.recipient_balance.checked_add(p.amount_out) != Some(p.recipient_floor))
    {
        return Err(CHANGED.into());
    }
    if routes.api_base != p.api_base
        || origin_contracts(routes, p.from_chain_id)? != p.contracts
        || routes.contracts(p.to_chain_id).is_none()
    {
        return Err(
            "The signed Relay route changed since the review; nothing was sent. Prepare the plan again."
                .into(),
        );
    }
    Ok(())
}

/// A saved signed deposit is exactly what this plan allows: Orbit's payer on
/// the source network, a verified quote's target, value and calldata, a
/// listed origin contract, at most the reviewed value and gas price.
fn sent_within_plan(p: &Plan, sent: &Sent) -> Result<()> {
    let (tx, q) = (&sent.tx, &sent.quote);
    if tx.chain != p.from_chain
        || tx.chain_id != p.from_chain_id
        || tx.from != p.payer
        || tx.to != q.to
        || tx.value != q.value
        || tx.data != q.data
        || !p.contracts.contains(&tx.to)
        || tx.value > p.max_value
        || !relay::deposit_binds(&tx.data, p.payer, q.order_id)
        || tx.gas_price > p.gas_price
        || p.replaces
            .as_ref()
            .is_some_and(|r| sent.attempt.nonce != r.nonce || tx.gas_price < r.least_price())
    {
        return Err(
            "The saved transaction differs from the reviewed plan; nothing was sent.".into(),
        );
    }
    native::validate_attempt(tx, &sent.attempt)
}

/// Send one approved route. Re-quotes within the reviewed bounds, simulates,
/// signs once with Orbit's own wallet, saves the slot before broadcasting,
/// and rebroadcasts identical bytes only, inside the review window. `routes`
/// is the signed Relay data installed now and `guardian_for` the configured
/// guardian per network: both are re-checked for a fresh signature AND for a
/// retry, so no path signs or broadcasts without them.
pub async fn send(
    ctx: PipelineCtx,
    id: B256,
    routes: Option<&RelayRoutes>,
    guardian_for: impl Fn(&str) -> Option<Address>,
    is_current: impl Fn() -> bool,
) -> Result<Value> {
    let guards: crate::writes::send_gate::SendGuards = (
        ctx.send_lock.clone().lock_owned().await,
        ctx.send_gate.lock().await.map_err(|e| e.to_string())?,
    );
    let mut record = native::load::<Plan, Sent>(&dir(&ctx), id)?;
    let p = record.plan.clone();
    plan_still_authorized(&ctx, &p, routes, guardian_for(&p.to_chain))?;
    let source = ctx
        .providers
        .get(&p.from_chain)
        .map_err(|_| "Source network unavailable")?
        .clone();
    if source
        .get_chain_id()
        .await
        .map_err(|_| "Source network unreadable")?
        != p.from_chain_id
    {
        return Err("The source network RPC answers for another chain".into());
    }
    let expired = now() > p.expires_at || now() < p.issued_at;
    if let Some(sent) = &record.sent {
        sent_within_plan(&p, sent)?;
        // A route closed as never on the chain is never broadcast again (its slot
        // belongs to another transaction), nor is one the absence table already
        // closed.
        let closed = ctx
            .indexer
            .lock()
            .map_err(|_| "The send's record can't be read; nothing was sent.")?
            .absence(&route_op(id))
            .map_err(|_| "The send's record can't be read; nothing was sent.")?
            .is_some_and(|a| a.closed_unix.is_some());
        if sent.not_on_chain || closed {
            return Ok(public(id, &record, "not_on_chain"));
        }
        // A deposit ever seen on the network counts as sent; its bytes are never
        // broadcast again.
        match route_seen(&ctx, id) {
            Ok(true) => {
                // Seen, and whether it reverted when the receipt says so. A receipt
                // that can't be read now falls back to the ledger row the status
                // read wrote, else stays unknown.
                let mined = match crate::heap_future::on_heap(|| source_outcome(&ctx, id, &p, sent))
                    .await
                {
                    Some(ok) => Some(ok),
                    None => ledger_outcome(&ctx, id),
                };
                let mut value = public(id, &record, "sent");
                value["source_confirmed"] = json!(mined);
                note_failed(&ctx, id, &mut value);
                return Ok(value);
            }
            Ok(false) => {}
            Err(()) => {
                return Err("The send's record can't be read; nothing was sent.".into());
            }
        }
        // The retry's receipt read is a sighting as well.
        let mined = crate::heap_future::on_heap(|| source_outcome(&ctx, id, &p, sent)).await;
        if mined.is_some() || sent.attempt.broadcasts >= native::MAX_BROADCASTS {
            // A receipt says whether it landed; out of retries and unseen is not
            // known either way (`null`).
            let mut value = public(id, &record, "sent");
            value["source_confirmed"] = json!(mined);
            note_failed(&ctx, id, &mut value);
            return Ok(value);
        }
        if expired {
            return Err(WINDOW_PASSED.into());
        }
        // The same bytes don't go out again either.
        by_hand::may_send(&ctx, &p)?;
        native::can_broadcast(&ctx)?;
    } else {
        if expired {
            return Err(
                "This plan has expired; prepare it again so the user can review fresh figures."
                    .into(),
            );
        }
        // Under both send locks, like setting it: nothing is signed once it is set.
        by_hand::may_send(&ctx, &p)?;
        native::can_broadcast(&ctx)?;
        // Under the send lock already.
        for settled in crate::heap_future::on_heap(|| {
            earlier_blocks(
                &ctx,
                routes,
                p.to_chain_id,
                p.recipient,
                Some(id),
                p.replaces.as_ref(),
            )
        })
        .await?
        {
            mark_resolved(&ctx, settled);
        }
        let dest = ctx
            .providers
            .get(&p.to_chain)
            .map_err(|_| "Destination network unavailable")?;
        if dest
            .get_chain_id()
            .await
            .map_err(|_| "Destination network unreadable")?
            != p.to_chain_id
        {
            return Err("The destination network RPC answers for another chain".into());
        }
        let dest_price = usable_price(
            crate::heap_future::on_heap(|| crate::setup::going_fee_per_gas(&dest))
                .await
                .map_err(|_| "Destination gas price unavailable")?,
        )?;
        let balance = dest
            .get_balance(p.recipient)
            .await
            .map_err(|_| "Destination balance unavailable")?;
        // Never more than the reviewed amount, the reviewed floor, or the floor at
        // today's price. A setup-need plan tops up to its reviewed target, still
        // never above the reviewed amount.
        let floor = match p.stated_need {
            Some(_) => p.recipient_floor,
            None => p
                .recipient_floor
                .min(gas_floor_wei(p.role.gas_role(), dest_price)),
        };
        let still_needed = shortfall(floor, balance).min(p.amount_out);
        if still_needed.is_zero() {
            return Ok(public(id, &record, "already_funded"));
        }
        let request = QuoteRequest {
            user: p.payer,
            recipient: p.recipient,
            origin_chain_id: p.from_chain_id,
            destination_chain_id: p.to_chain_id,
            amount_out: still_needed,
        };
        let quoted = relay::verify_quote(
            &crate::heap_future::on_heap(|| relay::quote(&p.api_base, &request)).await?,
            &request,
            &p.contracts,
        )?;
        // The reviewed cap, before anything is signed.
        if !within_review(quoted.value, quoted.amount_out, p.max_value, p.amount_out) {
            return Err(
                "Relay's price went up since the review; nothing was sent. Prepare the plan again."
                    .into(),
            );
        }
        let price = usable_price(
            source
                .get_gas_price()
                .await
                .map_err(|_| "Source gas price unavailable")?,
        )?;
        // The approved ceiling is twice the price at review: gas may rise up to it.
        if price > p.gas_price {
            return Err(
                "Network fees rose since the review; nothing was sent. Prepare the plan again."
                    .into(),
            );
        }
        let price = p
            .replaces
            .as_ref()
            .map_or(price, |r| price.max(r.least_price()));
        if price > p.gas_price {
            return Err(replace_send::FEE_TOO_LOW.into());
        }
        let gas = crate::heap_future::on_heap(|| {
            simulate_and_estimate(&source, p.payer, &quoted, &p.from_chain, &p.to_chain)
        })
        .await
        .map_err(PlanError::into_message)?;
        // One read, at the price this deposit is signed at.
        let calldata = u64::try_from(quoted.data.len()).map_err(|_| "Relay's data is too long")?;
        let fees = crate::heap_future::on_heap(|| {
            crate::writes::protection_budget::fee_bounds(
                &source,
                p.from_chain_id,
                gas,
                price,
                calldata,
            )
        })
        .await?;
        let balance = source
            .get_balance(p.payer)
            .await
            .map_err(|_| "Source balance unavailable")?;
        // An approved line's fee ceiling binds the signed deposit's worst case.
        if p.fee_ceiling.is_some_and(|ceiling| fees.buffered > ceiling) {
            return Err(FEE_ABOVE_PLAN.into());
        }
        // Two different refusals, never joined: a fee that moved above the
        // reviewed budget (Base's data fee moves block to block) is not a
        // shortage, and saying it was would ask for gas that is not needed.
        let reserve = gas_floor_wei(GasRole::Operator, price);
        if !fits_source(balance, quoted.value, fees.buffered, reserve) {
            return Err(gas_short(
                &p.from_chain,
                balance,
                quoted.value,
                fees.buffered,
                reserve,
            ));
        }
        // The budget was worked out with a buffer, so today's fee is held against it without one:
        // compared with the buffer on both sides, any rise at all would refuse.
        if fees.present > p.fee_budget {
            return Err(FEE_ROSE_SINCE_REVIEW.into());
        }
        let wallet = ctx
            .wallet
            .clone()
            .ok_or("The agent's wallet is unavailable")?;
        let endpoint = ctx
            .settings
            .rpc_urls
            .get(&p.from_chain)
            .and_then(|e| e.primary())
            .ok_or("Source RPC unavailable")?;
        let row = route_op(id);
        let nonce = crate::heap_future::on_heap(|| {
            replace_send::number_for(
                &ctx,
                &p.from_chain,
                p.from_chain_id,
                p.payer,
                p.replaces.as_ref(),
                &row,
            )
        })
        .await?;
        let tx = NativeTx {
            chain: p.from_chain.clone(),
            chain_id: p.from_chain_id,
            from: p.payer,
            to: quoted.to,
            value: quoted.value,
            data: quoted.data.clone(),
            gas_limit: gas,
            gas_price: price,
        };
        let attempt =
            crate::heap_future::on_heap(|| native::sign(wallet, endpoint, &tx, nonce)).await?;
        if !is_current() {
            return Err("Orbit's configuration changed before sending; nothing was sent.".into());
        }
        let fresh = Sent {
            quote: quoted,
            tx,
            attempt,
            resolved: false,
            not_on_chain: false,
        };
        sent_within_plan(&p, &fresh)?;
        record.sent = Some(fresh);
    }
    if !is_current() {
        return Err("Orbit's configuration changed before sending; nothing was sent.".into());
    }
    // Pause or dev mode can be set while the quote and simulation were in
    // flight: look again immediately before the broadcast, on both paths.
    native::can_broadcast(&ctx)?;
    let sent = record.sent.as_mut().ok_or("Nothing to send")?;
    sent.attempt.broadcasts += 1;
    // The signed bytes and the slot marker are saved before the broadcast, so a
    // lost response is retried with identical bytes and the cancel's slot check
    // sees this send at its nonce.
    native::save(&dir(&ctx), id, &record)?;
    let sent = record.sent.clone().ok_or("Nothing to send")?;
    let machine = machine_for(&ctx, &p);
    let detail = ledger_detail(&p, &sent, None);
    native::ledger(
        &ctx,
        id,
        &machine,
        "gas_route",
        &sent.tx,
        &sent.attempt,
        crate::reliability::status::SEND_UNCONFIRMED,
        detail.clone(),
    )?;
    native::audit_send_requested(
        &ctx,
        "send_prepared_gas",
        &machine,
        id,
        sent.attempt.tx_hash,
    );
    let task = crate::writes::send_gate::spawn_guarded_send(guards, async move {
        let outcome =
            crate::heap_future::on_heap(|| native::broadcast(&source, &sent.attempt)).await;
        native::audit_send_outcome(
            &ctx,
            "send_prepared_gas",
            &machine,
            id,
            sent.attempt.tx_hash,
            outcome,
        );
        let persisted = native::ledger(
            &ctx,
            id,
            &machine,
            "gas_route",
            &sent.tx,
            &sent.attempt,
            if outcome == "submitted" {
                crate::reliability::status::PENDING
            } else {
                crate::reliability::status::SEND_UNCONFIRMED
            },
            detail,
        );
        let mut value = public(id, &record, outcome);
        if persisted.is_err() {
            value["activity_update_unverified"] = true.into();
        }
        value
    });
    task.await
        .map(|(value, _guards)| value)
        .map_err(|_| "The send's outcome is unverified; check get_gas_send_status.".into())
}

/// The activity row already says this. Orbit looks by itself again and again,
/// and a row written anew moves to the top of the activity.
fn already_written(ctx: &PipelineCtx, id: B256, landed: bool, delivery: Delivery) -> bool {
    ledger_outcome(ctx, id) == Some(landed) && written_delivery(ctx, id) == Some(json!(delivery))
}

/// A send that finds its deposit landed doesn't ask Relay again. If Relay called
/// it failed the last time, the answer says so: landed alone would read as done.
/// Whether the wait is over is only the status read's to say.
fn note_failed(ctx: &PipelineCtx, id: B256, value: &mut Value) {
    if value["source_confirmed"] == true && failed_since(ctx, id).is_some() {
        value["delivery"] = json!(Delivery::Failed);
    }
}

/// Plain status: prepared, sent, confirmed on the source and Relay's
/// delivery. Each read polls Relay once; the ledger row follows the source
/// receipt and records Relay's last word.
pub async fn status(ctx: &PipelineCtx, routes: Option<&RelayRoutes>, id: B256) -> Result<Value> {
    let mut record = native::load::<Plan, Sent>(&dir(ctx), id)?;
    let p = &record.plan;
    let Some(sent) = &record.sent else {
        return Ok(public(
            id,
            &record,
            if now() > p.expires_at {
                "expired"
            } else {
                "prepared"
            },
        ));
    };
    sent_within_plan(p, sent)?;
    let mined = landed(ctx, id, source_outcome(ctx, id, p, sent).await);
    let delivery = if mined != Some(false) && !sent.not_on_chain {
        followed_delivery(ctx, routes, id, sent, mined).await
    } else {
        Delivery::Unknown
    };
    let wait_over =
        delivery == Delivery::Failed && (sent.resolved || failed_wait_over(ctx, id, p.role));
    if mined.is_none() && delivery == Delivery::Delivered {
        note_relay_sighting(ctx, id);
    }
    // Proven never on the source network: a resolved route reports its real
    // state and is never re-judged.
    if mined.is_none()
        && delivery != Delivery::Delivered
        && (sent.not_on_chain || !sent.resolved)
        && source_absent(ctx, routes, id, sent).await
    {
        if !sent.not_on_chain
            && let Some(_guards) = settle_guards(ctx).await
        {
            mark_resolved(ctx, id);
            if let Ok(saved) = native::load::<Plan, Sent>(&dir(ctx), id) {
                record = saved;
            }
        }
        let mut value = public(id, &record, "not_on_chain");
        value["source_confirmed"] = json!(false);
        value["status_line"] = json!(if replace_send::earlier_went_through(
            ctx,
            &record.plan.from_chain,
            record.plan.replaces.as_ref()
        )
        .await
        {
            replace_send::EARLIER_WENT_THROUGH
        } else {
            NOT_ON_CHAIN
        });
        value["next"] =
            json!("Tell the user the status_line. Nothing more to track for this plan.");
        return Ok(value);
    }
    let waiting_line = format!(
        "Relay couldn't deliver this yet. It may still arrive or be refunded to the agent's wallet. To lower the risk of sending it twice, Orbit waits {} before planning another; check again later.",
        failed_wait_words(p.role)
    );
    // No sign of it: the transfer it replaces went through instead, or it can be replaced itself.
    let unseen = mined.is_none()
        && !sent.resolved
        && matches!(delivery, Delivery::Unknown | Delivery::Waiting);
    let replaced_in_turn =
        unseen && replace_send::earlier_went_through(ctx, &p.from_chain, p.replaces.as_ref()).await;
    let can_be_replaced = unseen
        && !replaced_in_turn
        && now() > p.expires_at
        && route_seen(ctx, id) == Ok(false)
        && replace_send::replaceable(ctx, &p.from_chain, p.from_chain_id, p.payer)
            .await
            .is_ok_and(|r| r.is_some_and(|r| r.hashes.contains(&sent.attempt.tx_hash)));
    let unsure = replace_send::unseen_words(ctx, &format!("gas_route:{id}"), UNCONFIRMED);
    let line = match (mined, delivery) {
        (Some(false), _) => {
            "The deposit on the source network failed; nothing was moved. Prepare a new plan."
        }
        (_, Delivery::Delivered) => "Delivered. The gas has arrived on the destination network.",
        // Without the deposit's receipt, Relay's own word is said plainly;
        // the route waits for the receipt before it is settled.
        (None, Delivery::Refunded) => {
            "Relay reports it couldn't deliver this and refunded the agent's wallet. Orbit is still confirming the deposit; check again shortly."
        }
        (None, Delivery::Failed | Delivery::FailedForGood) => {
            "Relay reports this transfer failed. Orbit is still confirming the deposit; check again shortly."
        }
        (None, _) if replaced_in_turn => replace_send::EARLIER_WENT_THROUGH,
        (None, _) if can_be_replaced => replace_send::CAN_BE_REPLACED,
        (None, _) => unsure.0.as_str(),
        (Some(true), Delivery::Refunded) => {
            "Relay couldn't deliver it and refunded the agent's wallet on the source network."
        }
        (Some(true), Delivery::Failed) if wait_over => {
            "Relay hasn't delivered this transfer or refunded it. It still can, but Orbit no longer waits for it: check both balances first, then prepare a new plan if gas is still needed."
        }
        (Some(true), Delivery::Failed) => waiting_line.as_str(),
        (Some(true), Delivery::FailedForGood) => FAILED_FOR_GOOD,
        (Some(true), _) => "Sent. Relay is still delivering it; check again shortly.",
    };
    // Relay's "delivered" without a receipt: executed.
    let executed = mined.or((delivery == Delivery::Delivered).then_some(true));
    if let Some(ok) = executed
        && !already_written(ctx, id, ok, delivery)
    {
        // Best effort: the row follows the receipt (or Relay's "delivered");
        // a failed write changes nothing the user sees here.
        let _ = native::ledger(
            ctx,
            id,
            &machine_for(ctx, p),
            "gas_route",
            &sent.tx,
            &sent.attempt,
            if ok {
                crate::reliability::status::EXECUTED
            } else {
                crate::reliability::status::REVERTED
            },
            ledger_detail(p, sent, Some(delivery)),
        );
    }
    if terminal(mined, delivery)
        && !sent.resolved
        // Written under both send locks (re-loaded inside them), never racing a
        // send's own update of this record in any process.
        && let Some(_guards) = settle_guards(ctx).await
    {
        mark_resolved(ctx, id);
        if let Ok(saved) = native::load::<Plan, Sent>(&dir(ctx), id) {
            record = saved;
        }
    }
    let mut value = public(id, &record, "sent");
    value["source_confirmed"] = json!(mined);
    value["delivery"] = json!(delivery);
    if delivery == Delivery::Failed {
        value["failed_wait_over"] = json!(wait_over);
    }
    value["status_line"] = json!(line);
    if can_be_replaced {
        value["can_be_replaced"] = json!(true);
    }
    value["next"] = json!(match (mined, delivery) {
        (None, _) if can_be_replaced =>
            "Tell the user the status_line. If they still want it, call prepare_gas_route from the same network again and show them the new plan; it needs their approval like any other.",
        (None, Delivery::Delivered) =>
            "Tell the user the status_line. Nothing more to track for this plan.",
        (None, Delivery::Pending | Delivery::Waiting | Delivery::Unknown) if !replaced_in_turn =>
            unsure.1,
        (
            Some(true),
            Delivery::Pending | Delivery::Waiting | Delivery::Unknown | Delivery::Failed,
        )
        | (None, _) => "Tell the user the status_line. Call get_gas_send_status again later.",
        _ => "Tell the user the status_line. Nothing more to track for this plan.",
    });
    Ok(value)
}

#[cfg(test)]
#[path = "spend_cap_tests.rs"]
mod spend_cap_tests;

#[cfg(test)]
#[path = "plan_reason_tests.rs"]
mod plan_reason_tests;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn the_delivered_amount_is_the_floor_shortfall_and_the_source_keeps_its_floor() {
        assert_eq!(
            shortfall(U256::from(100u64), U256::from(30u64)),
            U256::from(70u64)
        );
        assert_eq!(
            shortfall(U256::from(100u64), U256::from(130u64)),
            U256::ZERO
        );
        // balance 100 = value 60 + fee 10 + floor 30: exactly fits.
        assert!(fits_source(
            U256::from(100u64),
            U256::from(60u64),
            U256::from(10u64),
            U256::from(30u64)
        ));
        assert!(!fits_source(
            U256::from(99u64),
            U256::from(60u64),
            U256::from(10u64),
            U256::from(30u64)
        ));
        assert!(
            !fits_source(U256::MAX, U256::MAX, U256::from(1u64), U256::ZERO),
            "overflow never fits"
        );
    }

    #[test]
    fn a_fresh_quote_may_cost_less_never_more_and_never_deliver_more() {
        let plan_cap = U256::from(1_000u64);
        let reviewed_out = U256::from(500u64);
        assert!(within_review(
            U256::from(990u64),
            U256::from(500u64),
            plan_cap,
            reviewed_out
        ));
        assert!(!within_review(
            U256::from(1_001u64),
            U256::from(500u64),
            plan_cap,
            reviewed_out
        ));
        assert!(
            !within_review(
                U256::from(900u64),
                U256::from(501u64),
                plan_cap,
                reviewed_out
            ),
            "delivering more than reviewed is refused"
        );
    }

    #[test]
    fn an_unresolved_route_to_the_same_wallet_blocks_a_new_plan() {
        let to = Address::repeat_byte(5);
        assert!(
            !blocks_new_plan(999, to, 999, to, Some(false), Delivery::Unknown, false),
            "a reverted deposit moved nothing and resolves the earlier route"
        );
        assert!(blocks_new_plan(
            999,
            to,
            999,
            to,
            Some(true),
            Delivery::Pending,
            false
        ));
        assert!(blocks_new_plan(
            999,
            to,
            999,
            to,
            Some(true),
            Delivery::Unknown,
            false
        ));
        assert!(!blocks_new_plan(
            999,
            to,
            999,
            to,
            Some(true),
            Delivery::Delivered,
            false
        ));
        assert!(!blocks_new_plan(
            999,
            to,
            999,
            to,
            Some(true),
            Delivery::Refunded,
            false
        ));
        // "Failed" can still turn into gas or a refund: it blocks until the wait is
        // over and is never the end. Failed for good is.
        let failed = |over| blocks_new_plan(999, to, 999, to, Some(true), Delivery::Failed, over);
        assert!(failed(false) && !failed(true));
        assert!(!terminal(Some(true), Delivery::Failed));
        assert!(!blocks_new_plan(
            999,
            to,
            999,
            to,
            Some(true),
            Delivery::FailedForGood,
            false
        ));
        assert!(terminal(Some(true), Delivery::FailedForGood));
        for d in [Delivery::Pending, Delivery::Waiting, Delivery::Unknown] {
            assert!(
                blocks_new_plan(999, to, 999, to, Some(true), d, true),
                "{d:?}: only a failed word ever stops waiting"
            );
        }
        assert!(
            !blocks_new_plan(999, to, 1, to, None, Delivery::Pending, false),
            "another network"
        );
        assert!(
            !blocks_new_plan(
                999,
                to,
                999,
                Address::repeat_byte(6),
                None,
                Delivery::Pending,
                false
            ),
            "another wallet"
        );
        assert!(
            blocks_new_plan(999, to, 999, to, None, Delivery::Unknown, false),
            "an unreadable receipt is not resolved"
        );
        // Relay's "delivered" is positive evidence the deposit executed, even
        // without its receipt.
        assert!(!blocks_new_plan(
            999,
            to,
            999,
            to,
            None,
            Delivery::Delivered,
            false
        ));
        assert!(terminal(None, Delivery::Delivered));
        // Refunded or failed without the receipt: shown plainly, still waits.
        for d in [
            Delivery::Refunded,
            Delivery::Failed,
            Delivery::FailedForGood,
            Delivery::Pending,
        ] {
            assert!(blocks_new_plan(999, to, 999, to, None, d, true), "{d:?}");
            assert!(!terminal(None, d), "{d:?}");
        }
    }

    #[test]
    fn a_route_plan_refuses_unknown_fields() {
        let plan = Plan {
            from_chain: "base".into(),
            from_chain_id: 8453,
            to_chain: "hyperevm".into(),
            to_chain_id: 999,
            payer: Address::repeat_byte(1),
            role: Role::Operator,
            recipient: Address::repeat_byte(1),
            amount_out: U256::from(5u64),
            recipient_floor: U256::from(9u64),
            recipient_balance: U256::from(4u64),
            max_value: U256::from(7u64),
            fee_budget: U256::from(1u64),
            payer_floor: U256::from(3u64),
            payer_balance: U256::from(20u64),
            gas_price: 2,
            api_base: "https://relay.example".into(),
            contracts: vec![Address::repeat_byte(0x11)],
            issued_at: 1,
            expires_at: 301,
            stated_need: None,
            fee_now: None,
            deliver_cap: None,
            fee_ceiling: None,
            relay_fee: None,
            replaces: None,
        };
        let mut value = serde_json::to_value(&plan).unwrap();
        assert_eq!(serde_json::from_value::<Plan>(value.clone()).unwrap(), plan);
        value["extra"] = serde_json::json!(1);
        assert!(serde_json::from_value::<Plan>(value).is_err());
    }

    // ── End to end against local stubs (no network) ────────────────────

    use crate::chain::ProvidersExt as _;
    use alloy::{
        consensus::{Transaction as _, TxEnvelope},
        eips::Decodable2718 as _,
        primitives::Bytes,
        signers::local::PrivateKeySigner,
    };
    use std::sync::{Arc, Mutex};

    pub(crate) const DEPOSIT: Address = Address::repeat_byte(0x11);
    const HYPER_DEPOSIT: Address = Address::repeat_byte(0x12);
    pub(crate) const BASE_PRICE: u128 = 1_000_000_000;
    pub(crate) const HYPER_PRICE: u128 = 100_000_000;

    #[derive(Default)]
    struct Chain {
        id: u64,
        price: u128,
        payer_balance: U256,
        recipient_balance: U256,
        calls: usize,
        sends: Vec<Bytes>,
        mined: Option<bool>,
        latest_nonce: u128,
        receipt_error: bool,
        /// The `finalized` head and the payer's nonce there
        finalized_head: u128,
        finalized_nonce: Option<u128>,
        /// The transaction index has the deposit (seen on the network) even
        /// while the receipt read says nothing.
        indexed: bool,
        /// Block 0x10 lists the deposit.
        block_lists_deposit: bool,
        last_raw: Option<Bytes>,
        /// The gas estimate (0: the usual 40,000).
        gas_estimate: u128,
        data_fee: u128,
        /// Relay's deposit simulation fails with this error.
        call_error: Option<String>,
        /// The simulation refuses a value above the payer's balance, as a node does.
        call_checks_value: bool,
        /// Balance reads fail.
        balance_error: bool,
        /// The deposit simulation's answer can't be read (a transport error, not a
        /// node's error body).
        call_garbled: bool,
        /// The pending nonce counts what was sent.
        nonce_follows_sends: bool,
    }

    #[derive(Default)]
    struct Stub {
        on_quote: Option<Box<dyn Fn() + Send>>,
        base: Chain,
        hyper: Chain,
        payer: Address,
        relay_value: U256,
        /// Relay's own fee inside the value, when the quote states it.
        relay_fee: Option<U256>,
        relay_status: String,
        /// Why Relay says it couldn't refund, when its status names it.
        relay_refund_reason: Value,
        /// How often Relay was asked for a status.
        status_reads: usize,
        /// The Relay address (its first path part) that doesn't know our request.
        unknown_at: Option<String>,
        quotes: usize,
        /// What each quote asked Relay to deliver.
        asked_out: Vec<String>,
    }

    type Shared = Arc<Mutex<Stub>>;

    /// A deposit simulation or balance read that fails.
    fn failing_call(s: &Stub, which: &str, req: &Value) -> Option<String> {
        let chain = if which == "base" { &s.base } else { &s.hyper };
        match req["method"].as_str()? {
            "eth_getBalance" if chain.balance_error => Some("upstream unavailable".into()),
            "eth_call" => {
                let tx = &req["params"][0];
                let to: Address = tx["to"].as_str()?.parse().ok()?;
                if to != DEPOSIT {
                    return None;
                }
                let value = tx["value"]
                    .as_str()
                    .and_then(|v| U256::from_str_radix(v.trim_start_matches("0x"), 16).ok())
                    .unwrap_or_default();
                chain.call_error.clone().or_else(|| {
                    (chain.call_checks_value && value > chain.payer_balance)
                        .then(|| "insufficient funds for gas * price + value".into())
                })
            }
            _ => None,
        }
    }

    fn rpc_answer(s: &mut Stub, which: &str, req: &Value) -> Value {
        let payer = s.payer;
        let chain = if which == "base" {
            &mut s.base
        } else {
            &mut s.hyper
        };
        let word = |n: u128| json!(format!("0x{n:x}"));
        match req["method"].as_str().unwrap() {
            "eth_chainId" => word(chain.id as u128),
            "eth_gasPrice" => word(chain.price),
            "eth_blockNumber" => word(chain.finalized_head.max(0x10)),
            // No contract has code here.
            "eth_getCode" => json!("0x"),
            // Ten blocks whose base fee and tip add up to the gas price, as on Base.
            "eth_feeHistory" => {
                let tip = chain.price / 10;
                json!({"oldestBlock": "0x1", "gasUsedRatio": vec![0.5; 10],
                    "baseFeePerGas": vec![word(chain.price - tip); 11],
                    "reward": vec![vec![word(tip)]; 10]})
            }
            "eth_getBalance" => {
                let who: Address = req["params"][0].as_str().unwrap().parse().unwrap();
                let b = if which == "base" && who == payer {
                    chain.payer_balance
                } else {
                    chain.recipient_balance
                };
                json!(format!("0x{b:x}"))
            }
            "eth_call" => {
                chain.calls += 1;
                let tx = &req["params"][0];
                let input = tx["input"].as_str().or_else(|| tx["data"].as_str());
                let asks = alloy::primitives::keccak256("getL1FeeUpperBound(uint256)");
                let data_fee = input
                    .and_then(|i| i.parse::<Bytes>().ok())
                    .is_some_and(|i| i.starts_with(&asks[..4]));
                json!(format!(
                    "0x{:064x}",
                    if data_fee { chain.data_fee } else { 0 }
                ))
            }
            "eth_estimateGas" => word(if chain.gas_estimate == 0 {
                40_000
            } else {
                chain.gas_estimate
            }),
            "eth_getTransactionCount" => {
                if req["params"][1] == "latest" {
                    word(chain.latest_nonce)
                } else if req["params"][1] == "finalized" {
                    word(chain.finalized_nonce.unwrap_or(7))
                } else if chain.nonce_follows_sends {
                    word(7 + chain.sends.len() as u128)
                } else {
                    word(7)
                }
            }
            "eth_getTransactionByHash" => {
                if chain.mined.is_some() || chain.indexed {
                    json!({"hash": req["params"][0], "blockNumber": "0x10"})
                } else {
                    Value::Null
                }
            }
            "eth_getBlockByNumber" => {
                let deposit = chain
                    .last_raw
                    .as_ref()
                    .map(alloy::primitives::keccak256)
                    .filter(|_| chain.block_lists_deposit);
                let txs: Vec<B256> = deposit.into_iter().collect();
                if req["params"][0] == "finalized" {
                    json!({"number": format!("0x{:x}", chain.finalized_head),
                        "hash": B256::repeat_byte(9), "transactions": []})
                } else {
                    json!({"number": req["params"][0], "hash": B256::repeat_byte(6),
                        "transactions": txs})
                }
            }
            "eth_sendRawTransaction" => {
                let raw: Bytes = req["params"][0].as_str().unwrap().parse().unwrap();
                let hash = alloy::primitives::keccak256(&raw);
                chain.last_raw = Some(raw.clone());
                chain.sends.push(raw);
                json!(hash)
            }
            "eth_getTransactionReceipt" => match chain.mined {
                None => Value::Null,
                Some(ok) => json!({"transactionHash": req["params"][0],
                    "transactionIndex": "0x0", "blockHash": B256::repeat_byte(5),
                    "blockNumber": "0x10", "from": payer, "to": DEPOSIT,
                    "cumulativeGasUsed": "0x5208", "gasUsed": "0x5208",
                    "contractAddress": null, "logs": [],
                    "logsBloom": format!("0x{}", "00".repeat(256)),
                    "status": if ok { "0x1" } else { "0x0" },
                    "effectiveGasPrice": "0x3b9aca00", "type": "0x0"}),
            },
            method => panic!("unexpected RPC {method}"),
        }
    }

    /// Relay's live answer shape (placeholders only), built from Orbit's own
    /// request so only the stub's `relay_value` is Relay's choice.
    fn relay_answer(req: &Value, value: U256) -> Value {
        let user: Address = req["user"].as_str().unwrap().parse().unwrap();
        let order = B256::repeat_byte(0x66);
        let mut data = vec![0x49, 0x29, 0x0c, 0x1c];
        data.extend_from_slice(B256::left_padding_from(user.as_slice()).as_slice());
        data.extend_from_slice(order.as_slice());
        let value = value.to_string();
        json!({
            "steps": [{"kind": "transaction", "requestId": B256::repeat_byte(0x77),
                "items": [{"data": {"from": user, "to": DEPOSIT, "chainId": 8453,
                    "value": value, "data": Bytes::from(data)}}]}],
            "details": {"recipient": req["recipient"],
                "currencyIn": {"amount": value, "currency": {"chainId": 8453, "address": Address::ZERO}},
                "currencyOut": {"amount": req["amount"], "currency": {"chainId": 999, "address": Address::ZERO}}},
            "protocol": {"v2": {"orderId": order, "paymentDetails":
                {"depository": DEPOSIT, "currency": Address::ZERO, "amount": value}}}
        })
    }

    pub(crate) struct Fixture {
        _dir: tempfile::TempDir,
        pub(crate) ctx: PipelineCtx,
        pub(crate) routes: RelayRoutes,
        stub: Shared,
        server: tokio::task::JoinHandle<()>,
        /// The service the fixture came from, for tool-level tests.
        pub(crate) service: crate::tools::Service,
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            self.server.abort();
        }
    }
    impl Fixture {
        /// Relay's next quoted value.
        pub(crate) fn set_relay_value(&self, value: U256) {
            self.stub.lock().unwrap().relay_value = value;
        }
        /// Relay's word on every request, and the source's receipt.
        pub(crate) fn set_relay_status(&self, word: &str, mined: Option<bool>) {
            let mut s = self.stub.lock().unwrap();
            s.relay_status = word.into();
            s.base.mined = mined;
        }
        /// Why Relay says it couldn't refund.
        pub(crate) fn set_relay_refund_reason(&self, why: &str) {
            self.stub.lock().unwrap().relay_refund_reason = json!(why);
        }
        /// The Relay address (its path) that doesn't know any request.
        pub(crate) fn unknown_at(&self, relay: Option<&str>) {
            self.stub.lock().unwrap().unknown_at = relay.map(str::to_owned);
        }
        /// How often Relay was asked for a status.
        pub(crate) fn status_reads(&self) -> usize {
            self.stub.lock().unwrap().status_reads
        }
        /// Relay's own fee inside its next quoted value.
        pub(crate) fn set_relay_fee(&self, fee: Option<U256>) {
            self.stub.lock().unwrap().relay_fee = fee;
        }
        /// The source network's gas estimate.
        pub(crate) fn set_base_gas_estimate(&self, gas: u128) {
            self.stub.lock().unwrap().base.gas_estimate = gas;
        }
        /// The source network's gas price.
        pub(crate) fn set_base_price(&self, price: u128) {
            self.stub.lock().unwrap().base.price = price;
        }
        /// What Base's fee oracle says the deposit's data costs.
        pub(crate) fn set_base_data_fee(&self, fee: u128) {
            self.stub.lock().unwrap().base.data_fee = fee;
        }
        /// The agent's balance on the source network.
        pub(crate) fn set_base_payer_balance(&self, balance: U256) {
            self.stub.lock().unwrap().base.payer_balance = balance;
        }
        /// What was broadcast on the source network.
        pub(crate) fn base_send_count(&self) -> usize {
            self.stub.lock().unwrap().base.sends.len()
        }
        /// The destination network's gas price.
        pub(crate) fn set_dest_price(&self, price: u128) {
            self.stub.lock().unwrap().hyper.price = price;
        }
        /// How Relay's deposit simulation and the balance read on the source fail.
        pub(crate) fn set_base_call_failure(
            &self,
            error: Option<&str>,
            checks_value: bool,
            balance_error: bool,
        ) {
            let base = &mut self.stub.lock().unwrap().base;
            base.call_error = error.map(str::to_owned);
            base.call_checks_value = checks_value;
            base.balance_error = balance_error;
        }
        /// Every deposit is mined as soon as it is broadcast.
        pub(crate) fn mine_base_sends(&self) {
            self.stub.lock().unwrap().base.mined = Some(true);
        }
        /// The source network counts each broadcast in the pending nonce.
        pub(crate) fn count_base_sends_in_the_nonce(&self) {
            self.stub.lock().unwrap().base.nonce_follows_sends = true;
        }
        /// The deposit simulation's answer is unreadable.
        pub(crate) fn set_base_call_garbled(&self) {
            self.stub.lock().unwrap().base.call_garbled = true;
        }
    }

    pub(crate) async fn fixture() -> Fixture {
        use axum::{
            Json, Router,
            extract::{Path, State},
            routing::{get, post},
        };
        let dir = tempfile::tempdir().unwrap();
        let service = crate::tools::tests::offline_service(dir.path()).await;
        let mut ctx = service.pipeline_snapshot();
        let signer = PrivateKeySigner::random();
        let stub: Shared = Arc::new(Mutex::new(Stub {
            base: Chain {
                id: 8453,
                price: BASE_PRICE,
                latest_nonce: 7,
                payer_balance: U256::from(10u128.pow(18)),
                ..Default::default()
            },
            hyper: Chain {
                id: 999,
                price: HYPER_PRICE,
                recipient_balance: U256::from(10u128.pow(14)),
                ..Default::default()
            },
            payer: signer.address(),
            relay_value: U256::from(10u128.pow(15)),
            relay_fee: None,
            relay_status: "waiting".into(),
            relay_refund_reason: Value::Null,
            status_reads: 0,
            unknown_at: None,
            quotes: 0,
            asked_out: Vec::new(),
            on_quote: None,
        }));
        let app =
            Router::new()
                .route(
                    "/rpc/{chain}",
                    post(
                        |State(s): State<Shared>,
                         Path(chain): Path<String>,
                         Json(req): Json<Value>| async move {
                            let mut s = s.lock().unwrap();
                            let unreadable = if chain == "base" {
                                s.base.receipt_error
                            } else {
                                s.hyper.receipt_error
                            };
                            if unreadable && req["method"] == "eth_getTransactionReceipt" {
                                return Json(json!({"jsonrpc": "2.0", "id": req["id"],
                                    "error": {"code": -32000, "message": "upstream unavailable"}}));
                            }
                            if req["method"] == "eth_call"
                                && req["params"][0]["to"]
                                    .as_str()
                                    .and_then(|t| t.parse::<Address>().ok())
                                    == Some(DEPOSIT)
                                && (if chain == "base" { &s.base } else { &s.hyper }).call_garbled
                            {
                                return Json(json!({"jsonrpc": "2.0", "id": req["id"],
                                    "result": "not an answer"}));
                            }
                            if let Some(why) = failing_call(&s, &chain, &req) {
                                return Json(json!({"jsonrpc": "2.0", "id": req["id"],
                                    "error": {"code": -32000, "message": why}}));
                            }
                            let result = rpc_answer(&mut s, &chain, &req);
                            Json(json!({"jsonrpc": "2.0", "id": req["id"], "result": result}))
                        },
                    ),
                )
                .route(
                    "/{relay}/quote",
                    post(
                        |State(s): State<Shared>, Json(req): Json<Value>| async move {
                            let mut s = s.lock().unwrap();
                            s.quotes += 1;
                            s.asked_out
                                .push(req["amount"].as_str().unwrap_or_default().to_string());
                            if let Some(hook) = &s.on_quote {
                                hook();
                            }
                            let mut answer = relay_answer(&req, s.relay_value);
                            if let Some(fee) = s.relay_fee {
                                answer["fees"] = json!({"relayer": {"amount": fee.to_string(),
                                    "currency": {"chainId": 8453, "address": Address::ZERO}}});
                            }
                            Json(answer)
                        },
                    ),
                )
                .route(
                    "/{relay}/intents/status/v2",
                    get(
                        |State(s): State<Shared>, Path(relay): Path<String>| async move {
                            let mut s = s.lock().unwrap();
                            s.status_reads += 1;
                            if s.unknown_at.as_ref() == Some(&relay) {
                                return Json(json!({"message": "Request not found"}));
                            }
                            Json(json!({"status": s.relay_status,
                            "refundFailReason": s.relay_refund_reason}))
                        },
                    ),
                )
                .with_state(stub.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        for chain in ["base", "hyperevm"] {
            let which = if chain == "base" { "base" } else { "hyper" };
            ctx.settings.rpc_urls.insert(
                chain.into(),
                crate::settings::Endpoints::One(format!("{url}/rpc/{which}")),
            );
        }
        ctx.providers = crate::chain::Providers::from_settings(&ctx.settings)
            .await
            .unwrap();
        ctx.operator = Some(signer.address());
        ctx.wallet = Some(signer.into());
        let routes = RelayRoutes {
            api_base: format!("{url}/relay"),
            chains: [
                (
                    "8453".to_string(),
                    crate::packages::gas_routes::RelayChain {
                        contracts: vec![DEPOSIT],
                    },
                ),
                (
                    "999".to_string(),
                    crate::packages::gas_routes::RelayChain {
                        contracts: vec![HYPER_DEPOSIT],
                    },
                ),
            ]
            .into_iter()
            .collect(),
        };
        Fixture {
            _dir: dir,
            ctx,
            routes,
            stub,
            server,
            service,
        }
    }

    async fn plan(f: &Fixture) -> Result<B256> {
        let v = prepare(&f.ctx, &f.routes, "base", "hyperevm", Role::Operator, None).await?;
        assert_eq!(v["status"], "prepared", "{v}");
        Ok(v["plan_id"].as_str().unwrap().parse().unwrap())
    }

    fn base_sends(f: &Fixture) -> Vec<Bytes> {
        f.stub.lock().unwrap().base.sends.clone()
    }

    #[tokio::test]
    async fn a_reviewed_route_is_simulated_signed_once_tracked_and_never_a_bridge() {
        let mut f = fixture().await;
        let id = plan(&f).await.unwrap();
        let record = native::load::<Plan, Sent>(&dir(&f.ctx), id).unwrap();
        let floor = gas_floor_wei(GasRole::Operator, HYPER_PRICE);
        assert_eq!(record.plan.amount_out, floor - U256::from(10u128.pow(14)));
        assert_eq!(
            record.plan.max_value,
            U256::from(10u128.pow(15) + 10u128.pow(13)),
            "quote x 1.01"
        );
        assert_eq!(record.plan.gas_price, BASE_PRICE * 2);
        assert_eq!(
            record.plan.contracts,
            vec![DEPOSIT],
            "origin contracts only"
        );
        let reviewed = status(&f.ctx, Some(&f.routes), id).await.unwrap();
        assert!(
            reviewed["sentence"]
                .as_str()
                .unwrap()
                .contains("Relay carries out the delivery")
        );
        assert!(
            f.stub.lock().unwrap().base.calls >= 1,
            "the deposit was simulated"
        );
        assert!(base_sends(&f).is_empty(), "planning sends nothing");

        // Dev mode and paused execution send nothing.
        f.ctx.settings.mcp.dev_mode = true;
        let err = send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
            .await
            .unwrap_err();
        assert!(err.contains("non-dev"), "{err}");
        f.ctx.settings.mcp.dev_mode = false;

        // No signed route installed: nothing is signed.
        let err = send(f.ctx.clone(), id, None, |_| None, || true)
            .await
            .unwrap_err();
        assert_eq!(err, NO_ROUTE);

        // A fresh quote above the reviewed cap is refused before signing.
        f.stub.lock().unwrap().relay_value = U256::from(10u128.pow(15) + 10u128.pow(13) + 1);
        let err = send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
            .await
            .unwrap_err();
        assert!(err.contains("price went up"), "{err}");
        assert!(base_sends(&f).is_empty());
        // A rise inside the ceiling still sends nothing here: it is sent below.
        f.stub.lock().unwrap().relay_value = U256::from(10u128.pow(15));

        // A changed configuration before the broadcast sends nothing.
        let err = send(f.ctx.clone(), id, Some(&f.routes), |_| None, || false)
            .await
            .unwrap_err();
        assert!(err.contains("nothing was sent"), "{err}");
        assert!(base_sends(&f).is_empty());

        let out = send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
            .await
            .unwrap();
        assert_eq!(out["status"], "submitted", "{out}");
        let sends = base_sends(&f);
        assert_eq!(sends.len(), 1);
        let tx = TxEnvelope::decode_2718(&mut sends[0].as_ref()).unwrap();
        assert_eq!(tx.to(), Some(DEPOSIT));
        assert_eq!(tx.value(), U256::from(10u128.pow(15)));
        assert_eq!(tx.nonce(), 7);
        assert_eq!(tx.gas_price(), Some(BASE_PRICE));

        let row = f
            .ctx
            .indexer
            .lock()
            .unwrap()
            .get_operation(&format!("gas_route:{id}"))
            .unwrap()
            .unwrap();
        assert_eq!(row.kind, native::KIND);
        assert_eq!(row.status, crate::reliability::status::PENDING);
        assert!(!row.detail_json.contains(&sends[0].to_string()));
        let shown = crate::activity::describe(
            None,
            Some(&serde_json::from_str(&row.detail_json).unwrap()),
            row.tx_hash.as_deref(),
        );
        assert_eq!(shown["label"], "Gas sent to another network");
        assert_eq!(shown["category"], "operations");
        let probe = crate::reliability::parse_broadcast_probe(&row.detail_json).unwrap();
        assert_eq!((probe.from, probe.nonce), (f.ctx.operator.unwrap(), 7));
        let (entries, _, complete) = crate::portfolio::in_flight_entries(&f.ctx.indexer, "demo");
        assert!(entries.is_empty() && complete, "never an in-flight bridge");

        // Not yet seen on the source: a second plan to the same wallet waits.
        f.stub.lock().unwrap().hyper.recipient_balance = U256::from(2 * 10u128.pow(14));
        let err = plan(&f).await.unwrap_err();
        assert!(err.contains("still on its way"), "{err}");

        // A lost response retries the identical bytes, at most three times.
        for _ in 0..4 {
            send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
                .await
                .unwrap();
        }
        let sends = base_sends(&f);
        assert_eq!(sends.len(), native::MAX_BROADCASTS as usize);
        assert!(sends.iter().all(|s| s == &sends[0]));

        // Mined, Relay still delivering: still blocks, and says so in words.
        f.stub.lock().unwrap().base.mined = Some(true);
        let st = status(&f.ctx, Some(&f.routes), id).await.unwrap();
        assert_eq!(st["source_confirmed"], true);
        assert_eq!(st["delivery"], "pending");
        assert!(
            st["status_line"]
                .as_str()
                .unwrap()
                .contains("still delivering")
        );
        assert!(plan(&f).await.unwrap_err().contains("still on its way"));

        // Relay refunded: resolved, said plainly, recorded on the row.
        f.stub.lock().unwrap().relay_status = "refund".into();
        let st = status(&f.ctx, Some(&f.routes), id).await.unwrap();
        assert!(st["status_line"].as_str().unwrap().contains("refunded"));
        let row = f
            .ctx
            .indexer
            .lock()
            .unwrap()
            .get_operation(&format!("gas_route:{id}"))
            .unwrap()
            .unwrap();
        assert_eq!(row.status, crate::reliability::status::EXECUTED);
        assert!(row.detail_json.contains("\"delivery\":\"refunded\""));
        // A mined send is never sent again.
        send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
            .await
            .unwrap();
        assert_eq!(base_sends(&f).len(), native::MAX_BROADCASTS as usize);
        let next = plan(&f).await.unwrap();
        assert_ne!(next, id);

        // Delivered reads as arrived only on Relay's success.
        f.stub.lock().unwrap().relay_status = "success".into();
        let st = status(&f.ctx, Some(&f.routes), id).await.unwrap();
        assert!(st["status_line"].as_str().unwrap().starts_with("Delivered"));
    }

    #[tokio::test]
    async fn a_gas_send_leaves_an_audit_record() {
        let f = fixture().await;
        let id = plan(&f).await.unwrap();
        send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
            .await
            .unwrap();
        let sent = native::load::<Plan, Sent>(&dir(&f.ctx), id)
            .unwrap()
            .sent
            .unwrap();
        let log = std::fs::read_to_string(f.ctx.audit.path()).unwrap();
        let hash = format!("{:?}", sent.attempt.tx_hash);
        let entries: Vec<serde_json::Value> = log
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .filter(|e: &serde_json::Value| e["tool"] == "send_prepared_gas")
            .collect();
        assert!(
            entries
                .iter()
                .any(|e| e["outcome"] == "signature_requested" && e["tx_hash"] == hash.as_str()),
            "{log}"
        );
        assert!(
            entries.iter().any(|e| e["tx_hash"] == hash.as_str()
                && (e["outcome"] == "mainnet_broadcast" || e["outcome"] == "errored")),
            "{log}"
        );
    }

    #[tokio::test]
    async fn after_sending_the_readback_shows_what_was_sent_not_the_review() {
        let f = fixture().await;
        let id = plan(&f).await.unwrap();
        let unsent = status(&f.ctx, Some(&f.routes), id).await.unwrap();
        let record = native::load::<Plan, Sent>(&dir(&f.ctx), id).unwrap();
        // Before sending nothing changes: the approval sentence and keys.
        assert_eq!(unsent["sentence"], json!(sentence(&record.plan)));
        assert!(unsent.get("sent_value_raw").is_none());
        assert!(unsent.get("reviewed_max_value_raw").is_none());
        assert!(unsent["max_value_raw"].is_string());

        // The execution re-quotes a smaller still-needed amount.
        f.stub.lock().unwrap().hyper.recipient_balance = U256::from(2 * 10u128.pow(14));
        f.stub.lock().unwrap().relay_value = U256::from(5 * 10u128.pow(14));
        let out = send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
            .await
            .unwrap();
        for v in [
            out.clone(),
            status(&f.ctx, Some(&f.routes), id).await.unwrap(),
        ] {
            let sent = native::load::<Plan, Sent>(&dir(&f.ctx), id)
                .unwrap()
                .sent
                .unwrap();
            assert_ne!(sent.quote.amount_out, record.plan.amount_out);
            assert_eq!(v["sent_value_raw"], json!(sent.tx.value.to_string()));
            assert_eq!(
                v["sent_amount_out_raw"],
                json!(sent.quote.amount_out.to_string())
            );
            assert_eq!(
                v["reviewed_max_value_raw"],
                json!(record.plan.max_value.to_string())
            );
            assert_eq!(
                v["reviewed_amount_out_raw"],
                json!(record.plan.amount_out.to_string())
            );
            assert!(v.get("max_value_raw").is_none() && v.get("amount_out_raw").is_none());
            let line = v["sentence"].as_str().unwrap();
            assert!(line.starts_with("Sent "), "{line}");
            assert!(
                line.contains(&native_units("base", sent.tx.value)),
                "{line}"
            );
            assert!(
                line.contains(&delivered_units("hyperevm", sent.quote.amount_out)),
                "{line}"
            );
            assert!(line.contains("you approved up to"), "{line}");
            assert!(
                line.contains(&native_units("base", record.plan.max_value)),
                "{line}"
            );
            assert!(!line.contains("delivered"), "{line}");
        }
    }

    #[test]
    fn a_record_sent_before_the_upgrade_renders_the_sent_figures() {
        // An older record: Sent.quote already carries both figures.
        let p = Plan {
            from_chain: "base".into(),
            from_chain_id: 8453,
            to_chain: "hyperevm".into(),
            to_chain_id: 999,
            payer: Address::repeat_byte(1),
            role: Role::Operator,
            recipient: Address::repeat_byte(2),
            amount_out: U256::from(9u64),
            recipient_floor: U256::ZERO,
            recipient_balance: U256::ZERO,
            max_value: U256::from(10u128.pow(15)),
            fee_budget: U256::ZERO,
            payer_floor: U256::ZERO,
            payer_balance: U256::ZERO,
            gas_price: 1,
            api_base: String::new(),
            contracts: vec![],
            issued_at: 0,
            expires_at: 0,
            stated_need: None,
            fee_now: None,
            deliver_cap: None,
            fee_ceiling: None,
            relay_fee: None,
            replaces: None,
        };
        let line = sent_sentence(&p, U256::from(3 * 10u128.pow(14)), U256::from(4u64));
        assert!(line.contains("0.0003"), "{line}");
        assert!(line.contains("up to 0.001 ETH"), "{line}");
    }

    #[test]
    fn the_ceiling_is_the_quote_plus_one_percent_rounded_up() {
        assert_eq!(RELAY_PRICE_TOLERANCE_BPS, 100);
        assert_eq!(
            ceiling_for(U256::from(1_000_000u64)),
            Some(U256::from(1_010_000u64))
        );
        assert_eq!(ceiling_for(U256::from(101u64)), Some(U256::from(103u64)));
        assert_eq!(ceiling_for(U256::ZERO), Some(U256::ZERO));
        assert_eq!(
            ceiling_for(U256::MAX),
            None,
            "overflow keeps the exact quote"
        );
    }

    #[tokio::test]
    async fn a_small_price_rise_sends_without_asking_again_and_a_replay_sends_nothing_new() {
        let f = fixture().await;
        let id = plan(&f).await.unwrap();
        let ceiling = native::load::<Plan, Sent>(&dir(&f.ctx), id)
            .unwrap()
            .plan
            .max_value;
        let drift = U256::from(10u128.pow(15) + 5 * 10u128.pow(12));
        assert!(drift > U256::from(10u128.pow(15)) && drift <= ceiling);
        f.stub.lock().unwrap().relay_value = drift;
        let out = send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
            .await
            .unwrap();
        assert_eq!(out["status"], "submitted", "{out}");
        assert_eq!(out["sent_value_raw"], json!(drift.to_string()));
        let first = base_sends(&f);
        assert_eq!(first.len(), 1);
        // Replay of the same plan: the same signed bytes, never a new quote.
        f.stub.lock().unwrap().relay_value = ceiling + U256::from(1u64);
        send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
            .await
            .unwrap();
        assert!(base_sends(&f).iter().all(|s| s == &first[0]));
    }

    #[tokio::test]
    async fn a_quote_equal_to_the_ceiling_sends_and_one_more_refuses() {
        let f = fixture().await;
        let id = plan(&f).await.unwrap();
        let ceiling = native::load::<Plan, Sent>(&dir(&f.ctx), id)
            .unwrap()
            .plan
            .max_value;
        f.stub.lock().unwrap().relay_value = ceiling + U256::from(1u64);
        let err = send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
            .await
            .unwrap_err();
        assert!(err.contains("price went up"), "{err}");
        assert!(base_sends(&f).is_empty());
        f.stub.lock().unwrap().relay_value = ceiling;
        let out = send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
            .await
            .unwrap();
        assert_eq!(out["status"], "submitted", "{out}");
        assert_eq!(out["sent_value_raw"], json!(ceiling.to_string()));
    }

    #[tokio::test]
    async fn a_stored_sent_record_reads_back_its_sent_figures_through_status() {
        let f = fixture().await;
        let id = plan(&f).await.unwrap();
        f.stub.lock().unwrap().hyper.recipient_balance = U256::from(2 * 10u128.pow(14));
        f.stub.lock().unwrap().relay_value = U256::from(5 * 10u128.pow(14));
        send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
            .await
            .unwrap();
        // Read the record back from disk, as an older record would be.
        let stored = native::load::<Plan, Sent>(&dir(&f.ctx), id).unwrap();
        let sent = stored.sent.as_ref().unwrap();
        let st = status(&f.ctx, Some(&f.routes), id).await.unwrap();
        assert_eq!(st["sent_value_raw"], json!(sent.tx.value.to_string()));
        assert_eq!(
            st["sent_amount_out_raw"],
            json!(sent.quote.amount_out.to_string())
        );
        assert_eq!(
            st["reviewed_max_value_raw"],
            json!(stored.plan.max_value.to_string())
        );
        assert!(st["sentence"].as_str().unwrap().starts_with("Sent "));
        assert!(st["status_line"].is_string());
    }

    #[tokio::test]
    async fn a_payer_that_affords_only_the_exact_quote_keeps_the_exact_ceiling() {
        let f = fixture().await;
        let probe = native::load::<Plan, Sent>(&dir(&f.ctx), plan(&f).await.unwrap())
            .unwrap()
            .plan;
        let v = U256::from(10u128.pow(15));
        let exact = v + probe.fee_budget + probe.payer_floor;
        let bounded = exact + U256::from(10u128.pow(13));
        // Between the exact need and the bounded need: prepares at the quote.
        f.stub.lock().unwrap().base.payer_balance = exact;
        let p = native::load::<Plan, Sent>(&dir(&f.ctx), plan(&f).await.unwrap())
            .unwrap()
            .plan;
        assert_eq!(p.max_value, v);
        // With room for the ceiling: the ceiling is used and reserve-checked.
        f.stub.lock().unwrap().base.payer_balance = bounded;
        let p = native::load::<Plan, Sent>(&dir(&f.ctx), plan(&f).await.unwrap())
            .unwrap()
            .plan;
        assert_eq!(p.max_value, v + U256::from(10u128.pow(13)));
        // Below the exact need it still refuses.
        f.stub.lock().unwrap().base.payer_balance = exact - U256::from(1u64);
        assert!(
            plan(&f)
                .await
                .unwrap_err()
                .contains("always keeps for its own gas")
        );
    }

    #[tokio::test]
    async fn a_route_that_cannot_keep_the_source_reserve_is_never_planned() {
        let f = fixture().await;
        // value 1e15 + fees + operator floor on Base exceeds this balance.
        f.stub.lock().unwrap().base.payer_balance = U256::from(10u128.pow(15));
        let err = plan(&f).await.unwrap_err();
        assert!(err.contains("always keeps for its own gas"), "{err}");
        // Already funded: nothing to plan.
        f.stub.lock().unwrap().base.payer_balance = U256::from(10u128.pow(18));
        f.stub.lock().unwrap().hyper.recipient_balance = U256::from(10u128.pow(18));
        let err = plan(&f).await.unwrap_err();
        assert!(err.contains("already has enough gas"), "{err}");
        // Guardian without a separate guardian configured.
        let err = prepare(&f.ctx, &f.routes, "base", "hyperevm", Role::Guardian, None)
            .await
            .unwrap_err();
        assert!(err.contains("guardian"), "{err}");
        assert!(base_sends(&f).is_empty());
        assert_eq!(
            f.stub.lock().unwrap().quotes,
            1,
            "refusals before the quote ask nothing"
        );
    }

    // ── Security pins ───────────────────────────────────────────────────

    fn deposit_data(user: Address, order: B256) -> Bytes {
        let mut data = vec![0x49, 0x29, 0x0c, 0x1c];
        data.extend_from_slice(B256::left_padding_from(user.as_slice()).as_slice());
        data.extend_from_slice(order.as_slice());
        data.into()
    }

    /// A record written straight into the plan directory (never through
    /// `prepare`), optionally with a deposit already signed by Orbit's own
    /// wallet. Returns its id.
    async fn forge(f: &Fixture, plan: Plan, signed: Option<(Address, U256)>) -> B256 {
        let (id, mut record) = native::create::<Plan, Sent>(&dir(&f.ctx), plan.clone()).unwrap();
        if let Some((to, value)) = signed {
            let order = B256::repeat_byte(0x66);
            let data = deposit_data(plan.payer, order);
            let tx = NativeTx {
                chain: plan.from_chain.clone(),
                chain_id: plan.from_chain_id,
                from: plan.payer,
                to,
                value,
                data: data.clone(),
                gas_limit: 40_000,
                gas_price: BASE_PRICE,
            };
            let endpoint = f.ctx.settings.rpc_urls["base"]
                .primary()
                .unwrap()
                .to_string();
            let attempt = native::sign(f.ctx.wallet.clone().unwrap(), &endpoint, &tx, 7)
                .await
                .unwrap();
            record.sent = Some(Sent {
                resolved: false,
                not_on_chain: false,
                quote: VerifiedQuote {
                    request_id: B256::repeat_byte(0x77),
                    order_id: order,
                    to,
                    data,
                    value,
                    amount_out: plan.amount_out,
                    relayer_fee: None,
                },
                tx,
                attempt,
            });
            native::save(&dir(&f.ctx), id, &record).unwrap();
        }
        id
    }

    async fn reviewed(f: &Fixture) -> Plan {
        let id = plan(f).await.unwrap();
        native::load::<Plan, Sent>(&dir(&f.ctx), id).unwrap().plan
    }

    #[tokio::test]
    async fn no_path_signs_or_broadcasts_outside_a_reviewed_plan() {
        let mut f = fixture().await;
        let good = reviewed(&f).await;
        let quotes = f.stub.lock().unwrap().quotes;
        let refused = |f: &Fixture| {
            assert!(base_sends(f).is_empty(), "nothing broadcast");
        };

        // Paused execution sends nothing.
        let id = plan_id_of(&good);
        f.ctx.settings.mcp.execution_paused = true;
        let err = send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
            .await
            .unwrap_err();
        assert!(err.contains("unpaused"), "{err}");
        f.ctx.settings.mcp.execution_paused = false;
        refused(&f);

        // A recipient that is not this operator, or not the configured guardian,
        // is refused before Relay is even asked.
        let mut other = good.clone();
        other.recipient = Address::repeat_byte(9);
        let id = forge(&f, other.clone(), None).await;
        let err = send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
            .await
            .unwrap_err();
        assert!(err.contains("no longer matches"), "{err}");
        other.role = Role::Guardian;
        let id = forge(&f, other, None).await;
        let err = send(
            f.ctx.clone(),
            id,
            Some(&f.routes),
            |_| Some(Address::repeat_byte(8)),
            || true,
        )
        .await
        .unwrap_err();
        assert!(err.contains("no longer matches"), "{err}");
        // Another payer, another network pairing, a stretched review window.
        for mutate in [
            (|p: &mut Plan| p.payer = Address::repeat_byte(7)) as fn(&mut Plan),
            |p| p.to_chain_id = 1,
            |p| p.expires_at += 3_600,
        ] {
            let mut forged = good.clone();
            mutate(&mut forged);
            let id = forge(&f, forged, None).await;
            assert!(
                send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
                    .await
                    .unwrap_err()
                    .contains("no longer matches")
            );
        }

        // Another API or contract list than the signed route: refused.
        let mut forged = good.clone();
        forged.api_base = "http://127.0.0.1:1".into();
        let id = forge(&f, forged, None).await;
        assert!(
            send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
                .await
                .unwrap_err()
                .contains("route changed")
        );
        let mut forged = good.clone();
        forged.contracts = vec![DEPOSIT, Address::repeat_byte(0x99)];
        let id = forge(&f, forged, None).await;
        assert!(
            send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
                .await
                .unwrap_err()
                .contains("route changed")
        );

        // The origin list only; a contract signed for the destination never
        // counts for the source.
        let mut swapped = f.routes.clone();
        swapped.chains.get_mut("8453").unwrap().contracts = vec![HYPER_DEPOSIT];
        swapped.chains.get_mut("999").unwrap().contracts = vec![DEPOSIT];
        f.stub.lock().unwrap().hyper.recipient_balance = U256::from(3 * 10u128.pow(13));
        let err = prepare(&f.ctx, &swapped, "base", "hyperevm", Role::Operator, None)
            .await
            .unwrap_err();
        assert!(err.contains("doesn't list"), "{err}");
        assert!(
            send(
                f.ctx.clone(),
                plan_id_of(&good),
                Some(&swapped),
                |_| None,
                || true
            )
            .await
            .unwrap_err()
            .contains("route changed")
        );

        // No signed route installed: nothing, for a fresh plan.
        assert_eq!(
            send(f.ctx.clone(), plan_id_of(&good), None, |_| None, || true)
                .await
                .unwrap_err(),
            NO_ROUTE
        );
        refused(&f);
        // Every refusal above came before Relay was asked again, except the
        // origin-list prepare (whose quote was refused for its unlisted contract).
        assert_eq!(f.stub.lock().unwrap().quotes, quotes + 1);
    }

    #[tokio::test]
    async fn a_saved_deposit_is_rebroadcast_only_inside_its_reviewed_plan() {
        let f = fixture().await;
        let good = reviewed(&f).await;
        // On saved bytes: above the reviewed value, or to an unlisted
        // contract, even when signed by Orbit's own wallet, never goes out.
        let mut p = good.clone();
        p.issued_at -= 1;
        p.expires_at -= 1;
        let id = forge(&f, p, Some((DEPOSIT, good.max_value + U256::from(1u64)))).await;
        let err = send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
            .await
            .unwrap_err();
        assert!(err.contains("differs from the reviewed plan"), "{err}");
        let mut p = good.clone();
        p.issued_at -= 2;
        p.expires_at -= 2;
        let id = forge(&f, p, Some((Address::repeat_byte(0x99), good.max_value))).await;
        assert!(
            send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
                .await
                .unwrap_err()
                .contains("differs from the reviewed plan")
        );
        // A matching saved deposit is still refused without a signed route,
        // and after its review window.
        let mut p = good.clone();
        p.issued_at -= 3;
        p.expires_at -= 3;
        let id = forge(&f, p, Some((DEPOSIT, good.max_value))).await;
        assert_eq!(
            send(f.ctx.clone(), id, None, |_| None, || true)
                .await
                .unwrap_err(),
            NO_ROUTE
        );
        let mut p = good.clone();
        p.issued_at -= 1_000;
        p.expires_at -= 1_000;
        let id = forge(&f, p, Some((DEPOSIT, good.max_value))).await;
        assert!(
            send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
                .await
                .unwrap_err()
                .contains("review window has passed")
        );
        assert!(base_sends(&f).is_empty(), "nothing broadcast");
        // The matching one, inside its window, goes out through the saved
        // slot path with its exact bytes.
        let mut p = good.clone();
        p.issued_at -= 4;
        p.expires_at -= 4;
        let id = forge(&f, p, Some((DEPOSIT, good.max_value))).await;
        let saved = native::load::<Plan, Sent>(&dir(&f.ctx), id)
            .unwrap()
            .sent
            .unwrap();
        send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
            .await
            .unwrap();
        assert_eq!(base_sends(&f), vec![saved.attempt.signed_raw]);
        let row = f
            .ctx
            .indexer
            .lock()
            .unwrap()
            .get_operation(&format!("gas_route:{id}"))
            .unwrap()
            .unwrap();
        assert!(crate::reliability::parse_broadcast_probe(&row.detail_json).is_some());
    }

    #[test]
    fn later_networks_are_the_configured_ones_the_signed_route_serves() {
        let routes: RelayRoutes = serde_json::from_value(serde_json::json!({
            "api_base": "https://relay.example",
            "chains": {"8453": {"contracts": ["0x1111111111111111111111111111111111111111"]},
                       "999": {"contracts": ["0x2222222222222222222222222222222222222222"]}}
        }))
        .unwrap();
        let configured = ["base", "hyperevm", "mainnet"].map(String::from);
        assert_eq!(
            later_chains(configured, &routes, "base"),
            vec!["hyperevm".to_string()]
        );
        assert!(later_chains(["base".to_string()], &routes, "base").is_empty());
    }

    // ── Receipt, absence and blocking rules ──────────────────────────────

    #[tokio::test]
    async fn a_pause_set_while_the_quote_is_out_sends_nothing() {
        let f = fixture().await;
        let id = plan(&f).await.unwrap();
        let indexer = f.ctx.indexer.clone();
        f.stub.lock().unwrap().on_quote = Some(Box::new(move || {
            indexer
                .lock()
                .unwrap()
                .set_flag("execution_paused", "true")
                .unwrap();
        }));
        let err = send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
            .await
            .unwrap_err();
        assert!(err.contains("unpaused"), "{err}");
        assert!(base_sends(&f).is_empty(), "nothing broadcast");
    }

    fn route_row(f: &Fixture, id: B256) -> crate::indexer::store::OperationRow {
        f.ctx
            .indexer
            .lock()
            .unwrap()
            .get_operation(&format!("gas_route:{id}"))
            .unwrap()
            .unwrap()
    }

    /// A missing receipt is never evidence. A lagging or pruned `null`, a failed
    /// receipt read, or a deposit that mines after those reads all keep the route
    /// blocking, unresolved, unpruned and open in reconcile, and the status says
    /// plainly that it can't confirm yet.
    #[tokio::test]
    async fn a_deposit_without_a_confirmed_outcome_keeps_blocking() {
        let f = fixture().await;
        let id = plan(&f).await.unwrap();
        send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
            .await
            .unwrap();
        let recipient = f.ctx.operator.unwrap();
        // The payer's mined nonce is past the deposit's in every case.
        f.stub.lock().unwrap().base.latest_nonce = 8;
        for case in ["lagging null receipt", "receipt read error"] {
            f.stub.lock().unwrap().base.receipt_error = case == "receipt read error";
            assert!(
                earlier_blocks(&f.ctx, Some(&f.routes), 999, recipient, None, None)
                    .await
                    .is_err(),
                "{case}: still blocks"
            );
            let st = status(&f.ctx, Some(&f.routes), id).await.unwrap();
            assert!(
                crate::writes::replace_send::tests::says(&st, UNCONFIRMED),
                "{case}"
            );
            let row = route_row(&f, id);
            assert_ne!(row.status, crate::reliability::status::REVERTED, "{case}");
            let mut open = row.clone();
            open.status = crate::reliability::status::SEND_UNCONFIRMED.into();
            assert!(
                crate::reliability::resolve_pending(
                    &open,
                    &f.ctx.providers,
                    &f.ctx.settings,
                    now()
                )
                .await
                .is_none(),
                "{case}: reconcile keeps it open"
            );
            let saved = native::load::<Plan, Sent>(&dir(&f.ctx), id).unwrap();
            assert!(!saved.sent.unwrap().resolved, "{case}");
            prune(&f.ctx, i64::MAX / 2);
            assert!(is_route(&f.ctx, id), "{case}: never pruned unconfirmed");
        }
        // It mined after those reads: only its receipt (and Relay's word)
        // settles it.
        {
            let mut s = f.stub.lock().unwrap();
            s.base.receipt_error = false;
            s.base.mined = Some(true);
            s.relay_status = "success".into();
        }
        let st = status(&f.ctx, Some(&f.routes), id).await.unwrap();
        assert_eq!(st["delivery"], "delivered", "{st}");
        earlier_blocks(&f.ctx, Some(&f.routes), 999, recipient, None, None)
            .await
            .unwrap();
    }

    /// A deposit with no confirmed outcome closes only on positive evidence
    /// (`bridges::absence` observe/decide): its saved slot used at the finalized
    /// head on every endpoint, seen twice across a finalized advance. Then the
    /// route is closed as never on the chain, stops blocking, and its saved bytes
    /// are never sent again.
    #[tokio::test]
    async fn a_deposit_proven_absent_closes_and_frees_the_route() {
        let f = fixture().await;
        let id = plan(&f).await.unwrap();
        send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
            .await
            .unwrap();
        let recipient = f.ctx.operator.unwrap();
        {
            let mut s = f.stub.lock().unwrap();
            s.base.latest_nonce = 8;
            s.base.finalized_nonce = Some(8);
            s.base.finalized_head = 100;
        }
        // First proof: recorded, still blocking (one sighting is not enough).
        assert!(
            earlier_blocks(&f.ctx, Some(&f.routes), 999, recipient, None, None)
                .await
                .is_err()
        );
        let st = status(&f.ctx, Some(&f.routes), id).await.unwrap();
        assert!(crate::writes::replace_send::tests::says(&st, UNCONFIRMED));
        // Again after the finalized head moved on: closed.
        f.stub.lock().unwrap().base.finalized_head = 101;
        let st = status(&f.ctx, Some(&f.routes), id).await.unwrap();
        assert_eq!(st["status_line"], NOT_ON_CHAIN, "{st}");
        assert_eq!(st["status"], "not_on_chain", "{st}");
        let row = route_row(&f, id);
        assert_eq!(row.status, crate::reliability::status::NOT_ON_CHAIN);
        // The evidence names only the slot proof that closes it.
        let detail: Value = serde_json::from_str(&row.detail_json).unwrap();
        let evidence = detail["detail"]["evidence"].as_str().unwrap();
        assert!(evidence.contains("slot"), "{evidence}");
        assert!(!evidence.contains("block"), "{evidence}");
        let saved = native::load::<Plan, Sent>(&dir(&f.ctx), id).unwrap();
        let sent = saved.sent.unwrap();
        assert!(sent.resolved && sent.not_on_chain);
        earlier_blocks(&f.ctx, Some(&f.routes), 999, recipient, None, None)
            .await
            .expect("no longer blocks");
        // No double gas send: the closed plan never broadcasts again.
        let before = base_sends(&f).len();
        let out = send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
            .await
            .unwrap();
        assert_eq!(out["status"], "not_on_chain", "{out}");
        assert_eq!(base_sends(&f).len(), before);
        // A new plan for the same wallet can be made.
        f.stub.lock().unwrap().hyper.recipient_balance = U256::from(2 * 10u128.pow(14));
        assert_ne!(plan(&f).await.unwrap(), id);
    }

    /// Anything short of that proof changes nothing. The slot not yet used at the
    /// finalized head, or a failed read, keeps the route blocking with the plain
    /// status and records no proof.
    #[tokio::test]
    async fn an_unproven_deposit_keeps_blocking_and_a_read_error_changes_nothing() {
        let f = fixture().await;
        let id = plan(&f).await.unwrap();
        send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
            .await
            .unwrap();
        let recipient = f.ctx.operator.unwrap();
        let op = format!("gas_route:{id}");
        // The mined nonce moved, the finalized one did not: no proof.
        f.stub.lock().unwrap().base.latest_nonce = 8;
        for head in [100, 101, 102] {
            f.stub.lock().unwrap().base.finalized_head = head;
            assert!(
                earlier_blocks(&f.ctx, Some(&f.routes), 999, recipient, None, None)
                    .await
                    .is_err()
            );
            let st = status(&f.ctx, Some(&f.routes), id).await.unwrap();
            assert!(crate::writes::replace_send::tests::says(&st, UNCONFIRMED));
        }
        assert!(
            f.ctx
                .indexer
                .lock()
                .unwrap()
                .absence(&op)
                .unwrap()
                .is_none()
        );
        // The slot is used at the finalized head, but a read fails: nothing.
        {
            let mut s = f.stub.lock().unwrap();
            s.base.finalized_nonce = Some(8);
            s.base.receipt_error = true;
        }
        for head in [103, 104] {
            f.stub.lock().unwrap().base.finalized_head = head;
            assert!(
                earlier_blocks(&f.ctx, Some(&f.routes), 999, recipient, None, None)
                    .await
                    .is_err()
            );
        }
        assert!(
            f.ctx
                .indexer
                .lock()
                .unwrap()
                .absence(&op)
                .unwrap()
                .is_none()
        );
        let saved = native::load::<Plan, Sent>(&dir(&f.ctx), id).unwrap();
        let sent = saved.sent.unwrap();
        assert!(!sent.resolved && !sent.not_on_chain);
        assert_ne!(
            route_row(&f, id).status,
            crate::reliability::status::NOT_ON_CHAIN
        );
    }

    /// A deposit ever seen on the network is never closed as absent, whatever its
    /// slot or its block says later; it keeps blocking.
    #[tokio::test]
    async fn a_deposit_seen_on_the_network_never_closes() {
        let f = fixture().await;
        let id = plan(&f).await.unwrap();
        send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
            .await
            .unwrap();
        let recipient = f.ctx.operator.unwrap();
        let op = format!("gas_route:{id}");
        {
            let mut s = f.stub.lock().unwrap();
            s.base.indexed = true;
            s.base.finalized_head = 100;
        }
        assert!(
            earlier_blocks(&f.ctx, Some(&f.routes), 999, recipient, None, None)
                .await
                .is_err()
        );
        let seen = f.ctx.indexer.lock().unwrap().absence(&op).unwrap().unwrap();
        assert_eq!(seen.seen_block, Some(16));
        // Index forgotten, block read without it, slot open or used: never.
        {
            let mut s = f.stub.lock().unwrap();
            s.base.indexed = false;
            s.base.block_lists_deposit = false;
        }
        for (head, nonce) in [(101, 7), (102, 7), (103, 8), (104, 8), (105, 8)] {
            {
                let mut s = f.stub.lock().unwrap();
                s.base.finalized_head = head;
                s.base.latest_nonce = nonce;
                s.base.finalized_nonce = Some(nonce);
            }
            assert!(
                earlier_blocks(&f.ctx, Some(&f.routes), 999, recipient, None, None)
                    .await
                    .is_err(),
                "head {head}"
            );
            let st = status(&f.ctx, Some(&f.routes), id).await.unwrap();
            assert!(
                crate::writes::replace_send::tests::says(&st, UNCONFIRMED),
                "head {head}"
            );
        }
        assert!(
            f.ctx
                .indexer
                .lock()
                .unwrap()
                .absence(&op)
                .unwrap()
                .unwrap()
                .closed_unix
                .is_none()
        );
    }

    /// A receipt Orbit read once makes the deposit seen. After the node prunes it
    /// (or a read fails), with the deposit's own nonce now used at the finalized
    /// head, it stays executed, keeps blocking, and is never sent again.
    #[tokio::test]
    async fn a_receipt_seen_once_stays_executed_after_pruning() {
        let f = fixture().await;
        let id = plan(&f).await.unwrap();
        send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
            .await
            .unwrap();
        let recipient = f.ctx.operator.unwrap();
        let op = format!("gas_route:{id}");
        f.stub.lock().unwrap().base.mined = Some(true); // Relay still "waiting"
        let st = status(&f.ctx, Some(&f.routes), id).await.unwrap();
        assert_eq!(st["source_confirmed"], true);
        assert_eq!(
            f.ctx
                .indexer
                .lock()
                .unwrap()
                .absence(&op)
                .unwrap()
                .unwrap()
                .seen_block,
            Some(16),
            "the receipt's block is recorded at once"
        );
        let before = base_sends(&f).len();
        for (case, head) in [
            ("pruned", 100),
            ("pruned", 101),
            ("read error", 102),
            ("read error", 103),
        ] {
            {
                let mut s = f.stub.lock().unwrap();
                s.base.mined = None;
                s.base.receipt_error = case == "read error";
                s.base.latest_nonce = 8;
                s.base.finalized_nonce = Some(8);
                s.base.finalized_head = head;
            }
            assert!(
                earlier_blocks(&f.ctx, Some(&f.routes), 999, recipient, None, None)
                    .await
                    .is_err(),
                "{case}"
            );
            let st = status(&f.ctx, Some(&f.routes), id).await.unwrap();
            assert_ne!(st["status_line"], NOT_ON_CHAIN, "{case}");
            assert_eq!(
                route_row(&f, id).status,
                crate::reliability::status::EXECUTED,
                "{case}"
            );
            send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
                .await
                .unwrap();
            assert_eq!(base_sends(&f).len(), before, "{case}: no second send");
        }
    }

    /// The only receipt read is a retry's. It is a sighting too, so after pruning
    /// the deposit's own used slot never closes it.
    #[tokio::test]
    async fn a_receipt_read_by_a_retry_is_a_sighting() {
        let f = fixture().await;
        let id = plan(&f).await.unwrap();
        send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
            .await
            .unwrap();
        let recipient = f.ctx.operator.unwrap();
        let op = format!("gas_route:{id}");
        f.stub.lock().unwrap().base.mined = Some(true);
        let out = send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
            .await
            .unwrap();
        assert_eq!(out["status"], "sent");
        assert!(
            f.ctx
                .indexer
                .lock()
                .unwrap()
                .absence(&op)
                .unwrap()
                .unwrap()
                .seen_unix
                .is_some(),
            "the retry's receipt read is recorded"
        );
        for head in [100, 101, 102] {
            {
                let mut s = f.stub.lock().unwrap();
                s.base.mined = None;
                s.base.latest_nonce = 8;
                s.base.finalized_nonce = Some(8);
                s.base.finalized_head = head;
            }
            assert!(
                earlier_blocks(&f.ctx, Some(&f.routes), 999, recipient, None, None)
                    .await
                    .is_err()
            );
            let st = status(&f.ctx, Some(&f.routes), id).await.unwrap();
            assert_ne!(st["status_line"], NOT_ON_CHAIN);
        }
    }

    /// Relay's final word for this deposit (delivered, refunded or failed) means
    /// Relay saw it: a sighting, so its used slot never closes it.
    #[tokio::test]
    async fn relays_final_word_is_a_sighting() {
        for word in ["success", "refund", "failure"] {
            let f = fixture().await;
            let id = plan(&f).await.unwrap();
            send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
                .await
                .unwrap();
            let recipient = f.ctx.operator.unwrap();
            let op = format!("gas_route:{id}");
            {
                let mut s = f.stub.lock().unwrap();
                s.relay_status = word.into();
                s.base.latest_nonce = 8;
                s.base.finalized_nonce = Some(8);
            }
            for head in [100, 101, 102] {
                f.stub.lock().unwrap().base.finalized_head = head;
                let blocked = earlier_blocks(&f.ctx, Some(&f.routes), 999, recipient, None, None)
                    .await
                    .is_err();
                let st = status(&f.ctx, Some(&f.routes), id).await.unwrap();
                assert_ne!(st["status_line"], NOT_ON_CHAIN, "{word}");
                if word == "success" {
                    // Relay's "delivered" resolves the route as executed, so it
                    // stops blocking.
                    assert!(!blocked, "{word}");
                    assert!(
                        st["status_line"].as_str().unwrap().starts_with("Delivered"),
                        "{st}"
                    );
                } else {
                    // Refunded / failed without the receipt: Relay's word is
                    // shown plainly and the route still waits.
                    assert!(blocked, "{word}");
                    assert!(
                        !crate::writes::replace_send::tests::says(&st, UNCONFIRMED),
                        "{word}: say Relay's word"
                    );
                }
            }
            let row = f.ctx.indexer.lock().unwrap().absence(&op).unwrap().unwrap();
            assert!(
                row.seen_unix.is_some() && row.closed_unix.is_none(),
                "{word}"
            );
        }
    }

    /// A slot pass recorded just before the deposit was seen never counts towards
    /// a close.
    #[tokio::test]
    async fn a_slot_pass_carried_to_a_seen_deposit_never_closes_it() {
        let f = fixture().await;
        let id = plan(&f).await.unwrap();
        send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
            .await
            .unwrap();
        let recipient = f.ctx.operator.unwrap();
        let op = format!("gas_route:{id}");
        {
            let mut s = f.stub.lock().unwrap();
            s.base.latest_nonce = 8;
            s.base.finalized_nonce = Some(8);
            s.base.finalized_head = 100;
        }
        assert!(
            earlier_blocks(&f.ctx, Some(&f.routes), 999, recipient, None, None)
                .await
                .is_err()
        );
        assert_eq!(
            f.ctx
                .indexer
                .lock()
                .unwrap()
                .absence(&op)
                .unwrap()
                .unwrap()
                .first_finalized,
            100
        );
        // Another caller saw it meanwhile.
        f.ctx
            .indexer
            .lock()
            .unwrap()
            .note_seen(&op, Some(16), 1)
            .unwrap();
        let row = f.ctx.indexer.lock().unwrap().absence(&op).unwrap().unwrap();
        assert_eq!(row.first_finalized, 0, "a sighting resets the slot pass");
        for head in [101, 102] {
            f.stub.lock().unwrap().base.finalized_head = head;
            let st = status(&f.ctx, Some(&f.routes), id).await.unwrap();
            assert!(
                crate::writes::replace_send::tests::says(&st, UNCONFIRMED),
                "head {head}"
            );
        }
        assert!(
            earlier_blocks(&f.ctx, Some(&f.routes), 999, recipient, None, None)
                .await
                .is_err()
        );
    }

    /// A plan folder that can't be listed is never "no earlier transfers".
    /// Planning or sending refuses until it can be read.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_unreadable_plan_folder_refuses_instead_of_seeing_no_earlier_route() {
        use std::os::unix::fs::PermissionsExt;
        let f = fixture().await;
        let id = plan(&f).await.unwrap();
        send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
            .await
            .unwrap();
        let folder = dir(&f.ctx);
        let before = std::fs::metadata(&folder).unwrap().permissions();
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o000)).unwrap();
        let listed = std::fs::read_dir(&folder).is_ok();
        let result = earlier_blocks(
            &f.ctx,
            Some(&f.routes),
            999,
            f.ctx.operator.unwrap(),
            None,
            None,
        )
        .await;
        std::fs::set_permissions(&folder, before).unwrap();
        if listed {
            return; // running as a user that ignores permissions: nothing to test
        }
        let err = result.expect_err("an unreadable folder must refuse");
        assert!(err.contains("can't confirm"), "{err}");
        assert_eq!(base_sends(&f).len(), 1, "nothing more was sent");
    }

    /// A guardian-funding send to the same wallet on the destination network
    /// that is not confirmed yet blocks a gas route, so the two never both send
    /// the same shortfall.
    #[tokio::test]
    async fn a_pending_guardian_funding_to_the_same_wallet_blocks_a_route() {
        let f = fixture().await;
        let recipient = f.ctx.operator.unwrap();
        let row = |status: &str| crate::indexer::store::OperationRow {
            id: "guardian-funding:0x01".into(),
            machine: "demo".into(),
            kind: "guardian_funding".into(),
            status: status.into(),
            reason_code: None,
            reason: None,
            remediation: None,
            tx_hash: Some(format!("{:#x}", B256::repeat_byte(4))),
            detail_json: json!({"chain": "hyperevm", "guardian": recipient}).to_string(),
            created_unix: 1,
            updated_unix: 1,
        };
        f.ctx
            .indexer
            .lock()
            .unwrap()
            .record_operation(&row(crate::reliability::status::PENDING))
            .unwrap();
        let err = plan(&f).await.unwrap_err();
        assert!(err.contains("still on its way"), "{err}");
        f.ctx
            .indexer
            .lock()
            .unwrap()
            .record_operation(&row(crate::reliability::status::EXECUTED))
            .unwrap();
        plan(&f).await.unwrap();
        // The reverse view: a sent, unsettled route to that wallet is pending.
        let id = plan(&f).await.unwrap();
        send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
            .await
            .unwrap();
        assert_eq!(route_pending_to(&f.ctx, 999, recipient), Ok(true));
        assert_eq!(
            route_pending_to(&f.ctx, 999, Address::repeat_byte(9)),
            Ok(false)
        );
        assert_eq!(route_pending_to(&f.ctx, 1, recipient), Ok(false));
    }

    /// A route written under another Relay API than today's blocks while today's
    /// can't be read.
    #[tokio::test]
    async fn a_route_for_another_relay_api_still_blocks() {
        let f = fixture().await;
        let id = plan(&f).await.unwrap();
        send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
            .await
            .unwrap();
        {
            let mut s = f.stub.lock().unwrap();
            s.base.mined = Some(true);
            s.relay_status = "success".into();
        }
        let mut other = f.routes.clone();
        other.api_base = "http://127.0.0.1:1/another-relay".into();
        let recipient = f.ctx.operator.unwrap();
        assert!(
            earlier_blocks(&f.ctx, Some(&other), 999, recipient, None, None)
                .await
                .is_err()
        );
        let saved = native::load::<Plan, Sent>(&dir(&f.ctx), id).unwrap();
        assert!(!saved.sent.unwrap().resolved);
    }

    /// Settling also waits for the cross-process send gate, so a send retry in
    /// another process can't overwrite it.
    #[tokio::test]
    async fn resolved_is_written_under_the_cross_process_gate() {
        let f = fixture().await;
        let id = plan(&f).await.unwrap();
        send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
            .await
            .unwrap();
        {
            let mut s = f.stub.lock().unwrap();
            s.base.mined = Some(true);
            s.relay_status = "success".into();
        }
        let held = f.ctx.send_gate.lock().await.unwrap();
        let waiting = tokio::time::timeout(
            std::time::Duration::from_millis(500),
            status(&f.ctx, Some(&f.routes), id),
        )
        .await;
        assert!(waiting.is_err(), "status waits for the send gate to save");
        drop(held);
        status(&f.ctx, Some(&f.routes), id).await.unwrap();
        let saved = native::load::<Plan, Sent>(&dir(&f.ctx), id).unwrap();
        assert!(saved.sent.unwrap().resolved);
    }

    /// `resolved` is written under the send lock.
    #[tokio::test]
    async fn resolved_is_written_under_the_send_lock() {
        let f = fixture().await;
        let id = plan(&f).await.unwrap();
        send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
            .await
            .unwrap();
        {
            let mut s = f.stub.lock().unwrap();
            s.base.mined = Some(true);
            s.relay_status = "success".into();
        }
        let held = f.ctx.send_lock.clone().lock_owned().await;
        let waiting = tokio::time::timeout(
            std::time::Duration::from_millis(500),
            status(&f.ctx, Some(&f.routes), id),
        )
        .await;
        assert!(waiting.is_err(), "status waits for the send lock to save");
        drop(held);
        status(&f.ctx, Some(&f.routes), id).await.unwrap();
        let saved = native::load::<Plan, Sent>(&dir(&f.ctx), id).unwrap();
        assert!(saved.sent.unwrap().resolved);
    }

    /// The reconcile pass leaves a mined route open until Relay's word is on the
    /// row, so a refund never closes under the plain label.
    #[tokio::test]
    async fn reconcile_closes_a_route_only_with_relays_word() {
        let f = fixture().await;
        let id = plan(&f).await.unwrap();
        send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
            .await
            .unwrap();
        f.stub.lock().unwrap().base.mined = Some(true);
        let row = route_row(&f, id);
        assert!(
            crate::reliability::resolve_pending(&row, &f.ctx.providers, &f.ctx.settings, now())
                .await
                .is_none(),
            "mined, Relay's word not recorded yet: stays open"
        );
        f.stub.lock().unwrap().relay_status = "refund".into();
        status(&f.ctx, Some(&f.routes), id).await.unwrap();
        let mut open = route_row(&f, id);
        open.status = crate::reliability::status::PENDING.into();
        let (closed, ..) =
            crate::reliability::resolve_pending(&open, &f.ctx.providers, &f.ctx.settings, now())
                .await
                .unwrap();
        assert_eq!(closed, crate::reliability::status::EXECUTED);
        let shown = crate::activity::describe(
            None,
            Some(&serde_json::from_str(&open.detail_json).unwrap()),
            open.tx_hash.as_deref(),
        );
        assert_eq!(shown["label"], "Gas transfer refunded");
    }

    #[tokio::test]
    async fn status_records_nothing_for_a_saved_send_outside_its_plan() {
        let f = fixture().await;
        let good = reviewed(&f).await;
        // A deposit to a contract the signed route does not list.
        let id = forge(
            &f,
            good,
            Some((Address::repeat_byte(0x99), U256::from(1u64))),
        )
        .await;
        assert!(status(&f.ctx, Some(&f.routes), id).await.is_err());
        assert!(
            f.ctx
                .indexer
                .lock()
                .unwrap()
                .get_operation(&format!("gas_route:{id}"))
                .unwrap()
                .is_none(),
            "no ledger row"
        );
    }

    #[tokio::test]
    async fn a_resolved_route_is_remembered_and_old_plans_are_pruned() {
        let f = fixture().await;
        let id = plan(&f).await.unwrap();
        send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
            .await
            .unwrap();
        f.stub.lock().unwrap().base.mined = Some(true);
        f.stub.lock().unwrap().relay_status = "success".into();
        let recipient = f.ctx.operator.unwrap();
        let settled = earlier_blocks(&f.ctx, Some(&f.routes), 999, recipient, None, None)
            .await
            .unwrap();
        assert_eq!(settled, vec![id]);
        // What prepare and send do with it, under the send lock.
        let lock = f.ctx.send_lock.lock().await;
        for settled in settled {
            mark_resolved(&f.ctx, settled);
        }
        drop(lock);
        let saved = native::load::<Plan, Sent>(&dir(&f.ctx), id).unwrap();
        assert!(saved.sent.unwrap().resolved, "terminal word is kept");
        // Relay's answer is not asked again for a resolved route.
        f.stub.lock().unwrap().relay_status = "waiting".into();
        earlier_blocks(&f.ctx, Some(&f.routes), 999, recipient, None, None)
            .await
            .unwrap();
        // Old resolved plans are removed; recent ones stay.
        assert!(is_route(&f.ctx, id));
        prune(
            &f.ctx,
            saved_plan(&f, id).expires_at + PRUNE_AFTER_SECONDS + 1,
        );
        assert!(!is_route(&f.ctx, id));
    }

    fn saved_plan(f: &Fixture, id: B256) -> Plan {
        native::load::<Plan, Sent>(&dir(&f.ctx), id).unwrap().plan
    }

    #[tokio::test]
    async fn a_refund_reads_as_refunded_in_activity() {
        let f = fixture().await;
        let id = plan(&f).await.unwrap();
        send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
            .await
            .unwrap();
        f.stub.lock().unwrap().base.mined = Some(true);
        f.stub.lock().unwrap().relay_status = "refund".into();
        status(&f.ctx, Some(&f.routes), id).await.unwrap();
        let row = f
            .ctx
            .indexer
            .lock()
            .unwrap()
            .get_operation(&format!("gas_route:{id}"))
            .unwrap()
            .unwrap();
        let shown = crate::activity::describe(
            None,
            Some(&serde_json::from_str(&row.detail_json).unwrap()),
            row.tx_hash.as_deref(),
        );
        assert_eq!(shown["label"], "Gas transfer refunded");
        assert_eq!(shown["category"], "operations");
    }

    #[tokio::test]
    async fn a_guardian_route_to_the_configured_guardian_is_sent() {
        let f = fixture().await;
        let guardian = Address::repeat_byte(0x44);
        f.stub.lock().unwrap().hyper.recipient_balance = U256::ZERO;
        let v = prepare(
            &f.ctx,
            &f.routes,
            "base",
            "hyperevm",
            Role::Guardian,
            Some(guardian),
        )
        .await
        .unwrap();
        let id: B256 = v["plan_id"].as_str().unwrap().parse().unwrap();
        // A different guardian than the plan's is refused.
        let err = send(
            f.ctx.clone(),
            id,
            Some(&f.routes),
            |_| Some(Address::repeat_byte(0x45)),
            || true,
        )
        .await
        .unwrap_err();
        assert!(err.contains("no longer matches"), "{err}");
        let out = send(
            f.ctx.clone(),
            id,
            Some(&f.routes),
            |_| Some(guardian),
            || true,
        )
        .await
        .unwrap();
        assert_eq!(out["status"], "submitted", "{out}");
        assert_eq!(base_sends(&f).len(), 1);
    }

    fn plan_id_of(p: &Plan) -> B256 {
        native::plan_id(p).unwrap()
    }

    // ── The add-network route, sized to the destination's stated need ──────

    #[test]
    fn the_route_amount_is_the_stated_need_never_more_than_need_plus_floor() {
        let (floor, balance) = (U256::from(100u64), U256::from(30u64));
        assert_eq!(route_amount(floor, balance, None), U256::from(70u64));
        assert_eq!(
            route_amount(floor, balance, Some(U256::from(500u64))),
            U256::from(500u64)
        );
        assert_eq!(
            route_amount(floor, balance, Some(U256::from(10u64))),
            U256::from(70u64),
            "never below the gas floor's shortfall"
        );
        for need in [0u64, 10, 70, 500, 10_000] {
            let need = U256::from(need);
            assert!(route_amount(floor, balance, Some(need)) <= need + floor);
        }
        assert_eq!(
            route_amount(floor, U256::from(500u64), Some(U256::ZERO)),
            U256::ZERO
        );
    }

    async fn plan_for_need(f: &Fixture, need: U256) -> Result<Plan> {
        let v = prepare_with_need(
            &f.ctx,
            &f.routes,
            "base",
            "hyperevm",
            Role::Operator,
            None,
            Some(need),
        )
        .await?;
        let id: B256 = v["plan_id"].as_str().unwrap().parse().unwrap();
        Ok(native::load::<Plan, Sent>(&dir(&f.ctx), id).unwrap().plan)
    }

    /// One approval covers the exact amount, the fee cap, the source reserve kept
    /// and the receiving wallet, in the sentence and as fields.
    #[tokio::test]
    async fn the_one_approval_names_amount_fee_cap_reserve_and_recipient() {
        let f = fixture().await;
        let floor = gas_floor_wei(GasRole::Operator, HYPER_PRICE);
        let need = floor * U256::from(3u64);
        let p = plan_for_need(&f, need).await.unwrap();
        assert_eq!(p.amount_out, need, "the stated need, not the floor");
        assert_eq!(p.recipient, f.ctx.operator.unwrap());
        assert_eq!(p.recipient_floor, p.recipient_balance + need);
        let v = status(&f.ctx, Some(&f.routes), plan_id_of(&p))
            .await
            .unwrap();
        let line = v["sentence"].as_str().unwrap();
        for part in [
            delivered_units("hyperevm", p.amount_out),
            native_units("base", p.fee_budget),
            native_units("base", p.payer_floor),
            p.recipient.to_checksum(None),
        ] {
            assert!(line.contains(&part), "{part}: {line}");
        }
        assert!(line.contains("keeps at least"), "{line}");
        assert_eq!(v["consent"]["deliver_raw"], json!(need.to_string()));
        assert_eq!(v["consent"]["fee_cap_raw"], json!(p.fee_budget.to_string()));
        assert_eq!(
            v["consent"]["source_reserve_kept_raw"],
            json!(p.payer_floor.to_string())
        );
        assert_eq!(v["consent"]["recipient"], json!(p.recipient));
        assert!(base_sends(&f).is_empty(), "planning sends nothing");
    }

    /// The send stays inside the approval: Relay's price above the reviewed
    /// ceiling, or a delivery above the reviewed amount, sends nothing; inside
    /// it, one deposit for at most the reviewed amount.
    #[tokio::test]
    async fn a_setup_need_route_is_bound_to_its_reviewed_amount_and_fee_cap() {
        let f = fixture().await;
        let need = gas_floor_wei(GasRole::Operator, HYPER_PRICE) * U256::from(3u64);
        let p = plan_for_need(&f, need).await.unwrap();
        let id = plan_id_of(&p);
        f.stub.lock().unwrap().relay_value = p.max_value + U256::from(1u64);
        let err = send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
            .await
            .unwrap_err();
        assert!(err.contains("price went up"), "{err}");
        assert!(base_sends(&f).is_empty());
        // A plan file stretched past its reviewed target is refused.
        let mut stretched = p.clone();
        stretched.amount_out += U256::from(1u64);
        let forged = forge(&f, stretched, None).await;
        assert!(
            send(f.ctx.clone(), forged, Some(&f.routes), |_| None, || true)
                .await
                .unwrap_err()
                .contains("no longer matches")
        );
        let mut guardian = p.clone();
        guardian.role = Role::Guardian;
        let forged = forge(&f, guardian, None).await;
        assert!(
            send(
                f.ctx.clone(),
                forged,
                Some(&f.routes),
                |_| Some(p.recipient),
                || true
            )
            .await
            .is_err()
        );
        assert!(base_sends(&f).is_empty());
        f.stub.lock().unwrap().relay_value = U256::from(10u128.pow(15));
        let out = send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
            .await
            .unwrap();
        assert_eq!(out["status"], "submitted", "{out}");
        assert_eq!(out["sent_amount_out_raw"], json!(need.to_string()));
        assert_eq!(base_sends(&f).len(), 1);
    }

    /// The source reserve is never spent. A need the agent's spare gas can't
    /// cover above its own floor is refused before anything is signed.
    #[tokio::test]
    async fn a_setup_need_route_never_spends_the_source_reserve() {
        let f = fixture().await;
        let need = gas_floor_wei(GasRole::Operator, HYPER_PRICE) * U256::from(3u64);
        let p = plan_for_need(&f, need).await.unwrap();
        assert!(fits_source(
            p.payer_balance,
            p.max_value,
            p.fee_budget,
            p.payer_floor
        ));
        // Exactly one wei short of value + fees + the agent's own floor.
        f.stub.lock().unwrap().base.payer_balance =
            U256::from(10u128.pow(15)) + p.fee_budget + p.payer_floor - U256::from(1u64);
        let err = plan_for_need(&f, need).await.unwrap_err();
        assert!(err.contains("always keeps for its own gas"), "{err}");
        // Between review and send the balance drops: nothing is sent.
        f.stub.lock().unwrap().base.payer_balance = p.payer_balance;
        let p = plan_for_need(&f, need).await.unwrap();
        f.stub.lock().unwrap().base.payer_balance = p.payer_floor;
        let err = send(
            f.ctx.clone(),
            plan_id_of(&p),
            Some(&f.routes),
            |_| None,
            || true,
        )
        .await
        .unwrap_err();
        assert!(err.contains("its own reserve"), "{err}");
        assert!(base_sends(&f).is_empty());
    }

    /// A resumed setup finds the route already on its way.
    #[tokio::test]
    async fn a_sent_route_is_found_again_by_its_plan_id() {
        let f = fixture().await;
        let operator = f.ctx.operator.unwrap();
        assert_eq!(pending_route_to(&f.ctx, 999, operator).unwrap(), None);
        let p = plan_for_need(&f, U256::from(10u128.pow(16))).await.unwrap();
        let id = plan_id_of(&p);
        send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
            .await
            .unwrap();
        assert_eq!(pending_route_to(&f.ctx, 999, operator).unwrap(), Some(id));
        assert_eq!(pending_route_to(&f.ctx, 1, operator).unwrap(), None);
    }

    // ── The Base offer and the Base extra for later networks, end to end ─────

    use crate::tools::operator_funding::{assemble, later_chains_gas, route_offer};

    const BOUND: std::time::Duration = std::time::Duration::from_secs(25);

    fn rpc_chains() -> Vec<String> {
        vec!["base".into(), "hyperevm".into()]
    }

    #[tokio::test]
    async fn the_base_extra_is_priced_by_relay_for_each_later_network() {
        let f = fixture().await;
        let operator = f.ctx.operator.unwrap();
        let row = later_chains_gas(
            Some(&f.routes),
            rpc_chains(),
            &f.ctx.providers,
            operator,
            &Default::default(),
            BOUND,
        )
        .await
        .expect("a row for the later network");
        assert_eq!(row.name, "later_chains_gas");
        assert_eq!(
            row.amount,
            Some(U256::from(10u128.pow(15))),
            "Relay's own price"
        );
        assert_eq!(f.stub.lock().unwrap().quotes, 1);
        // No signed route, or no later network: no row at all.
        assert!(
            later_chains_gas(
                None,
                rpc_chains(),
                &f.ctx.providers,
                operator,
                &Default::default(),
                BOUND
            )
            .await
            .is_none()
        );
        assert!(
            later_chains_gas(
                Some(&f.routes),
                vec!["base".into()],
                &f.ctx.providers,
                operator,
                &Default::default(),
                BOUND
            )
            .await
            .is_none()
        );
    }

    /// The Base figure carries each later network's whole setup shortfall, not
    /// only its operator and guardian floors.
    #[tokio::test]
    async fn the_base_extra_covers_each_later_networks_setup() {
        let f = fixture().await;
        let operator = f.ctx.operator.unwrap();
        let floors = gas_floor_wei(GasRole::Operator, HYPER_PRICE)
            .saturating_add(gas_floor_wei(GasRole::Guardian, HYPER_PRICE));
        let have = f.stub.lock().unwrap().hyper.recipient_balance;
        let setup = floors * U256::from(4u64);
        let needs = std::collections::BTreeMap::from([("hyperevm".to_string(), Ok(setup))]);
        let row = later_chains_gas(
            Some(&f.routes),
            rpc_chains(),
            &f.ctx.providers,
            operator,
            &needs,
            BOUND,
        )
        .await
        .expect("a row for the later network");
        assert!(row.amount.is_some(), "{:?}", row.detail);
        assert_eq!(
            f.stub.lock().unwrap().asked_out,
            vec![relay_pace::amount_to_ask(setup.max(floors.saturating_sub(have))).to_string()],
            "Relay is asked for the setup shortfall"
        );
        // Never below the floors when the setup needs less.
        f.stub.lock().unwrap().asked_out.clear();
        let small = std::collections::BTreeMap::from([("hyperevm".to_string(), Ok(U256::ZERO))]);
        later_chains_gas(
            Some(&f.routes),
            rpc_chains(),
            &f.ctx.providers,
            operator,
            &small,
            BOUND,
        )
        .await
        .expect("a row");
        let asked = f.stub.lock().unwrap().asked_out.clone();
        assert!(
            asked.is_empty()
                || asked
                    == vec![relay_pace::amount_to_ask(floors.saturating_sub(have)).to_string()],
            "{asked:?}"
        );
    }

    /// A later network whose setup couldn't be priced leaves the whole row
    /// unpriced, never a figure that is quietly too low.
    #[tokio::test]
    async fn an_unpriced_later_setup_leaves_the_row_unpriced() {
        let f = fixture().await;
        let operator = f.ctx.operator.unwrap();
        let needs = std::collections::BTreeMap::from([(
            "hyperevm".to_string(),
            Err("part of this network's setup couldn't be priced".to_string()),
        )]);
        let row = later_chains_gas(
            Some(&f.routes),
            rpc_chains(),
            &f.ctx.providers,
            operator,
            &needs,
            BOUND,
        )
        .await
        .expect("unpriced, not omitted");
        assert_eq!(row.amount, None);
        assert!(row.detail.is_some());
        assert_eq!(f.stub.lock().unwrap().quotes, 0, "nothing is quoted");
    }

    #[tokio::test]
    async fn a_refused_or_stalled_relay_leaves_the_row_unpriced_never_missing() {
        let f = fixture().await;
        let operator = f.ctx.operator.unwrap();
        // Refused: Relay's deposit contract is not the signed one.
        let mut other = f.routes.clone();
        other.chains.get_mut("8453").unwrap().contracts = vec![Address::repeat_byte(0x55)];
        let row = later_chains_gas(
            Some(&other),
            rpc_chains(),
            &f.ctx.providers,
            operator,
            &Default::default(),
            BOUND,
        )
        .await
        .expect("unpriced, not omitted");
        assert_eq!(row.amount, None);
        // Stalled: a Relay that accepts and never answers, under the bound.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let stalled = format!("http://{}", listener.local_addr().unwrap());
        let hold = tokio::spawn(async move {
            let mut open = vec![];
            while let Ok((socket, _)) = listener.accept().await {
                open.push(socket);
            }
        });
        let mut slow = f.routes.clone();
        slow.api_base = stalled;
        let started = std::time::Instant::now();
        let row = later_chains_gas(
            Some(&slow),
            rpc_chains(),
            &f.ctx.providers,
            operator,
            &Default::default(),
            std::time::Duration::from_millis(300),
        )
        .await
        .expect("unpriced, not omitted");
        hold.abort();
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        assert_eq!(row.amount, None);
        assert!(row.detail.is_some());
        // The Base figure stays known beside it.
        let base = vec![crate::onboard::funding::Component::known(
            "operator_reserve",
            U256::from(7u64),
            "x",
        )];
        let mut all = base.clone();
        all.push(row);
        let value = assemble(Some(U256::ZERO), &all, json!({"chain": "base"}));
        assert_eq!(value["known_shortfall_wei"], "7");
        assert_eq!(value["chain"], "base");
        assert_eq!(value["components"][1]["name"], "later_chains_gas");
    }

    #[tokio::test]
    async fn the_offer_names_base_only_with_a_route_and_spare_gas() {
        use crate::tools::gas_route_tools::GasRoute;
        let f = fixture().await;
        let operator = f.ctx.operator.unwrap();
        let route = GasRoute::Catalog(f.routes.clone());
        let need = gas_floor_wei(GasRole::Operator, HYPER_PRICE) * U256::from(3u64);
        let offer = route_offer(
            &f.ctx,
            &route,
            "hyperevm",
            operator,
            Some("hyper"),
            Some(need),
            None,
        )
        .await;
        assert_eq!(offer["available"], true, "{offer}");
        assert_eq!(offer["from_chain"], "base");
        // The offer names the one call that plans it, with its Safe.
        assert_eq!(offer["next_call"], "prepare_gas_route");
        assert_eq!(offer["arguments"]["to_chain"], "hyperevm");
        assert_eq!(offer["arguments"]["safe"], "hyper");
        assert!(
            dir(&f.ctx).read_dir().map_or(true, |d| d.count() == 0),
            "an offer writes no plan"
        );
        let none = route_offer(
            &f.ctx,
            &GasRoute::None,
            "hyperevm",
            operator,
            None,
            Some(need),
            None,
        )
        .await;
        assert_eq!(none["reason"], "no_signed_route");
        let unread = route_offer(
            &f.ctx,
            &GasRoute::Unreadable(ROUTE_UNREADABLE.into()),
            "hyperevm",
            operator,
            None,
            Some(need),
            None,
        )
        .await;
        assert_eq!(unread["reason"], "route_unreadable");
        // Spare gas that can't cover this need, its fees and the agent's own
        // reserve is never offered.
        let probe = native::load::<Plan, Sent>(
            &dir(&f.ctx),
            plan_id_of(&plan_for_need(&f, need).await.unwrap()),
        )
        .unwrap()
        .plan;
        f.stub.lock().unwrap().base.payer_balance =
            U256::from(10u128.pow(15)) + probe.fee_budget + probe.payer_floor - U256::from(1u64);
        let short = route_offer(&f.ctx, &route, "hyperevm", operator, None, Some(need), None).await;
        assert_eq!(short["available"], false, "{short}");
        assert_eq!(short["reason"], "no_spare_source_gas");
        f.stub.lock().unwrap().base.payer_balance = U256::ZERO;
        let dry = route_offer(&f.ctx, &route, "hyperevm", operator, None, Some(need), None).await;
        assert_eq!(dry["reason"], "no_spare_source_gas");
        assert!(base_sends(&f).is_empty());
    }

    /// A resumed stop names the transfer already on its way.
    #[tokio::test]
    async fn the_offer_names_a_route_already_on_its_way() {
        use crate::tools::gas_route_tools::GasRoute;
        let f = fixture().await;
        let operator = f.ctx.operator.unwrap();
        let p = plan_for_need(&f, U256::from(10u128.pow(16))).await.unwrap();
        let id = plan_id_of(&p);
        send(f.ctx.clone(), id, Some(&f.routes), |_| None, || true)
            .await
            .unwrap();
        let offer = route_offer(
            &f.ctx,
            &GasRoute::Catalog(f.routes.clone()),
            "hyperevm",
            operator,
            None,
            None,
            None,
        )
        .await;
        assert_eq!(offer["reason"], "route_in_flight", "{offer}");
        assert_eq!(offer["plan_id"], json!(id));
    }

    /// An earlier route record that can't be read blocks; it is never skipped.
    #[tokio::test]
    async fn an_unreadable_earlier_route_record_blocks() {
        let f = fixture().await;
        std::fs::create_dir_all(dir(&f.ctx)).unwrap();
        std::fs::write(
            dir(&f.ctx).join(format!("{:x}.json", B256::repeat_byte(9))),
            b"not a plan",
        )
        .unwrap();
        let err = earlier_blocks(
            &f.ctx,
            Some(&f.routes),
            999,
            f.ctx.operator.unwrap(),
            None,
            None,
        )
        .await
        .unwrap_err();
        assert!(err.contains("can't be read"), "{err}");
        assert!(plan(&f).await.is_err(), "no new plan beside it");
    }

    /// The later-networks row is dropped from the ask if the networks or the
    /// signed route changed while it was priced.
    #[test]
    fn the_later_networks_row_follows_the_scope_check() {
        use crate::tools::operator_funding::later_scope_unchanged;
        let routes = RelayRoutes {
            api_base: "https://relay.example".into(),
            chains: Default::default(),
        };
        let chains = vec!["base".to_string(), "hyperevm".to_string()];
        assert!(later_scope_unchanged(
            &chains,
            Some(&routes),
            &chains,
            Some(&routes)
        ));
        assert!(!later_scope_unchanged(
            &chains,
            Some(&routes),
            &chains[..1],
            Some(&routes)
        ));
        let mut moved = routes.clone();
        moved.api_base = "https://relay.example/other".into();
        assert!(!later_scope_unchanged(
            &chains,
            Some(&routes),
            &chains,
            Some(&moved)
        ));
        assert!(!later_scope_unchanged(
            &chains,
            Some(&routes),
            &chains,
            None
        ));
    }
}

#[cfg(test)]
mod delivered_units_tests {
    use super::*;

    /// 201465259603243 wei is said as 0.000201 HYPE (never rounded up to
    /// 0.0003), so the sentence agrees with `deliver_raw`.
    #[test]
    fn a_delivered_amount_is_never_rounded_up() {
        let raw = U256::from(201_465_259_603_243u64);
        assert_eq!(delivered_units("hyperevm", raw), "0.000201 HYPE");
        assert_eq!(
            native_units("hyperevm", raw),
            "0.0003 HYPE",
            "caps still round up"
        );
        assert_eq!(
            delivered_units("hyperevm", U256::from(10u64).pow(U256::from(18))),
            "1 HYPE"
        );
        assert_eq!(
            delivered_units("hyperevm", U256::from(5u64)),
            "0.000000000000000005 HYPE"
        );
    }
}
