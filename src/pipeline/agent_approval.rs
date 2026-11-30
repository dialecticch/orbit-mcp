//! Approvals relayed by the agent from chat, with guardrails.
//!
//! An approval the agent records:
//!
//! 1. only covers an action that sits entirely inside the owner-signed hard
//!    limits — re-checked against a fresh simulation when recorded, and again
//!    when it runs; anything else is refused and pointed at the owner page;
//! 2. is the only one waiting to run on that Safe;
//! 3. runs only after the review window the owner signed in the governing
//!    mandate (`review.window_s`), never a number Orbit picked; with no review
//!    rail in the mandate there is no delay;
//! 4. is recorded as `by: agent_chat` in the audit log and on the owner
//!    page's activity view.
//!
//! Owner-page approvals are untouched: they never pass through here.
//!
//! Waiting approvals live in `<state_dir>/agent-approvals.json`. The review
//! row itself stays `pending`, so the owner can still approve or reject it on
//! the page while it waits; whichever acts first wins (`claim_pending`).

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use super::{PipelineCtx, ReviewResolution};
use crate::{
    error::{Error, Result},
    indexer::PendingConfirmation,
    policy::engine::Verdict,
};

/// The audit and activity attribution of an approval the agent recorded.
pub const BY: &str = "agent_chat";

/// The owner-page pointer every refusal ends with.
const ON_THE_OWNER_PAGE: &str = "The owner can approve it instead with their wallet's signature from chat (owner_signed_step with step approve_review), or on the owner page, which open_owner_wizard opens.";

/// One approval the agent recorded, waiting for its window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Waiting {
    pub pending_id: String,
    pub machine: String,
    pub recorded_at: i64,
    /// Not before this time (unix seconds).
    pub execute_after: i64,
    /// Running right now from the recording call itself (no window): still
    /// counts as this Safe's one approval, but the poller leaves it alone.
    #[serde(default)]
    pub in_call: bool,
    pub user_message_quote: String,
    pub channel: String,
    pub timestamp: String,
    /// The exact action and the signed limits it was approved under:
    /// `keccak(call_spec_json) | keccak(governing mandate)`. Checked again
    /// when it runs; any change refuses.
    pub binding: String,
}

impl Waiting {
    /// The resolution `run_confirmed` executes it under.
    pub fn resolution(&self) -> ReviewResolution {
        ReviewResolution {
            source: BY.into(),
            outcome: "approved".into(),
            user_message_quote: Some(self.user_message_quote.clone()),
            channel: Some(self.channel.clone()),
            timestamp: Some(self.timestamp.clone()),
            signed_call_digest: None,
        }
    }
}

/// Why an approval from chat was not recorded. Each sentence ends with the
/// owner-page way forward.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    NotPending(String),
    /// A protection or subscription operation: those have their own budget.
    Protected,
    BeyondLimits(String),
    AnotherWaiting(String),
    WouldExpire,
    Unreadable,
    /// Another approval is being recorded right now.
    Busy,
    /// The action or the signed limits changed since the approval.
    Changed,
}

impl Refusal {
    pub fn code(&self) -> &'static str {
        match self {
            Refusal::NotPending(_) => "review_not_pending",
            Refusal::Protected => "owner_approval_required",
            Refusal::BeyondLimits(_) => "beyond_signed_limits",
            Refusal::AnotherWaiting(_) => "another_approval_waiting",
            Refusal::WouldExpire => "review_would_expire",
            Refusal::Unreadable => "approval_record_unreadable",
            Refusal::Busy => "approval_record_busy",
            Refusal::Changed => "approval_no_longer_matches",
        }
    }
    pub fn sentence(&self) -> String {
        let why = match self {
            Refusal::NotPending(status) => {
                format!("This review is {status}, so there is nothing to approve.")
            }
            Refusal::Protected => {
                "This kind of action can only be approved by the owner.".to_string()
            }
            Refusal::BeyondLimits(why) => format!(
                "Approving in chat only covers actions inside the limits the owner signed, and \
                 this one is not: {why}."
            ),
            Refusal::AnotherWaiting(id) => format!(
                "Another approval from chat ({id}) is already waiting to run on this Safe; only \
                 one can wait at a time."
            ),
            Refusal::WouldExpire => "The review window the owner signed would end before this \
                 review expires, so an approval from chat could never run in time."
                .to_string(),
            Refusal::Unreadable => {
                "Orbit could not read its record of approvals waiting to run.".to_string()
            }
            Refusal::Busy => {
                "Another approval is being recorded right now; try again in a moment.".to_string()
            }
            Refusal::Changed => "The action or the limits the owner signed changed since it was \
                 approved in chat, so the approval no longer applies."
                .to_string(),
        };
        format!("{why} Nothing was approved. {ON_THE_OWNER_PAGE}")
    }
}

fn path(state_dir: &Path) -> PathBuf {
    state_dir.join("agent-approvals.json")
}

/// The approvals waiting. A record that exists but cannot be read is an
/// error: it must never read as "nothing waiting".
pub fn load(state_dir: &Path) -> std::result::Result<Vec<Waiting>, Refusal> {
    match std::fs::read(path(state_dir)) {
        Ok(b) => serde_json::from_slice(&b).map_err(|_| Refusal::Unreadable),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(_) => Err(Refusal::Unreadable),
    }
}

fn save(state_dir: &Path, all: &[Waiting]) -> std::result::Result<(), Refusal> {
    std::fs::create_dir_all(state_dir).map_err(|_| Refusal::Unreadable)?;
    let tmp = path(state_dir).with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(all).unwrap_or_default())
        .map_err(|_| Refusal::Unreadable)?;
    std::fs::rename(&tmp, path(state_dir)).map_err(|_| Refusal::Unreadable)
}

/// Serializes every read-modify-write of the record, in this process and
/// across processes (an advisory `flock` on `agent-approvals.lock`, the same
/// pattern as the recovery store). A lock that cannot be taken refuses.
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
        .open(state_dir.join("agent-approvals.lock"))
        .map_err(|_| Refusal::Busy)?;
    match crate::file_lock::ExclusiveFileLock::try_lock(file) {
        Ok(Some(f)) => Ok(RecordLock {
            _process: process,
            _file: f,
        }),
        _ => Err(Refusal::Busy),
    }
}

/// `keccak(call_spec_json) | keccak(mandate)`: what an approval is bound to.
pub fn binding(call_spec_json: &str, mandate: Option<&crate::policy::mandate::Mandate>) -> String {
    let call = alloy::primitives::keccak256(call_spec_json.as_bytes());
    let limits = match mandate.and_then(|m| toml::to_string(m).ok()) {
        Some(t) => format!("{:?}", alloy::primitives::keccak256(t.as_bytes())),
        None => "none".to_string(),
    };
    format!("{call:?}|{limits}")
}

/// The decision, without I/O: when the approval may run, or why not.
/// `window_s` is the governing mandate's signed review window (`None` when
/// the mandate has no review rail: no delay).
pub fn plan(
    now: i64,
    pending: &PendingConfirmation,
    protected: bool,
    window_s: Option<u64>,
    waiting: &[Waiting],
) -> std::result::Result<i64, Refusal> {
    if pending.status != "pending" {
        return Err(Refusal::NotPending(pending.status.clone()));
    }
    if protected {
        return Err(Refusal::Protected);
    }
    if let Some(other) = waiting.iter().find(|w| w.machine == pending.machine) {
        return Err(Refusal::AnotherWaiting(other.pending_id.clone()));
    }
    let execute_after = now.saturating_add(window_s.unwrap_or(0) as i64);
    if execute_after > pending.expires_unix {
        return Err(Refusal::WouldExpire);
    }
    Ok(execute_after)
}

/// Whether a fresh policy verdict keeps the action inside the signed hard
/// limits. A review threshold is not a hard limit; a denial is.
pub fn within_signed_limits(verdict: &Verdict) -> std::result::Result<(), Refusal> {
    match verdict {
        Verdict::Deny { explanation, .. } => Err(Refusal::BeyondLimits(explanation.clone())),
        Verdict::Allow | Verdict::NeedsReview { .. } => Ok(()),
    }
}

/// The approvals whose window has passed, for the poller to run (it calls
/// [`forget`] after each). Approvals running inside their recording call are
/// left. An unreadable record yields nothing: it is never "approved".
pub fn take_due(state_dir: &Path, now: i64) -> Vec<Waiting> {
    load(state_dir)
        .unwrap_or_default()
        .into_iter()
        .filter(|w| !w.in_call && w.execute_after <= now)
        .collect()
}

/// Drop `pending_id` from the record (it ran, or failed). Says
/// when it could not (the record busy or unreadable); the slot is then
/// cleared by [`sweep`] once the review is no longer open.
pub fn forget(state_dir: &Path, pending_id: &str) -> std::result::Result<(), Refusal> {
    let _g = lock_record(state_dir)?;
    let mut all = load(state_dir)?;
    all.retain(|w| w.pending_id != pending_id);
    save(state_dir, &all)
}

/// [`forget`], logging when it could not.
pub fn forget_or_log(state_dir: &Path, pending_id: &str) {
    if let Err(r) = forget(state_dir, pending_id) {
        tracing::warn!(
            pending_id,
            code = r.code(),
            "approval from chat not cleared yet; the sweep clears it when its review closes"
        );
    }
}

/// Drop approvals whose review is no longer open (`still_open`
/// says false: settled, rejected or expired) and, at boot, approvals that were
/// running inside a call of a process that is gone. A slot never outlives its
/// review. Must be called with the record lock held.
fn sweep_locked(
    waiting: &mut Vec<Waiting>,
    still_open: impl Fn(&str) -> bool,
    at_boot: bool,
) -> bool {
    let before = waiting.len();
    waiting.retain(|w| still_open(&w.pending_id) && !(at_boot && w.in_call));
    waiting.len() != before
}

/// Whether a review row is still one an approval may wait on.
fn review_open(ctx: &PipelineCtx, pending_id: &str, now: i64) -> bool {
    match ctx.indexer.lock().unwrap().get_pending(pending_id) {
        Ok(Some(p)) => {
            matches!(p.status.as_str(), "pending" | "executing") && p.expires_unix >= now
        }
        Ok(None) => false,
        // Cannot tell: keep it (it only blocks this Safe's chat slot).
        Err(_) => true,
    }
}

/// At boot: clear approvals left by a process that died, and any
/// whose review closed meanwhile.
pub fn sweep_at_boot(ctx: &PipelineCtx) {
    let state_dir = ctx.settings.state_dir();
    let now = chrono::Utc::now().timestamp();
    let Ok(_g) = lock_record(&state_dir) else {
        return;
    };
    if let Ok(mut all) = load(&state_dir)
        && sweep_locked(&mut all, |id| review_open(ctx, id, now), true)
    {
        let _ = save(&state_dir, &all);
    }
}

/// Only these sources may execute a review: the owner page, the elapsed
/// signed veto window, and an approval from chat that this module RECORDED
/// for exactly this review and whose window has passed. The resolution
/// string alone is never enough: `agent_chat` is checked against the record,
/// bound to the stored call, and an unreadable record means not approved.
/// No tool argument can set a resolution source; `ReviewResolution` is built
/// only in code.
pub fn require_authority(
    state_dir: &Path,
    pending: Option<&PendingConfirmation>,
    resolution: &ReviewResolution,
    now: i64,
) -> Result<()> {
    match resolution.source.as_str() {
        "owner_page" | "veto_window_elapsed" => Ok(()),
        // A Safe owner's verified signature over this exact review
        // (owner_signed_step approve_review), bound to the stored call here,
        // next to the claim: a changed call is refused.
        "owner_signature" => {
            let refuse = |r: Refusal| Error::InvalidParams(r.sentence());
            let pending = pending.ok_or_else(|| refuse(Refusal::NotPending("unknown".into())))?;
            let call = call_digest(&pending.call_spec_json);
            if resolution.signed_call_digest.as_deref() != Some(call.as_str()) {
                return Err(refuse(Refusal::Changed));
            }
            Ok(())
        }
        BY => {
            let refuse = |r: Refusal| Error::InvalidParams(r.sentence());
            let pending = pending.ok_or_else(|| refuse(Refusal::NotPending("unknown".into())))?;
            let entry = recorded(state_dir, &pending.id).map_err(refuse)?;
            if entry.machine != pending.machine || entry.execute_after > now {
                return Err(refuse(Refusal::Changed));
            }
            let (call, _) = entry.binding.split_once('|').unwrap_or_default();
            if call
                != format!(
                    "{:?}",
                    alloy::primitives::keccak256(pending.call_spec_json.as_bytes())
                )
            {
                return Err(refuse(Refusal::Changed));
            }
            Ok(())
        }
        other => Err(Error::InvalidParams(format!(
            "a review cannot be approved from `{other}`. {ON_THE_OWNER_PAGE}"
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
        // `owner_signature` is set only by `owner_signed_step`
        // approve_review, after a verified Safe-owner signature over the
        // exact review.
        "owner_page" | "veto_window_elapsed" | "owner_signature" | BY => Ok(()),
        other => Err(Error::InvalidParams(format!(
            "a review cannot be approved from `{other}`. {ON_THE_OWNER_PAGE}"
        ))),
    }
}

/// The recorded approval for `pending_id`. Unreadable or absent: not approved.
fn recorded(state_dir: &Path, pending_id: &str) -> std::result::Result<Waiting, Refusal> {
    load(state_dir)?
        .into_iter()
        .find(|w| w.pending_id == pending_id)
        .ok_or(Refusal::NotPending("not approved in chat".into()))
}

/// At execution, after the fresh simulation and policy: an approval from
/// chat still applies only to the same call under the same signed limits,
/// and only while the fresh verdict stays inside them.
pub fn verify_at_execution(
    ctx: &PipelineCtx,
    pending: &PendingConfirmation,
    resolution: &ReviewResolution,
    operating_mode: &str,
    verdict: &Verdict,
) -> Result<()> {
    if resolution.source != BY {
        return Ok(());
    }
    let refuse = |r: Refusal| Error::InvalidParams(r.sentence());
    let entry = recorded(&ctx.settings.state_dir(), &pending.id).map_err(refuse)?;
    // A mixed fleet's exit keeps its signed window.
    let mandate = super::governing_mandate(ctx, &pending.machine, operating_mode)
        .or_else(|| super::mixed_exit_rules(&ctx.mandates, &ctx.settings, &pending.machine))
        .map(|(m, _)| m);
    check_execution(
        &entry,
        &binding(&pending.call_spec_json, mandate.as_ref()),
        verdict,
    )
    .map_err(refuse)
}

/// The pure half of [`verify_at_execution`].
pub fn check_execution(
    entry: &Waiting,
    binding_now: &str,
    verdict: &Verdict,
) -> std::result::Result<(), Refusal> {
    if entry.binding != binding_now {
        return Err(Refusal::Changed);
    }
    within_signed_limits(verdict)
}

/// The lifecycle initiator `run_confirmed` records for a resolution.
pub fn initiator(resolution: &ReviewResolution) -> &'static str {
    match resolution.source.as_str() {
        "veto_window_elapsed" => "system",
        BY => BY,
        _ => "human",
    }
}

/// The chat attestation the agent relays.
pub struct Attestation {
    pub user_message_quote: String,
    pub channel: String,
    pub timestamp: String,
}

/// Fresh check that the action is inside the signed hard limits, and the
/// signed review window of the governing mandate. Same steps `run_confirmed`
/// takes before it sends, without sending.
async fn recheck(
    ctx: &PipelineCtx,
    pending: &PendingConfirmation,
) -> std::result::Result<(Option<u64>, String), Refusal> {
    let fail = |e: Error| Refusal::BeyondLimits(crate::redact::scrub(&e.to_string()));
    let machine = pending.machine.as_str();
    let cfg = ctx.cfg(machine).map_err(fail)?;
    let lib = ctx.lib(machine).map_err(fail)?;
    let call: super::CallSpec = serde_json::from_str(&pending.call_spec_json)
        .map_err(|_| Refusal::BeyondLimits("the saved action could not be read".into()))?;
    let resolved = super::resolve_call(ctx, machine, cfg, &call)
        .await
        .map_err(fail)?;
    let call = resolved.call;
    let built = super::build_governed_call(ctx, machine, cfg, lib, &call, resolved.claim.as_ref())
        .map_err(fail)?;
    let target = if pending.target == "mainnet" {
        crate::writes::ExecTarget::Mainnet
    } else {
        crate::writes::ExecTarget::Dev
    };
    let from = ctx
        .operator
        .ok_or_else(|| Refusal::BeyondLimits("the operator wallet is unknown".into()))?;
    let sim = super::simulate(
        machine,
        cfg,
        &built,
        from,
        super::facts_backend(ctx, &cfg.chain),
        &ctx.providers,
        &ctx.forks,
        &ctx.receipts,
        &ctx.settings,
        ctx.tenderly.as_ref(),
        target,
    )
    .await
    .map_err(fail)?;
    if !sim.success {
        return Err(Refusal::BeyondLimits(
            "a fresh check of the action did not succeed".into(),
        ));
    }
    let policy = super::policy_for(
        ctx,
        machine,
        cfg,
        &call,
        &built,
        &sim,
        matches!(target, crate::writes::ExecTarget::Dev),
    )
    .await
    .map_err(fail)?;
    within_signed_limits(&policy.verdict)?;
    // `policy_for` decided a mixed fleet's exit
    // under these rules; the review window comes from the same ones.
    let mandate = super::governing_mandate(ctx, machine, &sim.operating_mode)
        .or_else(|| super::mixed_exit_rules(&ctx.mandates, &ctx.settings, machine))
        .map(|(m, _)| m);
    Ok((
        mandate
            .as_ref()
            .and_then(|m| m.effective_review())
            .map(|r| r.window_s),
        binding(&pending.call_spec_json, mandate.as_ref()),
    ))
}

/// Record an approval relayed from chat: refuse, schedule it after the
/// signed window, or (with no window) run it now. Returns the tool answer.
pub async fn approve_from_chat(
    ctx: &PipelineCtx,
    pending_id: &str,
    attestation: Attestation,
) -> std::result::Result<serde_json::Value, (Refusal, Option<Error>)> {
    approve_with(ctx, pending_id, attestation, |p| async move {
        recheck(ctx, &p).await
    })
    .await
}

/// [`approve_from_chat`] with the limits/window check supplied, so the
/// guardrails are testable without a chain.
pub(crate) async fn approve_with<F, Fut>(
    ctx: &PipelineCtx,
    pending_id: &str,
    attestation: Attestation,
    check: F,
) -> std::result::Result<serde_json::Value, (Refusal, Option<Error>)>
where
    F: FnOnce(PendingConfirmation) -> Fut,
    Fut: std::future::Future<Output = std::result::Result<(Option<u64>, String), Refusal>>,
{
    let state_dir = ctx.settings.state_dir();
    let pending = ctx
        .indexer
        .lock()
        .unwrap()
        .get_pending(pending_id)
        .ok()
        .flatten()
        .ok_or_else(|| (Refusal::NotPending("unknown".into()), None))?;
    let protected = crate::writes::protection_budget::restricted(pending_id)
        || crate::tools::subscription_checkout_tools::restricted(pending_id);
    // Cheap refusals first, before any simulation.
    let mut waiting = load(&state_dir).map_err(|r| (r, None))?;
    let now0 = chrono::Utc::now().timestamp();
    sweep_locked(&mut waiting, |id| review_open(ctx, id, now0), false);
    plan(
        chrono::Utc::now().timestamp(),
        &pending,
        protected,
        None,
        &waiting,
    )
    .map_err(|r| (r, None))?;
    let (window_s, bound) = check(pending.clone()).await.map_err(|r| (r, None))?;

    // Decide and reserve this Safe's one slot under one lock, re-reading the
    // review row inside it: load → check → insert → save, all held.
    let now = chrono::Utc::now().timestamp();
    let entry = {
        let _g = lock_record(&state_dir).map_err(|r| (r, None))?;
        let mut waiting = load(&state_dir).map_err(|r| (r, None))?;
        // A slot whose review closed is free again.
        sweep_locked(&mut waiting, |id| review_open(ctx, id, now), false);
        let pending = ctx
            .indexer
            .lock()
            .unwrap()
            .get_pending(pending_id)
            .ok()
            .flatten()
            .ok_or_else(|| (Refusal::NotPending("unknown".into()), None))?;
        // The checked call must still be the stored one.
        if !bound.starts_with(&format!(
            "{:?}|",
            alloy::primitives::keccak256(pending.call_spec_json.as_bytes())
        )) {
            return Err((Refusal::Changed, None));
        }
        let execute_after =
            plan(now, &pending, protected, window_s, &waiting).map_err(|r| (r, None))?;
        let entry = Waiting {
            pending_id: pending.id.clone(),
            machine: pending.machine.clone(),
            recorded_at: now,
            execute_after,
            in_call: execute_after <= now,
            user_message_quote: attestation.user_message_quote,
            channel: attestation.channel,
            timestamp: attestation.timestamp,
            binding: bound.clone(),
        };
        waiting.push(entry.clone());
        save(&state_dir, &waiting).map_err(|r| (r, None))?;
        entry
    };
    record(ctx, &pending, &entry, now);

    if !entry.in_call {
        return Ok(serde_json::json!({
            "pending_id": pending.id,
            "recorded": "approved",
            "by": BY,
            "status": "waiting",
            "runs_at": entry.execute_after,
            "note": "Recorded. It runs after the review window the owner signed, unless the \
                     owner rejects it on the owner page first.",
        }));
    }
    // No signed window: run now, then free the Safe's slot either way.
    let result = super::run_confirmed(ctx, &pending.id, &entry.resolution()).await;
    forget_or_log(&state_dir, &pending.id);
    match result {
        Ok(r) => Ok(serde_json::json!({
            "pending_id": pending.id,
            "recorded": "approved",
            "by": BY,
            "execution": r,
        })),
        Err(e) => Err((Refusal::BeyondLimits(e.to_string()), Some(e))),
    }
}

/// A chat approval the guardrails refused (or that failed when it
/// ran in its call), logged as such with the reason. Never "approved".
pub(crate) fn record_refusal(
    ctx: &PipelineCtx,
    pending: &PendingConfirmation,
    refusal: &Refusal,
    error: Option<&Error>,
) {
    ctx.audit.record(
        "review_outcome",
        &pending.machine,
        &pending.mode,
        crate::safety::audit_log::AuditOutcome::Refused,
        &serde_json::json!({
            "by": BY,
            "event": "agent_chat_refused",
            "pending_id": pending.id,
            "code": refusal.code(),
            "reason": error.map(|e| crate::redact::scrub(&e.to_string())).unwrap_or_else(|| refusal.sentence()),
        })
        .to_string(),
        None,
        None,
        None,
        None,
    );
}

/// The audit row and the owner page's activity entry, both `by: agent_chat`.
pub(crate) fn record(ctx: &PipelineCtx, pending: &PendingConfirmation, entry: &Waiting, now: i64) {
    let detail = serde_json::json!({
        "by": BY,
        "event": if entry.in_call { "agent_chat_approved_running" } else { "agent_chat_approved_waiting" },
        "pending_id": entry.pending_id,
        "execute_after": entry.execute_after,
        "user_message_quote": entry.user_message_quote,
        "channel": entry.channel,
        "timestamp": entry.timestamp,
    });
    ctx.audit.record(
        "review_outcome",
        &pending.machine,
        &pending.mode,
        crate::safety::audit_log::AuditOutcome::ConfirmationApproved,
        &detail.to_string(),
        None,
        None,
        None,
        None,
    );
    let mut payload = detail;
    if let Some(cfg) = ctx.settings.machines.get(&pending.machine) {
        payload["activity_chain"] = serde_json::json!(cfg.chain);
        payload["activity_safe_address"] = serde_json::json!(cfg.safe);
    }
    let _ = ctx.indexer.lock().unwrap().record_review_event(
        &pending.machine,
        &pending.id,
        "AgentChatApproval",
        "agent_chat",
        BY,
        payload,
        now,
    );
}

#[cfg(test)]
#[path = "agent_approval_tests.rs"]
mod tests;
