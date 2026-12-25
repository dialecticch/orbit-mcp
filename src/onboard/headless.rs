//! Show-time presentation store for headless signing. Verification uses the digest remembered at
//! presentation, never one recomputed at paste.
//! A presentation is immutable; an edited document earns a new one.

use alloy::primitives::{B256, hex};
use serde::{Deserialize, Serialize};

/// What one presentation was about: the signature moments, nothing else.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Subject {
    /// The mandate activation message for a specific proposal.
    Mandate { proposal_id: String },
    /// The setup batch's SafeTx for a specific safe + nonce.
    Batch {
        safe: alloy::primitives::Address,
        nonce: u64,
    },
    /// Post-handover tx-service delegate registration (EIP-712). The hourly `totp` code is computed
    /// when the owner signs, and submit tries the current and previous hour.
    Proposer {
        safe: alloy::primitives::Address,
        delegate: alloy::primitives::Address,
        chain_id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        totp: Option<u64>,
    },
    /// A Hyperliquid account-settings action for the Safe's Core account, signed by a registered
    /// agent wallet (EIP-712 typed data).
    HyperliquidAction {
        safe: alloy::primitives::Address,
        asset: u32,
        nonce_ms: u64,
    },
}

/// One immutable show-moment.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Presentation {
    pub id: String,
    pub subject: Subject,
    /// The EXACT digest presented to the human. The verify step recovers
    /// against THIS and nothing else.
    pub digest: B256,
    /// The bytes the digest hashes and the rendering decodes — one preimage
    /// for both, so they cannot drift apart.
    pub preimage: Vec<u8>,
    shown_unix: i64,
    #[serde(default)]
    consumed: bool,
    #[serde(default)]
    safe: Option<String>,
}

impl Presentation {
    /// Until when it can be answered, in unix seconds: the same bound [`PresentationStore::recall`]
    /// refuses at.
    pub fn valid_until(&self) -> i64 {
        self.shown_unix + ttl_for(&self.subject).as_secs() as i64
    }
}

/// How long a presentation is signable. Bounded: a paste against an older presentation is refused
/// by name (stale), because the pending state may have moved.
pub const PRESENTATION_TTL: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// A mandate presentation is signable for 24 hours, as long as the proposal it presents.
/// Re-presenting shows the same message, so a signature already made stays valid against the new
/// presentation.
pub const MANDATE_PRESENTATION_TTL: std::time::Duration =
    std::time::Duration::from_secs(24 * 60 * 60);

/// How long a presentation of `subject` is signable.
pub fn ttl_for(subject: &Subject) -> std::time::Duration {
    match subject {
        Subject::Mandate { .. } => MANDATE_PRESENTATION_TTL,
        Subject::Batch { .. } | Subject::Proposer { .. } | Subject::HyperliquidAction { .. } => {
            PRESENTATION_TTL
        }
    }
}

/// Presentations persist under Orbit's state dir until TTL or consume, so SHOW and SUBMIT may be
/// different processes of the same Orbit. A consumed or stale id is refused by name; both SHOW
/// responses and the refusals read this constant.
pub const SAME_SERVER_RULE: &str = "a presentation is stored on disk until it expires or is consumed, so SHOW and SUBMIT may be different processes of the same Orbit (restart-safe). A presentation already consumed, or older than the TTL, is refused by name";

/// The store. One per Service. Default is memory-only (tests). Production
/// opens on `<state_dir>/presentations/{id}.json`.
#[derive(Default)]
pub struct PresentationStore {
    dir: Option<std::path::PathBuf>,
    slots: std::sync::Mutex<std::collections::HashMap<String, Presentation>>,
    /// Owner signatures collected against a presentation (the batch loop's threshold > 1 case).
    /// Keyed by presentation id; one entry per signer, a re-paste from the same owner replaces.
    collected: std::sync::Mutex<
        std::collections::HashMap<String, Vec<(alloy::primitives::Address, [u8; 65])>>,
    >,
    counter: std::sync::atomic::AtomicU64,
}

/// Why a paste could not be verified against a presentation: each variant a named mismatch.
#[derive(Debug, PartialEq, Eq)]
pub enum PasteRefusal {
    /// No presentation with this id was ever made (or a restart dropped it).
    /// The remedy is one message: show again.
    UnknownPresentation,
    /// The presentation exists but aged past its subject's TTL ([`ttl_for`]).
    StalePresentation { shown_s_ago: u64 },
    /// The presentation was already consumed by a successful submit.
    ConsumedPresentation,
}

impl PresentationStore {
    /// Persist under `<state_dir>/presentations/`. Tests keep [`Default`] (memory only).
    pub fn open(state_dir: &std::path::Path) -> Self {
        Self {
            dir: Some(state_dir.join("presentations")),
            ..Self::default()
        }
    }

    fn now_unix() -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0)
    }

    fn safe_of(subject: &Subject) -> Option<String> {
        match subject {
            Subject::Batch { safe, .. }
            | Subject::Proposer { safe, .. }
            | Subject::HyperliquidAction { safe, .. } => Some(safe.to_checksum(None)),
            Subject::Mandate { .. } => None,
        }
    }

    fn disk_path(&self, id: &str) -> Option<std::path::PathBuf> {
        self.dir.as_ref().map(|d| d.join(format!("{id}.json")))
    }

    fn persist(&self, p: &Presentation) {
        let Some(path) = self.disk_path(&p.id) else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let body = serde_json::json!({
            "id": p.id,
            "subject": p.subject,
            "digest": format!("{:?}", p.digest),
            "preimage": format!("0x{}", hex::encode(&p.preimage)),
            "shown_unix": p.shown_unix,
            "consumed": p.consumed,
            "safe": p.safe,
            "expiry_unix": p.shown_unix + ttl_for(&p.subject).as_secs() as i64,
        });
        let _ = std::fs::write(path, serde_json::to_vec_pretty(&body).unwrap_or_default());
    }

    fn load_disk(&self, id: &str) -> Option<Presentation> {
        let path = self.disk_path(id)?;
        let raw = std::fs::read_to_string(path).ok()?;
        let v: serde_json::Value = serde_json::from_str(&raw).ok()?;
        let digest = v.get("digest")?.as_str()?.parse().ok()?;
        let preimage = v
            .get("preimage")
            .and_then(|p| p.as_str())
            .map(|s| hex::decode(s.trim_start_matches("0x")).unwrap_or_default())
            .unwrap_or_default();
        Some(Presentation {
            id: v.get("id")?.as_str()?.to_string(),
            subject: serde_json::from_value(v.get("subject")?.clone()).ok()?,
            digest,
            preimage,
            shown_unix: v.get("shown_unix")?.as_i64()?,
            consumed: v.get("consumed").and_then(|c| c.as_bool()).unwrap_or(false),
            safe: v.get("safe").and_then(|s| s.as_str()).map(str::to_string),
        })
    }

    /// Record a show-moment. The id is returned to ride the chat message, so
    /// the paste can say what it answers.
    pub fn present(&self, subject: Subject, digest: B256, preimage: Vec<u8>) -> String {
        let n = self
            .counter
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // Content-addressed and sequenced: the digest prefix makes an id a visible commitment to
        // what was shown; the sequence keeps two shows of the same bytes distinct presentations
        // (each with its own TTL).
        let id = format!("show_{}_{n}", &format!("{digest:x}")[..12]);
        let p = Presentation {
            id: id.clone(),
            safe: Self::safe_of(&subject),
            subject,
            digest,
            preimage,
            shown_unix: Self::now_unix(),
            consumed: false,
        };
        self.persist(&p);
        self.slots.lock().unwrap().insert(id.clone(), p);
        id
    }

    /// The presentation a paste answers, or the named refusal. This is the
    /// ONLY read path the submit wires may use — there deliberately is no
    /// "digest for the current pending document" helper here.
    pub fn recall(&self, id: &str) -> Result<Presentation, PasteRefusal> {
        let mut slots = self.slots.lock().unwrap();
        if !slots.contains_key(id)
            && let Some(p) = self.load_disk(id)
        {
            slots.insert(id.to_string(), p);
        }
        let Some(p) = slots.get(id) else {
            return Err(PasteRefusal::UnknownPresentation);
        };
        if p.consumed {
            return Err(PasteRefusal::ConsumedPresentation);
        }
        let age = (Self::now_unix() - p.shown_unix).max(0) as u64;
        if age > ttl_for(&p.subject).as_secs() {
            return Err(PasteRefusal::StalePresentation { shown_s_ago: age });
        }
        Ok(p.clone())
    }

    /// What a consumed presentation showed, so a retry can say what that submit already did. `None`
    /// for an unknown or unconsumed id. Authorizes nothing.
    pub fn consumed_subject(&self, id: &str) -> Option<Subject> {
        let mut slots = self.slots.lock().unwrap();
        if !slots.contains_key(id)
            && let Some(p) = self.load_disk(id)
        {
            slots.insert(id.to_string(), p);
        }
        slots
            .get(id)
            .filter(|p| p.consumed)
            .map(|p| p.subject.clone())
    }

    /// Mark consumed after a successful submit. Already-consumed is refused.
    pub fn consume(&self, id: &str) -> Result<(), PasteRefusal> {
        let p = self.recall(id)?;
        let mut slots = self.slots.lock().unwrap();
        if let Some(slot) = slots.get_mut(id) {
            if slot.consumed {
                return Err(PasteRefusal::ConsumedPresentation);
            }
            slot.consumed = true;
            self.persist(slot);
        } else {
            let mut consumed = p;
            consumed.consumed = true;
            self.persist(&consumed);
            slots.insert(id.to_string(), consumed);
        }
        Ok(())
    }

    /// Close every batch presentation of `digest`, in memory and on disk, and drop any signatures
    /// collected against them. Returns how many were closed.
    pub fn retire_digest(&self, digest: B256) -> usize {
        let mut ids: Vec<String> = Vec::new();
        if let Some(dir) = &self.dir
            && let Ok(entries) = std::fs::read_dir(dir)
        {
            for entry in entries.flatten() {
                if let Some(id) = entry.path().file_stem().and_then(|s| s.to_str())
                    && self.load_disk(id).is_some_and(|p| p.digest == digest)
                {
                    ids.push(id.to_owned());
                }
            }
        }
        let mut closed = 0;
        {
            let mut slots = self.slots.lock().unwrap();
            ids.extend(
                slots
                    .values()
                    .filter(|p| p.digest == digest)
                    .map(|p| p.id.clone()),
            );
            ids.sort();
            ids.dedup();
            for id in &ids {
                let Some(mut p) = slots.get(id).cloned().or_else(|| self.load_disk(id)) else {
                    continue;
                };
                if !matches!(p.subject, Subject::Batch { .. }) {
                    continue;
                }
                p.consumed = true;
                self.persist(&p);
                slots.insert(id.clone(), p);
                closed += 1;
            }
        }
        let mut collected = self.collected.lock().unwrap();
        for id in &ids {
            collected.remove(id);
        }
        closed
    }

    /// Whether any owner signature was collected here against a presentation of `digest` (in this
    /// process).
    pub fn has_signatures_for(&self, digest: B256) -> bool {
        let slots = self.slots.lock().unwrap();
        let collected = self.collected.lock().unwrap();
        collected
            .iter()
            .any(|(id, list)| !list.is_empty() && slots.get(id).is_some_and(|p| p.digest == digest))
    }

    /// Record a verified owner signature against a presentation; returns the collected set.
    /// Bookkeeping only: the caller has already done every check.
    pub fn add_signature(
        &self,
        id: &str,
        signer: alloy::primitives::Address,
        sig: [u8; 65],
    ) -> Vec<(alloy::primitives::Address, [u8; 65])> {
        let mut all = self.collected.lock().unwrap();
        let list = all.entry(id.to_string()).or_default();
        if let Some(slot) = list.iter_mut().find(|(a, _)| *a == signer) {
            slot.1 = sig;
        } else {
            list.push((signer, sig));
        }
        list.clone()
    }
}

/// May this recovered signer's signature count toward the Safe threshold?
///
/// The operator's signature never counts, even where the operator is an owner: the relay executes
/// with the user's signatures, never signs for them.
pub fn admit_signer(
    recovered: alloy::primitives::Address,
    operator: Option<alloy::primitives::Address>,
    owners: &[alloy::primitives::Address],
) -> Result<(), String> {
    if Some(recovered) == operator {
        return Err(format!(
            "the signature recovers the OPERATOR ({recovered:?}) — operator signatures never count toward the Safe threshold, even where the operator is an owner: the machine executes WITH the user's signatures and never signs FOR them"
        ));
    }
    if !owners.contains(&recovered) {
        return Err(format!(
            "the signature recovers {recovered:?}, which is NOT an owner of this Safe — sign with an owner wallet's key"
        ));
    }
    Ok(())
}

/// The `execTransaction` signatures blob: owners ascending by address (the Safe contract's
/// iteration order), each signature in the eth_sign encoding (`v + 4`).
pub fn exec_signatures(collected: &[(alloy::primitives::Address, [u8; 65])]) -> Vec<u8> {
    let mut sorted = collected.to_vec();
    sorted.sort_by_key(|(a, _)| *a);
    let mut out = Vec::with_capacity(sorted.len() * 65);
    for (_, sig) in &sorted {
        out.extend_from_slice(&crate::onboard::paste::to_safe_eth_sign(
            &crate::onboard::paste::PastedSig(*sig),
        ));
    }
    out
}

/// The network a batch presentation executes on: the configured Safe is chosen by the presented
/// chain id and address, never by address alone.
pub(crate) fn batch_chain<'a>(
    machines: impl IntoIterator<Item = &'a crate::settings::MachineConfig>,
    safe: alloy::primitives::Address,
    chain_id: u64,
) -> Option<String> {
    machines
        .into_iter()
        .find(|m| m.safe == safe && crate::chain::chain_id_for(&m.chain) == Some(chain_id))
        .map(|m| m.chain.clone())
}

#[cfg(test)]
#[path = "headless_batch_chain_tests.rs"]
mod batch_chain_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn digest(b: u8) -> B256 {
        B256::repeat_byte(b)
    }

    /// A mandate presentation is signable for a day; every other subject keeps the hour.
    #[test]
    fn a_mandate_presentation_lasts_a_day_and_others_an_hour() {
        let store = PresentationStore::default();
        let mandate = store.present(
            Subject::Mandate {
                proposal_id: "gp_1".into(),
            },
            digest(0x01),
            vec![],
        );
        let batch = store.present(
            Subject::Batch {
                safe: alloy::primitives::Address::ZERO,
                nonce: 1,
            },
            digest(0x02),
            vec![],
        );
        {
            let mut slots = store.slots.lock().unwrap();
            for id in [&mandate, &batch] {
                slots.get_mut(id.as_str()).unwrap().shown_unix =
                    PresentationStore::now_unix() - 2 * 60 * 60;
            }
        }
        assert!(
            store.recall(&mandate).is_ok(),
            "two hours in, a mandate is still signable"
        );
        assert!(matches!(
            store.recall(&batch),
            Err(PasteRefusal::StalePresentation { .. })
        ));
        {
            let mut slots = store.slots.lock().unwrap();
            slots.get_mut(mandate.as_str()).unwrap().shown_unix =
                PresentationStore::now_unix() - MANDATE_PRESENTATION_TTL.as_secs() as i64 - 1;
        }
        assert!(matches!(
            store.recall(&mandate),
            Err(PasteRefusal::StalePresentation { .. })
        ));
    }

    /// What verify recalls is what was shown: a document edited after the show changes nothing
    /// about the remembered digest, so a signature over the new bytes cannot verify against the old
    /// presentation.
    #[test]
    fn a_presentation_is_immutable_once_made() {
        let store = PresentationStore::default();
        let id = store.present(
            Subject::Mandate {
                proposal_id: "gp_1".into(),
            },
            digest(0xAA),
            b"the shown bytes".to_vec(),
        );
        // "Edit the document" = present the new bytes; the OLD presentation
        // still recalls the OLD digest, verbatim.
        let id2 = store.present(
            Subject::Mandate {
                proposal_id: "gp_1".into(),
            },
            digest(0xBB),
            b"the edited bytes".to_vec(),
        );
        assert_ne!(id, id2, "two shows are two presentations");
        assert_eq!(store.recall(&id).unwrap().digest, digest(0xAA));
        assert_eq!(store.recall(&id2).unwrap().digest, digest(0xBB));
    }

    #[test]
    fn unknown_and_stale_are_refused_by_name() {
        let store = PresentationStore::default();
        assert_eq!(
            store.recall("show_nothing_0").unwrap_err(),
            PasteRefusal::UnknownPresentation
        );
        let id = store.present(
            Subject::Batch {
                safe: alloy::primitives::Address::ZERO,
                nonce: 7,
            },
            digest(0x11),
            vec![],
        );
        // Age the slot past the TTL by hand.
        {
            let mut slots = store.slots.lock().unwrap();
            let p = slots.get_mut(&id).unwrap();
            p.shown_unix = PresentationStore::now_unix() - PRESENTATION_TTL.as_secs() as i64 - 1;
        }
        match store.recall(&id).unwrap_err() {
            PasteRefusal::StalePresentation { shown_s_ago } => {
                assert!(shown_s_ago >= PRESENTATION_TTL.as_secs());
            }
            other => panic!("stale must be named, got {other:?}"),
        }
    }

    /// The preimage rides the presentation: the rendering re-shows from the same bytes the digest
    /// hashed.
    #[test]
    fn the_preimage_is_the_shown_bytes_verbatim() {
        let store = PresentationStore::default();
        let id = store.present(
            Subject::Mandate {
                proposal_id: "gp_2".into(),
            },
            digest(0x22),
            b"exact".to_vec(),
        );
        assert_eq!(store.recall(&id).unwrap().preimage, b"exact".to_vec());
    }

    #[test]
    fn a_disk_store_survives_a_new_process() {
        let dir = tempfile::tempdir().unwrap();
        let a = PresentationStore::open(dir.path());
        let id = a.present(
            Subject::Mandate {
                proposal_id: "gp_disk".into(),
            },
            digest(0x33),
            b"disk".to_vec(),
        );
        let b = PresentationStore::open(dir.path());
        assert_eq!(b.recall(&id).unwrap().digest, digest(0x33));
        b.consume(&id).unwrap();
        assert_eq!(
            b.recall(&id).unwrap_err(),
            PasteRefusal::ConsumedPresentation
        );
        let c = PresentationStore::open(dir.path());
        assert_eq!(
            c.recall(&id).unwrap_err(),
            PasteRefusal::ConsumedPresentation
        );
    }
}

#[cfg(all(test, feature = "write"))]
mod batch_collect_tests {
    use super::*;
    use alloy::primitives::Address;

    /// The operator is an owner and its signature still never counts.
    #[test]
    fn the_operators_signature_never_counts_even_as_an_owner() {
        let op = Address::repeat_byte(0x0A);
        let user = Address::repeat_byte(0x0B);
        let owners = vec![op, user];
        let e = admit_signer(op, Some(op), &owners).unwrap_err();
        assert!(e.contains("never count"), "{e}");
        assert!(e.contains("even where the operator is an owner"), "{e}");
        admit_signer(user, Some(op), &owners).expect("a user owner counts");
        assert!(
            admit_signer(Address::repeat_byte(0x0C), Some(op), &owners)
                .unwrap_err()
                .contains("NOT an owner")
        );
    }

    #[test]
    fn collection_dedups_by_signer_and_replaces() {
        let store = PresentationStore::default();
        let a = Address::repeat_byte(1);
        let b = Address::repeat_byte(2);
        assert_eq!(store.add_signature("p", a, [1; 65]).len(), 1);
        assert_eq!(store.add_signature("p", b, [2; 65]).len(), 2);
        let list = store.add_signature("p", a, [3; 65]);
        assert_eq!(list.len(), 2, "a re-paste replaces, never double-counts");
        assert_eq!(list.iter().find(|(x, _)| *x == a).unwrap().1, [3; 65]);
    }

    /// The blob is ascending-by-owner with v+4, the contract's read order and the eth_sign marker.
    #[test]
    fn exec_signatures_sorts_and_marks_eth_sign() {
        let hi = Address::repeat_byte(0xEE);
        let lo = Address::repeat_byte(0x01);
        let mut hi_sig = [0u8; 65];
        hi_sig[64] = 28;
        let mut lo_sig = [0u8; 65];
        lo_sig[64] = 27;
        let blob = exec_signatures(&[(hi, hi_sig), (lo, lo_sig)]);
        assert_eq!(blob.len(), 130);
        assert_eq!(blob[64], 31, "lo's signature first (ascending), v 27→31");
        assert_eq!(blob[129], 32, "hi second, v 28→32");
    }

    /// A presentation that pinned an hourly code still loads, and a new one pins nothing.
    #[test]
    fn legacy_pinned_totp_presentation_still_loads() {
        let dir = tempfile::tempdir().unwrap();
        let store = PresentationStore::open(dir.path());
        let safe = alloy::primitives::Address::repeat_byte(1);
        let delegate = alloy::primitives::Address::repeat_byte(2);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        std::fs::create_dir_all(dir.path().join("presentations")).unwrap();
        std::fs::write(
            dir.path().join("presentations/show_legacy_0.json"),
            serde_json::json!({
                "id": "show_legacy_0",
                "subject": {"proposer": {"safe": safe, "delegate": delegate, "totp": 489_999u64, "chain_id": 8453}},
                "digest": format!("{:?}", B256::repeat_byte(3)),
                "preimage": "0x",
                "shown_unix": now,
                "consumed": false,
            })
            .to_string(),
        )
        .unwrap();
        let p = store.recall("show_legacy_0").unwrap();
        assert_eq!(
            p.subject,
            Subject::Proposer {
                safe,
                delegate,
                chain_id: 8453,
                totp: Some(489_999)
            }
        );
        let id = store.present(
            Subject::Proposer {
                safe,
                delegate,
                chain_id: 8453,
                totp: None,
            },
            B256::repeat_byte(4),
            vec![],
        );
        let raw =
            std::fs::read_to_string(dir.path().join(format!("presentations/{id}.json"))).unwrap();
        assert!(
            !raw.contains("totp"),
            "a new presentation pins no hourly code: {raw}"
        );
    }
}
