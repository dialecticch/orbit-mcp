//! Sends the owner-approved setup over a network connection that may refuse or lose answers.
//!
//! The agent's outer transaction is signed once and saved before the first send. A repeat sends
//! those same bytes, and only after reading that the setup isn't already out and its place (the
//! agent's transaction number) is free. As long as one saved transaction could still land, no other
//! number is used, so at most one runs. Nothing here runs by itself: every send belongs to one call
//! of the signing step.
//!
//! One record per Safe and Safe nonce, not per approval: a changed setup is another approval at the
//! same Safe nonce, and the earlier one can still be the one that runs.

use std::path::{Path, PathBuf};
use std::time::Duration;

use alloy::{
    consensus::{Transaction as _, TxEnvelope, transaction::SignerRecoverable as _},
    eips::{BlockNumberOrTag, Decodable2718 as _, Encodable2718 as _},
    network::{EthereumWallet, TransactionBuilder as _},
    primitives::{Address, B256, Bytes, TxKind, U256, keccak256},
    providers::{Provider as _, ProviderBuilder},
    rpc::types::TransactionRequest,
};
use serde::{Deserialize, Serialize};

/// Tries in one call of the signing step, each with the send lock taken and released.
pub(crate) const TRIES: u32 = 4;
/// The pause before the first repeat; it doubles each time. An endpoint that names its own wait is
/// waited for by the paced connection.
pub(crate) const FIRST_PAUSE: Duration = Duration::from_millis(if cfg!(test) { 5 } else { 2_000 });
/// The most transactions one record keeps. One that was plainly refused makes room for the next.
const MOST: usize = 8;

type Check<'a, T> = &'a (dyn Fn(T) -> Result<(), String> + Sync);

/// The setup the owners approved, as the agent sends it.
pub(crate) struct Approved<'a> {
    pub chain_id: u64,
    pub safe: Address,
    pub safe_nonce: u64,
    /// The SafeTx hash the owners signed.
    pub digest: B256,
    pub calldata: Bytes,
    /// Until when this approval may be sent, in unix seconds.
    pub until: i64,
    /// The most a replacement may cost: the setup fee the owner saw before signing this approval
    /// ([`reviewed_fee`]), exactly as shown. `None`: never replaced without `yes`.
    pub budget: Option<U256>,
    /// The fee the owner said yes to. Counts only when it is the figure Orbit last asked about for
    /// this approval ([`Unsure::ask`]).
    pub yes: Option<U256>,
    /// The network's other connections, asked before Orbit believes that a number is used up.
    pub others: &'a [crate::chain::RootProvider],
    /// Whether sending is still allowed: read right before every send.
    pub still_allowed: Check<'a, ()>,
    /// Whether the agent's number is free of Orbit's other sends, asked before every send. `true`:
    /// a new number, which no other open send may be waiting at or behind.
    pub number_free: Check<'a, (u64, bool)>,
}

/// One signed transaction.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Sent {
    digest: B256,
    nonce: u64,
    hash: B256,
    gas: u64,
    max_fee: u128,
    tip: u128,
    legacy: bool,
    /// The signed bytes. Gone once the approval's time is over.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    raw: Option<Bytes>,
    /// Every send of it was plainly not accepted.
    refused: bool,
}

/// What was signed for one Safe nonce, oldest first. The last one is at the number in use.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Record {
    chain_id: u64,
    operator: Address,
    safe: Address,
    safe_nonce: u64,
    until: i64,
    sent: Vec<Sent>,
    /// The fee Orbit last asked the owner about, and the approval it was asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    asked: Option<(B256, U256)>,
    /// The block at which the only connection first said that the number is used up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    taken_at: Option<u64>,
}

/// A setup transaction that is out: a node holds it, or it was mined (perhaps without success).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Out {
    pub hash: B256,
    /// The approval it carries. Not always the one just signed.
    pub digest: B256,
}

/// Why Orbit stopped before signing.
#[derive(Debug, PartialEq)]
pub(crate) enum Before {
    /// The network gave no estimate.
    Estimate(String),
    GasShort {
        have: U256,
        need: U256,
    },
    /// Another Orbit send holds the number.
    Held(String),
    /// Orbit is paused, or the approval is no longer open.
    Stopped(String),
    Other(String),
}

/// Why it isn't known whether the setup is out.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Unsure {
    /// The send or a read got no clear answer.
    NoAnswer,
    /// Another transaction of the agent's wallet goes first.
    Blocked,
    /// Fees rose past what the saved transaction offers and past what the owner has seen. The fee to
    /// ask about.
    FeesRose(U256),
    /// An earlier approval at this Safe nonce may still run, and going over it costs more than the
    /// owner has seen. The fee to ask about.
    EarlierOpen(U256),
    /// Orbit is paused, or the approval is no longer open.
    Stopped,
    /// As many as Orbit keeps may be out: it signs no other.
    TooMany,
}

impl Unsure {
    /// The fee the owner is asked to say yes to, when a yes helps.
    pub(crate) fn ask(self) -> Option<U256> {
        match self {
            Unsure::FeesRose(fee) | Unsure::EarlierOpen(fee) => Some(fee),
            _ => None,
        }
    }
}

/// Why the setup isn't known to be out.
#[derive(Debug, PartialEq)]
pub(crate) enum NotOut {
    /// Proven: no setup transaction for this Safe nonce ever left Orbit unanswered.
    NothingSent(Before),
    /// The same proof, and the node plainly refused this one.
    Refused(String),
    MayBeOut {
        why: String,
        kind: Unsure,
    },
}

impl NotOut {
    /// Whether another try in the same call can help.
    pub(crate) fn worth_repeating(&self) -> bool {
        match self {
            NotOut::NothingSent(Before::Estimate(w) | Before::Other(w)) => network_busy(w),
            NotOut::MayBeOut { kind, .. } => *kind == Unsure::NoAnswer,
            _ => false,
        }
    }
}

/// Where the saved transactions stand.
enum Standing {
    /// Mined, or a node holds it.
    Out(Out),
    /// The number is used by a transaction that isn't ours: none of ours can land.
    Taken,
    /// Another transaction of the agent waits in the number.
    Blocked,
    /// Unknown everywhere, and the number is free.
    Free,
}

/// Whether `text` says the network asked Orbit to slow down, also where a node wraps that answer
/// in its own error (a fork whose upstream is limited). Only this send reads the wrapped form.
pub(crate) fn network_busy(text: &str) -> bool {
    let t = text.to_ascii_lowercase();
    !t.contains("revert")
        && [
            "http error 429",
            "error code -32005",
            "error code -32007",
            "rate limit",
            "too many requests",
        ]
        .iter()
        .any(|p| t.contains(p))
}

/// Answers that plainly mean the transaction was not accepted. Anything else may have gone out.
pub(crate) fn plainly_refused(text: &str) -> bool {
    let t = text.to_ascii_lowercase();
    [
        "insufficient funds",
        "underpriced",
        "less than block base fee",
        "intrinsic gas too low",
        "exceeds block gas limit",
    ]
    .iter()
    .any(|p| t.contains(p))
}

fn folder(state_dir: &Path) -> PathBuf {
    state_dir.join("setup-sends")
}

/// The record's file for one Safe nonce.
pub(crate) fn journal(state_dir: &Path, chain_id: u64, safe: Address, safe_nonce: u64) -> PathBuf {
    folder(state_dir).join(format!("{chain_id}-{safe:x}-{safe_nonce}.json"))
}

fn load(journal: &Path) -> Result<Option<Record>, String> {
    match std::fs::symlink_metadata(journal) {
        Ok(_) => serde_json::from_slice(&crate::watchdog_config::read(journal)?)
            .map(Some)
            .map_err(|_| "the saved setup transaction is unreadable".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err("the saved setup transaction can't be read".into()),
    }
}

fn persist(journal: &Path, record: &Record) -> Result<(), String> {
    let bytes = serde_json::to_vec(record).map_err(|_| "could not encode the transaction")?;
    crate::watchdog_config::save(journal, &bytes)
}

/// Deletes the record: its setup has a receipt, or the Safe has moved on. It takes no approval back.
pub(crate) fn forget(journal: &Path) {
    if let Err(e) = std::fs::remove_file(journal)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!("a saved setup file could not be deleted");
    }
}

/// Deletes the signed bytes of every approval whose time is over, and keeps the hashes, sender and
/// number: one of them may still land. Sends nothing. Skipped while a send is going on.
pub(crate) async fn drop_expired_bytes(state_dir: &Path, now: i64) {
    let Ok(files) = std::fs::read_dir(folder(state_dir)) else {
        return;
    };
    let gate = crate::writes::send_gate::SendGate::in_state_dir(state_dir)
        .with_wait(Duration::from_millis(50));
    let Ok(_gate) = gate.lock().await else {
        return;
    };
    for path in files.flatten().map(|f| f.path()) {
        if let Ok(Some(mut record)) = load(&path)
            && record.expire(now)
            && persist(&path, &record).is_err()
        {
            tracing::warn!("an expired setup transaction could not be cleared");
        }
    }
}

/// The setup fee the owner was shown for one network, and the approval it counts for.
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SeenFee {
    /// Shown last, and not yet tied to an approval.
    shown: Option<U256>,
    tied: Option<(B256, U256)>,
}

fn fee_path(state_dir: &Path, chain_id: u64) -> PathBuf {
    state_dir
        .join("setup-fee-shown")
        .join(format!("{chain_id}.json"))
}

/// An unreadable record is no figure: Orbit then asks.
fn seen_fee(state_dir: &Path, chain_id: u64) -> SeenFee {
    crate::watchdog_config::read(&fee_path(state_dir, chain_id))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_fee(state_dir: &Path, chain_id: u64, fee: &SeenFee) {
    let saved = serde_json::to_vec(fee)
        .map_err(|e| e.to_string())
        .and_then(|b| crate::watchdog_config::save(&fee_path(state_dir, chain_id), &b));
    if saved.is_err() {
        // An older figure must not stand for one that could not be saved.
        let _ = std::fs::remove_file(fee_path(state_dir, chain_id));
    }
}

/// The owner page fetched the funding list with this setup fee.
pub(crate) fn fee_shown(state_dir: &Path, chain_id: u64, fee: U256) {
    let mut seen = seen_fee(state_dir, chain_id);
    if seen.shown != Some(fee) {
        seen.shown = Some(fee);
        save_fee(state_dir, chain_id, &seen);
    }
}

/// The owner signed `digest`: the figure they saw last counts for it from now on, and no later one.
/// Another approval doesn't inherit it.
pub(crate) fn tie_fee(state_dir: &Path, chain_id: u64, digest: B256) {
    let seen = seen_fee(state_dir, chain_id);
    if seen.tied.is_some_and(|(d, _)| d == digest) {
        return;
    }
    let tied = seen.shown.map(|fee| (digest, fee));
    save_fee(state_dir, chain_id, &SeenFee { shown: None, tied });
}

/// The setup changed or ran: no figure shown before that counts any more.
pub(crate) fn forget_fee(state_dir: &Path, chain_id: u64) {
    forget(&fee_path(state_dir, chain_id));
}

/// Whether a transaction with the approval `digest` was signed here and may have gone out. `true`
/// when the record can't be read.
pub(crate) fn may_run(
    state_dir: &Path,
    chain_id: u64,
    safe: Address,
    safe_nonce: u64,
    digest: B256,
) -> bool {
    match load(&journal(state_dir, chain_id, safe, safe_nonce)) {
        Ok(record) => record.is_some_and(|r| r.sent.iter().any(|s| s.digest == digest)),
        Err(_) => true,
    }
}

/// The fee the owner saw before signing `digest`.
pub(crate) fn reviewed_fee(state_dir: &Path, chain_id: u64, digest: B256) -> Option<U256> {
    seen_fee(state_dir, chain_id)
        .tied
        .filter(|(d, _)| *d == digest)
        .map(|(_, fee)| fee)
}

impl Record {
    /// Drops the bytes once the time is over. Whether anything changed.
    fn expire(&mut self, now: i64) -> bool {
        let old = now >= self.until && self.sent.iter().any(|s| s.raw.is_some());
        if old {
            self.sent.iter_mut().for_each(|s| s.raw = None);
        }
        old
    }

    /// Whether one of them may have gone out.
    fn unsure(&self) -> bool {
        self.sent.iter().any(|s| !s.refused)
    }

    /// The record is this Safe nonce's, and every kept transaction is what it says.
    fn validate(&self, approved: &Approved<'_>, operator: Address) -> Result<(), String> {
        use crate::onboard::batch_show::ISafeHeadless::execTransactionCall as Exec;
        use alloy::sol_types::SolCall as _;
        let differs = || "the saved setup transaction differs from the approved one".to_string();
        if (self.chain_id, self.operator, self.safe, self.safe_nonce)
            != (
                approved.chain_id,
                operator,
                approved.safe,
                approved.safe_nonce,
            )
            || self.sent.is_empty()
            || self.sent.len() > MOST
        {
            return Err(differs());
        }
        for s in &self.sent {
            let Some(bytes) = &s.raw else { continue };
            let mut raw = bytes.as_ref();
            let tx = TxEnvelope::decode_2718(&mut raw).map_err(|_| differs())?;
            let saved = Exec::abi_decode(tx.input()).map_err(|_| differs())?;
            let same = raw.is_empty()
                && s.hash == keccak256(bytes)
                && tx.chain_id() == Some(self.chain_id)
                && tx.recover_signer().ok() == Some(operator)
                && tx.to() == Some(self.safe)
                && tx.value() == U256::ZERO
                && tx.nonce() == s.nonce
                && tx.gas_limit() == s.gas
                && tx.max_fee_per_gas() == s.max_fee;
            // The owners' signatures inside may be an earlier, equally valid set.
            let approved_call = s.digest != approved.digest || {
                let mut wanted = Exec::abi_decode(&approved.calldata).map_err(|_| differs())?;
                wanted.signatures = saved.signatures.clone();
                saved.abi_encode() == wanted.abi_encode()
            };
            if !same || !approved_call {
                return Err(differs());
            }
        }
        Ok(())
    }
}

fn unread(e: alloy::transports::TransportError) -> String {
    format!("the network couldn't say whether the setup went out: {e}")
}

/// The saved transaction that ran, or is out. A read that fails is an error, never "not out".
async fn found(plain: &crate::chain::RootProvider, record: &Record) -> Result<Option<Out>, String> {
    let mut reverted = None;
    for s in record.sent.iter().rev() {
        let out = Out {
            hash: s.hash,
            digest: s.digest,
        };
        match plain
            .get_transaction_receipt(s.hash)
            .await
            .map_err(unread)?
        {
            Some(r) if r.status() => return Ok(Some(out)),
            // Another one may still have run; only at the number in use does a failure end it.
            Some(_) if record.sent.last().is_some_and(|l| l.nonce == s.nonce) => {
                reverted = Some(out)
            }
            _ => {}
        }
    }
    if reverted.is_some() {
        return Ok(reverted);
    }
    for s in record.sent.iter().rev() {
        let known: Option<serde_json::Value> = plain
            .raw_request("eth_getTransactionByHash".into(), (s.hash,))
            .await
            .map_err(unread)?;
        if known.is_some_and(|t| !t.is_null()) {
            return Ok(Some(Out {
                hash: s.hash,
                digest: s.digest,
            }));
        }
    }
    Ok(None)
}

async fn standing(plain: &crate::chain::RootProvider, record: &Record) -> Result<Standing, String> {
    let Some(last) = record.sent.last() else {
        return Ok(Standing::Free);
    };
    // The number first: a transaction mined between the two reads then has its receipt.
    let mined = plain
        .get_transaction_count(record.operator)
        .await
        .map_err(unread)?;
    if let Some(out) = found(plain, record).await? {
        return Ok(Standing::Out(out));
    }
    if mined > last.nonce {
        return Ok(Standing::Taken);
    }
    let pending = plain
        .get_transaction_count(record.operator)
        .pending()
        .await
        .map_err(unread)?;
    Ok(if pending > last.nonce {
        Standing::Blocked
    } else {
        Standing::Free
    })
}

/// Whether the number is really used up by a transaction that isn't ours. One connection can lag
/// behind its own answers, so a second one is asked; without one, the same again in a later block.
async fn surely_taken(
    plain: &crate::chain::RootProvider,
    approved: &Approved<'_>,
    record: &mut Record,
    journal: &Path,
) -> Result<Option<Out>, String> {
    let number = record.sent.last().map_or(0, |s| s.nonce);
    for other in approved.others {
        if right_network(other, approved.chain_id).await.is_err() {
            continue;
        }
        let Ok(mined) = other.get_transaction_count(record.operator).await else {
            continue;
        };
        let Ok(found) = found(other, record).await else {
            continue;
        };
        return match found {
            Some(out) => Ok(Some(out)),
            None if mined > number => Ok(None),
            None => Err("two connections disagree on whether the setup can still land".into()),
        };
    }
    let block = plain.get_block_number().await.map_err(unread)?;
    if record.taken_at.is_some_and(|first| block > first) {
        return Ok(None);
    }
    if record.taken_at.is_none() {
        record.taken_at = Some(block);
        persist(journal, record)?;
    }
    Err("whether the setup can still land is read again in a later block".into())
}

/// Which saved setup ran at a Safe nonce that is used up now: for the answer to a try that comes
/// after it. `None` when Orbit saved none, or none of the saved ones is found.
pub(crate) async fn ran(
    plain: &crate::chain::RootProvider,
    journal: &Path,
) -> Result<Option<Out>, String> {
    match load(journal)? {
        Some(record) => found(plain, &record).await,
        None => Ok(None),
    }
}

/// The fees of a transaction signed now.
struct Offer {
    max_fee: u128,
    tip: u128,
    legacy: bool,
}

/// The least offer a node takes in place of `old`.
fn over(old: &Offer) -> Offer {
    let step = |v: u128| v.saturating_add(v.div_ceil(8)).max(v.saturating_add(1));
    Offer {
        max_fee: step(old.max_fee),
        tip: step(old.tip),
        legacy: old.legacy,
    }
}

/// Signs the setup at `nonce`. Reads only; nothing is sent. `replaces`: the offer to go over, and the
/// most that may cost.
async fn sign(
    wallet: &EthereumWallet,
    endpoint: &alloy::transports::http::reqwest::Url,
    plain: &crate::chain::RootProvider,
    approved: &Approved<'_>,
    nonce: u64,
    replaces: Option<(Offer, Option<U256>)>,
) -> Result<Sent, SignStop> {
    let operator = wallet.default_signer().address();
    let mut tx = TransactionRequest::default()
        .with_from(operator)
        .with_chain_id(approved.chain_id)
        .with_kind(TxKind::Call(approved.safe))
        .with_value(U256::ZERO)
        .with_input(approved.calldata.clone());
    let gas = plain
        .estimate_gas(tx.clone())
        .await
        .map_err(|e| SignStop::Before(Before::Estimate(e.to_string())))?;
    tx = tx.with_nonce(nonce).with_gas_limit(gas);
    if let Some((old, most)) = replaces {
        let least = over(&old);
        let other =
            |e: alloy::transports::TransportError| SignStop::Before(Before::Other(e.to_string()));
        // What the network asks now, the least it takes, and the tip.
        let (mut offer, needed, tip) = if least.legacy {
            let price = plain.get_gas_price().await.map_err(other)?;
            (price.max(least.max_fee), price, 0)
        } else {
            let fresh = plain.estimate_eip1559_fees().await.map_err(other)?;
            let tip = fresh.max_priority_fee_per_gas.max(least.tip);
            (
                fresh.max_fee_per_gas.max(least.max_fee).max(tip),
                // The estimate has room for the base fee to double.
                fresh.max_fee_per_gas.div_ceil(2),
                tip,
            )
        };
        // With the data fee on Base: the same figure the funding list shows.
        let cost = crate::writes::protection_budget::quote_budget(
            plain,
            approved.chain_id,
            gas,
            approved.calldata.len(),
            offer,
        )
        .await
        .map_err(|e| SignStop::Before(Before::Other(e.to_string())))?;
        let most = most.unwrap_or_default();
        if cost > most {
            // A smaller offer within the ceiling still counts, when a node takes it today.
            let data = cost.saturating_sub(U256::from(gas) * U256::from(offer));
            let fits = u128::try_from(most.saturating_sub(data) / U256::from(gas.max(1)))
                .unwrap_or(u128::MAX);
            if fits < least.max_fee || fits < needed || fits < tip {
                return Err(SignStop::OverBudget(cost));
            }
            offer = fits;
        }
        tx = if least.legacy {
            tx.with_gas_price(offer)
        } else {
            tx.with_max_fee_per_gas(offer)
                .with_max_priority_fee_per_gas(tip)
        };
    }
    if let Some((have, need)) =
        crate::writes::execute::operator_gas_short(plain, operator, &tx, gas).await
    {
        return Err(SignStop::Before(Before::GasShort { have, need }));
    }
    let signing = ProviderBuilder::new()
        .wallet(wallet.clone())
        .connect_client(crate::chain::pacing::client(endpoint.clone()));
    let filled = signing
        .fill(tx)
        .await
        .map_err(|e| SignStop::Before(Before::Other(e.to_string())))?;
    let envelope = filled
        .as_envelope()
        .ok_or_else(|| SignStop::Before(Before::Other("the signature is unavailable".into())))?;
    let raw: Bytes = envelope.encoded_2718().into();
    Ok(Sent {
        digest: approved.digest,
        nonce,
        hash: keccak256(&raw),
        gas,
        max_fee: envelope.max_fee_per_gas(),
        tip: envelope.max_priority_fee_per_gas().unwrap_or_default(),
        legacy: envelope.max_priority_fee_per_gas().is_none(),
        raw: Some(raw),
        refused: false,
    })
}

enum SignStop {
    Before(Before),
    /// What it would cost now.
    OverBudget(U256),
}

/// The network behind the connection is the approved one.
async fn right_network(plain: &crate::chain::RootProvider, chain_id: u64) -> Result<(), String> {
    match plain.get_chain_id().await {
        Ok(id) if id == chain_id => Ok(()),
        Ok(_) => Err("the connection answers for another network".into()),
        Err(e) => Err(e.to_string()),
    }
}

/// Whether the network's fee is now above all that `s` offers. Unread is `false`: the same bytes may
/// always go out again.
async fn priced_out(plain: &crate::chain::RootProvider, s: &Sent) -> bool {
    matches!(
        plain.get_block_by_number(BlockNumberOrTag::Latest).await,
        Ok(Some(b)) if b.header.base_fee_per_gas.is_some_and(|base| u128::from(base) > s.max_fee)
    )
}

/// One try: finds the setup if it is out, or sends it at most once. The caller holds the send lock
/// and gate for this call only, has just read the Safe, and waits for the receipt.
pub(crate) async fn once(
    wallet: &EthereumWallet,
    endpoint: &alloy::transports::http::reqwest::Url,
    plain: &crate::chain::RootProvider,
    approved: &Approved<'_>,
    journal: &Path,
) -> Result<Out, NotOut> {
    let operator = wallet.default_signer().address();
    let unclear = |why: String| NotOut::MayBeOut {
        why,
        kind: Unsure::NoAnswer,
    };
    // A saved transaction that can't be read or isn't this Safe nonce's may be out: sign no other.
    let mut record = load(journal).map_err(unclear)?;
    if let Some(r) = &mut record {
        r.validate(approved, operator).map_err(unclear)?;
        r.expire(chrono::Utc::now().timestamp());
    }
    // From here on "nothing was sent" is said only when no earlier one may be out.
    let unsure = record.as_ref().is_some_and(Record::unsure);
    let before = |stop: Before| {
        if unsure {
            unclear(match stop {
                Before::Estimate(w) | Before::Held(w) | Before::Stopped(w) | Before::Other(w) => w,
                Before::GasShort { .. } => "the agent's wallet needs more gas".into(),
            })
        } else {
            NotOut::NothingSent(stop)
        }
    };
    right_network(plain, approved.chain_id)
        .await
        .map_err(|e| before(Before::Other(e)))?;

    // The owner's yes is for the figure Orbit asked about, for this approval.
    let most = match approved.yes {
        Some(yes)
            if record
                .as_ref()
                .is_some_and(|r| r.asked == Some((approved.digest, yes))) =>
        {
            Some(yes)
        }
        _ => approved.budget,
    };
    // `Some(number)`: sign at this number, over the offer when one may still be in it.
    let (number, replaces, repeat) = match &mut record {
        None => (None, None, false),
        Some(r) => match standing(plain, r).await.map_err(unclear)? {
            Standing::Out(out) => return Ok(out),
            Standing::Taken => match surely_taken(plain, approved, r, journal).await {
                Ok(Some(out)) => return Ok(out),
                Ok(None) => (None, None, false),
                Err(why) => return Err(unclear(why)),
            },
            Standing::Blocked => {
                return Err(NotOut::MayBeOut {
                    why: "another transaction of the agent's wallet goes first".into(),
                    kind: Unsure::Blocked,
                });
            }
            Standing::Free => {
                let last = r
                    .sent
                    .last()
                    .ok_or_else(|| unclear("no saved one".into()))?;
                let here = || {
                    r.sent
                        .iter()
                        .filter(|s| s.nonce == last.nonce && !s.refused)
                };
                let offer = here().map(|s| s.max_fee).max().map(|max_fee| Offer {
                    max_fee,
                    tip: here().map(|s| s.tip).max().unwrap_or_default(),
                    legacy: last.legacy,
                });
                let same = last.digest == approved.digest && last.raw.is_some() && !last.refused;
                let repeat = same && !priced_out(plain, last).await;
                (Some(last.nonce), offer.map(|o| (o, most)), repeat)
            }
        },
    };
    let mut record = record.unwrap_or(Record {
        chain_id: approved.chain_id,
        operator,
        safe: approved.safe,
        safe_nonce: approved.safe_nonce,
        until: approved.until,
        sent: vec![],
        asked: None,
        taken_at: None,
    });
    if repeat {
        let nonce = number.unwrap_or_default();
        (approved.number_free)((nonce, false)).map_err(|e| before(Before::Held(e)))?;
    } else {
        let nonce = match number {
            Some(n) => n,
            None => plain
                .get_transaction_count(operator)
                .pending()
                .await
                .map_err(|e| before(Before::Other(e.to_string())))?,
        };
        (approved.number_free)((nonce, number.is_none())).map_err(|e| before(Before::Held(e)))?;
        if record.sent.iter().filter(|s| !s.refused).count() >= MOST {
            return Err(NotOut::MayBeOut {
                why: "too many tries for this setup".into(),
                kind: Unsure::TooMany,
            });
        }
        let new = match sign(wallet, endpoint, plain, approved, nonce, replaces).await {
            Ok(new) => new,
            Err(SignStop::Before(stop)) => return Err(before(stop)),
            Err(SignStop::OverBudget(fee)) => {
                let kind = match record.sent.last() {
                    Some(s) if s.digest == approved.digest => Unsure::FeesRose(fee),
                    _ => Unsure::EarlierOpen(fee),
                };
                record.asked = Some((approved.digest, fee));
                persist(journal, &record).map_err(unclear)?;
                return Err(NotOut::MayBeOut {
                    why: "going over the saved transaction costs more than the owner has seen"
                        .into(),
                    kind,
                });
            }
        };
        record.sent.retain(|s| !s.refused);
        record.sent.push(new);
        record.asked = None;
        record.taken_at = None;
        record.until = approved.until;
        record
            .validate(approved, operator)
            .map_err(|e| before(Before::Other(e)))?;
    }
    // Read last, right before the send.
    if let Err(why) = (approved.still_allowed)(()) {
        return Err(if unsure {
            NotOut::MayBeOut {
                why,
                kind: Unsure::Stopped,
            }
        } else {
            NotOut::NothingSent(Before::Stopped(why))
        });
    }
    // The signed bytes are on disk before they go out.
    persist(journal, &record).map_err(|e| before(Before::Other(e)))?;
    let (hash, raw) = match record.sent.last() {
        Some(Sent {
            hash,
            raw: Some(raw),
            ..
        }) => (*hash, raw.clone()),
        _ => return Err(before(Before::Other("no signed transaction".into()))),
    };
    let out = Out {
        hash,
        digest: approved.digest,
    };
    let why = match plain.send_raw_transaction(&raw).await {
        Ok(p) if *p.tx_hash() == hash => return Ok(out),
        Ok(_) => "the network answered for another transaction".to_string(),
        Err(e) => {
            let why = e.to_string();
            let text = why.to_ascii_lowercase();
            if text.contains("already known") || text.contains("known transaction") {
                return Ok(out);
            }
            // Refused in plain words, and no node has it. A repeat's refusal says nothing about the
            // sends before it.
            if !repeat && e.as_error_resp().is_some() && plainly_refused(&why) {
                match found(plain, &record).await {
                    Ok(Some(out)) => return Ok(out),
                    Ok(None) => {
                        if let Some(last) = record.sent.last_mut() {
                            last.refused = true;
                        }
                        if persist(journal, &record).is_ok() && !record.unsure() {
                            return Err(NotOut::Refused(why));
                        }
                    }
                    Err(_) => {}
                }
            }
            why
        }
    };
    // Refused or unanswered, and perhaps out all the same.
    match found(plain, &record).await {
        Ok(Some(out)) => Ok(out),
        _ => Err(unclear(why)),
    }
}
