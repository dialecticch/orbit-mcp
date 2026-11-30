//! The curator can rotate the key that signs its feed without anyone
//! reinstalling.
//!
//! An installed manifest declares one `feed.signer_pubkey`. The curator can
//! publish a **key rotation statement**, signed by the same manifest key
//! (`curator.pubkey`) that signed the installed manifest:
//!
//! ```json
//! { "schema_version": "1",
//!   "curator": { "id": "<curator id>", "pubkey": "<manifest key>" },
//!   "from": "<feed key being succeeded>",
//!   "to": "<new feed key>",
//!   "from_retired_at": 1767225600,          // optional, unix seconds
//!   "signature": "0x…" }                     // EIP-191 over
//!                                            // "makina-data-feed/1/key-rotation\n" + JCS(minus signature)
//! ```
//!
//! The feed carries these in a top-level `key_rotations` list on `/v1/feed`
//! and `/v1/status`. The transport is not trusted: a statement counts only
//! when it recovers to the installed manifest's own curator key, so a feed
//! can never nominate its own verifying key.
//!
//! The rules, all fail-closed:
//!
//! - **Anchored.** The signer must be the installed manifest's
//!   `curator.pubkey`, and the statement must name that same curator id and
//!   key. Nothing else signs a rotation; in particular no feed key does.
//! - **Scoped by chain of keys.** A package trusts its declared feed key and
//!   every key reachable from it through accepted statements (`from` → `to`).
//!   A statement about a key the package never used changes nothing for it.
//! - **Overlap, then retirement.** Old and new keys both verify until the
//!   old key's `from_retired_at`; from that moment on its signatures are
//!   refused. The curator may switch and roll back freely in between.
//! - **Retirement only moves earlier.** For one key the earliest retirement
//!   any accepted statement names wins, and a retired key never comes back:
//!   a replayed older statement, or a newer one with a later date, cannot
//!   bring it back (rollback protection).
//! - **Persisted, re-verified.** Accepted statements are kept in the state
//!   directory (`feed-keys.json`) as the signed statements themselves and
//!   re-verified when read back, so the file is a cache of signed facts, not
//!   an authority, and a restart cannot forget a retirement.
//! - **Strict.** An unknown field, another schema major, a zero key or a
//!   statement that rotates a key to itself is refused.
//!
//! Generic: nothing here knows any curator. The only trust anchor is the
//! manifest key Orbit already trusts for the installed package.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use alloy::primitives::{Address, Signature};
use serde::Deserialize;

/// The signing domain of a key rotation statement. Distinct from the feed's
/// payload domains and from the manifest and catalog domains, so a signature
/// made for any of those can never be replayed as a rotation.
pub const DOMAIN_KEY_ROTATION: &str = "makina-data-feed/1/key-rotation";

/// The statement schema major Orbit reads.
pub const SUPPORTED_ROTATION_MAJOR: &str = "1";

/// The file the accepted statements persist to, under the state directory.
pub const FILE: &str = "feed-keys.json";

/// Resource bound, not a product threshold: the most rotation edges
/// (`from` → `to` pairs) kept for one curator key; storage keeps one
/// statement per edge (the one with the earliest retirement). It bounds what
/// a flood of validly-signed statements can make Orbit store and walk. At the
/// cap a NEW edge is refused (a key not accepted fails closed: its feed reads
/// as unverified); a statement that only tightens the retirement of a known
/// edge is still accepted, because it adds nothing.
pub const MAX_EDGES_PER_ANCHOR: usize = 32;

/// Resource bound, not a product threshold: the most `key_rotations`
/// entries read from one response. A server needs to serve at most one
/// statement per edge of a chain, so the same number as
/// [`MAX_EDGES_PER_ANCHOR`]; anything past it is ignored with a warning,
/// which bounds the signature recoveries one response can cost.
pub const MAX_ROTATIONS_PER_RESPONSE: usize = MAX_EDGES_PER_ANCHOR;

/// secp256k1 order / 2: a canonical (low-s) signature has `s` at most this.
const SECP256K1_HALF_ORDER: [u8; 32] = [
    0x7f, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0x5d, 0x57, 0x6e, 0x73, 0x57, 0xa4, 0x50, 0x1d, 0xdf, 0xe9, 0x2f, 0x46, 0x68, 0x1b, 0x20, 0xa0,
];

/// The one accepted signature encoding: optional single `0x`, then exactly
/// 130 lowercase hex characters (r ‖ s ‖ v), `v` 27 or 28, low `s`.
fn canonical_signature(sig_hex: &str) -> std::result::Result<Signature, Refusal> {
    let hex = sig_hex.strip_prefix("0x").unwrap_or(sig_hex);
    if hex.len() != 130
        || !hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(Refusal::NonCanonicalSignature);
    }
    let bytes = alloy::hex::decode(hex).map_err(|_| Refusal::NonCanonicalSignature)?;
    if !matches!(bytes[64], 27 | 28) || bytes[32..64] > SECP256K1_HALF_ORDER[..] {
        return Err(Refusal::NonCanonicalSignature);
    }
    Signature::try_from(bytes.as_slice()).map_err(|_| Refusal::NonCanonicalSignature)
}

/// What a rotation must be signed by: the installed manifest's curator.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Anchor {
    pub curator_id: String,
    /// The manifest key (`curator.pubkey`) that signed the installed manifest.
    pub manifest_key: Address,
}

impl Anchor {
    pub fn new(curator_id: &str, manifest_key: Address) -> Self {
        Self {
            curator_id: curator_id.to_string(),
            manifest_key,
        }
    }
}

/// One verified rotation statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rotation {
    // Identity is the signed content (`from`, `to`, `from_retired_at` under
    // one anchor), never `raw`: see [`Rotation::tightens`].
    pub from: Address,
    pub to: Address,
    pub from_retired_at: Option<i64>,
    /// The signed statement as received, kept so it can be persisted and
    /// verified again when read back.
    pub raw: serde_json::Value,
}

/// Why a statement was refused. Internal words for logs and the audit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Malformed,
    Signature,
    NotThisCurator,
    Schema,
    BadKeys,
    /// Not `0x` + 130 lowercase hex, `v` not 27/28, or high `s`: one
    /// statement has exactly one accepted encoding.
    NonCanonicalSignature,
    /// Beyond [`MAX_ROTATIONS_PER_RESPONSE`] or [`MAX_EDGES_PER_ANCHOR`].
    OverCap,
}

impl Refusal {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Malformed => "malformed statement",
            Self::Signature => "not signed by the curator key that signed the installed manifest",
            Self::NotThisCurator => "names another curator or curator key",
            Self::Schema => "unsupported statement schema",
            Self::BadKeys => "zero key, or a key rotated to itself",
            Self::NonCanonicalSignature => "signature not in canonical form",
            Self::OverCap => "over the statement limit",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CuratorRef {
    id: String,
    pubkey: Address,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wire {
    schema_version: String,
    curator: CuratorRef,
    from: Address,
    to: Address,
    #[serde(default)]
    from_retired_at: Option<i64>,
}

/// Verify one statement against `anchor`. The signature is checked first,
/// over the exact bytes received, before anything in it is believed.
pub fn verify_rotation(
    raw: &serde_json::Value,
    anchor: &Anchor,
) -> std::result::Result<Rotation, Refusal> {
    let jcs = super::canonical(raw).ok_or(Refusal::Malformed)?;
    let sig_hex = raw
        .get("signature")
        .and_then(|v| v.as_str())
        .ok_or(Refusal::Malformed)?;
    let sig = canonical_signature(sig_hex)?;
    let message = format!("{DOMAIN_KEY_ROTATION}\n{jcs}");
    match sig.recover_address_from_msg(message.as_bytes()) {
        Ok(a) if a == anchor.manifest_key => {}
        _ => return Err(Refusal::Signature),
    }
    let mut body = raw.clone();
    body.as_object_mut()
        .ok_or(Refusal::Malformed)?
        .remove("signature");
    let w: Wire = serde_json::from_value(body).map_err(|_| Refusal::Malformed)?;
    if w.schema_version.split('.').next() != Some(SUPPORTED_ROTATION_MAJOR) {
        return Err(Refusal::Schema);
    }
    if w.curator.id != anchor.curator_id || w.curator.pubkey != anchor.manifest_key {
        return Err(Refusal::NotThisCurator);
    }
    if w.from == Address::ZERO || w.to == Address::ZERO || w.from == w.to {
        return Err(Refusal::BadKeys);
    }
    Ok(Rotation {
        from: w.from,
        to: w.to,
        from_retired_at: w.from_retired_at,
        raw: raw.clone(),
    })
}

/// The feed keys one package trusts at a moment: its declared key, every key
/// reachable from it through accepted statements, and when each retires.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedKeys {
    pub declared: Address,
    /// Reachable keys, each with its retirement time (`None`: not retired).
    pub keys: BTreeMap<Address, Option<i64>>,
}

impl TrustedKeys {
    /// Only the declared key (no anchor, or no statements).
    pub fn declared_only(declared: Address) -> Self {
        Self {
            declared,
            keys: BTreeMap::from([(declared, None)]),
        }
    }

    /// No key at all: the store of accepted rotations is unreadable, so
    /// nothing is known about which keys were retired (fail closed).
    pub fn none(declared: Address) -> Self {
        Self {
            declared,
            keys: BTreeMap::new(),
        }
    }

    /// Build from the declared key and accepted statements.
    pub fn build(declared: Address, rotations: &[Rotation]) -> Self {
        // Earliest retirement per key, across every statement that names it
        // as `from` — retirement only moves earlier.
        let mut retired: BTreeMap<Address, i64> = BTreeMap::new();
        for r in rotations {
            if let Some(t) = r.from_retired_at {
                retired
                    .entry(r.from)
                    .and_modify(|e| *e = (*e).min(t))
                    .or_insert(t);
            }
        }
        let mut reach: BTreeSet<Address> = BTreeSet::from([declared]);
        let mut frontier = vec![declared];
        while let Some(k) = frontier.pop() {
            for r in rotations.iter().filter(|r| r.from == k) {
                if reach.insert(r.to) {
                    frontier.push(r.to);
                }
            }
        }
        Self {
            declared,
            keys: reach
                .into_iter()
                .map(|k| (k, retired.get(&k).copied()))
                .collect(),
        }
    }

    /// Whether a signature by `signer` counts at `now`.
    pub fn accepts(&self, signer: Address, now: i64) -> bool {
        match self.keys.get(&signer) {
            Some(None) => true,
            Some(Some(retired_at)) => now < *retired_at,
            None => false,
        }
    }

    /// The keys that verify at `now`.
    pub fn active(&self, now: i64) -> Vec<Address> {
        self.keys
            .keys()
            .copied()
            .filter(|k| self.accepts(*k, now))
            .collect()
    }

    /// The keys reachable but already retired at `now`.
    pub fn retired(&self, now: i64) -> Vec<Address> {
        self.keys
            .keys()
            .copied()
            .filter(|k| !self.accepts(*k, now))
            .collect()
    }

    /// Whether anything beyond the declared key is in play.
    pub fn rotated(&self) -> bool {
        self.keys.len() > 1 || self.keys.get(&self.declared) != Some(&None)
    }
}

impl Rotation {
    /// The edge this statement adds.
    pub fn edge(&self) -> (Address, Address) {
        (self.from, self.to)
    }

    /// Whether this statement says something `known` (same edge) does not:
    /// only an EARLIER retirement does. Same signed content in another
    /// encoding never does, so re-encoded duplicates are not new.
    pub fn tightens(&self, known: &Rotation) -> bool {
        earlier(self.from_retired_at, known.from_retired_at)
    }
}

/// Whether retirement `a` is strictly earlier than `b` (`None`: never).
fn earlier(a: Option<i64>, b: Option<i64>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a < b,
        (Some(_), None) => true,
        (None, _) => false,
    }
}

/// Fold verified statements into one per edge (the earliest retirement),
/// in first-seen edge order. Lossless for [`TrustedKeys::build`]: the edges
/// are the same and each key's earliest retirement is kept.
pub fn fold(rotations: impl IntoIterator<Item = Rotation>) -> Vec<Rotation> {
    let mut out: Vec<Rotation> = Vec::new();
    for r in rotations {
        match out.iter_mut().find(|k| k.edge() == r.edge()) {
            Some(k) if r.tightens(k) => *k = r,
            Some(_) => {}
            None => out.push(r),
        }
    }
    out
}

/// Verify the statements in `raws` (at most [`MAX_ROTATIONS_PER_RESPONSE`];
/// the rest are refused as [`Refusal::OverCap`] with a warning) against
/// `anchor`, folded to one per edge; refusals are returned beside the
/// accepted ones, never silently dropped.
pub fn verify_all(raws: &[serde_json::Value], anchor: &Anchor) -> (Vec<Rotation>, Vec<Refusal>) {
    let mut ok = Vec::new();
    let mut refused = Vec::new();
    if raws.len() > MAX_ROTATIONS_PER_RESPONSE {
        tracing::warn!(
            curator = %anchor.curator_id,
            served = raws.len(),
            read = MAX_ROTATIONS_PER_RESPONSE,
            "more feed key rotation statements than Orbit reads; the rest were ignored"
        );
        refused.push(Refusal::OverCap);
    }
    for raw in raws.iter().take(MAX_ROTATIONS_PER_RESPONSE) {
        match verify_rotation(raw, anchor) {
            Ok(r) => ok.push(r),
            Err(e) => refused.push(e),
        }
    }
    (fold(ok), refused)
}

/// The persisted file's format version. Anything else is unreadable.
const FILE_VERSION: u64 = 1;

#[derive(Debug, Clone, serde::Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredAnchor {
    curator_id: String,
    manifest_key: Address,
    statements: Vec<serde_json::Value>,
}

#[derive(Debug, Clone, serde::Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredFile {
    version: u64,
    anchors: Vec<StoredAnchor>,
}

/// Resource bound, not a product threshold: how many refused-statement
/// digests are remembered so the same junk is not re-verified every poll.
/// Four responses' worth of [`MAX_ROTATIONS_PER_RESPONSE`]; when full the
/// memory is cleared, which costs at most one more verification each.
const REFUSED_MEMORY: usize = 4 * MAX_ROTATIONS_PER_RESPONSE;

/// What `health_check` says while the store cannot be read.
pub const DAMAGED_NOTE: &str = "Orbit keeps a record of the times your curators changed the key \
     that signs their data. That record could not be read, so Orbit is not trusting data from \
     ANY curator until it is fixed: every curator feed is paused. Nothing was deleted. Please \
     repair the file named here, or put back a saved copy of it. Do not delete it: it is the only \
     record of which old keys were retired. Orbit picks it up again by itself.";

#[derive(Default)]
struct Inner {
    by_anchor: BTreeMap<Anchor, Vec<Rotation>>,
    /// Where the statements persist; `None` keeps them in memory (tests, and
    /// a cache built without a state directory).
    file: Option<PathBuf>,
    /// Why the file could not be read. While set, the file is never
    /// written and every anchored feed trusts no key, because a retirement
    /// it held would otherwise be forgotten.
    damaged: Option<String>,
    /// A change that could not be saved yet (the file lock was busy, or the
    /// write failed): the next ingest tries again.
    dirty: bool,
    /// Digests of statements refused recently (bounded by REFUSED_MEMORY).
    refused: BTreeSet<[u8; 32]>,
}

/// Every accepted rotation, shared by the pollers and the tools.
#[derive(Clone, Default)]
pub struct FeedKeys(Arc<Mutex<Inner>>);

/// What merging one verified statement into an anchor's edges did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Merge {
    /// A new edge.
    Added,
    /// A known edge, now with an earlier retirement.
    Tightened,
    /// Nothing new (the same signed content, perhaps re-encoded).
    Known,
    /// A new edge past [`MAX_EDGES_PER_ANCHOR`]: refused.
    OverCap,
}

fn merge(slot: &mut Vec<Rotation>, r: Rotation) -> Merge {
    let full = slot.len() >= MAX_EDGES_PER_ANCHOR;
    match slot.iter_mut().find(|k| k.edge() == r.edge()) {
        Some(k) if r.tightens(k) => {
            *k = r;
            Merge::Tightened
        }
        Some(_) => Merge::Known,
        None if full => Merge::OverCap,
        None => {
            slot.push(r);
            Merge::Added
        }
    }
}

/// The unverified claim of a statement, used ONLY to skip re-verifying one
/// that could not add anything. Skipping is a no-op, so believing a forged
/// claim here costs nothing; anything that might add is fully verified.
fn could_add(raw: &serde_json::Value, known: &[Rotation]) -> bool {
    let mut body = raw.clone();
    let Some(obj) = body.as_object_mut() else {
        return true;
    };
    obj.remove("signature");
    let Ok(w) = serde_json::from_value::<Wire>(body) else {
        return true;
    };
    match known.iter().find(|k| k.edge() == (w.from, w.to)) {
        None => true,
        Some(k) => earlier(w.from_retired_at, k.from_retired_at),
    }
}

/// The refusal-memory key for `raw` under `anchor`, or `None` when its
/// refusal must never be remembered. Scoped to the anchor (curator id and
/// manifest key): a statement refused under one curator key says nothing
/// about another, and a shared memory could suppress a retirement the right
/// anchor would accept. A statement that CLAIMS a retirement is never
/// remembered either, so a retirement is always verified again (they are
/// rare, so the cost is nothing).
fn refusal_key(anchor: &Anchor, raw: &serde_json::Value) -> Option<[u8; 32]> {
    use sha2::Digest as _;
    let claims_retirement = raw.get("from_retired_at").is_some_and(|v| !v.is_null());
    if claims_retirement {
        return None;
    }
    let mut h = sha2::Sha256::new();
    h.update(b"orbit/feed-key-refusal/v1\0");
    h.update(anchor.curator_id.as_bytes());
    h.update(b"\0");
    h.update(anchor.manifest_key.as_slice());
    h.update(raw.to_string().as_bytes());
    Some(h.finalize().into())
}

/// Read and re-verify the file. `Ok(empty)` when it does not exist. ANY
/// problem — unreadable, malformed, another version, a statement that no
/// longer verifies, over a cap — is `Err`: the file may hold a retirement,
/// so a partial read must never pass for a complete one.
fn read_file(file: &Path) -> std::result::Result<BTreeMap<Anchor, Vec<Rotation>>, String> {
    let mut out: BTreeMap<Anchor, Vec<Rotation>> = BTreeMap::new();
    let bytes = match std::fs::read(file) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(format!("unreadable: {e}")),
    };
    let stored: StoredFile =
        serde_json::from_slice(&bytes).map_err(|e| format!("malformed: {e}"))?;
    if stored.version != FILE_VERSION {
        return Err(format!(
            "format version {} is not {FILE_VERSION}",
            stored.version
        ));
    }
    let _ = crate::perms::harden_file(file);
    for s in stored.anchors {
        let anchor = Anchor::new(&s.curator_id, s.manifest_key);
        if s.statements.len() > MAX_EDGES_PER_ANCHOR {
            return Err(format!("curator `{}`: too many statements", s.curator_id));
        }
        let slot = out.entry(anchor.clone()).or_default();
        for raw in &s.statements {
            let r = verify_rotation(raw, &anchor)
                .map_err(|e| format!("curator `{}`: a statement {}", s.curator_id, e.as_str()))?;
            merge(slot, r);
        }
    }
    Ok(out)
}

/// Run `f` holding the file lock beside `file` (`<file>.lock`), waiting a
/// little for another process. `None` when it stayed busy. A host without
/// file locking runs `f` unlocked.
fn with_file_lock<R>(file: &Path, f: impl FnOnce() -> R) -> Option<R> {
    let lock_path = file.with_extension("lock");
    if let Some(parent) = lock_path.parent() {
        let _ = std::fs::create_dir_all(parent);
        let _ = crate::perms::harden_dir(parent);
    }
    for _ in 0..50 {
        let opened = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&lock_path);
        let handle = match opened {
            Ok(h) => h,
            Err(e) => {
                tracing::warn!(error = %e, "feed keys lock file could not be opened");
                return None;
            }
        };
        match crate::file_lock::ExclusiveFileLock::try_lock(handle) {
            Ok(Some(_held)) => return Some(f()),
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(10)),
            Err(e) if e.kind() == std::io::ErrorKind::Unsupported => return Some(f()),
            Err(e) => {
                tracing::warn!(error = %e, "feed keys lock could not be taken");
                return None;
            }
        }
    }
    None
}

impl FeedKeys {
    /// In memory only.
    pub fn new() -> Self {
        Self::default()
    }

    /// Statements kept at `file`, read (and re-verified) now. A file that
    /// cannot be read leaves the store damaged and is never overwritten.
    pub fn load(file: PathBuf) -> Self {
        let (by_anchor, damaged) = match read_file(&file) {
            Ok(m) => (m, None),
            Err(why) => {
                tracing::error!(file = %file.display(), reason = %why, "feed key record unreadable; curators whose key changed are not trusted until it is repaired");
                (BTreeMap::new(), Some(why))
            }
        };
        Self(Arc::new(Mutex::new(Inner {
            by_anchor,
            file: Some(file),
            damaged,
            ..Default::default()
        })))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Why the persisted record cannot be read, and where it is, if so.
    pub fn damaged(&self) -> Option<serde_json::Value> {
        let mut inner = self.lock();
        Self::recheck(&mut inner);
        let why = inner.damaged.clone()?;
        Some(serde_json::json!({
            "state": "unreadable",
            "note": DAMAGED_NOTE,
            "file": inner.file.as_ref().map(|f| f.display().to_string()),
            "reason": why,
        }))
    }

    /// While damaged, read the file again: once it is repaired (or removed)
    /// the store recovers by itself.
    fn recheck(inner: &mut Inner) {
        if inner.damaged.is_none() {
            return;
        }
        let Some(file) = inner.file.clone() else {
            return;
        };
        if let Ok(m) = read_file(&file) {
            tracing::info!(file = %file.display(), "feed key record readable again");
            for (anchor, theirs) in m {
                let slot = inner.by_anchor.entry(anchor).or_default();
                for r in theirs {
                    merge(slot, r);
                }
            }
            inner.damaged = None;
            inner.dirty = true;
        }
    }

    /// The accepted statements under `anchor` (one per edge). `Err` while
    /// the persisted record is unreadable.
    pub fn rotations(&self, anchor: &Anchor) -> std::result::Result<Vec<Rotation>, String> {
        let inner = self.lock();
        if let Some(why) = &inner.damaged {
            return Err(why.clone());
        }
        Ok(inner.by_anchor.get(anchor).cloned().unwrap_or_default())
    }

    /// [`Self::rotations`] after first merging what another process (the
    /// running server's pollers) persisted since this one loaded, so a
    /// reader never sees FEWER retirements than the runtime does.
    pub fn rotations_fresh(&self, anchor: &Anchor) -> std::result::Result<Vec<Rotation>, String> {
        {
            let mut inner = self.lock();
            Self::recheck(&mut inner);
            if let Some(file) = inner.file.clone()
                && inner.damaged.is_none()
            {
                match read_file(&file) {
                    Ok(m) => Self::absorb(&mut inner, m),
                    Err(why) => inner.damaged = Some(why),
                }
            }
        }
        self.rotations(anchor)
    }

    fn absorb(inner: &mut Inner, m: BTreeMap<Anchor, Vec<Rotation>>) {
        for (anchor, theirs) in m {
            let slot = inner.by_anchor.entry(anchor).or_default();
            for r in theirs {
                merge(slot, r);
            }
        }
    }

    /// Accept the statements in `raws` (only the first
    /// [`MAX_ROTATIONS_PER_RESPONSE`] are looked at) that verify against
    /// `anchor` and add a new edge or an earlier retirement, and persist
    /// them. Returns how many changed what is stored. Re-encodings of a known
    /// statement change nothing and are not counted. Signatures are checked
    /// without holding the store's lock; a statement refused recently is not
    /// checked again; refusals are logged once per call, with a count.
    pub fn ingest(&self, anchor: &Anchor, raws: &[serde_json::Value]) -> usize {
        if raws.len() > MAX_ROTATIONS_PER_RESPONSE {
            tracing::warn!(
                curator = %anchor.curator_id,
                served = raws.len(),
                read = MAX_ROTATIONS_PER_RESPONSE,
                "more feed key rotation statements than Orbit reads; the rest were ignored"
            );
        }
        let raws = &raws[..raws.len().min(MAX_ROTATIONS_PER_RESPONSE)];
        // Phase 1, locked: what could add anything and was not refused lately.
        let candidates: Vec<(&serde_json::Value, Option<[u8; 32]>)> = {
            let mut inner = self.lock();
            Self::recheck(&mut inner);
            if inner.damaged.is_some() {
                return 0;
            }
            if raws.is_empty() && !inner.dirty {
                return 0;
            }
            let known = inner
                .by_anchor
                .get(anchor)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            raws.iter()
                .filter(|raw| could_add(raw, known))
                .map(|raw| (raw, refusal_key(anchor, raw)))
                .filter(|(_, d)| d.is_none_or(|d| !inner.refused.contains(&d)))
                .collect()
        };
        // Phase 2, unlocked: the signatures.
        let checked: Vec<(std::result::Result<Rotation, Refusal>, Option<[u8; 32]>)> = candidates
            .into_iter()
            .map(|(raw, d)| (verify_rotation(raw, anchor), d))
            .collect();
        // Phase 3, locked: merge, remember refusals, save.
        let mut inner = self.lock();
        let mut changed = 0usize;
        let mut refused: BTreeMap<&'static str, usize> = BTreeMap::new();
        for (result, d) in checked {
            let r = match result {
                Ok(r) => r,
                Err(e) => {
                    *refused.entry(e.as_str()).or_default() += 1;
                    if let Some(d) = d {
                        if inner.refused.len() >= REFUSED_MEMORY {
                            inner.refused.clear();
                        }
                        inner.refused.insert(d);
                    }
                    continue;
                }
            };
            let (from, to, retired_at) = (r.from, r.to, r.from_retired_at);
            let slot = inner.by_anchor.entry(anchor.clone()).or_default();
            match merge(slot, r) {
                Merge::Added | Merge::Tightened => {
                    tracing::info!(
                        curator = %anchor.curator_id,
                        from = %from,
                        to = %to,
                        retired_at = ?retired_at,
                        "feed key rotation accepted (signed by the manifest key)"
                    );
                    changed += 1;
                }
                Merge::Known => {}
                Merge::OverCap => {
                    *refused.entry(Refusal::OverCap.as_str()).or_default() += 1;
                }
            }
        }
        if !refused.is_empty() {
            tracing::warn!(
                curator = %anchor.curator_id,
                refused = refused.values().sum::<usize>(),
                reasons = ?refused,
                "feed key rotation statements refused"
            );
        }
        if changed > 0 || inner.dirty {
            inner.dirty = !Self::save(&mut inner);
        }
        changed
    }

    /// The keys a package with declared key `declared` trusts under
    /// `anchor`. While the record is unreadable: no key at all.
    pub fn trusted(&self, anchor: &Anchor, declared: Address) -> TrustedKeys {
        match self.rotations(anchor) {
            Ok(rs) => TrustedKeys::build(declared, &rs),
            Err(_) => TrustedKeys::none(declared),
        }
    }

    /// Under the file lock: merge what another process wrote meanwhile
    /// (edges only accumulate and retirements only move earlier, so a merge
    /// is a union), then write. `true` when saved (or nothing to save to).
    /// A file that has become unreadable is left alone and marks the store
    /// damaged.
    fn save(inner: &mut Inner) -> bool {
        let Some(file) = inner.file.clone() else {
            return true;
        };
        let done = with_file_lock(&file, || {
            match read_file(&file) {
                Ok(m) => Self::absorb(inner, m),
                Err(why) => {
                    tracing::error!(file = %file.display(), reason = %why, "feed key record became unreadable; it is left as it is");
                    inner.damaged = Some(why);
                    return false;
                }
            }
            let stored = StoredFile {
                version: FILE_VERSION,
                anchors: inner
                    .by_anchor
                    .iter()
                    .map(|(a, rs)| StoredAnchor {
                        curator_id: a.curator_id.clone(),
                        manifest_key: a.manifest_key,
                        statements: rs.iter().map(|r| r.raw.clone()).collect(),
                    })
                    .collect(),
            };
            let bytes = match serde_json::to_vec_pretty(&stored) {
                Ok(b) => b,
                Err(e) => {
                    tracing::warn!(error = %e, "feed keys could not be encoded");
                    return false;
                }
            };
            match crate::perms::write_private(&file, &bytes) {
                Ok(()) => true,
                Err(e) => {
                    tracing::warn!(error = %e, "feed keys could not be saved; trying again on the next poll");
                    false
                }
            }
        });
        done.unwrap_or_else(|| {
            tracing::warn!("feed keys file busy; saving on the next poll");
            false
        })
    }
}

#[cfg(test)]
#[path = "keys_tests.rs"]
mod tests;
