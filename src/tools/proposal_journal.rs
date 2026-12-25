//! Shared Safe-service proposal transport and reviewed-attempt journal, used by every reviewed
//! owner batch. Nothing here touches a key: the only operator signature over a Safe transaction
//! hash is in `checkout_proposal.rs`.
use crate::onboard::{batch_show, propose, proposer, service_reads};
use alloy::primitives::{Address, B256, U256, keccak256};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Status {
    Unknown,
    Proposed,
    Refused,
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(crate) enum Remote {
    Found,
    Absent,
    Unknown,
}

/// What the Safe queue holds at one nonce.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(crate) enum Queue {
    /// Nothing unexecuted at this nonce.
    Free,
    /// Only our exact digest.
    Ours,
    /// Another transaction is waiting at this nonce.
    Occupied,
    /// The service did not answer completely.
    Unknown,
}

pub(crate) struct Transport {
    pub(crate) host: String,
    pub(crate) http: service_reads::Client,
    /// Why the latest request that got no usable answer failed, in the Safe-service reasons
    /// `service_reads::service_fault_code` types.
    pub(crate) fault: std::sync::Mutex<Option<String>>,
}

impl Transport {
    pub(crate) fn new(state: &Path) -> Self {
        Self::at(proposer::tx_service_host(), state)
    }
    pub(crate) fn at(host: String, state: &Path) -> Self {
        Self {
            host,
            http: service_reads::Client::for_state(state),
            fault: Default::default(),
        }
    }
    /// Remember why a request got no usable answer: unreachable, the monthly quota (saying
    /// whether the request carried a Safe API key), a rate limit or a server error. A 404 and
    /// every 2xx are answers.
    fn observe(&self, url: &str, read: &Result<service_reads::Answer, String>) {
        let why = match read {
            Err(e) => Some(format!("{}{e}", service_reads::UNREACHABLE_PREFIX)),
            Ok(a) if service_reads::monthly_quota_exceeded(a.status, &a.body) => Some(
                service_reads::quota_sentence(service_reads::credential_attached(&self.http, url)),
            ),
            Ok(a) if a.status == 429 => Some(service_reads::RATE_LIMIT_REASON.to_string()),
            Ok(a) if a.status == 404 || (200..300).contains(&a.status) => None,
            Ok(a) => Some(format!(
                "{}{}",
                service_reads::SERVICE_ERROR_PREFIX,
                a.status
            )),
        };
        if let (Some(why), Ok(mut fault)) = (why, self.fault.lock()) {
            *fault = Some(why);
        }
    }
    /// The reason [`Self::observe`] kept last, if any request failed.
    pub(crate) fn last_fault(&self) -> Option<String> {
        self.fault.lock().ok().and_then(|f| f.clone())
    }
    /// The Queue Service: proposals, pending reads, delegates.
    fn queue_base(&self, chain_id: u64) -> Option<String> {
        proposer::queue_base_on(&self.host, chain_id)
    }
    /// The Transaction Service's Safe-details read (indexing, threshold), the
    /// only call that stays there.
    fn safe_details(&self, chain_id: u64, safe: Address) -> Option<String> {
        proposer::safe_details_url_on(&self.host, chain_id, safe)
    }
    pub(crate) async fn lookup(&self, p: &batch_show::BatchPreimage, digest: B256) -> Remote {
        let Some(base) = self.queue_base(p.chain_id) else {
            return Remote::Unknown;
        };
        let url = format!("{base}/multisig-transactions/{digest:#x}");
        // Decides whether a proposal exists: never a pre-POST cached answer.
        let read = service_reads::get_fresh(&self.http, &url).await;
        self.observe(&url, &read);
        match read {
            Ok(answer) => classify_remote(answer.status, &answer.body, p, digest),
            Err(_) => Remote::Unknown,
        }
    }
    /// How many of the owner's wallets approved this exact Safe transaction, from its service row,
    /// against the Safe's threshold from its details (the Queue Service row carries none).
    /// Short-cached reads (the status is polled), sharing the service's rate-limit handling.
    pub(crate) async fn approvals(&self, p: &batch_show::BatchPreimage, digest: B256) -> Approvals {
        let (Some(base), Some(details)) = (
            self.queue_base(p.chain_id),
            self.safe_details(p.chain_id, p.safe),
        ) else {
            // No Safe app service on this network: only the download path.
            return Approvals::NotApplicable;
        };
        let url = format!("{base}/multisig-transactions/{digest:#x}");
        let row = match service_reads::get(&self.http, &url).await {
            Ok(answer) => answer,
            Err(_) => return Approvals::Unreadable(APPROVALS_UNREACHABLE),
        };
        // The row decides first: no row, a busy service or another transaction
        // needs no threshold.
        if let Some(early) = approvals_without_threshold(row.status, &row.body, p, digest) {
            return early;
        }
        // Executed (this exact transaction, checked above): an owner or threshold
        // change in it must not show against held details, so read them again.
        if row_executed(&row.body) {
            service_reads::forget_safe_details(p.safe);
        }
        let threshold = match service_reads::get_safe_details(&self.http, &details).await {
            Ok(answer) if answer.status == 429 => {
                return classify_approvals(answer.status, &answer.body, p, digest, None);
            }
            Ok(answer) => safe_threshold(answer.status, &answer.body),
            Err(_) => return Approvals::Unreadable(APPROVALS_UNREACHABLE),
        };
        classify_approvals(row.status, &row.body, p, digest, threshold)
    }
    pub(crate) async fn indexed(&self, chain_id: u64, safe: Address) -> propose::SafeIndexing {
        let Some(url) = self.safe_details(chain_id, safe) else {
            return propose::SafeIndexing::Unasked("Unsupported Safe service".into());
        };
        let read = service_reads::get_safe_details(&self.http, &url).await;
        self.observe(&url, &read);
        match read {
            Ok(answer) => propose::classify_safe_lookup(answer.status, &answer.body),
            Err(_) => propose::SafeIndexing::Unasked("Safe indexing could not be checked".into()),
        }
    }
    pub(crate) async fn queue(&self, p: &batch_show::BatchPreimage, digest: B256) -> Queue {
        let Some(base) = self.queue_base(p.chain_id) else {
            return Queue::Unknown;
        };
        let url = format!(
            "{base}/safes/{}/multisig-transactions?chainId={}&nonce={}&executed=false&limit=20",
            p.safe, p.chain_id, p.nonce
        );
        let read = service_reads::get(&self.http, &url).await;
        self.observe(&url, &read);
        match read {
            Ok(answer) => classify_queue(answer.status, &answer.body, p.nonce, digest),
            Err(_) => Queue::Unknown,
        }
    }
    pub(crate) async fn post(
        &self,
        chain_id: u64,
        safe: Address,
        proposal: &propose::Proposal,
    ) -> propose::ProposalOutcome {
        self.post_status(chain_id, safe, proposal).await.1
    }
    /// The POST with the HTTP status it got, if any. Only a 429 is a definite "not accepted": the
    /// gateway refuses before the service handles the request. A timeout or 5xx is never that.
    /// A 201 naming another hash than Orbit's is refused; a 409 (the same hash is already there)
    /// is read back by hash and is "proposed" only when the service holds Orbit's hash for this
    /// Safe on this network.
    pub(crate) async fn post_status(
        &self,
        chain_id: u64,
        safe: Address,
        proposal: &propose::Proposal,
    ) -> (Option<u16>, propose::ProposalOutcome) {
        let Some(base) = self.queue_base(chain_id) else {
            return (
                None,
                propose::ProposalOutcome::Unreachable("Unsupported Safe service".into()),
            );
        };
        if proposal.chain_id != chain_id || proposal.safe != safe {
            return (
                None,
                propose::ProposalOutcome::Refused(
                    "The proposal names another Safe or network; nothing was sent".into(),
                ),
            );
        }
        let url = format!("{base}/multisig-transactions");
        let sent = service_reads::post(&self.http, &url, proposal).await;
        self.observe(&url, &sent);
        match sent {
            Ok(answer) if answer.status == 409 => (
                Some(409),
                self.read_back(chain_id, safe, proposal.safe_tx_hash).await,
            ),
            Ok(answer) => (
                Some(answer.status),
                propose::check_created(
                    classified_post(answer.status, &answer.body),
                    &answer.body,
                    proposal.safe_tx_hash,
                ),
            ),
            Err(_) => (
                None,
                propose::ProposalOutcome::Unreachable(
                    "Proposal outcome is unknown; check the original digest".into(),
                ),
            ),
        }
    }
    /// After a 409: the service's row for Orbit's hash, read fresh.
    async fn read_back(
        &self,
        chain_id: u64,
        safe: Address,
        digest: B256,
    ) -> propose::ProposalOutcome {
        let unknown = || {
            propose::ProposalOutcome::Unreachable(
                "Original proposal outcome remains unknown".into(),
            )
        };
        let Some(base) = self.queue_base(chain_id) else {
            return unknown();
        };
        let url = format!("{base}/multisig-transactions/{digest:#x}");
        let read = service_reads::get_fresh(&self.http, &url).await;
        self.observe(&url, &read);
        let Ok(answer) = read else {
            return unknown();
        };
        if answer.status != 200 {
            return unknown();
        }
        let Ok(v) = serde_json::from_str::<Value>(&answer.body) else {
            return unknown();
        };
        let same_hash = v
            .get("safeTxHash")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<B256>().ok())
            == Some(digest);
        let same_chain = match v.get("chainId") {
            None => true,
            some => number(some) == Some(U256::from(chain_id)),
        };
        if same_hash && same_chain && address(v.get("safe"), false) == Some(safe) {
            propose::ProposalOutcome::Proposed
        } else {
            unknown()
        }
    }
    pub(crate) async fn delegates(
        &self,
        chain_id: u64,
        safe: Address,
        delegate: Address,
    ) -> Option<service_reads::Answer> {
        let base = self.queue_base(chain_id)?;
        let url = format!("{base}/delegates?safe={safe}&delegate={delegate}&chainId={chain_id}");
        let read = service_reads::get(&self.http, &url).await;
        self.observe(&url, &read);
        read.ok()
    }
}

/// A server error, timeout or rate limit is never definitive evidence that the POST was not accepted.
pub(crate) fn classified_post(status: u16, body: &str) -> propose::ProposalOutcome {
    let outcome = propose::classify_proposal(status, body);
    if matches!(
        outcome,
        propose::ProposalOutcome::Refused(_) | propose::ProposalOutcome::NotIndexedYet(_)
    ) && (!(400..500).contains(&status) || matches!(status, 408 | 425 | 429))
    {
        propose::ProposalOutcome::Unreachable("Original proposal outcome remains unknown".into())
    } else {
        outcome
    }
}

pub(crate) fn number(v: Option<&Value>) -> Option<U256> {
    match v? {
        Value::String(v) => v.parse().ok(),
        Value::Number(v) => v.as_u64().map(U256::from),
        _ => None,
    }
}
pub(crate) fn address(v: Option<&Value>, zero: bool) -> Option<Address> {
    match v {
        Some(Value::String(v)) => v.parse().ok(),
        Some(Value::Null) if zero => Some(Address::ZERO),
        _ => None,
    }
}

/// Every SafeTx field must match.
pub(crate) fn classify_remote(
    status: u16,
    body: &str,
    p: &batch_show::BatchPreimage,
    digest: B256,
) -> Remote {
    if service_reads::monthly_quota_exceeded(status, body) {
        return Remote::Unknown;
    }
    if status == 404 {
        return Remote::Absent;
    }
    if !(200..300).contains(&status) {
        return Remote::Unknown;
    }
    let Ok(v) = serde_json::from_str::<Value>(body) else {
        return Remote::Unknown;
    };
    let Ok(tx) = batch_show::safe_tx(p) else {
        return Remote::Unknown;
    };
    let data = match v.get("data") {
        Some(Value::Null) => Some(Vec::new()),
        Some(Value::String(s)) => hex::decode(s.trim_start_matches("0x")).ok(),
        _ => None,
    };
    let returned = v
        .get("safeTxHash")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<B256>().ok());
    // The Queue Service names the network; a row for another network is not ours.
    let other_chain = match v.get("chainId") {
        None => false,
        some => number(some) != Some(U256::from(p.chain_id)),
    };
    if returned != Some(digest)
        || other_chain
        || address(v.get("safe"), false) != Some(p.safe)
        // The Queue Service sends a zero address as null, `to` included.
        || address(v.get("to"), true) != Some(tx.to)
        || number(v.get("value")) != Some(tx.value)
        || data.as_deref() != Some(tx.data.as_ref())
        || number(v.get("operation")) != Some(U256::from(tx.operation))
        || number(v.get("nonce")) != Some(tx.nonce)
        || number(v.get("safeTxGas")) != Some(tx.safeTxGas)
        || number(v.get("baseGas")) != Some(tx.baseGas)
        || number(v.get("gasPrice")) != Some(tx.gasPrice)
        || address(v.get("gasToken"), true) != Some(tx.gasToken)
        || address(v.get("refundReceiver"), true) != Some(tx.refundReceiver)
    {
        return Remote::Unknown;
    }
    Remote::Found
}

/// The approval progress on one Safe transaction.
#[derive(Debug, PartialEq, Eq, Clone)]
pub(crate) enum Approvals {
    /// The service row for this exact transaction, read.
    Read {
        have: u64,
        need: u64,
        signed_by: Vec<Address>,
    },
    /// No service row (the download path, or not sent yet): nothing to say.
    NotApplicable,
    /// The service didn't answer usefully; the plain reason.
    Unreadable(&'static str),
}

/// The per-read budget for the approval read, the same 5 s bound Orbit's
/// other short owner-facing reads use; past it the fields are `null`.
pub(crate) const APPROVALS_READ_BUDGET: std::time::Duration = std::time::Duration::from_secs(5);

/// A monthly Safe-service quota is not a one-minute wait.
pub(crate) const APPROVALS_QUOTA: &str = "The Safe app's limit for Orbit is used up for now, so Orbit can't see which of your approval keys have approved. Check in the Safe app.";

pub(crate) const APPROVALS_BUSY: &str = "The Safe app is busy right now, so Orbit can't see which of your approval keys have approved yet. Check again in a minute.";
pub(crate) const APPROVALS_UNREACHABLE: &str = "Orbit couldn't reach the Safe app to see which of your approval keys have approved just now. Check again in a minute.";
pub(crate) const APPROVALS_UNCLEAR: &str = "The Safe app's answer about which of your approval keys have approved wasn't clear, so Orbit isn't showing it.";

impl Approvals {
    /// The wire fields `approvals`, `ready_to_run`, `approvals_unreadable`.
    pub(crate) fn wire(&self) -> (Value, Value, Value) {
        match self {
            Approvals::Read {
                have,
                need,
                signed_by,
            } => (
                serde_json::json!({"have": have, "need": need, "signed_by": signed_by}),
                Value::Bool(have >= need),
                Value::Null,
            ),
            Approvals::NotApplicable => (Value::Null, Value::Null, Value::Null),
            Approvals::Unreadable(why) => (Value::Null, Value::Null, Value::from(*why)),
        }
    }
}

/// The Safe's threshold from its details (`GET v1/safes/{safe}/` on the Transaction Service).
pub(crate) fn safe_threshold(status: u16, body: &str) -> Option<u64> {
    if !(200..300).contains(&status) {
        return None;
    }
    let v = serde_json::from_str::<Value>(body).ok()?;
    number(v.get("threshold")).and_then(|n| u64::try_from(n).ok())
}

/// The Queue Service row names its executed transaction in `txHash` (there is no
/// `isExecuted`).
fn row_executed(body: &str) -> bool {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v.get("txHash").cloned())
        .is_some_and(|h| !h.is_null())
}

/// What the row alone already decides, before the threshold is read.
fn approvals_without_threshold(
    status: u16,
    body: &str,
    p: &batch_show::BatchPreimage,
    digest: B256,
) -> Option<Approvals> {
    if service_reads::monthly_quota_exceeded(status, body) {
        return Some(Approvals::Unreadable(APPROVALS_QUOTA));
    }
    if status == 429 {
        return Some(Approvals::Unreadable(APPROVALS_BUSY));
    }
    match classify_remote(status, body, p, digest) {
        Remote::Absent => Some(Approvals::NotApplicable),
        Remote::Unknown => Some(Approvals::Unreadable(APPROVALS_UNREACHABLE)),
        Remote::Found => None,
    }
}

/// The row must be this exact transaction (every SafeTx field, as [`classify_remote`]) before
/// its `confirmations` count, against `threshold` from the Safe's details (the Queue Service
/// row has no `confirmationsRequired`). Each confirming owner counts once.
pub(crate) fn classify_approvals(
    status: u16,
    body: &str,
    p: &batch_show::BatchPreimage,
    digest: B256,
    threshold: Option<u64>,
) -> Approvals {
    if let Some(early) = approvals_without_threshold(status, body, p, digest) {
        return early;
    }
    let Ok(v) = serde_json::from_str::<Value>(body) else {
        return Approvals::Unreadable(APPROVALS_UNCLEAR);
    };
    let rows = v.get("confirmations").and_then(Value::as_array);
    let (Some(need), Some(rows)) = (threshold, rows) else {
        return Approvals::Unreadable(APPROVALS_UNCLEAR);
    };
    if need == 0 {
        return Approvals::Unreadable(APPROVALS_UNCLEAR);
    }
    let mut signed_by: Vec<Address> = Vec::new();
    for row in rows {
        let Some(owner) = address(row.get("owner"), false).filter(|a| !a.is_zero()) else {
            return Approvals::Unreadable(APPROVALS_UNCLEAR);
        };
        if !signed_by.contains(&owner) {
            signed_by.push(owner);
        }
    }
    Approvals::Read {
        have: signed_by.len() as u64,
        need,
        signed_by,
    }
}

pub(crate) fn classify_queue(status: u16, body: &str, nonce: u64, digest: B256) -> Queue {
    if service_reads::monthly_quota_exceeded(status, body) || !(200..300).contains(&status) {
        return Queue::Unknown;
    }
    let Ok(v) = serde_json::from_str::<Value>(body) else {
        return Queue::Unknown;
    };
    if v.get("next").is_some_and(|n| !n.is_null()) {
        return Queue::Unknown;
    }
    let Some(rows) = v.get("results").and_then(Value::as_array) else {
        return Queue::Unknown;
    };
    let mut ours = false;
    for row in rows {
        if number(row.get("nonce")) != Some(U256::from(nonce)) {
            continue;
        }
        // Executed once it names its transaction (`txHash`, the Queue Service's
        // field; there is no `isExecuted`).
        if row.get("txHash").is_some_and(|h| !h.is_null()) {
            continue;
        }
        match row
            .get("safeTxHash")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<B256>().ok())
        {
            Some(h) if h == digest => ours = true,
            Some(_) => return Queue::Occupied,
            None => return Queue::Unknown,
        }
    }
    if ours { Queue::Ours } else { Queue::Free }
}

/// Errors are plain strings; the checkout maps them through its own `err`.
pub(crate) fn checked_dir(state: &Path, path: &Path, create: bool) -> Result<bool, String> {
    // The state root is resolved once; a symlink in any component below it (the directory itself
    // included) is refused.
    crate::perms::checked_dir_below(state, path, create).map_err(|f| match f {
        crate::perms::DirFault::Unsafe | crate::perms::DirFault::Unavailable => {
            "Proposal directory is unavailable or unsafe".to_owned()
        }
        _ => "Proposal directory could not be prepared".to_owned(),
    })
}

/// The same physical-Safe key the checkout journal uses, so a renamed config
/// entry can never allow a second attempt for one Safe and nonce.
pub(crate) fn scope_hash(chain_id: u64, safe: Address) -> Result<B256, String> {
    Ok(keccak256(
        serde_jcs::to_vec(&(chain_id, safe)).map_err(|e| e.to_string())?,
    ))
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReviewedAttempt {
    pub(crate) schema_version: u32,
    pub(crate) machine: String,
    pub(crate) kind: String,
    pub(crate) safe_tx_hash: B256,
    pub(crate) preimage: batch_show::BatchPreimage,
    pub(crate) sender: Address,
    pub(crate) service_host: String,
    pub(crate) created_at: i64,
    pub(crate) status: Status,
    /// The POST got a definite 429: the service refused it before handling it. Kept so a later
    /// lookup that answers "absent" can offer the file without guessing.
    #[serde(default)]
    pub(crate) rate_limited: bool,
}

pub(crate) fn reviewed_attempt_path(
    state: &Path,
    chain_id: u64,
    safe: Address,
    digest: B256,
) -> Result<PathBuf, String> {
    Ok(state
        .join("proposal-attempts")
        .join(format!("{:x}", scope_hash(chain_id, safe)?))
        .join(format!("{digest:x}.json")))
}

pub(crate) fn read_reviewed_attempt(
    state: &Path,
    preimage: &batch_show::BatchPreimage,
    digest: B256,
) -> Result<Option<ReviewedAttempt>, String> {
    let path = reviewed_attempt_path(state, preimage.chain_id, preimage.safe, digest)?;
    if !checked_dir(state, path.parent().unwrap(), false)? {
        return Ok(None);
    }
    match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Ok(md) if md.is_file() && !md.file_type().is_symlink() => {}
        _ => {
            return Err(
                "Original proposal attempt is unavailable or unsafe; nothing was sent".into(),
            );
        }
    }
    let raw = crate::watchdog_config::read(&path)
        .map_err(|_| "Original proposal attempt is unreadable; nothing was sent".to_string())?;
    let record: ReviewedAttempt =
        serde_json::from_slice(&raw).map_err(|_| "Proposal attempt is invalid".to_string())?;
    if record.schema_version != 1
        || record.safe_tx_hash != digest
        || record.preimage != *preimage
        || batch_show::digest(&record.preimage)? != digest
        || record.sender.is_zero()
    {
        return Err("Proposal attempt belongs to another Safe or transaction".into());
    }
    Ok(Some(record))
}

/// The Safe nonces of the changes Orbit sent, or may have sent, to the Safe app for this Safe. One
/// the service refused is over. One the owner only downloaded isn't here: Orbit never sent it. A
/// record that can't be read, or has a status this version doesn't know, is an error.
pub(crate) fn unsettled_nonces(
    state: &Path,
    chain_id: u64,
    safe: Address,
) -> Result<Vec<u64>, String> {
    let dir = state
        .join("proposal-attempts")
        .join(format!("{:x}", scope_hash(chain_id, safe)?));
    if !checked_dir(state, &dir, false)? {
        return Ok(Vec::new());
    }
    let unreadable = |_| "Proposal attempts are unreadable".to_string();
    let mut nonces = Vec::new();
    for entry in std::fs::read_dir(&dir).map_err(unreadable)? {
        let path = entry.map_err(unreadable)?.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if !name.ends_with(".json") || name.ends_with(".answer.json") {
            continue;
        }
        let attempt: ReviewedAttempt =
            serde_json::from_slice(&crate::watchdog_config::read(&path)?)
                .map_err(|_| "Proposal attempt is invalid".to_string())?;
        if attempt.status != Status::Refused {
            nonces.push(attempt.preimage.nonce);
        }
    }
    Ok(nonces)
}

pub(crate) fn persist_reviewed_attempt(
    state: &Path,
    attempt: &ReviewedAttempt,
    create: bool,
) -> Result<(), String> {
    let path = reviewed_attempt_path(
        state,
        attempt.preimage.chain_id,
        attempt.preimage.safe,
        attempt.safe_tx_hash,
    )?;
    let dir = path.parent().unwrap();
    checked_dir(state, dir, true)?;
    // As the checkout journal does: harden the scope root on every write,
    // not only when this call created it.
    crate::perms::harden_dir(dir.parent().unwrap()).map_err(|e| e.to_string())?;
    let bytes = serde_json::to_vec(attempt).map_err(|e| e.to_string())?;
    let mut file = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    file.write_all(&bytes)
        .and_then(|_| file.as_file().sync_all())
        .map_err(|e| e.to_string())?;
    if create {
        file.persist_noclobber(&path)
            .map_err(|_| "A proposal attempt already exists; check its status".to_string())?;
    } else {
        file.persist(&path).map_err(|e| e.to_string())?;
    }
    for d in [dir, dir.parent().unwrap(), state] {
        std::fs::File::open(d)
            .and_then(|d| d.sync_all())
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn answer_path(
    state: &Path,
    chain_id: u64,
    safe: Address,
    digest: B256,
) -> Result<PathBuf, String> {
    Ok(state
        .join("proposal-attempts")
        .join(format!("{:x}", scope_hash(chain_id, safe)?))
        .join(format!("{digest:x}.answer.json")))
}

/// Keeps the engine's last answer for one change (outcome, code, owner sentence, whether the
/// file may be used), so a reloaded page never offers a file the engine refused. Never the file itself.
pub(crate) fn record_answer(
    state: &Path,
    chain_id: u64,
    safe: Address,
    digest: B256,
    view: &Value,
) -> Result<(), String> {
    let path = answer_path(state, chain_id, safe, digest)?;
    let dir = path.parent().unwrap();
    checked_dir(state, dir, true)?;
    let kept = serde_json::json!({
        "outcome": view.get("outcome").cloned().unwrap_or(Value::Null),
        "reason_code": view.get("reason_code").cloned().unwrap_or(Value::Null),
        "owner_summary": view.get("owner_summary").cloned().unwrap_or(Value::Null),
        "export_allowed": view.get("export_allowed").and_then(Value::as_bool) == Some(true),
    });
    let mut file = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    file.write_all(&serde_json::to_vec(&kept).map_err(|e| e.to_string())?)
        .and_then(|_| file.as_file().sync_all())
        .map_err(|e| e.to_string())?;
    file.persist(&path).map_err(|e| e.to_string())?;
    Ok(())
}

pub(crate) fn read_answer(
    state: &Path,
    chain_id: u64,
    safe: Address,
    digest: B256,
) -> Result<Option<Value>, String> {
    let path = answer_path(state, chain_id, safe, digest)?;
    if !checked_dir(state, path.parent().unwrap(), false)? {
        return Ok(None);
    }
    match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Ok(md) if md.is_file() && !md.file_type().is_symlink() => {}
        _ => return Err("The last proposal answer is unavailable".into()),
    }
    let raw = crate::watchdog_config::read(&path).map_err(|_| "unreadable".to_string())?;
    match serde_json::from_slice::<Value>(&raw) {
        // Only an object is an answer; anything else is unreadable.
        Ok(v) if v.is_object() => Ok(Some(v)),
        _ => Err("The last proposal answer is invalid".into()),
    }
}

/// The saved answer for the owner page: the engine's words, plus `file_blocked`, which is true
/// only while an attempt may be pending (unknown or proposed, or an unreadable journal).
pub(crate) fn saved_answer(
    state: &Path,
    preimage: &batch_show::BatchPreimage,
    digest: B256,
) -> Option<Value> {
    // The block comes from the journal alone, read first; a missing or unreadable saved answer
    // never unblocks the file.
    let attempt = read_reviewed_attempt(state, preimage, digest);
    let (blocked, status) = match &attempt {
        Ok(Some(a)) => (
            matches!(a.status, Status::Unknown | Status::Proposed),
            Some(a.status),
        ),
        Ok(None) => (false, None),
        Err(_) => (true, None),
    };
    match read_answer(state, preimage.chain_id, preimage.safe, digest) {
        Ok(Some(mut answer)) => {
            answer["file_blocked"] = Value::Bool(blocked);
            if blocked {
                answer["export_allowed"] = Value::Bool(false);
            }
            Some(answer)
        }
        _ if blocked => {
            let (outcome, code) = match status {
                Some(Status::Proposed) => ("proposed", "proposed"),
                _ => ("unknown", "outcome_unknown"),
            };
            Some(serde_json::json!({
                "outcome": outcome,
                "reason_code": code,
                "owner_summary": super::checkout_proposal::reviewed_summary(code),
                "export_allowed": false,
                "file_blocked": true,
            }))
        }
        _ => None,
    }
}

/// The owner downloaded this change's file. Kept on disk per change, so a reloaded page does
/// not offer the Safe-app route for a change that may already be in the Safe app.
pub(crate) fn record_owner_export(
    state: &Path,
    chain_id: u64,
    safe: Address,
    digest: B256,
) -> Result<(), String> {
    let path = state
        .join("proposal-attempts")
        .join(format!("{:x}", scope_hash(chain_id, safe)?))
        .join(format!("{digest:x}.exported"));
    checked_dir(state, path.parent().unwrap(), true)?;
    crate::perms::write_private(&path, b"{}").map_err(|e| e.to_string())
}

pub(crate) fn owner_exported(state: &Path, chain_id: u64, safe: Address, digest: B256) -> bool {
    scope_hash(chain_id, safe).is_ok_and(|scope| {
        let dir = state.join("proposal-attempts").join(format!("{scope:x}"));
        // The same directory checks the writer makes (no symlinked dirs).
        checked_dir(state, &dir, false).unwrap_or(false)
            && std::fs::symlink_metadata(dir.join(format!("{digest:x}.exported")))
                .is_ok_and(|m| m.is_file() && !m.file_type().is_symlink())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::onboard::batch_show::{BatchPreimage, ShownCall};
    use serde_json::json;

    fn temporary() -> tempfile::TempDir {
        tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap()
    }
    fn preimage(nonce: u64) -> BatchPreimage {
        BatchPreimage {
            safe: Address::with_last_byte(1),
            chain_id: 1,
            nonce,
            calls: vec![ShownCall {
                to: Address::with_last_byte(2),
                data: "0x12345678".into(),
                value: U256::ZERO,
            }],
            value_route: false,
        }
    }
    fn attempt(p: &BatchPreimage, status: Status) -> ReviewedAttempt {
        ReviewedAttempt {
            schema_version: 1,
            machine: "demo".into(),
            kind: "root_update".into(),
            safe_tx_hash: batch_show::digest(p).unwrap(),
            preimage: p.clone(),
            sender: Address::with_last_byte(5),
            service_host: "https://api.safe.global".into(),
            created_at: 0,
            status,
            rate_limited: false,
        }
    }

    #[test]
    fn queue_classifier_separates_free_ours_occupied_and_unknown() {
        let ours = B256::repeat_byte(7);
        let other = B256::repeat_byte(8);
        let page = |rows: Value| json!({"count": 1, "next": null, "results": rows}).to_string();
        assert_eq!(classify_queue(200, &page(json!([])), 4, ours), Queue::Free);
        assert_eq!(
            classify_queue(
                200,
                &page(json!([{"nonce": "4", "safeTxHash": ours, "txHash": null, "failed": null}])),
                4,
                ours
            ),
            Queue::Ours
        );
        assert_eq!(
            classify_queue(
                200,
                &page(json!([{"nonce": "4", "safeTxHash": other, "txHash": null}])),
                4,
                ours
            ),
            Queue::Occupied
        );
        // A row at another nonce, or an executed one, does not occupy ours.
        assert_eq!(
            classify_queue(
                200,
                &page(
                    json!([{"nonce": "5", "safeTxHash": other}, {"nonce": "4", "safeTxHash": other, "txHash": B256::repeat_byte(9), "failed": false}])
                ),
                4,
                ours
            ),
            Queue::Free
        );
        // Incomplete page, unreadable row, errors and quota are all unknown.
        assert_eq!(
            classify_queue(
                200,
                &json!({"next": "https://x/?offset=20", "results": []}).to_string(),
                4,
                ours
            ),
            Queue::Unknown
        );
        assert_eq!(
            classify_queue(200, &page(json!([{"nonce": 4}])), 4, ours),
            Queue::Unknown
        );
        for status in [429, 500, 503, 404] {
            assert_eq!(
                classify_queue(status, "{}", 4, ours),
                Queue::Unknown,
                "{status}"
            );
        }
        assert_eq!(classify_queue(200, "not json", 4, ours), Queue::Unknown);
    }

    #[test]
    fn an_executed_row_is_recognised_by_its_tx_hash_only() {
        assert!(row_executed(r#"{"txHash": "0x01"}"#));
        assert!(!row_executed(r#"{"txHash": null, "isExecuted": true}"#));
        assert!(!row_executed(r#"{"isExecuted": true}"#));
        assert!(!row_executed("not json"));
    }

    /// The Queue Service's executed marker is `txHash`, never `isExecuted`: a
    /// row that only says `isExecuted: true` is still pending.
    #[test]
    fn the_old_executed_flag_is_not_read() {
        let ours = B256::repeat_byte(7);
        let other = B256::repeat_byte(8);
        let body = json!({"count": 1, "next": null, "results": [{"nonce": "4", "safeTxHash": other, "isExecuted": true}]})
            .to_string();
        assert_eq!(classify_queue(200, &body, 4, ours), Queue::Occupied);
    }

    /// The threshold comes from the Safe's details; the row's own
    /// `confirmationsRequired` (gone on the Queue Service) is never read.
    #[test]
    fn the_threshold_comes_from_the_safe_details() {
        assert_eq!(
            safe_threshold(200, r#"{"address":"0x1","threshold":2}"#),
            Some(2)
        );
        assert_eq!(safe_threshold(200, r#"{"threshold":"3"}"#), Some(3));
        assert_eq!(safe_threshold(404, r#"{"threshold":2}"#), None);
        assert_eq!(safe_threshold(200, r#"{"address":"0x1"}"#), None);
        let p = preimage(4);
        let digest = batch_show::digest(&p).unwrap();
        let tx = batch_show::safe_tx(&p).unwrap();
        let one = Address::with_last_byte(3);
        let row = json!({"chainId": "1", "safe": p.safe, "safeTxHash": digest, "to": tx.to,
            "value": "0", "data": format!("0x{}", hex::encode(&tx.data)), "operation": tx.operation,
            "nonce": "4", "safeTxGas": "0", "baseGas": "0", "gasPrice": "0", "gasToken": null,
            "refundReceiver": null, "txHash": null, "failed": null, "confirmationsRequired": 1,
            "confirmations": [{"owner": one}]})
        .to_string();
        assert_eq!(
            classify_approvals(200, &row, &p, digest, Some(2)),
            Approvals::Read {
                have: 1,
                need: 2,
                signed_by: vec![one]
            }
        );
        assert_eq!(
            classify_approvals(200, &row, &p, digest, None),
            Approvals::Unreadable(APPROVALS_UNCLEAR),
            "no threshold read is never the row's own number"
        );
        // A row for another network is not this transaction.
        let mut other = serde_json::from_str::<Value>(&row).unwrap();
        other["chainId"] = json!("8453");
        assert_eq!(
            classify_remote(200, &other.to_string(), &p, digest),
            Remote::Unknown
        );
    }

    /// A 409 is "already there": the row is read back by hash and is "proposed"
    /// only when it is Orbit's hash for this Safe on this network.
    #[tokio::test]
    async fn a_duplicate_proposal_reads_back_as_proposed_only_for_our_hash() {
        use std::sync::{Arc, Mutex};
        let p = preimage(4);
        let tx = batch_show::safe_tx(&p).unwrap();
        let proposal = propose::proposal_for(p.safe, p.chain_id, &tx, "0x00".into());
        let ours = proposal.safe_tx_hash;
        for (row, expected) in [
            (
                json!({"safeTxHash": ours, "safe": p.safe, "chainId": "1"}),
                true,
            ),
            (
                json!({"safeTxHash": B256::repeat_byte(3), "safe": p.safe, "chainId": "1"}),
                false,
            ),
            (
                json!({"safeTxHash": ours, "safe": p.safe, "chainId": "8453"}),
                false,
            ),
        ] {
            let seen = Arc::new(Mutex::new(Vec::<String>::new()));
            let (listener, host) = crate::onboard::service_reads::loopback_service().await;
            let handler = {
                let seen = seen.clone();
                let row = row.clone();
                move |method: axum::http::Method, uri: axum::http::Uri| {
                    let seen = seen.clone();
                    let row = row.clone();
                    async move {
                        seen.lock()
                            .unwrap()
                            .push(format!("{method} {}", uri.path()));
                        if method == axum::http::Method::POST {
                            (
                                axum::http::StatusCode::CONFLICT,
                                axum::Json(json!({"detail": "exists"})),
                            )
                        } else {
                            (axum::http::StatusCode::OK, axum::Json(row))
                        }
                    }
                }
            };
            let task = tokio::spawn(async move {
                axum::serve(listener, axum::Router::new().fallback(handler))
                    .await
                    .unwrap()
            });
            let dir = temporary();
            let transport = Transport::at(host, dir.path());
            let (status, outcome) = transport.post_status(1, p.safe, &proposal).await;
            task.abort();
            assert_eq!(status, Some(409));
            assert_eq!(
                outcome == propose::ProposalOutcome::Proposed,
                expected,
                "{row}: {outcome:?}"
            );
            assert_eq!(
                *seen.lock().unwrap(),
                vec![
                    "POST /queue/api/v1/multisig-transactions".to_string(),
                    format!("GET /queue/api/v1/multisig-transactions/{ours:#x}")
                ]
            );
        }
    }

    #[test]
    fn reviewed_journal_is_noclobber_scoped_and_survives_reload() {
        let dir = temporary();
        let p = preimage(4);
        let a = attempt(&p, Status::Unknown);
        assert!(
            read_reviewed_attempt(dir.path(), &p, a.safe_tx_hash)
                .unwrap()
                .is_none()
        );
        persist_reviewed_attempt(dir.path(), &a, true).unwrap();
        assert!(persist_reviewed_attempt(dir.path(), &a, true).is_err());
        let back = read_reviewed_attempt(dir.path(), &p, a.safe_tx_hash)
            .unwrap()
            .unwrap();
        assert_eq!(back, a);
        // Another nonce is another transaction: no record.
        let other = preimage(5);
        assert!(
            read_reviewed_attempt(dir.path(), &other, batch_show::digest(&other).unwrap())
                .unwrap()
                .is_none()
        );
        // A record whose preimage does not hash to its file name is refused.
        let path = reviewed_attempt_path(dir.path(), 1, p.safe, a.safe_tx_hash).unwrap();
        let mut wrong = a.clone();
        wrong.preimage.nonce = 9;
        std::fs::write(&path, serde_json::to_vec(&wrong).unwrap()).unwrap();
        assert!(read_reviewed_attempt(dir.path(), &p, a.safe_tx_hash).is_err());
        std::fs::write(&path, b"partial").unwrap();
        assert!(read_reviewed_attempt(dir.path(), &p, a.safe_tx_hash).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn reviewed_journal_hardens_an_existing_scope_root_like_the_checkout_journal() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temporary();
        let root = dir.path().join("proposal-attempts");
        std::fs::create_dir(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
        let p = preimage(4);
        persist_reviewed_attempt(dir.path(), &attempt(&p, Status::Unknown), true).unwrap();
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            mode(&root),
            0o700,
            "the scope root is hardened on every write"
        );
        let file =
            reviewed_attempt_path(dir.path(), 1, p.safe, batch_show::digest(&p).unwrap()).unwrap();
        assert_eq!(mode(file.parent().unwrap()), 0o700);
        assert_eq!(mode(&file) & 0o077, 0, "the record is private");
    }

    /// The engine's last answer for one change is kept on disk, so a reloaded page never offers a
    /// file the engine refused.
    #[test]
    fn the_last_answer_is_kept_per_change_and_read_back() {
        let dir = temporary();
        let p = preimage(4);
        let d = batch_show::digest(&p).unwrap();
        assert!(read_answer(dir.path(), 1, p.safe, d).unwrap().is_none());
        record_answer(
            dir.path(),
            1,
            p.safe,
            d,
            &json!({"outcome":"refused","reason_code":"queue_occupied","owner_summary":"x",
                "export_allowed":false,"tx_builder_json":null,"safe":"demo"}),
        )
        .unwrap();
        assert_eq!(
            read_answer(dir.path(), 1, p.safe, d).unwrap().unwrap(),
            json!({"outcome":"refused","reason_code":"queue_occupied","owner_summary":"x","export_allowed":false})
        );
        // Separate from the attempt journal: no attempt is invented.
        assert!(read_reviewed_attempt(dir.path(), &p, d).unwrap().is_none());
        assert!(
            read_answer(dir.path(), 1, p.safe, B256::repeat_byte(3))
                .unwrap()
                .is_none()
        );
    }

    /// A saved answer is display text; only an attempt that may be pending (unknown or proposed)
    /// keeps the file blocked.
    #[test]
    fn a_saved_answer_blocks_the_file_only_while_an_attempt_may_be_pending() {
        let dir = temporary();
        let p = preimage(4);
        let d = batch_show::digest(&p).unwrap();
        assert!(saved_answer(dir.path(), &p, d).is_none());
        record_answer(dir.path(), 1, p.safe, d, &json!({"outcome":"refused","reason_code":"queue_occupied","owner_summary":"x","export_allowed":false})).unwrap();
        assert_eq!(
            saved_answer(dir.path(), &p, d).unwrap()["file_blocked"],
            false,
            "a stale refusal never hides the file"
        );
        persist_reviewed_attempt(dir.path(), &attempt(&p, Status::Unknown), true).unwrap();
        assert_eq!(
            saved_answer(dir.path(), &p, d).unwrap()["file_blocked"],
            true
        );
        let mut refused = attempt(&p, Status::Refused);
        refused.rate_limited = false;
        persist_reviewed_attempt(dir.path(), &refused, false).unwrap();
        assert_eq!(
            saved_answer(dir.path(), &p, d).unwrap()["file_blocked"],
            false
        );
    }

    /// The file block comes from the journal alone. With an attempt that may be pending, the page
    /// is told so even when no answer was saved, or the saved one is unreadable.
    #[test]
    fn a_pending_attempt_blocks_the_file_with_or_without_a_saved_answer() {
        let dir = temporary();
        let p = preimage(4);
        let d = batch_show::digest(&p).unwrap();
        persist_reviewed_attempt(dir.path(), &attempt(&p, Status::Unknown), true).unwrap();
        let a = saved_answer(dir.path(), &p, d).expect("a pending attempt is always reported");
        assert_eq!(a["file_blocked"], true);
        assert_eq!(a["export_allowed"], false);
        assert!(
            a["owner_summary"].as_str().is_some_and(|s| !s.is_empty()),
            "{a}"
        );
        // A corrupt saved answer does not unblock it either.
        let path = dir
            .path()
            .join("proposal-attempts")
            .join(format!("{:x}", scope_hash(1, p.safe).unwrap()))
            .join(format!("{d:x}.answer.json"));
        std::fs::write(&path, b"{").unwrap();
        assert_eq!(
            saved_answer(dir.path(), &p, d).unwrap()["file_blocked"],
            true
        );
        // No attempt and no answer: nothing to say.
        let other = preimage(5);
        assert!(saved_answer(dir.path(), &other, batch_show::digest(&other).unwrap()).is_none());
    }

    /// A saved answer that allowed the file is overridden while an attempt may be pending; a
    /// corrupt or non-object answer stays blocked and never panics.
    #[test]
    fn a_pending_attempt_overrides_a_saved_answer_that_allowed_the_file() {
        let dir = temporary();
        let p = preimage(4);
        let d = batch_show::digest(&p).unwrap();
        record_answer(
            dir.path(),
            1,
            p.safe,
            d,
            &json!({"outcome":"refused","reason_code":"proposer_missing","owner_summary":"x","export_allowed":true}),
        )
        .unwrap();
        assert_eq!(
            saved_answer(dir.path(), &p, d).unwrap()["export_allowed"],
            true
        );
        persist_reviewed_attempt(dir.path(), &attempt(&p, Status::Unknown), true).unwrap();
        let a = saved_answer(dir.path(), &p, d).unwrap();
        assert_eq!(
            (a["export_allowed"].as_bool(), a["file_blocked"].as_bool()),
            (Some(false), Some(true)),
            "{a}"
        );
        let path = answer_path(dir.path(), 1, p.safe, d).unwrap();
        for corrupt in [&b"{"[..], &b"[1, 2]"[..], &b"\"text\""[..]] {
            std::fs::write(&path, corrupt).unwrap();
            let a = saved_answer(dir.path(), &p, d).unwrap();
            assert_eq!(
                (a["export_allowed"].as_bool(), a["file_blocked"].as_bool()),
                (Some(false), Some(true)),
                "{a}"
            );
        }
        // No attempt and a non-object answer: nothing to say, no panic.
        let other = preimage(5);
        let od = batch_show::digest(&other).unwrap();
        record_answer(dir.path(), 1, other.safe, od, &json!({"outcome":"x"})).unwrap();
        std::fs::write(answer_path(dir.path(), 1, other.safe, od).unwrap(), b"[1]").unwrap();
        assert!(saved_answer(dir.path(), &other, od).is_none());
    }

    /// A downloaded file is remembered per change on disk, so a reloaded page does not offer the
    /// Safe-app route again.
    #[test]
    fn an_owner_export_is_remembered_per_change() {
        let dir = temporary();
        let p = preimage(4);
        let d = batch_show::digest(&p).unwrap();
        assert!(!owner_exported(dir.path(), 1, p.safe, d));
        record_owner_export(dir.path(), 1, p.safe, d).unwrap();
        assert!(owner_exported(dir.path(), 1, p.safe, d));
        record_owner_export(dir.path(), 1, p.safe, d).unwrap();
        let other = preimage(5);
        assert!(!owner_exported(
            dir.path(),
            1,
            other.safe,
            batch_show::digest(&other).unwrap()
        ));
    }
}
