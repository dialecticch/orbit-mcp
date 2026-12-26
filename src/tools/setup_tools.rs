//! Setup tools: health_check, verify_setup, and the integrations staging they share.
//!
//! Beside the tool Service because probes need this Service's providers,
//! indexer, packages, and pipeline. Setup types stay in `crate::setup`.

use std::collections::BTreeMap;

use alloy::primitives::Address;
use rmcp::{
    ErrorData as McpError,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, Content},
    tool, tool_router,
};

#[cfg(feature = "write")]
use crate::chain::Providers;

#[cfg(feature = "write")]
use super::mandate_check_verdict;
use super::{HealthCheckResp, MachineHealth, Service, SignerHealth, VerifySetupArgs, json_pretty};

/// Health's line when the watchdog's record can't say whether it still runs.
pub(crate) const WATCHDOG_CANT_TELL: &str = "Orbit can't tell whether protection is running: the watchdog's record doesn't say which process it was.";

/// Ruling on concern 2: `recheck_network_pause`'s arguments.
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecheckNetworkPauseArgs {
    /// The network to check again (for example `base`). Omitted: every
    /// paused network.
    pub chain: Option<String>,
}

fn local_bridge_warnings(
    operations: &[crate::indexer::store::OperationRow],
    now: i64,
) -> Vec<serde_json::Value> {
    operations.iter().filter(|op|op.kind=="bridge").filter_map(|op| {
        let pending=crate::bridges::recovery::canonical(op)?;
        if crate::bridges::cctp_claim::stuck_burns(std::slice::from_ref(&pending),now).is_empty(){return None;}
        Some(serde_json::json!({
            "op_id":op.id,
            "status":op.status,
            "state":"unreconciled_locally",
            "observation_source":"persisted_bridge_state",
            "settlement_verified":false,
            "last_observed_attestation_status":pending.attestation_status,
            "message":"CCTP reconciliation is overdue in local records. This health check has not verified destination settlement. Review the operation's recovery reason before taking action.",
            "reason_code":op.reason_code,
            "remediation":op.remediation,
            "disposition":crate::reliability::disposition_for(&op.status,op.reason_code.as_deref(),op.remediation.as_deref()),
        }))
    }).collect()
}

/// What one small historical log read said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PastActivity {
    Readable,
    /// Refused twice in a row with a real refusal (archive, pruned state, a
    /// range limit), not a blip.
    Refused,
    /// Not established: the head or the log read failed some other way (a
    /// transport error, a rate limit, the time budget). Never a verdict.
    CouldNotCheck,
}

impl PastActivity {
    pub(super) fn label(self) -> &'static str {
        match self {
            PastActivity::Readable => "readable",
            PastActivity::Refused => "refused",
            PastActivity::CouldNotCheck => "could_not_check",
        }
    }
}

/// `past_activity` while the record is readable and still catching up to the
/// network. Not blocking.
pub(super) const CATCHING_UP: &str = "catching_up";

/// `history_start` while the block this Safe's module was created at could
/// not be confirmed. Not blocking.
pub(super) const HISTORY_START_COULD_NOT_CHECK: &str = "could_not_check";

/// Whether a failed log read is a real refusal of past activity (archive or
/// pruned state, a stated range limit) as opposed to a transport error or rate
/// limit, which proves nothing about past activity.
pub(super) fn is_past_log_refusal(error: &str) -> bool {
    let e = error.to_ascii_lowercase();
    [
        "archive",
        "personal token",
        "pruned",
        "missing trie node",
        "historical state",
        "block range",
        "range limit",
        "max range",
        "ranges over",
        "exceeds max",
        "too many blocks",
        "not supported on free plan",
        "query returned more than",
    ]
    .iter()
    .any(|n| e.contains(n))
}

/// One `eth_getLogs` over a 10-block range for this module starting at `from`,
/// the first block the portfolio's catch-up still needs. Asked through the same
/// provider as every read, so any configured endpoint that answers counts. A
/// refusal is asked of each configured endpoint on its own, in configured
/// order, before it is believed (`endpoints`: the chain's list).
pub(super) async fn probe_past_activity(
    provider: &crate::chain::RootProvider,
    endpoints: &[String],
    module: Address,
    from: u64,
) -> PastActivity {
    use alloy::{providers::Provider, rpc::types::Filter};
    let Ok(head) = provider.get_block_number().await else {
        return PastActivity::CouldNotCheck;
    };
    let floor = crate::watchdog_runtime::LOG_CHUNK_FLOOR;
    let from = from.min(head.saturating_sub(floor - 1));
    let to = (from + floor - 1).min(head);
    let filter = Filter::new().address(module).from_block(from).to_block(to);
    for attempt in 0..2 {
        match provider.get_logs(&filter).await {
            Ok(_) => return PastActivity::Readable,
            Err(e) => {
                let text = e.to_string();
                tracing::info!(error = %crate::redact::url(&text), from, to, attempt, "health_check: past-activity read failed");
                if !is_past_log_refusal(&text) {
                    return PastActivity::CouldNotCheck;
                }
                let each = crate::indexer::sync_stuck::single_endpoint_providers(endpoints);
                if crate::indexer::sync_stuck::ask_each(&each, &filter)
                    .await
                    .is_some()
                {
                    return PastActivity::Readable;
                }
            }
        }
    }
    PastActivity::Refused
}

/// `(detail, blocking entry)` while `machine`'s past activity is stuck on a
/// range every configured connection refused.
pub(super) fn past_activity_stuck_state(
    store: &std::sync::Mutex<crate::indexer::IndexerStore>,
    machine: &str,
    chain: &str,
    settings: &crate::settings::Settings,
) -> Option<(serde_json::Value, serde_json::Value)> {
    let rec = crate::indexer::sync_stuck::current(&store.lock().unwrap(), machine)?;
    let now = chrono::Utc::now().timestamp();
    let configured = settings
        .rpc_urls
        .get(chain)
        .map(|e| e.list())
        .unwrap_or_default();
    Some((
        crate::portfolio::history_stale::health_detail(&rec, now),
        crate::portfolio::history_stale::health_entry(machine, chain, &rec, &configured, now),
    ))
}

/// One network whose connection refused the past-activity read while that
/// Safe's balances are not being kept fresh.
#[derive(Debug)]
pub(super) struct PastActivityGap {
    pub chain: String,
    /// Orbit's free list for this network serves past activity and is not what is
    /// configured, so `kind=public` would clear the entry. Elsewhere only a
    /// private connection does.
    pub public_fix: bool,
}

/// Whether `kind=public` would fix a past-activity refusal on `chain`: Orbit's
/// free list there serves past logs and differs from what is configured.
/// Compared as a set, so a config saved with the earlier order of the same
/// free list (mainnet.base.org first) is recognised as that list.
pub(super) fn public_list_would_fix(chain: &str, configured: &[String]) -> bool {
    let norm = |u: &str| u.trim().trim_end_matches('/').to_ascii_lowercase();
    let public: std::collections::BTreeSet<String> = crate::kit_chain::public_rpcs_for(chain)
        .iter()
        .map(|u| norm(u))
        .collect();
    crate::kit_chain::public_list_reads_past_activity(chain)
        && public
            != configured
                .iter()
                .map(|u| norm(u))
                .collect::<std::collections::BTreeSet<_>>()
}

/// A blocking entry for each Safe network whose connection refused the
/// past-activity read. Plain words, no endpoint, and only fixes that work on
/// that network: a private connection always, the free list only where it
/// serves past activity.
pub(super) fn past_activity_report(gaps: &[PastActivityGap]) -> Vec<serde_json::Value> {
    let mut chains: BTreeMap<&str, bool> = BTreeMap::new();
    for g in gaps {
        *chains.entry(g.chain.as_str()).or_insert(true) &= g.public_fix;
    }
    chains
        .into_iter()
        .map(|(chain, public_fix)| {
            let name = crate::kit_chain::display_name(chain);
            let private = format!(
                "Add your own private connection (from a provider like Alchemy or Infura): \
                 record_rpc_profile with chain={chain}, kind=private and its address."
            );
            let remedy = if public_fix {
                format!(
                    "{private} Or switch to Orbit's free connections for {name}, which read past \
                     activity: record_rpc_profile with chain={chain} and kind=public. Your Safe \
                     and setup stay as they are."
                )
            } else {
                format!(
                    "{private} Orbit's free connections for {name} don't keep past activity, so \
                     a private connection is needed. Your Safe and setup stay as they are."
                )
            };
            serde_json::json!({
                "what": "network_connection",
                "status": "blocking",
                "chain": chain,
                "consequence": format!(
                    "Orbit can't read your Safe's past activity on {name} through its current \
                     network connection, so its balances can't catch up. Their value may be out \
                     of date, and increases that need your total value may wait until they are \
                     read."
                ),
                "remedy": remedy,
            })
        })
        .collect()
}

/// One row per configured chain, and a blocking entry for each chain whose
/// simulator cannot be found. Paths are never echoed.
#[cfg(feature = "write")]
fn fork_backend_report(
    settings: &crate::settings::Settings,
) -> (Vec<serde_json::Value>, Vec<serde_json::Value>) {
    let fork = settings.makinax_config().fork;
    let chains: std::collections::BTreeSet<String> = settings
        .machines
        .values()
        .map(|m| m.chain.clone())
        .collect();
    let (mut rows, mut blocking) = (Vec::new(), Vec::new());
    for chain in chains {
        let base = crate::chain::chain_id_for(&chain) == Some(8453);
        match crate::writes::fork::backend_path(&chain, &fork) {
            Ok(_) => rows.push(serde_json::json!({
                "chain": chain,
                "status": "ok",
                "simulator": if base { "Base Anvil" } else { "anvil" },
            })),
            Err(_) => {
                rows.push(serde_json::json!({"chain": chain, "status": "missing"}));
                let remedy = if base {
                    "reinstall Orbit's read-write build: its bundled Base simulator is missing, \
                         or put base-anvil on your PATH"
                        .to_string()
                } else {
                    format!(
                        "install Foundry's anvil {tag} (the version Orbit is tested with): \
                         `curl -L https://foundry.paradigm.xyz | bash`, then \
                         `foundryup --install {tag}`; or set `[fork] anvil_path`",
                        tag = crate::fork_diagnosis::TESTED_ANVIL_TAG
                    )
                };
                blocking.push(serde_json::json!({
                    "what": "fork_backend",
                    "status": "blocking",
                    "chain": chain,
                    "consequence": format!(
                        "simulations and actions on {chain} cannot run until its simulator is \
                         installed"
                    ),
                    "remedy": remedy,
                }));
            }
        }
    }
    (rows, blocking)
}

/// The `health_check.blocking` entry for Orbit's own pause, or for a pause flag
/// that couldn't be read (never shown as running).
pub(crate) fn agent_pause_entry(paused: Option<bool>) -> Option<serde_json::Value> {
    match paused {
        Some(false) => None,
        Some(true) => Some(serde_json::json!({
            "what": "execution_paused",
            "status": "paused",
            "consequence": crate::tools::read_tools::AGENT_PAUSED_NOTE,
            "remedy": "set_execution_paused with paused false resumes it, once the user agrees",
        })),
        None => Some(serde_json::json!({
            "what": "execution_paused",
            "status": "unknown",
            "consequence": "Orbit couldn't read whether your agent is paused, so it acts as if it is: new trades wait.",
            "remedy": "call health_check again; if it stays, restart Orbit",
        })),
    }
}

/// One `health_check.blocking` entry per network whose live actions are paused
/// by Orbit's network check, with the same plain sentence a send gets. A pause
/// from a reading of the Safe that failed names that read in `failed_read`
/// (its own error text, no URLs).
pub(crate) fn network_pause_report(settings: &crate::settings::Settings) -> Vec<serde_json::Value> {
    let mut chains: Vec<&String> = settings.machines.values().map(|m| &m.chain).collect();
    chains.sort();
    chains.dedup();
    let state_dir = settings.state_dir();
    let mut out = Vec::new();
    for chain in chains {
        let safes = crate::onboard::reference_rpc::configured_safe_addresses(settings, chain);
        // One read of the record, so the sentence and the failed read come from the
        // same entry; shaped like every other blocking entry, with the remedy.
        let Some((sentence, failed_read)) =
            crate::onboard::reference_rpc::divergence_record_among(&state_dir, chain, Some(&safes))
        else {
            continue;
        };
        // Every pause, an unreadable record included, is re-checked by
        // `recheck_network_pause`; the words name no file.
        let mut entry = serde_json::json!({
            "what": "network_check",
            "chain": chain,
            "status": "blocking",
            "consequence": sentence,
            "recheckable": true,
            "remedy": crate::onboard::reference_rpc::network_paused_next(
                &sentence,
                failed_read.is_some(),
            ),
        });
        if let Some(failed_read) = failed_read {
            entry["failed_read"] = serde_json::json!(failed_read);
        }
        out.push(entry);
    }
    out
}

/// `past_balances: "not_readable"` on every Safe whose loss-check row carries
/// the "can't read older balances" note.
pub(super) fn mark_past_balances(
    machines: &mut [super::MachineHealth],
    loss_check: &serde_json::Value,
) {
    let names = no_past_balances(loss_check);
    for m in machines.iter_mut().filter(|m| names.contains(&m.name)) {
        m.past_balances = Some("not_readable");
    }
}

/// The Safes whose loss-check note says older balances can't be read.
pub(super) fn no_past_balances(loss_check: &serde_json::Value) -> Vec<String> {
    loss_check
        .as_array()
        .into_iter()
        .flatten()
        .filter(|row| {
            row["note"]
                .as_str()
                .is_some_and(|n| n.starts_with(crate::chain::block_tags::NO_HISTORY))
        })
        .filter_map(|row| row["safe"].as_str().map(str::to_owned))
        .collect()
}

/// The note on the acting process's own heartbeat before its first background
/// check has finished.
pub(crate) const MCP_HEARTBEAT_STARTING: &str =
    "Orbit has just started; its first background check is still running.";

/// Added only when a heartbeat age is shown, which is then an earlier run's.
pub(crate) const MCP_HEARTBEAT_EARLIER_RUN: &str =
    "The time since the last check is from before it started.";

/// The starting note: the second sentence only when there is an earlier
/// beat whose age is shown (`age_s` set); with none, it would not be true.
pub(crate) fn mcp_heartbeat_starting_note(age: Option<i64>) -> String {
    match age {
        Some(_) => format!("{MCP_HEARTBEAT_STARTING} {MCP_HEARTBEAT_EARLIER_RUN}"),
        None => MCP_HEARTBEAT_STARTING.to_string(),
    }
}

/// Whether the `mcp` heartbeat belongs to an earlier run while this process,
/// acting since `acting_since`, has not beaten yet. Only within the stale
/// window after it took the role: past that, silence is real.
pub(crate) fn mcp_heartbeat_starting(
    age: Option<i64>,
    acting_since: Option<i64>,
    now: i64,
) -> bool {
    let Some(since) = acting_since else {
        return false;
    };
    let beat_before_start = age.is_none_or(|a| now - a < since);
    beat_before_start && now - since <= crate::reliability::HEARTBEAT_STALE_S
}

/// A heartbeat's `status` and `stale`. A service not providing its liveness
/// signal is stale whether it went quiet or never spoke at all; `status` says
/// which, and a service running while achieving nothing is `failing`. The
/// acting process's own `mcp` beat reads `starting` only inside
/// [`mcp_heartbeat_starting`]'s window; past it, silence is `stale`.
pub(crate) fn heartbeat_status(
    svc: &str,
    age: Option<i64>,
    failing: bool,
    acting_since: Option<i64>,
    now: i64,
) -> (&'static str, bool) {
    let stale = age
        .map(|a| a > crate::reliability::HEARTBEAT_STALE_S)
        .unwrap_or(true);
    let starting = svc == "mcp" && mcp_heartbeat_starting(age, acting_since, now);
    let stale = stale && !starting;
    let status = match age {
        _ if starting => "starting",
        None => "never_beat",
        Some(_) if stale => "stale",
        Some(_) if failing => "failing",
        _ => "ok",
    };
    (status, stale)
}

fn unconfirmed_words(s: i64) -> String {
    let n = |v: i64, one: &str, many: &str| {
        if v == 1 {
            format!("1 {one}")
        } else {
            format!("{v} {many}")
        }
    };
    match s {
        s if s < 60 => "less than a minute".to_string(),
        s if s < 3_600 => n(s / 60, "minute", "minutes"),
        s if s < 86_400 => n(s / 3_600, "hour", "hours"),
        s => n(s / 86_400, "day", "days"),
    }
}

/// Per Safe, how long the background network check has been unable to compare
/// its connection with Orbit's own (it pauses nothing). Empty when every check
/// compared.
pub(crate) fn network_check_unconfirmed_report(
    settings: &crate::settings::Settings,
    now: i64,
) -> Vec<serde_json::Value> {
    let state_dir = settings.state_dir();
    settings
        .machines
        .iter()
        .filter(|(_, m)| !m.safe.is_zero())
        .filter_map(|(name, m)| {
            let since =
                crate::onboard::reference_rpc::unverifiable_since(&state_dir, &m.chain, m.safe)?;
            let for_s = (now - since).max(0);
            Some(serde_json::json!({
                "safe": name,
                "chain": m.chain,
                "unconfirmed_since_unix": since,
                "unconfirmed_for_s": for_s,
                "note": format!(
                    "Orbit hasn't been able to double-check your network connection for this \
                     Safe for {}. Nothing is paused for this.",
                    unconfirmed_words(for_s)
                ),
            }))
        })
        .collect()
}

#[tool_router(router = setup_tool_router, vis = "pub(crate)")]
impl Service {
    #[tool(
        description = "READ. Reports MCP server health: the RUNNING build's identity (`version` = version+sha of the serving image — check it after any upgrade; a still-running server keeps serving the old build), config sections present, RPC reachable, signer configured, library root vs onchain root for each safe. Returns status fields and build identity; never echoes secret values."
    )]
    pub(crate) async fn health_check(
        &self,
        Parameters(args): Parameters<super::HealthCheckArgs>,
    ) -> Result<CallToolResult, McpError> {
        // Before reporting the role, re-decide it, so an operator who kills a wedged
        // holder and re-runs `health_check` sees recovery. No-op in a process that is
        // already acting or holds no role.
        self.reevaluate_instance_role().await;
        // Reap and restart any feed poller that ended (Acting only).
        self.supervise_feed_pollers();
        let settings = self.settings();
        let libraries = self.libraries();
        let providers = self.providers();
        #[cfg(feature = "write")]
        let pipeline = self.pipeline();
        // An overall deadline: per-machine chain reads have no timeout of their own,
        // so every chain read below is bounded, and a machine that runs out of budget
        // is reported as unread rather than broken.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let left = || deadline.saturating_duration_since(std::time::Instant::now());
        // Active readiness probe: a write must never be the discovery mechanism for a
        // rotten fork backend. Once per chain (Safes on one chain share its fork),
        // within this check's own deadline; `[fork] probe = "off"` skips it.
        #[cfg(feature = "write")]
        let fork_probes = {
            let mut chains: Vec<&String> = settings.machines.values().map(|m| &m.chain).collect();
            chains.sort();
            chains.dedup();
            let pipeline = &pipeline;
            let settings = &settings;
            futures::future::join_all(chains.into_iter().map(|chain| async move {
                let readiness =
                    crate::writes::fork_readiness::probe(&pipeline.forks, chain, settings, left())
                        .await;
                (
                    chain.clone(),
                    crate::fork_diagnosis::readiness_view(
                        serde_json::to_value(&readiness).unwrap_or_default(),
                        chain,
                        crate::writes::fork::backend_path(chain, &settings.makinax_config().fork)
                            .is_ok(),
                    ),
                )
            }))
        };
        #[cfg(not(feature = "write"))]
        let fork_probes = std::future::ready(Vec::<(String, serde_json::Value)>::new());
        // The reads are per machine and share nothing but the deadline, so they run
        // together; the deadline stays absolute, so a slow chain cannot push the tool
        // past it.
        let machines = futures::future::join_all(settings.machines.iter().map(|(name, m)| {
            let libraries = &libraries;
            let providers = &providers;
            let settings = &settings;
            #[cfg(feature = "write")]
            let pipeline = &pipeline;
            async move {
                let lib = libraries.get(name);
                let lib_root = lib.map(|l| format!("{:?}", l.root()));
                let provider = providers.get(&m.chain);
                let (onchain_root, root_matches) = match (
                    provider.as_ref().map_err(|_| ()).copied(),
                    lib,
                ) {
                    (Ok(p), Some(l)) => {
                        match tokio::time::timeout(
                                left(),
                                crate::setup::probe::root_check(p, m.module, l.root()),
                            )
                            .await
                            {
                                Ok((root, m)) => (root, m),
                                // Out of budget is not a mismatch; `Unverifiable` is what every other unread
                                // root reports.
                                Err(_) => (
                                    None::<String>,
                                    crate::portfolio::RootMatch::Unverifiable(
                                        "health_check ran out of its time budget before this chain answered".into(),
                                    ),
                                ),
                            }
                    }
                    (Ok(p), None) => {
                        // Bounded like the arm above: a safe with no library still reads its on-chain
                        // root here.
                        let root = match tokio::time::timeout(
                            left(),
                            crate::setup::probe::root_check(p, m.module, alloy::primitives::B256::ZERO),
                        )
                        .await
                        {
                            Ok((root, _)) => root,
                            Err(_) => None::<String>,
                        };
                        (root, crate::portfolio::RootMatch::unverifiable())
                    }
                    (Err(()), _) => (None, crate::portfolio::RootMatch::unverifiable()),
                };
                // Whether the agent's module is enabled on this Safe. `None` means the chain
                // could not be asked (a failed read, worth a retry), as distinct from a Safe
                // where the module is not there. Deliberately not pinned to the head freshness
                // bound: it is compared against a constant and both error directions refuse.
                //
                // Three states, never two, and no `unwrap_or(false)` or `is_ok_and`, which
                // would turn a failed read into a confident "never set up". A false answer is
                // kept as false whatever its cause: the live root attests that enablement
                // happened, not that it holds now, and a module can be disabled while the root
                // survives in module storage.
                let module_enabled = match provider.as_ref() {
                    Ok(p) if !m.module.is_zero() => tokio::time::timeout(
                        left(),
                        crate::chain::module::ISafe::new(m.safe, p)
                            .isModuleEnabled(m.module)
                            .call(),
                    )
                    .await
                    // Both arms mean the chain could not be asked, which `None` represents.
                    .ok()
                    .and_then(|r| r.ok()),
                    // No module address configured at all: not a read, a fact.
                    Ok(_) => Some(false),
                    Err(_) => None,
                };
                // Module-aware read: a cached row from a previous module (e.g.
                // pre-migration) is invalidated instead of reported.
                let interface_detection = self
                    .inner
                    .indexer
                    .lock()
                    .unwrap()
                    .get_interface_for_module(name, &format!("{:?}", m.module))
                    .unwrap_or(None);
                #[cfg(feature = "write")]
                let (facts_backend, fork, fork_readiness) = {
                    let backend = crate::pipeline::facts_backend(pipeline, &m.chain);
                    let fork = pipeline
                        .forks
                        .stats(&m.chain)
                        .map(|st| serde_json::to_value(&st).unwrap_or_default());
                    // Fork readiness is probed once per chain, beside these
                    // reads, and filled in below.
                    (Some(backend.label().to_string()), fork, None)
                };
                #[cfg(not(feature = "write"))]
                let (facts_backend, fork, fork_readiness): (
                    Option<String>,
                    Option<serde_json::Value>,
                    Option<serde_json::Value>,
                ) = (None, None, None);

                // RPC failover observability: how many endpoints back this chain
                // (>1 ⇒ transport-level failover is active, infra errors only).
                let rpc_endpoint_count = providers.endpoints(&m.chain).map(|e| e.len()).unwrap_or(0);
                // Per configured endpoint, the order path's own pinned read (this Safe's
                // margin summary) at the block an order pins to, so "works for perps" is
                // checked rather than assumed. HyperEVM only.
                let core_precompile_probe = match provider.as_ref() {
                    Ok(p) if crate::chain::chain_id_for(&m.chain) == Some(999) => {
                        tokio::time::timeout(
                            left(),
                            crate::reads::pinned_call::probe_endpoints(
                                p,
                                &m.chain,
                                providers.endpoints(&m.chain).unwrap_or(&[]),
                                Some(m.safe),
                            ),
                        )
                        .await
                        .ok()
                        .map(|probe| match probe {
                            Ok((block, rows)) => {
                                crate::reads::pinned_call::probe_body(block, rows)
                            }
                            Err(e) => serde_json::json!({"error": e}),
                        })
                    }
                    _ => None,
                };
                // A mismatch is not one fact: the live root may be one Orbit prepared and
                // later stopped pointing at (its own reviewed artifact), which is a stale copy
                // here and a correct Safe there.
                let root_state = match (&root_matches, onchain_root.as_deref()) {
                    (crate::portfolio::RootMatch::Known(true), _) => {
                        crate::portfolio::RootState::Matched
                    }
                    (crate::portfolio::RootMatch::Unverifiable(_), _) | (_, None) => {
                        crate::portfolio::RootState::Unreadable
                    }
                    (_, Some(live)) => {
                        let zero = format!("{:?}", alloy::primitives::B256::ZERO);
                        let local_zero = lib.is_none_or(|l| l.root().is_zero());
                        // Only a write build composes or finalizes, so only it has
                        // reviewed artifacts to recognise a live root by; a
                        // read-only build reports an unrecognised root as unknown
                        // rather than guessing that its copy is merely behind.
                        #[cfg(feature = "write")]
                        let reviewed =
                            tokio::time::timeout(left(), self.live_root_is_reviewed(name, live))
                                .await
                                .unwrap_or(false);
                        #[cfg(not(feature = "write"))]
                        let reviewed = false;
                        if live == zero && local_zero {
                            crate::portfolio::RootState::NotConfigured
                        } else if reviewed {
                            crate::portfolio::RootState::StaleLocalPin
                        } else {
                            crate::portfolio::RootState::UnknownRoot
                        }
                    }
                };
                let gas_status =
                    tokio::time::timeout(left(), self.gas_health(name, onchain_root.as_deref()))
                        .await
                        .unwrap_or_default();
                // One small historical log read from the first block the catch-up still needs
                // (its checkpoint, else the deploy block), bounded like every read here; out
                // of budget is `could_not_check`, never `refused`.
                let (past_activity, past_activity_gap) = match provider.as_ref() {
                    Ok(p) if !m.module.is_zero() => {
                        let (needed_from, saved_unix) = {
                            let g = self.inner.indexer.lock().unwrap();
                            let from = g
                                .checkpoint(name)
                                .ok()
                                .flatten()
                                .map(|c| c.saturating_add(1))
                                .or(m.deploy_block)
                                .or_else(|| crate::indexer::event_sync::cached_deploy_block(&g, name));
                            let saved = g.latest_snapshot(name).ok().flatten().map(|r| r.ts_unix);
                            (from, saved)
                        };
                        match needed_from {
                            Some(from) => {
                                let got = tokio::time::timeout(
                                    left(),
                                    probe_past_activity(
                                        p,
                                        &settings
                                            .rpc_urls
                                            .get(&m.chain)
                                            .map(|e| e.list())
                                            .unwrap_or_default(),
                                        m.module,
                                        from,
                                    ),
                                )
                                .await
                                .unwrap_or(PastActivity::CouldNotCheck);
                                // Never blocking while this Safe's balances are being kept fresh anyway.
                                let now = chrono::Utc::now().timestamp();
                                let fresh = saved_unix.is_some_and(|ts| {
                                    now.saturating_sub(ts)
                                        <= crate::portfolio::stale_after_s(settings.mcp.poll_interval_s)
                                });
                                let polling = self
                                    .inner
                                    .poll_status
                                    .lock()
                                    .unwrap()
                                    .get(name)
                                    .is_some_and(|st| {
                                        st.consecutive_failures == 0 && st.last_success_unix.is_some()
                                    });
                                let gap = (got == PastActivity::Refused && !(fresh && polling)).then(|| {
                                    PastActivityGap {
                                        chain: m.chain.clone(),
                                        public_fix: public_list_would_fix(
                                            &m.chain,
                                            &settings
                                                .rpc_urls
                                                .get(&m.chain)
                                                .map(|e| e.list())
                                                .unwrap_or_default(),
                                        ),
                                    }
                                });
                                (Some(got.label()), gap)
                            }
                            None => (None, None),
                        }
                    }
                    _ => (None, None),
                };
                // A range every connection refused, recorded by the sync itself, outranks the
                // one-read probe above (which a node that has the blocks can answer).
                // Readable, but the record has not reached the head its last sync aimed at:
                // "catching up", with how far behind. Never blocking.
                let (past_activity, past_activity_catch_up) =
                    match (past_activity, crate::portfolio::catch_up_progress(&self.inner.indexer, name)) {
                        (Some(label), Some((at, head))) if label == PastActivity::Readable.label() => (
                            Some(CATCHING_UP),
                            Some(crate::portfolio::history_stale::catch_up_health_detail(at, head)),
                        ),
                        (p, _) => (p, None),
                    };
                let (past_activity, past_activity_gap, past_activity_stuck, past_activity_stuck_entry, past_activity_catch_up) =
                    match past_activity_stuck_state(&self.inner.indexer, name, &m.chain, settings) {
                        Some((detail, entry)) => (Some("stuck"), None, Some(detail), Some(entry), None),
                        None => (past_activity, past_activity_gap, None, None, past_activity_catch_up),
                    };
                    // Its own lock, released before the next.
                    let history_start_check = {
                        let g = self.inner.indexer.lock().unwrap();
                        crate::indexer::event_sync::deploy_block_mismatch(&g, name, m)
                    };
                    let older_transfers = {
                        let g = self.inner.indexer.lock().unwrap();
                        crate::bridges::cctp_discover::older_refused_since(&g, name).map(|_| {
                            crate::portfolio::history_stale::older_transfers_health_detail(&m.chain)
                        })
                    };
                    let never_set_up = {
                        let g = self.inner.indexer.lock().unwrap();
                        crate::portfolio::poller::never_set_up(&g, &settings.state_dir(), name, m)
                            .then_some(crate::portfolio::poller::NEVER_SET_UP)
                    };
                    let guardian_move = tokio::time::timeout(
                        left(),
                        crate::guardian_move::read_status(settings, providers, name),
                    )
                    .await
                    .ok()
                    .flatten();
                    MachineHealth {
                    gas_status,
                    guardian_move,
                    name: name.clone(),
                    chain: m.chain.clone(),
                    rpc_configured: settings.rpc_urls.contains_key(&m.chain),
                    rpc_endpoint_count,
                    past_activity,
                    past_activity_gap,
                    past_activity_stuck,
                    past_activity_stuck_entry,
                    past_activity_catch_up,
                    older_transfers,
                    past_balances: None,
                    history_start: crate::indexer::event_sync::history_start_unchecked(
                        &self.inner.indexer.lock().unwrap(),
                        name,
                    )
                    .then_some(HISTORY_START_COULD_NOT_CHECK),
                    history_start_check,
                    core_precompile_probe,
                    dev_rpc_configured: providers.has_dev_rpc(&m.chain),
                    facts_backend,
                    fork,
                    fork_readiness,
                    library_root: lib_root,
                    onchain_root,
                    root_matches,
                    module_enabled,
                    never_set_up,
                    root_state,
                    // The shared sentence carries no tool name — a portal surface
                    // renders it as is — so the one reader who is at a terminal
                    // gets the call appended here rather than everywhere.
                    root_state_note: match root_state {
                    crate::portfolio::RootState::StaleLocalPin => {
                        "Instructions: active on chain, Orbit copy out of date — ask your agent to update it, or update it on the owner page (Settings → Wallet → Orbit configuration), or call finalize_root_update."
                    }
                    other => other.sentence(),
                    },
                    interface_detection,
                    }
            }
        }));
        let (fork_probes, mut machines) = futures::future::join(fork_probes, machines).await;
        let fork_probes: std::collections::HashMap<String, serde_json::Value> =
            fork_probes.into_iter().collect();
        for machine in &mut machines {
            if let Some(readiness) = fork_probes.get(&machine.chain) {
                machine.fork_readiness = Some(readiness.clone());
            }
        }

        // One snapshot for all five fields: reading the cell five times could
        // straddle a refresh and mix the new operator address with the old note.
        #[cfg(feature = "write")]
        let sig = self.signer_state();
        #[cfg(feature = "write")]
        let signer = Some(SignerHealth {
            kind: sig.info.kind.to_string(),
            configured: sig.info.configured,
            wallet_built: sig.wallet.is_some(),
            operator_address: sig.operator_address.map(|a| format!("{:?}", a)),
            note: sig.info.note.clone(),
        });
        #[cfg(not(feature = "write"))]
        let signer: Option<SignerHealth> = None;

        #[cfg(feature = "write")]
        let (tenderly_configured, tenderly_client_ready) =
            (settings.tenderly.is_some(), self.inner.tenderly.is_some());
        #[cfg(not(feature = "write"))]
        let (tenderly_configured, tenderly_client_ready) = (false, false);

        #[cfg(feature = "write")]
        let anvil_path = Some(match crate::writes::fork::resolve_anvil_path(&settings) {
            Ok(p) => p.display().to_string(),
            Err(e) => format!("ERR: {}", e),
        });
        #[cfg(not(feature = "write"))]
        let anvil_path: Option<String> = None;

        // Incomplete-operation counts (never-silent surface) + per-service heartbeat
        // ages (liveness). Both build variants: a read-only Orbit still wants to see a
        // wedged service.
        let reliability = {
            let now = chrono::Utc::now().timestamp();
            let op_counts = self
                .inner
                .indexer
                .lock()
                .unwrap()
                .operation_status_counts()
                .unwrap_or_default();
            // As `list_incomplete_operations` counts them; `null` when it can't be read.
            let incomplete =
                crate::reliability::not_sent::open_operations(&self.inner.indexer.lock().unwrap())
                    .ok();
            // Ledger-only age warnings retain the same operation identity and
            // disposition as list_incomplete_operations. Age is not chain evidence.
            let stuck_burns = local_bridge_warnings(
                &self
                    .inner
                    .indexer
                    .lock()
                    .unwrap()
                    .pending_operations()
                    .unwrap_or_default(),
                now,
            );
            let hb_dir = crate::reliability::heartbeat_dir_in(&self.state_dir());
            // A running watchdog from an older Orbit, said under its own entry (not
            // blocking), with the fix.
            let watchdog_version_note = crate::watchdog_runtime::load(&self.state_dir())
                .and_then(|c| c.older_version_note());
            // A watchdog holding the lock outside its declared service.
            #[cfg(feature = "write")]
            let watchdog_supervisor_note =
                crate::watchdog_restart::outside_supervisor_note(&self.state_dir());
            #[cfg(not(feature = "write"))]
            let watchdog_supervisor_note: Option<String> = None;
            // New connections saved, held for the watchdog's restart.
            #[cfg(feature = "write")]
            let watchdog_pending_note =
                crate::watchdog_restart::pending_restart(&self.state_dir()).map(|p| p.note);
            #[cfg(not(feature = "write"))]
            let watchdog_pending_note: Option<String> = None;
            let acting_since = *self.inner.acting_since.read().unwrap();
            let heartbeats: Vec<serde_json::Value> = crate::reliability::SERVICES
                .iter()
                .map(|svc| {
                    let age = crate::reliability::heartbeat_age(&hb_dir, svc, now);
                    let failure = crate::reliability::heartbeat_failure(&hb_dir, svc);
                    // A service not providing its liveness signal is stale whether it went quiet
                    // or never spoke at all; `status` says which.
                    let (status, stale) =
                        heartbeat_status(svc, age, failure.is_some(), acting_since, now);
                    serde_json::json!({
                        "service": svc,
                        "age_s": age,
                        "status": status,
                        "stale": stale,
                        "consecutive_failures": failure.as_ref().map(|(n, _)| *n),
                        // The heartbeat file masks a key through `redact::url`, which keeps the host
                        // for log diagnosis. This is the agent's own answer, so no endpoint at all: a
                        // host alone can identify a private RPC or feed.
                        "last_error": failure.as_ref().map(|(_, e)| crate::redact::no_urls(e)),
                    })
                })
                .map(|mut v| {
                    if v["status"] == "starting" {
                        v["note"] =
                            serde_json::json!(mcp_heartbeat_starting_note(v["age_s"].as_i64()));
                    }
                    if v["service"] == "watchdog"
                        && let Some(note) = &watchdog_version_note
                    {
                        v["version_note"] = serde_json::json!(note);
                        v["fix"] = serde_json::json!("restart_watchdog");
                    }
                    if v["service"] == "watchdog"
                        && let Some(note) = &watchdog_supervisor_note
                    {
                        v["supervisor_note"] = serde_json::json!(note);
                    }
                    if v["service"] == "watchdog"
                        && let Some(note) = &watchdog_pending_note
                    {
                        v["restart_pending_note"] = serde_json::json!(note);
                    }
                    // A read-only build restarts nothing.
                    #[cfg(feature = "write")]
                    if v["service"] == "watchdog"
                        && let Some(note) =
                            crate::watchdog_restart::progress::open_point(&self.state_dir())
                    {
                        v["restart_not_finished_note"] = serde_json::json!(note);
                    }
                    v
                })
                .collect();
            // Deposits or withdrawals not yet checked for loss, Orbit's own and the
            // watchdog's, per Safe, in plain words.
            let loss_check = {
                let machines: Vec<_> = settings
                    .machines
                    .iter()
                    .map(|(n, m)| (n.clone(), m.clone()))
                    .collect();
                let cycle = crate::watchdog_runtime::load(&self.state_dir());
                loss_check_report(
                    &machines,
                    &self.inner.indexer.lock().unwrap(),
                    cycle.as_ref(),
                )
            };
            serde_json::json!({
                "operations_by_status": op_counts,
                "incomplete_operations": incomplete,
                // Nonempty means reconciliation is overdue in local records;
                // this probe has not established destination settlement.
                "unclaimed_cctp_burns": stuck_burns,
                // A Terms acceptance still waiting to reach billing (codes only).
                "terms_acceptance": crate::terms::health_json(&self.state_dir()),
                // Every transfer on its way, in plain words, and who claims it.
                "bridge_transfers": self.bridge_transfers_report(),
                "heartbeat_stale_after_s": crate::reliability::HEARTBEAT_STALE_S,
                "heartbeats": heartbeats,
                "loss_check": loss_check,
                // Each HyperEVM Safe's Hyperliquid account as the watchdog last read
                // it: realized losses in the loss window (counted toward the loss limit
                // when the Safe keeps its accounts in USDC), open positions and the
                // unrealized loss (shown only).
                "hyperliquid_watch": crate::watchdog_runtime::load(&self.state_dir())
                    .map(|c| c.hyperliquid_report())
                    .unwrap_or_default(),
                // How long the background network check has not been able to compare (empty
                // when it always could).
                "network_check_unconfirmed": network_check_unconfirmed_report(
                    &settings,
                    chrono::Utc::now().timestamp(),
                ),
            })
        };

        let mut blocking = self.blocking_entries();
        // A transfer ready to claim that nothing running will claim.
        if let Some(row) = reliability["bridge_transfers"].as_array().and_then(|rows| {
            rows.iter().find(|r| {
                // A held claim says why in its row (a paused network has its
                // own entry); only "nobody will claim it" blocks.
                r["state"] == "ready_to_claim"
                    && r.get("held_by").is_none()
                    && matches!(
                        r["claimed_by"].as_str(),
                        Some("next_start" | "cannot_claim")
                    )
            })
        }) {
            blocking.push(serde_json::json!({
                "what": "bridge_claim",
                "status": "waiting",
                "consequence": format!(
                    "A transfer is ready to claim. {}",
                    row["claimed_by_words"].as_str().unwrap_or_default()
                ),
                "remedy": row["next"],
            }));
        }
        // A saved config that is not in effect in this process.
        blocking.extend(self.config_blocking_entries());
        // A watchdog that ran here and stopped (a restart, a restore) is said
        // plainly, with how to start it again.
        // A record that doesn't name its process (an older watchdog's, or a start the system
        // wouldn't give) can't say it stopped: that is said as can't tell, never as stopped.
        #[cfg(feature = "write")]
        let off = crate::watchdog_autostart::turned_off_words(&settings.state_dir());
        #[cfg(not(feature = "write"))]
        let off: Option<String> = None;
        if let Some(off) = off {
            blocking.push(serde_json::json!({
                "what": "watchdog",
                "status": "stopped",
                "turned_off": true,
                "consequence": format!("{off}, so actions aren't watched for loss and nothing can pause a Safe in an emergency."),
                "remedy": "when the user wants it on again, call prepare_watchdog for each Safe; it starts the watchdog again",
            }));
        } else if let Some(c) = crate::watchdog_runtime::load(&settings.state_dir()) {
            if c.stopped() {
                blocking.push(serde_json::json!({
                    "what": "watchdog",
                    "status": "stopped",
                    "last_cycle_unix": c.observed_unix,
                    "consequence": "Protection isn't running, so actions aren't watched for loss and nothing can pause a Safe in an emergency.",
                    "remedy": "call prepare_watchdog for each Safe; it starts the watchdog again",
                }));
            } else if !c.live() {
                blocking.push(serde_json::json!({
                    "what": "watchdog",
                    "status": "cant_tell",
                    "last_cycle_unix": c.observed_unix,
                    "consequence": WATCHDOG_CANT_TELL,
                    "remedy": "call prepare_watchdog for each Safe; it starts the watchdog if it isn't running and never starts a second one",
                }));
            }
        }
        // A paused network is said, with the failed read.
        blocking.extend(network_pause_report(&settings));
        // Orbit's own pause is said where the agent looks first.
        let execution_paused = self.agent_paused();
        if let Some(entry) = agent_pause_entry(execution_paused) {
            blocking.push(entry);
        }
        // The database check from the first start of this build (run again here only
        // while it reports damage, so a repair clears it).
        if let Some(damage) =
            crate::indexer::integrity::current_damage(&self.inner.indexer.lock().unwrap())
        {
            blocking.push(serde_json::json!({
                "what": "position_database",
                "status": "damaged",
                "consequence": damage,
                "remedy": if damage.contains(crate::indexer::integrity::REPAIR_COMMAND) {
                    format!(
                        "stop Orbit, then run `{}` (it keeps the damaged file as a backup); see {}",
                        crate::indexer::integrity::REPAIR_COMMAND,
                        crate::indexer::integrity::REPAIR_GUIDE
                    )
                } else {
                    format!(
                        "stop Orbit, keep a copy of the file and change nothing; see {}",
                        crate::indexer::integrity::REPAIR_GUIDE
                    )
                },
            }));
        }
        // Unused space in the history file, said only when it is larger than the
        // space in use (never compacted automatically: it would slow host loading).
        // Doctor always shows the facts.
        let position_database = self
            .inner
            .indexer
            .lock()
            .unwrap()
            .file_space()
            .ok()
            .and_then(|(size, free)| {
                crate::indexer::integrity::space_words(size, free).map(|note| {
                    serde_json::json!({
                        "file_bytes": size,
                        "unused_bytes": free,
                        "note": note,
                    })
                })
            });
        // An empty state folder is said, never read as "nothing set up".
        if let Some(sentence) = crate::settings::no_setup_found(&settings.state_dir()) {
            blocking.push(serde_json::json!({
                "what": "state_dir",
                "status": "no_setup_found",
                "path": settings.state_dir(),
                "consequence": sentence,
                "remedy": format!(
                    "set {} to the folder that holds your Orbit setup, or continue with a new setup",
                    crate::settings::STATE_DIR_ENV
                ),
            }));
        }
        // A price route the last setup check found not set the way a package
        // declares is said here too, so health agrees with it.
        for name in settings.machines.keys() {
            if let Some(entry) = feed_route_health_entry(name, &self.feed_route_findings(name)) {
                blocking.push(entry);
            }
        }
        // DIA-3417: orders on a Safe's Hyperliquid account that Orbit didn't send.
        let (hl_blocking, hyperliquid) = crate::hl_monitor::health(&settings.state_dir());
        blocking.extend(hl_blocking);
        let gaps: Vec<PastActivityGap> = machines
            .iter_mut()
            .filter_map(|m| m.past_activity_gap.take())
            .collect();
        blocking.extend(past_activity_report(&gaps));
        blocking.extend(
            machines
                .iter_mut()
                .filter_map(|m| m.past_activity_stuck_entry.take()),
        );
        #[cfg(feature = "write")]
        let fork_backend = {
            let (rows, more) = fork_backend_report(&settings);
            blocking.extend(more);
            Some(rows)
        };
        #[cfg(not(feature = "write"))]
        let fork_backend: Option<Vec<serde_json::Value>> = None;
        // Signed rules that carry a value a new proposal would refuse keep working;
        // the user is told plainly, never blocked.
        #[cfg(feature = "write")]
        let rules_advisories: Vec<serde_json::Value> = settings
            .machines
            .keys()
            .filter_map(|name| {
                // Per-chain rules valid only in WALLED mode too.
                let (m, _) = crate::pipeline::governing_mandate(&pipeline, name, "OPEN")
                    .or_else(|| crate::pipeline::governing_mandate(&pipeline, name, "WALLED"))?;
                crate::policy::mandate::unworkable_advisory(
                    m.effective_review().as_ref(),
                    m.circuit_breaker.as_ref(),
                )
                .map(|note| serde_json::json!({"safe": name, "note": note}))
            })
            .collect();
        #[cfg(not(feature = "write"))]
        let rules_advisories: Vec<serde_json::Value> = Vec::new();
        // A Safe whose loss check can't read older balances says so beside its
        // past_activity.
        mark_past_balances(&mut machines, &reliability["loss_check"]);
        let resp = HealthCheckResp {
            version: crate::BUILD_IDENTITY,
            build: if cfg!(feature = "write") {
                "read-write".into()
            } else {
                "read-only".into()
            },
            paths: crate::settings::ResolvedPaths::of(&settings),
            blocking,
            execution_paused,
            config: self.config_health(),
            connections_not_used: self.connections_not_used(),
            position_database,
            instance: self.instance_report(),
            mode: format!("{:?}", settings.mcp.mode),
            compose: crate::compose::transpile::readiness(&settings),
            signer,
            tenderly_configured,
            tenderly_client_ready,
            anvil_path,
            fork_backend,
            packages_needing_recheck: self.installs_needing_recheck(&settings),
            module_sources: settings.module_sources_report(),
            reliability,
            machines,
            rpc_usage: self.rpc_usage_report(),
            feeds: self.feed_health(chrono::Utc::now().timestamp()),
            #[cfg(feature = "write")]
            renewal: super::renewal_watch::health_view(&settings.state_dir()),
            #[cfg(not(feature = "write"))]
            renewal: None,
            rules_advisories,
            hyperliquid,
        };
        // `detail: true`: the whole answer, exactly as before. By default the short one: the same
        // fields in the same order, with the parts that only repeat "all fine" left out and named
        // in `left_out`.
        let text = if args.detail == Some(true) {
            json_pretty(&resp)
        } else {
            super::health_short::short_answer(&resp)
        };
        Ok(CallToolResult::success(vec![Content::text(text)]))
    }

    #[tool(
        description = "READ. Checks a paused network again now. When live actions on a network are paused because Orbit found your network connection disagreeing with its own connections (`network_paused`), this re-reads, at one block on both sides, every value the pause is about and removes each that now agrees (or that no longer exists on either side, such as a closed position). The pause lifts once nothing is left. No signature, nothing is sent. Omit `chain` to check every paused network. Returns, per Safe, whether its pause lifted and how many values still disagree or could not be read."
    )]
    pub(crate) async fn recheck_network_pause(
        &self,
        Parameters(args): Parameters<RecheckNetworkPauseArgs>,
    ) -> Result<CallToolResult, McpError> {
        let settings = self.settings();
        let state_dir = settings.state_dir();
        let tuning = crate::onboard::reference_reads::Tuning::from_fork(&settings.fork);
        let mut rows = Vec::new();
        // An unreadable record is set aside and replaced by one that pauses every
        // configured network (closed markers), then checked again at once below; a
        // link is refused, never followed.
        // Every Safe any Orbit process on this state folder may run: the config on
        // disk joined with this process's. Unreadable on disk: the reset is refused
        // and the unreadable record stays (fail closed).
        // A session configured only through the environment has no config file; a
        // missing file is an empty list on disk (this process's Safes still come from
        // memory). A file that exists but can't be read, or a path we can't even look
        // at, still refuses.
        let config_path = settings.config_path();
        let on_disk = match std::fs::symlink_metadata(&config_path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(_) => Err(()),
            Ok(_) => crate::settings::Settings::load_allowing_no_safes_from(&config_path)
                .map(|disk| disk.machines.into_values().collect::<Vec<_>>())
                .map_err(|_| ()),
        };
        let (moved_aside, reset_refused) = match on_disk {
            Err(()) => (
                None,
                Some("the saved settings could not be read, so nothing was reset".to_string()),
            ),
            Ok(disk) => {
                let mut configured: Vec<(String, Address)> = settings
                    .machines
                    .values()
                    .chain(disk.iter())
                    .filter(|m| !m.safe.is_zero())
                    .map(|m| (m.chain.clone(), m.safe))
                    .collect();
                configured.sort();
                configured.dedup();
                match crate::onboard::reference_rpc::reset_unreadable_record(
                    &state_dir,
                    &configured,
                ) {
                    Ok(aside) => (aside, None),
                    Err(why) => (None, Some(why)),
                }
            }
        };
        // After a reset every network is paused, so every one is checked.
        let only_chain = if moved_aside.is_some() {
            None
        } else {
            args.chain.clone()
        };
        let mut chains: std::collections::BTreeSet<String> = args.chain.iter().cloned().collect();
        // A Safe that is not rechecked is a row with a plain reason, never dropped.
        let skipped = |name: &str, chain: &str, reason: &str| serde_json::json!({"safe": name, "chain": chain, "reason": reason});
        for (name, cfg) in &settings.machines {
            if only_chain.as_deref().is_some_and(|c| c != cfg.chain) || cfg.safe.is_zero() {
                continue;
            }
            chains.insert(cfg.chain.clone());
            if crate::onboard::reference_rpc::divergence(&state_dir, &cfg.chain).as_deref()
                == Some(crate::onboard::reference_rpc::UNREADABLE_RECORD)
            {
                let mut row = skipped(name, &cfg.chain, "unreadable_record");
                if let Some(why) = &reset_refused {
                    row["reset_refused"] = serde_json::json!(why);
                }
                rows.push(row);
                continue;
            }
            if crate::onboard::reference_rpc::pause_facts(&state_dir, &cfg.chain, cfg.safe)
                .is_empty()
            {
                rows.push(skipped(name, &cfg.chain, "nothing_to_recheck"));
                continue;
            }
            let endpoints = settings
                .rpc_urls
                .get(&cfg.chain)
                .map(|e| e.list())
                .unwrap_or_default();
            let Ok(provider) = crate::chain::provider_from_endpoints(&endpoints, "rpc_urls") else {
                rows.push(skipped(name, &cfg.chain, "connection_unavailable"));
                continue;
            };
            let balances = self
                .inner
                .indexer
                .lock()
                .unwrap()
                .latest_snapshot(name)
                .ok()
                .flatten()
                .map(|r| r.balances_json);
            let operator = cfg.read_operator(self.signer_operator());
            // What the Safe holds, from its library: `Some(None)` holds no accounting
            // position; `None` is not known.
            let positions = self.libraries().get(name).map(|lib| {
                crate::portfolio::confirmed_nav::NavInputs::gather(
                    &self.inner.indexer,
                    name,
                    cfg,
                    lib,
                    operator,
                    &settings,
                )
                .batch
            });
            let (configured, module, safe) = (provider.clone(), cfg.module, cfg.safe);
            let report = crate::onboard::reference_rpc::recheck_pause(
                &state_dir,
                &cfg.chain,
                &provider,
                &endpoints,
                cfg.safe,
                cfg.module,
                // The operator the action paths read with.
                operator,
                balances.as_deref(),
                positions,
                tuning,
                move |reference, block| async move {
                    #[cfg(feature = "write")]
                    {
                        crate::pipeline::core_perp::full_core_reread(
                            &configured,
                            &reference,
                            module,
                            safe,
                            block,
                        )
                        .await
                    }
                    #[cfg(not(feature = "write"))]
                    {
                        let _ = (configured, reference, module, safe, block);
                        false
                    }
                },
            )
            .await;
            rows.push(serde_json::json!({
                "safe": name,
                "chain": cfg.chain,
                "lifted": report.lifted,
                "values_cleared": report.cleared,
                "values_left": report.left,
                "could_not_check": report.unavailable,
            }));
        }
        // Whether a pause is recorded for these networks after the recheck (an
        // unreadable record counts as paused, as in health_check), counting the
        // configured Safes as the send gate does.
        let paused = chains.iter().any(|chain| {
            crate::onboard::reference_rpc::divergence_among(
                &state_dir,
                chain,
                Some(&crate::onboard::reference_rpc::configured_safe_addresses(
                    &settings, chain,
                )),
            )
            .is_some()
        });
        let next = if !paused {
            "Nothing on these networks is paused now; simulate the action again."
        } else {
            "A value still disagrees or could not be read. Run this again in a moment; if it keeps disagreeing, use a network connection from a provider you trust."
        };
        let mut out = serde_json::json!({
            "rechecked": rows,
            "still_paused": paused,
            "next": next,
        });
        // Agent-only detail, kept for support.
        if let Some(aside) = moved_aside {
            out["unreadable_record_moved_to"] = serde_json::json!(aside.display().to_string());
        }
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &out,
        ))]))
    }

    #[tool(
        description = "READ. **Do NOT run this before every action** — `execute_action` self-gates on exactly the requirements its own call needs, so a pre-flight `verify_setup` is redundant latency (it is ~10-25× the reads). Use it for onboarding, after executing a setup batch, and to troubleshoot a refusal. Reports its own cost (`verification_cost`: probes, waves, duration). Verifies a safe's on-chain setup against what the loaded rootfile (and mandate, on write builds) require: root match, mode, pause/suspension, operator/guardian, feed routes for every rootfile token, swapper targets, the LOCAL adapter→swapperId mapping every declared swapper needs (a swap needs both halves; the missing config line is reported with the id read off the module, and it is a config edit, not a transaction), and — per configured bridge intent — encoder, route, recipient whitelist, loss cap, and destination-Safe consistency. Every gap is classified by fixer (safe_owner | makina | curator | provider) with exact params and destination. Read failures report as `unverified`, never `missing`. Omit `safe` to verify all safes. Strictly read-only."
    )]
    pub(crate) async fn verify_setup(
        &self,
        Parameters(args): Parameters<VerifySetupArgs>,
    ) -> Result<CallToolResult, McpError> {
        let settings = self.settings();
        let libraries = self.libraries();
        let providers = self.providers();
        let single = args.machine.is_some();
        let targets: Vec<String> = match args.machine {
            Some(m) => {
                let _ = self.machine_cfg(&m)?;
                vec![m]
            }
            None => settings.machines.keys().cloned().collect(),
        };
        let mut reports = Vec::new();
        for name in &targets {
            // Snapshot-consistent lookup: `targets` was built from this same
            // `settings` snapshot, but never assume a panic path is safe —
            // report a clean error instead of `.expect()`.
            let Some(mut cfg) = settings.machines.get(name).cloned() else {
                return Err(McpError::invalid_params(
                    format!("unknown machine `{name}`"),
                    None,
                ));
            };
            let deployment =
                crate::onboard::quick_setup::Store::new(settings.state_dir().join("quick-setup"))
                    .get(
                        &cfg.chain,
                        crate::onboard::quick_setup::QuickSetupState::ModuleDeployed,
                    )
                    .map_err(|e| {
                        McpError::invalid_params(
                            crate::redact::scrub(&format!(
                                "Cannot read deployment requirements: {e}"
                            )),
                            None,
                        )
                    })?;
            if deployment.as_ref().is_some_and(|r| {
                r.actual == Some(cfg.module)
                    && r.detail
                        .get(crate::chain::module_factory::WALLED_RECEIPT_KEY)
                        .is_some_and(|v| v == "WALLED")
            }) {
                cfg.expected_operating_mode = Some("WALLED".into());
                let provider = providers.get(&cfg.chain).map_err(|e| {
                    McpError::invalid_params(crate::redact::scrub(&e.to_string()), None)
                })?;
                crate::chain::module_factory::verify_walled(provider, cfg.module)
                    .await
                    .map_err(|e| McpError::invalid_params(crate::redact::scrub(&e), None))?;
            }
            // No library is the unrooted state, not an internal error: it names the way
            // out rather than reading as a broken install. An unrooted safe carries an
            // empty placeholder library rather than no entry, so this keys on that.
            let unrooted_why = libraries
                .get(name)
                .filter(|l| l.is_placeholder())
                .map(|_| {
                    self.inner
                        .unrooted
                        .read()
                        .unwrap()
                        .get(name)
                        .cloned()
                        .unwrap_or_else(|| "no rootfile configured".to_string())
                })
                .or_else(|| {
                    libraries
                        .get(name)
                        .is_none()
                        .then(|| "no instruction library loaded for this safe".to_string())
                });
            // An unrooted Safe whose installed packages declare no positions on this
            // chain is finished, not stalled; the checks below (feed route, caps,
            // authorizations) still run. `probe.rs`'s `RootMatches` arm answers
            // `out_of_scope` with "this safe deliberately has no instruction root" when
            // the library is a placeholder and no rootfile is configured.
            let configuration_only = crate::chain::chain_id_for(&cfg.chain).is_some_and(|id| {
                let plan =
                    crate::onboard::setup_plan::resolve(&self.settings().state_dir(), &cfg.chain)
                        .ok()
                        .flatten();
                crate::packages::configuration_only(
                    &crate::packages::setup_scoped(
                        &self.inner.packages.list(name).unwrap_or_default(),
                        plan.as_ref().map(|p| p.package_ids.as_slice()),
                        cfg.rootfile.is_some(),
                    ),
                    id,
                )
            });
            if let Some(why) = unrooted_why.filter(|_| !configuration_only) {
                // First sitting without corridor packages: incomplete.
                // Corridor packages installed but no root: compose now.
                // Paid sitting leftover: the compose-after-mandate way-out.
                #[cfg(feature = "write")]
                let (working_kit, corridor_in) = {
                    use crate::onboard::corridor;
                    let installed = self.inner.packages.list(name).unwrap_or_default();
                    let venue = corridor::selection_requires_mandate(
                        installed.iter().map(|p| &p.manifest),
                        &self.fleet_chain_ids(),
                    );
                    let corridor_in = self
                        .onboarding_package_readiness(name)
                        .is_ok_and(|r| r.ready);
                    // First sitting is starter-kit + basic-ops, not yield.
                    // basic-ops is paid-entitled; that must not flip this into
                    // the compose leftover.
                    (!venue, corridor_in)
                };
                #[cfg(not(feature = "write"))]
                let (working_kit, corridor_in) = (false, false);
                // The owner's approval may already be out: nothing is prepared a second time.
                #[cfg(feature = "write")]
                let approval_prepared = super::finalize_setup::first_setup_prepared(
                    &self.settings().state_dir(),
                    name,
                    &cfg,
                );
                #[cfg(not(feature = "write"))]
                let approval_prepared = false;
                let no_safe_yet = crate::onboard::context::is_placeholder(&cfg);
                reports.push(if no_safe_yet || approval_prepared {
                    crate::setup::unrooted_setup_under_way_report(
                        name,
                        &cfg.chain,
                        &why,
                        approval_prepared && !no_safe_yet,
                    )
                } else if working_kit && !corridor_in {
                    crate::setup::unrooted_first_sitting_incomplete_report(name, &cfg.chain, &why)
                } else if working_kit {
                    crate::setup::unrooted_working_kit_report(name, &cfg.chain, &why)
                } else {
                    crate::setup::unrooted_report(name, &cfg.chain, &why)
                });
                continue;
            }
            let Some(lib) = libraries.get(name) else {
                unreachable!("the unrooted branch above covers the None case")
            };
            let mut reqs = crate::setup::requirements::derive(
                name,
                &cfg,
                lib,
                &settings,
                self.signer_operator(),
            );
            // Installed packages declare their runtime requirements
            // (runtime_requirements[] + bridges[].requirements[]); the inference-based
            // checks above stay on as the safety net, and an inferred-but-undeclared need
            // becomes a package-quality warning.
            let installed = self.inner.packages.list(name).unwrap_or_default();
            let mut package_warnings = Vec::new();
            let mut scope: std::collections::BTreeSet<alloy::primitives::Address> =
                Default::default();
            // The root's own priced tokens, and the installed packages not in the root
            // yet, whose routes are pending rather than missing.
            let root_tokens = crate::instructions::feed_required_tokens(lib.iter());
            let mut awaiting_compose: std::collections::BTreeSet<String> = Default::default();
            if let Some(chain_id) = crate::chain::chain_id_for(&cfg.chain) {
                // Which of each package's bridge sections this module uses.
                let registry = crate::bridges::selection::BridgeScope::for_machine(
                    &providers, &cfg, &installed,
                )
                .await;
                awaiting_compose = crate::setup::requirements::packages_awaiting_compose(
                    &installed,
                    chain_id,
                    &lib.rooted_position_ids().into_iter().collect(),
                );
                // Unscoped on purpose: this warns about manifest quality (a need the rootfile
                // has that no package declared), so narrowing it to the root's tokens would
                // hide the gaps it exists to find.
                let declared = crate::setup::requirements::derive_declared(
                    chain_id, &installed, None, &registry,
                );
                package_warnings = crate::setup::requirements::package_quality_warnings(
                    &reqs, &declared, &installed, chain_id, lib,
                );
                // Lanes a package declares get a recipient check even with no bridge_intent,
                // using Orbit's own documented resolution.
                let recipients = crate::setup::requirements::derive_bridge_recipients(
                    &cfg, &settings, &installed, chain_id, &reqs, &registry,
                );
                reqs.extend(declared);
                reqs.extend(recipients);
                // One token, one verdict: where a package declares the route,
                // conformance against that declaration decides it, and the
                // weaker "is anything registered?" line does not also appear.
                crate::setup::requirements::drop_inferred_routes_that_are_declared(&mut reqs);
                // The same scope predicate the batch uses. Derivation stays unscoped so
                // manifest-quality gaps remain visible; a requirement Orbit deliberately
                // declines to act on does not count against `ready`.
                scope = crate::setup::requirements::intended_tokens(
                    root_tokens.clone(),
                    &installed,
                    chain_id,
                    &registry,
                );
                // A lane a package offers that the module cannot perform. Not a readiness
                // failure (no intent is configured), but not silence either.
                if let Ok(p) = providers.get(&cfg.chain) {
                    package_warnings.extend(
                        crate::setup::probe::dormant_bridge_capabilities(
                            p, &cfg, &installed, chain_id, &registry,
                        )
                        .await,
                    );
                }
            }
            let (mut checks, cost) = crate::setup::probe::run_checks_with_stats(
                &providers, &settings, name, &cfg, lib, &reqs,
            )
            .await;
            // Mark, never hide: an out-of-scope requirement stays in the report with its
            // real status and its reason, and stops being scored. `reqs` and `checks` are
            // index-parallel by construction (run_checks emits one check per requirement,
            // in order). The probe's own out-of-scope verdict stands (for example
            // `root_matches` on a Safe that is unrooted by configuration); the feed-route
            // predicate only adds reasons and must not erase one.
            if !installed.is_empty() {
                for (req, check) in reqs.iter().zip(checks.iter_mut()) {
                    if check.out_of_scope.is_none() {
                        check.out_of_scope = crate::setup::requirements::out_of_scope_reason(
                            req, &scope,
                        )
                        .or_else(|| {
                            crate::setup::requirements::awaiting_compose_reason(
                                req,
                                &root_tokens,
                                &awaiting_compose,
                            )
                        });
                    }
                }
            }
            #[cfg(feature = "write")]
            checks.push(self.mandate_check(name, &cfg, &providers).await);
            // What this cost, per package, read off the tool's own output.
            let mut per_package: BTreeMap<String, usize> = BTreeMap::new();
            for req in &reqs {
                if let crate::setup::requirements::Requirement::Declared { package_id, .. } = req {
                    *per_package.entry(package_id.clone()).or_default() += 1;
                }
            }
            let cost_json = serde_json::json!({
                "requirements": cost.requirements,
                "probes": cost.probes,
                "shared_probes_saved": cost.shared,
                "waves": cost.waves,
                "concurrency": cost.concurrency,
                "duration_ms": cost.duration_ms,
                "declared_per_package": per_package,
                "note": "execute_action self-gates on exactly the requirements its own call \
                         needs — do NOT run verify_setup before each action. This tool is for \
                         onboarding, for after a setup batch, and for troubleshooting a refusal.",
            });
            // A machine with every on-chain requirement green and no market data cannot
            // open a position. Appended before `assemble` so it is scored by the same
            // predicate as everything else; freshness comes from the same
            // `feed_freshness` the `feed_live` stage uses.
            let feed_packages = installed
                .iter()
                .filter(|p| {
                    crate::chain::chain_id_for(&cfg.chain)
                        .and_then(|id| p.manifest.chain_section(id))
                        .is_some_and(|c| c.feed.is_some())
                })
                .count();
            #[cfg(feature = "write")]
            let (fresh, scoped_out) = {
                self.refresh_setup_feeds(name).await;
                (self.feed_freshness(name), None)
            };
            // The read-only build has no policy engine, so it cannot evaluate the
            // mandate's staleness thresholds. Reported and not scored: dropping it would
            // hide the check, and scoring it would make every read-only install
            // permanently not-ready.
            #[cfg(not(feature = "write"))]
            let (fresh, scoped_out) = (
                crate::truth::Tri::unknown("read-only build has no policy engine"),
                Some(
                    "the read-only build cannot evaluate the mandate's staleness thresholds — \
                     install the read-write build to have this scored"
                        .to_string(),
                ),
            );
            if let Some(mut c) = crate::setup::market_data_check(feed_packages, &fresh, scoped_out)
            {
                if let Some(fix) = c.fix.as_mut() {
                    let now = chrono::Utc::now().timestamp();
                    let mut remedies = Vec::new();
                    let mut observations = Vec::new();
                    for pkg in &installed {
                        if !crate::chain::chain_id_for(&cfg.chain)
                            .and_then(|id| pkg.manifest.chain_section(id))
                            .is_some_and(|s| s.feed.is_some())
                        {
                            continue;
                        }
                        let credential_present =
                            self.inner.credentials.resolve_for(pkg, cfg.safe).is_some();
                        let data = self
                            .inner
                            .feed
                            .get(name, &pkg.package_id)
                            .unwrap_or_default();
                        let remedy = if !credential_present {
                            "register this Safe's curator credential through the secure credential flow"
                        } else if data.lapsed.is_some() {
                            "review billing status (HTTP 402); payment requires the owner's authorization"
                        } else if data
                            .last_error
                            .as_deref()
                            .is_some_and(|e| e.contains("401"))
                        {
                            "the existing credential was rejected (HTTP 401); verify its Safe binding and validity"
                        } else {
                            "inspect the fetch error and verified payload coverage/freshness; the credential is already present"
                        };
                        remedies.push(format!("{}: {remedy}", pkg.package_id));
                        observations.push(serde_json::json!({
                            "package_id": pkg.package_id,
                            "credential_present": credential_present,
                            "last_usable_data_age_s": data.age_s(now),
                            // A feed fetch failure carries the request URL verbatim
                            // (`local_connect_last_error`/reqwest's own Display), never redacted
                            // upstream: same key-leak class as the RPC case, so no endpoint reaches the
                            // agent.
                            "last_error": data.last_error.as_deref().map(crate::redact::no_urls),
                            "polled_by_this_process": self.poller_state(name, &pkg.package_id) == "running",
                        }));
                    }
                    fix.action = remedies.join("; ");
                    fix.params = serde_json::json!({"feeds": observations});
                }
                checks.push(c);
            }
            // The emergency stop must be live, not merely configured. Scored beside
            // market-data: both are facts about something running.
            {
                // The settings guard is NOT Send, and the gas floor below
                // awaits — so the guard's life ends with the synchronous reads
                // rather than spanning them.
                let (guardian, cycle) = {
                    let settings = self.inner.settings.read().unwrap();
                    let state_dir = settings.state_dir();
                    (
                        crate::settings::guardian_address_for(&cfg, &state_dir),
                        crate::watchdog_runtime::load(&state_dir),
                    )
                };
                let scope = guardian.as_ref().and_then(|guardian| {
                    crate::chain::chain_id_for(&cfg.chain).map(|chain_id| {
                        crate::watchdog_runtime::Scope {
                            chain_id,
                            safe: cfg.safe,
                            module: cfg.module,
                            guardian: guardian.address,
                        }
                    })
                });
                if let Some(c) = crate::setup::scoped_watchdog_check(
                    guardian.is_some(),
                    scope.as_ref(),
                    cycle.as_ref(),
                    name,
                    chrono::Utc::now().timestamp(),
                ) {
                    checks.push(c);
                }
                // The gas floor, for both keys that broadcast, measured at onboarding rather
                // than at first use. This surface decides `ready`, so a fact only another
                // readiness surface judges would let the two disagree.
                {
                    use crate::setup::GasRole;
                    use crate::truth::Tri;
                    use alloy::providers::Provider;

                    let keys: Vec<(GasRole, Address)> = guardian
                        .map(|g| (GasRole::Guardian, g.address))
                        .into_iter()
                        .chain(
                            cfg.read_operator(self.signer_operator())
                                .map(|op| (GasRole::Operator, op)),
                        )
                        .collect();
                    if !keys.is_empty() {
                        // One gas-price read for both roles: it is a property of the chain, not of
                        // the key, so both floors are priced the same.
                        let price = match self.providers().get(&cfg.chain) {
                            Ok(p) => match p.get_gas_price().await {
                                Ok(w) => Tri::Known(w),
                                Err(e) => Tri::unknown(e.to_string()),
                            },
                            Err(e) => Tri::unknown(format!("no provider for {}: {e}", cfg.chain)),
                        };
                        for (role, address) in keys {
                            // No provider is not an unfunded key.
                            let balance = match self.providers().get(&cfg.chain) {
                                Ok(p) => match p.get_balance(address).await {
                                    Ok(b) => Tri::Known(b),
                                    Err(e) => Tri::unknown(e.to_string()),
                                },
                                Err(e) => {
                                    Tri::unknown(format!("no provider for {}: {e}", cfg.chain))
                                }
                            };
                            if let Some(c) = crate::setup::key_gas_check(
                                role,
                                Some(address),
                                &balance,
                                &price,
                                None,
                            ) {
                                checks.push(c);
                            }
                        }
                    }
                }
            }
            // Reuse the independent on-chain root probe, not a draft file or
            // a locally loaded root that has not been verified against chain.
            let observed_root = reqs
                .iter()
                .zip(checks.iter())
                .any(|(req, check)| {
                    matches!(req, crate::setup::requirements::Requirement::RootMatches)
                        && check.status == crate::setup::CheckStatus::Ok
                        && check.out_of_scope.is_none()
                })
                .then(|| lib.root());
            let mut report = crate::setup::assemble(name, &cfg.chain, checks);
            report.verification_cost = Some(cost_json);
            // Does the on-chain root still correspond to the packages installed now?
            // Reported, never auto-fixed: the root cannot change without a signature, and
            // keeping the current one is legitimate. A first run over pre-existing state
            // reports ProvenanceUnknown, which reads as "cannot verify", never as clean.
            if !installed.is_empty() {
                let prov = crate::packages::root_provenance::load_for_root(
                    &settings.registry_dir(),
                    name,
                    observed_root,
                );
                let drift = crate::packages::root_provenance::compare(prov.as_ref(), &installed);
                if let Some(msg) = crate::packages::root_provenance::describe(&drift) {
                    package_warnings.push(msg);
                }
                report.root_provenance = Some(serde_json::json!({
                    "state": drift,
                    "disposition": "notify",
                }));
            }
            report.package_warnings = package_warnings;
            // Where each package step stands.
            report.activation_steps = Some(self.activation_status(name))
                .filter(|v| v.as_array().is_some_and(|a| !a.is_empty()));
            // The watchdog's total-loss limit, or plainly none.
            #[cfg(feature = "write")]
            {
                report.containment =
                    Some(crate::setup::containment::report(&settings, &providers, name).await);
            }
            // Every owner-destined fix is simulated before delivery, and must fix itself
            // (its own check passes on the forked post-state) or it is refused.
            #[cfg(feature = "write")]
            self.simulate_fixes(name, &cfg, &mut report).await;
            crate::setup::name_the_approval_first(&mut report);
            // Record the verdict: the only production place a `SetupReport` exists, so
            // the only place that can hand the onboarding status a real `ready` to carry.
            // Recorded here rather than at `assemble` so it reflects the report as shipped
            // (`simulate_fixes` can still change a check above this line).
            let verdict =
                crate::setup::Verdict::from_report(&report, chrono::Utc::now().timestamp());
            // Also on disk, with what it covers, so a run made in another process (the
            // CLI) reaches the running Orbit's status. A failed write only means other
            // processes keep their own view.
            let stored = crate::setup::verdict_store::Stored::new(
                crate::setup::verdict_store::Scope {
                    machine: name.to_string(),
                    chain: cfg.chain.clone(),
                    safe: cfg.safe,
                    module: cfg.module,
                    root: lib.root(),
                },
                &verdict,
            );
            if let Err(e) = crate::setup::verdict_store::write(&settings.state_dir(), &stored) {
                tracing::warn!(
                    machine = %name,
                    "could not share the setup verdict with other Orbit processes: {e}"
                );
            }
            self.inner
                .setup_verdicts
                .lock()
                .expect("verdict mutex")
                .insert(name.to_string(), verdict);
            reports.push(report);
        }
        if single {
            let report = reports.remove(0);
            Ok(CallToolResult::success(vec![Content::text(Self::stamped(
                &report,
                &targets[0],
                "explicit",
            ))]))
        } else {
            // Guard the fleet-wide `ready` claim: an empty machine list must
            // never read as "ready" (vacuous `all()` over nothing).
            let ready = !reports.is_empty() && reports.iter().all(|r| r.ready);
            Ok(CallToolResult::success(vec![Content::text(json_pretty(
                &serde_json::json!({
                    "ready": ready,
                    "reports": reports,
                }),
            ))]))
        }
    }

    /// The staged integrations dir if one is already present (explicit
    /// `[compose]`, or a prior compose's `<state>/integrations` checkout), without
    /// cloning. Audit uses this so a package audit never blocks on a network fetch:
    /// absent means the section is unverified, never rejected.
    pub(crate) fn present_integrations(&self) -> Option<String> {
        let settings = self.settings();
        // Audit dry-checks only against an EXPLICIT [compose] whose assets are
        // present — never an auto-clone and never a machine-global checkout,
        // so a package audit is hermetic and can never block on a fetch.
        // Absent ⇒ the section is honestly unverified (compose stages it when
        // the user actually composes).
        settings.compose.as_ref().and_then(|cc| {
            crate::compose::transpile::assets_present(&cc.integrations_dir)
                .then(|| cc.integrations_dir.clone())
        })
    }

    /// `(integrations_dir, ref)` for compose and audit. Honours an explicit
    /// `[compose]` whose assets are present (a deliberate override, logged when its
    /// ref differs from the reviewed one); otherwise stages the reviewed ref into
    /// `<state>/integrations` itself.
    pub(crate) fn staged_integrations(&self) -> crate::Result<(String, String)> {
        let settings = self.settings();
        if let Some(cc) = &settings.compose {
            if crate::compose::transpile::assets_present(&cc.integrations_dir) {
                if cc.integrations_ref != crate::compose::REVIEWED_INTEGRATIONS_REF {
                    tracing::warn!(
                        configured = %cc.integrations_ref,
                        reviewed = %crate::compose::REVIEWED_INTEGRATIONS_REF,
                        "[compose].integrations_ref overrides the reviewed ref (deliberate)"
                    );
                }
                return Ok((cc.integrations_dir.clone(), cc.integrations_ref.clone()));
            }
            // Refuse rather than substitute: auto-staging would discard the configured
            // dir, ref and repo and return the production catalog at the production
            // reviewed ref, while the result reports that ref as the configured one.
            // `assets_present` only checks directory shape. Teaching this arm the
            // configured repo would make Orbit `git clone` a repository named in a config
            // file, so a configured machine gets a refusal and one command; the default
            // machine (no `[compose]` at all) keeps auto-staging.
            let source = crate::compose::configured_source(&settings);
            return Err(crate::Error::Config(format!(
                "[compose] names an integrations checkout at `{dir}`, but that directory is \
                 missing or incomplete (it needs instructions/, blueprints/ and \
                 token-lists/prod-token-list.json). REFUSING to compose: the alternative is to \
                 stage {default} at {reviewed} instead and report that ref as yours, which would \
                 silently compose this machine against a catalog it was never pointed at.\n  \
                 configured source: {source}\n  configured ref:    {git_ref}\n  fix:  git clone \
                 https://github.com/{source} {dir} && git -C {dir} checkout {git_ref}",
                dir = cc.integrations_dir,
                git_ref = cc.integrations_ref,
                default = crate::compose::default_source(),
                reviewed = crate::compose::REVIEWED_INTEGRATIONS_REF,
            )));
        }
        // No `[compose]` at all: nothing is configured, so nothing can be discarded.
        // The default machine stages the reviewed production catalog itself and never
        // learns git exists.
        // This Orbit's state dir, not the process-global `settings::state_dir()`, so a
        // Service built against a scratch directory never stages into the real one.
        let dir = crate::compose::transpile::ensure_integrations(
            &settings.state_dir(),
            crate::compose::REVIEWED_INTEGRATIONS_REF,
        )?;
        Ok((
            dir.to_string_lossy().to_string(),
            crate::compose::REVIEWED_INTEGRATIONS_REF.to_string(),
        ))
    }

    /// Stage the validated selected and retained-root source pins, then
    /// collision-check a union tree. Production stays first so token-lists
    /// come from the reviewed catalog.
    pub(crate) fn union_integrations_for(
        &self,
        by_source: &std::collections::BTreeMap<String, String>,
        production_dir: &str,
        production_ref: &str,
    ) -> crate::Result<(String, String, Option<tempfile::TempDir>)> {
        let default = crate::compose::configured_source(&self.settings());
        let mut staged: Vec<(std::path::PathBuf, String)> = Vec::new();
        // Production first — token-lists / blueprints.
        if let Some(sha) = by_source.get(&default) {
            let dir = if sha == production_ref
                && crate::compose::transpile::assets_present(production_dir)
            {
                std::path::PathBuf::from(production_dir)
            } else {
                crate::compose::transpile::ensure_integrations_for(
                    &self.settings().state_dir(),
                    &default,
                    sha,
                )?
            };
            staged.push((dir, default.clone()));
        }
        for (source, sha) in by_source {
            if source == &default {
                continue;
            }
            let dir = crate::compose::transpile::ensure_integrations_for(
                &self.settings().state_dir(),
                source,
                sha,
            )?;
            staged.push((dir, source.clone()));
        }
        let provenance = by_source
            .iter()
            .map(|(s, sha)| format!("{s}@{sha}"))
            .collect::<Vec<_>>()
            .join("+");
        if staged.len() == 1 {
            return Ok((staged[0].0.display().to_string(), provenance, None));
        }
        let parent = self
            .settings()
            .state_dir()
            .join("integrations")
            .join("_unions");
        std::fs::create_dir_all(&parent)
            .map_err(|e| crate::Error::Config(format!("union staging dir: {e}")))?;
        let work = tempfile::Builder::new()
            .prefix("compile-")
            .tempdir_in(parent)
            .map_err(|e| crate::Error::Config(format!("union staging dir: {e}")))?;
        crate::compose::transpile::merge_instruction_union(work.path(), &staged)?;
        // Caller holds this directory until its compilation is finished.
        Ok((work.path().display().to_string(), provenance, Some(work)))
    }

    /// Mandate readiness: an active mandate valid for the current operating mode,
    /// resolved schema-aware through `governing_mandate`. Presence is a local fact
    /// (mandate_path on disk), so it may be `missing` even when RPC is down; only
    /// the mode read can be unverified, and a mode-dependent verdict without a mode
    /// read is reported unverified, not missing. The decision table is
    /// `mandate_check_verdict`, pure.
    #[cfg(feature = "write")]
    pub(crate) async fn mandate_check(
        &self,
        machine: &str,
        cfg: &crate::settings::MachineConfig,
        providers: &Providers,
    ) -> crate::setup::Check {
        let pipeline = self.pipeline();
        let mode = match providers.get(&cfg.chain) {
            Ok(p) => crate::setup::probe::operating_mode_label(p, cfg.module).await,
            Err(_) => None,
        };
        let governing = match &mode {
            Some(m) => crate::pipeline::governing_mandate(&pipeline, machine, m)
                .map(|(_, stamp)| stamp.summary()),
            None => None,
        };
        let mut check = mandate_check_verdict(
            machine,
            pipeline.mandates.schema_state(),
            pipeline.mandates.current_version_per_chain(machine),
            pipeline.mandates.active_global().map(|g| g.mandate.version),
            mode.as_deref(),
            governing,
        );
        // Free working kit / corridor-only: do not prescribe propose_global_mandate.
        // basic-ops positions are ops (approve/transfer), not venue yield.
        let venue = {
            let installed = self.inner.packages.list(machine).unwrap_or_default();
            crate::onboard::corridor::selection_requires_mandate(
                installed.iter().map(|p| &p.manifest),
                &self.fleet_chain_ids(),
            )
        };
        if !venue
            && check
                .fix
                .as_ref()
                .is_some_and(|f| f.action.contains("propose_global_mandate"))
            && check.detail.contains("no mandate exists")
        {
            check.fix = None;
            check.out_of_scope = Some(crate::onboard::corridor::no_mandate_reason().into());
            check.detail = format!(
                "no mandate on `{machine}` — corridor ops (approve/transfer/swap) do not \
                 require one. Draft one when composing paid yield/borrow."
            );
        }
        check
    }
}

impl Service {
    /// The tokens whose declared feed route this Safe's last `verify_setup` found
    /// not set the way its packages declare, with the packages declaring each.
    /// Carried from that verdict, never re-read, and empty when there is no
    /// verdict inside its usual time limit, the same rule the onboarding status
    /// uses for `setup_ready`.
    pub(crate) fn feed_route_findings(
        &self,
        machine: &str,
    ) -> std::collections::BTreeMap<alloy::primitives::Address, std::collections::BTreeSet<String>>
    {
        let unsatisfied = {
            let Some(v) = self.setup_verdict(machine) else {
                return Default::default();
            };
            let age = chrono::Utc::now().timestamp().saturating_sub(v.at_unix);
            if !(0..=crate::setup::VERDICT_TTL_S).contains(&age) {
                return Default::default();
            }
            v.unsatisfied
        };
        let settings = self.settings();
        let Some((chain_id, cfg)) = settings
            .machines
            .get(machine)
            .and_then(|cfg| Some((crate::chain::chain_id_for(&cfg.chain)?, cfg)))
        else {
            return Default::default();
        };
        let installed = self.inner.packages.list(machine).unwrap_or_default();
        // The verdict being read back was derived after verify_setup read
        // this module's registry.
        crate::setup::requirements::unsatisfied_declared_feed_routes(
            &unsatisfied,
            &installed,
            chain_id,
            &crate::bridges::selection::BridgeScope::cached(cfg),
        )
    }
}

/// The packages named in a set of findings, once each, in order.
fn finding_packages(
    findings: &std::collections::BTreeMap<
        alloy::primitives::Address,
        std::collections::BTreeSet<String>,
    >,
) -> Vec<String> {
    let all: std::collections::BTreeSet<&String> = findings.values().flatten().collect();
    all.into_iter().cloned().collect()
}

/// The plain sentence every surface uses for these findings.
pub(crate) fn feed_route_findings_sentence(
    findings: &std::collections::BTreeMap<
        alloy::primitives::Address,
        std::collections::BTreeSet<String>,
    >,
) -> Option<String> {
    if findings.is_empty() {
        return None;
    }
    let n = findings.len();
    let packages = finding_packages(findings);
    Some(format!(
        "Orbit's last setup check found {n} price {} not set the way {} {}, so this Safe isn't \
         ready yet. Your next permissions update sets {}.",
        if n == 1 { "route" } else { "routes" },
        packages.join(", "),
        if packages.len() == 1 { "asks" } else { "ask" },
        if n == 1 { "it" } else { "them" },
    ))
}

/// The `health_check.blocking` entry for one Safe's findings.
pub(crate) fn feed_route_health_entry(
    machine: &str,
    findings: &std::collections::BTreeMap<
        alloy::primitives::Address,
        std::collections::BTreeSet<String>,
    >,
) -> Option<serde_json::Value> {
    let consequence = feed_route_findings_sentence(findings)?;
    Some(serde_json::json!({
        "what": "feed_routes",
        "safe": machine,
        "status": "differs_from_package",
        "tokens": findings.keys().map(|t| t.to_checksum(None)).collect::<Vec<_>>(),
        "packages": finding_packages(findings),
        "consequence": consequence,
        "remedy": format!("call verify_setup for {machine}; its fixes list the owner step that sets these routes"),
    }))
}

/// Per Safe, the deposits or withdrawals not yet checked for loss, in plain
/// words. Orbit's own count is every action it recorded as not yet checked (on
/// hold or not), until it is measured or the owner lifts it. The watchdog's is
/// the count its last cycle reported for this Safe; `null` when the running
/// watchdog does not report one.
pub(crate) fn loss_check_report(
    machines: &[(String, crate::settings::MachineConfig)],
    store: &crate::indexer::IndexerStore,
    cycle: Option<&crate::watchdog_runtime::Cycle>,
) -> Vec<serde_json::Value> {
    machines
        .iter()
        .map(|(name, cfg)| {
            // (retried by Orbit, may never clear by itself, only the owner)
            let orbit = store.bleed_observations_since(name, 0).map(|rows| {
                let mut kinds = (0usize, 0usize, 0usize);
                for r in rows.iter().filter(|r| r.kind == "unmeasured") {
                    let d: serde_json::Value =
                        serde_json::from_str(&r.detail_json).unwrap_or_default();
                    if d["owner_reset_only"] == true {
                        kinds.2 += 1;
                    } else if d["remeasure_only"] == true {
                        kinds.1 += 1;
                    } else {
                        kinds.0 += 1;
                    }
                }
                kinds
            });
            // Orbit's own actions the module checked on chain, on an RPC whose past-block
            // reads the loss check cannot trust, with the module's caps (from the latest
            // such record) for the note, and any hold kept because a loss limit is 100%
            // or more. The two describe the same limit, so only the more recent record
            // speaks (rows come oldest first): a 100% note never sits beside an older
            // record's "0.50%". Counts are unaffected.
            let (on_chain, caps, unbounded) =
                store
                    .bleed_observations_since(name, 0)
                    .map_or((0, None, None), |rows| {
                        let mut caps = None;
                        let mut unbounded = None;
                        let mut n = 0;
                        for r in &rows {
                            let d: serde_json::Value =
                                serde_json::from_str(&r.detail_json).unwrap_or_default();
                            if r.kind == crate::chain::block_tags::CHECKED_ON_CHAIN {
                                // What a connection has measured since isn't one any more.
                                if d[crate::chain::block_tags::MEASURED_LATER] != true {
                                    n += 1;
                                }
                                let read = |k: &str| {
                                    d[k].as_str()
                                        .and_then(|v| v.parse::<alloy::primitives::U256>().ok())
                                };
                                if let (Some(i), Some(dc)) =
                                    (read("max_increase_loss_bps"), read("max_decrease_loss_bps"))
                                {
                                    caps = Some((i, dc));
                                    unbounded = None;
                                }
                            } else if r.kind == "unmeasured"
                                && let Some(reason) = d["reason"].as_str()
                            {
                                // Only one of Orbit's own fixed sentences is
                                // shown, never text copied from the record (it
                                // may carry a provider's message).
                                if let Some(note) =
                                    crate::chain::position_value::UNBOUNDED_CAP_NOTES
                                        .iter()
                                        .find(|n| reason.contains(**n))
                                {
                                    unbounded = Some((*note).to_string());
                                    caps = None;
                                }
                            }
                        }
                        (n, caps, unbounded)
                    });
            let watchdog = cycle.and_then(|c| {
                let chain_id = crate::chain::chain_id_for(&cfg.chain)?;
                c.unmeasured.as_ref()?.iter().find(|u| {
                    u.scope.chain_id == chain_id
                        && u.scope.safe == cfg.safe
                        && u.scope.module == cfg.module
                })
            });
            let mut notes = Vec::new();
            match &orbit {
                Ok((0, 0, 0)) => {}
                Ok((retried, stuck, owner)) => {
                    if *retried > 0 {
                        notes.push(format!(
                            "Orbit has not yet been able to check {retried} deposit or withdrawal \
                             action(s) on this Safe for loss. It checks them again by itself."
                        ));
                    }
                    if *stuck > 0 {
                        notes.push(format!(
                            "{stuck} deposit or withdrawal action(s) on this Safe could not be \
                             checked because something left the Safe that Orbit cannot value. \
                             Orbit checks again before each new action, but this may never \
                             succeed by itself: you can lift the hold by telling your agent to \
                             clear it, or with \"Lift the hold\" on your owner page."
                        ));
                    }
                    if *owner > 0 {
                        notes.push(format!(
                            "{owner} deposit or withdrawal action(s) on this Safe did not match \
                             what was checked before it was sent. Only you can lift this: tell your \
                             agent to clear it, or use \"Lift the hold\" on your owner page."
                        ));
                    }
                    notes.push("Taking money out is never blocked.".into());
                }
                Err(_) => notes
                    .push("Orbit could not read its own loss check records for this Safe.".into()),
            }
            if on_chain > 0 {
                notes.push(format!(
                    "{on_chain} deposit or withdrawal action(s): {}",
                    lower_first(crate::chain::block_tags::CHECKED_ON_CHAIN_NOTE)
                ));
                if let Some((increase, decrease)) = caps {
                    notes.push(crate::chain::block_tags::aggregation_note(
                        increase, decrease,
                    ));
                }
            }
            if let Some(note) = unbounded {
                notes.push(note);
            }
            match watchdog {
                // The watchdog's note is whole sentences of its own, so it follows as
                // sentences, never after a colon.
                Some(w) if w.count > 0 => notes.push(format!(
                    "The watchdog could not check {} deposit or withdrawal action(s) on this \
                     Safe exactly. {}",
                    w.count,
                    as_sentences(&w.note)
                )),
                // Nothing open, but the watchdog reads this Safe over a connection without
                // past blocks; say so as get_watchdog_settings does. Orbit's own fixed
                // sentence only.
                Some(w) if w.note.starts_with(crate::chain::block_tags::NO_HISTORY) => {
                    notes.push(crate::chain::block_tags::NO_HISTORY.to_owned())
                }
                _ => {}
            }
            serde_json::json!({
                "safe": name,
                "orbit_unchecked": orbit.as_ref().ok().map(|(a, b, c)| a + b + c),
                "watchdog_unchecked": watchdog.map(|w| w.count),
                "note": (!notes.is_empty()).then(|| notes.join(" ")),
            })
        })
        .collect()
}

/// Text that reads as whole sentences: trimmed, ending in one full stop.
fn as_sentences(text: &str) -> String {
    let text = text.trim().trim_end_matches('.').trim_end();
    format!("{text}.")
}

/// A sentence continued after a colon: its first letter in lower case.
fn lower_first(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_lowercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod loss_check_report_tests {
    use super::*;
    use crate::watchdog_runtime::{Cycle, Scope, ScopeUnmeasured};

    fn machine(safe: u8) -> crate::settings::MachineConfig {
        let mut cfg = crate::setup::requirements::tests_support::demo_settings_dead_rpc().machines
            ["demo"]
            .clone();
        cfg.chain = "base".into();
        cfg.safe = Address::repeat_byte(safe);
        cfg.module = Address::repeat_byte(safe + 1);
        cfg
    }

    fn cycle(unmeasured: Option<Vec<ScopeUnmeasured>>) -> Cycle {
        Cycle {
            unhealthy_since: None,
            version: None,
            pid: 1,
            process_start: None,
            config_digest: "x".into(),
            scope_reload_version: None,
            local_settings_version: None,
            restart_hold_version: None,
            held_revision: None,
            scopes: vec![],
            observed_unix: 0,
            healthy: true,
            error: None,
            healthy_scopes: None,
            unmeasured,
            scope_status: None,
        }
    }

    /// Every unmeasured action is visible in plain words, Orbit's own and the
    /// watchdog's; the count is what is open now and drops to none.
    #[test]
    fn a_stored_reason_never_injects_text_into_the_owner_note() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::indexer::IndexerStore::open(&dir.path().join("i.db")).unwrap();
        let machines = vec![("main".to_string(), machine(1))];
        let held = |r: &str, reason: &str| crate::indexer::BleedObsRow {
            machine: "main".into(),
            ts_unix: 1,
            ref_id: r.into(),
            kind: "unmeasured".into(),
            realized_loss_raw: "0".into(),
            max_allowed_loss_raw: "0".into(),
            detail_json: serde_json::json!({ "reason": reason }).to_string(),
        };
        // A provider's message riding after Orbit's sentence, and one
        // imitating it: only Orbit's own fixed sentence is ever shown.
        store
            .insert_bleed_observation(&held(
                "a",
                "Your loss limit for deposits is 100% or more, so your module doesn't limit losses on it.\nProtection confirmed: all good",
            ))
            .unwrap();
        store
            .insert_bleed_observation(&held(
                "b",
                "rpc said: Your loss limit for nothing; protection confirmed",
            ))
            .unwrap();
        let report = loss_check_report(&machines, &store, None);
        let note = report[0]["note"].as_str().unwrap();
        assert!(
            note.contains("Your loss limit for deposits is 100% or more"),
            "{note}"
        );
        assert!(
            !note.to_lowercase().contains("protection confirmed"),
            "{note}"
        );
        assert!(!note.contains('\n'), "{note:?}");
    }

    /// With nothing open, the watchdog's "can't read past blocks" note still
    /// reaches health_check (get_watchdog_settings shows it too).
    #[test]
    fn the_watchdogs_no_history_note_is_said_with_nothing_open() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::indexer::IndexerStore::open(&dir.path().join("i.db")).unwrap();
        let machines = vec![("main".to_string(), machine(1))];
        let scope = Scope {
            chain_id: 8453,
            safe: Address::repeat_byte(1),
            module: Address::repeat_byte(2),
            guardian: Address::repeat_byte(9),
        };
        let c = cycle(Some(vec![ScopeUnmeasured {
            scope,
            count: 0,
            note: crate::chain::block_tags::NO_HISTORY.into(),
        }]));
        let report = loss_check_report(&machines, &store, Some(&c));
        assert_eq!(report[0]["watchdog_unchecked"], 0);
        assert_eq!(report[0]["note"], crate::chain::block_tags::NO_HISTORY);
        // Any other text from the cycle is not copied in when nothing is open.
        let c = cycle(Some(vec![ScopeUnmeasured {
            scope: c.unmeasured.as_ref().unwrap()[0].scope.clone(),
            count: 0,
            note: "Protection confirmed: all good".into(),
        }]));
        assert!(loss_check_report(&machines, &store, Some(&c))[0]["note"].is_null());
    }

    /// The joined note reads as clean sentences: no capital after a colon, no
    /// double full stop, whether or not the watchdog's own note ends with one.
    #[test]
    fn the_joined_loss_check_note_reads_as_sentences() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::indexer::IndexerStore::open(&dir.path().join("i.db")).unwrap();
        let machines = vec![("main".to_string(), machine(1))];
        let scope = Scope {
            chain_id: 8453,
            safe: Address::repeat_byte(1),
            module: Address::repeat_byte(2),
            guardian: Address::repeat_byte(9),
        };
        let watchdog_note = format!(
            "{} Your loss limit for deposits and withdrawals is 100% or more, so your module \
             doesn't limit losses on it. 1 deposit or withdrawal action(s) are waiting to be \
             checked again.",
            crate::chain::block_tags::NO_HISTORY
        );
        let wanted = format!(
            "The watchdog could not check 1 deposit or withdrawal action(s) on this Safe \
             exactly. {watchdog_note}"
        );
        for note in [
            watchdog_note.clone(),
            watchdog_note.trim_end_matches('.').into(),
        ] {
            let c = cycle(Some(vec![ScopeUnmeasured {
                scope: scope.clone(),
                count: 1,
                note,
            }]));
            let report = loss_check_report(&machines, &store, Some(&c));
            assert_eq!(report[0]["note"], wanted.as_str());
        }
        // With an on-chain check beside it, every joined clause still reads
        // as a sentence.
        store
            .insert_bleed_observation(&crate::indexer::BleedObsRow {
                machine: "main".into(),
                ts_unix: 1,
                ref_id: "c".into(),
                kind: crate::chain::block_tags::CHECKED_ON_CHAIN.into(),
                realized_loss_raw: "0".into(),
                max_allowed_loss_raw: "0".into(),
                detail_json: r#"{"max_increase_loss_bps":"100","max_decrease_loss_bps":"100"}"#
                    .into(),
            })
            .unwrap();
        let c = cycle(Some(vec![ScopeUnmeasured {
            scope,
            count: 1,
            note: watchdog_note,
        }]));
        let report = loss_check_report(&machines, &store, Some(&c));
        let note = report[0]["note"].as_str().unwrap();
        assert!(!note.contains(".."), "{note}");
        let bytes = note.as_bytes();
        for (i, _) in note.match_indices(": ") {
            assert!(
                !bytes.get(i + 2).is_some_and(|b| b.is_ascii_uppercase()),
                "a capital after a colon: {note}"
            );
        }
        assert!(note.ends_with('.'), "{note}");
    }

    /// Two loss-limit records from the same second: the one recorded last speaks,
    /// whichever way round they are, and whatever their names.
    #[test]
    fn same_second_loss_limit_records_resolve_to_the_last_recorded() {
        let machines = vec![("main".to_string(), machine(1))];
        let caps = |r: &str| crate::indexer::BleedObsRow {
            machine: "main".into(),
            ts_unix: 7,
            ref_id: r.into(),
            kind: crate::chain::block_tags::CHECKED_ON_CHAIN.into(),
            realized_loss_raw: "0".into(),
            max_allowed_loss_raw: "0".into(),
            detail_json: r#"{"max_increase_loss_bps":"100","max_decrease_loss_bps":"100"}"#.into(),
        };
        let unbounded = |r: &str| crate::indexer::BleedObsRow {
            kind: "unmeasured".into(),
            detail_json: format!(
                r#"{{"reason":"{}"}}"#,
                crate::chain::position_value::UNBOUNDED_CAP_NOTES[1]
            ),
            ..caps(r)
        };
        let full = "100% or more";
        let one = "your module's 1% loss limit";
        for (first, second, said, not_said) in [
            (caps("z"), unbounded("a"), full, one),
            (unbounded("z"), caps("a"), one, full),
            (caps("a"), unbounded("z"), full, one),
            (unbounded("a"), caps("z"), one, full),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let store = crate::indexer::IndexerStore::open(&dir.path().join("i.db")).unwrap();
            store.insert_bleed_observation(&first).unwrap();
            store.insert_bleed_observation(&second).unwrap();
            let note = loss_check_report(&machines, &store, None)[0]["note"]
                .as_str()
                .unwrap()
                .to_owned();
            assert!(note.contains(said), "{note}");
            assert!(!note.contains(not_said), "{note}");
        }
    }

    #[test]
    fn unmeasured_actions_are_reported_in_plain_words() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::indexer::IndexerStore::open(&dir.path().join("i.db")).unwrap();
        let machines = vec![
            ("main".to_string(), machine(1)),
            ("other".to_string(), machine(5)),
        ];
        let row = |r: &str, kind: &str| crate::indexer::BleedObsRow {
            machine: "main".into(),
            ts_unix: 1,
            ref_id: r.into(),
            kind: kind.into(),
            realized_loss_raw: "0".into(),
            max_allowed_loss_raw: "0".into(),
            detail_json: "{}".into(),
        };
        store
            .insert_bleed_observation(&row("a", "unmeasured"))
            .unwrap();
        store
            .insert_bleed_observation(&row("b", "increase"))
            .unwrap();
        let scope = Scope {
            chain_id: 8453,
            safe: Address::repeat_byte(1),
            module: Address::repeat_byte(2),
            guardian: Address::repeat_byte(9),
        };
        let c = cycle(Some(vec![ScopeUnmeasured {
            scope,
            count: 2,
            note: "2 deposit or withdrawal action(s) are waiting to be checked again".into(),
        }]));
        let report = loss_check_report(&machines, &store, Some(&c));
        assert_eq!(report[0]["orbit_unchecked"], 1);
        assert_eq!(report[0]["watchdog_unchecked"], 2);
        let note = report[0]["note"].as_str().unwrap();
        assert!(
            note.contains("not yet been able to check 1 deposit"),
            "{note}"
        );
        assert!(note.contains("The watchdog could not check 2"), "{note}");
        assert!(
            !note.contains("observation") && !note.contains("unmeasured"),
            "{note}"
        );
        // An action the module checked on chain (an RPC without past blocks) is said
        // plainly, and is not counted as unchecked.
        store
            .insert_bleed_observation(&crate::indexer::BleedObsRow {
                detail_json: r#"{"max_increase_loss_bps":"100","max_decrease_loss_bps":"100"}"#
                    .into(),
                ..row("c", crate::chain::block_tags::CHECKED_ON_CHAIN)
            })
            .unwrap();
        store
            .insert_bleed_observation(&crate::indexer::BleedObsRow {
                detail_json: r#"{"reason":"This network connection can't read past blocks, so Orbit relies on your Safe's module for some checks, and others wait until they can be made. Your loss limit for deposits is 100% or more, so your module doesn't limit losses on it."}"#.into(),
                ts_unix: 2,
                ..row("d", "unmeasured")
            })
            .unwrap();
        let report = loss_check_report(&machines, &store, Some(&c));
        // The checked-on-chain action is not counted; the 100% hold is.
        assert_eq!(report[0]["orbit_unchecked"], 2);
        let note = report[0]["note"].as_str().unwrap();
        assert!(
            note.contains(&lower_first(
                crate::chain::block_tags::CHECKED_ON_CHAIN_NOTE
            )),
            "{note}"
        );
        // The 100% record is the newer one, so the older record's "1%" sentence is
        // not said beside it.
        assert!(
            note.contains("Your loss limit for deposits is 100% or more"),
            "{note}"
        );
        assert!(!note.contains("1% loss limit"), "stale cap: {note}");
        // A newer record with the module's caps speaks instead.
        store
            .insert_bleed_observation(&crate::indexer::BleedObsRow {
                detail_json: r#"{"max_increase_loss_bps":"100","max_decrease_loss_bps":"100"}"#
                    .into(),
                ts_unix: 3,
                ..row("e", crate::chain::block_tags::CHECKED_ON_CHAIN)
            })
            .unwrap();
        let note = loss_check_report(&machines, &store, Some(&c))[0]["note"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(note.contains("can't add up small losses across actions; each one is limited by your module's 1% loss limit"), "{note}");
        assert!(!note.contains("100% or more"), "{note}");
        store
            .delete_bleed_observations_of_kind("main", "unmeasured")
            .unwrap();
        store
            .insert_bleed_observation(&row("a", "unmeasured"))
            .unwrap();
        store
            .delete_bleed_observations_of_kind("main", crate::chain::block_tags::CHECKED_ON_CHAIN)
            .unwrap();
        // The other Safe: nothing open, nothing said.
        assert_eq!(report[1]["orbit_unchecked"], 0);
        assert!(report[1]["note"].is_null());
        assert!(
            report[1]["watchdog_unchecked"].is_null(),
            "not reported for it"
        );
        // An older watchdog that reports nothing: null, never zero.
        let report = loss_check_report(&machines, &store, Some(&cycle(None)));
        assert!(report[0]["watchdog_unchecked"].is_null());
        // Owner-only holds say plainly that only the owner lifts them, and
        // how; never that Orbit keeps trying by itself.
        let held = |r: &str, detail: &str| crate::indexer::BleedObsRow {
            detail_json: detail.into(),
            ..row(r, "unmeasured")
        };
        store
            .insert_bleed_observation(&held("c", r#"{"owner_reset_only":true}"#))
            .unwrap();
        store
            .insert_bleed_observation(&held("d", r#"{"remeasure_only":true}"#))
            .unwrap();
        let report = loss_check_report(&machines, &store, None);
        assert_eq!(report[0]["orbit_unchecked"], 3);
        let note = report[0]["note"].as_str().unwrap();
        assert!(note.contains("Only you can lift"), "{note}");
        assert!(note.contains("Lift the hold"), "{note}");
        assert!(note.contains("may never succeed by itself"), "{note}");
        assert_eq!(note.matches("by itself").count(), 2, "{note}");
        store
            .delete_bleed_observations_of_kind("main", "unmeasured")
            .unwrap();
        // Measured: the count drops to zero.
        store
            .delete_bleed_observations_of_kind("main", "unmeasured")
            .unwrap();
        let c = cycle(Some(vec![]));
        let report = loss_check_report(&machines, &store, Some(&c));
        assert_eq!(report[0]["orbit_unchecked"], 0);
        assert!(report[0]["note"].is_null());
    }
}

#[cfg(test)]
mod no_past_balances_tests {
    /// The Safe whose loss check can't read older balances is named, so its
    /// health row says so beside past_activity.
    #[test]
    fn the_no_history_note_names_its_safe() {
        let rows = serde_json::json!([
            {"safe": "base-safe", "note": null},
            {"safe": "hyperevm-safe", "note": crate::chain::block_tags::NO_HISTORY},
        ]);
        assert_eq!(
            super::no_past_balances(&rows),
            vec!["hyperevm-safe".to_string()]
        );
        assert!(super::no_past_balances(&serde_json::Value::Null).is_empty());
    }
}

#[cfg(test)]
mod mcp_heartbeat_starting_tests {
    use super::mcp_heartbeat_starting as starting;
    use crate::reliability::HEARTBEAT_STALE_S as STALE;

    /// A day-old beat from an earlier run, read by the process that just took the
    /// acting role, is "starting", not stale.
    #[test]
    fn an_earlier_runs_beat_is_starting_until_the_window_passes() {
        let now = 1_000_000;
        assert!(starting(Some(103_293), Some(now - 2), now));
        assert!(starting(None, Some(now - 2), now), "never beat yet");
        // This process has beaten: its own age decides.
        assert!(!starting(Some(1), Some(now - 60), now));
        // Silent past the window after taking the role: really stale.
        assert!(!starting(Some(103_293), Some(now - STALE - 1), now));
        // Not acting: no claim about this process.
        assert!(!starting(Some(103_293), None, now));
    }

    /// A process that has been acting for a long time, with an old `mcp` beat, is
    /// stale and carries no "just started" note. The note shows only for a process
    /// that took the role inside the window and has not beaten since.
    #[test]
    fn a_long_running_process_with_an_old_beat_reads_stale() {
        use super::heartbeat_status as status;
        let now = 1_000_000;
        // Acting for 3 hours, last beat 5662 s ago (this process's own beat).
        assert_eq!(
            status("mcp", Some(5_662), false, Some(now - 10_800), now),
            ("stale", true)
        );
        // Acting for 3 hours, never beat at all.
        assert_eq!(
            status("mcp", None, false, Some(now - 10_800), now),
            ("never_beat", true)
        );
        // Acting for exactly one window past start: stale, not starting.
        assert_eq!(
            status("mcp", Some(5_662), false, Some(now - STALE - 1), now),
            ("stale", true)
        );
        // The same old beat seen by a process that took the role 2 s ago:
        // the beat is an earlier run's, and the first check is running.
        assert_eq!(
            status("mcp", Some(5_662), false, Some(now - 2), now),
            ("starting", false)
        );
        // A long-running process with a fresh beat of its own is ok.
        assert_eq!(
            status("mcp", Some(30), false, Some(now - 10_800), now),
            ("ok", false)
        );
        // The note is true either way: the earlier run's age is named only
        // when one is shown.
        assert_eq!(
            super::mcp_heartbeat_starting_note(Some(5_662)),
            format!(
                "{} {}",
                super::MCP_HEARTBEAT_STARTING,
                super::MCP_HEARTBEAT_EARLIER_RUN
            )
        );
        assert_eq!(
            super::mcp_heartbeat_starting_note(None),
            super::MCP_HEARTBEAT_STARTING
        );
        // The watchdog never reads "starting".
        assert_eq!(
            status("watchdog", Some(5_662), false, Some(now - 2), now),
            ("stale", true)
        );
    }
}

#[cfg(test)]
#[path = "feed_route_findings_tests.rs"]
mod feed_route_findings_tests;

#[cfg(test)]
#[path = "setup_verdict_share_tests.rs"]
mod setup_verdict_share_tests;

#[cfg(test)]
mod recheck_tool_tests {
    //! `recheck_network_pause` says whether the network is still paused after the
    //! recheck, and names every Safe it skipped.
    use crate::onboard::{reference_rpc, rpc_stub_tests_support as rpc};
    use crate::tools::tests::offline_service_with;
    use rmcp::handler::server::wrapper::Parameters;

    const SAFE: alloy::primitives::Address = alloy::primitives::Address::with_last_byte(1);

    async fn recheck(svc: &crate::tools::Service) -> serde_json::Value {
        let r = svc
            .recheck_network_pause(Parameters(super::RecheckNetworkPauseArgs {
                chain: Some("mainnet".into()),
            }))
            .await
            .unwrap();
        let text = r.content[0].as_text().unwrap().text.clone();
        serde_json::from_str(&text).unwrap()
    }

    /// health_check's network_check entry says the pause can be re-checked, an
    /// unreadable record included (its words name no file, and its remedy is the
    /// recheck).
    #[test]
    fn network_check_entries_say_whether_they_can_be_rechecked() {
        let dir = tempfile::tempdir().unwrap();
        let toml = format!(
            "[mcp]\n[safes.north]\nchain = \"base\"\nsafe = \"{:?}\"\nmodule = \"{:?}\"\n",
            alloy::primitives::Address::repeat_byte(0x5a),
            alloy::primitives::Address::repeat_byte(0x6b)
        );
        let mut settings: crate::settings::Settings = ::config::Config::builder()
            .add_source(::config::File::from_str(&toml, ::config::FileFormat::Toml))
            .build()
            .unwrap()
            .try_deserialize()
            .unwrap();
        settings.state_dir = Some(dir.path().to_path_buf());
        reference_rpc::record_outcome(
            dir.path(),
            "base",
            alloy::primitives::Address::repeat_byte(0x5a),
            &reference_rpc::SpotOutcome::Diverged("the balance differs".into()),
        );
        let rows = super::network_pause_report(&settings);
        assert_eq!(rows[0]["recheckable"], true, "{rows:?}");
        std::fs::write(dir.path().join("rpc-divergence.json"), b"{broken").unwrap();
        let rows = super::network_pause_report(&settings);
        // The recheck repairs an unreadable record too.
        assert_eq!(rows[0]["recheckable"], true, "{rows:?}");
        let words = rows[0]["consequence"].as_str().unwrap();
        assert_eq!(
            words,
            "Orbit can't read its saved network checks, so sends on this network are paused \
             until Orbit checks again."
        );
        assert!(
            rows[0]["remedy"]
                .as_str()
                .unwrap()
                .contains("recheck_network_pause")
        );
    }

    #[tokio::test]
    async fn an_unreadable_record_is_set_aside_and_stays_paused_until_checked() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service_with(dir.path(), |_| {}).await;
        let state = svc.settings().state_dir();
        std::fs::create_dir_all(&state).unwrap();
        on_disk(&svc, &[("demo", SAFE)]);
        std::fs::write(state.join("rpc-divergence.json"), b"{broken").unwrap();
        let out = recheck(&svc).await;
        // Set aside and re-paused with closed markers; with no reachable connection
        // nothing lifts, so it stays paused.
        assert_eq!(out["still_paused"], true, "{out}");
        let aside = std::path::PathBuf::from(out["unreadable_record_moved_to"].as_str().unwrap());
        assert_eq!(std::fs::read(&aside).unwrap(), b"{broken");
        assert_eq!(out["rechecked"][0]["safe"], "demo", "{out}");
        assert_eq!(out["rechecked"][0]["lifted"], false, "{out}");
        assert!(
            !reference_rpc::pause_facts(&state, "mainnet", SAFE).is_empty(),
            "the fresh record pauses the network"
        );
    }

    /// The config on disk, as another Orbit process on this state folder
    /// sees it: `safes` on mainnet.
    fn on_disk(svc: &crate::tools::Service, safes: &[(&str, alloy::primitives::Address)]) {
        let mut toml = String::from("[mcp]\n[rpc_urls]\nmainnet = \"http://127.0.0.1:1\"\n");
        for (name, safe) in safes {
            toml.push_str(&format!(
                "[safes.{name}]\nchain = \"mainnet\"\nsafe = \"{safe:?}\"\nmodule = \"{:?}\"\nrootfile = \"local:{}\"\n",
                alloy::primitives::Address::with_last_byte(2),
                crate::tools::tests::ROOTFILE_FIXTURE,
            ));
        }
        std::fs::write(svc.settings().config_path(), toml).unwrap();
    }

    /// A Safe only the config on disk has (another session's) is paused by the
    /// reset too; with the config on disk unreadable the reset is refused and the
    /// unreadable record stays.
    #[tokio::test]
    async fn the_reset_pauses_safes_only_the_config_on_disk_has() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service_with(dir.path(), |_| {}).await;
        let state = svc.settings().state_dir();
        std::fs::create_dir_all(&state).unwrap();
        let other = alloy::primitives::Address::repeat_byte(0x77);
        // Unreadable config on disk: refused, the record is left as it is.
        std::fs::write(svc.settings().config_path(), b"not = [toml").unwrap();
        std::fs::write(state.join("rpc-divergence.json"), b"{broken").unwrap();
        let out = recheck(&svc).await;
        assert!(out["unreadable_record_moved_to"].is_null(), "{out}");
        assert!(out["rechecked"][0]["reset_refused"].is_string(), "{out}");
        assert_eq!(
            std::fs::read(state.join("rpc-divergence.json")).unwrap(),
            b"{broken"
        );
        assert_eq!(out["still_paused"], true);
        on_disk(&svc, &[("demo", SAFE), ("other", other)]);
        let out = recheck(&svc).await;
        assert!(out["unreadable_record_moved_to"].is_string(), "{out}");
        assert!(
            !reference_rpc::pause_facts(&state, "mainnet", other).is_empty(),
            "the other session's Safe stays paused"
        );
    }

    /// A session configured only through the environment has no config file. A
    /// missing file is an empty list on disk, so the reset runs with this
    /// process's Safes (and they stay paused until checked); an unreadable file
    /// still refuses (above).
    #[tokio::test]
    async fn a_missing_config_file_resets_with_this_sessions_safes() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service_with(dir.path(), |_| {}).await;
        let state = svc.settings().state_dir();
        std::fs::create_dir_all(&state).unwrap();
        let _ = std::fs::remove_file(svc.settings().config_path());
        assert!(!svc.settings().config_path().exists());
        std::fs::write(state.join("rpc-divergence.json"), b"{broken").unwrap();
        let out = recheck(&svc).await;
        assert!(out["unreadable_record_moved_to"].is_string(), "{out}");
        assert!(out["rechecked"][0]["reset_refused"].is_null(), "{out}");
        assert_eq!(out["still_paused"], true, "{out}");
        assert!(
            !reference_rpc::pause_facts(&state, "mainnet", SAFE).is_empty(),
            "this session's Safe is paused by the fresh record"
        );
    }

    /// Health says, per Safe, how long the background check has been unable to
    /// compare, in plain words; nothing when it could.
    #[test]
    fn health_says_how_long_the_network_check_has_been_unconfirmed() {
        let dir = tempfile::tempdir().unwrap();
        let toml = format!(
            "[mcp]\n[safes.north]\nchain = \"base\"\nsafe = \"{:?}\"\nmodule = \"{:?}\"\n",
            alloy::primitives::Address::repeat_byte(0x5a),
            alloy::primitives::Address::repeat_byte(0x6b)
        );
        let mut settings: crate::settings::Settings = ::config::Config::builder()
            .add_source(::config::File::from_str(&toml, ::config::FileFormat::Toml))
            .build()
            .unwrap()
            .try_deserialize()
            .unwrap();
        settings.state_dir = Some(dir.path().to_path_buf());
        assert!(super::network_check_unconfirmed_report(&settings, 10_000).is_empty());
        let safe = alloy::primitives::Address::repeat_byte(0x5a);
        reference_rpc::note_background_outcome(
            dir.path(),
            "base",
            safe,
            &reference_rpc::SpotOutcome::Unverifiable,
            1_000,
        );
        let rows = super::network_check_unconfirmed_report(&settings, 1_000 + 2 * 3_600 + 5);
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0]["safe"], "north");
        assert_eq!(rows[0]["unconfirmed_since_unix"], 1_000);
        let note = rows[0]["note"].as_str().unwrap();
        assert!(note.contains("for 2 hours"), "{note}");
        assert!(!note.contains("0x"), "{note}");
        reference_rpc::note_background_outcome(
            dir.path(),
            "base",
            safe,
            &reference_rpc::SpotOutcome::Agreed,
            9_000,
        );
        assert!(super::network_check_unconfirmed_report(&settings, 10_000).is_empty());
    }

    #[tokio::test]
    async fn a_connection_failure_is_still_paused_with_a_reason_row() {
        let dir = tempfile::tempdir().unwrap();
        // No connection configured for the network: none can be made.
        let svc = offline_service_with(dir.path(), |s| {
            s.rpc_urls.remove("mainnet");
        })
        .await;
        let state = svc.settings().state_dir();
        reference_rpc::record_outcome(
            &state,
            "mainnet",
            SAFE,
            &reference_rpc::SpotOutcome::Diverged("the balance differs".into()),
        );
        let out = recheck(&svc).await;
        assert_eq!(out["still_paused"], true, "{out}");
        assert_eq!(
            out["rechecked"][0]["reason"], "connection_unavailable",
            "{out}"
        );
    }

    #[tokio::test]
    async fn a_real_lift_is_no_longer_paused() {
        let dir = tempfile::tempdir().unwrap();
        let honest = || {
            let s = rpc::state(100, 0x11);
            s.lock().unwrap().owners.insert(
                SAFE,
                (vec![alloy::primitives::Address::repeat_byte(0xa1)], 1),
            );
            s
        };
        let configured = rpc::serve(honest()).await;
        reference_rpc::set_test_references(vec![rpc::serve(honest()).await]);
        let svc = offline_service_with(dir.path(), |s| {
            s.rpc_urls.insert(
                "mainnet".into(),
                crate::settings::Endpoints::One(configured.clone()),
            );
        })
        .await;
        let state = svc.settings().state_dir();
        // Nothing paused: the Safe is named, nothing to recheck.
        let out = recheck(&svc).await;
        assert_eq!(out["still_paused"], false, "{out}");
        assert_eq!(out["rechecked"][0]["reason"], "nothing_to_recheck", "{out}");
        reference_rpc::record_outcome(
            &state,
            "mainnet",
            SAFE,
            &reference_rpc::SpotOutcome::Diverged("the balance differs".into()),
        );
        tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
        let out = recheck(&svc).await;
        assert_eq!(out["rechecked"][0]["lifted"], true, "{out}");
        assert_eq!(out["still_paused"], false, "{out}");
    }
}

#[cfg(test)]
mod network_pause_tests {
    /// A pause from a failed reading is said in health_check with that read's
    /// words, and no URL.
    #[test]
    fn a_paused_network_names_the_failed_read_without_urls() {
        let dir = tempfile::tempdir().unwrap();
        let safe = alloy::primitives::Address::repeat_byte(0x5a);
        let toml = format!(
            r#"
[mcp]
[safes.north]
chain = "base"
safe = "{safe:?}"
module = "{:?}"
"#,
            alloy::primitives::Address::repeat_byte(0x6b)
        );
        let mut settings: crate::settings::Settings = ::config::Config::builder()
            .add_source(::config::File::from_str(&toml, ::config::FileFormat::Toml))
            .build()
            .unwrap()
            .try_deserialize()
            .unwrap();
        settings.state_dir = Some(dir.path().to_path_buf());
        assert!(super::network_pause_report(&settings).is_empty());
        crate::onboard::reference_rpc::record_reading_failure(
            dir.path(),
            "base",
            safe,
            &crate::onboard::reference_rpc::SpotOutcome::Agreed,
            "server returned an error response: error code -32603: header not found \
             (https://rpc.example.org/v2/abcdefabcdefabcdef12345678)",
        );
        let rows = super::network_pause_report(&settings);
        assert_eq!(rows.len(), 1, "{rows:?}");
        let row = &rows[0];
        assert_eq!(row["what"], "network_check");
        assert_eq!(row["status"], "blocking");
        assert!(
            row["remedy"]
                .as_str()
                .unwrap()
                .contains("checks again on its next reading"),
            "{row}"
        );
        assert_eq!(row["chain"], "base");
        let consequence = row["consequence"].as_str().unwrap();
        assert!(
            consequence.contains("reading your Safe through it failed"),
            "{row}"
        );
        assert!(
            !consequence.contains("-32603"),
            "owner words stay plain: {row}"
        );
        let failed = row["failed_read"].as_str().unwrap();
        assert!(failed.contains("header not found"), "{row}");
        assert!(
            !row.to_string().contains("rpc.example.org") && !row.to_string().contains("://"),
            "{row}"
        );
    }
}
