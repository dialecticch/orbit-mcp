//! Adding a network when the agent's
//! wallet on Base is short of the gas to move there. The owner can choose
//! "Fund gas from Orbit wallet": after they confirm the amount shown, Gas Top
//! Up refills the agent's Base wallet from the Base Safe, swapping a little of
//! the Safe's money into wrapped native first when it holds too little.
//!
//! Nothing here adds a limit or a signature. The amount per call, the wrapped
//! token and the recipient are the Gas Top Up permission the owner already
//! signed; every send goes through the same policy, simulation and execution
//! as the agent's own refills (`fund_guardian`); the shortfall is the gas
//! route's own figure (`gas_route::Short`). The confirm is an owner-page
//! action (owner token and same origin), never an agent tool.

use super::Service;
use super::funding_plan_tools::{BASE, ROUTES_UNREADABLE, route_refused};
use super::write_tools::GetSwapQuoteArgs;
use alloy::{
    primitives::{Address, B256, U256, keccak256},
    providers::Provider,
};
use rmcp::{
    ErrorData as McpError,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, Content},
    tool, tool_router,
};
use serde::Deserialize;
use serde_json::{Value, json};

/// The owner page's confirm.
pub const CONFIRM_ROUTE: &str = "/api/onboarding/base-gas-top-up/confirm";

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AddNetworkGasCheckArgs {
    /// The network being added, by name, for example "hyperevm".
    pub chain: String,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BaseGasTopUpStatusArgs {}

/// The owner's confirm, as the page sends it.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfirmBaseGasTopUp {
    pub revision: B256,
    pub amount_wei: String,
}

/// Why a confirm was not accepted: HTTP status, stable code and plain words.
#[derive(Debug)]
pub struct ConfirmRefused {
    pub status: u16,
    pub code: &'static str,
    pub message: String,
}

pub(crate) const CHANGED: &str =
    "The amount changed since you saw it. Check the new amount and confirm again.";
pub(crate) const RUNNING: &str = "Orbit is already filling up your agent's gas on Base.";
pub(crate) const UNAVAILABLE: &str =
    "Your Orbit wallet can't pay for this gas. Send it to your agent's wallet on Base yourself.";
const NOT_A_NETWORK_TO_ADD: &str =
    "Choose the network you are adding. Base is where the gas comes from.";
/// The words when nothing is short.
fn enough_message(name: &str, already_added: bool) -> String {
    if already_added {
        format!("{name} is already added, so no gas needs to move there for it.")
    } else {
        format!("The agent's wallet on Base holds enough to move the gas {name} needs.")
    }
}

pub(super) const NO_AGENT_WALLET: &str =
    "Your agent's wallet isn't set up yet. Finish setup first; your agent knows the next step.";
const STOPPED_SWAP: &str =
    "Orbit couldn't swap for the gas, so it stopped. Nothing else was sent. Try again in a moment.";
const STOPPED_TOP_UP: &str =
    "Orbit couldn't finish filling up your agent's gas, so it stopped. Try again in a moment.";
const STOPPED_APPROVAL: &str =
    "This needs your approval first. Approve it on your owner page, then try again.";

/// What one confirmed top-up does: `calls` sends of the signed fixed amount
/// to the agent's Base wallet, after a swap when the Safe's wrapped native
/// is short.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TopUpPlan {
    pub chain: String,
    pub machine: String,
    pub operator: Address,
    pub action: String,
    pub wrapped: Address,
    pub amount_per_call: U256,
    pub calls: u64,
    pub wrapped_short: U256,
    pub swap_from: Option<(Address, U256)>,
}

impl TopUpPlan {
    pub fn total(&self) -> U256 {
        self.amount_per_call.saturating_mul(U256::from(self.calls))
    }

    /// What the owner confirms: the network, the agent's wallet, the Safe,
    /// the signed permission and the amount. Gas prices move the shortfall
    /// every block; only a change in what is sent changes this.
    pub fn revision(&self) -> B256 {
        keccak256(
            json!({
                "v": 1, "chain": self.chain, "machine": self.machine,
                "operator": self.operator, "action": self.action,
                "wrapped": self.wrapped, "per_call": self.amount_per_call.to_string(),
                "calls": self.calls, "swap": self.swap_from.map(|(t, _)| t),
            })
            .to_string(),
        )
    }
}

/// The key for the next top-up send to this wallet: the first of its numbered keys whose send isn't
/// finished. A send whose answer was lost keeps its key, so another try never pays beside it; once
/// it is known to have landed, reverted or never gone out, the next send gets a key of its own.
/// `None`: the ledger couldn't be read.
fn next_top_up_key(
    ledger: &std::sync::Arc<std::sync::Mutex<crate::indexer::IndexerStore>>,
    plan: &TopUpPlan,
) -> Option<String> {
    let wallet = keccak256(
        json!({"v": 2, "machine": plan.machine, "operator": plan.operator, "action": plan.action})
            .to_string(),
    );
    (0u32..100_000)
        .map(|n| format!("base-gas-top-up-{wallet}-{n}"))
        .find_map(|key| match top_up_finished(ledger, &key) {
            Ok(true) => None,
            Ok(false) => Some(Some(key)),
            Err(_) => Some(None),
        })
        .flatten()
}

/// Whether the send under `key` went out and its result is settled.
fn top_up_finished(
    ledger: &std::sync::Arc<std::sync::Mutex<crate::indexer::IndexerStore>>,
    key: &str,
) -> crate::Result<bool> {
    use crate::broadcast_outcome::exec_status;
    let (execution, operation) = {
        let store = ledger.lock().unwrap_or_else(|p| p.into_inner());
        (store.get_execution(key)?, store.get_operation(key)?)
    };
    if let Some(e) = &execution
        && matches!(
            e.status.as_str(),
            exec_status::SUCCESS | exec_status::REVERTED
        )
    {
        return Ok(true);
    }
    // Otherwise only what the reconcile pass or a person established.
    Ok(operation.is_some_and(|o| {
        use crate::reliability::{is_closed, status};
        // A send that was given up, or that a person recorded as not sent, can still arrive until
        // its nonce is used: another try keeps its key, so it goes out at that nonce and never
        // beside it.
        o.status == status::REVERTED
            || ((o.status == status::NEVER_BROADCAST || is_closed(&o.status))
                && crate::reliability::first_send::of(&o).is_none())
    }))
}

/// How many fixed sends cover `need` (lives with the plan sizing, which the
/// read-only build also compiles).
pub(crate) use crate::onboard::funding_plan::calls_needed;

/// The Base Safe's Gas Top Up to the agent's wallet (`top_up_source`).
#[derive(Debug, Clone)]
pub(crate) struct TopUpSource {
    pub machine: String,
    pub cfg: crate::settings::MachineConfig,
    pub action: String,
    pub per_call: U256,
    pub wrapped: Address,
    /// The Safe's wrapped native; `None` when unreadable.
    pub held: Option<U256>,
    /// The agent can pay for one action (gas health's own word).
    pub operator_can_send: bool,
    /// Seconds the Safe makes this wallet wait between two top-ups; `None` when the
    /// permission sets no wait and sends can follow each other.
    pub min_interval: Option<u64>,
    /// With a wait: whether a top-up can go now.
    pub timer: TopUpTimer,
}

/// Whether a top-up that waits between sends can go now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TopUpTimer {
    /// No wait is running (or the permission sets none).
    Clear,
    /// The Safe refuses a top-up until this block time (unix seconds).
    Until(u64),
    /// The last top-up's time could not be read.
    Unread,
}

impl TopUpSource {
    /// How many sends one go may make: with a wait between top-ups, one.
    pub fn sends(&self, wanted: u64) -> u64 {
        if self.min_interval.is_some() {
            wanted.min(1)
        } else {
            wanted
        }
    }
}

/// For the add-network card, when a top-up that waits between sends can't go yet or
/// can't cover the need in one send: the owner's approved sentence for each.
pub(crate) fn limited_top_up_note(
    per_call: U256,
    need: U256,
    timer: &TopUpTimer,
) -> Option<String> {
    match timer {
        TopUpTimer::Until(at) => Some(crate::gas_top_up::next_top_up_sentence(
            *at,
            u64::try_from(chrono::Utc::now().timestamp()).unwrap_or_default(),
        )),
        TopUpTimer::Unread => Some(crate::gas_top_up::TIMER_UNREAD.into()),
        TopUpTimer::Clear if need > per_call => Some(crate::gas_top_up::one_top_up_sentence(
            &crate::gas_route::native_units(BASE, per_call),
        )),
        TopUpTimer::Clear => None,
    }
}

#[cfg(test)]
static TEST_TOP_UP_SOURCES: std::sync::Mutex<
    Option<std::collections::HashMap<std::path::PathBuf, TopUpSource>>,
> = std::sync::Mutex::new(None);

/// Test builds only: the Gas Top Up the Service with state dir `state`
/// reads, instead of its signed root (which a stub network can't give).
#[cfg(test)]
pub(crate) fn set_test_top_up_source(state: &std::path::Path, source: TopUpSource) {
    TEST_TOP_UP_SOURCES
        .lock()
        .unwrap()
        .get_or_insert_with(Default::default)
        .insert(state.to_path_buf(), source);
}

#[cfg(test)]
fn test_top_up_source(state: &std::path::Path) -> Option<TopUpSource> {
    TEST_TOP_UP_SOURCES
        .lock()
        .unwrap()
        .as_ref()?
        .get(state)
        .cloned()
}

/// Why a swap into wrapped native didn't go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SwapStop {
    /// Its input would be above the signed most.
    AboveCap,
    Failed,
}

/// Job state, for `get_base_gas_top_up_status`.
#[derive(Debug, Clone, serde::Serialize)]
pub(crate) struct JobState {
    pub job: String,
    pub chain: String,
    pub revision: B256,
    /// `swapping` | `topping_up` | `waiting` | `done` | `stopped`
    pub state: &'static str,
    pub calls_done: u64,
    pub calls_total: u64,
    /// Never set today: Gas Top Up sends carry no module wait.
    pub next_call_at: Option<i64>,
    pub base_balance_wei: Option<String>,
    pub shortfall_wei: Option<String>,
    pub stopped: Option<&'static str>,
}

static JOB: std::sync::Mutex<Option<JobState>> = std::sync::Mutex::new(None);

/// The network each revision this process showed was for, so a confirm
/// carries only what the owner saw (revision and amount).
static CHECKED: std::sync::Mutex<Vec<(B256, String)>> = std::sync::Mutex::new(Vec::new());

fn remember(revision: B256, chain: &str) {
    if let Ok(mut c) = CHECKED.lock() {
        c.retain(|(r, _)| *r != revision);
        c.push((revision, chain.to_string()));
        // One per network being added is all a page can be showing.
        let len = c.len();
        if len > 16 {
            c.drain(..len - 16);
        }
    }
}

fn checked_chain(revision: B256) -> Option<String> {
    CHECKED
        .lock()
        .ok()?
        .iter()
        .find(|(r, _)| *r == revision)
        .map(|(_, c)| c.clone())
}

fn job_update(f: impl FnOnce(&mut JobState)) {
    if let Ok(mut g) = JOB.lock()
        && let Some(j) = g.as_mut()
    {
        f(j);
    }
}

fn output(v: Value) -> Result<CallToolResult, McpError> {
    Ok(CallToolResult::success(vec![Content::text(
        serde_json::to_string(&v).unwrap_or_default(),
    )]))
}

fn tool_body(result: CallToolResult) -> Option<Value> {
    if result.is_error == Some(true) {
        return None;
    }
    result
        .content
        .iter()
        .find_map(|c| c.as_text().and_then(|t| serde_json::from_str(&t.text).ok()))
}

impl Service {
    /// The Base-wallet check for adding `chain`, and the top-up plan when
    /// the Orbit wallet can pay. `Err` is the gas route's own refusal.
    pub(crate) async fn add_network_gas_check(
        &self,
        chain_raw: &str,
    ) -> Result<(Value, Option<TopUpPlan>), super::funding_plan_tools::PlanRefused> {
        use crate::gas_route::PlanError as E;
        let chain = crate::kit_chain::canonicalize(chain_raw.trim());
        if chain == BASE || crate::chain::chain_id_for(&chain).is_none() {
            return Err(NOT_A_NETWORK_TO_ADD.into());
        }
        let name = crate::kit_chain::display_name(&chain);
        let operator = self
            .pipeline()
            .operator
            .filter(|a| !a.is_zero())
            .ok_or(NO_AGENT_WALLET)?;
        let routes = match self.gas_route().await {
            super::gas_route_tools::GasRoute::Installed(r)
            | super::gas_route_tools::GasRoute::Catalog(r) => r,
            _ => return Err(ROUTES_UNREADABLE.into()),
        };
        let safe = self.plan_safe(&chain);
        let (need, ceiling) = match self
            .setup_need_with_ceiling(&chain, operator, safe.as_ref().map(|s| s.0.as_str()))
            .await
        {
            Some(n) => (Some(n.need), Some((n.ceiling, n.price))),
            None => (None, None),
        };
        let args = super::gas_route_tools::PrepareGasRouteArgs {
            to_chain: chain.clone(),
            recipient: None,
            from_chain: Some(BASE.into()),
            safe: safe.as_ref().map(|s| s.0.clone()),
        };
        let short = match self
            .plan_gas_route_capped(
                &routes,
                args,
                |_, _, _| async move { need },
                None,
                ceiling.map(|c| c.0),
                ceiling.and_then(|c| c.1),
            )
            .await
        {
            Ok(_) | Err(E::NothingToSend(_)) => None,
            Err(E::Reserve(s)) => Some((s, "source_reserve_short")),
            Err(E::Underfunded(s)) => Some((s, "source_gas_short")),
            Err(e) => return Err(route_refused(&name, e)),
        };
        let mut body = json!({
            "chain": chain,
            "operator": operator.to_checksum(None),
            "revision": null,
            "base_balance_wei": null,
            "needed_wei": null,
            "shortfall_wei": "0",
            "shortfall_native": null,
            "approx_usd": null,
            "refusal_code": null,
            "gas_top_up": null,
            "options": [],
        });
        let Some((short, code)) = short else {
            // Never an answer with no words.
            let added =
                self.settings().machines.values().any(|c| {
                    crate::kit_chain::canonicalize(&c.chain) == chain && !c.safe.is_zero()
                });
            body["message"] = json!(enough_message(&name, added));
            return Ok((body, None));
        };
        body["base_balance_wei"] = json!(short.balance.to_string());
        body["needed_wei"] = json!(short.balance.saturating_add(short.need).to_string());
        body["shortfall_wei"] = json!(short.need.to_string());
        body["shortfall_native"] = json!(crate::gas_route::native_units(BASE, short.need));
        body["refusal_code"] = json!(code);
        // This is a read; nothing to retry and nothing that could
        // have been sent.
        body["message"] = json!(if code == "source_gas_short" {
            crate::gas_route::underfunded_read(BASE, &chain, short.need)
        } else {
            short.message
        });
        let (top_up, plan) = self.base_top_up_for(&chain, operator, short.need).await;
        if let Some(p) = &plan {
            remember(p.revision(), &chain);
        }
        body["revision"] = json!(plan.as_ref().map(TopUpPlan::revision));
        body["options"] = if plan.is_some() {
            json!(["orbit_wallet", "send_yourself"])
        } else {
            json!(["send_yourself"])
        };
        // A top-up that waits between sends and can't cover this: say what is left and how.
        if let Some(note) = top_up["limit_note"].as_str() {
            body["message"] = json!(format!(
                "{} {note}",
                body["message"].as_str().unwrap_or_default()
            ));
        }
        body["gas_top_up"] = top_up;
        Ok((body, plan))
    }

    /// The Base Safe's Gas Top Up to the agent's Base wallet, as signed in
    /// its on-chain root: its action, amount per send and wrapped token, and
    /// the Safe's wrapped balance. `Err(installed)` when there is none
    /// (`installed`: a permission is there but can't be read). Shared by the
    /// owner-confirmed top-up and the spending plan's top-up line.
    pub(crate) async fn top_up_source(&self, operator: Address) -> Result<TopUpSource, bool> {
        #[cfg(test)]
        if let Some(source) = test_top_up_source(&self.settings().state_dir()) {
            return Ok(source);
        }
        let Some((machine, _)) = self.plan_safe(BASE) else {
            return Err(false);
        };
        let Ok(cfg) = self.machine_cfg(&machine) else {
            return Err(false);
        };
        let providers = self.providers();
        let Ok(provider) = providers.get(&cfg.chain) else {
            return Err(false);
        };
        let Ok(root) = crate::instructions::verify::fetch_onchain_root(provider, cfg.module).await
        else {
            return Err(false);
        };
        let health = self.gas_health(&machine, Some(&format!("{root:?}"))).await;
        let permissions = health["active_top_up_permission"]["permissions"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let mut to_operator = permissions.iter().filter(|p| {
            p["recipient"]
                .as_str()
                .and_then(|s| s.parse::<Address>().ok())
                == Some(operator)
        });
        let (Some(permission), None) = (to_operator.next(), to_operator.next()) else {
            return Err(false);
        };
        let (Some(action), Some(per_call), Some(wrapped)) = (
            permission["action"].as_str(),
            permission["amount_base_units"]
                .as_str()
                .and_then(|s| s.parse::<U256>().ok()),
            permission["wrapped_token"]
                .as_str()
                .and_then(|s| s.parse::<Address>().ok()),
        ) else {
            return Err(true);
        };
        let held = health["safe_wrapped_native"]
            .as_array()
            .and_then(|rows| {
                rows.iter().find(|r| {
                    r["token"].as_str().and_then(|s| s.parse::<Address>().ok()) == Some(wrapped)
                })
            })
            .and_then(|r| r["balance_base_units"].as_str())
            .and_then(|s| s.parse::<U256>().ok());
        let min_interval = permission["min_interval_seconds"].as_u64();
        let row = health["refill_affordability"]
            .as_array()
            .and_then(|rows| rows.iter().find(|r| r["action"] == permission["action"]));
        let timer = match (min_interval, row.map(|r| &r["possible_now"])) {
            (None, _) => TopUpTimer::Clear,
            (Some(_), Some(Value::Bool(true))) => TopUpTimer::Clear,
            (Some(_), Some(Value::Bool(false))) => row
                .and_then(|r| r["next_top_up_unix"].as_u64())
                .map_or(TopUpTimer::Unread, TopUpTimer::Until),
            (Some(_), _) => TopUpTimer::Unread,
        };
        Ok(TopUpSource {
            machine,
            cfg,
            action: action.to_string(),
            per_call,
            wrapped,
            held,
            operator_can_send: health["operator"]["sufficient"] == true,
            min_interval,
            timer,
        })
    }

    /// The tokens the Safe can swap for `short` of wrapped native, first
    /// one first (module oracle prices, the Safe's own balances).
    pub(super) async fn top_up_swap_sources(
        &self,
        source: &TopUpSource,
        short: U256,
    ) -> Vec<super::gas_health::SwapSource> {
        let providers = self.providers();
        let Ok(provider) = providers.get(&source.cfg.chain) else {
            return Vec::new();
        };
        let snapshot = self
            .inner
            .indexer
            .lock()
            .ok()
            .and_then(|s| s.latest_snapshot(&source.machine).ok().flatten())
            .map(|row| row.balances_json);
        super::gas_health::swappable_source_tokens(
            provider,
            &source.cfg,
            source.wrapped,
            short,
            &super::gas_health::held_tokens(snapshot.as_deref(), source.wrapped),
            tokio::time::Instant::now() + std::time::Duration::from_secs(5),
        )
        .await
    }

    /// The `gas_top_up` block, and the plan when the Orbit wallet can pay:
    /// a Gas Top Up permission to the agent's Base wallet is in the signed
    /// root, the agent can send one action there, and the Safe holds the
    /// wrapped native or a token the agent can swap into it.
    async fn base_top_up_for(
        &self,
        chain: &str,
        operator: Address,
        need: U256,
    ) -> (Value, Option<TopUpPlan>) {
        let absent = |installed: bool| {
            json!({"installed": installed, "amount_per_call_wei": null,
                "safe_wrapped_native_wei": null, "swappable_from": [], "calls_needed": null,
                "total_wei": null, "wait_seconds": null, "can_orbit_wallet_pay": false})
        };
        let source = match self.top_up_source(operator).await {
            Ok(s) => s,
            Err(installed) => return (absent(installed), None),
        };
        let per_call = source.per_call;
        let held = source.held;
        // With a wait between top-ups only one send can go; several in a row would be
        // refused by the Safe after the first.
        let calls = source.sends(calls_needed(need, per_call));
        let total = per_call.saturating_mul(U256::from(calls));
        let limit_note = source
            .min_interval
            .and_then(|_| limited_top_up_note(per_call, need, &source.timer));
        let wrapped_short = held.map(|h| total.saturating_sub(h));
        let sources = match wrapped_short {
            Some(short) if !short.is_zero() => self.top_up_swap_sources(&source, short).await,
            _ => Vec::new(),
        };
        let payable = match wrapped_short {
            Some(s) if s.is_zero() => Some(None),
            Some(_) => sources.first().map(|s| Some((s.address, s.input_needed))),
            None => None,
        };
        // A swap waits the module's own swap wait; Gas Top Up sends carry none.
        let wait_seconds = match payable {
            Some(Some(_)) => self.swap_wait_seconds(&source).await,
            _ => Some(0),
        };
        let plan = match payable {
            // Never while the Safe would refuse the send.
            Some(swap_from)
                if source.operator_can_send && calls > 0 && source.timer == TopUpTimer::Clear =>
            {
                Some(TopUpPlan {
                    chain: chain.to_string(),
                    machine: source.machine.clone(),
                    operator,
                    action: source.action.clone(),
                    wrapped: source.wrapped,
                    amount_per_call: per_call,
                    calls,
                    wrapped_short: wrapped_short.unwrap_or_default(),
                    swap_from,
                })
            }
            _ => None,
        };
        let mut block = json!({
            "installed": true,
            "amount_per_call_wei": per_call.to_string(),
            "safe_wrapped_native_wei": held.map(|h| h.to_string()),
            "swappable_from": sources.iter().filter_map(|s| s.symbol.clone()).collect::<Vec<_>>(),
            "calls_needed": calls,
            "total_wei": total.to_string(),
            "wait_seconds": wait_seconds,
            "can_orbit_wallet_pay": plan.is_some(),
        });
        if let Some(interval) = source.min_interval {
            block["min_interval_seconds"] = json!(interval);
            block["uncovered_wei"] = json!(
                if source.timer == TopUpTimer::Clear {
                    need.saturating_sub(total)
                } else {
                    need
                }
                .to_string()
            );
            block["limit_note"] = json!(limit_note);
        }
        (block, plan)
    }

    /// The module's own swap wait, in seconds.
    pub(crate) async fn swap_wait_seconds(&self, source: &TopUpSource) -> Option<u64> {
        let providers = self.providers();
        let provider = providers.get(&source.cfg.chain).ok()?;
        crate::chain::module::IMakinaXModule::new(source.cfg.module, provider)
            .swapCooldownDuration()
            .call()
            .await
            .ok()
            .map(|w| u64::try_from(w).unwrap_or(u64::MAX))
    }

    /// What is left of the module's swap wait after its last swap, in
    /// seconds; `Some(0)` when none is running, `None` when unreadable.
    pub(crate) async fn swap_wait_left(&self, source: &TopUpSource) -> Option<u64> {
        let wait = self.swap_wait_seconds(source).await?;
        let providers = self.providers();
        let provider = providers.get(&source.cfg.chain).ok()?;
        Some(
            crate::pipeline::limit_refusal::swap_wait_left(provider, source.cfg.module, wait)
                .await
                .unwrap_or(0),
        )
    }

    /// The owner confirmed the amount shown. Re-checks, and starts the
    /// top-up only when the plan is the one the owner saw.
    pub(crate) async fn confirm_base_gas_top_up(
        &self,
        confirm: ConfirmBaseGasTopUp,
    ) -> Result<Value, ConfirmRefused> {
        let refused = |status, code, message: &str| ConfirmRefused {
            status,
            code,
            message: message.to_string(),
        };
        if JOB
            .lock()
            .ok()
            .and_then(|g| {
                g.as_ref()
                    .map(|j| matches!(j.state, "swapping" | "topping_up"))
            })
            .unwrap_or(false)
        {
            return Err(refused(409, "running", RUNNING));
        }
        let Some(chain) = checked_chain(confirm.revision) else {
            return Err(refused(409, "changed", CHANGED));
        };
        let (_, plan) = self
            .add_network_gas_check(&chain)
            .await
            .map_err(|r| ConfirmRefused {
                status: 409,
                code: r.code.unwrap_or("changed"),
                message: crate::redact::scrub(&r.message),
            })?;
        let Some(plan) = plan else {
            return Err(refused(409, "unavailable", UNAVAILABLE));
        };
        if plan.revision() != confirm.revision || plan.total().to_string() != confirm.amount_wei {
            return Err(refused(409, "changed", CHANGED));
        }
        let job = format!(
            "{:x}",
            keccak256(format!(
                "{}:{}",
                plan.revision(),
                chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
            ))
        );
        {
            let Ok(mut g) = JOB.lock() else {
                return Err(refused(409, "running", RUNNING));
            };
            if g.as_ref()
                .is_some_and(|j| matches!(j.state, "swapping" | "topping_up"))
            {
                return Err(refused(409, "running", RUNNING));
            }
            *g = Some(JobState {
                job: job.clone(),
                chain: plan.chain.clone(),
                revision: plan.revision(),
                state: if plan.swap_from.is_some() {
                    "swapping"
                } else {
                    "topping_up"
                },
                calls_done: 0,
                calls_total: plan.calls,
                next_call_at: None,
                base_balance_wei: None,
                shortfall_wei: None,
                stopped: None,
            });
        }
        let service = self.clone();
        tokio::spawn(async move { service.run_base_gas_top_up(plan).await });
        Ok(json!({"accepted": true, "job": job}))
    }

    async fn run_base_gas_top_up(&self, plan: TopUpPlan) {
        if let Some((token, input)) = plan.swap_from {
            if self.top_up_swap(&plan, token, input).await.is_err() {
                job_update(|j| {
                    j.state = "stopped";
                    j.stopped = Some(STOPPED_SWAP);
                });
                return;
            }
            job_update(|j| j.state = "topping_up");
        }
        for i in 0..plan.calls {
            match self.top_up_once(&plan).await {
                Ok(()) => job_update(|j| j.calls_done = i + 1),
                Err(why) => {
                    job_update(|j| {
                        j.state = "stopped";
                        j.stopped = Some(why);
                    });
                    return;
                }
            }
        }
        let balance = match self.providers().get(BASE) {
            Ok(p) => p.get_balance(plan.operator).await.ok(),
            Err(_) => None,
        };
        let shortfall = self
            .add_network_gas_check(&plan.chain)
            .await
            .ok()
            .and_then(|(b, _)| b["shortfall_wei"].as_str().map(str::to_string));
        job_update(|j| {
            j.state = "done";
            j.base_balance_wei = balance.map(|b| b.to_string());
            j.shortfall_wei = shortfall;
        });
    }

    /// The swap into wrapped native for the Safe's shortfall: quoted for the
    /// input the module's prices say covers it, and once more for a larger
    /// input when the quote's floor still falls short.
    async fn top_up_swap(&self, plan: &TopUpPlan, token: Address, input: U256) -> Result<(), ()> {
        self.swap_into_wrapped(
            &plan.machine,
            plan.wrapped,
            token,
            input,
            plan.wrapped_short,
            None,
            |quote| format!("base-gas-top-up-swap-{quote}"),
        )
        .await
        .map_err(|_| ())
    }

    /// Swap `token` for at least `want_out` of `wrapped` from the Safe,
    /// never quoting above `max_in` when given (a quote above it is
    /// [`SwapStop::AboveCap`], nothing sent). `key` names the send's
    /// idempotency key from the quote's id.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn swap_into_wrapped(
        &self,
        machine: &str,
        wrapped: Address,
        token: Address,
        input: U256,
        want_out: U256,
        max_in: Option<U256>,
        key: impl FnOnce(&str) -> String,
    ) -> Result<(), SwapStop> {
        let quote = |amount: U256| GetSwapQuoteArgs {
            machine: Some(machine.to_string()),
            input_token: token.to_string(),
            output_token: wrapped.to_string(),
            amount: None,
            amount_raw: Some(amount.to_string()),
            input_amount: None,
            input_amount_raw: None,
            input_amount_human: None,
            slippage_bps: None,
        };
        let read = |q: &Value| {
            (
                q["executable"] == true,
                q["quote_id"].as_str().map(str::to_string),
                q["min_out"].as_str().and_then(|s| s.parse::<U256>().ok()),
            )
        };
        let above = |amount: U256| max_in.is_some_and(|m| amount > m);
        if above(input) {
            return Err(SwapStop::AboveCap);
        }
        let mut q = self
            .get_swap_quote(Parameters(quote(input)))
            .await
            .ok()
            .and_then(tool_body)
            .ok_or(SwapStop::Failed)?;
        if let (true, Some(_), Some(min_out)) = read(&q)
            && min_out < want_out
            && !min_out.is_zero()
        {
            let larger = input.saturating_mul(want_out).div_ceil(min_out);
            if above(larger) {
                return Err(SwapStop::AboveCap);
            }
            q = self
                .get_swap_quote(Parameters(quote(larger)))
                .await
                .ok()
                .and_then(tool_body)
                .ok_or(SwapStop::Failed)?;
        }
        let (true, Some(id), Some(min_out)) = read(&q) else {
            return Err(SwapStop::Failed);
        };
        if min_out < want_out {
            return Err(SwapStop::Failed);
        }
        let call = crate::writes::CallSpec::Swap {
            quote_id: Some(id.clone()),
            order: None,
        };
        crate::heap_future::on_heap(|| self.send_through_policy(machine, call, key(&id)))
            .await
            .map_err(|_| SwapStop::Failed)
    }

    /// One fixed Gas Top Up send to the agent's Base wallet.
    async fn top_up_once(&self, plan: &TopUpPlan) -> Result<(), &'static str> {
        let ctx = self.pipeline();
        let key = next_top_up_key(&ctx.indexer, plan).ok_or(STOPPED_TOP_UP)?;
        self.top_up_send(&plan.machine, &plan.action, key).await
    }

    /// One fixed Gas Top Up send through `action`, under `key`.
    pub(crate) async fn top_up_send(
        &self,
        machine: &str,
        action: &str,
        key: String,
    ) -> Result<(), &'static str> {
        let call = crate::writes::CallSpec::Harvest {
            action: action.to_string(),
            params: Default::default(),
            swap_orders: Vec::new(),
        };
        crate::heap_future::on_heap(|| self.send_through_policy(machine, call, key)).await
    }

    /// Simulate, then execute through policy, as `fund_guardian` does.
    async fn send_through_policy(
        &self,
        machine: &str,
        call: crate::writes::CallSpec,
        idempotency_key: String,
    ) -> Result<(), &'static str> {
        use crate::pipeline;
        use crate::writes::{ExecTarget, ExecuteArgsCore};
        super::call_deadline::CallDeadline::starting_now(super::write_tools::EVALUATION_DEADLINE)
            .best_effort(crate::heap_future::on_heap(|| async {
                crate::heap_future::on_heap(|| self.ensure_feeds_fresh(machine)).await;
                crate::heap_future::on_heap(|| self.ensure_nav_fresh(machine)).await;
            }))
            .await;
        let ctx = self.pipeline();
        let from = self.signer_state().operator_address.ok_or(STOPPED_TOP_UP)?;
        let stall = crate::writes::timings::StallMarker::new();
        let sim = crate::heap_future::on_heap(|| {
            pipeline::simulate_with_policy(
                &ctx,
                machine,
                &call,
                None,
                from,
                ExecTarget::Mainnet,
                &stall,
            )
        })
        .await
        .map_err(|_| STOPPED_TOP_UP)?;
        if !sim.success {
            return Err(STOPPED_TOP_UP);
        }
        let core = ExecuteArgsCore {
            sim_receipt: sim.sim_receipt.id.clone(),
            idempotency_key,
            initiator: "agent".into(),
            target: ExecTarget::Mainnet,
        };
        match crate::heap_future::on_heap(|| {
            pipeline::execute_with_policy(&ctx, machine, &call, core, &stall)
        })
        .await
        {
            Ok(pipeline::ExecOutcome::Executed(r)) if r.status == "success" => Ok(()),
            Ok(pipeline::ExecOutcome::PendingConfirmation { .. }) => Err(STOPPED_APPROVAL),
            _ => Err(STOPPED_TOP_UP),
        }
    }
}

#[tool_router(router = base_gas_top_up_tool_router, vis = "pub(crate)")]
impl Service {
    #[tool(
        description = "READ. Adding a network: whether the agent's Base wallet holds enough gas to move there. When short, it says by how much (shortfall_wei, shortfall_native), why (refusal_code) and whether the owner's Orbit wallet can pay through Gas Top Up (gas_top_up, options). Only the owner confirms that, on the owner page; then get_base_gas_top_up_status follows it. Pass chain."
    )]
    pub(crate) async fn get_add_network_gas_check(
        &self,
        Parameters(args): Parameters<AddNetworkGasCheckArgs>,
    ) -> Result<CallToolResult, McpError> {
        match self.add_network_gas_check(&args.chain).await {
            Ok((body, _)) => output(body),
            Err(r) => {
                let mut data = json!({});
                if let Some(code) = r.code {
                    data["code"] = json!(code);
                }
                if let Some(retry) = r.retry {
                    data["retry"] = json!(retry);
                }
                Err(McpError::invalid_params(
                    crate::redact::scrub(&r.message),
                    Some(data),
                ))
            }
        }
    }

    #[tool(
        description = "READ. The owner-confirmed gas top-up of the agent's Base wallet: state (swapping, topping_up, waiting, done or stopped; none before any), calls_done of calls_total, base_balance_wei and shortfall_wei once done, and stopped (plain words) when it stopped."
    )]
    pub(crate) async fn get_base_gas_top_up_status(
        &self,
        Parameters(_args): Parameters<BaseGasTopUpStatusArgs>,
    ) -> Result<CallToolResult, McpError> {
        let job = JOB.lock().ok().and_then(|g| g.clone());
        output(match job {
            Some(j) => serde_json::to_value(j).unwrap_or_default(),
            None => json!({"state": "none"}),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan() -> TopUpPlan {
        TopUpPlan {
            chain: "hyperevm".into(),
            machine: "base-main".into(),
            operator: Address::repeat_byte(1),
            action: "gas_top_up.unwrap_and_transfer_native_fixed.operator".into(),
            wrapped: Address::repeat_byte(2),
            amount_per_call: U256::from(1_000u64),
            calls: 3,
            wrapped_short: U256::ZERO,
            swap_from: None,
        }
    }

    /// A second top-up of the same amount is a send of its own; another try of one whose answer
    /// was lost is not, whatever the new plan's amount.
    #[test]
    fn a_new_top_up_gets_a_new_key_and_a_lost_one_keeps_its_key() {
        use crate::indexer::store::{ExecutionRow, OperationRow};
        let dir = tempfile::tempdir().unwrap();
        let store = crate::indexer::IndexerStore::open(&dir.path().join("i.sqlite")).unwrap();
        let ledger = std::sync::Arc::new(std::sync::Mutex::new(store));
        let key = |p: &TopUpPlan| next_top_up_key(&ledger, p).unwrap();
        let executed = |key: &str, status: &str| {
            let row = ExecutionRow {
                idempotency_key: key.into(),
                machine: "base-main".into(),
                initiator: "agent".into(),
                sim_receipt_id: "sim".into(),
                tx_hash: Some(format!("{:?}", keccak256(key))),
                status: status.into(),
                gas_used: Some(1),
                block: Some(1),
                decoded_events_json: "[]".into(),
                result_json: "{}".into(),
                ts_unix: 1,
                policy_json: None,
            };
            ledger.lock().unwrap().insert_execution(&row).unwrap();
        };
        let operation = |key: &str, status: &str| {
            let row = OperationRow {
                id: key.into(),
                machine: "base-main".into(),
                kind: "execute".into(),
                status: status.into(),
                reason_code: None,
                reason: None,
                remediation: None,
                tx_hash: Some(format!("{:?}", keccak256(key))),
                detail_json: "{}".into(),
                created_unix: 1,
                updated_unix: 1,
            };
            ledger.lock().unwrap().record_operation(&row).unwrap();
        };
        let mut other = plan();
        other.calls = 1;
        // Nothing sent yet: asking again changes nothing.
        let first = key(&plan());
        assert_eq!(key(&plan()), first);
        // Landed: the same amounts months later are a new send.
        executed(&first, "success");
        let second = key(&plan());
        assert_ne!(second, first);
        // Sent, answer lost: every other try keeps the key, for any amount.
        operation(&second, "receipt_unconfirmed");
        assert_eq!(key(&plan()), second);
        assert_eq!(key(&other), second);
        executed(&second, "unknown_broadcast");
        assert_eq!(key(&plan()), second);
        // Then it is found to have landed.
        operation(&second, crate::reliability::status::EXECUTED);
        let third = key(&plan());
        assert_ne!(third, second);
        // Given up without an answer: it keeps its key until its nonce is used.
        let left = |status: &str, more: Value, attestation: Value| {
            let mut probe = json!({"from": Address::repeat_byte(3), "chain": "base", "nonce": 7,
                "target": "mainnet"});
            probe
                .as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            let row = OperationRow {
                id: third.clone(),
                machine: "base-main".into(),
                kind: "execute".into(),
                status: status.into(),
                reason_code: None,
                reason: None,
                remediation: None,
                tx_hash: None,
                detail_json: json!({ "broadcast_probe": probe, "attestation": attestation })
                    .to_string(),
                created_unix: 1,
                updated_unix: 1,
            };
            ledger.lock().unwrap().record_operation(&row).unwrap();
        };
        use crate::reliability::status::{NEVER_BROADCAST, NOT_EXECUTED_ATTESTED};
        left(NEVER_BROADCAST, json!({}), Value::Null);
        assert_eq!(key(&plan()), third);
        // Recorded as not sent: the same while its nonce is watched.
        left(
            NOT_EXECUTED_ATTESTED,
            json!({}),
            json!({"watch_slot": true}),
        );
        assert_eq!(key(&plan()), third);
        left(
            NOT_EXECUTED_ATTESTED,
            json!({}),
            json!({"watch_slot": false}),
        );
        assert_ne!(key(&plan()), third);
        left(NEVER_BROADCAST, json!({"not_signed": true}), Value::Null);
        assert_ne!(key(&plan()), third);
        // A revert is final too.
        executed(&third, "reverted");
        assert_ne!(key(&plan()), third);
        // Another wallet has keys of its own.
        other.operator = Address::repeat_byte(9);
        assert!(![first, second, third].contains(&key(&other)));
    }

    /// With a wait between two top-ups only one send is planned, and the card says what
    /// one send leaves; without a wait several sends are planned as before.
    #[test]
    fn a_top_up_that_waits_between_sends_plans_one_send_and_says_what_is_left() {
        let cfg: crate::settings::MachineConfig = toml::from_str(
            "chain = \"base\"\nsafe = \"0x0000000000000000000000000000000000000001\"\nmodule = \"0x0000000000000000000000000000000000000002\"\n",
        )
        .unwrap();
        let source = |min_interval: Option<u64>| TopUpSource {
            machine: "base-main".into(),
            cfg: cfg.clone(),
            action: "transfer.unwrap_and_transfer_native_fixed_cooldown.operator".into(),
            per_call: U256::from(2_000_000_000_000_000u64),
            wrapped: Address::repeat_byte(2),
            held: None,
            operator_can_send: true,
            min_interval,
            timer: TopUpTimer::Clear,
        };
        assert_eq!(source(Some(28_800)).sends(3), 1);
        assert_eq!(source(Some(28_800)).sends(1), 1);
        assert_eq!(source(Some(28_800)).sends(0), 0);
        assert_eq!(source(None).sends(3), 3);
        let per_call = U256::from(2_000_000_000_000_000u64);
        // One send covers it: nothing to add.
        assert_eq!(
            limited_top_up_note(per_call, per_call, &TopUpTimer::Clear),
            None
        );
        assert_eq!(
            limited_top_up_note(per_call, per_call * U256::from(3u8), &TopUpTimer::Clear).unwrap(),
            "One top-up of 0.002 ETH can be sent now. The rest needs gas sent to the wallet directly."
        );
        let soon = u64::try_from(chrono::Utc::now().timestamp()).unwrap() + 3_600;
        let waits = limited_top_up_note(per_call, per_call, &TopUpTimer::Until(soon)).unwrap();
        assert!(
            waits.starts_with("The next gas top-up for this wallet is possible at ")
                && waits.ends_with(" UTC."),
            "{waits}"
        );
        assert_eq!(
            limited_top_up_note(per_call, per_call, &TopUpTimer::Unread).unwrap(),
            crate::gas_top_up::TIMER_UNREAD
        );
    }

    #[test]
    fn calls_cover_the_shortfall_rounded_up() {
        let per = U256::from(1_000u64);
        assert_eq!(calls_needed(U256::from(1u64), per), 1);
        assert_eq!(calls_needed(U256::from(1_000u64), per), 1);
        assert_eq!(calls_needed(U256::from(2_001u64), per), 3);
        assert_eq!(calls_needed(U256::ZERO, per), 0);
        assert_eq!(calls_needed(U256::from(5u64), U256::ZERO), 0);
        assert_eq!(plan().total(), U256::from(3_000u64));
    }

    /// The revision names what is sent, never the moving gas price: the same
    /// plan keeps its revision; another amount, count, recipient or swap does
    /// not.
    #[test]
    fn the_revision_changes_only_with_what_is_sent() {
        let a = plan();
        assert_eq!(a.revision(), plan().revision());
        let mut b = plan();
        b.wrapped_short = U256::from(7u64);
        assert_eq!(
            a.revision(),
            b.revision(),
            "the Safe's balance is not part of it"
        );
        for change in [
            |p: &mut TopUpPlan| p.calls = 4,
            |p: &mut TopUpPlan| p.amount_per_call = U256::from(2_000u64),
            |p: &mut TopUpPlan| p.operator = Address::repeat_byte(9),
            |p: &mut TopUpPlan| p.chain = "mainnet".into(),
            |p: &mut TopUpPlan| p.swap_from = Some((Address::repeat_byte(3), U256::from(1u64))),
        ] {
            let mut c = plan();
            change(&mut c);
            assert_ne!(a.revision(), c.revision());
        }
    }

    #[test]
    fn a_confirm_finds_the_network_its_revision_was_shown_for() {
        let r = plan().revision();
        assert_eq!(checked_chain(r), None);
        remember(r, "hyperevm");
        assert_eq!(checked_chain(r).as_deref(), Some("hyperevm"));
        for i in 0..20u8 {
            remember(B256::repeat_byte(i), "mainnet");
        }
        assert_eq!(checked_chain(r), None, "only the latest are kept");
    }

    #[test]
    fn the_status_words_are_plain() {
        for s in [
            CHANGED,
            RUNNING,
            UNAVAILABLE,
            NOT_A_NETWORK_TO_ADD,
            STOPPED_SWAP,
            STOPPED_TOP_UP,
            STOPPED_APPROVAL,
        ] {
            assert!(
                crate::onboard::owner_words::jargon(s, &[]).is_empty(),
                "{s}"
            );
            assert!(!s.contains('_') && !s.contains("0x"), "{s}");
        }
    }

    /// A read that finds nothing short still says so,
    /// and a short one never says "nothing was sent" or "try again".
    #[test]
    fn the_gas_check_words_fit_a_read() {
        assert!(enough_message("HyperEVM", true).contains("already added"));
        assert!(enough_message("Ethereum", false).contains("holds enough"));
        let short = crate::gas_route::underfunded_read(
            "base",
            "mainnet",
            U256::from(10u64).pow(U256::from(14u64)) * U256::from(2u64),
        );
        assert!(
            short.contains("Ethereum") && short.contains("more there"),
            "{short}"
        );
        for banned in ["Nothing was sent", "try again", "Relay"] {
            assert!(!short.contains(banned), "{short}");
        }
    }

    #[test]
    fn the_confirm_body_is_strict() {
        let ok: ConfirmBaseGasTopUp = serde_json::from_value(json!({
            "revision": format!("{:?}", B256::repeat_byte(1)),
            "amount_wei": "3000",
        }))
        .unwrap();
        assert_eq!(ok.amount_wei, "3000");
        assert!(
            serde_json::from_value::<ConfirmBaseGasTopUp>(json!({
                "revision": format!("{:?}", B256::repeat_byte(1)),
                "amount_wei": "3000",
                "chain": "hyperevm",
            }))
            .is_err()
        );
    }
}
