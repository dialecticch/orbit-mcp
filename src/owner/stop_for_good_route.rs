//! The owner page's "Stop for good": one Safe step that removes Orbit's keys from a wallet on
//! one network (and, on HyperEVM, Orbit's Hyperliquid key), built by [`super::stop_for_good`].
//!
//! Every read fails closed: a read that fails never becomes "no keys" or "no orders".
//! - `GET` shows, per network, what the step would remove and what it leaves.
//! - `POST {action: "prepare"}` reads everything again, builds the step, checks it on a fork
//!   of the network and re-checks it against fresh reads before it waits under Needs you.
//! - `POST {action: "check"}` reads back the module and Hyperliquid after the owner approved.
//!   "Removed" is only said once the read-back shows it.

use std::path::{Path, PathBuf};
use std::time::Duration;

use alloy::primitives::Address;
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::stop_for_good::{
    self as sfg, AfterStep, HyperliquidRead, HyperliquidSide, Inputs, Key, NoStep, OnChainRoles,
    Plan, Role,
};
use super::{AppState, authed};
use crate::chain::module::IMakinaXModule;
use crate::owner::hyperliquid_signer::{self as hl, Signer};
use crate::pipeline::PipelineCtx;
use crate::settings::MachineConfig;

pub const ROUTE: &str = "/api/owner/stop-for-good";

/// One bound on each network read, so the page never hangs on a slow endpoint.
const READ_TIMEOUT: Duration = Duration::from_secs(25);

alloy::sol! {
    #[sol(rpc)]
    interface StopSafe {
        function nonce() external view returns (uint256);
    }
}

// ---------------------------------------------------------------- records

/// A prepared step, waiting for the owner's Safe app and then for the read-back.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WaitingStop {
    pub safe: String,
    pub chain: String,
    pub safe_tx_hash: String,
    pub tx_builder_json: Value,
    pub safe_app_url: Option<String>,
    pub prepared_unix: i64,
    pub removed: Vec<Key>,
    pub still_able: Vec<Key>,
    pub hyperliquid_names: Vec<String>,
}

fn records_path(state: &Path) -> PathBuf {
    state.join("owner-page").join("stop-for-good.json")
}

pub fn waiting(state: &Path) -> Vec<WaitingStop> {
    read_rows(state).unwrap_or_default()
}

/// Serialises every read-change-write of the saved steps in this process.
static RECORDS_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The saved steps; a missing file is empty, an unreadable or damaged one is an error,
/// so a later write never replaces rows it could not read.
fn read_rows(state: &Path) -> std::io::Result<Vec<WaitingStop>> {
    match std::fs::read(records_path(state)) {
        Ok(b) => serde_json::from_slice(&b)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

fn save(state: &Path, rows: &[WaitingStop]) -> std::io::Result<()> {
    let path = records_path(state);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    std::fs::write(&tmp, serde_json::to_vec_pretty(rows).unwrap_or_default())?;
    std::fs::rename(tmp, path)
}

/// Replace any waiting step for this Safe with `row`.
pub fn remember(state: &Path, row: WaitingStop) -> std::io::Result<()> {
    let _guard = RECORDS_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let mut rows = read_rows(state)?;
    rows.retain(|r| r.safe != row.safe);
    rows.push(row);
    save(state, &rows)
}

fn forget(state: &Path, safe: &str) -> std::io::Result<()> {
    let _guard = RECORDS_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let mut rows = read_rows(state)?;
    let before = rows.len();
    rows.retain(|r| r.safe != safe);
    if rows.len() != before {
        save(state, &rows)?;
    }
    Ok(())
}

/// The Needs-you item for a waiting step.
pub fn need_item(w: &WaitingStop) -> super::needs_you::NeedItem {
    let network = super::onchain_pause::network_name(&w.chain);
    super::needs_you::NeedItem {
        title_at: None,
        sign_return: None,
        id: format!("stop-for-good:{}", w.safe),
        kind: "signature",
        title: format!("Approve stopping Orbit for good on {network}"),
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
            "file_name": format!("{}-stop-for-good.json", w.safe),
            "tx_builder_json": w.tx_builder_json,
            "safe_app_url": w.safe_app_url,
        })),
        technical: json!({"safe": w.safe, "safe_tx_hash": w.safe_tx_hash, "removes": w.removed}),
    }
}

// ---------------------------------------------------------------- sentences

fn heading(network: &str) -> String {
    format!("Stop your agent for good on {network}")
}

fn body(network: &str) -> String {
    format!(
        "This removes Orbit's keys from your wallet on {network}, including the protection key \
         that pauses it. After that, Orbit can't act there, and it can't pause or lift a pause: \
         nothing watches this wallet for you any more. Orbit also can't take money out of your \
         packages for you; you would do that in your Safe app. Your money stays in your wallet, \
         and your approval keys don't change. Only you can turn Orbit back on: set it up again \
         for this wallet, and approve it in your Safe app."
    )
}

const LINE: &str = "You approve this once in the Safe app.";
const BUTTON: &str = "Prepare in the Safe app";

fn done(network: &str) -> String {
    format!(
        "Orbit's keys are removed on {network}. Orbit can no longer act in your wallet there. \
         Only you can turn it back on: set it up again for this wallet, and approve it in your \
         Safe app."
    )
}

/// One plain line above the list of installed packages; offered, never blocking.
fn close_first(packages: &[String]) -> Option<String> {
    let package = match packages {
        [] => return None,
        [one] => one.clone(),
        [rest @ .., last] => format!("{} or {last}", rest.join(", ")),
    };
    Some(format!(
        "If {package} still holds money, close it first. After this step Orbit can't move money \
         out of it; you'd do it in the Safe app."
    ))
}

fn role_words(role: Role) -> &'static str {
    match role {
        Role::Operator => "still able to act",
        Role::Guardian => "can pause",
    }
}

/// "0x8335…2913", the form the rest of the page uses for an address in a
/// sentence; the full address stays in `still_able` for the key list itself.
fn short_address(a: Address) -> String {
    let full = a.to_checksum(None);
    format!("{}…{}", &full[..6], &full[full.len() - 4..])
}

fn key_list(keys: &[Key], hyperliquid: &[Signer]) -> String {
    keys.iter()
        .map(|k| format!("{} ({})", short_address(k.address), role_words(k.role)))
        .chain(
            hyperliquid
                .iter()
                .map(|s| format!("{} ({}, on Hyperliquid)", short_address(s.address), s.name)),
        )
        .collect::<Vec<_>>()
        .join(", ")
}

fn other_keys(network: &str, keys: &[Key], hyperliquid: &[Signer]) -> Option<String> {
    (!keys.is_empty() || !hyperliquid.is_empty()).then(|| {
        format!(
            "These keys can also act in your wallet on {network}, and this step leaves them as \
             they are: {}. Tick the box to remove them too.",
            key_list(keys, hyperliquid)
        )
    })
}

fn raw_action() -> String {
    format!(
        "In the Safe app, the Hyperliquid part shows as a raw action to {}: \"Remove Orbit's \
         Hyperliquid key\".",
        hl::CORE_WRITER
    )
}

const HL_PENDING: &str = "Removing Orbit's key on Hyperliquid. This can take a moment. Press \
                          Check again to see if it's done.";
const HL_STILL_LISTED: &str = "Hyperliquid still lists Orbit's key, so it isn't removed there \
                               yet. Orbit can still trade your Hyperliquid account until it is.";
const HL_ORDERS_UNREAD: &str = "Orbit couldn't read Hyperliquid's open orders just now, so it \
                                can't list the orders it placed. Check again in a moment.";
const MODULE_PENDING: &str = "Waiting for your approval in the Safe app.";
const MODULE_UNCHECKED: &str = "Orbit couldn't check your wallet just now. Check again in a \
                                moment.";
const NOT_UNDERSTOOD: &str = "Nothing changed. Try again in a moment.";

fn hl_done(orders: &[u64]) -> String {
    let start = "Orbit's key is removed on Hyperliquid. Your positions there stay open, and you \
                 manage them on Hyperliquid yourself from now on.";
    if orders.is_empty() {
        // N2: never say the book is empty; only that Orbit finds none of its own.
        format!("{start} Orbit can't find any order it placed there still open.")
    } else {
        let list = orders
            .iter()
            .map(|o| format!("order {o}"))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "{start} Orders Orbit placed and can find there stay until they fill or you cancel \
             them: {list}."
        )
    }
}

fn keys_left(network: &str, keys: &[Key]) -> Option<String> {
    (!keys.is_empty()).then(|| {
        format!(
            "Still able to act in your wallet on {network}: {}.",
            key_list(keys, &[])
        )
    })
}

fn no_step_view(network: &str, no: &NoStep) -> Value {
    match no {
        NoStep::NothingToRemove {
            still_able,
            hyperliquid_still_able,
        } => json!({
            "state": "nothing_to_remove",
            "sentence": format!("Orbit has no keys in your wallet on {network}."),
            "other_keys": other_keys(network, still_able, hyperliquid_still_able),
            "still_able": still_able,
            "hyperliquid_still_able": hyperliquid_still_able,
        }),
        NoStep::HyperliquidUnreadable => json!({
            "state": "unreadable",
            "sentence": "Orbit couldn't read Hyperliquid just now. Nothing was prepared. Try again in a moment.",
        }),
        NoStep::HyperliquidNameUnremovable { names, removed } => json!({
            "state": "hyperliquid_name_unremovable",
            "sentence": "Hyperliquid lists a key for Orbit that this step can't remove. Remove it on Hyperliquid first; nothing was prepared.",
            "names": names,
            "removed": removed,
        }),
    }
}

fn plan_view(network: &str, plan: &Plan) -> Value {
    json!({
        "state": "ready",
        "heading": heading(network),
        "body": body(network),
        "line": LINE,
        "button": BUTTON,
        "close_first": close_first(&plan.close_first),
        "packages": plan.close_first,
        "other_keys": other_keys(network, &plan.still_able, &plan.hyperliquid_still_able),
        "still_able": plan.still_able,
        "hyperliquid_still_able": plan.hyperliquid_still_able,
        "raw_action": (!plan.hyperliquid_names.is_empty()).then(raw_action),
        "core_writer": (!plan.hyperliquid_names.is_empty()).then(|| hl::CORE_WRITER.to_string()),
        "removes": plan.removed,
        "hyperliquid_names": plan.hyperliquid_names,
    })
}

/// What Orbit could read of Hyperliquid's open orders after its key is gone.
#[derive(Debug, Clone, PartialEq)]
pub enum OrdersRead {
    /// Not read: the key isn't gone yet, or this network has no Hyperliquid part.
    NotRead,
    /// Orbit's own record of placed orders, or the order book, could not be read.
    Unreadable,
    /// The orders Orbit placed that are still on the book.
    Resting(Vec<u64>),
}

/// The check screen, and whether the waiting row can go. `roles: None` means the module
/// couldn't be read back: never "removed" (condition 1). `OrdersRead::Unreadable` never says
/// "done" on Hyperliquid (condition 2).
pub fn check_view(
    network: &str,
    row: &WaitingStop,
    roles: Option<&OnChainRoles>,
    hyperliquid: &HyperliquidSide,
    orders: &OrdersRead,
) -> (Value, bool) {
    let after = after(row, roles, hyperliquid);
    let module_done = roles.is_some() && after.module_keys_gone;
    let module = if roles.is_none() {
        json!({"state": "unchecked", "sentence": MODULE_UNCHECKED})
    } else if after.module_keys_gone {
        json!({"state": "done", "sentence": done(network), "keys_left": keys_left(network, &row.still_able)})
    } else {
        json!({"state": "waiting", "sentence": MODULE_PENDING})
    };
    let (hyperliquid_view, hl_done_now) = if row.hyperliquid_names.is_empty() {
        (Value::Null, true)
    } else if after.hyperliquid_unchecked {
        (
            json!({"state": "pending", "sentence": HL_PENDING, "buttons": ["Check again"]}),
            false,
        )
    } else if !after.hyperliquid_still_listed.is_empty() {
        let sentence = if module_done {
            HL_STILL_LISTED
        } else {
            HL_PENDING
        };
        (
            json!({
                "state": if module_done { "still_listed" } else { "pending" },
                "sentence": sentence,
                "buttons": if module_done { json!(["Check again", "Prepare it again"]) } else { json!(["Check again"]) },
                "names": after.hyperliquid_still_listed,
            }),
            false,
        )
    } else {
        match orders {
            OrdersRead::Resting(list) => (
                json!({"state": "done", "sentence": hl_done(list), "orders": list}),
                true,
            ),
            OrdersRead::Unreadable | OrdersRead::NotRead => (
                json!({"state": "orders_unreadable", "sentence": HL_ORDERS_UNREAD, "buttons": ["Check again"]}),
                false,
            ),
        }
    };
    let finished = module_done && hl_done_now;
    (
        json!({
            "state": if finished { "done" } else { "checking" },
            "module": module,
            "hyperliquid": hyperliquid_view,
        }),
        finished,
    )
}

/// The read-back for a waiting row; Hyperliquid is clear only when its read shows it.
pub fn after(
    row: &WaitingStop,
    roles: Option<&OnChainRoles>,
    hyperliquid: &HyperliquidSide,
) -> AfterStep {
    let plan = Plan {
        calls: Vec::new(),
        removed: row.removed.clone(),
        still_able: Vec::new(),
        hyperliquid_names: row.hyperliquid_names.clone(),
        hyperliquid_still_able: Vec::new(),
        close_first: Vec::new(),
    };
    // An unread module is never passed as empty roles: every removed key counts as still there.
    let unread;
    let roles = match roles {
        Some(r) => r,
        None => {
            let mut r = OnChainRoles::default();
            for k in &row.removed {
                match k.role {
                    Role::Operator => r.operators.insert(k.address),
                    Role::Guardian => r.guardians.insert(k.address),
                };
            }
            unread = r;
            &unread
        }
    };
    sfg::after_step(&plan, roles, hyperliquid)
}

// ---------------------------------------------------------------- reads

fn is_hyperevm(chain: &str) -> bool {
    crate::kit_chain::canonicalize(chain) == "hyperevm"
}

fn own_operator(ctx: &PipelineCtx, cfg: &MachineConfig) -> Option<Address> {
    cfg.read_operator(ctx.operator)
}

fn own_guardian(ctx: &PipelineCtx, cfg: &MachineConfig) -> Option<Address> {
    let state = ctx.settings.state_dir();
    matches!(
        crate::settings::guardian_kept(cfg, &state),
        Some(crate::settings::GuardianKept::ThisComputer)
    )
    .then(|| crate::settings::guardian_address_for(cfg, &state).map(|g| g.address))
    .flatten()
}

/// At most this many chunks of the newest blocks are scanned per read: the blocks the chain
/// indexer has not reached yet. Never a scan from the module's deploy block (paid RPC budget).
const MAX_TAIL_CHUNKS: u64 = 20;
/// At most this many blocks are fetched again to recover the address of a guardian event
/// that an older Orbit saved without it.
const MAX_LEGACY_BLOCKS: usize = 8;

fn role_topics() -> [alloy::primitives::B256; 4] {
    use IMakinaXModule as M;
    use alloy::sol_types::SolEvent;
    [
        M::OperatorAdded::SIGNATURE_HASH,
        M::OperatorRemoved::SIGNATURE_HASH,
        M::GuardianAdded::SIGNATURE_HASH,
        M::GuardianRemoved::SIGNATURE_HASH,
    ]
}

/// The address a role event names: its one indexed topic.
fn named_address(log: &alloy::rpc::types::Log) -> Option<Address> {
    let topics = log.topics();
    (topics.len() == 2 && role_topics().contains(&topics[0])).then(|| Address::from_word(topics[1]))
}

/// Every address the module's role events ever named, from the chain indexer's saved history
/// plus a short capped scan of the blocks it has not reached yet. Fails when the history is
/// missing or too far behind, never falling back to a scan from the deploy block.
async fn role_candidates(
    history: &std::sync::Mutex<crate::indexer::IndexerStore>,
    provider: &alloy::providers::DynProvider,
    name: &str,
    module: Address,
    chunk: u64,
) -> Result<std::collections::BTreeSet<Address>, String> {
    use alloy::providers::Provider;
    use alloy::rpc::types::Filter;
    use alloy::sol_types::SolEvent;
    let legacy_topics: Vec<String> = [
        IMakinaXModule::GuardianAdded::SIGNATURE_HASH,
        IMakinaXModule::GuardianRemoved::SIGNATURE_HASH,
    ]
    .iter()
    .map(|t| format!("{t:?}"))
    .collect();
    // Never hold the store across an await.
    let (checkpoint, rows, switch) = {
        let store = history
            .lock()
            .map_err(|_| "history unavailable".to_string())?;
        let cp = store
            .checkpoint(name)
            .map_err(|e| format!("history checkpoint: {e}"))?;
        let rows = store
            .role_events(name, &legacy_topics)
            .map_err(|e| format!("history: {e}"))?;
        // PR 164 R1: after a module switch, a sync still running on the old config can write a
        // checkpoint past the switch, so the stored history may miss roles granted on the new
        // module before it. Its window is read again below, directly from the chain.
        let switch = crate::indexer::event_sync::module_switch(&store, name)
            .map_err(|_| "history needs a rebuild".to_string())?
            .filter(|(m, _)| *m == module)
            .map(|(_, at)| {
                // The earlier of what is known: the machine's cache may still be the old
                // module's (a stale sync), which only widens the window.
                let from = [
                    crate::indexer::event_sync::agreed_deploy_block(&store, name, module),
                    crate::indexer::event_sync::cached_deploy_block(&store, name),
                ]
                .into_iter()
                .flatten()
                .min();
                (from, at)
            });
        (cp, rows, switch)
    };
    let checkpoint = checkpoint.ok_or("history not synced yet")?;
    let mut found = std::collections::BTreeSet::new();
    let mut legacy_blocks = std::collections::BTreeSet::new();
    for row in &rows {
        let payload: Value = serde_json::from_str(&row.payload_json).unwrap_or(Value::Null);
        let field = if row.kind.starts_with("Operator") {
            "operator"
        } else {
            "guardian"
        };
        match payload[field]
            .as_str()
            .and_then(|a| a.parse::<Address>().ok())
        {
            Some(a) => {
                found.insert(a);
            }
            None => {
                legacy_blocks.insert(row.block);
            }
        }
    }
    if legacy_blocks.len() > MAX_LEGACY_BLOCKS {
        return Err("history needs a rebuild".into());
    }
    let topics = role_topics();
    for block in legacy_blocks {
        let filter = Filter::new()
            .address(module)
            .event_signature(topics.to_vec())
            .from_block(block)
            .to_block(block);
        let logs = provider
            .get_logs(&filter)
            .await
            .map_err(|e| format!("role events: {e}"))?;
        found.extend(logs.iter().filter_map(named_address));
    }
    let head = provider
        .get_block_number()
        .await
        .map_err(|e| format!("head: {e}"))?;
    let chunk = chunk.max(1);
    // The switch window: from where the new module was created to the block at the switch (or the
    // head, when that wasn't known), read from the chain whatever the checkpoint says. Without
    // its start, or longer than the tail cap, it is refused: never a short list.
    if let Some((from, at)) = switch {
        let from = from.ok_or("history needs a rebuild")?;
        // Up to the checkpoint too: a sync still on the old config can have written one past the
        // switch, and roles set on the new module in between are in no stored row and no tail.
        let to = at.unwrap_or(head).max(checkpoint).min(head);
        if to >= from {
            if (to - from) / chunk >= MAX_TAIL_CHUNKS {
                return Err("history needs a rebuild".into());
            }
            let mut at = from;
            while at <= to {
                let end = at.saturating_add(chunk - 1).min(to);
                let filter = Filter::new()
                    .address(module)
                    .event_signature(topics.to_vec())
                    .from_block(at)
                    .to_block(end);
                let logs = provider
                    .get_logs(&filter)
                    .await
                    .map_err(|e| format!("role events: {e}"))?;
                found.extend(logs.iter().filter_map(named_address));
                at = end.saturating_add(1);
            }
        }
    }
    let from = checkpoint.saturating_add(1);
    if head >= from {
        if (head - from) / chunk >= MAX_TAIL_CHUNKS {
            return Err("history too far behind".into());
        }
        let mut at = from;
        while at <= head {
            let to = at.saturating_add(chunk - 1).min(head);
            let filter = Filter::new()
                .address(module)
                .event_signature(topics.to_vec())
                .from_block(at)
                .to_block(to);
            let logs = provider
                .get_logs(&filter)
                .await
                .map_err(|e| format!("role events: {e}"))?;
            found.extend(logs.iter().filter_map(named_address));
            at = to.saturating_add(1);
        }
    }
    Ok(found)
}

/// The module's operators and guardians: every address its events ever named, plus this
/// computer's own, each confirmed by the module now. Any failed read is an error.
async fn read_roles(
    ctx: &PipelineCtx,
    name: &str,
    cfg: &MachineConfig,
) -> Result<OnChainRoles, String> {
    let read = async {
        let provider = ctx
            .providers
            .get(&cfg.chain)
            .map_err(|_| "network unavailable".to_string())?;
        let candidates: std::collections::BTreeSet<Address> = role_candidates(
            &ctx.indexer,
            provider,
            name,
            cfg.module,
            ctx.settings.mcp.event_chunk_size,
        )
        .await?
        .into_iter()
        .chain(own_operator(ctx, cfg))
        .chain(own_guardian(ctx, cfg))
        .filter(|a| !a.is_zero())
        .collect();
        let module = IMakinaXModule::new(cfg.module, provider);
        let mut roles = OnChainRoles::default();
        for a in candidates {
            if module
                .isOperator(a)
                .call()
                .await
                .map_err(|e| format!("isOperator: {e}"))?
            {
                roles.operators.insert(a);
            }
            if module
                .isGuardian(a)
                .call()
                .await
                .map_err(|e| format!("isGuardian: {e}"))?
            {
                roles.guardians.insert(a);
            }
        }
        Ok(roles)
    };
    tokio::time::timeout(READ_TIMEOUT, read)
        .await
        .map_err(|_| "module read timed out".to_string())?
}

/// Hyperliquid's signers for the Safe, and which one is this computer's.
async fn hyperliquid_side(ctx: &PipelineCtx, cfg: &MachineConfig) -> HyperliquidSide {
    if !is_hyperevm(&cfg.chain) {
        return HyperliquidSide::NotHyperEvm;
    }
    let Ok(Ok((agents, _))) = tokio::time::timeout(
        READ_TIMEOUT,
        crate::reads::hypercore::extra_agents(cfg.safe),
    )
    .await
    else {
        return HyperliquidSide::Unreadable;
    };
    let keys = crate::hl_key::keys(&ctx.settings.state_dir(), cfg.safe);
    // No key and no operator here: this computer has no signer of its own on Hyperliquid.
    // The zero address never matches a listed signer, so nothing is called Orbit's.
    let own_agent = crate::hl_key::identity(&keys, own_operator(ctx, cfg), Some(&agents))
        .map(|i| i.address)
        .unwrap_or(Address::ZERO);
    HyperliquidSide::Read(HyperliquidRead {
        listed: agents
            .into_iter()
            .map(|a| Signer {
                address: a.address,
                name: a.name,
            })
            .collect(),
        own_agent,
    })
}

/// Every installed package by name. A list that can't be read is an error, never empty.
fn installed_packages(ctx: &PipelineCtx, name: &str) -> Result<Vec<String>, String> {
    crate::packages::registry::PackageRegistry::new(ctx.settings.registry_dir())
        .list(name)
        .map(|p| {
            p.into_iter()
                .map(|p| p.manifest.metadata.name.clone())
                .collect()
        })
        .map_err(|e| format!("packages: {e}"))
}

async fn inputs(
    ctx: &PipelineCtx,
    name: &str,
    cfg: &MachineConfig,
    include_others: bool,
) -> Result<Inputs, String> {
    let roles = read_roles(ctx, name, cfg).await?;
    let hyperliquid = hyperliquid_side(ctx, cfg).await;
    Ok(Inputs {
        safe: cfg.safe,
        module: cfg.module,
        own_operator: own_operator(ctx, cfg),
        own_guardian: own_guardian(ctx, cfg),
        roles,
        include_others,
        hyperliquid,
        packages_with_money: installed_packages(ctx, name)?,
    })
}

/// The orders Orbit placed that are still resting. Either read failing is `Unreadable`.
fn orders_read(
    placed: Result<&std::collections::BTreeMap<u32, std::collections::BTreeMap<u64, u64>>, &str>,
    resting: Result<&[u64], &str>,
) -> OrdersRead {
    match (placed, resting) {
        (Ok(placed), Ok(ids)) => OrdersRead::Resting(sfg::orbit_orders_resting(placed, ids)),
        _ => OrdersRead::Unreadable,
    }
}

async fn resting(ctx: &PipelineCtx, cfg: &MachineConfig) -> OrdersRead {
    let path = crate::hl_monitor::protective_registry(&ctx.settings.state_dir(), cfg.safe);
    // N3: Orbit's record that can't be read is an error, never "no orders".
    let placed = match crate::tools::protective_registry_read(&path) {
        Ok(p) => p,
        Err(e) => return orders_read(Err(e), Ok(&[])),
    };
    let ids = match tokio::time::timeout(
        READ_TIMEOUT,
        crate::tools::resting_order_ids(cfg.safe, placed.keys().copied().collect::<Vec<_>>()),
    )
    .await
    {
        Ok(r) => r,
        Err(_) => Err("open orders read timed out"),
    };
    orders_read(Ok(&placed), ids.as_deref().map_err(|e| *e))
}

// ---------------------------------------------------------------- actions

/// One module per network, as the on-chain pause counts them.
fn targets(ctx: &PipelineCtx) -> Vec<(String, MachineConfig)> {
    let mut seen = std::collections::BTreeSet::new();
    ctx.settings
        .machines
        .iter()
        .filter(|(_, c)| !c.safe.is_zero() && !c.module.is_zero())
        .filter(|(_, c)| seen.insert((crate::kit_chain::canonicalize(&c.chain), c.module)))
        .map(|(n, c)| (n.clone(), c.clone()))
        .collect()
}

fn base(name: &str, cfg: &MachineConfig) -> Value {
    json!({
        "safe": name,
        "network": crate::kit_chain::canonicalize(&cfg.chain),
        "network_name": super::onchain_pause::network_name(&cfg.chain),
    })
}

fn merge(mut a: Value, b: Value) -> Value {
    if let (Some(a), Value::Object(b)) = (a.as_object_mut(), b) {
        a.extend(b);
    }
    a
}

fn error_view(sentence: &str) -> Value {
    json!({"state": "error", "sentence": sentence})
}

async fn read_one(ctx: &PipelineCtx, name: &str, cfg: &MachineConfig) -> Value {
    let network = super::onchain_pause::network_name(&cfg.chain);
    if let Some(row) = waiting(&ctx.settings.state_dir())
        .into_iter()
        .find(|r| r.safe == name)
    {
        return merge(
            base(name, cfg),
            json!({"state": "waiting", "safe_tx_hash": row.safe_tx_hash, "sentence": MODULE_PENDING}),
        );
    }
    let view = match inputs(ctx, name, cfg, false).await {
        Err(e) => {
            tracing::warn!(safe = %name, error = %e, "stop for good: read failed");
            error_view("Orbit couldn't read your wallet just now. Try again in a moment.")
        }
        Ok(i) => match sfg::plan(&i) {
            Ok(p) => plan_view(&network, &p),
            Err(no) => no_step_view(&network, &no),
        },
    };
    merge(base(name, cfg), view)
}

async fn prepare(
    ctx: &PipelineCtx,
    name: &str,
    cfg: &MachineConfig,
    include_others: bool,
) -> Value {
    let network = super::onchain_pause::network_name(&cfg.chain);
    let fail = |e: String| {
        tracing::warn!(safe = %name, error = %e, "stop for good: not prepared");
        merge(
            base(name, cfg),
            error_view("The step couldn't be prepared. Nothing was sent. Try again in a moment."),
        )
    };
    let first = match inputs(ctx, name, cfg, include_others).await {
        Ok(i) => i,
        Err(e) => return fail(e),
    };
    let plan = match sfg::plan(&first) {
        Ok(p) => p,
        Err(no) => return merge(base(name, cfg), no_step_view(&network, &no)),
    };
    let Some(chain_id) = crate::chain::chain_id_for(&cfg.chain) else {
        return fail("network unknown".into());
    };
    let provider = match ctx.providers.get(&cfg.chain) {
        Ok(p) => p.clone(),
        Err(_) => return fail("network unavailable".into()),
    };
    let safe = StopSafe::new(cfg.safe, provider);
    let nonce = match tokio::time::timeout(READ_TIMEOUT, safe.nonce().call()).await {
        Ok(Ok(n)) => match u64::try_from(n) {
            Ok(n) => n,
            Err(_) => return fail("nonce out of range".into()),
        },
        Ok(Err(e)) => return fail(format!("nonce: {e}")),
        Err(_) => return fail("nonce: timed out".into()),
    };
    let now_ms = chrono::Utc::now().timestamp_millis() as u64;
    let batch = match crate::owner_tx::build_value_batch(
        "orbit-stop-for-good",
        "Remove Orbit's keys from this wallet",
        chain_id,
        cfg.safe,
        now_ms,
        &plan.calls,
    ) {
        Ok((b, _)) => b,
        Err(e) => return fail(format!("batch: {e}")),
    };
    let safe_tx_hash = match crate::owner::core_hype_top_up::preimage_from_batch(
        cfg.safe, chain_id, nonce, &batch,
    )
    .and_then(|p| crate::onboard::batch_show::digest(&p))
    {
        Ok(h) => h,
        Err(e) => return fail(e),
    };
    // The whole step must succeed from the Safe on a fork, or nothing is prepared.
    let session = match crate::owner_tx::sim::SafeForkSession::acquire(
        &ctx.settings,
        &ctx.forks,
        &cfg.chain,
        cfg.safe,
    )
    .await
    {
        Ok(s) => s,
        Err(e) => return fail(format!("fork: {e}")),
    };
    let applied = session.apply(&batch, 0).await;
    session.teardown().await;
    if let Err(e) = applied {
        return fail(format!("fork run failed: {e:?}"));
    }
    // Fresh reads once more: the step must still be exactly what they plan.
    let fresh = match inputs(ctx, name, cfg, include_others).await {
        Ok(i) => i,
        Err(e) => return fail(e),
    };
    match sfg::verify(&plan.calls, &fresh) {
        Ok(()) => {}
        Err(sfg::VerifyError::NoStep(no)) => {
            return merge(base(name, cfg), no_step_view(&network, &no));
        }
        Err(sfg::VerifyError::Mismatch(e)) => return fail(format!("changed meanwhile: {e}")),
    }
    let tx_builder_json = match serde_json::to_value(&batch) {
        Ok(v) => v,
        Err(e) => return fail(format!("batch json: {e}")),
    };
    let row = WaitingStop {
        safe: name.to_string(),
        chain: cfg.chain.clone(),
        safe_tx_hash: format!("{safe_tx_hash:#x}"),
        tx_builder_json,
        safe_app_url: crate::kit_chain::safe_queue_url(&cfg.chain, cfg.safe),
        prepared_unix: chrono::Utc::now().timestamp(),
        removed: plan.removed.clone(),
        still_able: plan.still_able.clone(),
        hyperliquid_names: plan.hyperliquid_names.clone(),
    };
    if let Err(e) = remember(&ctx.settings.state_dir(), row.clone()) {
        return fail(format!("save: {e}"));
    }
    merge(
        base(name, cfg),
        json!({
            "state": "waiting",
            "sentence": MODULE_PENDING,
            "safe_tx_hash": row.safe_tx_hash,
            "raw_action": (!plan.hyperliquid_names.is_empty()).then(raw_action),
            "removes": plan.removed,
            "batch": need_item(&row).batch,
        }),
    )
}

async fn check(ctx: &PipelineCtx, name: &str, cfg: &MachineConfig) -> Value {
    let network = super::onchain_pause::network_name(&cfg.chain);
    let state = ctx.settings.state_dir();
    let Some(row) = waiting(&state).into_iter().find(|r| r.safe == name) else {
        return merge(base(name, cfg), read_one(ctx, name, cfg).await);
    };
    let roles = match read_roles(ctx, name, cfg).await {
        Ok(r) => Some(r),
        Err(e) => {
            tracing::warn!(safe = %name, error = %e, "stop for good: read-back failed");
            None
        }
    };
    let hyperliquid = if row.hyperliquid_names.is_empty() {
        HyperliquidSide::NotHyperEvm
    } else {
        hyperliquid_side(ctx, cfg).await
    };
    let a = after(&row, roles.as_ref(), &hyperliquid);
    let hl_clear = !row.hyperliquid_names.is_empty()
        && !a.hyperliquid_unchecked
        && a.hyperliquid_still_listed.is_empty();
    let orders = if hl_clear {
        resting(ctx, cfg).await
    } else {
        OrdersRead::NotRead
    };
    let (view, finished) = check_view(&network, &row, roles.as_ref(), &hyperliquid, &orders);
    if finished {
        let _ = forget(&state, name);
    }
    merge(base(name, cfg), view)
}

// ---------------------------------------------------------------- handlers

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Prepare,
    Check,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Body {
    pub action: Action,
    pub safe: String,
    #[serde(default)]
    pub include_others: bool,
}

fn unauthorized() -> axum::response::Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({"error": "unauthorized"})),
    )
        .into_response()
}

pub(super) async fn stop_get(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> axum::response::Response {
    if !authed(&state, &headers) {
        return unauthorized();
    }
    let ctx = state.ctx();
    let mut networks = Vec::new();
    for (name, cfg) in targets(&ctx) {
        networks.push(read_one(&ctx, &name, &cfg).await);
    }
    Json(json!({ "networks": networks })).into_response()
}

pub(super) async fn stop_post(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<Body>, axum::extract::rejection::JsonRejection>,
) -> axum::response::Response {
    if !authed(&state, &headers) {
        return unauthorized();
    }
    // Owner token AND same origin, like every owner write.
    if !super::owner_origin_matches(&headers) {
        return super::wrong_origin();
    }
    let bad = || {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": NOT_UNDERSTOOD})),
        )
            .into_response()
    };
    let Ok(Json(body)) = body else {
        return bad();
    };
    let ctx = state.ctx();
    let Some((name, cfg)) = targets(&ctx).into_iter().find(|(n, _)| *n == body.safe) else {
        return bad();
    };
    let view = match body.action {
        Action::Prepare => prepare(&ctx, &name, &cfg, body.include_others).await,
        Action::Check => check(&ctx, &name, &cfg).await,
    };
    if body.action == Action::Prepare {
        ctx.audit.record(
            "owner_endpoint",
            &name,
            "n/a",
            crate::safety::audit_log::AuditOutcome::PolicyEvaluated,
            &json!({"stop_for_good": "prepare", "by": "owner", "include_others": body.include_others, "state": view["state"], "safe_tx_hash": view["safe_tx_hash"]}).to_string(),
            None,
            None,
            None,
            None,
        );
    }
    Json(view).into_response()
}

#[cfg(test)]
#[path = "stop_for_good_route_tests.rs"]
mod tests;
