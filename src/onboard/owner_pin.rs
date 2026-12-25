//! The owner set and threshold each Safe was set up with, pinned from evidence the agent cannot
//! choose.
//!
//! Every owner signature is checked against the pinned set, and the live set must equal the pin
//! before anything is checked at all, so a connection the agent can change cannot make a wallet it
//! holds look like an owner.
//!
//! A pin comes from:
//!
//! 1. The quick-setup receipts: the ownership transfer Orbit performed records the signers and
//!    threshold it handed the Safe to (the add-a-network flow records the same answers for the new
//!    chain).
//! 2. A stored pin (`<state_dir>/owner-pins/<chain_id>-<safe>.json`), written only from Orbit's
//!    compiled-in reference connections ([`super::reference_rpc`]), never from the connection the
//!    agent can change: a first record needs two references to agree (or one reference plus a
//!    signature from one of the wallets it reports), and replacing a record needs a signature from a
//!    wallet in the record being replaced.
//!
//! No pin means no activation. A store that cannot be read is a refusal, never "no pin".

use alloy::primitives::Address;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use super::quick_setup::{QuickSetupState, Store};

/// How a pin was recorded. Shown to nobody.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PinSource {
    /// Read when the owner-signed setup batch was finalized.
    SetupBatch,
    /// Confirmed by the owner on the owner page.
    OwnerPage,
    /// Read from Orbit's reference connections, which agreed.
    Reference,
    /// Derived from the quick-setup ownership receipts (never stored).
    QuickSetupReceipt,
}

/// The owners and threshold a Safe is expected to have.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnerPin {
    pub chain_id: u64,
    pub safe: Address,
    /// Sorted and unique, so comparison is order-independent.
    pub owners: Vec<Address>,
    pub threshold: u64,
    pub source: PinSource,
    pub recorded_at: i64,
}

impl OwnerPin {
    /// A pin over `owners` (any order) at `threshold`. Refuses a set no Safe
    /// can hold, so a malformed read can never become the trusted answer.
    pub fn new(
        chain_id: u64,
        safe: Address,
        owners: &[Address],
        threshold: u64,
        source: PinSource,
    ) -> Result<Self, String> {
        let sorted = normalized(owners);
        if sorted.is_empty()
            || sorted.len() != owners.len()
            || sorted.iter().any(|a| a.is_zero())
            || threshold == 0
            || threshold > sorted.len() as u64
        {
            return Err("the Safe's wallets and approvals needed do not form a valid set".into());
        }
        Ok(Self {
            chain_id,
            safe,
            owners: sorted,
            threshold,
            source,
            recorded_at: chrono::Utc::now().timestamp(),
        })
    }

    /// Whether a live read agrees with this pin: same wallets (any order),
    /// same threshold.
    pub fn matches(&self, owners: &[Address], threshold: u64) -> bool {
        normalized(owners) == self.owners
            && owners.len() == self.owners.len()
            && threshold == self.threshold
    }
}

fn normalized(owners: &[Address]) -> Vec<Address> {
    let mut v = owners.to_vec();
    v.sort();
    v.dedup();
    v
}

fn dir(state_dir: &Path) -> PathBuf {
    state_dir.join("owner-pins")
}

/// Where the pin for `safe` on `chain_id` lives.
pub fn path(state_dir: &Path, chain_id: u64, safe: Address) -> PathBuf {
    dir(state_dir).join(format!("{chain_id}-{safe:x}.json"))
}

/// The stored pin. A file that exists but does not parse, or that names a
/// different Safe, is an error: it must never read as "no pin".
pub fn load(state_dir: &Path, chain_id: u64, safe: Address) -> Result<Option<OwnerPin>, String> {
    let p = path(state_dir, chain_id, safe);
    let bytes = match std::fs::read(&p) {
        Ok(b) => {
            // A record written at the umask is made private when it is read. Best effort: the
            // record is read either way.
            let _ = crate::perms::harden_dir(&dir(state_dir));
            let _ = crate::perms::harden_file(&p);
            b
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("Orbit could not read the wallets recorded for this Safe".into()),
    };
    let pin: OwnerPin = serde_json::from_slice(&bytes)
        .map_err(|_| "The wallets recorded for this Safe could not be read".to_string())?;
    if pin.chain_id != chain_id || pin.safe != safe {
        return Err("The wallets recorded for this Safe belong to another Safe".into());
    }
    OwnerPin::new(
        pin.chain_id,
        pin.safe,
        &pin.owners,
        pin.threshold,
        pin.source,
    )
    .map_err(|_| "The wallets recorded for this Safe are not a valid set".to_string())?;
    Ok(Some(pin))
}

/// Written like the rest of the state, 0600 in a 0700 directory, atomically
/// ([`crate::perms::write_private`]).
fn write(state_dir: &Path, pin: &OwnerPin) -> Result<(), String> {
    let target = path(state_dir, pin.chain_id, pin.safe);
    let body = serde_json::to_vec_pretty(pin).map_err(|e| format!("owner pin store: {e}"))?;
    crate::perms::write_private(&target, &body).map_err(|e| format!("owner pin store: {e}"))
}

/// Whether the owners of this Safe were confirmed with a signature by one of them: a stored record
/// that says so, or finished setup receipts. A record read from the reference connections doesn't.
pub fn confirmed_by_signature(
    state_dir: &Path,
    configured_chain: &str,
    chain_id: u64,
    safe: Address,
) -> Result<bool, String> {
    let signed = load(state_dir, chain_id, safe)?.is_some_and(|pin| {
        matches!(
            pin.source,
            PinSource::OwnerPage | PinSource::QuickSetupReceipt | PinSource::SetupBatch
        )
    });
    let key = quick_setup_chain_key(configured_chain);
    Ok(signed || from_quick_setup(state_dir, &key, chain_id, safe)?.is_some())
}

/// Write a first record. Refuses when any trusted evidence (a stored pin or the quick-setup
/// receipts) already exists: that is a replacement and needs [`replace_with_signer`]. The caller
/// must have read `pin` from reference connections, never from the configured one.
pub fn save_first(state_dir: &Path, quick_setup_chain: &str, pin: &OwnerPin) -> Result<(), String> {
    if trusted(state_dir, quick_setup_chain, pin.chain_id, pin.safe)?.is_some() {
        return Err(
            "This Safe already has recorded wallets; replacing them needs a signature from one \
             of them"
                .into(),
        );
    }
    write(state_dir, pin)
}

/// Replace the record with `new`, given a signer the caller verified over [`replace_message`] for
/// exactly this replacement. Refuses unless the signer is one of the wallets in the record being
/// replaced.
pub fn replace_with_signer(
    state_dir: &Path,
    quick_setup_chain: &str,
    new: &OwnerPin,
    verified_signer: Address,
) -> Result<(), String> {
    let Some(current) = trusted(state_dir, quick_setup_chain, new.chain_id, new.safe)? else {
        return Err("There is no record to replace".into());
    };
    if !current.owners.contains(&verified_signer) {
        return Err("Only a wallet that controls this Safe on record can change the record".into());
    }
    write(state_dir, new)
}

/// The nonce that binds a replacement signature to the record it replaces:
/// once the record changes, an old signature no longer matches.
pub fn record_nonce(current: Option<&OwnerPin>) -> String {
    match current {
        None => "none".into(),
        Some(p) => {
            let mut owners: Vec<String> = p.owners.iter().map(|a| format!("{a:?}")).collect();
            owners.sort();
            format!(
                "{:?}",
                alloy::primitives::keccak256(format!("{}|{}", owners.join(","), p.threshold))
            )
        }
    }
}

/// The exact message an owner signs to record (or replace the record of) the
/// wallets that control a Safe. Its own domain: never interchangeable with a
/// mandate signature.
pub fn replace_message(
    chain_id: u64,
    safe: Address,
    owners: &[Address],
    threshold: u64,
    current: Option<&OwnerPin>,
) -> String {
    let owners: Vec<String> = normalized(owners)
        .iter()
        .map(|a| format!("{a:?}"))
        .collect();
    format!(
        "makinaX Safe wallets record\nchain_id: {chain_id}\nsafe: {safe:?}\nwallets: {}\napprovals: {threshold}\nreplaces: {}",
        owners.join(","),
        record_nonce(current)
    )
}

/// The quick-setup ownership receipts for `safe`, as a pin. Only when the
/// deployment receipt names this exact Safe: chain-keyed receipts cannot
/// speak for an imported or different Safe. Receipts that disagree with each
/// other are an error, not a guess.
pub fn from_quick_setup(
    state_dir: &Path,
    quick_setup_chain: &str,
    chain_id: u64,
    safe: Address,
) -> Result<Option<OwnerPin>, String> {
    let store = Store::new(state_dir.join("quick-setup"));
    let get = |state| {
        store
            .get(quick_setup_chain, state)
            .map_err(|_| "Orbit could not read this Safe's setup record".to_string())
    };
    let deployed = get(QuickSetupState::SafeDeployed)?;
    if deployed.and_then(|r| r.actual) != Some(safe) {
        return Ok(None);
    }
    let Some(transferred) =
        get(QuickSetupState::OwnershipTransferred)?.and_then(|r| r.expected_owners)
    else {
        return Ok(None);
    };
    if let Some(inputs) = get(QuickSetupState::CollectInputs)?.and_then(|r| r.inputs)
        && (normalized(&inputs.signers) != normalized(&transferred.signers)
            || inputs.threshold != transferred.threshold)
    {
        return Err("This Safe's setup records disagree about its wallets".into());
    }
    OwnerPin::new(
        chain_id,
        safe,
        &transferred.signers,
        transferred.threshold,
        PinSource::QuickSetupReceipt,
    )
    .map(Some)
}

/// The trusted pin for `safe`: the stored one, else the quick-setup receipts.
pub fn trusted(
    state_dir: &Path,
    quick_setup_chain: &str,
    chain_id: u64,
    safe: Address,
) -> Result<Option<OwnerPin>, String> {
    if let Some(pin) = load(state_dir, chain_id, safe)? {
        return Ok(Some(pin));
    }
    // Receipts are read once. The first time they are trusted they become the stored record, so a
    // later change to the setup answers (which an agent tool can write) can never move or break it.
    // Receipts that disagree are not evidence: fall back to the reference connections.
    match from_quick_setup(state_dir, quick_setup_chain, chain_id, safe) {
        Ok(Some(pin)) => {
            if let Err(e) = write(state_dir, &pin) {
                tracing::warn!(error = %e, "owner record from setup receipts not stored; still used");
            }
            Ok(Some(pin))
        }
        Ok(None) => Ok(None),
        Err(e) => {
            tracing::warn!(error = %e, "setup receipts are not usable as an owner record; using reference connections");
            Ok(None)
        }
    }
}

/// The record the owner page may replace. Like [`trusted`], but a stored record that cannot be read
/// is `None` here, so the owner always has a way out (the replacement then needs the reference
/// connections plus a signature, as a first record does).
pub fn replaceable(
    state_dir: &Path,
    quick_setup_chain: &str,
    chain_id: u64,
    safe: Address,
) -> Option<OwnerPin> {
    match load(state_dir, chain_id, safe) {
        Ok(Some(pin)) => Some(pin),
        Ok(None) => trusted(state_dir, quick_setup_chain, chain_id, safe)
            .ok()
            .flatten(),
        Err(_) => None,
    }
}

/// Write a record over one that could not be read. Only for the owner page,
/// after reference agreement and a signature from a wallet the references
/// report.
pub fn replace_unreadable(state_dir: &Path, pin: &OwnerPin) -> Result<(), String> {
    match load(state_dir, pin.chain_id, pin.safe) {
        Err(_) => write(state_dir, pin),
        Ok(_) => Err("The record is readable; replacing it needs a recorded wallet".into()),
    }
}

/// On a chain whose Safe was already handed to its wallets, the setup answers may not name
/// different wallets or approvals. `None` when the change is allowed (no hand-over yet, or the same
/// set).
pub fn inputs_change_refusal(
    state_dir: &Path,
    quick_setup_chain: &str,
    signers: &[Address],
    threshold: u64,
) -> Option<&'static str> {
    let store = Store::new(state_dir.join("quick-setup"));
    let handed_over = match store.get(quick_setup_chain, QuickSetupState::OwnershipTransferred) {
        Ok(r) => r.and_then(|r| r.expected_owners),
        Err(_) => return Some(INPUTS_LOCKED),
    };
    match handed_over {
        Some(e) if normalized(&e.signers) != normalized(signers) || e.threshold != threshold => {
            Some(INPUTS_LOCKED)
        }
        _ => None,
    }
}

const INPUTS_LOCKED: &str = "The Safe on this network is already set up, so the wallets \
     that control it cannot be changed here. Once setup is finished, change them in the Safe \
     app; Orbit then asks you to confirm the new wallets, in chat with a signing link or on the \
     owner page. Before setup is finished, the wallets that control it must stay the ones \
     chosen at the start. Nothing was changed.";

/// The key quick-setup receipts are stored under for a configured chain.
pub fn quick_setup_chain_key(configured_chain: &str) -> String {
    crate::kit_chain::network_by_key(configured_chain)
        .map(|n| n.key.to_string())
        .unwrap_or_else(|| configured_chain.to_string())
}

/// The owner step every refusal names. Plain words, one place.
pub const CONFIRM_ON_OWNER_PAGE: &str = "Confirm the approval keys that now control your wallet, \
     signing once with one of them: ask your agent for a signing link, or on your owner page go \
     to Settings, then Wallet, and press \
     \"Confirm these approval keys\". Then try again.";

/// The way out for a connected wallet Orbit can't confirm as the user's (`configure_safe` with
/// `disconnect`). The user decides: only they know whether the wallet is theirs.
pub fn way_out(wallet: &str) -> String {
    format!(
        "If {wallet} isn't yours, ask your agent to take it out of Orbit on this device; the wallet \
         itself stays as it is."
    )
}

/// Why a Safe's owners cannot be trusted right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PinVerdict {
    /// Nothing recorded for this Safe yet.
    NotRecorded,
    /// The same, for a connected wallet that can be taken out of Orbit again.
    NotRecordedUnconfirmed,
    /// The chain shows different wallets or approvals than were recorded.
    Changed,
    /// The record itself could not be read.
    Unreadable(String),
}

impl PinVerdict {
    /// The plain sentence for an owner or agent.
    pub fn sentence(&self, safe_name: &str) -> String {
        match self {
            PinVerdict::NotRecorded => format!(
                "Orbit has no confirmed record of the approval keys that control {safe_name}, a Safe \
                 smart wallet that you control, and could not confirm them from its own \
                 reference connections just now, so it cannot go ahead. Try again in a few \
                 minutes, or: {CONFIRM_ON_OWNER_PAGE}"
            ),
            PinVerdict::NotRecordedUnconfirmed => format!(
                "{} {}",
                PinVerdict::NotRecorded.sentence(safe_name),
                way_out("this wallet")
            ),
            PinVerdict::Changed => format!(
                "The approval keys that control {safe_name}, a Safe smart wallet that you control, are \
                 not the ones Orbit has on record, so it did not go ahead. If you \
                 changed them yourself, confirm the new ones. {CONFIRM_ON_OWNER_PAGE}"
            ),
            PinVerdict::Unreadable(why) => format!("{why}. {CONFIRM_ON_OWNER_PAGE}"),
        }
    }
    /// The stable code an agent or page can switch on.
    pub fn code(&self) -> &'static str {
        match self {
            PinVerdict::NotRecorded | PinVerdict::NotRecordedUnconfirmed => "owners_not_confirmed",
            PinVerdict::Changed => "owners_changed_since_setup",
            PinVerdict::Unreadable(_) => "owners_record_unreadable",
        }
    }
}

/// Judge a live read against the trusted pin. Returns the pinned owners when
/// they agree — the set every signature is then checked against.
pub fn judge(
    pin: Result<Option<OwnerPin>, String>,
    live_owners: &[Address],
    live_threshold: u64,
) -> Result<Vec<Address>, PinVerdict> {
    let pin = pin.map_err(PinVerdict::Unreadable)?;
    let Some(pin) = pin else {
        return Err(PinVerdict::NotRecorded);
    };
    if !pin.matches(live_owners, live_threshold) {
        return Err(PinVerdict::Changed);
    }
    Ok(pin.owners)
}

/// One consistent read of `getOwners` and `getThreshold` at the same block.
pub async fn read_live(
    provider: &crate::chain::RootProvider,
    safe: Address,
) -> Result<(Vec<Address>, u64), String> {
    use alloy::providers::Provider as _;
    let block = provider
        .get_block_number()
        .await
        .map_err(|e| format!("block: {e}"))?;
    read_at(provider, safe, block).await
}

/// [`read_live`] at a block the caller already pinned.
pub async fn read_at(
    provider: &crate::chain::RootProvider,
    safe: Address,
    block: u64,
) -> Result<(Vec<Address>, u64), String> {
    let wallet = crate::chain::module::ISafe::new(safe, provider);
    let owners_call = wallet.getOwners().block(block.into());
    let threshold_call = wallet.getThreshold().block(block.into());
    let (owners, threshold) = tokio::join!(owners_call.call(), threshold_call.call());
    let owners = owners.map_err(|e| format!("getOwners: {e}"))?;
    let threshold = threshold.map_err(|e| format!("getThreshold: {e}"))?;
    let threshold = u64::try_from(threshold).map_err(|_| "threshold out of range".to_string())?;
    Ok((owners, threshold))
}

#[cfg(test)]
#[path = "owner_pin_tests.rs"]
mod tests;
