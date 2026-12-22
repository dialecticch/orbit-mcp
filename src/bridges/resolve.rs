//! Destination-event resolver for pending Across bridges: the reliability spine's `"bridge"` arm
//! ([`crate::reliability`]). Settlement is decided by destination-chain on-chain events only
//! (see `bridges::mod`).
//!
//! The pure state transitions ([`apply_fill`]/[`apply_timeout`]) are unit-tested with no chain;
//! [`resolve`] is the thin async wrapper that supplies the on-chain facts and never resolves
//! anything on a read failure.
//!
//! [`poll_pending`] is the continuous counterpart of the reliability spine's boot-time
//! `reconcile_pending`: the portfolio poller calls it every cycle. Every transition it applies
//! also gets a durable, deduped [`EventRow`] via [`transition_events`], keyed like
//! `breaker_event`'s synthetic tx_hash.

// This product's wording for tracking gaps (`reason`/`remediation`).
use crate::bridges::TrackingGapText as _;

// Needed only by this file's `#[cfg(test)]` submodules (via `use super::*`); the
// unused-import lint does not see through an anonymous trait import.
#[allow(unused_imports)]
use crate::chain::ProvidersExt as _;
use std::sync::{Arc, Mutex};

use alloy::{
    primitives::{Address, U256},
    providers::Provider,
    rpc::types::{Filter, Topic},
    sol_types::SolEvent,
};

use crate::{
    bridges::{
        BridgeState, PendingBridge, TrackedScan, TrackingCause, TrackingGap,
        across::{FillInfo, decode_deposit_logs, decode_fill_logs, fill_filter},
    },
    chain::{Providers, chain_id_for, module::IERC20},
    indexer::{EventRow, IndexerStore, store::OperationRow},
    reliability::{reason_code, status},
    settings::Settings,
};

/// Grace period past `fill_deadline_unix` before a still-unfilled deposit is marked
/// `TimedOut`; 30 minutes is well past any legitimate relayer delay.
pub const TIMEOUT_GRACE_S: i64 = 1800;

/// Conservative initial destination-chain getLogs cursor for a bridge never scanned
/// (`dest_scan_from` is `None`).
///
/// Estimates elapsed destination blocks from wall-clock time assuming the fastest plausible
/// block time (0.25s, Arbitrum), so the estimate overshoots the true distance on every
/// supported chain. A too-wide window only costs extra `getLogs` chunks on the first pass;
/// a too-short one is a silent, permanent miss.
pub fn initial_scan_start(head: u64, sent_unix: i64, now: i64, chunk: u64) -> u64 {
    let elapsed_s = (now - sent_unix).max(0) as u64;
    let est_blocks = elapsed_s.saturating_mul(4);
    head.saturating_sub(est_blocks.max(chunk))
}

/// A fill was found on the destination chain → `Credited`. The shortfall (expected output at
/// deposit time minus what was delivered, in raw output-token units) is the bridge's realized
/// cost, recorded on the ledger and never as a breaker `bleed_observation`.
pub fn apply_fill(
    p: &PendingBridge,
    fill: &FillInfo,
    _now: i64,
) -> (PendingBridge, &'static str, String) {
    let mut updated = p.clone();
    updated.state = BridgeState::Credited;
    updated.received_tx = fill.tx_hash.clone();
    updated.received_amount = Some(fill.output_amount.to_string());
    // An unreadable expected amount makes the shortfall unknown, not zero.
    let (shortfall_field, shortfall_text) = match p.output_amount.parse::<U256>() {
        Ok(expected) => {
            let s = expected.saturating_sub(fill.output_amount).to_string();
            (Some(s.clone()), s)
        }
        Err(e) => (
            Some(crate::truth::UNVERIFIABLE.to_string()),
            format!(
                "{} (expected output {:?} is unparseable: {e})",
                crate::truth::UNVERIFIABLE,
                p.output_amount
            ),
        ),
    };
    updated.shortfall = shortfall_field;
    let reason = format!(
        "bridge filled on {} tx {}; shortfall {} (bridge cost)",
        updated.dest_chain,
        fill.tx_hash.as_deref().unwrap_or("?"),
        shortfall_text
    );
    (updated, status::EXECUTED, reason)
}

/// Whether this row is entitled to assert a timeout.
///
/// `TimedOut` is a claim about the destination chain, and a clock cannot witness a chain. The
/// witness is a completed scan epoch: `dest_scan_from` is only set by a scan that reached the
/// destination head without erroring, and `dest_scanned_unix` records when. Both are required,
/// and the scan must have finished at or after the deadline.
///
/// A direct `fillStatuses(relayHash)` read is not used: its key is `keccak256` over the full
/// relay struct, and `PendingBridge` does not record `depositor`, `exclusiveRelayer`,
/// `exclusivityDeadline` and the message.
pub fn entitled_to_time_out(p: &PendingBridge) -> bool {
    let (Some(_cursor), Some(scanned_at), Some(deadline)) =
        (p.dest_scan_from, p.dest_scanned_unix, p.fill_deadline_unix)
    else {
        return false;
    };
    scanned_at >= deadline
}

/// Past `fill_deadline_unix + TIMEOUT_GRACE_S` with no fill yet → `TimedOut`, **if the
/// destination was actually looked at past the deadline** ([`entitled_to_time_out`]). The op row
/// stays `pending` (a late fill or a refund is still watched for). `None` when not yet due,
/// without a deadline, when nobody has scanned, or when already `TimedOut`. Sets
/// `timeout_notified`, a second dedupe for the `BridgeTimedOut` event.
pub fn apply_timeout(p: &PendingBridge, now: i64) -> Option<PendingBridge> {
    if p.state == BridgeState::TimedOut {
        return None;
    }
    let deadline = p.fill_deadline_unix?;
    if now > deadline + TIMEOUT_GRACE_S && entitled_to_time_out(p) {
        let mut updated = p.clone();
        updated.state = BridgeState::TimedOut;
        updated.timeout_notified = true;
        Some(updated)
    } else {
        None
    }
}

/// Builds the never-silent `EventRow`s a bridge transition should emit; pure, so testable
/// without a chain or store. `old_state` is the detail's state before this pass. Dedupe is
/// layered: this fn only fires on a state edge (`timeout_notified` for the timeout edge), and
/// the caller's `insert_event` (INSERT OR IGNORE on `(machine, tx_hash, log_index)`, tx_hash
/// `bridge:{op_id}:{label}`) is the second layer.
pub fn transition_events(
    machine: &str,
    op_id: &str,
    old_state: BridgeState,
    new_detail: &PendingBridge,
    status: &str,
    now: i64,
) -> Vec<EventRow> {
    let event = |label: &str, kind: &str, payload: serde_json::Value| EventRow {
        machine: machine.to_string(),
        block: 0,
        tx_hash: format!("bridge:{op_id}:{label}"),
        log_index: 0,
        kind: kind.to_string(),
        initiator: "system".to_string(),
        payload_json: payload.to_string(),
        ts_unix: Some(now),
    };

    if new_detail.state == BridgeState::Credited
        && old_state != BridgeState::Credited
        && status == self::status::EXECUTED
    {
        return vec![event(
            "settled",
            "BridgeSettled",
            serde_json::json!({
                "deposit_id": new_detail.deposit_id,
                "received_tx": new_detail.received_tx,
                "received_amount": new_detail.received_amount,
                // The bridge's realized fee (expected minus delivered output),
                // recorded here — never as a breaker bleed_observation.
                "cost": new_detail.shortfall,
            }),
        )];
    }
    if new_detail.state == BridgeState::TimedOut
        && old_state != BridgeState::TimedOut
        && new_detail.timeout_notified
    {
        return vec![event(
            "timed_out",
            "BridgeTimedOut",
            serde_json::json!({
                "deposit_id": new_detail.deposit_id,
                "dest_chain": new_detail.dest_chain,
                "fill_deadline_unix": new_detail.fill_deadline_unix,
            }),
        )];
    }
    if new_detail.state == BridgeState::Refunded && old_state != BridgeState::Refunded {
        return vec![event(
            "refunded",
            "BridgeRefunded",
            serde_json::json!({
                "deposit_id": new_detail.deposit_id,
                "source_chain": new_detail.source_chain,
            }),
        )];
    }
    if new_detail.state == BridgeState::Failed && old_state != BridgeState::Failed {
        return vec![event(
            "send_failed",
            "BridgeSendFailed",
            serde_json::json!({
                "source_chain": new_detail.source_chain,
                "source_tx": new_detail.source_tx,
            }),
        )];
    }
    Vec::new()
}

/// Outcome of the destination-chain fill scan (steps 3-5 of [`resolve`]).
///
/// `Unavailable` covers every reason the check couldn't run and carries which, so the caller
/// can disclose the gap on the row and withhold the timeout. It is not a `resolve`-level early
/// return: the caller still has work afterwards.
enum FillCheck {
    /// The fill, and the block the scan had reached when it found it: the witness a settling
    /// pass owes the row like a non-settling one (otherwise `dest_scan_from` and
    /// `dest_scanned_unix` read as "never scanned").
    Found {
        fill: FillInfo,
        scanned_to: u64,
    },
    NotFound {
        scanned_to: u64,
    },
    /// The pass used up its requests or time before the head; the next one goes on from there.
    Partial,
    Unavailable(TrackingCause),
}

/// Chunked getLogs scan for the fill. A range the connection refuses is asked again in
/// smaller ones, and every range read moves `dest_scan_from` forward on the row, so a pass
/// that is cut short goes on from there. Only a scan that reached the head is a witness for
/// a timeout ([`entitled_to_time_out`]).
async fn check_fill(
    p: &mut PendingBridge,
    providers: &Providers,
    settings: &Settings,
    op: &OperationRow,
    now: i64,
) -> FillCheck {
    // Shipped constant, or a config override on top of it.
    let spoke = match crate::bridges::across_spoke_pool(settings, &p.dest_chain) {
        Ok(a) => a,
        Err(cause) => {
            tracing::warn!(op = %op.id, dest_chain = %p.dest_chain, ?cause, "bridge resolve: no SpokePool for dest_chain — settlement is NOT being tracked");
            return FillCheck::Unavailable(cause);
        }
    };
    let Ok(dest_provider) = providers.get(&p.dest_chain) else {
        tracing::warn!(op = %op.id, dest_chain = %p.dest_chain, "bridge resolve: no RPC configured for dest_chain — settlement is NOT being tracked");
        return FillCheck::Unavailable(TrackingCause::NoRpc);
    };
    let Some(origin_chain_id) = chain_id_for(&p.source_chain) else {
        return FillCheck::Unavailable(TrackingCause::UnknownChain);
    };
    let Some(deposit_id) = p.deposit_id.as_ref().and_then(|s| s.parse::<U256>().ok()) else {
        return FillCheck::Unavailable(TrackingCause::AwaitingDepositId);
    };

    let chunk = settings.mcp.event_chunk_size.max(1);
    // Tracking only, so one head serves every pending row asked within a second.
    let head = match crate::chain::read_cache::shared_head(&dest_provider).await {
        Ok(h) => h,
        Err(_) => return FillCheck::Unavailable(TrackingCause::RpcError), // retry next pass
    };
    let mut cursor = p
        .dest_scan_from
        .unwrap_or_else(|| initial_scan_start(head, p.sent_unix, now, chunk))
        .min(head);
    let mut scan = super::log_scan::Scan::new(p.dest_scan_window.unwrap_or(chunk).min(chunk));
    while let Some(to) = scan.end(cursor, head) {
        let filter = fill_filter(spoke, deposit_id, origin_chain_id, cursor).to_block(to);
        match super::log_scan::read(dest_provider, &filter).await {
            Ok(logs) => {
                if let Some(fill) = decode_fill_logs(&logs, deposit_id, origin_chain_id) {
                    // `to`, not `head`: the scan completed exactly this far.
                    // Claiming the head would assert coverage of blocks this
                    // pass never requested.
                    return FillCheck::Found {
                        fill,
                        scanned_to: to,
                    };
                }
                cursor = to + 1;
                p.dest_scan_from = Some(cursor);
            }
            Err(e) if scan.retry_smaller(&e) => p.dest_scan_window = Some(scan.window()),
            Err(_) => return FillCheck::Unavailable(TrackingCause::RpcError), // retry next pass
        }
    }
    if cursor <= head {
        return FillCheck::Partial;
    }
    FillCheck::NotFound { scanned_to: head }
}

/// Log filter for the source-side refund Transfer: the input token, moving from the source
/// spoke pool to either the module or the Safe. Across's depositor is plausibly the Safe itself
/// rather than the module address, so both are watched and a refund is never missed.
fn refund_filter(
    source_spoke: Address,
    input_token: Address,
    module: Address,
    safe: Address,
    from_block: u64,
    to_block: u64,
) -> Filter {
    Filter::new()
        .address(input_token)
        .event_signature(IERC20::Transfer::SIGNATURE_HASH)
        .topic1(source_spoke)
        .topic2(Topic::from(module).extend(safe))
        .from_block(from_block)
        .to_block(to_block)
}

/// Outcome of the source-chain refund scan (step 7 of [`resolve`]); mirrors [`FillCheck`]'s
/// shape, causes included. It is never itself a resolution.
enum RefundCheck {
    Found {
        tx: String,
    },
    NotFound {
        scanned_to: u64,
    },
    /// As [`FillCheck::Partial`].
    Partial,
    Unavailable(TrackingCause),
}

/// The tx of the refund whose amount matches this deposit's input: the correlation key a plain
/// ERC20 `Transfer` allows.
///
/// The refund filter matches token + `from == spoke` + `to ∈ {module, safe}`, which every
/// spoke→safe movement of that token satisfies, so requiring `value == input_amount` ties the
/// refund to this deposit (Across refunds the exact input on expiry) and separates it from
/// sibling sends and slow fills.
///
/// Limit: the refund `Transfer` carries no `depositId` or `originChainId`, so two deposits of
/// identical amount expiring in one scan window cannot be told apart.
fn correlated_refund_tx(logs: &[alloy::rpc::types::Log], input_amount: U256) -> Option<String> {
    logs.iter().rev().find_map(|l| {
        let ev = l.log_decode::<IERC20::Transfer>().ok()?;
        if ev.inner.data.value == input_amount {
            l.transaction_hash.map(|h| format!("{h:?}"))
        } else {
            None
        }
    })
}

/// Chunked getLogs scan for the source-side refund, mirroring [`check_fill`]'s windowing.
/// Resumes from `p.refund_scan_from` (persisted by the caller) once past the first pass.
async fn check_refund(
    p: &mut PendingBridge,
    providers: &Providers,
    settings: &Settings,
    op: &OperationRow,
) -> RefundCheck {
    let source_spoke = match crate::bridges::across_spoke_pool(settings, &p.source_chain) {
        Ok(a) => a,
        Err(cause) => return RefundCheck::Unavailable(cause),
    };
    let Some(source_cfg) = settings.machines.get(&op.machine) else {
        return RefundCheck::Unavailable(TrackingCause::MissingPrecondition);
    };
    let Ok(source_provider) = providers.get(&p.source_chain) else {
        return RefundCheck::Unavailable(TrackingCause::NoRpc);
    };
    let Ok(input_token) = p.input_token.parse::<Address>() else {
        return RefundCheck::Unavailable(TrackingCause::MissingPrecondition);
    };
    // The correlation key. Without a parseable input amount there is nothing to tie a transfer
    // to this deposit, so refuse to guess.
    let Ok(input_amount) = p.input_amount.parse::<U256>() else {
        return RefundCheck::Unavailable(TrackingCause::MissingPrecondition);
    };

    let chunk = settings.mcp.event_chunk_size.max(1);
    // Tracking only, so one head serves every pending row asked within a second.
    let head = match crate::chain::read_cache::shared_head(&source_provider).await {
        Ok(h) => h,
        Err(_) => return RefundCheck::Unavailable(TrackingCause::RpcError), // retry next pass
    };
    // Never scan from genesis by accident: a pending bridge with no recorded send block cannot
    // be refund-scanned meaningfully, so say so instead.
    let start = match p.refund_scan_from.or(p.sent_block) {
        Some(b) => b,
        None => return RefundCheck::Unavailable(TrackingCause::RpcError),
    };
    if start > head {
        // Already caught up as of a previous head; nothing new since.
        return RefundCheck::NotFound { scanned_to: head };
    }
    let mut cursor = start;
    let mut scan = super::log_scan::Scan::new(chunk);
    while let Some(to) = scan.end(cursor, head) {
        let filter = refund_filter(
            source_spoke,
            input_token,
            source_cfg.module,
            source_cfg.safe,
            cursor,
            to,
        );
        match super::log_scan::read(source_provider, &filter).await {
            // A non-empty chunk is not a match: keep scanning until a transfer whose amount ties
            // it to this deposit, or run out of blocks.
            Ok(logs) => {
                if let Some(tx) = correlated_refund_tx(&logs, input_amount) {
                    return RefundCheck::Found { tx };
                }
                cursor = to + 1;
                p.refund_scan_from = Some(cursor);
            }
            Err(e) if scan.retry_smaller(&e) => {}
            Err(_) => return RefundCheck::Unavailable(TrackingCause::RpcError), // retry next pass
        }
    }
    if cursor <= head {
        return RefundCheck::Partial;
    }
    RefundCheck::NotFound { scanned_to: head }
}

/// Resolves one pending bridge op against chain state. `None` leaves it as-is (still pending);
/// every chain read on this path fails soft and retries on the next reconcile pass.
/// `Some((status, reason, updated_detail))` persists the op row's status/reason and the
/// refreshed `PendingBridge` JSON (the spine tuple documented in `reliability::resolve_pending`).
pub async fn resolve(
    op: &OperationRow,
    providers: &Providers,
    settings: &Settings,
    now: i64,
) -> Option<(&'static str, Option<String>, Option<String>)> {
    let mut p = match super::recovery::classify(op) {
        super::recovery::BridgeRow::Canonical(p) => p,
        // Probe rows are recovered by the caller's pass; nothing to resolve yet.
        super::recovery::BridgeRow::Probe(_) => return None,
        super::recovery::BridgeRow::Unreadable(why) => {
            tracing::warn!(op = %op.id, %why, "bridge op detail_json unreadable; leaving pending");
            return None;
        }
    };

    // CCTP settles by a claim, not a fill, so none of the Across machinery below applies: no
    // depositId, no relayer deadline, no source-side refund. Its arm lives in `cctp_resolve` and
    // shares this function's contract.
    if p.bridge == crate::bridges::BridgeKind::CctpV2.label() {
        return None; // handled by poll_pending's CCTP branch, which can also act
    }

    // Step 2: recover the correlation id from the source receipt if the send didn't yield a
    // decodable deposit event.
    if p.deposit_id.is_none() {
        let tx_hash = op.tx_hash.as_ref()?;
        let cfg = settings.machines.get(&op.machine)?;
        let provider = providers.get(&cfg.chain).ok()?;
        let hash: alloy::primitives::B256 = tx_hash.parse().ok()?;
        let receipt = match provider.get_transaction_receipt(hash).await {
            Ok(Some(r)) => r,
            // Absence is decided by `bridges::absence` on finalized-head evidence from every
            // endpoint, never by a clock on one read.
            Ok(None) => return None,
            Err(_) => return None, // RPC hiccup — retry next pass
        };
        let Some(info) = decode_deposit_logs(receipt.inner.logs()) else {
            return None; // still no correlation id
        };
        p.deposit_id = Some(info.deposit_id.to_string());
        if p.fill_deadline_unix.is_none() {
            p.fill_deadline_unix = Some(info.fill_deadline_unix);
        }
        if p.sent_block.is_none() {
            p.sent_block = receipt.block_number;
        }
    }

    // Steps 3-5: destination fill check. `TimedOut` asserts something about the destination
    // chain, which a clock cannot witness: an `Unavailable` scan records why on the row and
    // withholds the entitlement to time out (`entitled_to_time_out`). `scan_advanced` means this
    // pass learned something worth persisting, including that it cannot see.
    let scan_advanced;
    let previous_gap = p.tracking.clone();
    let scan_before = (p.dest_scan_from, p.dest_scan_window);
    match check_fill(&mut p, providers, settings, op, now).await {
        FillCheck::Found { fill, scanned_to } => {
            let (mut updated, new_status, reason) = apply_fill(&p, &fill, now);
            // A settled bridge is not an untracked one: clear the gap so a row
            // that heals does not carry the disclosure of the blindness that
            // delayed it.
            updated.tracking = None;
            // …and it IS a scanned one. Every completed scan persists its
            // witness, including the one that settles the row.
            updated.dest_scan_from = Some(scanned_to + 1);
            updated.dest_scanned_unix = Some(now);
            return Some((
                new_status,
                Some(reason),
                serde_json::to_string(&updated).ok(),
            ));
        }
        FillCheck::NotFound { scanned_to } => {
            // No fill this pass: persist the advanced scan cursor (and any recovered
            // deposit_id/fill_deadline/sent_block) so the next pass resumes here. The timestamp
            // is the other half of the timeout witness.
            p.dest_scan_from = Some(scanned_to + 1);
            p.dest_scanned_unix = Some(now);
            p.tracking = None;
            scan_advanced = true;
        }
        // Reading, not blind, and not at the head yet: no timestamp, so no timeout.
        FillCheck::Partial => {
            p.tracking = None;
            scan_advanced = true;
        }
        FillCheck::Unavailable(cause) => {
            // We could not look. Say so, on the row, with a remedy — and keep
            // the original `since_unix` while the same gap persists so the row
            // is not rewritten on every poll tick.
            let gap = TrackingGap {
                scan: TrackedScan::DestinationFill,
                cause,
                chain: Some(p.dest_chain.clone()),
                since_unix: now,
            };
            let changed = !previous_gap.as_ref().is_some_and(|g| g.same_gap_as(&gap));
            p.tracking = Some(match previous_gap.as_ref() {
                Some(prev) if prev.same_gap_as(&gap) => prev.clone(),
                _ => gap,
            });
            scan_advanced = changed || (p.dest_scan_from, p.dest_scan_window) != scan_before;
        }
    }

    // Step 6: mark TimedOut (still pending/watched) once past the deadline
    // grace AND the destination was actually scanned past it. Step 7 (refund)
    // only ever runs once we're already TimedOut.
    if p.state != BridgeState::TimedOut {
        if let Some(updated) = apply_timeout(&p, now) {
            return Some((
                status::PENDING,
                Some(
                    "bridge unfilled past its deadline (destination scanned, no fill found); now \
                     watching for a late fill or a refund"
                        .to_string(),
                ),
                serde_json::to_string(&updated).ok(),
            ));
        }
        return if scan_advanced {
            Some((
                status::PENDING,
                gap_reason(&p),
                serde_json::to_string(&p).ok(),
            ))
        } else {
            // Nothing changed and the deadline isn't due yet: a dead/
            // unconfigured dest RPC alone must not resolve anything.
            None
        };
    }

    // Step 7: refund check (source side). The observable settlement fact is an ERC-20 Transfer
    // of the input token from the source spoke pool to the module or the Safe (see
    // `check_refund`/`refund_filter`), chunked and cursor-persisted like the fill scan.
    //
    // A pass that neither found a refund nor advanced the scan cursor returns `None`, so a
    // timed-out op with unreachable RPCs does not rewrite its row every tick; a pass that
    // advanced the cursor still returns `Some`.
    let refund_from = p.refund_scan_from;
    let refund = check_refund(&mut p, providers, settings, op).await;
    let scan_advanced = scan_advanced || p.refund_scan_from != refund_from;
    match refund {
        RefundCheck::Found { tx } => {
            p.state = BridgeState::Refunded;
            p.tracking = None;
            Some((
                status::REFUNDED,
                Some(format!(
                    "bridge unfilled by deadline; refunded on source tx {tx}"
                )),
                serde_json::to_string(&p).ok(),
            ))
        }
        RefundCheck::NotFound { scanned_to } => {
            let advanced = p.refund_scan_from != Some(scanned_to + 1) || scan_advanced;
            p.refund_scan_from = Some(scanned_to + 1);
            if advanced {
                Some((
                    status::PENDING,
                    gap_reason(&p),
                    serde_json::to_string(&p).ok(),
                ))
            } else {
                None
            }
        }
        RefundCheck::Partial => Some((
            status::PENDING,
            gap_reason(&p),
            serde_json::to_string(&p).ok(),
        )),
        // The same rule, applied to the refund watcher: a refund scan that cannot run
        // is disclosed like a fill scan that cannot run. It does not overwrite a
        // destination-fill gap — that one is about whether the money ARRIVED,
        // which is the more consequential blindness of the two.
        RefundCheck::Unavailable(cause) => {
            if p.tracking.is_some() {
                return if scan_advanced {
                    Some((
                        status::PENDING,
                        gap_reason(&p),
                        serde_json::to_string(&p).ok(),
                    ))
                } else {
                    None
                };
            }
            let gap = TrackingGap {
                scan: TrackedScan::SourceRefund,
                cause,
                chain: Some(p.source_chain.clone()),
                since_unix: now,
            };
            let changed = !previous_gap.as_ref().is_some_and(|g| g.same_gap_as(&gap));
            p.tracking = Some(match previous_gap.as_ref() {
                Some(prev) if prev.same_gap_as(&gap) => prev.clone(),
                _ => gap,
            });
            if changed || scan_advanced {
                Some((
                    status::PENDING,
                    gap_reason(&p),
                    serde_json::to_string(&p).ok(),
                ))
            } else {
                None
            }
        }
    }
}

/// The row `reason` a disclosed tracking gap deserves, or `None` when the scans
/// are running (which leaves whatever reason the row already carried).
///
/// Free-standing so the fill, refund and timed-out branches phrase the same condition
/// identically.
fn gap_reason(p: &PendingBridge) -> Option<String> {
    p.tracking.as_ref().map(|g| g.reason())
}

/// Persists one resolved bridge op's status/detail and emits the matching never-silent
/// `EventRow`s ([`transition_events`]) for the state edge this pass applied. Shared by
/// [`poll_pending`] and the boot-time reconcile (`reliability::reconcile_pending`).
/// `old_detail_state` is the detail's `BridgeState` before this pass; events only fire on an
/// actual edge, and `insert_event`'s `INSERT OR IGNORE` is the second dedupe layer.
///
/// Synchronous and lock-only: callers finish all `await`ing first, so the store lock is never
/// held across an `await`. Row and events commit atomically only if the complete old row still
/// matches. This wrapper logs persistence errors; the manual action uses the fallible helper.
/// Returns whether the row was persisted.
pub fn persist_bridge_resolution(
    store: &Arc<Mutex<IndexerStore>>,
    op: &OperationRow,
    old_detail_state: Option<BridgeState>,
    new_status: &str,
    reason: Option<String>,
    new_detail_json: Option<String>,
    now: i64,
) -> bool {
    match try_persist_bridge_resolution(
        store,
        op,
        old_detail_state,
        new_status,
        reason,
        new_detail_json,
        now,
        &[],
    ) {
        Ok(applied) => applied,
        Err(error) => {
            tracing::warn!(op = %op.id, %error, "bridge resolution persistence failed");
            false
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn try_persist_bridge_resolution(
    store: &Arc<Mutex<IndexerStore>>,
    op: &OperationRow,
    old_detail_state: Option<BridgeState>,
    new_status: &str,
    reason: Option<String>,
    new_detail_json: Option<String>,
    now: i64,
    extra_events: &[crate::indexer::EventRow],
) -> crate::Result<bool> {
    let new_detail = new_detail_json
        .as_deref()
        .and_then(|s| serde_json::from_str::<PendingBridge>(s).ok());
    let mut events = match (old_detail_state, new_detail.as_ref()) {
        (Some(old), Some(new_detail)) => {
            transition_events(&op.machine, &op.id, old, new_detail, new_status, now)
        }
        _ => Vec::new(),
    };

    events.extend_from_slice(extra_events);
    let mut updated = op.clone();
    updated.status = new_status.to_string();
    updated.reason = reason.or(updated.reason);

    // The row's `reason_code`/`remediation` are derived from the detail's tracking gap rather
    // than passed by each caller, so the row and the detail cannot disagree about whether this
    // transfer is being watched. The CCTP arm shares this function.
    //
    // Only structural gaps take the row-level code: a single failed chain read is recorded on
    // the detail (and still withholds the timeout) but does not raise the row, to avoid
    // flipping `reason_code` on and off every poll tick.
    if let Some(detail) = new_detail.as_ref() {
        match detail.tracking.as_ref().filter(|g| g.is_structural()) {
            Some(gap) => {
                updated.reason_code = Some(reason_code::TRACKING_UNAVAILABLE.to_string());
                updated.remediation = Some(gap.remediation());
            }
            // Only clears our code: a `reason_code` set by another layer is left alone.
            None if updated.reason_code.as_deref() == Some(reason_code::TRACKING_UNAVAILABLE) => {
                updated.reason_code = None;
                updated.remediation = None;
            }
            None => {}
        }
    }

    if let Some(detail_json) = new_detail_json {
        updated.detail_json = detail_json;
    }
    updated.updated_unix = now;

    let guard = store.lock().unwrap();
    let applied = guard.record_bridge_resolution_if_unchanged(op, &updated, &events)?;
    if !applied {
        tracing::debug!(op = %op.id, "bridge observation superseded; newer row preserved");
    }
    Ok(applied)
}

/// The destination listener: the poller's continuous counterpart to
/// `reliability::reconcile_pending`'s boot-time pass. Lists every pending `"bridge"` op,
/// resolves each against chain state, and for every op that resolves to something new upserts
/// the operation row and emits the matching `EventRow`s via [`persist_bridge_resolution`].
/// Best-effort: a store read failure skips this cycle, and a per-op failure never aborts the
/// batch. The store lock is never held across an `await`.
pub async fn poll_pending(
    store: &Arc<Mutex<IndexerStore>>,
    providers: &Providers,
    settings: &Settings,
    // The operator wallet, so a CCTP burn can claim itself. `None` when no signer is configured,
    // and uninhabited in the read-only build (`ClaimSigner`): the CCTP arm then detects, settles
    // and escalates but does not submit.
    wallet: crate::bridges::ClaimSigner<'_>,
    now: i64,
) {
    poll_pending_at(
        store,
        providers,
        settings,
        wallet,
        now,
        crate::bridges::iris::IRIS_BASE_URL,
    )
    .await
}

/// [`poll_pending`] against a local Circle attestation stub. Test builds
/// only: deployed builds always ask Circle's fixed URL.
#[cfg(all(test, feature = "write"))]
pub(crate) async fn poll_pending_with_iris(
    store: &Arc<Mutex<IndexerStore>>,
    providers: &Providers,
    settings: &Settings,
    wallet: crate::bridges::ClaimSigner<'_>,
    now: i64,
    iris_base_url: &str,
) {
    poll_pending_at(store, providers, settings, wallet, now, iris_base_url).await
}

async fn poll_pending_at(
    store: &Arc<Mutex<IndexerStore>>,
    providers: &Providers,
    settings: &Settings,
    wallet: crate::bridges::ClaimSigner<'_>,
    now: i64,
    iris_base_url: &str,
) {
    let pending = match store.lock().unwrap().pending_operations() {
        Ok(p) => p,
        Err(e) => {
            tracing::warn!(error = %e, "poll_pending: could not read pending operations");
            return;
        }
    };
    #[cfg(feature = "write")]
    let claimer = wallet.map(|w| crate::bridges::cctp_submit::Claimer::new(w, settings));
    #[cfg(not(feature = "write"))]
    let _ = wallet; // uninhabited: nothing to build from it
    for op in pending {
        if op.kind != "bridge" {
            continue;
        }
        let (op, detail) = match super::recovery::classify(&op) {
            super::recovery::BridgeRow::Canonical(detail) => (op, detail),
            // A hash-less probe row is the boot nonce probe's to decide.
            super::recovery::BridgeRow::Probe(_) if op.tx_hash.is_none() => continue,
            super::recovery::BridgeRow::Probe(probe) => {
                match super::recovery::recover_probe_row(
                    &op, &probe, store, providers, settings, now,
                )
                .await
                {
                    Some(recovered) => recovered,
                    None => continue,
                }
            }
            super::recovery::BridgeRow::Unreadable(why) => {
                tracing::warn!(op = %op.id, %why, "bridge op detail_json unreadable; leaving pending");
                continue;
            }
        };
        let old_state = Some(detail.state);

        // CCTP is resolved by its own arm, which may also submit the claim.
        let (resolved, extra_events) =
            if detail.bridge == crate::bridges::BridgeKind::CctpV2.label() {
                crate::bridges::cctp_resolve::resolve_cctp_with_iris(
                    &op,
                    detail,
                    providers,
                    settings,
                    #[cfg(feature = "write")]
                    claimer.as_ref(),
                    now,
                    iris_base_url,
                )
                .await
            } else {
                (resolve(&op, providers, settings, now).await, Vec::new())
            };

        let Some((new_status, reason, detail_json)) = resolved else {
            continue;
        };
        if let Err(error) = try_persist_bridge_resolution(
            store,
            &op,
            old_state,
            new_status,
            reason,
            detail_json,
            now,
            &extra_events,
        ) {
            tracing::warn!(op = %op.id, %error, "bridge poll persistence failed");
        }
    }
}

#[cfg(test)]
mod refund_correlation_tests {
    use super::*;
    use alloy::primitives::{Address, B256, U256};
    use alloy::rpc::types::Log;
    use alloy::sol_types::SolEvent;

    fn transfer_log(from: Address, to: Address, value: U256, tx: B256) -> Log {
        let ev = IERC20::Transfer { from, to, value };
        Log {
            inner: alloy::primitives::Log {
                address: Address::repeat_byte(0xcc), // the token
                data: ev.encode_log_data(),
            },
            transaction_hash: Some(tx),
            ..Default::default()
        }
    }

    /// Two sends of different sizes both time out and one refund transfer arrives: only the op
    /// whose input equals the refund amount may claim it.
    #[test]
    fn a_refund_correlates_by_amount_not_the_first_transfer() {
        let spoke = Address::repeat_byte(0x11);
        let safe = Address::repeat_byte(0x22);
        // A refund of 5,000 units — for the 5,000-unit deposit, not the 9,000.
        let refund = transfer_log(spoke, safe, U256::from(5_000u64), B256::repeat_byte(0xaa));

        // The 9,000-unit op: no correlated refund yet (its refund hasn't come).
        assert_eq!(
            correlated_refund_tx(std::slice::from_ref(&refund), U256::from(9_000u64)),
            None,
            "a 9,000 deposit must NOT claim a 5,000 refund — that is the sibling's"
        );
        // The 5,000-unit op: this refund is its.
        assert_eq!(
            correlated_refund_tx(std::slice::from_ref(&refund), U256::from(5_000u64)),
            Some(format!("{:?}", B256::repeat_byte(0xaa))),
        );
    }

    /// An inbound slow fill is also a spoke→safe transfer, but of the output amount for a
    /// different deposit; it must not be mistaken for this deposit's input refund.
    #[test]
    fn a_slow_fill_sized_transfer_is_not_read_as_this_deposits_refund() {
        let spoke = Address::repeat_byte(0x11);
        let safe = Address::repeat_byte(0x22);
        // A slow fill delivering 994.9 units to the safe (an output amount).
        let slow_fill = transfer_log(spoke, safe, U256::from(994_900u64), B256::repeat_byte(0xbb));
        assert_eq!(
            correlated_refund_tx(std::slice::from_ref(&slow_fill), U256::from(1_000_000u64)),
            None,
            "a slow fill of a different (output) size is not this deposit's input refund"
        );
    }

    /// The genuine refund of the exact input is matched.
    #[test]
    fn the_exact_input_refund_is_matched() {
        let spoke = Address::repeat_byte(0x11);
        let safe = Address::repeat_byte(0x22);
        let refund = transfer_log(
            spoke,
            safe,
            U256::from(1_000_000u64),
            B256::repeat_byte(0xcc),
        );
        assert_eq!(
            correlated_refund_tx(std::slice::from_ref(&refund), U256::from(1_000_000u64)),
            Some(format!("{:?}", B256::repeat_byte(0xcc))),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridges::BridgeKind;

    fn pending_fixture(state: BridgeState) -> PendingBridge {
        PendingBridge {
            bridge: BridgeKind::AcrossV4.label().to_string(),
            bridge_id: 1,
            source_chain: "base".to_string(),
            dest_chain: "arbitrum".to_string(),
            dest_chain_id: 42161,
            input_token: "0x4200000000000000000000000000000000000006".to_string(),
            output_token: "0x4200000000000000000000000000000000000006".to_string(),
            input_amount: "1000".to_string(),
            min_output_amount: "990".to_string(),
            output_amount: "1000".to_string(),
            recipient: "0x1111111111111111111111111111111111111111".to_string(),
            deposit_id: Some("42".to_string()),
            source_tx: Some("0xabc".to_string()),
            sent_block: Some(100),
            sent_unix: 1_800_000_000,
            fill_deadline_unix: Some(1_800_000_000),
            state,
            received_tx: None,
            received_amount: None,
            shortfall: None,
            timeout_notified: false,
            dest_scan_from: None,
            dest_scan_window: None,
            refund_scan_from: None,
            dest_scanned_unix: None,
            tracking: None,
            claim_tx: None,
            claim_submitted_unix: None,
            attestation_status: None,
            escalation_notified: false,
            forward_state: None,
            cctp_route: None,
            settled_by: None,
        }
    }

    #[test]
    fn fill_credits_and_accounts_shortfall_as_cost() {
        let p = pending_fixture(BridgeState::Sent); // output_amount at deposit 1000
        let (updated, status, reason) = apply_fill(
            &p,
            &FillInfo {
                tx_hash: Some("0xf".into()),
                output_amount: U256::from(995u64),
            },
            1_800_000_100,
        );
        assert_eq!(updated.state, BridgeState::Credited);
        assert_eq!(updated.shortfall.as_deref(), Some("5"));
        assert_eq!(status, crate::reliability::status::EXECUTED);
        assert!(reason.contains("shortfall"));
    }

    /// The same fixture, plus the evidence that the destination was scanned after the deadline:
    /// the witness a timeout requires. `pending_fixture` stays witnessless, the shape that must
    /// never time out.
    fn scanned_fixture(state: BridgeState) -> PendingBridge {
        let mut p = pending_fixture(state);
        p.dest_scan_from = Some(500);
        p.dest_scanned_unix = Some(p.fill_deadline_unix.unwrap() + 60);
        p
    }

    #[test]
    fn timeout_marks_but_keeps_pending_and_watched() {
        let p = scanned_fixture(BridgeState::Sent); // deadline past, destination scanned since
        let updated = apply_timeout(&p, p.fill_deadline_unix.unwrap() + 1801).unwrap();
        assert_eq!(updated.state, BridgeState::TimedOut);
        assert!(
            !updated.state.is_terminal(),
            "timed_out is still watched for late fill/refund"
        );
        // A second call is a no-op (already timed out).
        assert!(apply_timeout(&updated, p.fill_deadline_unix.unwrap() + 2000).is_none());
    }

    #[test]
    fn timeout_is_none_before_grace_elapses() {
        let p = scanned_fixture(BridgeState::Sent);
        assert!(apply_timeout(&p, p.fill_deadline_unix.unwrap() + 1799).is_none());
    }

    /// A clock cannot produce a chain fact: rows past their deadline without evidence that the
    /// destination was scanned after it must not time out.
    #[test]
    fn a_row_nobody_scanned_can_never_time_out() {
        let long_past = |p: &PendingBridge| p.fill_deadline_unix.unwrap() + 100_000;

        // 1. The production shape: no cursor at all.
        let never_scanned = pending_fixture(BridgeState::Sent);
        assert!(never_scanned.dest_scan_from.is_none());
        assert!(
            apply_timeout(&never_scanned, long_past(&never_scanned)).is_none(),
            "a row whose destination was NEVER scanned must not assert that no relayer filled it"
        );

        // 2. A cursor with no timestamp: nothing says when, so it cannot be shown to postdate
        //    the deadline.
        let mut cursor_only = pending_fixture(BridgeState::Sent);
        cursor_only.dest_scan_from = Some(500);
        assert!(apply_timeout(&cursor_only, long_past(&cursor_only)).is_none());

        // 3. A scan that completed before the deadline saw a chain on which the deadline had
        //    not yet passed.
        let mut scanned_early = pending_fixture(BridgeState::Sent);
        scanned_early.dest_scan_from = Some(500);
        scanned_early.dest_scanned_unix = Some(scanned_early.fill_deadline_unix.unwrap() - 1);
        assert!(
            apply_timeout(&scanned_early, long_past(&scanned_early)).is_none(),
            "a scan that finished before the deadline cannot stand in for the one nobody ran \
             after it"
        );

        // 4. With a scan that completed after the deadline, it does time out.
        let entitled = scanned_fixture(BridgeState::Sent);
        assert!(apply_timeout(&entitled, long_past(&entitled)).is_some());
    }

    /// Pure: `apply_fill` + `transition_events` (no chain, no store) — a fill
    /// transition emits exactly one `BridgeSettled` event carrying the
    /// shortfall as its "cost".
    #[test]
    fn fill_transition_emits_settled_event() {
        let p = pending_fixture(BridgeState::Sent);
        let (updated, new_status, _reason) = apply_fill(
            &p,
            &FillInfo {
                tx_hash: Some("0xf".into()),
                output_amount: U256::from(995u64),
            },
            1_800_000_100,
        );
        let events = transition_events("demo", "op1", p.state, &updated, new_status, 1_800_000_100);
        assert_eq!(
            events.len(),
            1,
            "exactly one event for the settle transition"
        );
        let ev = &events[0];
        assert_eq!(ev.kind, "BridgeSettled");
        assert_eq!(ev.tx_hash, "bridge:op1:settled");
        let payload: serde_json::Value = serde_json::from_str(&ev.payload_json).unwrap();
        assert_eq!(
            payload["cost"], "5",
            "the shortfall is recorded as the bridge's cost"
        );

        // No transition (same old/new state) → no event.
        assert!(
            transition_events(
                "demo",
                "op1",
                updated.state,
                &updated,
                new_status,
                1_800_000_100
            )
            .is_empty()
        );
    }

    /// Store-level (no live chain): a bridge with an unreachable destination RPC but a completed
    /// scan past the deadline is entitled to time out on evidence it already has, and
    /// `poll_pending` twice must still emit `BridgeTimedOut` once.
    #[tokio::test]
    async fn timeout_notifies_once_when_an_earlier_scan_entitles_it() {
        let toml = format!(
            r#"
[mcp]
[rpc_urls]
base = "http://127.0.0.1:1"
[safes.demo]
chain = "base"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000b001"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
guardian_address = "0x28C6c06298d514Db089934071355E5743bf21d60"
[bridges.across_v4.spoke_pools]
arbitrum = "0x2222222222222222222222222222222222222222"
"#,
            root = env!("CARGO_MANIFEST_DIR"),
        );
        let settings: Settings = ::config::Config::builder()
            .add_source(::config::File::from_str(&toml, ::config::FileFormat::Toml))
            .build()
            .unwrap()
            .try_deserialize()
            .unwrap();
        // `arbitrum` (dest_chain) deliberately has NO [rpc_urls] entry at all
        // — Providers::get errors out rather than dialing anything dead.
        let providers = Providers::from_settings(&settings).await.unwrap();
        assert!(
            providers.get("arbitrum").is_err(),
            "test setup: dest_chain must have no configured RPC"
        );

        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(
            IndexerStore::open(&dir.path().join("t.db")).unwrap(),
        ));

        // fill_deadline_unix = 1_800_000_000, well in the past — WITH the scan
        // that entitles the verdict.
        let pending = scanned_fixture(BridgeState::Sent);
        let op = OperationRow {
            id: "op1".into(),
            machine: "demo".into(),
            kind: "bridge".into(),
            status: status::PENDING.into(),
            reason_code: None,
            reason: None,
            remediation: None,
            tx_hash: Some("0xabc".into()),
            detail_json: serde_json::to_string(&pending).unwrap(),
            created_unix: 1_800_000_000,
            updated_unix: 1_800_000_000,
        };
        store.lock().unwrap().record_operation(&op).unwrap();

        let now = pending.fill_deadline_unix.unwrap() + TIMEOUT_GRACE_S + 100;
        poll_pending(&store, &providers, &settings, None, now).await;
        poll_pending(&store, &providers, &settings, None, now + 10).await;

        let row = store
            .lock()
            .unwrap()
            .get_operation("op1")
            .unwrap()
            .expect("op still present");
        assert_eq!(
            row.status,
            status::PENDING,
            "timed-out bridge stays pending — still watched for a late fill/refund"
        );
        let detail: PendingBridge = serde_json::from_str(&row.detail_json).unwrap();
        assert_eq!(detail.state, BridgeState::TimedOut);

        let events = store
            .lock()
            .unwrap()
            .events_between("demo", 0, u64::MAX, 100)
            .unwrap();
        let timed_out: Vec<_> = events
            .iter()
            .filter(|e| e.kind == "BridgeTimedOut")
            .collect();
        assert_eq!(
            timed_out.len(),
            1,
            "exactly one BridgeTimedOut event across two poll_pending runs: {timed_out:?}"
        );
    }

    // ── initial_scan_start ──────────────────────────────────────────────

    #[test]
    fn initial_scan_start_uses_chunk_for_a_recent_send() {
        let head = 1_000_000u64;
        let chunk = 1_000u64;
        let sent_unix = 1_800_000_000i64;
        let now = sent_unix + 100; // 100s ago — 400 est. blocks, under one chunk
        assert_eq!(
            initial_scan_start(head, sent_unix, now, chunk),
            head - chunk
        );
    }

    #[test]
    fn initial_scan_start_widens_past_one_chunk_for_an_old_send() {
        let head = 10_000_000u64;
        let chunk = 1_000u64;
        let sent_unix = 1_800_000_000i64;
        let now = sent_unix + 100_000; // long downtime between send and first resolve
        let got = initial_scan_start(head, sent_unix, now, chunk);
        assert!(
            got < head - chunk,
            "an old send must widen the window past one chunk: got {got}"
        );
        // 100_000s × 4 blocks/s (fastest plausible chain) = 400_000 blocks back.
        assert_eq!(got, head - 400_000);
    }

    /// The window must overshoot the true block distance on the fastest supported destination
    /// (Arbitrum ~0.25s/block = 4 blocks/s): an hour of downtime is ~14_400 real blocks.
    #[test]
    fn initial_scan_start_covers_the_fastest_chain() {
        let head = 10_000_000u64;
        let chunk = 10_000u64;
        let sent_unix = 1_800_000_000i64;
        let now = sent_unix + 3_600; // 1h downtime
        let true_arbitrum_blocks = 3_600u64 * 4;
        let got = initial_scan_start(head, sent_unix, now, chunk);
        assert!(
            head - got >= true_arbitrum_blocks,
            "window ({}) must cover 1h of Arbitrum blocks ({true_arbitrum_blocks})",
            head - got
        );
    }

    #[test]
    fn initial_scan_start_saturates_at_zero() {
        let head = 500u64; // shallow chain (e.g. a fresh local chain)
        let chunk = 1_000u64;
        let sent_unix = 1_800_000_000i64;
        let now = sent_unix + 100;
        assert_eq!(initial_scan_start(head, sent_unix, now, chunk), 0);
    }

    // ── refund_filter watches both module and Safe ─────────────────────

    #[test]
    fn refund_filter_watches_both_module_and_safe_in_topic2() {
        let spoke: Address = "0x2222222222222222222222222222222222222222"
            .parse()
            .unwrap();
        let token: Address = "0x4200000000000000000000000000000000000006"
            .parse()
            .unwrap();
        let module: Address = "0x5AfE00000000000000000000000000000000b001"
            .parse()
            .unwrap();
        let safe: Address = "0x5aFE00000000000000000000000000000000A001"
            .parse()
            .unwrap();
        let filter = refund_filter(spoke, token, module, safe, 100, 200);
        assert!(
            filter.topics[2].contains(&module.into_word()),
            "module must be watched"
        );
        assert!(
            filter.topics[2].contains(&safe.into_word()),
            "Safe must also be watched — verify-live which one Across refunds"
        );
        assert_eq!(
            filter.topics[2].len(),
            2,
            "exactly module + Safe, nothing else"
        );
    }

    /// An Across send whose receipt reads null is never closed on a clock
    /// here; `bridges::absence` decides it on finalized-head evidence.
    #[tokio::test]
    async fn an_unmined_across_send_is_left_to_the_absence_rule() {
        let mut p = pending_fixture(BridgeState::Sent);
        p.deposit_id = None;
        // A live endpoint that genuinely answers `null` for the receipt, as a
        // send that never mined does (a dead endpoint would only test `Err`).
        let app = axum::Router::new().route(
            "/",
            axum::routing::post(
                |axum::Json(req): axum::Json<serde_json::Value>| async move {
                    let result = match req["method"].as_str().unwrap_or_default() {
                        "eth_chainId" => serde_json::json!("0x2105"),
                        "eth_blockNumber" => serde_json::json!("0x100"),
                        _ => serde_json::Value::Null,
                    };
                    axum::Json(serde_json::json!({"jsonrpc":"2.0","id":req["id"],"result":result}))
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let toml = format!(
            r#"
[mcp]
[rpc_urls]
base = "{url}"
mainnet = "http://127.0.0.1:1"
[safes.demo]
chain = "base"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000b001"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
"#,
            root = env!("CARGO_MANIFEST_DIR")
        );
        let settings: Settings = ::config::Config::builder()
            .add_source(::config::File::from_str(&toml, ::config::FileFormat::Toml))
            .build()
            .unwrap()
            .try_deserialize()
            .unwrap();
        let providers = Providers::from_settings(&settings).await.unwrap();
        let op = OperationRow {
            id: "x".into(),
            machine: "demo".into(),
            kind: "bridge".into(),
            status: "pending".into(),
            reason_code: None,
            reason: None,
            remediation: None,
            tx_hash: Some(format!("{}", alloy::primitives::B256::repeat_byte(5))),
            detail_json: serde_json::to_string(&p).unwrap(),
            created_unix: 1,
            updated_unix: 1,
        };
        assert!(
            resolve(&op, &providers, &settings, p.sent_unix + 10 * 3600)
                .await
                .is_none()
        );
    }

    // ── suppress no-change detail rewrites ──────────────────────────────

    /// A timed-out op whose refund check learns nothing new (source RPC unreachable) must not
    /// rewrite its row: `poll_pending` skips persisting, so `updated_unix` stays as the TimedOut
    /// transition set it.
    #[tokio::test]
    async fn refund_arm_is_silent_when_nothing_changed() {
        let toml = format!(
            r#"
[mcp]
[rpc_urls]
base = "http://127.0.0.1:1"
[safes.demo]
chain = "base"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000b001"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
guardian_address = "0x28C6c06298d514Db089934071355E5743bf21d60"
[bridges.across_v4.spoke_pools]
arbitrum = "0x2222222222222222222222222222222222222222"
base = "0x3333333333333333333333333333333333333333"
"#,
            root = env!("CARGO_MANIFEST_DIR"),
        );
        let settings: Settings = ::config::Config::builder()
            .add_source(::config::File::from_str(&toml, ::config::FileFormat::Toml))
            .build()
            .unwrap()
            .try_deserialize()
            .unwrap();
        let providers = Providers::from_settings(&settings).await.unwrap();
        assert!(
            providers.get("arbitrum").is_err(),
            "test setup: dest_chain must have no configured RPC"
        );

        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(
            IndexerStore::open(&dir.path().join("t.db")).unwrap(),
        ));

        // Entitled to the timeout by an earlier completed scan; this test is about row churn.
        let pending = scanned_fixture(BridgeState::Sent); // fill_deadline_unix well in the past
        let op = OperationRow {
            id: "op1".into(),
            machine: "demo".into(),
            kind: "bridge".into(),
            status: status::PENDING.into(),
            reason_code: None,
            reason: None,
            remediation: None,
            tx_hash: Some("0xabc".into()),
            detail_json: serde_json::to_string(&pending).unwrap(),
            created_unix: 1_800_000_000,
            updated_unix: 1_800_000_000,
        };
        store.lock().unwrap().record_operation(&op).unwrap();

        let now = pending.fill_deadline_unix.unwrap() + TIMEOUT_GRACE_S + 100;
        poll_pending(&store, &providers, &settings, None, now).await; // Sent -> TimedOut: a real transition

        let row1 = store
            .lock()
            .unwrap()
            .get_operation("op1")
            .unwrap()
            .expect("op present");
        assert_eq!(
            row1.updated_unix, now,
            "the timeout transition itself must persist"
        );
        let detail1: PendingBridge = serde_json::from_str(&row1.detail_json).unwrap();
        assert_eq!(detail1.state, BridgeState::TimedOut);

        // Second pass: already TimedOut; dest RPC unconfigured and source RPC
        // unreachable — the refund check learns nothing new this tick.
        poll_pending(&store, &providers, &settings, None, now + 500).await;
        let row2 = store
            .lock()
            .unwrap()
            .get_operation("op1")
            .unwrap()
            .expect("op present");
        assert_eq!(
            row2.updated_unix, now,
            "a no-change pass must not bump updated_unix: {row2:?}"
        );
    }
}

/// A bridge filled on-chain but recorded as timed out without a destination scan: the clock
/// must not write a verdict on the scanner's behalf.
#[cfg(test)]
mod settlement_honesty_tests {
    use super::*;
    use crate::bridges::BridgeKind;

    /// The stuck row, field for field: no scan cursor, scan timestamp or received tx.
    fn stuck_production_row() -> PendingBridge {
        PendingBridge {
            bridge: BridgeKind::AcrossV4.label().to_string(),
            bridge_id: 1,
            source_chain: "mainnet".to_string(),
            dest_chain: "base".to_string(),
            dest_chain_id: 8453,
            input_token: "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2".to_string(),
            output_token: "0x4200000000000000000000000000000000000006".to_string(),
            input_amount: "10000000000000000".to_string(),
            min_output_amount: "9900000000000000".to_string(),
            output_amount: "9950000000000000".to_string(),
            recipient: "0x1111111111111111111111111111111111111111".to_string(),
            deposit_id: Some("4247991".to_string()),
            source_tx: Some("0xdeadbeef".to_string()),
            sent_block: Some(25_674_800),
            sent_unix: 1_785_764_000,
            fill_deadline_unix: Some(1_785_765_000),
            // The state the clock produced.
            state: BridgeState::TimedOut,
            received_tx: None,
            received_amount: None,
            shortfall: None,
            timeout_notified: true,
            // The fill scan never once completed.
            dest_scan_from: None,
            dest_scan_window: None,
            dest_scanned_unix: None,
            tracking: None,
            refund_scan_from: None,
            claim_tx: None,
            claim_submitted_unix: None,
            attestation_status: None,
            escalation_notified: false,
            forward_state: None,
            cctp_route: None,
            settled_by: None,
        }
    }

    /// A config with no `[bridges]` table at all: the shipped constants answer.
    fn config_without_a_bridges_table() -> Settings {
        let toml = format!(
            r#"
[mcp]
[rpc_urls]
base = "http://127.0.0.1:1"
mainnet = "http://127.0.0.1:1"
[safes.demo]
chain = "mainnet"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000b001"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
guardian_address = "0x28C6c06298d514Db089934071355E5743bf21d60"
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

    /// The production row shape: not entitled to a timeout, its destination SpokePool resolves,
    /// and it heals to credited.
    #[test]
    fn the_stuck_production_row_shape_is_closed_on_every_side() {
        let settings = config_without_a_bridges_table();
        let row = stuck_production_row();

        // 1. On a config with no `[bridges]` table the destination SpokePool resolves, so a scan
        //    can run.
        assert!(
            settings.bridges.across_v4.is_none(),
            "fixture must reproduce the defect's config: no bridges table"
        );
        assert_eq!(
            crate::bridges::across_spoke_pool(&settings, &row.dest_chain),
            Ok("0x09aea4b2242abC8bb4BB78D537A67a245A7bEC64"
                .parse()
                .unwrap()),
            "the scan the row never got"
        );

        // 2. This shape is not entitled to a timeout however long the clock runs.
        let mut before_the_clock_ran = row.clone();
        before_the_clock_ran.state = BridgeState::Sent;
        before_the_clock_ran.timeout_notified = false;
        assert!(
            !entitled_to_time_out(&before_the_clock_ran),
            "no cursor and no scan timestamp: nobody looked"
        );
        assert!(
            apply_timeout(
                &before_the_clock_ran,
                row.fill_deadline_unix.unwrap() + 86_400
            )
            .is_none(),
            "a day past the deadline changes nothing — a clock is not a chain"
        );

        // 3. It heals: the scan finds the fill, and a `timed_out` row goes to credited with the
        //    settlement facts populated.
        let fill = FillInfo {
            tx_hash: Some(
                "0xa0fd4ad0dee8b3e690c29917248c6786c81b1c9b7df0ce42819768f366d31075".into(),
            ),
            output_amount: U256::from(9_949_000_000_000_000u128),
        };
        let (healed, new_status, reason) = apply_fill(&row, &fill, 1_785_800_000);
        assert_eq!(healed.state, BridgeState::Credited);
        assert_eq!(healed.received_tx, fill.tx_hash);
        assert_eq!(healed.received_amount.as_deref(), Some("9949000000000000"));
        assert_eq!(
            healed.shortfall.as_deref(),
            Some("1000000000000"),
            "expected 9950000000000000 minus delivered 9949000000000000"
        );
        assert_eq!(new_status, status::EXECUTED);
        assert!(reason.contains("filled on base"), "{reason}");

        // The ledger says so exactly once, on the timed_out → credited edge.
        let events = transition_events(
            "demo",
            "pc_b54beef1",
            row.state,
            &healed,
            new_status,
            1_785_800_000,
        );
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, "BridgeSettled");
        let payload: serde_json::Value = serde_json::from_str(&events[0].payload_json).unwrap();
        assert_eq!(payload["received_tx"], fill.tx_hash.unwrap());

        // Credited is terminal, so the op leaves the in-flight set — which is
        // what drops it from the global roll-up's double-count risk.
        assert!(healed.state.is_terminal());
        assert!(
            crate::bridges::in_flight_raw_by_token(&[healed])
                .0
                .is_empty()
        );
    }

    /// The settling scan leaves a witness too: the Found arm persists `dest_scan_from` and
    /// `dest_scanned_unix`, so a healed row does not read as never scanned.
    #[test]
    fn a_settling_scan_persists_the_same_witness_a_non_settling_one_does() {
        let scanned_to = 49_488_100u64;
        let now = 1_785_800_000i64;

        // What the resolver does on the Found arm, in the same order.
        let row = stuck_production_row();
        let fill = FillInfo {
            tx_hash: Some("0xa0fd4a".into()),
            output_amount: U256::from(9_949_000_000_000_000u128),
        };
        let (mut healed, _status, _reason) = apply_fill(&row, &fill, now);
        healed.tracking = None;
        healed.dest_scan_from = Some(scanned_to + 1);
        healed.dest_scanned_unix = Some(now);

        assert_eq!(healed.state, BridgeState::Credited);
        assert_eq!(
            healed.dest_scan_from,
            Some(scanned_to + 1),
            "the settling pass scanned; the row must say so"
        );
        assert_eq!(healed.dest_scanned_unix, Some(now));

        // The source guard: the Found arm must carry the block it reached.
        const SRC: &str = include_str!("resolve.rs");
        assert!(
            SRC.contains("Found { fill: FillInfo, scanned_to: u64 }"),
            "the fill outcome must carry the block the scan reached"
        );
        assert!(
            SRC.contains("FillCheck::Found { fill, scanned_to }"),
            "and the resolver must destructure it rather than dropping it"
        );
        // `to`, never `head` — claiming the head asserts coverage of blocks the
        // pass never requested.
        assert!(
            SRC.contains("return FillCheck::Found { fill, scanned_to: to };"),
            "the witness is the block actually scanned, not the chain head"
        );
    }

    /// A lane with no tracker discloses, on the row, every pass, and never times out on the
    /// clock. Arbitrum has no measured SpokePool, so it is a real unknown chain.
    #[tokio::test]
    async fn an_untrackable_lane_discloses_instead_of_timing_out() {
        let toml = format!(
            r#"
[mcp]
[rpc_urls]
base = "http://127.0.0.1:1"
[safes.demo]
chain = "base"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000b001"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
guardian_address = "0x28C6c06298d514Db089934071355E5743bf21d60"
"#,
            root = env!("CARGO_MANIFEST_DIR"),
        );
        let settings: Settings = ::config::Config::builder()
            .add_source(::config::File::from_str(&toml, ::config::FileFormat::Toml))
            .build()
            .unwrap()
            .try_deserialize()
            .unwrap();
        let providers = Providers::from_settings(&settings).await.unwrap();

        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(
            IndexerStore::open(&dir.path().join("t.db")).unwrap(),
        ));

        // base → arbitrum, deadline long past.
        let mut pending = stuck_production_row();
        pending.source_chain = "base".into();
        pending.dest_chain = "arbitrum".into();
        pending.dest_chain_id = 42161;
        pending.state = BridgeState::Sent;
        pending.timeout_notified = false;

        let op = OperationRow {
            id: "op1".into(),
            machine: "demo".into(),
            kind: "bridge".into(),
            status: status::PENDING.into(),
            reason_code: None,
            reason: None,
            remediation: None,
            tx_hash: Some("0xabc".into()),
            detail_json: serde_json::to_string(&pending).unwrap(),
            created_unix: 1_785_760_000,
            updated_unix: 1_785_760_000,
        };
        store.lock().unwrap().record_operation(&op).unwrap();

        let now = pending.fill_deadline_unix.unwrap() + TIMEOUT_GRACE_S + 100_000;
        poll_pending(&store, &providers, &settings, None, now).await;

        let row = store
            .lock()
            .unwrap()
            .get_operation("op1")
            .unwrap()
            .expect("op still present");

        // It did NOT time out.
        let detail: PendingBridge = serde_json::from_str(&row.detail_json).unwrap();
        assert_eq!(
            detail.state,
            BridgeState::Sent,
            "a lane nobody can watch must not be given a verdict about the chain"
        );

        // It said so, with a cause, a reason and a remedy.
        let gap = detail.tracking.as_ref().expect("the gap is ON the row");
        assert_eq!(gap.cause, TrackingCause::NoSpokePool);
        assert_eq!(gap.scan, TrackedScan::DestinationFill);
        assert_eq!(gap.chain.as_deref(), Some("arbitrum"));
        assert_eq!(
            row.reason_code.as_deref(),
            Some(reason_code::TRACKING_UNAVAILABLE)
        );
        let reason = row.reason.clone().expect("a stated reason");
        assert!(
            reason.contains("has NOT run") && reason.contains("not evidence"),
            "the row must distinguish 'not arrived' from 'not observed': {reason}"
        );
        let remediation = row.remediation.clone().expect("a remedy");
        assert!(
            remediation.contains("[bridges.across_v4.spoke_pools]"),
            "a disclosure with no remedy just relocates the problem: {remediation}"
        );

        // And it is LOUD: a pending row is normally `inform`, but "nobody is
        // watching your money" is not something to file beside a cap doing its
        // job.
        assert_eq!(
            crate::reliability::disposition_for(
                &row.status,
                row.reason_code.as_deref(),
                row.remediation.as_deref()
            ),
            "notify"
        );

        // The portfolio's in-flight view carries the same gap.
        let (entries, _warnings, _) = crate::portfolio::in_flight_entries(&store, "demo");
        let entry = entries.iter().find(|e| e.op_id == "op1").expect("listed");
        assert_eq!(entry.state, "sent");
        assert_eq!(
            entry.tracking_gap.as_ref().map(|g| g.cause),
            Some(TrackingCause::NoSpokePool),
            "the in-flight view must show the blind spot beside the NAV credit it is extending"
        );

        // Disclosed every pass, but not REWRITTEN every pass: the same gap
        // keeps its original `since_unix` and the row is left alone.
        let updated_after_first = row.updated_unix;
        poll_pending(&store, &providers, &settings, None, now + 60).await;
        let row2 = store.lock().unwrap().get_operation("op1").unwrap().unwrap();
        assert_eq!(
            row2.updated_unix, updated_after_first,
            "an unchanged gap must not churn the row on every poll tick"
        );
        let detail2: PendingBridge = serde_json::from_str(&row2.detail_json).unwrap();
        assert_eq!(
            detail2.tracking.as_ref().map(|g| g.since_unix),
            detail.tracking.as_ref().map(|g| g.since_unix),
            "`since_unix` is when the blind spot OPENED, not when it was last seen"
        );
    }

    /// Base answers from `stub`; its fill scan starts at block 1,000.
    async fn scan_pass(
        stub: &crate::onboard::rpc_stub_tests_support::Stub,
        pending: &PendingBridge,
        now: i64,
    ) -> Option<(PendingBridge, &'static str)> {
        let url = crate::onboard::rpc_stub_tests_support::serve(stub.clone()).await;
        let mut settings = config_without_a_bridges_table();
        settings.rpc_urls.clear();
        settings
            .rpc_urls
            .insert("base".into(), serde_json::from_value(url.into()).unwrap());
        let providers = Providers::from_settings(&settings).await.unwrap();
        let op = OperationRow {
            id: "op1".into(),
            machine: "demo".into(),
            kind: "bridge".into(),
            status: status::PENDING.into(),
            reason_code: None,
            reason: None,
            remediation: None,
            tx_hash: Some("0xabc".into()),
            detail_json: serde_json::to_string(pending).unwrap(),
            created_unix: 1_785_760_000,
            updated_unix: 1_785_760_000,
        };
        let (status, _, detail) = resolve(&op, &providers, &settings, now).await?;
        Some((serde_json::from_str(&detail.unwrap()).unwrap(), status))
    }

    fn sent_row_scanning_from(block: u64) -> PendingBridge {
        let mut p = stuck_production_row();
        p.state = BridgeState::Sent;
        p.timeout_notified = false;
        p.dest_scan_from = Some(block);
        p
    }

    /// A connection that only takes small ranges is still read to the head.
    #[tokio::test]
    async fn a_refused_range_is_asked_in_smaller_ones_until_the_head() {
        let stub = crate::onboard::rpc_stub_tests_support::state(6_000, 1);
        stub.lock().unwrap().logs_max_range = Some(500);
        let pending = sent_row_scanning_from(1_000);
        let before_deadline = pending.fill_deadline_unix.unwrap() - 10;
        let (after, _) = scan_pass(&stub, &pending, before_deadline).await.unwrap();
        assert_eq!(after.dest_scan_from, Some(6_001), "scanned to the head");
        assert_eq!(after.dest_scanned_unix, Some(before_deadline));
        assert!(after.dest_scan_window.is_some_and(|w| w <= 500));
        assert!(after.tracking.is_none());
        // The range that worked is remembered: nothing refused, one block to read again.
        let asked = stub.lock().unwrap().logs_requests;
        scan_pass(&stub, &after, before_deadline).await.unwrap();
        assert_eq!(stub.lock().unwrap().logs_requests, asked + 1);
    }

    /// A read that fails halfway keeps what was read, and is no ground for a timeout.
    #[tokio::test]
    async fn a_scan_cut_short_keeps_its_progress_and_never_times_out() {
        let stub = crate::onboard::rpc_stub_tests_support::state(6_000, 1);
        {
            let mut st = stub.lock().unwrap();
            st.logs_max_range = Some(500);
            st.logs_fail_past = Some(3_000);
        }
        let pending = sent_row_scanning_from(1_000);
        let long_after = pending.fill_deadline_unix.unwrap() + TIMEOUT_GRACE_S + 100_000;
        let (after, status) = scan_pass(&stub, &pending, long_after).await.unwrap();
        let reached = after.dest_scan_from.unwrap();
        assert!((2_400..=3_001).contains(&reached), "{reached}");
        assert_eq!(after.dest_scanned_unix, None, "the head was never reached");
        assert_eq!(after.state, BridgeState::Sent);
        assert_eq!(status, status::PENDING);
        assert_eq!(
            after.tracking.as_ref().map(|g| g.cause),
            Some(TrackingCause::RpcError)
        );
        // It answers again: the next pass goes on from there and may now time out.
        stub.lock().unwrap().logs_fail_past = None;
        let (done, _) = scan_pass(&stub, &after, long_after).await.unwrap();
        assert_eq!(done.dest_scan_from, Some(6_001));
        assert_eq!(done.state, BridgeState::TimedOut);
    }

    /// More blocks than one pass reads: progress is saved, still without a timeout.
    #[tokio::test]
    async fn a_pass_that_runs_out_of_requests_goes_on_next_time() {
        let stub = crate::onboard::rpc_stub_tests_support::state(6_000, 1);
        let mut pending = sent_row_scanning_from(1_000);
        pending.dest_scan_window = Some(50);
        let long_after = pending.fill_deadline_unix.unwrap() + TIMEOUT_GRACE_S + 100_000;
        let (first, _) = scan_pass(&stub, &pending, long_after).await.unwrap();
        assert_eq!(first.dest_scan_from, Some(1_000 + 64 * 50));
        assert_eq!(first.dest_scanned_unix, None);
        assert_eq!(first.state, BridgeState::Sent);
        assert!(first.tracking.is_none(), "reading, not blind");
        let (second, _) = scan_pass(&stub, &first, long_after).await.unwrap();
        assert_eq!(second.dest_scan_from, Some(6_001));
        assert_eq!(second.state, BridgeState::TimedOut);
    }

    /// A transient gap is recorded but does not raise the row: the timeout gate keys on
    /// evidence, the row-level code on whether anyone needs to act.
    #[test]
    fn a_transient_gap_is_recorded_without_shouting() {
        assert!(!TrackingCause::RpcError.is_structural());
        assert!(!TrackingCause::AwaitingDepositId.is_structural());
        assert!(TrackingCause::NoSpokePool.is_structural());
        assert!(TrackingCause::NoRpc.is_structural());
        assert!(TrackingCause::UnknownChain.is_structural());
        assert!(TrackingCause::MissingPrecondition.is_structural());

        // Whatever the cause, a row with no completed scan cannot time out —
        // the gate does not consult `is_structural`, and must not.
        let mut p = stuck_production_row();
        p.state = BridgeState::Sent;
        p.timeout_notified = false;
        p.tracking = Some(TrackingGap {
            scan: TrackedScan::DestinationFill,
            cause: TrackingCause::RpcError,
            chain: Some("base".into()),
            since_unix: 1_785_765_000,
        });
        assert!(apply_timeout(&p, 1_785_765_000 + 999_999).is_none());
    }

    /// Config overrides the shipped table.
    #[test]
    fn config_wins_over_the_shipped_constant() {
        let toml = format!(
            r#"
[mcp]
[rpc_urls]
base = "http://127.0.0.1:1"
[safes.demo]
chain = "base"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000b001"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
guardian_address = "0x28C6c06298d514Db089934071355E5743bf21d60"
[bridges.across_v4.spoke_pools]
base = "0x2222222222222222222222222222222222222222"
arbitrum = "0x3333333333333333333333333333333333333333"
"#,
            root = env!("CARGO_MANIFEST_DIR"),
        );
        let settings: Settings = ::config::Config::builder()
            .add_source(::config::File::from_str(&toml, ::config::FileFormat::Toml))
            .build()
            .unwrap()
            .try_deserialize()
            .unwrap();

        // An override replaces the shipped Base address…
        assert_eq!(
            crate::bridges::across_spoke_pool(&settings, "base"),
            Ok("0x2222222222222222222222222222222222222222"
                .parse()
                .unwrap())
        );
        // …and reaches a chain the build ships nothing for, which is the whole
        // point of keeping it.
        assert_eq!(
            crate::bridges::across_spoke_pool(&settings, "arbitrum"),
            Ok("0x3333333333333333333333333333333333333333"
                .parse()
                .unwrap())
        );
        // A chain in neither is an honest, typed absence.
        assert_eq!(
            crate::bridges::across_spoke_pool(&settings, "optimism"),
            Err(TrackingCause::NoSpokePool)
        );
        assert_eq!(
            crate::bridges::across_spoke_pool(&settings, "not-a-chain"),
            Err(TrackingCause::UnknownChain)
        );
    }
}
