//! On-chain pause, in addition to the instant soft pause
//! ([`super::agent_state`]), one Safe module per network:
//!
//! - when a guardian is registered on the module, its key is on this machine
//!   and it can pay for the transaction, the guardian sends `pause()` itself:
//!   no owner signature;
//! - otherwise Orbit prepares the owner's `pause()` through the existing owner
//!   change path (`propose_owner_change`: simulated as the Safe first), and the
//!   owner approves it in their Safe app; it waits under Needs you.
//!
//! Only the owner can lift an on-chain pause, so "resume" only ever prepares
//! the owner's `unpause()`.

use std::path::{Path, PathBuf};

use alloy::{primitives::Address, providers::Provider, sol_types::SolCall};
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::console::{ConsoleAction, ConsoleOutcome, console_dispatch};
use super::{AppState, authed};
use crate::chain::module::IMakinaXModule;
use crate::pipeline::PipelineCtx;

pub const ROUTE: &str = "/api/owner/agent/onchain";

/// What one network's module is doing, for the owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OnchainState {
    /// The module reports paused.
    Paused,
    /// The module reports running.
    Running,
    /// The guardian just sent the pause; the network hasn't confirmed it yet.
    Sent,
    /// A change for the owner's Safe app is prepared and waiting.
    WaitingForYou,
    /// The module could not be read, or the change could not be prepared.
    Unknown,
}

#[derive(Debug, Clone, Serialize)]
pub struct NetworkLine {
    pub safe: String,
    pub network: String,
    pub state: OnchainState,
    /// One plain sentence.
    pub sentence: String,
}

/// How to pause one module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    Already,
    Guardian,
    Owner,
    Unknown,
}

/// Paused already, the guardian can do it, the owner must, or we can't tell.
/// An unreadable module is never paused by guesswork.
pub fn choose(paused: Option<bool>, guardian_can_pause: bool) -> Route {
    match paused {
        Some(true) => Route::Already,
        Some(false) if guardian_can_pause => Route::Guardian,
        Some(false) => Route::Owner,
        None => Route::Unknown,
    }
}

pub fn network_name(chain: &str) -> String {
    match crate::kit_chain::canonicalize(chain).as_str() {
        "mainnet" => "Ethereum".into(),
        "base" => "Base".into(),
        "hyperevm" => "HyperEVM".into(),
        "optimism" => "Optimism".into(),
        "arbitrum" => "Arbitrum".into(),
        other => {
            let mut c = other.chars();
            c.next()
                .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                .unwrap_or_default()
        }
    }
}

/// The owner's sentence for a network's state.
pub fn sentence(network: &str, state: OnchainState, action: Action) -> String {
    match (state, action) {
        (OnchainState::Paused, Action::Pause) => format!("{network}: paused on-chain."),
        (OnchainState::Paused, _) => format!("{network}: paused on-chain. Only you can lift it."),
        (OnchainState::Running, Action::Resume) => format!("{network}: not paused on-chain."),
        (OnchainState::Running, _) => format!("{network}: running."),
        (OnchainState::Sent, _) => {
            format!("{network}: the pause was sent by your protection key. No signature needed.")
        }
        (OnchainState::WaitingForYou, Action::Resume) => format!(
            "{network}: approve lifting the pause in your Safe app. It’s waiting under Needs you."
        ),
        (OnchainState::WaitingForYou, _) => {
            format!("{network}: approve the pause in your Safe app. It’s waiting under Needs you.")
        }
        (OnchainState::Unknown, Action::Read) => {
            format!("{network}: couldn’t be checked just now.")
        }
        (OnchainState::Unknown, _) => {
            format!("{network}: couldn’t be done just now. Nothing was sent; try again.")
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Read,
    Pause,
    Resume,
}

/// A change prepared for the owner's Safe app, waiting under Needs you.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WaitingBatch {
    pub safe: String,
    pub chain: String,
    /// `pause` or `unpause`.
    pub function: String,
    pub safe_tx_hash: String,
    pub tx_builder_json: Value,
    pub safe_app_url: Option<String>,
    pub prepared_unix: i64,
}

fn records_path(state: &Path) -> PathBuf {
    state.join("owner-page").join("onchain-pause.json")
}

pub fn waiting(state: &Path) -> Vec<WaitingBatch> {
    std::fs::read(records_path(state))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save(state: &Path, rows: &[WaitingBatch]) -> std::io::Result<()> {
    let path = records_path(state);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(rows).unwrap_or_default())?;
    std::fs::rename(tmp, path)
}

/// Replace any waiting change for this Safe with `row`.
pub fn remember(state: &Path, row: WaitingBatch) -> std::io::Result<()> {
    let mut rows = waiting(state);
    rows.retain(|r| r.safe != row.safe);
    rows.push(row);
    save(state, &rows)
}

/// Drop a waiting change once the module shows what it asked for.
pub fn settle(state: &Path, safe: &str, paused: bool) -> std::io::Result<()> {
    let mut rows = waiting(state);
    let before = rows.len();
    rows.retain(|r| !(r.safe == safe && (r.function == "pause") == paused));
    if rows.len() != before {
        save(state, &rows)?;
    }
    Ok(())
}

/// The Needs-you item for a waiting change.
pub fn need_item(w: &WaitingBatch) -> super::needs_you::NeedItem {
    let network = network_name(&w.chain);
    let pausing = w.function == "pause";
    super::needs_you::NeedItem {
        title_at: None,
        sign_return: None,
        id: format!("onchain:{}", w.safe),
        kind: "signature",
        title: if pausing {
            format!("Approve the on-chain pause on {network}")
        } else {
            format!("Approve lifting the on-chain pause on {network}")
        },
        detail: Some(
            "Import the file in your Safe app’s Transaction Builder and approve it there.".into(),
        ),
        network: Some(crate::kit_chain::canonicalize(&w.chain)),
        since: w.prepared_unix,
        review: None,
        proposal_id: None,
        reset_safe: None,
        open: None,
        open_safe: None,
        batch: Some(json!({
            "file_name": format!("{}-{}.json", w.safe, w.function),
            "tx_builder_json": w.tx_builder_json,
            "safe_app_url": w.safe_app_url,
        })),
        technical: json!({"safe": w.safe, "function": format!("{}()", w.function), "safe_tx_hash": w.safe_tx_hash}),
    }
}

/// One module per network: Safes sharing a chain and module are one target.
pub(super) fn targets(ctx: &PipelineCtx) -> Vec<(String, crate::settings::MachineConfig)> {
    let mut seen = std::collections::BTreeSet::new();
    ctx.settings
        .machines
        .iter()
        .filter(|(_, c)| !c.safe.is_zero() && !c.module.is_zero())
        .filter(|(_, c)| seen.insert((crate::kit_chain::canonicalize(&c.chain), c.module)))
        .map(|(n, c)| (n.clone(), c.clone()))
        .collect()
}

pub(super) async fn paused(
    ctx: &PipelineCtx,
    cfg: &crate::settings::MachineConfig,
) -> Option<bool> {
    let provider = ctx.providers.get(&cfg.chain).ok()?;
    IMakinaXModule::new(cfg.module, &provider)
        .paused()
        .call()
        .await
        .ok()
}

/// The guardian can pause this module now: registered, its key here, gas for
/// one pause at twice the current price, and nothing of its own in flight.
async fn guardian_ready(
    ctx: &PipelineCtx,
    cfg: &crate::settings::MachineConfig,
) -> Option<(alloy::network::EthereumWallet, Address, u128)> {
    let provider = ctx.providers.get(&cfg.chain).ok()?;
    let address = crate::settings::guardian_address_for(cfg, &ctx.settings.state_dir())?.address;
    if address.is_zero()
        || !IMakinaXModule::new(cfg.module, &provider)
            .isGuardian(address)
            .call()
            .await
            .ok()?
    {
        return None;
    }
    let wallet = crate::writes::gas_return::guardian_wallet(ctx, address)
        .await
        .ok()?;
    let price = provider.get_gas_price().await.ok()?.checked_mul(2)?;
    let balance = provider.get_balance(address).await.ok()?;
    let need = alloy::primitives::U256::from(crate::setup::PAUSE_GAS_UNITS)
        * alloy::primitives::U256::from(price);
    let pending = provider
        .get_transaction_count(address)
        .pending()
        .await
        .ok()?;
    let mined = provider.get_transaction_count(address).await.ok()?;
    (balance >= need && pending == mined).then_some((wallet, address, price))
}

async fn guardian_pause(
    ctx: &PipelineCtx,
    name: &str,
    cfg: &crate::settings::MachineConfig,
    wallet: alloy::network::EthereumWallet,
    from: Address,
    gas_price: u128,
) -> Result<(), String> {
    use crate::writes::operator_native as native;
    let provider = ctx
        .providers
        .get(&cfg.chain)
        .map_err(|_| "network unavailable")?;
    let chain_id = crate::chain::chain_id_for(&cfg.chain).ok_or("network unknown")?;
    let endpoint = ctx
        .settings
        .rpc_urls
        .get(&cfg.chain)
        .and_then(|e| e.primary())
        .ok_or("network unavailable")?;
    let nonce = provider
        .get_transaction_count(from)
        .pending()
        .await
        .map_err(|_| "nonce unavailable")?;
    let tx = native::NativeTx {
        chain: cfg.chain.clone(),
        chain_id,
        from,
        to: cfg.module,
        value: alloy::primitives::U256::ZERO,
        data: IMakinaXModule::pauseCall {}.abi_encode().into(),
        gas_limit: crate::setup::PAUSE_GAS_UNITS as u64,
        gas_price,
    };
    let attempt = native::sign(wallet, endpoint, &tx, nonce).await?;
    // Like every gas send, the guardian's own
    // pause leaves an audit record before it goes out and after.
    native::audit_send_requested(ctx, "pause_module", name, attempt.tx_hash, attempt.tx_hash);
    let outcome = native::broadcast(provider, &attempt).await;
    native::audit_send_outcome(
        ctx,
        "pause_module",
        name,
        attempt.tx_hash,
        attempt.tx_hash,
        outcome,
    );
    let status = if outcome == "submitted" {
        crate::reliability::status::PENDING
    } else {
        crate::reliability::status::SEND_UNCONFIRMED
    };
    let _ = native::ledger(
        ctx,
        attempt.tx_hash,
        name,
        "guardian_pause",
        &tx,
        &attempt,
        status,
        json!({"by": "owner"}),
    );
    if outcome == "submitted" {
        Ok(())
    } else {
        Err("the network didn't confirm it received the pause".into())
    }
}

async fn prepare_owner(
    ctx: &PipelineCtx,
    service: &crate::tools::Service,
    name: &str,
    cfg: &crate::settings::MachineConfig,
    function: &str,
) -> Result<(), String> {
    let note = if function == "pause" {
        "Pause on-chain, asked for on the owner page"
    } else {
        "Lift the on-chain pause, asked for on the owner page"
    };
    let ConsoleOutcome::Ok(body) = console_dispatch(
        service,
        ConsoleAction::ProposeOwnerChange,
        json!({"safe": name, "function": function, "args": [], "note": note}),
    )
    .await
    else {
        return Err("the change couldn't be prepared".into());
    };
    let hash = body["reviewed_batch"]["safe_tx_hash"]
        .as_str()
        .ok_or("the change couldn't be prepared")?;
    remember(
        &ctx.settings.state_dir(),
        WaitingBatch {
            safe: name.to_string(),
            chain: cfg.chain.clone(),
            function: function.to_string(),
            safe_tx_hash: hash.to_string(),
            tx_builder_json: body["tx_builder_json"].clone(),
            safe_app_url: crate::kit_chain::safe_queue_url(&cfg.chain, cfg.safe),
            prepared_unix: chrono::Utc::now().timestamp(),
        },
    )
    .map_err(|_| "the change couldn't be saved".to_string())
}

/// What one network needs after its first step.
enum Step {
    Done(OnchainState),
    /// The owner's own change (`pause` or `unpause`) has to be prepared.
    Prepare(&'static str),
}

/// Read one network and, for a pause, send it if the guardian can. Prepares nothing.
async fn first_step(
    ctx: &PipelineCtx,
    name: &str,
    cfg: &crate::settings::MachineConfig,
    action: Action,
) -> Step {
    let state = ctx.settings.state_dir();
    let now_paused = paused(ctx, cfg).await;
    if let Some(p) = now_paused {
        let _ = settle(&state, name, p);
    }
    match action {
        Action::Read => {
            let waiting_here = waiting(&state).iter().any(|w| w.safe == name);
            Step::Done(match now_paused {
                _ if waiting_here => OnchainState::WaitingForYou,
                Some(true) => OnchainState::Paused,
                Some(false) => OnchainState::Running,
                None => OnchainState::Unknown,
            })
        }
        Action::Pause => match choose(now_paused, false) {
            Route::Already => Step::Done(OnchainState::Paused),
            Route::Unknown => Step::Done(OnchainState::Unknown),
            _ => match guardian_ready(ctx, cfg).await {
                Some((wallet, from, price)) => {
                    match guardian_pause(ctx, name, cfg, wallet, from, price).await {
                        Ok(()) => Step::Done(OnchainState::Sent),
                        Err(e) => {
                            tracing::warn!(safe = %name, error = %e, "guardian pause not sent");
                            Step::Done(OnchainState::Unknown)
                        }
                    }
                }
                None => Step::Prepare("pause"),
            },
        },
        Action::Resume => match now_paused {
            Some(false) => Step::Done(OnchainState::Running),
            None => Step::Done(OnchainState::Unknown),
            Some(true) => Step::Prepare("unpause"),
        },
    }
}

/// Read, pause or prepare a resume on every network.
///
/// The networks' first steps run side by side, and every pause the guardian can send goes out
/// before any owner change is prepared: preparing one simulates it, which can take minutes, and no
/// network may hold up the pause of another. There is no limit of its own here: every request has
/// one, and a network whose first connection is silent may still be paused through the next.
/// Modules on the same network take turns, because they can share one guardian key and its nonce.
pub async fn run(
    ctx: &PipelineCtx,
    service: Option<&crate::tools::Service>,
    action: Action,
) -> Vec<NetworkLine> {
    let targets = targets(ctx);
    let mut by_network = std::collections::BTreeMap::<String, Vec<usize>>::new();
    for (i, (_, cfg)) in targets.iter().enumerate() {
        let network = crate::kit_chain::canonicalize(&cfg.chain);
        by_network.entry(network).or_default().push(i);
    }
    let targets = &targets;
    let mut steps: Vec<(usize, Step)> =
        futures::future::join_all(by_network.into_values().map(|members| async move {
            let mut done = Vec::new();
            for i in members {
                let (name, cfg) = &targets[i];
                done.push((i, first_step(ctx, name, cfg, action).await));
            }
            done
        }))
        .await
        .into_iter()
        .flatten()
        .collect();
    steps.sort_by_key(|(i, _)| *i);
    let mut out = Vec::new();
    for (i, step) in steps {
        let (name, cfg) = &targets[i];
        let network = network_name(&cfg.chain);
        let result = match (step, service) {
            (Step::Done(state), _) => state,
            (Step::Prepare(function), Some(s)) => {
                match prepare_owner(ctx, s, name, cfg, function).await {
                    Ok(()) => OnchainState::WaitingForYou,
                    Err(_) => OnchainState::Unknown,
                }
            }
            (Step::Prepare(_), None) => OnchainState::Unknown,
        };
        out.push(NetworkLine {
            sentence: sentence(&network, result, action),
            safe: name.clone(),
            network: crate::kit_chain::canonicalize(&cfg.chain),
            state: result,
        });
    }
    out
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Body {
    pub action: Action,
}

pub(super) async fn onchain_get(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> axum::response::Response {
    if !authed(&state, &headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let ctx = state.ctx();
    Json(json!({ "networks": run(&ctx, state.service.as_ref(), Action::Read).await }))
        .into_response()
}

pub(super) async fn onchain_post(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<Body>, axum::extract::rejection::JsonRejection>,
) -> axum::response::Response {
    if !authed(&state, &headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    // Owner token AND same origin, like every owner write.
    if !super::owner_origin_matches(&headers) {
        return super::wrong_origin();
    }
    let Ok(Json(Body { action })) = body else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "Nothing changed. The request was not understood."})),
        )
            .into_response();
    };
    let ctx = state.ctx();
    let lines = run(&ctx, state.service.as_ref(), action).await;
    if action != Action::Read {
        ctx.audit.record(
            "owner_endpoint",
            "all",
            "n/a",
            crate::safety::audit_log::AuditOutcome::PolicyEvaluated,
            &json!({"onchain": action == Action::Pause, "by": "owner", "networks": lines.iter().map(|l| json!({"safe": l.safe, "state": l.state})).collect::<Vec<_>>()}).to_string(),
            None,
            None,
            None,
            None,
        );
    }
    Json(json!({ "networks": lines })).into_response()
}

#[cfg(test)]
#[path = "onchain_pause_tests.rs"]
mod tests;
