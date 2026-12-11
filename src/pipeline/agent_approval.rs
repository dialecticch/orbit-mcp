//! Approvals relayed by the agent from chat.
//!
//! DIA-3422: the agent's quote of what the owner said is not authority. A
//! prompt-injected agent can make one up. An `approved` the agent records is
//! kept as a **request**, with the quote as its audit record, and nothing runs
//! until the owner confirms it with something the agent cannot produce: their
//! wallet's signature over this exact review, on the owner page (Needs you,
//! Approve) or from chat (`owner_signed_step` with step `approve_review`).
//!
//! Only three sources execute a review: the owner page, the signed veto
//! window elapsing, and a verified owner signature. An objection the agent
//! records still cancels at once: it only reduces risk.
//!
//! Requests live in `<state_dir>/chat-approval-requests.json`. Before 0.1.16,
//! approvals waited to run in `agent-approvals.json`; at boot that file is
//! turned into requests (nothing in it runs) and renamed aside.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use super::{PipelineCtx, ReviewResolution};
use crate::{
    error::{Error, Result},
    indexer::{IndexerStore, PendingConfirmation},
};

/// The audit attribution of what the agent relayed.
pub const BY: &str = "agent_chat";

/// How the owner confirms. Every refusal and request answer ends with it.
pub const OWNER_CONFIRMS: &str = "Nothing runs until the owner confirms it with their wallet's signature: from chat with the signing link (owner_signed_step with step approve_review), or on the owner page (Needs you, Approve), which open_owner_wizard opens.";

/// The chat attestation the agent relays.
pub struct Attestation {
    pub user_message_quote: String,
    pub channel: String,
    pub timestamp: String,
}

/// An approval the agent relayed, waiting for the owner to confirm it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Requested {
    pub pending_id: String,
    pub machine: String,
    pub recorded_at: i64,
    pub user_message_quote: String,
    pub channel: String,
    pub timestamp: String,
    /// keccak of the stored call ([`call_digest`]): a request for one action
    /// never shows on another.
    pub call_digest: String,
}

/// Why a request was not recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    NotPending(String),
    Unreadable,
    Busy,
}

impl Refusal {
    pub fn code(&self) -> &'static str {
        match self {
            Refusal::NotPending(_) => "review_not_pending",
            Refusal::Unreadable => "approval_record_unreadable",
            Refusal::Busy => "approval_record_busy",
        }
    }

    pub fn sentence(&self) -> String {
        let why = match self {
            Refusal::NotPending(status) => {
                format!("This review is {status}, so there is nothing to approve.")
            }
            Refusal::Unreadable => {
                "Orbit could not read its record of approvals relayed from chat.".to_string()
            }
            Refusal::Busy => {
                "Another approval is being recorded right now; try again in a moment.".to_string()
            }
        };
        format!("{why} Nothing was approved. {OWNER_CONFIRMS}")
    }
}

fn path(state_dir: &Path) -> PathBuf {
    state_dir.join("chat-approval-requests.json")
}

/// The requests. A record that exists but cannot be read is an error.
pub fn load(state_dir: &Path) -> std::result::Result<Vec<Requested>, Refusal> {
    match std::fs::read(path(state_dir)) {
        Ok(b) => serde_json::from_slice(&b).map_err(|_| Refusal::Unreadable),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(_) => Err(Refusal::Unreadable),
    }
}

/// Written whole and private (the quotes are the owner's words).
fn save(state_dir: &Path, all: &[Requested]) -> std::result::Result<(), Refusal> {
    std::fs::create_dir_all(state_dir).map_err(|_| Refusal::Unreadable)?;
    let tmp = path(state_dir).with_extension("json.tmp");
    let bytes = serde_json::to_vec_pretty(all).map_err(|_| Refusal::Unreadable)?;
    std::fs::write(&tmp, bytes).map_err(|_| Refusal::Unreadable)?;
    crate::perms::harden_file(&tmp).map_err(|_| Refusal::Unreadable)?;
    std::fs::rename(&tmp, path(state_dir)).map_err(|_| Refusal::Unreadable)
}

/// Serializes read-modify-write of the record, in this process and across
/// processes (an advisory `flock`). A lock that cannot be taken refuses.
struct RecordLock {
    _process: std::sync::MutexGuard<'static, ()>,
    _file: crate::file_lock::ExclusiveFileLock,
}

fn lock_record(state_dir: &Path) -> std::result::Result<RecordLock, Refusal> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    let process = LOCK
        .get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    std::fs::create_dir_all(state_dir).map_err(|_| Refusal::Busy)?;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(state_dir.join("chat-approval-requests.lock"))
        .map_err(|_| Refusal::Busy)?;
    match crate::file_lock::ExclusiveFileLock::try_lock(file) {
        Ok(Some(f)) => Ok(RecordLock {
            _process: process,
            _file: f,
        }),
        _ => Err(Refusal::Busy),
    }
}

/// Whether a review row is still one a request may wait on.
fn review_open(store: &std::sync::Mutex<IndexerStore>, pending_id: &str, now: i64) -> bool {
    match store.lock().unwrap().get_pending(pending_id) {
        Ok(Some(p)) => p.status == "pending" && p.expires_unix >= now,
        Ok(None) => false,
        // Cannot tell: keep it (a request only adds a line to Needs you).
        Err(_) => true,
    }
}

/// Add `entries` to the record, replacing earlier requests for the same
/// reviews and dropping requests whose review closed.
fn keep(
    state_dir: &Path,
    store: &std::sync::Mutex<IndexerStore>,
    entries: Vec<Requested>,
    now: i64,
) -> std::result::Result<(), Refusal> {
    let _g = lock_record(state_dir)?;
    let mut all = load(state_dir)?;
    all.retain(|r| {
        !entries.iter().any(|e| e.pending_id == r.pending_id)
            && review_open(store, &r.pending_id, now)
    });
    all.extend(entries);
    save(state_dir, &all)
}

/// Record that the agent relayed the owner's approval. Changes nothing about
/// the review: it stays pending until the owner confirms or it expires.
pub fn request(
    ctx: &PipelineCtx,
    pending: &PendingConfirmation,
    attestation: Attestation,
    now: i64,
) -> std::result::Result<Requested, Refusal> {
    if pending.status != "pending" || pending.expires_unix < now {
        return Err(Refusal::NotPending(if pending.status == "pending" {
            "expired".into()
        } else {
            pending.status.clone()
        }));
    }
    let entry = Requested {
        pending_id: pending.id.clone(),
        machine: pending.machine.clone(),
        recorded_at: now,
        user_message_quote: attestation.user_message_quote,
        channel: attestation.channel,
        timestamp: attestation.timestamp,
        call_digest: call_digest(&pending.call_spec_json),
    };
    keep(
        &ctx.settings.state_dir(),
        &ctx.indexer,
        vec![entry.clone()],
        now,
    )?;
    record(ctx, pending, &entry);
    Ok(entry)
}

/// The request the agent relayed for this exact review, if any.
pub fn requested_for(state_dir: &Path, pending: &PendingConfirmation) -> Option<Requested> {
    let digest = call_digest(&pending.call_spec_json);
    load(state_dir)
        .ok()?
        .into_iter()
        .find(|r| r.pending_id == pending.id && r.call_digest == digest)
}

/// An approval waiting in the pre-0.1.16 record. Read only to turn it into a
/// request; it never runs.
#[derive(Deserialize)]
struct Legacy {
    pending_id: String,
    machine: String,
    #[serde(default)]
    user_message_quote: String,
    #[serde(default)]
    channel: String,
    #[serde(default)]
    timestamp: String,
    /// `keccak(call)|keccak(limits)`, each keccak written with `0x`.
    #[serde(default)]
    binding: String,
}

/// At boot: approvals left waiting in `agent-approvals.json` do not run. Each
/// whose review is still open, for the same call, becomes a request (a line in
/// Needs you), and the file is renamed aside so it is never read again. An
/// unreadable file is renamed aside too. Returns how many became requests.
pub fn retire_waiting_approvals(
    state_dir: &Path,
    store: &std::sync::Mutex<IndexerStore>,
    now: i64,
) -> usize {
    let old = state_dir.join("agent-approvals.json");
    let Ok(bytes) = std::fs::read(&old) else {
        return 0;
    };
    let waiting: Vec<Legacy> = serde_json::from_slice(&bytes).unwrap_or_default();
    let entries: Vec<Requested> = waiting
        .into_iter()
        .filter_map(|w| {
            let p = store.lock().unwrap().get_pending(&w.pending_id).ok()??;
            let open = p.status == "pending" && p.expires_unix >= now;
            let digest = call_digest(&p.call_spec_json);
            let same_call =
                w.binding.split_once('|').map(|(c, _)| c) == Some(format!("0x{digest}").as_str());
            (open && same_call && p.machine == w.machine).then(|| Requested {
                pending_id: p.id.clone(),
                machine: p.machine.clone(),
                recorded_at: now,
                user_message_quote: w.user_message_quote,
                channel: w.channel,
                timestamp: w.timestamp,
                call_digest: digest,
            })
        })
        .collect();
    let kept = entries.len();
    if kept > 0 && keep(state_dir, store, entries, now).is_err() {
        // Not renamed: the next boot tries again. Nothing in it runs either way.
        tracing::warn!("approvals waiting from before 0.1.16 could not be carried over yet");
        return 0;
    }
    let aside = state_dir.join(format!("agent-approvals.retired-{now}.json"));
    if let Err(e) = std::fs::rename(&old, &aside) {
        tracing::warn!(error = %e, "could not rename agent-approvals.json aside; it is never read");
    } else {
        let _ = std::fs::remove_file(state_dir.join("agent-approvals.lock"));
        tracing::info!(
            carried_over = kept,
            "approvals from chat left waiting before 0.1.16 do not run; the owner confirms them in Needs you"
        );
    }
    kept
}

/// Only these sources may execute a review: the owner page, the elapsed
/// signed veto window, and a Safe owner's verified signature over this exact
/// call. The agent's word is none of them.
pub fn require_authority(
    pending: Option<&PendingConfirmation>,
    resolution: &ReviewResolution,
) -> Result<()> {
    match resolution.source.as_str() {
        "owner_page" | "veto_window_elapsed" => Ok(()),
        // A Safe owner's verified signature over this exact review
        // (owner_signed_step approve_review), bound to the stored call here,
        // next to the claim: a changed call is refused.
        "owner_signature" => {
            let pending = pending.ok_or_else(|| {
                Error::InvalidParams(Refusal::NotPending("unknown".into()).sentence())
            })?;
            if resolution.signed_call_digest.as_deref()
                != Some(call_digest(&pending.call_spec_json).as_str())
            {
                return Err(Error::InvalidParams(format!(
                    "The action changed since the owner signed for it, so the signature no longer applies. Nothing was approved. {OWNER_CONFIRMS}"
                )));
            }
            Ok(())
        }
        other => Err(Error::InvalidParams(format!(
            "a review cannot be approved from `{other}`. {OWNER_CONFIRMS}"
        ))),
    }
}

/// The digest a signed review binds: keccak of the stored call JSON.
pub fn call_digest(call_spec_json: &str) -> String {
    format!(
        "{:x}",
        alloy::primitives::keccak256(call_spec_json.as_bytes())
    )
}

/// The cheap first gate: only the three known sources may even start.
pub fn require_known_source(resolution: &ReviewResolution) -> Result<()> {
    match resolution.source.as_str() {
        "owner_page" | "veto_window_elapsed" | "owner_signature" => Ok(()),
        other => Err(Error::InvalidParams(format!(
            "a review cannot be approved from `{other}`. {OWNER_CONFIRMS}"
        ))),
    }
}

/// The lifecycle initiator `run_confirmed` records for a resolution.
pub fn initiator(resolution: &ReviewResolution) -> &'static str {
    match resolution.source.as_str() {
        "veto_window_elapsed" => "system",
        _ => "human",
    }
}

/// The audit row, `by: agent_chat`: a request, never an approval.
fn record(ctx: &PipelineCtx, pending: &PendingConfirmation, entry: &Requested) {
    let detail = serde_json::json!({
        "by": BY,
        "event": "agent_chat_approval_requested",
        "pending_id": entry.pending_id,
        "user_message_quote": entry.user_message_quote,
        "channel": entry.channel,
        "timestamp": entry.timestamp,
    });
    ctx.audit.record(
        "review_outcome",
        &pending.machine,
        &pending.mode,
        crate::safety::audit_log::AuditOutcome::Attested,
        &detail.to_string(),
        None,
        None,
        None,
        None,
    );
}

#[cfg(test)]
#[path = "agent_approval_tests.rs"]
mod tests;
