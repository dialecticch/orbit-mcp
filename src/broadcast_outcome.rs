//! Classifies what happened to a broadcast transaction by asking the chain, not the clock.
//!
//! The absence of a receipt inside a timeout is not the absence of the transaction. A receipt query
//! cannot separate "not mined yet" from "not there", so a second read (`eth_getTransactionByHash`)
//! distinguishes a transaction the node holds but has not mined.
//!
//! | outcome | meaning | may we assert it is not on chain? |
//! |---|---|---|
//! | [`BroadcastOutcome::Mined`] | a receipt exists | n/a |
//! | [`BroadcastOutcome::InMempool`] | the node has the tx, unmined | no |
//! | [`BroadcastOutcome::NotOnChain`] | both reads succeeded and both were empty | yes, the only one |
//! | [`BroadcastOutcome::Undetermined`] | a read failed | no |

use std::{future::Future, time::Duration};

/// The state of a broadcast hash, as established by asking the chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BroadcastOutcome {
    /// A receipt was observed. `success` is the receipt's status bit.
    Mined { success: bool },
    /// The node has this transaction and has not mined it. Waiting is correct; re-sending would
    /// double-spend.
    InMempool,
    /// Both the receipt read and the transaction read succeeded and were empty. The only outcome
    /// entitled to the word `dropped`.
    NotOnChain,
    /// A read failed, so nothing is established. Carries the transport error.
    Undetermined { why: String },
}

/// The answer to "does the chain have a receipt for this hash?", distinguishing a failed read
/// from an empty one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiptProbe {
    /// A receipt was read; the bool is its status bit, the number its block.
    Mined(bool, Option<u64>),
    /// The read SUCCEEDED and the chain has no receipt.
    Absent,
    /// The read FAILED. Nothing is established, including by letting it age.
    Unreadable,
}

/// The `executions.status` vocabulary, shared by the ledger and the tool payload.
pub mod exec_status {
    pub const SUCCESS: &str = "success";
    pub const REVERTED: &str = "reverted";
    /// The chain was asked and does not have this transaction. Terminal.
    pub const DROPPED: &str = "dropped";
    /// The transaction is on the network and has not mined yet.
    pub const PENDING: &str = "pending";
    /// We could not determine what happened. Asserts nothing; distinct from `dropped` (a finding)
    /// and `pending` (the transaction is known to exist).
    pub const UNKNOWN_BROADCAST: &str = "unknown_broadcast";
    /// Mined on HyperEVM; the HyperCore transfer it placed is not confirmed yet.
    pub const SENT_WAITING_FOR_HYPERLIQUID: &str = "sent_waiting_for_hyperliquid";
}

/// Is this execution status one the chain has not settled?
pub fn is_unresolved_exec_status(status: &str) -> bool {
    matches!(
        status,
        exec_status::DROPPED | exec_status::PENDING | exec_status::UNKNOWN_BROADCAST
    )
}

/// The SQL fragment matching [`is_unresolved_exec_status`]; guard-tested against it.
pub const UNRESOLVED_EXEC_STATUSES_SQL: &str = "('dropped','pending','unknown_broadcast')";

impl BroadcastOutcome {
    /// The `executions.status` this outcome earns.
    pub fn execution_status(&self) -> &'static str {
        match self {
            BroadcastOutcome::Mined { success: true } => exec_status::SUCCESS,
            BroadcastOutcome::Mined { success: false } => exec_status::REVERTED,
            BroadcastOutcome::InMempool => exec_status::PENDING,
            BroadcastOutcome::NotOnChain => exec_status::DROPPED,
            BroadcastOutcome::Undetermined { .. } => exec_status::UNKNOWN_BROADCAST,
        }
    }

    /// Has the chain settled this transaction's fate?
    pub fn is_resolved(&self) -> bool {
        matches!(
            self,
            BroadcastOutcome::Mined { .. } | BroadcastOutcome::NotOnChain
        )
    }
}

/// The `operations` row status for an execution status; the single mapping shared by the tool
/// payload and the ledger row.
///
/// The unknown case deliberately does not use `SEND_UNCONFIRMED`, which means no hash was learned.
pub fn operation_status(execution_status: &str) -> &'static str {
    use crate::reliability::status as st;
    match execution_status {
        exec_status::SUCCESS => st::EXECUTED,
        // The EVM transaction mined; the HyperCore half is tracked by the result's `core_transfer`
        // block.
        exec_status::SENT_WAITING_FOR_HYPERLIQUID => st::EXECUTED,
        exec_status::REVERTED => st::REVERTED,
        exec_status::PENDING => st::PENDING,
        exec_status::UNKNOWN_BROADCAST => st::RECEIPT_UNCONFIRMED,
        // The reconcile pass still owns the budget release, so the row stays resolvable.
        exec_status::DROPPED => st::PENDING,
        // An unrecognised status must never read as success.
        _ => st::MANUAL_CHECK_REQUIRED,
    }
}

/// What the chain does not have. A fresh key is the only way to act, because a same-key resend is
/// refused while the operations row carries a hash.
pub const DROPPED_REMEDIATION: &str = "the chain was queried for this hash and does not have it: no receipt, and the transaction is \
     not in the node's mempool. The budget charge stays conservatively held and is reconciled \
     automatically. To act, simulate again and execute with a NEW idempotency key — the server \
     never auto-replaces a transaction, and it will not re-send under the original key.";

/// Must never advise a new key.
pub const UNKNOWN_BROADCAST_REMEDIATION: &str = "the outcome of this broadcast is UNKNOWN, not failed — the chain could not be queried, so \
     nothing has been established either way. VERIFY THE TRANSACTION HASH ON CHAIN before acting: \
     it may well have mined. Do NOT re-run this action under a new idempotency key — if it did \
     mine, that broadcasts a SECOND transaction beside it and it is safe to retry only once the \
     chain has been read. Re-running under the SAME key is safe: it replays this stored result and \
     never re-sends. Reconcile resolves the row automatically.";

/// In the mempool: seen, unmined, nothing to do.
pub const PENDING_MEMPOOL_REMEDIATION: &str = "the transaction is on the network and has not mined yet — the node still holds it. Wait; it \
     resolves on its own and the ledger row is updated by the reconcile pass. Do NOT re-send it \
     under a new idempotency key: it exists, and a second broadcast would execute the action \
     twice.";

/// The remediation an execution status carries, or `None` when the outcome is settled.
pub fn remediation(execution_status: &str) -> Option<&'static str> {
    match execution_status {
        exec_status::DROPPED => Some(DROPPED_REMEDIATION),
        exec_status::UNKNOWN_BROADCAST => Some(UNKNOWN_BROADCAST_REMEDIATION),
        exec_status::PENDING => Some(PENDING_MEMPOOL_REMEDIATION),
        _ => None,
    }
}

/// The `notes` an execution result carries for an unsettled broadcast: the payload an agent reads.
pub fn broadcast_notes(status: &str, outcome: &BroadcastOutcome) -> Option<serde_json::Value> {
    let advice = remediation(status)?;
    let mut n = serde_json::Map::new();
    n.insert(status.to_string(), serde_json::Value::String(advice.into()));
    // The chain's answer goes in the payload, including the RPC error that made it unobtainable.
    n.insert(
        "outcome".into(),
        serde_json::Value::String(match outcome {
            BroadcastOutcome::Undetermined { why } => {
                format!("the chain could not be read: {why}")
            }
            BroadcastOutcome::InMempool => "the node holds this transaction, unmined".into(),
            BroadcastOutcome::NotOnChain => {
                "the chain was queried and has neither a receipt nor the transaction".into()
            }
            BroadcastOutcome::Mined { success } => format!("mined, success={success}"),
        }),
    );
    Some(serde_json::Value::Object(n))
}

/// How many times to re-ask the chain before classifying, and the wait between attempts. A single
/// unlucky read must not produce `NotOnChain`.
pub const RECONCILE_ATTEMPTS: u32 = 5;
pub const RECONCILE_DELAY: Duration = Duration::from_secs(3);

/// Asks the chain what happened to a hash and classifies the answer.
///
/// `receipt` returns `Ok(Some(success))` for an observed receipt, `Ok(None)` for a successful read
/// that found nothing, `Err` when the read failed. `mempool` returns `Ok(true)` when the node knows
/// the transaction. If any probe failed and nothing was found, the result is `Undetermined`.
pub async fn reconcile_broadcast<FR, RR, FM, RM>(
    attempts: u32,
    delay: Duration,
    mut receipt: FR,
    mut mempool: FM,
) -> BroadcastOutcome
where
    FR: FnMut() -> RR,
    RR: Future<Output = std::result::Result<Option<bool>, String>>,
    FM: FnMut() -> RM,
    RM: Future<Output = std::result::Result<bool, String>>,
{
    let mut last_error: Option<String> = None;
    for attempt in 0..attempts.max(1) {
        if attempt > 0 && !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        match receipt().await {
            Ok(Some(success)) => return BroadcastOutcome::Mined { success },
            Ok(None) => {}
            Err(e) => {
                last_error = Some(e);
                continue;
            }
        }
        match mempool().await {
            // Known to the node and unmined: rules out `dropped`, but re-asked in case it mines.
            Ok(true) => {
                if attempt + 1 == attempts.max(1) {
                    return BroadcastOutcome::InMempool;
                }
            }
            Ok(false) => {}
            Err(e) => {
                last_error = Some(e);
            }
        }
    }
    match last_error {
        // Every read succeeded and was empty: the only path that may say not-on-chain.
        None => BroadcastOutcome::NotOnChain,
        Some(why) => BroadcastOutcome::Undetermined { why },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// A receipt that appears on the Nth poll.
    fn receipt_after(
        n: u32,
        calls: &Cell<u32>,
    ) -> impl Fn() -> std::future::Ready<Result<Option<bool>, String>> + '_ {
        move || {
            let c = calls.get() + 1;
            calls.set(c);
            std::future::ready(Ok(if c >= n { Some(true) } else { None }))
        }
    }

    fn never_in_mempool() -> std::future::Ready<Result<bool, String>> {
        std::future::ready(Ok(false))
    }

    /// A transaction that mines after the wait window closed is not reported `dropped`.
    #[tokio::test]
    async fn a_transaction_that_mines_after_the_wait_window_is_not_reported_dropped() {
        let calls = Cell::new(0);
        let outcome = reconcile_broadcast(
            5,
            Duration::ZERO,
            receipt_after(3, &calls),
            never_in_mempool,
        )
        .await;
        assert_eq!(outcome, BroadcastOutcome::Mined { success: true });
        assert_eq!(outcome.execution_status(), exec_status::SUCCESS);
        assert_ne!(outcome.execution_status(), exec_status::DROPPED);
    }

    /// An RPC that could not be asked at all yields `Undetermined`.
    #[tokio::test]
    async fn an_rpc_error_is_not_reported_as_dropped() {
        let outcome = reconcile_broadcast(
            3,
            Duration::ZERO,
            || std::future::ready(Err("connection reset by peer".to_string())),
            never_in_mempool,
        )
        .await;
        assert_eq!(
            outcome,
            BroadcastOutcome::Undetermined {
                why: "connection reset by peer".into()
            }
        );
        assert_eq!(outcome.execution_status(), exec_status::UNKNOWN_BROADCAST);
    }

    /// A true negative is still reported as `NotOnChain`.
    #[tokio::test]
    async fn a_broadcast_that_never_reached_the_mempool_is_still_reported_as_such() {
        let outcome = reconcile_broadcast(
            3,
            Duration::ZERO,
            || std::future::ready(Ok(None)),
            never_in_mempool,
        )
        .await;
        assert_eq!(outcome, BroadcastOutcome::NotOnChain);
        assert_eq!(outcome.execution_status(), exec_status::DROPPED);
    }

    /// A node that holds the tx but has not mined it is `InMempool`.
    #[tokio::test]
    async fn a_transaction_sitting_in_the_mempool_is_neither_mined_nor_dropped() {
        let outcome = reconcile_broadcast(
            3,
            Duration::ZERO,
            || std::future::ready(Ok(None)),
            || std::future::ready(Ok(true)),
        )
        .await;
        assert_eq!(outcome, BroadcastOutcome::InMempool);
        assert_eq!(outcome.execution_status(), exec_status::PENDING);
        assert!(!outcome.is_resolved());
    }

    /// A failed read does not become a negative when attempts run out.
    #[tokio::test]
    async fn a_failed_read_never_ages_into_not_on_chain() {
        let calls = Cell::new(0);
        let outcome = reconcile_broadcast(
            4,
            Duration::ZERO,
            || {
                let c = calls.get() + 1;
                calls.set(c);
                // Fails once, then reads clean and empty.
                std::future::ready(if c == 1 {
                    Err("502 bad gateway".to_string())
                } else {
                    Ok(None)
                })
            },
            never_in_mempool,
        )
        .await;
        assert!(
            matches!(outcome, BroadcastOutcome::Undetermined { .. }),
            "one failed read taints the whole answer: got {outcome:?}"
        );
    }

    /// The unknown state never advises a new idempotency key.
    #[test]
    fn an_unresolved_broadcast_is_not_called_dropped_and_does_not_advise_a_new_key() {
        let status = BroadcastOutcome::Undetermined {
            why: "timeout".into(),
        }
        .execution_status();
        assert_ne!(status, exec_status::DROPPED);
        let advice = remediation(status).expect("an unresolved broadcast must carry advice");
        assert!(
            !advice.to_ascii_lowercase().contains("new idempotency key")
                || advice.to_ascii_lowercase().contains("do not"),
            "must not instruct a new key: {advice}"
        );
        assert!(
            advice.to_ascii_lowercase().contains("verify"),
            "must send the reader to the chain: {advice}"
        );
        assert!(
            advice.to_ascii_lowercase().contains("same key")
                || advice.to_ascii_lowercase().contains("same idempotency key"),
            "must say the same key is the safe path: {advice}"
        );
    }

    /// The mempool state never advises a resend.
    #[test]
    fn a_mempool_transaction_is_never_advised_to_be_re_sent() {
        let advice = remediation(exec_status::PENDING).expect("pending carries advice");
        let low = advice.to_ascii_lowercase();
        assert!(low.contains("do not re-send"), "{advice}");
    }

    /// Every execution status has exactly one operations status.
    #[test]
    fn the_ledger_row_and_the_returned_status_agree() {
        use crate::reliability::status as st;
        for (exec, op) in [
            (exec_status::SUCCESS, st::EXECUTED),
            (exec_status::REVERTED, st::REVERTED),
            (exec_status::PENDING, st::PENDING),
            (exec_status::UNKNOWN_BROADCAST, st::RECEIPT_UNCONFIRMED),
            (exec_status::DROPPED, st::PENDING),
        ] {
            assert_eq!(operation_status(exec), op, "mapping for {exec}");
        }
    }

    /// An unrecognised status maps to manual check, never to executed.
    #[test]
    fn an_unrecognised_execution_status_never_reads_as_executed() {
        use crate::reliability::status as st;
        let filed = operation_status("some_status_added_next_year");
        assert_ne!(filed, st::EXECUTED);
        assert_eq!(filed, st::MANUAL_CHECK_REQUIRED);
    }

    /// Unresolved statuses stay in the reconcile work list.
    #[test]
    fn the_unresolved_exec_set_and_its_sql_agree() {
        for st in [
            exec_status::DROPPED,
            exec_status::PENDING,
            exec_status::UNKNOWN_BROADCAST,
        ] {
            assert!(is_unresolved_exec_status(st), "{st}");
            assert!(
                UNRESOLVED_EXEC_STATUSES_SQL.contains(&format!("'{st}'")),
                "{st} is unresolved but the reconcile query cannot see it"
            );
        }
        for st in [exec_status::SUCCESS, exec_status::REVERTED] {
            assert!(!is_unresolved_exec_status(st), "{st}");
            assert!(
                !UNRESOLVED_EXEC_STATUSES_SQL.contains(&format!("'{st}'")),
                "{st}"
            );
        }
    }

    /// Every status the classifier can produce is in the work list or terminal.
    #[test]
    fn every_outcome_is_either_settled_or_on_the_work_list() {
        for outcome in [
            BroadcastOutcome::Mined { success: true },
            BroadcastOutcome::Mined { success: false },
            BroadcastOutcome::InMempool,
            BroadcastOutcome::NotOnChain,
            BroadcastOutcome::Undetermined { why: "x".into() },
        ] {
            let st = outcome.execution_status();
            let settled = matches!(st, exec_status::SUCCESS | exec_status::REVERTED);
            assert!(
                settled || is_unresolved_exec_status(st),
                "{st} is neither settled nor reconcilable — it would sit forever"
            );
        }
    }

    /// An unresolved broadcast reaches a human: an unknown status falls to `notify`.
    #[test]
    fn an_unresolved_broadcast_notifies() {
        assert_eq!(
            crate::reliability::disposition(crate::reliability::status::RECEIPT_UNCONFIRMED),
            "notify"
        );
    }

    /// `receipt_unconfirmed` stays revisitable by the reconcile pass.
    #[test]
    fn an_unresolved_broadcast_stays_resolvable() {
        assert!(crate::reliability::is_resolvable(
            crate::reliability::status::RECEIPT_UNCONFIRMED
        ));
        assert!(!crate::reliability::is_closed(
            crate::reliability::status::RECEIPT_UNCONFIRMED
        ));
    }
}
