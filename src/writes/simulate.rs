//! Simulation: tier 1 = eth_call (fast, expected returns + gas), tier 2 =
//! anvil fork (full balance diffs, snapshot/revert), tier 3 = Tenderly
//! (optional, existing config). Every result carries operating_mode, block,
//! and (on success) a block-TTL'd sim_receipt that execute_action requires.
//! Failed simulations return success=false with a DECODED revert — only
//! infrastructure problems return Err.
//!
//! The simulation itself moved to makinax (`makinax::ext::simulate`). What stays here
//! is this product's own, on top of it:
//!
//! - [`SimulationResult`], the shape the tools serialize: makinax's fields
//!   plus the pipeline's (`policy`, `timings`, `backend_override_ignored`)
//!   and HyperCore's (`core_writer`);
//! - [`core_writer_evidence`], read from the fork receipt's logs makinax
//!   hands back (HyperCore is this product's concern, not the library's);
//! - this product's wording where makinax's is neutral (see
//!   [`from_neutral`]).

use alloy::primitives::Address;
use serde::Serialize;

pub use makinax::ext::chains::service_chain_id;
pub use makinax::ext::sim::simulate::{diffs_from_asset_changes, erc4626_probe, tenderly_error};
pub use makinax::ext::{BalanceDiff, CallEcho, ExpectedChange, SimBackend};

use crate::{
    error::Result,
    settings::{MachineConfig, Settings},
    writes::{
        build::BuiltCall,
        fork::ForkManager,
        receipts::{SimReceipt, SimReceiptStore},
        taxonomy::DecodedError,
    },
};

#[derive(Debug, Clone, Serialize)]
pub struct SimulationResult {
    /// Exact fork-receipt CoreWriter intent; absent on backends without receipt logs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub core_writer: Option<super::corewriter::CoreWriterEvidence>,
    #[serde(serialize_with = "crate::writes::receipt_window::serialize_receipt")]
    pub sim_receipt: SimReceipt,
    pub success: bool,
    /// OPEN | FENCED | WALLED | UNKNOWN — in OPEN/FENCED there are no on-chain
    /// position value checks (FENCED still caps swaps and bridges); callers
    /// must not miss this.
    pub operating_mode: String,
    pub block: u64,
    pub backend: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gas_estimate: Option<u64>,
    /// The gas LIMIT policy for this call — a fresh estimate × margin.
    ///
    /// Distinct from `gas_estimate`, which is a measurement (the fork receipt's
    /// `gas_used`, Tenderly's figure). When the
    /// fork backend produced this, the BROADCAST spends exactly this limit, so
    /// the transaction that was proven and the transaction that is sent have the
    /// same budget.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gas_budget: Option<crate::writes::gas::GasBudget>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected: Option<ExpectedChange>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub balance_diffs: Vec<BalanceDiff>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<DecodedError>,
    /// Set when an explicit caller backend choice was overridden (e.g.
    /// eth_call requested for a swap, which REQUIRES flow evidence) — an
    /// explicit parameter is never silently substituted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backend_override_ignored: Option<String>,
    /// PROVENANCE of the state this answer was computed against.
    /// Keyed on CONTAMINATION, not endpoint class: a pristine dev fork of
    /// mainnet state is a faithful mirror, and what makes an answer fiction is
    /// dev executions having been applied to it.
    ///   `clean`            — the fork re-anchors; this mirrors the live chain.
    ///   `dev_contaminated` — N dev executions applied; balances and positions
    ///                        here are NOT the live chain's.
    ///   `attached_dev_endpoint` — an externally-managed dev RPC; its state is
    ///                        whatever that endpoint says.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fork_state: Option<String>,
    /// Present only when `fork_state` is not `clean`: what that means for the
    /// reader, in words.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fork_state_note: Option<String>,
    /// Set to `"fork"` when the fork backend hit an INFRASTRUCTURE failure and
    /// this result was produced by an automatic fallback to `backend` instead.
    /// The fidelity is explicit, never silent (see `fidelity_note`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sim_backend_fallback_from: Option<String>,
    /// Present on a fallback: states which flow-evidence checks the lighter
    /// backend could NOT perform (eth_call carries no balances at all;
    /// Tenderly carries deltas but no absolutes).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fidelity_note: Option<String>,
    pub call: CallEcho,
    /// Policy context, attached by the pipeline layer (writes stays
    /// policy-free by design — see src/pipeline).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub policy: Option<serde_json::Value>,
    /// Phase decomposition of this simulate, same shape as
    /// `ExecutionResult.timings`. Attached by
    /// the pipeline layer, which owns the phase boundaries; `simulate` itself
    /// is one of them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timings: Option<serde_json::Value>,
    /// Whether execute_action would proceed with this receipt (a review
    /// counts as proceeding: execute queues it). `success` keeps its meaning —
    /// the simulated call succeeded. Set by the pipeline layer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ready_to_execute: Option<bool>,
    /// One plain next step to go with `ready_to_execute`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
}

pub async fn simulate(
    machine: &str,
    cfg: &MachineConfig,
    built: &BuiltCall,
    from: Address,
    backend: SimBackend,
    providers: &crate::chain::Providers,
    forks: &ForkManager,
    receipts: &SimReceiptStore,
    settings: &Settings,
    tenderly: Option<&crate::simulation::TenderlyClient>,
    // What this simulation is REHEARSING. A mainnet-targeted sim may not run
    // on a dev endpoint or a dev-contaminated fork — `fresh_endpoint` enforces
    // that structurally, so no caller can opt out.
    target: crate::writes::ExecTarget,
) -> Result<SimulationResult> {
    // A fork simulation snapshots, sends and reverts;
    // it holds the chain's fork turn for all of it (see `ForkTurns`). The
    // other backends never touch the fork.
    let _turn = match backend {
        SimBackend::Fork => Some(forks.exclusive(&cfg.chain).await),
        _ => None,
    };
    // This attempt's own record of
    // the heads its source rotation sees, kept until its facts check.
    let heads = crate::onboard::reference_rpc::HeadsAttempt::new();
    // A LIVE simulation's notional and balance
    // changes come from the fork's own storage and code reads, and its mode
    // from a read on the providers. So for every non-practice target the fork
    // upstream and the providers for this chain are ONE source: the user's
    // private connection when one is configured, else (or when it does not
    // answer) one of Orbit's built-in reference connections; with none
    // reachable, refuse. Practice (Dev) keeps the configured connection.
    //
    // The references are tried in turn. One that does not
    // answer is skipped, and one whose fork could not spawn or reset (a busy
    // public endpoint answering 429) hands the run to the next reference
    // instead of falling back to a run that cannot see token amounts.
    let neutral = match live_simulation_sources(settings, &cfg.chain, target) {
        None => {
            crate::heap_future::on_heap(|| {
                run_on(
                    machine, cfg, built, from, backend, settings, providers, forks, receipts,
                    tenderly, target,
                )
            })
            .await
        }
        Some(urls) => {
            let tuning = crate::onboard::reference_reads::Tuning::from_fork(&settings.fork);
            // Every built-in reference's newest block joins this
            // attempt's record first, so a stuck fork source is measured
            // against the newest of them.
            crate::heap_future::on_heap(|| {
                crate::onboard::reference_rpc::note_reference_heads(&cfg.chain, &heads, tuning)
            })
            .await;
            // One plain ask per reference, no sleep. A busy one is
            // left alone for the wait it names and the run moves on at once.
            let tried = crate::heap_future::on_heap(|| {
                rotate_sources(
                    &urls,
                    // One plain ask first; a busy or silent reference is
                    // handled by the rotation. A
                    // reference that answers is then anchored at the highest head
                    // a source asked earlier in this attempt reported, or later.
                    |url| {
                        let heads = heads.clone();
                        async move {
                            use crate::onboard::reference_reads::Probe;
                            match crate::onboard::reference_reads::probe_once(&url).await {
                                Probe::Answers => {
                                    if crate::onboard::reference_rpc::source_ready(
                                        &url, &heads, tuning,
                                    )
                                    .await
                                    {
                                        Probe::Answers
                                    } else {
                                        Probe::Silent
                                    }
                                }
                                other => other,
                            }
                        }
                    },
                    |url| {
                        let live = live_settings_for(settings, &cfg.chain, &url);
                        async move {
                            let providers =
                            <crate::chain::Providers as crate::chain::ProvidersExt>::from_settings(
                                &live,
                            )
                            .await?;
                            Ok::<_, crate::Error>(
                                crate::heap_future::on_heap(|| {
                                    run_on(
                                        machine, cfg, built, from, backend, &live, &providers,
                                        forks, receipts, tenderly, target,
                                    )
                                })
                                .await,
                            )
                        }
                    },
                    |out| classify(backend, out),
                )
            })
            .await;
            match tried {
                Rotation::Stood(out) => out?,
                Rotation::Busy => return Err(all_busy()),
                Rotation::Failed(out) => return Err(could_not_run(&out)),
                Rotation::Silent => {
                    return Err(crate::Error::PolicyDenied {
                        rule: REFERENCE_UNAVAILABLE_RULE.into(),
                        explanation: crate::onboard::reference_rpc::no_live_source(),
                        remediation: Some(REFERENCE_UNAVAILABLE_REMEDY.into()),
                    });
                }
            }
        }
    };
    let neutral = neutral.map(plain_execution_failure);
    if let Ok(n) = &neutral {
        crate::writes::receipt_window::stamp(&n.sim_receipt.id, chrono::Utc::now().timestamp());
        crate::onboard::reference_rpc::keep_attempt(&n.sim_receipt.id, &heads);
    }
    // A fork makinax spawned inside the simulation dies with this process.
    forks.report_children();
    let result = from_neutral(&cfg.chain, cfg.safe, neutral?);
    // What this simulation saw of the fork is health_check's answer
    // until something newer is seen.
    if matches!(backend, SimBackend::Fork) {
        let fell_back = result.sim_backend_fallback_from.as_deref() == Some("fork");
        forks.record_simulation(
            &cfg.chain,
            !fell_back,
            fell_back.then(|| {
                result.fidelity_note.clone().unwrap_or_else(|| {
                    "a simulation could not use the fork and used another backend".into()
                })
            }),
        );
    }
    Ok(result)
}

/// The refusal rule when none of Orbit's own reference connections could
/// answer. Distinct from `facts.reference` (a difference): nothing disagreed.
pub const REFERENCE_UNAVAILABLE_RULE: &str = "facts.reference_unavailable";

/// What to do about it, in plain words. Not the user's limits, and not
/// their network connection: changing it cannot help.
pub const REFERENCE_UNAVAILABLE_REMEDY: &str = "Nothing was sent. Orbit's own reference \
     connections were busy or out of reach for a moment; try again in a moment.";

/// The connections a simulation of `target`
/// may run on, in the order to try them: the user's private connection when
/// one is configured, then the built-in references. `None`: simulate as
/// configured (practice, or a unit test that configures no reference list).
pub(crate) fn live_simulation_sources(
    settings: &Settings,
    chain: &str,
    target: crate::writes::ExecTarget,
) -> Option<Vec<String>> {
    if matches!(target, crate::writes::ExecTarget::Dev) {
        return None;
    }
    let configured = settings
        .rpc_urls
        .get(chain)
        .map(|e| e.list())
        .unwrap_or_default();
    crate::onboard::reference_rpc::live_simulation_sources(chain, &configured)
}

/// The settings a live simulation runs with on the reference at `url`: this
/// chain's providers and fork upstream are that reference, nothing else.
pub(crate) fn live_settings_for(settings: &Settings, chain: &str, url: &str) -> Settings {
    let mut s = settings.clone();
    s.rpc_urls.insert(
        chain.to_string(),
        crate::settings::Endpoints::One(url.to_string()),
    );
    s.fork
        .source_rpc_urls
        .insert(chain.to_string(), url.to_string());
    s
}

/// The settings a simulation of `target` runs with: the
/// first built-in reference that answers now, or the retryable refusal when
/// none does. `None`: simulate as configured. [`simulate`] goes further and
/// hands a failed fork to the next reference ([`rotate_sources`]); the
/// readiness check uses this first answering reference.
pub(crate) async fn live_simulation_settings(
    settings: &Settings,
    chain: &str,
    target: crate::writes::ExecTarget,
) -> Result<Option<Settings>> {
    let Some(urls) = live_simulation_sources(settings, chain, target) else {
        return Ok(None);
    };
    let tuning = crate::onboard::reference_reads::Tuning::from_fork(&settings.fork);
    for url in urls {
        if crate::onboard::reference_rpc::answers_now(&url, tuning).await {
            return Ok(Some(live_settings_for(settings, chain, &url)));
        }
    }
    Err(crate::Error::PolicyDenied {
        rule: REFERENCE_UNAVAILABLE_RULE.into(),
        explanation: crate::onboard::reference_rpc::no_live_source(),
        remediation: Some(REFERENCE_UNAVAILABLE_REMEDY.into()),
    })
}

/// A fork run that could not happen (spawn or reset failed, so makinax
/// fell back to a lighter backend, or returned the infrastructure error with
/// fallback off) is a reason to try the next reference. A genuine revert is
/// not: it is the chain's answer.
pub(crate) fn fork_could_not_run(
    backend: SimBackend,
    r: &makinax::ext::Result<makinax::ext::SimulationResult>,
) -> bool {
    backend == SimBackend::Fork
        && match r {
            Ok(r) => r.sim_backend_fallback_from.is_some(),
            Err(makinax::ext::Error::ForkBackend { .. }) | Err(makinax::ext::Error::Rpc(_)) => true,
            Err(_) => false,
        }
}

/// One makinax simulation with these settings and providers.
#[allow(clippy::too_many_arguments)]
async fn run_on(
    machine: &str,
    cfg: &MachineConfig,
    built: &BuiltCall,
    from: Address,
    backend: SimBackend,
    settings: &Settings,
    providers: &crate::chain::Providers,
    forks: &ForkManager,
    receipts: &SimReceiptStore,
    tenderly: Option<&crate::simulation::TenderlyClient>,
    target: crate::writes::ExecTarget,
) -> makinax::ext::Result<makinax::ext::SimulationResult> {
    // The deepest Orbit frame before makinax's own calls.
    #[cfg(test)]
    crate::stack_probe::mark();
    makinax::ext::simulate(
        machine,
        &cfg.module_config(),
        &settings.makinax_config(),
        built,
        from,
        backend,
        providers.makinax(),
        forks.inner(),
        receipts,
        tenderly,
        target,
    )
    .await
}

/// What a live simulation says when every one of Orbit's own
/// connections was busy. Plain words, no address.
pub const ALL_BUSY: &str = "Orbit couldn't do the trial run: every one of Orbit's own \
     connections to the network was busy or too slow to answer. Nothing was sent.";

/// The `next` that goes with [`ALL_BUSY`] (and with any other
/// `facts.reference_unavailable` refusal): waiting helps. Step-neutral, as it
/// also reaches the execute and chat-approval paths.
pub const ALL_BUSY_NEXT: &str = "Nothing was sent. Orbit's own connections were busy for a \
     moment; try the same step again in a moment.";

/// The plain error when no reference could run the trial
/// and at least one failed in a way waiting does not fix. The failure's own
/// text follows, with every network address removed; no retry is claimed.
pub const COULD_NOT_RUN: &str = "Orbit couldn't do the trial run on any of its own connections \
     to the network. Nothing was sent.";

/// The plain error when this computer cannot start the
/// trial-run simulator at all. Waiting does not fix it; health_check names
/// what to install.
pub const SIMULATOR_MISSING: &str = "Orbit couldn't start its trial-run simulator on this \
     computer, so nothing was sent. health_check says what to install.";

/// makinax's fork phases that are this computer's setup, not a connection:
/// the simulator binary could not be found, or its task could not start.
const SETUP_PHASES: [&str; 2] = ["binary-resolution", "spawn-task"];

fn is_setup_failure(e: &makinax::ext::Error) -> bool {
    matches!(e, makinax::ext::Error::ForkBackend { phase, .. } if SETUP_PHASES.contains(&phase.as_str()))
}

/// The plain error for the first failure waiting does not fix. Only
/// Orbit's own sentence reaches the agent; the provider's text
/// goes to the log, redacted.
pub(crate) fn could_not_run(
    out: &std::result::Result<makinax::ext::Result<makinax::ext::SimulationResult>, crate::Error>,
) -> crate::Error {
    let detail = match out {
        Err(e) => e.to_string(),
        Ok(Err(e)) => e.to_string(),
        Ok(Ok(r)) => r
            .error
            .as_ref()
            .map(|e| e.explanation.clone())
            .unwrap_or_else(|| "the run gave no usable answer".into()),
    };
    tracing::warn!(detail = %crate::redact::url(&detail), "no reference could run the trial run");
    if matches!(out, Ok(Err(e)) if is_setup_failure(e)) {
        return crate::Error::TrialRunUnavailable {
            code: "simulator_missing",
            message: SIMULATOR_MISSING.into(),
        };
    }
    crate::Error::TrialRunUnavailable {
        code: "trial_run_unavailable",
        message: COULD_NOT_RUN.into(),
    }
}

/// Failures the node's EVM reports as the action's own
/// result, by the fixed phrases nodes use, with Orbit's plain words. Read
/// only on a failed call with no revert bytes and no revert in its text: a
/// contract's own string always arrives as a revert, so it cannot forge one.
const EXECUTION_FAILURES: [(&str, &str); 8] = [
    (
        "intrinsic gas too low",
        "the trial run ran out of gas: the fee limit is below what this call needs",
    ),
    ("out of gas", "the trial run ran out of gas"),
    (
        "insufficient funds",
        "the agent's wallet can't pay this network fee",
    ),
    ("invalid opcode", "the call can't run on this network"),
    ("stack underflow", "the call can't run on this network"),
    ("stack overflow", "the call can't run on this network"),
    (
        "nonce too low",
        "the agent's wallet is out of step with the network (its transaction count)",
    ),
    (
        "nonce too high",
        "the agent's wallet is out of step with the network (its transaction count)",
    ),
];

/// The plain reason for an execution-layer failure in `text`, if it is one.
fn execution_failure(text: &str) -> Option<&'static str> {
    let t = text.to_ascii_lowercase();
    if t.contains("revert") {
        return None;
    }
    EXECUTION_FAILURES
        .iter()
        .find(|(phrase, _)| t.contains(phrase))
        .map(|(_, plain)| *plain)
}

/// A failed call that the node's EVM answered (out of
/// gas, no funds for the fee, …) says so in plain words; the node's own text
/// is kept, without addresses, in `details.node_error`.
pub(crate) fn plain_execution_failure(
    mut r: makinax::ext::SimulationResult,
) -> makinax::ext::SimulationResult {
    if r.success {
        return r;
    }
    // The module's own errors the makinax table doesn't list.
    if let Some(e) = r.error.take() {
        r.error = Some(crate::chain::taxonomy::complete_module_error(e));
    }
    if let Some(e) = r.error.as_mut()
        && e.code == "rpc_error"
        && e.raw == "0x"
        && let Some(plain) = execution_failure(&e.explanation)
    {
        let node = crate::redact::no_urls(&e.explanation);
        e.explanation = format!("{plain}. Nothing was sent.");
        let details = e.details.get_or_insert_with(|| serde_json::json!({}));
        if let Some(obj) = details.as_object_mut() {
            obj.insert("node_error".into(), node.into());
        }
    }
    r
}

/// The refusal when every reference was busy.
pub(crate) fn all_busy() -> crate::Error {
    crate::Error::PolicyDenied {
        rule: REFERENCE_UNAVAILABLE_RULE.into(),
        explanation: ALL_BUSY.into(),
        remediation: Some(REFERENCE_UNAVAILABLE_REMEDY.into()),
    }
}

/// An error payload for a refusal because Orbit's own connections could
/// not answer gets the retry `next`. Any other payload is left as it is.
pub(crate) fn add_retry_next(payload: &mut serde_json::Value) {
    if payload.get("rule").and_then(serde_json::Value::as_str) == Some(REFERENCE_UNAVAILABLE_RULE)
        && let Some(obj) = payload.as_object_mut()
    {
        obj.insert("retry".into(), true.into());
        obj.insert("next".into(), ALL_BUSY_NEXT.into());
    }
}

/// Whether an infrastructure error's text is a provider's
/// "slow down". The same rule as `reference_reads::is_rate_limit`: only what
/// a contract can never write counts, which in alloy's text is the HTTP
/// status (`HTTP error 429`) or the FIRST JSON-RPC error code
/// (`error code -32005:` / `error code -32007:`). Message words never count,
/// and nothing that mentions a revert does.
pub(crate) fn says_slow_down(text: &str) -> bool {
    let t = text.to_ascii_lowercase();
    if t.contains("revert") {
        return false;
    }
    if t.contains("http error 429") {
        return true;
    }
    t.find("error code ")
        .and_then(|at| {
            let rest = &t[at + "error code ".len()..];
            rest[..rest.find(':')?].trim().parse::<i64>().ok()
        })
        .is_some_and(|code| [-32005, -32007].contains(&code))
}

/// Whether an infrastructure error is a timeout (waiting may help).
/// Whether an infrastructure error is a connection failure waiting
/// may fix: a timeout, a server error (HTTP 5xx), or a connection that was
/// reset or closed. Read only on infrastructure text, never on a revert.
fn timed_out(text: &str) -> bool {
    let t = text.to_ascii_lowercase();
    !t.contains("revert")
        && [
            "timed out",
            "timeout",
            "did not answer in time",
            "http error 500",
            "http error 502",
            "http error 503",
            "http error 504",
            "connection reset",
            "connection closed",
            "broken pipe",
        ]
        .iter()
        .any(|p| t.contains(p))
}

/// The text of a makinax infrastructure error to classify: a fork failure's
/// own `detail` (its Display always ends with makinax's
/// "Tune [fork] (timeout_ms/…)" advice), else the error's text.
fn infra_text(e: &makinax::ext::Error) -> String {
    match e {
        makinax::ext::Error::ForkBackend { detail, .. } => detail.clone(),
        other => other.to_string(),
    }
}

/// A failed call that is a connection failure, not the
/// chain's answer: makinax's `rpc_error` with no revert bytes and no revert
/// in its text.
fn failed_call_is_infra(r: &makinax::ext::SimulationResult) -> Option<&str> {
    let e = r.error.as_ref().filter(|_| !r.success)?;
    // The node's EVM answering (out of gas, no funds, ...) is the
    // action's result, not a connection failure.
    (e.code == "rpc_error"
        && e.raw == "0x"
        && !e.explanation.to_ascii_lowercase().contains("revert")
        && execution_failure(&e.explanation).is_none())
    .then_some(e.explanation.as_str())
}

/// A run that failed because its reference said "slow down". Only an
/// infrastructure failure counts: a makinax `Rpc`/`ForkBackend` error, or a
/// failed call with NO revert bytes (`raw == "0x"`, makinax's mark of a
/// transport failure), read with [`says_slow_down`]'s code-only rule. A
/// revert, with or without data, comes back as the revert.
pub(crate) fn rate_limited(r: &makinax::ext::Result<makinax::ext::SimulationResult>) -> bool {
    match r {
        Err(e @ (makinax::ext::Error::Rpc(_) | makinax::ext::Error::ForkBackend { .. })) => {
            says_slow_down(&infra_text(e))
        }
        Ok(r) if !r.success => r
            .error
            .as_ref()
            .is_some_and(|e| e.raw == "0x" && says_slow_down(&e.explanation)),
        _ => false,
    }
}

/// Makinax reads the module's operating mode on
/// this run's one reference, with no retry, and says exactly `UNKNOWN` when
/// neither `operatingMode()` nor `lockdownMode()` answered (a chain value it
/// does not know reads `UNKNOWN(n)`, which is an answer). Such a run hands
/// over to the next reference; it stands only when no reference did better,
/// and policy then refuses it as before.
pub(crate) fn mode_unread(r: &makinax::ext::Result<makinax::ext::SimulationResult>) -> bool {
    matches!(r, Ok(r) if r.operating_mode == "UNKNOWN")
}

/// How one reference's outcome counts in the rotation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// The chain's answer (a result or a revert): it stands.
    Stands,
    /// A lower-fidelity answer (a fork that fell back, a mode not read): the
    /// next reference is asked; it stands only if none does better.
    Fallback,
    /// The reference said "slow down".
    Busy,
    /// It timed out: waiting may help.
    Transient,
    /// It failed in a way waiting does not fix.
    Broken,
}

/// How a live simulation's outcome on one reference counts.
pub(crate) fn classify(
    backend: SimBackend,
    out: &std::result::Result<makinax::ext::Result<makinax::ext::SimulationResult>, crate::Error>,
) -> Kind {
    match out {
        // Building the providers for this reference failed.
        Err(e) => {
            let t = e.to_string();
            if says_slow_down(&t) {
                Kind::Busy
            } else if timed_out(&t) {
                Kind::Transient
            } else {
                Kind::Broken
            }
        }
        Ok(r) if rate_limited(r) => Kind::Busy,
        // The trial call's connection failed; the chain did not answer.
        Ok(Ok(r)) if failed_call_is_infra(r).is_some() => {
            if failed_call_is_infra(r).is_some_and(timed_out) {
                Kind::Transient
            } else {
                Kind::Broken
            }
        }
        Ok(r @ Ok(_)) if fork_could_not_run(backend, r) || mode_unread(r) => Kind::Fallback,
        // This computer cannot start the simulator: no retry helps.
        Ok(Err(e)) if is_setup_failure(e) => Kind::Broken,
        Ok(Err(e @ (makinax::ext::Error::Rpc(_) | makinax::ext::Error::ForkBackend { .. }))) => {
            if timed_out(&infra_text(e)) {
                Kind::Transient
            } else {
                Kind::Broken
            }
        }
        Ok(_) => Kind::Stands,
    }
}

/// How a rotation over the references ended.
#[derive(Debug, PartialEq)]
pub(crate) enum Rotation<T> {
    /// An outcome that stands: a result, a revert, or (when nothing better
    /// came) the last lower-fidelity run.
    Stood(T),
    /// Nothing stood, and every failure was one waiting can fix (busy, a
    /// timeout), at least one of them a reference that answered.
    Busy,
    /// Nothing stood, and this reference failed in a way waiting does not fix
    /// (the first such one).
    Failed(T),
    /// No reference answered at all.
    Silent,
}

enum Step<T> {
    Done(T),
    Fallback(T),
    Busy(Option<std::time::Duration>),
    Transient,
    Broken(T),
    Silent,
}

async fn try_one<T, P, PF, R, RF>(
    url: &str,
    probe: &mut P,
    attempt: &mut R,
    classify: &impl Fn(&T) -> Kind,
) -> Step<T>
where
    P: FnMut(String) -> PF,
    PF: std::future::Future<Output = crate::onboard::reference_reads::Probe>,
    R: FnMut(String) -> RF,
    RF: std::future::Future<Output = T>,
{
    use crate::onboard::reference_reads::Probe;
    match probe(url.to_string()).await {
        Probe::Answers => {}
        Probe::Busy(wait) => return Step::Busy(wait),
        Probe::Silent => return Step::Silent,
    }
    let out = attempt(url.to_string()).await;
    let host = crate::redact::url(url);
    match classify(&out) {
        Kind::Stands => Step::Done(out),
        Kind::Fallback => {
            tracing::warn!(url = %host, "the trial run could not fully run on this reference; trying the next one");
            Step::Fallback(out)
        }
        Kind::Busy => {
            tracing::warn!(url = %host, "this reference is busy; the trial run moves to the next one");
            Step::Busy(None)
        }
        Kind::Transient => {
            tracing::warn!(url = %host, "this reference timed out; the trial run moves to the next one");
            Step::Transient
        }
        Kind::Broken => {
            tracing::warn!(url = %host, "the trial run failed on this reference; trying the next one");
            Step::Broken(out)
        }
    }
}

/// Try `urls` in turn, each asked once (`probe`) before its run.
///
/// - One that does not answer is skipped.
/// - One that says "slow down", in its answer to the probe or in its run's
///   error ([`Kind::Busy`]), is never asked again straight away: the run moves
///   to the next one at once, with no sleep. When it named a wait
///   (`Retry-After`, its rate-limit reset or window), it is asked once more
///   after that wait, if the others gave nothing that stands and the wait fits
///   one reference's budget
///   ([`crate::onboard::reference_rpc::REFERENCE_READ_TIMEOUT_S`]).
/// - One that is still cooling from an earlier "slow down" waits likewise.
/// - A lower-fidelity outcome ([`Kind::Fallback`]) hands over; the last one
///   stands when nothing better came.
/// - A failure ([`Kind::Transient`], [`Kind::Broken`]) hands over too, and
///   never stands: the caller gets [`Rotation::Failed`] when any failure was
///   one waiting does not fix, else [`Rotation::Busy`].
pub(crate) async fn rotate_sources<T, P, PF, R, RF>(
    urls: &[String],
    mut probe: P,
    mut attempt: R,
    classify: impl Fn(&T) -> Kind,
) -> Rotation<T>
where
    P: FnMut(String) -> PF,
    PF: std::future::Future<Output = crate::onboard::reference_reads::Probe>,
    R: FnMut(String) -> RF,
    RF: std::future::Future<Output = T>,
{
    use std::time::{Duration, Instant};
    let budget = Duration::from_secs(crate::onboard::reference_rpc::REFERENCE_READ_TIMEOUT_S);
    let mut fallback = None;
    let mut broken = None;
    let mut waitable = false;
    let mut later: Vec<(Instant, String)> = Vec::new();
    for url in urls {
        if let Some(until) = crate::onboard::reference_reads::cooling_until(url) {
            waitable = true;
            later.push((until, url.clone()));
            continue;
        }
        match try_one(url, &mut probe, &mut attempt, &classify).await {
            Step::Done(out) => return Rotation::Stood(out),
            Step::Fallback(out) => fallback = Some(out),
            Step::Busy(wait) => {
                waitable = true;
                if let Some(until) = wait.and_then(|w| Instant::now().checked_add(w)) {
                    later.push((until, url.clone()));
                }
            }
            Step::Transient => waitable = true,
            Step::Broken(out) => {
                broken.get_or_insert(out);
            }
            Step::Silent => {}
        }
    }
    later.sort_by_key(|(until, _)| *until);
    for (until, url) in later {
        if until.saturating_duration_since(Instant::now()) > budget {
            continue;
        }
        tokio::time::sleep_until(tokio::time::Instant::from_std(until)).await;
        match try_one(&url, &mut probe, &mut attempt, &classify).await {
            Step::Done(out) => return Rotation::Stood(out),
            Step::Fallback(out) => fallback = Some(out),
            Step::Broken(out) => {
                broken.get_or_insert(out);
            }
            Step::Busy(_) | Step::Transient | Step::Silent => {}
        }
    }
    match (fallback, broken) {
        (Some(out), _) => Rotation::Stood(out),
        (None, Some(out)) => Rotation::Failed(out),
        (None, None) if waitable => Rotation::Busy,
        (None, None) => Rotation::Silent,
    }
}

/// This product's remedy for a dev-contaminated fork.
const DEV_CONTAMINATED_REMEDY: &str =
    "Restart the MCP server for a clean fork, or configure [tenderly].";

/// This product's Tenderly-fallback fidelity note (it names the policy
/// layer that classifies on the deltas).
const TENDERLY_FIDELITY_NOTE: &str = "fork simulation fell back to Tenderly after an infrastructure failure: per-token asset \
     deltas are present (policy classifies on these) but absolute balances are not — Tenderly \
     reports deltas only.";

/// This product's out-of-gas remediation.
fn out_of_gas_remediation() -> String {
    format!(
        "Re-simulate: Orbit now budgets a fresh eth_estimateGas × {}% margin for both \
         the preflight and the broadcast. If this recurs at that budget, the estimate \
         itself is below what the nested chain needs — raise the margin rather than the \
         slippage, because output was never the problem.",
        100 + crate::writes::gas::MARGIN_BPS / 100
    )
}

/// makinax's result as this product shows it. Every restore matches the
/// EXACT neutral text makinax exports or renders, never a substring, so
/// nothing else can trigger it.
pub(crate) fn from_neutral(
    chain: &str,
    safe: Address,
    r: makinax::ext::SimulationResult,
) -> SimulationResult {
    let makinax::ext::SimulationResult {
        sim_receipt,
        success,
        operating_mode,
        block,
        backend,
        gas_estimate,
        gas_budget,
        expected,
        balance_diffs,
        error,
        fork_state,
        fork_state_note,
        sim_backend_fallback_from,
        fidelity_note,
        call,
        logs,
    } = r;
    // Receipt logs exist on the fork backend only, exactly where CoreWriter
    // evidence is captured.
    let core_writer = (backend == SimBackend::Fork.label())
        .then(|| core_writer_evidence(chain, success, &logs, safe))
        .flatten();
    let fork_state_note = fork_state_note.map(|note| {
        match note.strip_suffix(makinax::ext::sim::simulate::DEV_CONTAMINATED_REMEDY) {
            Some(head) => format!("{head}{DEV_CONTAMINATED_REMEDY}"),
            None => note,
        }
    });
    let neutral_tenderly_note =
        makinax::ext::sim::simulate::fidelity_note(Some(SimBackend::Fork), SimBackend::Tenderly);
    let fidelity_note = fidelity_note.map(|note| {
        if Some(&note) == neutral_tenderly_note.as_ref() {
            TENDERLY_FIDELITY_NOTE.to_string()
        } else {
            note
        }
    });
    let error = error.map(|e| {
        let mut e = crate::chain::taxonomy::restore_product_wording(e);
        if e.code == "fork_out_of_gas"
            && e.remediation.as_deref()
                == Some(makinax::ext::sim::simulate::out_of_gas_remediation().as_str())
        {
            e.remediation = Some(out_of_gas_remediation());
        }
        e
    });
    SimulationResult {
        core_writer,
        sim_receipt,
        success,
        operating_mode,
        block,
        backend,
        gas_estimate,
        gas_budget,
        expected,
        balance_diffs,
        error,
        backend_override_ignored: None,
        fork_state,
        fork_state_note,
        sim_backend_fallback_from,
        fidelity_note,
        call,
        policy: None,
        timings: None,
        ready_to_execute: None,
        next: None,
    }
}

/// CoreWriter intent exists only on HyperEVM, read from a SUCCESSFUL fork
/// receipt. Orbit's own chain table decides eligibility; the service table
/// below must never, because it answers a different question.
pub fn core_writer_evidence(
    chain: &str,
    success: bool,
    logs: &[alloy::rpc::types::Log],
    safe: Address,
) -> Option<super::corewriter::CoreWriterEvidence> {
    (success && crate::chain::chain_id_for(chain) == Some(999))
        .then(|| super::corewriter::capture(logs, safe))
}

#[cfg(test)]
mod core_writer_gate_tests {
    use super::*;
    use crate::writes::corewriter::{CORE_WRITER, RawAction};
    use alloy::primitives::Bytes;
    use alloy::rpc::types::Log;
    use alloy::sol_types::SolEvent;

    fn raw_action_log(user: Address) -> Log {
        Log {
            inner: alloy::primitives::Log {
                address: CORE_WRITER,
                data: RawAction {
                    user,
                    data: Bytes::from(vec![1, 0, 0, 1]),
                }
                .encode_log_data(),
            },
            ..Default::default()
        }
    }

    #[test]
    fn hyperevm_fork_receipts_yield_core_evidence_and_other_chains_never_do() {
        let safe = Address::repeat_byte(0xaa);
        let logs = vec![raw_action_log(safe)];
        let captured =
            core_writer_evidence("hyperevm", true, &logs, safe).expect("HyperEVM captures");
        assert!(captured.complete);
        assert_eq!(captured.actions.len(), 1);
        assert!(core_writer_evidence("base", true, &logs, safe).is_none());
        assert!(core_writer_evidence("mainnet", true, &logs, safe).is_none());
        assert!(
            core_writer_evidence("hyperevm", false, &logs, safe).is_none(),
            "a reverted call proves no intent"
        );
        let foreign = core_writer_evidence(
            "hyperevm",
            true,
            &[raw_action_log(Address::repeat_byte(0xbb))],
            safe,
        )
        .unwrap();
        assert!(
            !foreign.complete && foreign.actions.is_empty(),
            "another sender's intent is not this Safe's"
        );
        let none = core_writer_evidence("hyperevm", true, &[], safe).unwrap();
        assert!(
            none.complete && none.actions.is_empty(),
            "no RawAction log is a complete, empty read"
        );
    }
}

#[cfg(test)]
mod product_shape_tests {
    use super::*;

    fn representative_result() -> SimulationResult {
        let safe = alloy::primitives::Address::repeat_byte(0xaa);
        let mut error = crate::writes::taxonomy::DecodedError::infrastructure(
            "fork_out_of_gas",
            "explained".to_string(),
        );
        error.remediation = Some("remedy".into());
        error.details = Some(serde_json::json!({ "preflight_evidence": { "gas_limit": 7 } }));
        SimulationResult {
            core_writer: core_writer_evidence("hyperevm", true, &[], safe),
            sim_receipt: crate::writes::receipts::SimReceipt {
                id: "sr_1".into(),
                issued_block: 10,
                expires_block: 30,
            },
            success: true,
            operating_mode: "WALLED".into(),
            block: 10,
            backend: "fork".into(),
            gas_estimate: Some(21_000),
            gas_budget: Some(crate::writes::gas::GasBudget::from_estimate(
                100_000,
                "fork_preflight",
            )),
            expected: Some(ExpectedChange {
                value: "5".into(),
                change: "-1".into(),
            }),
            balance_diffs: vec![
                BalanceDiff {
                    token: "0x01".into(),
                    before: Some("10".into()),
                    after: Some("4".into()),
                    delta: "-6".into(),
                },
                BalanceDiff {
                    token: "0x02".into(),
                    before: None,
                    after: None,
                    delta: "6".into(),
                },
            ],
            error: Some(error),
            backend_override_ignored: Some("eth_call".into()),
            fork_state: Some("dev_contaminated".into()),
            fork_state_note: Some("note".into()),
            sim_backend_fallback_from: Some("fork".into()),
            fidelity_note: Some("fidelity".into()),
            call: CallEcho {
                from: "0x03".into(),
                to: "0x04".into(),
                data: "0x".into(),
                value: "0".into(),
            },
            policy: Some(serde_json::json!({ "verdict": "allow" })),
            timings: Some(serde_json::json!({ "simulate_ms": 3 })),
            ready_to_execute: None,
            next: None,
        }
    }

    /// The serialized tool JSON keeps its field order and values: this literal
    /// is the exact output of the constructor.
    #[test]
    fn the_serialized_result_is_byte_identical_to_before_the_split() {
        assert_eq!(
            serde_json::to_string(&representative_result()).unwrap(),
            r#"{"core_writer":{"account":"0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","actions":[],"complete":true,"dropped_ours":false},"sim_receipt":{"id":"sr_1","issued_block":10,"valid_for_s":40},"success":true,"operating_mode":"WALLED","block":10,"backend":"fork","gas_estimate":21000,"gas_budget":{"estimate":100000,"limit":120000,"margin_bps":2000,"source":"fork_preflight"},"expected":{"value":"5","change":"-1"},"balance_diffs":[{"token":"0x01","before":"10","after":"4","delta":"-6"},{"token":"0x02","delta":"6"}],"error":{"code":"fork_out_of_gas","selector":"0x","explanation":"explained","remediation":"remedy","raw":"0x","known":false,"details":{"preflight_evidence":{"gas_limit":7}}},"backend_override_ignored":"eth_call","fork_state":"dev_contaminated","fork_state_note":"note","sim_backend_fallback_from":"fork","fidelity_note":"fidelity","call":{"from":"0x03","to":"0x04","data":"0x","value":"0"},"policy":{"verdict":"allow"},"timings":{"simulate_ms":3}}"#
        );
    }

    fn neutral(backend: SimBackend) -> makinax::ext::SimulationResult {
        makinax::ext::SimulationResult {
            sim_receipt: SimReceipt {
                id: "sr".into(),
                issued_block: 1,
                expires_block: 2,
            },
            success: true,
            operating_mode: "OPEN".into(),
            block: 1,
            backend: backend.label().into(),
            gas_estimate: None,
            gas_budget: None,
            expected: None,
            balance_diffs: vec![],
            error: None,
            fork_state: None,
            fork_state_note: None,
            sim_backend_fallback_from: None,
            fidelity_note: None,
            call: CallEcho {
                from: "0x01".into(),
                to: "0x02".into(),
                data: "0x".into(),
                value: "0".into(),
            },
            logs: vec![],
        }
    }

    /// Each place makinax words neutrally comes back in this product's
    /// exact text.
    #[test]
    fn the_product_wording_is_restored_exactly() {
        // Dev-contaminated fork note, from makinax's own renderer.
        let forks = makinax::ext::ForkManager::new();
        forks.mark_dev_write("base");
        let (state, note) = makinax::ext::sim::simulate::fork_provenance(
            &forks,
            &makinax::ext::MakinaxConfig::default(),
            "base",
        );
        let mut r = neutral(SimBackend::Fork);
        r.fork_state = Some(state);
        r.fork_state_note = note;
        // Tenderly fallback note, from makinax's own renderer.
        r.fidelity_note = makinax::ext::sim::simulate::fidelity_note(
            Some(SimBackend::Fork),
            SimBackend::Tenderly,
        );
        // Out-of-gas remediation, from makinax's own renderer.
        let mut oog = DecodedError::infrastructure("fork_out_of_gas", "x".into());
        oog.remediation = Some(makinax::ext::sim::simulate::out_of_gas_remediation());
        r.error = Some(oog);
        let p = from_neutral("base", Address::ZERO, r);
        assert_eq!(
            p.fork_state_note.as_deref(),
            Some(
                "computed against a warm fork carrying 1 dev execution(s); it stopped re-anchoring when the first one landed, so balances and positions here are NOT the live chain's. Restart the MCP server for a clean fork, or configure [tenderly]."
            )
        );
        assert_eq!(
            p.fidelity_note.as_deref(),
            Some(
                "fork simulation fell back to Tenderly after an infrastructure failure: per-token asset deltas are present (policy classifies on these) but absolute balances are not — Tenderly reports deltas only."
            )
        );
        assert_eq!(
            p.error.unwrap().remediation.as_deref(),
            Some(
                "Re-simulate: Orbit now budgets a fresh eth_estimateGas × 120% margin for both the preflight and the broadcast. If this recurs at that budget, the estimate itself is below what the nested chain needs — raise the margin rather than the slippage, because output was never the problem."
            )
        );

        // The eth_call fallback note was already neutral: passed through.
        let mut r = neutral(SimBackend::EthCall);
        r.fidelity_note =
            makinax::ext::sim::simulate::fidelity_note(Some(SimBackend::Fork), SimBackend::EthCall);
        let before = r.fidelity_note.clone();
        assert_eq!(from_neutral("base", Address::ZERO, r).fidelity_note, before);

        // The accounting_mandatory revert keeps the signed-package remedy.
        let mut r = neutral(SimBackend::EthCall);
        r.success = false;
        r.error = Some(makinax::ext::decode_revert(
            &alloy::sol_types::SolError::abi_encode(
                &makinax::ext::bindings::IMakinaXErrors::AccountingMandatory {},
            ),
        ));
        assert_eq!(
            from_neutral("base", Address::ZERO, r)
                .error
                .unwrap()
                .remediation
                .as_deref(),
            Some(
                "Choose the matching accounting action. If it compiles to zero commands, \
                 naming it is insufficient: obtain a corrected signed package and \
                 review/activate its new root. Keep WALLED mode enabled."
            )
        );
    }

    /// CoreWriter evidence is read from the fork receipt's logs only, on
    /// HyperEVM only, and never for a failed call.
    #[test]
    fn core_writer_evidence_comes_only_from_a_successful_hyperevm_fork_receipt() {
        let safe = Address::repeat_byte(0xaa);
        assert!(
            from_neutral("hyperevm", safe, neutral(SimBackend::Fork))
                .core_writer
                .is_some()
        );
        for backend in [SimBackend::EthCall, SimBackend::Tenderly] {
            assert!(
                from_neutral("hyperevm", safe, neutral(backend))
                    .core_writer
                    .is_none(),
                "{backend:?} has no receipt"
            );
        }
        assert!(
            from_neutral("base", safe, neutral(SimBackend::Fork))
                .core_writer
                .is_none()
        );
        let mut failed = neutral(SimBackend::Fork);
        failed.success = false;
        assert!(from_neutral("hyperevm", safe, failed).core_writer.is_none());
        let p = from_neutral("base", safe, neutral(SimBackend::Fork));
        assert!(p.policy.is_none() && p.timings.is_none() && p.backend_override_ignored.is_none());
    }
}

#[cfg(test)]
mod fork_provenance_tests {
    use super::*;
    use crate::writes::ExecTarget;

    fn settings_with_dev_rpc(dev: bool) -> Settings {
        let dev_block = if dev {
            "[dev_rpc_urls]\nbase = \"http://127.0.0.1:9\"\n"
        } else {
            ""
        };
        let toml = format!(
            r#"
[mcp]
[rpc_urls]
base = "http://127.0.0.1:1"
{dev_block}
[safes.demo]
chain = "base"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000b001"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
"#,
            root = env!("CARGO_MANIFEST_DIR"),
        );
        ::config::Config::builder()
            .add_source(::config::File::from_str(&toml, ::config::FileFormat::Toml))
            .build()
            .unwrap()
            .try_deserialize()
            .unwrap()
    }

    /// The structural half: a mainnet-targeted request can never RECEIVE a dev
    /// endpoint, whatever the caller.
    #[tokio::test]
    async fn a_mainnet_sim_is_refused_a_dev_target_whatever_the_caller() {
        let forks = ForkManager::new();
        let settings = settings_with_dev_rpc(true);

        // Attached dev endpoint + mainnet target => refused, with the remedy.
        let err = forks
            .fresh_endpoint("base", &settings, ExecTarget::Mainnet)
            .await
            .expect_err("a mainnet sim must not run on a dev endpoint");
        let msg = err.to_string();
        assert!(msg.contains("dev_rpc_urls.base"), "{msg}");
        assert!(msg.contains("[tenderly]"), "must name a way out: {msg}");

        // The SAME call with a dev target is fine — this must not break dev
        // workflows, which is why refusing outright was the wrong design.
        let url = forks
            .fresh_endpoint("base", &settings, ExecTarget::Dev)
            .await
            .expect("a dev sim may use the dev endpoint");
        assert_eq!(url, "http://127.0.0.1:9");

        // Contaminated warm fork + mainnet target => refused too, naming the
        // count and the fact that a restart clears it.
        let clean = settings_with_dev_rpc(false);
        forks.mark_dev_write("base");
        let err = forks
            .fresh_endpoint("base", &clean, ExecTarget::Mainnet)
            .await
            .expect_err("a mainnet sim must not run on a contaminated fork");
        let msg = err.to_string();
        assert!(msg.contains("1 dev execution"), "{msg}");
        assert!(msg.contains("Restart"), "{msg}");
    }

    /// A fork simulation waits for the chain's fork
    /// turn: another fork user reverting its snapshot mid-flight would make an
    /// execute measure zero and pass its caps.
    #[tokio::test]
    async fn a_fork_simulation_waits_its_turn_on_the_chain() {
        use crate::chain::ProvidersExt as _;
        let settings = settings_with_dev_rpc(true);
        let cfg = settings.machines["demo"].clone();
        let providers = crate::chain::Providers::from_settings(&settings)
            .await
            .unwrap();
        let forks = ForkManager::new();
        let receipts = SimReceiptStore::new(20);
        let built = BuiltCall {
            to: alloy::primitives::Address::repeat_byte(0x33),
            data: Default::default(),
            value: Default::default(),
            label: "harvest",
            summary_json: "{}".into(),
            affected_tokens: vec![],
            is_manage_position: false,
            has_real_accounting: false,
        };
        let held = forks.exclusive("base").await;
        let run = simulate(
            "demo",
            &cfg,
            &built,
            alloy::primitives::Address::repeat_byte(0x44),
            SimBackend::Fork,
            &providers,
            &forks,
            &receipts,
            &settings,
            None,
            ExecTarget::Dev,
        );
        tokio::pin!(run);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(400), &mut run)
                .await
                .is_err(),
            "the simulation ran while another fork user held the chain"
        );
        drop(held);
        // Once released it runs (and fails fast here: nothing listens).
        let _ = tokio::time::timeout(std::time::Duration::from_secs(30), run)
            .await
            .expect("the simulation runs once the chain is released");
    }
}

/// End to end on a local anvil: a JSON-RPC proxy in front of the fork forces the
/// interleaving in which simulation B (execute's preflight) reverts its snapshot after
/// simulation A's send and before A reads its post-state balances.
///
/// The proxy parks each step until the other side has reached the point the race needs,
/// with a short timeout, so:
/// - without the fork turn the interleaving happens every time and A reads
///   a zero delta (red);
/// - with the fork turn B cannot start until A is done, every park times
///   out, and A measures the transfer (green).
///
/// Needs `anvil` on PATH, so it is ignored by default (CI has no foundry):
///   cargo test --lib concurrent_fork_simulations_cannot_erase -- --ignored
#[cfg(test)]
mod fork_interleaving_tests {
    use super::*;
    use crate::chain::ProvidersExt as _;
    use crate::writes::ExecTarget;
    use alloy::{
        node_bindings::Anvil,
        primitives::{Address, U256},
        sol,
        sol_types::SolCall,
    };
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };

    sol! {
        function transfer(address to, uint256 amount) returns (bool);
        function mint(address to, uint256 amount);
    }

    /// A six-decimal token: `balanceOf`, `decimals`, `mint`, `transfer`.
    const TOKEN_RUNTIME: &str = "0x608060405234801561000f575f5ffd5b506004361061004a575f3560e01c8063313ce5671461004e57806340c10f191461006257806370a0823114610077578063a9059cbb146100a4575b5f5ffd5b604051600681526020015b60405180910390f35b61007561007036600461016e565b6100c7565b005b610096610085366004610196565b5f6020819052908152604090205481565b604051908152602001610059565b6100b76100b236600461016e565b6100f7565b6040519015158152602001610059565b6001600160a01b0382165f90815260208190526040812080548392906100ee9084906101ca565b90915550505050565b335f908152602081905260408120805483919083906101179084906101dd565b90915550506001600160a01b0383165f90815260208190526040812080548492906101439084906101ca565b9091555060019150505b92915050565b80356001600160a01b0381168114610169575f5ffd5b919050565b5f5f6040838503121561017f575f5ffd5b61018883610153565b946020939093013593505050565b5f602082840312156101a6575f5ffd5b6101af82610153565b9392505050565b634e487b7160e01b5f52601160045260245ffd5b8082018082111561014d5761014d6101b6565b8181038181111561014d5761014d6101b656fea2646970667358221220aed006b7cf5925537c2982659a50ad8f5452b58b53f00d1d80f83968bca3b1fd64736f6c63430008240033";

    #[derive(Default)]
    struct Schedule {
        snapshots: AtomicUsize,
        reverts: AtomicUsize,
        sends: AtomicUsize,
        b_send_arrived: AtomicBool,
        a_hash: Mutex<Option<serde_json::Value>>,
        a_receipt_seen: AtomicBool,
        a_post_taken: AtomicBool,
        a_post_held: AtomicBool,
    }

    async fn park_until(cond: impl Fn() -> bool) {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(1500);
        while !cond() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }

    async fn proxy(
        axum::extract::State((upstream, s)): axum::extract::State<(String, Arc<Schedule>)>,
        axum::Json(req): axum::Json<serde_json::Value>,
    ) -> axum::Json<serde_json::Value> {
        let method = req["method"].as_str().unwrap_or_default().to_string();
        match method.as_str() {
            "eth_sendTransaction" => {
                if s.sends.fetch_add(1, Ordering::SeqCst) == 0 {
                    // A's send: wait until B has snapshotted AND reached its own send.
                    park_until(|| s.b_send_arrived.load(Ordering::SeqCst)).await;
                } else {
                    // B's send: wait until A is parked reading its post-state.
                    s.b_send_arrived.store(true, Ordering::SeqCst);
                    park_until(|| s.a_post_held.load(Ordering::SeqCst)).await;
                }
            }
            "eth_call"
                if s.a_receipt_seen.load(Ordering::SeqCst)
                    && !s.a_post_taken.swap(true, Ordering::SeqCst) =>
            {
                // A's first post-state read: wait until B has reverted.
                s.a_post_held.store(true, Ordering::SeqCst);
                park_until(|| s.reverts.load(Ordering::SeqCst) > 0).await;
            }
            _ => {}
        }
        let resp: serde_json::Value = reqwest::Client::new()
            .post(&upstream)
            .json(&req)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        match method.as_str() {
            "evm_snapshot" => {
                s.snapshots.fetch_add(1, Ordering::SeqCst);
            }
            "evm_revert" => {
                s.reverts.fetch_add(1, Ordering::SeqCst);
            }
            "eth_sendTransaction" => {
                let mut h = s.a_hash.lock().unwrap();
                if h.is_none() {
                    *h = Some(resp["result"].clone());
                }
            }
            "eth_getTransactionReceipt"
                if !resp["result"].is_null()
                    && Some(&req["params"][0]) == s.a_hash.lock().unwrap().as_ref() =>
            {
                s.a_receipt_seen.store(true, Ordering::SeqCst);
            }
            _ => {}
        }
        axum::Json(resp)
    }

    async fn rpc(url: &str, method: &str, params: serde_json::Value) -> serde_json::Value {
        reqwest::Client::new()
            .post(url)
            .json(&serde_json::json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap()
    }

    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "spawns a local anvil; run with --ignored"]
    async fn concurrent_fork_simulations_cannot_erase_each_others_transfer() {
        let anvil = Anvil::new()
            .chain_id(8453)
            .try_spawn()
            .expect("anvil on PATH");
        let upstream = anvil.endpoint();
        let token = Address::repeat_byte(0x33);
        let safe = Address::repeat_byte(0x55);
        let recipient = Address::repeat_byte(0x66);
        let other = Address::repeat_byte(0x22);
        rpc(
            &upstream,
            "anvil_setCode",
            serde_json::json!([token, TOKEN_RUNTIME]),
        )
        .await;
        let mint = mintCall {
            to: safe,
            amount: U256::from(20_000_000u64),
        }
        .abi_encode();
        let funder = anvil.addresses()[0];
        let r = rpc(
            &upstream,
            "eth_sendTransaction",
            serde_json::json!([{"from": funder, "to": token, "data": alloy::primitives::Bytes::from(mint)}]),
        )
        .await;
        assert!(r["error"].is_null(), "{r}");

        let schedule = Arc::new(Schedule::default());
        let app = axum::Router::new()
            .route("/", axum::routing::post(proxy))
            .with_state((upstream.clone(), schedule.clone()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_url = format!("http://{}", listener.local_addr().unwrap());
        // The port may have served an earlier stand-in; its pace must not carry over.
        crate::chain::pacing::forget(&proxy_url);
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let toml = format!(
            r#"
[mcp]
[rpc_urls]
base = "{upstream}"
[dev_rpc_urls]
base = "{proxy_url}"
[safes.demo]
chain = "base"
safe = "{safe}"
module = "{module}"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
"#,
            module = Address::repeat_byte(0x44),
            root = env!("CARGO_MANIFEST_DIR"),
        );
        let settings: Settings = ::config::Config::builder()
            .add_source(::config::File::from_str(&toml, ::config::FileFormat::Toml))
            .build()
            .unwrap()
            .try_deserialize()
            .unwrap();
        let cfg = settings.machines["demo"].clone();
        let providers = crate::chain::Providers::from_settings(&settings)
            .await
            .unwrap();
        let forks = Arc::new(ForkManager::new());
        let receipts = Arc::new(SimReceiptStore::new(20));
        let call = |amount: u64| BuiltCall {
            to: token,
            data: transferCall {
                to: recipient,
                amount: U256::from(amount),
            }
            .abi_encode()
            .into(),
            value: U256::ZERO,
            label: "harvest",
            summary_json: "{}".into(),
            affected_tokens: vec![token],
            is_manage_position: false,
            has_real_accounting: false,
        };
        let run = |built: BuiltCall, from: Address| {
            let (settings, cfg, providers, forks, receipts) = (
                settings.clone(),
                cfg.clone(),
                providers.clone(),
                forks.clone(),
                receipts.clone(),
            );
            tokio::spawn(async move {
                simulate(
                    "demo",
                    &cfg,
                    &built,
                    from,
                    SimBackend::Fork,
                    &providers,
                    &forks,
                    &receipts,
                    &settings,
                    None,
                    ExecTarget::Dev,
                )
                .await
            })
        };

        // A: the 8 USDC transfer (simulate_action).
        let a = run(call(8_000_000), safe);
        // B starts once A has snapshotted (execute's preflight, concurrently).
        park_until(|| schedule.snapshots.load(Ordering::SeqCst) > 0).await;
        let b = run(call(0), other);
        let a = a.await.unwrap().expect("A simulates");
        let b = b.await.unwrap().expect("B simulates");
        assert!(a.success && b.success);
        assert_eq!(
            a.balance_diffs[0].delta, "-8000000",
            "a concurrent fork user erased the transfer before it was measured: {:?}",
            a.balance_diffs
        );
    }
}

#[cfg(test)]
#[path = "simulate_source_tests.rs"]
mod source_tests;
