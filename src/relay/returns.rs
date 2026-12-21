//! Orbit's side of the signature return (relay-protocol-v1 §1): which sign
//! links wait for an answer through the relay, and what each wake does.
//!
//! The store is `<state dir>/relay-returns.json` (mode 600), one row per
//! staged question: `{"returns":[{"reference","pending","sent_at"}]}`. A row
//! holds the link secret and Orbit's token, so it never leaves this file and
//! [`PendingReturn`]'s `Debug` redacts both. Every read-change-write holds
//! [`locked`] (this process's mutex, then an advisory `flock` on
//! `relay-returns.lock`); network calls run outside the lock, and the row is
//! written back by its reference afterwards.
//!
//! The relay is only a faster way back. [`attach`] hands back the link
//! unchanged whenever anything fails (no relay set up, passes off, relay
//! down), and the paste path always works. An answer that arrives is still
//! checked exactly as a pasted one (O4) by the caller; the relay could hold
//! anything a link holder wrote.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::client::MAX_ANSWERS;
use super::{Answer, Client, Error, PassCache, PendingReturn, Receipt, Transport};

pub const FILE: &str = "relay-returns.json";
const LOCK_FILE: &str = "relay-returns.lock";

/// The relay and the curator that grants passes, and this install's key for
/// the pass. One per process; the pass cache is shared by every link.
pub struct Setup<T> {
    client: Client<T>,
    orbit_key: String,
    passes: tokio::sync::Mutex<PassCache>,
}

impl<T> std::fmt::Debug for Setup<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Setup")
            .field("orbit_key", &"[redacted]")
            .finish_non_exhaustive()
    }
}

impl<T: Transport> Setup<T> {
    pub fn new(client: Client<T>, orbit_key: impl Into<String>) -> Self {
        Self {
            client,
            orbit_key: orbit_key.into(),
            passes: tokio::sync::Mutex::new(PassCache::default()),
        }
    }

    /// The relay client (the portal opens its own mailboxes with it).
    pub(crate) fn client(&self) -> &Client<T> {
        &self.client
    }

    /// A mailbox pass from the shared cache (one use counted).
    pub(crate) async fn pass(&self, now: u64) -> Result<String, crate::relay::Error> {
        let mut cache = self.passes.lock().await;
        self.client.pass(&mut cache, &self.orbit_key, now).await
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Row {
    /// The staged question's reference (`chat_confirm`).
    reference: String,
    pending: PendingReturn,
    sent_at: u64,
    /// Answers collected at a wake and not yet checked, oldest first. Kept
    /// here so an answer read before Orbit could check it is not lost.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    answers: Vec<Kept>,
}

/// A collected answer as the store keeps it (not yet verified).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Kept {
    seq: u32,
    kind: String,
    signature: String,
    #[serde(default)]
    signer_address: Option<String>,
}

impl From<&Answer> for Kept {
    fn from(a: &Answer) -> Self {
        Self {
            seq: a.seq,
            kind: a.kind.clone(),
            signature: a.signature.clone(),
            signer_address: a.signer_address.clone(),
        }
    }
}

impl From<Kept> for Answer {
    fn from(k: Kept) -> Self {
        Self {
            seq: k.seq,
            kind: k.kind,
            signature: k.signature,
            signer_address: k.signer_address,
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Store {
    #[serde(default)]
    returns: Vec<Row>,
}

fn path(state_dir: &Path) -> PathBuf {
    state_dir.join(FILE)
}

static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// One read-change-write under the in-process mutex and an advisory `flock`
/// on `<state dir>/relay-returns.lock`. Waits up to 5 s.
fn locked<T>(state_dir: &Path, f: impl FnOnce() -> std::io::Result<T>) -> std::io::Result<T> {
    let _in_process = LOCK.lock().unwrap_or_else(|p| p.into_inner());
    std::fs::create_dir_all(state_dir)?;
    let lock_path = state_dir.join(LOCK_FILE);
    let started = std::time::Instant::now();
    let _across_processes = loop {
        let mut opts = std::fs::OpenOptions::new();
        opts.create(true).truncate(false).read(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            opts.mode(0o600);
        }
        match crate::file_lock::ExclusiveFileLock::try_lock(opts.open(&lock_path)?)? {
            Some(lock) => break lock,
            None if started.elapsed() < std::time::Duration::from_secs(5) => {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            None => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WouldBlock,
                    "the signature returns are being saved by another Orbit process",
                ));
            }
        }
    };
    f()
}

fn invalid(e: impl std::fmt::Display) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string())
}

/// A missing file is an empty store; a damaged one is an error, never
/// rewritten (its rows hold secrets for links still out there).
fn read(state_dir: &Path) -> std::io::Result<Store> {
    match std::fs::read(path(state_dir)) {
        Ok(b) => serde_json::from_slice(&b).map_err(invalid),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Store::default()),
        Err(e) => Err(e),
    }
}

fn write(state_dir: &Path, store: &Store) -> std::io::Result<()> {
    let target = path(state_dir);
    let tmp = target.with_extension(format!("json.{}.tmp", std::process::id()));
    let bytes = serde_json::to_vec_pretty(store).map_err(invalid)?;
    {
        use std::io::Write;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let written = opts.open(&tmp).and_then(|mut f| {
            f.write_all(&bytes)?;
            f.sync_all()
        });
        if let Err(e) = written {
            // The partial copy holds the link keys: never leave it behind.
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
    }
    std::fs::rename(&tmp, target).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// Change the row for `reference` (or drop it when `f` returns `None`).
/// A row that is gone already stays gone.
fn update_row(
    state_dir: &Path,
    reference: &str,
    f: impl FnOnce(Row) -> Option<Row>,
) -> std::io::Result<()> {
    locked(state_dir, || {
        let mut store = read(state_dir)?;
        let Some(i) = store.returns.iter().position(|r| r.reference == reference) else {
            return Ok(());
        };
        let row = store.returns.remove(i);
        if let Some(row) = f(row) {
            store.returns.insert(i, row);
        }
        write(state_dir, &store)
    })
}

/// Add newly read answers to a row: only seqs past its cursor, each seq
/// once, and never more than a mailbox can hold.
fn keep(row: &mut Row, answers: &[Answer]) {
    let from = row.pending.after;
    for a in answers {
        if a.seq > from && !row.answers.iter().any(|k| k.seq == a.seq) {
            row.answers.push(Kept::from(a));
        }
    }
    row.answers.sort_by_key(|k| k.seq);
    row.answers.truncate(MAX_ANSWERS as usize);
}

/// Split `https://…/sign#v=…` into the page and the fragment with its `#`.
fn split_link(link: &str) -> Option<(&str, &str)> {
    let at = link.find('#')?;
    Some((&link[..at], &link[at..]))
}

/// Add the return to a sign link: open a mailbox for it and append `&r=`.
/// Any failure (no relay set up, no pass, relay down, a link this protocol
/// doesn't carry) hands back `link` unchanged, so the owner pastes as today.
/// `reference` is the staged question; asking again for the same reference
/// replaces its earlier return.
pub async fn attach<T: Transport>(
    setup: Option<&Setup<T>>,
    state_dir: &Path,
    reference: &str,
    link: &str,
    expires_at: u64,
    now: u64,
) -> String {
    match try_attach(setup, state_dir, reference, link, expires_at, now).await {
        Ok(with_r) => with_r,
        Err(_) => link.to_string(),
    }
}

async fn try_attach<T: Transport>(
    setup: Option<&Setup<T>>,
    state_dir: &Path,
    reference: &str,
    link: &str,
    expires_at: u64,
    now: u64,
) -> Result<String, Error> {
    let setup = setup.ok_or(Error::PassesOff)?;
    let (page, fragment) = split_link(link).ok_or(Error::Url)?;
    let (pending, with_r) = PendingReturn::new(fragment, expires_at, now)?;
    let pass = {
        let mut cache = setup.passes.lock().await;
        setup.client.pass(&mut cache, &setup.orbit_key, now).await?
    };
    setup.client.open(&pending, &pass, now).await?;
    let row = Row {
        reference: reference.to_string(),
        pending,
        sent_at: now,
        answers: Vec::new(),
    };
    // A store that can't be written means no return: the mailbox lapses on
    // its own at expiry, and the owner pastes.
    locked(state_dir, || {
        let mut store = read(state_dir)?;
        store.returns.retain(|r| r.reference != reference);
        store.returns.push(row);
        write(state_dir, &store)
    })
    .map_err(|e| Error::Unreachable(format!("store: {e}")))?;
    Ok(format!("{page}{with_r}"))
}

/// Where one return stands, for the owner page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// Waiting for the page; since when.
    Sent { at: u64 },
    /// An answer came back and Orbit sent its receipt; when.
    Received { at: u64 },
}

/// Where the return for `reference` stands, if it has one.
pub fn status(state_dir: &Path, reference: &str) -> std::io::Result<Option<Status>> {
    let store = locked(state_dir, || read(state_dir))?;
    Ok(store
        .returns
        .iter()
        .find(|r| r.reference == reference)
        .map(|r| match r.pending.receipt_at {
            Some(at) => Status::Received { at },
            None => Status::Sent { at: r.sent_at },
        }))
}

/// Answers that came back for one staged question, in the order the page
/// wrote them. None of them is verified yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Arrived {
    pub reference: String,
    pub answers: Vec<Answer>,
}

/// One wake: read every open return's new answers, close mailboxes whose
/// receipt wait is over, and drop returns that expired or that the relay no
/// longer has. Hands back what arrived; the caller verifies each answer as
/// a paste and then calls [`settle`] once per reference. A relay that can't
/// be reached leaves every row as it was, for the next wake.
pub async fn collect<T: Transport>(
    setup: &Setup<T>,
    state_dir: &Path,
    now: u64,
) -> std::io::Result<Vec<Arrived>> {
    let rows = locked(state_dir, || read(state_dir))?.returns;
    let mut arrived = Vec::new();
    for mut row in rows {
        let reference = row.reference.clone();
        if row.pending.receipt_at.is_some() {
            // Answered: only the delete is left, 3 minutes after the receipt.
            match setup.client.close(&row.pending, now).await {
                Ok(()) => update_row(state_dir, &reference, |_| None)?,
                // Too early, or the relay is down: the next wake tries again.
                Err(_) if !row.pending.is_expired(now) => {}
                // Past expiry the relay drops it on its own.
                Err(_) => update_row(state_dir, &reference, |_| None)?,
            }
            continue;
        }
        match setup.client.collect(&mut row.pending, now).await {
            Ok(got) => {
                // Never silent: an answer that came back and was not accepted is said, with why
                // (codes only; the reference is shortened, nothing of the answer is logged).
                for r in &got.refused {
                    tracing::warn!(
                        reference = %reference.chars().take(8).collect::<String>(),
                        seq = ?r.seq,
                        reason = r.reason,
                        "An answer came back from the signing page and was not accepted"
                    );
                }
                let after = row.pending.after;
                if got.gone {
                    update_row(state_dir, &reference, |_| None)?;
                } else {
                    // The answers are kept with the cursor in one write, so
                    // moving past them never loses them.
                    update_row(state_dir, &reference, |mut r| {
                        if r.pending.after < after {
                            keep(&mut r, &got.answers);
                        }
                        r.pending.after = r.pending.after.max(after);
                        Some(r)
                    })?;
                }
                if !got.answers.is_empty() {
                    arrived.push(Arrived {
                        reference,
                        answers: got.answers,
                    });
                }
            }
            Err(Error::Expired) => update_row(state_dir, &reference, |_| None)?,
            Err(_) => {}
        }
    }
    Ok(arrived)
}

/// Tell the page how its answer went (`received`, or `refused: <code>`) and
/// start the 3-minute wait before the mailbox is deleted. The receipt is
/// final: the page shows it, and a later answer goes by paste.
pub async fn settle<T: Transport>(
    setup: &Setup<T>,
    state_dir: &Path,
    reference: &str,
    receipt: &Receipt,
    now: u64,
) -> std::io::Result<()> {
    let row = locked(state_dir, || read(state_dir))?
        .returns
        .into_iter()
        .find(|r| r.reference == reference);
    let Some(mut row) = row else {
        return Ok(());
    };
    match setup
        .client
        .write_receipt(&mut row.pending, receipt, now)
        .await
    {
        Ok(()) => {
            let at = row.pending.receipt_at;
            update_row(state_dir, reference, |mut r| {
                r.pending.receipt_at = at;
                r.answers.clear();
                Some(r)
            })
        }
        Err(Error::Expired) => update_row(state_dir, reference, |_| None),
        // Relay down: the page falls back to "paste it in chat" and the row
        // lapses at expiry. The answer was decided here, so it is not
        // offered again.
        Err(_) => update_row(state_dir, reference, |mut r| {
            r.answers.clear();
            Some(r)
        }),
    }
}

/// The oldest kept answer for `reference` that is not yet settled, for
/// Orbit to check exactly as a pasted signature. Nothing is removed: a
/// [`settle`] or [`forget`] ends the return.
pub fn returned(state_dir: &Path, reference: &str) -> std::io::Result<Option<Answer>> {
    let store = locked(state_dir, || read(state_dir))?;
    Ok(store
        .returns
        .into_iter()
        .find(|r| r.reference == reference && r.pending.receipt_at.is_none())
        .and_then(|r| r.answers.into_iter().next())
        .map(Answer::from))
}

/// Drop one kept answer (refused when checked), so the next one, if any,
/// is checked in its turn. Junk written first cannot end the return before
/// the owner's own answer is looked at.
pub fn drop_answer(state_dir: &Path, reference: &str, seq: u32) -> std::io::Result<()> {
    update_row(state_dir, reference, |mut r| {
        r.answers.retain(|k| k.seq != seq);
        Some(r)
    })
}

/// The newest return whose reference starts with `prefix`, and where it
/// stands: one question asked several times (a proposal shown again) has
/// one row per showing.
pub fn latest(state_dir: &Path, prefix: &str) -> std::io::Result<Option<(String, Status)>> {
    let store = locked(state_dir, || read(state_dir))?;
    Ok(store
        .returns
        .iter()
        .filter(|r| r.reference.starts_with(prefix))
        .max_by_key(|r| r.sent_at)
        .map(|r| {
            let status = match r.pending.receipt_at {
                Some(at) => Status::Received { at },
                None => Status::Sent { at: r.sent_at },
            };
            (r.reference.clone(), status)
        }))
}

/// References starting with `prefix` that hold answers not yet settled.
pub fn waiting(state_dir: &Path, prefix: &str) -> std::io::Result<Vec<String>> {
    let store = locked(state_dir, || read(state_dir))?;
    Ok(store
        .returns
        .into_iter()
        .filter(|r| {
            r.reference.starts_with(prefix)
                && r.pending.receipt_at.is_none()
                && !r.answers.is_empty()
        })
        .map(|r| r.reference)
        .collect())
}

/// Whether any return is open: a wake with none skips the relay.
pub fn any_open(state_dir: &Path) -> bool {
    path(state_dir).exists()
        && locked(state_dir, || read(state_dir)).is_ok_and(|s| !s.returns.is_empty())
}

/// Forget the return for `reference` (the question was answered by paste,
/// or asked again). The mailbox lapses at its expiry.
pub fn forget(state_dir: &Path, reference: &str) -> std::io::Result<()> {
    update_row(state_dir, reference, |_| None)
}

#[cfg(test)]
#[path = "returns_tests.rs"]
mod tests;

/// What the sign page would write back for `reference`'s request, signed
/// `signature`: for tests that drive a return through the fake relay.
#[cfg(test)]
pub fn page_answer_body(state_dir: &Path, reference: &str, signature: &str) -> Vec<u8> {
    let row = read(state_dir)
        .unwrap()
        .returns
        .into_iter()
        .find(|r| r.reference == reference)
        .unwrap();
    format!(
        r#"{{"v":1,"kind":"{}","request_hash":"{}","signature":"{signature}","signer_address":null}}"#,
        row.pending.kind, row.pending.request_hash
    )
    .into_bytes()
}
