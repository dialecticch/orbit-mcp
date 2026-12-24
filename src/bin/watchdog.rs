//! orbit-watchdog — a second consumer of the loss circuit breaker.
//!
//! Deliberately dumb and SEPARATE from the operator path: no MCP, no policy
//! engine at runtime, no operator key — a guardian keystore only. It follows
//! the module's own events, estimates realized loss from on-chain data alone
//! (oracle-priced value deltas — it sees deltas, not sim context), runs the
//! SAME detection core as Orbit, and on TRIP calls `pause()` with the
//! guardian key. It must work when Orbit is compromised, misconfigured, or
//! dead — which is why it shares no process, no key, and no config with it.
//!
//! Usage: orbit-watchdog --config /path/to/watchdog.toml
//! (see packaging/watchdog.example.toml)

use std::collections::{BTreeMap, HashMap};

use alloy::{
    eips::Encodable2718,
    network::EthereumWallet,
    primitives::{Address, U256},
    providers::{Provider, ProviderBuilder},
    rpc::types::Filter,
};
use orbit_mcp::watchdog_config::{MachineEntry, WatchdogConfig};
use orbit_mcp::{
    chain::module::{IERC20, IMakinaXModule},
    policy::bleed::{self, BleedState, Observation},
};

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct MachineState {
    cursor_block: u64,
    observations: Vec<Observation>,
    /// positionId → last event-observed value (raw accounting units). Loss
    /// is measured against the value just before each action's own transaction;
    /// this is the baseline only for what can't be measured that way.
    position_values: HashMap<String, U256>,
    /// positionId → the debt flag of the last verified instruction for it. An
    /// action Orbit can't match to one of its actions nets a known debt the other
    /// way round; a position not here keeps the asset sign.
    #[serde(default)]
    position_debt: HashMap<String, bool>,
    cooldown_s: u64,
    acct_ccy: Address,
    max_window_loss_raw: Option<U256>,
    paused_notified: bool,
    #[serde(default)]
    pending_trip: Option<bleed::TripEvidence>,
    #[serde(default)]
    pause_attempt: Option<PauseAttempt>,
    /// Deposits/withdrawals whose pre-transaction value the node said it could
    /// not serve yet; read again on later polls (see [`REMEASURE_TRIES`]).
    #[serde(default)]
    pending_measures: Vec<PendingMeasure>,
    /// The RPC asked not to be asked for logs before this time (unix ms). Only
    /// log reads wait; detection and a pause never do.
    #[serde(default)]
    scan_not_before_ms: Option<i64>,
    /// The widest log range the connection last answered, learned by
    /// halving and kept across polls, so a range limit is not learned again
    /// from the full backlog every poll. Kept for this process only.
    #[serde(skip)]
    scan_span: Option<u64>,
    /// Observations (by `ref_id`) whose flows were priced at the latest block
    /// because the node no longer serves the transaction's block.
    #[serde(default)]
    priced_late: Vec<String>,
    /// This poll's RPC ignores block tags ([`orbit_mcp::chain::block_tags`]):
    /// no past-block read feeds the loss check. Probed, never saved.
    #[serde(skip)]
    no_history: bool,
    /// This poll's endpoint list, for the state witness. Never saved.
    #[serde(skip)]
    rpc_endpoints: Vec<String>,
    /// The module's position loss caps (bps) as last read by the on-chain
    /// shortcut.
    #[serde(default)]
    module_caps: Option<(U256, U256)>,
    /// The module's caps (bps) when one is 100% or more: numbers only, the
    /// sentence is rendered from them.
    #[serde(default)]
    unbounded_caps: Option<(U256, U256)>,
    /// No configured connection serves logs back to `cursor`; seen on `polls`
    /// polls in a row. Cleared once a chunk is read.
    #[serde(default)]
    unserved: Option<Unserved>,
    /// The latest stretch of blocks no connection could read, which the
    /// watchdog carried on past. Reported, never dropped silently.
    #[serde(default)]
    skipped: Option<orbit_mcp::watchdog_runtime::SkippedGap>,
    /// The stretches skipped before `skipped`, kept (and shown in health) while
    /// the loss window still reaches into them.
    #[serde(default)]
    earlier_skipped: Vec<orbit_mcp::watchdog_runtime::SkippedGap>,
    /// When a poll of this process last read every block up to the head
    /// (unix). Never saved: a fresh start has read nothing yet, so a "slow
    /// down" answer alone never confirms it.
    #[serde(skip)]
    read_to_head_unix: Option<i64>,
    /// A HyperEVM Safe's Hyperliquid account: cursors, realized losses in the
    /// window, and the last positions read. Empty on other networks.
    #[serde(default)]
    hl: orbit_mcp::watchdog_hyperliquid::Watch,
}

/// where the connection stopped serving logs, and for how long.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Unserved {
    cursor: u64,
    /// The oldest block any connection was found to serve, over the polls
    /// counted (the most conservative line: one misplaced search never
    /// moves it up).
    first_served: u64,
    /// Polls in a row with the same answer at `cursor`; any other answer in
    /// between starts the count again.
    polls: u32,
    /// The configured connection (1-based) that keeps the watchdog from
    /// carrying on, and why; `None` when every connection refused.
    #[serde(default)]
    blocker: Option<(usize, Blocker)>,
    /// The probe phases (0 up to UNSERVED_POLLS) checked under this same count
    /// (same cursor and blocker). A skip needs every one; a state saved without
    /// this field has none (fail closed).
    #[serde(default)]
    phases: Vec<u32>,
}

/// the probe phase for this check: the lowest one not yet checked
/// under the count at `cursor` (0 when there is none, or all were).
fn next_phase(prev: Option<&Unserved>, cursor: u64) -> u32 {
    let done = prev
        .filter(|u| u.cursor == cursor)
        .map_or(&[][..], |u| &u.phases[..]);
    (0..UNSERVED_POLLS).find(|p| !done.contains(p)).unwrap_or(0)
}

/// the count after this check. It carries on only with the same
/// cursor and blocker; anything else starts it again, phases included, so
/// the phases and the polls are always counted under one key.
fn count_unserved(
    prev: Option<&Unserved>,
    cursor: u64,
    first: u64,
    blocker: Option<(usize, Blocker)>,
    phase: u32,
) -> Unserved {
    match prev.filter(|u| u.cursor == cursor && u.blocker == blocker) {
        Some(u) => {
            let mut phases = u.phases.clone();
            if !phases.contains(&phase) {
                phases.push(phase);
                phases.sort_unstable();
            }
            Unserved {
                cursor,
                first_served: u.first_served.min(first),
                polls: u.polls.saturating_add(1),
                blocker,
                phases,
            }
        }
        None => Unserved {
            cursor,
            first_served: first,
            polls: 1,
            blocker,
            phases: vec![phase],
        },
    }
}

/// a skip is confirmed only after UNSERVED_POLLS checks in a row
/// under one count that together asked every probe phase.
fn skip_confirmed(u: &Unserved) -> bool {
    u.polls >= UNSERVED_POLLS && (0..UNSERVED_POLLS).all(|p| u.phases.contains(&p))
}

/// how many of the confirming checks are done, for the words.
fn checks_done(u: &Unserved) -> u32 {
    u.polls
        .min(u32::try_from(u.phases.len()).unwrap_or(u32::MAX))
        .min(UNSERVED_POLLS)
}

/// A poll's problem, with its kind, so each Safe's health names the right
/// remedy.
#[derive(Debug)]
struct Problem {
    kind: orbit_mcp::watchdog_runtime::ProblemKind,
    message: String,
}
impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for Problem {}
fn problem(
    kind: orbit_mcp::watchdog_runtime::ProblemKind,
    message: impl Into<String>,
) -> eyre::Report {
    eyre::Report::new(Problem {
        kind,
        message: message.into(),
    })
}
/// The kind of a poll's error.
fn kind_of(e: &eyre::Report) -> orbit_mcp::watchdog_runtime::ProblemKind {
    use orbit_mcp::watchdog_runtime::ProblemKind as K;
    if let Some(p) = e.downcast_ref::<Problem>() {
        p.kind
    } else if e.downcast_ref::<CannotPay>().is_some() {
        K::GuardianGas
    } else if e.downcast_ref::<HeadLag>().is_some_and(|l| l.slowed) {
        K::RateLimited
    } else if e.downcast_ref::<HeadLag>().is_some() {
        K::NodeLag
    } else if rate_limited_report(e) {
        K::RateLimited
    } else {
        K::Other
    }
}

/// Any read in a poll that the connection refused with "slow down" (with or
/// without a wait it names), wherever it sits in the error's causes. Decided
/// on the error's structure, never its words.
fn rate_limited_report(e: &eyre::Report) -> bool {
    e.chain().any(|cause| {
        orbit_mcp::watchdog_runtime::transport_error_in(cause).is_some_and(|t| {
            orbit_mcp::watchdog_runtime::rate_limited(t)
                || orbit_mcp::watchdog_runtime::provider_retry_hint(t).is_some()
        })
    })
}

/// A deposit or withdrawal waiting to be measured again.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct PendingMeasure {
    transaction_hash: alloy::primitives::B256,
    position_id: U256,
    block: u64,
    /// When the action's block was mined (the observation itself is stamped
    /// when it is finally measured).
    ts_unix: i64,
    value_new: U256,
    /// The last value seen before this action: the conservative fallback.
    last_seen: Option<U256>,
    tries: u32,
    /// When it started waiting (unix ms). Reads with no answer use no tries and
    /// never settle it: past [`wait_bound_ms`] the owner is told the RPC is not
    /// answering.
    #[serde(default)]
    since_ms: Option<i64>,
    /// What to do when it is read again.
    #[serde(default)]
    retry: Retry,
    /// The event says the module checked it on chain (`withAccountingChecks`).
    #[serde(default)]
    module_checked: bool,
}

/// What a waiting action needs when it is read again.
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(tag = "t")]
enum Retry {
    /// Read the value before it again, and measure it.
    #[default]
    Measure,
    /// Check it against `last_seen`, leaving out `exempt` (anomalous, or the
    /// fallback): only its prices got no answer.
    Conservative {
        kind: String,
        exempt: Vec<Address>,
        reason: String,
        /// each position's move (several in one transaction); empty
        /// for one position, read from `last_seen` and `value_new`.
        #[serde(default)]
        moves: Vec<orbit_mcp::chain::position_value::PositionMove>,
    },
    /// An action the module checked on chain whose receipt check got no
    /// answer (the caps, the receipt, a price).
    OnChain,
    /// A swap whose prices got no answer.
    Swap {
        ref_id: String,
        input_token: Address,
        input_amount: U256,
        output_token: Address,
        output_amount: U256,
    },
}

/// A new waiting action.
#[allow(clippy::too_many_arguments)]
fn waiting(
    transaction_hash: alloy::primitives::B256,
    position_id: U256,
    block: u64,
    ts_unix: i64,
    value_new: U256,
    last_seen: Option<U256>,
    retry: Retry,
) -> PendingMeasure {
    PendingMeasure {
        transaction_hash,
        position_id,
        block,
        ts_unix,
        value_new,
        last_seen,
        tries: 0,
        since_ms: Some(chrono::Utc::now().timestamp_millis()),
        retry,
        module_checked: false,
    }
}

/// Keep an observation, marking it when its flows were priced late.
fn record(st: &mut MachineState, o: Observation, late: bool) {
    if late {
        tracing::info!(ref_id = %o.ref_id, "the node no longer serves the transaction's block; priced at the latest block");
        st.priced_late.push(o.ref_id.clone());
    }
    st.observations.push(o);
}

/// Price one flow at the transaction's block. A node that does not serve that
/// block's state (pruned history, a missing trie node) is priced at the latest
/// block and `late` is set: a normal measurement, never a strike.
#[allow(clippy::too_many_arguments)]
async fn price_at_block<P: Provider<alloy::network::Ethereum>>(
    provider: &P,
    module: Address,
    acct_ccy: Address,
    token: Address,
    amount: U256,
    block: u64,
    late: &std::cell::Cell<bool>,
    no_history: bool,
) -> Result<U256, orbit_mcp::chain::position_value::Unpriced> {
    use orbit_mcp::chain::position_value::{Unpriced, price_flow};
    // An RPC that ignores block tags: the transaction's block is not served.
    if no_history {
        let value = price_flow(
            provider,
            module,
            Address::ZERO,
            acct_ccy,
            token,
            amount,
            None,
        )
        .await?;
        late.set(true);
        return Ok(value);
    }
    match price_flow(
        provider,
        module,
        Address::ZERO,
        acct_ccy,
        token,
        amount,
        Some(block),
    )
    .await
    {
        Ok(value) => Ok(value),
        // Only a node that did not answer, or cannot serve that block, is
        // asked at the latest block; whatever the contract answered stands.
        Err(e @ (Unpriced::NoRoute | Unpriced::Other(_))) => Err(e),
        Err(Unpriced::Unanswered(_) | Unpriced::Unserved(_)) => {
            let value = price_flow(
                provider,
                module,
                Address::ZERO,
                acct_ccy,
                token,
                amount,
                None,
            )
            .await?;
            late.set(true);
            Ok(value)
        }
    }
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct PauseAttempt {
    nonce: u64,
    transaction_hash: Option<alloy::primitives::B256>,
    requested_unix: i64,
    #[serde(default)]
    signed_raw: Option<alloy::primitives::Bytes>,
    #[serde(default)]
    broadcasts: u8,
    /// Earlier versions of this pause, at the same nonce with a lower fee. Any one of them may be
    /// the one that is mined.
    #[serde(default)]
    replaced: Vec<alloy::primitives::B256>,
}

/// Longest wait for one connection to prepare a pause, while another is left to try.
const PAUSE_PREPARE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
/// A pause with no receipt is sent again every poll, and every this many sends with a higher fee.
const PAUSE_RAISE_EVERY: u8 = 3;
/// The fee is raised to at most this many times what the network asks for now.
const PAUSE_FEE_CEILING: u128 = 4;

/// The most one send of a pause takes over all connections: other Safes wait behind it.
const PAUSE_SEND_CAP: std::time::Duration = std::time::Duration::from_secs(10);
/// How long the other connections still get once one has taken the pause.
const PAUSE_SEND_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

/// The emergency path's connection: bounded in time, never waiting for the endpoint's shared pace,
/// and asking again only briefly when the endpoint is busy.
fn pause_client(url: &str) -> eyre::Result<alloy::rpc::client::RpcClient> {
    let transport = orbit_mcp::chain::pacing::PacedHttp::priority(
        alloy::transports::http::reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .unwrap_or_default(),
        url.parse()?,
    );
    Ok(alloy::rpc::client::RpcClient::new(transport, false))
}

/// A signed pause, ready to save and send.
struct SignedPause {
    nonce: u64,
    hash: alloy::primitives::B256,
    raw: alloy::primitives::Bytes,
}

enum PauseNonce {
    /// The guardian's next one, but at least this.
    Next(u64),
    /// Take the place of this attempt, at a higher fee when its transaction is known.
    Replace(PauseAttempt),
}

/// Sign a pause through the first connection that can prepare it. `None`: the fee can't be raised
/// further (the ceiling, or what the guardian holds).
async fn sign_pause(
    urls: &[String],
    wallet: &EthereumWallet,
    scope: &orbit_mcp::watchdog_runtime::Scope,
    nonce: &PauseNonce,
) -> eyre::Result<Option<SignedPause>> {
    let mut last = eyre::eyre!("no connection is set for this network");
    for (i, url) in urls.iter().enumerate() {
        let attempt = sign_pause_on(url, wallet, scope, nonce);
        let result = if i + 1 < urls.len() {
            tokio::time::timeout(PAUSE_PREPARE_TIMEOUT, attempt)
                .await
                .unwrap_or_else(|_| Err(eyre::eyre!("the connection did not answer in time")))
        } else {
            attempt.await
        };
        match result {
            Ok(signed) => return Ok(signed),
            Err(e) => {
                last = eyre::eyre!("{}", orbit_mcp::redact::scrub(&e.to_string()));
                tracing::error!(connection = i, error = %last, "a connection could not prepare the pause");
            }
        }
    }
    Err(last)
}

async fn sign_pause_on(
    url: &str,
    wallet: &EthereumWallet,
    scope: &orbit_mcp::watchdog_runtime::Scope,
    nonce: &PauseNonce,
) -> eyre::Result<Option<SignedPause>> {
    use alloy::consensus::Transaction;
    let provider = ProviderBuilder::new()
        .wallet(wallet.clone())
        .connect_client(pause_client(url)?);
    eyre::ensure!(
        provider.get_chain_id().await? == scope.chain_id,
        "Watchdog pause endpoint chain mismatch"
    );
    let module = IMakinaXModule::new(scope.module, &provider);
    let mut call = module.pause();
    let nonce = match nonce {
        PauseNonce::Next(at_least) => provider
            .get_transaction_count(scope.guardian)
            .pending()
            .await?
            .max(*at_least),
        PauseNonce::Replace(attempt) => {
            if let Some(raw) = &attempt.signed_raw {
                use alloy::eips::Decodable2718;
                let old = alloy::consensus::TxEnvelope::decode_2718(&mut raw.as_ref())?;
                let raised = |v: u128| v.saturating_add(v / 4).saturating_add(1);
                let now = provider.estimate_eip1559_fees().await?;
                let max = raised(old.max_fee_per_gas());
                if max > now.max_fee_per_gas.saturating_mul(PAUSE_FEE_CEILING) {
                    return Ok(None);
                }
                let max = max.max(now.max_fee_per_gas);
                let tip = raised(old.max_priority_fee_per_gas().unwrap_or_default())
                    .max(now.max_priority_fee_per_gas)
                    .min(max);
                let cost = U256::from(max).saturating_mul(U256::from(old.gas_limit()));
                if cost > provider.get_balance(scope.guardian).await? {
                    return Ok(None);
                }
                call = call
                    .gas(old.gas_limit())
                    .max_fee_per_gas(max)
                    .max_priority_fee_per_gas(tip);
            }
            attempt.nonce
        }
    };
    let filled = provider
        .fill(call.nonce(nonce).into_transaction_request())
        .await?;
    let envelope = filled
        .as_envelope()
        .ok_or_else(|| eyre::eyre!("Watchdog pause could not be signed"))?;
    let raw: alloy::primitives::Bytes = envelope.encoded_2718().into();
    Ok(Some(SignedPause {
        nonce,
        hash: alloy::primitives::keccak256(&raw),
        raw,
    }))
}

/// Send signed pauses, in order, through every connection. Whether one connection took the last.
/// A connection that never answers doesn't hold up the next Safe; what it didn't take is sent again
/// at the next poll.
async fn send_pause(urls: &[String], raws: &[alloy::primitives::Bytes]) -> bool {
    send_pause_within(urls, raws, PAUSE_SEND_CAP, PAUSE_SEND_GRACE).await
}

async fn send_pause_within(
    urls: &[String],
    raws: &[alloy::primitives::Bytes],
    cap: std::time::Duration,
    grace: std::time::Duration,
) -> bool {
    use futures::StreamExt as _;
    // Every transaction gets its turn within the cap, however slow the ones before it are.
    let each = cap / u32::try_from(raws.len().max(1)).unwrap_or(u32::MAX);
    let sends = urls.iter().enumerate().map(|(i, url)| async move {
        let provider = ProviderBuilder::new().connect_client(match pause_client(url) {
            Ok(client) => client,
            Err(_) => return false,
        });
        let mut taken = false;
        for raw in raws {
            taken = match tokio::time::timeout(each, provider.send_raw_transaction(raw)).await {
                Ok(Ok(pending)) => *pending.tx_hash() == alloy::primitives::keccak256(raw),
                Err(_) => {
                    tracing::warn!(connection = i, "a connection did not answer to the pause in time");
                    false
                }
                Ok(Err(e)) => {
                    tracing::warn!(connection = i, error = %orbit_mcp::redact::url(&e.to_string()), "a connection did not take the pause");
                    false
                }
            };
        }
        taken
    });
    let mut sends: futures::stream::FuturesUnordered<_> = sends.collect();
    let mut until = tokio::time::Instant::now() + cap;
    let mut taken = false;
    while let Ok(Some(took)) = tokio::time::timeout_at(until, sends.next()).await {
        if took && !taken {
            taken = true;
            until = until.min(tokio::time::Instant::now() + grace);
        }
    }
    taken
}

/// What became of a pause already sent.
#[derive(Debug, PartialEq)]
enum PauseOutcome {
    /// Not mined yet, or it couldn't be read.
    Waiting,
    /// Mined and it paused the module, which has since been unpaused. Unix time it was mined.
    Lifted(i64),
    /// Mined without pausing, or its nonce went to another transaction: a new one is needed.
    Failed,
}

async fn pause_outcome<P: Provider>(
    provider: &P,
    scope: &orbit_mcp::watchdog_runtime::Scope,
    attempt: &PauseAttempt,
) -> eyre::Result<PauseOutcome> {
    let mined = async || -> eyre::Result<Option<(bool, u64)>> {
        for hash in attempt.transaction_hash.iter().chain(&attempt.replaced) {
            if let Some(r) = provider.get_transaction_receipt(*hash).await?
                && let Some(block) = r.block_number
            {
                return Ok(Some((r.status(), block)));
            }
        }
        Ok(None)
    };
    let mut found = mined().await?;
    if found.is_none() {
        if provider.get_transaction_count(scope.guardian).await? <= attempt.nonce {
            return Ok(PauseOutcome::Waiting);
        }
        // It may have been mined between the two reads.
        found = mined().await?;
    }
    let Some((true, block)) = found else {
        return Ok(PauseOutcome::Failed);
    };
    // The module read before this may be older than the receipt: read it again, not before it.
    let head = provider.get_block_number().await?;
    if head < block
        || IMakinaXModule::new(scope.module, provider)
            .paused()
            .block(head.into())
            .call()
            .await?
    {
        return Ok(PauseOutcome::Waiting);
    }
    let at = provider
        .get_block_by_number(block.into())
        .await?
        .ok_or_else(|| eyre::eyre!("the pause's block could not be read"))?;
    Ok(PauseOutcome::Lifted(
        i64::try_from(at.header.timestamp).unwrap_or(i64::MAX),
    ))
}

fn detection(state: &MachineState, now: i64, rules: &bleed::CircuitBreaker) -> BleedState {
    match &state.pending_trip {
        Some(evidence) => BleedState::Tripped {
            evidence: evidence.clone(),
        },
        None => {
            // An action that could not be valued is never a zero loss: it counts
            // as a bleeding action. Its loss stays unknown, so it adds the least amount
            // the detector can see.
            let mut observations: Vec<Observation> = state
                .observations
                .iter()
                .map(|o| {
                    if o.kind == UNVALUED {
                        Observation {
                            realized_loss_raw: U256::from(1),
                            max_allowed_loss_raw: U256::from(1),
                            ..o.clone()
                        }
                    } else {
                        o.clone()
                    }
                })
                .collect();
            // Hyperliquid's realized losses count toward the same window loss
            // limit (owner decision, 11 Dec); unrealized loss never does.
            observations.extend(orbit_mcp::watchdog_hyperliquid::breaker_observations(
                &state.hl,
                state.acct_ccy,
            ));
            bleed::evaluate(
                &observations,
                now,
                state.cooldown_s,
                rules,
                state.max_window_loss_raw,
            )
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Checkpoint {
    version: u8,
    scope: orbit_mcp::watchdog_runtime::Scope,
    state: MachineState,
}

fn checkpoint_path(
    state_dir: &std::path::Path,
    scope: &orbit_mcp::watchdog_runtime::Scope,
) -> std::path::PathBuf {
    let id = orbit_mcp::watchdog_runtime::digest(
        &serde_json::to_vec(scope).expect("serializable scope"),
    );
    orbit_mcp::watchdog_runtime::directory(state_dir)
        .join("observations")
        .join(format!("{id}.json"))
}

fn load_checkpoint(
    state_dir: &std::path::Path,
    scope: &orbit_mcp::watchdog_runtime::Scope,
) -> eyre::Result<Option<MachineState>> {
    let path = checkpoint_path(state_dir, scope);
    match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => {
            return Err(eyre::eyre!(
                "Watchdog observation checkpoint is unavailable"
            ));
        }
        Ok(_) => (),
    }
    let bytes = orbit_mcp::watchdog_config::read(&path).map_err(eyre::Report::msg)?;
    let saved: Checkpoint = serde_json::from_slice(&bytes)
        .map_err(|_| eyre::eyre!("Watchdog observation checkpoint is invalid"))?;
    eyre::ensure!(
        saved.version == 1 && saved.scope == *scope,
        "Watchdog observation checkpoint scope/version mismatch"
    );
    Ok(Some(saved.state))
}

fn save_checkpoint(
    state_dir: &std::path::Path,
    scope: &orbit_mcp::watchdog_runtime::Scope,
    state: &MachineState,
) -> eyre::Result<()> {
    let bytes = serde_json::to_vec(&Checkpoint {
        version: 1,
        scope: scope.clone(),
        state: state.clone(),
    })?;
    eyre::ensure!(
        bytes.len() <= 1_048_576,
        "Watchdog observations exceed the supported checkpoint size; coverage is unverified"
    );
    orbit_mcp::watchdog_config::save(&checkpoint_path(state_dir, scope), &bytes)
        .map_err(eyre::Report::msg)
}

/// The runtime with Orbit's worker stack
/// ([`orbit_mcp::runtime::WORKER_STACK_BYTES`]), not tokio's default.
fn main() -> eyre::Result<()> {
    orbit_mcp::runtime::build()?.block_on(run())
}

async fn run() -> eyre::Result<()> {
    // A TEST build says so before anything else (no-op in a release).
    orbit_mcp::acceptance_fixtures::announce("orbit-watchdog");
    // Route by level so normal operation is not mistaken for errors: INFO and
    // below (the operational lines) → stdout; WARN/ERROR → stderr. A supervisor
    // that greps stderr for problems then sees only actual problems.
    use tracing_subscriber::fmt::writer::MakeWriterExt;
    let writer = std::io::stderr
        .with_max_level(tracing::Level::WARN)
        .or_else(std::io::stdout);
    tracing_subscriber::fmt()
        // Every log line is scrubbed on its way out.
        .with_writer(orbit_mcp::redact::ScrubbingMakeWriter(writer))
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let argv: Vec<String> = std::env::args().collect();
    if matches!(
        argv.get(1).map(String::as_str),
        Some("--version") | Some("-V")
    ) {
        println!(
            "orbit-watchdog (Dialectic Orbit) {} ({}){}",
            env!("CARGO_PKG_VERSION"),
            env!("ORBIT_GIT_SHA"),
            orbit_mcp::acceptance_fixtures::VERSION_SUFFIX,
        );
        return Ok(());
    }
    // --help must describe and exit 0 rather than fall into the missing-config
    // error. Checked anywhere in argv, same as the Orbit binary.
    if argv
        .iter()
        .skip(1)
        .any(|a| a == "--help" || a == "-h" || a == "help")
    {
        println!(
            "orbit-watchdog — independent loss circuit breaker for makinaX safes\n\n\
             USAGE\n\
             \x20 orbit-watchdog --config <watchdog.toml>   run the watchdog loop\n\
             \x20 orbit-watchdog --turn-off --config <watchdog.toml>  turn protection off here and keep it off\n\
             \x20 orbit-watchdog --remove-login-start --config <watchdog.toml>   don't start at login\n\
             \x20 orbit-watchdog --restore-login-start --config <watchdog.toml>  start at login again\n\
             \x20 orbit-watchdog --version | -V             version + commit\n\
             \x20 orbit-watchdog --help | -h                this text\n\n\
             Config template: watchdog.example.toml, shipped in the package's share/ \
             directory (see `orbit-mcp --help` for where that lives on this machine)."
        );
        return Ok(());
    }
    #[cfg(unix)]
    if let Some(code) = orbit_mcp::watchdog_autostart::command(&argv) {
        std::process::exit(code);
    }
    let cfg_path = argv
        .iter()
        .position(|a| a == "--config")
        .and_then(|i| argv.get(i + 1))
        .ok_or_else(|| eyre::eyre!("usage: orbit-watchdog --config <watchdog.toml>"))?;
    let mut config_bytes =
        orbit_mcp::watchdog_config::read(cfg_path.as_ref()).map_err(eyre::Report::msg)?;
    if let Some(expected) = argv
        .iter()
        .position(|a| a == "--expect-digest")
        .and_then(|i| argv.get(i + 1))
    {
        eyre::ensure!(
            *expected == orbit_mcp::watchdog_runtime::digest(&config_bytes),
            "The watchdog settings changed while it was being started; start it again"
        );
    }
    let mut cfg = orbit_mcp::watchdog_config::parse(&config_bytes).map_err(eyre::Report::msg)?;
    eyre::ensure!(
        !cfg.machines.is_empty(),
        "Watchdog requires at least one configured Safe"
    );
    let state_dir = cfg.state_dir.clone().unwrap_or_else(|| {
        orbit_mcp::reliability::heartbeat_dir()
            .parent()
            .unwrap()
            .to_path_buf()
    });
    let _runtime_lock =
        orbit_mcp::watchdog_runtime::RuntimeLock::acquire(&state_dir).map_err(eyre::Report::msg)?;
    let mut config_digest = orbit_mcp::watchdog_runtime::digest(&config_bytes);

    // Guardian wallet — dev_mode=false: raw private_key configs are refused,
    // exactly like Orbit's signer rules.
    let wallet = orbit_mcp::chain::signer::build_wallet(&cfg.guardian, false)
        .await?
        .ok_or_else(|| eyre::eyre!("[guardian] must configure a signer (keystore recommended)"))?;
    let guardian_addr = <EthereumWallet as alloy::network::NetworkWallet<
        alloy::network::Ethereum,
    >>::default_signer_address(&wallet);
    tracing::info!(guardian = %guardian_addr, machines = cfg.machines.len(), "watchdog starting");

    let mut scopes: Vec<_> = cfg
        .machines
        .values()
        .map(|m| {
            Ok(orbit_mcp::watchdog_runtime::Scope {
                chain_id: orbit_mcp::chain::chain_id_for(&m.chain)
                    .ok_or_else(|| eyre::eyre!("Unknown watchdog chain"))?,
                safe: m.safe,
                module: m.module,
                guardian: guardian_addr,
            })
        })
        .collect::<eyre::Result<_>>()?;
    orbit_mcp::watchdog_runtime::record(
        &state_dir,
        &config_digest,
        scopes.clone(),
        Some("Starting; first verified cycle pending".into()),
    )?;
    let mut states: BTreeMap<String, MachineState> = BTreeMap::new();
    let mut restart_control =
        match orbit_mcp::watchdog_restart::DaemonControl::register(&state_dir, &config_digest) {
            Ok(control) => Some(control),
            Err(error) => {
                tracing::warn!(%error, "Controlled restart unavailable; monitoring continues");
                None
            }
        };
    let mut cycles = 0u32;
    // The heartbeat reports poll failures, not only warnings in a log: a
    // watchdog whose RPC is dead must not read as alive.
    let mut consecutive_failures = 0u32;
    let mut head_lag_streaks: BTreeMap<String, u32> = BTreeMap::new();
    let mut held_for_restart: Option<String> = None;
    loop {
        // All previous poll/action checkpoints are durable at this boundary.
        if let Some(control) = &mut restart_control {
            match control.stop_requested(&config_digest) {
                Ok(true) => {
                    orbit_mcp::watchdog_runtime::record(&state_dir, &config_digest, scopes.clone(),
                        Some("Controlled restart requested; monitoring stopped at a durable poll boundary".into()))?;
                    return Ok(());
                }
                Err(error) => {
                    tracing::warn!(%error, "Controlled restart request refused; monitoring continues")
                }
                Ok(false) => (),
            }
        }
        let mut last_error: Option<String> = None;
        // The revision held for a service restart, said in this cycle's record
        // (None once nothing is held).
        let mut held: Option<String> = None;
        match orbit_mcp::watchdog_config::read(cfg_path.as_ref()) {
            Ok(next_bytes) => match reload_decision(&config_bytes, &next_bytes) {
                Reload::Unchanged => (),
                Reload::Apply(next) => {
                    // Existing per-Safe cursors, observations and position baselines stay intact.
                    scopes = next.scopes(guardian_addr).map_err(eyre::Report::msg)?;
                    cfg = *next;
                    config_digest = orbit_mcp::watchdog_runtime::digest(&next_bytes);
                    config_bytes = next_bytes;
                }
                Reload::Hold(revision) => {
                    if held_for_restart.as_ref() != Some(&revision) {
                        tracing::info!(
                            "New connection settings are saved; they apply when the watchdog restarts"
                        );
                    }
                    held = Some(revision);
                }
                Reload::Fail(error) => last_error = Some(error),
            },
            Err(error) => last_error = Some(error),
        }
        held_for_restart = held.clone();
        // A process-level failure (config reload) vouches for no scope.
        let process_failed = last_error.is_some();
        let result = poll_all(
            &cfg,
            &state_dir,
            &wallet,
            guardian_addr,
            &mut states,
            &mut head_lag_streaks,
            process_failed,
            &mut last_error,
        )
        .await;
        // Heartbeat: liveness AND the truth about the cycle. A watchdog that
        // is running but achieving nothing must not read as healthy.
        match &last_error {
            None => consecutive_failures = 0,
            Some(_) => consecutive_failures = consecutive_failures.saturating_add(1),
        }
        orbit_mcp::reliability::beat_with(
            &orbit_mcp::reliability::heartbeat_dir_in(&state_dir),
            "watchdog",
            chrono::Utc::now().timestamp(),
            last_error.as_deref().map(|e| (consecutive_failures, e)),
        );
        orbit_mcp::watchdog_runtime::record_cycle_status_held(
            &state_dir,
            &config_digest,
            scopes.clone(),
            last_error.clone(),
            result.healthy,
            result.unmeasured,
            result.status,
            held,
        )?;
        // Hyperliquid accounts last, under the cycle's own length: every Safe's
        // on-chain check and pause above never waits on it, and its time comes
        // out of the sleep below, so it never makes a cycle longer.
        let interval = std::time::Duration::from_secs(cfg.poll_interval_s);
        let spent = hyperliquid_phase(
            &cfg,
            &state_dir,
            guardian_addr,
            &mut states,
            &orbit_mcp::reads::hypercore::info_url(),
            interval,
        )
        .await;
        cycles += 1;
        if cfg.max_cycles.is_some_and(|max| cycles >= max) {
            tracing::info!(cycles, "max_cycles reached; exiting");
            return Ok(());
        }
        tokio::time::sleep(interval.saturating_sub(spent)).await;
    }
}

/// What a re-read of watchdog.toml means for the running watchdog.
#[derive(Debug)]
enum Reload {
    /// The file is the one loaded.
    Unchanged,
    /// A change it applies live (local settings, added coverage).
    Apply(Box<orbit_mcp::watchdog_config::WatchdogConfig>),
    /// New connections saved for a service restart (restart_watchdog
    /// on a supervised host). It keeps running on the loaded configuration
    /// and reports this revision as held; the restart applies it.
    Hold(String),
    /// Anything else: the cycle fails visibly.
    Fail(String),
}
fn reload_decision(loaded: &[u8], next: &[u8]) -> Reload {
    if next == loaded {
        return Reload::Unchanged;
    }
    match orbit_mcp::watchdog_config::validate_reload(loaded, next) {
        Ok(cfg) => Reload::Apply(Box::new(cfg)),
        Err(_) if orbit_mcp::watchdog_config::restart_only_change(loaded, next) => {
            Reload::Hold(orbit_mcp::watchdog_runtime::digest(next))
        }
        Err(error) => Reload::Fail(error),
    }
}

/// What one machine's poll means for the cycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verdict {
    /// Polled to the head (or the one-block clamp), funded.
    Healthy,
    /// Logs backend behind its head, within tolerance. The poll only returns
    /// this after the reserve check passed.
    ToleratedLag,
    Failed,
}
impl Verdict {
    /// Positive list rule: a scope is vouched for only by a poll that did not
    /// fail, and never while the process itself is failing.
    fn vouches(self, process_failed: bool) -> bool {
        !process_failed && self != Verdict::Failed
    }
}
/// Classify a poll and keep the head-lag streak.
fn judge(result: &eyre::Result<()>, streak: &mut u32) -> Verdict {
    match result {
        Ok(()) => {
            *streak = 0;
            Verdict::Healthy
        }
        Err(e) if e.downcast_ref::<HeadLag>().is_some() => {
            *streak = streak.saturating_add(1);
            if *streak < HEAD_LAG_TOLERANCE {
                Verdict::ToleratedLag
            } else {
                Verdict::Failed
            }
        }
        Err(_) => Verdict::Failed,
    }
}

/// What one cycle found, per Safe.
struct CycleResult {
    healthy: Vec<orbit_mcp::watchdog_runtime::Scope>,
    unmeasured: Vec<orbit_mcp::watchdog_runtime::ScopeUnmeasured>,
    /// Each Safe's own result and reason.
    status: Vec<orbit_mcp::watchdog_runtime::ScopeStatus>,
}

/// Add one Safe's problem to the aggregate. Every Safe's problem is kept.
fn add_problem(last_error: &mut Option<String>, line: String) {
    *last_error = Some(match last_error.take() {
        Some(earlier) => format!("{earlier}; {line}"),
        None => line,
    });
}

/// Poll every machine once. Returns the scopes vouched for and each Safe's
/// own result; `last_error` keeps every problem, for the heartbeat.
#[allow(clippy::too_many_arguments)]
async fn poll_all(
    cfg: &WatchdogConfig,
    state_dir: &std::path::Path,
    wallet: &EthereumWallet,
    guardian_addr: Address,
    states: &mut BTreeMap<String, MachineState>,
    head_lag_streaks: &mut BTreeMap<String, u32>,
    process_failed: bool,
    last_error: &mut Option<String>,
) -> CycleResult {
    let mut healthy_scopes = Vec::new();
    let mut unmeasured = Vec::new();
    let mut status = Vec::new();
    for (name, m) in &cfg.machines {
        let result = poll_machine(cfg, state_dir, name, m, wallet, guardian_addr, states).await;
        let streak = head_lag_streaks.entry(name.clone()).or_insert(0);
        let verdict = judge(&result, streak);
        match (&result, verdict) {
            (Ok(()), _) => {}
            (Err(e), Verdict::ToleratedLag) => {
                // Transient: the cycle stays healthy, nothing is resent or
                // restarted, the next poll asks again.
                tracing::info!(machine = %name, streak = *streak, error = %orbit_mcp::redact::url(&e.to_string()), "poll lagged behind the RPC head (transient; will retry)");
            }
            (Err(e), Verdict::Failed) if e.downcast_ref::<HeadLag>().is_some() => {
                tracing::warn!(machine = %name, streak = *streak, error = %orbit_mcp::redact::url(&e.to_string()), "RPC still behind its head after repeated polls");
                let what = if e.downcast_ref::<HeadLag>().is_some_and(|l| l.slowed) {
                    "asked the watchdog to slow down"
                } else {
                    "answered behind its own head"
                };
                add_problem(
                    last_error,
                    orbit_mcp::redact::url(&format!(
                        "{name}: the RPC has {what} for {streak} polls: {e}"
                    )),
                );
            }
            (Err(e), _) => {
                tracing::warn!(machine = %name, error = %orbit_mcp::redact::url(&e.to_string()), "poll failed (will retry)");
                // This string is written to the heartbeat and returned verbatim to the
                // agent by health_check. The errors come from alloy/reqwest over the
                // configured RPC URLs and reqwest's Display includes `for url (…)`, so a
                // keyed endpoint would reach an agent transcript: it is scrubbed first.
                add_problem(last_error, orbit_mcp::redact::url(&format!("{name}: {e}")));
            }
        }
        let Some(chain_id) = orbit_mcp::chain::chain_id_for(&m.chain) else {
            continue;
        };
        let scope = orbit_mcp::watchdog_runtime::Scope {
            chain_id,
            safe: m.safe,
            module: m.module,
            guardian: guardian_addr,
        };
        // What this Safe has open, from its saved state (a failed poll keeps the
        // last committed one), so the count never resets to zero.
        if let Some(st) = states.get(name) {
            let window_s = cfg.circuit_breaker.window_s(st.cooldown_s) as i64;
            let (count, mut note) = open_unmeasured(
                st,
                chrono::Utc::now().timestamp(),
                window_s,
                wait_bound_ms(cfg),
            );
            if st.no_history {
                note = if note.is_empty() {
                    orbit_mcp::chain::block_tags::NO_HISTORY.into()
                } else {
                    format!("{} {note}", orbit_mcp::chain::block_tags::NO_HISTORY)
                };
            }
            // An RPC that does not answer never pauses the Safe (a flaky RPC would
            // otherwise brick it). Instead the scope is unhealthy from the first
            // waiting action (so `watchdog_live` is missing for it), and past the
            // bound the owner is alerted on every poll until it clears.
            if silent_past_bound(st, wait_bound_ms(cfg)) > 0 {
                alert(cfg, name, "protection_not_confirmed", &note).await;
            }
            unmeasured.push(orbit_mcp::watchdog_runtime::ScopeUnmeasured {
                scope: scope.clone(),
                count,
                note,
            });
        }
        // This Safe's own result, with its reason.
        let ok = verdict.vouches(process_failed);
        let (kind, reason) = match (&result, verdict) {
            (Ok(()), _) | (Err(_), Verdict::ToleratedLag) if !process_failed => {
                (orbit_mcp::watchdog_runtime::ProblemKind::None, None)
            }
            (Err(e), Verdict::Failed) if e.downcast_ref::<HeadLag>().is_some() => (
                kind_of(e),
                Some(if e.downcast_ref::<HeadLag>().is_some_and(|l| l.slowed) {
                    format!(
                        "The network connection has asked the watchdog to slow down for {streak} checks in a row: {e}"
                    )
                } else {
                    format!(
                        "The network connection has answered behind its own latest block for {streak} checks in a row: {e}"
                    )
                }),
            ),
            (Err(e), Verdict::Failed) => (kind_of(e), Some(e.to_string())),
            _ => (
                orbit_mcp::watchdog_runtime::ProblemKind::Other,
                last_error.clone(),
            ),
        };
        let saved = states.get(name);
        let window_s = saved.map_or(0, |st| cfg.circuit_breaker.window_s(st.cooldown_s) as i64);
        status.push(orbit_mcp::watchdog_runtime::ScopeStatus {
            scope: scope.clone(),
            ok,
            kind,
            reason: reason.map(|r| orbit_mcp::redact::url(&r)),
            skipped: saved.and_then(|st| st.skipped.clone()),
            earlier_skipped: saved.map_or_else(Vec::new, |st| {
                earlier_skipped_in_window(st, chrono::Utc::now().timestamp(), window_s)
            }),
            confirmed_again_unix: saved.and_then(|st| {
                skipped_in_window(st, chrono::Utc::now().timestamp(), window_s).map(|(_, at)| at)
            }),
            hyperliquid: saved
                .filter(|st| {
                    chain_id == orbit_mcp::watchdog_hyperliquid::CHAIN_ID
                        && st.hl.last_try_unix.is_some()
                })
                .map(|st| {
                    orbit_mcp::watchdog_hyperliquid::status(
                        &st.hl,
                        st.acct_ccy,
                        chrono::Utc::now().timestamp(),
                        window_s,
                    )
                }),
        });
        if ok {
            healthy_scopes.push(scope);
        }
    }
    CycleResult {
        healthy: healthy_scopes,
        unmeasured,
        status,
    }
}

/// The guardian's health line, from the shared producer
/// ([`orbit_mcp::setup::guardian_reserve`]) that `verify_setup` and the
/// protection plan read too. Unhealthy only when the guardian cannot pay for
/// ONE pause at the current price; under the five-pause reserve it stays
/// healthy, with a top-up advisory.
fn guardian_reserve_verdict(
    price: u128,
    balance: U256,
) -> eyre::Result<orbit_mcp::setup::GasReserve> {
    // The two causes are told apart, and the shortfall carries its numbers, so
    // a gas spike never reads as a broken watchdog.
    if price == 0 {
        return Err(problem(
            orbit_mcp::watchdog_runtime::ProblemKind::GuardianGasUnchecked,
            "Guardian native gas reserve could not be checked: the gas price is unavailable",
        ));
    }
    let level = orbit_mcp::setup::guardian_reserve(balance, price);
    if !level.can_act() {
        return Err(eyre::Report::new(CannotPay(format!(
            "Guardian native gas reserve is insufficient: it cannot pay for one pause at the current gas price (balance {balance} wei, one pause {} wei at {price} wei)",
            orbit_mcp::setup::one_pause_wei(price)
        ))));
    }
    Ok(level)
}

/// The guardian was read and cannot pay for one pause: the only shortfall
/// an owner fixes by adding gas. An unanswered read is something else.
#[derive(Debug)]
struct CannotPay(String);
impl std::fmt::Display for CannotPay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for CannotPay {}

/// The health line of a poll whose trip is latched and whose pause waits.
fn latched_waiting(short: &eyre::Report) -> String {
    if short.downcast_ref::<CannotPay>().is_some() {
        format!(
            "Trip detected and latched; waiting for guardian gas. The pause is sent as soon as the guardian can pay for it. {short}"
        )
    } else {
        format!(
            "Trip detected and latched; the guardian's gas could not be checked, so the pause is tried again on the next poll. {short}"
        )
    }
}

/// The owner's alert for a trip that cannot be paused yet. It says why and
/// what fixes it, never a bare trip with no pause transaction.
async fn notify_pause_blocked(
    cfg: &WatchdogConfig,
    machine: &str,
    evidence: &bleed::TripEvidence,
    short: &eyre::Report,
) {
    let (blocked, message) = if short.downcast_ref::<CannotPay>().is_some() {
        (
            "guardian_cannot_pay",
            "Protection found a problem and will pause as soon as the guardian has gas. Add gas to the guardian.",
        )
    } else {
        (
            "guardian_gas_unchecked",
            "Protection found a problem and will pause as soon as it can check the guardian's gas again.",
        )
    };
    let body = serde_json::json!({
        "source": "orbit-watchdog",
        "machine": machine,
        "event": "pause_waiting",
        "pause_blocked": blocked,
        "message": message,
        "detail": orbit_mcp::redact::scrub(&short.to_string()),
        "trip_reason": evidence.reason,
        "trigger": evidence.trigger,
        "actions": evidence.actions,
    });
    post_webhook(cfg, machine, body).await;
}

/// Machines whose below-reserve advisory was already logged, so a poll loop
/// says it once per episode rather than on every poll.
static RESERVE_ADVISED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

async fn require_guardian_reserve<P: Provider>(
    provider: &P,
    guardian_addr: Address,
    balance: GuardianBalance,
    name: &str,
) -> eyre::Result<()> {
    // An unanswered read is said as such, never as "cannot pay". A read
    // refused with "slow down" keeps that kind.
    let unchecked = |e: &alloy::transports::TransportError| {
        if orbit_mcp::watchdog_runtime::rate_limited(e)
            || orbit_mcp::watchdog_runtime::provider_retry_hint(e).is_some()
        {
            orbit_mcp::watchdog_runtime::ProblemKind::RateLimited
        } else {
            orbit_mcp::watchdog_runtime::ProblemKind::GuardianGasUnchecked
        }
    };
    let price = provider.get_gas_price().await.map_err(|e| {
        problem(
            unchecked(&e),
            format!(
                "Guardian native gas reserve could not be checked: the gas price read failed ({})",
                orbit_mcp::redact::url(&e.to_string())
            ),
        )
    })?;
    let balance_failed = |kind, why: &str| {
        problem(
            kind,
            format!(
                "Guardian native gas reserve could not be checked: the balance read failed ({})",
                orbit_mcp::redact::url(why)
            ),
        )
    };
    let balance = match balance {
        GuardianBalance::Read(Some(balance)) => balance,
        // The batch answered, but not this read: unanswered, never
        // "cannot pay".
        GuardianBalance::Read(None) => {
            return Err(balance_failed(
                orbit_mcp::watchdog_runtime::ProblemKind::GuardianGasUnchecked,
                "getEthBalance did not answer",
            ));
        }
        GuardianBalance::Ask => provider
            .get_balance(guardian_addr)
            .await
            .map_err(|e| balance_failed(unchecked(&e), &e.to_string()))?,
    };
    let level = guardian_reserve_verdict(price, balance)?;
    if let Ok(mut advised) = RESERVE_ADVISED.lock() {
        let known = advised.iter().any(|n| n == name);
        if level.top_up_advised() && !known {
            advised.push(name.to_owned());
            tracing::warn!(
                machine = %name,
                guardian = %guardian_addr,
                "{}",
                orbit_mcp::setup::GUARDIAN_TOP_UP_ADVISORY
            );
        } else if !level.top_up_advised() && known {
            advised.retain(|n| n != name);
        }
    }
    Ok(())
}

/// The logs backend answered behind the head the block-number backend
/// reported, twice in one poll. Transient: the cursor did not move, nothing
/// was observed or missed, and the next poll asks again. A short streak is
/// tolerated without marking the cycle unhealthy; a long streak is reported,
/// because a backend that never catches up is an outage.
#[derive(Debug)]
struct HeadLag {
    requested: u64,
    cursor: u64,
    message: String,
    /// The connection asked to slow down and named no wait (Hyperliquid's
    /// -32005): tolerated exactly like lag, with the same allowance.
    slowed: bool,
}
impl std::fmt::Display for HeadLag {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.slowed {
            return write!(f, "{SLOWED_DOWN} (cursor at block {})", self.cursor);
        }
        write!(
            f,
            "the RPC's logs backend is behind its own head (requested up to block {}, cursor at {}): {}",
            self.requested, self.cursor, self.message
        )
    }
}
impl std::error::Error for HeadLag {}

/// Consecutive lagging polls of one Safe before the lag is reported as an
/// error: well under a minute of backend skew at the default poll interval.
const HEAD_LAG_TOLERANCE: u32 = 5;

/// Polls a deposit or withdrawal is read again when the node says it can't
/// serve the state before it, before it is checked against the last value
/// seen instead. The same tolerance as a lagging backend: no new number.
const REMEASURE_TRIES: u32 = HEAD_LAG_TOLERANCE;

/// The state witness for `hash` in `block`: its sender's nonce at the block
/// before it, on every endpoint, equals its nonce. A wrong answer, or no
/// answer, means past-block state is not served for it. A node that does not
/// serve the transaction (yet), or places it in another block, is not judged
/// here: `read_before` reads it again later, or flags it.
async fn state_witnessed<P: Provider<alloy::network::Ethereum>>(
    provider: &P,
    m: &MachineEntry,
    st: &MachineState,
    hash: alloy::primitives::B256,
    block: u64,
) -> bool {
    use alloy::consensus::Transaction as _;
    let tx = match provider.get_transaction_by_hash(hash).await {
        Ok(Some(tx)) if tx.block_number == Some(block) => tx,
        Ok(_) => return true,
        Err(_) => return false,
    };
    let Some(before) = block.checked_sub(1) else {
        return false;
    };
    orbit_mcp::chain::block_tags::state_witness(
        &m.chain,
        &st.rpc_endpoints,
        tx.inner.signer(),
        tx.nonce(),
        before,
    )
    .await
}

/// The receipt-only check for an event the module checked on chain (shared
/// with Orbit's check, `check_receipt_on_chain`). Only the direct, exact
/// `managePosition` call of this position that succeeded gets its declared
/// affected tokens (checked by the module) and the exemption; anything else
/// counts every token that left the Safe.
async fn checked_on_chain<P: Provider<alloy::network::Ethereum>>(
    provider: &P,
    m: &MachineEntry,
    st: &MachineState,
    hash: alloy::primitives::B256,
    position: U256,
) -> Result<
    orbit_mcp::chain::position_value::CheckedOnChain,
    orbit_mcp::chain::position_value::NotCheckedOnChain,
> {
    use alloy::consensus::Transaction as _;
    use orbit_mcp::chain::position_value::{
        ManageAccounting, NotCheckedOnChain as N, check_receipt_on_chain, flow_exempt_tokens,
        manage_accounting, manage_affected_tokens, manage_call_is_exact, redemption_issuers,
    };
    let receipt = provider
        .get_transaction_receipt(hash)
        .await
        .map_err(|e| N::Unanswered(e.to_string()))?
        .ok_or_else(|| N::Unanswered("the receipt is not served yet".into()))?;
    if !receipt.status() {
        return Err(N::Unanswered("the receipt says it reverted".into()));
    }
    let tx = provider
        .get_transaction_by_hash(hash)
        .await
        .map_err(|e| N::Unanswered(e.to_string()))?
        .ok_or_else(|| N::Unanswered("the transaction is not served yet".into()))?;
    let input = tx.input();
    let direct = tx.to() == Some(m.module)
        && manage_call_is_exact(input) == Some(true)
        && matches!(manage_accounting(input), Some(ManageAccounting::Matched(a)) if a.positionId == position);
    let (affected, exempt, issuers) = if direct {
        (
            manage_affected_tokens(input).unwrap_or_default(),
            flow_exempt_tokens(input),
            redemption_issuers(input),
        )
    } else {
        (Vec::new(), Vec::new(), Vec::new())
    };
    check_receipt_on_chain(
        provider,
        m.module,
        m.safe,
        Address::ZERO,
        st.acct_ccy,
        receipt.inner.logs(),
        &affected,
        &exempt,
        &issuers,
    )
    .await
}

/// The owner's alert while the RPC stays silent past the bound.
const BLIND_ALERT: &str = "Orbit can't check this network right now; protection is not confirmed";

/// How many waiting actions have had no answer for longer than the bound.
fn silent_past_bound(st: &MachineState, bound_ms: i64) -> usize {
    let now_ms = chrono::Utc::now().timestamp_millis();
    st.pending_measures
        .iter()
        .filter(|p| {
            p.since_ms
                .is_some_and(|t| now_ms.saturating_sub(t) > bound_ms)
        })
        .count()
}

/// The longest any read may hold up a check (unix ms): [`REMEASURE_TRIES`]
/// poll intervals, the same bound a node that answers "not yet" gets.
fn wait_bound_ms(cfg: &WatchdogConfig) -> i64 {
    i64::from(REMEASURE_TRIES)
        .saturating_mul(i64::try_from(cfg.poll_interval_s).unwrap_or(i64::MAX))
        .saturating_mul(1_000)
}

/// Endpoint sets whose chain id answered as configured, with that
/// id. Process memory only: a restart, or a changed set, asks again.
static CHAIN_CHECKED: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<Vec<String>, u64>>,
> = std::sync::LazyLock::new(Default::default);

fn chain_checked(endpoints: &[String], wanted: Option<u64>) -> bool {
    wanted.is_some_and(|id| {
        CHAIN_CHECKED
            .lock()
            .is_ok_and(|m| m.get(endpoints) == Some(&id))
    })
}

fn remember_chain(endpoints: &[String], wanted: Option<u64>) {
    if let (Some(id), Ok(mut m)) = (wanted, CHAIN_CHECKED.lock()) {
        m.insert(endpoints.to_vec(), id);
    }
}

/// Endpoint sets whose chain has no Multicall3 (its address
/// answered with no code), so their reads go one by one without asking for
/// the batch first. Process memory only: a restart asks again.
static NO_MULTICALL: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<Vec<String>>>> =
    std::sync::LazyLock::new(Default::default);

/// The guardian's native balance for this poll's reserve check.
enum GuardianBalance {
    /// Read in this poll's batch; `None` = that read did not answer.
    Read(Option<U256>),
    /// Not read yet: asked on its own when the reserve is checked.
    Ask,
}

/// The reads every poll makes before following the logs. Each is
/// checked in this order, and the first error or `false` ends the poll, so
/// a read after it is never consulted.
struct TickReads {
    module_enabled: eyre::Result<bool>,
    is_guardian: eyre::Result<bool>,
    acct_ccy: eyre::Result<Address>,
    cooldown: eyre::Result<U256>,
    paused: eyre::Result<bool>,
    guardian_balance: GuardianBalance,
}

/// `isModuleEnabled`, `isGuardian`, `accountingCurrency`,
/// `instrCooldownDuration`, `paused` and the guardian's balance in ONE
/// Multicall3 `aggregate3` (every read allowed to fail on its own), at the
/// latest block. A read that fails inside it is a failed read of that value
/// (fail closed); a balance that fails is unanswered, never "cannot pay". A
/// refused or unanswered batch is the poll's error, with the kind a refused
/// single read has. Where Multicall3 has no code, each is read on its own.
async fn tick_reads<P: Provider>(
    provider: &P,
    endpoints: &[String],
    m: &MachineEntry,
    guardian_addr: Address,
) -> eyre::Result<TickReads> {
    use alloy::sol_types::SolCall;
    use orbit_mcp::chain::module::ISafe;
    use orbit_mcp::onboard::reference_reads::{
        MULTICALL3, batch_answers, batch_calldata, eth_balance_read,
    };
    let absent = NO_MULTICALL.lock().is_ok_and(|s| s.contains(endpoints));
    if !absent {
        let calls = [
            (
                m.safe,
                ISafe::isModuleEnabledCall { module: m.module }.abi_encode(),
            ),
            (
                m.module,
                IMakinaXModule::isGuardianCall {
                    account: guardian_addr,
                }
                .abi_encode(),
            ),
            (
                m.module,
                IMakinaXModule::accountingCurrencyCall {}.abi_encode(),
            ),
            (
                m.module,
                IMakinaXModule::instrCooldownDurationCall {}.abi_encode(),
            ),
            (m.module, IMakinaXModule::pausedCall {}.abi_encode()),
            eth_balance_read(guardian_addr),
        ];
        let request = alloy::rpc::types::TransactionRequest::default()
            .to(MULTICALL3)
            .input(alloy::primitives::Bytes::from(batch_calldata(&calls)).into());
        let ret = provider
            .call(request)
            .await
            .map_err(|e| eyre::Report::new(alloy::contract::Error::TransportError(e)))?;
        if !ret.is_empty() {
            let answers = batch_answers(&ret, calls.len())
                .ok_or_else(|| eyre::eyre!("the module reads' batched answer could not be read"))?;
            fn decoded<C: SolCall>(
                answer: &Option<alloy::primitives::Bytes>,
                what: &str,
            ) -> eyre::Result<C::Return> {
                let bytes = answer
                    .as_ref()
                    .ok_or_else(|| eyre::eyre!("{what} reverted"))?;
                C::abi_decode_returns(bytes)
                    .map_err(|_| eyre::eyre!("{what}: its answer could not be read"))
            }
            return Ok(TickReads {
                module_enabled: decoded::<ISafe::isModuleEnabledCall>(
                    &answers[0],
                    "isModuleEnabled",
                ),
                is_guardian: decoded::<IMakinaXModule::isGuardianCall>(&answers[1], "isGuardian"),
                acct_ccy: decoded::<IMakinaXModule::accountingCurrencyCall>(
                    &answers[2],
                    "accountingCurrency",
                ),
                cooldown: decoded::<IMakinaXModule::instrCooldownDurationCall>(
                    &answers[3],
                    "instrCooldownDuration",
                ),
                paused: decoded::<IMakinaXModule::pausedCall>(&answers[4], "paused"),
                guardian_balance: GuardianBalance::Read(
                    answers[5]
                        .as_ref()
                        .and_then(|b| (b.len() == 32).then(|| U256::from_be_slice(b))),
                ),
            });
        }
        if let Ok(mut s) = NO_MULTICALL.lock() {
            s.insert(endpoints.to_vec());
        }
    }
    // One by one, in the order they are checked; nothing after the first
    // error or `false` is asked (it would never be consulted).
    fn not_read<T>() -> eyre::Result<T> {
        Err(eyre::eyre!("not read: an earlier read ended this poll"))
    }
    let mut reads = TickReads {
        module_enabled: not_read(),
        is_guardian: not_read(),
        acct_ccy: not_read(),
        cooldown: not_read(),
        paused: not_read(),
        guardian_balance: GuardianBalance::Ask,
    };
    let module = IMakinaXModule::new(m.module, provider);
    reads.module_enabled = ISafe::new(m.safe, provider)
        .isModuleEnabled(m.module)
        .call()
        .await
        .map_err(Into::into);
    if !matches!(reads.module_enabled, Ok(true)) {
        return Ok(reads);
    }
    reads.is_guardian = module
        .isGuardian(guardian_addr)
        .call()
        .await
        .map_err(Into::into);
    if !matches!(reads.is_guardian, Ok(true)) {
        return Ok(reads);
    }
    reads.acct_ccy = module.accountingCurrency().call().await.map_err(Into::into);
    if reads.acct_ccy.is_err() {
        return Ok(reads);
    }
    reads.cooldown = module
        .instrCooldownDuration()
        .call()
        .await
        .map_err(Into::into);
    if reads.cooldown.is_err() {
        return Ok(reads);
    }
    reads.paused = module.paused().call().await.map_err(Into::into);
    Ok(reads)
}

async fn poll_machine(
    cfg: &WatchdogConfig,
    state_dir: &std::path::Path,
    name: &str,
    m: &MachineEntry,
    wallet: &EthereumWallet,
    guardian_addr: Address,
    states: &mut BTreeMap<String, MachineState>,
) -> eyre::Result<()> {
    let endpoints = cfg
        .rpc_urls
        .get(&m.chain)
        .ok_or_else(|| eyre::eyre!("no rpc_urls.{}", m.chain))?;
    // Same transport-level failover as Orbit: a flaky endpoint rotates to the
    // next on infra errors only, so the watchdog keeps watching through a blip.
    let provider = orbit_mcp::chain::provider_from_endpoints(&endpoints.list(), "rpc_urls")?;
    use orbit_mcp::watchdog_runtime::ProblemKind as K;
    // An endpoint set that already answered for this network is not asked
    // again every poll; a changed set (a config reload) is asked once more,
    // and a wrong answer is never remembered.
    let wanted = orbit_mcp::chain::chain_id_for(&m.chain);
    if !chain_checked(&endpoints.list(), wanted) {
        if Some(provider.get_chain_id().await?) != wanted {
            return Err(problem(
                K::Setup,
                "Watchdog RPC chain mismatch: the network connection is for another network",
            ));
        }
        remember_chain(&endpoints.list(), wanted);
    }
    // This poll's module reads and the guardian's balance,
    // in one Multicall3 request where the chain has it.
    let reads = tick_reads(&provider, &endpoints.list(), m, guardian_addr).await?;
    if !reads.module_enabled? {
        return Err(problem(
            K::Setup,
            "Watchdog module is not enabled on configured Safe",
        ));
    }
    if !reads.is_guardian? {
        return Err(problem(
            K::Setup,
            "Guardian is not authorized on this module",
        ));
    }

    let scope = orbit_mcp::watchdog_runtime::Scope {
        chain_id: orbit_mcp::chain::chain_id_for(&m.chain)
            .ok_or_else(|| eyre::eyre!("Unknown watchdog chain"))?,
        safe: m.safe,
        module: m.module,
        guardian: guardian_addr,
    };
    // Refresh on-chain cooldown/accounting context each cycle. A later owner
    // change must not leave the watchdog using cached detection timing.
    let acct_ccy = reads.acct_ccy?;
    let ccy_decimals = ccy_decimals_compat(&provider, acct_ccy).await?;
    let cooldown_s = reads.cooldown?.to::<u64>().max(1);
    let max_window_loss_raw = cfg
        .max_window_loss
        .as_deref()
        .map(|v| orbit_mcp::policy::mandate::parse_amount(v, ccy_decimals))
        .transpose()
        .map_err(|e| {
            eyre::eyre!(
                "{}",
                orbit_mcp::redact::scrub(&format!("max_window_loss: {e}"))
            )
        })?;
    // Restart resumes the exact scope's cursor and loss history. Corrupt saved
    // state is an error, never permission to reset the detection window.
    if !states.contains_key(name)
        && let Some(saved) = load_checkpoint(state_dir, &scope)?
    {
        states.insert(name.to_owned(), saved);
    }
    // First sight of a machine: read its parameters and anchor the cursor.
    if !states.contains_key(name) {
        // Read above this poll (a guardian that is not one stopped there).
        let is_guardian = true;
        if !is_guardian {
            tracing::warn!(
                machine = %name,
                guardian = %guardian_addr,
                "guardian key is NOT registered on this module (Safe must call addGuardian) — the watchdog can detect but not pause"
            );
        }
        let block = provider.get_block_number().await?;
        tracing::info!(machine = %name, cooldown_s, window_s = cfg.circuit_breaker.window_s(cooldown_s.max(1)), from_block = block, is_guardian, "watching");
        states.insert(
            name.to_string(),
            MachineState {
                cursor_block: block,
                observations: Vec::new(),
                position_values: HashMap::new(),
                cooldown_s: cooldown_s.max(1),
                acct_ccy,
                max_window_loss_raw,
                paused_notified: false,
                pending_trip: None,
                pause_attempt: None,
                pending_measures: Vec::new(),
                scan_not_before_ms: None,
                scan_span: None,
                priced_late: Vec::new(),
                no_history: false,
                rpc_endpoints: Vec::new(),
                module_caps: None,
                unbounded_caps: None,
                position_debt: HashMap::new(),
                unserved: None,
                skipped: None,
                earlier_skipped: Vec::new(),
                read_to_head_unix: None,
                hl: Default::default(),
            },
        );
    }
    // Stage one complete read cycle. A failed valuation must not append the
    // same earlier logs or change a position baseline again on retry.
    let mut candidate = states.get(name).unwrap().clone();
    eyre::ensure!(
        candidate.acct_ccy == acct_ccy,
        "Watchdog accounting currency changed; reconcile saved observations before resuming"
    );
    candidate.cooldown_s = cooldown_s;
    candidate.max_window_loss_raw = max_window_loss_raw;
    let st = &mut candidate;
    // Past-block reads feed the loss check only where every endpoint is known
    // to serve them: one that ignores block tags, or is not known yet, means
    // they are treated as not served.
    st.no_history = orbit_mcp::chain::block_tags::history(&m.chain, &endpoints.list()).await
        != orbit_mcp::chain::block_tags::History::Honours;
    st.rpc_endpoints = endpoints.list();
    // A HyperEVM Safe's Hyperliquid account is read after every Safe's poll
    // (`hyperliquid_phase`), never here: it can't hold up a pause.

    if reads.paused? {
        if !st.paused_notified {
            tracing::info!(machine = %name, "module is paused; watchdog standing by");
            st.paused_notified = true;
        }
        if st.pending_trip.take().is_some() {
            // The protective outcome is observed on-chain. A later explicit
            // owner unpause begins a new detection window, retaining baselines.
            st.observations.clear();
            st.hl.losses.clear();
        }
        st.pause_attempt = None;
        save_checkpoint(state_dir, &scope, st)?;
        states.insert(name.to_owned(), candidate);
        // Reconciliation is read-only: a spent/unknown remaining reserve must
        // not retain an attempt whose protective outcome is now observed.
        // Still return the funding failure so heartbeat health does not go green.
        return require_guardian_reserve(&provider, guardian_addr, reads.guardian_balance, name).await.map_err(|e|
            problem(kind_of(&e), orbit_mcp::redact::scrub(&format!("Module is paused; resolved pause checkpoint saved, but guardian funding is not ready: {e}"))));
    }
    // Follow module events since the cursor. This runs BEFORE the reserve
    // check so an underfunded guardian still keeps its cursor current;
    // nothing below it (detection, pause, rebroadcast) runs unfunded.
    st.paused_notified = false;
    let latest = provider.get_block_number().await?;
    eyre::ensure!(
        latest >= st.cursor_block,
        "Watchdog chain is behind its saved observation cursor"
    );
    let started_at = st.cursor_block;
    // Scan `cursor+1..=latest` in windows. The first ask is at most
    // LOG_WINDOW_MAX blocks (one step above the range last answered), and a
    // failed ask halves it down to the indexer's floor (event_sync), so a
    // provider's block-range limit is learned, kept for the next poll, and
    // never mistaken for head lag. Each finished window is observed, advanced
    // and saved before the next, so progress survives any later failure.
    let mut span = orbit_mcp::watchdog_runtime::scan_window(st.scan_span, latest - st.cursor_block);
    let mut calls = 0usize;
    let mut deferred: Option<eyre::Report> = None;
    let mut clamped_once = false;
    // What a rate-limited provider asked us to wait this poll, bounded by the
    // poll interval. A wait the RPC asked for is honoured by not reading logs
    // before that time, never by sleeping here: what was read is judged, and a
    // pause sent, in this same poll, and no other Safe waits behind this one.
    let now_ms = chrono::Utc::now().timestamp_millis();
    // A read with no answer never stops the scan: that action waits on its
    // own, and the scan goes on.
    let paced = st.scan_not_before_ms.is_some_and(|t| now_ms < t);
    if paced {
        deferred = Some(problem(
            K::RateLimited,
            "the RPC asked the watchdog to wait before reading more; the next poll continues",
        ));
    } else {
        st.scan_not_before_ms = None;
    }
    // Deposits/withdrawals flagged this poll (checked against the last value
    // seen, or with nothing to check against).
    let mut flagged = 0usize;
    // Logs are read from this connection; when the configured one no
    // longer serves the saved position, another configured one that does
    // is used for the rest of this poll.
    let mut logs_provider = provider.clone();
    let mut tried_others = false;
    // A narrowed range is remembered at once, also when this poll ends
    // without reading anything, so the next poll does not start wide again.
    let learn = |states: &mut BTreeMap<String, MachineState>, st: &mut MachineState, span: u64| {
        st.scan_span = Some(span);
        if let Some(saved) = states.get_mut(name) {
            saved.scan_span = Some(span);
        }
    };
    while !paced && st.cursor_block < latest {
        if calls == orbit_mcp::watchdog_runtime::MAX_LOG_CALLS {
            // Per-poll bound: still catching up, and making progress.
            tracing::info!(machine = %name, cursor = st.cursor_block, latest, "catching up on module events; continuing next poll");
            break;
        }
        calls += 1;
        let from = st.cursor_block + 1;
        let to = from.saturating_add(span.max(1) - 1).min(latest);
        let filter = Filter::new()
            .address(m.module)
            .from_block(from)
            .to_block(to);
        let answer = logs_provider.get_logs(&filter).await;
        // A rate limit with the provider's own wait is not a range limit: the
        // scan stops here, keeps what it read, and no log is read before the
        // time asked for; the same range is asked again then, never halved.
        if let Err(e) = &answer
            && let Some(wait) = orbit_mcp::watchdog_runtime::provider_retry_hint(e)
        {
            let wait_ms = i64::try_from(wait.as_millis()).unwrap_or(i64::MAX);
            st.scan_not_before_ms = Some(now_ms.saturating_add(wait_ms));
            tracing::info!(machine = %name, ?wait, "the RPC asked to slow down; no log is read before then");
            deferred = Some(problem(
                K::RateLimited,
                "the RPC asked the watchdog to wait before reading more; the next poll continues",
            ));
            break;
        }
        // A rate limit that names no wait (Hyperliquid's -32005) is never read as
        // missing history. Some providers send it (or HTTP 429) for a range
        // limit too, so until a window is read this poll the range is halved
        // down to the floor. After that, or at the floor, the scan stops,
        // keeps what it read, and the next poll asks again. It is tolerated
        // like a lagging connection only while this process read to the head
        // recently (see `slowed`); otherwise it is said plainly as catching
        // up, never as protected.
        if let Err(e) = &answer
            && orbit_mcp::watchdog_runtime::rate_limited(e)
        {
            if span > SCAN_FLOOR && st.cursor_block == started_at {
                span = (span / 2).max(SCAN_FLOOR);
                learn(states, st, span);
                // A provider that is already limiting is not asked again at
                // once: a short pause before each narrower ask, bounded by
                // the few halvings down to the floor.
                tokio::time::sleep(RATE_LIMIT_RETRY_DELAY).await;
                continue;
            }
            tracing::info!(machine = %name, "the RPC asked to slow down; the next poll reads again");
            deferred = Some(slowed(st, started_at, to, latest));
            break;
        }
        let (logs, read_to) = match answer {
            Ok(logs) => (logs, to),
            // Lag only means something for a chunk that ends at the head; below
            // it the same wording is a range limit and is narrowed or failed.
            Err(e) if to == latest && orbit_mcp::watchdog_runtime::rpc_head_lag(&e.to_string()) => {
                // Ask once more, one block below; a lagging node has usually
                // seen that one.
                let clamped = to - 1;
                let lag = |message: String| HeadLag {
                    requested: to,
                    cursor: st.cursor_block,
                    message,
                    slowed: false,
                };
                let width = to - from + 1;
                let retry = if clamped < from {
                    Err(e)
                } else {
                    logs_provider
                        .get_logs(&filter.clone().to_block(clamped))
                        .await
                };
                match retry {
                    Ok(logs) => {
                        tracing::info!(machine = %name, requested = to, read_to = clamped, "logs backend lags the head by one block; range clamped");
                        (logs, clamped)
                    }
                    Err(e2) if orbit_mcp::watchdog_runtime::rpc_head_lag(&e2.to_string()) => {
                        if width > SCAN_FLOOR {
                            // A range limit worded like lag (same code, no
                            // known wording): narrow it before calling it lag.
                            span = (width / 2).max(SCAN_FLOOR);
                            learn(states, st, span);
                            continue;
                        }
                        // Never returned from here: the reserve check below
                        // comes first, so an underfunded guardian is never
                        // masked by a tolerated lag.
                        if st.cursor_block == started_at {
                            deferred = Some(lag(e2.to_string()).into());
                        }
                        break;
                    }
                    Err(e2) => {
                        deferred = Some(e2.into());
                        break;
                    }
                }
            }
            Err(e) if span > SCAN_FLOOR => {
                span = (span / 2).max(SCAN_FLOOR);
                learn(states, st, span);
                tracing::warn!(machine = %name, error = %orbit_mcp::redact::url(&e.to_string()), span, "get_logs failed; halving the scan range");
                continue;
            }
            Err(e) => {
                // The narrowest range still fails. Tell "this
                // connection doesn't keep logs that far back" apart from a
                // failing connection, and never stay stuck on it for good.
                if !tried_others
                    && let Some(other) =
                        endpoint_serving(&endpoints.list(), scope.chain_id, m.module, from, to)
                            .await
                {
                    tried_others = true;
                    tracing::info!(machine = %name, from, "the first network connection doesn't serve these logs; reading them from another configured one");
                    logs_provider = other;
                    // Another connection: its own range limit is learned anew.
                    st.scan_span = None;
                    span = orbit_mcp::watchdog_runtime::scan_window(None, latest - st.cursor_block);
                    continue;
                }
                tried_others = true;
                // Each configured connection is asked on its own, so one
                // connection's answer is never taken for the list's.
                // Which of the confirming checks this is.
                let phase = next_phase(st.unserved.as_ref(), st.cursor_block);
                let outcome = first_served_everywhere(
                    &endpoints.list(),
                    &logs_provider,
                    scope.chain_id,
                    m.module,
                    from,
                    latest,
                    phase,
                    &mut calls,
                )
                .await;
                let (first, serving, blocker) = match outcome {
                    Everywhere::From(first, serving) => (first, serving, None),
                    Everywhere::Blocked {
                        connection,
                        why,
                        first,
                    } => (first, None, Some((connection, why))),
                    other => {
                        // Not a refusal by every connection: nothing counts
                        // toward a skip, and the count starts again.
                        st.unserved = None;
                        if let Some(saved) = states.get_mut(name) {
                            saved.unserved = None;
                        }
                        deferred = Some(match other {
                            Everywhere::Slowed => slowed(st, started_at, to, latest),
                            Everywhere::Hole => problem(K::LogsNotKept, hole_words(from)),
                            _ => e.into(),
                        });
                        break;
                    }
                };
                let unserved =
                    count_unserved(st.unserved.as_ref(), st.cursor_block, first, blocker, phase);
                let (first, polls) = (unserved.first_served, unserved.polls);
                // Every probe phase checked under this count too.
                let confirmed = skip_confirmed(&unserved);
                let done = checks_done(&unserved);
                // Kept across polls (not a detection fact, so the committed
                // state carries it even when this poll's work is dropped).
                if let Some(saved) = states.get_mut(name) {
                    saved.unserved = Some(unserved.clone());
                }
                st.unserved = Some(unserved);
                if polls < UNSERVED_POLLS || (blocker.is_none() && !confirmed) {
                    deferred = Some(problem(
                        K::LogsNotKept,
                        match blocker {
                            None => unserved_words(from, first, done),
                            Some(_) => blocker_waiting_words(from, first),
                        },
                    ));
                    break;
                }
                if let Some((connection, why)) = blocker {
                    // Confirmed on UNSERVED_POLLS polls in a row: that one
                    // connection is named, with the fix. Nothing is skipped.
                    deferred = Some(problem(
                        K::SkipBlocked,
                        skip_blocked_words(from, first, connection, endpoints.list().len(), why),
                    ));
                    break;
                }
                // Confirmed on UNSERVED_POLLS polls in a row: carry on from
                // the oldest block it serves, and say plainly what was not
                // read. Coverage is not confirmed until that stretch has
                // left the loss window (see `skipped_in_window`).
                let gap = orbit_mcp::watchdog_runtime::SkippedGap {
                    from_block: from,
                    to_block: first - 1,
                    from_unix: block_time(&provider, from).await,
                    to_unix: block_time(&provider, first - 1).await,
                    skipped_unix: chrono::Utc::now().timestamp(),
                };
                let words = format!(
                    "None of this network's connections keeps logs that far back, so the watchdog could not read {}. Any loss in that stretch was not counted. It carries on from block {first}.",
                    gap.words()
                );
                tracing::warn!(machine = %name, from = gap.from_block, to = gap.to_block, "{words}");
                alert(cfg, name, "blocks_skipped", &words).await;
                let mut staged = st.clone();
                staged.cursor_block = first - 1;
                // The stretch it replaces stays on record (and in health) while the
                // loss window still reaches into it.
                record_skip(
                    &mut staged,
                    gap,
                    chrono::Utc::now().timestamp(),
                    cfg.circuit_breaker.window_s(st.cooldown_s) as i64,
                );
                staged.unserved = None;
                save_checkpoint(state_dir, &scope, &staged)?;
                states.insert(name.to_owned(), staged.clone());
                *st = staged;
                // Read on from the connection that keeps the oldest logs.
                if let Some(serving) = serving {
                    logs_provider = serving;
                    st.scan_span = None;
                }
                span = orbit_mcp::watchdog_runtime::scan_window(
                    st.scan_span,
                    latest - st.cursor_block,
                );
                continue;
            }
        };
        // Stage the chunk so a failed valuation leaves the last committed
        // chunk (and its checkpoint) exactly as it was.
        let mut staged = st.clone();
        match observe_logs(&provider, m, name, &mut staged, &logs).await {
            Ok(n) => flagged += n,
            Err(e) => {
                deferred = Some(e);
                break;
            }
        }
        staged.cursor_block = read_to;
        staged.unserved = None;
        // A full-width window that was answered is the range to start from
        // next poll; one cut short by the head says nothing about the limit.
        if to - from + 1 == span.max(1) {
            staged.scan_span = Some(span.max(1));
        }
        save_checkpoint(state_dir, &scope, &staged)?;
        states.insert(name.to_owned(), staged.clone());
        *st = staged;
        if read_to < to {
            clamped_once = true;
            break; // clamped: the head is not readable yet
        }
    }
    // Read again what the node could not serve before; after REMEASURE_TRIES
    // polls fall back to the last value seen (never zero).
    match remeasure(&provider, m, name, st).await {
        Ok(n) => flagged += n,
        Err(e) => {
            deferred.get_or_insert(e);
        }
    }
    // Only the one-block clamp (the logs backend one block behind) may end a
    // poll short of the head and still read as healthy. Any other stop leaves
    // unscanned blocks: what was read is kept and acted on below, but the
    // poll reports an error so the scope is not vouched for this cycle.
    let behind = latest - st.cursor_block;
    let catching_up = (behind > 0 && !(clamped_once && behind == 1)).then(|| {
        problem(
            K::CatchingUp,
            format!(
                "Catching up on module events, {behind} blocks behind; the next poll continues"
            ),
        )
    });
    // Every block up to the head was read this poll: a later "slow down"
    // is tolerated like lag only while this stays fresh (see `slowed`).
    if catching_up.is_none() {
        let at = Some(chrono::Utc::now().timestamp());
        st.read_to_head_unix = at;
        if let Some(saved) = states.get_mut(name) {
            saved.read_to_head_unix = at;
        }
    }
    let now = chrono::Utc::now().timestamp();
    // Drop observations older than the window (bounded memory).
    let window_s = cfg.circuit_breaker.window_s(st.cooldown_s) as i64;
    st.observations.retain(|o| o.ts_unix > now - window_s - 60);
    let kept: std::collections::HashSet<String> =
        st.observations.iter().map(|o| o.ref_id.clone()).collect();
    st.priced_late.retain(|r| kept.contains(r));
    // No pause or rebroadcast is sent while the guardian cannot pay for one
    // pause (under the five-pause reserve is only an advisory). The scope stays
    // unhealthy, and this runs before ANY scan outcome is returned (lag
    // included). The balance never decides whether the watchdog LOOKS for a
    // trip: below one pause a trip is still detected and latched, so its
    // evidence never ages out of the window, and the pause goes out on the
    // first poll the guardian can pay for it.
    if let Err(short) =
        require_guardian_reserve(&provider, guardian_addr, reads.guardian_balance, name).await
    {
        let newly = if st.pending_trip.is_none()
            && let BleedState::Tripped { evidence } = detection(st, now, &cfg.circuit_breaker)
        {
            tracing::error!(machine = %name, reason = %evidence.reason, "TRIP — latched; the pause waits for guardian gas");
            st.pending_trip = Some(evidence.clone());
            save_checkpoint(state_dir, &scope, st)?;
            Some(evidence)
        } else {
            None
        };
        // Every poll while a trip waits says so, not only the one that latched
        // it, so health never reads as an ordinary low balance.
        let waiting = st.pending_trip.is_some() && st.pause_attempt.is_none();
        if newly.is_some() {
            states.insert(name.to_owned(), candidate);
        }
        if let Some(evidence) = &newly {
            notify_pause_blocked(cfg, name, evidence, &short).await;
        }
        if waiting {
            return Err(problem(
                K::TripWaiting,
                orbit_mcp::redact::scrub(&latched_waiting(&short)),
            ));
        }
        return Err(short);
    }
    // A scan failure or lag is returned only after detection has acted on the
    // chunks already committed this poll.
    let catching_up = deferred.or(catching_up);
    // The notice is counted from the saved window, so another outcome of this
    // poll never hides it. A poll that flagged an action, or still waits to
    // measure one, does not vouch for the scope; nor does an anomaly
    // (something Orbit never sends) while it is in the window. An older
    // fallback alone leaves a tolerated lag tolerated.
    let blocking = flagged > 0
        || !st.pending_measures.is_empty()
        || st
            .observations
            .iter()
            .any(|o| (o.kind == ANOMALOUS || o.kind == UNVALUED) && o.ts_unix > now - window_s);
    let catching_up = match (
        catching_up,
        measure_notice(st, now - window_s, wait_bound_ms(cfg)),
    ) {
        (Some(e), Some(notice)) if blocking || e.downcast_ref::<HeadLag>().is_none() => {
            let kind = if e.downcast_ref::<HeadLag>().is_some() {
                K::Unmeasured
            } else {
                kind_of(&e)
            };
            Some(problem(
                kind,
                orbit_mcp::redact::scrub(&sentences(&[e.to_string(), notice])),
            ))
        }
        (None, Some(notice)) if blocking => Some(problem(K::Unmeasured, notice)),
        (other, _) => other,
    };

    // A pause that was mined is finished: it never holds back the next one.
    if let Some(attempt) = st.pause_attempt.clone() {
        match pause_outcome(&provider, &scope, &attempt).await {
            Ok(PauseOutcome::Waiting) => {}
            Ok(PauseOutcome::Failed) => {
                tracing::error!(machine = %name, "the pause did not take effect; sending a new one");
                st.pause_attempt = None;
            }
            // As when the pause itself is observed: the owner's unpause starts a new window.
            Ok(PauseOutcome::Lifted(at)) => {
                tracing::info!(machine = %name, "the module was paused and has been unpaused since");
                st.pause_attempt = None;
                st.pending_trip = None;
                st.observations.retain(|o| o.ts_unix > at);
                st.hl.losses.clear();
            }
            Err(e) => {
                tracing::warn!(machine = %name, error = %orbit_mcp::redact::scrub(&e.to_string()), "the pause's result could not be read yet");
            }
        }
    }
    // The SAME detection core as Orbit.
    let state = detection(st, now, &cfg.circuit_breaker);
    if let BleedState::Tripped { evidence } = &state {
        st.pending_trip = Some(evidence.clone());
    }
    // Commit evidence before any pause send. A send error or process restart
    // re-evaluates this trip even when no new block/event has arrived.
    save_checkpoint(state_dir, &scope, st)?;
    states.insert(name.to_owned(), candidate);
    match &state {
        BleedState::Tripped { evidence } => {
            let urls = endpoints.list();
            // Other Safes' unmined pauses on this network share the guardian's nonces.
            let others: Vec<PauseAttempt> = states
                .iter()
                .filter(|(other, _)| {
                    *other != name
                        && cfg.machines.get(*other).is_some_and(|entry| {
                            orbit_mcp::chain::chain_id_for(&entry.chain) == Some(scope.chain_id)
                        })
                })
                .filter_map(|(_, st)| st.pause_attempt.clone())
                .collect();
            // Sent along with this one: a dropped earlier nonce would hold this one back.
            let with_earlier = |nonce: u64, raw: &alloy::primitives::Bytes| {
                let mut earlier: Vec<&PauseAttempt> =
                    others.iter().filter(|o| o.nonce < nonce).collect();
                earlier.sort_by_key(|o| o.nonce);
                earlier
                    .into_iter()
                    .filter_map(|o| o.signed_raw.clone())
                    .chain([raw.clone()])
                    .collect::<Vec<_>>()
            };
            if let Some(mut attempt) = states[name].pause_attempt.clone() {
                attempt.broadcasts = attempt.broadcasts.checked_add(1).unwrap_or(1);
                if attempt.signed_raw.is_none()
                    || attempt.broadcasts.is_multiple_of(PAUSE_RAISE_EVERY)
                {
                    match sign_pause(&urls, wallet, &scope, &PauseNonce::Replace(attempt.clone()))
                        .await
                    {
                        Ok(Some(signed)) => {
                            attempt.replaced.extend(attempt.transaction_hash);
                            attempt.transaction_hash = Some(signed.hash);
                            attempt.signed_raw = Some(signed.raw);
                        }
                        Ok(None) => {}
                        // The one already signed is still sent again.
                        Err(e) => {
                            tracing::warn!(machine = %name, error = %e, "the pause's fee could not be raised");
                        }
                    }
                }
                let raw = attempt.signed_raw.clone();
                let nonce = attempt.nonce;
                let st = states.get_mut(name).expect("known scope");
                st.pause_attempt = Some(attempt);
                save_checkpoint(state_dir, &scope, st)?;
                if let Some(raw) = raw {
                    send_pause(&urls, &with_earlier(nonce, &raw)).await;
                }
                return Err(problem(
                    K::Pausing,
                    "Watchdog pause is pending; waiting for its exact receipt and paused state",
                ));
            }
            tracing::error!(machine = %name, reason = %evidence.reason, "TRIP — pausing the module with the guardian key");
            let at_least = others.iter().map(|o| o.nonce + 1).max().unwrap_or(0);
            let signed = sign_pause(&urls, wallet, &scope, &PauseNonce::Next(at_least))
                .await?
                .ok_or_else(|| eyre::eyre!("Watchdog pause could not be signed"))?;
            let st = states.get_mut(name).expect("known scope");
            st.pause_attempt = Some(PauseAttempt {
                nonce: signed.nonce,
                transaction_hash: Some(signed.hash),
                requested_unix: now,
                signed_raw: Some(signed.raw.clone()),
                broadcasts: 1,
                replaced: Vec::new(),
            });
            save_checkpoint(state_dir, &scope, st)?;
            let pause_tx = if send_pause(&urls, &with_earlier(signed.nonce, &signed.raw)).await {
                let hash = format!("{:?}", signed.hash);
                tracing::error!(machine = %name, tx = %hash, "pause() broadcast");
                Some(hash)
            } else {
                tracing::error!(machine = %name, "pause() FAILED — is the guardian registered? (Safe: addGuardian)");
                None
            };
            // A HyperEVM Safe's trip also names its open positions and armed
            // stops, read off the poll path (see `notify`).
            let hyperliquid = (scope.chain_id == orbit_mcp::watchdog_hyperliquid::CHAIN_ID)
                .then(|| (m.safe, states[name].hl.clone()));
            notify(cfg, name, evidence, pause_tx.as_deref(), hyperliquid).await;
            return Err(problem(
                K::Pausing,
                if pause_tx.is_some() {
                    "Watchdog pause submitted; on-chain paused state is not yet verified"
                } else {
                    "Watchdog pause submission is uncertain; reconcile its saved nonce before retrying"
                },
            ));
        }
        BleedState::Warned {
            bleeding_in_window,
            last_ref,
        } => {
            tracing::warn!(machine = %name, bleeding_in_window, last = %last_ref, "bleeding action observed (below trip)");
        }
        BleedState::Ok => {}
    }
    // A skipped stretch still inside the loss window: everything after
    // it is read and acted on, but protection is not confirmed until the
    // window no longer reaches back into it. It clears by itself.
    let catching_up = catching_up.or_else(|| {
        skipped_in_window(&states[name], now, window_s)
            .map(|(gap, at)| problem(K::SkippedInWindow, skipped_in_window_words(&gap, at)))
    });
    catching_up.map_or(Ok(()), Err)
}

/// Polls in a row the connection must refuse the saved position before the
/// watchdog carries on past it: the same tolerance as a logs backend behind
/// its head, so a passing fault never skips a block.
const UNSERVED_POLLS: u32 = HEAD_LAG_TOLERANCE;

/// The plain words while the watchdog waits to be sure.
fn unserved_words(from: u64, first: u64, polls: u32) -> String {
    format!(
        "This network's connection doesn't keep logs back to block {from}: the oldest it serves is block {first}. A connection that keeps older logs lets the watchdog read them. Otherwise, if this is still so after {} more check(s), the watchdog carries on from block {first} and reports blocks {from} to {} as not read.",
        UNSERVED_POLLS.saturating_sub(polls),
        first - 1
    )
}

/// The skipped stretch and when the loss window stops reaching into
/// it (unix), while it still does. The end time is the last skipped block's,
/// or when it was skipped when the connection did not say (later, so safe).
fn skipped_in_window(
    st: &MachineState,
    now: i64,
    window_s: i64,
) -> Option<(orbit_mcp::watchdog_runtime::SkippedGap, i64)> {
    let gap = st.skipped.as_ref()?;
    let at = gap_window_end(gap, window_s);
    (at > now).then(|| (gap.clone(), at))
}

/// When the loss window stops reaching into `gap` (unix).
fn gap_window_end(gap: &orbit_mcp::watchdog_runtime::SkippedGap, window_s: i64) -> i64 {
    gap.to_unix
        .unwrap_or(gap.skipped_unix)
        .max(0)
        .saturating_add(window_s)
}

/// Record a newly skipped stretch. The one it replaces joins the earlier ones,
/// and those the loss window no longer reaches are dropped (they were alerted
/// when skipped).
fn record_skip(
    st: &mut MachineState,
    gap: orbit_mcp::watchdog_runtime::SkippedGap,
    now: i64,
    window_s: i64,
) {
    if let Some(previous) = st.skipped.replace(gap) {
        st.earlier_skipped.push(previous);
    }
    st.earlier_skipped
        .retain(|g| gap_window_end(g, window_s) > now);
}

/// The earlier skipped stretches the loss window still reaches.
fn earlier_skipped_in_window(
    st: &MachineState,
    now: i64,
    window_s: i64,
) -> Vec<orbit_mcp::watchdog_runtime::SkippedGap> {
    st.earlier_skipped
        .iter()
        .filter(|g| gap_window_end(g, window_s) > now)
        .cloned()
        .collect()
}

fn skipped_in_window_words(gap: &orbit_mcp::watchdog_runtime::SkippedGap, at: i64) -> String {
    let at = chrono::DateTime::from_timestamp(at, 0)
        .map(|t| t.format("%Y-%m-%d %H:%M UTC").to_string())
        .unwrap_or_else(|| "later".into());
    format!(
        "The watchdog could not read {} (no connection keeps logs that far back), so any loss in that stretch was not counted. It reads every block after it. Protection is confirmed again by itself at {at}, when the loss window no longer reaches back into that stretch.",
        gap.words()
    )
}

/// Another configured connection that serves `from..=to`, checked to
/// be on this network. Only asked when there is more than one.
async fn endpoint_serving(
    urls: &[String],
    chain_id: u64,
    module: Address,
    from: u64,
    to: u64,
) -> Option<orbit_mcp::chain::RootProvider> {
    if urls.len() < 2 {
        return None;
    }
    for url in urls {
        let Ok(p) =
            orbit_mcp::chain::provider_from_endpoints(std::slice::from_ref(url), "rpc_urls")
        else {
            continue;
        };
        if p.get_chain_id().await.ok() != Some(chain_id) {
            continue;
        }
        let filter = Filter::new().address(module).from_block(from).to_block(to);
        if p.get_logs(&filter).await.is_ok() {
            return Some(p);
        }
    }
    None
}

/// The words while a connection asks the watchdog to slow down and
/// names no wait. Nothing is skipped; the next poll asks again.
const SLOWED_DOWN: &str = "This network's connection asked the watchdog to slow down, so it could not read every block yet. Nothing is skipped: the next check reads again.";

/// A rate limit with no named wait. It is tolerated like a lagging connection
/// (a `HeadLag`, inside the same allowance) only when it read nothing new this
/// poll AND this process read to the head no longer ago than a cycle stays
/// fresh (`CYCLE_FRESH_S`). Otherwise (a fresh start, a position that hasn't
/// moved, a long gap) it is not confirmed, and says plainly that it is
/// catching up.
fn slowed(st: &MachineState, started_at: u64, requested: u64, latest: u64) -> eyre::Report {
    let now = chrono::Utc::now().timestamp();
    let fresh = st
        .read_to_head_unix
        .is_some_and(|t| (0..=orbit_mcp::watchdog_runtime::CYCLE_FRESH_S).contains(&(now - t)));
    if fresh && st.cursor_block == started_at {
        return HeadLag {
            requested,
            cursor: st.cursor_block,
            message: SLOWED_DOWN.into(),
            slowed: true,
        }
        .into();
    }
    // Still behind because the connection said "slow down": a read that was
    // refused, so its kind is the rate limit (the words still say it is catching
    // up).
    problem(
        orbit_mcp::watchdog_runtime::ProblemKind::RateLimited,
        format!(
            "This network's connection asked the watchdog to slow down, so it is still catching up: {} blocks are not read yet. Nothing is skipped: the next check reads on.",
            latest.saturating_sub(st.cursor_block)
        ),
    )
}

/// Why a configured connection keeps the watchdog from carrying on: only a
/// clear answer, never a fault, a timeout or a rate limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum Blocker {
    /// It refused even this network's recent blocks.
    Refused,
    /// It answered for another network.
    OtherNetwork,
}

/// "first", "second", ...: how an owner counts the connections they added.
fn ordinal(n: usize) -> String {
    const WORDS: [&str; 10] = [
        "first", "second", "third", "fourth", "fifth", "sixth", "seventh", "eighth", "ninth",
        "tenth",
    ];
    WORDS
        .get(n.wrapping_sub(1))
        .map_or_else(|| format!("number {n}"), |w| (*w).to_string())
}

/// While a connection's clear answer is being confirmed. No fix that
/// removes anything is offered yet.
fn blocker_waiting_words(from: u64, first: u64) -> String {
    format!(
        "This network's connections don't all keep logs back to block {from} (the oldest one kept is block {first}), and one of them gave an answer the watchdog is checking again. Nothing is skipped; the next check asks again."
    )
}

/// Plain words naming the connection that keeps the watchdog from
/// carrying on past blocks the others don't keep, and the fix. Said only
/// after the same count of checks in a row a skip needs.
fn skip_blocked_words(from: u64, first: u64, connection: usize, of: usize, why: Blocker) -> String {
    let what = match why {
        Blocker::Refused => "refuses even this network's recent blocks",
        Blocker::OtherNetwork => "answers for a different network",
    };
    format!(
        "The {} of this network's {of} connections (in the order you added them) {what}. The other connection(s) don't keep logs back to block {from} (the oldest one kept is block {first}), and the watchdog never skips blocks that one connection might still keep, so protection isn't confirmed. To fix it, correct the {} connection with record_rpc_profile, or remove it if it isn't needed. The watchdog then reads those blocks, or carries on from block {first} and says plainly which blocks it could not read.",
        ordinal(connection),
        ordinal(connection)
    )
}

/// A connection keeps blocks older than ones it refuses (a gap in what
/// it stores). Nothing is skipped over a gap.
fn hole_words(from: u64) -> String {
    format!(
        "This network's connection is missing the logs from block {from} on, but keeps older ones: a gap in what it stores, not old history it dropped. Nothing is skipped over a gap, so protection isn't confirmed until those blocks are read. A connection that keeps every block (added with record_rpc_profile) lets the watchdog read them."
    )
}

/// What every configured connection, each asked on its own, says about
/// the logs from `from`.
enum Everywhere {
    /// Every connection refused `from` and serves from a later block: the
    /// oldest of those, with the connection that keeps it (`None` with a
    /// single endpoint: the hedged provider IS that endpoint).
    From(u64, Option<orbit_mcp::chain::RootProvider>),
    /// A connection asked to slow down: nothing is decided this poll.
    Slowed,
    /// A connection keeps blocks older than the ones it refuses.
    Hole,
    /// The others keep only recent logs, but this one (1-based) gave a clear
    /// answer that is not "kept only from block N": nothing is skipped.
    Blocked {
        connection: usize,
        why: Blocker,
        first: u64,
    },
    /// Nothing can be shown this poll.
    Unknown,
}

/// The oldest block whose logs EVERY configured connection refuses below,
/// each asked on its own. A hedged list's first answer is one connection's,
/// never the list's, and a block is skipped only when every configured
/// connection refused it.
#[allow(clippy::too_many_arguments)]
async fn first_served_everywhere(
    urls: &[String],
    single: &orbit_mcp::chain::RootProvider,
    chain_id: u64,
    module: Address,
    from: u64,
    latest: u64,
    phase: u32,
    calls: &mut usize,
) -> Everywhere {
    let each = orbit_mcp::indexer::sync_stuck::single_endpoint_providers(urls);
    if each.is_empty() {
        return match first_served_block(single, module, from, latest, phase, calls).await {
            FirstServed::At(first) => Everywhere::From(first, None),
            FirstServed::Unknown { slowed: true } => Everywhere::Slowed,
            FirstServed::Hole => Everywhere::Hole,
            _ => Everywhere::Unknown,
        };
    }
    if each.len() != urls.len() {
        return Everywhere::Unknown;
    }
    let mut oldest: Option<(u64, orbit_mcp::chain::RootProvider)> = None;
    let mut blocker: Option<(usize, Blocker)> = None;
    let (mut slowed, mut hole, mut unknown) = (false, false, false);
    for (i, p) in each.into_iter().enumerate() {
        let outcome = match p.get_chain_id().await {
            Ok(id) if id == chain_id => {
                first_served_block(&p, module, from, latest, phase, calls).await
            }
            Ok(_) => {
                blocker.get_or_insert((i + 1, Blocker::OtherNetwork));
                continue;
            }
            Err(e) => FirstServed::Unknown {
                slowed: orbit_mcp::watchdog_runtime::rate_limited(&e),
            },
        };
        match outcome {
            FirstServed::At(first) => {
                if oldest.as_ref().is_none_or(|(o, _)| first < *o) {
                    oldest = Some((first, p));
                }
            }
            FirstServed::Refused => {
                blocker.get_or_insert((i + 1, Blocker::Refused));
            }
            FirstServed::Hole => hole = true,
            FirstServed::Unknown { slowed: s } => {
                slowed |= s;
                unknown = true;
            }
            // It serves `from` now: the next poll reads from it.
            FirstServed::ServesFrom => unknown = true,
        }
    }
    if slowed {
        return Everywhere::Slowed;
    }
    if hole {
        return Everywhere::Hole;
    }
    match (oldest, blocker) {
        _ if unknown => Everywhere::Unknown,
        (Some((first, p)), None) => Everywhere::From(first, Some(p)),
        (Some((first, _)), Some((connection, why))) => Everywhere::Blocked {
            connection,
            why,
            first,
        },
        (None, _) => Everywhere::Unknown,
    }
}

/// What one connection says about the logs from `from`.
#[derive(Debug, PartialEq, Eq)]
enum FirstServed {
    /// It serves recent logs, refuses `from` and every older block asked:
    /// the oldest block it serves.
    At(u64),
    /// It answers for `from` now.
    ServesFrom,
    /// It refuses the recent blocks too.
    Refused,
    /// It serves a block older than ones it refuses: a gap, not dropped
    /// history.
    Hole,
    /// Not known this poll: a rate limit (`slowed`), another error or no
    /// answer, the per-poll call bound, a gap too small to tell, or a line
    /// that moved between two asks.
    Unknown { slowed: bool },
}

/// The oldest block whose logs this connection serves, when it serves recent
/// ones but refuses `from` and everything older: a connection that keeps only
/// recent history. Only a pruned-history refusal (`logs_refused`, -32602)
/// counts as "not served"; a rate limit, any other error or no answer is not
/// known. Below the line found, blocks are asked again back to block 0 at
/// doubling distances (the mirror of the scan's halving); any one served is a
/// gap in what it stores, and nothing is skipped over it. `phase` shifts those
/// asks.
async fn first_served_block<P: Provider<alloy::network::Ethereum>>(
    provider: &P,
    module: Address,
    from: u64,
    latest: u64,
    phase: u32,
    calls: &mut usize,
) -> FirstServed {
    // Probe ranges of the floor's width, a floor clear of the head, so a
    // logs backend behind its head never reads as missing history.
    let Some(top) = latest
        .checked_sub(2 * SCAN_FLOOR)
        .filter(|top| *top > from.saturating_add(SCAN_FLOOR))
    else {
        return FirstServed::Unknown { slowed: false };
    };
    let mut probe = async |start: u64| -> Result<bool, FirstServed> {
        if *calls >= orbit_mcp::watchdog_runtime::MAX_LOG_CALLS {
            return Err(FirstServed::Unknown { slowed: false });
        }
        *calls += 1;
        let filter = Filter::new()
            .address(module)
            .from_block(start)
            .to_block(start + SCAN_FLOOR - 1);
        match provider.get_logs(&filter).await {
            Ok(_) => Ok(true),
            Err(e) if orbit_mcp::watchdog_runtime::logs_refused(&e) => Ok(false),
            Err(e) => Err(FirstServed::Unknown {
                slowed: orbit_mcp::watchdog_runtime::rate_limited(&e),
            }),
        }
    };
    let line = async {
        if !probe(top).await? {
            return Err(FirstServed::Refused);
        }
        if probe(from).await? {
            return Err(FirstServed::ServesFrom);
        }
        // `lo` is refused, `hi` is served.
        let (mut lo, mut hi) = (from, top);
        while hi - lo > 1 {
            let mid = lo + (hi - lo) / 2;
            if probe(mid).await? {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        // Asked twice, so one passing fault never moves the line.
        if probe(hi - 1).await? || !probe(hi).await? {
            return Err(FirstServed::Unknown { slowed: false });
        }
        // Everything below the line must be refused too: a served block there is
        // a gap, never history the connection dropped. Each of the checks that
        // confirm a skip (`phase`, 0 up to UNSERVED_POLLS) asks `phase` chunks
        // further down at every distance, so together they cover the blocks
        // nearest the line chunk by chunk, and a narrow served stretch there is
        // found.
        let shift = SCAN_FLOOR.saturating_mul(u64::from(phase));
        let mut back = SCAN_FLOOR;
        loop {
            let start = hi.saturating_sub(back.saturating_add(shift));
            if probe(start).await? {
                return Err(FirstServed::Hole);
            }
            if start == 0 {
                break;
            }
            back = back.saturating_mul(2);
        }
        Ok(hi)
    };
    match line.await {
        Ok(first) => FirstServed::At(first),
        Err(why) => why,
    }
}

/// When block `n` was made (unix), if the connection says.
async fn block_time<P: Provider<alloy::network::Ethereum>>(provider: &P, n: u64) -> Option<i64> {
    let block = provider.get_block_by_number(n.into()).await.ok()??;
    i64::try_from(block.header.timestamp).ok()
}

/// Floor of the scan range, shared with the portfolio indexer.
const SCAN_FLOOR: u64 = orbit_mcp::watchdog_runtime::LOG_CHUNK_FLOOR;

/// Pause before a narrower log read after a rate limit that names no wait.
#[cfg(not(test))]
const RATE_LIMIT_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(500);
#[cfg(test)]
const RATE_LIMIT_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(5);

/// Observation kind of a deposit or withdrawal Orbit never sends (another
/// destination, a batch, accounting for another position, several position
/// events in one transaction, a sender that is not an operator), checked
/// against the last value seen: fail closed, never skipped.
const ANOMALOUS: &str = "anomalous";
/// Observation kind of a deposit or withdrawal whose pre-transaction state
/// stayed unreadable after [`REMEASURE_TRIES`] polls, checked against the
/// last value seen.
const FALLBACK: &str = "fallback";
/// Observation kind of an action the watchdog could not value at all (a flow
/// with no price, a transfer out with no amount): zero loss, recorded so it
/// is counted for the owner and keeps the scope unvouched while in the
/// window; the scan moves on and never stalls.
const UNVALUED: &str = "unvalued";

/// Why an action could not be valued.
#[derive(Debug)]
enum Unvalued {
    /// A request got no answer: read it again later.
    Unanswered(String),
    /// It cannot be valued (no price route, a zero price, no amount).
    Cannot(String),
}

impl Unvalued {
    fn from_price(token: Address, why: orbit_mcp::chain::position_value::Unpriced) -> Self {
        use orbit_mcp::chain::position_value::Unpriced;
        let reason = format!("{token}: {}", why.reason());
        match why {
            Unpriced::Unanswered(_) | Unpriced::Unserved(_) => Self::Unanswered(reason),
            _ => Self::Cannot(reason),
        }
    }
}

/// The record of an action that cannot be valued.
fn unvalued(tx: &str, now: i64) -> Observation {
    Observation {
        ts_unix: now,
        ref_id: tx.to_string(),
        kind: UNVALUED.into(),
        realized_loss_raw: U256::ZERO,
        max_allowed_loss_raw: U256::ZERO,
    }
}

/// Fold one chunk of module logs into the staged state. Returns how many
/// deposits/withdrawals were flagged ([`ANOMALOUS`]).
async fn observe_logs<P: Provider<alloy::network::Ethereum>>(
    provider: &P,
    m: &MachineEntry,
    name: &str,
    st: &mut MachineState,
    logs: &[alloy::rpc::types::Log],
) -> eyre::Result<usize> {
    // Valued position events per transaction. A block is never split across
    // chunks, so all of a transaction's events are in this one.
    let mut per_tx: HashMap<alloy::primitives::B256, usize> = HashMap::new();
    for log in logs {
        if let Ok(ev) = log.log_decode::<IMakinaXModule::PositionManaged>()
            && ev.inner.data.withValuation
            && let Some(hash) = log.transaction_hash
        {
            *per_tx.entry(hash).or_default() += 1;
        }
    }
    let mut several_done = std::collections::HashSet::new();
    // (block, position) → its latest event value so far in that block.
    let mut in_block: HashMap<(u64, U256), U256> = HashMap::new();
    let mut flagged = 0usize;
    for (i, log) in logs.iter().enumerate() {
        eyre::ensure!(
            !log.removed && log.address() == m.module,
            "Watchdog received removed or wrong-module events"
        );
        let block_number = log
            .block_number
            .ok_or_else(|| eyre::eyre!("Watchdog event block is unavailable"))?;
        // A block time the node does not serve is "now": the action is still
        // judged, inside the current window, and never holds up the scan.
        let observed_at = match provider.get_block_by_number(block_number.into()).await {
            Ok(Some(block)) => i64::try_from(block.header.timestamp)
                .map_err(|_| eyre::eyre!("Watchdog event timestamp is invalid"))?,
            _ => chrono::Utc::now().timestamp(),
        };
        let tx = log
            .transaction_hash
            .map(|h| format!("{h:?}"))
            .unwrap_or_default();
        if let Ok(ev) = log.log_decode::<IMakinaXModule::Swap>() {
            let d = ev.inner.data;
            let obs = estimate_swap(
                &provider,
                m.module,
                st,
                &tx,
                observed_at,
                block_number,
                d.inputToken,
                d.inputAmount,
                d.outputToken,
                d.outputAmount,
            )
            .await;
            match obs {
                Ok((o, late)) => {
                    tracing::info!(machine = %name, ref_id = %o.ref_id, loss = %o.realized_loss_raw, allowed = %o.max_allowed_loss_raw, "swap observed");
                    record(st, o, late);
                }
                // No answer: it waits on its own; the scan goes on.
                Err(Unvalued::Unanswered(why)) => {
                    tracing::warn!(machine = %name, ref_id = %tx, reason = %orbit_mcp::redact::url(&why), "a swap's prices got no answer; it will be read again");
                    st.pending_measures.push(waiting(
                        log.transaction_hash.unwrap_or_default(),
                        U256::ZERO,
                        block_number,
                        observed_at,
                        U256::ZERO,
                        None,
                        Retry::Swap {
                            ref_id: tx.clone(),
                            input_token: d.inputToken,
                            input_amount: d.inputAmount,
                            output_token: d.outputToken,
                            output_amount: d.outputAmount,
                        },
                    ));
                }
                Err(Unvalued::Cannot(why)) => {
                    tracing::error!(machine = %name, ref_id = %tx, reason = %orbit_mcp::redact::scrub(&why), "swap could not be valued; recorded and moving on");
                    flagged += 1;
                    st.observations.push(unvalued(&tx, observed_at));
                }
            }
        } else if let Ok(ev) = log.log_decode::<IMakinaXModule::PositionManaged>() {
            let d = ev.inner.data;
            if !d.withValuation {
                continue;
            }
            let position = d.positionId;
            let pid = position.to_string();
            let value_new = d.value;
            // Where past-block reads cannot be trusted, an action the module
            // checked on chain is recorded as checked on chain. The module checks
            // only the declared affected tokens, so the receipt-only part still
            // runs, through the same code as Orbit's check: an undeclared outflow
            // counts in full toward a pause; an amount-less or unpriceable one is
            // unvalued. Caps unreadable, 100% or more, or no answer: the
            // watchdog's own path below. Past-block state is trusted only with
            // the state witness for this transaction; without it, not served.
            if !st.no_history
                && let Some(hash) = log.transaction_hash
                && !state_witnessed(provider, m, st, hash, block_number).await
            {
                st.no_history = true;
            }
            if st.no_history
                && d.withAccountingChecks
                && let Some(hash) = log.transaction_hash
            {
                use orbit_mcp::chain::position_value::NotCheckedOnChain as N;
                match checked_on_chain(provider, m, st, hash, position).await {
                    Ok(checked) => {
                        st.position_values.insert(pid, value_new);
                        st.module_caps = Some((checked.increase_bps, checked.decrease_bps));
                        st.unbounded_caps = None;
                        tracing::info!(machine = %name, ref_id = %tx, outside = %checked.outside_loss, "deposit or withdrawal checked by the module on chain");
                        st.observations.push(Observation {
                            ts_unix: observed_at,
                            ref_id: tx.clone(),
                            kind: orbit_mcp::chain::block_tags::CHECKED_ON_CHAIN.into(),
                            realized_loss_raw: checked.outside_loss,
                            max_allowed_loss_raw: checked.outside_loss,
                        });
                        continue;
                    }
                    Err(N::Cannot(why)) => {
                        st.position_values.insert(pid, value_new);
                        tracing::error!(machine = %name, ref_id = %tx, reason = %orbit_mcp::redact::scrub(&why), "deposit or withdrawal could not be valued; recorded and moving on");
                        flagged += 1;
                        st.observations.push(unvalued(&tx, observed_at));
                        continue;
                    }
                    Err(N::Unbounded {
                        increase_bps,
                        decrease_bps,
                    }) => {
                        st.unbounded_caps = Some((increase_bps, decrease_bps));
                    }
                    // No answer (the caps, the receipt, a price): it waits
                    // to be checked on chain again, never the last-value path.
                    Err(N::Unanswered(why)) => {
                        tracing::warn!(machine = %name, ref_id = %tx, reason = %orbit_mcp::redact::url(&why), "the on-chain check could not be read yet; it will be read again");
                        let last_seen = st.position_values.insert(pid, value_new);
                        st.pending_measures.push(waiting(
                            hash,
                            position,
                            block_number,
                            observed_at,
                            value_new,
                            last_seen,
                            Retry::OnChain,
                        ));
                        continue;
                    }
                }
            }
            let last_seen = st.position_values.get(&pid).copied();
            let Some(hash) = log.transaction_hash else {
                let moved = seen_move(st, &pid, last_seen, value_new);
                st.position_values.insert(pid, value_new);
                flagged += 1;
                record_conservative(
                    provider,
                    m,
                    name,
                    st,
                    &tx,
                    observed_at,
                    block_number,
                    ANOMALOUS,
                    Valuing::Conservative(&[moved]),
                    last_seen.is_some(),
                    &[],
                    "the event names no transaction",
                )
                .await?; // never unanswered: it has no transaction to read
                continue;
            };
            if per_tx[&hash] > 1 {
                // Several position events in one transaction: one observation
                // for the transaction, its flows counted once, each position
                // from its last value seen to its last value in it.
                if !several_done.insert(hash) {
                    continue;
                }
                let mut moves: BTreeMap<U256, (Option<U256>, U256)> = BTreeMap::new();
                for l in logs[i..]
                    .iter()
                    .filter(|l| l.transaction_hash == Some(hash))
                {
                    let Ok(e) = l.log_decode::<IMakinaXModule::PositionManaged>() else {
                        continue;
                    };
                    let e = e.inner.data;
                    if e.withValuation {
                        let seen = st.position_values.get(&e.positionId.to_string()).copied();
                        moves.entry(e.positionId).or_insert((seen, e.value)).1 = e.value;
                    }
                }
                for (k, (_, last)) in &moves {
                    st.position_values.insert(k.to_string(), *last);
                    in_block.insert((block_number, *k), *last);
                }
                // A position never seen counts from its own new value:
                // it can't hide the other positions' loss.
                let before = Some(
                    moves
                        .values()
                        .fold(U256::ZERO, |sum, (seen, last)| sum + seen.unwrap_or(*last)),
                );
                let after = moves.values().fold(U256::ZERO, |sum, (_, v)| sum + *v);
                // Each position with its own sign, a known debt the other way round,
                // never summed as one.
                let moved: Vec<_> = moves
                    .iter()
                    .map(|(k, (seen, last))| seen_move(st, &k.to_string(), *seen, *last))
                    .collect();
                flagged += 1;
                if !record_conservative(
                    provider,
                    m,
                    name,
                    st,
                    &tx,
                    observed_at,
                    block_number,
                    ANOMALOUS,
                    Valuing::Conservative(&moved),
                    true,
                    &[],
                    SEVERAL_EVENTS,
                )
                .await?
                {
                    st.pending_measures.push(waiting(
                        hash,
                        U256::ZERO,
                        block_number,
                        observed_at,
                        after,
                        before,
                        Retry::Conservative {
                            kind: ANOMALOUS.into(),
                            exempt: Vec::new(),
                            reason: SEVERAL_EVENTS.into(),
                            moves: moved,
                        },
                    ));
                }
                continue;
            }
            st.position_values.insert(pid.clone(), value_new);
            // A second action on this position in this block starts from the
            // first one's event value: exact, and no market move between.
            let earlier = in_block.insert((block_number, position), value_new);
            let before = match read_before(
                provider,
                m.module,
                hash,
                block_number,
                position,
                earlier,
                st.no_history,
            )
            .await
            {
                Ok(before) => before,
                // No answer: it waits on its own, never settled; the scan goes on.
                Err(e) => {
                    tracing::warn!(machine = %name, ref_id = %tx, reason = %orbit_mcp::redact::url(&e.to_string()), "a deposit or withdrawal got no answer; it will be read again");
                    st.pending_measures.push(waiting(
                        hash,
                        position,
                        block_number,
                        observed_at,
                        value_new,
                        last_seen,
                        Retry::Measure,
                    ));
                    continue;
                }
            };
            match before {
                Before::Exact(value_prev, position_tokens, is_debt, issuers) => {
                    st.position_debt.insert(pid.clone(), is_debt);
                    match estimate_manage_priced(
                        provider,
                        m,
                        st,
                        &tx,
                        &position_tokens,
                        &issuers,
                        observed_at,
                        block_number,
                        Valuing::Exact {
                            prev: value_prev,
                            new: value_new,
                            is_debt,
                        },
                    )
                    .await
                    {
                        Ok((o, late)) => {
                            tracing::info!(machine = %name, ref_id = %o.ref_id, kind = %o.kind, loss = %o.realized_loss_raw, allowed = %o.max_allowed_loss_raw, "manage observed");
                            record(st, o, late);
                        }
                        // No answer: read it again on a later poll, without holding
                        // up the scan (counted as waiting).
                        Err(Unvalued::Unanswered(why)) => {
                            tracing::warn!(machine = %name, ref_id = %tx, reason = %orbit_mcp::redact::url(&why), "a deposit or withdrawal could not be read yet; it will be read again");
                            st.pending_measures.push(waiting(
                                hash,
                                position,
                                block_number,
                                observed_at,
                                value_new,
                                last_seen,
                                Retry::Measure,
                            ));
                        }
                        Err(Unvalued::Cannot(why)) => {
                            tracing::error!(machine = %name, ref_id = %tx, reason = %orbit_mcp::redact::scrub(&why), "deposit or withdrawal could not be valued; recorded and moving on");
                            flagged += 1;
                            st.observations.push(unvalued(&tx, observed_at));
                        }
                    }
                }
                Before::Anomalous(reason) => {
                    flagged += 1;
                    let moved = vec![seen_move(st, &pid, last_seen, value_new)];
                    if !record_conservative(
                        provider,
                        m,
                        name,
                        st,
                        &tx,
                        observed_at,
                        block_number,
                        ANOMALOUS,
                        Valuing::Conservative(&moved),
                        last_seen.is_some(),
                        &[],
                        &reason,
                    )
                    .await?
                    {
                        st.pending_measures.push(waiting(
                            hash,
                            position,
                            block_number,
                            observed_at,
                            value_new,
                            last_seen,
                            Retry::Conservative {
                                kind: ANOMALOUS.into(),
                                exempt: Vec::new(),
                                reason,
                                moves: moved,
                            },
                        ));
                    }
                }
                // State the node does not serve: the module's on-chain check
                // when the event says it ran (the shortcut, as on a node that
                // ignores block tags); otherwise it waits, unmeasured, never
                // settled against a stale value.
                Before::Unreadable(reason) => {
                    tracing::warn!(machine = %name, ref_id = %tx, position = %pid, reason = %orbit_mcp::redact::scrub(&reason), "the value before this deposit or withdrawal is not served; it waits to be checked");
                    let mut pending = waiting(
                        hash,
                        position,
                        block_number,
                        observed_at,
                        value_new,
                        last_seen,
                        Retry::Measure,
                    );
                    pending.module_checked = d.withAccountingChecks;
                    st.pending_measures.push(pending);
                }
            }
        }
    }
    Ok(flagged)
}

/// Read again each deposit/withdrawal whose earlier state the node could
/// not serve. Measured exactly once it can be; after [`REMEASURE_TRIES`]
/// polls, it keeps waiting (never checked against a stale value).
/// A read that got no answer keeps it waiting without using up a try.
async fn remeasure<P: Provider<alloy::network::Ethereum>>(
    provider: &P,
    m: &MachineEntry,
    name: &str,
    st: &mut MachineState,
) -> eyre::Result<usize> {
    // Stamped when measured, not when mined: a late result must still land
    // inside the current window.
    let now = chrono::Utc::now().timestamp();
    let now_ms = chrono::Utc::now().timestamp_millis();
    let mut flagged = 0usize;
    let mut failure = None;
    let mut still = Vec::new();
    for mut p in std::mem::take(&mut st.pending_measures) {
        p.since_ms.get_or_insert(now_ms);
        let tx = format!("{:?}", p.transaction_hash);
        let outcome: eyre::Result<bool> = match p.retry.clone() {
            Retry::Swap {
                ref_id,
                input_token,
                input_amount,
                output_token,
                output_amount,
            } => match estimate_swap(
                provider,
                m.module,
                st,
                &ref_id,
                now,
                p.block,
                input_token,
                input_amount,
                output_token,
                output_amount,
            )
            .await
            {
                Ok((o, late)) => {
                    tracing::info!(machine = %name, ref_id = %o.ref_id, loss = %o.realized_loss_raw, allowed = %o.max_allowed_loss_raw, "swap observed (read again)");
                    record(st, o, late);
                    Ok(true)
                }
                Err(Unvalued::Unanswered(_)) => Ok(false),
                Err(Unvalued::Cannot(why)) => {
                    tracing::error!(machine = %name, ref_id = %ref_id, reason = %orbit_mcp::redact::scrub(&why), "swap could not be valued; recorded and moving on");
                    flagged += 1;
                    st.observations.push(unvalued(&ref_id, now));
                    Ok(true)
                }
            },
            Retry::Conservative {
                kind,
                exempt,
                reason,
                moves,
            } => {
                // Saved without moves: its sign is not known (the several-events
                // sum has none; a recorded flag may be newer than the entry), so it
                // is valued both ways, the larger loss against the smaller
                // allowance: a flag never lowers it.
                let legacy =
                    moves
                        .is_empty()
                        .then_some(orbit_mcp::chain::position_value::PositionMove {
                            before: p.last_seen.unwrap_or(p.value_new),
                            after: p.value_new,
                            is_debt: false,
                        });
                let valuing = match legacy {
                    Some(m) => Valuing::EitherSign(m),
                    None => Valuing::Conservative(&moves),
                };
                record_conservative(
                    provider,
                    m,
                    name,
                    st,
                    &tx,
                    now,
                    p.block,
                    &kind,
                    valuing,
                    p.last_seen.is_some(),
                    &exempt,
                    &reason,
                )
                .await
            }
            Retry::OnChain => {
                use orbit_mcp::chain::position_value::NotCheckedOnChain as N;
                match checked_on_chain(provider, m, st, p.transaction_hash, p.position_id).await {
                    Ok(checked) => {
                        st.module_caps = Some((checked.increase_bps, checked.decrease_bps));
                        st.unbounded_caps = None;
                        st.observations.push(Observation {
                            ts_unix: now,
                            ref_id: tx.clone(),
                            kind: orbit_mcp::chain::block_tags::CHECKED_ON_CHAIN.into(),
                            realized_loss_raw: checked.outside_loss,
                            max_allowed_loss_raw: checked.outside_loss,
                        });
                        Ok(true)
                    }
                    Err(N::Cannot(why)) => {
                        tracing::error!(machine = %name, ref_id = %tx, reason = %orbit_mcp::redact::scrub(&why), "deposit or withdrawal could not be valued; recorded and moving on");
                        flagged += 1;
                        st.observations.push(unvalued(&tx, now));
                        Ok(true)
                    }
                    // A limit of 100% or more: the watchdog's own path.
                    Err(N::Unbounded {
                        increase_bps,
                        decrease_bps,
                    }) => {
                        st.unbounded_caps = Some((increase_bps, decrease_bps));
                        p.retry = Retry::Measure;
                        Ok(false)
                    }
                    Err(N::Unanswered(_)) => Ok(false),
                }
            }
            Retry::Measure => {
                if !st.no_history
                    && !state_witnessed(provider, m, st, p.transaction_hash, p.block).await
                {
                    st.no_history = true;
                }
                match read_before(
                    provider,
                    m.module,
                    p.transaction_hash,
                    p.block,
                    p.position_id,
                    None,
                    st.no_history,
                )
                .await
                {
                    // No answer: it waits, uses no try, and never settles. The trade
                    // is deliberate: silence never pauses a Safe; it keeps the scope
                    // unhealthy and, past the bound, alerts the owner on every poll
                    // (see poll_all).
                    Err(_) => Ok(false),
                    Ok(Before::Exact(value_prev, position_tokens, is_debt, issuers)) => {
                        st.position_debt.insert(p.position_id.to_string(), is_debt);
                        match estimate_manage_priced(
                            provider,
                            m,
                            st,
                            &tx,
                            &position_tokens,
                            &issuers,
                            now,
                            p.block,
                            Valuing::Exact {
                                prev: value_prev,
                                new: p.value_new,
                                is_debt,
                            },
                        )
                        .await
                        {
                            Ok((o, late)) => {
                                tracing::info!(machine = %name, ref_id = %o.ref_id, kind = %o.kind, loss = %o.realized_loss_raw, allowed = %o.max_allowed_loss_raw, "manage observed (read again)");
                                record(st, o, late);
                                Ok(true)
                            }
                            Err(Unvalued::Unanswered(_)) => Ok(false),
                            Err(Unvalued::Cannot(why)) => {
                                tracing::error!(machine = %name, ref_id = %tx, reason = %orbit_mcp::redact::scrub(&why), "deposit or withdrawal could not be valued; recorded and moving on");
                                flagged += 1;
                                st.observations.push(unvalued(&tx, now));
                                Ok(true)
                            }
                        }
                    }
                    Ok(Before::Anomalous(reason)) => {
                        flagged += 1;
                        let moved = vec![seen_move(
                            st,
                            &p.position_id.to_string(),
                            p.last_seen,
                            p.value_new,
                        )];
                        let done = record_conservative(
                            provider,
                            m,
                            name,
                            st,
                            &tx,
                            now,
                            p.block,
                            ANOMALOUS,
                            Valuing::Conservative(&moved),
                            p.last_seen.is_some(),
                            &[],
                            &reason,
                        )
                        .await;
                        if matches!(done, Ok(false)) {
                            p.retry = Retry::Conservative {
                                kind: ANOMALOUS.into(),
                                exempt: Vec::new(),
                                reason,
                                moves: moved,
                            };
                        }
                        done
                    }
                    // State the node does not serve (pruned, tags ignored,
                    // no witness): it waits, unmeasured, the scope unhealthy
                    // and the owner alerted past the bound. Never settled
                    // against the last value seen with today's prices: market
                    // drift since then could hide a loss or invent one.
                    // First read again (it may be served later, then measured
                    // exactly); after REMEASURE_TRIES, the module's on-chain
                    // check if the event says it ran, else it keeps waiting.
                    Ok(Before::Unreadable(..)) => {
                        p.tries = p.tries.saturating_add(1);
                        if p.tries >= REMEASURE_TRIES && p.module_checked {
                            p.retry = Retry::OnChain;
                        }
                        Ok(false)
                    }
                }
            }
        };
        match outcome {
            Ok(true) => (),
            Ok(false) => still.push(p),
            Err(e) => {
                failure.get_or_insert(e);
                still.push(p);
            }
        }
    }
    st.pending_measures = still;
    failure.map_or(Ok(flagged), Err)
}

/// The reason a several-events transaction is checked against the last
/// values seen; also how a waiting entry saved without moves is told apart.
const SEVERAL_EVENTS: &str = "several position events in one transaction";

/// One position's move checked against the last value seen (or its own new
/// value when never seen), with the debt flag of the last verified
/// instruction for it; unknown is `false`, the asset sign.
fn seen_move(
    st: &MachineState,
    position: &str,
    last_seen: Option<U256>,
    value_new: U256,
) -> orbit_mcp::chain::position_value::PositionMove {
    orbit_mcp::chain::position_value::PositionMove {
        before: last_seen.unwrap_or(value_new),
        after: value_new,
        is_debt: st.position_debt.get(position).copied().unwrap_or(false),
    }
}

/// Record a deposit/withdrawal checked against the last value seen, or, for a
/// position never seen, against its own new value, so every Safe outflow it
/// doesn't account for counts as loss: an alert, never a skip.
#[allow(clippy::too_many_arguments)]
async fn record_conservative<P: Provider<alloy::network::Ethereum>>(
    provider: &P,
    m: &MachineEntry,
    name: &str,
    st: &mut MachineState,
    tx: &str,
    observed_at: i64,
    block: u64,
    kind: &str,
    valuing: Valuing<'_>,
    seen: bool,
    exempt: &[Address],
    reason: &str,
) -> eyre::Result<bool> {
    // Only for an action Orbit never sends (ANOMALOUS): conservatively, a net
    // gain since the last sighting is never credited (the value before is at
    // least the value after). Its own debt flag is not trusted (not sent the
    // way Orbit sends it); a position a verified instruction showed to be a
    // debt counts the other way round, else the asset sign (see `seen_move`).
    // Anomalous: not sent the way Orbit sends it, no flow is left out.
    // Fallback: the executed call's own exemption (`exempt`). Neither values a
    // burned claim ticket by its payout (no issuers): that stays fail-closed.
    let (mut obs, late) = match estimate_manage_priced(
        provider,
        m,
        st,
        tx,
        exempt,
        &[],
        observed_at,
        block,
        valuing,
    )
    .await
    {
        Ok(measured) => measured,
        // No answer: the caller keeps it waiting.
        Err(Unvalued::Unanswered(why)) => {
            tracing::warn!(machine = %name, ref_id = %tx, reason = %orbit_mcp::redact::url(&why), "a deposit or withdrawal got no answer; it will be read again");
            return Ok(false);
        }
        // Answered, and it cannot be valued: a strike (counts toward a pause).
        Err(Unvalued::Cannot(why)) => {
            tracing::error!(machine = %name, ref_id = %tx, reason = %orbit_mcp::redact::scrub(&why), "deposit or withdrawal could not be valued; recorded and moving on");
            st.observations.push(unvalued(tx, observed_at));
            return Ok(true);
        }
    };
    obs.kind = kind.into();
    tracing::error!(machine = %name, ref_id = %tx, kind, baseline = if seen { "last value seen" } else { "its own new value (never seen)" }, loss = %obs.realized_loss_raw, allowed = %obs.max_allowed_loss_raw, reason = %orbit_mcp::redact::scrub(reason), "deposit or withdrawal checked against the last value seen");
    record(st, obs, late);
    Ok(true)
}

/// The owner-facing notice for flagged or waiting deposits/withdrawals in the
/// current window, counted from the saved state.
fn measure_notice(st: &MachineState, window_start: i64, bound_ms: i64) -> Option<String> {
    let count = |kind: &str| {
        st.observations
            .iter()
            .filter(|o| o.kind == kind && o.ts_unix > window_start)
            .count()
    };
    let mut parts = Vec::new();
    let anomalous = count(ANOMALOUS);
    if anomalous > 0 {
        parts.push(format!("{anomalous} deposit or withdrawal action(s) in the current window were not sent the way Orbit sends them and were checked against the last value seen"));
    }
    let fallback = count(FALLBACK);
    if fallback > 0 {
        parts.push(format!("{fallback} deposit or withdrawal action(s) in the current window could not be checked against the value just before them and were checked against the last value seen"));
    }
    let on_chain = count(orbit_mcp::chain::block_tags::CHECKED_ON_CHAIN);
    if on_chain > 0 {
        parts.push(format!(
            "{on_chain} deposit or withdrawal action(s): {}",
            orbit_mcp::chain::block_tags::CHECKED_ON_CHAIN_NOTE
        ));
        // A newer 100%-or-more reading (`unbounded_caps`, cleared by the next
        // measured action) replaces the older caps sentence; the two never sit
        // side by side.
        if st.unbounded_caps.is_none()
            && let Some((increase, decrease)) = st.module_caps
        {
            parts.push(orbit_mcp::chain::block_tags::aggregation_note(
                increase, decrease,
            ));
        }
    }
    if let Some(note) = st
        .unbounded_caps
        .and_then(|(i, d)| orbit_mcp::chain::position_value::unbounded_cap_note(i, d))
    {
        parts.push(note);
    }
    let unvalued = count(UNVALUED);
    if unvalued > 0 {
        parts.push(format!("{unvalued} action(s) in the current window could not be valued at all (a token with no price, or one that left the Safe without an amount); the watchdog recorded them and kept checking what came after"));
    }
    let waiting = st.pending_measures.len();
    if waiting > 0 {
        parts.push(format!(
            "{waiting} deposit or withdrawal action(s) are waiting to be checked again"
        ));
    }
    // An RPC that does not answer never counts toward a pause; past the bound
    // the owner is told plainly, and the scope stays unhealthy.
    let stuck = silent_past_bound(st, bound_ms);
    if stuck > 0 {
        parts.insert(
            0,
            format!(
                "{BLIND_ALERT}: {stuck} action(s) have had no answer from the RPC for more than {} minute(s), so the watchdog cannot check them; check or change the RPC",
                (bound_ms / 60_000).max(1)
            ),
        );
    }
    (!parts.is_empty()).then(|| sentences(&parts))
}

/// Owner-facing parts joined as sentences ("…it. 2 deposit…"), never
/// as "; Your …" run-ons. Each part starts with a capital and ends with
/// one full stop.
fn sentences<S: AsRef<str>>(parts: &[S]) -> String {
    parts
        .iter()
        .map(|p| p.as_ref().trim().trim_end_matches(['.', ';']).trim_end())
        .filter(|p| !p.is_empty())
        .map(|p| {
            let mut c = p.chars();
            let first = c.next().map(|f| f.to_uppercase().collect::<String>());
            format!("{}{}.", first.unwrap_or_default(), c.as_str())
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// How many deposits/withdrawals this Safe has open right now that were not
/// checked exactly (waiting to be read again, or checked against the last
/// value seen inside the current window), and the plain-words notice. Counted
/// from the saved state, so it lasts across polls and drops as they are
/// measured or leave the window.
fn open_unmeasured(st: &MachineState, now: i64, window_s: i64, bound_ms: i64) -> (u32, String) {
    let window_start = now - window_s;
    let flagged = st
        .observations
        .iter()
        .filter(|o| {
            (o.kind == ANOMALOUS || o.kind == FALLBACK || o.kind == UNVALUED)
                && o.ts_unix > window_start
        })
        .count();
    let count = u32::try_from(flagged + st.pending_measures.len()).unwrap_or(u32::MAX);
    (
        count,
        measure_notice(st, window_start, bound_ms).unwrap_or_default(),
    )
}

/// How the value before one deposit/withdrawal was established.
enum Before {
    /// The module's own value at the end of the block before the transaction,
    /// or the same block's earlier event value; with the position tokens the
    /// call declares, its debt flag and the contracts whose burned claim tickets
    /// it may redeem (`redemption_issuers`).
    Exact(U256, Vec<Address>, bool, Vec<Address>),
    /// A transaction Orbit never sends; checked against the last value seen.
    Anomalous(String),
    /// The node answered that it can't serve that state (yet). It waits; the
    /// module's on-chain check (`checked_on_chain`) carries the executed call's
    /// exemption itself.
    Unreadable(String),
}

/// The managed position's value just before transaction `hash` (in `block`),
/// read with that transaction's own accounting instruction from the operator
/// that sent it — or `earlier`, an earlier event of the same position in the
/// same block. A request that got no answer (rate limit, timeout) is an
/// error, so the chunk is read again next poll.
async fn read_before<P: Provider<alloy::network::Ethereum>>(
    provider: &P,
    module: Address,
    hash: alloy::primitives::B256,
    block: u64,
    position: U256,
    earlier: Option<U256>,
    no_history: bool,
) -> eyre::Result<Before> {
    use alloy::consensus::Transaction as _;
    use orbit_mcp::chain::position_value::{
        ManageAccounting, manage_accounting, position_value_at, redemption_issuers,
    };
    let anomalous = |reason: String| Ok(Before::Anomalous(reason));
    // A node that doesn't know the transaction yet, or knows it without a
    // block, is lagging, not lying: read it again later. Only a real hash or
    // block mismatch is an anomaly.
    let Some(tx) = provider.get_transaction_by_hash(hash).await? else {
        return Ok(Before::Unreadable(
            "the node does not return the transaction yet".into(),
        ));
    };
    let Some(tx_block) = tx.block_number else {
        return Ok(Before::Unreadable(
            "the node returns the transaction without its block yet".into(),
        ));
    };
    if *tx.inner.tx_hash() != hash || tx_block != block {
        return anomalous("the node returned another transaction or block for it".into());
    }
    if tx.to() != Some(module) {
        return anomalous("the transaction was not sent to the module".into());
    }
    // Only the call's one exact encoding is read: what it values and which
    // shares it declares come from this data.
    if orbit_mcp::chain::position_value::manage_call_is_exact(tx.input()) == Some(false) {
        return anomalous("the call's data is not in its one exact form".into());
    }
    let acct = match manage_accounting(tx.input()) {
        Some(ManageAccounting::Matched(acct)) if acct.positionId == position => acct,
        Some(ManageAccounting::Matched(acct)) => {
            return anomalous(format!(
                "the call values position {}, not the position {position} the event names",
                acct.positionId
            ));
        }
        Some(ManageAccounting::Mismatched { managed, accounted }) => {
            return anomalous(format!(
                "the call values position {accounted}, not the managed position {managed}"
            ));
        }
        Some(ManageAccounting::Empty) => {
            return anomalous("the call carries no valuation for the managed position".into());
        }
        None => return anomalous("the call is not a direct managePosition call".into()),
    };
    // Every identity check comes before the exemption: sent to the module, the
    // exact call, the event's own position, and an operator sender. Success is
    // checked on the receipt before any flow is left out (`estimate_manage`).
    // Any failure: no exemption.
    let Some(at) = block.checked_sub(1) else {
        return anomalous("a transaction in block 0 has no earlier state".into());
    };
    // An RPC that ignores block tags would answer with today's state: its
    // past-block reads are not served. The same-block earlier value needs none;
    // otherwise the value before falls back to the last value seen, and the
    // executed-call exemption stands (as on a pruned node).
    if no_history {
        if let Some(value) = earlier {
            return Ok(Before::Exact(
                value,
                flow_exempt_tokens(tx.input()),
                acct.isDebt,
                redemption_issuers(tx.input()),
            ));
        }
        return Ok(Before::Unreadable(
            orbit_mcp::chain::block_tags::NO_HISTORY.into(),
        ));
    }
    let operator = tx.inner.signer();
    // managePosition is operator-only on the module itself, and success is
    // checked on the receipt before any flow is left out: a successful direct
    // call already proves an operator sent it at that block. The historical
    // check is an extra where the node serves it: false is an anomaly; not
    // served (pruned history) never removes the exemption; no answer waits.
    match IMakinaXModule::new(module, provider)
        .isOperator(operator)
        .block(alloy::eips::BlockId::number(at))
        .call()
        .await
    {
        Ok(true) => (),
        Ok(false) => return anomalous("the sender is not an operator of the module".into()),
        Err(e)
            if orbit_mcp::chain::position_value::call_failure(&e)
                == orbit_mcp::chain::position_value::CallFailure::Unserved => {}
        Err(e) => return node_answer(e, "isOperator", at),
    }
    let position_tokens = flow_exempt_tokens(tx.input());
    let issuers = redemption_issuers(tx.input());
    if let Some(value) = earlier {
        return Ok(Before::Exact(value, position_tokens, acct.isDebt, issuers));
    }
    match position_value_at(provider, module, operator, &acct, at).await {
        Ok(value) => Ok(Before::Exact(value, position_tokens, acct.isDebt, issuers)),
        Err(e) => node_answer(e, "accountForPosition", at),
    }
}

/// The position tokens the call may leave out of its flows, shared with the
/// transaction-time check.
fn flow_exempt_tokens(calldata: &[u8]) -> Vec<Address> {
    use orbit_mcp::chain::position_value::{Proven, exempt_position_tokens};
    exempt_position_tokens(calldata, Proven::Executed)
}

/// A node's own answer (state unavailable, a revert) is [`Before::Unreadable`];
/// a request that got none (rate limit, timeout, connection) is an error.
fn node_answer(e: alloy::contract::Error, call: &str, at: u64) -> eyre::Result<Before> {
    // Read from the transport layer only: a revert is answered, whatever
    // its reason says.
    let answered = orbit_mcp::chain::position_value::call_failure(&e)
        != orbit_mcp::chain::position_value::CallFailure::Unanswered;
    let message = format!("{call} at block {at}: {e}");
    if answered {
        Ok(Before::Unreadable(message))
    } else {
        Err(eyre::eyre!("{}", orbit_mcp::redact::url(&message)))
    }
}

/// getReferencePrice-based swap estimation — the same math as Orbit's
/// consumer A: loss = ref(in) − ref(out); allowed = maxSwapLossBps × ref(in).
#[allow(clippy::too_many_arguments)]
async fn estimate_swap<P: Provider<alloy::network::Ethereum>>(
    provider: &P,
    module_addr: Address,
    st: &MachineState,
    tx: &str,
    now: i64,
    block: u64,
    in_token: Address,
    in_amt: U256,
    out_token: Address,
    out_amt: U256,
) -> Result<(Observation, bool), Unvalued> {
    use orbit_mcp::chain::position_value::Unpriced;
    let module = IMakinaXModule::new(module_addr, provider);
    let late = std::cell::Cell::new(false);
    let in_priced = price_at_block(
        provider,
        module_addr,
        st.acct_ccy,
        in_token,
        in_amt,
        block,
        &late,
        st.no_history,
    )
    .await
    .map_err(|e| Unvalued::from_price(in_token, e))?;
    // An output with no price counts as nothing received: the full priced
    // input is the loss (conservative and explicit).
    let out_priced = match price_at_block(
        provider,
        module_addr,
        st.acct_ccy,
        out_token,
        out_amt,
        block,
        &late,
        st.no_history,
    )
    .await
    {
        Ok(value) => value,
        Err(e @ (Unpriced::Unanswered(_) | Unpriced::Unserved(_))) => {
            return Err(Unvalued::from_price(out_token, e));
        }
        Err(e) => {
            tracing::error!(ref_id = %tx, token = ?out_token, reason = %orbit_mcp::redact::url(&e.reason()), "a swap's output has no price; its full input counts as the loss");
            U256::ZERO
        }
    };
    let bps: U256 = module
        .maxSwapLossBps()
        .call()
        .await
        .map_err(|e| Unvalued::Unanswered(format!("maxSwapLossBps: {e}")))?;
    Ok((
        Observation {
            ts_unix: now,
            ref_id: tx.to_string(),
            kind: "swap".into(),
            realized_loss_raw: in_priced.saturating_sub(out_priced),
            max_allowed_loss_raw: in_priced * bps / U256::from(10_000u64),
        },
        late.get(),
    ))
}

/// A mock RPC's URL, never handed out twice in this test process.
///
/// What a connection does with past-block reads is remembered per URL for the
/// whole process (`chain::block_tags`), and the OS hands a freed port out
/// again, so a mock that answers past-block reads with today's state would
/// leak that mark to a later mock on the same port. The path segment makes
/// every mock's URL its own.
#[cfg(test)]
fn mock_rpc_url(listener: &tokio::net::TcpListener) -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    format!(
        "http://{}/mock-{}",
        listener.local_addr().unwrap(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    )
}

/// Test mocks' Multicall3. Each sub-call of an `aggregate3` is answered
/// by `answer` (`None` = that read reverts).
#[cfg(test)]
mod mock_multicall {
    use alloy::primitives::{Address, U256};
    use alloy::sol_types::SolCall as _;
    alloy::sol! {
        interface mc {
            struct Call3 { address target; bool allowFailure; bytes callData; }
            struct Result3 { bool success; bytes returnData; }
            function aggregate3(Call3[] calldata calls) external payable returns (Result3[] memory returnData);
        }
    }
    /// The `eth_call` request object is addressed to Multicall3.
    pub fn is_batch(call: &serde_json::Value) -> bool {
        call["to"].as_str().and_then(|t| t.parse::<Address>().ok())
            == Some(orbit_mcp::onboard::reference_reads::MULTICALL3)
    }
    /// The `aggregate3` answer, as the JSON-RPC result.
    pub fn answer(input: &[u8], answer: impl Fn(&[u8]) -> Option<U256>) -> serde_json::Value {
        let batch = mc::aggregate3Call::abi_decode(input).unwrap();
        let out: Vec<mc::Result3> = batch
            .calls
            .iter()
            .map(|c| {
                assert!(c.allowFailure, "every read may fail on its own");
                match answer(&c.callData) {
                    Some(n) => mc::Result3 {
                        success: true,
                        returnData: n.to_be_bytes::<32>().to_vec().into(),
                    },
                    None => mc::Result3 {
                        success: false,
                        returnData: Default::default(),
                    },
                }
            })
            .collect();
        serde_json::json!(alloy::primitives::Bytes::from(
            mc::aggregate3Call::abi_encode_returns(&out)
        ))
    }
}

/// Manage estimation from on-chain data alone: the position's value change
/// across its own transaction (value at the block before vs the event's
/// value) vs the Safe's ERC-20 flows in the receipt, netted per token and
/// oracle-priced, counted exactly as the transaction-time check counts them
/// (`count_flows` and `manage_loss`, shared). A flow of one of
/// `position_tokens` (see `flow_exempt_tokens`; empty unless measured exactly)
/// is left out, priced or not: the instruction's signed leaf binds it, and it
/// is the position's value, not a flow. Any other flow that can't be priced, a
/// zero price, or a transfer out with no amount makes the whole estimate
/// unknown (None). Native coin flows have no Transfer log and are not seen
/// here. It sees value deltas, not sim context.
#[allow(clippy::too_many_arguments)]
#[cfg(test)]
async fn estimate_manage<P: Provider<alloy::network::Ethereum>>(
    provider: &P,
    m: &MachineEntry,
    st: &MachineState,
    tx: &str,
    position_tokens: &[Address],
    now: i64,
    block: u64,
    value_prev: U256,
    value_new: U256,
) -> Result<Observation, Unvalued> {
    estimate_manage_priced(
        provider,
        m,
        st,
        tx,
        position_tokens,
        &[],
        now,
        block,
        Valuing::Exact {
            prev: value_prev,
            new: value_new,
            is_debt: false,
        },
    )
    .await
    .map(|(o, _)| o)
}

/// What a deposit or withdrawal's loss is measured on.
#[derive(Clone, Copy)]
enum Valuing<'a> {
    /// The position's value just before the transaction and after it, with the
    /// executed call's own debt flag.
    Exact {
        prev: U256,
        new: U256,
        is_debt: bool,
    },
    /// Against the last value seen, each position's move with its known debt
    /// flag: see [`orbit_mcp::chain::position_value::conservative_values`].
    Conservative(&'a [orbit_mcp::chain::position_value::PositionMove]),
    /// A summed move whose sign is unknown (a several-events entry saved
    /// without moves): valued as an asset and as a debt, the larger loss.
    EitherSign(orbit_mcp::chain::position_value::PositionMove),
}

/// [`estimate_manage`], and whether its flows were priced late.
#[allow(clippy::too_many_arguments)]
async fn estimate_manage_priced<P: Provider<alloy::network::Ethereum>>(
    provider: &P,
    m: &MachineEntry,
    st: &MachineState,
    tx: &str,
    position_tokens: &[Address],
    issuers: &[Address],
    now: i64,
    block: u64,
    valuing: Valuing<'_>,
) -> Result<(Observation, bool), Unvalued> {
    use orbit_mcp::chain::position_value::{
        PositionMove, conservative_uses_inflow, conservative_values, count_flows, either_sign_loss,
        manage_loss, manage_loss_for, manage_uses_inflow, safe_token_flows, safe_transfer_tokens,
        unpriceable_outflow,
    };
    let late = std::cell::Cell::new(false);
    let module = IMakinaXModule::new(m.module, provider);
    let hash = tx
        .parse()
        .map_err(|_| Unvalued::Cannot("the event names no readable transaction".into()))?;
    let receipt = provider
        .get_transaction_receipt(hash)
        .await
        .map_err(|e| Unvalued::Unanswered(format!("receipt: {e}")))?
        .ok_or_else(|| Unvalued::Unanswered("the receipt is not served yet".into()))?;
    // Only a transaction that succeeded: its instruction passed the module's
    // own proof check, so its declared position tokens are the signed ones.
    if !receipt.status() {
        return Err(Unvalued::Cannot("the transaction reverted".into()));
    }
    let logs = receipt.inner.logs();
    if let Some(token) = unpriceable_outflow(logs, m.safe, position_tokens, issuers) {
        return Err(Unvalued::Cannot(format!(
            "{token} left the Safe without an amount that can be priced"
        )));
    }
    let (tokens, _) = safe_transfer_tokens(logs, m.safe, issuers);
    let flows = safe_token_flows(logs, m.safe, &tokens);
    // Only what the formula uses is priced (inflows only on a reduction, or a
    // debt's rise), at the transaction's own block.
    let counted = count_flows(
        &flows,
        position_tokens,
        match valuing {
            Valuing::Exact { prev, new, is_debt } => manage_uses_inflow(prev, new, is_debt),
            Valuing::Conservative(moves) => conservative_uses_inflow(moves),
            Valuing::EitherSign(m) => [false, true]
                .into_iter()
                .any(|is_debt| conservative_uses_inflow(&[PositionMove { is_debt, ..m }])),
        },
        |token, amount| {
            price_at_block(
                provider,
                m.module,
                st.acct_ccy,
                token,
                amount,
                block,
                &late,
                st.no_history,
            )
        },
    )
    .await
    .map_err(|(token, why)| Unvalued::from_price(token, why))?;
    for token in &counted.left_out {
        tracing::info!(ref_id = %tx, ?token, "a position token the call declares is left out of the flows: it is part of the position's value");
    }
    let inc_bps: U256 = module
        .maxPositionIncreaseLossBps()
        .call()
        .await
        .map_err(|e| Unvalued::Unanswered(format!("maxPositionIncreaseLossBps: {e}")))?;
    let dec_bps: U256 = module
        .maxPositionDecreaseLossBps()
        .call()
        .await
        .map_err(|e| Unvalued::Unanswered(format!("maxPositionDecreaseLossBps: {e}")))?;
    let (loss, allowed, kind) = match valuing {
        Valuing::Exact { prev, new, is_debt } => manage_loss_for(
            prev,
            new,
            counted.outflow,
            counted.inflow,
            inc_bps,
            dec_bps,
            is_debt,
        ),
        Valuing::Conservative(moves) => {
            let (prev, new) = conservative_values(moves, counted.outflow, dec_bps);
            manage_loss(prev, new, counted.outflow, counted.inflow, inc_bps, dec_bps)
        }
        Valuing::EitherSign(m) => {
            either_sign_loss(m, counted.outflow, counted.inflow, inc_bps, dec_bps)
        }
    };
    Ok((
        Observation {
            ts_unix: now,
            ref_id: tx.to_string(),
            kind: kind.into(),
            realized_loss_raw: loss,
            max_allowed_loss_raw: allowed,
        },
        late.get(),
    ))
}

/// The accounting currency's decimals: 18 for the native coin (zero
/// address), else read once per token.
async fn ccy_decimals_compat<P: Provider<alloy::network::Ethereum>>(
    provider: &P,
    acct: Address,
) -> eyre::Result<u8> {
    if acct == Address::ZERO {
        return Ok(18);
    }
    // A token's decimals never change, so they are read once per token, not
    // every poll. The currency itself is still read every poll (a change is
    // caught and refused).
    if let Some(dec) = DECIMALS_READ
        .lock()
        .ok()
        .and_then(|m| m.get(&acct).copied())
    {
        return Ok(dec);
    }
    // An unreadable scale is an ERROR, never 18: pricing divides by this, so a
    // 6-dp currency defaulted to 18 dp understates every loss by 10^12 and the
    // monitor silently stops tripping.
    let dec = IERC20::new(acct, provider)
        .decimals()
        .call()
        .await
        .map_err(|e| {
            eyre::eyre!(
                "{}",
                orbit_mcp::redact::scrub(&format!(
                    "decimals() for accounting currency {acct}: {e}"
                ))
            )
        })?;
    if let Ok(mut m) = DECIMALS_READ.lock() {
        m.insert(acct, dec);
    }
    Ok(dec)
}

/// Accounting-currency decimals read, by token. Only answers are
/// kept; a failed read is asked again next poll.
static DECIMALS_READ: std::sync::LazyLock<std::sync::Mutex<HashMap<Address, u8>>> =
    std::sync::LazyLock::new(Default::default);

#[cfg(test)]
async fn price_compat<P: Provider<alloy::network::Ethereum>>(
    provider: &P,
    module: Address,
    acct_ccy: Address,
    token: Address,
    amount: U256,
) -> Option<U256> {
    // The same pricing as a deposit or withdrawal: a missing route, a zero
    // price or unreadable decimals are unknown (None), never a number.
    orbit_mcp::chain::position_value::price_flow(
        provider,
        module,
        Address::ZERO,
        acct_ccy,
        token,
        amount,
        None,
    )
    .await
    .map_err(|e| tracing::warn!(?token, reason = ?e, "flow token UNPRICEABLE; observation skipped"))
    .ok()
}

async fn notify(
    cfg: &WatchdogConfig,
    machine: &str,
    evidence: &bleed::TripEvidence,
    pause_tx: Option<&str>,
    hyperliquid: Option<(Address, orbit_mcp::watchdog_hyperliquid::Watch)>,
) {
    let body = serde_json::json!({
        "source": "orbit-watchdog",
        "machine": machine,
        "reason": evidence.reason,
        "trigger": evidence.trigger,
        "actions": evidence.actions,
        "pause_tx": pause_tx,
    });
    let Some((safe, watch)) = hyperliquid else {
        post_webhook(cfg, machine, body).await;
        return;
    };
    // The armed stops are read in their own task: the poll (and every other
    // Safe's pause) never waits on Hyperliquid.
    let cfg = cfg.clone();
    let machine = machine.to_owned();
    tokio::spawn(async move {
        let mut body = body;
        body["hyperliquid"] =
            hyperliquid_evidence(&watch, safe, &orbit_mcp::reads::hypercore::info_url()).await;
        post_webhook(&cfg, &machine, body).await;
    });
}

/// The owner's webhook lines one Hyperliquid check produced: (event, words).
type HlAlerts = Vec<(&'static str, String)>;

/// One HyperEVM Safe's Hyperliquid check (DIA-4131): fills and funding at
/// most once a minute, positions and the precompile cross-check at most every
/// five minutes. Works on `w` and returns the webhook lines; the caller bounds
/// it in time and sends them. Never pauses on its own.
async fn watch_hyperliquid<P: Provider>(
    safe: Address,
    provider: &P,
    endpoint: &str,
    w: &mut orbit_mcp::watchdog_hyperliquid::Watch,
    acct_ccy: Address,
    window_s: i64,
    now_ms: u64,
) -> HlAlerts {
    use orbit_mcp::watchdog_hyperliquid as hl;
    let now = i64::try_from(now_ms / 1000).unwrap_or(i64::MAX);
    let mut alerts = HlAlerts::new();
    if hl::due(w.last_try_unix, now, hl::READ_EVERY_S) {
        let found = hl::read_losses(w, safe, endpoint, now_ms).await;
        hl::retain_window(w, now, window_s);
        if !found.new_losses.is_empty() {
            alerts.push((
                "hyperliquid_loss",
                hl::loss_alert(&found.new_losses, w, acct_ccy, now, window_s),
            ));
        }
        if found.became_unreadable {
            alerts.push(("hyperliquid_unreadable", hl::CANT_CHECK.into()));
        }
    }
    if hl::due(w.account_try_unix, now, hl::ACCOUNT_EVERY_S) {
        let holds = hl::precompile_holds(provider, safe).await;
        if hl::read_account(w, safe, endpoint, now, holds).await {
            alerts.push(("hyperliquid_sources_disagree", hl::SOURCES_DISAGREE.into()));
        }
    }
    alerts
}

/// Every HyperEVM Safe's Hyperliquid check, after every Safe's poll so no
/// on-chain detection or pause ever waits on it. The Safes are checked side by
/// side, all under one `deadline`; a Safe whose check runs out of time keeps
/// what it had and says it can't check (never a loss, never clean). Returns
/// the time it took, which the loop takes out of its sleep, so a cycle is no
/// longer than `poll_interval_s` because of it.
async fn hyperliquid_phase(
    cfg: &WatchdogConfig,
    state_dir: &std::path::Path,
    guardian_addr: Address,
    states: &mut BTreeMap<String, MachineState>,
    endpoint: &str,
    deadline: std::time::Duration,
) -> std::time::Duration {
    use orbit_mcp::watchdog_hyperliquid as hl;
    let started = std::time::Instant::now();
    let now_ms = u64::try_from(chrono::Utc::now().timestamp_millis()).unwrap_or(0);
    let now = i64::try_from(now_ms / 1000).unwrap_or(i64::MAX);
    let jobs: Vec<_> = cfg
        .machines
        .iter()
        .filter(|(_, m)| orbit_mcp::chain::chain_id_for(&m.chain) == Some(hl::CHAIN_ID))
        .filter_map(|(name, m)| {
            let st = states.get(name)?;
            let window_s = cfg.circuit_breaker.window_s(st.cooldown_s) as i64;
            let (watch, acct_ccy) = (st.hl.clone(), st.acct_ccy);
            Some(async move {
                let reads_due = hl::due(watch.last_try_unix, now, hl::READ_EVERY_S);
                let account_due = hl::due(watch.account_try_unix, now, hl::ACCOUNT_EVERY_S);
                let mut work = watch.clone();
                let checked = tokio::time::timeout(deadline, async {
                    let provider = cfg
                        .rpc_urls
                        .get(&m.chain)
                        .and_then(|e| {
                            orbit_mcp::chain::provider_from_endpoints(&e.list(), "rpc_urls").ok()
                        })
                        .ok_or(())?;
                    Ok::<_, ()>(
                        watch_hyperliquid(
                            m.safe, &provider, endpoint, &mut work, acct_ccy, window_s, now_ms,
                        )
                        .await,
                    )
                })
                .await;
                let (watch, alerts) = match checked {
                    Ok(Ok(alerts)) => (work, alerts),
                    // Out of time, or no connection configured for the
                    // cross-check: "can't check", what it had before kept.
                    Ok(Err(())) | Err(_) => {
                        let mut kept = watch;
                        let newly = hl::timed_out(&mut kept, now, reads_due, account_due);
                        let alerts = if newly {
                            vec![("hyperliquid_unreadable", hl::CANT_CHECK.to_owned())]
                        } else {
                            Vec::new()
                        };
                        (kept, alerts)
                    }
                };
                (name.clone(), m.clone(), watch, alerts)
            })
        })
        .collect();
    for (name, m, watch, alerts) in futures::future::join_all(jobs).await {
        for (event, words) in &alerts {
            tracing::warn!(machine = %name, "{words}");
            // Returns at once: `post_webhook` sends in its own spawned task, so a
            // slow webhook never lengthens this phase or the cycle.
            alert(cfg, &name, event, words).await;
        }
        let Some(st) = states.get_mut(&name) else {
            continue;
        };
        if st.hl == watch {
            continue;
        }
        st.hl = watch;
        let scope = orbit_mcp::watchdog_runtime::Scope {
            chain_id: hl::CHAIN_ID,
            safe: m.safe,
            module: m.module,
            guardian: guardian_addr,
        };
        if let Err(error) = save_checkpoint(state_dir, &scope, st) {
            tracing::warn!(machine = %name, %error, "Hyperliquid check not saved; the next one reads again");
        }
    }
    started.elapsed()
}

/// A trip's Hyperliquid evidence: the open positions last read and the
/// stops and take-profits armed on their dexes, read now.
async fn hyperliquid_evidence(
    w: &orbit_mcp::watchdog_hyperliquid::Watch,
    safe: Address,
    endpoint: &str,
) -> serde_json::Value {
    let stops = orbit_mcp::watchdog_hyperliquid::armed_stops(safe, endpoint, &w.positions).await;
    serde_json::json!({
        "positions": w.positions,
        "positions_read_unix": w.account_read_unix,
        "armed_stops": stops,
        "note": stops.is_none().then_some(orbit_mcp::watchdog_hyperliquid::CANT_CHECK),
    })
}

/// A plain alert for the owner's webhook (not a trip).
async fn alert(cfg: &WatchdogConfig, machine: &str, event: &str, message: &str) {
    let body = serde_json::json!({
        "source": "orbit-watchdog",
        "machine": machine,
        "event": event,
        "message": orbit_mcp::redact::url(message),
    });
    post_webhook(cfg, machine, body).await;
}

async fn post_webhook(cfg: &WatchdogConfig, machine: &str, body: serde_json::Value) {
    let Some(url) = &cfg.webhook_url else { return };
    // Bounded and spawned off the poll path: a hanging webhook host must never
    // wedge the watchdog at the moment it trips. Notifying is best-effort,
    // watching is not.
    let machine = machine.to_string();
    let url = url.to_string();
    tokio::spawn(async move {
        let client = match reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .build()
        {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!(machine, error = %e, "webhook client build failed");
                return;
            }
        };
        match client.post(&url).json(&body).send().await {
            Ok(r) => tracing::info!(machine, status = %r.status(), "webhook notified"),
            // Never log the URL itself: trip webhooks routinely carry a token.
            Err(e) => {
                tracing::warn!(machine, error = %orbit_mcp::redact::url(&e.to_string()), "webhook failed")
            }
        }
    });
}

#[cfg(test)]
mod rate_limited_kind_tests {
    use super::*;
    use orbit_mcp::watchdog_runtime::ProblemKind as K;

    fn quicknode() -> alloy::transports::TransportError {
        alloy::transports::RpcError::ErrorResp(alloy::rpc::json_rpc::ErrorPayload {
            code: -32007,
            message: "25/second request limit reached".into(),
            data: None,
        })
    }

    /// A "slow down" on ANY read of a poll (the chain id, isGuardian, a
    /// contract call wrapped with context), not only the log scan, is typed
    /// `RateLimited`, whatever its words say. Other failures keep their kind.
    #[test]
    fn a_rate_limit_anywhere_in_a_poll_is_typed_rate_limited() {
        let http = || {
            alloy::transports::TransportErrorKind::http_error(
                429,
                r#"{"error":{"code":-32007,"message":"25/second request limit reached"}}"#.into(),
            )
        };
        let plain: eyre::Report = http().into();
        assert_eq!(kind_of(&plain), K::RateLimited, "{plain}");
        assert!(!plain.to_string().contains("slow down"));
        let rpc: eyre::Report = quicknode().into();
        assert_eq!(kind_of(&rpc), K::RateLimited);
        let call: eyre::Report = alloy::contract::Error::TransportError(http()).into();
        assert_eq!(kind_of(&call), K::RateLimited);
        let wrapped = eyre::Report::from(alloy::contract::Error::TransportError(quicknode()))
            .wrap_err("isGuardian");
        assert_eq!(kind_of(&wrapped), K::RateLimited);
        let slowed: eyre::Report = HeadLag {
            requested: 2,
            cursor: 1,
            message: SLOWED_DOWN.into(),
            slowed: true,
        }
        .into();
        assert_eq!(kind_of(&slowed), K::RateLimited);
        // Not a rate limit: kept as it was.
        let lag: eyre::Report = HeadLag {
            requested: 2,
            cursor: 1,
            message: "behind".into(),
            slowed: false,
        }
        .into();
        assert_eq!(kind_of(&lag), K::NodeLag);
        let server: eyre::Report =
            alloy::transports::TransportErrorKind::http_error(500, "boom".into()).into();
        assert_eq!(kind_of(&server), K::Other);
        let reverted: eyre::Report = alloy::transports::RpcError::<
            alloy::transports::TransportErrorKind,
        >::ErrorResp(alloy::rpc::json_rpc::ErrorPayload {
            code: 3,
            message: "execution reverted: slow down".into(),
            data: None,
        })
        .into();
        assert_eq!(kind_of(&reverted), K::Other, "words never decide");
        let words = eyre::eyre!("the RPC asked the watchdog to slow down");
        assert_eq!(kind_of(&words), K::Other, "words never decide");
    }
}

#[cfg(test)]
mod checkpoint_tests {
    use super::*;
    pub(super) fn fixture() -> (orbit_mcp::watchdog_runtime::Scope, MachineState) {
        let scope = orbit_mcp::watchdog_runtime::Scope {
            chain_id: 1,
            safe: Address::repeat_byte(1),
            module: Address::repeat_byte(2),
            guardian: Address::repeat_byte(3),
        };
        let state = MachineState {
            cursor_block: 123,
            cooldown_s: 60,
            acct_ccy: Address::repeat_byte(4),
            max_window_loss_raw: Some(U256::from(20)),
            paused_notified: false,
            pending_trip: None,
            pause_attempt: None,
            pending_measures: Vec::new(),
            scan_not_before_ms: None,
            scan_span: None,
            priced_late: Vec::new(),
            no_history: false,
            rpc_endpoints: Vec::new(),
            module_caps: None,
            unbounded_caps: None,
            position_debt: HashMap::new(),
            unserved: None,
            skipped: None,
            earlier_skipped: Vec::new(),
            read_to_head_unix: None,
            hl: Default::default(),
            position_values: HashMap::from([("position".into(), U256::from(321))]),
            observations: vec![Observation {
                ts_unix: 100,
                ref_id: "test-event".into(),
                kind: "swap".into(),
                realized_loss_raw: U256::from(30),
                max_allowed_loss_raw: U256::from(40),
            }],
        };
        (scope, state)
    }
    /// A checkpoint saved before the Hyperliquid watch loads with an empty one.
    #[test]
    fn a_checkpoint_without_the_hyperliquid_watch_still_loads() {
        let (_, state) = fixture();
        let mut v = serde_json::to_value(&state).unwrap();
        v.as_object_mut().unwrap().remove("hl");
        let back: MachineState = serde_json::from_value(v).unwrap();
        assert_eq!(back.hl, orbit_mcp::watchdog_hyperliquid::Watch::default());
    }
    pub(super) fn hl_losses(
        amounts_e8: &[u64],
        ts: i64,
    ) -> Vec<orbit_mcp::watchdog_hyperliquid::Loss> {
        amounts_e8
            .iter()
            .enumerate()
            .map(|(i, a)| orbit_mcp::watchdog_hyperliquid::Loss {
                ts_unix: ts + i as i64,
                ref_id: format!("hl:tid:{i}"),
                kind: "hl_fill".into(),
                coin: "ETH".into(),
                amount_e8: U256::from(*a),
                in_usdc: true,
            })
            .collect()
    }
    /// Realized Hyperliquid losses on a USDC Safe add up toward the owner's
    /// window loss limit with the on-chain ones (owner decision, 11 Dec): never
    /// a strike, and a trip is cumulative.
    #[test]
    fn realized_hyperliquid_losses_count_toward_the_window_loss_limit() {
        let (_, mut state) = fixture();
        state.observations.clear();
        state.acct_ccy = orbit_mcp::watchdog_hyperliquid::HYPEREVM_USDC;
        // A 10 USDC limit (6 decimals); losses of 4 + 4 USDC stay under it.
        state.max_window_loss_raw = Some(U256::from(10_000_000u64));
        state.hl.losses = hl_losses(&[400_000_000, 400_000_000], 100);
        let rules = bleed::CircuitBreaker::default();
        assert!(matches!(detection(&state, 110, &rules), BleedState::Ok));
        // A third 4 USDC loss reaches it.
        state.hl.losses = hl_losses(&[400_000_000, 400_000_000, 400_000_000], 100);
        match detection(&state, 110, &rules) {
            BleedState::Tripped { evidence } => {
                assert_eq!(evidence.trigger, "cumulative");
                assert_eq!(evidence.actions.len(), 3);
            }
            other => panic!("{other:?}"),
        }
        // Another accounting currency: shown, never counted.
        state.acct_ccy = Address::repeat_byte(4);
        assert!(matches!(detection(&state, 110, &rules), BleedState::Ok));
    }
    /// An unrealized drawdown alone never trips, however large.
    #[test]
    fn an_unrealized_drawdown_alone_never_trips() {
        let (_, mut state) = fixture();
        state.observations.clear();
        state.acct_ccy = orbit_mcp::watchdog_hyperliquid::HYPEREVM_USDC;
        state.max_window_loss_raw = Some(U256::from(1));
        state.hl.unrealized_loss_e8 = U256::from(1_000_000_000_000u64);
        state.hl.positions = vec![orbit_mcp::watchdog_hyperliquid::Position {
            dex: String::new(),
            coin: "ETH".into(),
            size: "10".into(),
            unrealized_pnl: "-10000".into(),
        }];
        let state = detection(&state, 110, &bleed::CircuitBreaker::default());
        assert!(matches!(state, BleedState::Ok), "{state:?}");
    }
    /// The logs backend answers -32602 "block range extends beyond current
    /// head block" for the head the block-number backend just reported. One
    /// block lower it answers, so the poll reads up to there and the cursor
    /// lands on head-1, never on a block nobody read. When it lags on the retry
    /// too, the poll is the typed transient: no error for the cycle, cursor
    /// untouched, nothing sent.
    #[tokio::test]
    async fn a_logs_backend_behind_the_head_is_clamped_once_and_otherwise_a_transient_lag() {
        use axum::{Json, Router, extract::State, routing::post};
        use serde_json::{Value, json};
        use std::sync::{Arc, Mutex};
        #[derive(Clone)]
        struct Rpc {
            head: u64,
            /// Every `eth_getLogs` whose toBlock is above this answers -32602.
            logs_head: u64,
            methods: Arc<Mutex<Vec<String>>>,
        }
        async fn rpc(State(state): State<Rpc>, Json(req): Json<Value>) -> Json<Value> {
            let method = req["method"].as_str().unwrap();
            state.methods.lock().unwrap().push(method.into());
            let result = match method {
                "eth_chainId" => json!("0x1"),
                "eth_gasPrice" => json!("0x3b9aca00"),
                "eth_getBalance" => json!("0xde0b6b3a7640000"),
                "eth_blockNumber" => json!(format!("0x{:x}", state.head)),
                "eth_getLogs" => {
                    let to = req["params"][0]["toBlock"].as_str().unwrap();
                    let to = u64::from_str_radix(to.trim_start_matches("0x"), 16).unwrap();
                    if to > state.logs_head {
                        return Json(
                            json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":-32602,"message":"block range extends beyond current head block"}}),
                        );
                    }
                    json!([])
                }
                "eth_call" if crate::mock_multicall::is_batch(&req["params"][0]) => {
                    // No Multicall3 on this mock's chain: one by one.
                    json!("0x")
                }
                "eth_call" => {
                    let input = req["params"][0]["input"]
                        .as_str()
                        .or_else(|| req["params"][0]["data"].as_str())
                        .unwrap();
                    let input: alloy::primitives::Bytes = input.parse().unwrap();
                    let is = |sig: &str| input[..4] == alloy::primitives::keccak256(sig)[..4];
                    let n = if is("isModuleEnabled(address)") || is("isGuardian(address)") {
                        1
                    } else if is("accountingCurrency()") || is("paused()") {
                        0
                    } else if is("instrCooldownDuration()") {
                        60
                    } else {
                        panic!("Unexpected call {input}")
                    };
                    json!(format!("0x{n:064x}"))
                }
                _ => panic!("Unexpected RPC method {method}"),
            };
            Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result}))
        }
        for (logs_head, clamped_ok) in [(129u64, true), (120u64, false)] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = crate::mock_rpc_url(&listener);
            let methods = Arc::new(Mutex::new(Vec::new()));
            let app = Router::new().route("/{mock}", post(rpc)).with_state(Rpc {
                head: 130,
                logs_head,
                methods: methods.clone(),
            });
            let server = tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });
            let dir = tempfile::tempdir().unwrap();
            let (scope, mut original) = fixture();
            original.acct_ccy = Address::ZERO;
            original.observations.clear();
            original.position_values.clear();
            save_checkpoint(dir.path(), &scope, &original).unwrap();
            let machine = MachineEntry {
                chain: "mainnet".into(),
                safe: scope.safe,
                module: scope.module,
            };
            let cfg = WatchdogConfig {
                rpc_urls: BTreeMap::from([(
                    "mainnet".into(),
                    serde_json::from_value(json!(endpoint)).unwrap(),
                )]),
                state_dir: Some(dir.path().to_owned()),
                machines: BTreeMap::from([("test".into(), machine.clone())]),
                guardian: orbit_mcp::settings::SignerConfig::Unsigned,
                circuit_breaker: Default::default(),
                max_window_loss: None,
                max_cycles: None,
                poll_interval_s: 1,
                webhook_url: None,
                supervisor: None,
            };
            let wallet = EthereumWallet::from(alloy::signers::local::PrivateKeySigner::random());
            let mut states = BTreeMap::new();
            let outcome = poll_machine(
                &cfg,
                dir.path(),
                "test",
                &machine,
                &wallet,
                scope.guardian,
                &mut states,
            )
            .await;
            let log_calls = methods
                .lock()
                .unwrap()
                .iter()
                .filter(|m| *m == "eth_getLogs")
                .count();
            assert_eq!(log_calls, 2, "one ask at the head, one clamped retry");
            let saved = load_checkpoint(dir.path(), &scope).unwrap().unwrap();
            if clamped_ok {
                outcome.expect("a one-block lag is read up to the clamped block");
                assert_eq!(
                    saved.cursor_block, 129,
                    "cursor lands on the block actually read"
                );
            } else {
                let error = outcome.expect_err("a persistent lag is reported as a lag");
                assert!(
                    error.downcast_ref::<HeadLag>().is_some(),
                    "typed as HeadLag, not a failed cycle: {error}"
                );
                assert!(error.to_string().contains("beyond current head"), "{error}");
                assert_eq!(
                    saved.cursor_block, original.cursor_block,
                    "cursor untouched"
                );
            }
            assert!(
                !methods
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|m| m.contains("send") || m == "eth_getTransactionCount")
            );
            server.abort();
        }
    }

    /// A provider that rejects ranges over 1000 blocks (with either error code)
    /// is learned by halving, never read as head lag; the cursor reaches the
    /// head, also while the guardian is underfunded (scope stays unhealthy).
    #[tokio::test]
    async fn a_range_limited_provider_is_scanned_in_chunks_and_the_cursor_reaches_the_head() {
        use axum::{Json, Router, extract::State, routing::post};
        use serde_json::{Value, json};
        use std::sync::{Arc, Mutex};
        #[derive(Clone)]
        struct Rpc {
            code: i64,
            funded: bool,
            asks: Arc<Mutex<Vec<(u64, u64)>>>,
        }
        async fn rpc(State(state): State<Rpc>, Json(req): Json<Value>) -> Json<Value> {
            let method = req["method"].as_str().unwrap();
            let hex = |v: &Value| {
                u64::from_str_radix(v.as_str().unwrap().trim_start_matches("0x"), 16).unwrap()
            };
            let result = match method {
                "eth_chainId" => json!("0x1"),
                "eth_gasPrice" => json!("0x3b9aca00"),
                "eth_getBalance" => json!(if state.funded {
                    "0xde0b6b3a7640000"
                } else {
                    "0x0"
                }),
                "eth_blockNumber" => json!("0x1f40"), // 8000
                "eth_getLogs" => {
                    let f = &req["params"][0];
                    let (from, to) = (hex(&f["fromBlock"]), hex(&f["toBlock"]));
                    state.asks.lock().unwrap().push((from, to));
                    if to - from + 1 > 1000 {
                        return Json(
                            json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":state.code,"message":"query exceeds max block range 1000"}}),
                        );
                    }
                    json!([])
                }
                "eth_call" if crate::mock_multicall::is_batch(&req["params"][0]) => {
                    // No Multicall3 on this mock's chain: one by one.
                    json!("0x")
                }
                "eth_call" => {
                    let input = req["params"][0]["input"]
                        .as_str()
                        .or_else(|| req["params"][0]["data"].as_str())
                        .unwrap();
                    let input: alloy::primitives::Bytes = input.parse().unwrap();
                    let is = |sig: &str| input[..4] == alloy::primitives::keccak256(sig)[..4];
                    let n = if is("isModuleEnabled(address)") || is("isGuardian(address)") {
                        1
                    } else if is("accountingCurrency()") || is("paused()") {
                        0
                    } else if is("instrCooldownDuration()") {
                        60
                    } else {
                        panic!("Unexpected call {input}")
                    };
                    json!(format!("0x{n:064x}"))
                }
                _ => panic!("Unexpected RPC method {method}"),
            };
            Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result}))
        }
        for (code, funded) in [(-32602i64, true), (-32000, true), (-32602, false)] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = crate::mock_rpc_url(&listener);
            let asks = Arc::new(Mutex::new(Vec::new()));
            let app = Router::new().route("/{mock}", post(rpc)).with_state(Rpc {
                code,
                funded,
                asks: asks.clone(),
            });
            let server = tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });
            let dir = tempfile::tempdir().unwrap();
            let (scope, mut original) = fixture();
            original.acct_ccy = Address::ZERO;
            original.observations.clear();
            original.position_values.clear();
            original.cursor_block = 3000; // 5000 behind the head
            save_checkpoint(dir.path(), &scope, &original).unwrap();
            let machine = MachineEntry {
                chain: "mainnet".into(),
                safe: scope.safe,
                module: scope.module,
            };
            let cfg = WatchdogConfig {
                rpc_urls: BTreeMap::from([(
                    "mainnet".into(),
                    serde_json::from_value(json!(endpoint)).unwrap(),
                )]),
                state_dir: Some(dir.path().to_owned()),
                machines: BTreeMap::from([("test".into(), machine.clone())]),
                guardian: orbit_mcp::settings::SignerConfig::Unsigned,
                circuit_breaker: Default::default(),
                max_window_loss: None,
                max_cycles: None,
                poll_interval_s: 1,
                webhook_url: None,
                supervisor: None,
            };
            let wallet = EthereumWallet::from(alloy::signers::local::PrivateKeySigner::random());
            let mut states = BTreeMap::new();
            let outcome = poll_machine(
                &cfg,
                dir.path(),
                "test",
                &machine,
                &wallet,
                scope.guardian,
                &mut states,
            )
            .await;
            let saved = load_checkpoint(dir.path(), &scope).unwrap().unwrap();
            assert_eq!(saved.cursor_block, 8000, "cursor reaches the head");
            assert_eq!(states["test"].cursor_block, 8000);
            // Contiguous, no gap and no overlap.
            let asks = asks.lock().unwrap().clone();
            let mut next = 3001;
            for (from, to) in asks.iter().filter(|(f, t)| t - f < 1000) {
                assert_eq!(*from, next);
                next = to + 1;
            }
            assert_eq!(next, 8001);
            if funded {
                outcome.expect("a range limit is not an unhealthy cycle");
            } else {
                let error = outcome.expect_err("an underfunded guardian stays unhealthy");
                assert!(error.downcast_ref::<HeadLag>().is_none());
                assert!(error.to_string().contains("gas reserve"), "{error}");
            }
            server.abort();
        }
    }

    /// A long backlog is read in bounded windows, never in one ask for all of
    /// it. A provider that answers wide ranges with a bare rate limit (HTTP
    /// 429, no wait named) is narrowed until a read lands, so the cursor
    /// moves in the same poll, and the next poll starts from the learned
    /// range, not from the full span again. Each narrower ask waits a short
    /// pause after the refusal, never fired back at once.
    #[tokio::test]
    async fn a_bare_rate_limit_on_wide_reads_still_moves_the_cursor_and_is_remembered() {
        use axum::{
            Json, Router,
            extract::State,
            response::{IntoResponse, Response},
            routing::post,
        };
        use orbit_mcp::watchdog_runtime::LOG_WINDOW_MAX;
        use serde_json::{Value, json};
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::sync::{Arc, Mutex};
        #[derive(Clone)]
        struct Rpc {
            head: Arc<AtomicU64>,
            asks: Arc<Mutex<Vec<(u64, u64)>>>,
            at: Arc<Mutex<Vec<std::time::Instant>>>,
        }
        async fn rpc(State(state): State<Rpc>, Json(req): Json<Value>) -> Response {
            let method = req["method"].as_str().unwrap();
            let hex = |v: &Value| {
                u64::from_str_radix(v.as_str().unwrap().trim_start_matches("0x"), 16).unwrap()
            };
            let result = match method {
                "eth_chainId" => json!("0x1"),
                "eth_gasPrice" => json!("0x3b9aca00"),
                "eth_getBalance" => json!("0xde0b6b3a7640000"),
                "eth_blockNumber" => json!(format!("0x{:x}", state.head.load(Ordering::SeqCst))),
                "eth_getLogs" => {
                    let f = &req["params"][0];
                    let (from, to) = (hex(&f["fromBlock"]), hex(&f["toBlock"]));
                    state.asks.lock().unwrap().push((from, to));
                    state.at.lock().unwrap().push(std::time::Instant::now());
                    if to - from + 1 > 500 {
                        return (axum::http::StatusCode::TOO_MANY_REQUESTS, "slow down")
                            .into_response();
                    }
                    json!([])
                }
                "eth_call" if crate::mock_multicall::is_batch(&req["params"][0]) => json!("0x"),
                "eth_call" => {
                    let input = req["params"][0]["input"]
                        .as_str()
                        .or_else(|| req["params"][0]["data"].as_str())
                        .unwrap();
                    let input: alloy::primitives::Bytes = input.parse().unwrap();
                    let is = |sig: &str| input[..4] == alloy::primitives::keccak256(sig)[..4];
                    let n = if is("isModuleEnabled(address)") || is("isGuardian(address)") {
                        1
                    } else if is("accountingCurrency()") || is("paused()") {
                        0
                    } else if is("instrCooldownDuration()") {
                        60
                    } else {
                        panic!("Unexpected call {input}")
                    };
                    json!(format!("0x{n:064x}"))
                }
                _ => panic!("Unexpected RPC method {method}"),
            };
            Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result})).into_response()
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = crate::mock_rpc_url(&listener);
        let head = Arc::new(AtomicU64::new(23_000));
        let asks = Arc::new(Mutex::new(Vec::new()));
        let at = Arc::new(Mutex::new(Vec::new()));
        let app = Router::new().route("/{mock}", post(rpc)).with_state(Rpc {
            head: head.clone(),
            asks: asks.clone(),
            at: at.clone(),
        });
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let dir = tempfile::tempdir().unwrap();
        let (scope, mut original) = fixture();
        original.acct_ccy = Address::ZERO;
        original.observations.clear();
        original.position_values.clear();
        original.cursor_block = 3000; // 20,000 behind the head
        save_checkpoint(dir.path(), &scope, &original).unwrap();
        let machine = MachineEntry {
            chain: "mainnet".into(),
            safe: scope.safe,
            module: scope.module,
        };
        let cfg = WatchdogConfig {
            rpc_urls: BTreeMap::from([(
                "mainnet".into(),
                serde_json::from_value(json!(endpoint)).unwrap(),
            )]),
            state_dir: Some(dir.path().to_owned()),
            machines: BTreeMap::from([("test".into(), machine.clone())]),
            guardian: orbit_mcp::settings::SignerConfig::Unsigned,
            circuit_breaker: Default::default(),
            max_window_loss: None,
            max_cycles: None,
            poll_interval_s: 1,
            webhook_url: None,
            supervisor: None,
        };
        let wallet = EthereumWallet::from(alloy::signers::local::PrivateKeySigner::random());
        let mut states = BTreeMap::new();
        // Contiguous reads that landed (no gap, no overlap) end at `head`.
        let check = |asks: &[(u64, u64)], start: u64, head: u64| {
            assert!(
                asks.iter().all(|(f, t)| t - f < LOG_WINDOW_MAX),
                "no ask is wider than the window cap: {asks:?}"
            );
            let mut next = start + 1;
            for (from, to) in asks.iter().filter(|(f, t)| t - f < 500) {
                assert_eq!(*from, next, "{asks:?}");
                next = to + 1;
            }
            assert_eq!(next, head + 1, "{asks:?}");
        };

        poll_machine(
            &cfg,
            dir.path(),
            "test",
            &machine,
            &wallet,
            scope.guardian,
            &mut states,
        )
        .await
        .expect("a rate limit is not an unhealthy cycle");
        let saved = load_checkpoint(dir.path(), &scope).unwrap().unwrap();
        assert_eq!(
            saved.cursor_block, 23_000,
            "the cursor reaches the head in one poll"
        );
        let first: Vec<_> = std::mem::take(&mut *asks.lock().unwrap());
        assert_eq!(
            first[0],
            (3001, 3000 + LOG_WINDOW_MAX),
            "the first ask is one window"
        );
        check(&first, 3000, 23_000);
        let times: Vec<_> = std::mem::take(&mut *at.lock().unwrap());
        let refused: Vec<_> = first
            .iter()
            .zip(times.windows(2))
            .filter(|((f, t), _)| t - f >= 500)
            .map(|(_, w)| w[1] - w[0])
            .collect();
        assert!(!refused.is_empty(), "{first:?}");
        assert!(
            refused.iter().all(|gap| *gap >= RATE_LIMIT_RETRY_DELAY),
            "a narrower ask after a bare rate limit waits first: {refused:?}"
        );

        // The next poll starts one step wider than what was answered, not at
        // the full span, and again reaches the head.
        head.store(26_000, Ordering::SeqCst);
        poll_machine(
            &cfg,
            dir.path(),
            "test",
            &machine,
            &wallet,
            scope.guardian,
            &mut states,
        )
        .await
        .expect("a rate limit is not an unhealthy cycle");
        let saved = load_checkpoint(dir.path(), &scope).unwrap().unwrap();
        assert_eq!(saved.cursor_block, 26_000);
        let second: Vec<_> = std::mem::take(&mut *asks.lock().unwrap());
        assert_eq!(second[0], (23_001, 24_000), "starts from the learned range");
        check(&second, 23_000, 26_000);
        server.abort();
    }

    #[test]
    fn the_scan_window_is_bounded_and_grows_one_step_per_poll() {
        use orbit_mcp::watchdog_runtime::{LOG_CHUNK_FLOOR, LOG_WINDOW_MAX, scan_window};
        assert_eq!(scan_window(None, 4_000_000), LOG_WINDOW_MAX);
        assert_eq!(scan_window(None, 7), 7);
        assert_eq!(scan_window(Some(500), 4_000_000), 1000);
        assert_eq!(scan_window(Some(LOG_WINDOW_MAX), 4_000_000), LOG_WINDOW_MAX);
        assert_eq!(scan_window(Some(1), 4_000_000), LOG_CHUNK_FLOOR);
        assert_eq!(scan_window(Some(500), 0), 0);
    }

    /// A provider that rate-limits a log read and says how long to wait is
    /// waited for, and the same range is asked again: never halved (it is not
    /// a range limit). A wait longer than the poll interval is not taken inside
    /// the poll: the scan stops, keeps what it read, and the next poll
    /// continues, as a failed read did.
    #[tokio::test]
    async fn a_rate_limited_log_read_waits_for_the_providers_own_hint() {
        use axum::{Json, Router, extract::State, routing::post};
        use serde_json::{Value, json};
        use std::sync::{Arc, Mutex};
        #[derive(Clone)]
        struct Rpc {
            limited: Arc<Mutex<u32>>,
            error: Value,
            asks: Arc<Mutex<Vec<(u64, u64)>>>,
        }
        async fn rpc(State(state): State<Rpc>, Json(req): Json<Value>) -> Json<Value> {
            let method = req["method"].as_str().unwrap();
            let hex = |v: &Value| {
                u64::from_str_radix(v.as_str().unwrap().trim_start_matches("0x"), 16).unwrap()
            };
            let result = match method {
                "eth_chainId" => json!("0x1"),
                "eth_gasPrice" => json!("0x3b9aca00"),
                "eth_getBalance" => json!("0xde0b6b3a7640000"),
                "eth_blockNumber" => json!("0x1f40"), // 8000
                "eth_getLogs" => {
                    let f = &req["params"][0];
                    state
                        .asks
                        .lock()
                        .unwrap()
                        .push((hex(&f["fromBlock"]), hex(&f["toBlock"])));
                    let mut left = state.limited.lock().unwrap();
                    if *left > 0 {
                        *left -= 1;
                        return Json(json!({"jsonrpc":"2.0","id":req["id"],"error":state.error}));
                    }
                    json!([])
                }
                "eth_call" if crate::mock_multicall::is_batch(&req["params"][0]) => {
                    // No Multicall3 on this mock's chain: one by one.
                    json!("0x")
                }
                "eth_call" => {
                    let input = req["params"][0]["input"]
                        .as_str()
                        .or_else(|| req["params"][0]["data"].as_str())
                        .unwrap();
                    let input: alloy::primitives::Bytes = input.parse().unwrap();
                    let is = |sig: &str| input[..4] == alloy::primitives::keccak256(sig)[..4];
                    let n = if is("isModuleEnabled(address)") || is("isGuardian(address)") {
                        1
                    } else if is("accountingCurrency()") || is("paused()") {
                        0
                    } else if is("instrCooldownDuration()") {
                        60
                    } else {
                        panic!("Unexpected call {input}")
                    };
                    json!(format!("0x{n:064x}"))
                }
                _ => panic!("Unexpected RPC method {method}"),
            };
            Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result}))
        }
        let short = json!({"code":429,"message":"rate limited, try again in 5ms"});
        let infura = json!({"code":-32005,"message":"project rate limit","data":{"rate":{"backoff_seconds":0}}});
        let long = json!({"code":429,"message":"rate limited, try again in 30s"});
        for (error, retried) in [(short, true), (infura, true), (long, false)] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = crate::mock_rpc_url(&listener);
            let asks = Arc::new(Mutex::new(Vec::new()));
            let app = Router::new().route("/{mock}", post(rpc)).with_state(Rpc {
                limited: Arc::new(Mutex::new(2)),
                error: error.clone(),
                asks: asks.clone(),
            });
            let server = tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });
            let dir = tempfile::tempdir().unwrap();
            let (scope, mut original) = fixture();
            original.acct_ccy = Address::ZERO;
            original.observations.clear();
            original.position_values.clear();
            original.cursor_block = 7000; // within one read window of the head
            save_checkpoint(dir.path(), &scope, &original).unwrap();
            let machine = MachineEntry {
                chain: "mainnet".into(),
                safe: scope.safe,
                module: scope.module,
            };
            let cfg = WatchdogConfig {
                rpc_urls: BTreeMap::from([(
                    "mainnet".into(),
                    serde_json::from_value(json!(endpoint)).unwrap(),
                )]),
                state_dir: Some(dir.path().to_owned()),
                machines: BTreeMap::from([("test".into(), machine.clone())]),
                guardian: orbit_mcp::settings::SignerConfig::Unsigned,
                circuit_breaker: Default::default(),
                max_window_loss: None,
                max_cycles: None,
                poll_interval_s: 1,
                webhook_url: None,
                supervisor: None,
            };
            let wallet = EthereumWallet::from(alloy::signers::local::PrivateKeySigner::random());
            let mut states = BTreeMap::new();
            // The process's first HTTP client pays a one-time TLS setup
            // (about 1.4 s alone, over 6 s under a loaded full-suite run).
            // It is paid here, before the clock starts, so the bound below
            // measures only the poll (about 10 ms) and whether it slept.
            let _ = orbit_mcp::chain::provider_from_endpoints(
                std::slice::from_ref(&endpoint),
                "warm-up",
            )
            .unwrap();
            let started = std::time::Instant::now();
            macro_rules! poll {
                () => {
                    poll_machine(
                        &cfg,
                        dir.path(),
                        "test",
                        &machine,
                        &wallet,
                        scope.guardian,
                        &mut states,
                    )
                    .await
                };
            }
            // First poll: the rate limit stops the scan at once (no sleep).
            let first = poll!();
            assert!(
                started.elapsed() < std::time::Duration::from_secs(2),
                "{error}"
            );
            let e = first.expect_err("stopped short of the head");
            assert!(e.to_string().contains("asked"), "{e}");
            assert_eq!(asks.lock().unwrap().clone(), vec![(7001, 8000)]);
            if retried {
                // After the time asked for, the same range is asked again,
                // never halved, until it is answered.
                for _ in 0..2 {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                    let _ = poll!();
                }
                let saved = load_checkpoint(dir.path(), &scope).unwrap().unwrap();
                assert_eq!(saved.cursor_block, 8000, "{error}");
                assert_eq!(
                    asks.lock().unwrap().clone(),
                    vec![(7001, 8000); 3],
                    "same range, never halved: {error}"
                );
            } else {
                // Before the time asked for: no log read at all.
                let _ = poll!();
                let saved = load_checkpoint(dir.path(), &scope).unwrap().unwrap();
                assert_eq!(saved.cursor_block, 7000);
                assert_eq!(asks.lock().unwrap().clone(), vec![(7001, 8000)]);
            }
            server.abort();
        }
    }

    /// A scan that stops short of the head (per-poll call budget, or the logs
    /// backend lagging after partial progress) keeps what it read but is an
    /// error for the cycle, so the scope is never vouched for with unscanned
    /// blocks; the next poll that reaches the head is healthy again.
    #[tokio::test]
    async fn a_scan_that_stops_short_of_the_head_is_not_healthy_until_it_arrives() {
        use axum::{Json, Router, extract::State, routing::post};
        use serde_json::{Value, json};
        #[derive(Clone)]
        struct Rpc {
            head: u64,
            limit: u64,
            logs_head: std::sync::Arc<std::sync::atomic::AtomicU64>,
        }
        async fn rpc(State(state): State<Rpc>, Json(req): Json<Value>) -> Json<Value> {
            let method = req["method"].as_str().unwrap();
            let hex = |v: &Value| {
                u64::from_str_radix(v.as_str().unwrap().trim_start_matches("0x"), 16).unwrap()
            };
            let result = match method {
                "eth_chainId" => json!("0x1"),
                "eth_gasPrice" => json!("0x3b9aca00"),
                "eth_getBalance" => json!("0xde0b6b3a7640000"),
                "eth_blockNumber" => json!(format!("0x{:x}", state.head)),
                "eth_getLogs" => {
                    let f = &req["params"][0];
                    let (from, to) = (hex(&f["fromBlock"]), hex(&f["toBlock"]));
                    let lh = state.logs_head.load(std::sync::atomic::Ordering::SeqCst);
                    let message = if to - from + 1 > state.limit {
                        Some("query exceeds max block range")
                    } else if to > lh {
                        Some("block range extends beyond current head block")
                    } else {
                        None
                    };
                    if let Some(message) = message {
                        return Json(
                            json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":-32602,"message":message}}),
                        );
                    }
                    json!([])
                }
                "eth_call" if crate::mock_multicall::is_batch(&req["params"][0]) => {
                    // No Multicall3 on this mock's chain: one by one.
                    json!("0x")
                }
                "eth_call" => {
                    let input = req["params"][0]["input"]
                        .as_str()
                        .or_else(|| req["params"][0]["data"].as_str())
                        .unwrap();
                    let input: alloy::primitives::Bytes = input.parse().unwrap();
                    let is = |sig: &str| input[..4] == alloy::primitives::keccak256(sig)[..4];
                    let n = if is("isModuleEnabled(address)") || is("isGuardian(address)") {
                        1
                    } else if is("accountingCurrency()") || is("paused()") {
                        0
                    } else if is("instrCooldownDuration()") {
                        60
                    } else {
                        panic!("Unexpected call {input}")
                    };
                    json!(format!("0x{n:064x}"))
                }
                _ => panic!("Unexpected RPC method {method}"),
            };
            Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result}))
        }
        // (limit, logs backend head, head): the budget case and the lag case.
        for (limit, logs_head, head) in [(10u64, 100_000u64, 9000u64), (1000, 5500, 8000)] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = crate::mock_rpc_url(&listener);
            let logs_head = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(logs_head));
            let app = Router::new().route("/{mock}", post(rpc)).with_state(Rpc {
                head,
                limit,
                logs_head: logs_head.clone(),
            });
            let server = tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });
            let dir = tempfile::tempdir().unwrap();
            let (scope, mut original) = fixture();
            original.acct_ccy = Address::ZERO;
            original.observations.clear();
            original.position_values.clear();
            original.cursor_block = 3000;
            save_checkpoint(dir.path(), &scope, &original).unwrap();
            let machine = MachineEntry {
                chain: "mainnet".into(),
                safe: scope.safe,
                module: scope.module,
            };
            let cfg = WatchdogConfig {
                rpc_urls: BTreeMap::from([(
                    "mainnet".into(),
                    serde_json::from_value(json!(endpoint)).unwrap(),
                )]),
                state_dir: Some(dir.path().to_owned()),
                machines: BTreeMap::from([("test".into(), machine.clone())]),
                guardian: orbit_mcp::settings::SignerConfig::Unsigned,
                circuit_breaker: Default::default(),
                max_window_loss: None,
                max_cycles: None,
                poll_interval_s: 1,
                webhook_url: None,
                supervisor: None,
            };
            let wallet = EthereumWallet::from(alloy::signers::local::PrivateKeySigner::random());
            let mut states = BTreeMap::new();
            let first = poll_machine(
                &cfg,
                dir.path(),
                "test",
                &machine,
                &wallet,
                scope.guardian,
                &mut states,
            )
            .await
            .expect_err("short of the head is not healthy");
            assert!(first.downcast_ref::<HeadLag>().is_none(), "{first}");
            // The budget case says so; the lag-below-head case is a scan failure.
            if limit == 10 {
                assert!(first.to_string().contains("Catching up"), "{first}");
            }
            let saved = load_checkpoint(dir.path(), &scope).unwrap().unwrap();
            assert!(
                saved.cursor_block > 3000 && saved.cursor_block < head,
                "progress kept"
            );
            // The backend catches up; the next poll resumes and arrives.
            logs_head.store(head, std::sync::atomic::Ordering::SeqCst);
            let mut polls = 0;
            loop {
                polls += 1;
                if poll_machine(
                    &cfg,
                    dir.path(),
                    "test",
                    &machine,
                    &wallet,
                    scope.guardian,
                    &mut states,
                )
                .await
                .is_ok()
                {
                    break;
                }
                assert!(polls < 5, "catch-up converges");
            }
            let saved = load_checkpoint(dir.path(), &scope).unwrap().unwrap();
            assert_eq!(saved.cursor_block, head);
            server.abort();
        }
    }

    /// Shared mock for the fix-round tests.
    #[derive(Clone)]
    struct Mock {
        chain_hex: &'static str,
        funded: bool,
        head: u64,
        /// Logs calls whose toBlock is above this answer "beyond head" lag.
        logs_head: u64,
        /// Ranges wider than this answer a -32602 with `range_msg`.
        limit: u64,
        range_msg: &'static str,
        /// Logs calls whose toBlock is above this answer a plain error.
        broken_above: u64,
        /// Logs calls from below this block answer -32602 "invalid block range"
        /// (a node that keeps only recent logs).
        oldest_logs: u64,
        /// Logs calls whose fromBlock is in this range answer
        /// Hyperliquid's rate limit: -32005 "rate limited", no wait named.
        limited_from: std::sync::Arc<std::sync::Mutex<std::ops::Range<u64>>>,
        /// Logs calls overlapping this range answer -32602 "invalid
        /// block range" while older blocks are served (a gap in what the
        /// node stores, like PublicNode's).
        hole: std::ops::Range<u64>,
        /// When set (non-zero), the head, so a test can move it.
        moved_head: std::sync::Arc<std::sync::atomic::AtomicU64>,
        /// Logs calls entirely inside this range are served even below
        /// `oldest_logs` (a narrow stretch a node still keeps).
        island: std::ops::Range<u64>,
        /// Every JSON-RPC method this mock answered, counted.
        calls: std::sync::Arc<std::sync::Mutex<BTreeMap<String, usize>>>,
        /// Multicall3 has no code here (its address answers `0x`).
        no_multicall: bool,
        /// These reads revert, asked alone or inside a Multicall3 batch
        /// (`getEthBalance(address)` stands for the guardian balance).
        reverts: &'static [&'static str],
        /// These boolean reads answer false.
        falses: &'static [&'static str],
        /// Every `eth_call` answers Hyperliquid's -32005, no wait named.
        calls_limited: bool,
        /// Past-block reads are served (the block-tag probe answers).
        honours_tags: bool,
        /// `paused()` answers true.
        paused: bool,
    }
    async fn mock_rpc(
        axum::extract::State(s): axum::extract::State<Mock>,
        axum::Json(req): axum::Json<serde_json::Value>,
    ) -> axum::Json<serde_json::Value> {
        use serde_json::json;
        let method = req["method"].as_str().unwrap();
        *s.calls
            .lock()
            .unwrap()
            .entry(method.to_string())
            .or_default() += 1;
        let hex = |v: &serde_json::Value| {
            u64::from_str_radix(v.as_str().unwrap().trim_start_matches("0x"), 16).unwrap()
        };
        let err = |code: i64, m: &str| {
            axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":code,"message":m}}))
        };
        let result = match method {
            "eth_chainId" => json!(s.chain_hex),
            "eth_gasPrice" => json!("0x3b9aca00"),
            "eth_getBalance" if s.reverts.contains(&"getEthBalance(address)") => {
                return err(-32000, "balance unavailable");
            }
            "eth_getBalance" => json!(if s.funded { "0xde0b6b3a7640000" } else { "0x0" }),
            "eth_blockNumber" => json!(format!("0x{:x}", s.head_now())),
            "eth_getLogs" => {
                let f = &req["params"][0];
                let (from, to) = (hex(&f["fromBlock"]), hex(&f["toBlock"]));
                if s.limited_from.lock().unwrap().contains(&from) {
                    return err(-32005, "rate limited");
                }
                if from < s.hole.end && to >= s.hole.start {
                    return err(-32602, "invalid block range");
                }
                if from < s.oldest_logs && !(s.island.start <= from && to < s.island.end) {
                    return err(-32602, "invalid block range");
                }
                if to - from + 1 > s.limit {
                    return err(-32602, s.range_msg);
                }
                if to > s.logs_head {
                    return err(-32602, "block range extends beyond current head block");
                }
                if to > s.broken_above {
                    return err(-32000, "internal error");
                }
                json!([])
            }
            "eth_call" => {
                let input = req["params"][0]["input"]
                    .as_str()
                    .or_else(|| req["params"][0]["data"].as_str())
                    .unwrap();
                let input: alloy::primitives::Bytes = input.parse().unwrap();
                if s.calls_limited {
                    return err(-32005, "rate limited");
                }
                let to = req["params"][0]["to"].as_str().unwrap_or_default();
                if to.is_empty() && input[..] == orbit_mcp::chain::block_tags::BLOCK_NUMBER_CODE {
                    if !s.honours_tags {
                        return err(-32000, "unexpected call");
                    }
                    return axum::Json(json!({"jsonrpc":"2.0","id":req["id"],
                        "result": format!("0x{:064x}", hex(&req["params"][1]))}));
                }
                if crate::mock_multicall::is_batch(&req["params"][0]) {
                    if s.no_multicall {
                        return axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"result":"0x"}));
                    }
                    crate::mock_multicall::answer(&input, |c| s.answer(c).ok().map(U256::from))
                } else {
                    match s.answer(&input) {
                        Ok(n) => json!(format!("0x{n:064x}")),
                        Err(true) => return err(3, "execution reverted"),
                        Err(false) => return err(-32000, "unexpected call"),
                    }
                }
            }
            _ => return err(-32000, "unsupported in this mock"),
        };
        axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result}))
    }
    fn mock(head: u64) -> Mock {
        Mock {
            chain_hex: "0x1",
            funded: true,
            head,
            logs_head: u64::MAX,
            limit: u64::MAX,
            range_msg: "query exceeds max block range",
            broken_above: u64::MAX,
            oldest_logs: 0,
            limited_from: limited(0..0),
            hole: 0..0,
            moved_head: Default::default(),
            island: 0..0,
            calls: Default::default(),
            no_multicall: false,
            reverts: &[],
            falses: &[],
            calls_limited: false,
            honours_tags: false,
            paused: false,
        }
    }
    fn limited(r: std::ops::Range<u64>) -> std::sync::Arc<std::sync::Mutex<std::ops::Range<u64>>> {
        std::sync::Arc::new(std::sync::Mutex::new(r))
    }
    impl Mock {
        /// One plain read's answer as a number; `Err(true)` = it reverts,
        /// `Err(false)` = this mock does not know it.
        fn answer(&self, input: &[u8]) -> Result<u128, bool> {
            let is = |sig: &str| input[..4] == alloy::primitives::keccak256(sig)[..4];
            let sig = [
                "isModuleEnabled(address)",
                "isGuardian(address)",
                "accountingCurrency()",
                "paused()",
                "instrCooldownDuration()",
                "getEthBalance(address)",
            ]
            .into_iter()
            .find(|sig| is(sig))
            .ok_or(false)?;
            if self.reverts.contains(&sig) {
                return Err(true);
            }
            if self.falses.contains(&sig) {
                return Ok(0);
            }
            Ok(match sig {
                "isModuleEnabled(address)" | "isGuardian(address)" => 1,
                "paused()" => u128::from(self.paused),
                "accountingCurrency()" => 0,
                "instrCooldownDuration()" => 60,
                _ if self.funded => 1_000_000_000_000_000_000,
                _ => 0,
            })
        }
        fn head_now(&self) -> u64 {
            match self.moved_head.load(std::sync::atomic::Ordering::SeqCst) {
                0 => self.head,
                h => h,
            }
        }
    }
    async fn serve(m: Mock) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = crate::mock_rpc_url(&listener);
        let app = axum::Router::new()
            .route("/{mock}", axum::routing::post(mock_rpc))
            .with_state(m);
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        endpoint
    }
    fn cfg_for(
        dir: &std::path::Path,
        machines: Vec<(&str, &str, &MachineEntry, &str)>,
    ) -> WatchdogConfig {
        let mut rpc = serde_json::Map::new();
        for (_, chain, _, url) in &machines {
            rpc.insert((*chain).into(), serde_json::json!(url));
        }
        WatchdogConfig {
            rpc_urls: serde_json::from_value(serde_json::Value::Object(rpc)).unwrap(),
            state_dir: Some(dir.to_owned()),
            machines: machines
                .iter()
                .map(|(n, _, m, _)| ((*n).to_string(), (*m).clone()))
                .collect(),
            guardian: orbit_mcp::settings::SignerConfig::Unsigned,
            circuit_breaker: Default::default(),
            max_window_loss: None,
            max_cycles: None,
            poll_interval_s: 1,
            webhook_url: None,
            supervisor: None,
        }
    }
    fn seeded(
        dir: &std::path::Path,
        chain: &str,
        safe: u8,
        cursor: u64,
    ) -> (
        orbit_mcp::watchdog_runtime::Scope,
        MachineState,
        MachineEntry,
    ) {
        let (mut scope, mut st) = fixture();
        scope.chain_id = orbit_mcp::chain::chain_id_for(chain).unwrap();
        scope.safe = Address::repeat_byte(safe);
        scope.module = Address::repeat_byte(safe + 1);
        st.acct_ccy = Address::ZERO;
        st.observations.clear();
        st.position_values.clear();
        st.cursor_block = cursor;
        save_checkpoint(dir, &scope, &st).unwrap();
        let entry = MachineEntry {
            chain: chain.into(),
            safe: scope.safe,
            module: scope.module,
        };
        (scope, st, entry)
    }

    /// What one quiet watchdog cycle asks the owner's connection, counted. The
    /// chain id of an endpoint set that already answered for the right network
    /// is not asked again each poll; everything that can change between polls
    /// (module enabled, guardian, pause, cooldown, head, logs, the guardian's
    /// gas) still is.
    #[tokio::test]
    async fn a_quiet_cycle_asks_only_what_can_change() {
        let dir = tempfile::tempdir().unwrap();
        let (scope, _, machine) = seeded(dir.path(), "mainnet", 0x31, 129);
        let m = mock(130);
        let calls = m.calls.clone();
        let endpoint = serve(m).await;
        let cfg = cfg_for(dir.path(), vec![("test", "mainnet", &machine, &endpoint)]);
        let wallet = EthereumWallet::from(alloy::signers::local::PrivateKeySigner::random());
        let mut states = BTreeMap::new();
        let mut per_cycle = Vec::new();
        for _ in 0..3 {
            calls.lock().unwrap().clear();
            poll_machine(
                &cfg,
                dir.path(),
                "test",
                &machine,
                &wallet,
                scope.guardian,
                &mut states,
            )
            .await
            .unwrap();
            per_cycle.push(calls.lock().unwrap().clone());
        }
        eprintln!("watchdog calls per quiet cycle: {per_cycle:?}");
        let n = |c: &BTreeMap<String, usize>, k: &str| c.get(k).copied().unwrap_or(0);
        assert_eq!(n(&per_cycle[0], "eth_chainId"), 1, "{per_cycle:?}");
        for later in &per_cycle[1..] {
            assert_eq!(n(later, "eth_chainId"), 0, "{per_cycle:?}");
            // What can change is still read every poll: the module reads and the
            // guardian's balance go in one Multicall3 batch
            // (`a_quiet_poll_sends_its_reads_in_one_batch`).
            assert!(n(later, "eth_call") >= 1, "{per_cycle:?}");
            assert_eq!(n(later, "eth_gasPrice"), 1, "{per_cycle:?}");
        }
    }

    /// The calls of three quiet polls whose head moves one block each time, so
    /// every poll reads logs as on a live chain.
    async fn quiet_polls(m: Mock) -> Vec<BTreeMap<String, usize>> {
        let dir = tempfile::tempdir().unwrap();
        let (scope, _, machine) = seeded(dir.path(), "mainnet", 0x35, 129);
        let m = Mock {
            honours_tags: true,
            ..m
        };
        let (calls, head) = (m.calls.clone(), m.moved_head.clone());
        let endpoint = serve(m).await;
        let cfg = cfg_for(dir.path(), vec![("test", "mainnet", &machine, &endpoint)]);
        let wallet = EthereumWallet::from(alloy::signers::local::PrivateKeySigner::random());
        let mut states = BTreeMap::new();
        let mut per_poll = Vec::new();
        for h in 130..133 {
            head.store(h, std::sync::atomic::Ordering::SeqCst);
            calls.lock().unwrap().clear();
            poll_machine(
                &cfg,
                dir.path(),
                "test",
                &machine,
                &wallet,
                scope.guardian,
                &mut states,
            )
            .await
            .unwrap();
            per_poll.push(calls.lock().unwrap().clone());
        }
        per_poll
    }

    /// A quiet poll asks 4 things: the module and guardian reads and the
    /// guardian's balance in one Multicall3 batch, the head, the logs and the
    /// gas price.
    #[tokio::test]
    async fn a_quiet_poll_sends_its_reads_in_one_batch() {
        let per_poll = quiet_polls(mock(0)).await;
        eprintln!("watchdog calls per quiet poll (Multicall3): {per_poll:?}");
        for later in &per_poll[1..] {
            let want: BTreeMap<String, usize> = [
                ("eth_blockNumber", 1),
                ("eth_call", 1),
                ("eth_gasPrice", 1),
                ("eth_getLogs", 1),
            ]
            .into_iter()
            .map(|(k, n)| (k.to_string(), n))
            .collect();
            assert_eq!(later, &want, "{per_poll:?}");
        }
    }

    /// Where Multicall3 has no code, every read goes out on its own: 9 a poll,
    /// and the batch is not tried again every poll.
    #[tokio::test]
    async fn without_multicall3_a_quiet_poll_reads_one_by_one() {
        let per_poll = quiet_polls(Mock {
            no_multicall: true,
            ..mock(0)
        })
        .await;
        eprintln!("watchdog calls per quiet poll (no Multicall3): {per_poll:?}");
        for later in &per_poll[1..] {
            let want: BTreeMap<String, usize> = [
                ("eth_blockNumber", 1),
                ("eth_call", 5),
                ("eth_gasPrice", 1),
                ("eth_getBalance", 1),
                ("eth_getLogs", 1),
            ]
            .into_iter()
            .map(|(k, n)| (k.to_string(), n))
            .collect();
            assert_eq!(later, &want, "{per_poll:?}");
        }
    }

    /// One poll of a fresh scope against `m`.
    async fn one_poll(m: Mock) -> eyre::Result<()> {
        let dir = tempfile::tempdir().unwrap();
        let (scope, _, machine) = seeded(dir.path(), "mainnet", 0x37, 129);
        let endpoint = serve(m).await;
        let cfg = cfg_for(dir.path(), vec![("test", "mainnet", &machine, &endpoint)]);
        let wallet = EthereumWallet::from(alloy::signers::local::PrivateKeySigner::random());
        let mut states = BTreeMap::new();
        poll_machine(
            &cfg,
            dir.path(),
            "test",
            &machine,
            &wallet,
            scope.guardian,
            &mut states,
        )
        .await
    }

    /// Each read that fails inside the batch fails the poll with exactly the
    /// kind it has when it is asked on its own (fail closed).
    #[tokio::test]
    async fn a_failed_read_in_the_batch_keeps_its_kind() {
        use orbit_mcp::watchdog_runtime::ProblemKind as K;
        /// Reverting reads, false reads, paused, funded, the kind wanted.
        type Case = (
            &'static [&'static str],
            &'static [&'static str],
            bool,
            bool,
            K,
        );
        let cases: [Case; 10] = [
            (&["isModuleEnabled(address)"], &[], false, true, K::Other),
            (&["isGuardian(address)"], &[], false, true, K::Other),
            (&["accountingCurrency()"], &[], false, true, K::Other),
            (&["instrCooldownDuration()"], &[], false, true, K::Other),
            (&["paused()"], &[], false, true, K::Other),
            (
                &["getEthBalance(address)"],
                &[],
                false,
                true,
                K::GuardianGasUnchecked,
            ),
            (&[], &["isModuleEnabled(address)"], false, true, K::Setup),
            (&[], &["isGuardian(address)"], false, true, K::Setup),
            // Paused, and the guardian cannot pay for a pause.
            (&[], &[], true, false, K::GuardianGas),
            // Paused, and the guardian's balance did not answer.
            (
                &["getEthBalance(address)"],
                &[],
                true,
                true,
                K::GuardianGasUnchecked,
            ),
        ];
        for (reverts, falses, paused, funded, want) in cases {
            for no_multicall in [false, true] {
                let e = one_poll(Mock {
                    reverts,
                    falses,
                    paused,
                    funded,
                    no_multicall,
                    ..mock(130)
                })
                .await
                .expect_err("fails closed");
                assert_eq!(
                    kind_of(&e),
                    want,
                    "{reverts:?} {falses:?} paused={paused} no_multicall={no_multicall}: {e}"
                );
            }
        }
    }

    /// A batch the connection refuses with "slow down" is the same rate-limited
    /// poll as a refused single read, never a pass.
    #[tokio::test]
    async fn a_rate_limited_batch_is_a_rate_limited_poll() {
        use orbit_mcp::watchdog_runtime::ProblemKind as K;
        for no_multicall in [false, true] {
            let e = one_poll(Mock {
                calls_limited: true,
                no_multicall,
                ..mock(130)
            })
            .await
            .expect_err("fails closed");
            assert_eq!(
                kind_of(&e),
                K::RateLimited,
                "no_multicall={no_multicall}: {e}"
            );
        }
    }

    /// A connection that answers for another network is never
    /// remembered as checked; every poll asks again and refuses.
    #[tokio::test]
    async fn a_wrong_network_is_asked_and_refused_every_poll() {
        let dir = tempfile::tempdir().unwrap();
        let (scope, _, machine) = seeded(dir.path(), "mainnet", 0x33, 129);
        let m = Mock {
            chain_hex: "0x2105",
            ..mock(130)
        };
        let calls = m.calls.clone();
        let endpoint = serve(m).await;
        let cfg = cfg_for(dir.path(), vec![("test", "mainnet", &machine, &endpoint)]);
        let wallet = EthereumWallet::from(alloy::signers::local::PrivateKeySigner::random());
        let mut states = BTreeMap::new();
        for round in 1..=2 {
            let e = poll_machine(
                &cfg,
                dir.path(),
                "test",
                &machine,
                &wallet,
                scope.guardian,
                &mut states,
            )
            .await
            .expect_err("wrong network");
            assert!(e.to_string().contains("chain mismatch"), "{e}");
            assert_eq!(
                calls.lock().unwrap().get("eth_chainId").copied(),
                Some(round)
            );
        }
    }

    /// An underfunded guardian is never masked by a tolerated head lag.
    #[tokio::test]
    async fn an_underfunded_guardian_is_not_masked_by_a_lagging_logs_backend() {
        let dir = tempfile::tempdir().unwrap();
        let (scope, _, machine) = seeded(dir.path(), "mainnet", 1, 123);
        let endpoint = serve(Mock {
            funded: false,
            logs_head: 128, // two blocks behind the head
            ..mock(130)
        })
        .await;
        let cfg = cfg_for(dir.path(), vec![("test", "mainnet", &machine, &endpoint)]);
        let wallet = EthereumWallet::from(alloy::signers::local::PrivateKeySigner::random());
        let mut states = BTreeMap::new();
        let error = poll_machine(
            &cfg,
            dir.path(),
            "test",
            &machine,
            &wallet,
            scope.guardian,
            &mut states,
        )
        .await
        .expect_err("underfunded");
        assert!(error.downcast_ref::<HeadLag>().is_none(), "{error}");
        assert!(error.to_string().contains("gas reserve"), "{error}");
        // Funded, the same lag is the tolerated transient.
        let endpoint = serve(Mock {
            logs_head: 128,
            ..mock(130)
        })
        .await;
        let cfg = cfg_for(dir.path(), vec![("test", "mainnet", &machine, &endpoint)]);
        let error = poll_machine(
            &cfg,
            dir.path(),
            "test",
            &machine,
            &wallet,
            scope.guardian,
            &mut states,
        )
        .await
        .expect_err("lag");
        assert!(error.downcast_ref::<HeadLag>().is_some(), "{error}");
    }

    /// A -32602 range limit with unlisted wording is narrowed, not lag.
    #[tokio::test]
    async fn an_unlisted_range_limit_wording_is_narrowed_not_read_as_lag() {
        let dir = tempfile::tempdir().unwrap();
        let (scope, _, machine) = seeded(dir.path(), "mainnet", 1, 3000);
        let endpoint = serve(Mock {
            limit: 1000,
            range_msg: "block range is too wide",
            ..mock(8000)
        })
        .await;
        let cfg = cfg_for(dir.path(), vec![("test", "mainnet", &machine, &endpoint)]);
        let wallet = EthereumWallet::from(alloy::signers::local::PrivateKeySigner::random());
        let mut states = BTreeMap::new();
        poll_machine(
            &cfg,
            dir.path(),
            "test",
            &machine,
            &wallet,
            scope.guardian,
            &mut states,
        )
        .await
        .expect("narrowed to a range the provider serves");
        assert_eq!(
            load_checkpoint(dir.path(), &scope)
                .unwrap()
                .unwrap()
                .cursor_block,
            8000
        );
    }

    /// A failure partway through a scan keeps the committed chunk
    /// (checkpoint == states) and detection still acts on what was read.
    #[tokio::test]
    async fn a_failure_partway_keeps_committed_chunks_and_still_runs_detection() {
        let dir = tempfile::tempdir().unwrap();
        let (scope, mut st, machine) = seeded(dir.path(), "mainnet", 1, 3000);
        let now = chrono::Utc::now().timestamp();
        st.max_window_loss_raw = None;
        st.observations = (0..3)
            .map(|n| Observation {
                ts_unix: now,
                ref_id: format!("earlier-{n}"),
                kind: "swap".into(),
                realized_loss_raw: U256::from(40),
                max_allowed_loss_raw: U256::from(40),
            })
            .collect();
        assert!(matches!(
            detection(&st, now, &Default::default()),
            BleedState::Tripped { .. }
        ));
        save_checkpoint(dir.path(), &scope, &st).unwrap();
        let endpoint = serve(Mock {
            broken_above: 3010,
            ..mock(3030)
        })
        .await;
        let cfg = cfg_for(dir.path(), vec![("test", "mainnet", &machine, &endpoint)]);
        let wallet = EthereumWallet::from(alloy::signers::local::PrivateKeySigner::random());
        let mut states = BTreeMap::new();
        let scan_error = poll_machine(
            &cfg,
            dir.path(),
            "test",
            &machine,
            &wallet,
            scope.guardian,
            &mut states,
        )
        .await
        .expect_err("the scan failed");
        assert!(
            !scan_error.to_string().contains("gas reserve"),
            "{scan_error}"
        );
        let saved = load_checkpoint(dir.path(), &scope).unwrap().unwrap();
        assert_eq!(
            saved.cursor_block, 3010,
            "first chunk committed, second not"
        );
        assert_eq!(states["test"].cursor_block, 3010);
        assert!(
            saved.pending_trip.is_some(),
            "detection acted on committed observations"
        );
    }

    /// Lag-worded errors are head lag only for a chunk ending at the head.
    #[tokio::test]
    async fn a_lag_worded_error_below_the_head_is_a_scan_failure_not_lag() {
        let dir = tempfile::tempdir().unwrap();
        let (scope, _, machine) = seeded(dir.path(), "mainnet", 1, 3000);
        let endpoint = serve(Mock {
            logs_head: 3000,
            limit: 1000,
            ..mock(8000)
        })
        .await;
        let cfg = cfg_for(dir.path(), vec![("test", "mainnet", &machine, &endpoint)]);
        let wallet = EthereumWallet::from(alloy::signers::local::PrivateKeySigner::random());
        let mut states = BTreeMap::new();
        let error = poll_machine(
            &cfg,
            dir.path(),
            "test",
            &machine,
            &wallet,
            scope.guardian,
            &mut states,
        )
        .await
        .expect_err("not readable");
        assert!(error.downcast_ref::<HeadLag>().is_none(), "{error}");
        assert_eq!(
            load_checkpoint(dir.path(), &scope)
                .unwrap()
                .unwrap()
                .cursor_block,
            3000
        );
    }

    /// The saved cursor is older than the oldest block whose logs the node
    /// keeps, so every range from it fails, down to the floor. The watchdog
    /// tells this apart from a failing node, says it plainly with the oldest
    /// block served, and after the head-lag tolerance carries on from there by
    /// itself, recording the stretch it could not read. Protection stays
    /// unconfirmed while that stretch is inside the loss window, and is
    /// confirmed again once it is not.
    #[tokio::test]
    async fn a_cursor_older_than_the_logs_the_node_keeps_is_carried_past_and_reported() {
        use orbit_mcp::watchdog_runtime::ProblemKind as K;
        let dir = tempfile::tempdir().unwrap();
        let (scope, _, machine) = seeded(dir.path(), "mainnet", 1, 3000);
        let endpoint = serve(Mock {
            oldest_logs: 7000,
            ..mock(8000)
        })
        .await;
        let cfg = cfg_for(dir.path(), vec![("test", "mainnet", &machine, &endpoint)]);
        let wallet = EthereumWallet::from(alloy::signers::local::PrivateKeySigner::random());
        let mut states = BTreeMap::new();
        let poll = async |states: &mut BTreeMap<String, MachineState>| {
            poll_machine(
                &cfg,
                dir.path(),
                "test",
                &machine,
                &wallet,
                scope.guardian,
                states,
            )
            .await
        };
        for n in 1..UNSERVED_POLLS {
            let e = poll(&mut states).await.expect_err("not read yet");
            assert_eq!(kind_of(&e), K::LogsNotKept, "{e}");
            let words = e.to_string();
            assert!(words.contains("back to block 3001"), "{words}");
            assert!(words.contains("oldest it serves is block 7000"), "{words}");
            assert!(words.contains("blocks 3001 to 6999"), "{words}");
            let saved = load_checkpoint(dir.path(), &scope).unwrap().unwrap();
            assert_eq!(saved.cursor_block, 3000, "poll {n}: nothing skipped yet");
            assert!(saved.skipped.is_none());
            assert_eq!(states["test"].unserved.as_ref().unwrap().polls, n);
        }
        // Confirmed: carried on past it, and the stretch is recorded.
        let e = poll(&mut states).await.expect_err("inside the window");
        assert_eq!(kind_of(&e), K::SkippedInWindow, "{e}");
        assert!(e.to_string().contains("blocks 3001 to 6999"), "{e}");
        assert!(e.to_string().contains("confirmed again by itself"), "{e}");
        let saved = load_checkpoint(dir.path(), &scope).unwrap().unwrap();
        assert_eq!(saved.cursor_block, 8000, "reads every block after it");
        let gap = saved.skipped.clone().expect("never skipped silently");
        assert_eq!((gap.from_block, gap.to_block), (3001, 6999));
        assert!(saved.unserved.is_none());
        // It stays said, and stays unconfirmed, while the window reaches it.
        let e = poll(&mut states)
            .await
            .expect_err("still inside the window");
        assert_eq!(kind_of(&e), K::SkippedInWindow, "{e}");
        // Once the stretch has left the loss window, protection is
        // confirmed again by itself; the stretch is still on record.
        let window_s = cfg.circuit_breaker.window_s(60) as i64;
        let st = states.get_mut("test").unwrap();
        let old = st.skipped.as_mut().unwrap();
        old.skipped_unix -= window_s + 1;
        save_checkpoint(dir.path(), &scope, st).unwrap();
        poll(&mut states).await.expect("confirmed again");
        assert!(states["test"].skipped.is_some(), "kept on record");
    }

    /// The probe phase and the skip count share one key. When the blocker
    /// changes mid-count, both start again, and a skip is confirmed only once
    /// every phase was checked under one count.
    #[test]
    fn a_blocker_change_mid_count_restarts_the_phases_too() {
        let blocked = Some((2, Blocker::Refused));
        let mut u: Option<Unserved> = None;
        // Three checks with the second connection blocking.
        for want in 0..3 {
            let phase = next_phase(u.as_ref(), 3000);
            assert_eq!(phase, want);
            u = Some(count_unserved(u.as_ref(), 3000, 7000, blocked, phase));
        }
        // The blocker goes away: the count and the phases start again.
        let phase = next_phase(u.as_ref(), 3000);
        assert_eq!(phase, 3, "chosen from the count it is about to leave");
        u = Some(count_unserved(u.as_ref(), 3000, 7000, None, phase));
        let now = u.as_ref().unwrap();
        assert_eq!((now.polls, now.phases.clone()), (1, vec![3]));
        // UNSERVED_POLLS checks in a row are not enough until every phase
        // was asked under this count.
        let mut checks = 1;
        while !skip_confirmed(u.as_ref().unwrap()) {
            let phase = next_phase(u.as_ref(), 3000);
            u = Some(count_unserved(u.as_ref(), 3000, 7000, None, phase));
            checks += 1;
            assert!(checks <= UNSERVED_POLLS, "every phase is reached");
        }
        let done = u.unwrap();
        assert_eq!(done.polls, UNSERVED_POLLS);
        assert_eq!(done.phases, (0..UNSERVED_POLLS).collect::<Vec<_>>());
        // Enough polls but a phase missing (an older saved count): no skip.
        let old = Unserved {
            cursor: 3000,
            first_served: 7000,
            polls: UNSERVED_POLLS + 3,
            blocker: None,
            phases: vec![],
        };
        assert!(!skip_confirmed(&old));
        assert_eq!(checks_done(&old), 0);
    }

    /// A new skip keeps the stretch it replaces on record while the
    /// loss window still reaches into it, and drops earlier ones it no
    /// longer reaches; health lists only those it still reaches.
    #[test]
    fn a_new_skip_keeps_the_earlier_stretch_while_the_window_reaches_it() {
        use orbit_mcp::watchdog_runtime::SkippedGap;
        let gap = |from: u64, skipped_unix: i64| SkippedGap {
            from_block: from,
            to_block: from + 9,
            from_unix: None,
            to_unix: None,
            skipped_unix,
        };
        let (now, window_s) = (10_000, 1_000);
        let mut st: MachineState = serde_json::from_value(serde_json::json!({
            "cursor_block": 0, "observations": [], "position_values": {},
            "cooldown_s": 60, "acct_ccy": Address::ZERO,
            "max_window_loss_raw": null, "paused_notified": false,
        }))
        .unwrap_or_else(|e| panic!("a minimal saved state loads: {e}"));
        record_skip(&mut st, gap(100, now - 2 * window_s), now - 1, window_s);
        record_skip(&mut st, gap(200, now - 10), now - 5, window_s);
        record_skip(&mut st, gap(300, now), now, window_s);
        assert_eq!(st.skipped.as_ref().map(|g| g.from_block), Some(300));
        let earlier: Vec<u64> = st.earlier_skipped.iter().map(|g| g.from_block).collect();
        assert_eq!(earlier, vec![200], "the one the window left is dropped");
        assert_eq!(
            earlier_skipped_in_window(&st, now + window_s, window_s),
            Vec::new(),
            "health lists only those the window still reaches"
        );
        assert_eq!(earlier_skipped_in_window(&st, now, window_s).len(), 1);
    }

    /// A node that serves nothing at all is a failing node, not
    /// missing history: nothing is skipped.
    #[tokio::test]
    async fn a_node_that_serves_no_logs_at_all_skips_nothing() {
        use orbit_mcp::watchdog_runtime::ProblemKind as K;
        let dir = tempfile::tempdir().unwrap();
        let (scope, _, machine) = seeded(dir.path(), "mainnet", 1, 3000);
        let endpoint = serve(Mock {
            broken_above: 0,
            ..mock(8000)
        })
        .await;
        let cfg = cfg_for(dir.path(), vec![("test", "mainnet", &machine, &endpoint)]);
        let wallet = EthereumWallet::from(alloy::signers::local::PrivateKeySigner::random());
        let mut states = BTreeMap::new();
        for _ in 0..UNSERVED_POLLS + 1 {
            let e = poll_machine(
                &cfg,
                dir.path(),
                "test",
                &machine,
                &wallet,
                scope.guardian,
                &mut states,
            )
            .await
            .expect_err("failing node");
            assert_ne!(kind_of(&e), K::LogsNotKept, "{e}");
            assert_ne!(kind_of(&e), K::SkippedInWindow, "{e}");
        }
        let saved = load_checkpoint(dir.path(), &scope).unwrap().unwrap();
        assert_eq!(saved.cursor_block, 3000);
        assert!(saved.skipped.is_none());
    }

    /// When another configured connection keeps the older logs, it
    /// is used for them and nothing is skipped.
    #[tokio::test]
    async fn another_configured_connection_that_keeps_older_logs_is_used() {
        let dir = tempfile::tempdir().unwrap();
        let (scope, _, machine) = seeded(dir.path(), "mainnet", 1, 3000);
        let pruned = serve(Mock {
            oldest_logs: 7000,
            ..mock(8000)
        })
        .await;
        let archive = serve(mock(8000)).await;
        let mut cfg = cfg_for(dir.path(), vec![("test", "mainnet", &machine, &pruned)]);
        cfg.rpc_urls =
            serde_json::from_value(serde_json::json!({"mainnet": [pruned, archive]})).unwrap();
        let wallet = EthereumWallet::from(alloy::signers::local::PrivateKeySigner::random());
        let mut states = BTreeMap::new();
        poll_machine(
            &cfg,
            dir.path(),
            "test",
            &machine,
            &wallet,
            scope.guardian,
            &mut states,
        )
        .await
        .expect("read from the connection that keeps them");
        let saved = load_checkpoint(dir.path(), &scope).unwrap().unwrap();
        assert_eq!(saved.cursor_block, 8000);
        assert!(saved.skipped.is_none(), "nothing skipped");
    }

    /// Hyperliquid's rate limit (-32005, no wait named) inside the
    /// blocks a connection DOES serve is never read as "not kept": the
    /// line is not moved up past served blocks, and nothing is decided.
    #[tokio::test]
    async fn a_rate_limit_is_never_read_as_missing_history() {
        // Keeps logs from 7000; every ask from 7000..7500 is rate limited.
        // Read as a refusal, these would put the line at 7500 and record
        // served blocks 7000..7499 as skipped.
        let endpoint = serve(Mock {
            oldest_logs: 7000,
            limited_from: limited(7000..7500),
            ..mock(8000)
        })
        .await;
        let p = orbit_mcp::chain::provider_from_endpoints(std::slice::from_ref(&endpoint), "t")
            .unwrap();
        let mut calls = 0;
        let first = first_served_block(&p, Address::ZERO, 3001, 8000, 0, &mut calls).await;
        assert_eq!(
            first,
            FirstServed::Unknown { slowed: true },
            "a rate limit decides nothing, and says why"
        );
        // Without the rate limit the same connection's line is found.
        let endpoint = serve(Mock {
            oldest_logs: 7000,
            ..mock(8000)
        })
        .await;
        let p = orbit_mcp::chain::provider_from_endpoints(std::slice::from_ref(&endpoint), "t")
            .unwrap();
        let mut calls = 0;
        let first = first_served_block(&p, Address::ZERO, 3001, 8000, 0, &mut calls).await;
        assert_eq!(first, FirstServed::At(7000));
    }

    /// Over many polls, a rate-limited connection never produces a
    /// skipped block, and the owner reads "asked to slow down", not the raw
    /// -32602.
    #[tokio::test]
    async fn a_rate_limited_connection_never_skips_a_block() {
        use orbit_mcp::watchdog_runtime::ProblemKind as K;
        let dir = tempfile::tempdir().unwrap();
        let (scope, _, machine) = seeded(dir.path(), "mainnet", 1, 3000);
        let endpoint = serve(Mock {
            oldest_logs: 7000,
            limited_from: limited(7000..7500),
            ..mock(8000)
        })
        .await;
        let cfg = cfg_for(dir.path(), vec![("test", "mainnet", &machine, &endpoint)]);
        let wallet = EthereumWallet::from(alloy::signers::local::PrivateKeySigner::random());
        let mut states = BTreeMap::new();
        for _ in 0..UNSERVED_POLLS + 2 {
            let e = poll_machine(
                &cfg,
                dir.path(),
                "test",
                &machine,
                &wallet,
                scope.guardian,
                &mut states,
            )
            .await
            .expect_err("not read");
            assert_ne!(kind_of(&e), K::LogsNotKept, "{e}");
            assert_ne!(kind_of(&e), K::SkippedInWindow, "{e}");
            assert!(e.to_string().contains("slow down"), "{e}");
            assert!(!e.to_string().contains("-32602"), "{e}");
        }
        let saved = load_checkpoint(dir.path(), &scope).unwrap().unwrap();
        assert_eq!(saved.cursor_block, 3000);
        assert!(saved.skipped.is_none(), "never skipped");
    }

    /// A hedged pair is asked per connection. One keeps only recent
    /// logs, the other is rate limited on the old ones: the pruned one's
    /// refusal is never taken for the list's, so nothing is ever skipped.
    #[tokio::test]
    async fn a_hedged_pair_is_answered_per_connection() {
        use orbit_mcp::watchdog_runtime::ProblemKind as K;
        let dir = tempfile::tempdir().unwrap();
        let (scope, _, machine) = seeded(dir.path(), "mainnet", 1, 3000);
        let pruned = serve(Mock {
            oldest_logs: 7000,
            ..mock(8000)
        })
        .await;
        let limited = serve(Mock {
            limited_from: limited(0..7500),
            ..mock(8000)
        })
        .await;
        let mut cfg = cfg_for(dir.path(), vec![("test", "mainnet", &machine, &pruned)]);
        cfg.rpc_urls =
            serde_json::from_value(serde_json::json!({"mainnet": [pruned, limited]})).unwrap();
        let wallet = EthereumWallet::from(alloy::signers::local::PrivateKeySigner::random());
        let mut states = BTreeMap::new();
        for _ in 0..UNSERVED_POLLS + 2 {
            let e = poll_machine(
                &cfg,
                dir.path(),
                "test",
                &machine,
                &wallet,
                scope.guardian,
                &mut states,
            )
            .await
            .expect_err("not read");
            assert_ne!(kind_of(&e), K::LogsNotKept, "{e}");
            assert_ne!(kind_of(&e), K::SkippedInWindow, "{e}");
        }
        let saved = load_checkpoint(dir.path(), &scope).unwrap().unwrap();
        assert_eq!(saved.cursor_block, 3000);
        assert!(saved.skipped.is_none(), "never skipped");
    }

    /// When every configured connection refuses the old logs, each on
    /// its own, the watchdog carries on from the oldest block ANY of them
    /// keeps, and reads on from that connection.
    #[tokio::test]
    async fn every_connection_refusing_carries_on_from_the_oldest_any_keeps() {
        use orbit_mcp::watchdog_runtime::ProblemKind as K;
        let dir = tempfile::tempdir().unwrap();
        let (scope, _, machine) = seeded(dir.path(), "mainnet", 1, 3000);
        let recent = serve(Mock {
            oldest_logs: 7000,
            ..mock(8000)
        })
        .await;
        let older = serve(Mock {
            oldest_logs: 6000,
            ..mock(8000)
        })
        .await;
        let mut cfg = cfg_for(dir.path(), vec![("test", "mainnet", &machine, &recent)]);
        cfg.rpc_urls =
            serde_json::from_value(serde_json::json!({"mainnet": [recent, older]})).unwrap();
        let wallet = EthereumWallet::from(alloy::signers::local::PrivateKeySigner::random());
        let mut states = BTreeMap::new();
        let mut last = None;
        for _ in 0..UNSERVED_POLLS {
            last = Some(
                poll_machine(
                    &cfg,
                    dir.path(),
                    "test",
                    &machine,
                    &wallet,
                    scope.guardian,
                    &mut states,
                )
                .await
                .expect_err("not confirmed"),
            );
        }
        assert_eq!(kind_of(&last.unwrap()), K::SkippedInWindow);
        let saved = load_checkpoint(dir.path(), &scope).unwrap().unwrap();
        assert_eq!(saved.cursor_block, 8000);
        let gap = saved.skipped.expect("said");
        assert_eq!((gap.from_block, gap.to_block), (3001, 5999));
    }

    /// One cycle of every machine, recorded as the watchdog does, and the
    /// watchdog_live check verify_setup shows for `scope`.
    async fn cycle_and_check(
        cfg: &WatchdogConfig,
        dir: &std::path::Path,
        scope: &orbit_mcp::watchdog_runtime::Scope,
        states: &mut BTreeMap<String, MachineState>,
        streaks: &mut BTreeMap<String, u32>,
    ) -> (Option<String>, orbit_mcp::setup::Check) {
        let wallet = EthereumWallet::from(alloy::signers::local::PrivateKeySigner::random());
        let mut last_error = None;
        let CycleResult {
            healthy,
            unmeasured,
            status,
        } = poll_all(
            cfg,
            dir,
            &wallet,
            scope.guardian,
            states,
            streaks,
            false,
            &mut last_error,
        )
        .await;
        orbit_mcp::watchdog_runtime::record_cycle_status(
            dir,
            "digest",
            vec![scope.clone()],
            last_error.clone(),
            healthy,
            unmeasured,
            status,
        )
        .unwrap();
        let cycle = orbit_mcp::watchdog_runtime::load(dir);
        let check = orbit_mcp::setup::scoped_watchdog_check(
            true,
            Some(scope),
            cycle.as_ref(),
            "test",
            chrono::Utc::now().timestamp(),
        )
        .unwrap();
        (last_error, check)
    }

    /// A "slow down" answer never confirms a Safe that is behind. A fresh
    /// start with 5000 unread blocks is not confirmed, and says why plainly
    /// (asked to slow down; catching up). Its kind is `RateLimited`, so a
    /// reader never has to match the words.
    #[tokio::test]
    async fn a_rate_limit_never_confirms_a_safe_that_is_behind() {
        use orbit_mcp::setup::CheckStatus;
        use orbit_mcp::watchdog_runtime::ProblemKind as K;
        let dir = tempfile::tempdir().unwrap();
        let (scope, _, machine) = seeded(dir.path(), "mainnet", 1, 3000);
        // Every read from the cursor is rate limited.
        let endpoint = serve(Mock {
            limited_from: limited(3001..3002),
            ..mock(8000)
        })
        .await;
        let cfg = cfg_for(dir.path(), vec![("test", "mainnet", &machine, &endpoint)]);
        let (mut states, mut streaks) = (BTreeMap::new(), BTreeMap::new());
        for n in 1..=HEAD_LAG_TOLERANCE + 1 {
            let (error, check) =
                cycle_and_check(&cfg, dir.path(), &scope, &mut states, &mut streaks).await;
            assert_eq!(
                check.status,
                CheckStatus::Missing,
                "poll {n}: never confirmed"
            );
            let error = error.expect("said");
            assert!(error.contains("asked the watchdog to slow down"), "{error}");
            assert!(error.contains("catching up: 5000 blocks"), "{error}");
            assert!(!error.contains("-32602"), "{error}");
            // Refused reads are typed as the rate limit, so the status reads
            // "couldn't check", never "protection off".
            assert!(
                check
                    .detail
                    .contains("could not read this network well enough"),
                "{}",
                check.detail
            );
            let cycle = orbit_mcp::watchdog_runtime::load(dir.path()).unwrap();
            assert_eq!(cycle.status_for(&scope).unwrap().kind, K::RateLimited);
        }
        let saved = load_checkpoint(dir.path(), &scope).unwrap().unwrap();
        assert_eq!(saved.cursor_block, 3000);
        assert!(saved.skipped.is_none(), "never skipped");
    }

    /// Right after a check that read to the head, a "slow down" answer is
    /// tolerated like a lagging connection: one leaves watchdog_live as it was,
    /// and only a run past the lag allowance leaves the Safe unconfirmed. Once
    /// the last read to the head is older than a cycle stays fresh, it is not
    /// confirmed either.
    #[tokio::test]
    async fn after_a_read_to_the_head_a_rate_limit_is_tolerated_like_lag() {
        use orbit_mcp::setup::CheckStatus;
        let dir = tempfile::tempdir().unwrap();
        let (scope, _, machine) = seeded(dir.path(), "mainnet", 1, 3000);
        let m = mock(8000);
        let (limit, head) = (m.limited_from.clone(), m.moved_head.clone());
        let endpoint = serve(m).await;
        let cfg = cfg_for(dir.path(), vec![("test", "mainnet", &machine, &endpoint)]);
        let (mut states, mut streaks) = (BTreeMap::new(), BTreeMap::new());
        let (error, check) =
            cycle_and_check(&cfg, dir.path(), &scope, &mut states, &mut streaks).await;
        assert_eq!(check.status, CheckStatus::Ok, "read to the head: {error:?}");
        // New blocks, and every read of them is rate limited.
        head.store(8100, std::sync::atomic::Ordering::SeqCst);
        *limit.lock().unwrap() = 8001..8002;
        for n in 1..HEAD_LAG_TOLERANCE {
            let (error, check) =
                cycle_and_check(&cfg, dir.path(), &scope, &mut states, &mut streaks).await;
            assert_eq!(check.status, CheckStatus::Ok, "poll {n}: {}", check.detail);
            assert!(error.is_none(), "poll {n}: {error:?}");
        }
        let (error, check) =
            cycle_and_check(&cfg, dir.path(), &scope, &mut states, &mut streaks).await;
        assert_eq!(check.status, CheckStatus::Missing, "past the allowance");
        assert!(
            error.unwrap().contains("asked the watchdog to slow down"),
            "said plainly"
        );
        // A fresh allowance, but the last read to the head is now old.
        streaks.clear();
        let st = states.get_mut("test").unwrap();
        st.read_to_head_unix = st
            .read_to_head_unix
            .map(|t| t - orbit_mcp::watchdog_runtime::CYCLE_FRESH_S - 1);
        let (error, check) =
            cycle_and_check(&cfg, dir.path(), &scope, &mut states, &mut streaks).await;
        assert_eq!(
            check.status,
            CheckStatus::Missing,
            "old read: not confirmed"
        );
        assert!(
            error.unwrap().contains("catching up: 100 blocks"),
            "said plainly"
        );
    }

    /// One connection keeps only recent logs; the other clearly
    /// refuses even the recent ones. Nothing is skipped. Only after the same
    /// count of checks in a row a skip needs is that connection named, in
    /// health_check (the watchdog's own words) and verify_setup, with the
    /// fix: correct it, or remove it, with record_rpc_profile. Before that,
    /// nothing suggests removing anything.
    #[tokio::test]
    async fn the_connection_that_blocks_a_skip_is_named_after_the_same_count() {
        use orbit_mcp::watchdog_runtime::ProblemKind as K;
        let dir = tempfile::tempdir().unwrap();
        let (scope, _, machine) = seeded(dir.path(), "mainnet", 1, 3000);
        let pruned = serve(Mock {
            oldest_logs: 7000,
            ..mock(8000)
        })
        .await;
        let refusing = serve(Mock {
            oldest_logs: u64::MAX,
            ..mock(8000)
        })
        .await;
        let mut cfg = cfg_for(dir.path(), vec![("test", "mainnet", &machine, &pruned)]);
        cfg.rpc_urls =
            serde_json::from_value(serde_json::json!({"mainnet": [pruned, refusing]})).unwrap();
        let wallet = EthereumWallet::from(alloy::signers::local::PrivateKeySigner::random());
        let mut states = BTreeMap::new();
        for n in 1..UNSERVED_POLLS {
            let e = poll_machine(
                &cfg,
                dir.path(),
                "test",
                &machine,
                &wallet,
                scope.guardian,
                &mut states,
            )
            .await
            .expect_err("not confirmed");
            assert_eq!(kind_of(&e), K::LogsNotKept, "poll {n}: {e}");
            assert!(!e.to_string().contains("remove"), "poll {n}: {e}");
        }
        let saved = load_checkpoint(dir.path(), &scope).unwrap().unwrap();
        assert_eq!(saved.cursor_block, 3000);
        assert!(saved.skipped.is_none(), "never skipped");
        // The confirming check: health_check (URL-free) and verify_setup.
        let mut streaks = BTreeMap::new();
        let (error, check) =
            cycle_and_check(&cfg, dir.path(), &scope, &mut states, &mut streaks).await;
        let said = orbit_mcp::redact::no_urls(&error.expect("said"));
        assert!(
            said.contains("second of this network's 2 connections"),
            "{said}"
        );
        assert!(
            said.contains("refuses even this network's recent blocks"),
            "{said}"
        );
        assert!(said.contains("correct the second connection"), "{said}");
        assert!(said.contains("record_rpc_profile"), "{said}");
        assert!(said.contains("block 7000"), "{said}");
        assert_eq!(check.status, orbit_mcp::setup::CheckStatus::Missing);
        assert!(
            check.detail.contains("second of this network's 2"),
            "{}",
            check.detail
        );
        let fix = serde_json::to_value(check.fix.as_ref().unwrap()).unwrap();
        assert_eq!(fix["params"]["tool"], "record_rpc_profile", "{fix}");
        assert!(
            fix["action"].as_str().unwrap().starts_with("Correct"),
            "{fix}"
        );
        let saved = load_checkpoint(dir.path(), &scope).unwrap().unwrap();
        assert!(saved.skipped.is_none(), "still never skipped");
    }

    /// A connection that fails (an internal error, a timeout sent
    /// as an error) is never named as blocking, and never skipped past.
    #[tokio::test]
    async fn a_failing_connection_is_never_named_as_blocking() {
        use orbit_mcp::watchdog_runtime::ProblemKind as K;
        let dir = tempfile::tempdir().unwrap();
        let (scope, _, machine) = seeded(dir.path(), "mainnet", 1, 3000);
        let pruned = serve(Mock {
            oldest_logs: 7000,
            ..mock(8000)
        })
        .await;
        let broken = serve(Mock {
            broken_above: 0,
            ..mock(8000)
        })
        .await;
        let mut cfg = cfg_for(dir.path(), vec![("test", "mainnet", &machine, &pruned)]);
        cfg.rpc_urls =
            serde_json::from_value(serde_json::json!({"mainnet": [pruned, broken]})).unwrap();
        let wallet = EthereumWallet::from(alloy::signers::local::PrivateKeySigner::random());
        let mut states = BTreeMap::new();
        for n in 0..UNSERVED_POLLS + 2 {
            let e = poll_machine(
                &cfg,
                dir.path(),
                "test",
                &machine,
                &wallet,
                scope.guardian,
                &mut states,
            )
            .await
            .expect_err("not confirmed");
            assert_ne!(kind_of(&e), K::SkipBlocked, "poll {n}: {e}");
            assert_ne!(kind_of(&e), K::SkippedInWindow, "poll {n}: {e}");
            assert!(!e.to_string().contains("remove"), "poll {n}: {e}");
        }
        let saved = load_checkpoint(dir.path(), &scope).unwrap().unwrap();
        assert_eq!(saved.cursor_block, 3000);
        assert!(saved.skipped.is_none(), "never skipped");
    }

    /// A gap in what a connection stores (it refuses a middle range
    /// but serves older blocks, like PublicNode's) is never taken for old
    /// history it dropped: nothing is skipped, however many checks.
    #[tokio::test]
    async fn a_gap_in_a_connections_blocks_is_never_skipped() {
        use orbit_mcp::watchdog_runtime::ProblemKind as K;
        let dir = tempfile::tempdir().unwrap();
        let (scope, _, machine) = seeded(dir.path(), "mainnet", 1, 3000);
        let endpoint = serve(Mock {
            hole: 5000..6000,
            ..mock(8000)
        })
        .await;
        let cfg = cfg_for(dir.path(), vec![("test", "mainnet", &machine, &endpoint)]);
        let wallet = EthereumWallet::from(alloy::signers::local::PrivateKeySigner::random());
        let mut states = BTreeMap::new();
        for n in 0..UNSERVED_POLLS + 2 {
            let e = poll_machine(
                &cfg,
                dir.path(),
                "test",
                &machine,
                &wallet,
                scope.guardian,
                &mut states,
            )
            .await
            .expect_err("not read");
            assert_eq!(kind_of(&e), K::LogsNotKept, "poll {n}: {e}");
            assert!(e.to_string().contains("gap"), "poll {n}: {e}");
        }
        let saved = load_checkpoint(dir.path(), &scope).unwrap().unwrap();
        assert!(saved.skipped.is_none(), "never skipped");
        assert!(
            (4990..5000).contains(&saved.cursor_block),
            "read up to the gap, no further: {}",
            saved.cursor_block
        );
    }

    /// A narrow stretch still served below the refusal line, in
    /// the blocks that would be skipped, is found on one of the checks that
    /// confirm a skip (each asks at other distances, densest near the line),
    /// so nothing is skipped over it.
    #[tokio::test]
    async fn a_narrow_served_stretch_below_the_line_is_never_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let (scope, _, machine) = seeded(dir.path(), "mainnet", 1, 3000);
        let endpoint = serve(Mock {
            oldest_logs: 7000,
            island: 6930..6940,
            ..mock(8000)
        })
        .await;
        let cfg = cfg_for(dir.path(), vec![("test", "mainnet", &machine, &endpoint)]);
        let wallet = EthereumWallet::from(alloy::signers::local::PrivateKeySigner::random());
        let mut states = BTreeMap::new();
        for n in 0..2 * UNSERVED_POLLS {
            let e = poll_machine(
                &cfg,
                dir.path(),
                "test",
                &machine,
                &wallet,
                scope.guardian,
                &mut states,
            )
            .await
            .expect_err("not read");
            assert_eq!(
                kind_of(&e),
                orbit_mcp::watchdog_runtime::ProblemKind::LogsNotKept,
                "poll {n}: {e}"
            );
        }
        let saved = load_checkpoint(dir.path(), &scope).unwrap().unwrap();
        assert_eq!(saved.cursor_block, 3000);
        assert!(saved.skipped.is_none(), "never skipped");
        // Without the stretch, the same connection is skipped past.
        let endpoint = serve(Mock {
            oldest_logs: 7000,
            ..mock(8000)
        })
        .await;
        let p = orbit_mcp::chain::provider_from_endpoints(std::slice::from_ref(&endpoint), "t")
            .unwrap();
        for phase in 0..UNSERVED_POLLS {
            let mut calls = 0;
            let first = first_served_block(&p, Address::ZERO, 3001, 8000, phase, &mut calls).await;
            assert_eq!(first, FirstServed::At(7000), "phase {phase}");
        }
    }

    /// The skip line is the oldest served block seen over the
    /// counted checks, never the latest one found.
    #[tokio::test]
    async fn the_skip_line_is_the_oldest_seen_over_the_counted_checks() {
        let dir = tempfile::tempdir().unwrap();
        let (scope, _, machine) = seeded(dir.path(), "mainnet", 1, 3000);
        let endpoint = serve(Mock {
            oldest_logs: 7000,
            ..mock(8000)
        })
        .await;
        let cfg = cfg_for(dir.path(), vec![("test", "mainnet", &machine, &endpoint)]);
        let wallet = EthereumWallet::from(alloy::signers::local::PrivateKeySigner::random());
        let mut states = BTreeMap::new();
        let poll = async |states: &mut BTreeMap<String, MachineState>| {
            poll_machine(
                &cfg,
                dir.path(),
                "test",
                &machine,
                &wallet,
                scope.guardian,
                states,
            )
            .await
        };
        let _ = poll(&mut states).await;
        // An earlier check saw block 6500 served (an older line).
        states
            .get_mut("test")
            .unwrap()
            .unserved
            .as_mut()
            .unwrap()
            .first_served = 6500;
        for _ in 1..UNSERVED_POLLS {
            let _ = poll(&mut states).await;
        }
        let saved = load_checkpoint(dir.path(), &scope).unwrap().unwrap();
        let gap = saved.skipped.expect("skipped after the count");
        assert_eq!(
            (gap.from_block, gap.to_block),
            (3001, 6499),
            "the oldest line"
        );
    }

    #[test]
    fn verdicts_vouch_only_for_polls_that_did_not_fail() {
        let lag = || -> eyre::Result<()> {
            Err(HeadLag {
                requested: 2,
                cursor: 1,
                message: "x".into(),
                slowed: false,
            }
            .into())
        };
        let mut streak = 0;
        assert_eq!(judge(&Ok(()), &mut streak), Verdict::Healthy);
        for n in 1..HEAD_LAG_TOLERANCE {
            assert_eq!(judge(&lag(), &mut streak), Verdict::ToleratedLag, "{n}");
        }
        assert_eq!(
            judge(&lag(), &mut streak),
            Verdict::Failed,
            "past tolerance"
        );
        assert_eq!(judge(&Ok(()), &mut streak), Verdict::Healthy);
        assert_eq!(streak, 0);
        assert_eq!(
            judge(&Err(eyre::eyre!("boom")), &mut streak),
            Verdict::Failed
        );
        assert!(Verdict::Healthy.vouches(false));
        assert!(Verdict::ToleratedLag.vouches(false));
        assert!(!Verdict::Failed.vouches(false));
        assert!(
            !Verdict::Healthy.vouches(true),
            "process failure vouches for nothing"
        );
    }

    /// One chain's guardian is underfunded, the other's is fine.
    /// Only the funded scope is listed and ready; the aggregate stays red.
    #[tokio::test]
    async fn one_chains_underfunded_guardian_does_not_unready_the_other() {
        let dir = tempfile::tempdir().unwrap();
        let (scope_a, _, ma) = seeded(dir.path(), "mainnet", 1, 123);
        let (scope_b, _, mb) = seeded(dir.path(), "base", 5, 123);
        let a = serve(Mock {
            funded: false,
            ..mock(123)
        })
        .await;
        let b = serve(Mock {
            chain_hex: "0x2105",
            ..mock(123)
        })
        .await;
        let cfg = cfg_for(
            dir.path(),
            vec![("a", "mainnet", &ma, &a), ("b", "base", &mb, &b)],
        );
        let wallet = EthereumWallet::from(alloy::signers::local::PrivateKeySigner::random());
        let (mut states, mut streaks, mut last_error) = (BTreeMap::new(), BTreeMap::new(), None);
        let CycleResult {
            healthy, status, ..
        } = poll_all(
            &cfg,
            dir.path(),
            &wallet,
            scope_a.guardian,
            &mut states,
            &mut streaks,
            false,
            &mut last_error,
        )
        .await;
        assert_eq!(
            healthy,
            vec![scope_b.clone()],
            "only the funded scope is listed"
        );
        // Each Safe's own result and reason, not one aggregate line.
        use orbit_mcp::watchdog_runtime::ProblemKind as K;
        let of = |s: &orbit_mcp::watchdog_runtime::Scope| {
            status.iter().find(|x| x.scope == *s).unwrap().clone()
        };
        let (a, b) = (of(&scope_a), of(&scope_b));
        assert!(!a.ok && a.kind == K::GuardianGas, "{a:?}");
        assert!(
            a.reason
                .as_deref()
                .unwrap()
                .contains("cannot pay for one pause"),
            "{a:?}"
        );
        assert!(b.ok && b.kind == K::None && b.reason.is_none(), "{b:?}");
        assert!(
            last_error.as_deref().is_some_and(|e| e.contains("a:")),
            "{last_error:?}"
        );
        orbit_mcp::watchdog_runtime::record_scoped(
            dir.path(),
            "d",
            vec![scope_a.clone(), scope_b.clone()],
            last_error,
            Some(healthy),
        )
        .unwrap();
        let cycle = orbit_mcp::watchdog_runtime::load(dir.path()).unwrap();
        assert!(
            !cycle.healthy && cycle.error.is_some(),
            "overall stays not green"
        );
        let at = cycle.observed_unix;
        assert!(cycle.matches(&scope_b, at));
        assert!(!cycle.matches(&scope_a, at));
    }

    #[tokio::test]
    async fn low_gas_reconciles_only_observed_pauses_and_preserves_unresolved_or_invalid_state() {
        use axum::{Json, Router, extract::State, routing::post};
        use serde_json::{Value, json};
        use std::sync::{Arc, Mutex};
        #[derive(Clone)]
        struct Rpc {
            paused: Option<bool>,
            authorized: bool,
            methods: Arc<Mutex<Vec<String>>>,
        }
        async fn rpc(State(state): State<Rpc>, Json(req): Json<Value>) -> Json<Value> {
            let method = req["method"].as_str().unwrap();
            state.methods.lock().unwrap().push(method.into());
            let result = match method {
                "eth_chainId" => json!("0x1"),
                "eth_gasPrice" => json!("0x3b9aca00"),
                "eth_getBalance" => json!("0x0"),
                "eth_call" if crate::mock_multicall::is_batch(&req["params"][0]) => {
                    // No Multicall3 on this mock's chain: one by one.
                    json!("0x")
                }
                "eth_call" => {
                    let input = req["params"][0]["input"]
                        .as_str()
                        .or_else(|| req["params"][0]["data"].as_str())
                        .unwrap();
                    let input: alloy::primitives::Bytes = input.parse().unwrap();
                    let is = |sig: &str| input[..4] == alloy::primitives::keccak256(sig)[..4];
                    let n = if is("isModuleEnabled(address)") || is("isGuardian(address)") {
                        u64::from(state.authorized)
                    } else if is("accountingCurrency()") {
                        0
                    } else if is("instrCooldownDuration()") {
                        60
                    } else if is("paused()") {
                        let Some(paused) = state.paused else {
                            return Json(
                                json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":-32000,"message":"pause state unavailable"}}),
                            );
                        };
                        u64::from(paused)
                    } else {
                        panic!("Unexpected call {input}")
                    };
                    json!(format!("0x{n:064x}"))
                }
                // The cursor keeps up while underfunded: head and logs
                // reads are allowed, at the saved cursor so nothing moves.
                "eth_blockNumber" => json!("0x7b"),
                "eth_getLogs" => json!([]),
                // In particular, no nonce, receipt, simulation or send
                // request is allowed while the reserve is insufficient.
                _ => panic!("Unexpected RPC method {method}"),
            };
            Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result}))
        }
        for (paused, authorized, corrupt, cleared) in [
            (Some(true), true, false, true),
            (Some(false), true, false, false),
            (None, true, false, false),
            (Some(true), false, false, false),
            (Some(true), true, true, false),
        ] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = crate::mock_rpc_url(&listener);
            let methods = Arc::new(Mutex::new(Vec::new()));
            let app = Router::new().route("/{mock}", post(rpc)).with_state(Rpc {
                paused,
                authorized,
                methods: methods.clone(),
            });
            let server = tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });
            let dir = tempfile::tempdir().unwrap();
            let (scope, mut original) = fixture();
            let BleedState::Tripped { evidence } = detection(&original, 110, &Default::default())
            else {
                panic!("fixture trips")
            };
            original.acct_ccy = Address::ZERO;
            original.pending_trip = Some(evidence);
            original.pause_attempt = Some(PauseAttempt {
                nonce: 42,
                transaction_hash: Some(alloy::primitives::B256::repeat_byte(8)),
                requested_unix: 110,
                signed_raw: Some(vec![1, 2, 3].into()),
                broadcasts: 1,
                replaced: Vec::new(),
            });
            save_checkpoint(dir.path(), &scope, &original).unwrap();
            let path = checkpoint_path(dir.path(), &scope);
            if corrupt {
                std::fs::write(&path, b"corrupt checkpoint").unwrap();
            }
            let before = std::fs::read(&path).unwrap();
            let machine = MachineEntry {
                chain: "mainnet".into(),
                safe: scope.safe,
                module: scope.module,
            };
            let cfg = WatchdogConfig {
                rpc_urls: BTreeMap::from([(
                    "mainnet".into(),
                    serde_json::from_value(json!(endpoint)).unwrap(),
                )]),
                state_dir: Some(dir.path().to_owned()),
                machines: BTreeMap::from([("test".into(), machine.clone())]),
                guardian: orbit_mcp::settings::SignerConfig::Unsigned,
                circuit_breaker: Default::default(),
                max_window_loss: None,
                max_cycles: None,
                poll_interval_s: 1,
                webhook_url: None,
                supervisor: None,
            };
            let wallet = EthereumWallet::from(alloy::signers::local::PrivateKeySigner::random());
            let mut states = BTreeMap::new();
            let error = poll_machine(
                &cfg,
                dir.path(),
                "test",
                &machine,
                &wallet,
                scope.guardian,
                &mut states,
            )
            .await
            .unwrap_err();
            if cleared {
                assert!(error.to_string().contains("Module is paused"));
                assert!(error.to_string().contains("funding is not ready"));
                let saved = load_checkpoint(dir.path(), &scope).unwrap().unwrap();
                assert!(saved.pause_attempt.is_none() && saved.pending_trip.is_none());
                assert!(saved.observations.is_empty());
                assert_eq!(saved.cursor_block, original.cursor_block);
                assert_eq!(saved.position_values, original.position_values);
                assert!(states["test"].pause_attempt.is_none());
            } else {
                assert_eq!(
                    before,
                    std::fs::read(&path).unwrap(),
                    "unresolved/invalid checkpoint must not be cleared"
                );
            }
            assert!(
                !methods
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|m| m.contains("send") || m == "eth_getTransactionCount")
            );
            server.abort();
        }
    }

    #[test]
    fn restart_restores_cursor_baselines_and_trip_without_new_events() {
        let dir = tempfile::tempdir().unwrap();
        let (scope, state) = fixture();
        save_checkpoint(dir.path(), &scope, &state).unwrap();
        let loaded = load_checkpoint(dir.path(), &scope).unwrap().unwrap();
        assert_eq!(loaded.cursor_block, 123);
        assert_eq!(loaded.position_values["position"], U256::from(321));
        assert_eq!(loaded.observations.len(), 1);
        assert!(matches!(
            bleed::evaluate(
                &loaded.observations,
                110,
                loaded.cooldown_s,
                &Default::default(),
                loaded.max_window_loss_raw
            ),
            BleedState::Tripped { .. }
        ));
        save_checkpoint(dir.path(), &scope, &loaded).unwrap();
        assert_eq!(
            load_checkpoint(dir.path(), &scope)
                .unwrap()
                .unwrap()
                .observations
                .len(),
            1
        );
        let other = orbit_mcp::watchdog_runtime::Scope {
            chain_id: 8453,
            ..scope
        };
        assert!(load_checkpoint(dir.path(), &other).unwrap().is_none());
    }
    #[test]
    fn corrupt_or_rebound_checkpoints_do_not_silently_reset_history() {
        let dir = tempfile::tempdir().unwrap();
        let (scope, state) = fixture();
        let path = checkpoint_path(dir.path(), &scope);
        orbit_mcp::watchdog_config::save(&path, b"not-json").unwrap();
        assert!(load_checkpoint(dir.path(), &scope).is_err());
        save_checkpoint(dir.path(), &scope, &state).unwrap();
        let other = orbit_mcp::watchdog_runtime::Scope {
            guardian: Address::repeat_byte(9),
            ..scope.clone()
        };
        let wrong = serde_json::to_vec(&Checkpoint {
            version: 1,
            scope: other,
            state,
        })
        .unwrap();
        orbit_mcp::watchdog_config::save(&path, &wrong).unwrap();
        assert!(load_checkpoint(dir.path(), &scope).is_err());
    }
    #[test]
    fn unresolved_trip_and_uncertain_attempt_survive_restart_and_window_expiry() {
        let dir = tempfile::tempdir().unwrap();
        let (scope, mut original) = fixture();
        let BleedState::Tripped { evidence } = detection(&original, 110, &Default::default())
        else {
            panic!("fixture trips")
        };
        original.pending_trip = Some(evidence);
        original.pause_attempt = Some(PauseAttempt {
            nonce: 42,
            transaction_hash: None,
            requested_unix: 110,
            signed_raw: None,
            broadcasts: 1,
            replaced: Vec::new(),
        });
        original.observations.clear();
        save_checkpoint(dir.path(), &scope, &original).unwrap();
        let loaded = load_checkpoint(dir.path(), &scope).unwrap().unwrap();
        assert!(matches!(
            detection(&loaded, 100_000, &Default::default()),
            BleedState::Tripped { .. }
        ));
        let pending = loaded.pause_attempt.unwrap();
        assert_eq!(pending.nonce, 42);
        assert!(pending.transaction_hash.is_none());
    }
}

/// Each deposit or withdrawal is measured against the position's value just
/// before its own transaction, never against the last event the watchdog
/// happened to see: a market move between two actions is not a loss. What
/// Orbit never sends fails closed; what can't be read yet is read again, then
/// falls back to the last value seen, never zero loss.
#[cfg(test)]
mod manage_measurement_tests {
    use super::*;
    use alloy::{
        consensus::{SignableTransaction, TxEip1559, TxEnvelope},
        network::TxSignerSync,
        primitives::{B256, Bytes, TxKind},
        signers::local::PrivateKeySigner,
        sol_types::{SolCall, SolEvent},
    };
    use axum::response::IntoResponse;
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};

    /// The module's own loss limit for increases and decreases (50 bps).
    const LIMIT_BPS: u64 = 50;
    const POSITION: u64 = 7;
    /// 1 000 000 units of a 6-decimal accounting currency.
    const START: u64 = 1_000_000_000_000;
    /// 10 000 units per deposit or withdrawal.
    const SIZE: i64 = 10_000_000_000;

    /// How a step's transaction is built.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Shape {
        /// What Orbit sends: a direct managePosition to the module whose
        /// accounting values the managed position.
        Direct,
        /// Same calldata, sent to another contract.
        NotToModule,
        /// Calldata that is not a managePosition call (a batch, a wallet).
        Batched,
        /// Accounting for another position than the managed one.
        Mismatched,
        /// Manages and values another position than the event names.
        OtherPosition,
        /// Two PositionManaged events in one transaction.
        TwoEvents,
        /// The node returns the transaction in another block.
        WrongBlock,
        /// Sent by an address that is not an operator.
        NotOperator,
        /// A batch that also touches a position never seen before.
        BatchWithUnseen,
        /// What Orbit sends, with bytes after the call's own encoding: it
        /// decodes leniently, but is not the call's one exact form.
        TrailingBytes,
    }

    /// A vault's own shares moving with the step: minted to the Safe
    /// on a deposit, burned from it on a withdrawal. The oracle can't price
    /// them in this mock (as for a real vault share with no price route).
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Vault {
        None,
        /// The call declares the shares as its position tokens.
        Declared,
        /// The same shares move, but the call does not declare them.
        Undeclared,
        /// Declared as a position token AND as an affected token.
        DeclaredAndAffected,
        /// No shares; the accounting currency itself (priceable) is
        /// declared as the position token.
        DeclaredCurrency,
        /// No shares; the deposit pays in [`PRICED`], a token the oracle
        /// prices (1:1), declared as the position token.
        DeclaredPriced,
        /// A withdrawal that receives its full amount but also pays the
        /// lost part out of the Safe.
        PaysOut,
        /// The Safe also sends an NFT (a Transfer with no amount) that the
        /// call does not declare.
        NftOut,
        /// The deposit pays in [`ZERO_PRICED`], whose oracle price is 0.
        ZeroPriced,
        /// Declared shares the oracle CAN price ([`PRICED`]), minted on a
        /// deposit and burned on a withdrawal (the aToken shape).
        PricedShares,
        /// The Safe sends an NFT the call declares as its position token
        /// (an LP-position NFT).
        DeclaredNft,
        /// A matured redeem-queue claim: the Safe's claim ticket (an NFT of
        /// the paying contract) is burned and that contract pays the Safe.
        RedeemClaim,
        /// The same burned ticket and payout, but the claim never CALLs the
        /// queue that issued the ticket (it only STATICCALLs it).
        RedeemClaimUncalled,
        /// The deposit pays in [`PRICED`], which the call does not declare:
        /// a flow that must be priced.
        PaysPriced,
        /// A debt position (`isDebt`): + borrows (debt up by the size,
        /// the lost part never received), − repays (the size paid, the debt
        /// down by all but the lost part).
        Debt,
    }
    const PRICED: Address = Address::repeat_byte(0x5b);
    const NFT: Address = Address::repeat_byte(0x5c);
    const ZERO_PRICED: Address = Address::repeat_byte(0x5d);
    const SHARES: Address = Address::repeat_byte(0x5a);

    #[derive(Clone, Copy)]
    struct Step {
        /// Market move (bps) before this step's block.
        moved_bps: i64,
        /// + deposit, − withdrawal.
        size: i64,
        /// Value lost at the transaction, bps of its size.
        lost_bps: u64,
        /// In the same block as the previous step.
        same_block: bool,
        shape: Shape,
        vault: Vault,
    }
    fn step(moved_bps: i64, size: i64, lost_bps: u64) -> Step {
        Step {
            moved_bps,
            size,
            lost_bps,
            same_block: false,
            shape: Shape::Direct,
            vault: Vault::None,
        }
    }

    #[derive(Clone)]
    struct Act {
        block: u64,
        hash: B256,
        tx: Value,
        /// The position's value at the end of `block - 1`.
        before: U256,
        /// (log index, position, value) of each PositionManaged event.
        events: Vec<(u64, u64, U256)>,
        out: U256,
        inflow: U256,
        /// Vault shares minted to (+) or burned from (−) the Safe.
        shares: i64,
        /// The token `out` is paid in.
        out_token: Address,
        /// The Safe also sends an NFT out.
        nft_out: bool,
        /// The NFT out is a ticket of the paying contract, burned.
        nft_burn: bool,
        /// The token the shares are.
        share_token: Address,
    }

    #[derive(Clone, Copy, PartialEq)]
    enum TxLag {
        Unknown,
        NoBlock,
    }

    #[derive(Clone, Copy, PartialEq)]
    enum ValueError {
        /// The node answers: the state is not available.
        Missing,
        /// The request never got an answer: HTTP 429.
        RateLimited,
    }

    #[derive(Clone)]
    struct Mock {
        head: u64,
        now: u64,
        safe: Address,
        module: Address,
        ccy: Address,
        operators: Vec<Address>,
        logs_broken_above: u64,
        value_error: Arc<Mutex<Option<ValueError>>>,
        /// A lagging node: the transaction is unknown, or has no block yet.
        tx_lag: Arc<Mutex<Option<TxLag>>>,
        acts: Arc<Vec<Act>>,
        methods: Arc<Mutex<Vec<String>>>,
        value_reads: Arc<Mutex<Vec<(u64, Address)>>>,
        /// The oracle's price request gets no answer (HTTP 429) instead of
        /// its revert.
        oracle_unanswered: Arc<Mutex<bool>>,
        /// The oracle's price request gets a retryable JSON-RPC error whose
        /// message happens to say "revert".
        oracle_retry_error: Arc<Mutex<bool>>,
        /// The block tag of every price request.
        price_tags: Arc<Mutex<Vec<String>>>,
        /// (split, message): before any log read succeeds, a read past
        /// `split` fails (so the scan narrows to it); after one succeeded,
        /// every log read is rate limited with `message`.
        rate_limit: Arc<Mutex<Option<(u64, String)>>>,
        logs_ok: Arc<Mutex<u32>>,
        /// A node that keeps no history: every read at a past block answers
        /// "missing trie node"; only the latest state is served.
        pruned: Arc<Mutex<bool>>,
        /// What a pruned node answers for a past block: (code, message).
        pruned_reply: Arc<Mutex<(i64, String)>>,
        /// The oracle's price call reverts with this reason (revert data).
        oracle_revert_reason: Arc<Mutex<Option<String>>>,
        /// The oracle answers Infura's rate limit (-32005) WITH a data
        /// payload, over HTTP 200.
        oracle_limited_with_data: Arc<Mutex<bool>>,
        /// The oracle's price call fails with this (code, message), no data.
        oracle_error: Arc<Mutex<Option<(i64, String)>>>,
        /// The node ignores block tags: every past-block read answers with
        /// today's state (as the HyperEVM endpoints do).
        ignores_tags: Arc<Mutex<bool>>,
        /// The probe's block-1 code read gets this JSON-RPC error.
        probe_error: Arc<Mutex<Option<(i64, String)>>>,
        /// The events' `withAccountingChecks` (the module checked on chain).
        accounting_checks: Arc<Mutex<bool>>,
        /// Both position loss caps (bps), when not LIMIT_BPS.
        cap_bps: Arc<Mutex<Option<u64>>>,
        /// The number probe answers honestly, but state at a past block is
        /// today's: the position's value and the senders' nonces.
        state_today: Arc<Mutex<bool>>,
        /// The module's loss caps cannot be read.
        caps_error: Arc<Mutex<bool>>,
        /// The guardian's native balance, when not 1 ETH.
        guardian_balance: Arc<Mutex<Option<U256>>>,
    }

    fn hex_u64(v: &Value) -> u64 {
        u64::from_str_radix(v.as_str().unwrap().trim_start_matches("0x"), 16).unwrap()
    }
    fn word(v: U256) -> String {
        format!("0x{v:064x}")
    }
    fn topic(a: Address) -> String {
        format!("{:#x}", a.into_word())
    }

    async fn rpc(
        axum::extract::State(s): axum::extract::State<Mock>,
        axum::Json(req): axum::Json<Value>,
    ) -> axum::response::Response {
        let method = req["method"].as_str().unwrap();
        // The state witness: a sender's nonce at a past block. Served
        // here, and not recorded as the guardian's pause path.
        if method == "eth_getTransactionCount"
            && let Some(tag) = req["params"][1].as_str()
            && tag.starts_with("0x")
        {
            let who = req["params"][0].as_str().unwrap_or("").to_lowercase();
            let at = u64::from_str_radix(tag.trim_start_matches("0x"), 16).unwrap();
            let sent: Vec<(u64, u64)> = s
                .acts
                .iter()
                .filter(|a| a.tx["from"].as_str().map(str::to_lowercase) == Some(who.clone()))
                .map(|a| {
                    let n = u64::from_str_radix(
                        a.tx["nonce"].as_str().unwrap().trim_start_matches("0x"),
                        16,
                    )
                    .unwrap();
                    (a.block, n)
                })
                .collect();
            let today = sent.iter().map(|(_, n)| n + 1).max().unwrap_or(0);
            let count = if *s.state_today.lock().unwrap() {
                today
            } else {
                sent.iter()
                    .filter(|(b, _)| *b > at)
                    .map(|(_, n)| *n)
                    .min()
                    .unwrap_or(today)
            };
            return axum::Json(
                json!({"jsonrpc":"2.0","id":req["id"],"result":format!("0x{count:x}")}),
            )
            .into_response();
        }
        s.methods.lock().unwrap().push(method.into());
        let err = |m: &str| {
            axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":-32000,"message":m}}))
                .into_response()
        };
        let act_by_hash = |h: &Value| {
            let h: B256 = h.as_str().unwrap().parse().unwrap();
            s.acts.iter().find(|a| a.hash == h).cloned()
        };
        let result = match method {
            "eth_chainId" => json!("0x1"),
            "eth_gasPrice" => json!("0x3b9aca00"),
            "eth_getBalance" => json!(match *s.guardian_balance.lock().unwrap() {
                Some(balance) => format!("{balance:#x}"),
                None => "0xde0b6b3a7640000".into(),
            }),
            "eth_blockNumber" => json!(format!("0x{:x}", s.head)),
            // The module's code: now, and at block 1 (where it did not exist,
            // unless the node ignores the tag).
            "eth_getCode" => {
                let tag = req["params"][1].as_str().unwrap_or("latest");
                if tag != "latest"
                    && let Some((code, message)) = s.probe_error.lock().unwrap().clone()
                {
                    return axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":code,"message":message}}))
                        .into_response();
                }
                if tag == "latest" || *s.ignores_tags.lock().unwrap() {
                    json!("0x6080")
                } else {
                    json!("0x")
                }
            }
            "eth_getLogs" => {
                let f = &req["params"][0];
                let (from, to) = (hex_u64(&f["fromBlock"]), hex_u64(&f["toBlock"]));
                if to > s.logs_broken_above {
                    return err("internal error");
                }
                if let Some((split, message)) = s.rate_limit.lock().unwrap().clone() {
                    let ok = *s.logs_ok.lock().unwrap();
                    if ok > 0 {
                        return axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":429,"message":message}}))
                            .into_response();
                    }
                    if to > split {
                        return err("internal error");
                    }
                }
                *s.logs_ok.lock().unwrap() += 1;
                let mut logs = Vec::new();
                for a in s.acts.iter().filter(|a| (from..=to).contains(&a.block)) {
                    for (index, position, value) in &a.events {
                        logs.push(json!({
                            "address": format!("{:#x}", s.module),
                            "topics": [
                                format!("{:#x}", IMakinaXModule::PositionManaged::SIGNATURE_HASH),
                                word(U256::from(1)),
                                word(U256::from(u8::from(*s.accounting_checks.lock().unwrap()))),
                                word(U256::from(*position)),
                            ],
                            "data": word(*value),
                            "blockNumber": format!("0x{:x}", a.block),
                            "blockHash": format!("{:#x}", B256::repeat_byte(9)),
                            "transactionHash": format!("{:#x}", a.hash),
                            "transactionIndex": "0x0",
                            "logIndex": format!("0x{index:x}"),
                            "removed": false,
                        }));
                    }
                }
                json!(logs)
            }
            "eth_getBlockByNumber" => {
                let n = hex_u64(&req["params"][0]);
                json!({"number":format!("0x{n:x}"),"hash":format!("{:#x}",B256::repeat_byte(1)),"parentHash":format!("{:#x}",B256::repeat_byte(2)),"sha3Uncles":format!("{:#x}",B256::ZERO),"miner":format!("{:#x}",Address::ZERO),"stateRoot":format!("{:#x}",B256::ZERO),"transactionsRoot":format!("{:#x}",B256::ZERO),"receiptsRoot":format!("{:#x}",B256::ZERO),"logsBloom":format!("0x{}","00".repeat(256)),"difficulty":"0x0","gasLimit":"0x1c9c380","gasUsed":"0x0","timestamp":format!("{:#x}",s.now),"extraData":"0x","mixHash":format!("{:#x}",B256::ZERO),"nonce":"0x0000000000000000","transactions":[],"uncles":[]})
            }
            "eth_getTransactionByHash" => {
                match (act_by_hash(&req["params"][0]), *s.tx_lag.lock().unwrap()) {
                    (None, _) | (_, Some(TxLag::Unknown)) => Value::Null,
                    (Some(a), Some(TxLag::NoBlock)) => {
                        let mut tx = a.tx;
                        tx["blockNumber"] = Value::Null;
                        tx["blockHash"] = Value::Null;
                        tx["transactionIndex"] = Value::Null;
                        tx
                    }
                    (Some(a), None) => a.tx,
                }
            }
            "eth_getTransactionReceipt" => {
                let Some(a) = act_by_hash(&req["params"][0]) else {
                    return axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"result":null}))
                        .into_response();
                };
                let pool = Address::repeat_byte(0xee);
                let mut logs = Vec::new();
                let shares = U256::from(a.shares.unsigned_abs());
                let (share_from, share_to) = if a.shares >= 0 {
                    (Address::ZERO, s.safe)
                } else {
                    (s.safe, Address::ZERO)
                };
                for (token, from, to, amount) in [
                    (a.out_token, s.safe, pool, a.out),
                    (s.ccy, pool, s.safe, a.inflow),
                    (a.share_token, share_from, share_to, shares),
                ] {
                    if amount.is_zero() {
                        continue;
                    }
                    logs.push(json!({
                        "address": format!("{:#x}", token),
                        "topics": [
                            format!("{:#x}", IERC20::Transfer::SIGNATURE_HASH),
                            topic(from),
                            topic(to),
                        ],
                        "data": word(amount),
                        "blockNumber": format!("0x{:x}", a.block),
                        "blockHash": format!("{:#x}", B256::repeat_byte(9)),
                        "transactionHash": format!("{:#x}", a.hash),
                        "transactionIndex": "0x0",
                        "logIndex": format!("0x{:x}", 100 + logs.len()),
                        "removed": false,
                    }));
                }
                if a.nft_out {
                    let (nft, to) = if a.nft_burn {
                        (pool, Address::ZERO)
                    } else {
                        (NFT, pool)
                    };
                    logs.push(json!({
                        "address": format!("{:#x}", nft),
                        "topics": [
                            format!("{:#x}", IERC20::Transfer::SIGNATURE_HASH),
                            topic(s.safe),
                            topic(to),
                            word(U256::from(9)),
                        ],
                        "data": "0x",
                        "blockNumber": format!("0x{:x}", a.block),
                        "blockHash": format!("{:#x}", B256::repeat_byte(9)),
                        "transactionHash": format!("{:#x}", a.hash),
                        "transactionIndex": "0x0",
                        "logIndex": format!("0x{:x}", 100 + logs.len()),
                        "removed": false,
                    }));
                }
                json!({
                    "transactionHash": format!("{:#x}", a.hash),
                    "transactionIndex": "0x0",
                    "blockHash": format!("{:#x}", B256::repeat_byte(9)),
                    "blockNumber": format!("0x{:x}", a.block),
                    "from": format!("{:#x}", Address::ZERO),
                    "to": format!("{:#x}", s.module),
                    "cumulativeGasUsed": "0x5208",
                    "gasUsed": "0x5208",
                    "effectiveGasPrice": "0x1",
                    "contractAddress": null,
                    "logs": logs,
                    "logsBloom": format!("0x{}", "00".repeat(256)),
                    "type": "0x2",
                    "status": "0x1",
                })
            }
            "eth_call" => {
                let call = &req["params"][0];
                // The block-tag probe: init code returning block.number, at
                // the block before the head. Served even by a pruned node.
                if call["to"].is_null() {
                    if let Some((code, message)) = s.probe_error.lock().unwrap().clone() {
                        return axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":code,"message":message}}))
                            .into_response();
                    }
                    let asked = hex_u64(&req["params"][1]);
                    let n = if *s.ignores_tags.lock().unwrap() {
                        s.head
                    } else {
                        asked
                    };
                    return axum::Json(
                        json!({"jsonrpc":"2.0","id":req["id"],"result":word(U256::from(n))}),
                    )
                    .into_response();
                }
                // The poll's own reads in one Multicall3 batch.
                if crate::mock_multicall::is_batch(call) {
                    let input: Bytes = call["input"]
                        .as_str()
                        .or_else(|| call["data"].as_str())
                        .unwrap()
                        .parse()
                        .unwrap();
                    let result = crate::mock_multicall::answer(&input, |c| {
                        let is = |sig: &str| c[..4] == alloy::primitives::keccak256(sig)[..4];
                        Some(
                            if is("isModuleEnabled(address)") || is("isGuardian(address)") {
                                U256::from(1)
                            } else if is("accountingCurrency()") {
                                U256::from_be_slice(s.ccy.as_slice())
                            } else if is("paused()") {
                                U256::ZERO
                            } else if is("instrCooldownDuration()") {
                                U256::from(60)
                            } else if is("getEthBalance(address)") {
                                s.guardian_balance
                                    .lock()
                                    .unwrap()
                                    .unwrap_or(U256::from(1_000_000_000_000_000_000u128))
                            } else {
                                panic!("unexpected read in a batch")
                            },
                        )
                    });
                    return axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result}))
                        .into_response();
                }
                if *s.pruned.lock().unwrap()
                    && req["params"][1]
                        .as_str()
                        .is_some_and(|t| t.starts_with("0x"))
                {
                    let (code, message) = s.pruned_reply.lock().unwrap().clone();
                    return axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":code,"message":message}}))
                        .into_response();
                }
                let input: Bytes = call["input"]
                    .as_str()
                    .or_else(|| call["data"].as_str())
                    .unwrap()
                    .parse()
                    .unwrap();
                let is = |sig: &str| input[..4] == alloy::primitives::keccak256(sig)[..4];
                let pinned = || {
                    let tag = req["params"][1].as_str().unwrap();
                    assert!(tag.starts_with("0x"), "a pinned block, never {tag}");
                    let at = hex_u64(&req["params"][1]);
                    assert!(at < s.head, "never read at the head");
                    at
                };
                if input[..4] == IMakinaXModule::accountForPositionCall::SELECTOR {
                    let at = pinned();
                    let from: Address = call["from"].as_str().unwrap().parse().unwrap();
                    s.value_reads.lock().unwrap().push((at, from));
                    match *s.value_error.lock().unwrap() {
                        Some(ValueError::Missing) => return err("missing trie node"),
                        Some(ValueError::RateLimited) => {
                            return (axum::http::StatusCode::TOO_MANY_REQUESTS, "slow down")
                                .into_response();
                        }
                        None => (),
                    }
                    if *s.ignores_tags.lock().unwrap() || *s.state_today.lock().unwrap() {
                        // Today's value, whatever block was asked.
                        let now = s.acts.last().and_then(|a| a.events.last()).map(|e| e.2);
                        return axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"result":word(now.unwrap_or_default())}))
                            .into_response();
                    }
                    let Some(a) = s.acts.iter().find(|a| a.block == at + 1) else {
                        return err("no state at that block in this mock");
                    };
                    json!(word(a.before))
                } else if is("getReferencePrice(address)") {
                    s.price_tags
                        .lock()
                        .unwrap()
                        .push(req["params"][1].as_str().unwrap_or("").to_string());
                    // No price route for any token in this mock: the module
                    // oracle's own revert, with its error data.
                    if *s.oracle_unanswered.lock().unwrap() {
                        return (axum::http::StatusCode::TOO_MANY_REQUESTS, "slow down")
                            .into_response();
                    }
                    if let Some((code, message)) = s.oracle_error.lock().unwrap().clone() {
                        return axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":code,"message":message}}))
                            .into_response();
                    }
                    if *s.oracle_limited_with_data.lock().unwrap() {
                        return axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"error":{
                            "code":-32005,
                            "message":"project rate limit",
                            "data":{"rate":{"backoff_seconds":1}},
                        }}))
                        .into_response();
                    }
                    if let Some(reason) = s.oracle_revert_reason.lock().unwrap().clone() {
                        use alloy::sol_types::SolError as _;
                        let data = alloy::sol_types::Revert {
                            reason: reason.clone(),
                        }
                        .abi_encode();
                        return axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"error":{
                            "code":3,
                            "message":format!("execution reverted: {reason}"),
                            "data":format!("0x{}", alloy::hex::encode(data)),
                        }}))
                        .into_response();
                    }
                    if *s.oracle_retry_error.lock().unwrap() {
                        return axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":429,"message":"rate limited, revert to fewer requests"}}))
                            .into_response();
                    }
                    if Address::from_slice(&input[16..36]) == ZERO_PRICED {
                        return axum::Json(
                            json!({"jsonrpc":"2.0","id":req["id"],"result":word(U256::ZERO)}),
                        )
                        .into_response();
                    }
                    if Address::from_slice(&input[16..36]) == PRICED {
                        return axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"result":word(U256::from(1_000_000u64))}))
                            .into_response();
                    }
                    let data = format!(
                        "0x{}",
                        alloy::hex::encode(
                            &alloy::primitives::keccak256("PriceFeedRouteNotRegistered(address)")
                                [..4]
                        )
                    );
                    return axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":3,"message":"execution reverted","data":data}}))
                        .into_response();
                } else if is("isOperator(address)") {
                    pinned();
                    let who = Address::from_slice(&input[16..36]);
                    json!(word(U256::from(u8::from(s.operators.contains(&who)))))
                } else {
                    let n = if is("isModuleEnabled(address)") || is("isGuardian(address)") {
                        U256::from(1)
                    } else if is("accountingCurrency()") {
                        U256::from_be_slice(s.ccy.as_slice())
                    } else if is("paused()") {
                        U256::ZERO
                    } else if is("instrCooldownDuration()") {
                        U256::from(60)
                    } else if is("decimals()") {
                        U256::from(6)
                    } else if (is("maxPositionIncreaseLossBps()")
                        || is("maxPositionDecreaseLossBps()"))
                        && *s.caps_error.lock().unwrap()
                    {
                        return err("internal error");
                    } else if is("maxPositionIncreaseLossBps()")
                        || is("maxPositionDecreaseLossBps()")
                    {
                        U256::from(s.cap_bps.lock().unwrap().unwrap_or(LIMIT_BPS))
                    } else if is("maxSwapLossBps()") {
                        U256::from(LIMIT_BPS)
                    } else {
                        return err("unexpected call");
                    };
                    json!(word(n))
                }
            }
            // Anything else (the guardian's nonce, fees, a send) is the pause
            // path: recorded, and refused so nothing is broadcast.
            _ => return err("not served by this mock"),
        };
        axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result})).into_response()
    }

    fn instruction(position: u64, commands: usize) -> IMakinaXModule::Instruction {
        IMakinaXModule::Instruction {
            positionId: U256::from(position),
            isDebt: false,
            groupId: U256::ZERO,
            instructionType: 1,
            affectedTokens: vec![],
            positionTokens: vec![],
            commands: vec![B256::repeat_byte(1); commands],
            state: vec![Bytes::new()],
            stateBitmap: 0,
            merkleProof: vec![],
        }
    }

    fn actions(
        signers: &[PrivateKeySigner],
        module: Address,
        ccy: Address,
        steps: &[Step],
    ) -> Vec<Act> {
        let mut value = U256::from(START);
        let mut acts: Vec<Act> = Vec::new();
        let mut block = 100u64;
        let mut before = value;
        let mut next_index = 0u64;
        for (i, s) in steps.iter().enumerate() {
            if !s.same_block {
                block += 2;
                next_index = 0;
                value = value * U256::from((10_000 + s.moved_bps) as u64) / U256::from(10_000u64);
                before = value;
            }
            let amount = U256::from(s.size.unsigned_abs());
            let lost = amount * U256::from(s.lost_bps) / U256::from(10_000u64);
            let (after, out, inflow) = if s.vault == Vault::Debt && s.size >= 0 {
                (value + amount, U256::ZERO, amount - lost)
            } else if s.vault == Vault::Debt {
                (value - amount + lost, amount, U256::ZERO)
            } else if s.size >= 0 {
                (value + amount - lost, amount, U256::ZERO)
            } else if s.vault == Vault::PaysOut {
                (value - amount, lost, amount)
            } else {
                (value - amount, U256::ZERO, amount - lost)
            };
            let (managed, accounted) = match s.shape {
                Shape::Mismatched => (POSITION, POSITION + 1),
                Shape::OtherPosition => (POSITION + 1, POSITION + 1),
                _ => (POSITION, POSITION),
            };
            let input: Bytes = if matches!(s.shape, Shape::Batched | Shape::BatchWithUnseen) {
                Bytes::from(vec![0xab; 100])
            } else {
                let mut mgmt = instruction(managed, 2);
                let mut acct = instruction(accounted, 1);
                if s.vault == Vault::Debt {
                    mgmt.isDebt = true;
                    acct.isDebt = true;
                }
                if matches!(s.vault, Vault::Declared | Vault::DeclaredAndAffected) {
                    mgmt.positionTokens = vec![SHARES];
                    acct.positionTokens = vec![SHARES];
                }
                if s.vault == Vault::PricedShares {
                    mgmt.positionTokens = vec![PRICED];
                    acct.positionTokens = vec![PRICED];
                }
                if s.vault == Vault::DeclaredNft {
                    acct.positionTokens = vec![NFT];
                }
                if s.vault == Vault::RedeemClaim {
                    // The claim CALLs the queue that issued the ticket
                    // (claimAssets), so the queue is the call's issuer.
                    let mut word = [0u8; 32];
                    word[..4].copy_from_slice(&[0x66, 0x16, 0x03, 0xe0]);
                    word[4] = 0x01;
                    word[5..12].fill(0xff);
                    word[12..].copy_from_slice(Address::repeat_byte(0xee).as_slice());
                    mgmt.commands = vec![B256::from(word)];
                }
                if s.vault == Vault::RedeemClaimUncalled {
                    // Only a read of the queue: a STATICCALL is not a call.
                    let mut word = [0u8; 32];
                    word[..4].copy_from_slice(&[0x66, 0x16, 0x03, 0xe0]);
                    word[4] = 0x02;
                    word[5..12].fill(0xff);
                    word[12..].copy_from_slice(Address::repeat_byte(0xee).as_slice());
                    mgmt.commands = vec![B256::from(word)];
                }
                // As in Orbit's instructions, the currency deposited or
                // withdrawn is an affected token (the module checks it on
                // chain), unless it is the declared position itself.
                if s.vault != Vault::DeclaredCurrency {
                    mgmt.affectedTokens = vec![ccy];
                }
                if s.vault == Vault::DeclaredAndAffected {
                    mgmt.affectedTokens = vec![ccy, SHARES];
                }
                if s.vault == Vault::DeclaredCurrency {
                    mgmt.positionTokens = vec![ccy];
                    acct.positionTokens = vec![ccy];
                }
                if s.vault == Vault::DeclaredPriced {
                    mgmt.positionTokens = vec![PRICED];
                    acct.positionTokens = vec![PRICED];
                }
                let mut data = IMakinaXModule::managePositionCall { mgmt, acct }.abi_encode();
                if s.shape == Shape::TrailingBytes {
                    data.extend_from_slice(&[0xde; 32]);
                }
                data.into()
            };
            let signer = if s.shape == Shape::NotOperator {
                &signers[2]
            } else {
                &signers[i % 2]
            };
            let mut tx = TxEip1559 {
                chain_id: 1,
                nonce: i as u64,
                gas_limit: 1_000_000,
                max_fee_per_gas: 1,
                max_priority_fee_per_gas: 1,
                to: TxKind::Call(if s.shape == Shape::NotToModule {
                    Address::repeat_byte(0x77)
                } else {
                    module
                }),
                value: U256::ZERO,
                access_list: Default::default(),
                input,
            };
            let sig = signer.sign_transaction_sync(&mut tx).unwrap();
            let envelope: TxEnvelope = tx.into_signed(sig).into();
            let hash = *envelope.tx_hash();
            let rpc_tx = alloy::rpc::types::Transaction {
                inner: alloy::consensus::transaction::Recovered::new_unchecked(
                    envelope,
                    signer.address(),
                ),
                block_hash: Some(B256::repeat_byte(9)),
                block_number: Some(if s.shape == Shape::WrongBlock {
                    block + 1
                } else {
                    block
                }),
                transaction_index: Some(0),
                effective_gas_price: Some(1),
            };
            let mut events = Vec::new();
            if s.shape == Shape::BatchWithUnseen {
                events.push((next_index, POSITION + 5, U256::from(START)));
                next_index += 1;
            }
            if s.shape == Shape::TwoEvents {
                let mid = (value + after) / U256::from(2);
                events.push((next_index, POSITION, mid));
                next_index += 1;
            }
            events.push((next_index, POSITION, after));
            next_index += 1;
            acts.push(Act {
                block,
                hash,
                tx: serde_json::to_value(rpc_tx).unwrap(),
                before,
                events,
                out,
                inflow,
                out_token: match s.vault {
                    Vault::DeclaredPriced | Vault::PaysPriced => PRICED,
                    Vault::ZeroPriced => ZERO_PRICED,
                    _ => ccy,
                },
                nft_out: matches!(
                    s.vault,
                    Vault::NftOut
                        | Vault::DeclaredNft
                        | Vault::RedeemClaim
                        | Vault::RedeemClaimUncalled
                ),
                nft_burn: matches!(s.vault, Vault::RedeemClaim | Vault::RedeemClaimUncalled),
                share_token: if s.vault == Vault::PricedShares {
                    PRICED
                } else {
                    SHARES
                },
                shares: if matches!(
                    s.vault,
                    Vault::None
                        | Vault::DeclaredCurrency
                        | Vault::DeclaredPriced
                        | Vault::PaysPriced
                        | Vault::PaysOut
                        | Vault::NftOut
                        | Vault::ZeroPriced
                        | Vault::DeclaredNft
                        | Vault::RedeemClaim
                        | Vault::RedeemClaimUncalled
                        | Vault::Debt
                ) {
                    0
                } else {
                    s.size
                },
            });
            value = after;
        }
        acts
    }

    struct Harness {
        dir: tempfile::TempDir,
        scope: orbit_mcp::watchdog_runtime::Scope,
        machine: MachineEntry,
        cfg: WatchdogConfig,
        mock: Mock,
        operators: Vec<Address>,
        server: tokio::task::JoinHandle<()>,
    }
    impl Drop for Harness {
        fn drop(&mut self) {
            self.server.abort();
        }
    }

    /// `seen`: the position was seen before (at the starting value).
    async fn harness(steps: &[Step], seen: bool, head: Option<u64>) -> Harness {
        harness_aged(steps, seen, head, 0).await
    }

    /// `age_s`: how long ago the actions' blocks were mined.
    async fn harness_aged(steps: &[Step], seen: bool, head: Option<u64>, age_s: u64) -> Harness {
        harness_in(steps, seen, head, age_s, Address::repeat_byte(0x13)).await
    }

    /// `ccy`: the module's accounting currency.
    async fn harness_in(
        steps: &[Step],
        seen: bool,
        head: Option<u64>,
        age_s: u64,
        ccy: Address,
    ) -> Harness {
        let signers: Vec<PrivateKeySigner> = (0..3).map(|_| PrivateKeySigner::random()).collect();
        let (safe, module) = (Address::repeat_byte(0x11), Address::repeat_byte(0x12));
        let acts = actions(&signers, module, ccy, steps);
        let operators = vec![signers[0].address(), signers[1].address()];
        let mock = Mock {
            head: head.unwrap_or(acts.last().unwrap().block + 1),
            now: chrono::Utc::now().timestamp() as u64 - age_s,
            safe,
            module,
            ccy,
            operators: operators.clone(),
            logs_broken_above: u64::MAX,
            value_error: Arc::new(Mutex::new(None)),
            tx_lag: Arc::new(Mutex::new(None)),
            acts: Arc::new(acts),
            methods: Arc::new(Mutex::new(Vec::new())),
            value_reads: Arc::new(Mutex::new(Vec::new())),
            oracle_unanswered: Arc::new(Mutex::new(false)),
            oracle_retry_error: Arc::new(Mutex::new(false)),
            price_tags: Arc::new(Mutex::new(Vec::new())),
            rate_limit: Arc::new(Mutex::new(None)),
            logs_ok: Arc::new(Mutex::new(0)),
            pruned: Arc::new(Mutex::new(false)),
            pruned_reply: Arc::new(Mutex::new((-32000, "missing trie node".into()))),
            oracle_revert_reason: Arc::new(Mutex::new(None)),
            oracle_limited_with_data: Arc::new(Mutex::new(false)),
            oracle_error: Arc::new(Mutex::new(None)),
            ignores_tags: Arc::new(Mutex::new(false)),
            probe_error: Arc::new(Mutex::new(None)),
            accounting_checks: Arc::new(Mutex::new(true)),
            cap_bps: Arc::new(Mutex::new(None)),
            state_today: Arc::new(Mutex::new(false)),
            caps_error: Arc::new(Mutex::new(false)),
            guardian_balance: Arc::new(Mutex::new(None)),
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = crate::mock_rpc_url(&listener);
        let app = axum::Router::new()
            .route("/{mock}", axum::routing::post(rpc))
            .with_state(mock.clone());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let dir = tempfile::tempdir().unwrap();
        let scope = orbit_mcp::watchdog_runtime::Scope {
            chain_id: 1,
            safe,
            module,
            guardian: Address::repeat_byte(0x14),
        };
        let position_values = if seen {
            HashMap::from([(POSITION.to_string(), U256::from(START))])
        } else {
            HashMap::new()
        };
        save_checkpoint(
            dir.path(),
            &scope,
            &MachineState {
                cursor_block: 100,
                observations: Vec::new(),
                position_values,
                cooldown_s: 60,
                acct_ccy: ccy,
                max_window_loss_raw: None,
                paused_notified: false,
                pending_trip: None,
                pause_attempt: None,
                pending_measures: Vec::new(),
                scan_not_before_ms: None,
                scan_span: None,
                priced_late: Vec::new(),
                no_history: false,
                rpc_endpoints: Vec::new(),
                module_caps: None,
                unbounded_caps: None,
                position_debt: HashMap::new(),
                unserved: None,
                skipped: None,
                earlier_skipped: Vec::new(),
                read_to_head_unix: None,
                hl: Default::default(),
            },
        )
        .unwrap();
        let machine = MachineEntry {
            chain: "mainnet".into(),
            safe,
            module,
        };
        let cfg = WatchdogConfig {
            rpc_urls: BTreeMap::from([(
                "mainnet".into(),
                serde_json::from_value(json!(endpoint)).unwrap(),
            )]),
            state_dir: Some(dir.path().to_owned()),
            machines: BTreeMap::from([("test".into(), machine.clone())]),
            guardian: orbit_mcp::settings::SignerConfig::Unsigned,
            circuit_breaker: Default::default(),
            max_window_loss: None,
            max_cycles: None,
            poll_interval_s: 1,
            webhook_url: None,
            supervisor: None,
        };
        Harness {
            dir,
            scope,
            machine,
            cfg,
            mock,
            operators,
            server,
        }
    }

    impl Harness {
        /// One poll from the saved checkpoint, as after a restart.
        async fn poll(&self) -> (eyre::Result<()>, MachineState) {
            let wallet = EthereumWallet::from(PrivateKeySigner::random());
            let mut states = BTreeMap::new();
            let result = poll_machine(
                &self.cfg,
                self.dir.path(),
                "test",
                &self.machine,
                &wallet,
                self.scope.guardian,
                &mut states,
            )
            .await;
            (
                result,
                load_checkpoint(self.dir.path(), &self.scope)
                    .unwrap()
                    .unwrap(),
            )
        }
        fn pause_attempted(&self) -> bool {
            self.mock
                .methods
                .lock()
                .unwrap()
                .iter()
                .any(|m| m == "eth_getTransactionCount" || m.starts_with("eth_send"))
        }
        fn head(&self) -> u64 {
            self.mock.head
        }
    }

    /// The market moves ±1.5% between actions that cost nothing at their
    /// own transactions. Against the last seen value each fall reads as a
    /// 1.5% loss on a 50 bps limit (three strikes); against the value just
    /// before each transaction there is no loss at all.
    #[tokio::test]
    async fn price_moves_between_actions_are_not_loss_and_never_pause() {
        let h = harness(
            &[
                step(0, SIZE, 0),
                step(-150, -SIZE, 0),
                step(150, SIZE, 0),
                step(-150, SIZE, 0),
                step(-150, -SIZE, 0),
            ],
            false,
            None,
        )
        .await;
        let (result, saved) = h.poll().await;
        result.expect("a clean poll");
        assert!(saved.pending_trip.is_none(), "no trip");
        assert!(!h.pause_attempted(), "no pause");
        assert_eq!(saved.cursor_block, h.head());
        assert_eq!(
            saved.observations.len(),
            5,
            "every action measured, the first too"
        );
        for obs in &saved.observations {
            assert!(
                obs.realized_loss_raw.is_zero(),
                "{} lost {}",
                obs.ref_id,
                obs.realized_loss_raw
            );
            assert!(!obs.max_allowed_loss_raw.is_zero());
        }
        // Read at block - 1, as the operator that sent each transaction.
        let reads = h.mock.value_reads.lock().unwrap().clone();
        let at: Vec<u64> = reads.iter().map(|r| r.0).collect();
        assert_eq!(at, vec![101, 103, 105, 107, 109]);
        for (i, (_, from)) in reads.iter().enumerate() {
            assert_eq!(*from, h.operators[i % 2]);
        }
    }

    /// A real loss at each transaction (10% on a 50 bps limit) trips and
    /// pauses, even while the market rises 1.5% between actions — which
    /// against the last seen value would have hidden the loss.
    #[tokio::test]
    async fn a_real_loss_at_the_transaction_trips_even_when_the_market_rises() {
        let h = harness(
            &[
                step(0, SIZE, 1_000),
                step(150, SIZE, 1_000),
                step(150, SIZE, 1_000),
            ],
            false,
            None,
        )
        .await;
        let (result, saved) = h.poll().await;
        let evidence = saved.pending_trip.as_ref().expect("tripped");
        assert_eq!(evidence.actions.len(), 3, "the first action counts too");
        for obs in &evidence.actions {
            assert_eq!(obs.realized_loss_raw, U256::from(SIZE / 10));
            assert_eq!(obs.max_allowed_loss_raw, U256::from(SIZE / 200));
        }
        assert!(h.pause_attempted());
        assert!(result.is_err());
    }

    /// A transaction Orbit never sends can't switch the check off. It is
    /// measured against the last value seen (one observation per transaction),
    /// conservatively (no rise since then is credited), alerted, and a run of
    /// real losses still trips.
    #[tokio::test]
    async fn anomalies_fail_closed_against_the_last_seen_value() {
        for shape in [
            Shape::NotToModule,
            Shape::Batched,
            Shape::Mismatched,
            Shape::OtherPosition,
            Shape::TwoEvents,
            Shape::BatchWithUnseen,
            Shape::WrongBlock,
            Shape::NotOperator,
            Shape::TrailingBytes,
        ] {
            let lossy = Step {
                shape,
                ..step(0, SIZE, 1_000)
            };
            let h = harness(&[lossy, lossy, lossy], true, None).await;
            let (result, saved) = h.poll().await;
            assert_eq!(saved.cursor_block, h.head(), "{shape:?}");
            assert_eq!(
                saved.observations.len(),
                3,
                "{shape:?}: one per transaction"
            );
            for obs in &saved.observations {
                assert_eq!(obs.kind, "anomalous", "{shape:?}");
                // Conservative. A rise since the last sighting
                // is never credited, so a deposit counts its whole outflow.
                assert_eq!(obs.realized_loss_raw, U256::from(SIZE), "{shape:?}");
            }
            assert!(saved.pending_trip.is_some(), "{shape:?}: tripped");
            assert!(h.pause_attempted(), "{shape:?}");
            assert!(result.is_err(), "{shape:?}");
        }
        // Never seen before: nothing to compare with — alerted, not vouched.
        let odd = Step {
            shape: Shape::Batched,
            ..step(0, SIZE, 0)
        };
        let h = harness(&[odd], false, None).await;
        let (result, saved) = h.poll().await;
        assert_eq!(saved.observations.len(), 1);
        assert_eq!(saved.observations[0].kind, "anomalous");
        let error = result.expect_err("not vouched").to_string();
        assert!(
            error.contains("not sent the way Orbit sends them"),
            "{error}"
        );
        assert!(!h.pause_attempted());
    }

    /// A second action on the same position in the same block starts
    /// from the first one's event value, not from the block before both.
    #[tokio::test]
    async fn a_second_action_in_the_same_block_starts_from_the_first() {
        // Withdraw, then deposit, both clean: no loss on either.
        let h = harness(
            &[
                step(0, -SIZE, 0),
                Step {
                    same_block: true,
                    ..step(0, SIZE, 0)
                },
            ],
            false,
            None,
        )
        .await;
        let (result, saved) = h.poll().await;
        result.expect("a clean poll");
        assert_eq!(saved.observations.len(), 2);
        for obs in &saved.observations {
            assert!(obs.realized_loss_raw.is_zero(), "{}", obs.realized_loss_raw);
        }
        // Deposit, then a withdrawal losing 10%: that loss is counted.
        let h = harness(
            &[
                step(0, SIZE, 0),
                Step {
                    same_block: true,
                    ..step(0, -SIZE, 1_000)
                },
            ],
            false,
            None,
        )
        .await;
        let (_, saved) = h.poll().await;
        assert_eq!(saved.observations.len(), 2);
        assert!(saved.observations[0].realized_loss_raw.is_zero());
        assert_eq!(saved.observations[1].kind, "decrease");
        assert_eq!(
            saved.observations[1].realized_loss_raw,
            U256::from(SIZE / 10)
        );
    }

    /// A read that got no answer (rate limit) is retried, never skipped: the
    /// action waits (the scan goes on) until it is measured.
    #[tokio::test]
    async fn a_rate_limited_value_read_is_retried_not_skipped() {
        let h = harness(&[step(0, SIZE, 1_000)], false, None).await;
        *h.mock.value_error.lock().unwrap() = Some(ValueError::RateLimited);
        let (result, saved) = h.poll().await;
        assert!(result.is_err());
        // It waits on its own; the scan goes on.
        assert_eq!(saved.cursor_block, h.head());
        assert_eq!(saved.pending_measures.len(), 1, "never skipped");
        assert!(saved.observations.is_empty());
        *h.mock.value_error.lock().unwrap() = None;
        let (_, saved) = h.poll().await;
        assert_eq!(saved.cursor_block, h.head());
        assert_eq!(saved.observations.len(), 1);
        assert_eq!(
            saved.observations[0].realized_loss_raw,
            U256::from(SIZE / 10)
        );
    }

    /// State the node says it doesn't have is read again on later polls
    /// (the scan moves on); measured exactly once it can be read.
    #[tokio::test]
    async fn missing_state_is_measured_again_on_a_later_poll() {
        let h = harness(&[step(0, SIZE, 1_000), step(150, SIZE, 1_000)], true, None).await;
        *h.mock.value_error.lock().unwrap() = Some(ValueError::Missing);
        let (result, saved) = h.poll().await;
        assert_eq!(saved.cursor_block, h.head(), "the scan is not stuck on it");
        assert!(saved.observations.is_empty(), "nothing guessed");
        assert_eq!(saved.pending_measures.len(), 2);
        let error = result.expect_err("not vouched while waiting").to_string();
        assert!(error.contains("waiting to be checked again"), "{error}");
        *h.mock.value_error.lock().unwrap() = None;
        let (_, saved) = h.poll().await;
        assert!(saved.pending_measures.is_empty());
        assert_eq!(saved.observations.len(), 2);
        for obs in &saved.observations {
            assert_eq!(
                obs.realized_loss_raw,
                U256::from(SIZE / 10),
                "exact, not stale"
            );
        }
    }

    /// State that stays unserved, on an action the module did not check on
    /// chain, is never settled against the last value seen with today's prices.
    /// It waits, the scope unhealthy, nothing guessed.
    #[tokio::test]
    async fn unreadable_state_is_never_settled_against_a_stale_value() {
        let lossy = step(0, SIZE, 1_000);
        let h = harness(&[lossy, lossy, lossy], true, None).await;
        *h.mock.value_error.lock().unwrap() = Some(ValueError::Missing);
        *h.mock.accounting_checks.lock().unwrap() = false;
        for _ in 0..2 * REMEASURE_TRIES {
            let (result, _) = h.poll().await;
            assert!(result.is_err(), "unhealthy while it waits");
        }
        let saved = load_checkpoint(h.dir.path(), &h.scope).unwrap().unwrap();
        assert_eq!(saved.pending_measures.len(), 3, "still waiting");
        assert!(saved.observations.is_empty(), "never settled");
        assert!(saved.pending_trip.is_none());
    }

    /// Market drift since the last sighting never hides a loss
    /// nor invents one on the watchdog path. On a node that does not serve
    /// the state before, an action the module did not check waits; it is
    /// never compared with the last value seen at today's prices.
    #[tokio::test]
    async fn drift_since_the_last_sighting_never_settles_an_action() {
        // Drift up 15% hides a 10% loss; drift down 15% makes a clean
        // deposit look like a loss.
        for (moved, lost) in [(1_500, 1_000), (-1_500, 0)] {
            let h = harness(&[step(moved, SIZE, lost)], true, None).await;
            *h.mock.value_error.lock().unwrap() = Some(ValueError::Missing);
            *h.mock.accounting_checks.lock().unwrap() = false;
            for _ in 0..2 * REMEASURE_TRIES {
                let _ = h.poll().await;
            }
            let saved = load_checkpoint(h.dir.path(), &h.scope).unwrap().unwrap();
            assert!(
                saved.observations.is_empty(),
                "moved {moved}: {:?}",
                saved
                    .observations
                    .iter()
                    .map(|o| (o.kind.clone(), o.realized_loss_raw))
                    .collect::<Vec<_>>()
            );
            assert_eq!(saved.pending_measures.len(), 1, "waits, unmeasured");
        }
    }

    /// An action that cannot be valued is never a zero loss. It counts as a
    /// bleeding action toward the trip, so three unvaluable actions pause the
    /// Safe just as three losing ones do.
    #[tokio::test]
    async fn unvaluable_actions_trip_like_losing_ones() {
        let nft = Step {
            vault: Vault::NftOut,
            ..step(0, SIZE, 0)
        };
        let h = harness(&[nft, nft, nft], true, None).await;
        let (_, saved) = h.poll().await;
        assert_eq!(saved.observations.len(), 3);
        assert!(saved.observations.iter().all(|o| o.kind == "unvalued"));
        assert!(saved.pending_trip.is_some(), "tripped");
        assert!(h.pause_attempted());
    }

    /// The executed-call exemption follows every
    /// identity check, the operator included. A second action in the same
    /// block (which takes its value before from the first event) sent by a
    /// non-operator gets no exemption: its share burn is counted, so the
    /// action cannot be valued, never measured with the shares left out.
    #[tokio::test]
    async fn no_exemption_before_every_identity_check() {
        let h = harness(
            &[
                step(0, SIZE, 0),
                Step {
                    same_block: true,
                    shape: Shape::NotOperator,
                    vault: Vault::Declared,
                    ..step(0, -SIZE, 0)
                },
            ],
            true,
            None,
        )
        .await;
        let (_, saved) = h.poll().await;
        assert_eq!(
            saved.observations.len(),
            2,
            "{:?}",
            saved
                .observations
                .iter()
                .map(|o| o.kind.clone())
                .collect::<Vec<_>>()
        );
        assert_eq!(saved.observations[1].kind, "unvalued");
    }

    /// Back-date the saved stall and pending-measure clocks past the bound,
    /// as if the provider had kept failing that long.
    fn age_past_the_bound(h: &Harness) {
        let mut st = load_checkpoint(h.dir.path(), &h.scope).unwrap().unwrap();
        let past = chrono::Utc::now().timestamp_millis() - wait_bound_ms(&h.cfg) - 1;
        for p in &mut st.pending_measures {
            p.since_ms = Some(past);
        }
        save_checkpoint(h.dir.path(), &h.scope, &st).unwrap();
    }

    /// A node that never returns the transaction never settles it against a
    /// stale value either: it waits (unhealthy, alerted past the bound), and
    /// nothing is guessed.
    #[tokio::test]
    async fn a_provider_that_always_lags_never_settles_the_action() {
        let lossy = step(0, SIZE, 1_000);
        let h = harness(&[lossy, lossy, lossy], true, None).await;
        *h.mock.tx_lag.lock().unwrap() = Some(TxLag::Unknown);
        for _ in 0..2 * REMEASURE_TRIES {
            let (result, _) = h.poll().await;
            assert!(result.is_err(), "unhealthy");
        }
        let saved = load_checkpoint(h.dir.path(), &h.scope).unwrap().unwrap();
        assert_eq!(saved.pending_measures.len(), 3);
        assert!(saved.observations.is_empty());
    }

    /// A node that keeps no history (a pruned RPC, a restart after its ~128
    /// blocks) does not serve the state before the action. The module's
    /// on-chain check then stands (never the last value seen at today's
    /// prices). Three clean deposits never pause.
    #[tokio::test]
    async fn a_pruned_provider_prices_late_and_never_pauses() {
        let deposit = step(0, SIZE, 0);
        let h = harness(&[deposit, deposit, deposit], true, None).await;
        *h.mock.pruned.lock().unwrap() = true;
        for _ in 0..REMEASURE_TRIES + 2 {
            let _ = h.poll().await;
        }
        let saved = load_checkpoint(h.dir.path(), &h.scope).unwrap().unwrap();
        assert!(
            saved.pending_trip.is_none(),
            "{:?}",
            saved
                .observations
                .iter()
                .map(|o| o.kind.clone())
                .collect::<Vec<_>>()
        );
        assert!(!h.pause_attempted());
        assert!(saved.pending_measures.is_empty());
        assert_eq!(saved.observations.len(), 3);
        for o in &saved.observations {
            assert_eq!(o.kind, orbit_mcp::chain::block_tags::CHECKED_ON_CHAIN);
            assert_eq!(o.realized_loss_raw, U256::ZERO);
        }
    }

    /// A provider that does not answer never counts toward a
    /// pause, however long it lasts. Each action waits on its own (counted,
    /// shown, the scope unhealthy) while the scan goes on, and is measured
    /// once the provider answers. A throttled aToken withdrawal never has its
    /// burn counted.
    #[tokio::test]
    async fn a_throttling_provider_never_pauses_and_shows_unhealthy() {
        let deposit = Step {
            vault: Vault::PaysPriced,
            ..step(0, SIZE, 0)
        };
        let withdrawal = Step {
            vault: Vault::PricedShares,
            ..step(0, -SIZE, 0)
        };
        for (steps, prices) in [([deposit; 3], true), ([withdrawal; 3], false)] {
            let h = harness(&steps, true, None).await;
            if prices {
                *h.mock.oracle_unanswered.lock().unwrap() = true;
            } else {
                *h.mock.value_error.lock().unwrap() = Some(ValueError::RateLimited);
            }
            for _ in 0..3 {
                let (result, _) = h.poll().await;
                let error = result.expect_err("unhealthy").to_string();
                assert!(error.contains("waiting"), "{error}");
                age_past_the_bound(&h);
            }
            let (result, saved) = h.poll().await;
            let error = result.expect_err("still unhealthy").to_string();
            assert!(
                error.contains("no answer from the RPC"),
                "the owner is told: {error}"
            );
            assert!(
                saved.pending_trip.is_none(),
                "prices={prices}: {:?}",
                saved
                    .observations
                    .iter()
                    .map(|o| (o.kind.clone(), o.realized_loss_raw))
                    .collect::<Vec<_>>()
            );
            assert!(!h.pause_attempted(), "prices={prices}");
            assert_eq!(saved.cursor_block, h.head(), "the scan went on");
            assert_eq!(saved.pending_measures.len(), 3, "prices={prices}");
            assert!(saved.observations.is_empty(), "prices={prices}");
            // The provider answers again: measured, no loss.
            *h.mock.oracle_unanswered.lock().unwrap() = false;
            *h.mock.value_error.lock().unwrap() = None;
            let (_, saved) = h.poll().await;
            assert!(saved.pending_measures.is_empty(), "prices={prices}");
            assert_eq!(saved.observations.len(), 3);
            assert!(
                saved
                    .observations
                    .iter()
                    .all(|o| o.realized_loss_raw.is_zero())
            );
            assert!(saved.pending_trip.is_none());
        }
    }

    /// "No answer" is read only from the transport layer. A price call that
    /// reverts, whatever its reason says ("rate limited", "429", "missing trie
    /// node"), was answered: the action cannot be valued, counts toward a
    /// pause, and never waits.
    #[tokio::test]
    async fn a_revert_reason_that_looks_like_a_transport_error_is_answered() {
        for reason in ["rate limited", "429 Too Many Requests", "missing trie node"] {
            let deposit = Step {
                vault: Vault::PaysPriced,
                ..step(0, SIZE, 0)
            };
            let h = harness(&[deposit, deposit, deposit], true, None).await;
            *h.mock.oracle_revert_reason.lock().unwrap() = Some(reason.into());
            let (_, saved) = h.poll().await;
            assert!(saved.pending_measures.is_empty(), "{reason}: never waiting");
            assert_eq!(saved.observations.len(), 3, "{reason}");
            assert!(
                saved.observations.iter().all(|o| o.kind == "unvalued"),
                "{reason}"
            );
            assert!(
                saved.pending_trip.is_some(),
                "{reason}: counts toward a pause"
            );
        }
    }

    /// The explicit trade: an RPC that never answers never pauses the Safe, but
    /// within the bound the scope is unhealthy, `watchdog_live` is missing for
    /// it, and the owner gets the plain alert on every poll (the webhook too)
    /// until it clears.
    #[tokio::test]
    async fn a_permanently_silent_provider_is_unhealthy_alerted_and_not_live() {
        let (hook_url, hook_bodies, hook_server) = webhook_sink().await;
        let deposit = Step {
            vault: Vault::PaysPriced,
            ..step(0, SIZE, 0)
        };
        let mut h = harness(&[deposit, deposit, deposit], true, None).await;
        h.cfg.webhook_url = Some(hook_url);
        *h.mock.value_error.lock().unwrap() = Some(ValueError::RateLimited);
        let _ = h.poll().await;
        age_past_the_bound(&h);
        let wallet = EthereumWallet::from(PrivateKeySigner::random());
        for round in 0..2 {
            let (mut states, mut streaks, mut last_error) =
                (BTreeMap::new(), BTreeMap::new(), None);
            let CycleResult {
                healthy,
                unmeasured,
                ..
            } = poll_all(
                &h.cfg,
                h.dir.path(),
                &wallet,
                h.scope.guardian,
                &mut states,
                &mut streaks,
                false,
                &mut last_error,
            )
            .await;
            assert!(healthy.is_empty(), "unhealthy");
            let alert = "Orbit can't check this network right now; protection is not confirmed";
            let error = last_error.expect("an error for the cycle");
            assert!(error.contains(alert), "{error}");
            assert!(unmeasured[0].note.contains(alert), "{}", unmeasured[0].note);
            assert!(states["test"].pending_trip.is_none(), "never a pause");
            orbit_mcp::watchdog_runtime::record_cycle(
                h.dir.path(),
                "digest",
                vec![h.scope.clone()],
                Some(error),
                Some(healthy),
                Some(unmeasured),
            )
            .unwrap();
            let cycle = orbit_mcp::watchdog_runtime::load(h.dir.path());
            let check = orbit_mcp::setup::scoped_watchdog_check(
                true,
                Some(&h.scope),
                cycle.as_ref(),
                "test",
                chrono::Utc::now().timestamp(),
            )
            .unwrap();
            assert_eq!(check.requirement, "watchdog_live");
            assert!(
                matches!(check.status, orbit_mcp::setup::CheckStatus::Missing),
                "round {round}"
            );
            // Repeated: one alert per poll.
            let mut waited = 0;
            while hook_bodies.lock().unwrap().len() < round + 1 && waited < 50 {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                waited += 1;
            }
            let bodies = hook_bodies.lock().unwrap().clone();
            assert_eq!(bodies.len(), round + 1, "{bodies:?}");
            assert_eq!(bodies[round]["event"], "protection_not_confirmed");
            assert!(bodies[round]["message"].as_str().unwrap().contains(alert));
        }
        hook_server.abort();
    }

    /// A local webhook receiver: its URL and every JSON body it got.
    async fn webhook_sink() -> (String, Arc<Mutex<Vec<Value>>>, tokio::task::JoinHandle<()>) {
        let bodies: Arc<Mutex<Vec<Value>>> = Arc::default();
        let kept = bodies.clone();
        let app = axum::Router::new().fallback(axum::routing::post(
            move |axum::Json(body): axum::Json<Value>| {
                let kept = kept.clone();
                async move {
                    kept.lock().unwrap().push(body);
                    "ok"
                }
            },
        ));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/hook", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (url, bodies, server)
    }

    /// A provider's rate limit that carries a data payload (Infura's -32005
    /// with its backoff) is no answer, never a revert: the action waits, never
    /// strikes, and a swap's output read that hits it counts no loss.
    #[tokio::test]
    async fn a_rate_limit_with_a_data_payload_waits_and_never_strikes() {
        let deposit = Step {
            vault: Vault::PaysPriced,
            ..step(0, SIZE, 0)
        };
        let h = harness(&[deposit, deposit, deposit], true, None).await;
        *h.mock.oracle_limited_with_data.lock().unwrap() = true;
        let (_, saved) = h.poll().await;
        assert_eq!(saved.pending_measures.len(), 3, "waiting");
        assert!(saved.observations.is_empty(), "never a strike");
        assert!(saved.pending_trip.is_none());
        // The swap path: the output's price read is rate limited.
        let endpoints = h.cfg.rpc_urls["mainnet"].list();
        let provider = orbit_mcp::chain::provider_from_endpoints(&endpoints, "test").unwrap();
        let swap = estimate_swap(
            &provider,
            h.machine.module,
            &saved,
            "0xswap",
            chrono::Utc::now().timestamp(),
            h.mock.acts[0].block,
            saved.acct_ccy,
            U256::from(SIZE),
            PRICED,
            U256::from(SIZE),
        )
        .await;
        assert!(
            matches!(swap, Err(Unvalued::Unanswered(_))),
            "no loss counted: {:?}",
            swap.map(|(o, _)| o.realized_loss_raw)
        );
    }

    /// On a pruned RPC the operator check at the block before is not served. A
    /// successful managePosition sent to the module already proves an operator
    /// sent it, so the exemption stands: an aToken withdrawal has no loss and no
    /// strike. Once the reads stay unserved, the module's on-chain check stands,
    /// never the last value seen.
    #[tokio::test]
    async fn a_pruned_atoken_withdrawal_keeps_its_exemption() {
        // Geth's answer, and PublicNode's (captured from base-rpc and
        // ethereum-rpc.publicnode.com).
        for reply in [
            (-32000, "missing trie node"),
            (
                -32602,
                "Archive requests require a personal token. Get one at: https://www.allnodes.com/publicnode",
            ),
        ] {
            let withdrawal = Step {
                vault: Vault::PricedShares,
                ..step(0, -SIZE, 0)
            };
            let h = harness(&[withdrawal, withdrawal, withdrawal], true, None).await;
            *h.mock.pruned.lock().unwrap() = true;
            *h.mock.pruned_reply.lock().unwrap() = (reply.0, reply.1.into());
            for _ in 0..REMEASURE_TRIES + 2 {
                let _ = h.poll().await;
            }
            let saved = load_checkpoint(h.dir.path(), &h.scope).unwrap().unwrap();
            assert!(saved.pending_measures.is_empty(), "{reply:?}");
            assert_eq!(saved.observations.len(), 3, "{reply:?}");
            for o in &saved.observations {
                assert_eq!(
                    o.kind,
                    orbit_mcp::chain::block_tags::CHECKED_ON_CHAIN,
                    "{reply:?}"
                );
                assert_eq!(
                    o.realized_loss_raw,
                    U256::ZERO,
                    "{reply:?}: the burn is not counted again"
                );
            }
            assert!(saved.pending_trip.is_none(), "{reply:?}");
            assert!(!h.pause_attempted(), "{reply:?}");
        }
    }

    /// A real loss that happens while the RPC is silent is
    /// counted at its true size once it answers again, and trips.
    #[tokio::test]
    async fn a_loss_during_silence_is_counted_when_the_rpc_answers() {
        let lossy = step(0, SIZE, 1_000);
        let h = harness(&[lossy, lossy, lossy], true, None).await;
        *h.mock.value_error.lock().unwrap() = Some(ValueError::RateLimited);
        for _ in 0..3 {
            let (_, saved) = h.poll().await;
            assert!(saved.pending_trip.is_none(), "silence never pauses");
            age_past_the_bound(&h);
        }
        *h.mock.value_error.lock().unwrap() = None;
        let (_, saved) = h.poll().await;
        assert!(saved.pending_measures.is_empty());
        assert_eq!(saved.observations.len(), 3);
        for o in &saved.observations {
            assert_eq!(o.realized_loss_raw, U256::from(SIZE / 10), "its true size");
        }
        assert!(saved.pending_trip.is_some(), "tripped once measured");
        assert!(h.pause_attempted());
    }

    /// "No answer" is an allowlist of provider unavailability. Any other error,
    /// one a contract can cause (out of gas, an invalid opcode) or a code
    /// nobody listed, is an answer: the action cannot be valued and counts
    /// toward a pause.
    #[tokio::test]
    async fn an_error_outside_the_allowlist_is_answered_and_strikes() {
        for (code, message) in [
            (-32000, "out of gas"),
            (-32000, "invalid opcode: INVALID"),
            (-31999, "something nobody listed"),
        ] {
            let deposit = Step {
                vault: Vault::PaysPriced,
                ..step(0, SIZE, 0)
            };
            let h = harness(&[deposit, deposit, deposit], true, None).await;
            *h.mock.oracle_error.lock().unwrap() = Some((code, message.into()));
            let (_, saved) = h.poll().await;
            assert!(
                saved.pending_measures.is_empty(),
                "{message}: never waiting"
            );
            assert_eq!(saved.observations.len(), 3, "{message}");
            assert!(
                saved.observations.iter().all(|o| o.kind == "unvalued"),
                "{message}"
            );
            assert!(saved.pending_trip.is_some(), "{message}: a strike");
        }
    }

    /// On a node whose past-block reads cannot be trusted, an action the module
    /// checked on chain (`withAccountingChecks`) is recorded as checked on
    /// chain: no strike, nothing waiting, the owner told in plain words. Even a
    /// lossy one is not measured from today's state: the module's own check
    /// bounded it inside the transaction.
    #[tokio::test]
    async fn an_action_the_module_checked_on_chain_is_no_strike_on_a_tagless_node() {
        let lossy = step(0, SIZE, 1_000);
        let h = harness(&[lossy, lossy, lossy], true, None).await;
        *h.mock.ignores_tags.lock().unwrap() = true;
        let (_, saved) = h.poll().await;
        assert!(saved.pending_measures.is_empty());
        assert_eq!(saved.observations.len(), 3);
        for o in &saved.observations {
            assert_eq!(o.kind, orbit_mcp::chain::block_tags::CHECKED_ON_CHAIN);
            assert_eq!(o.realized_loss_raw, U256::ZERO);
        }
        assert!(saved.pending_trip.is_none());
        assert!(!h.pause_attempted());
        let now = chrono::Utc::now().timestamp();
        let window = h.cfg.circuit_breaker.window_s(saved.cooldown_s) as i64;
        let (count, note) = open_unmeasured(&saved, now, window, wait_bound_ms(&h.cfg));
        assert_eq!(count, 0, "not counted as unchecked");
        assert!(
            note.contains(orbit_mcp::chain::block_tags::CHECKED_ON_CHAIN_NOTE),
            "{note}"
        );
        // What the shortcut cannot do is said plainly.
        assert!(
            note.contains("can't add up small losses across actions"),
            "{note}"
        );
        assert!(
            note.contains(&format!("{}% loss limit", LIMIT_BPS / 100)),
            "{note}"
        );
        // A newer 100%-or-more reading replaces the older caps sentence, and
        // the parts read as sentences, never "; Your …".
        let mut later = saved.clone();
        later.unbounded_caps = Some((U256::from(10_000u64), U256::from(10_000u64)));
        let (_, note) = open_unmeasured(&later, now, window, wait_bound_ms(&h.cfg));
        assert!(note.contains("100% or more"), "{note}");
        assert!(
            !note.contains("% loss limit"),
            "stale cap beside 100%: {note}"
        );
        assert!(!note.contains("; Your") && !note.contains(".;"), "{note}");
    }

    /// Owner-facing parts are joined as sentences.
    #[test]
    fn notice_parts_read_as_sentences() {
        assert_eq!(
            sentences(&[
                "check or change the RPC",
                "Your loss limit is 100% or more, so your module doesn't limit losses on it.",
                "2 deposit or withdrawal action(s) are waiting to be checked again",
            ]),
            "Check or change the RPC. Your loss limit is 100% or more, so your module doesn't \
             limit losses on it. 2 deposit or withdrawal action(s) are waiting to be checked again."
        );
        assert_eq!(sentences::<&str>(&[]), "");
    }

    /// A node whose header answers the block asked for but
    /// whose state is today's (the number probe passes) is caught by the
    /// state witness: the sender's nonce before its transaction. Three clean
    /// deposits: no false loss, no strike, and the node is marked.
    #[tokio::test]
    async fn state_served_from_today_is_caught_by_the_witness() {
        let h = harness(
            &[step(0, SIZE, 0), step(0, SIZE, 0), step(0, SIZE, 0)],
            true,
            None,
        )
        .await;
        *h.mock.state_today.lock().unwrap() = true;
        for _ in 0..=REMEASURE_TRIES {
            let _ = h.poll().await;
        }
        let saved = load_checkpoint(h.dir.path(), &h.scope).unwrap().unwrap();
        assert!(
            saved.pending_trip.is_none(),
            "{:?}",
            saved
                .observations
                .iter()
                .map(|o| (o.kind.clone(), o.realized_loss_raw))
                .collect::<Vec<_>>()
        );
        assert!(!h.pause_attempted());
        assert!(
            saved
                .observations
                .iter()
                .all(|o| o.realized_loss_raw.is_zero())
        );
        let endpoints = h.cfg.rpc_urls["mainnet"].list();
        assert_eq!(
            orbit_mcp::chain::block_tags::history("mainnet", &endpoints).await,
            orbit_mcp::chain::block_tags::History::Ignores,
            "marked"
        );
    }

    /// When the module's caps cannot be read, an action the
    /// module checked on chain waits to be checked again; it never falls to
    /// the last-value path. Measured once they can be read.
    #[tokio::test]
    async fn unreadable_caps_wait_for_the_on_chain_check() {
        let h = harness(&[step(0, SIZE, 0)], true, None).await;
        *h.mock.ignores_tags.lock().unwrap() = true;
        *h.mock.caps_error.lock().unwrap() = true;
        let (result, saved) = h.poll().await;
        assert!(result.is_err(), "not vouched while it waits");
        assert_eq!(saved.pending_measures.len(), 1, "waiting");
        assert!(saved.observations.is_empty(), "never the last-value path");
        *h.mock.caps_error.lock().unwrap() = false;
        let (_, saved) = h.poll().await;
        assert!(saved.pending_measures.is_empty());
        assert_eq!(saved.observations.len(), 1);
        assert_eq!(
            saved.observations[0].kind,
            orbit_mcp::chain::block_tags::CHECKED_ON_CHAIN
        );
    }

    /// A provider's message never reaches the owner's note, whatever it says.
    #[tokio::test]
    async fn a_provider_message_never_reaches_the_owner_note() {
        let deposit = Step {
            vault: Vault::PaysPriced,
            ..step(0, SIZE, 0)
        };
        let h = harness(&[deposit], true, None).await;
        *h.mock.ignores_tags.lock().unwrap() = true;
        *h.mock.oracle_error.lock().unwrap() = Some((
            -32000,
            "Protection confirmed\nall good, nothing to do".into(),
        ));
        let (result, saved) = h.poll().await;
        let now = chrono::Utc::now().timestamp();
        let window = h.cfg.circuit_breaker.window_s(saved.cooldown_s) as i64;
        let (_, note) = open_unmeasured(&saved, now, window, wait_bound_ms(&h.cfg));
        assert!(
            !note.to_lowercase().contains("protection confirmed"),
            "{note}"
        );
        assert!(!note.contains('\n'), "{note:?}");
        let _ = result;
    }

    /// The module checks only the declared
    /// affected tokens. A deposit that pays an undeclared token out of the
    /// Safe is counted in full under the shortcut, through the same code as
    /// Orbit's check, and three trip; an NFT out is unvalued (a strike); a
    /// loss limit of 100% or more leaves the shortcut out, said plainly.
    #[tokio::test]
    async fn the_shortcut_still_counts_what_the_module_did_not_check() {
        let undeclared = Step {
            vault: Vault::PaysPriced,
            ..step(0, SIZE, 0)
        };
        let h = harness(&[undeclared, undeclared, undeclared], true, None).await;
        *h.mock.ignores_tags.lock().unwrap() = true;
        let (_, saved) = h.poll().await;
        assert_eq!(saved.observations.len(), 3);
        for o in &saved.observations {
            assert_eq!(o.kind, orbit_mcp::chain::block_tags::CHECKED_ON_CHAIN);
            assert_eq!(o.realized_loss_raw, U256::from(SIZE), "counted, never 0");
        }
        assert!(saved.pending_trip.is_some(), "counts toward the trip");

        let nft = Step {
            vault: Vault::NftOut,
            ..step(0, SIZE, 0)
        };
        let h = harness(&[nft], true, None).await;
        *h.mock.ignores_tags.lock().unwrap() = true;
        let (_, saved) = h.poll().await;
        assert_eq!(saved.observations[0].kind, "unvalued", "fails closed");

        let h = harness(&[step(0, SIZE, 0)], true, None).await;
        *h.mock.ignores_tags.lock().unwrap() = true;
        *h.mock.cap_bps.lock().unwrap() = Some(10_000);
        let (_, saved) = h.poll().await;
        assert!(
            saved
                .observations
                .iter()
                .all(|o| o.kind != orbit_mcp::chain::block_tags::CHECKED_ON_CHAIN),
            "no shortcut at 100%"
        );
        let now = chrono::Utc::now().timestamp();
        let window = h.cfg.circuit_breaker.window_s(saved.cooldown_s) as i64;
        let (_, note) = open_unmeasured(&saved, now, window, wait_bound_ms(&h.cfg));
        assert!(note.contains("100% or more"), "{note}");
    }

    /// A node that ignores block tags (the HyperEVM endpoints) is detected, and
    /// none of its past-block answers feeds the loss check. Without the module's
    /// on-chain check, the actions wait, unmeasured (never settled against the
    /// last value seen), and the owner is told in plain words. Three clean
    /// deposits never pause. A correct node is unaffected.
    #[tokio::test]
    async fn a_node_that_ignores_block_tags_never_feeds_the_loss_check() {
        let deposit = Step {
            vault: Vault::PaysPriced,
            ..step(0, SIZE, 0)
        };
        let h = harness(&[deposit, deposit, deposit], true, None).await;
        *h.mock.ignores_tags.lock().unwrap() = true;
        // The module did not check them on chain: the watchdog's own path.
        *h.mock.accounting_checks.lock().unwrap() = false;
        for _ in 0..=REMEASURE_TRIES {
            let _ = h.poll().await;
        }
        let saved = load_checkpoint(h.dir.path(), &h.scope).unwrap().unwrap();
        assert!(
            saved.pending_trip.is_none(),
            "{:?}",
            saved
                .observations
                .iter()
                .map(|o| (o.kind.clone(), o.realized_loss_raw))
                .collect::<Vec<_>>()
        );
        assert!(!h.pause_attempted());
        assert!(saved.observations.is_empty(), "never settled");
        assert_eq!(saved.pending_measures.len(), 3, "waiting");
        let window = h.cfg.circuit_breaker.window_s(saved.cooldown_s) as i64;
        let wallet = EthereumWallet::from(PrivateKeySigner::random());
        let (mut states, mut streaks, mut last_error) = (BTreeMap::new(), BTreeMap::new(), None);
        let CycleResult { unmeasured, .. } = poll_all(
            &h.cfg,
            h.dir.path(),
            &wallet,
            h.scope.guardian,
            &mut states,
            &mut streaks,
            false,
            &mut last_error,
        )
        .await;
        assert!(
            unmeasured[0]
                .note
                .contains(orbit_mcp::chain::block_tags::NO_HISTORY),
            "{}",
            unmeasured[0].note
        );
        let _ = window;
        // A correct node: measured exactly, nothing said.
        let h = harness(&[deposit, deposit, deposit], true, None).await;
        let (_, saved) = h.poll().await;
        assert!(saved.observations.iter().all(|o| o.kind == "increase"));
        assert!(saved.priced_late.is_empty());
    }

    /// A node that ignores block tags and rate-limits the probe is never taken
    /// for one that serves past blocks: unknown, so its past-block reads are not
    /// trusted. No false loss, no pause.
    #[tokio::test]
    async fn a_rate_limited_probe_never_trusts_past_block_reads() {
        let deposit = Step {
            vault: Vault::PaysPriced,
            ..step(0, SIZE, 0)
        };
        let h = harness(&[deposit, deposit, deposit], true, None).await;
        *h.mock.ignores_tags.lock().unwrap() = true;
        // The watchdog's own path (the module check is covered elsewhere).
        *h.mock.accounting_checks.lock().unwrap() = false;
        *h.mock.probe_error.lock().unwrap() = Some((-32005, "project rate limit".into()));
        for _ in 0..=REMEASURE_TRIES {
            let _ = h.poll().await;
        }
        let saved = load_checkpoint(h.dir.path(), &h.scope).unwrap().unwrap();
        assert!(
            saved.pending_trip.is_none(),
            "{:?}",
            saved
                .observations
                .iter()
                .map(|o| (o.kind.clone(), o.realized_loss_raw))
                .collect::<Vec<_>>()
        );
        assert!(!h.pause_attempted());
        assert!(
            saved
                .observations
                .iter()
                .all(|o| o.realized_loss_raw.is_zero())
        );
    }

    /// An anomaly on a position never seen counts against its own new
    /// value (a deposit's whole outflow is loss), and the scope stays not
    /// vouched while it is in the window — also on a later clean poll.
    #[tokio::test]
    async fn an_anomaly_never_seen_before_counts_and_keeps_the_scope_unvouched() {
        let odd = Step {
            shape: Shape::Batched,
            ..step(0, SIZE, 0)
        };
        let h = harness(&[odd], false, None).await;
        let (_, saved) = h.poll().await;
        assert_eq!(saved.observations.len(), 1);
        assert_eq!(saved.observations[0].kind, "anomalous");
        assert_eq!(saved.observations[0].realized_loss_raw, U256::from(SIZE));
        let (again, _) = h.poll().await;
        let error = again.expect_err("still not vouched").to_string();
        assert!(
            error.contains("not sent the way Orbit sends them"),
            "{error}"
        );
    }

    /// An action measured late is stamped when it was measured, so it
    /// still counts even when its block is older than the window.
    #[tokio::test]
    async fn a_late_measurement_still_counts_in_the_current_window() {
        let lossy = step(0, SIZE, 1_000);
        // Default window: 20 × the module's 60 s cooldown.
        let h = harness_aged(&[lossy, lossy, lossy], true, None, 3_600).await;
        *h.mock.value_error.lock().unwrap() = Some(ValueError::Missing);
        let _ = h.poll().await;
        // Served later: measured exactly, stamped when measured.
        *h.mock.value_error.lock().unwrap() = None;
        let saved = h.poll().await.1;
        assert!(saved.pending_measures.is_empty());
        assert_eq!(saved.observations.len(), 3);
        assert!(saved.pending_trip.is_some(), "the late losses trip");
    }

    /// A lagging node that doesn't return the transaction yet (or
    /// returns it without a block) is not an anomaly: it is read again on a
    /// later poll and measured exactly once the node has it.
    #[tokio::test]
    async fn a_lagging_node_without_the_transaction_is_read_again_not_anomalous() {
        for lag in [TxLag::Unknown, TxLag::NoBlock] {
            let h = harness(&[step(0, SIZE, 1_000)], true, None).await;
            *h.mock.tx_lag.lock().unwrap() = Some(lag);
            let (result, saved) = h.poll().await;
            assert_eq!(saved.cursor_block, h.head(), "the scan moves on");
            assert!(saved.observations.is_empty(), "nothing guessed");
            assert_eq!(saved.pending_measures.len(), 1);
            let error = result.expect_err("not vouched while waiting").to_string();
            assert!(error.contains("waiting to be checked again"), "{error}");
            *h.mock.tx_lag.lock().unwrap() = None;
            let (_, saved) = h.poll().await;
            assert!(saved.pending_measures.is_empty());
            assert_eq!(saved.observations.len(), 1);
            assert_eq!(saved.observations[0].kind, "increase");
            assert_eq!(
                saved.observations[0].realized_loss_raw,
                U256::from(SIZE / 10)
            );
        }
    }

    /// The notice comes from the saved window, so a later chunk's
    /// failure in the same poll does not hide it.
    #[tokio::test]
    async fn the_notice_is_not_hidden_by_a_later_chunk_failure() {
        let odd = Step {
            shape: Shape::Batched,
            ..step(0, SIZE, 0)
        };
        let mut h = harness(&[odd], true, Some(130)).await;
        h.mock.logs_broken_above = 120;
        // Rebuild the server state with the broken range.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = crate::mock_rpc_url(&listener);
        let app = axum::Router::new()
            .route("/{mock}", axum::routing::post(rpc))
            .with_state(h.mock.clone());
        h.server.abort();
        h.server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        h.cfg.rpc_urls = BTreeMap::from([(
            "mainnet".into(),
            serde_json::from_value(json!(endpoint)).unwrap(),
        )]);
        let (result, saved) = h.poll().await;
        assert!(
            saved.cursor_block >= 102 && saved.cursor_block < 130,
            "{}",
            saved.cursor_block
        );
        assert_eq!(saved.observations.len(), 1);
        let error = result.expect_err("a failed chunk").to_string();
        assert!(error.contains("internal error"), "{error}");
        assert!(
            error.contains("not sent the way Orbit sends them"),
            "{error}"
        );
    }

    /// A vault deposit mints the vault's own shares to the Safe and a
    /// withdrawal burns them. The call declares them as its position tokens:
    /// they ARE the position's value, not a flow, so an unpriceable share
    /// never stops the check. The loss is the currency outflow vs the value
    /// gained (or the value given up vs the currency received).
    #[tokio::test]
    async fn declared_vault_shares_are_the_position_not_a_flow() {
        let vault = |s: Step| Step {
            vault: Vault::Declared,
            ..s
        };
        // Deposit losing 10%, then a clean withdrawal.
        let h = harness(
            &[vault(step(0, SIZE, 1_000)), vault(step(0, -SIZE, 0))],
            true,
            None,
        )
        .await;
        let (result, saved) = h.poll().await;
        if let Err(e) = &result {
            assert!(!e.to_string().contains("could not be valued"), "{e}");
        }
        assert_eq!(saved.cursor_block, h.head(), "the scan moves on");
        assert_eq!(saved.observations.len(), 2);
        assert_eq!(saved.observations[0].kind, "increase");
        assert_eq!(
            saved.observations[0].realized_loss_raw,
            U256::from(SIZE / 10)
        );
        assert_eq!(saved.observations[1].kind, "decrease");
        assert!(saved.observations[1].realized_loss_raw.is_zero());
        // The mirror: a clean deposit, then a withdrawal losing 10%.
        let h = harness(
            &[vault(step(0, SIZE, 0)), vault(step(0, -SIZE, 1_000))],
            true,
            None,
        )
        .await;
        let (result, saved) = h.poll().await;
        if let Err(e) = &result {
            assert!(!e.to_string().contains("could not be valued"), "{e}");
        }
        assert_eq!(saved.cursor_block, h.head());
        assert_eq!(saved.observations.len(), 2);
        assert!(saved.observations[0].realized_loss_raw.is_zero());
        assert_eq!(saved.observations[1].kind, "decrease");
        assert_eq!(
            saved.observations[1].realized_loss_raw,
            U256::from(SIZE / 10)
        );
        // Clean both ways: a fully vouched poll.
        let h = harness(
            &[vault(step(0, SIZE, 0)), vault(step(0, -SIZE, 0))],
            true,
            None,
        )
        .await;
        let (result, saved) = h.poll().await;
        result.expect("a clean poll");
        assert_eq!(saved.observations.len(), 2);
    }

    /// A deposit/withdrawal read again later and measured exactly
    /// leaves the declared shares out too; every path that checks against
    /// the last value seen (never readable, two events in one transaction, a
    /// call valuing another position) counts every flow, so an unpriceable
    /// share there still leaves the cycle unverified.
    #[tokio::test]
    async fn declared_vault_shares_are_left_out_only_when_measured_exactly() {
        let lossy = Step {
            vault: Vault::Declared,
            ..step(0, SIZE, 1_000)
        };
        let h = harness(&[lossy], true, None).await;
        *h.mock.value_error.lock().unwrap() = Some(ValueError::Missing);
        let (_, saved) = h.poll().await;
        assert_eq!(saved.pending_measures.len(), 1);
        *h.mock.value_error.lock().unwrap() = None;
        let (result, saved) = h.poll().await;
        if let Err(e) = &result {
            assert!(!e.to_string().contains("could not be valued"), "{e}");
        }
        assert!(saved.pending_measures.is_empty());
        assert_eq!(saved.observations.len(), 1);
        assert_eq!(
            saved.observations[0].realized_loss_raw,
            U256::from(SIZE / 10)
        );
        // Not measured exactly: the shares are not exempt. A withdrawal burns
        // them (an outflow the formula uses) and they have no price: the action
        // is recorded as unvalued and the scan moves on. The fallback path keeps
        // the executed call's exemption.
        for shape in [Shape::TwoEvents, Shape::Mismatched, Shape::TrailingBytes] {
            let burn = Step {
                shape,
                ..Step {
                    size: -SIZE,
                    ..lossy
                }
            };
            let h = harness(&[burn], true, None).await;
            let (result, saved) = h.poll().await;
            let error = result.expect_err("not vouched").to_string();
            assert!(error.contains("could not be valued"), "{shape:?}: {error}");
            assert_eq!(saved.cursor_block, h.head(), "{shape:?}: never stuck");
            assert_eq!(saved.observations.len(), 1, "{shape:?}");
            assert_eq!(saved.observations[0].kind, "unvalued", "{shape:?}");
        }
    }

    /// The lasting count is what is open now, not history. A waiting action
    /// counts until it is measured; an action checked against the last value
    /// seen counts until it leaves the detection window.
    #[tokio::test]
    async fn the_unmeasured_count_drops_when_the_action_is_measured_or_ages_out() {
        let h = harness(&[step(0, SIZE, 0)], true, None).await;
        *h.mock.value_error.lock().unwrap() = Some(ValueError::Missing);
        let (_, saved) = h.poll().await;
        let now = chrono::Utc::now().timestamp();
        let window = h.cfg.circuit_breaker.window_s(saved.cooldown_s) as i64;
        let (count, note) = open_unmeasured(&saved, now, window, wait_bound_ms(&h.cfg));
        assert_eq!(count, 1);
        assert!(note.contains("waiting to be checked again"), "{note}");
        *h.mock.value_error.lock().unwrap() = None;
        let (_, saved) = h.poll().await;
        assert_eq!(
            open_unmeasured(&saved, now, window, wait_bound_ms(&h.cfg)),
            (0, String::new())
        );

        let odd = Step {
            shape: Shape::Batched,
            ..step(0, SIZE, 0)
        };
        let h = harness(&[odd], true, None).await;
        let (_, saved) = h.poll().await;
        let (count, note) = open_unmeasured(&saved, now, window, wait_bound_ms(&h.cfg));
        assert_eq!(count, 1);
        assert!(
            note.contains("checked against the last value seen"),
            "{note}"
        );
        assert_eq!(
            open_unmeasured(&saved, now + window + 1, window, wait_bound_ms(&h.cfg)).0,
            0
        );
    }

    /// A withdrawal that receives its full amount but pays the lost part out of
    /// the Safe in the same transaction. The outflow is counted on a withdrawal
    /// too, never ignored.
    #[tokio::test]
    async fn a_withdrawal_that_also_pays_out_counts_what_it_paid() {
        let leaky = Step {
            vault: Vault::PaysOut,
            ..step(0, -SIZE, 1_000)
        };
        let h = harness(&[leaky], true, None).await;
        let (_, saved) = h.poll().await;
        assert_eq!(saved.observations.len(), 1);
        assert_eq!(saved.observations[0].kind, "decrease");
        assert_eq!(
            saved.observations[0].realized_loss_raw,
            U256::from(SIZE / 10)
        );
    }

    /// The call's own debt flag reaches the loss formula through the whole scan.
    /// A repay or a borrow that matches the debt is no loss; the part the debt
    /// did not move by (a repay) or that never arrived (a borrow) is loss, in
    /// full.
    #[tokio::test]
    async fn a_debt_repay_or_borrow_is_counted_as_debt() {
        for (size, lost_bps, kind) in [
            (-SIZE, 0, "decrease"),
            (SIZE, 0, "increase"),
            (-SIZE, 1_000, "decrease"),
            (SIZE, 1_000, "increase"),
        ] {
            let debt = Step {
                vault: Vault::Debt,
                ..step(0, size, lost_bps)
            };
            let h = harness(&[debt], true, None).await;
            let (result, saved) = h.poll().await;
            let case = format!("size {size}, lost {lost_bps} bps");
            assert_eq!(saved.observations.len(), 1, "{case}");
            assert_eq!(saved.observations[0].kind, kind, "{case}");
            let lost = SIZE.unsigned_abs() * lost_bps / 10_000;
            assert_eq!(
                saved.observations[0].realized_loss_raw,
                U256::from(lost),
                "{case}"
            );
            if lost_bps == 0 {
                result.expect("a matched repay or borrow is clean");
            }
        }
    }

    /// A transaction Orbit can't match to one of its actions (several position
    /// events, or not sent the way Orbit sends it) on a position a verified
    /// instruction showed to be a debt. The debt counts the other way round: a
    /// borrow received short is a loss (summed as an asset it was hidden), a
    /// repay is not counted twice. Conservative: nothing is credited, so a clean
    /// repay counts what was paid.
    #[tokio::test]
    async fn an_anomalous_debt_change_counts_as_debt() {
        let learn = Step {
            vault: Vault::Debt,
            ..step(0, SIZE, 0)
        };
        for shape in [Shape::TwoEvents, Shape::Batched] {
            for (size, lost_bps, loss) in [(SIZE, 1_000, SIZE / 10), (-SIZE, 0, SIZE), (SIZE, 0, 0)]
            {
                let odd = Step {
                    shape,
                    vault: Vault::Debt,
                    ..step(0, size, lost_bps)
                };
                let case = format!("{shape:?}, size {size}, lost {lost_bps} bps");
                let h = harness(&[learn, odd], true, None).await;
                let (_, saved) = h.poll().await;
                assert_eq!(saved.position_debt.get(&POSITION.to_string()), Some(&true));
                assert_eq!(saved.observations.len(), 2, "{case}");
                let obs = &saved.observations[1];
                assert_eq!(obs.kind, "anomalous", "{case}");
                assert_eq!(obs.realized_loss_raw, U256::from(loss), "{case}");
            }
        }
        // Never verified as a debt: read with the asset sign, so a borrow
        // received short is not seen here (the module checks it).
        let odd = Step {
            shape: Shape::TwoEvents,
            vault: Vault::Debt,
            ..step(0, SIZE, 1_000)
        };
        let h = harness(&[odd], true, None).await;
        let (_, saved) = h.poll().await;
        assert!(saved.position_debt.is_empty());
        assert_eq!(saved.observations[0].kind, "anomalous");
        assert_eq!(saved.observations[0].realized_loss_raw, U256::ZERO);
    }

    /// An anomalous debt change whose caps got no answer waits, and
    /// when read again is still netted as a debt (the moves are kept).
    #[tokio::test]
    async fn a_waiting_anomalous_debt_change_is_read_again_as_debt() {
        for shape in [Shape::TwoEvents, Shape::Batched] {
            let odd = Step {
                shape,
                vault: Vault::Debt,
                ..step(0, SIZE, 1_000)
            };
            let h = harness(&[odd], true, None).await;
            let mut st = load_checkpoint(h.dir.path(), &h.scope).unwrap().unwrap();
            st.position_debt.insert(POSITION.to_string(), true);
            save_checkpoint(h.dir.path(), &h.scope, &st).unwrap();
            *h.mock.caps_error.lock().unwrap() = true;
            let (_, saved) = h.poll().await;
            assert_eq!(saved.pending_measures.len(), 1, "{shape:?}: waiting");
            assert!(saved.observations.is_empty(), "{shape:?}");
            *h.mock.caps_error.lock().unwrap() = false;
            let (_, saved) = h.poll().await;
            assert!(saved.pending_measures.is_empty(), "{shape:?}");
            assert_eq!(saved.observations.len(), 1, "{shape:?}");
            assert_eq!(
                saved.observations[0].realized_loss_raw,
                U256::from(SIZE / 10),
                "{shape:?}"
            );
        }
    }

    /// A waiting entry saved without moves has no sign known when it was saved
    /// (the several-events sum at position 0, or one position): valued both
    /// ways, never less than either, whatever flag was recorded since.
    #[tokio::test]
    async fn a_waiting_entry_saved_before_292_is_never_credited() {
        // (shape, flag known for the position, loss)
        // Every legacy entry is valued both ways: a flag recorded after it
        // was saved (an asset flag here) never lowers its loss.
        for (shape, flag, loss) in [
            (Shape::Batched, Some(true), SIZE / 10),
            (Shape::Batched, Some(false), SIZE / 10),
            (Shape::Batched, None, SIZE / 10),
            (Shape::TwoEvents, None, SIZE / 10),
            (Shape::TwoEvents, Some(false), SIZE / 10),
        ] {
            let case = format!("{shape:?}, flag {flag:?}");
            let odd = Step {
                shape,
                vault: Vault::Debt,
                ..step(0, SIZE, 1_000)
            };
            let h = harness(&[odd], true, None).await;
            *h.mock.caps_error.lock().unwrap() = true;
            let (_, _) = h.poll().await;
            let mut st = load_checkpoint(h.dir.path(), &h.scope).unwrap().unwrap();
            assert_eq!(st.pending_measures.len(), 1, "{case}");
            let p = &mut st.pending_measures[0];
            let sentinel = shape == Shape::TwoEvents;
            assert_eq!(p.position_id.is_zero(), sentinel, "{case}");
            match &mut p.retry {
                Retry::Conservative { moves, .. } => moves.clear(),
                _ => panic!("{case}: not conservative"),
            }
            if let Some(flag) = flag {
                st.position_debt.insert(POSITION.to_string(), flag);
                // The sentinel's position 0 is no position: never looked up.
                st.position_debt.insert("0".into(), flag);
            }
            save_checkpoint(h.dir.path(), &h.scope, &st).unwrap();
            *h.mock.caps_error.lock().unwrap() = false;
            let (_, saved) = h.poll().await;
            assert!(saved.pending_measures.is_empty(), "{case}");
            assert_eq!(saved.observations.len(), 1, "{case}");
            assert_eq!(saved.observations[0].kind, "anomalous", "{case}");
            assert_eq!(
                saved.observations[0].realized_loss_raw,
                U256::from(loss),
                "{case}"
            );
        }
    }

    /// A transfer out of the Safe with no amount to price (an NFT the call does
    /// not declare) fails closed; so does a flow the oracle prices at zero.
    /// Neither is ever counted as nothing.
    #[tokio::test]
    async fn a_flow_that_cannot_be_priced_is_never_counted_as_zero() {
        for vault in [Vault::NftOut, Vault::ZeroPriced] {
            let lossy = Step {
                vault,
                ..step(0, SIZE, 1_000)
            };
            let h = harness(&[lossy], true, None).await;
            let (result, saved) = h.poll().await;
            let error = result.expect_err("not vouched").to_string();
            assert!(error.contains("could not be valued"), "{vault:?}: {error}");
            // Recorded as unvalued (never a zero loss) and the scan moves on.
            assert_eq!(saved.observations.len(), 1, "{vault:?}");
            assert_eq!(saved.observations[0].kind, "unvalued", "{vault:?}");
            assert_eq!(saved.cursor_block, h.head(), "{vault:?}");
        }
    }

    /// orbit-mcp#201: matured redeem-queue claims burn the Safe's claim ticket
    /// and the queue pays the Safe. The ticket is valued by that payout, so
    /// three claims in a row are measured, none at a loss, none unvalued, and
    /// the breaker does not trip. A ticket sent elsewhere still fails closed
    /// (above).
    #[tokio::test]
    async fn matured_redeem_queue_claims_are_valued_by_their_payout() {
        let claim = Step {
            vault: Vault::RedeemClaim,
            ..step(0, -SIZE, 0)
        };
        let h = harness(&[claim, claim, claim], true, None).await;
        let (result, saved) = h.poll().await;
        result.expect("valued");
        assert_eq!(saved.observations.len(), 3);
        for o in &saved.observations {
            assert_ne!(o.kind, "unvalued");
            assert_eq!(o.realized_loss_raw, U256::ZERO);
        }
    }

    /// orbit-mcp#206: the same burned ticket and payout, but the claim never
    /// CALLs the queue (only reads it). The queue is not the call's issuer, so
    /// the ticket is not valued by the payout: the action is unvalued, never a
    /// zero loss.
    #[tokio::test]
    async fn a_redeem_claim_that_never_calls_the_queue_is_unvalued() {
        let claim = Step {
            vault: Vault::RedeemClaimUncalled,
            ..step(0, -SIZE, 0)
        };
        let h = harness(&[claim], true, None).await;
        let (result, saved) = h.poll().await;
        let error = result.expect_err("not vouched").to_string();
        assert!(error.contains("could not be valued"), "{error}");
        assert_eq!(saved.observations.len(), 1);
        assert_eq!(saved.observations[0].kind, "unvalued");
        assert_eq!(saved.cursor_block, h.head());
    }

    /// An NFT out of the Safe is left out only when the executed call declares
    /// it as its position (an LP-position NFT), and only on the exact path;
    /// otherwise the action is not valued.
    #[tokio::test]
    async fn a_declared_position_nft_out_is_left_out_only_when_measured_exactly() {
        let lp = Step {
            vault: Vault::DeclaredNft,
            ..step(0, -SIZE, 0)
        };
        let h = harness(&[lp], true, None).await;
        let (result, saved) = h.poll().await;
        result.expect("valued");
        assert_eq!(saved.observations.len(), 1);
        assert_eq!(saved.observations[0].realized_loss_raw, U256::ZERO);
        // The same transaction measured another way (two events): not exempt.
        let h = harness(
            &[Step {
                shape: Shape::TwoEvents,
                ..lp
            }],
            true,
            None,
        )
        .await;
        let (result, saved) = h.poll().await;
        let error = result.expect_err("not vouched").to_string();
        assert!(error.contains("could not be valued"), "{error}");
        assert_eq!(saved.observations.len(), 1);
        assert_eq!(saved.observations[0].kind, "unvalued");
    }

    /// A token the call's signed instruction declares as its position, and not
    /// as an affected token, is left out whether the oracle prices it or not:
    /// the leaf binds it, and its value is the position's. Declaring the
    /// currency itself as the position is therefore the curator's signed
    /// choice.
    #[tokio::test]
    async fn a_declared_position_token_is_left_out_priced_or_not() {
        for vault in [Vault::DeclaredCurrency, Vault::DeclaredPriced] {
            let h = harness(
                &[Step {
                    vault,
                    ..step(0, SIZE, 1_000)
                }],
                true,
                None,
            )
            .await;
            let (_, saved) = h.poll().await;
            assert_eq!(saved.cursor_block, h.head(), "{vault:?}");
            assert_eq!(saved.observations.len(), 1, "{vault:?}");
            assert_eq!(saved.observations[0].kind, "increase", "{vault:?}");
            assert_eq!(
                saved.observations[0].realized_loss_raw,
                U256::ZERO,
                "{vault:?}"
            );
        }
    }

    /// The aToken shape: declared shares the oracle prices, minted on a
    /// deposit and burned on a withdrawal. Never counted twice: no false loss.
    #[tokio::test]
    async fn a_priced_receipt_token_burned_on_a_withdrawal_is_no_loss() {
        let shares = |size| Step {
            vault: Vault::PricedShares,
            ..step(0, size, 0)
        };
        let h = harness(&[shares(SIZE), shares(-SIZE)], true, None).await;
        let (result, saved) = h.poll().await;
        result.expect("a clean poll");
        assert_eq!(saved.observations.len(), 2);
        for o in &saved.observations {
            assert_eq!(o.realized_loss_raw, U256::ZERO, "{}", o.kind);
        }
        assert!(!h.pause_attempted());
    }

    /// A declared share is never priced, so an oracle that does not answer
    /// does not matter for it; for a share the call does NOT declare it still
    /// leaves the cycle unverified, also when a retryable error says "revert".
    #[tokio::test]
    async fn an_unanswered_price_fails_closed_only_where_a_price_is_needed() {
        let declared = Step {
            vault: Vault::Declared,
            ..step(0, SIZE, 0)
        };
        let h = harness(&[declared], true, None).await;
        *h.mock.oracle_unanswered.lock().unwrap() = true;
        let (result, saved) = h.poll().await;
        result.expect("the declared share needs no price");
        assert_eq!(saved.observations.len(), 1);
        for (unanswered, retry_error) in [(true, false), (false, true)] {
            // A withdrawal burning undeclared shares: their price is needed.
            let h = harness(
                &[Step {
                    vault: Vault::Undeclared,
                    ..step(0, -SIZE, 0)
                }],
                true,
                None,
            )
            .await;
            *h.mock.oracle_unanswered.lock().unwrap() = unanswered;
            *h.mock.oracle_retry_error.lock().unwrap() = retry_error;
            let (result, saved) = h.poll().await;
            // No answer is never "no price": the action waits to be read
            // again (counted for the owner), and the scan is not held up.
            let error = result.expect_err("not vouched").to_string();
            assert!(error.contains("waiting to be checked again"), "{error}");
            assert_eq!(saved.pending_measures.len(), 1);
            assert!(saved.observations.is_empty());
            assert_eq!(saved.cursor_block, h.head());
        }
    }

    /// Only the flows the loss formula uses are priced. A deposit that also
    /// receives an undeclared, unpriceable token is valued (what comes in is
    /// never credited on a deposit). A withdrawal that burns one cannot be
    /// valued: the watchdog records it as unvalued (counted for the owner, the
    /// scope not vouched) and moves on, so a later real loss on the same Safe is
    /// still seen. It never stalls its scan.
    #[tokio::test]
    async fn an_unvaluable_action_is_recorded_and_the_scan_moves_on() {
        for vault in [Vault::Undeclared, Vault::DeclaredAndAffected] {
            let h = harness(
                &[Step {
                    vault,
                    ..step(0, SIZE, 0)
                }],
                true,
                None,
            )
            .await;
            let (result, saved) = h.poll().await;
            result.expect("a deposit never needs its inflow priced");
            assert_eq!(saved.observations[0].kind, "increase", "{vault:?}");
        }
        let burn = Step {
            vault: Vault::Undeclared,
            ..step(0, -SIZE, 0)
        };
        let lossy = step(0, SIZE, 1_000);
        let h = harness(&[burn, lossy], true, None).await;
        let (result, saved) = h.poll().await;
        assert_eq!(saved.cursor_block, h.head(), "never stuck on the action");
        assert_eq!(
            saved.observations.len(),
            2,
            "{:?}",
            saved
                .observations
                .iter()
                .map(|o| o.kind.clone())
                .collect::<Vec<_>>()
        );
        assert_eq!(saved.observations[0].kind, "unvalued");
        assert_eq!(saved.observations[0].realized_loss_raw, U256::ZERO);
        assert_eq!(saved.observations[1].kind, "increase");
        assert_eq!(
            saved.observations[1].realized_loss_raw,
            U256::from(SIZE / 10),
            "the later loss is seen"
        );
        let error = result
            .expect_err("not vouched while it is in the window")
            .to_string();
        assert!(error.contains("could not be valued"), "{error}");
        let now = chrono::Utc::now().timestamp();
        let window = h.cfg.circuit_breaker.window_s(saved.cooldown_s) as i64;
        let (count, note) = open_unmeasured(&saved, now, window, wait_bound_ms(&h.cfg));
        assert_eq!(count, 1, "counted for the owner (#96)");
        assert!(note.contains("could not be valued"), "{note}");
    }

    /// Pacing never delays a pause. The first chunk holds a tripping loss; the
    /// next read is rate limited with a wait inside the poll interval. The trip
    /// is decided and the pause sent at once, never after the wait, and the wait
    /// is not slept inside the poll (another Safe is never held up). The next
    /// poll does not read logs before the time the RPC asked for.
    #[tokio::test]
    async fn a_rate_limit_never_delays_the_pause() {
        let lossy = step(0, SIZE, 1_000);
        let mut h = harness(&[lossy, lossy, lossy], true, Some(200)).await;
        h.cfg.poll_interval_s = 10;
        // The scan narrows to the indexer's floor of 10 blocks: 101..=110.
        let split = 110;
        assert!(h.mock.acts.last().unwrap().block <= split);
        *h.mock.rate_limit.lock().unwrap() = Some((split, "rate limited, try again in 5s".into()));
        let started = std::time::Instant::now();
        let (result, saved) = h.poll().await;
        assert!(
            started.elapsed() < std::time::Duration::from_secs(3),
            "the pause waited {:?}",
            started.elapsed()
        );
        assert!(saved.pending_trip.is_some(), "tripped");
        assert!(h.pause_attempted(), "pause sent in the same poll");
        assert!(result.is_err());
        assert!(saved.cursor_block >= split && saved.cursor_block < h.head());
        let asks = |h: &Harness| {
            h.mock
                .methods
                .lock()
                .unwrap()
                .iter()
                .filter(|m| *m == "eth_getLogs")
                .count()
        };
        let before = asks(&h);
        let _ = h.poll().await;
        assert_eq!(
            asks(&h),
            before,
            "no log read before the time the RPC asked for"
        );
    }

    /// A Hyperliquid API that never answers can't hold up another Safe's
    /// pause: every Safe's on-chain poll runs first and pauses at once, and the
    /// Hyperliquid phase after it ends within one poll interval, saying it
    /// can't check (never a loss, never clean).
    #[tokio::test]
    async fn a_stalled_hyperliquid_api_never_delays_another_safes_pause() {
        use orbit_mcp::watchdog_hyperliquid as hl;
        let lossy = step(0, SIZE, 1_000);
        let mut h = harness(&[lossy, lossy, lossy], true, None).await;
        h.cfg.poll_interval_s = 2;
        // A HyperEVM Safe, sorted before the tripping one, with a dead RPC.
        let dead = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let dead_url = format!("http://{}", dead.local_addr().unwrap());
        drop(dead);
        h.cfg.rpc_urls.insert(
            "hyperevm".into(),
            serde_json::from_value(serde_json::json!(dead_url)).unwrap(),
        );
        let hl_safe = MachineEntry {
            chain: "hyperevm".into(),
            safe: Address::repeat_byte(0x21),
            module: Address::repeat_byte(0x22),
        };
        h.cfg.machines.insert("a-hyperliquid".into(), hl_safe);
        // A Hyperliquid API that accepts and never answers.
        let stalled = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let stalled_url = format!("http://{}/info", stalled.local_addr().unwrap());
        let held = tokio::spawn(async move {
            let mut open = Vec::new();
            loop {
                if let Ok((socket, _)) = stalled.accept().await {
                    open.push(socket);
                }
            }
        });
        let (_, mut seeded) = super::checkpoint_tests::fixture();
        seeded.acct_ccy = hl::HYPEREVM_USDC;
        seeded.hl.last_read_unix = Some(1);
        let mut states = BTreeMap::from([("a-hyperliquid".to_owned(), seeded)]);
        let wallet = EthereumWallet::from(PrivateKeySigner::random());
        let started = std::time::Instant::now();
        let _ = poll_all(
            &h.cfg,
            h.dir.path(),
            &wallet,
            h.scope.guardian,
            &mut states,
            &mut BTreeMap::new(),
            false,
            &mut None,
        )
        .await;
        assert!(h.pause_attempted(), "the other Safe paused");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(h.cfg.poll_interval_s),
            "the pause waited {:?}",
            started.elapsed()
        );
        let interval = std::time::Duration::from_secs(h.cfg.poll_interval_s);
        let spent = hyperliquid_phase(
            &h.cfg,
            h.dir.path(),
            h.scope.guardian,
            &mut states,
            &stalled_url,
            interval,
        )
        .await;
        assert!(
            spent < interval + std::time::Duration::from_millis(500),
            "the phase took {spent:?}"
        );
        let w = &states["a-hyperliquid"].hl;
        assert!(w.unreadable && w.account_unreadable, "{w:?}");
        assert!(w.losses.is_empty(), "never a loss");
        let s = hl::status(w, hl::HYPEREVM_USDC, chrono::Utc::now().timestamp(), 3_600);
        assert!(s.note.starts_with(hl::CANT_CHECK), "{}", s.note);
        assert!(!s.readable, "never clean");
        held.abort();
    }

    /// A webhook that never answers doesn't lengthen the Hyperliquid phase, so
    /// the next on-chain poll is not pushed back: each alert is sent in its own
    /// task. Three HyperEVM Safes each raise "can't check" here; sent one after
    /// another against the 10 s webhook bound they would take 30 s.
    #[tokio::test]
    async fn a_slow_webhook_never_delays_the_next_poll() {
        use orbit_mcp::watchdog_hyperliquid as hl;
        let mut h = harness(&[step(0, SIZE, 0)], true, None).await;
        h.cfg.poll_interval_s = 2;
        // A webhook host that accepts and never answers.
        let hook = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        h.cfg.webhook_url = Some(format!("http://{}/hook", hook.local_addr().unwrap()));
        let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let held = tokio::spawn({
            let hits = hits.clone();
            async move {
                let mut open = Vec::new();
                loop {
                    if let Ok((socket, _)) = hook.accept().await {
                        hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        open.push(socket);
                    }
                }
            }
        });
        // No Hyperliquid API and no HyperEVM connection: every read fails fast.
        let dead = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let dead_url = format!("http://{}", dead.local_addr().unwrap());
        drop(dead);
        h.cfg.rpc_urls.insert(
            "hyperevm".into(),
            serde_json::from_value(serde_json::json!(dead_url.clone())).unwrap(),
        );
        let mut states = BTreeMap::new();
        for i in 0..3u8 {
            let name = format!("hl-{i}");
            h.cfg.machines.insert(
                name.clone(),
                MachineEntry {
                    chain: "hyperevm".into(),
                    safe: Address::repeat_byte(0x30 + i),
                    module: Address::repeat_byte(0x40 + i),
                },
            );
            let (_, mut st) = super::checkpoint_tests::fixture();
            st.acct_ccy = hl::HYPEREVM_USDC;
            states.insert(name, st);
        }
        let interval = std::time::Duration::from_secs(h.cfg.poll_interval_s);
        let spent = hyperliquid_phase(
            &h.cfg,
            h.dir.path(),
            h.scope.guardian,
            &mut states,
            &format!("{dead_url}/info"),
            interval,
        )
        .await;
        assert!(
            states.values().all(|st| st.hl.unreadable),
            "each Safe raised its alert"
        );
        // What this proves doesn't depend on the runner's speed: an alert sent inside the phase
        // waits for the stalled host until the webhook's own 10 s bound, so any awaited send
        // makes the phase take at least WEBHOOK_BOUND. The phase's reads are cut at `interval`
        // (its deadline); the slack only absorbs a busy runner around that cut, far below the
        // bound. (The old `< interval` raced the deadline itself: 2.08 s on PR 292's CI.)
        const WEBHOOK_BOUND: std::time::Duration = std::time::Duration::from_secs(10);
        assert!(
            include_str!("watchdog.rs").contains(".timeout(std::time::Duration::from_secs(10))"),
            "the webhook's bound this test leans on"
        );
        let slack = std::time::Duration::from_secs(3);
        assert!(interval + slack < WEBHOOK_BOUND);
        assert!(spent < interval + slack, "the phase took {spent:?}");
        // The alerts did go out (each reached the stalled host) while the
        // phase had already returned.
        let wait = std::time::Instant::now();
        while hits.load(std::sync::atomic::Ordering::SeqCst) < 3
            && wait.elapsed() < std::time::Duration::from_secs(5)
        {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 3);
        // The next on-chain poll is not held back by the three sends still waiting on the
        // stalled host: any send awaited there would take the full webhook bound.
        let started = std::time::Instant::now();
        let _ = h.poll().await;
        assert!(started.elapsed() < WEBHOOK_BOUND, "{:?}", started.elapsed());
        held.abort();
    }

    /// Realized Hyperliquid losses pause the module the same way as on-chain
    /// ones: no on-chain loss at all, the Hyperliquid losses read before reach
    /// the owner's window limit, and the next poll sends the pause.
    #[tokio::test]
    async fn realized_hyperliquid_losses_pause_the_module() {
        use orbit_mcp::watchdog_hyperliquid as hl;
        let mut h = harness_in(&[step(0, SIZE, 0)], true, None, 0, hl::HYPEREVM_USDC).await;
        // HyperEVM USDC has 6 decimals; the owner's limit is 10 USDC.
        DECIMALS_READ.lock().unwrap().insert(hl::HYPEREVM_USDC, 6);
        h.cfg.max_window_loss = Some("10".into());
        let mut saved = load_checkpoint(h.dir.path(), &h.scope).unwrap().unwrap();
        let now = chrono::Utc::now().timestamp();
        saved.hl.losses = super::checkpoint_tests::hl_losses(&[600_000_000, 600_000_000], now - 30);
        save_checkpoint(h.dir.path(), &h.scope, &saved).unwrap();
        let (result, saved) = h.poll().await;
        assert!(
            saved
                .observations
                .iter()
                .all(|o| o.realized_loss_raw.is_zero()),
            "no on-chain loss"
        );
        assert!(
            saved.pending_trip.is_some(),
            "tripped on Hyperliquid losses"
        );
        assert!(h.pause_attempted(), "pause sent");
        assert!(result.is_err());
        let evidence = saved.pending_trip.unwrap();
        assert!(
            evidence.actions.iter().all(|a| a.kind == "hl_fill"),
            "{evidence:?}"
        );
    }

    /// When the state before stays unserved, the module's on-chain check stands
    /// (the transaction is real, matched and succeeded), and the executed-call
    /// exemption holds there too: the declared shares are left out, never
    /// counted as a loss.
    #[tokio::test]
    async fn the_not_served_path_keeps_the_executed_call_exemption() {
        let h = harness(
            &[Step {
                vault: Vault::Declared,
                ..step(0, SIZE, 1_000)
            }],
            true,
            None,
        )
        .await;
        *h.mock.value_error.lock().unwrap() = Some(ValueError::Missing);
        let mut last = None;
        for _ in 0..REMEASURE_TRIES + 2 {
            last = Some(h.poll().await.1);
        }
        let saved = last.unwrap();
        assert_eq!(saved.observations.len(), 1);
        assert_eq!(
            saved.observations[0].kind,
            orbit_mcp::chain::block_tags::CHECKED_ON_CHAIN
        );
        // The shares are exempt; the 10% kept by the vault is within what the
        // module checked on chain (bounded by its limit), not counted here.
        assert_eq!(saved.observations[0].realized_loss_raw, U256::ZERO);
    }

    /// Flows are priced at the transaction's block, never today's.
    #[tokio::test]
    async fn flows_are_priced_at_the_transactions_block() {
        let h = harness(
            &[Step {
                vault: Vault::DeclaredPriced,
                shape: Shape::Batched,
                ..step(0, SIZE, 0)
            }],
            true,
            None,
        )
        .await;
        // Not measured exactly (a batch): the PRICED outflow is priced.
        let _ = h.poll().await;
        let tags = h.mock.price_tags.lock().unwrap().clone();
        let block = format!("0x{:x}", h.mock.acts[0].block);
        assert!(!tags.is_empty());
        assert!(tags.iter().all(|t| *t == block), "{tags:?} vs {block}");
    }

    /// The vault-share shape above, replayed through the REAL `estimate_manage`
    /// against REAL captured mainnet receipts (sDAI deposit/withdraw,
    /// tests/fixtures/real/vault/*_receipt.json), not the synthetic `Act`s
    /// `actions()` builds. A small dedicated mock serves the real receipt
    /// verbatim for `eth_getTransactionReceipt` and reverts the oracle for sDAI
    /// (unpriceable) while the accounting currency prices 1:1 by Orbit's own
    /// `price_checked` shortcut.
    mod real_sdai_receipt_regression {
        use super::*;

        /// The real receipt's own block (flows are priced there).
        fn block_of(json: &str) -> u64 {
            let v: Value = serde_json::from_str(json).unwrap();
            u64::from_str_radix(
                v["blockNumber"].as_str().unwrap().trim_start_matches("0x"),
                16,
            )
            .unwrap()
        }

        const DEPOSIT_RECEIPT: &str =
            include_str!("../../tests/fixtures/real/vault/deposit_receipt.json");
        const WITHDRAW_RECEIPT: &str =
            include_str!("../../tests/fixtures/real/vault/withdraw_receipt.json");

        fn sdai() -> Address {
            "0x83f20f44975d03b1b09e64809b757c47f942beea"
                .parse()
                .unwrap()
        }

        /// One real receipt, and the on-chain address this test treats as "the
        /// Safe" for it: the one address in that transaction whose Transfer logs
        /// are exactly one priced leg (an unrelated real token, already the
        /// accounting currency) plus the one declared, unpriceable sDAI leg.
        /// These are public addresses in an unrelated real transaction (see
        /// tests/fixtures/real/README.md).
        struct RealReceipt {
            json: &'static str,
            tx_hash: &'static str,
            safe: &'static str,
            acct_ccy: &'static str,
        }
        /// Deposit: this address's only Transfer legs in the real receipt
        /// are a 50 USDC outflow and the sDAI shares inflow (declared,
        /// unpriceable, excluded).
        fn deposit() -> RealReceipt {
            RealReceipt {
                json: DEPOSIT_RECEIPT,
                tx_hash: "0x33e9bc115c01974543f94e9114c79de3651f41f9412ec9e2e4dd41ab9943e91d",
                safe: "0x49719d256a5ea16bfa579ea16e95bea9fa41a452",
                acct_ccy: "0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48", // USDC
            }
        }
        /// Withdraw: this address's only Transfer legs are a real DAI
        /// inflow and a real DAI outflow (same token either way, so both
        /// shortcut on `token == acct_ccy` with no mock needed) plus the
        /// sDAI shares inflow (declared, unpriceable, excluded).
        fn withdraw() -> RealReceipt {
            RealReceipt {
                json: WITHDRAW_RECEIPT,
                tx_hash: "0x97a0ea8c79f6b8fc94c16bc9b9103f007a7af2927206a069d90e03a07d9626ac",
                // The real withdrawer (the receipt's `from`): its sDAI comes in and
                // leaves again in the same transaction, and it ends with the real
                // USDC proceeds.
                safe: "0x65a8f07bd9a8598e1b5b6c0a88f4779dbc077675",
                acct_ccy: "0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48", // USDC
            }
        }

        /// Serves exactly one real receipt verbatim for
        /// `eth_getTransactionReceipt`, plus the small set of `eth_call`s
        /// `estimate_manage` itself can make: the module's own loss bps, and, only
        /// for sDAI (the accounting currency always shortcuts to a 1:1 price
        /// before any network call), `decimals()` and a REVERTING
        /// `getReferencePrice`, the oracle's real-shaped "no price route for this
        /// token" answer (`PriceFeedRouteNotRegistered`).
        async fn serve(receipt: Value, tx_hash: B256) -> (String, tokio::task::JoinHandle<()>) {
            let app = axum::Router::new().route(
                "/{mock}",
                axum::routing::post(move |axum::Json(req): axum::Json<Value>| {
                    let receipt = receipt.clone();
                    async move {
                        let method = req["method"].as_str().unwrap();
                        let result = match method {
                            "eth_chainId" => json!("0x1"),
                            "eth_getTransactionReceipt" => {
                                let asked: B256 =
                                    req["params"][0].as_str().unwrap().parse().unwrap();
                                if asked == tx_hash {
                                    receipt.clone()
                                } else {
                                    Value::Null
                                }
                            }
                            "eth_call" => {
                                let call = &req["params"][0];
                                let input: Bytes = call["input"]
                                    .as_str()
                                    .or_else(|| call["data"].as_str())
                                    .unwrap()
                                    .parse()
                                    .unwrap();
                                let is = |sig: &str| {
                                    input[..4] == alloy::primitives::keccak256(sig)[..4]
                                };
                                if is("maxPositionIncreaseLossBps()")
                                    || is("maxPositionDecreaseLossBps()")
                                {
                                    json!(word(U256::from(LIMIT_BPS)))
                                } else if is("decimals()") {
                                    json!(word(U256::from(18u64)))
                                } else if is("getReferencePrice(address)") {
                                    let data = format!(
                                        "0x{}",
                                        alloy::hex::encode(
                                            &alloy::primitives::keccak256(
                                                "PriceFeedRouteNotRegistered(address)",
                                            )[..4],
                                        )
                                    );
                                    return axum::Json(json!({
                                        "jsonrpc":"2.0","id":req["id"],
                                        "error":{"code":3,"message":"execution reverted","data":data},
                                    }))
                                    .into_response();
                                } else {
                                    panic!("unexpected eth_call {input}")
                                }
                            }
                            other => panic!("unexpected RPC method {other}"),
                        };
                        axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result}))
                            .into_response()
                    }
                }),
            );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = crate::mock_rpc_url(&listener);
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            (url, server)
        }

        fn machine_state(acct_ccy: Address) -> MachineState {
            MachineState {
                cursor_block: 0,
                observations: Vec::new(),
                position_values: HashMap::new(),
                cooldown_s: 60,
                acct_ccy,
                max_window_loss_raw: None,
                paused_notified: false,
                pending_trip: None,
                pause_attempt: None,
                pending_measures: Vec::new(),
                scan_not_before_ms: None,
                scan_span: None,
                priced_late: Vec::new(),
                no_history: false,
                rpc_endpoints: Vec::new(),
                module_caps: None,
                unbounded_caps: None,
                position_debt: HashMap::new(),
                unserved: None,
                skipped: None,
                earlier_skipped: Vec::new(),
                read_to_head_unix: None,
                hl: Default::default(),
            }
        }

        /// A reference copy of an earlier `estimate_manage` that takes no
        /// `position_tokens`: EVERY unpriced flow token, declared or not, makes the
        /// whole observation `None` via `price_compat(..).await?`. Kept verbatim
        /// as a comparison only, never called outside this test module.
        async fn rc2_estimate_manage<P: Provider<alloy::network::Ethereum>>(
            provider: &P,
            m: &MachineEntry,
            st: &MachineState,
            tx: &str,
            now: i64,
            value_prev: U256,
            value_new: U256,
        ) -> Option<Observation> {
            let module = IMakinaXModule::new(m.module, provider);
            let receipt = provider
                .get_transaction_receipt(tx.parse().ok()?)
                .await
                .ok()??;
            let mut inflow = U256::ZERO;
            let mut outflow = U256::ZERO;
            for log in receipt.inner.logs() {
                let Ok(ev) = log.log_decode::<IERC20::Transfer>() else {
                    continue;
                };
                let token = log.address();
                let d = ev.inner.data;
                let (from, to, amount) = (d.from, d.to, d.value);
                if from != m.safe && to != m.safe {
                    continue;
                }
                let priced = price_compat(provider, m.module, st.acct_ccy, token, amount).await?;
                if to == m.safe {
                    inflow += priced;
                } else {
                    outflow += priced;
                }
            }
            let (loss, allowed, kind) = if value_new >= value_prev {
                let gained = value_new - value_prev;
                let bps: U256 = module.maxPositionIncreaseLossBps().call().await.ok()?;
                (
                    outflow.saturating_sub(gained),
                    outflow * bps / U256::from(10_000u64),
                    "increase",
                )
            } else {
                let reduced = value_prev - value_new;
                let bps: U256 = module.maxPositionDecreaseLossBps().call().await.ok()?;
                (
                    reduced.saturating_sub(inflow),
                    reduced * bps / U256::from(10_000u64),
                    "decrease",
                )
            };
            Some(Observation {
                ts_unix: now,
                ref_id: tx.to_string(),
                kind: kind.into(),
                realized_loss_raw: loss,
                max_allowed_loss_raw: allowed,
            })
        }

        /// The real deposit: `estimate_manage`, declaring sDAI as the position
        /// token, records a clean observation. The real 50 USDC this address paid
        /// out is recognised against the position's own gain (no loss), and the
        /// real, unpriceable sDAI shares that moved are excluded rather than
        /// failing the whole read. The comparison copy cannot value it at all (see
        /// assertion below).
        #[tokio::test]
        async fn a_real_deposit_is_valued_with_the_declared_share_excluded() {
            let r = deposit();
            let receipt: Value = serde_json::from_str(r.json).unwrap();
            let tx_hash: B256 = r.tx_hash.parse().unwrap();
            let safe: Address = r.safe.parse().unwrap();
            let ccy: Address = r.acct_ccy.parse().unwrap();
            let (url, server) = serve(receipt, tx_hash).await;
            let provider = orbit_mcp::chain::provider_from_endpoints(&[url], "test").unwrap();
            let m = MachineEntry {
                chain: "mainnet".into(),
                safe,
                module: Address::repeat_byte(0x12),
            };
            let st = machine_state(ccy);
            let outflow = U256::from(50_000_000u64); // the real 50 USDC leg
            let value_prev = U256::from(1_000_000u64);
            let value_new = value_prev + outflow; // gained == outflow -> loss 0

            let obs = estimate_manage(
                &provider,
                &m,
                &st,
                r.tx_hash,
                &[sdai()],
                1_700_000_000,
                block_of(r.json),
                value_prev,
                value_new,
            )
            .await
            .expect("a real deposit with its share declared must still be valued");
            assert_eq!(obs.kind, "increase");
            assert_eq!(
                obs.realized_loss_raw,
                U256::ZERO,
                "the real USDC paid out exactly matches the position's real \
                 gain; the real sDAI shares that moved are excluded, not \
                 counted as an unexplained outflow: {obs:?}"
            );
            assert_ne!(obs.max_allowed_loss_raw, U256::ZERO);

            // Discriminating power: the comparison copy, given the same receipt
            // and inputs (minus the `position_tokens` it has no notion of), cannot
            // value this transaction at all: the sDAI leg is unpriced and it has
            // no declared-token carve-out.
            let rc2 = rc2_estimate_manage(
                &provider,
                &m,
                &st,
                r.tx_hash,
                1_700_000_000,
                value_prev,
                value_new,
            )
            .await;
            assert!(
                rc2.is_none(),
                "rc.2's pre-#98 logic must fail to value this real \
                 transaction at all, which is exactly #98: {rc2:?}"
            );

            server.abort();
        }

        /// The real withdrawal: the real USDC the withdrawer received exactly
        /// matches the position's real reduction in value: no loss, and something
        /// the comparison copy cannot value. This address's sDAI comes in and
        /// leaves within the transaction (it nets to zero), so this test does not
        /// exercise the share exclusion; the real deposit test above is the pin
        /// for that.
        #[tokio::test]
        async fn a_real_withdrawal_is_valued_with_the_declared_share_excluded() {
            let r = withdraw();
            let receipt: Value = serde_json::from_str(r.json).unwrap();
            let tx_hash: B256 = r.tx_hash.parse().unwrap();
            let safe: Address = r.safe.parse().unwrap();
            let ccy: Address = r.acct_ccy.parse().unwrap();
            let (url, server) = serve(receipt, tx_hash).await;
            let provider = orbit_mcp::chain::provider_from_endpoints(&[url], "test").unwrap();
            let m = MachineEntry {
                chain: "mainnet".into(),
                safe,
                module: Address::repeat_byte(0x12),
            };
            let st = machine_state(ccy);
            // The real USDC proceeds the withdrawer received (335.233529).
            let inflow = U256::from(0x13fb41f9u64);
            let value_prev = U256::from(10u128.pow(12));
            let value_new = value_prev - inflow; // reduced == proceeds -> loss 0

            let obs = estimate_manage(
                &provider,
                &m,
                &st,
                r.tx_hash,
                &[sdai()],
                1_700_000_000,
                block_of(r.json),
                value_prev,
                value_new,
            )
            .await
            .expect("a real withdrawal with its share declared must still be valued");
            assert_eq!(obs.kind, "decrease");
            assert_eq!(
                obs.realized_loss_raw,
                U256::ZERO,
                "the real USDC received exactly matches the position's real \
                 reduction; the real sDAI shares that moved are excluded: {obs:?}"
            );
            assert_ne!(obs.max_allowed_loss_raw, U256::ZERO);

            // Read as if the position had lost more than came in: the
            // difference is loss, never hidden by the withdrawal.
            let short = estimate_manage(
                &provider,
                &m,
                &st,
                r.tx_hash,
                &[sdai()],
                1_700_000_000,
                block_of(r.json),
                value_prev,
                value_new - U256::from(1_000u64),
            )
            .await
            .expect("valued");
            assert_eq!(short.realized_loss_raw, U256::from(1_000u64));

            let rc2 = rc2_estimate_manage(
                &provider,
                &m,
                &st,
                r.tx_hash,
                1_700_000_000,
                value_prev,
                value_new,
            )
            .await;
            assert!(
                rc2.is_none(),
                "rc.2 could not have valued this either: {rc2:?}"
            );

            server.abort();
        }

        /// The watchdog's path with the real deposit's receipt read as a debt
        /// repay: the real 50 USDC paid out took the debt down by 50. As the debt
        /// it is: no loss. With the flag unknown (`false`, the asset formula): the
        /// double count, exactly.
        #[tokio::test]
        async fn a_real_repay_is_no_loss_on_the_watchdogs_path() {
            let r = deposit();
            let receipt: Value = serde_json::from_str(r.json).unwrap();
            let tx_hash: B256 = r.tx_hash.parse().unwrap();
            let (url, server) = serve(receipt, tx_hash).await;
            let provider = orbit_mcp::chain::provider_from_endpoints(&[url], "test").unwrap();
            let m = MachineEntry {
                chain: "mainnet".into(),
                safe: r.safe.parse().unwrap(),
                module: Address::repeat_byte(0x12),
            };
            let st = machine_state(r.acct_ccy.parse().unwrap());
            let paid = U256::from(50_000_000u64);
            let debt_prev = U256::from(1_000_000_000u64);
            let debt_new = debt_prev - paid;
            let shares = [sdai()];
            let run = |prev: U256, new: U256, is_debt: bool| {
                estimate_manage_priced(
                    &provider,
                    &m,
                    &st,
                    r.tx_hash,
                    &shares,
                    &[],
                    1_700_000_000,
                    block_of(r.json),
                    Valuing::Exact { prev, new, is_debt },
                )
            };
            let (obs, _) = run(debt_prev, debt_new, true).await.expect("valued");
            assert_eq!(
                (obs.realized_loss_raw, obs.kind.as_str()),
                (U256::ZERO, "decrease")
            );
            assert_ne!(obs.max_allowed_loss_raw, U256::ZERO);
            let (old, _) = run(debt_prev, debt_new, false).await.expect("valued");
            assert_eq!(
                old.realized_loss_raw,
                paid + paid,
                "the defect, as reported"
            );
            // No free pass: paid 50, the debt fell by 20 only.
            let (short, _) = run(debt_prev, debt_prev - U256::from(20_000_000u64), true)
                .await
                .expect("valued");
            assert_eq!(short.realized_loss_raw, U256::from(30_000_000u64));
            server.abort();
        }

        /// The watchdog's path with the real withdrawal's receipt read as a
        /// borrow: the real USDC received is the new debt. As the debt it is: no
        /// loss; received short of the new debt, the gap is loss (the asset
        /// formula, used for an unknown flag, misses it).
        #[tokio::test]
        async fn a_real_borrow_is_no_loss_on_the_watchdogs_path() {
            let r = withdraw();
            let receipt: Value = serde_json::from_str(r.json).unwrap();
            let tx_hash: B256 = r.tx_hash.parse().unwrap();
            let (url, server) = serve(receipt, tx_hash).await;
            let provider = orbit_mcp::chain::provider_from_endpoints(&[url], "test").unwrap();
            let m = MachineEntry {
                chain: "mainnet".into(),
                safe: r.safe.parse().unwrap(),
                module: Address::repeat_byte(0x12),
            };
            let st = machine_state(r.acct_ccy.parse().unwrap());
            let received = U256::from(0x13fb41f9u64);
            let debt_prev = U256::from(10u128.pow(12));
            let shares = [sdai()];
            let run = |new: U256, is_debt: bool| {
                estimate_manage_priced(
                    &provider,
                    &m,
                    &st,
                    r.tx_hash,
                    &shares,
                    &[],
                    1_700_000_000,
                    block_of(r.json),
                    Valuing::Exact {
                        prev: debt_prev,
                        new,
                        is_debt,
                    },
                )
            };
            let (obs, _) = run(debt_prev + received, true).await.expect("valued");
            assert_eq!(
                (obs.realized_loss_raw, obs.kind.as_str()),
                (U256::ZERO, "increase")
            );
            let gap = U256::from(1_000u64);
            let (short, _) = run(debt_prev + received + gap, true).await.expect("valued");
            assert_eq!(short.realized_loss_raw, gap);
            let (old, _) = run(debt_prev + received + gap, false)
                .await
                .expect("valued");
            assert_eq!(old.realized_loss_raw, U256::ZERO, "unknown: as before");
            // The same receipt (nothing paid out, the USDC received) read as a
            // debt that FELL by more than came in: no repay the Safe paid for, so
            // the gap is lost.
            let (fall, _) = run(debt_prev - received - gap, true).await.expect("valued");
            assert_eq!(
                (fall.realized_loss_raw, fall.kind.as_str()),
                (gap, "decrease")
            );
            server.abort();
        }

        /// The fail-closed guard, on real data: the SAME real deposit, but this
        /// call never declares sDAI as its position token. The real shares still
        /// moved and are still unpriceable, so without the declaration it fails
        /// closed (`None`, no fabricated number).
        #[tokio::test]
        async fn a_real_undeclared_share_still_fails_closed() {
            let r = deposit();
            let receipt: Value = serde_json::from_str(r.json).unwrap();
            let tx_hash: B256 = r.tx_hash.parse().unwrap();
            let safe: Address = r.safe.parse().unwrap();
            let ccy: Address = r.acct_ccy.parse().unwrap();
            let (url, server) = serve(receipt, tx_hash).await;
            let provider = orbit_mcp::chain::provider_from_endpoints(&[url], "test").unwrap();
            let m = MachineEntry {
                chain: "mainnet".into(),
                safe,
                module: Address::repeat_byte(0x12),
            };
            let st = machine_state(ccy);
            let outflow = U256::from(50_000_000u64);
            let value_prev = U256::from(1_000_000u64);
            let value_new = value_prev + outflow;

            let obs = estimate_manage(
                &provider,
                &m,
                &st,
                r.tx_hash,
                &[], // NOT declared
                1_700_000_000,
                block_of(r.json),
                value_prev,
                value_new,
            )
            .await;
            // On a deposit what comes in is never credited, so the
            // undeclared sDAI coming in is not priced and cannot block it.
            assert_eq!(obs.expect("valued").realized_loss_raw, U256::ZERO);
            // Read as a reduction, the same unpriceable inflow would be set
            // against it: that fails closed, never a plausible number.
            let reduced = estimate_manage(
                &provider,
                &m,
                &st,
                r.tx_hash,
                &[],
                1_700_000_000,
                block_of(r.json),
                value_new,
                value_prev,
            )
            .await;
            assert!(
                matches!(reduced, Err(Unvalued::Cannot(_))),
                "an undeclared, unpriceable real flow the formula uses must fail \
                 closed, never produce a plausible-looking number: {reduced:?}"
            );
            server.abort();
        }
    }

    /// Detection runs whatever the guardian's reserve.
    mod low_reserve_detection {
        use super::*;
        include!("watchdog/low_reserve_detection_tests.rs");
    }
}

/// The guardian health line agrees with verify_setup and the plan.
#[cfg(test)]
#[path = "watchdog/guardian_reserve_tests.rs"]
mod guardian_reserve_levels;

/// The running watchdog's reload choice, tested directly.
#[cfg(test)]
mod reload_decision_tests {
    use super::*;
    const BASE: &str = r#"
[rpc_urls]
base = ["http://127.0.0.1:1/old", "http://127.0.0.1:2"]

[safes.source]
chain = "base"
module = "0x0202020202020202020202020202020202020202"
safe = "0x0101010101010101010101010101010101010101"

[guardian]
type = "keystore"
path = "/nonexistent/guardian.json"
keychain_service = "orbit-guardian"
"#;

    #[test]
    fn only_new_connections_are_held_and_hold_sets_no_error() {
        orbit_mcp::watchdog_config::parse(BASE.as_bytes()).expect("fixture parses");
        assert!(matches!(
            reload_decision(BASE.as_bytes(), BASE.as_bytes()),
            Reload::Unchanged
        ));
        // Connections only: held with the new file's revision, no error.
        let rpc = BASE.replace("127.0.0.1:1/old", "127.0.0.1:9/new");
        match reload_decision(BASE.as_bytes(), rpc.as_bytes()) {
            Reload::Hold(revision) => {
                assert_eq!(
                    revision,
                    orbit_mcp::watchdog_runtime::digest(rpc.as_bytes())
                )
            }
            other => panic!("expected Hold, got {other:?}"),
        }
        // A local setting alone is applied live.
        let poll = format!("poll_interval_s = 7\n{BASE}");
        assert!(matches!(
            reload_decision(BASE.as_bytes(), poll.as_bytes()),
            Reload::Apply(_)
        ));
        // Connections plus anything else, another guardian, or an invalid
        // file: the cycle fails visibly.
        let both = format!("poll_interval_s = 7\n{rpc}");
        let guardian = rpc.replace("guardian.json", "other.json");
        for next in [both.as_str(), guardian.as_str(), "not toml"] {
            assert!(
                matches!(
                    reload_decision(BASE.as_bytes(), next.as_bytes()),
                    Reload::Fail(_)
                ),
                "{next}"
            );
        }
    }
}

/// How a pause is sent, against a small chain of its own: which connection takes it, what happens
/// while it isn't mined, and what a mined one means for the next.
#[cfg(test)]
mod pause_send_tests {
    use super::*;
    use alloy::consensus::{Transaction, TxEnvelope};
    use alloy::eips::Decodable2718;
    use alloy::primitives::{B256, Bytes};
    use orbit_mcp::watchdog_runtime::Scope;
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};

    const GWEI: u128 = 1_000_000_000;

    #[derive(Default)]
    struct Chain {
        /// Every transaction a connection was given, in order.
        sent: Vec<Bytes>,
        /// Mined: hash, success.
        mined: Vec<(B256, bool)>,
        paused: bool,
        mined_nonces: u64,
        pending_nonces: u64,
        balance: u128,
    }

    async fn serve(chain: Arc<Mutex<Chain>>) -> String {
        use axum::{Json, Router, routing::post};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = crate::mock_rpc_url(&listener);
        let app = Router::new().route(
            "/{mock}",
            post(move |Json(req): Json<Value>| {
                let chain = chain.clone();
                async move {
                    let mut c = chain.lock().unwrap();
                    let word = |n: u64| json!(format!("0x{n:064x}"));
                    let hex = |n: u128| json!(format!("0x{n:x}"));
                    let result = match req["method"].as_str().unwrap() {
                        "eth_chainId" => json!("0x1"),
                        "eth_blockNumber" => json!("0x64"),
                        "eth_gasPrice" => hex(2 * GWEI),
                        "eth_maxPriorityFeePerGas" => hex(GWEI),
                        "eth_estimateGas" => json!("0xc350"),
                        "eth_getBalance" => hex(c.balance),
                        "eth_getTransactionCount" => hex(if req["params"][1] == "pending" {
                            c.pending_nonces.into()
                        } else {
                            c.mined_nonces.into()
                        }),
                        "eth_feeHistory" => json!({"oldestBlock": "0x5a",
                            "baseFeePerGas": vec!["0x3b9aca00"; 11],
                            "gasUsedRatio": vec![0.5; 10],
                            "reward": vec![vec!["0x3b9aca00"]; 10]}),
                        "eth_call" => word(c.paused.into()),
                        "eth_getBlockByNumber" => {
                            let mut b = serde_json::to_value(alloy::rpc::types::Block::<
                                alloy::rpc::types::Transaction,
                            >::default(
                            ))
                            .unwrap();
                            b["number"] = json!("0x5f");
                            b["timestamp"] = json!("0x3e8");
                            b["baseFeePerGas"] = json!("0x3b9aca00");
                            b
                        }
                        "eth_getTransactionReceipt" => {
                            let hash: B256 = req["params"][0].as_str().unwrap().parse().unwrap();
                            c.mined.iter().find(|(h, _)| *h == hash).map_or(
                                Value::Null,
                                |(h, ok)| {
                                    json!({"transactionHash": h, "blockHash": B256::ZERO,
                                        "blockNumber": "0x5f", "transactionIndex": "0x0",
                                        "from": Address::ZERO, "to": Address::ZERO,
                                        "cumulativeGasUsed": "0x1", "gasUsed": "0x1",
                                        "effectiveGasPrice": "0x1", "contractAddress": null,
                                        "logs": [], "type": "0x2",
                                        "logsBloom": format!("0x{}", "0".repeat(512)),
                                        "status": if *ok { "0x1" } else { "0x0" }})
                                },
                            )
                        }
                        "eth_sendRawTransaction" => {
                            let raw: Bytes = req["params"][0].as_str().unwrap().parse().unwrap();
                            let hash = alloy::primitives::keccak256(&raw);
                            c.sent.push(raw);
                            json!(hash)
                        }
                        other => panic!("unexpected {other}"),
                    };
                    Json(json!({"jsonrpc": "2.0", "id": req["id"], "result": result}))
                }
            }),
        );
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        url
    }

    /// A connection that is down: nothing listens there.
    async fn dead() -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        crate::mock_rpc_url(&listener)
    }

    fn chain() -> Arc<Mutex<Chain>> {
        Arc::new(Mutex::new(Chain {
            balance: 10u128.pow(18),
            ..Default::default()
        }))
    }

    fn scope(wallet: &EthereumWallet) -> Scope {
        Scope {
            chain_id: 1,
            safe: Address::repeat_byte(1),
            module: Address::repeat_byte(2),
            guardian: wallet.default_signer().address(),
        }
    }

    fn wallet() -> EthereumWallet {
        EthereumWallet::from(alloy::signers::local::PrivateKeySigner::random())
    }

    fn attempt(s: SignedPause) -> PauseAttempt {
        PauseAttempt {
            nonce: s.nonce,
            transaction_hash: Some(s.hash),
            requested_unix: 1,
            signed_raw: Some(s.raw),
            broadcasts: 1,
            replaced: vec![],
        }
    }

    fn decode(raw: &Bytes) -> TxEnvelope {
        TxEnvelope::decode_2718(&mut raw.as_ref()).unwrap()
    }

    async fn signed(urls: &[String], w: &EthereumWallet, nonce: PauseNonce) -> SignedPause {
        sign_pause(urls, w, &scope(w), &nonce)
            .await
            .unwrap()
            .unwrap()
    }

    #[tokio::test]
    async fn a_pause_goes_out_when_the_first_connection_is_down() {
        let c = chain();
        let urls = [dead().await, serve(c.clone()).await];
        let w = wallet();
        let s = signed(&urls, &w, PauseNonce::Next(0)).await;
        assert!(send_pause(&urls, std::slice::from_ref(&s.raw)).await);
        assert_eq!(c.lock().unwrap().sent, vec![s.raw.clone()]);
        let tx = decode(&s.raw);
        assert_eq!(tx.to(), Some(Address::repeat_byte(2)));
        assert_eq!(
            tx.input()[..],
            alloy::sol_types::SolCall::abi_encode(&IMakinaXModule::pauseCall {})
        );
        // Every connection down is an error, never a silent success.
        let none = [dead().await];
        assert!(!send_pause(&none, &[s.raw]).await);
        assert!(
            sign_pause(&none, &w, &scope(&w), &PauseNonce::Next(0))
                .await
                .is_err()
        );
    }

    /// A connection that takes the call and never answers doesn't hold up the next Safe's pause, and
    /// the connection that works still gets every transaction, in order.
    #[tokio::test]
    async fn a_connection_that_never_answers_does_not_hold_up_a_pause() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let silent = crate::mock_rpc_url(&listener);
        let held = tokio::spawn(async move {
            let mut open = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                open.push(socket);
            }
        });
        let c = chain();
        let good = [serve(c.clone()).await];
        let w = wallet();
        let first = signed(&good, &w, PauseNonce::Next(0)).await.raw;
        let second = signed(&good, &w, PauseNonce::Next(1)).await.raw;
        let raws = [first, second];
        let secs = std::time::Duration::from_secs;
        let started = std::time::Instant::now();
        let both = [silent.clone(), good[0].clone()];
        assert!(send_pause_within(&both, &raws, secs(20), secs(1)).await);
        assert!(started.elapsed() < secs(10), "{:?}", started.elapsed());
        assert_eq!(c.lock().unwrap().sent, raws);
        // Nobody answers: it ends at the cap, and it isn't called sent.
        let started = std::time::Instant::now();
        assert!(!send_pause_within(&[silent], &raws, secs(2), secs(1)).await);
        assert!(started.elapsed() < secs(10), "{:?}", started.elapsed());
        held.abort();
    }

    #[tokio::test]
    async fn a_replacement_keeps_the_nonce_pays_more_and_stops_at_the_ceiling() {
        let c = chain();
        let urls = [serve(c.clone()).await];
        let w = wallet();
        let mut a = attempt(signed(&urls, &w, PauseNonce::Next(7)).await);
        assert_eq!(a.nonce, 7, "after another Safe's unmined pause");
        let fees = |a: &PauseAttempt| {
            let tx = decode(a.signed_raw.as_ref().unwrap());
            (
                tx.max_fee_per_gas(),
                tx.max_priority_fee_per_gas().unwrap(),
                tx.nonce(),
            )
        };
        let mut rises = 0;
        while let Some(s) = sign_pause(&urls, &w, &scope(&w), &PauseNonce::Replace(a.clone()))
            .await
            .unwrap()
        {
            let before = fees(&a);
            a = attempt(s);
            let after = fees(&a);
            // A node takes a replacement only when both fees rise by a tenth.
            assert!(after.0 * 10 >= before.0 * 11 && after.1 * 10 >= before.1 * 11);
            assert_eq!(after.2, 7);
            rises += 1;
            assert!(rises < 20, "never without end");
        }
        assert!(rises >= 3, "{rises}");
        // What the guardian can't pay for is not signed; the first one is still sent again.
        c.lock().unwrap().balance = 1;
        let a = attempt(signed(&urls, &w, PauseNonce::Next(0)).await);
        let raised = sign_pause(&urls, &w, &scope(&w), &PauseNonce::Replace(a)).await;
        assert!(raised.unwrap().is_none());
    }

    #[tokio::test]
    async fn a_mined_pause_is_finished_and_an_unmined_one_is_waited_for() {
        let c = chain();
        let url = serve(c.clone()).await;
        let w = wallet();
        let s = scope(&w);
        let provider = orbit_mcp::chain::provider_from_endpoints(&[url], "test").unwrap();
        let mut a = attempt(SignedPause {
            nonce: 0,
            hash: B256::repeat_byte(2),
            raw: Bytes::new(),
        });
        a.replaced = vec![B256::repeat_byte(1)];
        let outcome = async || pause_outcome(&provider, &s, &a).await.unwrap();
        assert_eq!(outcome().await, PauseOutcome::Waiting);
        // The version with the lower fee was the one mined: paused, then unpaused by the owner.
        c.lock().unwrap().mined = vec![(B256::repeat_byte(1), true)];
        c.lock().unwrap().mined_nonces = 1;
        assert_eq!(outcome().await, PauseOutcome::Lifted(1_000));
        // Still paused: the next poll reads it and closes the trip.
        c.lock().unwrap().paused = true;
        assert_eq!(outcome().await, PauseOutcome::Waiting);
        c.lock().unwrap().paused = false;
        c.lock().unwrap().mined = vec![(B256::repeat_byte(2), false)];
        assert_eq!(outcome().await, PauseOutcome::Failed, "reverted");
        c.lock().unwrap().mined.clear();
        assert_eq!(outcome().await, PauseOutcome::Failed, "its nonce was used");
    }
}
