//! Exact frozen checkout proposal transport. No regeneration or live execution.
//! The caller holds the shared send lock for explicit submission. Reads never
//! create/repair journals. Uncertain attempts are always recovery-only.
use super::Service;
use super::proposal_journal::{self as journal, Remote, Status, Transport, address};
use crate::{
    onboard::{batch_show, propose, proposer},
    owner::{
        checkout_drafts::Scope,
        checkout_review::{self, Frozen},
    },
};
use alloy::primitives::{Address, B256, keccak256};
use rmcp::ErrorData as McpError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io::Write,
    path::{Path, PathBuf},
};

type Result<T> = std::result::Result<T, McpError>;
fn err(message: impl std::fmt::Display) -> McpError {
    McpError::invalid_params(crate::redact::url(&message.to_string()), None)
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Attempt {
    schema_version: u32,
    scope: Scope,
    checkout_id: B256,
    safe_tx_hash: B256,
    preimage: batch_show::BatchPreimage,
    sender: Address,
    service_host: String,
    created_at: i64,
    status: Status,
}
fn attempt_path(state: &Path, scope: &Scope, digest: B256) -> Result<PathBuf> {
    // A renamed/aliased config entry must not permit a second attempt for
    // the same physical Safe and nonce. Full named scope remains in record.
    let scope_hash =
        keccak256(serde_jcs::to_vec(&(scope.expected_chain_id, scope.expected_safe)).map_err(err)?);
    Ok(state
        .join("checkout-proposals")
        .join(format!("{scope_hash:x}"))
        .join(format!("{digest:x}.json")))
}
fn read_attempt(state: &Path, frozen: &Frozen) -> Result<Option<Attempt>> {
    let path = attempt_path(state, &frozen.scope, frozen.safe_tx_hash)?;
    if !journal::checked_dir(state, path.parent().unwrap(), false).map_err(err)? {
        return Ok(None);
    }
    match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Ok(md) if md.is_file() && !md.file_type().is_symlink() => {}
        _ => {
            return Err(err(
                "Original proposal attempt is unavailable or unsafe; no retry was sent",
            ));
        }
    }
    let raw = crate::watchdog_config::read(&path)
        .map_err(|_| err("Original proposal attempt is unreadable; no retry was sent"))?;
    let record: Attempt =
        serde_json::from_slice(&raw).map_err(|_| err("Proposal attempt is invalid"))?;
    if record.schema_version != 1
        || record.scope != frozen.scope
        || record.safe_tx_hash != frozen.safe_tx_hash
        || record.preimage != frozen.preimage
        || batch_show::digest(&record.preimage).map_err(err)? != record.safe_tx_hash
        || record.sender.is_zero()
    {
        return Err(err(
            "Proposal attempt belongs to another Safe or transaction",
        ));
    }
    Ok(Some(record))
}
fn persist_attempt(state: &Path, attempt: &Attempt, create: bool) -> Result<()> {
    let path = attempt_path(state, &attempt.scope, attempt.safe_tx_hash)?;
    let dir = path.parent().unwrap();
    journal::checked_dir(state, dir, true).map_err(err)?;
    crate::perms::harden_dir(dir.parent().unwrap()).map_err(err)?;
    let bytes = serde_json::to_vec(attempt).map_err(err)?;
    let mut file = tempfile::NamedTempFile::new_in(dir).map_err(err)?;
    file.write_all(&bytes)
        .and_then(|_| file.as_file().sync_all())
        .map_err(err)?;
    if create {
        file.persist_noclobber(&path)
            .map_err(|_| err("A proposal attempt already exists; check its original digest"))?;
    } else {
        file.persist(&path).map_err(err)?;
    }
    std::fs::File::open(dir)
        .and_then(|d| d.sync_all())
        .map_err(err)?;
    std::fs::File::open(dir.parent().unwrap())
        .and_then(|d| d.sync_all())
        .map_err(err)?;
    std::fs::File::open(state)
        .and_then(|d| d.sync_all())
        .map_err(err)?;
    Ok(())
}

fn registration(
    status: u16,
    body: &str,
    scope: &Scope,
    sender: Address,
    owners: &[Address],
) -> &'static str {
    use proposer::DelegatePresence;
    match proposer::classify_delegate_list(status, body) {
        DelegatePresence::Unasked(_) => "unknown",
        DelegatePresence::Absent => {
            let Ok(v) = serde_json::from_str::<Value>(body) else {
                return "unknown";
            };
            if v.get("next").is_some_and(|v| !v.is_null())
                || v.get("count")
                    .and_then(Value::as_u64)
                    .is_some_and(|n| n != 0)
            {
                "unknown"
            } else {
                "absent"
            }
        }
        DelegatePresence::Registered => {
            let Ok(v) = serde_json::from_str::<Value>(body) else {
                return "unknown";
            };
            let Some(rows) = v["results"].as_array() else {
                return "unknown";
            };
            if rows.iter().any(|row| {
                address(row.get("delegate"), false) != Some(sender)
                    || row.get("safe").is_none()
                    || (row["safe"] != Value::Null
                        && address(row.get("safe"), false) != Some(scope.expected_safe))
                    || !address(row.get("delegator"), false).is_some_and(|a| owners.contains(&a))
            }) {
                return "unknown";
            }
            "registered"
        }
    }
}
async fn checkout_registration(
    transport: &Transport,
    frozen: &Frozen,
    sender: Address,
) -> &'static str {
    match transport
        .delegates(
            frozen.scope.expected_chain_id,
            frozen.scope.expected_safe,
            sender,
        )
        .await
    {
        Some(answer) => registration(
            answer.status,
            &answer.body,
            &frozen.scope,
            sender,
            &frozen.module_assertions.before.state.owners,
        ),
        None => "unknown",
    }
}
/// Why Orbit can't send a prepared change to the Safe app queue, in plain
/// words, and what to do instead.
pub(crate) const NO_QUEUE_WORDS: &str = "This network has no Safe app queue Orbit can send to. Download the change and approve it in your Safe app.";
pub(crate) const NOT_REGISTERED_WORDS: &str = "Orbit can't send this to your Safe app queue yet. Download the change and approve it in your Safe app.";
pub(crate) const QUEUE_UNREAD_WORDS: &str = "Orbit couldn't check your Safe app queue just now. Check again, or download the change and approve it in your Safe app.";
pub(crate) const EXPIRED_WORDS: &str =
    "This review has expired. Prepare the change again to get a fresh one.";
/// The agent's step when the file is the way: it names the export read.
pub(crate) const EXPORT_STEP: &str = "Call get_checkout_export for the exact file and give it to the owner, who imports it in their Safe app and approves it there; then check that it ran with get_checkout_status.";
/// Prepare already verified the simulation and propose_checkout checks the
/// review again just before sending, so there is no review step to repeat.
pub(crate) const PROPOSE_STEP: &str = "Send it to the Safe app queue with propose_checkout; Orbit checks it again just before sending.";

/// The Safe app's queue for this Safe, on every network Orbit knows.
fn queue_link(chain_id: u64, safe: Address) -> Option<String> {
    let chain = crate::kit_chain::network_by_id(chain_id)?;
    crate::kit_chain::safe_queue_url(chain.key, safe)
}

fn view(frozen: &Frozen, attempt: Option<&Attempt>, remote: Remote, registration: &str) -> Value {
    let status = if remote == Remote::Found {
        "proposed"
    } else if let Some(a) = attempt {
        match a.status {
            Status::Proposed => "submitted",
            Status::Refused => "refused",
            Status::Unknown => "unknown",
        }
    } else {
        "not_submitted"
    };
    let now = chrono::Utc::now().timestamp();
    let expired = now >= frozen.expires_at;
    let has_queue = proposer::tx_service_slug(frozen.scope.expected_chain_id).is_some();
    let can_propose =
        attempt.is_none() && remote == Remote::Absent && registration == "registered" && !expired;
    let can_retry = attempt
        .is_some_and(|a| a.status == Status::Refused && a.checkout_id == frozen.id)
        && remote == Remote::Absent
        && registration == "registered"
        && !expired;
    // When it can't send, say why. Only for a change nothing has been sent
    // for: the other states have their own words.
    let why_not: Option<&str> =
        if matches!(status, "not_submitted" | "refused") && !can_propose && !can_retry {
            Some(if expired {
                EXPIRED_WORDS
            } else if !has_queue {
                NO_QUEUE_WORDS
            } else if remote == Remote::Unknown {
                QUEUE_UNREAD_WORDS
            } else {
                NOT_REGISTERED_WORDS
            })
        } else {
            None
        };
    let next = if status == "unknown" {
        "Check this exact digest again; do not resubmit an uncertain proposal"
    } else if status == "proposed" || status == "submitted" {
        "Open the Safe app and approve with your wallets, then check that it ran with get_checkout_status"
    } else if why_not == Some(EXPIRED_WORDS) {
        "Prepare the checkout again; this one can no longer be sent or exported."
    } else if why_not.is_some() {
        EXPORT_STEP
    } else {
        PROPOSE_STEP
    };
    json!({"scope":frozen.scope,"checkout_id":frozen.id,"original_checkout_id":attempt.map(|a|a.checkout_id),
        "safe_tx_hash":frozen.safe_tx_hash,"safe_nonce":frozen.preimage.nonce,"registration":registration,"proposal_status":status,
        "safe_url":queue_link(frozen.scope.expected_chain_id, frozen.scope.expected_safe),
        "remote_status":match remote{Remote::Found=>"found",Remote::Absent=>"not_found",Remote::Unknown=>"unknown"},
        "transport": if has_queue { "safe_service" } else { "owner_export" },
        "can_propose":can_propose,
        "can_retry":can_retry,
        "can_propose_reason":why_not,
        "requires_fresh_validation":true,"execution_confirmed":false,"next":next})
}

/// The local attempt record's word for a prepared review: `submitted` |
/// `refused` | `unknown`, or `not_submitted` with no record. A record that
/// can't be read is `unknown`, never "not submitted".
pub(crate) fn local_proposal_status(state: &Path, frozen: &Frozen) -> &'static str {
    match read_attempt(state, frozen) {
        Ok(None) => "not_submitted",
        Ok(Some(a)) => match a.status {
            Status::Proposed => "submitted",
            Status::Refused => "refused",
            Status::Unknown => "unknown",
        },
        Err(_) => "unknown",
    }
}

/// Who proposes a package checkout for this Safe: the Safe's propose-only key
/// once Safe's service accepted the owner's approval of it; otherwise the
/// operator (a Safe whose key was never approved). The same rule as
/// `sign_and_post_reviewed`'s caller and `proposer_key::delegate_for`, so the
/// delegate check, the signature and the status all name one address. A
/// damaged key file is no key.
pub(crate) fn checkout_proposer(
    state: &Path,
    chain_id: u64,
    safe: Address,
    operator: Option<Address>,
) -> (
    Option<Address>,
    Option<alloy::signers::local::PrivateKeySigner>,
) {
    let key = crate::onboard::proposer_key::load_approved(state, chain_id, safe).unwrap_or_else(|e| {
        tracing::warn!(error = %crate::redact::scrub(&e), "the proposal key is unusable; treated as absent");
        None
    });
    let sender = key
        .as_ref()
        .map(alloy::signers::Signer::address)
        .or(operator);
    (sender, key)
}

/// The Safe's propose-only key file exists but can't be used (damaged or
/// unreadable). Orbit then proposes with nothing better than the operator,
/// which Safe's service usually doesn't list.
pub(crate) fn proposal_key_unusable(state: &Path, chain_id: u64, safe: Address) -> bool {
    crate::onboard::proposer_key::load_approved(state, chain_id, safe).is_err()
}

/// Why a change can't go to the queue when the proposal key is unusable.
pub(crate) const KEY_UNUSABLE_WORDS: &str = "Orbit's proposal key on this computer can't be used, so it can't send this to your Safe app queue. Download the change and approve it in your Safe app.";

/// Say so in the view, typed, instead of the generic "can't send".
pub(crate) fn with_proposal_key_state(mut v: Value, unusable: bool) -> Value {
    if unusable {
        v["proposal_key"] = json!("unusable");
        if v["can_propose_reason"] == NOT_REGISTERED_WORDS {
            v["can_propose_reason"] = json!(KEY_UNUSABLE_WORDS);
        }
    }
    v
}

impl Service {
    /// [`local_proposal_status`] under this Orbit's state dir.
    pub(crate) fn checkout_local_proposal_status(&self, frozen: &Frozen) -> &'static str {
        local_proposal_status(&self.settings().state_dir(), frozen)
    }
    /// Read-only transport observation; stale reviews remain recoverable.
    pub(crate) async fn checkout_proposal_capability(
        &self,
        scope: &Scope,
        id: B256,
    ) -> Result<Value> {
        let transport = Transport::new(&self.settings().state_dir());
        self.checkout_proposal_observe(scope, id, transport).await
    }
    async fn checkout_proposal_observe(
        &self,
        scope: &Scope,
        id: B256,
        transport: Transport,
    ) -> Result<Value> {
        let ctx = self.pipeline();
        let frozen = checkout_review::load(&ctx, scope, id).map_err(err)?;
        let attempt = read_attempt(&ctx.settings.state_dir(), &frozen)?;
        if attempt
            .as_ref()
            .is_some_and(|a| a.service_host != transport.host)
        {
            return Err(err(
                "Safe service changed; recover using the original service without resubmitting",
            ));
        }
        let (sender, _) = checkout_proposer(
            &ctx.settings.state_dir(),
            frozen.scope.expected_chain_id,
            frozen.scope.expected_safe,
            self.signer_operator(),
        );
        let registration = match sender {
            Some(sender) => checkout_registration(&transport, &frozen, sender).await,
            None => "unknown",
        };
        let remote = transport
            .lookup(&frozen.preimage, frozen.safe_tx_hash)
            .await;
        let current = checkout_review::load(&self.pipeline(), scope, id).map_err(err)?;
        if current.safe_tx_hash != frozen.safe_tx_hash
            || self.settings().state_dir() != ctx.settings.state_dir()
        {
            return Err(err("Checkout scope changed during status read"));
        }
        Ok(with_proposal_key_state(
            view(&frozen, attempt.as_ref(), remote, registration),
            proposal_key_unusable(
                &ctx.settings.state_dir(),
                frozen.scope.expected_chain_id,
                frozen.scope.expected_safe,
            ),
        ))
    }
    /// Caller owns send_lock. Unknown attempts are never retransmitted. Only an
    /// explicit request for the same original definitively refused ID may retry.
    pub(crate) async fn propose_checkout_exact(&self, scope: &Scope, id: B256) -> Result<Value> {
        let ctx = self.pipeline();
        let state = ctx.settings.state_dir();
        let frozen = checkout_review::load(&ctx, scope, id).map_err(err)?;
        let previous = read_attempt(&state, &frozen)?;
        if previous
            .as_ref()
            .is_some_and(|a| a.status != Status::Refused || a.checkout_id != id)
        {
            return self.checkout_proposal_capability(scope, id).await;
        }
        let frozen = self.validated_checkout_export(scope, id).await?;
        let transport = Transport::new(&state);
        if previous
            .as_ref()
            .is_some_and(|a| a.service_host != transport.host)
        {
            return Err(err("Original proposal service changed; no retry was sent"));
        }
        let remote = transport
            .lookup(&frozen.preimage, frozen.safe_tx_hash)
            .await;
        if remote != Remote::Absent {
            return Ok(view(&frozen, previous.as_ref(), remote, "unknown"));
        }
        if !matches!(
            transport
                .indexed(scope.expected_chain_id, scope.expected_safe)
                .await,
            propose::SafeIndexing::Indexed
        ) {
            return Ok(view(&frozen, previous.as_ref(), Remote::Unknown, "unknown"));
        }
        let operator = self.signer_operator();
        let (sender, proposal_key) = checkout_proposer(
            &state,
            scope.expected_chain_id,
            scope.expected_safe,
            operator,
        );
        let sender = sender.ok_or_else(|| err("No operator signer is configured"))?;
        let registration = checkout_registration(&transport, &frozen, sender).await;
        if registration != "registered" {
            return Ok(with_proposal_key_state(
                view(&frozen, previous.as_ref(), Remote::Absent, registration),
                proposal_key_unusable(&state, scope.expected_chain_id, scope.expected_safe),
            ));
        }
        // The only key access is after exact registered-delegate evidence.
        let settings = self.settings();
        let signer: Box<dyn alloy::signers::Signer + Send + Sync> = match proposal_key {
            Some(key) => Box::new(key),
            None => {
                crate::chain::signer::build_hash_signer(&settings.signer, settings.mcp.dev_mode)
                    .await
                    .map_err(|_| err("Operator signer could not be opened"))?
                    .ok_or_else(|| err("Operator signer unavailable"))?
            }
        };
        if signer.address() != sender {
            return Err(err("Proposal signer identity changed"));
        }
        // validate again after ALL service/key-provider awaits, just before the
        // journal and signing boundary. This does not regenerate the export.
        let current = self.validated_checkout_export(scope, id).await?;
        // The proposer is chosen again after every await; a key replaced or no
        // longer approved meanwhile never signs.
        let still = checkout_proposer(
            &state,
            scope.expected_chain_id,
            scope.expected_safe,
            self.signer_operator(),
        )
        .0;
        if current.safe_tx_hash != frozen.safe_tx_hash
            || current.preimage != frozen.preimage
            || current.id != frozen.id
            || still != Some(sender)
            || self.signer_operator() != operator
            || self.settings().state_dir() != state
            || serde_json::to_value(&self.settings().signer).ok()
                != serde_json::to_value(&settings.signer).ok()
            || proposer::tx_service_host() != transport.host
        {
            return Err(err(
                "Checkout or signer changed; review again before proposing",
            ));
        }
        let tx = batch_show::safe_tx(&frozen.preimage).map_err(err)?;
        let digest = propose::safe_tx_hash(scope.expected_safe, scope.expected_chain_id, &tx);
        if digest != frozen.safe_tx_hash {
            return Err(err("Frozen transaction digest mismatch"));
        }
        let mut attempt = Attempt {
            schema_version: 1,
            scope: scope.clone(),
            checkout_id: id,
            safe_tx_hash: digest,
            preimage: frozen.preimage.clone(),
            sender,
            service_host: transport.host.clone(),
            created_at: chrono::Utc::now().timestamp(),
            status: Status::Unknown,
        };
        if read_attempt(&state, &frozen)? != previous {
            return Err(err(
                "Original proposal attempt changed; check its current status",
            ));
        }
        persist_attempt(&state, &attempt, previous.is_none())?; // Unknown MUST survive before signature/POST.
        let signature = signer
            .sign_hash(&digest)
            .await
            .map_err(|_| err("Proposal signing outcome unknown; recover the original attempt"))?;
        if signature.recover_address_from_prehash(&digest).ok() != Some(sender) {
            return Err(err(
                "Proposal signature does not match registered operator; nothing was posted",
            ));
        }
        // Key-provider latency cannot authorize a changed scope. Refuse POST but
        // preserve unknown journal if fresh validation no longer passes.
        let current = self.validated_checkout_export(scope, id).await?;
        let still = checkout_proposer(
            &state,
            scope.expected_chain_id,
            scope.expected_safe,
            self.signer_operator(),
        )
        .0;
        if current.safe_tx_hash != digest
            || still != Some(sender)
            || self.signer_operator() != operator
            || self.settings().state_dir() != state
            || proposer::tx_service_host() != transport.host
        {
            return Err(err(
                "Checkout changed after signing; nothing was posted; recover original attempt",
            ));
        }
        let proposal = propose::proposal_for(
            scope.expected_safe,
            scope.expected_chain_id,
            &tx,
            format!("0x{}", hex::encode(signature.as_bytes())),
        );
        let outcome = transport
            .post(scope.expected_chain_id, scope.expected_safe, &proposal)
            .await;
        attempt.status = match outcome {
            propose::ProposalOutcome::Proposed => Status::Proposed,
            propose::ProposalOutcome::Refused(_) | propose::ProposalOutcome::NotIndexedYet(_) => {
                Status::Refused
            }
            propose::ProposalOutcome::Unreachable(_) => Status::Unknown,
        };
        persist_attempt(&state, &attempt, false)?;
        Ok(view(&frozen, Some(&attempt), Remote::Unknown, "registered"))
    }
}

use super::finalize_setup::ReviewedTarget;
use super::proposal_journal::{
    Queue, ReviewedAttempt, persist_reviewed_attempt, read_reviewed_attempt,
};

/// What the chain says about a reviewed change once the Safe is past its
/// nonce. Only on-chain evidence for this exact digest decides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PastNonce {
    /// `ExecutionSuccess` for this digest: it already went through.
    Done,
    /// It cannot run any more: another transaction took the nonce, or it ran
    /// and reverted (both proven over a covered span).
    CannotRun,
    /// Anything else (a read error, a lagging endpoint, not yet indexed).
    Unknown,
}

impl PastNonce {
    pub(crate) fn from_observed(o: &super::finalize_setup::Observed) -> Self {
        use super::finalize_setup::Observed;
        match o {
            Observed::Executed(_) => PastNonce::Done,
            Observed::Reverted(_) | Observed::NeverRan => PastNonce::CannotRun,
            Observed::Pending | Observed::Unknown { .. } => PastNonce::Unknown,
        }
    }
}

/// What the chain says about `t` once the Safe is past its nonce: the
/// exact-digest observer, from the review's own block. Any read error is
/// `Unknown`. `endpoints` are the configured endpoints behind `provider`
/// (`Providers::endpoints`), so the lagging-endpoint rule applies here too.
pub(crate) async fn past_nonce(
    provider: &crate::chain::provider::RootProvider,
    endpoints: &[String],
    t: &ReviewedTarget,
) -> PastNonce {
    match super::finalize_setup::observe_owner_outcome(
        provider,
        endpoints,
        &t.preimage,
        t.from_block,
    )
    .await
    {
        Ok(observed) => PastNonce::from_observed(&observed),
        Err(_) => PastNonce::Unknown,
    }
}

/// The preflight's answer: either a finished view (nothing was signed) or
/// permission to sign, with the journal state the sign step must still see.
pub(crate) enum Preflight {
    Ready { previous: Option<ReviewedAttempt> },
    Done(Value),
}

/// What the owner is told, in owner words. No hashes, no block numbers,
/// no addresses.
pub(crate) fn reviewed_summary(code: &str) -> &'static str {
    match code {
        "proposed" | "already_proposed" => {
            "Your change is waiting in your Safe app for you to approve."
        }
        "already_done" => {
            "This change has already gone through in your Safe. There is nothing more to send."
        }
        "stale_nonce" => {
            "Your Safe has moved on, so this change can no longer go through. Prepare it again if you still want it."
        }
        "stale_unchecked" => {
            "Your Safe has moved on since this change was reviewed. Check your Safe app to see whether it already went through before preparing it again."
        }
        "earlier_change_waiting" => {
            "An earlier change for this Safe must be approved or rejected first."
        }
        "not_indexed" => "Safe’s service hasn’t seen this Safe yet. Orbit will try again shortly.",
        "service_busy" => "Safe’s service is busy. Your change is safe; Orbit will check again.",
        "service_busy_export" => {
            "Safe’s service was too busy to take your change, and nothing was queued. Download the file and approve it in your Safe app instead."
        }
        "proposer_missing" => {
            "Orbit isn’t approved to send changes to your Safe app yet. Approve it once in your wallet, or download the file to approve it in your Safe app."
        }
        "proposer_unknown" => {
            "Orbit couldn’t confirm it may send changes to your Safe app. It will check again."
        }
        "queue_occupied" => {
            "Another change is already waiting in your Safe app. Approve or reject it first."
        }
        "queue_unknown" => "Orbit couldn’t check your Safe app’s queue. It will check again.",
        "outcome_unknown" => {
            "Orbit can’t tell yet whether your change reached your Safe app. It won’t send it twice and will check again."
        }
        _ => "Safe’s service didn’t accept this change. Nothing was queued.",
    }
}

pub(crate) fn reviewed_view(
    t: &ReviewedTarget,
    outcome: &str,
    code: &str,
    export_allowed: bool,
) -> Value {
    let export = export_allowed && t.tx_builder_json.is_some();
    let mut summary = reviewed_summary(code).to_string();
    if export {
        summary.push_str(&format!(
            " If your Safe app already shows this change waiting, approve that one and don’t import the file. This change is Safe transaction number {}.",
            t.preimage.nonce
        ));
    }
    // The configured network, not the deploy table: `kit_chain::default_setup_by_id` knows
    // only the networks Orbit deploys on.
    let chain_key = crate::kit_chain::network_by_key(&t.chain)
        .filter(|c| c.chain_id == t.chain_id)
        .map(|c| c.key);
    // The queue link, rebuilt per chain with today's prefix rules, never taken
    // from a saved file.
    let queue = chain_key.and_then(|c| crate::kit_chain::safe_queue_url(c, t.safe));
    json!({
        "outcome": outcome,
        "reason_code": code,
        "safe": t.machine,
        "expected_safe": t.safe,
        "expected_chain_id": t.chain_id,
        "safe_tx_hash": t.safe_tx_hash,
        "nonce": t.preimage.nonce,
        "kind": t.kind.wire(),
        "export_allowed": export,
        "tx_builder_json": if export { t.tx_builder_json.clone() } else { None },
        "owner_summary": summary,
        "safe_url": queue,
        // An allowed fallback hands over the file and where to open it, so
        // nobody reads state files.
        "primary_action": if export {
            super::queue_route::export_action(chain_key, t.safe)
        } else if outcome == "proposed" {
            super::queue_route::queue_action(queue.as_deref())
        } else {
            Value::Null
        },
        "fallback": if export { json!("owner_export") } else { Value::Null },
        // The settings the owner approves with this change.
        "settings": t.settings,
        "next": match outcome {
            "proposed" => super::queue_route::with_settings_first(super::queue_route::queue_next(queue.as_deref()), &t.settings),
            "unknown" => "Call propose_reviewed_batch again later with the same safe_tx_hash; it only checks and never re-sends an uncertain proposal at another nonce.".into(),
            _ if export => super::queue_route::with_settings_first(super::queue_route::EXPORT_NEXT.into(), &t.settings),
            "wait" => "Call propose_reviewed_batch again later with the same safe_tx_hash.".into(),
            _ => "Relay owner_summary and stop.".into(),
        },
    })
}

/// A `wait` answer with the reason Safe's service gave no usable answer: `service_cause`
/// (`monthly_quota`, `rate_limited`, `service_error`, `unreachable`, or `unclear_answer` when it
/// answered but not usably), `safe_api_key_used` for a used-up monthly quota, and a `next` for
/// that cause. `reason_code` and every other field stay as they are; when the file may be used,
/// `next` keeps that route first and the cause's step follows as the other way on.
pub(crate) fn with_service_cause(mut v: Value, why: Option<&str>) -> Value {
    use crate::onboard::service_reads::service_fault_code;
    let cause = why
        .and_then(service_fault_code)
        .filter(|c| *c != "not_indexed")
        .unwrap_or("unclear_answer");
    let said = |keyed: bool| {
        why.is_some_and(|w| w.contains(&crate::onboard::service_reads::quota_sentence(keyed)))
    };
    let keyed = match cause {
        "monthly_quota" if said(true) => Some(true),
        "monthly_quota" if said(false) => Some(false),
        _ => None,
    };
    let step = match (cause, keyed) {
        ("monthly_quota", Some(true)) => {
            "The account behind the person's Safe API key has used up this month's allowance \
             at Safe's service, and another key on the same account shares it. Call \
             propose_reviewed_batch again with the same safe_tx_hash once the allowance resets \
             or the person changes that account's plan. Do not repeat the call before that."
        }
        ("monthly_quota", Some(false)) => {
            "Safe's service has used up this month's allowance for requests without a Safe API \
             key. The person can add a free Safe API key: when they give you one, call \
             set_safe_api_key (or they enter it on the owner page under Settings, Wallet), then \
             call propose_reviewed_batch again with the same safe_tx_hash. Do not repeat the \
             call before that."
        }
        ("monthly_quota", None) => {
            "Safe's service has used up this month's allowance. If the person has no Safe API \
             key yet, a free one lifts it: when they give you one, call set_safe_api_key (or \
             they enter it on the owner page under Settings, Wallet). Then call \
             propose_reviewed_batch again with the same safe_tx_hash. Do not repeat the call \
             before that."
        }
        ("rate_limited", _) => {
            "Safe's service is limiting requests for a short while. Call \
             propose_reviewed_batch again later with the same safe_tx_hash; do not repeat it \
             quickly."
        }
        _ => {
            "Safe's service did not answer usably. Call propose_reviewed_batch again later \
             with the same safe_tx_hash."
        }
    };
    v["service_cause"] = json!(cause);
    if let Some(keyed) = keyed {
        v["safe_api_key_used"] = json!(keyed);
    }
    v["next"] = match (v["export_allowed"] == true, v["next"].as_str()) {
        (true, Some(file)) => json!(format!(
            "{file} Or, to have it in the Safe app's queue instead: {step}"
        )),
        _ => json!(step),
    };
    v
}

/// In order: digest, nonce, journal, GET-by-hash, indexing, owner-qualified
/// delegate, queue at the nonce. Nothing here signs. The delegate check is a
/// future awaited only once the cheaper gates passed. Export is allowed only
/// when Orbit is certain nothing was posted under this digest: no journal, or
/// a refused one. A journal left unknown by a timeout or 5xx never unlocks
/// export, even if a later lookup says absent.
pub(crate) async fn preflight_reviewed(
    state: &Path,
    transport: &Transport,
    t: &ReviewedTarget,
    live_nonce: u64,
    past: impl std::future::Future<Output = PastNonce>,
    delegate: impl std::future::Future<Output = proposer::DelegatePresence>,
) -> std::result::Result<Preflight, String> {
    if batch_show::digest(&t.preimage)? != t.safe_tx_hash
        || t.preimage.safe != t.safe
        || t.preimage.chain_id != t.chain_id
    {
        return Err("Reviewed transaction digest mismatch; nothing was sent".into());
    }
    if live_nonce > t.preimage.nonce {
        // The Safe is past this nonce: say whether THIS change went through,
        // from on-chain evidence for this exact digest only. The service's
        // index lags execution, so its word decides nothing here.
        let code = match past.await {
            PastNonce::Done => "already_done",
            PastNonce::CannotRun => "stale_nonce",
            PastNonce::Unknown => "stale_unchecked",
        };
        return Ok(Preflight::Done(reviewed_view(t, "refused", code, false)));
    }
    if live_nonce < t.preimage.nonce {
        return Ok(Preflight::Done(reviewed_view(
            t,
            "wait",
            "earlier_change_waiting",
            false,
        )));
    }
    let previous = read_reviewed_attempt(state, &t.preimage, t.safe_tx_hash)?;
    if previous
        .as_ref()
        .is_some_and(|p| p.service_host != transport.host)
    {
        return Err("Safe service changed since the first attempt; nothing was sent".into());
    }
    let clean = previous
        .as_ref()
        .is_none_or(|p| p.status == Status::Refused);
    match transport.lookup(&t.preimage, t.safe_tx_hash).await {
        Remote::Found => {
            let mut a = previous.clone().unwrap_or(ReviewedAttempt {
                schema_version: 1,
                machine: t.machine.clone(),
                kind: t.kind.wire().into(),
                safe_tx_hash: t.safe_tx_hash,
                preimage: t.preimage.clone(),
                sender: Address::with_last_byte(0xff),
                service_host: transport.host.clone(),
                created_at: chrono::Utc::now().timestamp(),
                status: Status::Proposed,
                rate_limited: false,
            });
            a.status = Status::Proposed;
            persist_reviewed_attempt(state, &a, previous.is_none())?;
            return Ok(Preflight::Done(reviewed_view(
                t,
                "proposed",
                "already_proposed",
                false,
            )));
        }
        Remote::Unknown => {
            return Ok(Preflight::Done(with_service_cause(
                reviewed_view(t, "wait", "service_busy", clean),
                transport.last_fault().as_deref(),
            )));
        }
        Remote::Absent => {}
    }
    // The earlier POST got a definite 429 and a fresh lookup now confirms
    // nothing is there. That is positive evidence: the file may be used.
    // Recorded as refused, so the next call may also send again.
    if let Some(p) = previous
        .as_ref()
        .filter(|p| p.status == Status::Unknown && p.rate_limited)
    {
        // Time has passed since the 429: the file is offered only when no
        // other change is now waiting at this nonce.
        match transport.queue(&t.preimage, t.safe_tx_hash).await {
            Queue::Free => {}
            Queue::Ours => {
                let mut proposed = p.clone();
                proposed.status = Status::Proposed;
                persist_reviewed_attempt(state, &proposed, false)?;
                return Ok(Preflight::Done(reviewed_view(
                    t,
                    "proposed",
                    "already_proposed",
                    false,
                )));
            }
            Queue::Occupied => {
                return Ok(Preflight::Done(reviewed_view(
                    t,
                    "refused",
                    "queue_occupied",
                    false,
                )));
            }
            Queue::Unknown => {
                return Ok(Preflight::Done(with_service_cause(
                    reviewed_view(t, "wait", "queue_unknown", false),
                    transport.last_fault().as_deref(),
                )));
            }
        }
        let mut refused = p.clone();
        refused.status = Status::Refused;
        persist_reviewed_attempt(state, &refused, false)?;
        return Ok(Preflight::Done(reviewed_view(
            t,
            "refused",
            "service_busy_export",
            true,
        )));
    }
    match transport.indexed(t.chain_id, t.safe).await {
        propose::SafeIndexing::Indexed => {}
        propose::SafeIndexing::NotYet => {
            return Ok(Preflight::Done(reviewed_view(
                t,
                "wait",
                "not_indexed",
                clean,
            )));
        }
        propose::SafeIndexing::Unasked(why) => {
            return Ok(Preflight::Done(with_service_cause(
                reviewed_view(t, "wait", "service_busy", clean),
                transport.last_fault().as_deref().or(Some(&why)),
            )));
        }
    }
    match delegate.await {
        proposer::DelegatePresence::Registered => {}
        proposer::DelegatePresence::Absent => {
            return Ok(Preflight::Done(reviewed_view(
                t,
                "refused",
                "proposer_missing",
                clean,
            )));
        }
        proposer::DelegatePresence::Unasked(why) => {
            return Ok(Preflight::Done(with_service_cause(
                reviewed_view(t, "wait", "proposer_unknown", clean),
                transport.last_fault().as_deref().or(Some(&why)),
            )));
        }
    }
    match transport.queue(&t.preimage, t.safe_tx_hash).await {
        Queue::Free => {}
        Queue::Ours => {
            return Ok(Preflight::Done(with_service_cause(
                reviewed_view(t, "wait", "service_busy", false),
                None,
            )));
        }
        Queue::Occupied => {
            return Ok(Preflight::Done(reviewed_view(
                t,
                "refused",
                "queue_occupied",
                false,
            )));
        }
        Queue::Unknown => {
            return Ok(Preflight::Done(with_service_cause(
                reviewed_view(t, "wait", "queue_unknown", clean),
                transport.last_fault().as_deref(),
            )));
        }
    }
    Ok(Preflight::Ready { previous })
}

/// The only proposer signature over a reviewed Safe transaction hash outside
/// the checkout path above. The signer is the Safe's approved propose-only key,
/// or the operator for a Safe whose key was never approved. The journal is
/// durable as Unknown before the signature exists; the same digest is posted
/// again only after GET-by-hash has answered "absent" (an identical SafeTx at
/// one nonce cannot run twice). Export after an unknown POST needs a 429 plus a
/// lookup answering absent.
pub(crate) async fn sign_and_post_reviewed(
    state: &Path,
    transport: &Transport,
    t: &ReviewedTarget,
    previous: Option<ReviewedAttempt>,
    signer: &(dyn alloy::signers::Signer + Send + Sync),
) -> std::result::Result<Value, String> {
    let digest = t.safe_tx_hash;
    let sender = signer.address();
    let mut attempt = ReviewedAttempt {
        schema_version: 1,
        machine: t.machine.clone(),
        kind: t.kind.wire().into(),
        safe_tx_hash: digest,
        preimage: t.preimage.clone(),
        sender,
        service_host: transport.host.clone(),
        created_at: chrono::Utc::now().timestamp(),
        status: Status::Unknown,
        rate_limited: false,
    };
    if read_reviewed_attempt(state, &t.preimage, digest)? != previous {
        return Err("Proposal attempt changed; check its status before sending".into());
    }
    persist_reviewed_attempt(state, &attempt, previous.is_none())?;
    let signature = signer
        .sign_hash(&digest)
        .await
        .map_err(|_| "Proposal signing outcome unknown; check the same change again".to_string())?;
    if signature.recover_address_from_prehash(&digest).ok() != Some(sender) {
        return Err("Proposal signature does not match the proposer; nothing was posted".into());
    }
    let tx = batch_show::safe_tx(&t.preimage)?;
    let proposal = propose::proposal_for(
        t.safe,
        t.chain_id,
        &tx,
        format!("0x{}", hex::encode(signature.as_bytes())),
    );
    let (http_status, outcome) = transport.post_status(t.chain_id, t.safe, &proposal).await;
    let rate_limited = http_status == Some(429);
    attempt.status = match &outcome {
        propose::ProposalOutcome::Proposed => Status::Proposed,
        propose::ProposalOutcome::Refused(_) | propose::ProposalOutcome::NotIndexedYet(_) => {
            Status::Refused
        }
        propose::ProposalOutcome::Unreachable(_) => Status::Unknown,
    };
    // Kept with the outcome, before any further read, so a crash or a second
    // rate limit cannot lose it.
    attempt.rate_limited = attempt.status == Status::Unknown && rate_limited;
    persist_reviewed_attempt(state, &attempt, false)?;
    Ok(match (&outcome, attempt.status) {
        // An accepted POST is not the end: the service's own record of this
        // digest is read back and every Safe transaction field is checked
        // against the reviewed preimage (`classify_remote`); only that match says
        // "proposed". Anything else stays unknown: never sent twice, and never
        // exported, because something may be queued.
        (_, Status::Proposed) => match transport.lookup(&t.preimage, digest).await {
            Remote::Found => reviewed_view(t, "proposed", "proposed", false),
            Remote::Absent | Remote::Unknown => {
                attempt.status = Status::Unknown;
                persist_reviewed_attempt(state, &attempt, false)?;
                reviewed_view(t, "unknown", "outcome_unknown", false)
            }
        },
        (propose::ProposalOutcome::Refused(why), _) => {
            reviewed_view(t, "refused", propose::refusal_code(why), true)
        }
        (_, Status::Refused) => reviewed_view(t, "wait", "not_indexed", true),
        (_, Status::Unknown) => match transport.lookup(&t.preimage, digest).await {
            Remote::Found => {
                attempt.status = Status::Proposed;
                persist_reviewed_attempt(state, &attempt, false)?;
                reviewed_view(t, "proposed", "proposed", false)
            }
            // Export only after a definite rate limit that the lookup confirms;
            // a 5xx or timeout stays unknown and waits.
            Remote::Absent if rate_limited => {
                // Definitely not accepted: record it as refused so the next
                // call may retry or export without guessing.
                attempt.status = Status::Refused;
                persist_reviewed_attempt(state, &attempt, false)?;
                reviewed_view(t, "refused", "service_busy_export", true)
            }
            // Rate limited and the lookup could not answer: the journal keeps
            // the 429, so a later call can still offer the file.
            Remote::Unknown if rate_limited => with_service_cause(
                reviewed_view(t, "wait", "service_busy", false),
                Some(crate::onboard::service_reads::RATE_LIMIT_REASON),
            ),
            Remote::Absent => reviewed_view(t, "unknown", "outcome_unknown", false),
            Remote::Unknown => reviewed_view(t, "unknown", "outcome_unknown", false),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::journal::{classified_post, classify_remote};
    use super::*;
    use crate::onboard::service_reads;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    fn temporary() -> tempfile::TempDir {
        tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap()
    }
    fn hash<T: Serialize>(v: &T) -> B256 {
        keccak256(serde_jcs::to_vec(v).unwrap())
    }
    fn fixture() -> Frozen {
        let scope = Scope {
            safe: "demo".into(),
            expected_safe: Address::with_last_byte(1),
            module: Address::with_last_byte(2),
            expected_chain_id: 1,
        };
        let preimage = batch_show::BatchPreimage {
            safe: scope.expected_safe,
            chain_id: 1,
            nonce: 4,
            calls: vec![batch_show::ShownCall {
                value: alloy::primitives::U256::ZERO,
                to: scope.module,
                data: "0x12345678".into(),
            }],
            value_route: false,
        };
        let state = json!({"controls":null,"module_code_hash":B256::ZERO,"owners":[Address::with_last_byte(3)],"threshold":"1","root":B256::ZERO,"mode":1,"accounting_currency":Address::with_last_byte(4),"feeds":{},"feed_thresholds_seconds":{},"swappers":{}});
        serde_json::from_value(json!({"schema_version":1,"id":B256::repeat_byte(7),"scope":scope,
            "draft_revision":0,"draft_digest":"fixture","draft":{"schema_version":1,"scope":scope,"revision":0,"items":[],"digest":"fixture"},
            "json":"{}","preimage":preimage,"safe_tx_hash":batch_show::digest(&preimage).unwrap(),"calls":["fixture"],"typed_calls":[],
            "capture":{"sources":{"context_digest":B256::ZERO,"packages":[]},"nonce":4,"from_block":0,"safe_code_hash":B256::ZERO},
            "module_assertions":{"before":{"machine":"demo","chain":"mainnet","chain_id":1,"safe":scope.expected_safe,"module":scope.module,"block":0,"inventory_complete":true,"inventory_note":"fixture","state":state},"after":state,"selection":{},"extra_feeds":[],"changed_feed_tokens":[],"roles_before":[],"roles_after":[]},
            "proof":{"batch_hash":B256::ZERO,"postconditions_hash":B256::ZERO,"root":null},"root":null,"subscription":null,"root_binding":null,
            "created_at":0,"expires_at":i64::MAX})).unwrap()
    }
    /// A package checkout is proposed by the Safe's approved propose-only key,
    /// the same sender `sign_and_post_reviewed` uses; the operator only for a
    /// Safe whose key was never approved.
    #[test]
    fn checkout_proposer_is_the_safes_approved_proposal_key() {
        let dir = temporary();
        let safe = Address::with_last_byte(1);
        let operator = Address::with_last_byte(9);
        // No key at all: the operator (an older Safe).
        let (sender, key) = checkout_proposer(dir.path(), 1, safe, Some(operator));
        assert_eq!(sender, Some(operator));
        assert!(key.is_none());
        // A key shown but never approved is no key.
        let shown = crate::onboard::proposer_key::load_or_create(dir.path(), 1, safe).unwrap();
        let (sender, key) = checkout_proposer(dir.path(), 1, safe, Some(operator));
        assert_eq!(sender, Some(operator));
        assert!(key.is_none());
        // Approved: the propose-only key, never the operator.
        crate::onboard::proposer_key::mark_approved(dir.path(), 1, safe, shown.address()).unwrap();
        let (sender, key) = checkout_proposer(dir.path(), 1, safe, Some(operator));
        assert_eq!(sender, Some(shown.address()));
        assert_eq!(key.map(|k| k.address()), Some(shown.address()));
        // Even with no operator signer configured, the key proposes.
        let (sender, _) = checkout_proposer(dir.path(), 1, safe, None);
        assert_eq!(sender, Some(shown.address()));
        // Another Safe's key is never used.
        let (sender, key) =
            checkout_proposer(dir.path(), 1, Address::with_last_byte(5), Some(operator));
        assert_eq!(sender, Some(operator));
        assert!(key.is_none());
    }
    /// A damaged proposal key is said, typed and in plain words, not left as
    /// the generic "can't send yet".
    #[test]
    fn an_unusable_proposal_key_is_said() {
        let dir = temporary();
        let safe = Address::with_last_byte(1);
        assert!(
            !proposal_key_unusable(dir.path(), 1, safe),
            "no key is not damaged"
        );
        let shown = crate::onboard::proposer_key::load_or_create(dir.path(), 1, safe).unwrap();
        crate::onboard::proposer_key::mark_approved(dir.path(), 1, safe, shown.address()).unwrap();
        assert!(!proposal_key_unusable(dir.path(), 1, safe));
        let damaged = Address::with_last_byte(2);
        let file = crate::onboard::proposer_key::path(dir.path(), 1, damaged);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        crate::perms::write_private(&file, b"not a key").unwrap();
        assert!(proposal_key_unusable(dir.path(), 1, damaged));
        let f = fixture();
        let v = with_proposal_key_state(view(&f, None, Remote::Absent, "unregistered"), true);
        assert_eq!(v["proposal_key"], "unusable");
        assert_eq!(v["can_propose_reason"], KEY_UNUSABLE_WORDS);
        let v = with_proposal_key_state(view(&f, None, Remote::Absent, "unregistered"), false);
        assert!(v["proposal_key"].is_null());
        assert_eq!(v["can_propose_reason"], NOT_REGISTERED_WORDS);
    }

    /// Both post-await guards choose the proposer again, so a key replaced or no
    /// longer approved meanwhile never signs.
    #[test]
    fn the_proposer_is_chosen_again_after_every_await() {
        let src = include_str!("checkout_proposal.rs");
        let body = &src[src.find("async fn propose_checkout_exact").unwrap()..];
        let body = &body[..body.find("\nuse super::finalize_setup").unwrap()];
        assert_eq!(
            body.matches("still != Some(sender)").count(),
            2,
            "both guards"
        );
    }

    /// A network with no Safe app queue says why, in plain words, and its next
    /// names the export read; a sendable change is not told to review again.
    #[test]
    fn a_change_that_cannot_be_sent_says_why_and_names_the_export() {
        let mut f = fixture();
        f.scope.expected_chain_id = 424_242;
        let v = view(&f, None, Remote::Unknown, "unknown");
        assert_eq!(v["can_propose"], false);
        assert_eq!(v["transport"], "owner_export");
        assert_eq!(v["can_propose_reason"], NO_QUEUE_WORDS);
        assert!(
            v["next"].as_str().unwrap().contains("get_checkout_export"),
            "{v}"
        );
        assert!(!v["next"].as_str().unwrap().contains("Review the exact"));

        // A network with a queue, the key not registered yet.
        let f = fixture();
        let v = view(&f, None, Remote::Absent, "unregistered");
        assert_eq!(v["can_propose_reason"], NOT_REGISTERED_WORDS);
        assert!(v["next"].as_str().unwrap().contains("get_checkout_export"));
        let v = view(&f, None, Remote::Unknown, "registered");
        assert_eq!(v["can_propose_reason"], QUEUE_UNREAD_WORDS);

        // Sendable: no reason, and the next does not repeat the review.
        let v = view(&f, None, Remote::Absent, "registered");
        assert_eq!(v["can_propose"], true);
        assert!(v["can_propose_reason"].is_null());
        assert_eq!(v["transport"], "safe_service");
        assert_eq!(v["next"], PROPOSE_STEP);
        assert!(!v["next"].as_str().unwrap().contains("Review"));

        // Expired: it can no longer be exported either.
        let mut f = fixture();
        f.expires_at = 1;
        let v = view(&f, None, Remote::Absent, "registered");
        assert_eq!(v["can_propose_reason"], EXPIRED_WORDS);
    }
    fn attempt(f: &Frozen, host: &str) -> Attempt {
        Attempt {
            schema_version: 1,
            scope: f.scope.clone(),
            checkout_id: f.id,
            safe_tx_hash: f.safe_tx_hash,
            preimage: f.preimage.clone(),
            sender: Address::with_last_byte(5),
            service_host: host.into(),
            created_at: 0,
            status: Status::Unknown,
        }
    }
    fn remote(f: &Frozen) -> Value {
        let tx = batch_show::safe_tx(&f.preimage).unwrap();
        json!({"safe":f.scope.expected_safe,"safeTxHash":f.safe_tx_hash,"to":tx.to,"value":tx.value.to_string(),"data":format!("0x{}",hex::encode(&tx.data)),"operation":tx.operation,"nonce":tx.nonce.to_string(),"safeTxGas":"0","baseGas":"0","gasPrice":"0","gasToken":null,"refundReceiver":null})
    }
    async fn server(
        reply: Value,
        status: u16,
    ) -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
        let (listener, host) = service_reads::loopback_service().await;
        let writes = Arc::new(AtomicUsize::new(0));
        let handler = {
            let writes = writes.clone();
            move |method: axum::http::Method| {
                let reply = reply.clone();
                let writes = writes.clone();
                async move {
                    if method == axum::http::Method::POST {
                        writes.fetch_add(1, Ordering::SeqCst);
                    }
                    (
                        axum::http::StatusCode::from_u16(status).unwrap(),
                        axum::Json(reply),
                    )
                }
            }
        };
        let task = tokio::spawn(async move {
            axum::serve(listener, axum::Router::new().fallback(handler))
                .await
                .unwrap()
        });
        (host, writes, task)
    }
    /// Approvals count only on this exact transaction's row; a busy or unclear
    /// service is "unreadable" with a reason, a missing row is "not applicable",
    /// and neither ever claims ready_to_run.
    #[test]
    fn approvals_come_from_the_exact_row_and_unknown_is_never_ready() {
        use super::journal::{Approvals, classify_approvals};
        let f = fixture();
        let one = Address::with_last_byte(3);
        let two = Address::with_last_byte(6);
        let mut row = remote(&f);
        // The threshold is the Safe's (from its details), never the row's.
        row["confirmationsRequired"] = json!(5);
        row["confirmations"] = json!([{"owner": one, "signature": "0x"}]);
        let read = |row: &Value, status: u16| {
            classify_approvals(
                status,
                &row.to_string(),
                &f.preimage,
                f.safe_tx_hash,
                Some(2),
            )
        };
        assert_eq!(
            read(&row, 200),
            Approvals::Read {
                have: 1,
                need: 2,
                signed_by: vec![one]
            }
        );
        let (approvals, ready, why) = read(&row, 200).wire();
        assert_eq!(approvals, json!({"have":1,"need":2,"signed_by":[one]}));
        assert_eq!(ready, json!(false));
        assert_eq!(why, Value::Null);
        row["confirmations"] = json!([{"owner": one}, {"owner": two}, {"owner": one}]);
        let (approvals, ready, _) = read(&row, 200).wire();
        assert_eq!(approvals["have"], 2, "each wallet counts once");
        assert_eq!(ready, json!(true));
        // Not applicable: no row (download path). Nothing unreadable.
        assert_eq!(
            read(&row, 404).wire(),
            (Value::Null, Value::Null, Value::Null)
        );
        // A monthly quota is not "check again in a minute".
        assert_eq!(
            classify_approvals(
                429,
                "Monthly quota exceeded",
                &f.preimage,
                f.safe_tx_hash,
                Some(2)
            ),
            Approvals::Unreadable(super::journal::APPROVALS_QUOTA)
        );
        // Unreadable: busy, server error, another transaction, bad counts.
        let mut other = row.clone();
        other["nonce"] = json!("99");
        let mut unclear = row.clone();
        unclear["confirmations"] = json!("many");
        for (r, status) in [(&row, 429), (&row, 500), (&other, 200), (&unclear, 200)] {
            let (approvals, ready, why) = read(r, status).wire();
            assert_eq!((approvals, ready), (Value::Null, Value::Null), "{status}");
            let why = why.as_str().unwrap().to_lowercase();
            // The user's own signers are "approval keys".
            assert!(why.contains("your approval keys"), "{why}");
            assert!(!why.contains("owner") && !why.contains("http"), "{why}");
        }
    }
    /// Agents relay `next`; it never implies other people sign.
    #[test]
    fn next_says_your_wallets_never_owner_signatures() {
        let f = fixture();
        for (attempt, remote) in [
            (None, Remote::Found),
            (Some(attempt(&f, "h")), Remote::Absent),
            (None, Remote::Absent),
        ] {
            let next = view(&f, attempt.as_ref(), remote, "registered")["next"]
                .as_str()
                .unwrap()
                .to_owned();
            let lower = next.to_lowercase();
            assert!(!lower.contains("owner signatures"), "{next}");
            assert!(!lower.contains("co-owner"), "{next}");
        }
        let next = view(&f, None, Remote::Found, "registered")["next"].clone();
        assert!(next.as_str().unwrap().contains("your wallets"), "{next}");
    }
    #[test]
    fn exact_remote_receipt_binds_every_safe_transaction_field() {
        let f = fixture();
        let v = remote(&f);
        assert_eq!(
            classify_remote(200, &v.to_string(), &f.preimage, f.safe_tx_hash),
            Remote::Found
        );
        for key in [
            "safe",
            "safeTxHash",
            "to",
            "value",
            "data",
            "operation",
            "nonce",
            "safeTxGas",
            "baseGas",
            "gasPrice",
            "gasToken",
            "refundReceiver",
        ] {
            let mut wrong = v.clone();
            wrong[key] = json!("wrong");
            assert_eq!(
                classify_remote(200, &wrong.to_string(), &f.preimage, f.safe_tx_hash),
                Remote::Unknown,
                "{key}"
            );
        }
        assert_eq!(
            classify_remote(429, "quota", &f.preimage, f.safe_tx_hash),
            Remote::Unknown
        );
        assert_eq!(
            classify_remote(404, "{}", &f.preimage, f.safe_tx_hash),
            Remote::Absent
        );
    }
    #[test]
    fn registration_is_never_inferred_from_another_safe_or_owner() {
        let f = fixture();
        let sender = Address::with_last_byte(5);
        let owner = f.module_assertions.before.state.owners[0];
        let v = json!({"results":[{"safe":f.scope.expected_safe,"delegate":sender,"delegator":owner}],"count":1,"next":null});
        assert_eq!(
            registration(200, &v.to_string(), &f.scope, sender, &[owner]),
            "registered"
        );
        for key in ["safe", "delegate", "delegator"] {
            let mut wrong = v.clone();
            wrong["results"][0][key] = json!(Address::repeat_byte(9));
            assert_eq!(
                registration(200, &wrong.to_string(), &f.scope, sender, &[owner]),
                "unknown"
            );
        }
        assert_eq!(
            registration(
                200,
                r#"{"results":[],"count":0,"next":null}"#,
                &f.scope,
                sender,
                &[owner]
            ),
            "absent"
        );
        assert_eq!(
            registration(
                200,
                r#"{"results":[],"count":1}"#,
                &f.scope,
                sender,
                &[owner]
            ),
            "unknown"
        );
        assert_eq!(
            registration(503, "unavailable", &f.scope, sender, &[owner]),
            "unknown"
        );
    }
    #[test]
    fn durable_unknown_survives_reload_and_same_digest_new_review_id() {
        let dir = temporary();
        let f = fixture();
        let a = attempt(&f, "https://api.safe.global");
        assert!(read_attempt(dir.path(), &f).unwrap().is_none());
        assert!(!dir.path().join("checkout-proposals").exists());
        persist_attempt(dir.path(), &a, true).unwrap();
        assert!(persist_attempt(dir.path(), &a, true).is_err());
        let recovered = read_attempt(dir.path(), &f).unwrap().unwrap();
        assert_eq!(recovered.status, Status::Unknown);
        let mut newer = f.clone();
        newer.id = B256::repeat_byte(8);
        assert_eq!(
            read_attempt(dir.path(), &newer)
                .unwrap()
                .unwrap()
                .checkout_id,
            f.id
        );
        assert!(
            !view(&newer, Some(&recovered), Remote::Absent, "registered")["can_propose"]
                .as_bool()
                .unwrap()
        );
    }
    #[test]
    fn explicit_retry_requires_original_definitively_refused_attempt() {
        let f = fixture();
        let mut a = attempt(&f, "https://api.safe.global");
        for state in [Status::Unknown, Status::Proposed] {
            a.status = state;
            assert_eq!(
                view(&f, Some(&a), Remote::Absent, "registered")["can_retry"],
                false
            );
        }
        a.status = Status::Refused;
        assert_eq!(
            view(&f, Some(&a), Remote::Absent, "registered")["can_retry"],
            true
        );
        for remote in [Remote::Unknown, Remote::Found] {
            assert_eq!(view(&f, Some(&a), remote, "registered")["can_retry"], false);
        }
        for registration in ["unknown", "absent"] {
            assert_eq!(
                view(&f, Some(&a), Remote::Absent, registration)["can_retry"],
                false
            );
        }
        let mut changed = f.clone();
        changed.id = B256::repeat_byte(8);
        assert_eq!(
            view(&changed, Some(&a), Remote::Absent, "registered")["can_retry"],
            false
        );
        changed = f.clone();
        changed.expires_at = 0;
        assert_eq!(
            view(&changed, Some(&a), Remote::Absent, "registered")["can_retry"],
            false
        );
        let dir = temporary();
        persist_attempt(dir.path(), &a, true).unwrap();
        a.status = Status::Unknown;
        persist_attempt(dir.path(), &a, false).unwrap();
        assert_eq!(
            read_attempt(dir.path(), &f).unwrap().unwrap().status,
            Status::Unknown
        );
        changed = f.clone();
        changed.scope.safe = "same-safe-renamed".into();
        assert!(read_attempt(dir.path(), &changed).is_err());
    }
    #[test]
    fn refusal_retry_uses_existing_classifier_but_never_timeout_or_server_error() {
        let unknown_safe = r#"{"detail":"Safe 0x11 does not exist on the selected chain"}"#;
        for status in [408, 425, 429, 500, 503] {
            assert!(matches!(
                classified_post(status, unknown_safe),
                propose::ProposalOutcome::Unreachable(_)
            ));
        }
        assert!(matches!(
            classified_post(422, r#"{"detail":"Signer is not an owner or delegate"}"#),
            propose::ProposalOutcome::Refused(_)
        ));
        assert!(matches!(
            classified_post(422, unknown_safe),
            propose::ProposalOutcome::NotIndexedYet(_)
        ));
        assert!(matches!(
            classified_post(201, "{}"),
            propose::ProposalOutcome::Proposed
        ));
    }
    #[test]
    fn corrupt_or_cross_scope_journal_never_becomes_absent() {
        let dir = temporary();
        let f = fixture();
        let a = attempt(&f, "https://api.safe.global");
        persist_attempt(dir.path(), &a, true).unwrap();
        let path = attempt_path(dir.path(), &f.scope, f.safe_tx_hash).unwrap();
        let mut wrong = a.clone();
        wrong.scope.expected_safe = Address::repeat_byte(9);
        std::fs::write(&path, serde_json::to_vec(&wrong).unwrap()).unwrap();
        assert!(read_attempt(dir.path(), &f).is_err());
        std::fs::write(&path, b"partial").unwrap();
        assert!(read_attempt(dir.path(), &f).is_err());
        let mut other = f.clone();
        other.scope.safe = "other".into();
        other.scope.expected_safe = Address::repeat_byte(9);
        assert!(read_attempt(dir.path(), &other).unwrap().is_none());
        #[cfg(unix)]
        {
            std::fs::remove_file(&path).unwrap();
            std::os::unix::fs::symlink(dir.path().join("missing"), &path).unwrap();
            assert!(read_attempt(dir.path(), &f).is_err());
        }
    }
    #[tokio::test]
    async fn actual_lookup_reads_exact_digest_and_never_posts_on_unknown_recovery() {
        let dir = temporary();
        let f = fixture();
        let (host, writes, task) = server(remote(&f), 200).await;
        let transport = Transport {
            host: host.clone(),
            http: service_reads::Client::for_state(dir.path()),
            fault: Default::default(),
        };
        let a = attempt(&f, &host);
        persist_attempt(dir.path(), &a, true).unwrap();
        let before =
            std::fs::read(attempt_path(dir.path(), &f.scope, f.safe_tx_hash).unwrap()).unwrap();
        for _ in 0..2 {
            let recovered = read_attempt(dir.path(), &f).unwrap().unwrap();
            let status = view(
                &f,
                Some(&recovered),
                transport.lookup(&f.preimage, f.safe_tx_hash).await,
                "registered",
            );
            assert_eq!(status["proposal_status"], "proposed");
            assert_eq!(status["execution_confirmed"], false);
        }
        assert_eq!(writes.load(Ordering::SeqCst), 0);
        assert_eq!(
            std::fs::read(attempt_path(dir.path(), &f.scope, f.safe_tx_hash).unwrap()).unwrap(),
            before
        );
        task.abort();
    }
    #[tokio::test]
    async fn actual_lookup_wrong_safe_and_unavailable_do_not_confirm_or_repost() {
        let dir = temporary();
        let f = fixture();
        let mut wrong = remote(&f);
        wrong["safe"] = json!(Address::repeat_byte(9));
        for (reply, http_status) in [
            (wrong, 200),
            (json!({}), 404),
            (json!({"error":"unavailable"}), 503),
        ] {
            let (host, writes, task) = server(reply, http_status).await;
            let transport = Transport {
                host: host.clone(),
                http: service_reads::Client::for_state(dir.path()),
                fault: Default::default(),
            };
            let status = view(
                &f,
                Some(&attempt(&f, &host)),
                transport.lookup(&f.preimage, f.safe_tx_hash).await,
                "registered",
            );
            assert_eq!(status["proposal_status"], "unknown");
            assert_eq!(status["can_propose"], false);
            assert_eq!(writes.load(Ordering::SeqCst), 0);
            task.abort();
        }
    }
    #[tokio::test]
    async fn actual_unknown_post_has_one_request_and_only_query_recovery() {
        let dir = temporary();
        let f = fixture();
        let (host, writes, task) = server(json!({"error":"outcome unknown"}), 503).await;
        let transport = Transport {
            host: host.clone(),
            http: service_reads::Client::for_state(dir.path()),
            fault: Default::default(),
        };
        let a = attempt(&f, &host);
        persist_attempt(dir.path(), &a, true).unwrap();
        let tx = batch_show::safe_tx(&f.preimage).unwrap();
        // Fake signature bytes, sent ONLY to this test's loopback server.
        let proposal = propose::proposal_for(
            f.scope.expected_safe,
            f.scope.expected_chain_id,
            &tx,
            "0xfixture-not-a-signature".into(),
        );
        assert!(matches!(
            transport
                .post(f.scope.expected_chain_id, f.scope.expected_safe, &proposal)
                .await,
            propose::ProposalOutcome::Unreachable(_)
        ));
        for _ in 0..2 {
            let saved = read_attempt(dir.path(), &f).unwrap().unwrap();
            assert_eq!(
                view(
                    &f,
                    Some(&saved),
                    transport.lookup(&f.preimage, f.safe_tx_hash).await,
                    "registered"
                )["proposal_status"],
                "unknown"
            );
        }
        assert_eq!(writes.load(Ordering::SeqCst), 1);
        task.abort();
    }
    fn freeze_fixture(svc: &Service) -> Frozen {
        freeze_fixture_with_root(svc, None)
    }
    fn freeze_fixture_with_root(svc: &Service, root: Option<B256>) -> Frozen {
        let mut f = fixture();
        let ctx = svc.pipeline();
        let draft = crate::owner::checkout_drafts::load(&ctx, &f.scope).unwrap();
        f.capture.sources = checkout_review::sources(&ctx, &f.scope).unwrap();
        let (batch, calls) = crate::owner_tx::build_batch(
            "fixture",
            "test-only",
            1,
            f.scope.expected_safe,
            0,
            &[crate::owner_tx::OwnerCall {
                to: f.scope.module,
                sig: "setMaxSwapLossBps(uint256)".into(),
                args: vec!["100".into()],
                summary: "fixture".into(),
            }],
        )
        .unwrap();
        let proof=serde_json::from_value(json!({"batch_hash":hash(&batch),"postconditions_hash":hash(&f.module_assertions),"root":root})).unwrap();
        // Read/recovery fixture only: this synthetic proof is never submitted.
        checkout_review::freeze(
            &ctx,
            draft,
            f.capture,
            &batch,
            calls,
            vec![crate::owner_tx::OwnerCall {
                to: f.scope.module,
                sig: "setMaxSwapLossBps(uint256)".into(),
                args: vec!["100".into()],
                summary: "fixture".into(),
            }],
            f.module_assertions,
            proof,
            root,
            None,
            None,
            None,
        )
        .unwrap()
    }
    /// A prepared, sent review is waiting in Needs you, Activity and the
    /// pending list; once it ran (finalize, or a confirmed execution seen by a
    /// status read) all three clear, before close_checkout consumes its items.
    #[tokio::test]
    async fn a_sent_checkout_waits_until_it_runs_then_clears() {
        use crate::owner::pending_changes as pc;
        let dir = temporary();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let ctx = svc.pipeline();
        let scope = fixture().scope;
        crate::owner::checkout_drafts::add(
            &ctx,
            &scope,
            0,
            crate::owner::checkout_drafts::Intent::PermissionRoot {
                gas_top_up_revision: None,
                erc20_allowlist_revision: None,
                package_ids: vec!["test/package".into()],
                perp_market_revision: None,
                module_cooldown_seconds: None,
                remove_package_ids: None,
                update: None,
                confirm_positions_with_value: None,
                confirm_changed_positions: None,
            },
        )
        .unwrap();
        let frozen = freeze_fixture(&svc);
        persist_attempt(dir.path(), &attempt(&frozen, "h"), true).unwrap();
        let status = |f: &Frozen| svc.checkout_local_proposal_status(f);
        let (open, _) = pc::checkouts(&ctx, status);
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].review_id, Some(format!("{:#x}", frozen.id)));
        assert_eq!(open[0].proposal_status, Some("unknown"));
        assert!(pc::waiting_entry(&open[0]).is_some());
        assert_eq!(pc::needs_items(&ctx, 0).len(), 1);
        assert_eq!(pc::read(&ctx, 0, status).unwrap().total, 1);

        pc::mark_executed(dir.path(), &scope, frozen.id).unwrap();
        let (open, _) = pc::checkouts(&ctx, status);
        assert!(open.is_empty(), "{open:?}");
        assert!(pc::needs_items(&ctx, 0).is_empty());
        assert_eq!(pc::read(&ctx, 0, status).unwrap().total, 0);
    }
    /// A permissions checkout that ran but isn't finished stays in the pending
    /// list as `executed: true` ("Finishing"), outside the badge, Needs you and
    /// Activity; finalize's completion clears it.
    #[tokio::test]
    async fn a_run_permissions_checkout_shows_as_finishing_until_done() {
        use crate::owner::pending_changes as pc;
        let dir = temporary();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let ctx = svc.pipeline();
        let scope = fixture().scope;
        crate::owner::checkout_drafts::add(
            &ctx,
            &scope,
            0,
            crate::owner::checkout_drafts::Intent::PermissionRoot {
                gas_top_up_revision: None,
                erc20_allowlist_revision: None,
                package_ids: vec!["test/package".into()],
                perp_market_revision: None,
                module_cooldown_seconds: None,
                remove_package_ids: None,
                update: None,
                confirm_positions_with_value: None,
                confirm_changed_positions: None,
            },
        )
        .unwrap();
        let frozen = freeze_fixture_with_root(&svc, Some(B256::repeat_byte(4)));
        persist_attempt(dir.path(), &attempt(&frozen, "h"), true).unwrap();
        let status = |f: &Frozen| svc.checkout_local_proposal_status(f);
        pc::mark_executed(dir.path(), &scope, frozen.id).unwrap();
        let (open, _) = pc::checkouts(&ctx, status);
        assert_eq!(open.len(), 1, "{open:?}");
        assert!(open[0].executed);
        assert_eq!(open[0].review_id, Some(format!("{:#x}", frozen.id)));
        assert_eq!(open[0].items.len(), 1);
        assert!(pc::waiting_entry(&open[0]).is_none());
        assert!(pc::needs_items(&ctx, 0).is_empty());
        let read = pc::read(&ctx, 0, status).unwrap();
        assert_eq!(read.total, 0);
        assert_eq!(
            serde_json::to_value(&read).unwrap()["checkouts"][0]["executed"],
            true
        );
        pc::mark_done(dir.path(), &scope, frozen.id).unwrap();
        assert!(pc::checkouts(&ctx, status).0.is_empty());
    }
    #[tokio::test]
    async fn service_same_safe_reload_recovers_unknown_without_signature_or_post() {
        let dir = temporary();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let frozen = freeze_fixture(&svc);
        let (host, writes, task) = server(remote(&frozen), 200).await;
        persist_attempt(dir.path(), &attempt(&frozen, &host), true).unwrap();
        let reloaded = Service::new(svc.settings()).await.unwrap();
        let value = reloaded
            .checkout_proposal_observe(&frozen.scope, frozen.id, Transport::at(host, dir.path()))
            .await
            .unwrap();
        assert_eq!(value["proposal_status"], "proposed");
        assert_eq!(value["safe_tx_hash"], json!(frozen.safe_tx_hash));
        assert_eq!(writes.load(Ordering::SeqCst), 0);
        let mut wrong = frozen.scope.clone();
        wrong.safe = "another-safe".into();
        wrong.expected_safe = Address::repeat_byte(9);
        assert!(
            reloaded
                .checkout_proposal_capability(&wrong, frozen.id)
                .await
                .is_err()
        );
        assert!(
            reloaded
                .propose_checkout_exact(&wrong, frozen.id)
                .await
                .is_err()
        );
        task.abort();
    }

    use super::super::finalize_setup::{ReviewedKind, ReviewedTarget};
    use super::super::proposal_journal::{self as journal, ReviewedAttempt};
    use crate::onboard::proposer::DelegatePresence;
    use alloy::primitives::U256;

    fn reviewed_target() -> ReviewedTarget {
        let preimage = batch_show::BatchPreimage {
            safe: Address::with_last_byte(1),
            chain_id: 1,
            nonce: 4,
            calls: vec![batch_show::ShownCall {
                value: U256::ZERO,
                to: Address::with_last_byte(2),
                data: "0x12345678".into(),
            }],
            value_route: false,
        };
        ReviewedTarget {
            machine: "demo".into(),
            chain: "mainnet".into(),
            chain_id: 1,
            safe: preimage.safe,
            safe_tx_hash: batch_show::digest(&preimage).unwrap(),
            preimage,
            kind: ReviewedKind::RootUpdate,
            tx_builder_json: Some("{\"transactions\":[]}".into()),
            from_block: 1,
            settings: Value::Null,
        }
    }
    fn found(t: &ReviewedTarget) -> Value {
        let tx = batch_show::safe_tx(&t.preimage).unwrap();
        json!({"safe":t.safe,"safeTxHash":t.safe_tx_hash,"to":tx.to,"value":tx.value.to_string(),
            "data":format!("0x{}",hex::encode(&tx.data)),"operation":tx.operation,"nonce":tx.nonce.to_string(),
            "safeTxGas":"0","baseGas":"0","gasPrice":"0","gasToken":null,"refundReceiver":null})
    }
    fn executed(t: &ReviewedTarget, successful: bool) -> Value {
        let mut v = found(t);
        v["txHash"] = json!(B256::repeat_byte(0x55));
        v["failed"] = json!(!successful);
        v
    }
    #[derive(Clone)]
    struct Script {
        lookup: (u16, Value),
        lookup_after_post: Option<(u16, Value)>,
        /// Lookups after the first post-POST one, in order; the last repeats.
        lookup_later: Vec<(u16, Value)>,
        queue: (u16, Value),
        post: (u16, Value),
    }
    fn healthy(t: &ReviewedTarget) -> Script {
        Script {
            lookup: (404, json!({})),
            // An accepted POST is read back; a healthy service then holds
            // exactly the reviewed transaction.
            lookup_after_post: Some((200, found(t))),
            lookup_later: Vec::new(),
            queue: (200, json!({"count":0,"next":null,"results":[]})),
            post: (201, json!({})),
        }
    }
    async fn scripted(script: Script) -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
        let (listener, host) = service_reads::loopback_service().await;
        let posts = Arc::new(AtomicUsize::new(0));
        let after = Arc::new(AtomicUsize::new(0));
        let handler = {
            let posts = posts.clone();
            move |method: axum::http::Method, uri: axum::http::Uri| {
                let script = script.clone();
                let posts = posts.clone();
                let after = after.clone();
                async move {
                    let path = uri.path().to_string();
                    let (status, body) = if method == axum::http::Method::POST {
                        posts.fetch_add(1, Ordering::SeqCst);
                        script.post
                    } else if path.contains("/queue/api/v1/safes/")
                        && path.ends_with("/multisig-transactions")
                    {
                        script.queue
                    } else if path.contains("/queue/api/v1/multisig-transactions/") {
                        match (&script.lookup_after_post, posts.load(Ordering::SeqCst)) {
                            (Some(first), n) if n > 0 => {
                                let i = after.fetch_add(1, Ordering::SeqCst);
                                match script.lookup_later.len() {
                                    0 => first.clone(),
                                    _ if i == 0 => first.clone(),
                                    len => script.lookup_later[(i - 1).min(len - 1)].clone(),
                                }
                            }
                            _ => script.lookup,
                        }
                    } else {
                        // Only the Safe-details read stays on the Transaction Service:
                        // indexed, with its threshold. Any other path is a regression.
                        assert!(
                            path.starts_with("/tx-service/") && path.ends_with('/'),
                            "unexpected Safe service path {path}"
                        );
                        (200, json!({"address":"indexed","threshold":1}))
                    };
                    (
                        axum::http::StatusCode::from_u16(status).unwrap(),
                        axum::Json(body),
                    )
                }
            }
        };
        let task = tokio::spawn(async move {
            axum::serve(listener, axum::Router::new().fallback(handler))
                .await
                .unwrap()
        });
        (host, posts, task)
    }
    async fn run(
        dir: &Path,
        host: &str,
        t: &ReviewedTarget,
        live_nonce: u64,
        delegate: DelegatePresence,
    ) -> Value {
        run_with(
            dir,
            host,
            t,
            live_nonce,
            std::future::ready(PastNonce::Unknown),
            std::future::ready(delegate),
        )
        .await
    }
    async fn run_past(
        dir: &Path,
        host: &str,
        t: &ReviewedTarget,
        live_nonce: u64,
        past: PastNonce,
    ) -> Value {
        run_with(
            dir,
            host,
            t,
            live_nonce,
            std::future::ready(past),
            std::future::ready(DelegatePresence::Registered),
        )
        .await
    }
    async fn run_with(
        dir: &Path,
        host: &str,
        t: &ReviewedTarget,
        live_nonce: u64,
        past: impl std::future::Future<Output = PastNonce>,
        delegate: impl std::future::Future<Output = DelegatePresence>,
    ) -> Value {
        // Every call is a new tool call: no read answered before it.
        service_reads::forget_cached_reads_for(host);
        let transport = Transport {
            host: host.into(),
            http: service_reads::Client::for_state(dir),
            fault: Default::default(),
        };
        // Test-only key, sent only to this test's loopback server.
        let signer = alloy::signers::local::PrivateKeySigner::random();
        match preflight_reviewed(dir, &transport, t, live_nonce, past, delegate)
            .await
            .unwrap()
        {
            Preflight::Done(v) => v,
            Preflight::Ready { previous } => {
                sign_and_post_reviewed(dir, &transport, t, previous, &signer)
                    .await
                    .unwrap()
            }
        }
    }
    mod queue_readback {
        include!("checkout_proposal_queue_tests.rs");
    }

    fn journal_status(dir: &Path, t: &ReviewedTarget) -> Option<journal::Status> {
        journal::read_reviewed_attempt(dir, &t.preimage, t.safe_tx_hash)
            .unwrap()
            .map(|a: ReviewedAttempt| a.status)
    }

    #[tokio::test]
    async fn reviewed_happy_path_posts_once_and_records_proposed() {
        let dir = temporary();
        let t = reviewed_target();
        let (host, posts, task) = scripted(healthy(&t)).await;
        let v = run(dir.path(), &host, &t, 4, DelegatePresence::Registered).await;
        assert_eq!(v["outcome"], "proposed", "{v}");
        assert_eq!(v["export_allowed"], false);
        assert!(v.get("tx_builder_json").is_none_or(Value::is_null));
        assert_eq!(posts.load(Ordering::SeqCst), 1);
        assert_eq!(
            journal_status(dir.path(), &t),
            Some(journal::Status::Proposed)
        );
        let summary = v["owner_summary"].as_str().unwrap();
        assert!(
            !summary.contains("0x") && !summary.to_lowercase().contains("block"),
            "{summary}"
        );
        task.abort();
    }

    #[tokio::test]
    async fn reviewed_unknown_post_then_lookup_found_is_proposed_without_a_second_post() {
        let dir = temporary();
        let t = reviewed_target();
        let mut s = healthy(&t);
        s.post = (503, json!({"error":"upstream"}));
        s.lookup_after_post = Some((200, found(&t)));
        let (host, posts, task) = scripted(s).await;
        let v = run(dir.path(), &host, &t, 4, DelegatePresence::Registered).await;
        assert_eq!(v["outcome"], "proposed", "{v}");
        let again = run(dir.path(), &host, &t, 4, DelegatePresence::Registered).await;
        assert_eq!(again["reason_code"], "already_proposed", "{again}");
        assert_eq!(posts.load(Ordering::SeqCst), 1);
        task.abort();
    }

    #[tokio::test]
    async fn reviewed_unknown_post_then_lookup_429_waits_and_never_exports() {
        let dir = temporary();
        let t = reviewed_target();
        let mut s = healthy(&t);
        s.post = (503, json!({"error":"upstream"}));
        s.lookup_after_post = Some((429, json!({"detail":"slow down"})));
        let (host, posts, task) = scripted(s).await;
        let v = run(dir.path(), &host, &t, 4, DelegatePresence::Registered).await;
        assert_eq!(v["outcome"], "unknown", "{v}");
        assert_eq!(v["export_allowed"], false);
        assert_eq!(
            journal_status(dir.path(), &t),
            Some(journal::Status::Unknown)
        );
        // Next call: the lookup is still rate limited, so it waits, sends
        // nothing and still offers no export.
        let again = run(dir.path(), &host, &t, 4, DelegatePresence::Registered).await;
        assert_eq!(
            (again["outcome"].as_str(), again["export_allowed"].as_bool()),
            (Some("wait"), Some(false)),
            "{again}"
        );
        assert_eq!(posts.load(Ordering::SeqCst), 1);
        task.abort();
    }

    #[tokio::test]
    async fn reviewed_rate_limited_post_then_lookup_404_offers_export_once() {
        let dir = temporary();
        let t = reviewed_target();
        let mut s = healthy(&t);
        s.post = (429, json!({"detail":"Request was throttled"}));
        s.lookup_after_post = Some((404, json!({})));
        let (host, posts, task) = scripted(s).await;
        let v = run(dir.path(), &host, &t, 4, DelegatePresence::Registered).await;
        assert_eq!(v["outcome"], "refused", "{v}");
        assert_eq!(v["export_allowed"], true);
        assert_eq!(
            journal_status(dir.path(), &t),
            Some(journal::Status::Refused)
        );
        assert_eq!(v["tx_builder_json"], "{\"transactions\":[]}");
        assert!(
            v["owner_summary"]
                .as_str()
                .unwrap()
                .contains("don’t import"),
            "{v}"
        );
        assert_eq!(posts.load(Ordering::SeqCst), 1);
        task.abort();
    }

    #[tokio::test]
    async fn reviewed_server_error_then_lookup_404_stays_unknown_without_export() {
        let dir = temporary();
        let t = reviewed_target();
        let mut s = healthy(&t);
        s.post = (503, json!({"error":"upstream"}));
        s.lookup_after_post = Some((404, json!({})));
        let (host, posts, task) = scripted(s).await;
        let v = run(dir.path(), &host, &t, 4, DelegatePresence::Registered).await;
        assert_eq!(
            (v["outcome"].as_str(), v["export_allowed"].as_bool()),
            (Some("unknown"), Some(false)),
            "{v}"
        );
        // A later call with the proposer gone must not export either: the journal is unknown.
        let again = run(dir.path(), &host, &t, 4, DelegatePresence::Absent).await;
        assert_eq!(again["export_allowed"], false, "{again}");
        assert_eq!(posts.load(Ordering::SeqCst), 1);
        task.abort();
    }

    #[tokio::test]
    async fn reviewed_missing_proposer_refuses_without_signing_and_offers_export() {
        let dir = temporary();
        let t = reviewed_target();
        let (host, posts, task) = scripted(healthy(&t)).await;
        let v = run(dir.path(), &host, &t, 4, DelegatePresence::Absent).await;
        assert_eq!(
            (v["outcome"].as_str(), v["reason_code"].as_str()),
            (Some("refused"), Some("proposer_missing"))
        );
        assert_eq!(v["export_allowed"], true);
        assert_eq!(posts.load(Ordering::SeqCst), 0);
        assert_eq!(journal_status(dir.path(), &t), None);
        task.abort();
    }

    #[tokio::test]
    async fn reviewed_occupied_queue_refuses_and_never_exports() {
        let dir = temporary();
        let t = reviewed_target();
        let mut s = healthy(&t);
        s.queue = (
            200,
            json!({"count":1,"next":null,"results":[{"nonce":"4","safeTxHash":B256::repeat_byte(8),"txHash":null}]}),
        );
        let (host, posts, task) = scripted(s).await;
        let v = run(dir.path(), &host, &t, 4, DelegatePresence::Registered).await;
        assert_eq!(v["reason_code"], "queue_occupied", "{v}");
        assert_eq!(v["export_allowed"], false);
        assert_eq!(posts.load(Ordering::SeqCst), 0);
        task.abort();
    }

    #[tokio::test]
    async fn reviewed_stale_nonce_refuses_and_an_earlier_pending_change_waits() {
        let dir = temporary();
        let t = reviewed_target();
        let (host, posts, task) = scripted(healthy(&t)).await;
        let v = run_past(dir.path(), &host, &t, 5, PastNonce::CannotRun).await;
        assert_eq!(v["reason_code"], "stale_nonce", "{v}");
        let v = run(dir.path(), &host, &t, 3, DelegatePresence::Registered).await;
        assert_eq!(v["reason_code"], "earlier_change_waiting", "{v}");
        assert_eq!(posts.load(Ordering::SeqCst), 0);
        task.abort();
    }

    /// A POST the service rate limited is a definite "not accepted". That fact
    /// is kept, so a later lookup that finds nothing unlocks the file, without
    /// sending again; a lookup that is limited again waits.
    /// Each reason Safe's service gives no usable answer is typed in `service_cause`, with a
    /// `next` for it; `reason_code`, `outcome` and the owner's words stay as they were.
    #[tokio::test]
    async fn a_wait_names_why_the_safe_service_did_not_answer() {
        let quota = json!({"detail":"Monthly quota exceeded"});
        for (status, body, cause) in [
            (429_u16, quota.clone(), "monthly_quota"),
            (429, json!({"detail":"slow down"}), "rate_limited"),
            (503, json!({"error":"upstream"}), "service_error"),
            (200, json!({"safeTxHash":"0x00"}), "unclear_answer"),
        ] {
            let dir = temporary();
            let t = reviewed_target();
            let mut s = healthy(&t);
            s.lookup = (status, body);
            let (host, posts, task) = scripted(s).await;
            let v = run(dir.path(), &host, &t, 4, DelegatePresence::Registered).await;
            assert_eq!(
                (v["outcome"].as_str(), v["reason_code"].as_str()),
                (Some("wait"), Some("service_busy")),
                "{cause}: {v}"
            );
            assert_eq!(v["service_cause"], cause, "{v}");
            assert_eq!(
                v["owner_summary"],
                reviewed_view(&t, "wait", "service_busy", true)["owner_summary"]
            );
            let next = v["next"].as_str().unwrap();
            assert!(next.contains("propose_reviewed_batch again"), "{next}");
            assert!(next.contains("same safe_tx_hash"), "{next}");
            // Nothing was posted, so the file is still a way on without waiting.
            assert_eq!(v["export_allowed"], true, "{v}");
            assert!(
                next.starts_with(crate::tools::queue_route::EXPORT_NEXT)
                    && next.contains("Or, to have it in the Safe app's queue instead:"),
                "{next}"
            );
            match cause {
                "monthly_quota" => {
                    assert_eq!(v["safe_api_key_used"], false, "{v}");
                    assert!(
                        next.contains("free Safe API key") && next.contains("set_safe_api_key"),
                        "{next}"
                    );
                }
                "rate_limited" => {
                    assert!(v.get("safe_api_key_used").is_none(), "{v}");
                    assert!(next.contains("limiting requests"), "{next}");
                    assert!(!next.contains("set_safe_api_key"), "{next}");
                }
                _ => {
                    assert!(next.contains("did not answer usably"), "{next}");
                    assert!(!next.contains("set_safe_api_key"), "{next}");
                }
            }
            assert_eq!(posts.load(Ordering::SeqCst), 0);
            task.abort();
        }
    }

    /// The same for the other waits: the queue read, the proposer check, an unreachable service,
    /// and a used-up quota on the person's own key.
    #[tokio::test]
    async fn the_cause_is_typed_on_every_wait_and_says_whether_a_key_was_used() {
        let dir = temporary();
        let t = reviewed_target();
        let mut s = healthy(&t);
        s.queue = (429, json!({"detail":"slow down"}));
        let (host, _posts, task) = scripted(s).await;
        let v = run(dir.path(), &host, &t, 4, DelegatePresence::Registered).await;
        assert_eq!(v["reason_code"], "queue_unknown", "{v}");
        assert_eq!(v["service_cause"], "rate_limited", "{v}");
        task.abort();
        let (host, _posts, task) = scripted(healthy(&t)).await;
        let dir = temporary();
        let v = run(
            dir.path(),
            &host,
            &t,
            4,
            DelegatePresence::Unasked(service_reads::MONTHLY_QUOTA_REASON.into()),
        )
        .await;
        assert_eq!(v["reason_code"], "proposer_unknown", "{v}");
        assert_eq!(v["service_cause"], "monthly_quota", "{v}");
        assert!(v.get("safe_api_key_used").is_none(), "{v}");
        assert!(v["next"].as_str().unwrap().contains("set_safe_api_key"));
        task.abort();
        // Nothing listens here.
        let dir = temporary();
        let v = run(
            dir.path(),
            "http://127.0.0.1:1",
            &t,
            4,
            DelegatePresence::Registered,
        )
        .await;
        assert_eq!(v["outcome"], "wait", "{v}");
        assert_eq!(v["service_cause"], "unreachable", "{v}");
        // The person's own key's account is used up: no "add a key".
        let keyed = with_service_cause(
            reviewed_view(&t, "wait", "service_busy", false),
            Some(&service_reads::quota_sentence(true)),
        );
        assert_eq!(keyed["service_cause"], "monthly_quota");
        assert_eq!(keyed["safe_api_key_used"], true);
        let next = keyed["next"].as_str().unwrap();
        assert!(
            next.contains("another key on the same account shares it"),
            "{next}"
        );
        assert!(!next.contains("set_safe_api_key"), "{next}");
        assert!(next.starts_with("The account behind"), "{next}");
        assert_eq!(keyed["reason_code"], "service_busy");
    }

    #[tokio::test]
    async fn reviewed_rate_limited_post_is_remembered_until_a_lookup_confirms_absent() {
        let dir = temporary();
        let t = reviewed_target();
        let mut s = healthy(&t);
        s.post = (429, json!({"detail":"Request was throttled"}));
        s.lookup_after_post = Some((429, json!({"detail":"slow down"})));
        s.lookup_later = vec![(429, json!({"detail":"slow down"})), (404, json!({}))];
        let (host, posts, task) = scripted(s).await;
        let v = run(dir.path(), &host, &t, 4, DelegatePresence::Registered).await;
        assert_eq!(
            (v["outcome"].as_str(), v["export_allowed"].as_bool()),
            (Some("wait"), Some(false)),
            "{v}"
        );
        let saved = journal::read_reviewed_attempt(dir.path(), &t.preimage, t.safe_tx_hash)
            .unwrap()
            .unwrap();
        assert_eq!(
            (saved.status, saved.rate_limited),
            (journal::Status::Unknown, true)
        );
        // Limited again: still locked, and it says plainly to try again.
        let again = run(dir.path(), &host, &t, 4, DelegatePresence::Registered).await;
        assert_eq!(
            (again["outcome"].as_str(), again["export_allowed"].as_bool()),
            (Some("wait"), Some(false)),
            "{again}"
        );
        assert!(
            again["next"].as_str().unwrap().contains("again later"),
            "{again}"
        );
        // Absent now: the file is offered, nothing is sent again.
        let last = run(dir.path(), &host, &t, 4, DelegatePresence::Registered).await;
        assert_eq!(
            (last["outcome"].as_str(), last["export_allowed"].as_bool()),
            (Some("refused"), Some(true)),
            "{last}"
        );
        assert_eq!(last["reason_code"], "service_busy_export");
        assert!(
            !last["owner_summary"]
                .as_str()
                .unwrap()
                .contains("check again"),
            "{last}"
        );
        assert_eq!(
            journal_status(dir.path(), &t),
            Some(journal::Status::Refused)
        );
        assert_eq!(posts.load(Ordering::SeqCst), 1);
        task.abort();
    }

    /// Once the Safe is past this change's nonce, say whether this change went
    /// through; only a change that never ran is prepared again.
    #[tokio::test]
    async fn reviewed_past_nonce_says_done_only_on_chain_evidence() {
        let dir = temporary();
        let t = reviewed_target();
        // The service may say anything here: past the nonce only the chain
        // decides. Even "executed" from the service is not enough on its own.
        let mut s = healthy(&t);
        s.lookup = (200, executed(&t, true));
        let (host, posts, task) = scripted(s).await;
        // This digest's ExecutionSuccess was observed on chain.
        let v = run_past(dir.path(), &host, &t, 5, PastNonce::Done).await;
        assert_eq!(v["reason_code"], "already_done", "{v}");
        let summary = v["owner_summary"].as_str().unwrap();
        assert!(
            !summary.contains("again") && summary.contains("already"),
            "{summary}"
        );
        assert_eq!(v["export_allowed"], false);
        // The chain proves another transaction took the nonce (or this one
        // ran and reverted): only then "prepare it again".
        let v = run_past(dir.path(), &host, &t, 5, PastNonce::CannotRun).await;
        assert_eq!(v["reason_code"], "stale_nonce", "{v}");
        assert!(
            v["owner_summary"]
                .as_str()
                .unwrap()
                .contains("Prepare it again"),
            "{v}"
        );
        // Anything else checks first: the service's word alone ...
        let v = run_past(dir.path(), &host, &t, 5, PastNonce::Unknown).await;
        assert_eq!(v["reason_code"], "stale_unchecked", "{v}");
        task.abort();
        // ... just executed but not yet indexed (absent, or found and not
        // executed), and a read error.
        for lookup in [(404, json!({})), (200, found(&t)), (503, json!({}))] {
            let mut s = healthy(&t);
            s.lookup = lookup.clone();
            let (host, _, task) = scripted(s).await;
            let v = run_past(dir.path(), &host, &t, 5, PastNonce::Unknown).await;
            assert_eq!(v["reason_code"], "stale_unchecked", "{lookup:?}: {v}");
            assert!(
                v["owner_summary"]
                    .as_str()
                    .unwrap()
                    .contains("already went through"),
                "{v}"
            );
            assert!(
                !v["owner_summary"]
                    .as_str()
                    .unwrap()
                    .contains("Prepare it again"),
                "{v}"
            );
            task.abort();
        }
        assert_eq!(posts.load(Ordering::SeqCst), 0);
    }

    /// The preimage's network must be the target's.
    #[tokio::test]
    async fn reviewed_preflight_refuses_a_preimage_for_another_network() {
        let dir = temporary();
        let mut t = reviewed_target();
        t.chain_id = 8453;
        let transport = Transport {
            host: "http://127.0.0.1:9".into(),
            http: service_reads::Client::for_state(dir.path()),
            fault: Default::default(),
        };
        assert!(
            preflight_reviewed(
                dir.path(),
                &transport,
                &t,
                4,
                std::future::ready(PastNonce::Unknown),
                std::future::ready(DelegatePresence::Registered)
            )
            .await
            .is_err()
        );
    }

    /// A wait that allows the file says so in `next`.
    #[tokio::test]
    async fn reviewed_wait_with_export_names_the_file_in_next() {
        let dir = temporary();
        let t = reviewed_target();
        let mut s = healthy(&t);
        s.queue = (503, json!({}));
        let (host, _, task) = scripted(s).await;
        let v = run(dir.path(), &host, &t, 4, DelegatePresence::Registered).await;
        assert_eq!(
            (v["outcome"].as_str(), v["export_allowed"].as_bool()),
            (Some("wait"), Some(true)),
            "{v}"
        );
        assert!(
            v["next"].as_str().unwrap().contains("tx_builder_json"),
            "{v}"
        );
        task.abort();
    }

    /// Owner words speak to "you"; never "the owners".
    #[tokio::test]
    async fn reviewed_owner_words_never_mention_other_owners() {
        let t = reviewed_target();
        for code in [
            "proposed",
            "already_proposed",
            "proposer_missing",
            "service_busy_export",
            "stale_nonce",
            "already_done",
            "stale_unchecked",
        ] {
            let v = reviewed_view(&t, "refused", code, true);
            let summary = v["owner_summary"].as_str().unwrap().to_lowercase();
            assert!(!summary.contains("owners"), "{code}: {summary}");
        }
    }

    /// The proposer check runs only once the cheaper gates passed.
    #[tokio::test]
    async fn reviewed_proposer_check_is_skipped_when_an_earlier_gate_decides() {
        let dir = temporary();
        let t = reviewed_target();
        let (host, posts, task) = scripted(healthy(&t)).await;
        let never = async { panic!("the proposer check ran before the nonce gate") };
        let v = run_with(
            dir.path(),
            &host,
            &t,
            3,
            std::future::ready(PastNonce::Unknown),
            never,
        )
        .await;
        assert_eq!(v["reason_code"], "earlier_change_waiting", "{v}");
        assert_eq!(posts.load(Ordering::SeqCst), 0);
        task.abort();
    }

    /// The file after a remembered 429 still needs a free queue at the nonce;
    /// another change waiting there keeps it locked.
    #[tokio::test]
    async fn reviewed_rate_limited_export_still_checks_the_queue() {
        let dir = temporary();
        let t = reviewed_target();
        let mut s = healthy(&t);
        s.post = (429, json!({"detail":"Request was throttled"}));
        s.lookup_after_post = Some((429, json!({"detail":"slow down"})));
        s.lookup_later = vec![(404, json!({}))];
        let (host, posts, task) = scripted(s).await;
        run(dir.path(), &host, &t, 4, DelegatePresence::Registered).await;
        task.abort();
        let mut s = healthy(&t);
        s.lookup = (404, json!({}));
        s.queue = (
            200,
            json!({"count":1,"next":null,"results":[{"nonce":"4","safeTxHash":B256::repeat_byte(8),"txHash":null}]}),
        );
        let (host2, _, task2) = scripted(s).await;
        // Same service host is required by the journal: reuse the first one's
        // address is impossible after abort, so point the journal at host2.
        let mut saved = journal::read_reviewed_attempt(dir.path(), &t.preimage, t.safe_tx_hash)
            .unwrap()
            .unwrap();
        saved.service_host = host2.clone();
        journal::persist_reviewed_attempt(dir.path(), &saved, false).unwrap();
        let v = run(dir.path(), &host2, &t, 4, DelegatePresence::Registered).await;
        assert_eq!(
            (v["reason_code"].as_str(), v["export_allowed"].as_bool()),
            (Some("queue_occupied"), Some(false)),
            "{v}"
        );
        let after = journal::read_reviewed_attempt(dir.path(), &t.preimage, t.safe_tx_hash)
            .unwrap()
            .unwrap();
        assert_eq!(
            (after.status, after.rate_limited),
            (journal::Status::Unknown, true),
            "still locked, still remembered"
        );
        assert_eq!(posts.load(Ordering::SeqCst), 1);
        task2.abort();
    }

    /// The tool's past-nonce wiring. With a chain that cannot be read, it is
    /// never "done" and never "prepare again".
    #[tokio::test]
    async fn the_past_nonce_wiring_reads_the_chain_and_fails_to_unknown() {
        let dir = temporary();
        let svc = crate::tools::tests::offline_service(dir.path()).await;
        let providers = svc.providers();
        let provider = providers.get("mainnet").unwrap();
        let t = reviewed_target();
        assert_eq!(past_nonce(provider, &[], &t).await, PastNonce::Unknown);
    }

    /// Every code `reviewed_summary` matches, read from its own source, so a
    /// new arm is scanned without being listed here.
    fn reviewed_summary_arms() -> Vec<String> {
        let src = include_str!("checkout_proposal.rs");
        let start = src.find("fn reviewed_summary(code: &str)").expect("fn");
        let body = &src[start..start + src[start..].find("\n}\n").expect("end")];
        let mut codes = Vec::new();
        for line in body.lines() {
            let line = line.trim();
            if !line.starts_with('"') || !line.contains("=>") {
                continue;
            }
            let pattern = &line[..line.find("=>").unwrap()];
            codes.extend(
                pattern
                    .split('|')
                    .map(|c| c.trim().trim_matches('"').to_string())
                    .filter(|c| !c.is_empty()),
            );
        }
        codes
    }

    #[test]
    fn every_reviewed_summary_is_in_owner_words() {
        let t = reviewed_target();
        let arms = reviewed_summary_arms();
        for expected in [
            "already_done",
            "stale_unchecked",
            "service_busy_export",
            "outcome_unknown",
        ] {
            assert!(
                arms.iter().any(|a| a == expected),
                "{expected} not read from source: {arms:?}"
            );
        }
        // Plus the default arm.
        for code in arms
            .iter()
            .map(String::as_str)
            .chain(["not_proposer", "anything_else"])
        {
            for export in [false, true] {
                let v = reviewed_view(&t, "refused", code, export);
                let fields = crate::onboard::owner_words::user_fields(&v);
                let summary = fields
                    .iter()
                    .find(|(path, _)| path == ".owner_summary")
                    .unwrap_or_else(|| panic!("{code}: owner_summary is not a user field: {v}"));
                let words = crate::onboard::owner_words::jargon(&summary.1, &[]);
                assert!(
                    words.is_empty(),
                    "{code}/{export}: {words:?} in {}",
                    summary.1
                );
            }
        }
    }

    /// The `owner_summary` texts written inline elsewhere are scanned directly,
    /// not only when some answer walk happens to hit them.
    #[test]
    fn every_inline_owner_summary_is_in_owner_words() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut stack = vec![dir];
        let mut seen = 0;
        while let Some(d) = stack.pop() {
            for entry in std::fs::read_dir(&d).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    if !path.ends_with("web") {
                        stack.push(path);
                    }
                    continue;
                }
                if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                    continue;
                }
                let src = std::fs::read_to_string(&path).unwrap();
                for (at, _) in src.match_indices("\"owner_summary\": \"") {
                    let rest = &src[at + "\"owner_summary\": \"".len()..];
                    let text = &rest[..rest.find('"').unwrap()];
                    seen += 1;
                    let words = crate::onboard::owner_words::jargon(text, &[]);
                    assert!(words.is_empty(), "{}: {words:?} in {text}", path.display());
                }
            }
        }
        // package_selection_tools.rs (use_safe_service_for_setup) and
        // write_tools.rs (proposer registered) at least.
        assert!(seen >= 2, "found {seen} inline owner_summary texts");
    }
}
