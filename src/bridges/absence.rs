//! A bridge send closes on proof that it never reached its source chain,
//! and reopens if it ever appears. Generic: the chain's own `finalized` head,
//! every configured endpoint, no Orbit-invented clocks.
//!
//! Proof is POSITIVE evidence only. A `null` answer from a
//! transaction or receipt lookup is never evidence on its own — nodes prune
//! their lookup indexes (about 54 days on Base, about 7 on Arbitrum), so a
//! real transfer reads as "unknown" once it is old enough. What proves
//! absence:
//! - a send seen mined (it has a block): every endpoint returns that block,
//!   finalized, and this transaction is not in it;
//! - a send never seen mined: every endpoint's finalized nonce for the saved
//!   send slot has moved past it, so the slot was used by something else.
//!
//! A send seen in any other way (a deposit id, a later state) without a block
//! is never closed. Any endpoint error, null block or disagreement is "could
//! not check", which changes nothing.
use std::sync::{Arc, Mutex};

use alloy::primitives::Address;

use crate::{
    indexer::{EventRow, IndexerStore, store::OperationRow},
    reliability::status,
    settings::Settings,
};

/// What every configured endpoint of the source chain says about a send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceTx {
    /// At least one endpoint has the transaction, its receipt, or its block
    /// lists it.
    Present,
    /// Positive evidence on every endpoint that it was never included, as of
    /// the lowest finalized head.
    Absent { finalized: u64 },
    /// No endpoint has it, and none serves a `finalized` head.
    NoFinality { absent_everywhere: bool },
    /// Every endpoint answered and none has the send, but the chain has no
    /// finality and the saved send slot is not used yet: the transfer may
    /// still go through.
    SlotOpen,
    /// Could not prove anything: a read error, a wrong chain, a null block,
    /// mixed finality support, finality not yet past the send, or no
    /// positive evidence to check. Never evidence of anything.
    Unobservable,
}

/// The positive evidence a row allows Orbit to look for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Evidence {
    /// The send was seen mined in this block.
    Mined { block: u64 },
    /// The send was never seen mined; this is its saved send slot.
    Slot { from: Address, nonce: u64 },
    /// Seen in some other way (a deposit id, a later state) without a
    /// block: it is on the network, and nothing here can say otherwise.
    Seen,
    /// Never seen mined and no send slot saved: nothing can prove absence.
    Unknown,
    /// Only ask whether it is present (the watch list; nothing else needed).
    PresenceOnly,
}

/// Which evidence can settle this bridge row. A deposit id or a later
/// state is checked FIRST — a recorded block that was later reorged out must
/// never make a real transfer closable.
pub fn evidence_for(op: &OperationRow, p: &crate::bridges::PendingBridge) -> Evidence {
    if p.deposit_id.is_some() || p.state != crate::bridges::BridgeState::Sent {
        return Evidence::Seen;
    }
    if let Some(block) = p.sent_block {
        return Evidence::Mined { block };
    }
    match crate::reliability::parse_broadcast_probe(&op.detail_json) {
        Some(probe) if probe.chain == p.source_chain && probe.target != "dev" => Evidence::Slot {
            from: probe.from,
            nonce: probe.nonce,
        },
        _ => Evidence::Unknown,
    }
}

/// [`evidence_for`], plus what the sweep itself has seen: a send the
/// sweep once saw on the network stays `Seen`, whatever a pruned lookup or
/// its own used slot says later.
pub fn evidence_with_history(
    op: &OperationRow,
    p: &crate::bridges::PendingBridge,
    absence: Option<&crate::indexer::store::AbsenceRow>,
) -> Evidence {
    if absence.is_some_and(|a| a.seen_unix.is_some()) {
        return Evidence::Seen;
    }
    evidence_for(op, p)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Wait,
    Record { finalized: u64 },
    Close,
    Forget,
    Reopen,
    Nothing,
}

enum RpcError {
    /// No usable answer: transport failure, HTTP error, unreadable body, or
    /// an error object without a numeric code.
    Unreachable,
    /// The endpoint answered with a typed JSON-RPC error code. Which codes
    /// mean "no finality here" is the caller's choice ([`BRIDGE_NO_FINALITY`]).
    Refused(i64),
}

/// For the bridge sweep only the typed invalid-params error (EIP-1474
/// `-32602`) is a refusal of the `finalized` tag. Wording is never matched:
/// a lagging node's transient error can mention a block tag too.
pub const BRIDGE_NO_FINALITY: &[i64] = &[-32602];

async fn rpc(
    client: &reqwest::Client,
    url: &str,
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value, RpcError> {
    let body = serde_json::json!({"jsonrpc":"2.0","id":1,"method":method,"params":params});
    crate::chain::pacing::wait_turn(url).await;
    let resp = client
        .post(url)
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .map_err(|_| RpcError::Unreachable)?;
    if resp.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
        crate::chain::pacing::note_rate_limited(url, None);
    }
    if !resp.status().is_success() {
        return Err(RpcError::Unreachable);
    }
    let bytes = resp.bytes().await.map_err(|_| RpcError::Unreachable)?;
    let v: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| RpcError::Unreachable)?;
    if let Some(error) = v.get("error") {
        return Err(
            match error.get("code").and_then(serde_json::Value::as_i64) {
                Some(code) => RpcError::Refused(code),
                None => RpcError::Unreachable,
            },
        );
    }
    // A reply with neither `result` nor `error` is not an answer: never read
    // as a `null` (which can be evidence).
    v.get("result").cloned().ok_or(RpcError::Unreachable)
}

fn hex_u64(v: &serde_json::Value) -> Option<u64> {
    u64::from_str_radix(v.as_str()?.trim_start_matches("0x"), 16).ok()
}

/// What one endpoint proves about `tx_hash`.
enum Proof {
    /// Not in finalized history; for a block proof, the block's hash (every
    /// endpoint must name the same block).
    Absent(Option<String>),
    /// Could not prove it.
    No,
    /// Its block lists it: it is on the network.
    Listed,
}

/// Has the operator's nonce at `tag` moved past the saved slot? `None` when
/// the endpoint could not say.
async fn slot_state(
    client: &reqwest::Client,
    url: &str,
    from: Address,
    nonce: u64,
    tag: &str,
) -> Option<bool> {
    rpc(
        client,
        url,
        "eth_getTransactionCount",
        serde_json::json!([format!("{from:?}"), tag]),
    )
    .await
    .ok()
    .as_ref()
    .and_then(hex_u64)
    .map(|n| n > nonce)
}

/// Both lookups for `tx_hash` on one endpoint: `Some(true)` = it has it,
/// `Some(false)` = both answered null, `None` = could not ask.
async fn lookups_find(client: &reqwest::Client, url: &str, tx_hash: &str) -> Option<bool> {
    let tx = rpc(
        client,
        url,
        "eth_getTransactionByHash",
        serde_json::json!([tx_hash]),
    )
    .await;
    let rc = rpc(
        client,
        url,
        "eth_getTransactionReceipt",
        serde_json::json!([tx_hash]),
    )
    .await;
    match (tx, rc) {
        (Ok(t), _) if !t.is_null() => Some(true),
        (_, Ok(r)) if !r.is_null() => Some(true),
        (Ok(_), Ok(_)) => Some(false),
        _ => None,
    }
}

/// Has the operator's nonce at `tag` moved past the saved slot? An error or
/// an unreadable answer is "no".
async fn slot_used(
    client: &reqwest::Client,
    url: &str,
    from: Address,
    nonce: u64,
    tag: &str,
) -> bool {
    slot_state(client, url, from, nonce, tag).await == Some(true)
}

/// One endpoint's positive proof that `tx_hash` is not in finalized history.
async fn endpoint_proves_absence(
    client: &reqwest::Client,
    url: &str,
    tx_hash: &str,
    evidence: &Evidence,
    finalized: u64,
) -> Proof {
    match evidence {
        Evidence::Mined { block } => {
            if finalized < *block {
                return Proof::No;
            }
            let Ok(b) = rpc(
                client,
                url,
                "eth_getBlockByNumber",
                serde_json::json!([format!("0x{block:x}"), false]),
            )
            .await
            else {
                return Proof::No;
            };
            let Some(txs) = b.get("transactions").and_then(|t| t.as_array()) else {
                return Proof::No; // a null block proves nothing
            };
            if txs
                .iter()
                .filter_map(|t| t.as_str())
                .any(|h| h.eq_ignore_ascii_case(tx_hash))
            {
                return Proof::Listed;
            }
            match (hex_u64(&b["number"]), b["hash"].as_str()) {
                (Some(n), Some(hash)) if n == *block => {
                    Proof::Absent(Some(hash.to_ascii_lowercase()))
                }
                _ => Proof::No,
            }
        }
        Evidence::Slot { from, nonce } => {
            if slot_used(client, url, *from, *nonce, "finalized").await {
                Proof::Absent(None)
            } else {
                Proof::No
            }
        }
        Evidence::Seen | Evidence::Unknown | Evidence::PresenceOnly => Proof::No,
    }
}

/// Whether every configured endpoint of `chain` answered, and none has any of `hashes`. A read error
/// or a wrong chain is "no". It says nothing about what may still be sent.
#[cfg(feature = "write")]
pub(crate) async fn nowhere(settings: &Settings, chain: &str, hashes: &[String]) -> bool {
    let (Some(want), Some(endpoints)) = (
        crate::chain::chain_id_for(chain),
        settings.rpc_urls.get(chain),
    ) else {
        return false;
    };
    let urls = endpoints.list();
    let Ok(client) = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .build()
    else {
        return false;
    };
    for url in &urls {
        let chain_id = rpc(&client, url, "eth_chainId", serde_json::json!([])).await;
        if chain_id.ok().as_ref().and_then(hex_u64) != Some(want) {
            return false;
        }
        for hash in hashes {
            if lookups_find(&client, url, hash).await != Some(false) {
                return false;
            }
        }
    }
    !urls.is_empty()
}
/// The configured connections of `chain` that don't answer what [`observe`] and [`nowhere`] ask, each
/// by its place in the list, with its host only where that names nothing private.
#[cfg(feature = "write")]
pub(crate) async fn silent(
    settings: &Settings,
    chain: &str,
    from: Address,
    tx_hash: &str,
) -> Vec<String> {
    let (Some(want), Some(endpoints)) = (
        crate::chain::chain_id_for(chain),
        settings.rpc_urls.get(chain),
    ) else {
        return vec![];
    };
    let Ok(client) = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .build()
    else {
        return vec![];
    };
    let urls = endpoints.list();
    let network = crate::kit_chain::display_name(chain);
    let mut found = vec![];
    for (i, url) in urls.iter().enumerate() {
        let chain_id = rpc(&client, url, "eth_chainId", serde_json::json!([])).await;
        let answers = chain_id.ok().as_ref().and_then(hex_u64) == Some(want)
            && lookups_find(&client, url, tx_hash).await.is_some()
            && rpc(
                &client,
                url,
                "eth_getBlockByNumber",
                serde_json::json!(["finalized", false]),
            )
            .await
            .is_ok_and(|b| hex_u64(&b["number"]).is_some())
            && slot_state(&client, url, from, 0, "finalized")
                .await
                .is_some();
        if answers {
            continue;
        }
        let host = url::Url::parse(url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
            .filter(|h| crate::redact::host_shown_alone(h));
        let mut name = format!("{network} connection {} of {}", i + 1, urls.len());
        if let Some(host) = host {
            name.push_str(&format!(" ({host})"));
        }
        found.push(name);
    }
    found
}
/// The canary rule's verdict ([`canary_check`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CanaryProof {
    /// An endpoint has the transaction.
    Present,
    /// Every endpoint is on the right chain, answered null for the
    /// transaction (when asked) and still finds the canary.
    Absent,
    /// Anything else: a read error, a wrong chain, a missing canary.
    Unknown,
}

/// The canary rule: a provider's
/// "no such transaction" counts only if the same provider still finds an
/// earlier live transaction (`canary`), so its index reaches back past the
/// one asked about. With `check_tx` false, the caller already made the
/// lookups through [`observe`] and only the canary is asked. Read-only;
/// positive evidence only.
pub async fn canary_check(
    settings: &Settings,
    chain: &str,
    tx_hash: &str,
    canary: &str,
    check_tx: bool,
) -> CanaryProof {
    let (Some(want), Some(endpoints)) = (
        crate::chain::chain_id_for(chain),
        settings.rpc_urls.get(chain),
    ) else {
        return CanaryProof::Unknown;
    };
    let urls = endpoints.list();
    if urls.is_empty() || !crate::chain::is_tx_hash(canary) {
        return CanaryProof::Unknown;
    }
    let Ok(client) = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .build()
    else {
        return CanaryProof::Unknown;
    };
    let mut all_absent = true;
    for url in urls {
        let chain_id = rpc(&client, &url, "eth_chainId", serde_json::json!([])).await;
        if chain_id.ok().as_ref().and_then(hex_u64) != Some(want) {
            all_absent = false;
            continue;
        }
        if check_tx {
            match lookups_find(&client, &url, tx_hash).await {
                Some(true) => return CanaryProof::Present,
                Some(false) => {}
                None => {
                    all_absent = false;
                    continue;
                }
            }
        }
        let found = rpc(
            &client,
            &url,
            "eth_getTransactionByHash",
            serde_json::json!([canary]),
        )
        .await
        .ok()
        .and_then(|v| v.get("hash").and_then(|h| h.as_str()).map(str::to_string))
        .is_some_and(|h| crate::chain::is_tx_hash(&h) && h.eq_ignore_ascii_case(canary));
        if !found {
            all_absent = false;
        }
    }
    if all_absent {
        CanaryProof::Absent
    } else {
        CanaryProof::Unknown
    }
}

/// Ask every configured endpoint of `chain` about `tx_hash`. Read-only.
pub async fn observe(
    settings: &Settings,
    chain: &str,
    tx_hash: &str,
    evidence: &Evidence,
) -> SourceTx {
    observe_detailed(settings, chain, tx_hash, evidence).await.0
}

/// [`observe`], with the caller's set of JSON-RPC codes that mean "this
/// endpoint has no `finalized` tag". The upgrade check also accepts `-32601`
/// (method not found); the bridge sweep keeps [`BRIDGE_NO_FINALITY`].
pub async fn observe_with_no_finality_codes(
    settings: &Settings,
    chain: &str,
    tx_hash: &str,
    evidence: &Evidence,
    no_finality: &[i64],
) -> SourceTx {
    observe_inner(settings, chain, tx_hash, evidence, no_finality)
        .await
        .0
}

/// [`observe`], plus the block a `Present` answer placed the send in, when an
/// endpoint said.
pub async fn observe_detailed(
    settings: &Settings,
    chain: &str,
    tx_hash: &str,
    evidence: &Evidence,
) -> (SourceTx, Option<u64>) {
    observe_inner(settings, chain, tx_hash, evidence, BRIDGE_NO_FINALITY).await
}

async fn observe_inner(
    settings: &Settings,
    chain: &str,
    tx_hash: &str,
    evidence: &Evidence,
    no_finality: &[i64],
) -> (SourceTx, Option<u64>) {
    let (Some(want), Some(endpoints)) = (
        crate::chain::chain_id_for(chain),
        settings.rpc_urls.get(chain),
    ) else {
        return (SourceTx::Unobservable, None);
    };
    let urls = endpoints.list();
    if urls.is_empty() {
        return (SourceTx::Unobservable, None);
    }
    let Ok(client) = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .build()
    else {
        return (SourceTx::Unobservable, None);
    };
    let (mut unproven, mut with_final, mut without_final) = (false, false, false);
    let mut lowest: Option<u64> = None;
    let mut block_hashes = std::collections::BTreeSet::new();
    let mut slot_open = false;
    for url in urls {
        let chain_id = rpc(&client, &url, "eth_chainId", serde_json::json!([])).await;
        if chain_id.ok().as_ref().and_then(hex_u64) != Some(want) {
            unproven = true;
            continue;
        }
        let tx = rpc(
            &client,
            &url,
            "eth_getTransactionByHash",
            serde_json::json!([tx_hash]),
        )
        .await;
        let rc = rpc(
            &client,
            &url,
            "eth_getTransactionReceipt",
            serde_json::json!([tx_hash]),
        )
        .await;
        match (tx, rc) {
            (Ok(t), _) if !t.is_null() => {
                return (SourceTx::Present, hex_u64(&t["blockNumber"]));
            }
            (_, Ok(r)) if !r.is_null() => {
                return (SourceTx::Present, hex_u64(&r["blockNumber"]));
            }
            (Ok(_), Ok(_)) => {}
            _ => {
                unproven = true;
                continue;
            }
        }
        if *evidence == Evidence::PresenceOnly {
            unproven = true;
            continue;
        }
        match rpc(
            &client,
            &url,
            "eth_getBlockByNumber",
            serde_json::json!(["finalized", false]),
        )
        .await
        {
            Ok(b) => match hex_u64(&b["number"]) {
                Some(n) => {
                    with_final = true;
                    lowest = Some(lowest.map_or(n, |l| l.min(n)));
                    match endpoint_proves_absence(&client, &url, tx_hash, evidence, n).await {
                        Proof::Listed => {
                            let block = match evidence {
                                Evidence::Mined { block } => Some(*block),
                                _ => None,
                            };
                            return (SourceTx::Present, block);
                        }
                        Proof::Absent(hash) => block_hashes.extend(hash),
                        Proof::No => unproven = true,
                    }
                }
                // A null or unreadable finalized block proves nothing.
                None => unproven = true,
            },
            // The endpoint refuses the tag: no finality here. A saved
            // slot must then be used at the latest head on this endpoint, or
            // the send may still go through.
            Err(RpcError::Refused(code)) if no_finality.contains(&code) => {
                without_final = true;
                if let Evidence::Slot { from, nonce } = evidence {
                    match slot_state(&client, &url, *from, *nonce, "latest").await {
                        // The send may have been mined while Orbit was
                        // checking; ask again after the nonce read.
                        Some(true) => match lookups_find(&client, &url, tx_hash).await {
                            Some(true) => return (SourceTx::Present, None),
                            Some(false) => {}
                            None => unproven = true,
                        },
                        Some(false) => slot_open = true,
                        None => unproven = true,
                    }
                }
            }
            Err(RpcError::Unreachable | RpcError::Refused(_)) => unproven = true,
        }
    }
    let agreed = block_hashes.len() <= 1;
    let obs = match (with_final, without_final) {
        (false, true) if !unproven && slot_open => SourceTx::SlotOpen,
        (false, true) if !unproven => SourceTx::NoFinality {
            absent_everywhere: true,
        },
        (true, false) if !unproven && agreed => match lowest {
            Some(n) => SourceTx::Absent { finalized: n },
            None => SourceTx::Unobservable,
        },
        _ => SourceTx::Unobservable,
    };
    (obs, None)
}

/// Close only after two absences across a finalized advance;
/// reopen a closed row only on presence; anything unobserved waits.
pub fn decide(closed: bool, first_finalized: Option<u64>, obs: &SourceTx) -> Step {
    match (closed, obs) {
        (true, SourceTx::Present) => Step::Reopen,
        (true, _) => Step::Nothing,
        (false, SourceTx::Present) if first_finalized.is_some() => Step::Forget,
        (false, SourceTx::Present) => Step::Nothing,
        (false, SourceTx::Absent { finalized }) => match first_finalized {
            None => Step::Record {
                finalized: *finalized,
            },
            Some(f) if *finalized > f => Step::Close,
            Some(_) => Step::Wait,
        },
        (false, _) => Step::Wait,
    }
}

/// What a person's accepted "not executed" does to the budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attested {
    /// The slot was used by another transaction: release the budget.
    Release,
    /// No slot saved: close tracking, but keep the budget charged.
    KeepCharged,
}

/// A person may close a pending bridge only where the chain has no finality
/// (so Orbit never closes it itself), Orbit's own re-check sees nothing, and
/// Orbit never saw the send mined (a send seen mined is on the network,
/// whatever a lookup says now).
pub fn bridge_attestation(obs: &SourceTx, evidence: &Evidence) -> Result<Attested, &'static str> {
    if matches!(evidence, Evidence::Mined { .. } | Evidence::Seen) {
        return Err("Orbit saw this transfer on the network, so it cannot be marked as not sent.");
    }
    match obs {
        SourceTx::NoFinality {
            absent_everywhere: true,
        } => match evidence {
            // `observe` already required the slot used at the latest head on
            // every endpoint.
            Evidence::Slot { .. } => Ok(Attested::Release),
            // No slot to prove anything with: close tracking only.
            Evidence::Unknown => Ok(Attested::KeepCharged),
            _ => Err("Orbit could not check the network right now; try again shortly."),
        },
        SourceTx::Present => {
            Err("This transfer is on the network, so it cannot be marked as not sent.")
        }
        SourceTx::Absent { .. } => Err(
            "Orbit closes this transfer on its own once the network has finalized past it; nothing to do.",
        ),
        SourceTx::SlotOpen => {
            Err("This transfer may still go through, so it can't be marked as not sent yet.")
        }
        _ => Err("Orbit could not check the network right now; try again shortly."),
    }
}

fn transition_row(op: &OperationRow, to: &str, reason: String, now: i64) -> OperationRow {
    let mut new = op.clone();
    new.status = to.into();
    new.reason = Some(reason);
    new.reason_code = None;
    new.remediation = None;
    new.updated_unix = now;
    new
}

fn transition_event(op: &OperationRow, to: &str, kind: &str, now: i64) -> EventRow {
    EventRow {
        machine: op.machine.clone(),
        block: 0,
        tx_hash: format!("bridge:{}:{}:{now}", op.id, kind),
        log_index: 0,
        kind: kind.into(),
        initiator: "system".into(),
        payload_json: serde_json::json!({"op": op.id, "status": to}).to_string(),
        ts_unix: Some(now),
    }
}

/// The text a reopened transfer carries. `why` names an extra source of the
/// finding (the burn scan); the sweep itself adds nothing.
pub fn reopen_reason(why: Option<&str>) -> String {
    match why {
        Some(why) => format!(
            "This transfer appeared on the network after it was closed ({why}); Orbit is tracking it again."
        ),
        None => {
            "This transfer appeared on the network after it was closed; Orbit is tracking it again."
                .to_string()
        }
    }
}

/// A row closed as never sent turned out to be on the network: track it
/// again and count its spend again, in one atomic step.
pub fn reopen(store: &Arc<Mutex<IndexerStore>>, op: &OperationRow, now: i64, why: Option<&str>) {
    let new = transition_row(op, status::PENDING, reopen_reason(why), now);
    let event = transition_event(op, status::PENDING, "BridgeReopened", now);
    match store.lock().unwrap().reopen_bridge(op, &new, &[event], now) {
        Ok(true) => {
            tracing::warn!(op = %op.id, "a bridge closed as never sent appeared on the network; reopened")
        }
        Ok(false) => {}
        Err(error) => {
            tracing::warn!(op = %op.id, %error, "reopening a bridge failed; nothing changed")
        }
    }
}

/// How many watched rows one pass re-checks: a bound on the
/// work a reconcile pass adds, not a decision threshold.
pub const WATCH_PER_PASS: usize = 16;

/// The longest wait between two re-checks of one watched row.
pub const WATCH_MAX_BACKOFF_S: i64 = 86_400;

/// Is a watched row due for a re-check? Doubling from the poll interval.
pub fn watch_due(
    row: Option<&crate::indexer::store::AbsenceRow>,
    now: i64,
    poll_interval_s: u64,
) -> bool {
    let Some(last) = row.and_then(|r| r.last_checked_unix) else {
        return true;
    };
    // The first re-check waits one poll interval; each later one doubles.
    let doublings = row.map_or(0, |r| r.checks).saturating_sub(1).min(20);
    let wait = (poll_interval_s.max(1) as i64)
        .saturating_mul(1i64 << doublings)
        .min(WATCH_MAX_BACKOFF_S);
    now - last >= wait
}

/// One pass over pending bridge sends (close on proof) and the watch list
/// (reopen on presence). Read-only towards the network.
pub async fn sweep(store: &Arc<Mutex<IndexerStore>>, settings: &Settings, now: i64) {
    let pending: Vec<OperationRow> = {
        let g = store.lock().unwrap();
        // `send_unconfirmed` is the cancel flow's, never closed here.
        g.pending_operations()
            .unwrap_or_default()
            .into_iter()
            .filter(|o| o.kind == "bridge" && o.status == status::PENDING && o.tx_hash.is_some())
            .collect()
    };
    for op in pending {
        let (Some(p), Some(tx)) = (crate::bridges::recovery::canonical(&op), op.tx_hash.clone())
        else {
            continue;
        };
        let absence = match store.lock().unwrap().absence(&op.id) {
            Ok(a) => a,
            Err(_) => continue, // cannot read what was seen: prove nothing
        };
        let evidence = evidence_with_history(&op, &p, absence.as_ref());
        if matches!(evidence, Evidence::Seen | Evidence::Unknown) {
            continue; // nothing could prove it absent; do not ask
        }
        let first = absence.map(|r| r.first_finalized);
        let (obs, seen_block) = observe_detailed(settings, &p.source_chain, &tx, &evidence).await;
        if obs == SourceTx::Present {
            // Keep the sighting; this send can never be proven absent.
            if let Err(error) = store.lock().unwrap().note_seen(&op.id, seen_block, now) {
                tracing::warn!(op = %op.id, %error, "could not record that a bridge send was seen");
            }
            continue;
        }
        match decide(false, first, &obs) {
            Step::Record { finalized } => {
                let _ = store.lock().unwrap().record_absence(&op.id, finalized, now);
            }
            Step::Close => {
                let reason = format!(
                    "This transfer never reached {}: every connected provider shows the network finalized past it without it. Nothing left the Safe. Orbit keeps watching and reopens it if it ever appears.",
                    p.source_chain
                );
                let new = transition_row(&op, status::NOT_ON_CHAIN, reason, now);
                let event = transition_event(&op, status::NOT_ON_CHAIN, "BridgeNotOnChain", now);
                if let Err(error) =
                    store
                        .lock()
                        .unwrap()
                        .close_bridge_absent(&op, &new, &[event], now, true)
                {
                    tracing::warn!(op = %op.id, %error, "closing a bridge failed; nothing changed");
                }
            }
            Step::Forget | Step::Reopen | Step::Wait | Step::Nothing => {}
        }
    }

    // The watch list comes from the rows' own status, bounded
    // per pass and backed off per row.
    let watched: Vec<OperationRow> = {
        let g = store.lock().unwrap();
        g.absence_watch_list()
            .unwrap_or_default()
            .into_iter()
            .filter(|(_, a)| watch_due(a.as_ref(), now, settings.mcp.poll_interval_s))
            .take(WATCH_PER_PASS)
            .map(|(op, _)| op)
            .collect()
    };
    for op in watched {
        let (Some(p), Some(tx)) = (crate::bridges::recovery::canonical(&op), op.tx_hash.clone())
        else {
            let _ = store.lock().unwrap().note_watch_check(&op.id, now);
            continue;
        };
        match observe(settings, &p.source_chain, &tx, &Evidence::PresenceOnly).await {
            SourceTx::Present => reopen(store, &op, now, None),
            _ => {
                let _ = store.lock().unwrap().note_watch_check(&op.id, now);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::sync::atomic::{AtomicUsize, Ordering};

    const TX: &str = "0x4444444444444444444444444444444444444444444444444444444444444444";
    const OTHER_TX: &str = "0x5555555555555555555555555555555555555555555555555555555555555555";
    const OPERATOR: &str = "0x1111111111111111111111111111111111111111";

    /// A source-chain endpoint. Every field is what it answers.
    #[derive(Clone)]
    struct Node {
        /// `eth_getTransactionByHash`/`Receipt` know this hash.
        known: Option<&'static str>,
        /// The finalized head `(number)`; `None` = refuses the tag (-32602).
        finalized: Option<u64>,
        /// An error code for the finalized lookup instead of an answer.
        finalized_error: Option<i64>,
        /// The block at `sent_block`: `Some(txs)` lists them, `None` = null.
        block_txs: Option<Vec<&'static str>>,
        /// The operator's finalized nonce; `None` = error.
        finalized_nonce: Option<u64>,
        /// The operator's latest nonce; `None` = error.
        latest_nonce: Option<u64>,
        /// The message sent with `finalized_error`.
        finalized_error_msg: &'static str,
        /// The hash this endpoint reports for the block at `sent_block`.
        block_hash: &'static str,
        /// Every call except `eth_chainId` is rate limited.
        broken: bool,
        /// The tx/receipt lookups find `TX` after this many of them (a
        /// send mined while Orbit was checking).
        appears_after_lookups: Option<usize>,
        lookups: Arc<AtomicUsize>,
    }

    impl Default for Node {
        fn default() -> Self {
            Node {
                known: None,
                finalized: Some(200),
                finalized_error: None,
                block_txs: None,
                finalized_nonce: None,
                latest_nonce: None,
                finalized_error_msg: "internal error",
                block_hash: "0xb1",
                broken: false,
                appears_after_lookups: None,
                lookups: Arc::new(AtomicUsize::new(0)),
            }
        }
    }

    async fn serve(node: Node) -> (String, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let app = axum::Router::new().route("/", axum::routing::post(
            move |axum::Json(req): axum::Json<Value>| {
                let node = node.clone();
                let counter = counter.clone();
                async move {
                    counter.fetch_add(1, Ordering::SeqCst);
                    let m = req["method"].as_str().unwrap_or_default().to_string();
                    let err = |code: i64, msg: &str| axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":code,"message":msg}}));
                    if node.broken && m != "eth_chainId" {
                        return err(-32005, "rate limited");
                    }
                    let result = match m.as_str() {
                        "eth_chainId" => json!("0x2105"),
                        "eth_getTransactionByHash" | "eth_getTransactionReceipt" => match node
                            .appears_after_lookups
                            .filter(|n| node.lookups.fetch_add(1, Ordering::SeqCst) >= *n)
                            .map(|_| TX)
                            .or(node.known)
                        {
                            Some(h) if req["params"][0] == h => json!({"hash": h, "blockNumber": "0x96"}),
                            _ => Value::Null,
                        },
                        "eth_getBlockByNumber" if req["params"][0] == "finalized" => {
                            if let Some(code) = node.finalized_error {
                                return err(code, node.finalized_error_msg);
                            }
                            match node.finalized {
                                Some(n) => json!({"number": format!("0x{n:x}"), "timestamp": "0x0"}),
                                None => return err(-32602, "unknown block tag"),
                            }
                        }
                        "eth_getBlockByNumber" => match &node.block_txs {
                            Some(txs) => json!({"number": req["params"][0], "hash": node.block_hash, "transactions": txs}),
                            None => Value::Null,
                        },
                        "eth_getTransactionCount" => match if req["params"][1] == "latest" { node.latest_nonce } else { node.finalized_nonce } {
                            Some(n) => json!(format!("0x{n:x}")),
                            None => return err(-32000, "header not found"),
                        },
                        _ => Value::Null,
                    };
                    axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result}))
                }
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        // The port may have served an earlier stand-in; its pace must not carry over.
        crate::chain::pacing::forget(&url);
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (url, calls)
    }

    async fn node(n: Node) -> String {
        serve(n).await.0
    }

    fn settings(urls: &[String]) -> Settings {
        let list = urls
            .iter()
            .map(|u| format!("\"{u}\""))
            .collect::<Vec<_>>()
            .join(", ");
        let toml = format!(
            r#"
[mcp]
[rpc_urls]
base = [{list}]
mainnet = "http://127.0.0.1:1"
[safes.demo]
chain = "base"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000b001"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
"#,
            root = env!("CARGO_MANIFEST_DIR")
        );
        ::config::Config::builder()
            .add_source(::config::File::from_str(&toml, ::config::FileFormat::Toml))
            .build()
            .unwrap()
            .try_deserialize()
            .unwrap()
    }

    fn slot() -> Evidence {
        Evidence::Slot {
            from: OPERATOR.parse().unwrap(),
            nonce: 7,
        }
    }

    /// A send never seen mined is absent only when every endpoint's
    /// finalized nonce has moved past its saved slot and nobody has it.
    #[tokio::test]
    async fn a_never_mined_send_is_absent_only_once_its_slot_is_finalized_past() {
        let passed = Node {
            finalized_nonce: Some(8),
            ..Node::default()
        };
        let s = settings(&[
            node(Node {
                finalized: Some(210),
                ..passed.clone()
            })
            .await,
            node(passed.clone()).await,
        ]);
        assert_eq!(
            observe(&s, "base", TX, &slot()).await,
            SourceTx::Absent { finalized: 200 }
        );
        let not_yet = settings(&[node(Node {
            finalized_nonce: Some(7),
            ..Node::default()
        })
        .await]);
        assert_eq!(
            observe(&not_yet, "base", TX, &slot()).await,
            SourceTx::Unobservable,
            "the slot is not used yet at the finalized head: it may still land"
        );
        let unread = settings(&[node(passed.clone()).await, node(Node::default()).await]);
        assert_eq!(
            observe(&unread, "base", TX, &slot()).await,
            SourceTx::Unobservable,
            "one endpoint could not read the nonce"
        );
        let one_knows = settings(&[
            node(passed.clone()).await,
            node(Node {
                known: Some(TX),
                ..passed.clone()
            })
            .await,
        ]);
        assert_eq!(
            observe(&one_knows, "base", TX, &slot()).await,
            SourceTx::Present
        );
        let no_slot = settings(&[node(passed).await]);
        assert_eq!(
            observe(&no_slot, "base", TX, &Evidence::Unknown).await,
            SourceTx::Unobservable,
            "without a saved slot nothing proves absence"
        );
    }

    /// Null lookups are NOT evidence for a send seen mined (indexes are
    /// pruned). Only its finalized block, fetched on every endpoint without
    /// it, is.
    #[tokio::test]
    async fn a_send_seen_mined_needs_its_block_without_it_on_every_endpoint() {
        let mined = Evidence::Mined { block: 100 };
        let pruned = settings(&[node(Node::default()).await]); // null lookups, null block
        assert_eq!(
            observe(&pruned, "base", TX, &mined).await,
            SourceTx::Unobservable,
            "null answers from a pruned index prove nothing"
        );
        let shows = Node {
            block_txs: Some(vec![OTHER_TX]),
            ..Node::default()
        };
        let s = settings(&[node(shows.clone()).await, node(shows.clone()).await]);
        assert_eq!(
            observe(&s, "base", TX, &mined).await,
            SourceTx::Absent { finalized: 200 }
        );
        let one_null = settings(&[node(shows.clone()).await, node(Node::default()).await]);
        assert_eq!(
            observe(&one_null, "base", TX, &mined).await,
            SourceTx::Unobservable
        );
        let listed = settings(&[node(Node {
            block_txs: Some(vec![TX]),
            ..Node::default()
        })
        .await]);
        assert_eq!(
            observe(&listed, "base", TX, &mined).await,
            SourceTx::Present,
            "its block lists it"
        );
        let early = settings(&[node(shows).await]);
        assert_eq!(
            observe(&early, "base", TX, &Evidence::Mined { block: 205 }).await,
            SourceTx::Unobservable,
            "finality has not passed the send yet"
        );
        assert_eq!(
            observe(&s, "base", TX, &Evidence::Seen).await,
            SourceTx::Unobservable,
            "seen without a block: never provably absent"
        );
    }

    /// A rate-limited or failing endpoint is "could not ask",
    /// never "not found", and never advances the evidence clock.
    #[tokio::test]
    async fn an_rpc_error_never_moves_the_absence_clock() {
        let ok = Node {
            finalized_nonce: Some(8),
            ..Node::default()
        };
        let s = settings(&[
            node(ok.clone()).await,
            node(Node { broken: true, ..ok }).await,
        ]);
        let obs = observe(&s, "base", TX, &slot()).await;
        assert_eq!(obs, SourceTx::Unobservable);
        assert_eq!(decide(false, None, &obs), Step::Wait);
        assert_eq!(decide(false, Some(150), &obs), Step::Wait);
        assert_eq!(
            decide(
                false,
                Some(150),
                &SourceTx::NoFinality {
                    absent_everywhere: true
                }
            ),
            Step::Wait
        );
    }

    /// Only an explicit refusal of the block tag means "no finality"; a
    /// transient server error on a finality chain is "could not check", so it
    /// never opens the person's attestation gate.
    #[tokio::test]
    async fn a_transient_finality_error_is_could_not_check() {
        let transient = settings(&[node(Node {
            finalized_error: Some(-32603),
            ..Node::default()
        })
        .await]);
        let obs = observe(&transient, "base", TX, &Evidence::Unknown).await;
        assert_eq!(obs, SourceTx::Unobservable);
        assert!(bridge_attestation(&obs, &Evidence::Unknown).is_err());
        let refuses = settings(&[node(Node {
            finalized: None,
            ..Node::default()
        })
        .await]);
        assert_eq!(
            observe(&refuses, "base", TX, &Evidence::Unknown).await,
            SourceTx::NoFinality {
                absent_everywhere: true
            }
        );
    }

    #[test]
    fn closing_needs_two_absences_across_a_finalized_advance_and_reopening_needs_presence() {
        assert_eq!(
            decide(false, None, &SourceTx::Absent { finalized: 200 }),
            Step::Record { finalized: 200 }
        );
        assert_eq!(
            decide(false, Some(200), &SourceTx::Absent { finalized: 200 }),
            Step::Wait
        );
        assert_eq!(
            decide(false, Some(200), &SourceTx::Absent { finalized: 201 }),
            Step::Close
        );
        assert_eq!(decide(false, Some(200), &SourceTx::Present), Step::Forget);
        assert_eq!(decide(true, Some(200), &SourceTx::Present), Step::Reopen);
        assert_eq!(
            decide(true, Some(200), &SourceTx::Absent { finalized: 300 }),
            Step::Nothing
        );
    }

    #[test]
    fn a_person_may_close_only_where_the_chain_has_no_finality_and_orbit_sees_nothing() {
        let none = SourceTx::NoFinality {
            absent_everywhere: true,
        };
        assert!(bridge_attestation(&none, &Evidence::Unknown).is_ok());
        assert!(bridge_attestation(&none, &slot()).is_ok());
        assert!(
            bridge_attestation(&none, &Evidence::Mined { block: 1 }).is_err(),
            "C1: a send Orbit saw mined is on the network"
        );
        assert!(bridge_attestation(&none, &Evidence::Seen).is_err());
        assert!(bridge_attestation(&SourceTx::Present, &Evidence::Unknown).is_err());
        assert!(
            bridge_attestation(&SourceTx::Absent { finalized: 1 }, &Evidence::Unknown).is_err()
        );
        assert!(bridge_attestation(&SourceTx::Unobservable, &Evidence::Unknown).is_err());
    }

    fn row_with(id: &str, st: &str, sent_block: Option<u64>, probe: bool) -> OperationRow {
        let mut detail = json!({"bridge":"cctp_v2","bridge_id":3,"source_chain":"base","dest_chain":"mainnet","dest_chain_id":1,
            "input_token":"0x0303030303030303030303030303030303030303","output_token":"0x0404040404040404040404040404040404040404",
            "input_amount":"1000000","min_output_amount":"1000000","output_amount":"1000000",
            "recipient":"0x5aFE00000000000000000000000000000000A001","sent_unix":1,"state":"sent"});
        if let Some(b) = sent_block {
            detail["sent_block"] = json!(b);
        }
        if probe {
            detail["broadcast_probe"] =
                json!({"from": OPERATOR, "chain": "base", "nonce": 7, "target": "mainnet"});
        }
        OperationRow {
            id: id.into(),
            machine: "demo".into(),
            kind: "bridge".into(),
            status: st.into(),
            reason_code: None,
            reason: None,
            remediation: None,
            tx_hash: Some(TX.into()),
            detail_json: detail.to_string(),
            created_unix: 1,
            updated_unix: 1,
        }
    }

    /// A never-mined send with its saved slot: the phantom the rule exists for.
    fn phantom_row(id: &str, st: &str) -> OperationRow {
        row_with(id, st, None, true)
    }

    fn new_store() -> (tempfile::TempDir, Arc<Mutex<IndexerStore>>) {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(
            IndexerStore::open(&dir.path().join("t.db")).unwrap(),
        ));
        (dir, store)
    }

    fn status_of(store: &Arc<Mutex<IndexerStore>>, id: &str) -> String {
        store
            .lock()
            .unwrap()
            .get_operation(id)
            .unwrap()
            .unwrap()
            .status
    }

    fn slot_passed(finalized: u64) -> Node {
        Node {
            finalized: Some(finalized),
            finalized_nonce: Some(8),
            ..Node::default()
        }
    }

    #[tokio::test]
    async fn a_phantom_bridge_closes_on_proof_and_reopens_when_it_appears() {
        let (_d, store) = new_store();
        store
            .lock()
            .unwrap()
            .record_operation(&phantom_row("phantom", status::PENDING))
            .unwrap();

        sweep(&store, &settings(&[node(slot_passed(200)).await]), 10).await;
        assert_eq!(
            status_of(&store, "phantom"),
            status::PENDING,
            "one sighting is not proof"
        );
        sweep(&store, &settings(&[node(slot_passed(201)).await]), 20).await;
        let closed = store
            .lock()
            .unwrap()
            .get_operation("phantom")
            .unwrap()
            .unwrap();
        assert_eq!(closed.status, status::NOT_ON_CHAIN);
        assert!(
            !closed.reason.unwrap().contains("0x"),
            "no hashes in owner text"
        );
        assert!(
            store
                .lock()
                .unwrap()
                .pending_operations()
                .unwrap()
                .is_empty(),
            "out of the resolver and in-flight NAV"
        );

        sweep(
            &store,
            &settings(&[node(Node {
                known: Some(TX),
                ..Node::default()
            })
            .await]),
            20 + 60,
        )
        .await;
        let reopened = store
            .lock()
            .unwrap()
            .get_operation("phantom")
            .unwrap()
            .unwrap();
        assert_eq!(reopened.status, status::PENDING, "reopened");
        assert_eq!(
            reopened.reason.as_deref(),
            Some(reopen_reason(None).as_str()),
            "M5: one plain sentence"
        );
        assert!(!reopen_reason(None).contains("("));
    }

    /// A send Orbit saw mined (its block is known)
    /// is NEVER closed on null lookups, however far finality advances — a
    /// pruned index must not close a real transfer.
    #[tokio::test]
    async fn a_bridge_seen_mined_is_never_closed_on_null_lookups() {
        let (_d, store) = new_store();
        for (id, block, probe) in [("mined", Some(100), true), ("deposit", None, false)] {
            let mut row = row_with(id, status::PENDING, block, probe);
            if block.is_none() {
                let mut d: Value = serde_json::from_str(&row.detail_json).unwrap();
                d["deposit_id"] = json!("42");
                row.detail_json = d.to_string();
            }
            store.lock().unwrap().record_operation(&row).unwrap();
        }
        for (i, fin) in [200u64, 201, 300, 400].into_iter().enumerate() {
            sweep(
                &store,
                &settings(&[node(slot_passed(fin)).await]),
                10 + i as i64,
            )
            .await;
        }
        assert_eq!(status_of(&store, "mined"), status::PENDING);
        assert_eq!(status_of(&store, "deposit"), status::PENDING);
    }

    fn net_charges(store: &Arc<Mutex<IndexerStore>>) -> i64 {
        store
            .lock()
            .unwrap()
            .spends_since("demo", 0)
            .unwrap()
            .iter()
            .map(|r| if r.kind == "release" { -1 } else { 1 })
            .sum()
    }

    fn spend(id: &str) -> crate::indexer::store::SpendRow {
        crate::indexer::store::SpendRow {
            machine: "demo".into(),
            ts_unix: 1,
            kind: "increase".into(),
            notional_raw: "1000000".into(),
            ref_id: id.into(),
            recipient: None,
        }
    }

    async fn close_then_reopen(store: &Arc<Mutex<IndexerStore>>) {
        sweep(store, &settings(&[node(slot_passed(200)).await]), 10).await;
        sweep(store, &settings(&[node(slot_passed(201)).await]), 20).await;
        assert_eq!(status_of(store, "phantom"), status::NOT_ON_CHAIN);
    }

    /// A send that turns up after
    /// it was closed counts against the budget again.
    #[tokio::test]
    async fn a_reopened_bridge_counts_its_spend_again() {
        let (_d, store) = new_store();
        store
            .lock()
            .unwrap()
            .record_operation(&phantom_row("phantom", status::PENDING))
            .unwrap();
        store
            .lock()
            .unwrap()
            .record_spend(&spend("phantom"))
            .unwrap();
        close_then_reopen(&store).await;
        assert_eq!(net_charges(&store), 0, "closed as never sent: released");
        let attempts = store.lock().unwrap().attempts("phantom").unwrap();
        assert_eq!(
            attempts.last().unwrap().status,
            status::NOT_ON_CHAIN,
            "the close is in the history"
        );
        sweep(
            &store,
            &settings(&[node(Node {
                known: Some(TX),
                ..Node::default()
            })
            .await]),
            20 + 60,
        )
        .await;
        assert_eq!(
            net_charges(&store),
            1,
            "it went out after all: charged again"
        );
        let a = store.lock().unwrap().absence("phantom").unwrap().unwrap();
        assert!(
            a.closed_unix.is_none(),
            "off the watch list once tracked again"
        );
        assert!(
            a.seen_unix.is_some(),
            "SF-2: and remembered as seen on the network"
        );
    }

    /// A close that DISCARDED an open hold (no charge yet) restores it as
    /// a charge on reopen, so a real spend never counts as zero.
    #[tokio::test]
    async fn a_reopened_bridge_restores_a_discarded_hold_as_a_charge() {
        let (_d, store) = new_store();
        store
            .lock()
            .unwrap()
            .record_operation(&phantom_row("phantom", status::PENDING))
            .unwrap();
        store
            .lock()
            .unwrap()
            .reserve_policy(&spend("phantom"))
            .unwrap();
        close_then_reopen(&store).await;
        assert_eq!(
            net_charges(&store),
            0,
            "the hold was discarded, nothing charged"
        );
        sweep(
            &store,
            &settings(&[node(Node {
                known: Some(TX),
                ..Node::default()
            })
            .await]),
            20 + 60,
        )
        .await;
        assert_eq!(net_charges(&store), 1, "the real spend counts");
        let charge = store
            .lock()
            .unwrap()
            .spends_since("demo", 0)
            .unwrap()
            .pop()
            .unwrap();
        assert_eq!(
            (charge.kind.as_str(), charge.notional_raw.as_str()),
            ("increase", "1000000")
        );
    }

    /// The watch list is the rows' own status, so a closed row with no
    /// absence record (an interrupted close) is still watched and reopened.
    #[tokio::test]
    async fn a_closed_row_without_an_absence_record_is_still_watched() {
        let (_d, store) = new_store();
        store
            .lock()
            .unwrap()
            .record_operation(&phantom_row("closed", status::NOT_ON_CHAIN))
            .unwrap();
        assert!(store.lock().unwrap().absence("closed").unwrap().is_none());
        sweep(
            &store,
            &settings(&[node(Node {
                known: Some(TX),
                ..Node::default()
            })
            .await]),
            30,
        )
        .await;
        assert_eq!(status_of(&store, "closed"), status::PENDING);
    }

    /// The watch list backs off per row and is capped per pass.
    #[tokio::test]
    async fn the_watch_list_backs_off_and_is_bounded_per_pass() {
        let (_d, store) = new_store();
        for i in 0..(WATCH_PER_PASS + 1) {
            store
                .lock()
                .unwrap()
                .record_operation(&phantom_row(&format!("w{i:02}"), status::NOT_ON_CHAIN))
                .unwrap();
        }
        let (url, calls) = serve(Node::default()).await;
        let s = settings(&[url]);
        sweep(&store, &s, 1_000).await;
        let checked = |store: &Arc<Mutex<IndexerStore>>| {
            (0..(WATCH_PER_PASS + 1))
                .filter(|i| {
                    store
                        .lock()
                        .unwrap()
                        .absence(&format!("w{i:02}"))
                        .unwrap()
                        .and_then(|a| a.last_checked_unix)
                        .is_some()
                })
                .count()
        };
        assert_eq!(checked(&store), WATCH_PER_PASS, "capped per pass");
        let after_first = calls.load(Ordering::SeqCst);
        sweep(&store, &s, 1_001).await;
        assert_eq!(
            checked(&store),
            WATCH_PER_PASS + 1,
            "the one left over is next"
        );
        let second = calls.load(Ordering::SeqCst) - after_first;
        assert!(
            second <= 3,
            "the rows just checked wait their backoff: {second} calls"
        );
        assert!(!watch_due(
            store.lock().unwrap().absence("w00").unwrap().as_ref(),
            1_001,
            60
        ));
        assert!(watch_due(
            store.lock().unwrap().absence("w00").unwrap().as_ref(),
            1_000 + 60,
            60
        ));
    }

    /// An unconfirmed send belongs to the cancel flow; absence never
    /// closes it, however long the chain has been finalized past it.
    #[tokio::test]
    async fn an_unconfirmed_send_is_left_to_the_cancel_flow() {
        let (_d, store) = new_store();
        store
            .lock()
            .unwrap()
            .record_operation(&phantom_row("unsure", status::SEND_UNCONFIRMED))
            .unwrap();
        sweep(&store, &settings(&[node(slot_passed(200)).await]), 10).await;
        sweep(&store, &settings(&[node(slot_passed(201)).await]), 20).await;
        assert_eq!(status_of(&store, "unsure"), status::SEND_UNCONFIRMED);
    }

    /// An attested close on a chain without finality is watched the same way.
    #[tokio::test]
    async fn an_attested_close_reopens_when_the_send_appears() {
        let (_d, store) = new_store();
        store
            .lock()
            .unwrap()
            .record_operation(&phantom_row("attested", status::NOT_EXECUTED_ATTESTED))
            .unwrap();
        sweep(
            &store,
            &settings(&[node(Node {
                known: Some(TX),
                finalized: None,
                ..Node::default()
            })
            .await]),
            30,
        )
        .await;
        assert_eq!(status_of(&store, "attested"), status::PENDING);
    }

    /// A deposit id or a later state outranks a recorded block — a
    /// reorged block must never make a real transfer closable. Not queried.
    #[tokio::test]
    async fn a_recorded_block_never_outranks_a_deposit_id() {
        let (_d, store) = new_store();
        let mut row = row_with("dep", status::PENDING, Some(100), true);
        let mut d: Value = serde_json::from_str(&row.detail_json).unwrap();
        d["deposit_id"] = json!("42");
        row.detail_json = d.to_string();
        let p = crate::bridges::recovery::canonical(&row).unwrap();
        assert_eq!(evidence_for(&row, &p), Evidence::Seen);
        store.lock().unwrap().record_operation(&row).unwrap();
        let (url, calls) = serve(Node {
            block_txs: Some(vec![OTHER_TX]),
            ..slot_passed(300)
        })
        .await;
        for t in [10, 20, 30] {
            sweep(&store, &settings(std::slice::from_ref(&url)), t).await;
        }
        assert_eq!(status_of(&store, "dep"), status::PENDING);
        assert_eq!(calls.load(Ordering::SeqCst), 0, "never queried");
    }

    /// Once the sweep sees a send on the network, that sighting is
    /// kept; a later pruned lookup plus its own used slot never closes it.
    #[tokio::test]
    async fn a_send_seen_once_is_never_closed_later_on_slot_proof() {
        let (_d, store) = new_store();
        store
            .lock()
            .unwrap()
            .record_operation(&phantom_row("seen", status::PENDING))
            .unwrap();
        sweep(
            &store,
            &settings(&[node(Node {
                known: Some(TX),
                ..slot_passed(150)
            })
            .await]),
            10,
        )
        .await;
        for (t, fin) in [(20, 200u64), (30, 201), (40, 300)] {
            sweep(&store, &settings(&[node(slot_passed(fin)).await]), t).await;
        }
        assert_eq!(status_of(&store, "seen"), status::PENDING);
        let a = store.lock().unwrap().absence("seen").unwrap().unwrap();
        assert_eq!(a.seen_block, Some(150), "the block it was seen in is kept");
    }

    /// The "block without it" proof needs every endpoint to agree on
    /// which block that is.
    #[tokio::test]
    async fn endpoints_that_disagree_on_the_block_prove_nothing() {
        let a = Node {
            block_txs: Some(vec![OTHER_TX]),
            ..Node::default()
        };
        let b = Node {
            block_hash: "0xb2",
            ..a.clone()
        };
        let s = settings(&[node(a).await, node(b).await]);
        assert_eq!(
            observe(&s, "base", TX, &Evidence::Mined { block: 100 }).await,
            SourceTx::Unobservable
        );
    }

    /// The earlier transaction has to be found on every connection, not only on the first.
    #[tokio::test]
    async fn the_canary_is_asked_of_every_connection() {
        let knows = Node {
            known: Some(OTHER_TX),
            ..Node::default()
        };
        let (a, a_calls) = serve(knows.clone()).await;
        let (b, b_calls) = serve(knows).await;
        let both = settings(&[a.clone(), b]);
        assert!(matches!(
            canary_check(&both, "base", TX, OTHER_TX, true).await,
            CanaryProof::Absent
        ));
        assert_eq!(
            a_calls.load(Ordering::SeqCst),
            b_calls.load(Ordering::SeqCst)
        );
        let one_without = settings(&[a, node(Node::default()).await]);
        assert!(matches!(
            canary_check(&one_without, "base", TX, OTHER_TX, true).await,
            CanaryProof::Unknown
        ));
    }

    /// Only the typed invalid-params refusal means "no finality"; a
    /// message that merely mentions a block tag is "could not check".
    #[tokio::test]
    async fn only_the_typed_refusal_means_no_finality() {
        let worded = settings(&[node(Node {
            finalized_error: Some(-32000),
            finalized_error_msg: "unknown block tag",
            ..Node::default()
        })
        .await]);
        assert_eq!(
            observe(&worded, "base", TX, &Evidence::Unknown).await,
            SourceTx::Unobservable
        );
    }

    /// On a chain without finality a person's "not executed" for a
    /// send with a saved slot needs that slot used at the latest head on
    /// every endpoint; otherwise the send may still go through.
    #[tokio::test]
    async fn an_attested_close_with_a_slot_needs_the_slot_used() {
        let waiting = settings(&[node(Node {
            finalized: None,
            latest_nonce: Some(7),
            ..Node::default()
        })
        .await]);
        let obs = observe(&waiting, "base", TX, &slot()).await;
        assert!(bridge_attestation(&obs, &slot()).is_err(), "{obs:?}");
        let used = settings(&[
            node(Node {
                finalized: None,
                latest_nonce: Some(8),
                ..Node::default()
            })
            .await,
            node(Node {
                finalized: None,
                latest_nonce: Some(9),
                ..Node::default()
            })
            .await,
        ]);
        let obs = observe(&used, "base", TX, &slot()).await;
        assert_eq!(bridge_attestation(&obs, &slot()), Ok(Attested::Release));
        // No slot saved: the person may close tracking, but the budget stays.
        let none = settings(&[node(Node {
            finalized: None,
            ..Node::default()
        })
        .await]);
        let obs = observe(&none, "base", TX, &Evidence::Unknown).await;
        assert_eq!(
            bridge_attestation(&obs, &Evidence::Unknown),
            Ok(Attested::KeepCharged)
        );
    }

    /// A send mined between Orbit's first lookups and its nonce read is
    /// caught by the repeated lookups — never released as "not sent".
    #[tokio::test]
    async fn a_send_mined_during_the_slot_check_is_never_released() {
        let s = settings(&[node(Node {
            finalized: None,
            latest_nonce: Some(8),
            appears_after_lookups: Some(2),
            ..Node::default()
        })
        .await]);
        let obs = observe(&s, "base", TX, &slot()).await;
        assert_eq!(obs, SourceTx::Present);
        assert!(bridge_attestation(&obs, &slot()).is_err());
    }

    /// An unused slot is refused in plain words: it may still go through.
    #[tokio::test]
    async fn an_unused_slot_says_the_transfer_may_still_go_through() {
        let s = settings(&[node(Node {
            finalized: None,
            latest_nonce: Some(7),
            ..Node::default()
        })
        .await]);
        let obs = observe(&s, "base", TX, &slot()).await;
        let why = bridge_attestation(&obs, &slot()).unwrap_err();
        assert!(why.contains("may still go through"), "{why}");
        assert!(!why.contains("try again shortly"));
    }
}
