//! The funding plan's reads, the owner's approval and Orbit carrying it out.
//! The rules live in `crate::onboard::funding_plan`; this file reads the
//! existing planners and calls the existing send paths.
//!
//! - `get_funding_plan` (tool): the current plan, or a new one made from
//!   the planners' own quotes. Sends nothing.
//! - The approval is NOT a tool: it is the owner route
//!   `POST /api/onboarding/funding-plan/approve` (owner token and same
//!   origin), served by [`Service::approve_funding_plan_for_owner`].
//! - `run_funding_plan` (tool): carries out whatever is due now, each send
//!   priced again within its line, simulated by its own send path, and the
//!   whole plan stopped by anything outside it.
//!
//! The older per-spend tools (`prepare_gas_route` / `send_prepared_gas`,
//! `enable_guardian_protection`, the operator guardian funding pair,
//! `acquire_credential`) stay as they are: the plan is a consent layer over
//! them, not a gate in front of them, and each keeps its own pending checks.
use super::base_gas_top_up::NO_AGENT_WALLET;
use super::owner_chat_steps::{OwnerAnswer, OwnerSignedStep, refusal};
use super::{Service, json_pretty};
use crate::onboard::funding_plan::{
    self as fp, Fresh, Kind, Line, LineState, Outside, Record, Status,
};
use crate::watchdog_settings::Identity;
use alloy::primitives::{Address, B256, U256};
use rmcp::{
    ErrorData as McpError,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, Content},
    tool, tool_router,
};
use serde::Deserialize;
use serde_json::{Value, json};

type Result<T> = std::result::Result<T, String>;

/// [`fp::save`] on a blocking thread, so its record-lock wait never parks an
/// async worker.
pub(super) async fn fp_save(state: &std::path::Path, key: &[u8], record: &Record) -> Result<()> {
    let (state, key, record) = (state.to_path_buf(), key.to_vec(), record.clone());
    tokio::task::spawn_blocking(move || fp::save(&state, &key, &record))
        .await
        .map_err(|_| fp::CHANGED.to_string())?
}

pub(super) const BASE: &str = "base";
const CURATOR: &str = "dialectic";

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetFundingPlanArgs {
    /// Make a new plan when the current one is not in force (not yet
    /// approved, expired, stopped or complete). An approved plan in force,
    /// or one with a send still being confirmed, is returned unchanged.
    #[serde(default)]
    pub refresh: Option<bool>,
    /// Every network the owner chose for this setup (for example
    /// ["base","hyperevm"]), including ones with no connection set up yet:
    /// those are priced through Orbit's default public connection. Recorded
    /// for the plan and the gas figure on Base; a changed choice makes a new
    /// plan unless an approved one is in force. Omit to keep the recorded
    /// choice.
    #[serde(default)]
    pub chains: Option<Vec<String>>,
    /// Only when the user asks for a new plan although the approved one is
    /// waiting for lower costs: that plan's digest. The new plan takes its
    /// place and its approval ends at once. Any other plan in force is kept.
    #[serde(default)]
    pub replace_waiting: Option<String>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RunFundingPlanArgs {}

/// What one line's planner answered just now.
enum Due {
    /// Ready to send: the fresh step and how to send it.
    Send(Box<Fresh>, SendBy),
    /// Nothing is needed any more.
    NotNeeded,
    /// Not yet (the Safe there isn't set up, the gas hasn't arrived, ...).
    Later(String),
    /// The guardian's line waits for the agent wallet's own gas there: how much it
    /// needs and where to send it (`operator_funding`).
    WaitsForAgentGas(serde_json::Value),
    /// A gas move waits because the agent's wallet on its source network is short:
    /// the step names the owner's funding step.
    SourceShort(serde_json::Value),
    /// Outside the plan.
    Outside(Outside),
    /// Costs more than the plan allows right now: it waits. `asked`: Relay was asked for this.
    AbovePlan { why: String, asked: bool },
    /// Relay priced the plan too high a moment ago and is asked again at `0`.
    HeldUntil(i64),
}

/// A step that waits for lower costs. Only the agent reads it. Nothing in Orbit runs the plan by
/// itself: the open owner page does, or the agent asks again, so the step says to.
fn above_plan_step(id: &str, why: &str, next: Option<i64>) -> serde_json::Value {
    json!({"id": id, "state": "waiting", "waits_for": "lower_fees", "next_check_at": next,
    "why": match next {
        Some(at) => format!("{why} Nothing was sent. Next check at {}.", super::plan_fee_wait::time(at)),
        None => format!("{why} Nothing was sent. Check again later with the same plan; it goes on once costs are lower."),
    }})
}

/// The words for a guardian line waiting on the agent's gas.
const AGENT_GAS_WAIT: &str = "Waits for your agent's gas there.";

/// The waiting step, with the agent wallet's own gas ask: the amount and
/// address (`operator_funding`) and the step that sends it (`next`).
fn agent_gas_wait_step(id: &str, chain: &str, funding: serde_json::Value) -> serde_json::Value {
    let next = format!(
        "The guardian's gas waits for your agent's own gas on {}. operator_funding shows how much to send and the address (and a route, when one is offered). Once it has arrived, run run_funding_plan again; the guardian line then goes on by itself.",
        crate::kit_chain::display_name(chain)
    );
    json!({"id": id, "state": "waiting", "why": AGENT_GAS_WAIT,
        "operator_funding": funding, "next": next})
}

/// A gas move the plan can't make yet because the agent's wallet on the source
/// network holds too little. Nothing in the plan pays it, so the waiting step
/// says where to send, how much (the measured shortfall, reserve included) and
/// on which network, as `operator_funding` does for the agent's own gas.
pub(crate) fn source_short_step(
    id: &str,
    from_chain: &str,
    operator: Address,
    short: &crate::gas_route::Short,
) -> serde_json::Value {
    json!({"id": id, "state": "waiting", "why": crate::redact::scrub(&short.message),
    "source_funding": {
        "chain": from_chain,
        "address": operator.to_checksum(None),
        "shortfall_wei": short.need.to_string(),
        "amount": crate::gas_route::native_units(from_chain, short.need),
    }})
}

enum SendBy {
    Route(B256),
    Guardian(Identity, B256),
    /// The Safe-paid top-up of the agent's Base wallet.
    TopUp(Box<TopUpSend>),
}

/// One run of the Safe-paid top-up: the Base Safe, the reference its keys
/// come from (it names the number of sends), and the signed terms.
struct TopUpSend {
    machine: String,
    operator: Address,
    reference: String,
    terms: fp::TopUpTerms,
}

impl SendBy {
    fn reference(&self) -> String {
        match self {
            Self::Route(id) | Self::Guardian(_, id) => format!("{id:?}"),
            Self::TopUp(t) => t.reference.clone(),
        }
    }
}

/// Where one top-up send stands in the execution ledger.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyState {
    /// Executed and succeeded (a send under this key replays it).
    Done,
    /// Executed and reverted or dropped: final, its fee paid.
    Reverted,
    /// Cancelled with the user's approval: final, and the cancel's fee was paid.
    Cancelled,
    /// Broadcast and not settled yet (or unreadable).
    InFlight,
    /// Never sent.
    Unsent,
}

/// What a top-up that stopped means for its line, from the ledger: a send
/// in flight keeps it attempted (recovered under the same keys, so nothing
/// is paid twice); a revert, or a top-up stopped part way, ends it with its
/// fees paid (a new plan sizes what is left); nothing sent at all prices it
/// again.
fn top_up_outcome(swap: Option<KeyState>, calls: &[KeyState], why: String) -> Outcome {
    let all = swap.iter().chain(calls.iter());
    if all.clone().any(|s| *s == KeyState::InFlight) {
        return Outcome::Unknown(why);
    }
    if all
        .clone()
        .any(|s| matches!(s, KeyState::Reverted | KeyState::Cancelled))
    {
        return Outcome::Failed(why, true);
    }
    if calls.iter().all(|s| *s == KeyState::Done) {
        return Outcome::Sent;
    }
    if all.into_iter().all(|s| *s == KeyState::Unsent) {
        return Outcome::NothingSent(why);
    }
    Outcome::Failed(why, true)
}

/// One execution-ledger row's status, failing closed: only `success` is done
/// and only `reverted` is a final failure. Everything else (`pending`,
/// `unknown_broadcast`, `manual_check_required`, `dropped`, any unknown status)
/// may still land, so it reads as in flight and the step stays attempted under
/// its keys; reading it as failed would let a new plan pay again.
fn exec_key_state(status: &str) -> KeyState {
    use crate::broadcast_outcome::exec_status;
    match status {
        exec_status::SUCCESS => KeyState::Done,
        exec_status::REVERTED => KeyState::Reverted,
        _ => KeyState::InFlight,
    }
}

fn key_state(ctx: &crate::pipeline::PipelineCtx, key: &str) -> KeyState {
    let row = match ctx.indexer.lock() {
        Ok(store) => store.get_execution(key),
        Err(_) => return KeyState::InFlight,
    };
    match row {
        Ok(Some(row)) => exec_key_state(&row.status),
        Ok(None) => match crate::writes::execute::already_broadcast(&ctx.indexer, key) {
            Ok(None) => KeyState::Unsent,
            Ok(Some((_, status))) if status == crate::reliability::status::CANCELLED => {
                KeyState::Cancelled
            }
            _ => KeyState::InFlight,
        },
        Err(_) => KeyState::InFlight,
    }
}

/// The top-up's words while it stops or waits.
const TOP_UP_SWAP_ABOVE: &str =
    "Swapping for your agent's gas now costs more than the plan allows, so nothing was swapped.";
const TOP_UP_SWAP_GONE: &str =
    "Your Safe no longer holds enough to swap for your agent's gas, so nothing was swapped.";
const TOP_UP_CANCELLED: &str = "A step of the top-up for your agent's gas was cancelled with your approval, so the rest wasn't sent. If you still want it, ask your agent to prepare the top-up again.";
/// The same while another send of it can still arrive.
const TOP_UP_CANCELLED_WAITS: &str = "A step of the top-up for your agent's gas was cancelled. Another one is still being confirmed.";
const TOP_UP_FIRST: &str = "Waits for your Safe to top up your agent's gas on Base first.";

/// What a send path answered: only an outcome that may have left the wallet
/// keeps the line attempted.
#[derive(Debug, PartialEq)]
enum Outcome {
    Sent,
    NotNeeded,
    /// Definitely nothing signed or sent: the line is priced again.
    NothingSent(String),
    /// The Safe-paid top-up's swap costs more than approved right now, and nothing of the top-up
    /// was sent: it waits for lower costs.
    SwapAbovePlan,
    /// Something was signed and its outcome isn't known yet.
    Unknown(String),
    /// Ended for good without sending (reverted, never landed, needs a new price
    /// after preparation). Frees the plan. The flag says whether network fees
    /// were paid on the way.
    Failed(String, bool),
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// A plan's steps still being confirmed, by line and reference.
fn open_attempts(r: &Record) -> Vec<(String, String)> {
    r.states
        .iter()
        .filter_map(|(id, s)| match s {
            LineState::Attempted { reference, .. } => Some((id.clone(), reference.clone())),
            _ => None,
        })
        .collect()
}

/// The only plan a new one never replaces is the one in force (approved, its
/// approval verifying, not expired, stopped or ended).
fn kept_in_force(r: &Record, at: i64) -> bool {
    r.status(at) == Status::Active
}

/// The plan with what it waits for.
fn plan_shown(r: &Record, at: i64) -> serde_json::Value {
    let mut out = fp::public(r, at);
    super::plan_fee_wait::describe(&mut out, r, at);
    out
}

/// The user asked to replace exactly this approved plan, which waits for lower costs: the new one
/// takes its place, so two are never valid at once. `refresh` alone never does: pages send it
/// without a click.
fn replaces_waiting(r: &Record, args: &GetFundingPlanArgs) -> bool {
    args.replace_waiting
        .as_deref()
        .and_then(|d| d.parse::<B256>().ok())
        == Some(r.digest)
        && super::plan_fee_wait::waiting(r.digest)
}

/// Checked under the record lock against what is there now: a plan approved
/// meanwhile is never replaced (only `waiting`, the one the user asked to
/// replace while it waits for lower costs); any other only with exactly the
/// steps judged before (their references move with them).
fn may_replace(
    current: Option<&Record>,
    open_before: &[(String, String)],
    waiting: Option<B256>,
    at: i64,
) -> std::result::Result<(), String> {
    match current {
        Some(c) if kept_in_force(c, at) && waiting != Some(c.digest) => {
            Err("A spending plan was just approved; read it again.".into())
        }
        Some(c) if open_attempts(c) != open_before => {
            Err("The current spending plan changed; read it again.".into())
        }
        _ => Ok(()),
    }
}

/// What a guardian funding answer means for the line.
fn guardian_outcome(value: &Value) -> Outcome {
    match value["status"].as_str() {
        // Only a confirmed transfer is done; a submitted one is being confirmed and
        // is recovered (to `transfer_confirmed`) next run.
        Some("transfer_confirmed") => Outcome::Sent,
        Some("already_funded") => Outcome::NotNeeded,
        _ => Outcome::Unknown("The guardian's gas is being confirmed.".into()),
    }
}

/// A gas transfer that answered with an error: nothing signed is a definite
/// "nothing sent"; a signed deposit is final only once proven absent
/// (`not_on_chain`, an Ok answer), so a passed window alone stays unknown.
fn route_failure(why: String, signed: std::result::Result<bool, String>) -> Outcome {
    match signed {
        Ok(false) => Outcome::NothingSent(why),
        _ => Outcome::Unknown(why),
    }
}

/// The new plan's lines with the expired plan's unfinished steps carried in
/// (their approved line replaces any freshly priced line of the same id),
/// and those steps marked as still being confirmed under their reference.
fn with_carried(
    mut lines: Vec<Line>,
    carried: &[(Line, String)],
    operator: Address,
    at: i64,
) -> Result<Record> {
    lines.retain(|l| !carried.iter().any(|(c, _)| c.id == l.id));
    lines.extend(carried.iter().map(|(l, _)| l.clone()));
    let mut record = Record::new(fp::Terms::new(operator, lines, at))?;
    for (line, reference) in carried {
        record.mark(
            &line.id,
            LineState::Attempted {
                reference: reference.clone(),
                at,
            },
        );
    }
    Ok(record)
}

/// What a gas transfer's answer means for the line: one that never landed, or
/// wasn't needed, is never "done".
fn route_outcome(value: &Value) -> Outcome {
    match value["status"].as_str() {
        Some("already_funded") => Outcome::NotNeeded,
        Some("not_on_chain") => Outcome::Failed(
            "The gas transfer never went through; nothing was moved.".into(),
            false,
        ),
        // A deposit whose receipt shows a revert moved nothing but paid its fee. Only
        // a deposit seen landed is done; a fresh broadcast, or one out of retries
        // and unseen, is being confirmed and is recovered under its reference
        // until its receipt is read. A deposit that landed but that Relay
        // refunded, or can neither deliver nor refund, moved no gas there: ended
        // for good, its fees paid.
        _ if value["delivery"] == "refunded" && value["source_confirmed"] == true => Outcome::Failed(
            "Relay couldn't deliver the gas and refunded your agent's wallet; only network fees were paid.".into(),
            true,
        ),
        _ if value["delivery"] == "failed_for_good" && value["source_confirmed"] == true => {
            Outcome::Failed(RELAY_FAILED_FOR_GOOD.into(), true)
        }
        // Relay can still deliver or refund it: being confirmed, until the status read
        // says the wait is over.
        _ if value["delivery"] == "failed" && value["source_confirmed"] == true => {
            if value["failed_wait_over"] == true {
                Outcome::Failed(RELAY_FAILED.into(), true)
            } else {
                Outcome::Unknown(RELAY_MAY_STILL_DELIVER.into())
            }
        }
        _ if value["delivery"] == "delivered" && value["source_confirmed"] != false => {
            Outcome::Sent
        }
        _ => match value.get("source_confirmed") {
            Some(Value::Bool(false)) => Outcome::Failed(
                "The gas transfer didn't go through; only its network fee was paid.".into(),
                true,
            ),
            Some(Value::Bool(true)) => Outcome::Sent,
            _ => Outcome::Unknown("The gas transfer is being confirmed.".into()),
        },
    }
}

/// A chosen network can't be checked against the signed routes.
pub(super) const ROUTES_UNREADABLE: &str = "Orbit can't read how gas moves between networks right now, so no spending plan was made. Try again in a moment.";

/// A chosen network the signed Relay routes don't serve.
fn not_routable(chain: &str) -> String {
    format!(
        "Orbit can't move gas to {} yet, so it can't be part of the spending plan. Leave it out and add it after setup.",
        crate::kit_chain::display_name(chain)
    )
}

/// A chosen network whose connection isn't set up yet.
pub(crate) fn not_connected(chain: &str) -> String {
    format!(
        "Orbit can't send gas on {} yet: this computer isn't connected to that network. Ask your agent to add a connection for it.",
        crate::kit_chain::display_name(chain)
    )
}

/// A signature over another text, for example a link handed out before Orbit
/// was updated.
pub(crate) const RESIGN_NEW_LINK: &str = "That signature isn't from a wallet that controls this Safe, or it isn't for this spending plan's current text, so nothing was approved. If the owner signed a link from before Orbit was updated, signing the same link again won't work: call present_funding_plan_for_signing for a new link and give them that one.";

/// Networks passed while an approved plan is in force.
pub(crate) const CHAINS_AFTER_PLAN: &str =
    "The current spending plan stays as it is; the networks you passed apply to the next plan.";

/// Relay's "failed", once Orbit no longer waits for it: whether it is refunded
/// isn't known, so the words say to check.
pub(crate) const RELAY_FAILED: &str =
    "The gas didn't arrive on the other network; check your agent's wallet for a refund.";

/// Relay's "failed" while it can still deliver or refund.
pub(crate) const RELAY_MAY_STILL_DELIVER: &str = "Relay couldn't deliver the gas yet; it may still arrive or be refunded. Orbit waits up to an hour before anything else is sent for it.";

/// Neither delivered nor refunded, and Relay does nothing more on its own.
pub(crate) const RELAY_FAILED_FOR_GOOD: &str = "The gas didn't arrive on the other network and Relay couldn't refund it; it needs Relay's support.";

/// The line's words must not say that only fees were paid.
fn refund_check(why: &str) -> bool {
    why == RELAY_FAILED || why == RELAY_FAILED_FOR_GOOD
}

/// Why no spending plan was made, with a stable `code` (and whether trying
/// again can help) for the owner page and the agent to route on. Refusals
/// without a code are plain words only.
#[derive(Debug)]
pub(crate) struct PlanRefused {
    pub message: String,
    pub code: Option<&'static str>,
    pub retry: Option<bool>,
    /// The ways out, in order (`install_gas_top_up`, `fund_safe`,
    /// `send_yourself`), when the agent is short and the Safe can't pay.
    pub options: Option<&'static [&'static str]>,
}

impl From<String> for PlanRefused {
    fn from(message: String) -> Self {
        Self {
            message,
            code: None,
            retry: None,
            options: None,
        }
    }
}

impl From<&str> for PlanRefused {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

impl std::ops::Deref for PlanRefused {
    type Target = str;
    fn deref(&self) -> &str {
        &self.message
    }
}

impl std::fmt::Display for PlanRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl PlanRefused {
    pub(crate) fn to_mcp(&self) -> McpError {
        let mut data = json!({});
        if let Some(code) = self.code {
            data["code"] = json!(code);
        }
        if let Some(retry) = self.retry {
            data["retry"] = json!(retry);
        }
        if let Some(options) = self.options {
            data["options"] = json!(options);
        }
        McpError::invalid_params(crate::redact::scrub(&self.message), self.code.map(|_| data))
    }
}

/// A gas route the plan couldn't make, said as what happened, with its own
/// next step. Only a failed network read says to try again.
pub(crate) fn route_refused(name: &str, e: crate::gas_route::PlanError) -> PlanRefused {
    use crate::gas_route::PlanError as E;
    let (message, code, retry) = match e {
        E::Underfunded(m) => (m.message, "source_gas_short", false),
        E::Reserve(m) => (m.message, "source_reserve_short", false),
        E::AboveCap(m) | E::NeedAboveCap(m) => (m, "above_approved_plan", false),
        // Relay counts by the minute, so "in a moment" would be refused again.
        E::Transient(why) if why == crate::gas_route::relay::BUSY => (
            format!(
                "Orbit couldn't get a price for the gas on {name} right now. Nothing was sent. Try again in a minute."
            ),
            "gas_price_unavailable",
            true,
        ),
        E::Transient(_) => (
            format!("Orbit couldn't price the gas for {name} right now. Try again in a moment."),
            "gas_price_unavailable",
            true,
        ),
        // Not reached (the caller skips it); said plainly all the same.
        E::NothingToSend(m) => (m, "not_needed", false),
        E::ByHand(m) => (m, "paid_by_hand", false),
        // A planning read sends nothing, and "right now" would contradict
        // retry: false, so neither is quoted.
        E::Other(m) => (
            format!(
                "Orbit couldn't plan the gas for {name}: {}.",
                crate::redact::scrub(
                    // A reason that opens a sentence with "The" reads lower case after
                    // the colon.
                    &m.trim_end_matches('.')
                        .trim_end_matches("; nothing was sent")
                        .trim_end_matches(" right now")
                        .replacen("The ", "the ", usize::from(m.starts_with("The ")))
                )
            ),
            "gas_route_refused",
            false,
        ),
    };
    PlanRefused {
        message,
        code: Some(code),
        retry: Some(retry),
        options: None,
    }
}

/// An invalid signature says to ask for a new link.
fn new_link_on_invalid(e: McpError) -> McpError {
    let invalid = e
        .data
        .as_ref()
        .is_some_and(|d| d["code"] == crate::tools::owner_chat_steps::SIGNATURE_INVALID.code);
    if !invalid {
        return e;
    }
    McpError::invalid_params(
        RESIGN_NEW_LINK,
        Some(
            json!({"code": crate::tools::owner_chat_steps::SIGNATURE_INVALID.code,
            "next": {"tool": "present_funding_plan_for_signing", "args": {}}}),
        ),
    )
}

impl Service {
    /// The key the owner's approval is tagged with, derived from the owner
    /// page's token. Without it (no owner page yet) the key is empty: an
    /// unapproved plan can still be read, and no approval verifies.
    pub(crate) fn funding_plan_key(&self) -> Result<Vec<u8>> {
        Ok(crate::owner::funding_plan_approval_key(&self.settings())
            .map(|k| k.to_vec())
            .unwrap_or_default())
    }

    /// The one configured Safe on `chain`, when exactly one is set up there.
    pub(crate) fn plan_safe(&self, chain: &str) -> Option<(String, Identity)> {
        let settings = self.settings();
        let mut on = settings.machines.iter().filter(|(_, c)| {
            crate::kit_chain::canonicalize(&c.chain) == chain && !c.safe.is_zero()
        });
        match (on.next(), on.next()) {
            (Some((name, cfg)), None) => Some((
                name.clone(),
                Identity {
                    safe: name.clone(),
                    expected_safe: cfg.safe,
                    expected_chain_id: crate::chain::chain_id_for(chain)?,
                },
            )),
            _ => None,
        }
    }

    /// The Safe on `chain` this line is for: it must be the address the plan named,
    /// when it named one.
    fn line_safe(&self, line: &Line) -> std::result::Result<(String, Identity), Due> {
        let Some((name, identity)) = self.plan_safe(&line.chain) else {
            return Err(Due::Later("Waits until your Safe there is set up.".into()));
        };
        // The line must name its Safe; one that doesn't is refused, never matched to
        // whichever Safe is there.
        if line.safe_address != Some(identity.expected_safe) {
            return Err(Due::Outside(Outside::changed(format!(
                "The Safe on {} is outside the plan you approved.",
                crate::kit_chain::display_name(&line.chain)
            ))));
        }
        Ok((name, identity))
    }

    /// The Safe address a new line is for: the configured Safe, or the
    /// address the owner's wallets create it at.
    async fn plan_safe_address(&self, chain: &str, operator: Address) -> Option<Address> {
        if let Some((_, identity)) = self.plan_safe(chain) {
            return Some(identity.expected_safe);
        }
        let settings = self.settings();
        let store =
            crate::onboard::quick_setup::Store::new(settings.state_dir().join("quick-setup"));
        // The wallets recorded for this network, or (the same wallets own the Safe on
        // every network) the ones recorded on Base.
        let seed = crate::onboard::quick_setup::recorded_seed(&store, chain, operator)
            .ok()
            .flatten()
            .or_else(|| {
                crate::onboard::quick_setup::recorded_seed(&store, BASE, operator)
                    .ok()
                    .flatten()
            })?;
        let provider = self.providers().get(chain).ok()?.clone();
        // The Safe the line is for, before it exists too (an upgraded install's next
        // network is shown for money only once handed over).
        crate::onboard::predicted_safe::address(&provider, &seed)
            .await
            .ok()
    }

    /// The networks the owner chose, checked against Orbit's known networks and the
    /// signed Relay routes, then recorded. Whether the choice changed.
    async fn record_chosen(&self, chains: &[String]) -> Result<bool> {
        let mut keys = vec![];
        for raw in chains {
            let key = crate::kit_chain::canonicalize(raw);
            let (Some(_), Some(id)) = (
                crate::kit_chain::network_by_key(&key),
                crate::chain::chain_id_for(&key),
            ) else {
                return Err(format!(
                    "Orbit doesn't know the network \"{}\", so no spending plan was made. Use a network name Orbit lists.",
                    raw.trim()
                ));
            };
            keys.push((key, id));
        }
        if keys.iter().any(|(k, _)| k != BASE) {
            let routes = match self.gas_route().await {
                super::gas_route_tools::GasRoute::Installed(r)
                | super::gas_route_tools::GasRoute::Catalog(r) => r,
                _ => return Err(ROUTES_UNREADABLE.into()),
            };
            if let Some((key, _)) = keys
                .iter()
                .find(|(k, id)| k != BASE && routes.contracts(*id).is_none())
            {
                return Err(not_routable(key));
            }
        }
        let keys: Vec<String> = keys.into_iter().map(|(k, _)| k).collect();
        let state = self.settings().state_dir();
        tokio::task::spawn_blocking(move || fp::record_chosen_networks(&state, &keys))
            .await
            .map_err(|_| "The chosen networks couldn't be saved.".to_string())?
    }

    fn package_access_needed(&self, safe: Option<Address>) -> bool {
        safe.is_none_or(|s| self.inner.credentials.key_for_safe(CURATOR, s).is_none())
    }

    /// Every line a new plan holds, each capped by its planner's own quote,
    /// or (before the Safe there exists) by the rule that planner applies.
    /// A spend that can't be priced makes no plan: nothing is approved with
    /// a part missing.
    /// `advice` gets one sentence per network whose fees are unusually high.
    async fn funding_plan_lines(
        &self,
        advice: &std::sync::Mutex<Vec<String>>,
        hand_back: Option<&str>,
    ) -> std::result::Result<Vec<Line>, PlanRefused> {
        let ctx = self.pipeline();
        let operator = ctx
            .operator
            .filter(|a| !a.is_zero())
            .ok_or(NO_AGENT_WALLET)?;
        let routes = match crate::heap_future::on_heap(|| self.gas_route()).await {
            super::gas_route_tools::GasRoute::Installed(r)
            | super::gas_route_tools::GasRoute::Catalog(r) => Some(r),
            _ => None,
        };
        let mut chains = vec![BASE.to_string()];
        if let Some(r) = &routes {
            // Exactly the networks the one gas figure on Base covers.
            chains.extend(self.funding_ask_later_networks(r));
        }
        let mut lines = vec![];
        // Each route's own refusal had the agent's wallet been asked to pay it as it
        // stands (first setup keeps refusing on it).
        let mut shorts: Vec<(String, crate::gas_route::PlanError)> = vec![];
        for chain in chains {
            let name = crate::kit_chain::display_name(&chain);
            let chain_id = crate::chain::chain_id_for(&chain).ok_or("Unknown network")?;
            let safe = self.plan_safe(&chain);
            let safe_address =
                crate::heap_future::on_heap(|| self.plan_safe_address(&chain, operator)).await;
            // A line for a Safe names its address. With none known yet on this network,
            // no plan is made rather than one that would accept any Safe.
            if safe_address.is_none() {
                return Err(format!(
                    "Orbit can’t tell yet which Safe on {name} this is for, so no spending plan was made. Try again once your wallets are recorded."
                )
                .into());
            }
            // Package access: priced on Base, like the setup figure.
            if chain == BASE
                && self.package_access_needed(safe_address)
                && let Some(line) = self
                    .access_line(&chain, chain_id, operator, safe.as_ref(), safe_address)
                    .await?
            {
                lines.push(line);
            }
            if let Some(line) =
                crate::heap_future::on_heap(|| self.guardian_line(&chain, chain_id, safe_address))
                    .await?
            {
                lines.push(line);
            }
            if chain != BASE
                && let Some(routes) = &routes
            {
                // The person sends the gas there themselves, unless this plan hands it back.
                if hand_back != Some(chain.as_str())
                    && crate::gas_route::by_hand::current(&ctx, &chain).holds()
                {
                    continue;
                }
                if crate::gas_route::pending_route_to(&ctx, chain_id, operator)
                    .map_err(|_| format!("Orbit couldn't check gas already on its way to {name}."))?
                    .is_some()
                {
                    continue;
                }
                // The line's ceiling is the same need-at-the-ceiling the one Base figure
                // funded; what is sent is the need then.
                let (need, ceiling, price) = match self
                    .setup_need_with_ceiling(&chain, operator, safe.as_ref().map(|s| s.0.as_str()))
                    .await
                {
                    Some(n) => (Some(n.need), Some(n.ceiling), n.price),
                    None => (None, None, None),
                };
                match crate::gas_route::price_for_plan(
                    &self.pipeline(),
                    routes,
                    BASE,
                    &chain,
                    need,
                    ceiling,
                    price,
                )
                .await
                {
                    Ok((plan, short)) => {
                        let f = fp::fresh_from_gas_route(&plan)?;
                        // Every cap is at least twice the cost now, the network fee cap included.
                        let (amount_cap, fee_cap) = fp::route_line_caps(&plan)?;
                        let line = Line {
                            id: format!("gas_route:{chain}"),
                            kind: Kind::GasRoute,
                            chain: chain.clone(),
                            chain_id,
                            from_chain: BASE.into(),
                            recipient: Some(f.recipient),
                            endpoint: None,
                            safe_address,
                            amount_cap,
                            deliver_cap: f.deliver_cap,
                            fee_cap,
                            reserve_kept: f.reserve_kept,
                            gas_ceiling: None,
                            relay_fee_cap: None,
                            top_up: None,
                        };
                        lines.push(line);
                        // Only beside an amount: a network that needs nothing gets no advice.
                        if price.is_some_and(|p| crate::setup::fees_unusually_high(&chain, p))
                            && let Ok(mut said) = advice.lock()
                        {
                            said.push(super::operator_funding::high_fees_advice(&chain, false));
                        }
                        if let Some(e) = short {
                            shorts.push((name.clone(), e));
                        }
                    }
                    Err(crate::gas_route::PlanError::NothingToSend(_)) => {}
                    Err(e) => return Err(route_refused(&name, e)),
                }
            }
        }
        // With Base set up, an agent that can't hold the plan's Base spends at their
        // signed maxima (twice today's cost) plus its reserve is topped up by its Safe
        // first, under this same plan, so no move within the caps stops the plan for
        // want of gas; the plan is refused only when the Safe can't pay either. Before
        // Base is set up (first setup), a route the agent can't pay is refused.
        let base_ready =
            self.plan_safe(BASE).is_some() && self.first_setup_complete_for_chain(BASE);
        if base_ready
            && let Some(line) =
                crate::heap_future::on_heap(|| self.plan_top_up(operator, &lines)).await?
        {
            lines.insert(0, line);
            return Ok(lines);
        }
        if let Some((name, e)) = shorts.into_iter().next() {
            return Err(route_refused(&name, e));
        }
        Ok(lines)
    }

    /// The Safe-paid top-up line that lets the agent's Base wallet hold `lines`'
    /// Base spends at their maxima plus its reserve; `None` when it already does.
    /// Refused, naming both ways out (the Safe's first when it can be fixed), when
    /// the Safe can't pay.
    async fn plan_top_up(
        &self,
        operator: Address,
        lines: &[Line],
    ) -> std::result::Result<Option<Line>, PlanRefused> {
        let unpriced = || PlanRefused {
            message:
                "Orbit couldn't price your agent's gas on Base right now. Try again in a moment."
                    .into(),
            code: Some("gas_price_unavailable"),
            retry: Some(true),
            options: None,
        };
        let providers = self.providers();
        let provider = providers.get(BASE).map_err(|_| unpriced())?;
        let balance = alloy::providers::Provider::get_balance(provider, operator)
            .await
            .map_err(|_| unpriced())?;
        let need = fp::base_need(lines.iter(), U256::ZERO, balance);
        if need.is_zero() {
            return Ok(None);
        }
        let refuse = |why: fp::SafeCannot| PlanRefused {
            message: fp::safe_cannot_pay(why, need),
            code: Some("source_gas_short"),
            retry: Some(false),
            options: Some(why.options()),
        };
        let Some((_, identity)) = self.plan_safe(BASE) else {
            return Err(refuse(fp::SafeCannot::NoSafe));
        };
        let Ok(source) = self.top_up_source(operator).await else {
            return Err(refuse(fp::SafeCannot::NoGasTopUp));
        };
        let per_action = self
            .top_up_action_fee(provider, true)
            .await
            .ok_or_else(unpriced)?;
        // A top-up the Safe would refuse right now is not planned.
        if let Some(interval) = source.min_interval
            && source.timer != super::base_gas_top_up::TopUpTimer::Clear
        {
            return Err(refuse(fp::SafeCannot::TopUpWaits {
                interval,
                next_at: match &source.timer {
                    super::base_gas_top_up::TopUpTimer::Until(at) => Some(*at),
                    _ => None,
                },
            }));
        }
        let size = match fp::size_top_up_with_wait(
            lines,
            balance,
            source.per_call,
            per_action,
            source.held,
            source.min_interval,
        ) {
            Ok(Some(size)) => size,
            Ok(None) => return Ok(None),
            Err(why) => return Err(refuse(why)),
        };
        let total = source.per_call.saturating_mul(U256::from(size.calls));
        let swap = if size.swap {
            let short = total.saturating_sub(source.held.unwrap_or_default());
            let Some(s) = self
                .top_up_swap_sources(&source, short)
                .await
                .into_iter()
                .next()
            else {
                return Err(refuse(fp::SafeCannot::NothingToSwap));
            };
            Some(fp::SwapTerms {
                token: s.address,
                symbol: s.symbol.unwrap_or_else(|| "tokens".into()),
                decimals: s.decimals,
                // Twice what the module's prices say it needs.
                max_in: s.input_needed.saturating_mul(U256::from(2u8)),
            })
        } else {
            None
        };
        // The agent pays for the swap and the first send before anything
        // arrives.
        let first = per_action.saturating_mul(U256::from(1 + u64::from(swap.is_some())));
        if balance < first {
            return Err(refuse(fp::SafeCannot::AgentCannotPayCalls));
        }
        Ok(Some(fp::top_up_line(
            operator,
            identity.expected_safe,
            fp::TopUpTerms {
                action: source.action,
                wrapped: source.wrapped,
                per_call: source.per_call,
                calls: size.calls,
                swap,
            },
            size.fee,
        )))
    }

    /// One module action's network fee on Base: [`crate::setup::ACTION_GAS_UNITS`]
    /// (the unit Orbit's reserves are sized in), at twice today's price for a cap
    /// (`ceiling`), else at today's.
    async fn top_up_action_fee(
        &self,
        provider: &crate::chain::RootProvider,
        ceiling: bool,
    ) -> Option<U256> {
        let price = alloy::providers::Provider::get_gas_price(provider)
            .await
            .ok()?;
        let price = if ceiling {
            price.saturating_mul(2)
        } else {
            price
        };
        crate::writes::protection_budget::quote_budget(
            provider,
            crate::chain::chain_id_for(BASE)?,
            crate::setup::ACTION_GAS_UNITS as u64,
            0,
            price,
        )
        .await
        .ok()
    }

    /// The top-up line now: not needed once the agent holds the plan's open Base
    /// spends at their maxima; else as many of the signed sends as cover what it
    /// still needs (never more than signed), after the module's swap wait when it
    /// swaps.
    async fn top_up_due(&self, record: &Record, line: &Line) -> Due {
        let (machine, _) = match self.line_safe(line) {
            Ok(s) => s,
            Err(due) => return due,
        };
        let changed = |what: &str| {
            Due::Outside(Outside::changed(format!(
                "{what} on Base is outside the plan you approved."
            )))
        };
        let Some(terms) = line.top_up.clone() else {
            return changed("Your Safe's top-up");
        };
        let Some(operator) = self.pipeline().operator.filter(|a| !a.is_zero()) else {
            return Due::Later("Your agent's wallet isn't set up.".into());
        };
        if line.recipient != Some(operator) {
            return changed("Where the money goes");
        }
        let Ok(source) = crate::heap_future::on_heap(|| self.top_up_source(operator)).await else {
            return changed("Your Safe's Gas Top Up");
        };
        if source.machine != machine
            || source.action != terms.action
            || source.per_call != terms.per_call
            || source.wrapped != terms.wrapped
        {
            return changed("Your Safe's Gas Top Up");
        }
        let providers = self.providers();
        let Ok(provider) = providers.get(BASE) else {
            return Due::Later("Base can't be read right now.".into());
        };
        let (Ok(balance), Some(per_action)) = (
            alloy::providers::Provider::get_balance(provider, operator).await,
            crate::heap_future::on_heap(|| self.top_up_action_fee(provider, false)).await,
        ) else {
            return Due::Later("Your agent's gas on Base can't be read right now.".into());
        };
        let open: Vec<Line> = record
            .terms
            .lines
            .iter()
            .filter(|l| l.id != line.id && record.states.get(&l.id).is_some_and(LineState::open))
            .cloned()
            .collect();
        if fp::base_need(open.iter(), U256::ZERO, balance).is_zero() {
            return Due::NotNeeded;
        }
        let swap_fee = U256::from(u64::from(terms.swap.is_some()));
        let fee_for = |calls: u64| per_action.saturating_mul(U256::from(calls) + swap_fee);
        let need = fp::base_need(open.iter(), fee_for(terms.calls), balance);
        // With a wait between top-ups: nothing is sent while the Safe would refuse it, and
        // never more than one send.
        match &source.timer {
            super::base_gas_top_up::TopUpTimer::Clear => {}
            super::base_gas_top_up::TopUpTimer::Until(at) => {
                return Due::Later(crate::gas_top_up::next_top_up_sentence(
                    *at,
                    u64::try_from(chrono::Utc::now().timestamp()).unwrap_or_default(),
                ));
            }
            super::base_gas_top_up::TopUpTimer::Unread => {
                return Due::Later(crate::gas_top_up::TIMER_UNREAD.into());
            }
        }
        let calls = source.sends(
            super::base_gas_top_up::calls_needed(need, terms.per_call).clamp(1, terms.calls.max(1)),
        );
        let reference = fp::top_up_reference(record.digest, calls);
        let (swap_key, _) = fp::top_up_keys(&reference);
        let wrapped_need = terms.per_call.saturating_mul(U256::from(calls));
        if terms.swap.is_some()
            && source.held.unwrap_or_default() < wrapped_need
            && key_state(&self.pipeline(), &swap_key) == KeyState::Unsent
        {
            match crate::heap_future::on_heap(|| self.swap_wait_left(&source)).await {
                Some(0) => {}
                Some(left) => {
                    return Due::Later(format!(
                        "Waits about {} min for your Safe's wait between swaps, then tops up your agent.",
                        left.div_ceil(60).max(1)
                    ));
                }
                None => {
                    return Due::Later(
                        "Your Safe's wait between swaps can't be read right now.".into(),
                    );
                }
            }
        }
        let fee = fee_for(calls);
        Due::Send(
            Box::new(Fresh {
                chain_id: line.chain_id,
                recipient: operator,
                endpoint: None,
                amount: wrapped_need,
                planned: U256::ZERO,
                deliver: None,
                fee,
                fee_cap: fee,
                deliver_cap: None,
                reserve_kept: U256::ZERO,
                payer_balance: Some(balance),
            }),
            SendBy::TopUp(Box::new(TopUpSend {
                machine,
                operator,
                reference,
                terms,
            })),
        )
    }

    /// Carry out (or finish) the top-up under its reference: the swap when
    /// the Safe still holds too little wrapped native and no swap was sent
    /// under this reference yet, then every send not done yet. Each send's
    /// key replays its ledger record, so nothing is paid twice.
    async fn top_up_plan_send(&self, t: &TopUpSend) -> Outcome {
        let ctx = self.pipeline();
        let (swap_key, keys) = fp::top_up_keys(&t.reference);
        let states = |ctx: &crate::pipeline::PipelineCtx| -> (Option<KeyState>, Vec<KeyState>) {
            (
                t.terms.swap.as_ref().map(|_| key_state(ctx, &swap_key)),
                keys.iter().map(|k| key_state(ctx, k)).collect(),
            )
        };
        let (swap_state, call_states) = states(&ctx);
        if swap_state == Some(KeyState::InFlight) {
            return Outcome::Unknown("The swap for your agent's gas is being confirmed.".into());
        }
        // The user stopped it: nothing more of it goes out.
        if swap_state
            .iter()
            .chain(call_states.iter())
            .any(|s| *s == KeyState::Cancelled)
        {
            let why = if call_states.contains(&KeyState::InFlight) {
                TOP_UP_CANCELLED_WAITS
            } else {
                TOP_UP_CANCELLED
            };
            return top_up_outcome(swap_state, &call_states, why.into());
        }
        let left = call_states.iter().filter(|s| **s != KeyState::Done).count();
        let mut why: Option<String> = None;
        if let Some(swap) = &t.terms.swap
            && swap_state == Some(KeyState::Unsent)
            && left > 0
        {
            let want = t.terms.per_call.saturating_mul(U256::from(left as u64));
            let source = match crate::heap_future::on_heap(|| self.top_up_source(t.operator)).await
            {
                Ok(s) => s,
                Err(_) => {
                    return top_up_outcome(
                        swap_state,
                        &call_states,
                        "Your Safe's Gas Top Up can't be read right now.".into(),
                    );
                }
            };
            let short = want.saturating_sub(source.held.unwrap_or_default());
            if !short.is_zero() {
                let found =
                    crate::heap_future::on_heap(|| self.top_up_swap_sources(&source, short))
                        .await
                        .into_iter()
                        .find(|s| s.address == swap.token);
                let Some(found) = found else {
                    return Outcome::Failed(TOP_UP_SWAP_GONE.into(), false);
                };
                match crate::heap_future::on_heap(|| {
                    self.swap_into_wrapped(
                        &t.machine,
                        t.terms.wrapped,
                        swap.token,
                        found.input_needed,
                        short,
                        Some(swap.max_in),
                        |_| swap_key.clone(),
                    )
                })
                .await
                {
                    Ok(()) => {}
                    // Nothing was swapped. With no send of this top-up out either, it waits for a
                    // price within the plan.
                    Err(super::base_gas_top_up::SwapStop::AboveCap) => {
                        return if call_states.iter().all(|s| *s == KeyState::Unsent) {
                            Outcome::SwapAbovePlan
                        } else {
                            Outcome::Failed(TOP_UP_SWAP_ABOVE.into(), false)
                        };
                    }
                    Err(super::base_gas_top_up::SwapStop::Failed) => {
                        why =
                            Some("Orbit couldn't swap for your agent's gas, so it stopped.".into());
                    }
                }
            }
        }
        if why.is_none() {
            for (key, state) in keys.iter().zip(call_states.iter()) {
                if *state == KeyState::Done {
                    continue;
                }
                if let Err(w) = crate::heap_future::on_heap(|| {
                    self.top_up_send(&t.machine, &t.terms.action, key.clone())
                })
                .await
                {
                    why = Some(w.to_string());
                    break;
                }
            }
        }
        match why {
            None => Outcome::Sent,
            Some(why) => {
                let (swap_state, call_states) = states(&self.pipeline());
                top_up_outcome(swap_state, &call_states, why)
            }
        }
    }

    /// The guardian's line on `chain`, from the agent's gas (pinned),
    /// priced by the agent's own guardian funding rule at a gas ceiling the
    /// send is priced at again.
    async fn guardian_line(
        &self,
        chain: &str,
        chain_id: u64,
        safe_address: Option<Address>,
    ) -> Result<Option<Line>> {
        let name = crate::kit_chain::display_name(chain);
        let guardian = self
            .guardian_for_chain(chain)
            .filter(|g| !g.is_zero())
            .ok_or_else(|| format!("Orbit couldn't find your guardian's wallet for {name}."))?;
        match crate::writes::guardian_funding::pre_setup_caps(&self.pipeline(), chain, guardian)
            .await
        {
            Ok(None) => Ok(None),
            Ok(Some((cap, fee, reserve, ceiling))) => Ok(Some(Line {
                id: format!("guardian:{chain}"),
                kind: Kind::Guardian,
                chain: chain.into(),
                chain_id,
                from_chain: chain.into(),
                recipient: Some(guardian),
                endpoint: None,
                safe_address,
                amount_cap: cap,
                deliver_cap: None,
                fee_cap: fee,
                reserve_kept: reserve,
                gas_ceiling: Some(U256::from(ceiling)),
                relay_fee_cap: None,
                top_up: None,
            })),
            Err(_) => Err(format!(
                "Orbit couldn't price your guardian's gas on {name} right now. Try again in a moment."
            )),
        }
    }

    /// Package access is free, so a new plan never carries a package-access line
    /// (older signed plans may still name one; it is never sent).
    async fn access_line(
        &self,
        _chain: &str,
        _chain_id: u64,
        _operator: Address,
        _safe: Option<&(String, Identity)>,
        _safe_address: Option<Address>,
    ) -> Result<Option<Line>> {
        Ok(None)
    }

    /// The saved plan as `get_funding_plan` shows it, or `null` when there is none.
    /// Never makes, refreshes or writes a plan: the owner page's waiting screen reads
    /// this, so a status check during setup can't create a plan the owner must then
    /// approve (#20 of the 0.1.18 review).
    pub(crate) fn funding_plan_existing(&self) -> std::result::Result<Value, PlanRefused> {
        let state = self.settings().state_dir();
        let key = self.funding_plan_key()?;
        Ok(fp::load(&state, &key)?
            .filter(|r| !r.terms.lines.is_empty())
            .map(|r| fp::public(&r, now()))
            .unwrap_or(Value::Null))
    }

    /// The console's form of [`Self::funding_plan_existing`].
    pub(crate) fn get_funding_plan_existing(
        &self,
    ) -> std::result::Result<CallToolResult, McpError> {
        let mut value = self.funding_plan_existing().map_err(|e| e.to_mcp())?;
        super::plan_relay_word::note(&self.pipeline(), &mut value);
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &value,
        ))]))
    }

    /// `get_funding_plan`: the plan in force, or a new one.
    pub(crate) async fn funding_plan_read(
        &self,
        args: GetFundingPlanArgs,
    ) -> std::result::Result<Value, PlanRefused> {
        self.funding_plan_read_for(args, None).await
    }

    /// [`Self::funding_plan_read`]. With `hand_back` the owner asked on their page for a new
    /// plan in which Orbit sends the gas on that network again: it is always made anew, also
    /// in place of a plan in force, and is noted with the hold, which its approval ends.
    pub(crate) async fn funding_plan_read_for(
        &self,
        args: GetFundingPlanArgs,
        hand_back: Option<&str>,
    ) -> std::result::Result<Value, PlanRefused> {
        let replaces = |r: &Record| hand_back.is_some() || replaces_waiting(r, &args);
        let state = self.settings().state_dir();
        let key = self.funding_plan_key()?;
        let at = now();
        // A plan with nothing in it is made again: it was made before anything was
        // needed.
        let current = fp::load(&state, &key)?.filter(|r| !r.terms.lines.is_empty());
        // The chosen networks. A plan in force is never changed by them; they apply
        // to the next plan.
        if let Some(r) = &current
            && (kept_in_force(r, at) || self.hand_back_waits(r, at))
            && !replaces(r)
        {
            let mut out = plan_shown(r, at);
            if args.chains.is_some() {
                out["chains_note"] = json!(CHAINS_AFTER_PLAN);
            }
            return Ok(out);
        }
        let chosen_changed = match &args.chains {
            Some(chains) => crate::heap_future::on_heap(|| self.record_chosen(chains)).await?,
            None => false,
        };
        // Only a plan in force (approved, and its approval verifies) is kept.
        // Expired, stopped, voided or ended plans are replaced alike, carrying their
        // open steps.
        if let Some(r) = &current
            && args.refresh != Some(true)
            && !chosen_changed
            && !replaces(r)
        {
            return Ok(plan_shown(r, at));
        }
        // No run is mid-send while its steps are judged and the plan replaced
        // (plan.lock, then record.lock, the run's own order).
        let _run = fp::lock(&state)?;
        let current = fp::load(&state, &key)?.filter(|r| !r.terms.lines.is_empty());
        if let Some(r) = &current
            && (kept_in_force(r, now()) || self.hand_back_waits(r, now()))
            && !replaces(r)
        {
            return Ok(plan_shown(r, now()));
        }
        // The old plan's steps still being confirmed: each is checked
        // through its own send path. A step proven final (landed, reverted,
        // never signed, proven absent) is let go; any other is carried into
        // the new plan with its approved line and reference, recovered
        // there, and never planned again. Neither expiry nor a stop proves
        // anything.
        let carried = match &current {
            Some(r) => self.unfinished_steps(r).await,
            None => vec![],
        };
        let open_before = current.as_ref().map(open_attempts).unwrap_or_default();
        let advice = std::sync::Mutex::new(vec![]);
        let lines = self
            .with_chosen_connections(self.funding_plan_lines(&advice, hand_back))
            .await?;
        let operator = self.pipeline().operator.ok_or(NO_AGENT_WALLET)?;
        let record = with_carried(lines, &carried, operator, now())?;
        // Checked under the record lock against what is there now: a plan approved
        // meanwhile is never replaced; any other only with exactly the steps checked
        // above (their references move with them). The lock wait runs off the async
        // workers.
        // Exactly the waiting plan the user asked to replace, no other approved one.
        let waiting = current
            .as_ref()
            .filter(|r| {
                replaces_waiting(r, &args) || hand_back.is_some() && kept_in_force(r, now())
            })
            .map(|r| r.digest);
        if let Some(chain) = hand_back {
            // Noted first: a plan that isn't noted ends no hold.
            self.note_hand_back(chain, &record).await?;
        }
        {
            let (state, key, record) = (state.clone(), key.clone(), record.clone());
            crate::heap_future::on_heap(|| {
                tokio::task::spawn_blocking(move || {
                    fp::replace(&state, &key, &record, |current| {
                        may_replace(current, &open_before, waiting, now())
                    })
                })
            })
            .await
            .map_err(|_| fp::CHANGED.to_string())??;
        }
        if let Some(ended) = waiting {
            self.note_plan_replaced(ended, record.digest);
        }
        super::plan_fee_wait::note_advice(record.digest, advice.into_inner().unwrap_or_default());
        Ok(plan_shown(&record, now()))
    }

    /// An approved plan that waited for lower costs ended for a new one: both go on record.
    fn note_plan_replaced(&self, ended: B256, new: B256) {
        self.pipeline().audit.record(
            "replace_waiting_funding_plan",
            "",
            "local",
            crate::safety::audit_log::AuditOutcome::PolicyEvaluated,
            &json!({"ended_approval": ended, "new_plan": new}).to_string(),
            None,
            None,
            None,
            None,
        );
    }

    /// The owner's approval, from the owner page only (owner token and same origin):
    /// exactly the plan with `digest`, while it can be approved. It waits briefly for
    /// the record lock rather than failing while a run is sending.
    pub(crate) async fn approve_funding_plan_for_owner(&self, digest: B256) -> Result<Value> {
        self.approve_funding_plan_by(digest, None).await
    }

    /// The approval from chat needs an owner-held proof: the class-A owner signature
    /// every chat step uses (`owner_chat_steps`) over the plan's binding (digest,
    /// terms, paying Safe and network, a one-time nonce, expiry). A current owner of
    /// the Safe signs it through a sign link; the reference alone never approves, and
    /// the agent's own wallet never counts.
    pub(crate) fn funding_plan_step(&self, record: &Record) -> Result<OwnerSignedStep> {
        let (machine, _) = self.plan_safe(BASE).ok_or(
            "The Safe on Base that this plan pays from isn't set up here yet, so it can't be approved from chat. Approve it on your owner page, or finish setting up that Safe first and ask again.",
        )?;
        let terms: Vec<String> = record.terms.lines.iter().map(fp::line_words).collect();
        Ok(OwnerSignedStep {
            step: crate::chat_confirm::Step::FundingPlanApproval,
            safes: vec![machine],
            facts: json!({
                "plan_digest": record.digest,
                "lines": terms,
                "plan_expires_at": record.terms.expires_at,
            }),
            // The signed text is short: one line per network; the full terms stay in
            // the tool output and on the page, bound through the digest.
            sentence: fp::signed_lines(&record.terms.lines).join("\n"),
            call_again: "submit_funding_plan_signature",
            no_common_owner: crate::tools::owner_chat_steps::NOT_ITS_OWNER,
            via_reference: false,
        })
    }

    /// The plan waiting for the owner's approval.
    pub(crate) fn awaiting_funding_plan(&self) -> Result<Record> {
        let state = self.settings().state_dir();
        let key = self.funding_plan_key()?;
        let record = fp::load(&state, &key)?.ok_or("There is no spending plan yet.")?;
        if record.status(now()) != Status::AwaitingApproval {
            return Err("This spending plan isn't waiting for an approval.".into());
        }
        Ok(record)
    }

    /// Step 1 from chat: the signing link. Nothing is approved.
    pub(crate) async fn present_funding_plan_signing(
        &self,
    ) -> std::result::Result<CallToolResult, McpError> {
        let step = self
            .awaiting_funding_plan()
            .and_then(|r| self.funding_plan_step(&r))
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        let none = OwnerAnswer {
            confirm: None,
            signature: None,
            signer_address: None,
        };
        match self
            .owner_signed_gate_by("present_funding_plan_for_signing", &step, &none)
            .await?
        {
            Err(asked) => Ok(asked),
            Ok(_) => Err(refusal(crate::tools::owner_chat_steps::SIGNATURE_REQUIRED)),
        }
    }

    /// Step 2 from chat: the owner's signature over exactly the staged plan
    /// approves that plan, once. A plan that changed since, a used or expired
    /// question, or a non-owner's signature approves nothing.
    pub(crate) async fn submit_funding_plan_signing(
        &self,
        confirm: &str,
        signature: &str,
        signer_address: Option<&str>,
    ) -> std::result::Result<Value, McpError> {
        let record = self
            .awaiting_funding_plan()
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        let step = self
            .funding_plan_step(&record)
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
        let answer = OwnerAnswer {
            confirm: Some(confirm),
            signature: Some(signature).filter(|s| !s.trim().is_empty()),
            signer_address,
        };
        let owner = match self
            .owner_signed_gate_by("submit_funding_plan_signature", &step, &answer)
            .await
            .map_err(new_link_on_invalid)?
        {
            Ok(owner) => owner,
            Err(_) => return Err(refusal(crate::tools::owner_chat_steps::SIGNATURE_REQUIRED)),
        };
        self.approve_funding_plan_by(record.digest, Some(owner))
            .await
            .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))
    }

    /// One approval path for the page and for chat: exactly the plan with `digest`,
    /// while it can be approved, recorded with who approved it.
    pub(crate) async fn approve_funding_plan_by(
        &self,
        digest: B256,
        signed_by: Option<Address>,
    ) -> Result<Value> {
        let state = self.settings().state_dir();
        let key = crate::owner::funding_plan_approval_key(&self.settings())?.to_vec();
        let current = fp::load(&state, &key)?.ok_or(fp::CHANGED)?;
        if self.pipeline().operator != Some(current.terms.operator) {
            return Err(fp::CHANGED.into());
        }
        let record = tokio::task::spawn_blocking({
            let state = state.clone();
            move || fp::approve(&state, &key, digest, now())
        })
        .await
        .map_err(|_| fp::CHANGED.to_string())??;
        self.pipeline().audit.record(
            "approve_funding_plan",
            "",
            "local",
            crate::safety::audit_log::AuditOutcome::PolicyEvaluated,
            &json!({"by": if signed_by.is_some() { "owner_signature_in_chat" } else { "owner" },
                "signed_by": signed_by,
                "digest": digest, "lines": record.terms.lines.len(),
                "expires_at": record.terms.expires_at})
            .to_string(),
            None,
            None,
            None,
            None,
        );
        // The approval is saved; only now does a hold end, and only on a network this very plan
        // hands back. Stopped in between, it keeps holding.
        let ctx = self.pipeline();
        for line in &record.terms.lines {
            if line.kind == Kind::GasRoute {
                crate::gas_route::by_hand::lift_now(
                    &ctx,
                    &line.chain,
                    crate::gas_route::by_hand::Lift::Approved(digest),
                )
                .await;
            }
        }
        let mut out = fp::public(&record, now());
        super::plan_relay_word::note(&ctx, &mut out);
        Ok(out)
    }

    /// One line's fresh step from its own planner, within the line.
    async fn line_due(&self, record: &Record, line: &Line) -> Due {
        let ctx = self.pipeline();
        let state = self.settings().state_dir();
        // The Safe-paid top-up goes first; every other spend from the agent's Base
        // gas waits until it has landed (or ended).
        if line.kind != Kind::SafeTopUp
            && line.from_chain == BASE
            && record.terms.lines.iter().any(|l| {
                l.kind == Kind::SafeTopUp && record.states.get(&l.id).is_some_and(LineState::open)
            })
        {
            return Due::Later(TOP_UP_FIRST.into());
        }
        match line.kind {
            Kind::SafeTopUp => crate::heap_future::on_heap(|| self.top_up_due(record, line)).await,
            Kind::GasRoute => {
                // A chosen network is priced through the default connection, but nothing is
                // sent until its own connection is set up here; say so in plain words.
                if !self.settings().rpc_urls.contains_key(&line.chain) {
                    return Due::Later(not_connected(&line.chain));
                }
                // Gas leaves Base only once Base's own setup is done, so it
                // never takes what setup there still needs.
                let base_pending = record.terms.lines.iter().any(|l| {
                    l.chain == line.from_chain
                        && l.id != line.id
                        && record.states.get(&l.id).is_some_and(LineState::open)
                });
                if base_pending || !self.first_setup_complete_for_chain(&line.from_chain) {
                    return Due::Later(format!(
                        "Waits until setup on {} is done.",
                        crate::kit_chain::display_name(&line.from_chain)
                    ));
                }
                let Some(operator) = ctx.operator else {
                    return Due::Later("Your agent's wallet isn't set up.".into());
                };
                // Another wallet than the one approved ends the plan, whatever costs are now.
                if line.recipient.is_some_and(|r| r != operator) {
                    return Due::Outside(Outside::changed(format!(
                        "Where the money goes on {} is outside the plan you approved.",
                        crate::kit_chain::display_name(&line.chain)
                    )));
                }
                match self.by_hand_due(record, line, operator).await {
                    None => {}
                    Some(Ok(())) => return Due::NotNeeded,
                    Some(Err(why)) => return Due::Later(why),
                }
                match crate::gas_route::pending_route_to(&ctx, line.chain_id, operator) {
                    Ok(None) => {}
                    Ok(Some(_)) => return Due::Later("Gas is already on its way there.".into()),
                    Err(_) => {
                        return Due::Later("Gas already on its way couldn't be checked.".into());
                    }
                }
                let routes = match crate::heap_future::on_heap(|| self.gas_route()).await {
                    super::gas_route_tools::GasRoute::Installed(r)
                    | super::gas_route_tools::GasRoute::Catalog(r) => r,
                    _ => return Due::Later("The way to move gas can't be read right now.".into()),
                };
                let relay_pause =
                    crate::gas_route::relay_pace::relay_wait_left(&routes.api_base).as_secs();
                if let Some(at) = super::plan_fee_wait::held(
                    record.digest,
                    now(),
                    i64::try_from(relay_pause).unwrap_or_default(),
                ) {
                    return Due::HeldUntil(at);
                }
                let machine = self.plan_safe(&line.chain).map(|s| s.0);
                // The need and the price it was worked out at, from one read.
                let (need, price) = self
                    .setup_need_with_ceiling(&line.chain, operator, machine.as_deref())
                    .await
                    .map_or((None, None), |n| (Some(n.need), n.price));
                let args = super::gas_route_tools::PrepareGasRouteArgs {
                    to_chain: line.chain.clone(),
                    recipient: None,
                    from_chain: Some(line.from_chain.clone()),
                    safe: machine,
                };
                let cap = crate::gas_route::SpendCap {
                    max_value: line.amount_cap,
                    deliver: line.deliver_cap.unwrap_or(U256::ZERO),
                    // The signed deposit's worst case is held at the line.
                    fee: Some(line.fee_cap),
                };
                match self
                    .plan_gas_route_capped(
                        &routes,
                        args,
                        |_, _, _| async move { need },
                        Some(cap),
                        None,
                        price,
                    )
                    .await
                {
                    Ok(plan) => match (
                        fp::fresh_from_gas_route(&plan),
                        serde_json::from_value::<B256>(plan["plan_id"].clone()),
                    ) {
                        (Ok(f), Ok(id)) => Due::Send(Box::new(f), SendBy::Route(id)),
                        (Err(e), _) => Due::Later(e),
                        (_, Err(_)) => Due::Later("The gas plan couldn't be read.".into()),
                    },
                    Err(crate::gas_route::PlanError::NothingToSend(_)) => Due::NotNeeded,
                    Err(crate::gas_route::PlanError::AboveCap(why)) => {
                        Due::AbovePlan { why, asked: true }
                    }
                    Err(crate::gas_route::PlanError::NeedAboveCap(why)) => {
                        Due::AbovePlan { why, asked: false }
                    }
                    Err(
                        crate::gas_route::PlanError::Underfunded(short)
                        | crate::gas_route::PlanError::Reserve(short),
                    ) => Due::SourceShort(source_short_step(
                        &line.id,
                        &line.from_chain,
                        operator,
                        &short,
                    )),
                    Err(e) => Due::Later(crate::redact::scrub(&e.into_message())),
                }
            }
            Kind::Guardian => {
                let (_, identity) = match self.line_safe(line) {
                    Ok(s) => s,
                    Err(due) => return due,
                };
                // Priced again at the line's own gas ceiling while gas stays at or under it,
                // so moves within it change nothing. Its fee cap is kept the same way while
                // today's fee is within it (Base's data fee moves every block).
                let reviewed = crate::writes::guardian_funding::Reviewed {
                    gas_price: line.gas_ceiling.and_then(|c| u128::try_from(c).ok()),
                    fee_budget: Some(line.fee_cap),
                    bid: None,
                    replaces: None,
                };
                let plan = match crate::heap_future::on_heap(|| {
                    crate::writes::guardian_funding::prepare_within(&ctx, &identity, reviewed)
                })
                .await
                {
                    Ok(p) => p,
                    Err(why) => return Due::Later(crate::redact::scrub(&why)),
                };
                match plan["status"].as_str() {
                    Some("already_funded") => Due::NotNeeded,
                    Some("review_required") => match (
                        fp::fresh_from_guardian_funding(&plan),
                        serde_json::from_value::<B256>(plan["plan_id"].clone()),
                    ) {
                        (Ok(f), Ok(id)) => Due::Send(Box::new(f), SendBy::Guardian(identity, id)),
                        (Err(e), _) => Due::Later(e),
                        (_, Err(_)) => Due::Later("The guardian's plan couldn't be read.".into()),
                    },
                    Some("operator_top_up_required") => {
                        match plan["operator"].as_str().and_then(|a| a.parse().ok()) {
                            Some(operator) => Due::WaitsForAgentGas(
                                crate::heap_future::on_heap(|| {
                                    self.remaining_operator_funding(
                                        &line.chain,
                                        operator,
                                        Some(&identity.safe),
                                    )
                                })
                                .await,
                            ),
                            None => Due::Later(AGENT_GAS_WAIT.into()),
                        }
                    }
                    _ => Due::Later("The guardian's gas is being confirmed.".into()),
                }
            }
            // Nothing to pay; the key is minted at install.
            Kind::PackageAccess => {
                if let Ok((_, identity)) = self.line_safe(line) {
                    fp::clear_access_needed(&state, &line.chain, identity.expected_safe);
                }
                Due::NotNeeded
            }
        }
    }

    /// Send one authorised line through its own send path (which simulates first),
    /// or recover an earlier attempt of it under the same reference, and say what
    /// happened.
    async fn line_send(&self, send: &SendBy) -> Outcome {
        let ctx = self.pipeline();
        match send {
            SendBy::Route(id) => {
                let before = ctx.clone();
                let route = crate::heap_future::on_heap(|| self.gas_route()).await;
                let sent = if let super::gas_route_tools::GasRoute::Unreadable(why) = &route {
                    Err(why.clone())
                } else {
                    crate::heap_future::on_heap(|| {
                        crate::gas_route::send(
                            ctx.clone(),
                            *id,
                            route.routes(),
                            |chain| self.guardian_for_chain(chain),
                            || {
                                crate::writes::guardian_funding::same_settings(
                                    &before,
                                    &self.pipeline(),
                                )
                            },
                        )
                    })
                    .await
                };
                match sent {
                    // A signed deposit whose send answer leaves it unknown (out of retries,
                    // unseen) is checked through the route's status read too, which can settle it.
                    Ok(value) => match route_outcome(&value) {
                        Outcome::Unknown(why) => {
                            match crate::gas_route::status(&ctx, route.routes(), *id).await {
                                Ok(read) => match route_outcome(&read) {
                                    settled @ (Outcome::Sent | Outcome::Failed(..)) => settled,
                                    _ => Outcome::Unknown(why),
                                },
                                Err(_) => Outcome::Unknown(why),
                            }
                        }
                        other => other,
                    },
                    // A signed deposit that can't be sent again (its window passed) is checked
                    // here through the route's own status read, so it settles without the agent
                    // asking.
                    Err(why) => match crate::gas_route::was_signed(&ctx, *id) {
                        Ok(true) => {
                            match crate::gas_route::status(&ctx, route.routes(), *id).await {
                                Ok(value) => match route_outcome(&value) {
                                    settled @ (Outcome::Sent | Outcome::Failed(..)) => settled,
                                    Outcome::Unknown(relay) if relay == RELAY_MAY_STILL_DELIVER => {
                                        Outcome::Unknown(relay)
                                    }
                                    _ => route_failure(why, Ok(true)),
                                },
                                Err(_) => route_failure(why, Ok(true)),
                            }
                        }
                        signed => route_failure(why, signed),
                    },
                }
            }
            SendBy::Guardian(identity, id) => {
                let before = ctx.clone();
                match crate::heap_future::on_heap(|| {
                    crate::writes::guardian_funding::execute(ctx.clone(), *id, identity, || {
                        crate::writes::guardian_funding::same_context(
                            &before,
                            &self.pipeline(),
                            identity,
                        )
                    })
                })
                .await
                {
                    Ok(value) => guardian_outcome(&value),
                    // A reverted transfer moved nothing and is final.
                    Err(why) if why == crate::writes::guardian_funding::REVERTED => {
                        Outcome::Failed(why, true)
                    }
                    Err(why) => match crate::writes::guardian_funding::attempted(&ctx, *id) {
                        Ok(false) => Outcome::NothingSent(why),
                        _ => Outcome::Unknown(why),
                    },
                }
            }
            SendBy::TopUp(t) => crate::heap_future::on_heap(|| self.top_up_plan_send(t)).await,
        }
    }

    /// The old plan's steps that aren't proven final, with their approved
    /// lines and references, to carry into the new plan (whatever ended the
    /// old one: expiry, a stop, a void approval).
    async fn unfinished_steps(&self, r: &Record) -> Vec<(Line, String)> {
        let mut carried = vec![];
        for line in &r.terms.lines {
            if let Some(LineState::Attempted { reference, .. }) = r.states.get(&line.id)
                && !self.attempt_final(line, reference).await
            {
                carried.push((line.clone(), reference.clone()));
            }
        }
        carried
    }

    /// Whether an attempted line is proven final through its own send
    /// path's record (unreadable is never final).
    async fn attempt_final(&self, line: &Line, reference: &str) -> bool {
        let ctx = self.pipeline();
        let id = match (line.kind, reference.parse::<B256>()) {
            (Kind::SafeTopUp, _) => B256::ZERO,
            (_, Ok(id)) => id,
            (_, Err(_)) => return false,
        };
        match line.kind {
            Kind::GasRoute => {
                if crate::gas_route::attempt_final(&ctx, id).unwrap_or(false) {
                    return true;
                }
                // The route's own status read settles a deposit (its receipt, Relay's word,
                // or the absence proof) when it can.
                let route = self.gas_route().await;
                let _ = crate::gas_route::status(&ctx, route.routes(), id).await;
                crate::gas_route::attempt_final(&ctx, id).unwrap_or(false)
            }
            Kind::Guardian => crate::writes::guardian_funding::attempt_final(&ctx, id)
                .await
                .unwrap_or(false),
            // Never sent, so always final.
            Kind::PackageAccess => true,
            // Final once nothing under its keys is in flight; a new plan
            // then sizes whatever is still missing.
            Kind::SafeTopUp => {
                let (swap, keys) = fp::top_up_keys(reference);
                std::iter::once(swap)
                    .chain(keys)
                    .all(|k| key_state(&ctx, &k) != KeyState::InFlight)
            }
        }
    }

    /// The recovery of an attempted line, under its own reference and its
    /// own Safe.
    fn recovery(&self, line: &Line, reference: &str) -> Option<SendBy> {
        if line.kind == Kind::SafeTopUp {
            fp::parse_top_up_reference(reference)?;
            let (machine, _) = self.line_safe(line).ok()?;
            return Some(SendBy::TopUp(Box::new(TopUpSend {
                machine,
                operator: line.recipient?,
                reference: reference.to_string(),
                terms: line.top_up.clone()?,
            })));
        }
        let id = reference.parse::<B256>().ok()?;
        match line.kind {
            Kind::GasRoute => Some(SendBy::Route(id)),
            Kind::Guardian => self
                .line_safe(line)
                .ok()
                .map(|(_, i)| SendBy::Guardian(i, id)),
            Kind::PackageAccess => None,
            Kind::SafeTopUp => None,
        }
    }

    /// `run_funding_plan`: carry out every line that is due now.
    pub(crate) async fn funding_plan_run(&self) -> Result<Value> {
        let state = self.settings().state_dir();
        let key = self.funding_plan_key()?;
        let _lock = fp::lock(&state)?;
        let mut record = fp::load(&state, &key)?.ok_or("There is no spending plan yet.")?;
        if self.pipeline().operator != Some(record.terms.operator) {
            return Err(fp::CHANGED.into());
        }
        let mut steps = vec![];
        let ids = super::plan_fee_wait::order(record.digest, &record.terms.lines);
        // The networks this run leaves waiting for lower costs, and whether it saw their cost
        // above the plan itself (the others wait for Relay's next price).
        let mut above: Vec<(String, bool)> = vec![];
        'lines: for id in ids {
            let line = match record.may_send(&id, now(), &key) {
                Ok(line) => line.clone(),
                Err(why) if record.states.get(&id).is_some_and(LineState::open) => {
                    // The whole plan is not in force: nothing more is sent.
                    let mut out = fp::public(&record, now());
                    out["steps"] = json!(steps);
                    out["refused"] = json!(why);
                    return Ok(out);
                }
                Err(_) => continue,
            };
            // An attempt whose outcome isn't known is recovered under its own reference,
            // never planned again; one that definitely sent nothing is priced again.
            if let Some(LineState::Attempted { reference, .. }) = record.states.get(&id).cloned() {
                let Some(recovery) = self.recovery(&line, &reference) else {
                    steps.push(json!({"id": id, "state": "attempted", "why": "The earlier step can't be checked yet."}));
                    continue;
                };
                match crate::heap_future::on_heap(|| self.line_send(&recovery)).await {
                    Outcome::Sent => {
                        record.mark(
                            &id,
                            LineState::Sent {
                                reference,
                                at: now(),
                            },
                        );
                        fp_save(&state, &key, &record).await?;
                        steps.push(json!({"id": id, "state": "sent"}));
                        continue;
                    }
                    Outcome::NotNeeded => {
                        record.mark(&id, LineState::NotNeeded { at: now() });
                        fp_save(&state, &key, &record).await?;
                        steps.push(json!({"id": id, "state": "not_needed"}));
                        continue;
                    }
                    Outcome::NothingSent(_) | Outcome::SwapAbovePlan => {
                        record.mark(&id, LineState::Waiting);
                        fp_save(&state, &key, &record).await?;
                    }
                    Outcome::Failed(why, fees_paid) => {
                        record.mark(
                            &id,
                            LineState::Failed {
                                reference,
                                at: now(),
                                why: crate::redact::scrub(&why),
                                fees_paid,
                                refund_check: refund_check(&why),
                            },
                        );
                        fp_save(&state, &key, &record).await?;
                        steps.push(json!({"id": id, "state": "failed"}));
                        continue;
                    }
                    Outcome::Unknown(why) => {
                        steps.push(json!({"id": id, "state": "attempted", "why": crate::redact::scrub(&why)}));
                        // This deposit landed; only Relay's part is open. It waits by itself for
                        // up to an hour, and the other lines, protection's gas among them, go on.
                        if why == RELAY_MAY_STILL_DELIVER {
                            continue;
                        }
                        break;
                    }
                }
            }
            match self
                .with_chosen_connections(crate::heap_future::on_heap(|| {
                    self.line_due(&record, &line)
                }))
                .await
            {
                Due::NotNeeded => {
                    record.mark(&id, LineState::NotNeeded { at: now() });
                    fp_save(&state, &key, &record).await?;
                    steps.push(json!({"id": id, "state": "not_needed"}));
                }
                Due::Later(why) => {
                    steps.push(json!({"id": id, "state": "waiting", "why": why}));
                }
                Due::WaitsForAgentGas(funding) => {
                    steps.push(agent_gas_wait_step(&id, &line.chain, funding));
                }
                Due::SourceShort(step) => steps.push(step),
                Due::AbovePlan { why, asked } => {
                    let next =
                        asked.then(|| super::plan_fee_wait::relay_above(record.digest, &id, now()));
                    steps.push(above_plan_step(&id, &why, next));
                    above.push((line.chain.clone(), true));
                }
                Due::HeldUntil(at) => {
                    steps.push(above_plan_step(
                        &id,
                        "Sending network fees was above the plan you approved at the last check.",
                        Some(at),
                    ));
                    above.push((line.chain.clone(), false));
                }
                Due::Outside(outside) => {
                    steps.push(json!({"id": id, "state": "outside", "why": outside.detail}));
                    record.stop(outside);
                    fp_save(&state, &key, &record).await?;
                    break;
                }
                Due::Send(fresh, send) => {
                    let within = fp::authorize(&line, &fresh);
                    // A cost above the line waits; anything else outside it ends the plan.
                    if let Err(outside) = &within
                        && outside.cost_rose
                    {
                        let next = (line.kind == Kind::GasRoute)
                            .then(|| super::plan_fee_wait::relay_above(record.digest, &id, now()));
                        steps.push(above_plan_step(&id, &outside.detail, next));
                        above.push((line.chain.clone(), true));
                        continue;
                    }
                    if line.kind == Kind::GasRoute {
                        super::plan_fee_wait::relay_fits(record.digest);
                    }
                    if let Err(outside) = within {
                        // The figures that moved, for whoever reads the run.
                        steps.push(json!({"id": id, "state": "outside", "why": outside.detail,
                            "fresh": {"amount_raw": fresh.amount.to_string(),
                                "planned_raw": fresh.planned.to_string(),
                                "fee_raw": fresh.fee.to_string(),
                                "reserve_kept_raw": fresh.reserve_kept.to_string(),
                                "payer_balance_raw": fresh.payer_balance.map(|b| b.to_string())}}));
                        record.stop(outside);
                        fp_save(&state, &key, &record).await?;
                        break;
                    }
                    // Saved before sending, so a send whose outcome isn't
                    // known is recovered, never repeated.
                    let reference = send.reference();
                    record.mark(
                        &id,
                        LineState::Attempted {
                            reference: reference.clone(),
                            at: now(),
                        },
                    );
                    fp_save(&state, &key, &record).await?;
                    match crate::heap_future::on_heap(|| self.line_send(&send)).await {
                        Outcome::Sent => {
                            record.mark(
                                &id,
                                LineState::Sent {
                                    reference,
                                    at: now(),
                                },
                            );
                            fp_save(&state, &key, &record).await?;
                            steps.push(json!({"id": id, "state": "sent"}));
                        }
                        Outcome::NotNeeded => {
                            record.mark(&id, LineState::NotNeeded { at: now() });
                            fp_save(&state, &key, &record).await?;
                            steps.push(json!({"id": id, "state": "not_needed"}));
                        }
                        Outcome::NothingSent(why) => {
                            // Definitely nothing left the wallet: priced again next time, and the rest
                            // go on.
                            record.mark(&id, LineState::Waiting);
                            fp_save(&state, &key, &record).await?;
                            let mut step = json!({"id": id, "state": "waiting", "why": crate::redact::scrub(&why)});
                            if let Some(code) = super::protection_tools::earlier_top_up_code(&why) {
                                step["code"] = json!(code);
                            }
                            steps.push(step);
                        }
                        Outcome::SwapAbovePlan => {
                            record.mark(&id, LineState::Waiting);
                            fp_save(&state, &key, &record).await?;
                            above.push((line.chain.clone(), true));
                            steps.push(above_plan_step(&id, TOP_UP_SWAP_ABOVE, None));
                        }
                        Outcome::Failed(why, fees_paid) => {
                            record.mark(
                                &id,
                                LineState::Failed {
                                    reference,
                                    at: now(),
                                    why: crate::redact::scrub(&why),
                                    fees_paid,
                                    refund_check: refund_check(&why),
                                },
                            );
                            fp_save(&state, &key, &record).await?;
                            steps.push(json!({"id": id, "state": "failed"}));
                        }
                        Outcome::Unknown(why) => {
                            // Fail closed: nothing more is sent this run.
                            steps.push(json!({"id": id, "state": "attempted", "why": crate::redact::scrub(&why)}));
                            break 'lines;
                        }
                    }
                }
            }
        }
        if record.status(now()) == Status::Complete {
            for l in &record.terms.lines {
                if let (Kind::PackageAccess, Some(safe)) = (l.kind, l.safe_address) {
                    fp::clear_access_needed(&state, &l.chain, safe);
                }
            }
        }
        super::plan_fee_wait::note_run(record.digest, above);
        let mut out = plan_shown(&record, now());
        out["steps"] = json!(steps);
        Ok(out)
    }

    fn current_plan(&self) -> Option<Record> {
        let key = self.funding_plan_key().ok()?;
        fp::load(&self.settings().state_dir(), &key).ok().flatten()
    }

    /// Whether an approved plan in force still covers a spend of `kind` on
    /// `chain`, so the setup there asks the owner for nothing.
    pub(crate) fn funding_plan_covers(&self, kind: Kind, chain: &str) -> bool {
        self.current_plan()
            .is_some_and(|r| r.covers(kind, chain, now()))
    }

    /// For `get_onboarding_status`: the plan in force with work left, and
    /// the one call that carries it out.
    pub(crate) fn funding_plan_pointer(&self) -> Option<Value> {
        let record = self.current_plan()?;
        if let Some(waits) = self.hand_back_pointer(&record, now()) {
            return Some(waits);
        }
        (record.status(now()) == Status::Active).then(|| {
            json!({"status": "active", "digest": record.digest,
                "expires_at": record.terms.expires_at,
                "waiting_for_lower_fees": plan_shown(&record, now())["waiting_for_lower_fees"],
                "next": fp::RUN_NEXT, "next_call": "run_funding_plan"})
        })
    }

    /// Whether the approved plan in force has an open guardian line on `chain` for
    /// this Safe that holds this funding (amount and fee).
    pub(crate) fn funding_plan_covers_guardian(
        &self,
        chain: &str,
        safe: Address,
        amount: U256,
        fee: U256,
    ) -> bool {
        let chain = crate::kit_chain::canonicalize(chain);
        self.current_plan().is_some_and(|r| {
            r.status(now()) == Status::Active
                && r.terms.lines.iter().any(|l| {
                    l.kind == Kind::Guardian
                        && l.chain == chain
                        && l.safe_address == Some(safe)
                        && r.states.get(&l.id).is_some_and(LineState::open)
                        && amount <= l.amount_cap
                        && fee <= l.fee_cap
                })
        })
    }

    /// Whether the approved plan in force has an open guardian line on `chain` for
    /// this Safe, whatever its amount: while it does, only the plan's run funds that
    /// guardian from the agent's gas.
    pub(crate) fn funding_plan_guardian_line_open(&self, chain: &str, safe: Address) -> bool {
        let chain = crate::kit_chain::canonicalize(chain);
        self.current_plan().is_some_and(|r| {
            r.status(now()) == Status::Active
                && r.terms.lines.iter().any(|l| {
                    l.kind == Kind::Guardian
                        && l.chain == chain
                        && l.safe_address == Some(safe)
                        && r.states.get(&l.id).is_some_and(LineState::open)
                })
        })
    }

    /// The spending plan's guardian line for this Safe on `chain` (awaiting
    /// approval or in force, still open): its funding cap, fee cap and gas ceiling.
    /// The setup review's protection line uses the same figures, so the two never
    /// disagree.
    pub(crate) fn funding_plan_guardian_figures(
        &self,
        chain: &str,
        safe: Address,
    ) -> Option<(U256, U256, Option<U256>)> {
        let chain = crate::kit_chain::canonicalize(chain);
        let r = self.current_plan()?;
        if !matches!(r.status(now()), Status::Active | Status::AwaitingApproval) {
            return None;
        }
        r.terms
            .lines
            .iter()
            .find(|l| {
                l.kind == Kind::Guardian
                    && l.chain == chain
                    && l.safe_address == Some(safe)
                    && r.states.get(&l.id).is_none_or(LineState::open)
            })
            .map(|l| (l.amount_cap, l.fee_cap, l.gas_ceiling))
    }

    /// Whether the approved plan in force still has its Safe-paid top-up of the
    /// agent's Base wallet to carry out.
    pub(crate) fn funding_plan_tops_up_base(&self) -> bool {
        self.funding_plan_covers(Kind::SafeTopUp, BASE)
    }

    pub(crate) fn funding_plan_covers_route(&self, chain: &str) -> bool {
        self.funding_plan_covers(Kind::GasRoute, chain)
    }
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PresentFundingPlanArgs {}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SubmitFundingPlanSignatureArgs {
    /// The `confirm` reference present_funding_plan_for_signing returned.
    pub confirm: String,
    /// The signature the owner pasted back, as given.
    pub signature: String,
    /// The owner wallet that signed, when the owner says which.
    #[serde(default)]
    pub signer_address: Option<String>,
}

#[tool_router(router = funding_plan_tool_router, vis = "pub(crate)")]
impl Service {
    #[tool(
        description = "LOCAL PLAN + READ. The one spending plan the owner approves once (on their page, or from chat with present_funding_plan_for_signing and the owner's signature) instead of approving each spend: per network, every spend Orbit may make while setting up (gas moved from Base to the agent's wallet on another network through Relay, the guardian's gas, package access), each with its destination and caps, and the reserve the agent keeps. Made from the existing planners' own quotes; sends nothing. To approve from chat, call present_funding_plan_for_signing and give the owner its sign link. refresh=true makes a new plan when the current one is not in force. replace_waiting names an approved plan that waits for lower costs, only when the user asks for a new one: it ends that approval at once. chains names every network the owner chose for this setup, including ones with no connection yet (priced through Orbit's default); call it once at the start with all of them. A refusal's error data carries code (why) and retry (whether trying again can help). Then call run_funding_plan."
    )]
    pub(crate) async fn get_funding_plan(
        &self,
        Parameters(args): Parameters<GetFundingPlanArgs>,
    ) -> std::result::Result<CallToolResult, McpError> {
        let mut value = self.funding_plan_read(args).await.map_err(|e| e.to_mcp())?;
        super::plan_relay_word::note(&self.pipeline(), &mut value);
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &value,
        ))]))
    }

    #[tool(
        description = "HEADLESS SIGNING step 1 of 2 (spending plan). Show the spending plan waiting for approval as the exact message a current owner of the paying Safe signs: the plan's terms and digest, the Safe and network, a one-time nonce and an expiry. Paste signing_link in chat, complete. The owner signs on their own device; pass what they paste back, with this call's confirm reference, to submit_funding_plan_signature. Nothing is approved until then."
    )]
    pub(crate) async fn present_funding_plan_for_signing(
        &self,
        Parameters(_args): Parameters<PresentFundingPlanArgs>,
    ) -> std::result::Result<CallToolResult, McpError> {
        self.present_funding_plan_signing().await
    }

    #[tool(
        description = "HEADLESS SIGNING step 2 of 2 (spending plan). Verify the pasted signature against the exact message presented (by its confirm reference): it must come from a current owner of the paying Safe, read on chain, never the agent's own wallet, within its validity, and once; a plan that changed since is refused. Then the plan is approved, as on the owner page. The presentation alone approves nothing. Sends nothing; then call run_funding_plan."
    )]
    pub(crate) async fn submit_funding_plan_signature(
        &self,
        Parameters(args): Parameters<SubmitFundingPlanSignatureArgs>,
    ) -> std::result::Result<CallToolResult, McpError> {
        let value = self
            .submit_funding_plan_signing(
                &args.confirm,
                &args.signature,
                args.signer_address.as_deref(),
            )
            .await?;
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &value,
        ))]))
    }

    #[tool(
        description = "HEADLESS SIGNING step 1 of 2 (spending plan AND limits, one signature). Use when a spending plan is waiting for approval and setup also needs limits signed (a new network, or the first limits): the owner signs once instead of twice. Only for limits that keep the rules already signed and add the new Safe (drafted here as a carry-over, each Safe not created yet named at the address its wallets create it at), or the first limits drafted here from the recorded setup answers; any other waiting limits proposal is refused (combined_not_available) and signed with present_mandate_for_signing. Answers the combined message_to_sign, limits_change, mandate (every limits row in plain words), check_code_parts (with the new Safe's wallets and threshold) and a one-time confirm reference. Show the plan, limits_change and every mandate row word for word before anything else. Before the first Safe exists the owner answers on the owner page (answer_on: owner_page, no signing_link); otherwise paste signing_link complete and pass what the owner pastes back, with confirm, to submit_setup_approval_signature. Nothing is approved until then. combined_too_long or combined_not_available: follow next (the two separate steps)."
    )]
    pub(crate) async fn present_setup_approval_for_signing(
        &self,
        Parameters(_args): Parameters<PresentFundingPlanArgs>,
    ) -> std::result::Result<CallToolResult, McpError> {
        let value = self
            .present_setup_approval(super::setup_approval_tools::Surface::Chat)
            .await?;
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &value,
        ))]))
    }

    #[tool(
        description = "HEADLESS SIGNING step 2 of 2 (spending plan AND limits, one signature). Verify the pasted signature against the exact combined message presented (by its confirm reference): one wallet that controls every Safe named, read on chain for a Safe that exists and, for one not created yet, from the recorded setup wallets (which must equal the existing Safe's wallets) and the Safe factory on Orbit's reference connection; refused with owner_page_needed before the first Safe exists (the owner answers on the owner page); never the agent's own wallet; within its hour, and once. Then the limits are activated first and the spending plan approved second. A partial result (status limits_active_plan_not_approved) means the limits are active and the plan needs its own approval: follow its next step (the owner page in a first setup). Sends nothing; then call run_funding_plan."
    )]
    pub(crate) async fn submit_setup_approval_signature(
        &self,
        Parameters(args): Parameters<SubmitFundingPlanSignatureArgs>,
    ) -> std::result::Result<CallToolResult, McpError> {
        let value = self
            .submit_setup_approval(
                super::setup_approval_tools::Surface::Chat,
                &args.confirm,
                &args.signature,
                args.signer_address.as_deref(),
            )
            .await?;
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &value,
        ))]))
    }

    #[tool(
        description = "SIGNS AND MAY BROADCAST from Orbit's own wallet, only under the spending plan the owner approved (on their page or in chat). Carries out every part that is due now: each is priced again by its own planner, refused unless it fits its approved line (network, destination, source, amount, fees, reserve), and sent through its existing send path, which simulates first. A part that costs more than approved right now waits for lower costs (waiting_for_lower_fees says so and until when the approval is valid); anything else outside the plan stops the whole plan and sends nothing more; it then needs a new plan and approval. Parts not due yet wait. Call again after setup moves on, until the plan says everything is done."
    )]
    pub(crate) async fn run_funding_plan(
        &self,
        Parameters(_args): Parameters<RunFundingPlanArgs>,
    ) -> std::result::Result<CallToolResult, McpError> {
        // The plan's sends are a deep walk into simulate; it runs on the heap
        // (the console and the MCP router await this).
        let mut value = crate::heap_future::on_heap(|| self.funding_plan_run())
            .await
            .map_err(|e| {
                // A busy plan means wait, not a stop.
                let data = (e == fp::PLAN_BUSY)
                    .then(|| serde_json::json!({"code": "plan_busy", "retry": true}));
                McpError::invalid_params(crate::redact::scrub(&e), data)
            })?;
        super::plan_relay_word::note(&self.pipeline(), &mut value);
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &value,
        ))]))
    }
}

#[cfg(test)]
#[path = "funding_plan_tools_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "funding_plan_busy_tests.rs"]
mod busy_tests;

#[cfg(test)]
#[path = "funding_plan_refusal_tests.rs"]
mod refusal_tests;

#[cfg(test)]
#[path = "funding_plan_stack_tests.rs"]
mod stack_tests;
