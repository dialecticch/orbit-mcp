//! Pauses from paired browsers, taken before any agent action (relay-protocol-v1
//! §4.4): at the first call after a start, then every
//! [`crate::portal::pause::CHECK_EVERY_S`] while Orbit runs.
//!
//! The only things done here are the soft pause (the same flag as the owner
//! page's pause, set to paused only) and, when asked, the pause action of the
//! on-chain pause (the guardian sends it, or it is prepared for the owner's
//! Safe app). Nothing here calls the owner page's HTTP handlers.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use super::Service;
use super::relay_wake::unix_now;
use crate::owner::onchain_pause::{self, Action};
use crate::portal::pairing::StoredPairing;
use crate::portal::pause::{self, Decision, RelayInput};
use crate::portal::snapshot::PauseReceipt;
use crate::relay::client::Client;
use crate::relay::transport::Transport;
use crate::relay::{PortalMailbox, portal::Read};

static LAST_CHECK: AtomicU64 = AtomicU64::new(0);
/// One take at a time in this process (Security F2): the gate, its loop, routine_check and an
/// ended pairing's last take never read the same slot twice.
static TAKE: std::sync::LazyLock<tokio::sync::Mutex<()>> =
    std::sync::LazyLock::new(|| tokio::sync::Mutex::new(()));
/// The most one check waits on the relay before the agent's call goes on.
const CHECK_BUDGET_S: u64 = 8;
/// The every-minute loop runs once per process.
static LOOP_STARTED: AtomicBool = AtomicBool::new(false);
/// Pairings owed follow-up snapshots: the loop's ticks left, and what ends them early.
static CONFIRMING: std::sync::LazyLock<std::sync::Mutex<BTreeMap<String, (u32, Want)>>> =
    std::sync::LazyLock::new(Default::default);
/// The most ticks a pairing gets a follow-up snapshot after a pause or a resume.
pub(crate) const CONFIRM_TICKS: u32 = 10;
/// Orbit's pause flag as the loop last read it (`None`: not read yet).
static LAST_PAUSED: std::sync::Mutex<Option<bool>> = std::sync::Mutex::new(None);

/// What ends a pairing's follow-up snapshots before the cap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Want {
    /// An on-chain pause was sent: until every on-chain pause shown reads paused.
    Paused,
    /// Orbit was resumed: until every on-chain pause shown reads running.
    Running,
    /// Orbit was paused elsewhere: one snapshot.
    Once,
}
/// When each pairing's inbox was last reopened after the relay no longer held it.
static REOPENED: std::sync::LazyLock<std::sync::Mutex<BTreeMap<String, u64>>> =
    std::sync::LazyLock::new(Default::default);
/// At most one reopen per pairing in this many seconds.
pub(crate) const REOPEN_EVERY_S: u64 = 60;

/// What one read of a pairing's inbox found: the page's messages in order, and whether the relay
/// no longer holds the inbox (a relay restart drops every mailbox).
#[derive(Debug, Default, PartialEq)]
pub(crate) struct InboxRead {
    pub msgs: Vec<(u32, Vec<u8>)>,
    pub gone: bool,
}

/// Read a pairing's inbox, up to [`pause::PAUSE_SLOTS`] messages.
pub(crate) async fn read_inbox<T: Transport>(
    client: &Client<T>,
    inbox: &PortalMailbox,
    now: u64,
) -> InboxRead {
    let mut read = InboxRead::default();
    let mut after = 0;
    while after < pause::PAUSE_SLOTS {
        match client.read_p2o(inbox, after, 0, now).await {
            Ok(Read::Message { seq, sealed }) if seq > after => {
                read.msgs.push((seq, sealed));
                after = seq;
            }
            Ok(Read::Gone) => {
                read.gone = true;
                break;
            }
            _ => break,
        }
    }
    read
}

/// Whether a gone inbox may be reopened now; records the reopen when it may.
pub(crate) fn reopen_due(last: &mut BTreeMap<String, u64>, id: &str, now: u64) -> bool {
    match last.get(id) {
        Some(at) if now < at.saturating_add(REOPEN_EVERY_S) => false,
        _ => {
            last.insert(id.to_string(), now);
            true
        }
    }
}

/// One tick of a pairing's follow-up: whether it gets another tick. `seen`: what the snapshot
/// just sent showed of the on-chain pause (`None` when the pairing ended).
pub(crate) fn confirm_again(
    left: &mut BTreeMap<String, (u32, Want)>,
    id: &str,
    seen: Option<super::portal_link::OnchainSeen>,
) -> bool {
    let more = match (left.get_mut(id), seen) {
        (Some((n, want)), Some(seen)) if *n > 1 => {
            let settled = match want {
                Want::Paused => seen.paused,
                Want::Running => seen.running,
                Want::Once => true,
            };
            *n -= 1;
            !settled
        }
        _ => false,
    };
    if !more {
        left.remove(id);
    }
    more
}

/// The pause flag as read now against the last read: `Some(now)` when it changed since a known
/// earlier read. The first read only records.
pub(crate) fn flipped(last: &mut Option<bool>, now: Option<bool>) -> Option<bool> {
    let now = now?;
    let before = last.replace(now)?;
    (before != now).then_some(now)
}

/// Follow-ups after the flag flipped: a resume gets snapshots until the on-chain pause reads
/// running; a pause made elsewhere gets one (a pairing already following its own pause keeps it).
pub(crate) fn follow_flip(
    left: &mut BTreeMap<String, (u32, Want)>,
    pairings: &[String],
    paused_now: bool,
) {
    for id in pairings {
        if paused_now {
            left.entry(id.clone()).or_insert((1, Want::Once));
        } else {
            left.insert(id.clone(), (CONFIRM_TICKS, Want::Running));
        }
    }
}

impl Service {
    /// Before an agent's call: take pending pauses when the last check is old
    /// enough, within a short budget so a slow relay never holds the call long.
    pub(crate) async fn portal_pause_gate(&self) {
        let now = unix_now();
        let last = LAST_CHECK.load(Ordering::Relaxed);
        if last != 0 && now < last.saturating_add(pause::CHECK_EVERY_S) {
            return;
        }
        if LAST_CHECK
            .compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
        {
            return;
        }
        let state = self.settings().state_dir();
        if crate::owner::portal_pairings::list(&state).map_or(true, |l| l.is_empty()) {
            return;
        }
        // The first check after a start also keeps checking while Orbit runs.
        self.portal_start_loop();
        // The take runs to its end on its own task (Security F2): the budget only bounds how long
        // the agent's call waits for it, never cuts a pause half applied.
        let service = self.clone();
        let take = tokio::spawn(async move { service.portal_take_pauses().await });
        let _ = tokio::time::timeout(std::time::Duration::from_secs(CHECK_BUDGET_S), take).await;
    }

    /// The every-minute loop: pauses taken, gone inboxes reopened, Orbit's pause flag watched (a
    /// resume or pause on the owner page reaches the paired browsers), and follow-up snapshots. Started once per process, and only while a pairing exists (with none,
    /// Orbit makes no portal request); called at start and by the first check.
    pub(crate) fn portal_start_loop(&self) {
        let state = self.settings().state_dir();
        if crate::owner::portal_pairings::list(&state).map_or(true, |l| l.is_empty()) {
            return;
        }
        if LOOP_STARTED.swap(true, Ordering::SeqCst) {
            return;
        }
        let service = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(pause::CHECK_EVERY_S)).await;
                LAST_CHECK.store(unix_now(), Ordering::Relaxed);
                service.portal_take_pauses().await;
                service.portal_watch_flag();
                service.portal_confirm_onchain().await;
                service.portal_watch_moves();
            }
        });
    }

    /// Read Orbit's pause flag (local); when it flipped since the last tick, every pairing is owed
    /// snapshots ([`follow_flip`]).
    fn portal_watch_flag(&self) {
        use crate::owner::agent_state::{AgentState, read_state};
        let now = match read_state(
            &self.pipeline().indexer,
            self.settings().mcp.execution_paused,
        ) {
            AgentState::Paused => Some(true),
            AgentState::Running => Some(false),
            AgentState::Unknown => None,
        };
        let Some(paused_now) = LAST_PAUSED
            .lock()
            .ok()
            .and_then(|mut l| flipped(&mut l, now))
        else {
            return;
        };
        let state = self.settings().state_dir();
        let ids: Vec<String> = crate::owner::portal_pairings::list(&state)
            .map(|l| l.into_iter().map(|p| p.id).collect())
            .unwrap_or_default();
        if let Ok(mut m) = CONFIRMING.lock() {
            follow_flip(&mut m, &ids, paused_now);
        }
    }

    /// A snapshot for each pairing owed one, until it shows what was asked for, at most
    /// [`CONFIRM_TICKS`] times. After a browser's own pause the first goes out when it is taken,
    /// before an on-chain pause can have mined.
    pub(crate) async fn portal_confirm_onchain(&self) {
        let due: Vec<String> = CONFIRMING
            .lock()
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default();
        let state = self.settings().state_dir();
        for id in due {
            let receipts = pause::receipts(&state, &id);
            let (r, seen) = self.portal_refresh_reading(&id, receipts).await;
            let ended = r == super::portal_link::Refreshed::Ended;
            if let Ok(mut m) = CONFIRMING.lock() {
                confirm_again(&mut m, &id, (!ended).then_some(seen));
            }
            tracing::info!(outcome = ?r, ?seen, "portal: follow-up snapshot");
        }
    }

    /// Every live pairing's pending pauses, applied; a pairing with a new
    /// receipt gets a snapshot at once.
    pub(crate) async fn portal_take_pauses(&self) {
        let _one = TAKE.lock().await;
        let state = self.settings().state_dir();
        let Ok(list) = crate::owner::portal_pairings::list(&state) else {
            return;
        };
        let live: Vec<String> = list.iter().map(|p| p.id.clone()).collect();
        for p in list {
            let taken = self.portal_pauses_of(&p.id, &live, true).await;
            if taken {
                let receipts = pause::receipts(&state, &p.id);
                let r = self.portal_refresh(&p.id, receipts).await;
                tracing::info!(outcome = ?r, "portal: snapshot after a pause");
            }
        }
    }

    /// One pairing's pending pauses, applied before it ends (Security F3): ending closes its
    /// inbox, so a pause sent just before would otherwise be lost.
    pub(crate) async fn portal_take_before_end(&self, id: &str) {
        let _one = TAKE.lock().await;
        let state = self.settings().state_dir();
        let live: Vec<String> = crate::owner::portal_pairings::list(&state)
            .map(|l| l.into_iter().map(|p| p.id).collect())
            .unwrap_or_default();
        self.portal_pauses_of(id, &live, false).await;
    }

    /// One pairing's pauses. True when one was applied. With `reopen`, an inbox the relay no
    /// longer holds is opened again with a fresh snapshot (at most once a minute per pairing), so
    /// the page can read Orbit and send a pause again.
    async fn portal_pauses_of(&self, id: &str, live: &[String], reopen: bool) -> bool {
        let state = self.settings().state_dir();
        let now = unix_now();
        let Ok(Some(v)) = crate::owner::portal_pairings::live(&state, id, now as i64) else {
            return false;
        };
        let Ok(row) = serde_json::from_value::<StoredPairing>(v) else {
            return false;
        };
        let Ok(owner) = row.owner.parse::<alloy::primitives::Address>() else {
            return false;
        };
        let mut s = zeroize::Zeroizing::new([0u8; 32]);
        if hex::decode_to_slice(&row.secret, s.as_mut_slice()).is_err() {
            return false;
        }
        let Some(setup) = self.relay_setup() else {
            return false;
        };
        let Ok(inbox) =
            PortalMailbox::inbox(&s, Some(row.inbox.t_o), row.expires_unix.max(0) as u64, now)
        else {
            return false;
        };
        let keys = crate::portal::keys::PairingKeys::from_secret(&s);
        let read = read_inbox(setup.client(), &inbox, now).await;
        if read.gone {
            let due = reopen
                && REOPENED
                    .lock()
                    .is_ok_and(|mut m| reopen_due(&mut m, id, now));
            if due {
                let r = self.portal_refresh(id, pause::receipts(&state, id)).await;
                tracing::info!(outcome = ?r, "portal: the relay no longer held an inbox; reopened");
            }
            return false;
        }
        let msgs = read.msgs;
        if msgs.is_empty() {
            return false;
        }
        // Security P5: only while this owner controls a configured Safe, read
        // now. Unreadable: the messages stay for the next check.
        match self.portal_owned_safes(owner).await {
            Ok(o) if o.is_empty() => {
                tracing::info!(
                    "portal: pause from a pairing whose owner controls no Safe; pairing ended"
                );
                self.portal_end(&row).await;
                return false;
            }
            Ok(_) => {}
            Err(()) => return false,
        }
        let mut seen = pause::load(&state, id).unwrap_or_default();
        let resumed_at = self.pipeline().indexer.lock().ok().and_then(|g| {
            g.get_flag(pause::RESUMED_AT_FLAG)
                .ok()
                .flatten()
                .and_then(|t| t.parse::<u64>().ok())
        });
        let mut applied = false;
        for (seq, sealed) in msgs {
            match pause::open(&keys, &inbox.m, seq, &sealed) {
                Ok(p) => match pause::decide(&p, &seen, resumed_at) {
                    Decision::Apply(input) => {
                        let Some((receipt, sent)) =
                            self.portal_apply(input, owner, &p.pause_id).await
                        else {
                            // Not applied (Security F1): neither taken nor freed, so the next
                            // check tries it again.
                            continue;
                        };
                        seen.take(&p.pause_id, unix_now(), Some(receipt));
                        applied = true;
                        if sent && let Ok(mut m) = CONFIRMING.lock() {
                            m.insert(id.to_string(), (CONFIRM_TICKS, Want::Paused));
                        }
                        // The paired browser was used: its row says when (part 6's list).
                        let _ = crate::owner::portal_pairings::touch(
                            &state,
                            id,
                            i64::try_from(unix_now()).unwrap_or(i64::MAX),
                        );
                    }
                    Decision::Seen => {}
                    Decision::OlderThanResume => {
                        tracing::info!(
                            "portal: a pause made before the owner's last resume was not applied"
                        );
                        seen.take(&p.pause_id, unix_now(), None);
                    }
                },
                Err(r) => {
                    tracing::info!(refused = r.code(), "portal: a relay message was not taken")
                }
            }
            let _ = setup.client().free_p2o(&inbox, seq, unix_now()).await;
        }
        if pause::save(&state, id, &seen, live).is_err() {
            tracing::warn!("portal: the pause record could not be saved");
        }
        applied
    }

    /// Apply one pause and say what was done, and whether an on-chain pause was sent (not yet
    /// mined). `None` when even the soft pause couldn't be saved (no receipt: the page keeps
    /// waiting, the agent isn't told it is paused when it isn't).
    async fn portal_apply(
        &self,
        input: RelayInput,
        owner: alloy::primitives::Address,
        pause_id: &str,
    ) -> Option<(PauseReceipt, bool)> {
        let ctx = self.pipeline();
        let RelayInput::Pause { onchain } = input;
        if let Err(e) = crate::owner::agent_state::set_paused(&ctx.indexer, true) {
            tracing::warn!(error = %e, "portal: the pause could not be saved");
            return None;
        }
        let (done, note, sent) = if onchain {
            let lines = onchain_pause::run(&ctx, Some(self), Action::Pause).await;
            let states: Vec<_> = lines.iter().map(|l| l.state).collect();
            let done = pause::onchain_done(&states);
            let sent = states.contains(&onchain_pause::OnchainState::Sent);
            let note = lines
                .iter()
                .map(|l| l.sentence.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            (done, note, sent)
        } else {
            ("soft", String::new(), false)
        };
        let owner_text = owner.to_checksum(None);
        ctx.audit.record(
            "owner_endpoint",
            "all",
            "n/a",
            crate::safety::audit_log::AuditOutcome::PolicyEvaluated,
            &serde_json::json!({ "execution_paused": true, "by": "paired_browser", "owner": owner_text, "onchain": onchain, "done": done }).to_string(),
            None,
            None,
            None,
            None,
        );
        let now = chrono::Utc::now().timestamp();
        let row = crate::indexer::store::OperationRow {
            id: format!("portal-pause-{pause_id}"),
            machine: "all".into(),
            kind: crate::owner::activity_feed::PORTAL_PAUSE_KIND.into(),
            status: crate::reliability::status::EXECUTED.into(),
            reason_code: Some(done.into()),
            reason: Some(owner_text),
            remediation: None,
            tx_hash: None,
            detail_json: "{}".into(),
            created_unix: now,
            updated_unix: now,
        };
        if let Ok(g) = ctx.indexer.lock() {
            let _ = g.record_operation(&row);
        }
        tracing::warn!(onchain, done, "execution pause set from a paired browser");
        Some((
            PauseReceipt {
                pause_id: pause_id.to_string(),
                applied_at: unix_now(),
                done: done.into(),
                note,
            },
            sent,
        ))
    }
}

#[cfg(test)]
#[path = "portal_pause_tests.rs"]
mod tests;
