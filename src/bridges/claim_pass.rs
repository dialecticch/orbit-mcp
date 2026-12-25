//! A transfer started from a short chat is claimed without anything being kept open.
//!
//! The continuous bridge listener ([`super::resolve::poll_pending`], which also submits a ready
//! CCTP claim) runs only inside the poller of a long-lived acting process. This is the one
//! bounded pass that one-shot `orbit-mcp <tool>` calls and `orbit-mcp owner-serve` run. It takes
//! the acting role only when nobody holds it, runs exactly the poller's own pass, and gives the
//! role back:
//! - a process that already acts never runs it (its poller does this);
//! - a process that finds another live acting Orbit never runs it (two claimers on one state
//!   directory is what `kit.lock` forbids);
//! - with nothing in flight it does not touch the lock at all.

use std::future::Future;
use std::path::Path;
use std::sync::Mutex;

use crate::indexer::{IndexerStore, store::OperationRow};
use crate::single_instance::{self, HolderKind, Role};

/// The longest one pass may hold a one-shot or the owner page's process. Not a safety
/// threshold: a claim's signed bytes are journaled before broadcast (`cctp_submit`), so a cut-short
/// pass resumes from the same journal. It matches `health_check`'s overall deadline.
pub const PASS_BUDGET_S: u64 = 20;

/// The reason a claim waits while the receiving network is paused. Shared so the resolver and
/// `health_check` report it as a reason, not as a failure or a "send it by hand" escalation.
pub const NETWORK_HELD_CLAIM: &str = "waiting for the network check to clear";

/// What one pass concluded. Recorded for `health_check` (see [`last`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PassOutcome {
    /// No transfer is in flight; the lock was not touched.
    NothingInFlight,
    /// This process already holds the acting role; its poller runs the pass.
    ThisProcessActs,
    /// Another live Orbit holds the acting role and claims; nothing ran here.
    OtherProcessActs { pid: u32 },
    /// The pass ran to completion while this process held the role.
    Ran,
    /// The pass ran but did not finish within [`PASS_BUDGET_S`]; the next one
    /// picks up where it stopped.
    TimedOut,
    /// The pass panicked; the role was given back and the next pass retries.
    Failed,
}

/// Whether a pending row is a transfer the bridge pass can move forward.
/// A hash-less probe row is the boot nonce probe's to decide, exactly as
/// `poll_pending` skips it.
fn in_flight(op: &OperationRow) -> bool {
    op.kind == "bridge"
        && match super::recovery::classify(op) {
            super::recovery::BridgeRow::Canonical(p) => !p.state.is_terminal(),
            super::recovery::BridgeRow::Probe(_) => op.tx_hash.is_some(),
            super::recovery::BridgeRow::Unreadable(_) => false,
        }
}

/// How many transfers in `ops` are still on their way.
pub fn in_flight_count(ops: &[OperationRow]) -> usize {
    ops.iter().filter(|op| in_flight(op)).count()
}

static LAST: Mutex<Option<(i64, PassOutcome)>> = Mutex::new(None);

/// The last pass this process ran, and when (unix seconds).
pub fn last() -> Option<(i64, PassOutcome)> {
    *LAST.lock().unwrap()
}

/// Run one bridge pass if, and only if, this process may act for
/// `state_dir` right now. `pass` is the poller's own bridge pass; it is
/// injected so the role decision can be tested without a chain.
pub async fn run_once<F, Fut>(
    state_dir: &Path,
    kind: HolderKind,
    store: &Mutex<IndexerStore>,
    already_acting: bool,
    pass: F,
) -> PassOutcome
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = ()>,
{
    let outcome = decide_and_run(state_dir, kind, store, already_acting, pass).await;
    *LAST.lock().unwrap() = Some((chrono::Utc::now().timestamp(), outcome));
    outcome
}

async fn decide_and_run<F, Fut>(
    state_dir: &Path,
    kind: HolderKind,
    store: &Mutex<IndexerStore>,
    already_acting: bool,
    pass: F,
) -> PassOutcome
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = ()>,
{
    if already_acting {
        return PassOutcome::ThisProcessActs;
    }
    let pending = store
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .pending_operations()
        .unwrap_or_default();
    if in_flight_count(&pending) == 0 {
        return PassOutcome::NothingInFlight;
    }
    let role = single_instance::acquire_as(state_dir, Some(kind));
    if let Role::Observing { holder_pid, .. } = &role {
        return PassOutcome::OtherProcessActs { pid: *holder_pid };
    }
    // Released on every way out, unwinding included: a pass that panicked inside `owner-serve`
    // must not leave a live process holding the role it no longer acts on.
    let _held = ActingPass(role);
    let run = std::panic::AssertUnwindSafe(pass());
    let finished = tokio::time::timeout(
        std::time::Duration::from_secs(PASS_BUDGET_S),
        futures::FutureExt::catch_unwind(run),
    )
    .await;
    match finished {
        Ok(Ok(())) => PassOutcome::Ran,
        Ok(Err(_panic)) => {
            tracing::error!("bridge pass panicked; the role is released and the next pass retries");
            PassOutcome::Failed
        }
        Err(_elapsed) => {
            tracing::warn!(
                budget_s = PASS_BUDGET_S,
                "bridge pass did not finish in its budget; the next pass resumes it"
            );
            PassOutcome::TimedOut
        }
    }
}

/// The acting role for one pass, given back when dropped.
struct ActingPass(Role);

impl Drop for ActingPass {
    fn drop(&mut self) {
        single_instance::release(&self.0);
    }
}

/// Why a ready claim is waiting, when something holds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    /// The receiving network is paused; the claim waits for its check.
    Network,
    /// The claim could not be sent or checked yet; it is tried again.
    Retrying,
    /// The agent's wallet has no gas on the receiving network; the claim is sent once it does.
    NeedsGas,
    /// The transfer's details could not be confirmed; it keeps checking.
    NeedsCheck,
}

/// Where one in-flight transfer is, in the owner's words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlainState {
    /// `on_its_way` | `ready_to_claim` | `claim_sent` | `claimed` | `late`
    pub code: &'static str,
    /// The words for the owner.
    pub words: &'static str,
    /// Why it is waiting, when it is.
    pub why: Option<&'static str>,
    /// What holds a ready claim, when something does.
    pub hold: Option<Hold>,
}

fn state(
    code: &'static str,
    words: &'static str,
    why: &'static str,
    hold: Option<Hold>,
) -> PlainState {
    PlainState {
        code,
        words,
        why: Some(why),
        hold,
    }
}

/// The claim's refusal when the agent's wallet can't pay for it.
pub const NO_GAS_CLAIM: &str = "no gas for the claim on the receiving network";

/// The claim reverted too often and Orbit signs no more; the alert carries the way out.
pub const NO_MORE_CLAIMS: &str = "Orbit signs no more claims for this transfer";
/// The same, while Orbit can't read whether it has arrived.
pub const NAMED_CLAIMER_UNREAD: &str = "Orbit could not read whether this transfer has arrived; it names the only address that may claim it";
/// The attestation in hand is past its last block.
pub const EXPIRED_ATTESTATION: &str =
    "Circle's confirmation for this transfer has expired, so it can't be claimed with it";
/// Only the address this transfer names may claim it: Orbit never tries.
pub const NAMED_CLAIMER: &str = "This transfer names the only address that may claim it on the other network, so Orbit does not claim it";

/// Seconds between two looks at a transfer Orbit can only watch. Others are looked at every few
/// seconds, and each look asks both networks.
pub(crate) const WATCH_ONLY_EVERY_S: i64 = 300;

/// When each watched-only transfer is due again, by state folder and operation. In memory: after a
/// restart it is looked at once more.
static WATCH_ONLY: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<(std::path::PathBuf, String), i64>>,
> = std::sync::LazyLock::new(Default::default);

pub(crate) fn watch_only(state_dir: &std::path::Path, op: &str, now: i64) {
    if let Ok(mut due) = WATCH_ONLY.lock() {
        due.insert((state_dir.into(), op.into()), now + WATCH_ONLY_EVERY_S);
    }
}

/// Not due yet. A clock that was set back never makes the pause longer.
pub(crate) fn watched_recently(state_dir: &std::path::Path, op: &str, now: i64) -> bool {
    WATCH_ONLY.lock().is_ok_and(|due| {
        due.get(&(state_dir.into(), op.into()))
            .is_some_and(|at| (1..=WATCH_ONLY_EVERY_S).contains(&(at - now)))
    })
}

/// What holds a claim, read from the row's last recorded reason.
fn hold_from(reason: Option<&str>) -> Option<Hold> {
    let r = reason?;
    if r.contains(NETWORK_HELD_CLAIM) {
        return Some(Hold::Network);
    }
    if r.contains(NO_GAS_CLAIM) {
        return Some(Hold::NeedsGas);
    }
    let any = |needles: &[&str]| needles.iter().any(|n| r.contains(n));
    if any(&[
        "claim submission failed",
        "could not read usedNonces",
        "timed out",
        "unavailable",
        "remains unverified",
        "could not be verified",
    ]) {
        return Some(Hold::Retrying);
    }
    if any(&[
        "No source burn",
        "ambiguous",
        "differs",
        "too short",
        "needs compatible signed deployment",
        "did not succeed",
    ]) {
        return Some(Hold::NeedsCheck);
    }
    None
}

/// The plain state of one pending transfer, from what the ledger recorded
/// (the detail and the row's last reason). Never a chain read: it says what
/// the last check saw.
pub fn plain_state(
    p: &crate::bridges::PendingBridge,
    reason: Option<&str>,
    now: i64,
) -> PlainState {
    use crate::bridges::BridgeState;
    let cctp = p.bridge == crate::bridges::BridgeKind::CctpV2.label();
    if p.state == BridgeState::Credited {
        return PlainState {
            code: "claimed",
            words: "Arrived.",
            why: None,
            hold: None,
        };
    }
    if p.state == BridgeState::TimedOut {
        return state(
            "late",
            "Taking longer than expected.",
            "The money has not arrived yet; Orbit keeps checking.",
            None,
        );
    }
    if !cctp {
        return state(
            "on_its_way",
            "On its way.",
            "The bridge delivers it; nothing needs claiming.",
            None,
        );
    }
    if reason.is_some_and(|r| r.contains(NO_MORE_CLAIMS)) {
        return state(
            "late",
            "Needs a manual claim.",
            "The network turned the claim down three times, so Orbit stopped sending it. The money hasn't arrived yet. Please don't send it again; ask your agent what the alert about this transfer says.",
            None,
        );
    }
    if reason.is_some_and(|r| r.contains(NAMED_CLAIMER)) {
        return state(
            "late",
            "Not arrived yet.",
            "Only the app this transfer was started with can complete it. Orbit keeps checking whether it has arrived.",
            None,
        );
    }
    if reason.is_some_and(|r| r.contains(NAMED_CLAIMER_UNREAD)) {
        return state(
            "on_its_way",
            "On its way.",
            "Orbit couldn't check just now whether it has arrived, and keeps checking.",
            None,
        );
    }
    if reason.is_some_and(|r| r.contains(EXPIRED_ATTESTATION)) {
        return state(
            "late",
            "Not arrived yet.",
            "Circle's confirmation for this transfer has expired, so Orbit can't collect it for now. Please don't send it again. Orbit keeps checking.",
            None,
        );
    }
    // A sent claim is not an arrival: only the mint on the other network is.
    if p.claim_tx.is_some() {
        let overdue = p
            .claim_submitted_unix
            .is_some_and(|at| now - at >= super::cctp_claim::CLAIM_INFLIGHT_S);
        return if overdue {
            state(
                "late",
                "Taking longer than expected.",
                "A claim was sent but the money has not arrived yet. Orbit keeps checking.",
                None,
            )
        } else {
            state(
                "claim_sent",
                "Claim sent.",
                "The money should arrive on the other network shortly.",
                None,
            )
        };
    }
    if reason.is_some_and(|r| r.contains("already received")) {
        return state(
            "claim_sent",
            "Claim sent.",
            "The transfer was claimed; the money should arrive on the other network shortly.",
            None,
        );
    }
    if p.attestation_status.as_deref() == Some("complete") {
        let hold = hold_from(reason);
        let why = match hold {
            Some(Hold::Network) => {
                "Orbit is double-checking its connection to the receiving network, so the claim waits for that check to clear. It hasn't arrived yet; please don't send it again."
            }
            Some(Hold::Retrying) => {
                "Orbit could not send the claim yet. It tries again on each check. It hasn't arrived yet; please don't send it again."
            }
            Some(Hold::NeedsGas) => {
                "Your agent's wallet has no gas on the receiving network, so the claim was not sent. Orbit sends it once there is gas. It hasn't arrived yet; please don't send it again."
            }
            Some(Hold::NeedsCheck) => {
                "Orbit could not confirm this transfer's details yet and keeps checking. If this lasts, ask your assistant to send support what happened. Please don't send it again."
            }
            None => "Circle has confirmed it; Orbit claims it on the next check.",
        };
        return state("ready_to_claim", "Ready to claim.", why, hold);
    }
    state(
        "on_its_way",
        "On its way.",
        "Waiting for Circle to confirm it. This usually takes a few minutes.",
        None,
    )
}

/// Who will claim a ready transfer, in the owner's words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claimer {
    /// `this_orbit` | `other_orbit` | `next_start` | `cannot_claim`
    pub code: &'static str,
    pub words: String,
    /// What to do, when something has to be done.
    pub next: Option<&'static str>,
}

/// Set once this process runs the owner page's claim watch.
static CLAIM_WATCH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Record that this process runs the owner page's claim watch.
pub fn mark_claim_watch() {
    CLAIM_WATCH.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// Whether this process runs the owner page's claim watch.
pub fn runs_claim_watch() -> bool {
    CLAIM_WATCH.load(std::sync::atomic::Ordering::SeqCst)
}

/// What is known about who could claim, for [`claimer`].
#[derive(Debug, Clone, Default)]
pub struct ClaimerFacts {
    /// This process holds the acting role.
    pub acting_here: bool,
    /// This process runs the owner page's claim watch.
    pub watch_here: bool,
    /// Another live process holds the acting role (its kind, when recorded).
    pub other_acting: Option<Option<HolderKind>>,
    /// Another live `owner-serve` serves the owner page (it runs passes).
    pub owner_page_elsewhere: bool,
    /// This process has an operator key and a build that can sign.
    pub can_sign: bool,
}

/// The sentence for whoever claims.
pub fn claimer(f: &ClaimerFacts) -> Claimer {
    let auto = |words: &str| Claimer {
        code: "this_orbit",
        words: words.into(),
        next: None,
    };
    let cannot = Claimer {
        code: "cannot_claim",
        words: "This Orbit can't claim it by itself.".into(),
        next: Some("Open your assistant's usual Orbit, or the owner page, and it claims it."),
    };
    if f.acting_here {
        return if f.can_sign {
            auto("This Orbit claims it automatically.")
        } else {
            cannot
        };
    }
    if f.watch_here && f.can_sign {
        return auto("The open owner page claims it automatically.");
    }
    if let Some(kind) = f.other_acting {
        let who = match kind {
            Some(HolderKind::McpHost) => "Your assistant's open Orbit",
            Some(HolderKind::OwnerServe) => "The open owner page",
            _ => "Your other open Orbit",
        };
        return Claimer {
            code: "other_orbit",
            words: format!("{who} claims it automatically."),
            next: None,
        };
    }
    if f.owner_page_elsewhere {
        return Claimer {
            code: "other_orbit",
            words: "The open owner page claims it automatically.".into(),
            next: None,
        };
    }
    if !f.can_sign {
        return cannot;
    }
    Claimer {
        code: "next_start",
        words: "No Orbit is running right now to claim it.".into(),
        next: Some(
            "Nothing to sign. Start a new chat with your assistant, or open the owner page, and Orbit claims it straight away.",
        ),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    };

    fn store_with(rows: &[OperationRow]) -> (tempfile::TempDir, Mutex<IndexerStore>) {
        let dir = tempfile::tempdir().unwrap();
        let store = IndexerStore::open(&dir.path().join("t.db")).unwrap();
        for r in rows {
            store.record_operation(r).unwrap();
        }
        (dir, Mutex::new(store))
    }

    pub(crate) fn cctp_row(id: &str) -> OperationRow {
        let p = crate::bridges::PendingBridge {
            bridge: crate::bridges::BridgeKind::CctpV2.label().into(),
            bridge_id: 3,
            source_chain: "base".into(),
            dest_chain: "hyperevm".into(),
            dest_chain_id: 999,
            input_token: "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913".into(),
            output_token: "0xb88339CB7199b77E23DB6E890353E22632Ba630f".into(),
            input_amount: "20000000".into(),
            min_output_amount: "19990000".into(),
            output_amount: "20000000".into(),
            recipient: "0x1111111111111111111111111111111111111111".into(),
            deposit_id: None,
            source_tx: None,
            sent_block: Some(100),
            sent_unix: 1,
            fill_deadline_unix: None,
            state: crate::bridges::BridgeState::Sent,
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
        };
        OperationRow {
            id: id.into(),
            machine: "base-safe".into(),
            kind: "bridge".into(),
            status: "pending".into(),
            reason_code: None,
            reason: None,
            remediation: None,
            tx_hash: Some(format!("0x{}", "ab".repeat(32))),
            detail_json: serde_json::to_string(&p).unwrap(),
            created_unix: 1,
            updated_unix: 1,
        }
    }

    fn counting() -> (Arc<AtomicU32>, impl Fn() -> std::future::Ready<()>) {
        let n = Arc::new(AtomicU32::new(0));
        let c = n.clone();
        (n, move || {
            c.fetch_add(1, Ordering::SeqCst);
            std::future::ready(())
        })
    }

    /// A one-shot with a transfer in flight and nobody acting takes the role,
    /// runs the pass once, and gives the role back.
    #[tokio::test]
    async fn a_one_shot_runs_the_pass_and_gives_the_role_back() {
        let state = tempfile::tempdir().unwrap();
        let (_d, store) = store_with(&[cctp_row("op-1")]);
        let (n, pass) = counting();
        let out = run_once(state.path(), HolderKind::Cli, &store, false, pass).await;
        assert_eq!(out, PassOutcome::Ran);
        assert_eq!(n.load(Ordering::SeqCst), 1);
        assert!(
            !state.path().join("kit.lock").exists(),
            "the role is released after the pass"
        );
        assert!(last().is_some());
    }

    /// An observer never claims: another live Orbit holds the role.
    #[tokio::test]
    async fn an_observer_does_not_run_the_pass() {
        let state = tempfile::tempdir().unwrap();
        // pid 1 always exists on unix and is never us: a live other holder.
        std::fs::write(state.path().join("kit.lock"), "1").unwrap();
        let (_d, store) = store_with(&[cctp_row("op-1")]);
        let (n, pass) = counting();
        let out = run_once(state.path(), HolderKind::OwnerServe, &store, false, pass).await;
        assert_eq!(out, PassOutcome::OtherProcessActs { pid: 1 });
        assert_eq!(n.load(Ordering::SeqCst), 0);
        assert_eq!(
            std::fs::read_to_string(state.path().join("kit.lock")).unwrap(),
            "1",
            "the other holder's lock is untouched"
        );
    }

    /// The acting process's own poller does the work; the pass never doubles it.
    #[tokio::test]
    async fn an_acting_process_leaves_it_to_its_poller() {
        let state = tempfile::tempdir().unwrap();
        let (_d, store) = store_with(&[cctp_row("op-1")]);
        let (n, pass) = counting();
        let out = run_once(state.path(), HolderKind::McpHost, &store, true, pass).await;
        assert_eq!(out, PassOutcome::ThisProcessActs);
        assert_eq!(n.load(Ordering::SeqCst), 0);
    }

    /// Nothing in flight: no lock churn, no pass.
    #[tokio::test]
    async fn nothing_in_flight_touches_nothing() {
        let state = tempfile::tempdir().unwrap();
        let mut probe = cctp_row("op-probe");
        probe.tx_hash = None;
        probe.detail_json = r#"{"broadcast_probe":{}}"#.into();
        let (_d, store) = store_with(&[probe]);
        let (n, pass) = counting();
        let out = run_once(state.path(), HolderKind::Cli, &store, false, pass).await;
        assert_eq!(out, PassOutcome::NothingInFlight);
        assert_eq!(n.load(Ordering::SeqCst), 0);
        assert!(!state.path().join("kit.lock").exists());
    }

    /// A pass that outlives its budget is cut short and still releases.
    #[tokio::test(start_paused = true)]
    async fn a_slow_pass_is_bounded_and_releases() {
        let state = tempfile::tempdir().unwrap();
        let (_d, store) = store_with(&[cctp_row("op-1")]);
        let out = run_once(state.path(), HolderKind::Cli, &store, false, || async {
            tokio::time::sleep(std::time::Duration::from_secs(PASS_BUDGET_S * 10)).await
        })
        .await;
        assert_eq!(out, PassOutcome::TimedOut);
        assert!(!state.path().join("kit.lock").exists());
    }

    /// A pass that panics still gives the role back, and the caller lives on.
    #[tokio::test]
    async fn a_panicking_pass_releases_the_role() {
        let state = tempfile::tempdir().unwrap();
        let (_d, store) = store_with(&[cctp_row("op-1")]);
        let out = run_once(
            state.path(),
            HolderKind::OwnerServe,
            &store,
            false,
            || async { panic!("injected") },
        )
        .await;
        assert_eq!(out, PassOutcome::Failed);
        assert!(
            !state.path().join("kit.lock").exists(),
            "released on unwind"
        );
        // The next pass takes it again normally.
        let (n, pass) = counting();
        let out = run_once(state.path(), HolderKind::OwnerServe, &store, false, pass).await;
        assert_eq!(out, PassOutcome::Ran);
        assert_eq!(n.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn plain_states_follow_the_record() {
        let now = 10_000;
        let mut p = crate::bridges::recovery::canonical(&cctp_row("x")).unwrap();
        assert_eq!(plain_state(&p, None, now).code, "on_its_way");
        p.attestation_status = Some("complete".into());
        assert_eq!(plain_state(&p, None, now).code, "ready_to_claim");
        assert_eq!(plain_state(&p, None, now).hold, None);
        let held = format!("CCTP claim for message 1 is {NETWORK_HELD_CLAIM}: paused");
        let s = plain_state(&p, Some(&held), now);
        assert_eq!(s.hold, Some(Hold::Network));
        assert!(s.why.unwrap().contains("check to clear"));
        let failed = "CCTP claim submission failed (insufficient funds) — not claimed yet; Orbit tries again";
        assert_eq!(
            plain_state(&p, Some(failed), now).hold,
            Some(Hold::Retrying)
        );
        assert!(
            !plain_state(&p, Some(failed), now)
                .why
                .unwrap()
                .contains("next check")
        );
        let no_gas = format!("CCTP claim submission failed ({NO_GAS_CLAIM})");
        let s = plain_state(&p, Some(&no_gas), now);
        assert_eq!(s.hold, Some(Hold::NeedsGas));
        assert!(s.code == "ready_to_claim" && s.why.unwrap().contains("was not sent"));
        p.claim_tx = Some("0x1".into());
        p.claim_submitted_unix = Some(now - 10);
        let ended = format!("CCTP claim submission failed ({NO_MORE_CLAIMS})");
        let s = plain_state(&p, Some(&ended), now);
        assert!(s.code == "late" && s.why.unwrap().contains("stopped sending"));
        let sent = plain_state(&p, None, now);
        assert_eq!((sent.code, sent.words), ("claim_sent", "Claim sent."));
        // A claim that never lands is not "arriving" forever.
        p.claim_submitted_unix = Some(now - crate::bridges::cctp_claim::CLAIM_INFLIGHT_S);
        assert_eq!(plain_state(&p, None, now).code, "late");
        p.state = crate::bridges::BridgeState::Credited;
        let w = plain_state(&p, None, now);
        assert_eq!(w.code, "claimed");
        // Owner words carry no codes or hex.
        assert!(!w.words.contains("0x") && !w.words.contains('_'));
    }

    #[test]
    fn the_claimer_names_who_really_claims() {
        let f =
            |acting_here, watch_here, other_acting, owner_page_elsewhere, can_sign| ClaimerFacts {
                acting_here,
                watch_here,
                other_acting,
                owner_page_elsewhere,
                can_sign,
            };
        // Nobody running: say so and what to do.
        let none = claimer(&f(false, false, None, false, true));
        assert_eq!(none.code, "next_start");
        assert!(none.next.unwrap().contains("new chat"));
        // Inside owner-serve: the open owner page claims it.
        let page = claimer(&f(false, true, None, false, true));
        assert_eq!(page.code, "this_orbit");
        assert!(page.words.contains("owner page"));
        // A keyless one-shot beside an acting host: the host claims it.
        let beside = claimer(&f(
            false,
            false,
            Some(Some(HolderKind::McpHost)),
            false,
            false,
        ));
        assert_eq!(beside.code, "other_orbit");
        assert!(beside.next.is_none());
        // Beside an open owner page between its passes.
        assert_eq!(
            claimer(&f(false, false, None, true, false)).code,
            "other_orbit"
        );
        assert_eq!(
            claimer(&f(true, false, None, false, true)).code,
            "this_orbit"
        );
        let cannot = claimer(&f(false, false, None, false, false));
        assert_eq!(cannot.code, "cannot_claim");
        for c in [none, page, beside, cannot] {
            for bad in ["pid", "kit.lock", "operator key"] {
                assert!(!c.words.contains(bad), "{}", c.words);
                assert!(!c.next.unwrap_or_default().contains(bad));
            }
        }
    }
}
