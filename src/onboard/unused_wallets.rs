//! Set aside old wallets that were never used, so a setup whose saved agent wallet Orbit
//! cannot unlock can start fresh from the owner page.
//!
//! Offered only when EVERY saved wallet in the state keystore directory
//! (`operator.json`, plus `guardian.json` when present) was never used:
//! - zero native balance, zero transactions (pending included), and zero
//!   USDC and WETH (the tokens Orbit itself names for the network) on EVERY
//!   network Orbit has configured;
//! - no configured Safe names it as its agent wallet or guardian, and no
//!   configured Safe has finished its first setup.
//!
//! A read that fails is not a zero: it means Orbit could not confirm, and
//! nothing is offered.
//!
//! Setting aside MOVES the checked key files, with their password files when
//! present, into `set-aside/<UTC timestamp>/` under the state directory.
//! Nothing is ever deleted, and the files can be moved back. The click is an
//! owner-page action only (never an agent tool), re-checks everything under a
//! lock, and never trusts the page's earlier read.

use std::collections::BTreeSet;
use std::future::Future;
use std::path::{Path, PathBuf};

use alloy::primitives::{Address, U256};

/// The saved wallets this applies to, in order. The operator is required; the
/// guardian is included when its key file is present.
pub const ROLES: [&str; 2] = ["operator", "guardian"];

/// One saved wallet, named by its public address.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SavedWallet {
    pub role: &'static str,
    pub address: Address,
}

/// What one network says about one wallet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Usage {
    /// Native balance.
    pub balance: U256,
    /// Transactions sent, counting ones not yet mined.
    pub nonce: u64,
    /// USDC and WETH held, where Orbit names them for the network. A gasless
    /// USDC payment never moves the nonce, so funds are checked too.
    pub tokens: U256,
}

impl Usage {
    pub fn never_used(self) -> bool {
        self.balance.is_zero() && self.nonce == 0 && self.tokens.is_zero()
    }
}

/// What Orbit's own configuration says about the wallets, read before any
/// network: a wallet a configured Safe names is in use, and so is every
/// wallet once a configured Safe finished its first setup.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Bindings {
    /// Every `operator_address` / `guardian_address` a configured Safe names.
    pub named: BTreeSet<Address>,
    /// A configured Safe finished its first setup, or its setup record could
    /// not be read (fail closed).
    pub setup_finished: bool,
}

impl Bindings {
    fn bind(&self, wallets: &[SavedWallet]) -> bool {
        self.setup_finished || wallets.iter().any(|w| self.named.contains(&w.address))
    }
}

/// The answer, in the three cases the owner can be told apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Every wallet read zero everywhere and no Safe is bound to them.
    NeverUsed,
    /// A network shows funds or a transaction, or a configured Safe uses one.
    Used,
    /// A read failed, a wallet's address could not be confirmed, or no
    /// network is configured: Orbit cannot confirm the wallets were never used.
    Unconfirmed,
}

/// The owner's words for each answer. Relayed as is.
pub const OFFER: &str = "The wallets saved on this computer were never used, so you can set them \
     aside and start fresh with a new agent wallet. Nothing is deleted: the old files are kept \
     and can be moved back.";
pub const USED: &str = "A wallet saved on this computer has been used, so it can’t be set aside \
     here. Restore its password file from your backup, or ask your agent for help.";
pub const UNCONFIRMED: &str = "Orbit couldn’t confirm the wallets saved on this computer were \
     never used, so it won’t set them aside. Check your connection and try again, or restore the \
     password file from your backup.";

/// Where the files go, in owner words. The exact path rides in the answer's
/// `folder` field for the agent and support, never on the owner's screen.
pub const KEPT_WHERE: &str =
    "a dated “set-aside” folder inside Orbit’s folder on the computer Orbit runs on";

pub fn message(verdict: Verdict) -> &'static str {
    match verdict {
        Verdict::NeverUsed => OFFER,
        Verdict::Used => USED,
        Verdict::Unconfirmed => UNCONFIRMED,
    }
}

/// The address a key file records, verified by decrypting it when its
/// password file is present (as the recovery export does). Without a password
/// file the recorded address is all there is — the locked agent wallet's case.
fn wallet_address(dir: &Path, role: &str) -> Result<Address, String> {
    let file = dir.join(format!("{role}.json"));
    let recorded = crate::settings::keystore_recorded_address(&file)
        .ok_or_else(|| format!("the {role} wallet has no readable address"))?;
    let pass = dir.join(format!("{role}.pass"));
    if pass.is_file() {
        let passphrase = std::fs::read_to_string(&pass)
            .map_err(|_| format!("the {role} password file could not be read"))?;
        let signer =
            alloy::signers::local::PrivateKeySigner::decrypt_keystore(&file, passphrase.trim())
                .map_err(|_| format!("the {role} wallet could not be opened with its password"))?;
        if signer.address() != recorded {
            return Err(format!(
                "the {role} wallet's address does not match its key"
            ));
        }
    }
    Ok(recorded)
}

/// The saved wallets in `state_dir/keystore`. `Ok(None)` when no operator key
/// is saved. A wallet whose address cannot be confirmed is `Err`: it cannot be
/// checked, so nothing may be offered for it.
pub fn saved_wallets(state_dir: &Path) -> Result<Option<Vec<SavedWallet>>, String> {
    let dir = state_dir.join("keystore");
    let mut wallets = Vec::new();
    for role in ROLES {
        let present = dir
            .join(format!("{role}.json"))
            .try_exists()
            .map_err(|_| format!("the {role} wallet file could not be inspected"))?;
        if !present {
            if role == "operator" {
                return Ok(None);
            }
            continue;
        }
        wallets.push(SavedWallet {
            role,
            address: wallet_address(&dir, role)?,
        });
    }
    Ok(Some(wallets))
}

/// [`saved_wallets`] off the async runtime: opening a guardian with its
/// password runs scrypt, which takes about a second.
pub async fn saved_wallets_blocking(state_dir: &Path) -> Result<Option<Vec<SavedWallet>>, String> {
    let dir = state_dir.to_path_buf();
    tokio::task::spawn_blocking(move || saved_wallets(&dir))
        .await
        .map_err(|_| "the saved wallets could not be read".to_string())?
}

/// The pure decision over every (network, wallet) read.
pub fn verdict(networks: usize, reads: &[Result<Usage, String>]) -> Verdict {
    if networks == 0 || reads.is_empty() {
        return Verdict::Unconfirmed;
    }
    if reads.iter().any(|r| matches!(r, Ok(u) if !u.never_used())) {
        return Verdict::Used;
    }
    if reads.iter().any(Result::is_err) {
        return Verdict::Unconfirmed;
    }
    Verdict::NeverUsed
}

/// The full check: the saved wallets, then every network for each.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub verdict: Verdict,
    pub wallets: Vec<SavedWallet>,
    pub networks: Vec<String>,
}

/// Reads every wallet on every network through `read`. `None` when no
/// operator key is saved. A wallet a configured Safe uses is `Used` before
/// any network is asked.
pub async fn check<R, F>(
    state_dir: &Path,
    networks: &[String],
    bindings: &Bindings,
    read: R,
) -> Option<Check>
where
    R: Fn(String, Address) -> F,
    F: Future<Output = Result<Usage, String>>,
{
    let wallets = match saved_wallets_blocking(state_dir).await {
        Ok(Some(w)) => w,
        Ok(None) => return None,
        Err(_) => {
            return Some(Check {
                verdict: Verdict::Unconfirmed,
                wallets: Vec::new(),
                networks: networks.to_vec(),
            });
        }
    };
    if bindings.bind(&wallets) {
        return Some(Check {
            verdict: Verdict::Used,
            wallets,
            networks: networks.to_vec(),
        });
    }
    let mut reads = Vec::new();
    for network in networks {
        for w in &wallets {
            reads.push(read(network.clone(), w.address).await);
        }
    }
    Some(Check {
        verdict: verdict(networks.len(), &reads),
        wallets,
        networks: networks.to_vec(),
    })
}

/// Where the files went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetAside {
    pub folder: PathBuf,
    pub files: Vec<String>,
}

/// Why a click did not set anything aside.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// Orbit can use the saved wallet, or none is saved.
    NotLocked,
    /// Another set-aside is running.
    Busy,
    Used,
    Unconfirmed,
    /// Review LOW 3: the wallets saved here are no longer the ones the owner signed for.
    Changed,
    /// The move failed and every file moved so far was put back.
    Move(String),
    /// The move failed AND some files could not be put back. They are in
    /// `folder`, never deleted; `failed` names each restore that failed.
    Stranded {
        folder: PathBuf,
        moved: Vec<String>,
        failed: Vec<String>,
    },
}

impl Refusal {
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotLocked => "wallet_not_locked",
            Self::Busy => "set_aside_busy",
            Self::Used => "wallets_used",
            Self::Unconfirmed => "wallets_unconfirmed",
            Self::Changed => "confirmation_changed",
            Self::Move(_) => "set_aside_failed",
            Self::Stranded { .. } => "set_aside_incomplete",
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::NotLocked => "Orbit can use your agent’s saved wallet, or there is none, so \
                 there is nothing to set aside."
                .into(),
            Self::Busy => {
                "Orbit is already setting these wallets aside. Check again in a moment.".into()
            }
            Self::Used => USED.into(),
            Self::Unconfirmed => UNCONFIRMED.into(),
            Self::Changed => "The wallets saved here changed since you were asked, so that \
                 signature no longer fits. Nothing was set aside. Try again."
                .into(),
            Self::Move(_) => "Orbit couldn’t move the old wallet files, so nothing changed. \
                 Try again, or ask your agent for help."
                .into(),
            Self::Stranded { .. } => format!(
                "Orbit couldn’t finish setting the old wallets aside, and couldn’t put every file \
                 back. Nothing was deleted: your wallet files are in {KEPT_WHERE}. Ask your agent \
                 to help move them back."
            ),
        }
    }
}

/// The success sentence, in plain words. The heading already says the
/// wallets are set aside, so this says where and what comes next.
pub const DONE: &str = "The old files are kept in a dated “set-aside” folder inside Orbit’s \
     folder on the computer Orbit runs on, and can be moved back. Next, create your agent’s new \
     wallet.";

/// How files leave and come back. Real file operations in production; a
/// test injects failures.
pub trait FileOps: Sync {
    /// Move into the fresh set-aside folder (the destination never exists).
    fn move_in(&self, from: &Path, to: &Path) -> std::io::Result<()>;
    /// Put a file back WITHOUT replacing one that appeared at its old path.
    fn put_back(&self, from: &Path, to: &Path) -> std::io::Result<()>;
}

pub struct RealFiles;

impl FileOps for RealFiles {
    fn move_in(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        std::fs::rename(from, to)
    }

    fn put_back(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        // A hard link fails when `to` exists, so nothing is ever replaced;
        // the set-aside copy is unlinked only once the old path holds it.
        std::fs::hard_link(from, to)?;
        std::fs::remove_file(from)
    }
}

/// The files a set-aside moves: each CHECKED wallet's key file and its
/// password file when present. Names only, relative to the keystore dir.
fn files_for(keystore: &Path, wallets: &[SavedWallet]) -> Vec<String> {
    let mut files = Vec::new();
    for w in wallets {
        files.push(format!("{}.json", w.role));
        let pass = format!("{}.pass", w.role);
        if keystore.join(&pass).is_file() {
            files.push(pass);
        }
    }
    files
}

/// A fresh, dated folder under `state_dir/set-aside`, never an existing one.
fn new_folder(state_dir: &Path, now: chrono::DateTime<chrono::Utc>) -> std::io::Result<PathBuf> {
    use std::os::unix::fs::DirBuilderExt;
    let base = state_dir.join("set-aside");
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&base)?;
    let stamp = now.format("%Y%m%dT%H%M%SZ").to_string();
    for n in 1..100 {
        let name = if n == 1 {
            stamp.clone()
        } else {
            format!("{stamp}-{n}")
        };
        let leaf = base.join(name);
        match std::fs::DirBuilder::new().mode(0o700).create(&leaf) {
            Ok(()) => return Ok(leaf),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other("no free set-aside folder name"))
}

/// Moves the checked wallets' files into a new dated folder. Nothing is
/// deleted: on a failed move every file already moved is put back, and a
/// restore that fails is reported, never hidden.
pub fn move_aside(
    state_dir: &Path,
    wallets: &[SavedWallet],
    now: chrono::DateTime<chrono::Utc>,
    ops: &dyn FileOps,
) -> Result<SetAside, Refusal> {
    let keystore = state_dir.join("keystore");
    let files = files_for(&keystore, wallets);
    if wallets.is_empty() {
        return Err(Refusal::NotLocked);
    }
    let folder =
        new_folder(state_dir, now).map_err(|e| Refusal::Move(format!("set-aside folder: {e}")))?;
    let mut moved: Vec<&String> = Vec::new();
    for name in &files {
        if let Err(e) = ops.move_in(&keystore.join(name), &folder.join(name)) {
            let mut failed = Vec::new();
            for back in moved.iter().rev() {
                if let Err(re) = ops.put_back(&folder.join(back), &keystore.join(back)) {
                    failed.push(format!("{back}: {re}"));
                }
            }
            if failed.is_empty() {
                let _ = std::fs::remove_dir(&folder);
                return Err(Refusal::Move(format!("moving {name}: {e}")));
            }
            return Err(Refusal::Stranded {
                folder,
                moved: moved.iter().map(|s| (*s).clone()).collect(),
                failed,
            });
        }
        moved.push(name);
    }
    Ok(SetAside { folder, files })
}

fn lock(state_dir: &Path) -> Result<crate::file_lock::ExclusiveFileLock, Refusal> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(state_dir.join("set-aside.lock"))
        .map_err(|e| Refusal::Move(format!("set-aside lock: {e}")))?;
    match crate::file_lock::ExclusiveFileLock::try_lock(file) {
        Ok(Some(lock)) => Ok(lock),
        Ok(None) => Err(Refusal::Busy),
        Err(e) => Err(Refusal::Move(format!("set-aside lock: {e}"))),
    }
}

/// The click: under the lock, confirm the wallet is still one Orbit cannot
/// unlock, re-read the configuration and every network, and move exactly the
/// wallets that were checked, only when every one was never used.
#[allow(clippy::too_many_arguments)]
pub async fn set_aside_if_never_used<B, L, R, F>(
    state_dir: &Path,
    networks: &[String],
    bindings: B,
    still_locked: L,
    read: R,
    now: chrono::DateTime<chrono::Utc>,
    ops: &dyn FileOps,
) -> Result<(Check, SetAside), Refusal>
where
    B: FnOnce() -> Bindings,
    L: FnOnce() -> bool,
    R: Fn(String, Address) -> F,
    F: Future<Output = Result<Usage, String>>,
{
    set_aside_as_signed(
        state_dir,
        networks,
        bindings,
        still_locked,
        || true,
        read,
        now,
        ops,
    )
    .await
}

/// [`set_aside_if_never_used`], first checking under the lock that the wallets saved here are
/// still the ones the owner signed for (`still_signed`, review LOW 3). `Changed`: nothing moved.
#[allow(clippy::too_many_arguments)]
pub async fn set_aside_as_signed<B, L, S, R, F>(
    state_dir: &Path,
    networks: &[String],
    bindings: B,
    still_locked: L,
    still_signed: S,
    read: R,
    now: chrono::DateTime<chrono::Utc>,
    ops: &dyn FileOps,
) -> Result<(Check, SetAside), Refusal>
where
    B: FnOnce() -> Bindings,
    L: FnOnce() -> bool,
    S: FnOnce() -> bool,
    R: Fn(String, Address) -> F,
    F: Future<Output = Result<Usage, String>>,
{
    let _lock = lock(state_dir)?;
    if !still_signed() {
        return Err(Refusal::Changed);
    }
    if !still_locked() {
        return Err(Refusal::NotLocked);
    }
    // Read under the lock: a Safe configured since the page's read is seen.
    let bindings = bindings();
    let Some(check) = check(state_dir, networks, &bindings, read).await else {
        return Err(Refusal::NotLocked);
    };
    match check.verdict {
        Verdict::NeverUsed => {}
        Verdict::Used => return Err(Refusal::Used),
        Verdict::Unconfirmed => return Err(Refusal::Unconfirmed),
    }
    // The files must still be the wallets just checked.
    if saved_wallets_blocking(state_dir)
        .await
        .ok()
        .flatten()
        .as_ref()
        != Some(&check.wallets)
    {
        return Err(Refusal::Unconfirmed);
    }
    let done = move_aside(state_dir, &check.wallets, now, ops)?;
    Ok((check, done))
}

#[cfg(test)]
#[path = "unused_wallets_tests.rs"]
mod tests;
