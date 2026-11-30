//! The product's pre-send hook: a module call is sent only if this process's
//! pipeline approved it.
//!
//! `writes::execute::execute` approves a call the moment it has consumed a
//! simulation receipt for it (`receipts.verify_and_consume`), after mainnet
//! authorization and the receipt check, and before the send lock. The
//! `makinax::ext::Executor` that signs every module call asks this hook
//! first, from inside the spawned sender that owns both send guards. A send
//! carrying no call key, or a key with no outstanding approval, is refused
//! before anything is signed.
//!
//! Approvals are COUNTED, not a set. Each consumed receipt admits exactly one
//! send. Two executions of the identical call (same chain, machine, operator
//! and calldata, so the same call key), each with its own receipt, can both
//! pass the receipt check before either reaches the send lock. A set would
//! hold one entry for both and refuse the second, a pipeline-approved call.
//! A counter admits both, and never a third.
//!
//! An approval that never reaches the executor (an early return between the
//! receipt check and the send: an in-flight refusal, a nonce read or gas
//! estimate failure, a pre-send row that could not be written) is withdrawn
//! when its [`Approval`] drops, so no admission outlives its execution.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use alloy::primitives::B256;
use makinax::ext::{HookVerdict, PreSendHook, PreparedTx};

/// The reason a send is refused. Never expected in practice: every module
/// send is built by `execute`, which approves before it sends.
pub const NOT_APPROVED: &str = "this call was not approved by the execution pipeline in this \
     process (no consumed simulation receipt for it), so it was not signed";

#[derive(Default)]
pub struct OrbitHook {
    approved: Arc<Mutex<HashMap<B256, usize>>>,
}

/// One outstanding admission for one send of `key`. The sender calls
/// [`Approval::presented`] as it hands the send to the executor (whose hook
/// then takes the admission); dropping it unpresented withdraws the
/// admission.
#[must_use = "dropping an Approval withdraws it"]
pub struct Approval {
    approved: Arc<Mutex<HashMap<B256, usize>>>,
    key: B256,
    presented: bool,
}

impl OrbitHook {
    /// Admit one send of `key`. Called right after the simulation receipt
    /// for `key` was consumed.
    pub fn approve(&self, key: B256) -> Approval {
        *self
            .approved
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .entry(key)
            .or_insert(0) += 1;
        Approval {
            approved: self.approved.clone(),
            key,
            presented: false,
        }
    }

    /// Outstanding admissions for `key` (tests and diagnostics).
    pub fn outstanding(&self, key: B256) -> usize {
        self.approved
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&key)
            .copied()
            .unwrap_or(0)
    }
}

/// Take one admission for `key`, atomically: check and decrement happen under
/// one lock, so N approvals admit at most N sends however the callers race.
fn take(approved: &Mutex<HashMap<B256, usize>>, key: B256) -> bool {
    // No critical section here can panic, so poisoning cannot happen; if it
    // somehow did, the counts are still whole integers and remain usable.
    let mut map = approved.lock().unwrap_or_else(|p| p.into_inner());
    match map.get_mut(&key) {
        Some(n) if *n > 0 => {
            *n -= 1;
            if *n == 0 {
                map.remove(&key);
            }
            true
        }
        _ => false,
    }
}

impl Approval {
    /// The send is being handed to the executor, whose hook takes the
    /// admission. Marked BEFORE the call, not after: if the sender died
    /// between the hook and the mark, a withdrawal on drop would take a
    /// different execution's admission for the same call and refuse it. The
    /// opposite failure (the sender dies before its hook runs) leaves one
    /// admission outstanding, which admits nothing that did not consume a
    /// receipt of its own.
    ///
    /// Known leak, accepted: a panic in the sender between this mark and
    /// the hook's take (for example while building the `PreparedTx`) leaves
    /// that one admission in the map for the life of the process. It is
    /// harmless: only `execute` builds a `PreparedTx` carrying this key, and
    /// it approves (after consuming a fresh receipt) before every send, so a
    /// leftover admission can only ever pair with a send that was approved
    /// anyway.
    pub fn presented(mut self) {
        self.presented = true;
    }
}

impl Drop for Approval {
    fn drop(&mut self) {
        if !self.presented {
            let _ = take(&self.approved, self.key);
        }
    }
}

#[async_trait::async_trait]
impl PreSendHook for OrbitHook {
    async fn before_send(&self, tx: &PreparedTx) -> HookVerdict {
        match tx.call_key {
            Some(key) if take(&self.approved, key) => HookVerdict::Allow,
            _ => HookVerdict::Refuse(NOT_APPROVED.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tx(call_key: Option<B256>) -> PreparedTx {
        PreparedTx {
            chain: "base".into(),
            request: Default::default(),
            call_key,
        }
    }

    #[tokio::test]
    async fn an_approval_admits_exactly_one_send() {
        let hook = OrbitHook::default();
        let k = B256::repeat_byte(1);
        hook.approve(k).presented();
        assert_eq!(hook.before_send(&tx(Some(k))).await, HookVerdict::Allow);
        assert!(matches!(
            hook.before_send(&tx(Some(k))).await,
            HookVerdict::Refuse(_)
        ));
        assert_eq!(hook.outstanding(k), 0);
    }

    #[tokio::test]
    async fn two_approvals_of_the_same_call_admit_two_sends_and_no_third() {
        let hook = OrbitHook::default();
        let k = B256::repeat_byte(2);
        let (a, b) = (hook.approve(k), hook.approve(k));
        a.presented();
        assert_eq!(hook.before_send(&tx(Some(k))).await, HookVerdict::Allow);
        b.presented();
        assert_eq!(hook.before_send(&tx(Some(k))).await, HookVerdict::Allow);
        assert!(matches!(
            hook.before_send(&tx(Some(k))).await,
            HookVerdict::Refuse(_)
        ));
    }

    #[tokio::test]
    async fn an_unpresented_approval_is_withdrawn_on_drop() {
        let hook = OrbitHook::default();
        let k = B256::repeat_byte(3);
        drop(hook.approve(k));
        assert_eq!(hook.outstanding(k), 0);
        assert!(matches!(
            hook.before_send(&tx(Some(k))).await,
            HookVerdict::Refuse(_)
        ));
        // A withdrawn approval never eats another execution's admission.
        let live = hook.approve(k);
        let early = hook.approve(k);
        drop(early);
        live.presented();
        assert_eq!(hook.before_send(&tx(Some(k))).await, HookVerdict::Allow);
        assert_eq!(hook.outstanding(k), 0);
    }

    #[tokio::test]
    async fn a_key_is_not_a_wildcard() {
        let hook = OrbitHook::default();
        let _a = hook.approve(B256::repeat_byte(4));
        assert!(matches!(
            hook.before_send(&tx(Some(B256::repeat_byte(5)))).await,
            HookVerdict::Refuse(_)
        ));
        assert!(matches!(
            hook.before_send(&tx(None)).await,
            HookVerdict::Refuse(_)
        ));
    }

    /// Concurrent racers on one key: exactly as many admissions as approvals.
    #[tokio::test(flavor = "multi_thread", worker_threads = 8)]
    async fn racing_senders_take_each_admission_once() {
        let hook = Arc::new(OrbitHook::default());
        let k = B256::repeat_byte(6);
        (0..16).for_each(|_| hook.approve(k).presented());
        let tasks: Vec<_> = (0..64)
            .map(|_| {
                let hook = hook.clone();
                tokio::spawn(async move { hook.before_send(&tx(Some(k))).await })
            })
            .collect();
        let mut allowed = 0;
        for t in tasks {
            if t.await.unwrap() == HookVerdict::Allow {
                allowed += 1;
            }
        }
        assert_eq!(allowed, 16);
        assert_eq!(hook.outstanding(k), 0);
    }
}
