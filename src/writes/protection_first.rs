//! Protection comes before the first action.
//! A Safe's emergency stop (a guardian with gas for a pause, and the watchdog
//! watching this exact Safe and module) must have been live before the agent
//! takes its first action on a live network. Once it has been seen live, a
//! marker records that, and later actions are not held by a watchdog that
//! lags or restarts; the watchdog's own alerts cover that.
//!
//! A Safe that already had an agent action executed on chain before this rule counts as
//! established too: the operations ledger shows an executed agent action for
//! this exact chain, Safe and module. See [`ledger_counts`].
//!
//! Not held: the steps that set protection up or pay for it (protection's
//! own reviewed sends, corridor ops such as funding the guardian, approvals
//! and transfers), a plan payment, and an exit with evidence that it reduces
//! something.
use crate::settings::{MachineConfig, Settings};
use std::path::{Path, PathBuf};

/// The refusal, in plain words, with the next step for the agent.
pub const PROTECTION_FIRST: &str = "Your emergency stop isn't on yet, so your agent's first \
     action waits until it is. Nothing was sent. Next: turn on protection for this Safe \
     (enable_guardian_protection, then prepare_watchdog), then try again.";

/// Whether this send is one of the steps protection itself needs, or one the
/// rule never holds.
pub fn exempt(
    label: &str,
    summary_json: &str,
    idempotency_key: &str,
    subscription_payment: bool,
    declared_exit_evidenced: bool,
) -> bool {
    if subscription_payment
        || declared_exit_evidenced
        || idempotency_key.starts_with(crate::writes::protection_budget::PREFIX)
    {
        return true;
    }
    let action = serde_json::from_str::<serde_json::Value>(summary_json)
        .ok()
        .and_then(|v| {
            v.get("mgmt_action")
                .or_else(|| v.get("action"))
                .and_then(|a| a.as_str())
                .map(str::to_owned)
        });
    let _ = label;
    action.is_some_and(|a| crate::onboard::corridor::is_corridor_ops_action(&a))
}

fn marker_path(state: &Path, machine: &str) -> PathBuf {
    state
        .join("protection-established")
        .join(format!("{}.json", hex::encode(machine)))
}

/// The exact protection scope a marker vouches for: the network, the Safe,
/// its module and the guardian the watchdog saw live.
#[derive(Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Marker {
    chain_id: u64,
    safe: alloy::primitives::Address,
    module: alloy::primitives::Address,
    guardian: alloy::primitives::Address,
    seen_live_unix: i64,
}

/// The current scope of `cfg`: None when it has no guardian or network.
fn scope_of(state: &Path, cfg: &MachineConfig) -> Option<crate::watchdog_runtime::Scope> {
    Some(crate::watchdog_runtime::Scope {
        chain_id: crate::chain::chain_id_for(&cfg.chain)?,
        safe: cfg.safe,
        module: cfg.module,
        guardian: crate::settings::guardian_address_for(cfg, state)?.address,
    })
}

/// Whether protection was seen live for THIS Safe's current scope: the marker is keyed by the config name, so it counts
/// Whether protection was seen live for THIS Safe's current scope: the marker is keyed by the
/// config name, so it counts
/// reused for a new Safe, say), is not established: fail closed.
pub fn established(state: &Path, machine: &str, cfg: &MachineConfig) -> bool {
    let Some(scope) = scope_of(state, cfg) else {
        return false;
    };
    let Ok(bytes) = std::fs::read(marker_path(state, machine)) else {
        return false;
    };
    serde_json::from_slice::<Marker>(&bytes).is_ok_and(|m| {
        m.chain_id == scope.chain_id
            && m.safe == scope.safe
            && m.module == scope.module
            && m.guardian == scope.guardian
    })
}

/// Whether the watchdog's latest cycle is healthy for this exact Safe,
/// module and guardian (the watchdog counts a guardian without gas for one
/// pause as unhealthy).
pub fn live_now(settings: &Settings, cfg: &MachineConfig, now: i64) -> bool {
    let state = settings.state_dir();
    let Some(scope) = scope_of(&state, cfg) else {
        return false;
    };
    crate::watchdog_runtime::load(&state).is_some_and(|cycle| cycle.matches(&scope, now))
}

fn write_marker(state: &Path, machine: &str, scope: &crate::watchdog_runtime::Scope, now: i64) {
    let path = marker_path(state, machine);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // A marker that can't be written only means the next action checks
    // again; it never lets an action through without the rule being met.
    if let Ok(bytes) = serde_json::to_vec(&Marker {
        chain_id: scope.chain_id,
        safe: scope.safe,
        module: scope.module,
        guardian: scope.guardian,
        seen_live_unix: now,
    }) {
        let _ = std::fs::write(&path, bytes);
    }
}

/// What one operations-ledger row says about an earlier agent action.
#[derive(Debug, PartialEq, Eq)]
pub enum LedgerRow {
    /// An executed agent action on this chain, Safe and module.
    Counts,
    /// The same, but written before the module was recorded: it counts only
    /// if its transaction went to this module (read on chain).
    ModuleUnrecorded(String),
    No,
}

/// Exit verbs: an action that only reduces a position is not "the first
/// action" the rule is about.
const EXIT_WORDS: [&str; 8] = [
    "withdraw", "redeem", "close", "repay", "remove", "unwind", "exit", "unstake",
];

/// Whether `row` is an executed agent action for this exact scope. Counts:
/// a swap, or a position action that is neither a corridor op (approvals,
/// transfers, guardian funding, plan payments) nor an exit. Never counts:
/// anything not executed, protection's own sends, gas top-ups and token
/// transfers, another network or Safe, or a row whose detail can't be read.
pub fn ledger_counts(row: &crate::indexer::store::OperationRow, cfg: &MachineConfig) -> LedgerRow {
    if row.status != crate::reliability::status::EXECUTED
        || row.id.starts_with(crate::writes::protection_budget::PREFIX)
    {
        return LedgerRow::No;
    }
    let Ok(detail) = serde_json::from_str::<serde_json::Value>(&row.detail_json) else {
        return LedgerRow::No;
    };
    let prov = &detail["activity_provenance"];
    let same_place = prov["chain"].as_str() == Some(cfg.chain.as_str())
        && prov["safe_address"]
            .as_str()
            .and_then(|a| a.parse::<alloy::primitives::Address>().ok())
            == Some(cfg.safe);
    if !same_place {
        return LedgerRow::No;
    }
    let summary = &prov["summary"];
    let agent_action = match summary["kind"].as_str() {
        Some("swap") => true,
        Some("manage_position") => summary["mgmt_action"].as_str().is_some_and(|a| {
            let a = a.to_ascii_lowercase();
            !crate::onboard::corridor::is_corridor_ops_action(&a)
                && !EXIT_WORDS.iter().any(|w| a.contains(w))
        }),
        _ => false,
    };
    if !agent_action {
        return LedgerRow::No;
    }
    match prov.get("module").and_then(|m| m.as_str()) {
        Some(m) => {
            if m.parse::<alloy::primitives::Address>().ok() == Some(cfg.module) {
                LedgerRow::Counts
            } else {
                LedgerRow::No
            }
        }
        None => match &row.tx_hash {
            Some(tx) => LedgerRow::ModuleUnrecorded(tx.clone()),
            None => LedgerRow::No,
        },
    }
}

/// Whether the ledger shows an executed agent action for this exact chain,
/// Safe and module. Fail closed: an unreadable ledger, or a transaction that
/// can't be read on chain, is "no".
pub async fn executed_agent_action<P: alloy::providers::Provider>(
    store: &std::sync::Mutex<crate::indexer::IndexerStore>,
    provider: &P,
    machine: &str,
    cfg: &MachineConfig,
) -> bool {
    let rows = match store.lock() {
        Ok(store) => store.operations_page(crate::indexer::store::OperationQuery {
            machine: Some(machine),
            status: Some(crate::reliability::status::EXECUTED),
            since: 0,
            before: None,
            limit: 200,
            incomplete_only: false,
        }),
        Err(_) => return false,
    };
    let Ok(rows) = rows else { return false };
    let mut unrecorded = Vec::new();
    for row in &rows {
        match ledger_counts(row, cfg) {
            LedgerRow::Counts => return true,
            LedgerRow::ModuleUnrecorded(tx) => unrecorded.push(tx),
            LedgerRow::No => {}
        }
    }
    // At most a few on-chain reads, each bounded.
    for tx in unrecorded.into_iter().take(3) {
        let Ok(hash) = tx.parse::<alloy::primitives::B256>() else {
            continue;
        };
        let read = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            provider.get_transaction_by_hash(hash),
        )
        .await;
        if let Ok(Ok(Some(t))) = read {
            use alloy::consensus::Transaction as _;
            if t.inner.to() == Some(cfg.module) {
                return true;
            }
        }
    }
    false
}

/// The rule: Ok once protection has been live for this Safe's scope, or
/// once the ledger shows an executed agent action there (recording a scoped
/// marker either way), otherwise the plain refusal.
pub async fn check<P: alloy::providers::Provider>(
    settings: &Settings,
    store: &std::sync::Mutex<crate::indexer::IndexerStore>,
    provider: &P,
    machine: &str,
    cfg: &MachineConfig,
    now: i64,
) -> Result<(), &'static str> {
    let state = settings.state_dir();
    if established(&state, machine, cfg) {
        return Ok(());
    }
    let Some(scope) = scope_of(&state, cfg) else {
        return Err(PROTECTION_FIRST);
    };
    if live_now(settings, cfg, now) || executed_agent_action(store, provider, machine, cfg).await {
        write_marker(&state, machine, &scope, now);
        return Ok(());
    }
    Err(PROTECTION_FIRST)
}

#[cfg(test)]
#[path = "protection_first_tests.rs"]
mod tests;
