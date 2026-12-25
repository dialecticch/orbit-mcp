//! The transactions that create a wallet (Safe), each saved before it can leave.
//!
//! The wallet's address follows from the approval wallets, the threshold and the agent's key. While
//! a creation may still arrive, the answers it was made from stay as they are, also after a restart.
//! The same answers always go on: a repeat creates at the same address, so only one can succeed.
//!
//! The signer the setup runs with is wrapped ([`wallet`]): a call to the Safe factory is signed only
//! inside [`expecting`], and its signature is handed on only once hash and number are saved.
//!
//! One that the network plainly refused doesn't hold the answers: other ones may follow, but only
//! with the same transaction number, so at most one of the two can succeed.
use std::path::{Path, PathBuf};
use std::time::Duration;

use alloy::consensus::SignableTransaction;
use alloy::network::{EthereumWallet, TxSigner};
use alloy::primitives::{Address, B256, Signature};
use alloy::providers::Provider;
use serde::{Deserialize, Serialize};

use super::{deploy::SafeSeed, reference_rpc, runner::StopKind};

const OTHER_NUMBER: &str = "an earlier creation of another wallet could still go through beside this one, so no transaction was sent";
const NOT_SAVED: &str = "the wallet's creation couldn't be saved first, so no transaction was sent";

/// For the person, while an earlier creation may still arrive; and the code beside it. `now`: the
/// approval keys chosen since.
pub(crate) fn still_open(first: &Sent, now: &[Address]) -> String {
    let what = first.what_changed(now);
    format!(
        "Orbit has already sent the transaction that creates your wallet. Continue setup with the approval {what} you chose first. Nothing was changed. You can change the {what} in the Safe app once setup is done."
    )
}
pub(crate) const STILL_OPEN_CODE: &str = "wallet_creation_open";
/// The same when it couldn't be checked.
pub(crate) const UNCHECKED: &str = "Orbit couldn't check whether the wallet it started to create has arrived, so nothing was changed. Try again in a moment.";
pub(crate) const UNCHECKED_CODE: &str = "wallet_creation_unchecked";
const HELP: &str = "If you can't use those keys, ask for help in the Discord linked on the Orbit website. It's public: never post recovery phrases, private keys, sign links or access codes there.";

/// One the network had refused went through after all, and other approval keys were chosen since.
/// Names the first ones, so the person can choose them again. `only_one`: no other creation can
/// succeed any more.
fn arrived(first: &Sent, only_one: bool, now: &[Address]) -> String {
    let what = first.what_changed(now);
    let second = if only_one {
        "Orbit didn't create a second one. "
    } else {
        ""
    };
    format!(
        "The wallet Orbit started to create first exists after all, with the approval {what} you chose first. {second}To use it, choose those {what} again: {} of {}. {HELP}",
        first.threshold,
        first.keys().join(", ")
    )
}

/// One creation that was signed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Sent {
    /// The address it creates the wallet at.
    pub safe: Address,
    pub owners: Vec<Address>,
    pub threshold: u64,
    pub operator: Address,
    pub nonce: u64,
    pub hash: B256,
    /// The network plainly didn't accept it.
    #[serde(default)]
    pub refused: bool,
}

impl Sent {
    pub(crate) fn has_answers(&self, owners: &[Address], threshold: u64) -> bool {
        self.owners == owners && self.threshold == threshold
    }

    /// The approval keys, as they are shown.
    pub(crate) fn keys(&self) -> Vec<String> {
        self.owners.iter().map(|a| a.to_checksum(None)).collect()
    }

    /// "keys" when `now` are other approval keys, "settings" when only their number to approve or
    /// their order is another.
    fn what_changed(&self, now: &[Address]) -> &'static str {
        let set = |keys: &[Address]| {
            keys.iter()
                .copied()
                .collect::<std::collections::BTreeSet<_>>()
        };
        if set(&self.owners) == set(now) {
            "settings"
        } else {
            "keys"
        }
    }
}

/// What the next call to the Safe factory creates.
#[derive(Clone, Debug)]
struct Expected {
    chain_id: u64,
    safe: Address,
    owners: Vec<Address>,
    threshold: u64,
    /// The hash whose signature was handed on, and where it is saved.
    released: std::sync::Arc<std::sync::OnceLock<(PathBuf, B256)>>,
}

tokio::task_local! {
    static EXPECTED: Expected;
}

/// Runs `send`, inside which a call to the Safe factory creates the wallet of `seed` at `safe`. A
/// plain refusal by the network is noted; without that note the creation counts as sent.
pub(crate) async fn expecting<T, E: std::fmt::Display>(
    chain_id: u64,
    safe: Address,
    seed: &SafeSeed,
    send: impl std::future::Future<Output = Result<T, E>>,
) -> Result<T, E> {
    let released = std::sync::Arc::<std::sync::OnceLock<(PathBuf, B256)>>::default();
    let expected = Expected {
        chain_id,
        safe,
        owners: seed.owners.clone(),
        threshold: seed.threshold,
        released: released.clone(),
    };
    let sent = EXPECTED.scope(expected, send).await;
    if let (Err(e), Some((state, hash))) = (&sent, released.get())
        && super::setup_send::plainly_refused(&e.to_string())
        && let Err(e) = note_refused(state, chain_id, *hash)
    {
        tracing::warn!(error = %e, "a refused wallet creation could not be noted");
    }
    sent
}

fn note_refused(state: &Path, chain_id: u64, hash: B256) -> Result<(), String> {
    let mut all = load(state, chain_id)?;
    for sent in all.iter_mut().filter(|s| s.hash == hash) {
        sent.refused = true;
    }
    save(state, chain_id, &all)
}

fn path(state: &Path, chain_id: u64) -> PathBuf {
    state
        .join("wallet-creations")
        .join(format!("{chain_id}.json"))
}

/// Every saved creation on the network. One that can't be read is an error, never "none".
fn load(state: &Path, chain_id: u64) -> Result<Vec<Sent>, String> {
    let path = path(state, chain_id);
    match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
        Err(_) => Err("the saved wallet creations can't be read".into()),
        Ok(_) => serde_json::from_slice(&crate::watchdog_config::read(&path)?)
            .map_err(|_| "the saved wallet creations can't be read".into()),
    }
}

fn save(state: &Path, chain_id: u64, all: &[Sent]) -> Result<(), String> {
    let bytes = serde_json::to_vec(all).map_err(|_| NOT_SAVED)?;
    crate::watchdog_config::save(&path(state, chain_id), &bytes)
}

struct SavesCreation {
    wallet: EthereumWallet,
    operator: Address,
    state: PathBuf,
}

/// `wallet` for a setup run: it hands on no creation of a wallet that isn't saved.
pub fn wallet(wallet: &EthereumWallet, operator: Address, state: &Path) -> EthereumWallet {
    EthereumWallet::new(SavesCreation {
        wallet: wallet.clone(),
        operator,
        state: state.to_path_buf(),
    })
}

#[async_trait::async_trait]
impl TxSigner<Signature> for SavesCreation {
    fn address(&self) -> Address {
        self.operator
    }

    async fn sign_transaction(
        &self,
        tx: &mut dyn SignableTransaction<Signature>,
    ) -> alloy::signers::Result<Signature> {
        let refuse = |why: &str| alloy::signers::Error::message(why);
        let signer = self
            .wallet
            .signer_by_address(self.operator)
            .ok_or_else(|| refuse("Orbit's signer is not available"))?;
        if tx.kind().to() != Some(&super::deploy::SAFE_PROXY_FACTORY) {
            return signer.sign_transaction(tx).await;
        }
        let expected = EXPECTED
            .try_with(Clone::clone)
            .map_err(|_| refuse(NOT_SAVED))?;
        if tx.chain_id() != Some(expected.chain_id) {
            return Err(refuse("the transaction is for another network"));
        }
        let mut all = load(&self.state, expected.chain_id).map_err(|_| refuse(NOT_SAVED))?;
        // Beside another wallet's creation only one with the same number: at most one succeeds.
        let excluded = |s: &Sent| {
            s.safe == expected.safe
                || (s.refused && s.operator == self.operator && s.nonce == tx.nonce())
        };
        if !all.iter().all(excluded) {
            return Err(refuse(OTHER_NUMBER));
        }
        let signature = signer.sign_transaction(tx).await?;
        let hash =
            crate::writes::signed_hash::hash_of(tx, signature).ok_or_else(|| refuse(NOT_SAVED))?;
        all.push(Sent {
            safe: expected.safe,
            owners: expected.owners,
            threshold: expected.threshold,
            operator: self.operator,
            nonce: tx.nonce(),
            hash,
            refused: false,
        });
        save(&self.state, expected.chain_id, &all).map_err(|_| refuse(NOT_SAVED))?;
        let _ = expected.released.set((self.state.clone(), hash));
        Ok(signature)
    }
}

/// What the saved creations with other answers mean for a new one.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Others {
    /// None stands in the way.
    None,
    /// This one may still arrive.
    MayArrive(Sent),
    /// This one, which the network had refused, arrived after all and isn't the wallet setup
    /// recorded. `only_one`: every other saved creation has its number, so none can succeed.
    Arrived { first: Sent, only_one: bool },
}

/// Looks at every saved creation that `same` doesn't name. An error means that it isn't known.
/// Without such a one nothing is read from the network. One that is settled is dropped. `recorded`:
/// the wallet setup already has on this network.
pub(crate) async fn others(
    state: &Path,
    chain: &str,
    chain_id: u64,
    provider: Option<&impl Provider>,
    recorded: Option<Address>,
    same: impl Fn(&Sent) -> bool,
) -> Result<Others, String> {
    let all = load(state, chain_id)?;
    let (mut left, mut found, count) = (vec![], Others::None, all.len());
    for sent in all.iter().cloned() {
        if same(&sent) {
            left.push(sent);
            continue;
        }
        let provider = provider.ok_or("no connection to the network")?;
        match stands(provider, chain, chain_id, &sent).await? {
            Stands::Gone => continue,
            // From here on the wallet's address decides (`predicted_safe::money_may_be_there`).
            Stands::Created if !sent.refused || recorded == Some(sent.safe) => continue,
            Stands::Created if found == Others::None => {
                let dead = |s: &Sent| s.operator == sent.operator && s.nonce == sent.nonce;
                found = Others::Arrived {
                    first: sent.clone(),
                    only_one: all.iter().all(dead),
                };
            }
            Stands::Created | Stands::Unused => {}
            Stands::MayArrive => found = Others::MayArrive(sent.clone()),
        }
        left.push(sent);
    }
    if left.len() < count && save(state, chain_id, &left).is_err() {
        tracing::warn!("a settled wallet creation could not be dropped");
    }
    Ok(found)
}

/// Why no wallet may be created from `seed` now, with the lines for the run's report.
pub(crate) async fn stop_before_creating(
    store: &super::quick_setup::Store,
    chain: &str,
    chain_id: u64,
    reader: &impl Provider,
    seed: &SafeSeed,
) -> Option<(StopKind, Vec<String>)> {
    let recorded = store
        .get(chain, super::quick_setup::QuickSetupState::SafeDeployed)
        .ok()
        .flatten()
        .and_then(|r| r.actual);
    let same =
        |s: &Sent| s.has_answers(&seed.owners, seed.threshold) && s.operator == seed.operator;
    match others(
        store.state_dir(),
        chain,
        chain_id,
        Some(reader),
        recorded,
        same,
    )
    .await
    {
        Ok(Others::None) => None,
        Ok(Others::MayArrive(first)) => {
            Some((StopKind::Wait, vec![still_open(&first, &seed.owners)]))
        }
        Ok(Others::Arrived { first, only_one }) => {
            let words = arrived(&first, only_one, &seed.owners);
            Some((StopKind::NeedsPerson, vec![words]))
        }
        Err(e) => Some((
            StopKind::Wait,
            vec![super::executor::unanswered_read(&e), UNCHECKED.into()],
        )),
    }
}

/// Where a saved creation stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stands {
    MayArrive,
    /// The network refused it, doesn't know it, and its number is unused. It could still be sent
    /// again, so the next creation has to use the same number.
    Unused,
    /// It can't arrive any more.
    Gone,
    /// It created its wallet, in a final block.
    Created,
}

/// Where `sent` stands, when the sending connection and one of Orbit's reference connections agree.
async fn stands(
    provider: &impl Provider,
    chain: &str,
    chain_id: u64,
    sent: &Sent,
) -> Result<Stands, String> {
    let here = stands_on(provider, chain_id, sent).await?;
    if here == Stands::MayArrive {
        return Ok(here);
    }
    let limit = Duration::from_secs(reference_rpc::REFERENCE_READ_TIMEOUT_S);
    for url in reference_rpc::endpoints(chain) {
        let Ok(node) = crate::chain::provider_from_endpoints(&[url], "reference") else {
            continue;
        };
        if let Ok(Ok(there)) = tokio::time::timeout(limit, stands_on(&node, chain_id, sent)).await {
            return Ok(if there == here {
                here
            } else {
                Stands::MayArrive
            });
        }
    }
    Err("no second connection answered".into())
}

/// [`stands`] on one connection. The counts are read first: a creation mined between the reads then
/// shows its receipt.
async fn stands_on(provider: &impl Provider, chain_id: u64, sent: &Sent) -> Result<Stands, String> {
    let unread = |_| "the network couldn't be read".to_string();
    if provider.get_chain_id().await.map_err(unread)? != chain_id {
        return Err("the connection answers for another network".into());
    }
    let newest = || async { provider.get_transaction_count(sent.operator).await };
    let last = match provider
        .get_transaction_count(sent.operator)
        .finalized()
        .await
    {
        // A network without final blocks has only its newest one to go by.
        Err(e)
            if e.as_error_resp()
                .is_some_and(|r| crate::bridges::absence::BRIDGE_NO_FINALITY.contains(&r.code)) =>
        {
            newest().await
        }
        read => read,
    }
    .map_err(unread)?;
    let used_for_good = last > sent.nonce;
    let unused = sent.refused && newest().await.map_err(unread)? <= sent.nonce;
    let receipt = provider
        .get_transaction_receipt(sent.hash)
        .await
        .map_err(unread)?
        .filter(|r| r.block_hash.is_some());
    let unknown = unused
        && receipt.is_none()
        && provider
            .raw_request::<_, Option<serde_json::Value>>(
                "eth_getTransactionByHash".into(),
                (sent.hash,),
            )
            .await
            .map_err(unread)?
            .is_none();
    let wallet_there = !provider
        .get_code_at(sent.safe)
        .await
        .map_err(unread)?
        .is_empty();
    Ok(match receipt.map(|r| r.status()) {
        Some(false) if used_for_good => Stands::Gone,
        Some(true) if !wallet_there => {
            return Err("the wallet's creation went through, but it doesn't show yet".into());
        }
        Some(true) if used_for_good => Stands::Created,
        None if used_for_good && !wallet_there => Stands::Gone,
        None if unknown && !wallet_there => Stands::Unused,
        _ => Stands::MayArrive,
    })
}
