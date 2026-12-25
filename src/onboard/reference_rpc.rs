//! Orbit's built-in public endpoints as an independent reference.
//!
//! The agent may change a set-up chain's connection from MCP. Three things
//! keep that from deciding what Orbit believes:
//!
//! 1. **Adoption.** Before a new connection is used for a chain that already
//!    has a configured Safe, it must show the same block at the same height as
//!    a reference endpoint, and the same wallets and approvals for every Safe
//!    (against the recorded owner set, or the reference when none is recorded).
//!    No reference that answers means no adoption.
//! 2. **Owner records.** A first owner record ([`super::owner_pin`]) is read
//!    only from reference endpoints, and at least two must agree. The
//!    configured connection is never asked.
//! 3. **Spot checks.** While running, the values policy reads (wallets,
//!    approvals, the accounting currency, token balances and oracle prices of
//!    what the Safe holds) are compared with a reference at one settled block.
//!    A difference pauses live actions on that chain until a later check
//!    agrees again.
//!
//! The reference list is compiled into Orbit
//! ([`crate::kit_chain::public_rpcs_for`]); nothing the agent can edit
//! reaches it. Comparisons are exact, at one block number chosen from the
//! reference's own finalized block, so no tolerance is invented.

use alloy::{
    primitives::{Address, B256, Bytes},
    providers::Provider as _,
    rpc::types::TransactionRequest,
    sol_types::SolCall as _,
};
use std::path::{Path, PathBuf};

use crate::chain::RootProvider;

#[cfg(test)]
thread_local! {
    static TEST_REFERENCES: std::cell::RefCell<Option<Vec<String>>> =
        const { std::cell::RefCell::new(None) };
}

/// Point the reference list at local stubs for this test thread. Tests never
/// reach the real public endpoints: without an override the list is empty.
#[cfg(test)]
pub fn set_test_references(urls: Vec<String>) {
    TEST_REFERENCES.with(|r| *r.borrow_mut() = Some(urls));
}

#[cfg(test)]
thread_local! {
    static TEST_SKIP_ADOPTION: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// For tests about something else (setup scope, wording, list order) whose
/// stub endpoints answer only `eth_chainId`: skip the reference comparison on
/// this test thread. Test builds only; the adoption tests never call it.
#[cfg(test)]
pub fn skip_adoption_check_on_this_test_thread() {
    TEST_SKIP_ADOPTION.with(|s| s.set(true));
}

/// Whether this test thread skips the reference comparison (and the owner-signature rule
/// for a connection change that rides on it).
#[cfg(test)]
pub fn adoption_check_skipped() -> bool {
    TEST_SKIP_ADOPTION.with(|s| s.get())
}

/// The reference endpoints for `chain`. Compiled in; never from config.
pub fn endpoints(chain: &str) -> Vec<String> {
    #[cfg(test)]
    {
        let _ = chain;
        TEST_REFERENCES.with(|r| r.borrow().clone().unwrap_or_default())
    }
    #[cfg(not(test))]
    {
        // TEST-ONLY, `acceptance-fixtures` builds only: local forks.
        if let Some(list) =
            crate::acceptance_fixtures::reference_override(&crate::kit_chain::canonicalize(chain))
        {
            return list;
        }
        crate::kit_chain::public_rpcs_for(chain)
            .into_iter()
            .map(str::to_string)
            .collect()
    }
}

/// The order the references are asked in for confirming facts and forking live trial runs:
/// the compiled-in list led by the endpoint that takes bursts
/// ([`crate::kit_chain::reference_rpcs_for`]), with any endpoint that recently asked Orbit to
/// wait moved last. Never from config, and never the configured connection.
pub fn rotation(chain: &str) -> Vec<String> {
    #[cfg(test)]
    let list = {
        let _ = chain;
        TEST_REFERENCES.with(|r| r.borrow().clone().unwrap_or_default())
    };
    #[cfg(not(test))]
    let list =
        crate::acceptance_fixtures::reference_override(&crate::kit_chain::canonicalize(chain))
            .unwrap_or_else(|| {
                crate::kit_chain::reference_rpcs_for(chain)
                    .into_iter()
                    .map(str::to_string)
                    .collect()
            });
    super::reference_reads::rotate(list)
}

/// Each reference read is bounded so a slow public endpoint cannot stall a
/// caller holding the send lock.
pub(crate) const REFERENCE_READ_TIMEOUT_S: u64 = 10;

fn connect(url: &str) -> Option<RootProvider> {
    crate::chain::provider_from_endpoints(&[url.to_string()], "reference").ok()
}

/// The pause before the one retry of a read that went unanswered.
pub(crate) const READ_RETRY_PAUSE: std::time::Duration = std::time::Duration::from_millis(500);

/// A read, asked again once after [`READ_RETRY_PAUSE`] when `unanswered` says the first answer was
/// none (a rate limit, a dropped connection). Both tries share the one
/// [`REFERENCE_READ_TIMEOUT_S`] bound, so the slowest case is no slower. Only reads come here:
/// nothing that sends is ever asked twice.
async fn read_twice<T, Fut>(
    mut read: impl FnMut() -> Fut,
    unanswered: impl Fn(&T) -> bool,
) -> Option<T>
where
    Fut: std::future::Future<Output = T>,
{
    tokio::time::timeout(
        std::time::Duration::from_secs(REFERENCE_READ_TIMEOUT_S),
        async {
            let first = read().await;
            if !unanswered(&first) {
                return first;
            }
            tokio::time::sleep(READ_RETRY_PAUSE).await;
            read().await
        },
    )
    .await
    .ok()
}

async fn bounded<T, Fut>(read: impl FnMut() -> Fut) -> Option<T>
where
    Fut: std::future::Future<Output = Option<T>>,
{
    read_twice(read, Option::is_none).await.flatten()
}

/// The oldest settled block a reference is compared at. Normal final blocks are seconds old on
/// HyperEVM and up to about 25 minutes old on Base and Ethereum; a public endpoint can also answer
/// with a much older one.
pub(crate) const SETTLED_BLOCK_MAX_AGE_S: u64 = 3_600;
/// How often a reference is asked for a settled block that is recent enough: another machine behind
/// the same address may have one.
const SETTLED_TRIES: usize = 3;
/// An old answer is only asked again this soon, so a slow endpoint doesn't use up the time its
/// callers have for the others.
const SETTLED_RETRY_WINDOW: std::time::Duration = std::time::Duration::from_secs(3);

pub(crate) fn is_recent(timestamp: u64, now: u64) -> bool {
    now.saturating_sub(timestamp) <= SETTLED_BLOCK_MAX_AGE_S
}

/// The endpoint's finalized block, or its newest one when it does not serve the finalized tag:
/// number and timestamp.
async fn settled_block(p: &RootProvider) -> Option<(u64, u64)> {
    use alloy::eips::BlockNumberOrTag::{Finalized, Latest};
    let block = match p.get_block_by_number(Finalized).await {
        Ok(Some(b)) => b,
        _ => p.get_block_by_number(Latest).await.ok().flatten()?,
    };
    Some((block.header.number, block.header.timestamp))
}

/// The settled height to compare at. `None` when the endpoint doesn't answer (asked twice, as every
/// reference read) or only with a block older than [`SETTLED_BLOCK_MAX_AGE_S`].
async fn settled_height(p: &RootProvider) -> Option<u64> {
    let read = async {
        let started = std::time::Instant::now();
        let mut unanswered = 0;
        for again in 0..SETTLED_TRIES {
            if again > 0 {
                tokio::time::sleep(READ_RETRY_PAUSE).await;
            }
            match settled_block(p).await {
                Some((number, timestamp)) => {
                    let now = u64::try_from(chrono::Utc::now().timestamp()).ok()?;
                    if is_recent(timestamp, now) {
                        return Some(number);
                    }
                    if started.elapsed() >= SETTLED_RETRY_WINDOW {
                        return None;
                    }
                }
                None if unanswered == 1 => return None,
                None => unanswered += 1,
            }
        }
        None
    };
    let limit = std::time::Duration::from_secs(REFERENCE_READ_TIMEOUT_S);
    tokio::time::timeout(limit, read).await.ok().flatten()
}

/// Every reference in `urls` that answers with a recent settled block, and that height, in the
/// order of `urls`. Asked side by side: one slow endpoint costs its own time only.
async fn settled_references(urls: Vec<String>) -> Vec<(RootProvider, u64)> {
    let asked = urls
        .iter()
        .filter_map(|url| connect(url))
        .map(|p| async move {
            let h = settled_height(&p).await?;
            Some((p, h))
        });
    let answers = futures::future::join_all(asked).await;
    answers.into_iter().flatten().collect()
}

async fn head(p: &RootProvider) -> Option<u64> {
    bounded(|| async { p.get_block_number().await.ok() }).await
}

async fn block_hash(p: &RootProvider, h: u64) -> Option<B256> {
    bounded(|| async {
        // Only the block asked for counts; a header for another number is no answer.
        p.get_block_by_number(h.into())
            .await
            .ok()
            .flatten()
            .filter(|b| b.header.number == h)
            .map(|b| b.header.hash)
    })
    .await
}

/// One call on the owner's connection at `h`, classified as the reference side is: `Ok(Some)`
/// a value, `Ok(None)` the call itself reverts (code 3 or the node's "revert" words),
/// `Err(NoAnswer)` anything else (a rate limit, a timeout, "missing trie node"): never read
/// as "this call fails".
async fn raw_call(
    p: &RootProvider,
    to: Address,
    data: Vec<u8>,
    h: u64,
) -> Result<Option<Bytes>, NoAnswer> {
    raw_call_from(p, None, to, data, h).await
}

/// The owner's connection gave no answer (not a revert).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NoAnswer;

/// [`raw_call`] sent from `from`: the accounting batch is operator-gated
/// on-chain, so it is read from the operator exactly as the snapshot reads it.
async fn raw_call_from(
    p: &RootProvider,
    from: Option<Address>,
    to: Address,
    data: Vec<u8>,
    h: u64,
) -> Result<Option<Bytes>, NoAnswer> {
    let mut tx = TransactionRequest::default().to(to).input(data.into());
    if let Some(from) = from {
        tx = tx.from(from);
    }
    match side(bounded_r(|| p.call(tx.clone()).block(h.into())).await) {
        Side::Got(b) => Ok(Some(b)),
        Side::Reverted => Ok(None),
        Side::Network | Side::Refused => Err(NoAnswer),
    }
}

async fn code_at(p: &RootProvider, who: Address, h: u64) -> Option<Bytes> {
    bounded(|| async { p.get_code_at(who).block_id(h.into()).await.ok() }).await
}

async fn owners_at(p: &RootProvider, safe: Address, h: u64) -> Option<(Vec<Address>, u64)> {
    bounded(|| async { super::owner_pin::read_at(p, safe, h).await.ok() }).await
}

/// A reference that answered, and the settled height it offered.
async fn first_reference(chain: &str) -> Option<(RootProvider, u64)> {
    for url in endpoints(chain) {
        let Some(p) = connect(&url) else { continue };
        if let Some(h) = settled_height(&p).await {
            return Some((p, h));
        }
    }
    None
}

/// The wallets and approvals for `safe` that at least `min_agree` reference
/// endpoints report at one common settled height. Any reference that answers
/// differently refuses; too few answers refuses. One whose settled block is old is no answer.
pub async fn agreed_owner_set(
    chain: &str,
    safe: Address,
    min_agree: usize,
) -> Result<(Vec<Address>, u64), String> {
    let refs = settled_references(endpoints(chain)).await;
    let Some(h) = refs.iter().map(|(_, h)| *h).min() else {
        return Err(NO_REFERENCE.into());
    };
    let mut answers: Vec<(Vec<Address>, u64)> = Vec::new();
    for (p, _) in &refs {
        if let Some((mut owners, t)) = owners_at(p, safe, h).await {
            owners.sort();
            answers.push((owners, t));
        }
    }
    if answers.len() < min_agree.max(1) {
        return Err(NO_REFERENCE.into());
    }
    if answers.windows(2).any(|w| w[0] != w[1]) {
        return Err(
            "Orbit's reference connections disagree about who controls this Safe, so nothing \
             was recorded. Try again in a few minutes."
                .into(),
        );
    }
    Ok(answers.swap_remove(0))
}

/// [`agreed_owner_set`] for a read the agent waits on, with the same rule (every reachable
/// reference is asked, all must agree, at least `min_agree` must answer), asked in
/// [`rotation`] order and bounded as a whole by `deadline`. The deadline refuses like too few
/// answers.
pub async fn agreed_owner_set_quick(
    chain: &str,
    safe: Address,
    min_agree: usize,
    deadline: std::time::Duration,
) -> Result<(Vec<Address>, u64), String> {
    let read = async {
        let refs = settled_references(rotation(chain)).await;
        let Some(h) = refs.iter().map(|(_, h)| *h).min() else {
            return Err(NO_REFERENCE.to_string());
        };
        let mut answers: Vec<(Vec<Address>, u64)> = Vec::new();
        for (p, _) in &refs {
            if let Some((mut owners, t)) = owners_at(p, safe, h).await {
                owners.sort();
                answers.push((owners, t));
            }
        }
        if answers.len() < min_agree.max(1) {
            return Err(NO_REFERENCE.to_string());
        }
        if answers.windows(2).any(|w| w[0] != w[1]) {
            return Err(
                "Orbit's reference connections disagree about who controls this Safe, \
                        so nothing was recorded. Try again in a few minutes."
                    .to_string(),
            );
        }
        Ok(answers.swap_remove(0))
    };
    tokio::time::timeout(deadline, read)
        .await
        .unwrap_or_else(|_| Err(NO_REFERENCE.to_string()))
}

/// The oldest newest block [`new_wallet_owners`] reads at.
const NEWEST_BLOCK_MAX_AGE_S: u64 = 120;
/// The most one [`new_wallet_owners`] takes.
const NEW_WALLET_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

/// What the references say about a wallet their settled block may not have yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NewWallet {
    /// The settled block has the wallet, or no reference could say: only the settled block counts.
    NotNew,
    /// The settled block has no contract at the address.
    New {
        /// The owners and approvals at one recent block, when two references or more answered
        /// there and all of them agree. The caller compares them with Orbit's own record.
        owners: Option<(Vec<Address>, u64)>,
        /// How old the settled block is.
        settled_age_s: Option<u64>,
    },
}

/// The owners of a wallet that is newer than the references' settled block. Only for the browser
/// connection (`browser_owners`), and only beside Orbit's own setup record: every other approval
/// reads [`agreed_owner_set`].
pub async fn new_wallet_owners(chain: &str, safe: Address) -> NewWallet {
    tokio::time::timeout(
        NEW_WALLET_READ_TIMEOUT,
        read_new_wallet(endpoints(chain), safe),
    )
    .await
    .unwrap_or(NewWallet::NotNew)
}

async fn read_new_wallet(urls: Vec<String>, safe: Address) -> NewWallet {
    let refs = settled_references(urls).await;
    // The height `agreed_owner_set` reads at.
    let Some(settled) = refs.iter().map(|(_, h)| *h).min() else {
        return NewWallet::NotNew;
    };
    let codes: Vec<Option<Bytes>> =
        futures::future::join_all(refs.iter().map(|(p, _)| code_at(p, safe, settled))).await;
    // A read that failed is not "no contract"; one reference that has the wallet settles it.
    if codes.iter().all(Option::is_none) || codes.iter().flatten().any(|c| !c.is_empty()) {
        return NewWallet::NotNew;
    }
    let (owners, settled_age_s) = tokio::join!(
        owners_at_a_recent_block(&refs, safe),
        settled_age(&refs, settled)
    );
    NewWallet::New {
        owners,
        settled_age_s,
    }
}

/// The owners and approvals at the lowest of the references' newest blocks. A reference whose
/// newest block is old is no answer; fewer than two answers, or two that differ, give `None`.
async fn owners_at_a_recent_block(
    refs: &[(RootProvider, u64)],
    safe: Address,
) -> Option<(Vec<Address>, u64)> {
    let newest = futures::future::join_all(refs.iter().map(|(p, _)| recent_head(p))).await;
    let at = newest.iter().flatten().min().copied()?;
    let asked = refs
        .iter()
        .zip(&newest)
        .filter(|(_, n)| n.is_some())
        .map(|((p, _), _)| owners_at(p, safe, at));
    let mut answers: Vec<(Vec<Address>, u64)> = futures::future::join_all(asked)
        .await
        .into_iter()
        .flatten()
        .map(|(mut owners, t)| {
            owners.sort();
            (owners, t)
        })
        .collect();
    if answers.len() < 2 || answers.windows(2).any(|w| w[0] != w[1]) {
        return None;
    }
    answers.pop()
}

/// The endpoint's newest block, when it is at most [`NEWEST_BLOCK_MAX_AGE_S`] old.
async fn recent_head(p: &RootProvider) -> Option<u64> {
    let block = bounded(|| async {
        p.get_block_by_number(alloy::eips::BlockNumberOrTag::Latest)
            .await
            .ok()
            .flatten()
    })
    .await?;
    (age_s(block.header.timestamp)? <= NEWEST_BLOCK_MAX_AGE_S).then_some(block.header.number)
}

async fn settled_age(refs: &[(RootProvider, u64)], settled: u64) -> Option<u64> {
    let asked = refs.iter().map(|(p, _)| {
        bounded(move || async move {
            p.get_block_by_number(settled.into())
                .await
                .ok()
                .flatten()
                .filter(|b| b.header.number == settled)
                .map(|b| b.header.timestamp)
        })
    });
    let made = futures::future::join_all(asked)
        .await
        .into_iter()
        .flatten()
        .next()?;
    age_s(made).filter(|age| *age <= SETTLED_BLOCK_MAX_AGE_S)
}

fn age_s(timestamp: u64) -> Option<u64> {
    let now = u64::try_from(chrono::Utc::now().timestamp()).ok()?;
    Some(now.saturating_sub(timestamp))
}

/// Said when no reference endpoint answered (or too few for agreement).
pub const NO_REFERENCE: &str = "Orbit could not reach enough of its own reference connections \
     for this network to check it, so nothing was changed. Try again in a few minutes.";

/// Why a new connection was not adopted. Fixed sentences: both the MCP tool
/// and the owner page show them as they are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdoptionRefusal {
    /// The new connection did not answer the checks.
    CandidateUnreadable,
    /// No reference endpoint answered, so a Safe with no owner record could
    /// not be checked. Never for a Safe that has one.
    NoReference,
    /// Another network: a different chain id, or (for a Safe with no owner
    /// record) a different block at the references' settled height.
    DifferentChain,
    /// Different wallets or approvals for a configured Safe.
    DifferentOwners,
    /// A new connection kept asking Orbit to slow down past its budget, so it could not be
    /// checked. Waiting helps.
    CandidateRateLimited,
}

impl AdoptionRefusal {
    pub const fn sentence(self) -> &'static str {
        match self {
            AdoptionRefusal::CandidateUnreadable => {
                "The new network connection did not answer Orbit's checks, so it was not saved. \
                 Check the address and try again."
            }
            AdoptionRefusal::NoReference => {
                "Orbit could not reach its own reference connections for this network to check \
                 the new one, so it was not saved. Try again in a few minutes."
            }
            AdoptionRefusal::DifferentChain => {
                "The new network connection is on another network, so it was not saved. Check \
                 that the address is for this network and try again."
            }
            AdoptionRefusal::DifferentOwners => {
                "The new network connection reports different wallets controlling your Safe \
                 than Orbit has on record, so it was not saved. Use a connection from a \
                 provider you trust."
            }
            AdoptionRefusal::CandidateRateLimited => {
                "One of the new connections kept asking Orbit to slow down, so it couldn't be \
                 checked; nothing was saved. Try again in a minute."
            }
        }
    }
    /// Whether trying again later can change the answer.
    pub fn retry(self) -> bool {
        matches!(
            self,
            AdoptionRefusal::CandidateRateLimited | AdoptionRefusal::NoReference
        )
    }
    pub fn code(self) -> &'static str {
        match self {
            AdoptionRefusal::CandidateUnreadable => "rpc_check_unanswered",
            AdoptionRefusal::NoReference => "rpc_reference_unreachable",
            AdoptionRefusal::DifferentChain => "rpc_history_differs",
            AdoptionRefusal::DifferentOwners => "rpc_owners_differ",
            AdoptionRefusal::CandidateRateLimited => "rpc_check_rate_limited",
        }
    }
}

/// A configured Safe on the chain whose connection is changing.
#[derive(Debug, Clone)]
pub struct SafeOnChain {
    pub safe: Address,
    /// The recorded owner set, when there is one.
    pub pin: Option<super::owner_pin::OwnerPin>,
}

/// The Safes configured on `chain` (by chain id), with their records.
pub fn safes_on_chain(settings: &crate::settings::Settings, chain: &str) -> Vec<SafeOnChain> {
    let Some(id) = crate::chain::chain_id_for(chain) else {
        return Vec::new();
    };
    settings
        .machines
        .values()
        .filter(|c| !c.safe.is_zero() && crate::chain::chain_id_for(&c.chain) == Some(id))
        .map(|c| SafeOnChain {
            safe: c.safe,
            pin: super::owner_pin::trusted(
                &settings.state_dir(),
                &super::owner_pin::quick_setup_chain_key(&c.chain),
                id,
                c.safe,
            )
            .ok()
            .flatten(),
        })
        .collect()
}

/// Check every endpoint of a new connection list before it is adopted for a
/// chain with configured Safes. Every endpoint must pass: reads hedge across
/// the whole list, so any one of them can answer. Paced with the default
/// `[fork]` knobs; the tools pass the owner's own ([`check_adoption_tuned`]).
pub async fn check_adoption(
    urls: &[String],
    chain: &str,
    safes: &[SafeOnChain],
) -> Result<(), AdoptionRefusal> {
    check_adoption_tuned(
        urls,
        chain,
        safes,
        super::reference_reads::Tuning::default(),
    )
    .await
}

/// A candidate read's failure as a refusal. A "slow down"
/// that outlasted the endpoint's budget is [`AdoptionRefusal::CandidateRateLimited`];
/// anything else, [`AdoptionRefusal::CandidateUnreadable`].
fn candidate_failed(f: super::reference_reads::Fail) -> AdoptionRefusal {
    match f {
        super::reference_reads::Fail::Network(why) if why == super::reference_reads::BUSY => {
            AdoptionRefusal::CandidateRateLimited
        }
        _ => AdoptionRefusal::CandidateUnreadable,
    }
}

/// The candidate's owners and threshold at `h`, asked through `client`.
async fn candidate_owners(
    client: &super::reference_reads::RefClient,
    safe: Address,
    h: u64,
) -> Result<(Vec<Address>, u64), AdoptionRefusal> {
    use crate::chain::module::ISafe;
    use alloy::sol_types::SolCall as _;
    let owners = client
        .call(None, safe, &ISafe::getOwnersCall {}.abi_encode(), h)
        .await
        .map_err(candidate_failed)?
        .and_then(|b| ISafe::getOwnersCall::abi_decode_returns(&b).ok())
        .ok_or(AdoptionRefusal::CandidateUnreadable)?;
    let threshold = client
        .call(None, safe, &ISafe::getThresholdCall {}.abi_encode(), h)
        .await
        .map_err(candidate_failed)?
        .and_then(|b| ISafe::getThresholdCall::abi_decode_returns(&b).ok())
        .and_then(|t| u64::try_from(t).ok())
        .ok_or(AdoptionRefusal::CandidateUnreadable)?;
    Ok((owners, threshold))
}

/// The candidate's chain id, asked through `client`.
async fn candidate_chain_id(
    client: &super::reference_reads::RefClient,
) -> Result<u64, AdoptionRefusal> {
    use super::reference_reads::Reply;
    match client.request("eth_chainId", serde_json::json!([])).await {
        Reply::Answer(v) => v
            .as_str()
            .and_then(|s| u64::from_str_radix(s.trim_start_matches("0x"), 16).ok())
            .ok_or(AdoptionRefusal::CandidateUnreadable),
        Reply::Unavailable(why) if why == super::reference_reads::BUSY => {
            Err(AdoptionRefusal::CandidateRateLimited)
        }
        _ => Err(AdoptionRefusal::CandidateUnreadable),
    }
}

/// [`check_adoption`] with the owner's `[fork]` knobs.
///
/// Every endpoint of the new list is checked on its own (reads hedge across the list):
/// 1. its chain id is this network's, else [`AdoptionRefusal::DifferentChain`];
/// 2. for each Safe with an owner record (pin), the wallets and approvals it
///    reports at its newest block match the record, else
///    [`AdoptionRefusal::DifferentOwners`]. No reference is asked;
/// 3. a Safe WITHOUT a record keeps the comparison against Orbit's reference
///    connections (the same block at their settled height, the same wallets,
///    approvals and wallet code there), so no Safe is accepted on no
///    evidence; with no reference answering, [`AdoptionRefusal::NoReference`].
///
/// Every candidate read goes through one [`super::reference_reads::RefClient`]
/// per endpoint: a "slow down" (HTTP 429, -32005, -32007, base.drpc.org's
/// code 15 on a non-`eth_call` read) is waited out as the provider says (else
/// `[fork] retry_backoff_ms`) and asked again, within that endpoint's
/// existing budget (`REFERENCE_READ_TIMEOUT_S`) and `[fork] retries`; past
/// it, [`AdoptionRefusal::CandidateRateLimited`].
pub async fn check_adoption_tuned(
    urls: &[String],
    chain: &str,
    safes: &[SafeOnChain],
    tuning: super::reference_reads::Tuning,
) -> Result<(), AdoptionRefusal> {
    if safes.is_empty() {
        return Ok(());
    }
    #[cfg(test)]
    if TEST_SKIP_ADOPTION.with(|s| s.get()) {
        return Ok(());
    }
    let Some(chain_id) = crate::chain::chain_id_for(chain) else {
        return Err(AdoptionRefusal::DifferentChain);
    };
    // Asked only when a Safe has no record, once.
    let unpinned = safes.iter().any(|s| s.pin.is_none());
    let reference = if unpinned {
        let Some((reference, h)) = first_reference(chain).await else {
            return Err(AdoptionRefusal::NoReference);
        };
        let Some(expected_hash) = block_hash(&reference, h).await else {
            return Err(AdoptionRefusal::NoReference);
        };
        Some((reference, h, expected_hash))
    } else {
        None
    };
    for url in urls {
        connect(url).ok_or(AdoptionRefusal::CandidateUnreadable)?;
        let candidate = super::reference_reads::RefClient::new(url, tuning);
        if candidate_chain_id(&candidate).await? != chain_id {
            return Err(AdoptionRefusal::DifferentChain);
        }
        let newest = candidate.head().await.map_err(candidate_failed)?;
        for s in safes {
            match (&s.pin, &reference) {
                (Some(pin), _) => {
                    let (owners, threshold) = candidate_owners(&candidate, s.safe, newest).await?;
                    if !pin.matches(&owners, threshold) {
                        return Err(AdoptionRefusal::DifferentOwners);
                    }
                }
                (None, Some((reference, h, expected_hash))) => {
                    unpinned_agrees(&candidate, newest, reference, *h, *expected_hash, s.safe)
                        .await?;
                }
                (None, None) => return Err(AdoptionRefusal::NoReference),
            }
        }
    }
    Ok(())
}

/// A network with no Safe to compare: every endpoint must show the block Orbit's reference
/// connections have at their settled height.
pub async fn check_history(
    urls: &[String],
    chain: &str,
    tuning: super::reference_reads::Tuning,
) -> Result<(), AdoptionRefusal> {
    let Some((reference, h)) = first_reference(chain).await else {
        return Err(AdoptionRefusal::NoReference);
    };
    let Some(expected_hash) = block_hash(&reference, h).await else {
        return Err(AdoptionRefusal::NoReference);
    };
    for url in urls {
        connect(url).ok_or(AdoptionRefusal::CandidateUnreadable)?;
        let candidate = super::reference_reads::RefClient::new(url, tuning);
        let newest = candidate.head().await.map_err(candidate_failed)?;
        history_agrees(&candidate, newest, h, expected_hash).await?;
    }
    Ok(())
}

/// The candidate shows the reference's block at height `h`.
async fn history_agrees(
    candidate: &super::reference_reads::RefClient,
    newest: u64,
    h: u64,
    expected_hash: B256,
) -> Result<(), AdoptionRefusal> {
    if newest < h {
        return Err(AdoptionRefusal::CandidateUnreadable);
    }
    match candidate.block_hash(h).await {
        Ok(hash) if hash == expected_hash => Ok(()),
        Ok(_) => Err(AdoptionRefusal::DifferentChain),
        Err(f) => Err(candidate_failed(f)),
    }
}

/// A Safe with no owner record: the candidate must show Orbit's references'
/// block at their settled height `h`, and the same wallets, approvals and
/// wallet code there.
async fn unpinned_agrees(
    candidate: &super::reference_reads::RefClient,
    newest: u64,
    reference: &RootProvider,
    h: u64,
    expected_hash: B256,
    safe: Address,
) -> Result<(), AdoptionRefusal> {
    history_agrees(candidate, newest, h, expected_hash).await?;
    let (owners, threshold) = candidate_owners(candidate, safe, h).await?;
    let Some((mut want, t)) = owners_at(reference, safe, h).await else {
        return Err(AdoptionRefusal::NoReference);
    };
    let mut got = owners.clone();
    got.sort();
    want.sort();
    if got != want || t != threshold {
        return Err(AdoptionRefusal::DifferentOwners);
    }
    // Each owner's code, as the reference has it.
    for &o in &owners {
        let Some(want) = code_at(reference, o, h).await else {
            continue; // the reference could not answer this one
        };
        match candidate.code_at(o, h).await {
            Ok(got) if got == want => {}
            Ok(_) => return Err(AdoptionRefusal::DifferentOwners),
            Err(f) => return Err(candidate_failed(f)),
        }
    }
    Ok(())
}

// ── Spot checks ─────────────────────────────────────────────────────────

/// What one Safe's spot check compares.
#[derive(Debug, Clone, Default)]
pub struct SafeProbe {
    pub safe: Address,
    pub module: Address,
    /// Tokens the Safe held at its last valuation.
    pub tokens: Vec<Address>,
    /// The action-time NAV's position values (one accounting batch read),
    /// when the Safe has accounting positions. Only the action check reads it.
    pub position_values: Option<PositionValuesRead>,
}

/// The accounting batch the NAV values the Safe's positions with: the call
/// data, and the operator it is read from (the call is operator-gated).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PositionValuesRead {
    pub caller: Option<Address>,
    pub data: Vec<u8>,
}

/// The `from` a policy read is sent with: the operator for the accounting
/// batch, nobody for every other read.
fn caller_for(probe: &SafeProbe, to: Address, data: &[u8]) -> Option<Address> {
    probe
        .position_values
        .as_ref()
        .filter(|read| to == probe.module && read.data == data)
        .and_then(|read| read.caller)
}

/// The tokens recorded in a valuation's `balances_json`.
pub fn tokens_from_balances_json(json: &str) -> Vec<Address> {
    let Ok(rows) = serde_json::from_str::<Vec<serde_json::Value>>(json) else {
        return Vec::new();
    };
    let mut out: Vec<Address> = rows
        .iter()
        .filter_map(|r| r["address"].as_str()?.parse().ok())
        .collect();
    out.sort();
    out.dedup();
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpotOutcome {
    /// Every compared value was identical.
    Agreed,
    /// A value differed. Carries what differed, in plain words.
    Diverged(String),
    /// The REFERENCE could not answer, so nothing could be checked; the last
    /// recorded state stands. The configured side cannot produce this.
    Unverifiable,
}

/// The exact calls compared for one Safe at height `h`, as (what, to, data).
fn probe_calls(p: &SafeProbe, accounting: Address) -> Vec<(String, Address, Vec<u8>)> {
    use crate::chain::module::{IERC20, IMakinaXModule, IOracleRegistry, ISafe};
    let mut calls = vec![
        (
            "the wallets that control the Safe".to_string(),
            p.safe,
            ISafe::getOwnersCall {}.abi_encode(),
        ),
        (
            "the approvals the Safe needs".to_string(),
            p.safe,
            ISafe::getThresholdCall {}.abi_encode(),
        ),
        (
            "the Safe's accounting currency".to_string(),
            p.module,
            IMakinaXModule::accountingCurrencyCall {}.abi_encode(),
        ),
    ];
    for &token in &p.tokens {
        calls.push((
            format!("the Safe's balance of {token}"),
            token,
            IERC20::balanceOfCall { account: p.safe }.abi_encode(),
        ));
        if token != accounting {
            let data = if accounting.is_zero() {
                IOracleRegistry::getReferencePriceCall { token }.abi_encode()
            } else {
                IOracleRegistry::getPriceCall {
                    baseToken: token,
                    quoteToken: accounting,
                }
                .abi_encode()
            };
            calls.push((format!("the price of {token}"), p.module, data));
        }
    }
    calls
}

/// Said when the configured connection is the side that misbehaves.
const UNCONFIRMED: &str = "Orbit couldn't confirm what your network connection reports";

/// Compare what policy reads through `configured` with a reference.
///
/// Neither side's missing answer is proof, so either can make the check unverifiable (nothing
/// recorded, the last state stands); a connection that never answers is never confirmed
/// either, and the action path judges it on its own facts:
///
/// - **Reference unavailable** (no head, no block, no answer): nothing can be
///   verified, and the last recorded state stands ([`SpotOutcome::Unverifiable`]).
/// - **Configured side without an answer at the pin**: no
///   head, no block at the compared height, or an error that is not a
///   revert where the reference answered: unverifiable too. Only a
///   difference at the same block (number and hash) pauses: another hash,
///   another value or code, or a revert where the reference has a value.
///
/// The values are compared at the reference's newest block, pinned by number and hash (as the
/// send-time check does), once the configured connection serves it, waited for within its
/// budget. A connection still behind the pin only makes this check unverifiable: being behind
/// is not a difference. With private-first simulations the facts block is that connection's
/// own head, so `facts.connection_behind` rarely fires; a stuck connection is caught as
/// `facts.block_already_old` once a reference confirms a higher head.
pub async fn spot_check(
    configured: &RootProvider,
    chain: &str,
    safes: &[SafeProbe],
    tuning: super::reference_reads::Tuning,
) -> SpotOutcome {
    // Both heads at once.
    let (reference, configured_head) = tokio::join!(
        first_reference_url_head(chain),
        bounded_r(|| configured.get_block_number())
    );
    let Some((reference_url, reference, h)) = reference else {
        return SpotOutcome::Unverifiable;
    };
    // A configured side that fails at the network level (429, a rate-limit answer, a timeout, a
    // connection error) is not a disagreement; nothing can be compared, so the last state
    // stands. A connection that does not say which block it is on proves nothing either.
    if !matches!(side(configured_head), Side::Got(_)) {
        return SpotOutcome::Unverifiable;
    }
    if !configured_reaches(configured, h).await {
        return SpotOutcome::Unverifiable;
    }
    spot_check_at(configured, &reference_url, &reference, h, safes, tuning).await
}

/// The spot check's comparison at block `h`: the same block on both sides
/// (number and hash), then every read and every owner's code there.
async fn spot_check_at(
    configured: &RootProvider,
    reference_url: &str,
    reference: &RootProvider,
    h: u64,
    safes: &[SafeProbe],
    tuning: super::reference_reads::Tuning,
) -> SpotOutcome {
    use crate::chain::module::{IMakinaXModule, ISafe};
    let reference = reference.clone();
    // The reference side is read with the error-typed client, so a read it could not be asked
    // (a rate limit, a timeout) is told apart from its own "this call fails". An agreement needs
    // every comparison to have run; any read that could not be asked makes the whole check
    // unverifiable (nothing recorded, nothing lifted). The `[fork]` timing is the same as every
    // other reference read.
    let client = super::reference_reads::RefClient::new(reference_url, tuning);
    let Some(expected) = block_hash(&reference, h).await else {
        return SpotOutcome::Unverifiable;
    };
    match side(bounded_r(|| configured.get_block_by_number(h.into())).await) {
        Side::Got(Some(b)) if b.header.number == h && b.header.hash == expected => {}
        Side::Got(Some(_)) => {
            return SpotOutcome::Diverged(format!(
                "the network connection shows a different block at height {h}"
            ));
        }
        // No block at `h` (a lagging backup or backend answering first with `null`, "header not
        // found", any not-found) proves nothing: unavailable, never a difference.
        Side::Network | Side::Got(None) | Side::Refused | Side::Reverted => {
            return SpotOutcome::Unverifiable;
        }
    }
    for probe in safes {
        let accounting = match client
            .call(
                None,
                probe.module,
                &IMakinaXModule::accountingCurrencyCall {}.abi_encode(),
                h,
            )
            .await
        {
            Ok(Some(b)) => IMakinaXModule::accountingCurrencyCall::abi_decode_returns(&b)
                .unwrap_or(Address::ZERO),
            // The module's own "this call fails": no accounting currency.
            Ok(None) => Address::ZERO,
            Err(_) => return SpotOutcome::Unverifiable,
        };
        // Every read of this Safe in one Multicall3 batch per side, both sides at once; per-call
        // where Multicall3 isn't there.
        let calls = probe_calls(probe, accounting);
        let pairs: Vec<(Address, Vec<u8>)> = calls
            .iter()
            .map(|(_, to, data)| (*to, data.clone()))
            .collect();
        let (got, want) = tokio::join!(
            configured_side_batch(configured, &pairs, h),
            reference_batch(&client, &pairs, h)
        );
        let Some(got) = got else {
            return SpotOutcome::Unverifiable;
        };
        let Ok(want) = want else {
            return SpotOutcome::Unverifiable;
        };
        for (((what, _, _), got), want) in calls.iter().zip(got).zip(want) {
            match (got, want) {
                // Both sides say this call reverts (a getter an older module lacks): the same answer. Only a
                // revert counts; another error on the connection's side (a pruned block, "header not found")
                // is no answer, so nothing was compared.
                (Side::Reverted, None) => {}
                (Side::Refused, None) => return SpotOutcome::Unverifiable,
                (Side::Network, _) => return SpotOutcome::Unverifiable,
                // Only the configured side has a value: not confirmed, so not an agreement, and not proof
                // (see [`is_revert_error`]); the action path refuses it.
                (Side::Got(_), None) => return SpotOutcome::Unverifiable,
                // An error that is not a revert ("missing trie node" on a node without that state, "header
                // not found" from a lagging backend) is no answer at `h`.
                (Side::Refused, Some(_)) => return SpotOutcome::Unverifiable,
                // The connection says this call reverts where the reference
                // has a value, at the same block: a difference.
                (Side::Reverted, Some(_)) => {
                    return SpotOutcome::Diverged(format!(
                        "{UNCONFIRMED}: it did not give a usable answer for {what}"
                    ));
                }
                (Side::Got(a), Some(b)) if a != b => {
                    return SpotOutcome::Diverged(format!(
                        "{what} differs from Orbit's reference connection at block {h}"
                    ));
                }
                (Side::Got(_), Some(_)) => {}
            }
        }
        let owners = match client
            .call(None, probe.safe, &ISafe::getOwnersCall {}.abi_encode(), h)
            .await
        {
            Ok(Some(b)) => match ISafe::getOwnersCall::abi_decode_returns(&b) {
                Ok(o) => o,
                Err(_) => return SpotOutcome::Unverifiable,
            },
            _ => return SpotOutcome::Unverifiable,
        };
        // Every owner's code, both sides, all at once.
        let client = &client;
        let codes = futures::future::join_all(owners.iter().map(|&o| async move {
            tokio::join!(
                client.code_at(o, h),
                bounded_r(|| configured.get_code_at(o).block_id(h.into()))
            )
        }))
        .await;
        for (want, got) in codes {
            let Ok(want) = want else {
                return SpotOutcome::Unverifiable;
            };
            match side(got) {
                Side::Got(got) if got == want => {}
                Side::Got(_) => {
                    return SpotOutcome::Diverged(format!(
                        "what the wallets that control the Safe are differs from Orbit's \
                         reference connection at block {h}"
                    ));
                }
                // No code answer at `h` is no proof.
                Side::Network | Side::Refused | Side::Reverted => {
                    return SpotOutcome::Unverifiable;
                }
            }
        }
    }
    SpotOutcome::Agreed
}

/// The send-time check at the newest-block pin ([`fresh_pinned_until`]). The block is the
/// first reference's head (number and hash), never the configured connection's; the configured
/// connection must serve that exact block within the existing budget, or it is
/// [`FreshCheck::Behind`]; then the same facts are compared there.
pub enum FreshCheck {
    Outcome(SpotOutcome),
    /// The configured connection had not reached the pinned block.
    Behind,
}

/// The configured side's answers for `calls` at `h`: one
/// Multicall3 read, or each call at once where Multicall3 has no code.
/// `None` when the connection couldn't be asked (a network failure).
async fn configured_side_batch(
    configured: &RootProvider,
    calls: &[(Address, Vec<u8>)],
    h: u64,
) -> Option<Vec<Side<Bytes>>> {
    use super::reference_reads::{MULTICALL3, batch_answers, batch_calldata};
    let tx = TransactionRequest::default()
        .to(MULTICALL3)
        .input(batch_calldata(calls).into());
    match side(bounded_r(|| configured.call(tx.clone()).block(h.into())).await) {
        Side::Network => return None,
        Side::Got(ret) if !ret.is_empty() => {
            if let Some(answers) = batch_answers(&ret, calls.len()) {
                return Some(
                    answers
                        .into_iter()
                        // A failed entry inside the batch is the call's
                        // own revert on chain.
                        .map(|a| a.map(Side::Got).unwrap_or(Side::Reverted))
                        .collect(),
                );
            }
        }
        _ => {}
    }
    let each = futures::future::join_all(calls.iter().map(|(to, data)| {
        let tx = TransactionRequest::default()
            .to(*to)
            .input(data.clone().into());
        async move { side(bounded_r(|| configured.call(tx.clone()).block(h.into())).await) }
    }))
    .await;
    if each.iter().any(|s| matches!(s, Side::Network)) {
        return None;
    }
    Some(each)
}

/// What the configured connection gave for one spot-check read.
enum Side<T> {
    Got(T),
    /// It answered with an error that is not a revert (a pruned block,
    /// "header not found", an unsupported call): a refusal, not a value.
    Refused,
    /// It answered that the call itself reverts (JSON-RPC code 3,
    /// or the node's own "revert" words), as
    /// [`super::reference_reads::is_revert`] reads a reference's answer.
    Reverted,
    /// It could not be asked: a transport failure (HTTP 429 or another HTTP
    /// error, a rate-limit answer the endpoint list treats as one, a
    /// connection error) or no answer within the bound.
    Network,
}

type Bounded<T> = Option<alloy::transports::TransportResult<T>>;

/// Like [`bounded`], keeping the error so [`side`] can classify it. A revert is the call's own
/// answer and is not asked again; any other error is.
async fn bounded_r<T, F>(mut read: impl FnMut() -> F) -> Bounded<T>
where
    F: std::future::IntoFuture<Output = alloy::transports::TransportResult<T>>,
{
    read_twice(
        || read().into_future(),
        |r: &alloy::transports::TransportResult<T>| matches!(r, Err(e) if !is_revert_error(e)),
    )
    .await
}

fn side<T>(r: Bounded<T>) -> Side<T> {
    match r {
        None => Side::Network,
        Some(Ok(v)) => Side::Got(v),
        Some(Err(alloy::transports::RpcError::Transport(_))) => Side::Network,
        Some(Err(e)) if is_revert_error(&e) => Side::Reverted,
        Some(Err(_)) => Side::Refused,
    }
}

#[cfg_attr(not(feature = "write"), allow(unused_imports))]
pub(crate) use super::discover::{is_call_revert, is_revert_error};

/// Whether `to` called with `data` at `block` on `p` answers that
/// it reverts (and only that: a value, an error or no answer is `false`).
/// For confirming sites that read the value with `.ok()`.
// Used by the HyperCore confirming reads (write builds).
#[cfg_attr(not(feature = "write"), allow(dead_code))]
pub(crate) async fn reverts_at(p: &RootProvider, to: Address, data: Vec<u8>, block: u64) -> bool {
    matches!(raw_call(p, to, data, block).await, Ok(None))
}

/// A reference connection for `chain` that answers right now, if any. Asked
/// in the public list's order: its callers read receipts, which the Base
/// primary serves and PublicNode refuses.
pub async fn reference_provider(chain: &str) -> Option<RootProvider> {
    first_head_in(endpoints(chain)).await.map(|(p, _)| p)
}

/// `reference`'s receipt for `hash`, bounded like every reference read: `Some(None)` when it
/// answered that it has none, `None` when the read went unanswered.
pub async fn receipt(
    reference: &RootProvider,
    hash: B256,
) -> Option<Option<alloy::rpc::types::TransactionReceipt>> {
    bounded(|| async { reference.get_transaction_receipt(hash).await.ok() }).await
}

/// How a send stands on Orbit's own connections ([`unsent`]).
#[cfg_attr(not(feature = "write"), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unsent {
    /// No receipt for any of its hashes, and its number unused, both from one connection.
    Yes,
    /// One connection has a receipt for it, or its number is used there.
    No,
    /// No connection gave both answers.
    Unread,
}

/// Whether a send at `nonce` is in no block, asked of Orbit's own connections in their order. The
/// first that looks up every hash and gives the number decides, both from that same connection.
/// One that doesn't answer a lookup says nothing about the hash, so the next is asked, but a used
/// number there still counts. The number is read after the receipts: the send may be mined between.
#[cfg_attr(not(feature = "write"), allow(dead_code))]
pub(crate) async fn unsent(chain: &str, who: Address, nonce: u64, hashes: &[B256]) -> Unsent {
    for url in endpoints(chain) {
        let Some(p) = connect(&url) else { continue };
        let mut answered = true;
        for hash in hashes {
            match receipt(&p, *hash).await {
                Some(None) => {}
                Some(Some(_)) => return Unsent::No,
                None => {
                    answered = false;
                    break;
                }
            }
        }
        match next_nonce(&p, who).await {
            Some(count) if count > nonce => return Unsent::No,
            Some(_) if answered => return Unsent::Yes,
            _ => {}
        }
    }
    Unsent::Unread
}

/// Whether `reference` has a receipt for `hash`, bounded like every reference read. `None`
/// when the read went unanswered: never read as "no receipt".
pub async fn has_receipt(reference: &RootProvider, hash: B256) -> Option<bool> {
    bounded(|| async {
        reference
            .get_transaction_receipt(hash)
            .await
            .ok()
            .map(|receipt| receipt.is_some())
    })
    .await
}

/// The next nonce `reference` reports for `who` at its head, bounded like every reference
/// read. `None` when the read went unanswered.
pub async fn next_nonce(reference: &RootProvider, who: Address) -> Option<u64> {
    bounded(|| async { reference.get_transaction_count(who).await.ok() }).await
}

/// The nonce `reference` reports for `who` counting its pending pool, bounded like every
/// reference read. `None` when the read went unanswered.
pub async fn pending_nonce(reference: &RootProvider, who: Address) -> Option<u64> {
    bounded(|| async { reference.get_transaction_count(who).pending().await.ok() }).await
}

/// Whether `reference` knows the transaction `hash` at all (pending or mined), bounded like
/// every reference read. `None` when the read went unanswered: never read as "unknown to it".
pub async fn knows_transaction(reference: &RootProvider, hash: B256) -> Option<bool> {
    bounded(|| async {
        reference
            .raw_request::<_, Option<serde_json::Value>>("eth_getTransactionByHash".into(), (hash,))
            .await
            .ok()
            .map(|tx| tx.is_some())
    })
    .await
}

/// The sender and nonce of the mined transaction `hash`, bounded like every reference read:
/// `Some(None)` when `reference` answered that it has no such mined transaction, `None` when the
/// read went unanswered.
#[cfg_attr(not(feature = "write"), allow(dead_code))]
pub(crate) async fn mined_slot(
    reference: &RootProvider,
    hash: B256,
) -> Option<Option<(Address, u64)>> {
    let tx = bounded(|| async {
        reference
            .raw_request::<_, Option<serde_json::Value>>("eth_getTransactionByHash".into(), (hash,))
            .await
            .ok()
    })
    .await?;
    Some(tx.filter(|t| t["blockHash"].is_string()).and_then(|t| {
        let nonce = t["nonce"].as_str()?.strip_prefix("0x")?;
        Some((
            t["from"].as_str()?.parse().ok()?,
            u64::from_str_radix(nonce, 16).ok()?,
        ))
    }))
}

/// The connection a live action's in-flight source receipts (`hashes`) and
/// the facts block's time are read on, or the refusal. Unit tests that
/// configure no reference list read their own stub (as `action_check`).
///
/// Every built-in reference is asked (public order, the receipt-serving
/// primary first). They are equally trusted and none is the agent's, so a
/// receipt any one of them returns may be used, but consistently:
/// - a returned receipt's block hash must be that same reference's block
///   hash at the receipt's block number, else refused;
/// - two references returning DIFFERENT receipts for one send (another
///   block, another status) refuse;
/// - a reference that has not seen it (no receipt, lagging, or refusing
///   receipt reads, as Base PublicNode does) is no conflict.
///
/// The reference that returned the most receipts is used; a send whose
/// receipt it lacks is not counted (the value can only shrink).
///
/// `Ok(None)` when no reference could be asked at all: nothing
/// disagreed, so the caller reads the receipts on the configured connection,
/// marked unconfirmed. A reference that cannot say which block a receipt's
/// block is has not confirmed that receipt (it is not counted from it), and
/// is no conflict.
pub async fn receipt_reference(
    configured: &RootProvider,
    chain: &str,
    hashes: &[B256],
    tuning: super::reference_reads::Tuning,
) -> Result<Option<RootProvider>, String> {
    #[cfg(test)]
    if TEST_REFERENCES.with(|r| r.borrow().is_none()) {
        return Ok(Some(configured.clone()));
    }
    let _ = configured;
    let conflict = || {
        format!(
            "{CANNOT_CONFIRM_FACTS}: Orbit's reference connections disagree about a bridge \
             transfer in flight"
        )
    };
    // (block number, block hash, status) per send, as the first reference
    // that returned it said.
    let mut seen: std::collections::BTreeMap<B256, (u64, B256, bool)> = Default::default();
    let mut best: Option<(String, usize)> = None;
    for url in endpoints(chain) {
        let client = super::reference_reads::RefClient::new(&url, tuning);
        if client.head().await.is_err() {
            continue;
        }
        let mut found = 0usize;
        for &hash in hashes {
            let Some((number, block, status)) = client.receipt(hash).await else {
                continue; // not seen here: no conflict
            };
            match client.block_hash(number).await {
                Ok(h) if h == block => {}
                // Another block at that height on the same reference: its
                // own answers contradict each other.
                Ok(_) => return Err(conflict()),
                // No answer is no proof; not confirmed here.
                Err(_) => continue,
            }
            match seen.get(&hash) {
                Some(prior) if *prior != (number, block, status) => return Err(conflict()),
                Some(_) => {}
                None => {
                    seen.insert(hash, (number, block, status));
                }
            }
            found += 1;
        }
        if best.as_ref().is_none_or(|(_, n)| found > *n) {
            best = Some((url, found));
        }
    }
    Ok(best.and_then(|(url, _)| connect(&url)))
}

/// The refusal for a source receipt the reference could not be asked about.
pub fn receipt_unconfirmed() -> String {
    format!(
        "{CANNOT_CONFIRM_FACTS}: Orbit's reference connection could not confirm a bridge transfer in flight"
    )
}

/// The connections a live simulation may fork from and read through, in the order to try
/// them: the owner's own private connection for `chain` first, when one is configured
/// ([`private_endpoints`]), then the built-in references in [`rotation`] order as the
/// fallback. `None` only in unit tests that configure no reference list (they simulate on
/// their own stubs). The caller tries these in turn and refuses when none answers.
///
/// A connection change needs the owner's signature, so the configured private connection is
/// the owner's own; Orbit's free public list is not, and a public profile keeps forking from
/// the built-in list.
pub fn live_simulation_sources(chain: &str, configured: &[String]) -> Option<Vec<String>> {
    #[cfg(test)]
    if TEST_REFERENCES.with(|r| r.borrow().is_none()) {
        return None;
    }
    let mut out = private_endpoints(chain, configured);
    for url in rotation(chain) {
        if !out.contains(&url) {
            out.push(url);
        }
    }
    Some(out)
}

/// The configured endpoints for `chain` that are the owner's own
/// private connection: neither one of Orbit's built-in public endpoints for
/// that network (compared without case or a trailing slash), nor one Orbit
/// listed before and retired ([`crate::kit_chain::is_public_default`]), nor a
/// connection on this computer (a local node or practice copy keeps the
/// built-in list as the fork source). In the configured order.
pub fn private_endpoints(chain: &str, configured: &[String]) -> Vec<String> {
    let norm = |u: &str| u.trim().trim_end_matches('/').to_ascii_lowercase();
    let public: Vec<String> = crate::kit_chain::public_rpcs_for(chain)
        .iter()
        .map(|u| norm(u))
        .collect();
    let mut out: Vec<String> = Vec::new();
    for url in configured {
        let url = url.trim();
        // A retired free endpoint of Orbit's list (keyless base.drpc.org) is still Orbit's, not the
        // owner's, and must not lead the sources.
        if url.is_empty()
            || public.contains(&norm(url))
            || crate::kit_chain::is_public_default(url)
            || crate::onboard::rpc_choice::is_loopback_rpc(url)
            || out.iter().any(|u| norm(u) == norm(url))
        {
            continue;
        }
        out.push(url.to_string());
    }
    out
}

/// Whether the reference at `url` answers right now, waiting when it says it
/// is busy (within its budget and the `[fork]` retries).
pub async fn answers_now(url: &str, tuning: super::reference_reads::Tuning) -> bool {
    super::reference_reads::RefClient::new(url, tuning)
        .head()
        .await
        .is_ok()
}

/// The refusal when no built-in reference answered for a live simulation.
pub fn no_live_source() -> String {
    format!("{CANNOT_CONFIRM_FACTS}: none of Orbit's own reference connections could be reached")
}

/// Wait (bounded by the reference read bound) for `configured` to reach `h`.
/// Whether it did.
async fn configured_reaches(configured: &RootProvider, h: u64) -> bool {
    let deadline =
        std::time::Instant::now() + std::time::Duration::from_secs(REFERENCE_READ_TIMEOUT_S);
    loop {
        if head(configured).await.is_some_and(|got| got >= h) {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
}

/// The facts block is always a reference's head, never the configured connection's own. A
/// configured connection that has not reached it within its budget (it lags, or says it does)
/// is refused in these words, and the facts are never taken from an older block.
pub const CONNECTION_BEHIND: &str = "Nothing was sent: your network connection is behind the \
     network; try again, or use another connection";

/// The refusal rule for a facts refusal `why`: [`CONNECTION_BEHIND_RULE`]
/// for a configured connection that is behind, [`BLOCK_ALREADY_OLD_RULE`]
/// for a block that was already old, else `facts.reference`.
pub fn facts_rule_for(why: &str) -> &'static str {
    if why == CONNECTION_BEHIND {
        CONNECTION_BEHIND_RULE
    } else if why == BLOCK_ALREADY_OLD {
        BLOCK_ALREADY_OLD_RULE
    } else {
        "facts.reference"
    }
}

/// The rule (and, in error data, `code: "connection_behind"`) of
/// [`CONNECTION_BEHIND`].
pub const CONNECTION_BEHIND_RULE: &str = "facts.connection_behind";

/// A reference that answered with its head, in [`rotation`] order.
async fn first_reference_head(chain: &str) -> Option<(RootProvider, u64)> {
    first_head_in(rotation(chain)).await
}

/// [`first_reference_head`], with the reference's URL (for its error-typed
/// client).
async fn first_reference_url_head(chain: &str) -> Option<(String, RootProvider, u64)> {
    for url in rotation(chain) {
        let Some(p) = connect(&url) else { continue };
        if let Some(h) = head(&p).await {
            return Some((url, p, h));
        }
    }
    None
}

async fn first_head_in(urls: Vec<String>) -> Option<(RootProvider, u64)> {
    for url in urls {
        let Some(p) = connect(&url) else { continue };
        if let Some(h) = head(&p).await {
            return Some((p, h));
        }
    }
    None
}

// ── Action-time facts check ─────────────────────────────────────────────

/// The list of chain reads policy makes for one action at the facts block,
/// as (what, to, calldata). The check confirms exactly these and the policy
/// decodes exactly these from [`VerifiedFacts`]: one list, so the two cannot
/// drift apart.
pub fn policy_reads(p: &SafeProbe, accounting: Address) -> Vec<(String, Address, Vec<u8>)> {
    use crate::chain::module::{IERC20, IMakinaXModule, IOracleRegistry};
    let mut calls = vec![
        (
            "the module's operating mode".to_string(),
            p.module,
            IMakinaXModule::operatingModeCall {}.abi_encode(),
        ),
        (
            "the module's lockdown mode".to_string(),
            p.module,
            IMakinaXModule::lockdownModeCall {}.abi_encode(),
        ),
        (
            "the module's permissions root".to_string(),
            p.module,
            IMakinaXModule::allowedInstrRootCall {}.abi_encode(),
        ),
        (
            "the Safe's accounting currency".to_string(),
            p.module,
            IMakinaXModule::accountingCurrencyCall {}.abi_encode(),
        ),
        (
            "the module's position-increase loss bound".to_string(),
            p.module,
            IMakinaXModule::maxPositionIncreaseLossBpsCall {}.abi_encode(),
        ),
        (
            "the module's position-decrease loss bound".to_string(),
            p.module,
            IMakinaXModule::maxPositionDecreaseLossBpsCall {}.abi_encode(),
        ),
        // The breaker's loss window is a multiple of this wait.
        (
            "the module's wait between actions".to_string(),
            p.module,
            IMakinaXModule::instrCooldownDurationCall {}.abi_encode(),
        ),
    ];
    if !accounting.is_zero() {
        calls.push((
            "the accounting currency's decimals".to_string(),
            accounting,
            IERC20::decimalsCall {}.abi_encode(),
        ));
    }
    for &token in &p.tokens {
        calls.push((
            format!("the Safe's balance of {token}"),
            token,
            IERC20::balanceOfCall { account: p.safe }.abi_encode(),
        ));
        calls.push((
            format!("the decimals of {token}"),
            token,
            IERC20::decimalsCall {}.abi_encode(),
        ));
        if token != accounting {
            let data = if accounting.is_zero() {
                IOracleRegistry::getReferencePriceCall { token }.abi_encode()
            } else {
                IOracleRegistry::getPriceCall {
                    baseToken: token,
                    quoteToken: accounting,
                }
                .abi_encode()
            };
            calls.push((format!("the price of {token}"), p.module, data));
        }
    }
    if let Some(read) = &p.position_values {
        calls.push((
            "the value of the Safe's positions".to_string(),
            p.module,
            read.data.clone(),
        ));
    }
    calls
}

/// The answers to [`policy_reads`] at `block`, confirmed against a reference.
/// `None` for a read both sides refused (an unpriced token, an older module).
/// Policy decodes facts ONLY from here; a read that is not in the set is
/// unknown, never fetched again from the configured connection.
#[derive(Debug, Clone, Default)]
pub struct VerifiedFacts {
    pub block: u64,
    answers: std::collections::BTreeMap<(Address, Vec<u8>), Option<Bytes>>,
    /// The facts ([`evm_fact`] keys) a reference re-read
    /// at this block and agreed with; empty when nothing was confirmed.
    pub agreed_facts: Vec<String>,
}

/// The key of one EVM read (a call `data` to `to`), as a
/// pause records the fact that diverged.
pub fn evm_fact(to: Address, data: &[u8]) -> String {
    format!("evm:{to:#x}:0x{}", alloy::hex::encode(data))
}

/// The key of an owner's code.
fn evm_code_fact(owner: Address) -> String {
    format!("evm:code:{owner:#x}")
}

/// The key of the facts block itself (its hash).
const EVM_BLOCK_FACT: &str = "evm:block";

impl VerifiedFacts {
    /// The confirmed answer to `(to, data)`, if it is in the set and the
    /// call answered.
    pub fn answer(&self, to: Address, data: &[u8]) -> Option<&Bytes> {
        self.answers.get(&(to, data.to_vec()))?.as_ref()
    }

    fn decode<C: alloy::sol_types::SolCall>(&self, to: Address, call: C) -> Option<C::Return> {
        let bytes = self.answer(to, &call.abi_encode())?;
        C::abi_decode_returns(bytes).ok()
    }

    /// The module's accounting currency.
    pub fn accounting(&self, module: Address) -> Option<Address> {
        self.decode(
            module,
            crate::chain::module::IMakinaXModule::accountingCurrencyCall {},
        )
    }

    /// A token's decimals.
    pub fn decimals(&self, token: Address) -> Option<u8> {
        self.decode(token, crate::chain::module::IERC20::decimalsCall {})
    }

    /// The oracle price of `token` in `accounting` (reference price when
    /// `accounting` is zero).
    pub fn price(
        &self,
        module: Address,
        accounting: Address,
        token: Address,
    ) -> Option<alloy::primitives::U256> {
        use crate::chain::module::IOracleRegistry;
        if accounting.is_zero() {
            self.decode(module, IOracleRegistry::getReferencePriceCall { token })
        } else {
            self.decode(
                module,
                IOracleRegistry::getPriceCall {
                    baseToken: token,
                    quoteToken: accounting,
                },
            )
        }
    }

    /// The Safe's balance of `token`.
    pub fn balance(&self, token: Address, safe: Address) -> Option<alloy::primitives::U256> {
        self.decode(
            token,
            crate::chain::module::IERC20::balanceOfCall { account: safe },
        )
    }

    /// The position values the accounting batch `data` returned, one per
    /// instruction in the batch.
    pub fn position_values(
        &self,
        module: Address,
        data: &[u8],
    ) -> Option<Vec<alloy::primitives::U256>> {
        use crate::chain::module::IMakinaXModule;
        let bytes = self.answer(module, data)?;
        IMakinaXModule::accountForPositionBatchCall::abi_decode_returns(bytes).ok()
    }

    /// The module's operating mode as confirmed at the facts block, labelled
    /// exactly as the simulation labels it (`operatingMode()`, else the
    /// `lockdownMode()` fallback). `None` when neither was confirmed.
    pub fn operating_mode(&self, module: Address) -> Option<String> {
        use crate::chain::module::IMakinaXModule;
        if let Some(m) = self.decode(module, IMakinaXModule::operatingModeCall {}) {
            return Some(makinax::ext::mode_label(m));
        }
        self.decode(module, IMakinaXModule::lockdownModeCall {})
            .map(|walled| if walled { "WALLED" } else { "OPEN" }.to_string())
    }

    /// The module's wait between actions, in seconds (the breaker's loss
    /// window is a multiple of it). `None` when both sides refused the read
    /// (a module that predates it).
    pub fn cooldown_s(&self, module: Address) -> Option<u64> {
        self.decode(
            module,
            crate::chain::module::IMakinaXModule::instrCooldownDurationCall {},
        )
        .map(|v| u64::try_from(v).unwrap_or(u64::MAX))
    }

    /// The module's loss bound for increases (`true`) or decreases.
    pub fn loss_bound_bps(
        &self,
        module: Address,
        increase: bool,
    ) -> Option<alloy::primitives::U256> {
        use crate::chain::module::IMakinaXModule;
        if increase {
            self.decode(module, IMakinaXModule::maxPositionIncreaseLossBpsCall {})
        } else {
            self.decode(module, IMakinaXModule::maxPositionDecreaseLossBpsCall {})
        }
    }
}

/// A reference connection and its head, waiting (bounded) for one that has
/// reached block `h`.
async fn reference_at(chain: &str, h: u64) -> Option<(RootProvider, u64)> {
    let deadline =
        std::time::Instant::now() + std::time::Duration::from_secs(REFERENCE_READ_TIMEOUT_S);
    loop {
        for url in rotation(chain) {
            let Some(p) = connect(&url) else { continue };
            if let Some(got) = head(&p).await
                && got >= h
            {
                return Some((p, got));
            }
        }
        if std::time::Instant::now() >= deadline {
            return None;
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
}

/// The answers to [`policy_reads`] from ONE connection, unconfirmed. Only for
/// a practice fork whose state practice runs changed (it is not the chain,
/// and no money moves on it), and, in unit tests that are about something
/// else, when no reference list is configured on the test thread.
pub async fn practice_facts(configured: &RootProvider, h: u64, probe: &SafeProbe) -> VerifiedFacts {
    let accounting = raw_call(
        configured,
        probe.module,
        crate::chain::module::IMakinaXModule::accountingCurrencyCall {}.abi_encode(),
        h,
    )
    .await
    .ok()
    .flatten()
    .and_then(|b| {
        crate::chain::module::IMakinaXModule::accountingCurrencyCall::abi_decode_returns(&b).ok()
    })
    .unwrap_or(Address::ZERO);
    let mut answers = std::collections::BTreeMap::new();
    for (_, to, data) in policy_reads(probe, accounting) {
        let from = caller_for(probe, to, &data);
        // A practice fork: no answer reads as "this call fails".
        let got = raw_call_from(configured, from, to, data.clone(), h)
            .await
            .ok()
            .flatten();
        answers.insert((to, data), got);
    }
    VerifiedFacts {
        block: h,
        answers,
        agreed_facts: Vec::new(),
    }
}

/// Block `h` checked on both sides. The configured
/// connection must serve it (waited for within its budget, else
/// [`CONNECTION_BEHIND`]) and return its hash. A reference that has reached
/// `h` (waited for, bounded) must show the same hash there, else the block
/// is refused as different. When no reference has `h` or answers for it,
/// nothing disagreed: `(None, hash)`, unconfirmed.
///
/// For reads confirmed one by one (the HyperCore precompiles): market values
/// are compared at `h` itself, and the settings the caller read there are
/// checked at the configured connection's head with
/// [`settings_unchanged_at_head`]. How far behind the head `h`
/// is has no bound of its own.
async fn confirm_block_hash(
    configured: &RootProvider,
    chain: &str,
    h: u64,
) -> Result<(Option<RootProvider>, B256), String> {
    let reference = reference_at(chain, h).await.map(|(r, _)| r);
    if !configured_reaches(configured, h).await {
        return Err(CONNECTION_BEHIND.into());
    }
    let theirs = async {
        match &reference {
            Some(r) => block_hash(r, h).await,
            None => None,
        }
    };
    match tokio::join!(block_hash(configured, h), theirs) {
        (None, _) => Err(format!(
            "{CANNOT_CONFIRM_FACTS}: the connection Orbit uses for this network did not return the block; try again shortly, and if it keeps happening, check that network's connection"
        )),
        (Some(a), Some(b)) if a == b => Ok((reference, b)),
        (Some(_), Some(_)) => Err(different_block()),
        (Some(a), None) => {
            tracing::info!(
                chain,
                block = h,
                "no reference confirmed the pinned block; its reads are unconfirmed"
            );
            Ok((None, a))
        }
    }
}

/// The block a HyperCore read set is
/// pinned to and, when one confirmed it, the reference its reads are
/// confirmed on ([`confirm_block_hash`]): the configured connection must
/// serve the same block there, or it is refused as behind. The block is a
/// reference's head; when no reference answers at all, it is the configured
/// connection's own newest block, unconfirmed (nothing disagreed).
pub async fn pin_to_reference(
    configured: &RootProvider,
    chain: &str,
    seen: Option<Seen>,
) -> Result<Pin, String> {
    // `seen` is the highest head this order's own simulation saw. The pin is that head, or the
    // first reference's if higher, but only once a reference confirms it (it has that block, with
    // that hash). A lagging first reference is then not used below it; an unconfirmed head is
    // dropped and never refuses.
    let Some((_, head)) = first_reference_head(chain).await else {
        // No reference answered: pinned at the configured connection's own newest block (number and
        // hash), unconfirmed.
        let mine = || {
            format!(
                "{CANNOT_CONFIRM_FACTS}: the connection Orbit uses for this network did not return the block; try again shortly, and if it keeps happening, check that network's connection"
            )
        };
        let block = bounded(|| async {
            configured
                .get_block_by_number(alloy::eips::BlockNumberOrTag::Latest)
                .await
                .ok()
                .flatten()
        })
        .await
        .ok_or_else(mine)?;
        tracing::info!(
            chain,
            block = block.header.number,
            "no reference answered; the HyperCore reads are unconfirmed"
        );
        return Ok(Pin {
            reference: None,
            block: block.header.number,
            hash: block.header.hash,
        });
    };
    let h = match seen {
        Some(s) if s.block > head => match reference_at(chain, s.block).await {
            Some((r, _)) if block_hash(&r, s.block).await == Some(s.hash) => s.block,
            _ => {
                tracing::info!(
                    chain,
                    recorded = s.block,
                    "a higher head one reference reported was not confirmed; ignored"
                );
                head
            }
        },
        _ => head,
    };
    let (reference, hash) = confirm_block_hash(configured, chain, h).await?;
    Ok(Pin {
        reference,
        block: h,
        hash,
    })
}

/// A HyperCore read set's block, the reference it was confirmed on (`None`: no reference
/// could confirm it, so its reads are unconfirmed), and the hash the configured connection
/// (and that reference) showed for it.
/// Only [`pin_to_reference`] makes one.
#[derive(Clone, Debug)]
pub struct Pin {
    pub reference: Option<RootProvider>,
    pub block: u64,
    pub hash: B256,
}

impl Pin {
    /// The header the configured connection
    /// returned for the pinned block must be that block: the same number
    /// (else it is behind, or not serving it) and the same hash (else it
    /// shows a different block). Equality only.
    pub fn check_header(&self, number: u64, hash: B256) -> Result<(), String> {
        if number != self.block {
            return Err(CONNECTION_BEHIND.into());
        }
        if hash != self.hash {
            return Err(different_block());
        }
        Ok(())
    }
}

/// A later read set at an already pinned block (another governed Safe's
/// Core account, read at this order's block): the block is checked again,
/// and both sides must still show the pinned hash. A caller cannot confirm
/// at a block it chose itself. `Ok(None)`: no reference could
/// confirm it; the reads go ahead unconfirmed.
pub async fn confirm_pinned(
    configured: &RootProvider,
    chain: &str,
    block: u64,
    hash: B256,
) -> Result<Option<RootProvider>, String> {
    let (reference, seen) = confirm_block_hash(configured, chain, block).await?;
    if seen != hash {
        return Err(different_block());
    }
    Ok(reference)
}

/// The refusal for a read set at a block no [`Pin`] confirmed.
pub fn unpinned_block() -> String {
    format!("{CANNOT_CONFIRM_FACTS}: the block it was read at was not confirmed")
}

fn different_block() -> String {
    format!("{CANNOT_CONFIRM_FACTS}: your network connection shows a different block")
}

/// Why a setting could not be shown to still stand at the reference head.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingCheck {
    /// The reference answered at its head with a different value: the
    /// setting really changed on chain.
    Changed(String),
    /// No answer at the head (a failed request, a rate limit, a timeout, a
    /// revert): nothing is known, so nothing is claimed to have changed.
    /// Retryable.
    Unconfirmed(String),
}

impl SettingCheck {
    pub fn why(&self) -> &str {
        match self {
            SettingCheck::Changed(w) | SettingCheck::Unconfirmed(w) => w,
        }
    }

    pub fn into_why(self) -> String {
        match self {
            SettingCheck::Changed(w) | SettingCheck::Unconfirmed(w) => w,
        }
    }
}

/// For a HyperCore read set pinned at block `h`, the
/// settings it read there, as `(what, to, calldata, the answer at h)`, read
/// on `connection` at its head now. An equal answer passes; a different
/// answer is [`SettingCheck::Changed`]; no answer at all (a failure is never "unchanged"
/// and never "changed") is
/// [`SettingCheck::Unconfirmed`]. Nothing to do when the head is still `h`.
/// Balances, prices and positions are never passed here: they move every
/// block and are compared at `h` only.
///
/// Callers pass the configured connection. This is a staleness check
/// of the facts, not a comparison of two connections, so a reference that
/// cannot answer at its head does not hold an order back.
pub async fn settings_unchanged_at_head(
    connection: &RootProvider,
    h: u64,
    settings: &[(&str, Address, Vec<u8>, Bytes)],
) -> Result<(), SettingCheck> {
    let Some(latest) = head(connection).await else {
        return Err(SettingCheck::Unconfirmed(format!(
            "{CANNOT_CONFIRM_FACTS}: the connection Orbit uses for this network did not answer for the newest block; try again shortly, and if it keeps happening, check that network's connection"
        )));
    };
    if latest <= h {
        return Ok(());
    }
    for (what, to, data, at_h) in settings {
        match raw_call(connection, *to, data.clone(), latest).await {
            Ok(Some(now)) if &now == at_h => {}
            Ok(Some(_)) => {
                return Err(SettingCheck::Changed(format!(
                    "{CANNOT_CONFIRM_FACTS}: {what} changed while Orbit was checking this action"
                )));
            }
            Ok(None) | Err(NoAnswer) => {
                return Err(SettingCheck::Unconfirmed(format!(
                    "{CANNOT_CONFIRM_FACTS}: the connection Orbit uses for this network did not give a usable answer for {what}; try again shortly, and if it keeps happening, check that network's connection"
                )));
            }
        }
    }
    Ok(())
}

/// [`settings_unchanged_at_head`] for HyperCore settings, read over every configured endpoint
/// (issue 264). The head is the configured connection's, as there; each setting is read at that
/// block on the primary and then on each configured endpoint until one answers, so an endpoint
/// that can't run a HyperCore read at an explicit block is passed over. An answer that differs is
/// still [`SettingCheck::Changed`], and no answer anywhere is still
/// [`SettingCheck::Unconfirmed`]: nothing is relaxed.
pub async fn settings_unchanged_at_head_on(
    ep: &crate::reads::pinned_call::PinnedEndpoints<'_>,
    h: u64,
    settings: &[(&str, Address, Vec<u8>, Bytes)],
) -> Result<(), SettingCheck> {
    let Some(latest) = head(ep.primary).await else {
        return Err(SettingCheck::Unconfirmed(format!(
            "{CANNOT_CONFIRM_FACTS}: the connection Orbit uses for this network did not answer for the newest block; try again shortly, and if it keeps happening, check that network's connection"
        )));
    };
    if latest <= h {
        return Ok(());
    }
    for (what, to, data, at_h) in settings {
        match crate::reads::pinned_call::call_at_any_endpoint(
            ep,
            *to,
            Bytes::from(data.clone()),
            latest,
        )
        .await
        {
            Ok(now) if &now == at_h => {}
            Ok(_) => {
                return Err(SettingCheck::Changed(format!(
                    "{CANNOT_CONFIRM_FACTS}: {what} changed while Orbit was checking this action"
                )));
            }
            Err(_) => {
                return Err(SettingCheck::Unconfirmed(format!(
                    "{CANNOT_CONFIRM_FACTS}: the connection Orbit uses for this network did not give a usable answer for {what}; try again shortly, and if it keeps happening, check that network's connection"
                )));
            }
        }
    }
    Ok(())
}

// ── A fork source already behind when the simulation started ────────────
//
// Nothing here is process-wide or grows. Each
// simulation keeps its own record ([`HeadsAttempt`]) of the heads its source
// rotation saw, kept only until that simulation's own facts check is done
// ([`kept_guard`]). A recorded head refuses only once a reference confirms it
// (the same hash at that number); an unconfirmed one is dropped.

/// A head a reference reported: its number and hash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Seen {
    pub block: u64,
    pub hash: B256,
}

/// One simulation attempt's record: the highest head its source rotation
/// saw, from every source it asked (a source whose fork then failed
/// included). Created when the attempt starts; gone when it ends.
#[derive(Debug, Clone, Default)]
pub struct HeadsAttempt(std::sync::Arc<std::sync::Mutex<Option<Seen>>>);

impl HeadsAttempt {
    pub fn new() -> Self {
        Self::default()
    }

    fn note(&self, seen: Seen) {
        let mut best = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if best.is_none_or(|b| seen.block > b.block) {
            *best = Some(seen);
        }
    }

    /// The highest head seen so far in this attempt.
    pub fn highest(&self) -> Option<Seen> {
        *self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Whether the reference at `url` may be this
/// simulation's fork source. It must answer, and its newest block joins the
/// attempt's record. When a source asked earlier in this attempt reported a
/// higher head, this one is waited for, within its own budget, until it
/// reaches it, so the fork is anchored there or later. A source still behind
/// when its budget is spent is used as it is; its block is then refused only
/// if a reference confirms the higher head ([`already_old_for`]).
pub async fn source_ready(
    url: &str,
    heads: &HeadsAttempt,
    tuning: super::reference_reads::Tuning,
) -> bool {
    // The heads of the sources asked before this one, in this attempt.
    let target = heads.highest();
    let client = super::reference_reads::RefClient::new(url, tuning);
    loop {
        let Ok((block, hash)) = client.latest().await else {
            return false;
        };
        heads.note(Seen { block, hash });
        if target.is_none_or(|t| block >= t.block)
            || client.time_left() <= std::time::Duration::from_secs(1)
        {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
}

/// Before a live simulation picks its fork source, every one of
/// Orbit's built-in references is asked once, all at the same time, for its
/// newest block (number and hash), and each answer joins the attempt's
/// record. So a fork source that is stuck (the only one asked before, or the
/// owner's own connection) is measured against the newest head any
/// reference reports: [`source_ready`] waits for it to reach that head
/// within its budget, and a block still below a head a reference confirms is
/// refused as already old ([`already_old_for`]). One plain ask each: a busy
/// reference is not asked again and is simply left out, and no reference
/// waits for another. No number of Orbit's own.
pub async fn note_reference_heads(
    chain: &str,
    heads: &HeadsAttempt,
    tuning: super::reference_reads::Tuning,
) {
    let once = super::reference_reads::Tuning {
        retries: 0,
        ..tuning
    };
    futures::future::join_all(rotation(chain).into_iter().map(|url| async move {
        if let Ok((block, hash)) = super::reference_reads::RefClient::new(&url, once)
            .latest()
            .await
        {
            heads.note(Seen { block, hash });
        }
    }))
    .await;
}

/// Each live simulation's record, by receipt id, from the end of the
/// simulation until its own facts check is done.
static KEPT: std::sync::Mutex<Option<std::collections::HashMap<String, Seen>>> =
    std::sync::Mutex::new(None);

/// Keep the attempt's highest head for the simulation receipt `id`.
pub fn keep_attempt(id: &str, heads: &HeadsAttempt) {
    if let Some(seen) = heads.highest() {
        KEPT.lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_with(Default::default)
            .insert(id.to_string(), seen);
    }
}

/// The record kept for the simulation receipt `id`, if any.
pub fn kept(id: &str) -> Option<Seen> {
    KEPT.lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|m| m.get(id).copied())
}

/// Drops the record of a simulation when the step that checks it ends.
pub struct KeptGuard(String);

impl Drop for KeptGuard {
    fn drop(&mut self) {
        if let Some(m) = KEPT.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            m.remove(&self.0);
        }
    }
}

/// The guard for the simulation receipt `id`'s record.
pub fn kept_guard(id: &str) -> KeptGuard {
    KeptGuard(id.to_string())
}

/// Whether a reference confirms the recorded head: one of
/// Orbit's references returns the same hash at that number. A head nobody
/// confirms (no such block, another hash, no answer) is never used to refuse.
pub async fn head_confirmed(chain: &str, seen: Seen) -> bool {
    for url in rotation(chain) {
        let Some(p) = connect(&url) else { continue };
        if block_hash(&p, seen.block).await == Some(seen.hash) {
            return true;
        }
    }
    false
}

/// A facts block `h` below a head a reference reported in
/// this simulation's own source rotation (before its fork was anchored) was
/// already old when the simulation started, if a reference confirms that
/// head. Unconfirmed, the record is dropped and nothing is refused.
pub async fn already_old_for(chain: &str, id: &str, h: u64) -> Result<(), String> {
    let Some(seen) = kept(id) else {
        return Ok(());
    };
    if h >= seen.block {
        return Ok(());
    }
    if head_confirmed(chain, seen).await {
        return Err(BLOCK_ALREADY_OLD.into());
    }
    tracing::info!(
        chain,
        recorded = seen.block,
        "a higher head one reference reported was not confirmed; ignored"
    );
    Ok(())
}

/// The plain refusal for [`already_old_for`].
pub const BLOCK_ALREADY_OLD: &str =
    "Nothing was sent: the block was already old when the simulation started; try again";

/// The rule (and, in error data, `code: "block_already_old"`) of
/// [`BLOCK_ALREADY_OLD`].
pub const BLOCK_ALREADY_OLD_RULE: &str = "facts.block_already_old";

/// Why the action-time facts were not confirmed.
#[derive(Debug, Clone)]
pub enum FactsRefusal {
    /// No reference confirmed the facts (none could be asked, they were
    /// busy, answered unusably, had not reached the block, or their one
    /// shared budget ran out), and none contradicted them.
    /// Carries the configured connection's own answers at the facts block,
    /// unconfirmed: any action may act on them, marked unconfirmed.
    Unavailable {
        why: String,
        configured: Box<VerifiedFacts>,
    },
    /// A reference contradicted the configured connection at the same block
    /// (another hash or another value), the configured connection did not
    /// answer or is behind, or a setting changed since the facts block.
    /// Refuses every action.
    Refused(String),
    /// A reference contradicted the configured connection
    /// at the same block. Refused, and the caller records `what` as a
    /// network pause ([`record_contradiction`]), as the background check
    /// would.
    Contradicted {
        why: String,
        what: String,
        /// The read that diverged ([`evm_fact`] or a HyperCore key): only an
        /// action-time check that re-reads it and agrees lifts the pause.
        fact: String,
    },
}

impl FactsRefusal {
    pub fn why(&self) -> &str {
        match self {
            FactsRefusal::Unavailable { why, .. }
            | FactsRefusal::Refused(why)
            | FactsRefusal::Contradicted { why, .. } => why,
        }
    }

    pub fn is_unavailable(&self) -> bool {
        matches!(self, FactsRefusal::Unavailable { .. })
    }
}

impl std::fmt::Display for FactsRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.why())
    }
}

/// The reads sent in the first batch: what the rest depends on (the
/// accounting currency names the price reads) and the Safe's control.
fn head_reads(probe: &SafeProbe) -> Vec<(String, Address, Vec<u8>)> {
    use crate::chain::module::{IMakinaXModule, ISafe};
    let (to, data) = super::reference_reads::eth_balance_read(probe.safe);
    vec![
        (
            "the Safe's accounting currency".to_string(),
            probe.module,
            IMakinaXModule::accountingCurrencyCall {}.abi_encode(),
        ),
        (
            "the wallets that control the Safe".to_string(),
            probe.safe,
            ISafe::getOwnersCall {}.abi_encode(),
        ),
        (
            "the approvals the Safe needs".to_string(),
            probe.safe,
            ISafe::getThresholdCall {}.abi_encode(),
        ),
        ("the Safe's balance".to_string(), to, data),
    ]
}

/// The accounting batch read (operator-gated, so never batched).
fn position_read(probe: &SafeProbe) -> Option<(Address, Vec<u8>)> {
    probe
        .position_values
        .as_ref()
        .map(|read| (probe.module, read.data.clone()))
}

/// Everything the configured connection answered at the facts block, read
/// ONCE per action and compared with each reference in turn.
struct ConfiguredSide {
    hash: B256,
    head: Vec<Option<Bytes>>,
    reads: Vec<(String, Address, Vec<u8>)>,
    answers: Vec<Option<Bytes>>,
    position: Option<Option<Bytes>>,
    owners: Vec<Address>,
    codes: Vec<Bytes>,
}

impl ConfiguredSide {
    /// The configured connection's own answers as a fact set (unconfirmed).
    fn facts(&self, probe: &SafeProbe, h: u64) -> VerifiedFacts {
        let mut answers = std::collections::BTreeMap::new();
        for ((_, to, data), got) in self.reads.iter().zip(&self.answers) {
            answers.insert((*to, data.clone()), got.clone());
        }
        if let (Some((to, data)), Some(got)) = (position_read(probe), &self.position) {
            answers.insert((to, data), got.clone());
        }
        VerifiedFacts {
            block: h,
            answers,
            agreed_facts: Vec::new(),
        }
    }
}

/// Several plain reads at `h` on the configured connection: one Multicall3
/// request, or one by one where Multicall3 has no code. `None`: it did not
/// answer.
async fn configured_batch(
    configured: &RootProvider,
    calls: &[(Address, Vec<u8>)],
    h: u64,
) -> Option<Vec<Option<Bytes>>> {
    use super::reference_reads::{MULTICALL3, batch_answers, batch_calldata};
    let ret = raw_call(configured, MULTICALL3, batch_calldata(calls), h)
        .await
        .ok()
        .flatten()?;
    if !ret.is_empty() {
        return batch_answers(&ret, calls.len());
    }
    // One by one, a call with no answer (not a revert) leaves the
    // whole set unanswered.
    let mut out = Vec::with_capacity(calls.len());
    for (to, data) in calls {
        out.push(raw_call(configured, *to, data.clone(), h).await.ok()?);
    }
    Some(out)
}

async fn read_configured(
    configured: &RootProvider,
    h: u64,
    probe: &SafeProbe,
) -> Result<ConfiguredSide, String> {
    use crate::chain::module::{IMakinaXModule, ISafe};
    let Some(hash) = block_hash(configured, h).await else {
        return Err(format!(
            "{CANNOT_CONFIRM_FACTS}: the connection Orbit uses for this network did not return the block; try again shortly, and if it keeps happening, check that network's connection"
        ));
    };
    let unanswered = |what: &str| {
        format!(
            "{CANNOT_CONFIRM_FACTS}: the connection Orbit uses for this network did not give a usable answer for {what}; try again shortly, and if it keeps happening, check that network's connection"
        )
    };
    let first = head_reads(probe);
    let pairs: Vec<(Address, Vec<u8>)> = first.iter().map(|(_, t, d)| (*t, d.clone())).collect();
    let head = configured_batch(configured, &pairs, h)
        .await
        .ok_or_else(|| unanswered("the Safe's facts"))?;
    let accounting = head[0]
        .as_ref()
        .and_then(|b| IMakinaXModule::accountingCurrencyCall::abi_decode_returns(b).ok())
        .unwrap_or(Address::ZERO);
    let position = position_read(probe);
    let reads: Vec<(String, Address, Vec<u8>)> = policy_reads(probe, accounting)
        .into_iter()
        .filter(|(_, to, data)| position.as_ref() != Some(&(*to, data.clone())))
        .collect();
    let pairs: Vec<(Address, Vec<u8>)> = reads.iter().map(|(_, t, d)| (*t, d.clone())).collect();
    let answers = configured_batch(configured, &pairs, h)
        .await
        .ok_or_else(|| unanswered("the Safe's facts"))?;
    let position = match position {
        Some((to, data)) => {
            let from = caller_for(probe, to, &data);
            // An error that is not a revert is no answer.
            Some(
                raw_call_from(configured, from, to, data, h)
                    .await
                    .map_err(|NoAnswer| unanswered("the value of the Safe's positions"))?,
            )
        }
        None => None,
    };
    let owners = head[1]
        .as_ref()
        .and_then(|b| ISafe::getOwnersCall::abi_decode_returns(b).ok())
        .unwrap_or_default();
    let mut codes = Vec::with_capacity(owners.len());
    for &o in &owners {
        codes.push(
            code_at(configured, o, h)
                .await
                .ok_or_else(|| unanswered("the wallets that control the Safe"))?,
        );
    }
    Ok(ConfiguredSide {
        hash,
        head,
        reads,
        answers,
        position,
        owners,
        codes,
    })
}

/// What one reference made of the configured side's answers.
enum Check {
    Agreed(VerifiedFacts),
    /// This reference could not be ASKED (busy past its budget, timed out,
    /// unreachable): ask the next one. Never anything it answered.
    Network(String),
    /// It answered, but not usably (an HTTP error, TLS, a malformed answer,
    /// an error instead of a value, not at the facts block yet): ask the next
    /// one, and if none confirms, refuse. Never an outage.
    Faulty(String),
    /// A one-sided or unreadable answer: refuse at once (this action only).
    Refused(String),
    /// A proven difference at the same block (another
    /// hash, two different values, different owner code): refuse at once,
    /// and record it as a network pause. `what` is the plain fact.
    Contradicted {
        why: String,
        what: String,
        fact: String,
    },
}

/// A contradiction about `what` ("the price of x differs
/// from Orbit's reference connection"), the read keyed `fact`.
fn contradiction(what: String, fact: String) -> Check {
    Check::Contradicted {
        why: format!("{CANNOT_CONFIRM_FACTS}: {what}"),
        what,
        fact,
    }
}

/// One read compared. A reference's own "this call fails" is an answer: a
/// value only the configured side has is a difference.
fn compare(
    what: &str,
    fact: String,
    got: &Option<Bytes>,
    want: &Option<Bytes>,
) -> Result<Option<Bytes>, Check> {
    match (got, want) {
        (None, None) => Ok(None),
        (Some(a), Some(b)) if a == b => Ok(Some(b.clone())),
        (None, Some(_)) => Err(Check::Refused(format!(
            "{CANNOT_CONFIRM_FACTS}: the connection Orbit uses for this network did not give a usable answer for {what}; try again shortly, and if it keeps happening, check that network's connection"
        ))),
        (Some(_), Some(_)) => Err(contradiction(
            format!("{what} differs from Orbit's reference connection"),
            fact,
        )),
        // A value the reference says reverts is refused (fail
        // closed) but not recorded: a sub-call out of gas inside the
        // reference's Multicall3 batch also looks like a revert.
        (Some(_), None) => Err(Check::Refused(format!(
            "{CANNOT_CONFIRM_FACTS}: {what} differs from Orbit's reference connection"
        ))),
    }
}

/// A reference's failure to answer `what`. Both kinds ask the next
/// reference; only [`Check::Network`] can end as an outage.
fn failed(what: &str, f: super::reference_reads::Fail) -> Check {
    match f {
        super::reference_reads::Fail::Network(why) => Check::Network(format!(
            "{CANNOT_CONFIRM_FACTS}: Orbit's reference connection could not be asked about \
             {what} ({why})"
        )),
        super::reference_reads::Fail::Faulty(_) => Check::Faulty(format!(
            "{CANNOT_CONFIRM_FACTS}: Orbit's reference connection could not confirm {what}"
        )),
    }
}

/// Plain reads on one reference: one Multicall3 request, or one by one
/// (never in parallel) where Multicall3 has no code.
async fn reference_batch(
    client: &super::reference_reads::RefClient,
    calls: &[(Address, Vec<u8>)],
    h: u64,
) -> Result<Vec<Option<Bytes>>, super::reference_reads::Fail> {
    if let Some(out) = client.batch(calls, h).await? {
        return Ok(out);
    }
    let mut out = Vec::with_capacity(calls.len());
    for (to, data) in calls {
        out.push(client.call(None, *to, data, h).await?);
    }
    Ok(out)
}

async fn check_against(
    client: &super::reference_reads::RefClient,
    configured: &ConfiguredSide,
    h: u64,
    probe: &SafeProbe,
) -> Check {
    // A reference that has reached the facts block, waiting (bounded by
    // this reference's own budget).
    loop {
        match client.head().await {
            Ok(got) if got >= h => break,
            Ok(_) if client.time_left() > std::time::Duration::from_secs(1) => {
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
            Ok(_) => {
                return Check::Faulty(format!(
                    "{CANNOT_CONFIRM_FACTS}: Orbit's reference connection has not reached the \
                     block it was read at"
                ));
            }
            Err(f) => return failed("the newest block", f),
        }
    }
    match client.block_hash(h).await {
        Ok(hash) if hash == configured.hash => {}
        Ok(_) => {
            return Check::Contradicted {
                why: format!(
                    "{CANNOT_CONFIRM_FACTS}: your network connection shows a different block"
                ),
                what: format!("the network connection shows a different block at height {h}"),
                fact: EVM_BLOCK_FACT.to_string(),
            };
        }
        Err(f) => return failed("the block", f),
    }
    // 1. The Safe's control and the accounting currency, in one request.
    let first = head_reads(probe);
    let pairs: Vec<(Address, Vec<u8>)> = first.iter().map(|(_, t, d)| (*t, d.clone())).collect();
    let want = match reference_batch(client, &pairs, h).await {
        Ok(r) => r,
        Err(f) => return failed("the Safe's facts", f),
    };
    // Only two equal, non-empty answers are an agreement. Both sides reverting (or both `0x`) is
    // "couldn't compare": the action still decides on it, but the fact is not agreed, so it
    // lifts no pause about it.
    let mut compared: Vec<String> = Vec::new();
    let mut note = |fact: String, v: &Option<Bytes>| {
        if v.as_ref().is_some_and(|b| !b.is_empty()) {
            compared.push(fact);
        }
    };
    for ((what, to, data), (got, want)) in first.iter().zip(configured.head.iter().zip(&want)) {
        match compare(what, evm_fact(*to, data), got, want) {
            Ok(v) => note(evm_fact(*to, data), &v),
            Err(v) => return v,
        }
    }
    if configured.head[1].is_none() {
        return Check::Refused(format!(
            "{CANNOT_CONFIRM_FACTS}: the wallets that control the Safe could not be read"
        ));
    }
    // 2. Every read policy decodes, in one request (the accounting currency
    //    agreed above, so both sides ask exactly the same reads).
    let pairs: Vec<(Address, Vec<u8>)> = configured
        .reads
        .iter()
        .map(|(_, t, d)| (*t, d.clone()))
        .collect();
    let want = match reference_batch(client, &pairs, h).await {
        Ok(r) => r,
        Err(f) => return failed("the Safe's facts", f),
    };
    let mut answers = std::collections::BTreeMap::new();
    for ((what, to, data), (got, want)) in configured
        .reads
        .iter()
        .zip(configured.answers.iter().zip(&want))
    {
        match compare(what, evm_fact(*to, data), got, want) {
            Ok(v) => {
                note(evm_fact(*to, data), &v);
                answers.insert((*to, data.clone()), v);
            }
            Err(v) => return v,
        }
    }
    // 3. The accounting batch, sent from the operator as the snapshot does.
    if let (Some((to, data)), Some(got)) = (position_read(probe), &configured.position) {
        let from = caller_for(probe, to, &data);
        let want = match client.call(from, to, &data, h).await {
            Ok(w) => w,
            Err(f) => return failed("the value of the Safe's positions", f),
        };
        match compare(
            "the value of the Safe's positions",
            evm_fact(to, &data),
            got,
            &want,
        ) {
            Ok(v) => {
                note(evm_fact(to, &data), &v);
                answers.insert((to, data), v);
            }
            Err(v) => return v,
        }
    }
    // 4. Each owner's code decides how its signature is checked:
    //    both sides must answer and agree.
    for (&o, got) in configured.owners.iter().zip(&configured.codes) {
        match client.code_at(o, h).await {
            Ok(want) if &want == got => {}
            Ok(_) => {
                return contradiction(
                    "what the wallets that control the Safe are differs from Orbit's \
                     reference connection"
                        .into(),
                    evm_code_fact(o),
                );
            }
            Err(f) => return failed("the wallets that control the Safe", f),
        }
    }
    // Every fact this reference re-read and agreed with: only the reads both sides answered
    // with the same non-empty value.
    let mut agreed_facts: Vec<String> = vec![EVM_BLOCK_FACT.to_string()];
    compared.sort();
    compared.dedup();
    agreed_facts.extend(compared);
    agreed_facts.extend(configured.owners.iter().map(|o| evm_code_fact(*o)));
    // Every fact this action reads agreed, a superset of what the background check compares.
    // Whether that is a full re-read (every held position's value included) is the caller's to
    // say, so the closed marker `evm:*` is added there, never here.
    agreed_facts.push(BACKGROUND_FACT.to_string());
    Check::Agreed(VerifiedFacts {
        block: h,
        answers,
        agreed_facts,
    })
}

/// Whether a read is a value that moves with the market from block to block
/// (a balance, a price, the value of a position) rather than a setting of
/// the Safe or its module. Interest-bearing balances and position values
/// change at every block, so they are compared at the facts block only:
/// the simulation used exactly those, and the module's own loss bounds
/// apply to what the chain holds when the action lands.
fn moves_with_the_market(probe: &SafeProbe, to: Address, data: &[u8]) -> bool {
    use crate::chain::module::{IERC20, IOracleRegistry};
    let selector = data.get(..4).unwrap_or_default();
    selector == IERC20::balanceOfCall::SELECTOR
        || selector == IOracleRegistry::getPriceCall::SELECTOR
        || selector == IOracleRegistry::getReferencePriceCall::SELECTOR
        || (to, data.to_vec()) == super::reference_reads::eth_balance_read(probe.safe)
        || position_read(probe).is_some_and(|(t, d)| t == to && d == data)
}

/// The settings the facts block showed (the module's modes, permissions root, accounting
/// currency, loss bounds and wait, decimals, the wallets that control the Safe, its approvals
/// and their code), read again on the configured connection at its newest block when the
/// chain has moved past `h`. Every one must answer the same as at `h`; a change refuses
/// ("changed while Orbit was checking"), and so does a read the connection could not answer
/// there.
///
/// This is a staleness check of the facts, not a comparison of two connections, so it runs on
/// the connection the action is sent through, whether or not a reference confirmed `h`.
async fn configured_unchanged_since(
    configured: &RootProvider,
    mine: &ConfiguredSide,
    probe: &SafeProbe,
    h: u64,
) -> Result<(), String> {
    let unanswered = |what: &str| {
        format!(
            "{CANNOT_CONFIRM_FACTS}: the connection Orbit uses for this network did not give a usable answer for {what}; try again shortly, and if it keeps happening, check that network's connection"
        )
    };
    let Some(latest) = head(configured).await else {
        return Err(unanswered("the newest block"));
    };
    if latest <= h {
        return Ok(());
    }
    let first = head_reads(probe);
    let settings: Vec<(&str, Address, &Vec<u8>, &Option<Bytes>)> = first
        .iter()
        .zip(&mine.head)
        .map(|((what, to, data), got)| (what.as_str(), *to, data, got))
        .chain(
            mine.reads
                .iter()
                .zip(&mine.answers)
                .map(|((what, to, data), got)| (what.as_str(), *to, data, got)),
        )
        .filter(|(_, to, data, _)| !moves_with_the_market(probe, *to, data))
        .collect();
    let pairs: Vec<(Address, Vec<u8>)> = settings
        .iter()
        .map(|(_, to, data, _)| (*to, (*data).clone()))
        .collect();
    let at_latest = configured_batch(configured, &pairs, latest)
        .await
        .ok_or_else(|| unanswered("the Safe's facts"))?;
    let changed = |what: &str| {
        format!("{CANNOT_CONFIRM_FACTS}: {what} changed while Orbit was checking this action")
    };
    // Only two answers that differ are a change. Both failing is the answer `h` gave too (a
    // getter an older module lacks).
    for ((what, _, _, then), got) in settings.iter().zip(&at_latest) {
        match (*then, got) {
            (a, b) if a == b => {}
            (Some(_), Some(_)) => return Err(changed(what)),
            _ => return Err(unanswered(what)),
        }
    }
    for (&o, then) in mine.owners.iter().zip(&mine.codes) {
        match code_at(configured, o, latest).await {
            Some(code) if &code == then => {}
            Some(_) => return Err(changed("what the wallets that control the Safe are")),
            None => return Err(unanswered("the wallets that control the Safe")),
        }
    }
    Ok(())
}

/// Confirm, at block `h`, every read in [`policy_reads`]
/// (with the Safe's owners, threshold, owner code and native balance)
/// between the configured connection and Orbit's own reference connections,
/// and return the answers.
///
/// - The configured connection is read ONCE, within
///   [`REFERENCE_READ_TIMEOUT_S`]; its reads go out as a handful of batched
///   requests. Anything wrong on that side (behind the block, no answer, too
///   slow) refuses: the configured side can never produce "unavailable".
/// - A reference can refuse
///   only by contradicting the configured connection at the same block:
///   another hash at `h`, or another value (or code) where both answered at
///   `h`. That refuses at once ([`FactsRefusal::Refused`]).
/// - Anything else a reference does (it could not be asked, it is busy, it
///   answered unusably, it has not reached `h`) is no proof of anything: the
///   next reference is asked, and when none confirmed within ONE read bound
///   for all of them ([`REFERENCE_READ_TIMEOUT_S`], not a new number) the
///   configured connection's own answers are used, marked unconfirmed
///   ([`FactsRefusal::Unavailable`]). The background check keeps comparing,
///   and the module's on-chain limits bind the send.
/// - When the chain has moved past `h`, the settings read there
///   must still stand at the configured connection's newest block
///   ([`configured_unchanged_since`]), whether or not a reference confirmed.
pub async fn action_check(
    configured: &RootProvider,
    chain: &str,
    h: u64,
    probe: &SafeProbe,
    tuning: super::reference_reads::Tuning,
) -> Result<VerifiedFacts, FactsRefusal> {
    #[cfg(test)]
    if TEST_REFERENCES.with(|r| r.borrow().is_none()) {
        return Ok(practice_facts(configured, h, probe).await);
    }
    // The configured connection must serve the facts block, waited for
    // within its own budget, or the action is refused as behind.
    if !configured_reaches(configured, h).await {
        return Err(FactsRefusal::Refused(CONNECTION_BEHIND.into()));
    }
    let mine = tokio::time::timeout(
        std::time::Duration::from_secs(REFERENCE_READ_TIMEOUT_S),
        read_configured(configured, h, probe),
    )
    .await
    .map_err(|_| {
        FactsRefusal::Refused(format!(
            "{CANNOT_CONFIRM_FACTS}: the connection Orbit uses for this network did not answer in time; try again shortly, and if it keeps happening, check that network's connection"
        ))
    })?
    .map_err(FactsRefusal::Refused)?;
    enum Compared {
        Agreed(VerifiedFacts),
        Refused(String),
        Contradicted {
            why: String,
            what: String,
            fact: String,
        },
        Unconfirmed(String),
    }
    let compared = tokio::time::timeout(
        std::time::Duration::from_secs(REFERENCE_READ_TIMEOUT_S),
        async {
            let mut why = format!(
                "{CANNOT_CONFIRM_FACTS}: none of Orbit's own reference connections could be reached"
            );
            for url in rotation(chain) {
                let client = super::reference_reads::RefClient::new(&url, tuning);
                match check_against(&client, &mine, h, probe).await {
                    Check::Agreed(facts) => return Compared::Agreed(facts),
                    Check::Refused(w) => return Compared::Refused(w),
                    Check::Contradicted { why, what, fact } => {
                        return Compared::Contradicted { why, what, fact };
                    }
                    Check::Faulty(w) | Check::Network(w) => {
                        tracing::debug!(chain, url = %crate::redact::url(&url), why = %w, "reference did not confirm; asking the next one");
                        why = w;
                    }
                }
            }
            Compared::Unconfirmed(why)
        },
    )
    .await
    .unwrap_or_else(|_| {
        Compared::Unconfirmed(format!(
            "{CANNOT_CONFIRM_FACTS}: Orbit's own reference connections did not confirm it in time"
        ))
    });
    let confirmed = match compared {
        Compared::Refused(why) => return Err(FactsRefusal::Refused(why)),
        Compared::Contradicted { why, what, fact } => {
            return Err(FactsRefusal::Contradicted {
                why,
                what: format!("{what} at block {h}"),
                fact,
            });
        }
        Compared::Agreed(facts) => Ok(facts),
        Compared::Unconfirmed(why) => Err(why),
    };
    configured_unchanged_since(configured, &mine, probe, h)
        .await
        .map_err(FactsRefusal::Refused)?;
    confirmed.map_err(|why| FactsRefusal::Unavailable {
        why,
        configured: Box::new(mine.facts(probe, h)),
    })
}

const CANNOT_CONFIRM_FACTS: &str =
    "Orbit could not confirm what it read about your Safe for this action";

// ── Divergence record (pauses live actions) ─────────────────────────────

fn divergence_path(state_dir: &Path) -> PathBuf {
    state_dir.join("rpc-divergence.json")
}

/// A record an older build wrote at the umask is made private (0600) when it is read. Best
/// effort: it is read either way.
fn read_private(path: &Path) -> Option<Vec<u8>> {
    let bytes = std::fs::read(path).ok()?;
    let _ = crate::perms::harden_file(path);
    Some(bytes)
}

/// The divergence record for a writer: `Err` when it exists but can't be
/// read. A writer then never writes over it (that would drop a pause it
/// can't see); the send gate already pauses on it.
fn load_divergence_for_write(
    state_dir: &Path,
) -> Result<std::collections::BTreeMap<String, serde_json::Value>, ()> {
    let path = divergence_path(state_dir);
    if !path.exists() {
        return Ok(Default::default());
    }
    read_private(&path)
        .and_then(|b| serde_json::from_slice(&b).ok())
        .ok_or(())
}

/// [`write_pause_marker_with`] with no failed read (tests).
#[cfg(test)]
fn write_pause_marker(state_dir: &Path, chain: &str, safe: Address, what: &str) {
    write_pause_marker_with(state_dir, chain, safe, what, None, SOURCE_BACKGROUND, &[])
}

/// A pause written without the lock, never lost: if even that write fails,
/// every saved agreement is removed, so no send passes until a new check.
/// A pause from a reading that failed keeps that read's words.
fn write_pause_marker_with(
    state_dir: &Path,
    chain: &str,
    safe: Address,
    what: &str,
    failed_read: Option<&str>,
    source: &str,
    facts: &[String],
) {
    let bytes = serde_json::to_vec(&with_sources(
        pause_entry(
            Some(&record_key(chain, safe)),
            what,
            chrono::Utc::now().timestamp(),
            failed_read,
        ),
        None,
        source,
        facts,
    ))
    .unwrap_or_default();
    if write_unique(&pause_marker_path(state_dir, chain, safe), &bytes).is_err() {
        let _ = std::fs::remove_file(agreement_path(state_dir));
    }
}

// ── What a pause is about, and the one rule that lifts it ──────────────────
//
// Every pause entry holds a set of facts, each a kind plus a read key:
// - `bg:*`: what the background check compares (owners, threshold,
//   accounting currency, balances, prices, owner code);
// - `evm:<to>:<calldata>`, `evm:code:<owner>`, `evm:block`: one read an
//   action-time facts check proved different;
// - `core:<to>:<input>`, `core:code:<token>`: one HyperCore-path read
//   (precompile, root, quote decimals or code, price, route);
// - a closed marker, `evm:*` or `core:*`: an action-time pause that never
//   recorded which read differed (written before facts were kept, or without
//   one). Merging always keeps it.
// An agreeing check covers exactly the facts it re-read and agreed on; the
// facts it covers are removed, and the pause lifts once none is left
// ([`after_agreement`]). A closed marker is covered only by itself, which
// only a check that re-reads every fact of that kind emits: a fully
// agreeing action-time facts check emits `evm:*`; nothing emits `core:*`
// (no HyperCore read set reads every market), so a fact-less HyperCore
// pause lifts only by removing the record. The background check covers
// `bg:*` only; cancels and partial gathers cover only the reads they made.

/// The background check's fact.
pub const BACKGROUND_FACT: &str = "bg:*";
/// The closed marker of the action-time facts kind; see the rule above.
pub const FULL_EVM_REREAD: &str = "evm:*";
/// The closed marker of the HyperCore kind; never emitted by any check.
pub const FULL_CORE_REREAD: &str = "core:*";

/// Kind names, kept in each entry's `sources` (derived from its facts).
pub const SOURCE_BACKGROUND: &str = "background";
/// An action-time facts check ([`action_check`]).
pub const SOURCE_ACTION_FACTS: &str = "action_facts";
/// An action-time HyperCore read set.
pub const SOURCE_ACTION_CORE: &str = "action_core";

/// The kind a fact belongs to.
fn fact_kind(fact: &str) -> &'static str {
    if fact.starts_with("bg:") {
        SOURCE_BACKGROUND
    } else if fact.starts_with("core:") {
        SOURCE_ACTION_CORE
    } else {
        SOURCE_ACTION_FACTS
    }
}

/// The closed marker of a kind.
fn closed_marker(kind: &str) -> &'static str {
    match kind {
        SOURCE_ACTION_FACTS => FULL_EVM_REREAD,
        SOURCE_ACTION_CORE => FULL_CORE_REREAD,
        _ => BACKGROUND_FACT,
    }
}

/// The kinds a pause entry carries; a legacy entry is the
/// background check's.
fn entry_sources(v: &serde_json::Value) -> Vec<String> {
    match v["sources"].as_array() {
        Some(a) if !a.is_empty() => a
            .iter()
            .filter_map(|s| s.as_str().map(str::to_string))
            .collect(),
        _ => vec![SOURCE_BACKGROUND.to_string()],
    }
}

/// The facts recorded in an entry, as written.
fn entry_facts(v: &serde_json::Value) -> Vec<String> {
    v["facts"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|f| f.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// Every fact an entry stands for, failing closed: each kind it carries with
/// no fact of its own (a legacy or fact-less entry) adds that kind's closed
/// marker.
fn entry_facts_closed(v: &serde_json::Value) -> Vec<String> {
    let mut facts = entry_facts(v);
    for kind in entry_sources(v) {
        if !facts.iter().any(|f| fact_kind(f) == kind) {
            facts.push(closed_marker(&kind).to_string());
        }
    }
    facts.sort();
    facts.dedup();
    facts
}

/// `entry` holding `facts`, its kinds derived from them.
fn set_facts(mut entry: serde_json::Value, facts: Vec<String>) -> serde_json::Value {
    let mut sources: Vec<String> = facts.iter().map(|f| fact_kind(f).to_string()).collect();
    sources.sort();
    sources.dedup();
    entry["sources"] = serde_json::json!(sources);
    entry["facts"] = serde_json::json!(facts);
    entry
}

/// The merge rule: the union of both sides' closed facts. A new record of
/// kind `source` without facts adds that kind's closed marker.
fn merged_facts(
    existing: Option<&serde_json::Value>,
    other: Option<&serde_json::Value>,
    source: &str,
    facts: &[String],
) -> Vec<String> {
    let mut all: Vec<String> = existing.map(entry_facts_closed).unwrap_or_default();
    all.extend(other.map(entry_facts_closed).unwrap_or_default());
    if facts.is_empty() {
        all.push(closed_marker(source).to_string());
    } else {
        all.extend(facts.iter().cloned());
    }
    all.sort();
    all.dedup();
    all
}

/// `entry`, recording kind `source` about `facts`, merged with `existing`.
fn with_sources(
    entry: serde_json::Value,
    existing: Option<&serde_json::Value>,
    source: &str,
    facts: &[String],
) -> serde_json::Value {
    set_facts(entry, merged_facts(existing, None, source, facts))
}

/// What an agreeing check of kind `source` that re-read and agreed on
/// `agreed` covers: the background check, `bg:*` only; an action-time check,
/// exactly its `agreed` keys (the caller adds a closed marker only for a
/// full re-read).
fn covered_by(source: &str, agreed: &[String]) -> Vec<String> {
    if source == SOURCE_BACKGROUND {
        vec![BACKGROUND_FACT.to_string()]
    } else {
        agreed.to_vec()
    }
}

/// A HyperCore read that follows the market, which older versions recorded as a difference. It
/// proves nothing, so it never holds a pause on its own.
fn market_fact(fact: &str) -> bool {
    fact.starts_with("core:")
        && parse_call_fact(fact)
            .is_some_and(|(to, _)| crate::reads::pinned_call::follows_the_market(to))
}

/// [`covered_by`] for `entry`: an agreeing background check (both connections answered, and
/// everything tied to the block agrees) also covers its [`market_fact`]s.
fn covered_in(entry: &serde_json::Value, source: &str, agreed: &[String]) -> Vec<String> {
    let mut covered = covered_by(source, agreed);
    if source == SOURCE_BACKGROUND {
        covered.extend(
            entry_facts_closed(entry)
                .into_iter()
                .filter(|f| market_fact(f)),
        );
    }
    covered
}

/// THE lift rule: `entry` after an agreement covering `covered`. Every fact
/// it covers is removed; `None` once nothing is left (the pause lifts).
fn after_agreement(entry: &serde_json::Value, covered: &[String]) -> Option<serde_json::Value> {
    let left: Vec<String> = entry_facts_closed(entry)
        .into_iter()
        .filter(|f| !covered.contains(f))
        .collect();
    if left.is_empty() {
        None
    } else {
        Some(set_facts(entry.clone(), left))
    }
}

/// Whether `safe` has a pause on `chain` carrying
/// `source`, so an agreeing action-time check of that kind has one to lift.
pub fn has_pause_from(state_dir: &Path, chain: &str, safe: Address, source: &str) -> bool {
    load_divergence_for_write(state_dir)
        .unwrap_or_default()
        .get(&record_key(chain, safe))
        .is_some_and(|v| entry_sources(v).iter().any(|s| s == source))
        || pause_markers(state_dir, chain).iter().any(|m| {
            m.file_name()
                .and_then(|n| n.to_str())
                .and_then(|n| parse_pause_name(n, chain))
                .is_some_and(|(s, _)| s == safe)
                && std::fs::read(m)
                    .ok()
                    .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
                    .is_some_and(|v| entry_sources(&v).iter().any(|s| s == source))
        })
}

/// One Safe's pause as recorded: what it is about (owner words), since when, and, for a
/// reading that failed, that read's own error text with every URL removed.
fn pause_entry(
    key: Option<&str>,
    what: &str,
    since: i64,
    failed_read: Option<&str>,
) -> serde_json::Value {
    let mut v = serde_json::json!({"what": what, "since": since});
    if let Some(key) = key {
        v["key"] = serde_json::json!(key);
    }
    if let Some(why) = failed_read {
        v["failed_read"] = serde_json::json!(crate::redact::no_urls(why));
    }
    v
}

/// A private file written through its own temporary name (this
/// process and moment), synced, then renamed into place, so two writers of
/// the same pause never share a temporary file. The temporary name is never
/// a pause file name.
fn write_unique(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    // The clock alone isn't unique (two threads can read the same instant):
    // a per-process counter makes it so.
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = path.with_extension(format!("json.tmp-{}-{nanos}-{n}", std::process::id()));
    let result = (|| {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
fn load_divergence(state_dir: &Path) -> std::collections::BTreeMap<String, serde_json::Value> {
    read_private(&divergence_path(state_dir))
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn chain_key(chain: &str) -> String {
    crate::chain::chain_id_for(chain)
        .map(|id| id.to_string())
        .unwrap_or_else(|| chain.to_string())
}

fn record_key(chain: &str, safe: Address) -> String {
    format!("{}:{safe:x}", chain_key(chain))
}

/// What an agreement is bound to: the configured endpoint
/// list of the network and the module it checked. An agreement recorded
/// through other endpoints, or for another module, doesn't count.
pub fn binding(endpoints: &[String], module: Address) -> String {
    let mut text = endpoints.join("\n");
    text.push_str(&format!("\n{module:#x}"));
    format!("{:x}", alloy::primitives::keccak256(text.as_bytes()))
}

/// Both records change under one lock, so a divergence and
/// an older agreement can't overwrite each other. Waits briefly for it.
fn records_lock(
    state_dir: &Path,
    wait: std::time::Duration,
) -> Option<crate::file_lock::ExclusiveFileLock> {
    use std::os::unix::fs::OpenOptionsExt;
    let _ = std::fs::create_dir_all(state_dir);
    let until = std::time::Instant::now() + wait;
    loop {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(state_dir.join("rpc-records.lock"))
            .ok()?;
        if let Ok(Some(lock)) = crate::file_lock::ExclusiveFileLock::try_lock(file) {
            return Some(lock);
        }
        if std::time::Instant::now() >= until {
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// How long an agreement waits for the records' lock before it is dropped
/// (a dropped agreement only means asking again).
const AGREEMENT_LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// One Safe's pause, written without the lock
/// when the lock couldn't be had within the check's deadline, so a
/// divergence is never lost. The send gate honours any such file (and any
/// copy being folded) as a divergence on its network. The next locked write
/// folds it into the divergence record as that Safe's entry, withdraws the
/// network's agreements, and only then removes it; from there only an
/// agreement for that Safe, from a check started after it, lifts it.
/// `@` ends the network part: it never occurs in a chain key (an id or a
/// network name), so network `1` never matches `10` or `1-x`.
fn pause_marker_prefix(chain: &str) -> String {
    format!("rpc-pause-{}@", chain_key(chain))
}

/// A pause file's name on `chain`, parsed strictly: the prefix, then a Safe
/// as `0x` and 40 lowercase hex digits, then `.json`, optionally followed by
/// a fold's `.folding-<digits>-<digits>`. Anything else is not a pause file
/// (never read, folded or deleted). Returns the Safe and whether it is a
/// fold's copy.
fn parse_pause_name(name: &str, chain: &str) -> Option<(Address, bool)> {
    let rest = name.strip_prefix(&pause_marker_prefix(chain))?;
    let hex = rest.get(..42)?;
    if !hex.starts_with("0x")
        || !hex[2..]
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return None;
    }
    let safe: Address = hex.parse().ok()?;
    match &rest[42..] {
        ".json" => Some((safe, false)),
        tail => {
            let fold = tail.strip_prefix(".json.folding-")?;
            let (a, b) = fold.split_once('-')?;
            let digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
            (digits(a) && digits(b)).then_some((safe, true))
        }
    }
}

fn pause_marker_path(state_dir: &Path, chain: &str, safe: Address) -> PathBuf {
    state_dir.join(format!("{}{safe:#x}.json", pause_marker_prefix(chain)))
}

/// Every pause file on `chain`, including copies a fold took but hadn't
/// finished with (a crash mid-fold leaves them; they still pause).
fn pause_markers(state_dir: &Path, chain: &str) -> Vec<PathBuf> {
    std::fs::read_dir(state_dir)
        .map(|d| {
            d.filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| parse_pause_name(n, chain).is_some())
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Under the lock: take every pause file on `chain` (renamed first, so one
/// written meanwhile is a new file and waits for the next fold), put each
/// into `all` as its Safe's divergence and withdraw the network's
/// agreements. Returns the taken files, to remove once the records are
/// written.
fn fold_pause_markers(
    state_dir: &Path,
    chain: &str,
    all: &mut std::collections::BTreeMap<String, serde_json::Value>,
    agreed: &mut std::collections::BTreeMap<String, serde_json::Value>,
) -> Vec<PathBuf> {
    let now = chrono::Utc::now().timestamp();
    let prefix = format!("{}:", chain_key(chain));
    let mut taken = Vec::new();
    for path in pause_markers(state_dir, chain) {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();
        // The Safe comes only from the strictly parsed file name.
        let Some((owner_safe, is_fold)) = parse_pause_name(&name, chain) else {
            continue;
        };
        let held = if is_fold {
            path.clone()
        } else {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default();
            let to = state_dir.join(format!("{name}.folding-{}-{nanos}", std::process::id()));
            if std::fs::rename(&path, &to).is_err() {
                continue;
            }
            to
        };
        let v = std::fs::read(&held)
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
        // The Safe comes from the file's own name, so an unreadable pause
        // is still that Safe's and its own newer check can lift it.
        let key = record_key(chain, owner_safe);
        let what = v
            .as_ref()
            .and_then(|v| v["what"].as_str().map(str::to_string))
            .unwrap_or_else(|| "its record could not be read".into());
        // Unreadable: as of now, so only a check started after now lifts it.
        let since = v
            .as_ref()
            .and_then(|v| v["since"].as_i64())
            .unwrap_or(now)
            .min(now);
        let keep_newer = all
            .get(&key)
            .and_then(|e| e["since"].as_i64())
            .is_some_and(|s| s >= since);
        // The marker's facts join the entry's either way (closed on both
        // sides). An unreadable marker stands for the background check's.
        let entry = if keep_newer {
            all.get(&key).cloned().unwrap_or_default()
        } else {
            let failed_read = v
                .as_ref()
                .and_then(|v| v["failed_read"].as_str().map(str::to_string));
            pause_entry(None, &what, since, failed_read.as_deref())
        };
        let mut facts = all.get(&key).map(entry_facts_closed).unwrap_or_default();
        facts.extend(
            v.as_ref()
                .map(entry_facts_closed)
                .unwrap_or_else(|| vec![BACKGROUND_FACT.to_string()]),
        );
        facts.sort();
        facts.dedup();
        let entry = set_facts(entry, facts);
        all.insert(key, entry);
        agreed.retain(|k, _| !k.starts_with(&prefix) || k == &withdrawn_key(chain));
        let at = agreed
            .get(&withdrawn_key(chain))
            .and_then(|v| v["at"].as_i64())
            .unwrap_or(i64::MIN)
            .max(since);
        agreed.insert(withdrawn_key(chain), serde_json::json!({"at": at}));
        taken.push(held);
    }
    taken
}

/// Record one Safe's spot check on `chain`: a divergence pauses live actions
/// on that network; agreement lifts that Safe's entry; an unverifiable check
/// changes nothing.
pub fn record_outcome(state_dir: &Path, chain: &str, safe: Address, outcome: &SpotOutcome) {
    record_outcome_bound(
        state_dir,
        chain,
        safe,
        None,
        chrono::Utc::now().timestamp(),
        outcome,
    )
}

/// The key, in the agreement record, of when agreements on `chain` were last
/// withdrawn by a divergence. Never a Safe's key (no address in it).
fn withdrawn_key(chain: &str) -> String {
    format!("{}:withdrawn", chain_key(chain))
}

/// [`record_outcome`], with the agreement bound to `binding`. Both
/// records change under one lock, and a divergence also withdraws every
/// agreement on its network, so even a lost divergence record fails closed.
pub fn record_outcome_bound(
    state_dir: &Path,
    chain: &str,
    safe: Address,
    binding: Option<&str>,
    started_at: i64,
    outcome: &SpotOutcome,
) {
    record_outcome_waiting(
        state_dir,
        chain,
        safe,
        binding,
        started_at,
        outcome,
        ON_DEMAND_DEADLINE,
        AGREEMENT_LOCK_WAIT,
    )
}

/// [`record_outcome_bound`] with the divergence's lock wait given (tests).
#[allow(clippy::too_many_arguments)]
fn record_outcome_waiting(
    state_dir: &Path,
    chain: &str,
    safe: Address,
    binding: Option<&str>,
    started_at: i64,
    outcome: &SpotOutcome,
    divergence_wait: std::time::Duration,
    agreement_wait: std::time::Duration,
) {
    record_outcome_detailed(
        state_dir,
        chain,
        safe,
        binding,
        started_at,
        outcome,
        None,
        false,
        SOURCE_BACKGROUND,
        &[],
        divergence_wait,
        agreement_wait,
    )
}

/// [`record_outcome_waiting`], with a divergence's `failed_read`: the error
/// text of the reading that failed, stored without URLs.
/// `lift_failed_read_only`: an agreement lifts this Safe's
/// entry only if, under the lock, it still is a failed-reading pause; a
/// disagreement written meanwhile stays (the agreement is still saved, and
/// the gate still refuses on the disagreement).
#[allow(clippy::too_many_arguments)]
fn record_outcome_detailed(
    state_dir: &Path,
    chain: &str,
    safe: Address,
    binding: Option<&str>,
    started_at: i64,
    outcome: &SpotOutcome,
    failed_read: Option<&str>,
    lift_failed_read_only: bool,
    source: &str,
    facts: &[String],
    divergence_wait: std::time::Duration,
    agreement_wait: std::time::Duration,
) {
    let failed_read = failed_read.map(crate::redact::no_urls);
    let failed_read = failed_read.as_deref();
    if *outcome == SpotOutcome::Unverifiable {
        return;
    }
    let wait = match outcome {
        SpotOutcome::Diverged(_) => divergence_wait,
        _ => agreement_wait,
    };
    let Some(_lock) = records_lock(state_dir, wait) else {
        // An agreement is never written without the lock, and a skipped one
        // is never agreement. A divergence is never lost: it is written as
        // a pause the send gate honours.
        if let SpotOutcome::Diverged(what) = outcome {
            tracing::warn!(chain, what = %what, failed_read = failed_read.unwrap_or_default(), "network connection disagrees with the reference; live actions paused (record busy, pause written)");
            write_pause_marker_with(state_dir, chain, safe, what, failed_read, source, facts);
        } else {
            tracing::warn!(
                chain,
                "the network check's record is busy; this result was not saved"
            );
        }
        return;
    };
    let Ok(mut all) = load_divergence_for_write(state_dir) else {
        // A record that can't be read is never written over. A divergence is
        // kept as a pause file; an agreement is not saved.
        if let SpotOutcome::Diverged(what) = outcome {
            write_pause_marker_with(state_dir, chain, safe, what, failed_read, source, facts);
        }
        return;
    };
    let mut agreed = load_agreement(state_dir);
    // An agreement record that exists but can't be read loses its
    // withdrawal times when rewritten; this network's is set to now, so no
    // older check's agreement applies here.
    let agreements_unreadable = agreement_path(state_dir).exists()
        && read_private(&agreement_path(state_dir))
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .is_none();
    if agreements_unreadable {
        agreed.insert(
            withdrawn_key(chain),
            serde_json::json!({"at": chrono::Utc::now().timestamp()}),
        );
    }
    // First, every pause written without the lock becomes its Safe's
    // divergence (with the network's agreements withdrawn), so the rules
    // below decide when it clears.
    let taken = fold_pause_markers(state_dir, chain, &mut all, &mut agreed);
    let folded = !taken.is_empty();
    let key = record_key(chain, safe);
    let prefix = format!("{}:", chain_key(chain));
    let (changed, agreement_changed) = match outcome {
        SpotOutcome::Diverged(what) => {
            tracing::warn!(chain, what = %what, failed_read = failed_read.unwrap_or_default(), "network connection disagrees with the reference; live actions paused");
            let now = chrono::Utc::now().timestamp();
            let entry = with_sources(
                pause_entry(None, what, now, failed_read),
                all.get(&key),
                source,
                facts,
            );
            all.insert(key, entry);
            agreed.retain(|k, _| !k.starts_with(&prefix));
            agreed.insert(withdrawn_key(chain), serde_json::json!({"at": now}));
            (true, true)
        }
        // An agreement from a check that started before a
        // divergence on this network was seen (one standing, or the latest
        // withdrawal) is stale and never applied.
        SpotOutcome::Agreed
            if all
                .iter()
                .filter(|(k, _)| k.starts_with(&prefix))
                .filter_map(|(_, v)| v["since"].as_i64())
                .chain(
                    agreed
                        .get(&withdrawn_key(chain))
                        .and_then(|v| v["at"].as_i64()),
                )
                .any(|since| started_at <= since) =>
        {
            tracing::info!(
                chain,
                "an older network check agreed after a newer disagreement; ignored"
            );
            (false, false)
        }
        SpotOutcome::Agreed => {
            // Only a full comparison saves a binding agreement.
            if source == SOURCE_BACKGROUND
                || facts
                    .iter()
                    .any(|f| f == BACKGROUND_FACT || f == FULL_EVM_REREAD)
            {
                agreed.insert(
                    key.clone(),
                    serde_json::json!({"at": chrono::Utc::now().timestamp(), "binding": binding}),
                );
            }
            let lift = !lift_failed_read_only
                || all.get(&key).is_none_or(|v| v["failed_read"].is_string());
            // Only the kinds this check re-read are lifted; the
            // pause stands while another kind is left.
            let changed = match all.get(&key) {
                Some(v) if lift => match after_agreement(v, &covered_in(v, source, facts)) {
                    None => {
                        all.remove(&key);
                        true
                    }
                    Some(left) if &left != v => {
                        all.insert(key.clone(), left);
                        true
                    }
                    Some(_) => false,
                },
                _ => false,
            };
            (changed, true)
        }
        SpotOutcome::Unverifiable => (false, false),
    };
    let (changed, agreement_changed) = (
        changed || folded,
        agreement_changed || folded || agreements_unreadable,
    );
    // 0600 in a 0700 directory, like the rest of the state. The
    // divergence goes first, so a crash between the two never leaves an
    // agreement standing without it.
    let write_divergence = || {
        crate::perms::write_private(
            &divergence_path(state_dir),
            &serde_json::to_vec_pretty(&all).unwrap_or_default(),
        )
        .is_ok()
    };
    let write_agreement = || {
        crate::perms::write_private(
            &agreement_path(state_dir),
            &serde_json::to_vec_pretty(&agreed).unwrap_or_default(),
        )
        .is_ok()
    };
    let mut written = true;
    if *outcome == SpotOutcome::Agreed {
        // An agreement goes first; only once it is saved is the
        // Safe's divergence lifted (if the second write fails, the entry
        // stays and sends are refused).
        if agreement_changed {
            written &= write_agreement();
        }
        if changed && written {
            written &= write_divergence();
        }
    } else {
        if changed {
            let ok = write_divergence();
            // A divergence whose record couldn't be written is kept as a pause.
            if !ok && let SpotOutcome::Diverged(what) = outcome {
                write_pause_marker_with(state_dir, chain, safe, what, failed_read, source, facts);
            }
            written &= ok;
        }
        if agreement_changed {
            written &= write_agreement();
        }
    }
    // The taken pause files go only once both records are written; until
    // then (or if a write failed) they stay and keep the network paused.
    if written {
        for t in taken {
            let _ = std::fs::remove_file(t);
        }
    }
}

fn agreement_path(state_dir: &Path) -> PathBuf {
    state_dir.join("rpc-agreement.json")
}

/// Each Safe's last agreement: `{at, binding}`. An older record (a bare
/// time) has no binding, so it never satisfies a bound check.
fn load_agreement(state_dir: &Path) -> std::collections::BTreeMap<String, serde_json::Value> {
    read_private(&agreement_path(state_dir))
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// One agreement's time and binding.
fn agreement_of(v: &serde_json::Value) -> (Option<i64>, Option<&str>) {
    match v {
        serde_json::Value::Number(n) => (n.as_i64(), None),
        v => (v["at"].as_i64(), v["binding"].as_str()),
    }
}

/// The last agreement recorded for `safe` on `chain`, as (time,
/// binding). Agreements do not gate a send; tests read them to see what
/// a check recorded.
#[cfg(test)]
pub(crate) fn last_agreement(
    state_dir: &Path,
    chain: &str,
    safe: Address,
) -> Option<(i64, Option<String>)> {
    let all = load_agreement(state_dir);
    let (t, b) = agreement_of(all.get(&record_key(chain, safe))?);
    Some((t?, b.map(str::to_string)))
}

/// The poller's spot check for one Safe, run on its own before the Safe's
/// reading (a reading that fails must not skip the check). Records
/// and returns the outcome. Runs at the poll interval the config already sets.
pub async fn spot_check_safe(
    state_dir: &Path,
    chain: &str,
    configured: &RootProvider,
    safe: Address,
    module: Address,
    balances_json: Option<&str>,
    binding: &str,
    tuning: super::reference_reads::Tuning,
) -> SpotOutcome {
    let probe = SafeProbe {
        safe,
        module,
        tokens: balances_json
            .map(tokens_from_balances_json)
            .unwrap_or_default(),
        position_values: None,
    };
    let started_at = chrono::Utc::now().timestamp();
    let outcome = spot_check(configured, chain, &[probe], tuning).await;
    // How long this check has been unable to compare (shown in
    // health; it pauses nothing).
    note_background_outcome(state_dir, chain, safe, &outcome, started_at);
    // The record's lock wait never parks an async worker.
    record_off_loop(
        state_dir,
        chain,
        safe,
        Some(binding),
        started_at,
        &outcome,
        ON_DEMAND_DEADLINE,
        AGREEMENT_LOCK_WAIT,
    )
    .await;
    outcome
}

/// Per Safe, since when the background check has been unable to
/// compare (`"<chain>:<safe>": unix seconds`). Informational only: nothing
/// reads it to pause or lift.
fn unverifiable_path(state_dir: &Path) -> PathBuf {
    state_dir.join("rpc-unverifiable.json")
}

fn unverifiable_key(chain: &str, safe: Address) -> String {
    format!("{}:{safe:#x}", chain_key(chain))
}

fn load_unverifiable(state_dir: &Path) -> std::collections::BTreeMap<String, i64> {
    std::fs::read(unverifiable_path(state_dir))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Keep the first time in a row the background check for `safe`
/// could not compare; any check that compared (agreed or differed) clears
/// it. Best effort: a write that fails only loses the count.
pub fn note_background_outcome(
    state_dir: &Path,
    chain: &str,
    safe: Address,
    outcome: &SpotOutcome,
    now: i64,
) {
    let key = unverifiable_key(chain, safe);
    let mut all = load_unverifiable(state_dir);
    let changed = match outcome {
        SpotOutcome::Unverifiable => {
            let new = !all.contains_key(&key);
            all.entry(key).or_insert(now);
            new
        }
        _ => all.remove(&key).is_some(),
    };
    if changed {
        let _ = crate::perms::write_private(
            &unverifiable_path(state_dir),
            &serde_json::to_vec_pretty(&all).unwrap_or_default(),
        );
    }
}

/// Since when (unix seconds) the background check for `safe` on
/// `chain` has been unable to compare, if it has.
pub fn unverifiable_since(state_dir: &Path, chain: &str, safe: Address) -> Option<i64> {
    load_unverifiable(state_dir)
        .get(&unverifiable_key(chain, safe))
        .copied()
}

/// [`record_outcome_waiting`] on a blocking thread, so its lock wait
/// (a short sleep loop) never parks a tokio worker.
#[allow(clippy::too_many_arguments)]
async fn record_off_loop(
    state_dir: &Path,
    chain: &str,
    safe: Address,
    binding: Option<&str>,
    started_at: i64,
    outcome: &SpotOutcome,
    divergence_wait: std::time::Duration,
    agreement_wait: std::time::Duration,
) {
    let (state_dir, chain, binding, outcome) = (
        state_dir.to_path_buf(),
        chain.to_string(),
        binding.map(str::to_string),
        outcome.clone(),
    );
    let _ = tokio::task::spawn_blocking(move || {
        record_outcome_waiting(
            &state_dir,
            &chain,
            safe,
            binding.as_deref(),
            started_at,
            &outcome,
            divergence_wait,
            agreement_wait,
        )
    })
    .await;
}

/// A contradiction an action-time check proved (`what`, at
/// the same block number and hash, about the read keyed `fact`), recorded for
/// `safe` as the same network pause the background check records, so a retry
/// while the references are busy cannot go ahead on the value just proven
/// wrong. The pause carries its kind (`source`: [`SOURCE_ACTION_FACTS`] or
/// [`SOURCE_ACTION_CORE`]) and the fact, so neither the background check's
/// agreement (it never reads that fact) nor an action-time check that did not
/// re-read it can lift it; only a later action-time check that re-reads that
/// same fact and agrees does ([`record_action_agreement`]).
#[allow(clippy::too_many_arguments)]
pub async fn record_contradiction(
    state_dir: &Path,
    chain: &str,
    safe: Address,
    binding: &str,
    started_at: i64,
    what: &str,
    source: &'static str,
    fact: &str,
) {
    tracing::warn!(chain, what = %what, "an action-time check found a difference; network paused");
    record_sourced_off_loop(
        state_dir,
        chain,
        safe,
        binding,
        started_at,
        SpotOutcome::Diverged(what.to_string()),
        source,
        vec![fact.to_string()],
    )
    .await;
}

/// An action-time check of kind `source` re-read `agreed`
/// (fact keys) and every one agreed with a reference at the same block. When
/// `safe` has a pause this can lift (a background one for an EVM facts check,
/// or one about a fact in `agreed`), the agreement is recorded: it removes the
/// facts it re-read, and a kind goes once none of its facts is left (as any
/// agreement, only if the check started after the pause). Nothing to lift:
/// nothing is written.
pub async fn record_action_agreement(
    state_dir: &Path,
    chain: &str,
    safe: Address,
    binding: &str,
    started_at: i64,
    source: &'static str,
    agreed: &[String],
) {
    let entry = load_divergence_for_write(state_dir)
        .unwrap_or_default()
        .get(&record_key(chain, safe))
        .cloned();
    let covered = covered_by(source, agreed);
    let liftable = entry
        .as_ref()
        .is_some_and(|v| entry_facts_closed(v).iter().any(|f| covered.contains(f)))
        || pause_markers(state_dir, chain).iter().any(|m| {
            m.file_name()
                .and_then(|n| n.to_str())
                .and_then(|n| parse_pause_name(n, chain))
                .is_some_and(|(s, _)| s == safe)
        });
    if !liftable || agreed.is_empty() {
        return;
    }
    record_sourced_off_loop(
        state_dir,
        chain,
        safe,
        binding,
        started_at,
        SpotOutcome::Agreed,
        source,
        agreed.to_vec(),
    )
    .await;
}

#[allow(clippy::too_many_arguments)]
async fn record_sourced_off_loop(
    state_dir: &Path,
    chain: &str,
    safe: Address,
    binding: &str,
    started_at: i64,
    outcome: SpotOutcome,
    source: &'static str,
    facts: Vec<String>,
) {
    let (state_dir, chain, binding) = (
        state_dir.to_path_buf(),
        chain.to_string(),
        binding.to_string(),
    );
    let _ = tokio::task::spawn_blocking(move || {
        record_outcome_detailed(
            &state_dir,
            &chain,
            safe,
            Some(&binding),
            started_at,
            &outcome,
            None,
            false,
            source,
            &facts,
            ON_DEMAND_DEADLINE,
            AGREEMENT_LOCK_WAIT,
        )
    })
    .await;
}

#[cfg(test)]
thread_local! {
    /// Tests: the reset step made to fail ("write" or "aside").
    static RESET_FAIL_AT: std::cell::Cell<Option<&'static str>> =
        const { std::cell::Cell::new(None) };
}

/// Tests: make the reset fail at `step` on this thread.
#[cfg(test)]
pub(crate) fn fail_reset_at(step: Option<&'static str>) {
    RESET_FAIL_AT.with(|f| f.set(step));
}

fn reset_fails_at(step: &str) -> std::io::Result<()> {
    #[cfg(test)]
    if RESET_FAIL_AT.with(|f| f.get()) == Some(step) {
        return Err(std::io::Error::other("failed for the test"));
    }
    let _ = step;
    Ok(())
}

/// Why the unreadable record was not reset.
pub const RESET_REFUSED_LINK: &str = "the saved network checks are a link, not a file";

/// Replace an unreadable pause record so it can be re-checked, failing
/// closed. `Ok(None)`: the record is readable (or absent); nothing to do.
/// Otherwise, under the records' lock:
/// 1. a fresh record is written to a temporary file in the same folder
///    (never through a link) that pauses every configured Safe in `safes`
///    with the closed markers: `evm:*` (which also stands for the background
///    facts) and `core:*` on HyperEVM. Nothing is lifted by the reset itself: only a later check
///    that fully re-reads and agrees removes them;
/// 2. the unreadable file is linked to a timestamped aside name in the same
///    folder, kept for support (a link is refused, never followed or moved);
/// 3. the temporary file is renamed over the original path in one step.
///
/// The path is never left empty: on any failure the unreadable file stays
/// in place (still paused) and the error is returned.
///
/// Returns where the old file now is (an agent-only detail).
pub fn reset_unreadable_record(
    state_dir: &Path,
    safes: &[(String, Address)],
) -> Result<Option<PathBuf>, String> {
    let path = divergence_path(state_dir);
    match std::fs::symlink_metadata(&path) {
        Err(_) => return Ok(None),
        Ok(meta) if meta.file_type().is_symlink() => return Err(RESET_REFUSED_LINK.into()),
        Ok(meta) if !meta.is_file() => {
            return Err("the saved network checks are not a file".into());
        }
        Ok(_) => {}
    }
    let Some(_lock) = records_lock(state_dir, ON_DEMAND_DEADLINE) else {
        return Err("Orbit's network records are busy; try again in a moment".into());
    };
    // A temporary record a crash left behind is swept (it is
    // never a pause file, so harmless, but it would pile up).
    if let Ok(entries) = std::fs::read_dir(state_dir) {
        for e in entries.flatten() {
            let name = e.file_name();
            let is_link = e.file_type().is_ok_and(|t| t.is_symlink());
            if !is_link
                && name
                    .to_str()
                    .is_some_and(|n| n.starts_with("rpc-divergence.json.reset-tmp-"))
            {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    if load_divergence_for_write(state_dir).is_ok() {
        return Ok(None);
    }
    let now = chrono::Utc::now().timestamp();
    // A per-process counter, so two repairs in the same second
    // never share an aside name.
    static ASIDE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = ASIDE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let aside = state_dir.join(format!(
        "rpc-divergence.unreadable-{now}-{}-{n}.json",
        std::process::id()
    ));
    // Checked again under the lock: never touch a link.
    if std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(RESET_REFUSED_LINK.into());
    }
    // `since` a second back, so the full re-check that follows at once counts
    // as started after it (records keep whole seconds).
    let since = now - 1;
    let mut fresh = std::collections::BTreeMap::new();
    for (chain, safe) in safes {
        // `evm:*` alone stands for the background facts too; only
        // a full EVM re-read (position values included) clears it.
        let mut facts = vec![FULL_EVM_REREAD.to_string()];
        if crate::chain::chain_id_for(chain) == Some(999) {
            facts.push(FULL_CORE_REREAD.to_string());
        }
        let entry = set_facts(
            pause_entry(
                None,
                "Orbit's saved network checks could not be read, so this network is checked again",
                since,
                None,
            ),
            facts,
        );
        fresh.insert(record_key(chain, *safe), entry);
    }
    let tmp = path.with_extension(format!("json.reset-tmp-{}-{now}", std::process::id()));
    let written = (|| {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        reset_fails_at("write")?;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&tmp)?;
        f.write_all(&serde_json::to_vec_pretty(&fresh).unwrap_or_default())?;
        f.sync_all()
    })();
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("could not write a fresh record: {e}"));
    }
    if let Err(e) = reset_fails_at("aside").and_then(|()| std::fs::hard_link(&path, &aside)) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("could not set the record aside: {e}"));
    }
    if let Err(e) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        let _ = std::fs::remove_file(&aside);
        return Err(format!("could not put the fresh record in place: {e}"));
    }
    tracing::warn!(aside = %aside.display(), "an unreadable network-check record was set aside; every network is checked again");
    Ok(Some(aside))
}

/// What one on-demand re-check of a Safe's pause (`recheck_network_pause`) did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Recheck {
    /// Facts re-read now on both sides and agreed (or agreed absent).
    pub cleared: usize,
    /// Facts still standing.
    pub left: usize,
    /// The Safe's pause is gone.
    pub lifted: bool,
    /// Why nothing could be compared (no reference, connection behind, a
    /// different block); `None` when the re-check ran.
    pub unavailable: Option<String>,
}

/// The facts a Safe's pause stands for now (closed), if it has one.
pub fn pause_facts(state_dir: &Path, chain: &str, safe: Address) -> Vec<String> {
    let mut facts = load_divergence_for_write(state_dir)
        .unwrap_or_default()
        .get(&record_key(chain, safe))
        .map(entry_facts_closed)
        .unwrap_or_default();
    // Pause files not folded yet count too (unreadable: the background's).
    for m in pause_markers(state_dir, chain) {
        let mine = m
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| parse_pause_name(n, chain))
            .is_some_and(|(s, _)| s == safe);
        if mine {
            facts.extend(
                std::fs::read(&m)
                    .ok()
                    .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
                    .map(|v| entry_facts_closed(&v))
                    .unwrap_or_else(|| vec![BACKGROUND_FACT.to_string()]),
            );
        }
    }
    facts.sort();
    facts.dedup();
    facts
}

/// One fact's call key, `<kind>:<to>:0x<data>`, back as (to, data).
fn parse_call_fact(fact: &str) -> Option<(Address, Vec<u8>)> {
    let rest = fact
        .strip_prefix("evm:")
        .or_else(|| fact.strip_prefix("core:"))?;
    let (to, data) = rest.split_once(':')?;
    let to: Address = to.parse().ok()?;
    let data = alloy::hex::decode(data.trim_start_matches("0x")).ok()?;
    Some((to, data))
}

/// Re-read every fact a Safe's pause stands for, now,
/// on Orbit's reference connection and on the configured connection, at one
/// pinned block (the reference's head; the same hash on both sides), and
/// remove each fact both agree on. No signature; nothing is sent.
///
/// - `bg:*`: the background check's comparison ([`spot_check_at`]).
/// - a call (`evm:<to>:<data>`, `core:<to>:<input>`): the same call on both
///   sides, a module read sent from the operator it is gated on. Only two
///   successful, non-empty, equal answers agree; that includes an agreed
///   absence (both say "not present" in a well-formed answer: an empty
///   list, a zero-size position). A revert, `0x`, an error or a timeout on
///   either side is no answer, and the fact stays.
/// - code (`evm:code:`, `core:code:`): equal code on both sides (both empty
///   included).
/// - `evm:block`: cleared once both sides show the same block.
/// - `evm:*`: only a full action-time facts check that agrees ([`action_check`]),
///   with the operator known and every held position's value in it
///   (`positions`).
/// - `core:*`: only `core_full`, a full HyperCore re-read of every market the
///   Safe holds and the permissions root; never anything else.
///
/// A fact neither side could answer stays. A difference found now is
/// recorded as one, as any check's is.
#[allow(clippy::too_many_arguments)]
pub async fn recheck_pause<F, Fut>(
    state_dir: &Path,
    chain: &str,
    configured: &RootProvider,
    endpoints: &[String],
    safe: Address,
    module: Address,
    operator: Option<Address>,
    balances_json: Option<&str>,
    positions: Option<Option<PositionValuesRead>>,
    tuning: super::reference_reads::Tuning,
    core_full: F,
) -> Recheck
where
    F: FnOnce(RootProvider, u64) -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let facts = pause_facts(state_dir, chain, safe);
    if facts.is_empty() {
        return Recheck {
            lifted: true,
            ..Default::default()
        };
    }
    let unavailable = |why: &str| Recheck {
        left: facts.len(),
        unavailable: Some(why.to_string()),
        ..Default::default()
    };
    let started_at = chrono::Utc::now().timestamp();
    let Some((url, reference, h)) = first_reference_url_head(chain).await else {
        return unavailable("none of Orbit's own connections could be reached");
    };
    if !configured_reaches(configured, h).await {
        return unavailable("your network connection is behind the network");
    }
    match tokio::join!(block_hash(configured, h), block_hash(&reference, h)) {
        (Some(a), Some(b)) if a == b => {}
        (Some(_), Some(_)) => {
            return unavailable("your network connection shows a different block");
        }
        _ => return unavailable("a connection did not return the block"),
    }
    let bound = binding(endpoints, module);
    let client = super::reference_reads::RefClient::new(&url, tuning);
    // The full EVM re-read includes every held position's value, read from the operator;
    // `positions` is `None` when what the Safe holds is not known. The operator is needed only
    // when there is a position batch to read (`Some(Some(_))`); a Safe holding no accounting
    // position reads nothing operator-gated.
    let full_evm_possible = positions
        .as_ref()
        .is_some_and(|batch| batch.is_none() || operator.is_some());
    let probe = SafeProbe {
        safe,
        module,
        tokens: balances_json
            .map(tokens_from_balances_json)
            .unwrap_or_default(),
        position_values: positions.flatten().map(|mut read| {
            read.caller = operator;
            read
        }),
    };
    let mut core_full = Some(core_full);
    let mut covered: Vec<String> = Vec::new();
    for fact in &facts {
        let agreed = if fact == BACKGROUND_FACT {
            let outcome = spot_check_at(
                configured,
                &url,
                &reference,
                h,
                std::slice::from_ref(&probe),
                tuning,
            )
            .await;
            if let SpotOutcome::Diverged(_) = &outcome {
                record_off_loop(
                    state_dir,
                    chain,
                    safe,
                    Some(&bound),
                    started_at,
                    &outcome,
                    ON_DEMAND_DEADLINE,
                    AGREEMENT_LOCK_WAIT,
                )
                .await;
            }
            outcome == SpotOutcome::Agreed
        } else if fact == EVM_BLOCK_FACT {
            true
        } else if fact == FULL_EVM_REREAD {
            // Only a confirmed comparison of every EVM fact class,
            // held positions' values included, from the operator.
            full_evm_possible
                && match action_check(configured, chain, h, &probe, tuning).await {
                    // The position values must have been answered on both
                    // sides (a read that reverts on both is no answer).
                    Ok(f) if !f.agreed_facts.is_empty() => {
                        probe.position_values.as_ref().is_none_or(|read| {
                            f.answer(module, &read.data).is_some_and(|b| !b.is_empty())
                        })
                    }
                    _ => false,
                }
        } else if fact == FULL_CORE_REREAD {
            match core_full.take() {
                Some(full) => full(reference.clone(), h).await,
                None => false,
            }
        } else if let Some(who) = fact
            .strip_prefix("evm:code:")
            .or_else(|| fact.strip_prefix("core:code:"))
            .and_then(|a| a.parse::<Address>().ok())
        {
            matches!(
                tokio::join!(client.code_at(who, h), code_at(configured, who, h)),
                (Ok(a), Some(b)) if a == b
            )
        } else if let Some((to, data)) = parse_call_fact(fact) {
            let from = (to == module).then_some(operator).flatten();
            // A module read asked without the operator it is gated
            // on answers nothing; it can never clear a fact.
            if to == module && operator.is_none() {
                continue;
            }
            let mut tx = TransactionRequest::default()
                .to(to)
                .input(data.clone().into());
            if let Some(from) = from {
                tx = tx.from(from);
            }
            let (want, got) = tokio::join!(
                client.call(from, to, &data, h),
                bounded_r(|| configured.call(tx.clone()).block(h.into()))
            );
            // Only two successful, well-formed,
            // equal answers agree. "Not present" counts only when both sides
            // say so in such an answer (an empty list, a zero-size position).
            // A revert, an empty `0x` answer, an error or a timeout on either
            // side is no answer, and the fact stays.
            match (side(got), want) {
                (Side::Got(a), Ok(Some(b))) => {
                    use crate::reads::pinned_call::market_answer_is_valid;
                    // A HyperCore read that follows the market is never proof of a difference
                    // (older versions recorded it as one): two valid answers clear it.
                    !a.is_empty()
                        && (a == b
                            || market_fact(fact)
                                && market_answer_is_valid(to, &a)
                                && market_answer_is_valid(to, &b))
                }
                _ => false,
            }
        } else {
            false
        };
        if agreed {
            covered.push(fact.clone());
        }
    }
    if !covered.is_empty() {
        record_sourced_off_loop(
            state_dir,
            chain,
            safe,
            &bound,
            started_at,
            SpotOutcome::Agreed,
            SOURCE_ACTION_FACTS,
            covered.clone(),
        )
        .await;
    }
    let left = pause_facts(state_dir, chain, safe).len();
    Recheck {
        cleared: covered.len(),
        left,
        lifted: left == 0,
        unavailable: None,
    }
}

/// The send-time check for one Safe at the newest-block pin within `deadline` (the pin and
/// the wait for it have their own budget). With `record`, its outcome is recorded as any spot
/// check's is (an agreement lifts this Safe's failed-reading pause; a difference pauses); a
/// connection behind the pin records nothing.
#[allow(clippy::too_many_arguments)]
async fn fresh_pinned_until(
    state_dir: &Path,
    chain: &str,
    configured: &RootProvider,
    safe: Address,
    module: Address,
    balances_json: Option<&str>,
    binding: &str,
    deadline: tokio::time::Instant,
    tuning: super::reference_reads::Tuning,
    record: bool,
) -> FreshCheck {
    let probe = SafeProbe {
        safe,
        module,
        tokens: balances_json
            .map(tokens_from_balances_json)
            .unwrap_or_default(),
        position_values: None,
    };
    let started_at = chrono::Utc::now().timestamp();
    // The pin, and the wait for the connection to serve it, have their own
    // budget (as in `action_check`); the comparison has `deadline`.
    let Some((reference_url, reference, h)) = first_reference_url_head(chain).await else {
        return FreshCheck::Outcome(SpotOutcome::Unverifiable);
    };
    if !configured_reaches(configured, h).await {
        return FreshCheck::Behind;
    }
    let deadline = deadline.max(tokio::time::Instant::now() + ON_DEMAND_DEADLINE);
    let Ok(outcome) = tokio::time::timeout_at(
        deadline,
        spot_check_at(configured, &reference_url, &reference, h, &[probe], tuning),
    )
    .await
    else {
        return FreshCheck::Outcome(SpotOutcome::Unverifiable);
    };
    if record {
        // The lift itself checks, under the records' lock, that
        // this Safe's entry is still a failed-reading pause.
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        let (state_dir, chain, binding, recorded) = (
            state_dir.to_path_buf(),
            chain.to_string(),
            binding.to_string(),
            outcome.clone(),
        );
        let _ = tokio::task::spawn_blocking(move || {
            record_outcome_detailed(
                &state_dir,
                &chain,
                safe,
                Some(&binding),
                started_at,
                &recorded,
                None,
                true,
                SOURCE_BACKGROUND,
                &[],
                left,
                left.min(AGREEMENT_LOCK_WAIT),
            )
        })
        .await;
    }
    FreshCheck::Outcome(outcome)
}

/// The refusal for a connection behind the newest-block pin.
fn connection_behind_error() -> crate::Error {
    #[cfg(feature = "write")]
    {
        crate::Error::PolicyDenied {
            rule: CONNECTION_BEHIND_RULE.into(),
            explanation: CONNECTION_BEHIND.into(),
            remediation: Some(
                "Nothing was sent. Try again in a moment, or use another network connection."
                    .into(),
            ),
        }
    }
    #[cfg(not(feature = "write"))]
    {
        crate::Error::Config(CONNECTION_BEHIND.into())
    }
}

/// Whether a failed reading through the configured connection failed at the network level
/// (HTTP 429 or a rate-limit answer, a timeout, a refused or reset connection, a host that
/// does not resolve) rather than by answering something wrong. Such a failure is not a
/// disagreement and never pauses a network; it can only make the next reading unverifiable.
/// Matching the text errs toward "network": such a failure records nothing.
pub fn reading_failure_is_network(why: &str) -> bool {
    let why = why.to_ascii_lowercase();
    [
        "429",
        "too many requests",
        "rate limit",
        "request limit",
        "limit exceeded",
        "timed out",
        "timeout",
        "deadline has elapsed",
        "connection refused",
        "connection reset",
        "connection closed",
        "error sending request",
        "dns error",
        "failed to lookup address",
        "took longer than",
    ]
    .iter()
    .any(|w| why.contains(w))
}

/// The Safe's reading failed or stalled on the configured
/// connection. When a reference was reachable for this poll's check, that
/// is the configured side misbehaving: pause. With no reference this poll,
/// the last state stands.
pub fn record_reading_failure(
    state_dir: &Path,
    chain: &str,
    safe: Address,
    spot: &SpotOutcome,
    why: &str,
) {
    // A network-level failure is not the configured side
    // misbehaving.
    if *spot == SpotOutcome::Unverifiable || reading_failure_is_network(why) {
        return;
    }
    // The failed read's own words are kept (no URLs),
    // so the refusal's data and health_check can say which read failed.
    record_outcome_detailed(
        state_dir,
        chain,
        safe,
        None,
        chrono::Utc::now().timestamp(),
        &SpotOutcome::Diverged(format!(
            "{UNCONFIRMED}: reading your Safe through it failed"
        )),
        Some(why),
        false,
        SOURCE_BACKGROUND,
        &[],
        ON_DEMAND_DEADLINE,
        AGREEMENT_LOCK_WAIT,
    );
}

/// The live-send gate. A send is refused only while a pause stands on its network (counting
/// only the configured Safes' entries when `configured` is given): a disagreement found by a
/// check, a reading that failed on the configured connection, or an unreadable record.
/// Nothing else: a reference that could not answer does not hold a send back.
pub fn refuse_if_paused_among(
    state_dir: &Path,
    chain: &str,
    configured: Option<&[Address]>,
) -> crate::Result<()> {
    match divergence_record_among(state_dir, chain, configured) {
        Some((sentence, failed_read)) => Err(crate::Error::NetworkPaused {
            sentence,
            failed_read,
        }),
        None => Ok(()),
    }
}

/// The send-time lift's deadline: the per-read cap
/// ([`REFERENCE_READ_TIMEOUT_S`]), not a new number.
pub const ON_DEMAND_DEADLINE: std::time::Duration =
    std::time::Duration::from_secs(REFERENCE_READ_TIMEOUT_S);

/// The live-send gate
/// ([`refuse_if_paused_among`]), and, when the network is paused ONLY
/// because readings of a Safe failed (never a real disagreement), the
/// reference check is run fresh for this Safe at the newest-block pin. An
/// agreeing check clears this Safe's failed-reading pause (when `record`; a
/// simulation only asks whether it would: `record` false records nothing)
/// and the send goes on, any action. A failing check leaves the pause
/// standing (`network_paused`, retry). A disagreement is never cleared this
/// way. `Ok(Some(failed_read))` says a pause was (or would be) cleared, with
/// the failed read's words, for the audit trail.
///
/// With no pause standing the send goes on at once: it never waits on a
/// reference. So does a call that only closes a HyperCore position while
/// nothing but position reads differed; the pause stays for everything else.
#[allow(clippy::too_many_arguments)]
pub async fn confirm_unless_checked_clearing(
    state_dir: &Path,
    chain: &str,
    configured: Option<(&RootProvider, &[String])>,
    safe: Address,
    module: Address,
    balances_json: Option<&str>,
    configured_safes: &[Address],
    tuning: super::reference_reads::Tuning,
    record: bool,
    // The simulated transaction only closes a HyperCore position (`core_perp::only_closes`).
    only_closes: bool,
) -> crate::Result<Option<String>> {
    let check = || refuse_if_paused_among(state_dir, chain, Some(configured_safes));
    match check() {
        Err(crate::Error::NetworkPaused {
            sentence,
            failed_read: Some(failed_read),
        }) if paused_only_by_failed_reads(state_dir, chain, Some(configured_safes)) => {
            let paused = || crate::Error::NetworkPaused {
                sentence: sentence.clone(),
                failed_read: Some(failed_read.clone()),
            };
            let Some((provider, endpoints)) = configured else {
                return Err(paused());
            };
            let bound = binding(endpoints, module);
            // At the newest-block pin (the reference's
            // head, number and hash; the connection must serve that exact
            // block). A connection behind it is never a lift.
            let deadline = tokio::time::Instant::now() + ON_DEMAND_DEADLINE;
            let outcome = match fresh_pinned_until(
                state_dir,
                chain,
                provider,
                safe,
                module,
                balances_json,
                &bound,
                deadline,
                tuning,
                record,
            )
            .await
            {
                FreshCheck::Behind => return Err(connection_behind_error()),
                FreshCheck::Outcome(o) => o,
            };
            if outcome != SpotOutcome::Agreed {
                // Still failing: the pause stands (a disagreement found now
                // is recorded by the check and refuses as one).
                return match check() {
                    Err(e) if record => Err(e),
                    _ => Err(paused()),
                };
            }
            if !record {
                // "ready" only if nothing but this Safe's own
                // failed-reading pause stands on the network.
                if other_safes_paused(state_dir, chain, safe, Some(configured_safes)) {
                    return Err(paused());
                }
                return Ok(Some(failed_read));
            }
            match check() {
                Ok(()) => {
                    tracing::info!(
                        chain,
                        failed_read = %crate::redact::no_urls(&failed_read),
                        "a pause from a failed reading was cleared by a fresh agreeing check at send time"
                    );
                    Ok(Some(failed_read))
                }
                // Another Safe's pause still stands on this network.
                Err(e) => Err(e),
            }
        }
        Ok(()) => {
            first_use_check(
                state_dir,
                chain,
                configured,
                safe,
                module,
                balances_json,
                tuning,
                record,
            )
            .await?;
            check().map(|_| None)
        }
        Err(crate::Error::NetworkPaused { .. })
            if only_closes && paused_only_by_position_reads(state_dir, chain, configured_safes) =>
        {
            first_use_check(
                state_dir,
                chain,
                configured,
                safe,
                module,
                balances_json,
                tuning,
                record,
            )
            .await?;
            // Again: another reason may have been recorded meanwhile.
            match check() {
                Err(_) if paused_only_by_position_reads(state_dir, chain, configured_safes) => {
                    Ok(None)
                }
                now => now.map(|_| None),
            }
        }
        Err(e) => Err(e),
    }
}

/// Connection bindings (this
/// Safe's endpoints and module) the first-use check already ran for in this
/// process, whatever its outcome, so it is not repeated per send.
static FIRST_CHECKED: std::sync::Mutex<Option<std::collections::HashSet<String>>> =
    std::sync::Mutex::new(None);

/// For a connection binding that has NEVER had an agreeing
/// check recorded (a fresh binding, such as right after a connection change),
/// ONE bounded reference check at the newest-block pin, at the first send
/// (or simulation) through it. It refuses only on proof: a difference at the
/// same block (number and hash) is recorded as a disagreement when `record`
/// (the send), which pauses the network, and refused either way. References
/// that are unavailable, slow or busy, or a connection still behind the pin,
/// let it go ahead. The binding is then remembered for this process, and an
/// agreement is recorded on disk (when `record`), so the check is not repeated
/// per send.
#[allow(clippy::too_many_arguments)]
async fn first_use_check(
    state_dir: &Path,
    chain: &str,
    configured: Option<(&RootProvider, &[String])>,
    safe: Address,
    module: Address,
    balances_json: Option<&str>,
    tuning: super::reference_reads::Tuning,
    record: bool,
) -> crate::Result<()> {
    let Some((provider, endpoints)) = configured else {
        return Ok(());
    };
    let bound = binding(endpoints, module);
    let key = format!(
        "{}|{}|{bound}",
        state_dir.display(),
        record_key(chain, safe)
    );
    let seen = |k: &str| {
        FIRST_CHECKED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|m| m.contains(k))
    };
    if seen(&key) {
        return Ok(());
    }
    let agreed_before = load_agreement(state_dir)
        .get(&record_key(chain, safe))
        .map(agreement_of)
        .is_some_and(|(t, b)| t.is_some() && b == Some(bound.as_str()));
    if agreed_before {
        return Ok(());
    }
    let started_at = chrono::Utc::now().timestamp();
    // One bound for the whole check, the pin and the wait included (the
    // per-read cap, not a new number): past it, the send goes ahead.
    let deadline = tokio::time::Instant::now() + ON_DEMAND_DEADLINE;
    let outcome = match tokio::time::timeout_at(
        deadline,
        fresh_pinned_until(
            state_dir,
            chain,
            provider,
            safe,
            module,
            balances_json,
            &bound,
            deadline,
            tuning,
            false,
        ),
    )
    .await
    {
        Ok(FreshCheck::Outcome(o)) => o,
        Ok(FreshCheck::Behind) | Err(_) => SpotOutcome::Unverifiable,
    };
    if let SpotOutcome::Diverged(what) = &outcome {
        tracing::warn!(chain, what = %what, "the first check of a new connection found a difference");
        if record {
            record_off_loop(
                state_dir,
                chain,
                safe,
                Some(&bound),
                started_at,
                &outcome,
                ON_DEMAND_DEADLINE,
                AGREEMENT_LOCK_WAIT,
            )
            .await;
        }
        return Err(crate::Error::NetworkPaused {
            sentence: paused_sentence(what, Some(chrono::Utc::now().timestamp())),
            failed_read: None,
        });
    }
    if record && outcome == SpotOutcome::Agreed {
        record_off_loop(
            state_dir,
            chain,
            safe,
            Some(&bound),
            started_at,
            &outcome,
            ON_DEMAND_DEADLINE,
            AGREEMENT_LOCK_WAIT,
        )
        .await;
    }
    // A simulation's agreement is not saved, so it leaves the
    // check to the send, which saves it; an unavailable result is
    // remembered either way, so it is not repeated per send.
    if record || outcome == SpotOutcome::Unverifiable {
        FIRST_CHECKED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_with(Default::default)
            .insert(key);
    }
    Ok(())
}

/// Whether a pause stands on `chain` for a counted Safe
/// other than `safe` (a send for `safe` cannot lift it).
fn other_safes_paused(
    state_dir: &Path,
    chain: &str,
    safe: Address,
    configured: Option<&[Address]>,
) -> bool {
    let counts = |s: Address| s != safe && configured.is_none_or(|c| c.contains(&s));
    let marker = pause_markers(state_dir, chain).into_iter().any(|m| {
        m.file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| parse_pause_name(n, chain))
            .is_some_and(|(s, _)| counts(s))
    });
    if marker {
        return true;
    }
    let Ok(all) = load_divergence_for_write(state_dir) else {
        return true;
    };
    let prefix = format!("{}:", chain_key(chain));
    let mine = record_key(chain, safe);
    let keys: Option<Vec<String>> =
        configured.map(|c| c.iter().map(|s| record_key(chain, *s)).collect());
    all.keys().any(|k| {
        k.starts_with(&prefix)
            && k != &mine
            && k != &withdrawn_key(chain)
            && keys.as_ref().is_none_or(|keys| keys.contains(k))
    })
}

/// Whether every pause standing on `chain` (for the Safes counted)
/// came from a reading that failed, and at least one does. An unreadable
/// record, or any real disagreement, is not.
fn paused_only_by_failed_reads(
    state_dir: &Path,
    chain: &str,
    configured: Option<&[Address]>,
) -> bool {
    every_pause(state_dir, chain, configured, failed_read_only)
}

/// Whether every pause standing on `chain` for the Safes set up here is about
/// nothing but [`POSITION`](crate::reads::pinned_call::POSITION) reads of
/// those Safes, and at least one is.
fn paused_only_by_position_reads(state_dir: &Path, chain: &str, configured: &[Address]) -> bool {
    use alloy::sol_types::SolValue;
    let position = |fact: &String| {
        fact.starts_with("core:")
            && parse_call_fact(fact).is_some_and(|(to, input)| {
                to == crate::reads::pinned_call::POSITION
                    && <(Address, u32)>::abi_decode(&input)
                        .is_ok_and(|(safe, _)| configured.contains(&safe))
            })
    };
    every_pause(state_dir, chain, Some(configured), |v| {
        v["failed_read"].is_null() && entry_facts_closed(v).iter().all(position)
    })
}

/// Whether a pause stands on `chain` (for the Safes counted) and every one
/// that does fits `test`. An unreadable record fits nothing.
fn every_pause(
    state_dir: &Path,
    chain: &str,
    configured: Option<&[Address]>,
    test: impl Fn(&serde_json::Value) -> bool,
) -> bool {
    let counts = |safe: Address| configured.is_none_or(|c| c.contains(&safe));
    let mut any = false;
    for marker in pause_markers(state_dir, chain) {
        let Some((safe, _)) = marker
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| parse_pause_name(n, chain))
        else {
            continue;
        };
        if !counts(safe) {
            continue;
        }
        let fits = std::fs::read(&marker)
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .is_some_and(|v| test(&v));
        if !fits {
            return false;
        }
        any = true;
    }
    let path = divergence_path(state_dir);
    if path.exists() {
        let Some(all) = std::fs::read(&path).ok().and_then(|b| {
            serde_json::from_slice::<std::collections::BTreeMap<String, serde_json::Value>>(&b).ok()
        }) else {
            return false;
        };
        let prefix = format!("{}:", chain_key(chain));
        let keys: Option<Vec<String>> =
            configured.map(|c| c.iter().map(|s| record_key(chain, *s)).collect());
        for (k, v) in &all {
            if !k.starts_with(&prefix) || keys.as_ref().is_some_and(|keys| !keys.contains(k)) {
                continue;
            }
            if !test(v) {
                return false;
            }
            any = true;
        }
    }
    any
}

/// An entry is a failed-reading pause only while it carries a
/// failed read and nothing but the background check's fact; a failed read
/// merged onto an action-time pause is still that action pause.
fn failed_read_only(v: &serde_json::Value) -> bool {
    v["failed_read"].is_string() && entry_facts_closed(v).iter().all(|f| f == BACKGROUND_FACT)
}

/// The plain refusal while `chain` is diverged, if it is. A record that
/// exists but cannot be read pauses too (fail closed).
pub fn divergence(state_dir: &Path, chain: &str) -> Option<String> {
    divergence_among(state_dir, chain, None)
}

/// [`divergence`] counting only the Safes configured here (`Some`):
/// a record or pause left by a Safe that is no longer set up pauses
/// nothing. `None` counts every record (no list to judge by).
pub fn divergence_among(
    state_dir: &Path,
    chain: &str,
    configured: Option<&[Address]>,
) -> Option<String> {
    divergence_record_among(state_dir, chain, configured).map(|(why, _)| why)
}

/// The error text of the reading whose failure paused
/// `chain` (no URLs), when the pause [`divergence_among`] reports is one.
/// For the refusal's `data` and health_check; the owner sentence stays plain.
pub fn paused_failed_read(
    state_dir: &Path,
    chain: &str,
    configured: Option<&[Address]>,
) -> Option<String> {
    divergence_record_among(state_dir, chain, configured).and_then(|(_, f)| f)
}

/// [`divergence_among`] with the pause's `failed_read`, from the same entry.
pub(crate) fn divergence_record_among(
    state_dir: &Path,
    chain: &str,
    configured: Option<&[Address]>,
) -> Option<(String, Option<String>)> {
    let failed_read = |v: &serde_json::Value| v["failed_read"].as_str().map(crate::redact::no_urls);
    let counts = |safe: Address| configured.is_none_or(|c| c.contains(&safe));
    let keys: Option<Vec<String>> =
        configured.map(|c| c.iter().map(|s| record_key(chain, *s)).collect());
    if let Some(marker) = pause_markers(state_dir, chain).into_iter().find(|p| {
        p.file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| parse_pause_name(n, chain))
            .is_some_and(|(safe, _)| counts(safe))
    }) {
        let v = std::fs::read(&marker)
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
        let what = v
            .as_ref()
            .and_then(|v| v["what"].as_str().map(str::to_string))
            .unwrap_or_else(|| "its record could not be read".into());
        let seen = v.as_ref().and_then(|v| v["since"].as_i64());
        return Some((
            paused_sentence(&what, seen),
            v.as_ref().and_then(failed_read),
        ));
    }
    let path = divergence_path(state_dir);
    if !path.exists() {
        return None;
    }
    let Ok(bytes) = std::fs::read(&path) else {
        return Some((UNREADABLE_RECORD.into(), None));
    };
    let Ok(all) =
        serde_json::from_slice::<std::collections::BTreeMap<String, serde_json::Value>>(&bytes)
    else {
        return Some((UNREADABLE_RECORD.into(), None));
    };
    let prefix = format!("{}:", chain_key(chain));
    all.iter()
        .find(|(k, _)| k.starts_with(&prefix) && keys.as_ref().is_none_or(|keys| keys.contains(k)))
        .map(|(_, v)| {
            (
                paused_sentence(v["what"].as_str().unwrap_or("a value"), v["since"].as_i64()),
                failed_read(v),
            )
        })
}

/// The Safes configured here on `chain`, judged by (network,
/// address): the same address set up on another network doesn't count.
pub fn configured_safe_addresses(
    settings: &crate::settings::Settings,
    chain: &str,
) -> Vec<Address> {
    let id = crate::chain::chain_id_for(chain);
    settings
        .machines
        .values()
        .filter(|c| id.is_some() && crate::chain::chain_id_for(&c.chain) == id)
        .map(|c| c.safe)
        .filter(|a| !a.is_zero())
        .collect()
}

/// Under the records' lock, drop this network's divergence entries and
/// pause files for Safes no longer configured here, so a removed Safe never
/// keeps its network paused. Best effort: a busy or unreadable record is
/// left for the next tick (the send gate already ignores those entries).
pub fn forget_unconfigured(state_dir: &Path, chain: &str, configured: &[Address]) {
    let Some(_lock) = records_lock(state_dir, std::time::Duration::ZERO) else {
        return;
    };
    for path in pause_markers(state_dir, chain) {
        let unconfigured = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| parse_pause_name(n, chain))
            .is_some_and(|(safe, _)| !configured.contains(&safe));
        if unconfigured {
            let _ = std::fs::remove_file(&path);
        }
    }
    let Ok(mut all) = load_divergence_for_write(state_dir) else {
        return;
    };
    let prefix = format!("{}:", chain_key(chain));
    let keep: Vec<String> = configured.iter().map(|s| record_key(chain, *s)).collect();
    let before = all.len();
    all.retain(|k, _| !k.starts_with(&prefix) || keep.contains(k));
    if all.len() != before {
        let _ = crate::perms::write_private(
            &divergence_path(state_dir),
            &serde_json::to_vec_pretty(&all).unwrap_or_default(),
        );
    }
}

/// The agent's next step for a network pause (error data). A
/// pause from a reading that failed may clear on Orbit's next check; a
/// disagreement needs a connection that agrees; an unreadable record needs
/// the file fixed.
pub fn network_paused_next(sentence: &str, from_failed_read: bool) -> &'static str {
    if sentence == UNREADABLE_RECORD {
        "Nothing was sent. Orbit's record of its network checks can't be read. Run \
         recheck_network_pause: it sets that record aside, pauses every network until each is \
         checked, and checks them again at once; what agrees resumes."
    } else if from_failed_read {
        "Nothing was sent. Reading the Safe through your network connection failed; Orbit checks \
         again on its next reading, so simulate again after that. If it keeps happening, use a \
         network connection from a provider you trust."
    } else {
        "Nothing was sent. Your network connection disagreed with Orbit's reference connections. \
         Run recheck_network_pause to check it again now; it lifts by itself once every value \
         agrees. If it keeps disagreeing, change to a network connection from a provider you \
         trust, then simulate again."
    }
}

/// [`divergence`] as a refusal for the live send path.
pub fn refuse_if_diverged(state_dir: &Path, chain: &str) -> crate::Result<()> {
    match divergence(state_dir, chain) {
        Some(why) => Err(crate::Error::Config(why)),
        None => Ok(()),
    }
}

/// An unreadable record of the network checks is never written
/// over, so the pause it causes doesn't lift by itself. Said as it is, with
/// what fixes it.
pub const UNREADABLE_RECORD: &str = "Orbit can't read its saved network checks, so sends on this network are paused until Orbit checks again.";

/// `seen`: when a check last found it (each one that does moves the record's `since`).
fn paused_sentence(what: &str, seen: Option<i64>) -> String {
    let seen = seen
        .and_then(|at| chrono::DateTime::from_timestamp(at, 0))
        .map(|t| t.format(" Last found on %-d %b, %H:%M UTC.").to_string())
        .unwrap_or_default();
    format!(
        "Actions on this network are paused: {what}.{seen} Orbit checks again on its next reading \
         and resumes by itself when they agree. Changing to a network connection from a \
         provider you trust also helps."
    )
}

#[cfg(test)]
#[path = "reference_rpc_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "reference_rotation_tests.rs"]
mod rotation_tests;

#[cfg(test)]
#[path = "reference_pinned_settings_tests.rs"]
mod pinned_settings_tests;

#[cfg(test)]
#[path = "reference_configured_busy_tests.rs"]
mod configured_busy_tests;

#[cfg(test)]
#[path = "reference_on_demand_tests.rs"]
mod on_demand_tests;
