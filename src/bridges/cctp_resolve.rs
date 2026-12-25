//! The CCTP arm of the destination-event resolver: gathers chain facts for
//! [`crate::bridges::cctp_claim::decide`] and acts on its verdict.
//!
//! Follows `bridges::resolve`'s pattern (`poll_pending` loop, chunked-and-cursored `getLogs`,
//! never-silent `EventRow`, a failed read leaves the op pending). Unlike Across, CCTP must be
//! claimed, so this arm can also act.
//!
//! Correlation is by nonce: `MintAndWithdraw` carries the recipient and amount but not the
//! message nonce, so the scan finds `MessageReceived` with our nonce in `topics[2]` and reads
//! the `MintAndWithdraw` from that transaction.
//!
//! This arm is the only sanctioned CCTP claim path; `cctp_submit` is the narrow deterministic
//! tool it goes through.

// Needed only by this file's `#[cfg(test)]` submodules (via `use super::*`); the
// unused-import lint does not see through an anonymous trait import.
#[allow(unused_imports)]
use crate::chain::ProvidersExt as _;
use alloy::{
    primitives::{Address, B256, U256},
    providers::Provider,
    rpc::types::Filter,
    sol_types::SolEvent,
};

use crate::{
    bridges::{
        BridgeState, PendingBridge,
        cctp::{self, IMessageTransmitterV2, MintAndWithdraw},
        cctp_claim::{self, ClaimAction, ClaimFacts, Escalation, MintInfo},
        iris::{self, Attestation},
    },
    chain::Providers,
    indexer::{EventRow, store::OperationRow},
    reliability::status,
    settings::Settings,
};

/// `MessageReceived(address,uint32,bytes32,bytes32,uint32,bytes)`: identifies which message
/// was claimed; `topics[2]` is the nonce.
pub const MESSAGE_RECEIVED_TOPIC0: &str =
    "0xff48c13eda96b1cceacc6b9edeedc9e9db9d6226afbc30146b720c19d3addb1c";

/// What one resolve pass learned. Kept as data so the decision stays in
/// `cctp_claim::decide` and this module only gathers.
struct Observed {
    refusal: Option<String>,
    /// The burn names the only address that may claim it: watched, never claimed.
    named_claimer: bool,
    attestation: Attestation,
    nonce_used: Option<bool>,
    mint: Option<(MintInfo, &'static str)>,
    forward_state: Option<String>,
    /// The search read up to the block that was newest when this pass began. Only looked up
    /// for a transfer already noted as received.
    searched_to_head: bool,
    /// The destination block at which the message was seen as received. Only looked up until it
    /// is noted.
    received_at: Option<u64>,
}

/// Finds the mint for our message, by nonce, chunked and cursored.
///
/// Returns `(mint, scanned_to)`. A read failure yields `(None, None)`: the op stays pending,
/// because a dead RPC must not look like a transfer that did not arrive.
async fn find_mint(
    p: &mut PendingBridge,
    op: &OperationRow,
    providers: &Providers,
    settings: &Settings,
    nonce: B256,
    now: i64,
) -> (Option<(MintInfo, &'static str)>, Option<u64>) {
    find_mint_with_budget(
        p,
        op,
        providers,
        settings,
        nonce,
        now,
        std::time::Duration::from_secs(25),
    )
    .await
}

async fn find_mint_with_budget(
    p: &mut PendingBridge,
    op: &OperationRow,
    providers: &Providers,
    settings: &Settings,
    nonce: B256,
    now: i64,
    budget: std::time::Duration,
) -> (Option<(MintInfo, &'static str)>, Option<u64>) {
    let mut completed = None;
    match tokio::time::timeout(
        budget,
        find_mint_inner(p, op, providers, settings, nonce, now, &mut completed),
    )
    .await
    {
        Ok(result) => result,
        Err(_) => (None, completed),
    }
}

async fn find_mint_inner(
    p: &mut PendingBridge,
    op: &OperationRow,
    providers: &Providers,
    settings: &Settings,
    nonce: B256,
    now: i64,
    completed: &mut Option<u64>,
) -> (Option<(MintInfo, &'static str)>, Option<u64>) {
    let Some(route) = p.cctp_route.clone() else {
        return (None, None);
    };
    let expected = expected_recipient(p, op, settings);
    let Ok(dest) = providers.get(&p.dest_chain) else {
        return (None, None);
    };
    // A submitted claim's receipt is verified (nonce and mint) before scanning older history;
    // the hash alone never establishes settlement.
    if let Some(tx) = p.claim_tx.as_ref().and_then(|h| h.parse::<B256>().ok())
        && let Ok(Some(receipt)) = dest.get_transaction_receipt(tx).await
        && receipt.status()
        && let Some(mint) = decode_operation_mint(
            receipt.inner.logs(),
            expected,
            &route.destination,
            nonce,
            &p.input_amount,
        )
    {
        return (Some(mint), receipt.block_number);
    }
    let chunk = settings.mcp.event_chunk_size.max(1);
    let Ok(head) = dest.get_block_number().await else {
        return (None, None);
    };
    let topic0: B256 = match MESSAGE_RECEIVED_TOPIC0.parse() {
        Ok(t) => t,
        Err(_) => return (None, None),
    };
    let mut cursor = crate::bridges::resolve::scan_start(p, head, now, chunk);
    let mut scan = super::log_scan::Scan::new(p.dest_scan_window, chunk)
        .on(providers.endpoints(&p.dest_chain));
    while let Some(to) = scan.end(cursor, head) {
        // Filtered on the transmitter AND our nonce: at most a handful of logs
        // ever match, and a match is unambiguous.
        let filter = Filter::new()
            .address(route.destination.message_transmitter)
            .event_signature(topic0)
            .topic2(nonce)
            .from_block(cursor)
            .to_block(to);
        // The caller's time limit can end this pass while the read waits. Then the next pass goes on
        // as after a read without an answer.
        let saved = p.dest_scan_window;
        p.dest_scan_window = Some(scan.window_after(super::log_scan::NO_ANSWER));
        let answer = super::log_scan::read(dest, &filter).await;
        p.dest_scan_window = saved;
        match answer {
            Ok(logs) => {
                if scan.answered() {
                    p.dest_scan_window = Some(scan.window());
                }
                super::note_search_answered(p);
                for log in &logs {
                    let Some(tx) = log.transaction_hash else {
                        continue;
                    };
                    // The message WAS received. What arrived is in the same tx's
                    // MintAndWithdraw — read it rather than assume the amount.
                    match dest.get_transaction_receipt(tx).await {
                        Ok(Some(receipt)) if receipt.status() => {
                            if let Some((m, how)) = decode_operation_mint(
                                receipt.inner.logs(),
                                expected,
                                &route.destination,
                                nonce,
                                &p.input_amount,
                            ) {
                                tracing::info!(
                                    matched_by = how,
                                    "cctp: settlement mint identified"
                                );
                                return (Some((m, how)), Some(to));
                            }
                            // Received but no mint in the tx: possible for a
                            // non-token CCTP message. Not ours to interpret —
                            // report nothing and keep scanning.
                        }
                        // Receipt unreadable: do NOT settle on the
                        // MessageReceived alone. The mint is the settlement.
                        _ => return (None, cursor.checked_sub(1)),
                    }
                }
                *completed = Some(to);
                if to == head {
                    return (None, Some(to));
                }
                cursor = to + 1;
            }
            Err(e) if scan.retry_smaller(&e) => {
                p.dest_scan_window = Some(scan.window());
                continue;
            }
            Err(e) => {
                // Received, and the search refused at the first block: said to the owner.
                if completed.is_none()
                    && !crate::indexer::event_sync::is_transient_connection_error(&e)
                {
                    super::note_search_refused(p);
                }
                let window = scan.window_after(&e);
                if window != scan.window() {
                    p.dest_scan_window = Some(window);
                }
                return (None, cursor.checked_sub(1));
            }
        }
    }
    (None, cursor.checked_sub(1))
}

/// The part of a claim receipt that belongs to the message with `nonce`. The transmitter
/// emits `MessageReceived` after the messenger handled the message, so a message's mint is
/// logged after the previous message's event and before its own. `None` when the nonce is
/// not there exactly once.
fn logs_of_message<'a>(
    logs: &'a [alloy::rpc::types::Log],
    deployment: &super::metadata::Deployment,
    nonce: B256,
) -> Option<&'a [alloy::rpc::types::Log]> {
    let topic0 = MESSAGE_RECEIVED_TOPIC0.parse::<B256>().ok()?;
    let received: Vec<(usize, bool)> = logs
        .iter()
        .enumerate()
        .filter(|(_, l)| {
            !l.removed
                && l.address() == deployment.message_transmitter
                && l.topics().first() == Some(&topic0)
        })
        .map(|(i, l)| (i, l.topics().get(2) == Some(&nonce)))
        .collect();
    let mut ours = received.iter().enumerate().filter(|(_, (_, own))| *own);
    let (at, (end, _)) = ours.next()?;
    if ours.next().is_some() {
        return None;
    }
    let start = at.checked_sub(1).map_or(0, |prev| received[prev].0 + 1);
    logs.get(start..=*end)
}

/// Bind settlement value to the verified source operation. In a receipt with several
/// messages only our message's own logs count ([`logs_of_message`]); never guess from a
/// different mint in the same receipt, even when it shares the recipient.
fn decode_operation_mint(
    logs: &[alloy::rpc::types::Log],
    expected: Option<Address>,
    deployment: &super::metadata::Deployment,
    nonce: B256,
    input_amount: &str,
) -> Option<(MintInfo, &'static str)> {
    expected?;
    let logs = logs_of_message(logs, deployment, nonce)?;
    let mint = decode_claim_mint(logs, expected, deployment, nonce)?;
    let input = input_amount.parse::<U256>().ok()?;
    if mint.0.amount.checked_add(mint.0.fee_collected)? != input {
        return None;
    }
    Some(mint)
}

fn decode_claim_mint(
    logs: &[alloy::rpc::types::Log],
    expected: Option<Address>,
    deployment: &super::metadata::Deployment,
    nonce: B256,
) -> Option<(MintInfo, &'static str)> {
    let topic0 = MESSAGE_RECEIVED_TOPIC0.parse::<B256>().ok()?;
    if !logs.iter().any(|log| {
        !log.removed
            && log.address() == deployment.message_transmitter
            && log.topics().first() == Some(&topic0)
            && log.topics().get(2) == Some(&nonce)
    }) {
        return None;
    }
    decode_mint(logs, expected, deployment)
}

/// Pulls our `MintAndWithdraw` out of a claim transaction's logs.
///
/// A claim tx can batch several messages, so the first mint is not necessarily ours.
/// `expected` is the recipient when known (the ledger row's `recipient` is `""` for sends
/// that relied on default recipient resolution). With a recipient, match on it; without
/// one, accept the mint only if the transaction contains exactly one.
fn decode_mint(
    logs: &[alloy::rpc::types::Log],
    expected: Option<Address>,
    deployment: &super::metadata::Deployment,
) -> Option<(MintInfo, &'static str)> {
    let messenger = deployment.token_messenger;
    let mints: Vec<(Option<String>, MintAndWithdraw)> = logs
        .iter()
        .filter(|l| !l.removed && l.address() == messenger)
        .filter_map(|l| {
            MintAndWithdraw::decode_log(&l.inner)
                .ok()
                .filter(|ev| ev.data.mintToken == deployment.usdc)
                .map(|ev| (l.transaction_hash.map(|h| format!("{h:?}")), ev.data))
        })
        .collect();
    let (chosen, how) = match expected {
        Some(want) => {
            let mut matching = mints.iter().filter(|(_, ev)| ev.mintRecipient == want);
            let first = matching.next();
            if matching.next().is_some() {
                return None;
            }
            (first, "recipient")
        }
        None if mints.len() == 1 => (mints.first(), "sole_mint"),
        None => {
            tracing::warn!(
                mints = mints.len(),
                "cctp: claim tx carries several mints and this row has no recipient to match on — \
                 refusing to guess which is ours"
            );
            (None, "ambiguous")
        }
    };
    let chosen = chosen?;
    Some((
        MintInfo {
            tx_hash: chosen.0.clone(),
            amount: chosen.1.amount,
            fee_collected: chosen.1.feeCollected,
        },
        how,
    ))
}

/// The recipient to match a mint against: the row's field when it holds one, else
/// the Safe configured for this machine — which is what the default resolution
/// would have chosen anyway.
fn expected_recipient(
    p: &PendingBridge,
    op: &OperationRow,
    settings: &Settings,
) -> Option<Address> {
    p.recipient
        .parse()
        .ok()
        .or_else(|| settings.machines.get(&op.machine).map(|m| m.safe))
}

/// `usedNonces(nonce) != 0` on the destination transmitter. `None` = unreadable,
/// which the decision layer treats as "not permission to submit".
async fn nonce_used(p: &PendingBridge, providers: &Providers, nonce: B256) -> Option<bool> {
    let dest = providers.get(&p.dest_chain).ok()?;
    IMessageTransmitterV2::new(p.cctp_route.as_ref()?.destination.message_transmitter, dest)
        .usedNonces(nonce)
        .call()
        .await
        .ok()
        .map(|v| v != U256::ZERO)
}

/// The newest destination block, when the message counts as received in its state.
async fn received_at(p: &PendingBridge, providers: &Providers, nonce: B256) -> Option<u64> {
    let dest = providers.get(&p.dest_chain).ok()?;
    let head = dest.get_block_number().await.ok()?;
    IMessageTransmitterV2::new(p.cctp_route.as_ref()?.destination.message_transmitter, dest)
        .usedNonces(nonce)
        .block(head.into())
        .call()
        .await
        .is_ok_and(|v| v != U256::ZERO)
        .then_some(head)
}

/// Gather every fact one pass can, in the cheapest order that still answers.
async fn observe(
    p: &mut PendingBridge,
    op: &OperationRow,
    providers: &Providers,
    settings: &Settings,
    now: i64,
    iris_base_url: &str,
) -> (Observed, Option<u64>) {
    let source_domain = p.cctp_route.as_ref().map(|r| r.source.domain);
    let tx_hash: Option<B256> = op.tx_hash.as_ref().and_then(|h| h.parse().ok());
    // A partial Iris response can contain only the first completed message of
    // two indistinguishable burns. Response uniqueness alone cannot establish
    // which source log owns that nonce; prove source uniqueness first.
    let mut named_claimer = false;
    if let Some(hash) = tx_hash {
        let proof = async {
            let route = p
                .cctp_route
                .as_ref()
                .ok_or("CCTP source metadata is missing")?;
            let source = providers
                .get(&p.source_chain)
                .map_err(|_| "CCTP source RPC is unavailable")?;
            if crate::chain::read_cache::chain_id(&source).await.ok() != Some(route.from_chain) {
                return Err("CCTP source chain could not be verified");
            }
            let receipt = source
                .get_transaction_receipt(hash)
                .await
                .map_err(|_| "CCTP source burn receipt could not be verified")?
                .ok_or("CCTP source burn receipt is not available")?;
            if receipt.transaction_hash != hash {
                return Err("CCTP source receipt hash does not match the burn transaction");
            }
            if !receipt.status() {
                return Err("CCTP source burn transaction did not succeed");
            }
            let named = unique_source_burn(p, receipt.inner.logs())?;
            Ok((receipt.block_number, named))
        };
        let proof = tokio::time::timeout(std::time::Duration::from_secs(15), proof)
            .await
            .unwrap_or(Err("CCTP source burn verification timed out"));
        // The burn is proven, so its block is too. Without it no reading counts the transfer as
        // sent, and one that arrived elsewhere would leave the limits' total unknown until its
        // mint is matched.
        if let Ok((block, named)) = proof {
            p.sent_block = p.sent_block.or(block);
            named_claimer = named;
        }
        if let Err(reason) = proof {
            return (
                Observed {
                    refusal: Some(reason.into()),
                    named_claimer,
                    attestation: Attestation::Pending,
                    nonce_used: None,
                    mint: None,
                    forward_state: None,
                    searched_to_head: false,
                    received_at: None,
                },
                None,
            );
        }
    }
    let attestation = match (source_domain, tx_hash) {
        (Some(d), Some(h)) => iris::fetch_for_pending(iris_base_url, d, h, p, named_claimer).await,
        // Without a source domain or a burn tx there is nothing to ask about.
        // Not an error — `decide` will report it as waiting, and the escalation
        // clock still runs.
        _ => Attestation::NotObserved,
    };
    let refusal = match &attestation {
        Attestation::Complete { message, .. } if named_claimer => {
            super::metadata::matches_pending_message(p, message).err()
        }
        Attestation::Complete { message, .. } => {
            super::metadata::verify_pending_message(p, message).err()
        }
        _ => None,
    };
    let nonce = match &attestation {
        _ if refusal.is_some() => None,
        Attestation::Complete { message, .. } => cctp::nonce_from_message(message),
        _ => None,
    };
    let mut searched_to_head = false;
    let mut seen_at = None;
    let (mint, scanned_to, used) = match nonce {
        Some(n) => {
            let head = match providers.get(&p.dest_chain) {
                Ok(dest)
                    if super::arrival_mark(p)
                        .is_some_and(|(mark, _)| mark == super::RECEIVED_MINT_UNREAD) =>
                {
                    dest.get_block_number().await.ok()
                }
                _ => None,
            };
            let (mint, scanned) = find_mint(p, op, providers, settings, n, now).await;
            searched_to_head = matches!((scanned, head), (Some(to), Some(head)) if to >= head);
            // Skip the replay read entirely once the mint is in hand: it is
            // settled, and one fewer call on a hot loop.
            let used = if mint.is_some() {
                Some(true)
            } else {
                tokio::time::timeout(
                    std::time::Duration::from_secs(2),
                    nonce_used(p, providers, n),
                )
                .await
                .ok()
                .flatten()
            };
            if mint.is_none()
                && used == Some(true)
                && super::arrival_mark(p)
                    .and_then(|(_, block)| block)
                    .is_none()
            {
                seen_at = tokio::time::timeout(
                    std::time::Duration::from_secs(2),
                    received_at(p, providers, n),
                )
                .await
                .ok()
                .flatten();
            }
            (mint, scanned, used)
        }
        None => (None, None, None),
    };
    (
        Observed {
            refusal,
            named_claimer,
            forward_state: match &attestation {
                Attestation::Complete { forward_state, .. } => forward_state.clone(),
                _ => None,
            },
            attestation,
            nonce_used: used,
            mint,
            searched_to_head,
            received_at: seen_at,
        },
        scanned_to,
    )
}

/// The one burn of this transaction that is this transfer. `true`: it names its only claimer.
fn unique_source_burn(
    p: &PendingBridge,
    logs: &[alloy::rpc::types::Log],
) -> Result<bool, &'static str> {
    let route = p
        .cctp_route
        .as_ref()
        .ok_or("CCTP source metadata is missing")?;
    let sender = route
        .message_sender
        .ok_or("CCTP source sender is unverified")?;
    let recipient = p
        .recipient
        .parse::<Address>()
        .map_err(|_| "CCTP recipient is invalid")?;
    let amount = p
        .input_amount
        .parse::<U256>()
        .map_err(|_| "CCTP amount is invalid")?;
    let minimum = p
        .min_output_amount
        .parse::<U256>()
        .map_err(|_| "CCTP minimum is invalid")?;
    let fee = amount
        .checked_sub(minimum)
        .ok_or("CCTP minimum exceeds amount")?;
    let finality = match route.finality {
        super::metadata::Finality::Standard => 2000,
        super::metadata::Finality::Fast => 1000,
    };
    let ours: Vec<_> = logs
        .iter()
        .filter(|log| log.address() == route.source.token_messenger)
        .filter_map(|log| super::cctp_discover::DepositForBurn::decode_log(&log.inner).ok())
        .filter(|log| {
            let event = &log.data;
            event.burnToken == route.source.usdc
                && event.depositor == sender
                && event.mintRecipient == recipient.into_word()
                && event.amount == amount
                && event.destinationDomain == route.destination.domain
                && event.destinationTokenMessenger == route.destination.token_messenger.into_word()
                && event.maxFee == fee
                && event.minFinalityThreshold == finality
        })
        .collect();
    let open = ours
        .iter()
        .filter(|log| log.data.destinationCaller == B256::ZERO)
        .count();
    match (open, ours.len()) {
        (1, _) => Ok(false),
        (0, 1) => Ok(true),
        (0, 0) => Err(
            "No source burn matches this recorded CCTP transfer; no claim or credit was assigned",
        ),
        _ => Err(
            "Identical CCTP burns share this source transaction; message ownership is ambiguous, so no claim or credit was assigned",
        ),
    }
}

/// One CCTP resolve pass: observe, decide, act, and say what changed.
///
/// Returns the same `(status, reason, detail_json)` triple as the Across resolver
/// so `persist_bridge_resolution` handles both identically, plus any escalation
/// event this pass produced.
pub async fn resolve_cctp(
    op: &OperationRow,
    p: PendingBridge,
    providers: &Providers,
    settings: &Settings,
    // Absent from the read-only build by construction: a binary compiled without `write`
    // has no type that could sign.
    #[cfg(feature = "write")] claimer: Option<&crate::bridges::cctp_submit::Claimer<'_>>,
    now: i64,
) -> (
    Option<(&'static str, Option<String>, Option<String>)>,
    Vec<EventRow>,
) {
    resolve_cctp_with_iris(
        op,
        p,
        providers,
        settings,
        #[cfg(feature = "write")]
        claimer,
        now,
        iris::base_url(),
    )
    .await
}

pub(crate) async fn resolve_cctp_with_iris(
    op: &OperationRow,
    mut p: PendingBridge,
    providers: &Providers,
    settings: &Settings,
    // Absent from the read-only build by construction: a binary compiled without `write`
    // has no type that could sign.
    #[cfg(feature = "write")] claimer: Option<&crate::bridges::cctp_submit::Claimer<'_>>,
    now: i64,
    iris_base_url: &str,
) -> (
    Option<(&'static str, Option<String>, Option<String>)>,
    Vec<EventRow>,
) {
    if super::claim_pass::watched_recently(&settings.state_dir(), &op.id, now) {
        return (None, vec![]);
    }
    super::use_connected_name(&mut p, settings);
    if p.cctp_route.is_none() {
        let scope = match settings.machines.get(&op.machine) {
            Some(cfg) => {
                let installed =
                    crate::packages::registry::PackageRegistry::new(settings.registry_dir())
                        .list(&op.machine)
                        .unwrap_or_default();
                super::selection::BridgeScope::for_machine(providers, cfg, &installed).await
            }
            None => super::selection::BridgeScope::Unread("machine not configured".into()),
        };
        p.cctp_route = super::metadata::tracking_routes(settings, &op.machine, &scope)
            .ok()
            .and_then(|routes| routes.into_iter().find(|r| r.to_chain == p.dest_chain_id));
        // Legacy rows are only recovered if Circle's message agrees with this
        // machine's module. An old migrated module needs explicit recovery.
        if let Some(route) = p.cctp_route.as_mut() {
            route.message_sender = settings.machines.get(&op.machine).map(|cfg| cfg.module);
        }
    }
    let route = p.cctp_route.as_ref();
    let identity_ok = route.is_some_and(|r| {
        crate::chain::chain_id_for(&p.source_chain) == Some(r.from_chain)
            && crate::chain::chain_id_for(&p.dest_chain) == Some(r.to_chain)
            && p.dest_chain_id == r.to_chain
            && p.input_token.parse::<Address>().ok() == Some(r.source.usdc)
            && p.output_token.parse::<Address>().ok() == Some(r.destination.usdc)
    });
    if !identity_ok {
        return (Some((status::PENDING, Some("CCTP recovery needs compatible signed deployment metadata matching this recorded transfer; no claim was submitted".into()), serde_json::to_string(&p).ok())), vec![]);
    }
    let verification = match providers.get(&p.dest_chain) {
        Ok(provider) => tokio::time::timeout(
            std::time::Duration::from_secs(10),
            super::metadata_rpc::verify_destination(provider, route.expect("checked")),
        )
        .await
        .unwrap_or_else(|_| {
            Err(crate::Error::Rpc(
                "CCTP destination verification timed out".into(),
            ))
        }),
        Err(error) => Err(error.into()),
    };
    let dest_head = verification.as_ref().ok().copied();
    if let Err(error) = verification {
        return (
            Some((
                status::PENDING,
                Some(format!("CCTP destination remains unverified: {error}")),
                serde_json::to_string(&p).ok(),
            )),
            vec![],
        );
    }
    let previous_window = p.dest_scan_window;
    let previous_attestation = p.attestation_status.clone();
    let previous_scan_from = p.dest_scan_from;
    let (obs, scanned_to) = observe(&mut p, op, providers, settings, now, iris_base_url).await;
    if let Some(reason) = obs.refusal {
        // Persist only when what we learned changed, so an identical refusal does not churn the row.
        if op.reason.as_deref() == Some(reason.as_str()) {
            return (None, vec![]);
        }
        return (
            Some((
                status::PENDING,
                Some(reason),
                serde_json::to_string(&p).ok(),
            )),
            vec![],
        );
    }
    let mut events = Vec::new();
    p.attestation_status = Some(obs.attestation.label().to_string());
    if obs.forward_state.is_some() {
        p.forward_state = obs.forward_state.clone();
    }
    if let Some(to) = scanned_to {
        p.dest_scan_from = Some(to.saturating_add(1));
    }

    // "Not received" is the answer a transfer found later waited for: it counts as in transit now.
    let newly_not_received = obs.nonce_used == Some(false)
        && p.settled_by.as_deref() == Some(super::FOUND_LATER_UNCHECKED);
    if newly_not_received {
        p.settled_by = None;
    }

    let facts = ClaimFacts {
        attestation: obs.attestation.clone(),
        nonce_used: obs.nonce_used,
        mint: obs.mint.as_ref().map(|(m, _)| m.clone()),
        claim_submitted_unix: p.claim_submitted_unix,
        named_claimer: obs.named_claimer,
        expired: matches!(
            (&obs.attestation, dest_head),
            (Attestation::Complete { message, .. }, Some(head))
                if super::metadata::expiration_block(message)
                    .is_some_and(|last| last <= U256::from(head))
        ),
        now,
    };
    let no_claim = match (facts.named_claimer, facts.expired) {
        (true, _) if obs.nonce_used.is_none() => Some(super::claim_pass::NAMED_CLAIMER_UNREAD),
        (true, _) => Some(super::claim_pass::NAMED_CLAIMER),
        (false, true) => Some(super::claim_pass::EXPIRED_ATTESTATION),
        (false, false) => None,
    };

    // The loud half runs before the decision, so a stuck burn is escalated even when nothing
    // else can be established. A ready claim held only because the receiving network is paused
    // is waiting for the network check, not stuck: the "anyone can send it" escalation is not
    // raised for that hold.
    let held_by_network = matches!(obs.attestation, Attestation::Complete { .. })
        && crate::onboard::reference_rpc::refuse_if_paused_among(
            &settings.state_dir(),
            &p.dest_chain,
            Some(&crate::onboard::reference_rpc::configured_safe_addresses(
                settings,
                &p.dest_chain,
            )),
        )
        .is_err();
    if !p.escalation_notified
        && !held_by_network
        && obs.mint.is_none()
        && obs.nonce_used != Some(true)
        && let Some(esc) = cctp_claim::escalation_unless(&p, &obs.attestation, no_claim, now)
    {
        tracing::error!(op = %op.id, "{}", esc.message());
        // An arrival that couldn't be read is said once, under its own key, and leaves the alert
        // open: what holds the transfer is still to be said.
        let unread = no_claim == Some(super::claim_pass::NAMED_CLAIMER_UNREAD);
        let key = if unread {
            "cctp_arrival_unread"
        } else {
            "cctp_unclaimed"
        };
        events.push(escalation_event(op, &p, &esc, key, now));
        p.escalation_notified = !unread;
    }

    match cctp_claim::decide(&facts) {
        ClaimAction::Settled(mint) => {
            p.state = BridgeState::Credited;
            // Records which path matched: an exact recipient match is a fact, the sole-mint
            // fallback is a heuristic.
            p.settled_by = obs.mint.as_ref().map(|(_, how)| how.to_string());
            p.received_tx = mint.tx_hash.clone();
            p.received_amount = Some(mint.amount.to_string());
            // The shortfall is what Circle's forwarder took; zero on a 1:1 self-claim. An
            // unparseable input amount makes it unknown, never zero.
            p.shortfall = Some(match p.input_amount.parse::<U256>() {
                Ok(expected) => expected.saturating_sub(mint.amount).to_string(),
                Err(_) => crate::truth::UNVERIFIABLE.to_string(),
            });
            let reason = format!(
                "CCTP minted {} on {} (fee {}) — settled by the destination MintAndWithdraw, tx {}",
                mint.amount,
                p.dest_chain,
                mint.fee_collected,
                mint.tx_hash.as_deref().unwrap_or("<unknown>")
            );
            (
                Some((
                    status::EXECUTED,
                    Some(reason),
                    serde_json::to_string(&p).ok(),
                )),
                events,
            )
        }
        ClaimAction::AlreadyClaimed { nonce } => {
            // Someone received the message; the mint either shares that block or
            // is moments away. Stay pending — the mint is what settles. Kept on the row, so a
            // later pass that cannot read the nonce does not undo it.
            // The search may have read past the claim without recognizing the mint, so
            // the search starts again from the send, once per transfer: only when the mark was
            // there before this pass and the pass read up to the newest block without the mint.
            // A search still on its way there just carries on.
            let mark = match super::arrival_mark(&p) {
                Some((mark @ super::RECEIVED_MINT_SEARCHED_AGAIN, _)) => mark,
                Some((mark, _)) if super::arrival_search_refused(&p) => mark,
                Some(_) if obs.searched_to_head => {
                    p.dest_scan_from = None;
                    super::RECEIVED_MINT_SEARCHED_AGAIN
                }
                _ => super::RECEIVED_MINT_UNREAD,
            };
            super::note_arrival(&mut p, mark, obs.received_at);
            let reason = format!(
                "CCTP message {nonce} already received on {} (the claim is permissionless — us, \
                 Circle's forwarder, or anyone). Awaiting the mint, which is what settles it.",
                p.dest_chain
            );
            (
                Some((
                    status::PENDING,
                    Some(reason),
                    serde_json::to_string(&p).ok(),
                )),
                events,
            )
        }
        ClaimAction::Submit {
            message,
            attestation,
            nonce,
        } => {
            // `None` = nobody will submit: either this is the read-only build
            // (no such code exists) or no signer is configured. Both are honest
            // states, and neither is a failure of the transfer.
            let submitted: Option<std::result::Result<(String, bool), String>> = {
                // The bool: a node said it has the claim. A refusal is an error here: nothing is out.
                #[cfg(feature = "write")]
                {
                    match claimer {
                        Some(c) => {
                            use crate::bridges::cctp_submit::Delivery;
                            match c.submit(&p, &message, &attestation).await {
                                Ok(s) => match s.delivery {
                                    Delivery::Sent => Some(Ok((s.hash, true))),
                                    Delivery::Unknown => Some(Ok((s.hash, false))),
                                    Delivery::Refused { no_gas } => {
                                        // No claim is out, so the row must not say one is.
                                        p.claim_tx = None;
                                        p.claim_submitted_unix = None;
                                        Some(Err(if no_gas {
                                            super::claim_pass::NO_GAS_CLAIM.into()
                                        } else {
                                            "the network refused the claim; nothing was sent".into()
                                        }))
                                    }
                                },
                                Err(e) => Some(Err(e)),
                            }
                        }
                        None => None,
                    }
                }
                #[cfg(not(feature = "write"))]
                {
                    let _ = (&message, &attestation);
                    None
                }
            };
            match submitted {
                None => {
                    // Detection and escalation still work, and the escalation
                    // message carries calldata anyone can submit. Say that
                    // plainly rather than looking like a claim is coming.
                    let reason = format!(
                        "CCTP claim for message {nonce} is READY to submit but nothing here will \
                         submit it (no operator signer, or a read-only build). The escalation \
                         message carries the calldata; any funded address can send it."
                    );
                    (
                        Some((
                            status::PENDING,
                            Some(reason),
                            serde_json::to_string(&p).ok(),
                        )),
                        events,
                    )
                }
                Some(Ok((tx, acknowledged))) => {
                    p.claim_tx = Some(tx.clone());
                    p.claim_submitted_unix = Some(now);
                    tracing::info!(op = %op.id, %tx, "cctp claim submitted");
                    let delivery = if acknowledged {
                        "acknowledged"
                    } else {
                        "outcome unknown; original attempt retained"
                    };
                    let reason = format!(
                        "CCTP claim {delivery} for message {nonce}: tx {tx} on {}. NOT settled yet — \
                         the destination MintAndWithdraw decides that.",
                        p.dest_chain
                    );
                    (
                        Some((
                            status::PENDING,
                            Some(reason),
                            serde_json::to_string(&p).ok(),
                        )),
                        events,
                    )
                }
                Some(Err(why)) => {
                    // A failed submit is not a failed transfer. The funds are
                    // burned and claimable; we retry next pass, and escalation
                    // covers the case where we never succeed.
                    let reason = if why.starts_with(super::claim_pass::NETWORK_HELD_CLAIM) {
                        format!(
                            "CCTP claim for message {nonce} is {}. Orbit claims it once \
                             the check clears.",
                            why.trim_end_matches('.')
                        )
                    } else {
                        tracing::warn!(op = %op.id, error = %why, "cctp claim submit failed; will retry");
                        format!(
                            "CCTP claim submission failed ({why}) — not claimed yet; Orbit tries \
                             again"
                        )
                    };
                    // A claim waiting on the same hold is written only when something changed
                    // (the reason, an event, the attestation, or scan progress), as the Wait arm does.
                    let unchanged = op.reason.as_deref() == Some(reason.as_str())
                        && events.is_empty()
                        && !newly_not_received
                        && p.dest_scan_window == previous_window
                        && p.dest_scan_from == previous_scan_from
                        && previous_attestation.as_deref() == p.attestation_status.as_deref();
                    if unchanged {
                        return (None, events);
                    }
                    (
                        Some((
                            status::PENDING,
                            Some(reason),
                            serde_json::to_string(&p).ok(),
                        )),
                        events,
                    )
                }
            }
        }
        ClaimAction::Wait { why } => {
            // Persist only when this pass actually learned something, so a burn
            // waiting on Circle does not rewrite its row every five seconds.
            let watch_only = no_claim == Some(why.as_str());
            if watch_only {
                super::claim_pass::watch_only(&settings.state_dir(), &op.id, now);
            }
            let learned = (watch_only && op.reason.as_deref() != Some(why.as_str()))
                || p.dest_scan_window != previous_window
                || scanned_to.is_some()
                || newly_not_received
                || p.attestation_status != previous_attestation
                || !events.is_empty();
            if learned {
                (
                    Some((status::PENDING, Some(why), serde_json::to_string(&p).ok())),
                    events,
                )
            } else {
                (None, events)
            }
        }
    }
}

/// The never-silent record of an unclaimed burn, with its remedy in the payload.
fn escalation_event(
    op: &OperationRow,
    p: &PendingBridge,
    esc: &Escalation,
    key: &str,
    now: i64,
) -> EventRow {
    let mut payload = serde_json::json!({
        "op": op.id,
        "bridge": p.bridge,
        "source_chain": p.source_chain,
        "dest_chain": p.dest_chain,
        "input_amount": p.input_amount,
        "input_token": p.input_token,
        "source_tx": p.source_tx,
        "recipient": p.recipient,
        "minutes_unclaimed": (now - p.sent_unix) / 60,
        "message": esc.message(),
        "disposition": "notify",
    });
    if let Escalation::Claimable {
        transmitter,
        calldata,
        ..
    } = esc
    {
        payload["remedy"] = serde_json::json!({
            "to": transmitter,
            "data": calldata,
            "note": "receiveMessage is permissionless and the recipient is fixed in Circle's signed \
                     message — any funded address can send this, and the funds can only go to the Safe",
        });
    }
    EventRow {
        machine: op.machine.clone(),
        block: 0,
        // Synthetic, deduped tx_hash — the same discipline as `breaker_event`:
        // one row per (op, escalation), so a restart mid-escalation cannot
        // double-report and `INSERT OR IGNORE` is the second layer.
        tx_hash: format!("{key}:{}", op.id),
        log_index: 0,
        kind: "bridge_unclaimed".into(),
        initiator: "external".into(),
        payload_json: payload.to_string(),
        ts_unix: Some(now),
    }
}

#[cfg(all(test, feature = "write"))]
#[path = "cctp_lifecycle_test.rs"]
mod lifecycle_test;

#[cfg(test)]
mod receipt_binding_tests {
    use super::*;
    use alloy::{primitives::LogData, rpc::types::Log};
    fn deployment() -> super::super::metadata::Deployment {
        super::super::metadata::Deployment {
            domain: 6,
            usdc: Address::repeat_byte(1),
            token_messenger: Address::repeat_byte(2),
            message_transmitter: Address::repeat_byte(3),
            registry: Address::repeat_byte(4),
            encoder: Address::repeat_byte(5),
            bridge_id: 3,
            capabilities: super::super::metadata::Capabilities {
                standard: true,
                fast: true,
            },
        }
    }
    fn mint(d: &super::super::metadata::Deployment, recipient: Address, amount: u64) -> Log {
        Log {
            inner: alloy::primitives::Log {
                address: d.token_messenger,
                data: MintAndWithdraw {
                    mintRecipient: recipient,
                    amount: U256::from(amount),
                    mintToken: d.usdc,
                    feeCollected: U256::ZERO,
                }
                .encode_log_data(),
            },
            transaction_hash: Some(B256::repeat_byte(9)),
            ..Default::default()
        }
    }
    fn received(d: &super::super::metadata::Deployment, nonce: B256) -> Log {
        Log {
            inner: alloy::primitives::Log {
                address: d.message_transmitter,
                data: LogData::new(
                    vec![
                        MESSAGE_RECEIVED_TOPIC0.parse().unwrap(),
                        B256::ZERO,
                        nonce,
                        B256::ZERO,
                    ],
                    Default::default(),
                )
                .unwrap(),
            },
            ..Default::default()
        }
    }
    #[tokio::test]
    async fn bounded_scan_retains_fast_windows_and_later_finds_external_mint_without_send() {
        use axum::{Json, Router, routing::post};
        use serde_json::{Value, json};
        use std::sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        };
        let d = deployment();
        let safe = Address::repeat_byte(6);
        let nonce = B256::repeat_byte(7);
        let mut received_log = received(&d, nonce);
        received_log.transaction_hash = Some(B256::repeat_byte(9));
        // In the order the contracts log them: the mint, then the message that carried it.
        let logs = vec![mint(&d, safe, 50), received_log.clone()];
        let fixture: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/cctp-identical-source-burns.json"
        ))
        .unwrap();
        let mut receipt = fixture["receipt"].clone();
        receipt["logs"] = json!(logs);
        receipt["transactionHash"] = json!(B256::repeat_byte(9));
        receipt["blockNumber"] = json!("0xf");
        let slow = Arc::new(AtomicBool::new(true));
        let calls = Arc::new(Mutex::new(Vec::<Value>::new()));
        let app = Router::new().route(
            "/",
            post({
                let slow = slow.clone();
                let calls = calls.clone();
                move |Json(request): Json<Value>| {
                    let slow = slow.clone();
                    let calls = calls.clone();
                    let receipt = receipt.clone();
                    let received_log = received_log.clone();
                    async move {
                        calls.lock().unwrap().push(request.clone());
                        let result = match request["method"].as_str().unwrap() {
                            "eth_chainId" => json!("0x2105"),
                            "eth_blockNumber" => json!("0x1d"),
                            "eth_getLogs" => {
                                let from = request["params"][0]["fromBlock"].as_str().unwrap();
                                if from == "0x0" {
                                    json!([])
                                } else if slow.load(Ordering::SeqCst) {
                                    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                                    json!([])
                                } else {
                                    json!([received_log])
                                }
                            }
                            "eth_getTransactionReceipt" => receipt,
                            other => panic!("unexpected RPC method: {other}"),
                        };
                        Json(json!({"jsonrpc":"2.0","id":request["id"],"result":result}))
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut settings: Settings =
            serde_json::from_value(json!({"rpc_urls":{"base":url},"safes":{}})).unwrap();
        settings.mcp.event_chunk_size = 10;
        let providers = Providers::from_settings(&settings).await.unwrap();
        let mut pending: PendingBridge = serde_json::from_value(json!({"bridge":"cctp_v2","bridge_id":3,"source_chain":"mainnet","dest_chain":"base","dest_chain_id":8453,"input_token":d.usdc,"output_token":d.usdc,"input_amount":"50","min_output_amount":"50","output_amount":"50","recipient":safe,"sent_unix":1,"state":"sent"})).unwrap();
        pending.cctp_route = Some(super::super::metadata::Route {
            from_chain: 1,
            to_chain: 8453,
            source: d.clone(),
            destination: d,
            finality: super::super::metadata::Finality::Standard,
            message_sender: None,
        });
        pending.dest_scan_from = Some(0);
        let op = OperationRow {
            id: "scan".into(),
            machine: "demo".into(),
            kind: "bridge".into(),
            status: "pending".into(),
            reason_code: None,
            reason: None,
            remediation: None,
            tx_hash: None,
            detail_json: serde_json::to_string(&pending).unwrap(),
            created_unix: 1,
            updated_unix: 1,
        };
        let (found, scanned) = find_mint_with_budget(
            &mut pending,
            &op,
            &providers,
            &settings,
            nonce,
            2,
            std::time::Duration::from_millis(300),
        )
        .await;
        assert!(found.is_none());
        assert_eq!(scanned, Some(9));
        assert!(!pending.state.is_terminal());
        pending.dest_scan_from = scanned.map(|n| n + 1);
        slow.store(false, Ordering::SeqCst);
        calls.lock().unwrap().clear();
        let (found, _) = find_mint_with_budget(
            &mut pending,
            &op,
            &providers,
            &settings,
            nonce,
            2,
            std::time::Duration::from_secs(2),
        )
        .await;
        let (found, _) = found.expect("exact external mint is detectable after resuming scan");
        assert_eq!(found.amount, U256::from(50));
        assert!(pending.claim_tx.is_none());
        let calls = calls.lock().unwrap();
        let first_scan = calls.iter().find(|c| c["method"] == "eth_getLogs").unwrap();
        assert_eq!(first_scan["params"][0]["fromBlock"], "0xa");
        assert!(calls.iter().all(|c| matches!(
            c["method"].as_str(),
            Some("eth_chainId" | "eth_blockNumber" | "eth_getLogs" | "eth_getTransactionReceipt")
        )));
        server.abort();
    }
    /// Base makes 5 blocks a second. Orbit was off for an hour, and the transfer arrived two minutes
    /// after it was sent: the first search starts early enough to find it.
    #[tokio::test]
    async fn an_arrival_on_base_is_found_after_an_hour_off() {
        arrival_is_found("base", 8453, 5.0, 3_600, 0).await;
    }

    /// The same on HyperEVM, about one block a second.
    #[tokio::test]
    async fn an_arrival_on_hyperevm_is_found_after_an_hour_off() {
        arrival_is_found("hyperevm", 999, 1.017, 3_600, 0).await;
    }

    /// Ethereum, one block every 12 seconds, with a connection that keeps the logs of the last 10,000
    /// blocks only: the first search doesn't ask for older ones.
    #[tokio::test]
    async fn an_arrival_on_ethereum_is_found_with_a_connection_that_keeps_few_logs() {
        for hours in [1, 6, 24] {
            arrival_is_found("mainnet", 1, 1.0 / 12.0, hours * 3_600, 10_000).await;
        }
    }

    /// The search `off_s` seconds after a send whose transfer arrived two minutes later. `keeps`: how
    /// many blocks back the connection answers (0: all).
    async fn arrival_is_found(
        chain: &str,
        chain_id: u64,
        blocks_per_second: f64,
        off_s: i64,
        keeps: u64,
    ) {
        use axum::{Json, Router, routing::post};
        use serde_json::{Value, json};
        const HEAD: u64 = 40_000_000;
        let arrived = HEAD - ((off_s - 120) as f64 * blocks_per_second) as u64;
        let d = deployment();
        let safe = Address::repeat_byte(6);
        let nonce = B256::repeat_byte(7);
        let mut received_log = received(&d, nonce);
        received_log.transaction_hash = Some(B256::repeat_byte(9));
        let fixture: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/cctp-identical-source-burns.json"
        ))
        .unwrap();
        let mut receipt = fixture["receipt"].clone();
        receipt["logs"] = json!([mint(&d, safe, 50), received_log.clone()]);
        receipt["transactionHash"] = json!(B256::repeat_byte(9));
        receipt["blockNumber"] = json!(format!("{arrived:#x}"));
        let app = Router::new().route(
            "/",
            post(move |Json(request): Json<Value>| {
                let (receipt, received_log) = (receipt.clone(), received_log.clone());
                async move {
                    let result = match request["method"].as_str().unwrap() {
                        "eth_chainId" => json!(format!("{chain_id:#x}")),
                        "eth_blockNumber" => json!(format!("{HEAD:#x}")),
                        "eth_getLogs" => {
                            let block = |k: &str| {
                                let hex = request["params"][0][k].as_str().unwrap();
                                u64::from_str_radix(hex.trim_start_matches("0x"), 16).unwrap()
                            };
                            if keeps > 0 && block("fromBlock") + keeps <= HEAD {
                                return Json(json!({"jsonrpc":"2.0","id":request["id"],
                                    "error":{"code":-32602,"message":"Archive requests require a personal token"}}));
                            }
                            if (block("fromBlock")..=block("toBlock")).contains(&arrived) {
                                json!([received_log])
                            } else {
                                json!([])
                            }
                        }
                        "eth_getTransactionReceipt" => receipt,
                        other => panic!("unexpected RPC method: {other}"),
                    };
                    Json(json!({"jsonrpc":"2.0","id":request["id"],"result":result}))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        crate::chain::pacing::forget(&url);
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let settings: Settings =
            serde_json::from_value(json!({"rpc_urls":{chain:url},"safes":{}})).unwrap();
        let providers = Providers::from_settings(&settings).await.unwrap();
        let sent = 1_800_000_000i64;
        let mut pending: PendingBridge = serde_json::from_value(json!({"bridge":"cctp_v2","bridge_id":3,"source_chain":"base","dest_chain":chain,"dest_chain_id":chain_id,"input_token":d.usdc,"output_token":d.usdc,"input_amount":"50","min_output_amount":"50","output_amount":"50","recipient":safe,"sent_unix":sent,"state":"sent"})).unwrap();
        pending.cctp_route = Some(super::super::metadata::Route {
            from_chain: 8453,
            to_chain: chain_id,
            source: d.clone(),
            destination: d,
            finality: super::super::metadata::Finality::Standard,
            message_sender: None,
        });
        let op = OperationRow {
            id: "hour-off".into(),
            machine: "demo".into(),
            kind: "bridge".into(),
            status: "pending".into(),
            reason_code: None,
            reason: None,
            remediation: None,
            tx_hash: None,
            detail_json: serde_json::to_string(&pending).unwrap(),
            created_unix: sent,
            updated_unix: sent,
        };
        let now = sent + off_s;
        let (found, _) = find_mint(&mut pending, &op, &providers, &settings, nonce, now).await;
        server.abort();
        let (found, _) = found.unwrap_or_else(|| panic!("{chain}: not found after {off_s} s"));
        assert_eq!(found.amount, U256::from(50));
    }

    /// A connection that never answers more than 38 blocks. The caller's time limit ends the pass
    /// before the read's own does, and the next pass still starts smaller and gets to the head.
    #[tokio::test]
    async fn an_arrival_search_that_gets_no_answer_in_time_goes_on_with_smaller_ranges() {
        use axum::{Json, Router, routing::post};
        use serde_json::{Value, json};
        let d = deployment();
        let app = Router::new().route(
            "/",
            post(|Json(request): Json<Value>| async move {
                let result = match request["method"].as_str().unwrap() {
                    "eth_chainId" => json!("0x2105"),
                    "eth_blockNumber" => json!("0x3e7"),
                    "eth_getLogs" => {
                        let block = |k: &str| {
                            let hex = request["params"][0][k].as_str().unwrap();
                            u64::from_str_radix(hex.trim_start_matches("0x"), 16).unwrap()
                        };
                        if block("toBlock") - block("fromBlock") + 1 > 38 {
                            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                        }
                        json!([])
                    }
                    other => panic!("unexpected RPC method: {other}"),
                };
                Json(json!({"jsonrpc":"2.0","id":request["id"],"result":result}))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        crate::chain::pacing::forget(&url);
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut settings: Settings =
            serde_json::from_value(json!({"rpc_urls":{"base":url},"safes":{}})).unwrap();
        settings.mcp.event_chunk_size = 1000;
        let providers = Providers::from_settings(&settings).await.unwrap();
        let safe = Address::repeat_byte(6);
        let mut pending: PendingBridge = serde_json::from_value(json!({"bridge":"cctp_v2","bridge_id":3,"source_chain":"mainnet","dest_chain":"base","dest_chain_id":8453,"input_token":d.usdc,"output_token":d.usdc,"input_amount":"50","min_output_amount":"50","output_amount":"50","recipient":safe,"sent_unix":1,"state":"sent"})).unwrap();
        pending.cctp_route = Some(super::super::metadata::Route {
            from_chain: 1,
            to_chain: 8453,
            source: d.clone(),
            destination: d,
            finality: super::super::metadata::Finality::Standard,
            message_sender: None,
        });
        pending.dest_scan_from = Some(0);
        let op = OperationRow {
            id: "no-answer".into(),
            machine: "demo".into(),
            kind: "bridge".into(),
            status: "pending".into(),
            reason_code: None,
            reason: None,
            remediation: None,
            tx_hash: None,
            detail_json: serde_json::to_string(&pending).unwrap(),
            created_unix: 1,
            updated_unix: 1,
        };
        // Nothing, then one range before the larger step gets no answer, then up to the head.
        for (scanned_to, window) in [(None, 31), (Some(30), 31), (Some(999), 31)] {
            let (found, scanned) = find_mint_with_budget(
                &mut pending,
                &op,
                &providers,
                &settings,
                B256::repeat_byte(7),
                2,
                std::time::Duration::from_secs(1),
            )
            .await;
            assert!(found.is_none());
            assert_eq!(scanned, scanned_to);
            assert_eq!(pending.dest_scan_window, Some(window));
            if let Some(to) = scanned {
                pending.dest_scan_from = Some(to + 1);
            }
        }
        server.abort();
    }
    #[test]
    fn operation_mint_rejects_wrong_amount_removed_logs_and_batched_nonce_ambiguity() {
        let d = deployment();
        let safe = Address::repeat_byte(6);
        let nonce = B256::repeat_byte(7);
        let logs = vec![mint(&d, safe, 50), received(&d, nonce)];
        assert!(decode_operation_mint(&logs, Some(safe), &d, nonce, "50").is_some());
        assert!(decode_operation_mint(&logs, Some(safe), &d, nonce, "51").is_none());
        let mut removed = logs.clone();
        removed[0].removed = true;
        assert!(decode_operation_mint(&removed, Some(safe), &d, nonce, "50").is_none());
        // The same nonce twice proves nothing.
        let mut twice = logs.clone();
        twice.push(received(&d, nonce));
        assert!(decode_operation_mint(&twice, Some(safe), &d, nonce, "50").is_none());
        // Another message's mint is never ours, whatever its amount and recipient.
        let theirs = B256::repeat_byte(8);
        let batch = vec![
            mint(&d, safe, 50),
            received(&d, theirs),
            mint(&d, safe, 90),
            received(&d, nonce),
        ];
        assert!(decode_operation_mint(&batch, Some(safe), &d, nonce, "50").is_none());
        let of = |nonce, sent| {
            decode_operation_mint(&batch, Some(safe), &d, nonce, sent).map(|(m, _)| m.amount)
        };
        assert_eq!(of(nonce, "90"), Some(U256::from(90)));
        assert_eq!(of(theirs, "50"), Some(U256::from(50)));
        // Ours handled inside another message's delivery: the outer message has no mint of
        // its own and doesn't get ours, even for the same amount.
        let nested = vec![
            mint(&d, safe, 50),
            received(&d, nonce),
            received(&d, theirs),
        ];
        let of = |nonce| {
            decode_operation_mint(&nested, Some(safe), &d, nonce, "50").map(|(m, _)| m.amount)
        };
        assert_eq!(of(nonce), Some(U256::from(50)));
        assert_eq!(of(theirs), None);
        assert!(decode_operation_mint(&logs, None, &d, nonce, "50").is_none());
    }
    #[test]
    fn known_claim_receipt_requires_matching_nonce_emitter_token_and_recipient() {
        let d = deployment();
        let safe = Address::repeat_byte(6);
        let nonce = B256::repeat_byte(7);
        let logs = vec![mint(&d, safe, 50), received(&d, nonce)];
        assert_eq!(
            decode_claim_mint(&logs, Some(safe), &d, nonce)
                .unwrap()
                .0
                .amount,
            U256::from(50)
        );
        assert!(decode_claim_mint(&logs, Some(safe), &d, B256::repeat_byte(8)).is_none());
        assert!(decode_claim_mint(&logs, Some(Address::repeat_byte(8)), &d, nonce).is_none());
        let mut wrong = logs.clone();
        wrong[1].inner.address = Address::repeat_byte(8);
        assert!(decode_claim_mint(&wrong, Some(safe), &d, nonce).is_none());
        let mut wrong = d.clone();
        wrong.usdc = Address::repeat_byte(8);
        assert!(decode_claim_mint(&logs, Some(safe), &wrong, nonce).is_none());
        assert!(decode_claim_mint(&logs[..1], Some(safe), &d, nonce).is_none());
    }
    #[test]
    fn two_mints_to_one_recipient_are_ambiguous_but_distinct_recipients_are_not() {
        let d = deployment();
        let safe = Address::repeat_byte(6);
        let other = Address::repeat_byte(8);
        let nonce = B256::repeat_byte(7);
        let logs = vec![mint(&d, safe, 50), mint(&d, safe, 90), received(&d, nonce)];
        assert!(decode_claim_mint(&logs, Some(safe), &d, nonce).is_none());
        let logs = vec![mint(&d, other, 50), mint(&d, safe, 90), received(&d, nonce)];
        assert_eq!(
            decode_claim_mint(&logs, Some(safe), &d, nonce)
                .unwrap()
                .0
                .amount,
            U256::from(90)
        );
        assert!(decode_claim_mint(&logs, None, &d, nonce).is_none());
    }
    #[test]
    fn actual_two_claim_receipt_does_not_attribute_the_first_mint_to_both_nonces() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/cctp-same-recipient-batch-receipt.json"
        ))
        .unwrap();
        assert_eq!(fixture["receipt"]["status"], "0x1");
        let manifests: serde_json::Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/cctp-six-paths.unsigned.json"
        ))
        .unwrap();
        let d: super::super::metadata::Deployment =
            serde_json::from_value(manifests["bridge_configuration"]["deployments"]["999"].clone())
                .unwrap();
        let logs: Vec<Log> = serde_json::from_value(fixture["receipt"]["logs"].clone()).unwrap();
        let expected = &fixture["expected"];
        let safe: Address = expected["mints"][0]["mintRecipient"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        let mints: Vec<_> = logs
            .iter()
            .filter(|log| log.address() == d.token_messenger)
            .filter_map(|log| MintAndWithdraw::decode_log(&log.inner).ok())
            .collect();
        assert_eq!(mints.len(), 2);
        assert_eq!(mints[0].data.mintRecipient, safe);
        assert_eq!(mints[1].data.mintRecipient, safe);
        assert_ne!(mints[0].data.amount, mints[1].data.amount);
        assert_eq!(
            mints[0].data.amount + mints[1].data.amount,
            U256::from(3_000_000u64)
        );
        let nonces = expected["nonces"].as_array().unwrap();
        assert_eq!(nonces.len(), 2);
        assert_ne!(nonces[0], nonces[1]);
        for nonce in nonces {
            let nonce: B256 = nonce.as_str().unwrap().parse().unwrap();
            assert!(
                logs.iter().any(|log| log.address() == d.message_transmitter
                    && log.topics().get(2) == Some(&nonce))
            );
            assert!(decode_claim_mint(&logs, Some(safe), &d, nonce).is_none());
        }
        // Each transfer still finds its own mint, and only for the amount it sent.
        for (nonce, own) in nonces.iter().zip([0, 1]) {
            let nonce: B256 = nonce.as_str().unwrap().parse().unwrap();
            let sent = |i: usize| (mints[i].data.amount + mints[i].data.feeCollected).to_string();
            let found = |sent: &str| decode_operation_mint(&logs, Some(safe), &d, nonce, sent);
            assert_eq!(found(&sent(own)).unwrap().0.amount, mints[own].data.amount);
            assert!(found(&sent(1 - own)).is_none());
        }
    }
}

#[cfg(test)]
#[path = "cctp_source_binding_test.rs"]
mod source_binding_tests;

#[cfg(test)]
#[path = "cctp_recovered_receipt_test.rs"]
mod recovered_b3_actual_receipt;
