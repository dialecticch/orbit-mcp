//! Feed signer key rotation, anchored on the manifest key.

use super::*;
use crate::feed::{DOMAIN_POSITION, DOMAIN_STATUS, FeedCache, FeedClient, canonical};
use alloy::signers::{SignerSync, local::PrivateKeySigner};

// Distinct well-known test keys (anvil's first four accounts).
const MANIFEST: &str = "0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80";
const OLD_FEED: &str = "0x59c6995e998f97a5a0044966f0945389dc9e86dae88c7a8412f4603b6b78690d";
const NEW_FEED: &str = "0x5de4111afa1a4b94908f83103eb1f1706367c2e68ca870fc3fb9a804cdab365a";
const STRANGER: &str = "0x7c852118294e51e653712a81e05800f419141751be58f605c371e15141b007a6";
const CURATOR: &str = "test-curator";
const NOW: i64 = 1_800_000_000;

fn key(k: &str) -> PrivateKeySigner {
    k.parse().unwrap()
}

fn addr(k: &str) -> Address {
    key(k).address()
}

fn anchor() -> Anchor {
    Anchor::new(CURATOR, addr(MANIFEST))
}

fn sign(v: &mut serde_json::Value, domain: &str, k: &str) {
    let jcs = canonical(v).unwrap();
    let sig = key(k)
        .sign_message_sync(format!("{domain}\n{jcs}").as_bytes())
        .unwrap();
    v["signature"] = serde_json::json!(format!("0x{}", alloy::hex::encode(sig.as_bytes())));
}

fn statement(from: &str, to: &str, retired_at: Option<i64>, signer: &str) -> serde_json::Value {
    let mut v = serde_json::json!({
        "schema_version": "1",
        "curator": { "id": CURATOR, "pubkey": addr(MANIFEST) },
        "from": addr(from),
        "to": addr(to),
    });
    if let Some(t) = retired_at {
        v["from_retired_at"] = serde_json::json!(t);
    }
    sign(&mut v, DOMAIN_KEY_ROTATION, signer);
    v
}

fn position(pid: &str, k: &str) -> serde_json::Value {
    let mut p = serde_json::json!({
        "schema_version": "1", "position_id": pid, "chain_id": 8453u64,
        "as_of": "2026-11-06T00:00:00Z", "ttl_s": 300, "risk_status": "normal",
    });
    sign(&mut p, DOMAIN_POSITION, k);
    p
}

fn status(pid: &str, k: &str) -> serde_json::Value {
    let mut p = serde_json::json!({
        "schema_version": "1", "position_id": pid, "chain_id": 8453u64,
        "as_of": "2026-11-06T00:00:00Z", "ttl_s": 60, "risk_status": "blacklist",
    });
    sign(&mut p, DOMAIN_STATUS, k);
    p
}

fn trusted_from(raws: &[serde_json::Value]) -> TrustedKeys {
    let (ok, _) = verify_all(raws, &anchor());
    TrustedKeys::build(addr(OLD_FEED), &ok)
}

// ── the statement ───────────────────────────────────────────────────────────

#[test]
fn a_statement_signed_by_the_manifest_key_verifies() {
    let r = verify_rotation(&statement(OLD_FEED, NEW_FEED, None, MANIFEST), &anchor()).unwrap();
    assert_eq!((r.from, r.to), (addr(OLD_FEED), addr(NEW_FEED)));
    assert_eq!(r.from_retired_at, None);
}

/// A forged endorsement — signed by anything but the manifest key, including
/// the old or new feed key itself — is refused.
#[test]
fn a_forged_endorsement_is_refused() {
    for signer in [OLD_FEED, NEW_FEED, STRANGER] {
        assert_eq!(
            verify_rotation(&statement(OLD_FEED, NEW_FEED, None, signer), &anchor()),
            Err(Refusal::Signature),
            "signed by {signer}"
        );
    }
    // Tampered after signing: the new key swapped for a stranger's.
    let mut v = statement(OLD_FEED, NEW_FEED, None, MANIFEST);
    v["to"] = serde_json::json!(addr(STRANGER));
    assert_eq!(verify_rotation(&v, &anchor()), Err(Refusal::Signature));
    // A retirement removed after signing.
    let mut v = statement(OLD_FEED, NEW_FEED, Some(NOW), MANIFEST);
    v.as_object_mut().unwrap().remove("from_retired_at");
    assert_eq!(verify_rotation(&v, &anchor()), Err(Refusal::Signature));
    // Unsigned, junk signature.
    let mut v = statement(OLD_FEED, NEW_FEED, None, MANIFEST);
    v.as_object_mut().unwrap().remove("signature");
    assert_eq!(verify_rotation(&v, &anchor()), Err(Refusal::Malformed));
    v["signature"] = serde_json::json!("0xdeadbeef");
    assert_eq!(
        verify_rotation(&v, &anchor()),
        Err(Refusal::NonCanonicalSignature)
    );
}

/// A manifest-key signature made for another purpose (a manifest, the
/// catalog, a feed payload) is never a rotation.
#[test]
fn another_domain_is_never_a_rotation() {
    let mut v = statement(OLD_FEED, NEW_FEED, None, MANIFEST);
    for domain in [
        "makina-package-manifest/3/manifest",
        "makina-package-catalog/1/catalog",
        DOMAIN_POSITION,
        DOMAIN_STATUS,
    ] {
        sign(&mut v, domain, MANIFEST);
        assert_eq!(
            verify_rotation(&v, &anchor()),
            Err(Refusal::Signature),
            "{domain}"
        );
    }
}

#[test]
fn a_statement_for_another_curator_or_key_is_refused() {
    // Correctly signed by the manifest key, but naming another curator id:
    // a statement is bound to the curator it was made for.
    let mut v = statement(OLD_FEED, NEW_FEED, None, MANIFEST);
    v["curator"]["id"] = serde_json::json!("someone-else");
    sign(&mut v, DOMAIN_KEY_ROTATION, MANIFEST);
    assert_eq!(verify_rotation(&v, &anchor()), Err(Refusal::NotThisCurator));
    // Another curator whose manifest key is the stranger's: our statement
    // does not apply to it.
    let theirs = Anchor::new(CURATOR, addr(STRANGER));
    assert_eq!(
        verify_rotation(&statement(OLD_FEED, NEW_FEED, None, MANIFEST), &theirs),
        Err(Refusal::Signature)
    );
}

#[test]
fn strict_shape_unknown_fields_schema_and_keys() {
    let mut v = statement(OLD_FEED, NEW_FEED, None, MANIFEST);
    v["valid_from"] = serde_json::json!(0);
    sign(&mut v, DOMAIN_KEY_ROTATION, MANIFEST);
    assert_eq!(verify_rotation(&v, &anchor()), Err(Refusal::Malformed));

    let mut v = statement(OLD_FEED, NEW_FEED, None, MANIFEST);
    v["schema_version"] = serde_json::json!("2");
    sign(&mut v, DOMAIN_KEY_ROTATION, MANIFEST);
    assert_eq!(verify_rotation(&v, &anchor()), Err(Refusal::Schema));

    let same = statement(OLD_FEED, OLD_FEED, None, MANIFEST);
    assert_eq!(verify_rotation(&same, &anchor()), Err(Refusal::BadKeys));

    let mut v = statement(OLD_FEED, NEW_FEED, None, MANIFEST);
    v["to"] = serde_json::json!(Address::ZERO);
    sign(&mut v, DOMAIN_KEY_ROTATION, MANIFEST);
    assert_eq!(verify_rotation(&v, &anchor()), Err(Refusal::BadKeys));
}

// ── the key set ─────────────────────────────────────────────────────────────

#[test]
fn without_statements_only_the_declared_key_verifies() {
    let t = trusted_from(&[]);
    assert!(t.accepts(addr(OLD_FEED), NOW));
    assert!(!t.accepts(addr(NEW_FEED), NOW));
    assert!(!t.rotated());
}

/// The overlap: both keys verify, so the server can switch and roll back.
#[test]
fn an_endorsed_next_key_verifies_beside_the_old_one() {
    let t = trusted_from(&[statement(OLD_FEED, NEW_FEED, None, MANIFEST)]);
    assert!(t.accepts(addr(OLD_FEED), NOW));
    assert!(t.accepts(addr(NEW_FEED), NOW));
    assert!(
        !t.accepts(addr(STRANGER), NOW),
        "an unendorsed key is refused"
    );
    assert!(t.rotated());
}

#[test]
fn after_retirement_the_old_key_is_refused() {
    let t = trusted_from(&[statement(OLD_FEED, NEW_FEED, Some(NOW), MANIFEST)]);
    assert!(t.accepts(addr(OLD_FEED), NOW - 1), "still in the overlap");
    assert!(
        !t.accepts(addr(OLD_FEED), NOW),
        "retired at the stated time"
    );
    assert!(t.accepts(addr(NEW_FEED), NOW + 1_000_000));
    assert_eq!(t.active(NOW), vec![addr(NEW_FEED)]);
    assert_eq!(t.retired(NOW), vec![addr(OLD_FEED)]);
}

/// Rollback protection: a replayed statement without a retirement, or a
/// newer one with a later date, cannot bring a retired key back; and a
/// statement endorsing the retired key again does not either.
#[test]
fn retirement_only_moves_earlier_and_a_retired_key_never_returns() {
    let t = trusted_from(&[
        statement(OLD_FEED, NEW_FEED, Some(NOW), MANIFEST),
        statement(OLD_FEED, NEW_FEED, None, MANIFEST),
        statement(OLD_FEED, NEW_FEED, Some(NOW + 1_000), MANIFEST),
        statement(NEW_FEED, OLD_FEED, None, MANIFEST),
    ]);
    assert!(!t.accepts(addr(OLD_FEED), NOW));
    assert!(t.accepts(addr(NEW_FEED), NOW));
}

/// A statement about a key this package never used changes nothing for it,
/// and a chain of rotations carries through.
#[test]
fn rotations_apply_along_the_package_s_own_chain_of_keys() {
    let t = trusted_from(&[statement(STRANGER, NEW_FEED, None, MANIFEST)]);
    assert!(!t.accepts(addr(NEW_FEED), NOW));
    assert!(!t.accepts(addr(STRANGER), NOW));

    let t = trusted_from(&[
        statement(OLD_FEED, NEW_FEED, Some(NOW), MANIFEST),
        statement(NEW_FEED, STRANGER, None, MANIFEST),
    ]);
    assert!(t.accepts(addr(STRANGER), NOW));
    assert!(t.accepts(addr(NEW_FEED), NOW));
    assert!(!t.accepts(addr(OLD_FEED), NOW));
}

// ── the store ───────────────────────────────────────────────────────────────

/// Accepted statements survive a restart (so a retirement is not forgotten),
/// the file is private, and a refused statement is never stored.
#[test]
fn accepted_statements_persist_and_refused_ones_never_do() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("state").join(FILE);
    {
        let keys = FeedKeys::load(file.clone());
        let added = keys.ingest(
            &anchor(),
            &[
                statement(OLD_FEED, NEW_FEED, Some(NOW), MANIFEST),
                statement(OLD_FEED, STRANGER, None, STRANGER),
            ],
        );
        assert_eq!(added, 1);
        assert_eq!(
            keys.ingest(
                &anchor(),
                &[statement(OLD_FEED, NEW_FEED, Some(NOW), MANIFEST)]
            ),
            0
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    let restarted = FeedKeys::load(file.clone());
    let t = restarted.trusted(&anchor(), addr(OLD_FEED));
    assert!(
        !t.accepts(addr(OLD_FEED), NOW),
        "the retirement survived the restart"
    );
    assert!(t.accepts(addr(NEW_FEED), NOW));
    assert!(!t.accepts(addr(STRANGER), NOW));
}

/// The file is a cache of signed facts, not an authority: a statement edited
/// on disk no longer verifies. That makes the whole record unreadable —
/// it might have held a retirement — so no key is trusted (not even the
/// declared one), and the file is never overwritten.
#[test]
fn a_tampered_store_entry_makes_the_record_unreadable() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(FILE);
    FeedKeys::load(file.clone())
        .ingest(&anchor(), &[statement(OLD_FEED, NEW_FEED, None, MANIFEST)]);
    let text = std::fs::read_to_string(&file).unwrap();
    let new_lower = format!("{:?}", addr(NEW_FEED));
    let new_check = addr(NEW_FEED).to_checksum(None);
    let stranger = addr(STRANGER).to_checksum(None);
    let edited = text
        .replace(&new_check, &stranger)
        .replace(&new_lower, &stranger);
    assert_ne!(text, edited, "the test must actually edit the statement");
    std::fs::write(&file, &edited).unwrap();
    let keys = FeedKeys::load(file.clone());
    let t = keys.trusted(&anchor(), addr(OLD_FEED));
    assert!(!t.accepts(addr(STRANGER), NOW));
    assert!(!t.accepts(addr(NEW_FEED), NOW));
    assert!(!t.accepts(addr(OLD_FEED), NOW));
    assert!(keys.damaged().is_some());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), edited);
}

/// Two processes share the file: a save merges what the other one wrote.
#[test]
fn a_save_keeps_what_another_process_wrote() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(FILE);
    let a = FeedKeys::load(file.clone());
    let b = FeedKeys::load(file.clone());
    a.ingest(&anchor(), &[statement(OLD_FEED, NEW_FEED, None, MANIFEST)]);
    b.ingest(
        &anchor(),
        &[statement(OLD_FEED, NEW_FEED, Some(NOW), MANIFEST)],
    );
    let t = FeedKeys::load(file).trusted(&anchor(), addr(OLD_FEED));
    assert!(t.accepts(addr(NEW_FEED), NOW));
    assert!(!t.accepts(addr(OLD_FEED), NOW));
}

// ── through the real feed client ────────────────────────────────────────────

async fn serve(bodies: Vec<String>) -> u16 {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        for body in bodies {
            let (mut sock, _) = l.accept().await.unwrap();
            let mut buf = vec![0u8; 8192];
            let _ = sock.read(&mut buf).await.unwrap();
            let resp = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
        }
    });
    port
}

fn client(port: u16, anchored: bool) -> FeedClient {
    let mut c = FeedClient::for_package(
        &format!("http://127.0.0.1:{port}"),
        addr(OLD_FEED),
        8453,
        "test-curator/pkg",
        None,
    );
    if anchored {
        c.anchor = Some(anchor());
    }
    c
}

/// The server switches to the new key with no manual step: the feed it
/// serves next (carrying the statement) verifies, and so does a later one
/// that no longer carries it, because the statement was kept.
#[tokio::test]
async fn an_installed_package_keeps_verifying_across_the_switch() {
    let rot = statement(OLD_FEED, NEW_FEED, None, MANIFEST);
    let port = serve(vec![
        serde_json::json!({ "positions": [position("p1", OLD_FEED)] }).to_string(),
        serde_json::json!({ "positions": [position("p1", NEW_FEED)], "key_rotations": [rot] })
            .to_string(),
        serde_json::json!({ "positions": [position("p1", NEW_FEED)] }).to_string(),
    ])
    .await;
    let cache = FeedCache::new();
    let c = client(port, true);
    assert_eq!(c.poll_feed("m", &cache).await.unwrap(), 1, "declared key");
    assert_eq!(c.poll_feed("m", &cache).await.unwrap(), 1, "endorsed key");
    assert_eq!(c.poll_feed("m", &cache).await.unwrap(), 1, "statement kept");
    assert!(
        cache
            .get("m", "test-curator/pkg")
            .unwrap()
            .discarded
            .is_empty()
    );
}

/// A feed signed by a key nobody endorsed, or "endorsed" by a statement the
/// manifest key did not sign, is discarded and the freshness clock does not
/// advance.
#[tokio::test]
async fn an_unendorsed_or_self_endorsed_key_is_discarded() {
    let forged = statement(OLD_FEED, STRANGER, None, STRANGER);
    let port = serve(vec![
        serde_json::json!({ "positions": [position("p1", STRANGER)] }).to_string(),
        serde_json::json!({ "positions": [position("p1", STRANGER)], "key_rotations": [forged] })
            .to_string(),
    ])
    .await;
    let cache = FeedCache::new();
    let c = client(port, true);
    for _ in 0..2 {
        assert_eq!(c.poll_feed("m", &cache).await.unwrap(), 0);
        let f = cache.get("m", "test-curator/pkg").unwrap();
        assert!(f.last_success_unix.is_none());
        assert_eq!(f.discarded.len(), 1, "{:?}", f.discarded);
    }
}

/// Once the old key's retirement time has passed, a feed signed with it is
/// discarded — also on the fast status path.
#[tokio::test]
async fn a_retired_key_is_refused_on_both_paths() {
    let past = chrono::Utc::now().timestamp() - 60;
    let rot = statement(OLD_FEED, NEW_FEED, Some(past), MANIFEST);
    let port = serve(vec![
        serde_json::json!({ "positions": [position("p1", OLD_FEED)], "key_rotations": [rot.clone()] })
            .to_string(),
        serde_json::json!({ "status_states": [status("p1", OLD_FEED)], "key_rotations": [rot] })
            .to_string(),
        serde_json::json!({ "status_states": [status("p1", NEW_FEED)] }).to_string(),
    ])
    .await;
    let cache = FeedCache::new();
    let c = client(port, true);
    assert_eq!(c.poll_feed("m", &cache).await.unwrap(), 0);
    assert_eq!(c.poll_status("m", &cache).await.unwrap(), 0);
    assert_eq!(
        c.poll_status("m", &cache).await.unwrap(),
        1,
        "the new key verifies"
    );
}

/// The legacy `[data_feed]` path has no installed manifest, so no curator
/// key to anchor a rotation on: rotations are ignored there.
#[tokio::test]
async fn without_an_anchor_rotations_are_ignored() {
    let rot = statement(OLD_FEED, NEW_FEED, None, MANIFEST);
    let port = serve(vec![
        serde_json::json!({ "positions": [position("p1", NEW_FEED)], "key_rotations": [rot] })
            .to_string(),
    ])
    .await;
    let cache = FeedCache::new();
    assert_eq!(client(port, false).poll_feed("m", &cache).await.unwrap(), 0);
}

// ── canonical encoding, dedupe on content, caps ────────────────

fn with_sig(v: &serde_json::Value, sig: String) -> serde_json::Value {
    let mut v = v.clone();
    v["signature"] = serde_json::json!(sig);
    v
}

fn sig_hex(v: &serde_json::Value) -> String {
    v["signature"]
        .as_str()
        .unwrap()
        .trim_start_matches("0x")
        .to_string()
}

/// The same signed statement in another accepted encoding (no `0x`) is the
/// same statement: not new, not counted, not stored twice.
#[test]
fn a_re_encoded_duplicate_is_ignored() {
    let keys = FeedKeys::new();
    let st = statement(OLD_FEED, NEW_FEED, Some(NOW), MANIFEST);
    assert_eq!(keys.ingest(&anchor(), std::slice::from_ref(&st)), 1);
    let bare = with_sig(&st, sig_hex(&st));
    assert_ne!(bare, st);
    assert!(
        verify_rotation(&bare, &anchor()).is_ok(),
        "an accepted encoding"
    );
    assert_eq!(keys.ingest(&anchor(), &[bare, st.clone()]), 0);
    // A later or absent retirement for the same edge adds nothing either.
    let later = statement(OLD_FEED, NEW_FEED, Some(NOW + 1), MANIFEST);
    let none = statement(OLD_FEED, NEW_FEED, None, MANIFEST);
    assert_eq!(keys.ingest(&anchor(), &[later, none]), 0);
    assert_eq!(keys.rotations(&anchor()).unwrap().len(), 1);
    // An earlier one tightens the edge in place.
    let earlier = statement(OLD_FEED, NEW_FEED, Some(NOW - 1), MANIFEST);
    assert_eq!(keys.ingest(&anchor(), &[earlier]), 1);
    let stored = keys.rotations(&anchor()).unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].from_retired_at, Some(NOW - 1));
}

/// Only one encoding per signature: a second `0x`, uppercase hex, a wrong
/// length, `v` other than 27/28, or high `s` is refused — even though some
/// of these still recover the manifest key.
#[test]
fn non_canonical_signatures_are_refused() {
    use alloy::primitives::U256;
    let st = statement(OLD_FEED, NEW_FEED, None, MANIFEST);
    let hex = sig_hex(&st);
    let mut bytes = alloy::hex::decode(&hex).unwrap();

    let mut bad = vec![
        format!("0x0x{hex}"),
        format!("0x{}", hex.to_uppercase()),
        format!("0x{hex}00"),
        format!("0x{}", &hex[..128]),
    ];
    let mut v01 = bytes.clone();
    v01[64] -= 27;
    bad.push(format!("0x{}", alloy::hex::encode(&v01)));
    // High-s twin: s' = n - s with v flipped recovers the same key.
    let n = U256::from_str_radix(
        "FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFEBAAEDCE6AF48A03BBFD25E8CD0364141",
        16,
    )
    .unwrap();
    let s = U256::from_be_slice(&bytes[32..64]);
    bytes[32..64].copy_from_slice(&(n - s).to_be_bytes::<32>());
    bytes[64] = if bytes[64] == 27 { 28 } else { 27 };
    let high_s = format!("0x{}", alloy::hex::encode(&bytes));
    let twin = alloy::primitives::Signature::try_from(bytes.as_slice()).unwrap();
    let jcs = canonical(&st).unwrap();
    assert_eq!(
        twin.recover_address_from_msg(format!("{DOMAIN_KEY_ROTATION}\n{jcs}").as_bytes())
            .unwrap(),
        addr(MANIFEST),
        "the high-s twin is a valid signature, refused only for its form"
    );
    bad.push(high_s);

    let keys = FeedKeys::new();
    for sig in bad {
        let v = with_sig(&st, sig.clone());
        assert_eq!(
            verify_rotation(&v, &anchor()),
            Err(Refusal::NonCanonicalSignature),
            "{sig}"
        );
        assert_eq!(keys.ingest(&anchor(), &[v]), 0, "{sig}");
    }
}

fn edge_to(i: u8, signer: &str) -> serde_json::Value {
    let mut v = serde_json::json!({
        "schema_version": "1",
        "curator": { "id": CURATOR, "pubkey": addr(MANIFEST) },
        "from": addr(OLD_FEED),
        "to": Address::from([i; 20]),
    });
    sign(&mut v, DOMAIN_KEY_ROTATION, signer);
    v
}

/// A response is read up to MAX_ROTATIONS_PER_RESPONSE entries; the rest are
/// refused as over the limit (a warning), never processed.
#[test]
fn an_over_cap_response_is_truncated_with_a_warning() {
    let raws: Vec<_> = (1..=(MAX_ROTATIONS_PER_RESPONSE as u8 + 3))
        .map(|i| edge_to(i, MANIFEST))
        .collect();
    let (ok, refused) = verify_all(&raws, &anchor());
    assert_eq!(ok.len(), MAX_ROTATIONS_PER_RESPONSE);
    assert_eq!(refused, vec![Refusal::OverCap]);
    let keys = FeedKeys::new();
    assert_eq!(keys.ingest(&anchor(), &raws), MAX_ROTATIONS_PER_RESPONSE);
    let last = Address::from([MAX_ROTATIONS_PER_RESPONSE as u8 + 1; 20]);
    assert!(!keys.trusted(&anchor(), addr(OLD_FEED)).accepts(last, NOW));
}

/// At MAX_EDGES_PER_ANCHOR a new edge is refused (fails closed), but a
/// statement that only tightens a known edge's retirement still lands.
#[test]
fn stored_edges_are_capped_but_retirements_still_tighten() {
    let keys = FeedKeys::new();
    let first: Vec<_> = (1..=MAX_EDGES_PER_ANCHOR as u8)
        .map(|i| edge_to(i, MANIFEST))
        .collect();
    assert_eq!(keys.ingest(&anchor(), &first), MAX_EDGES_PER_ANCHOR);
    let extra = edge_to(MAX_EDGES_PER_ANCHOR as u8 + 1, MANIFEST);
    assert_eq!(keys.ingest(&anchor(), &[extra]), 0);
    assert_eq!(
        keys.rotations(&anchor()).unwrap().len(),
        MAX_EDGES_PER_ANCHOR
    );
    let mut retire = serde_json::json!({
        "schema_version": "1",
        "curator": { "id": CURATOR, "pubkey": addr(MANIFEST) },
        "from": addr(OLD_FEED),
        "to": Address::from([1u8; 20]),
        "from_retired_at": NOW,
    });
    sign(&mut retire, DOMAIN_KEY_ROTATION, MANIFEST);
    assert_eq!(keys.ingest(&anchor(), &[retire]), 1);
    assert!(
        !keys
            .trusted(&anchor(), addr(OLD_FEED))
            .accepts(addr(OLD_FEED), NOW)
    );
}

/// A reader in another process sees what the running server persisted.
#[test]
fn rotations_fresh_reads_what_another_process_stored() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(FILE);
    let reader = FeedKeys::load(file.clone());
    FeedKeys::load(file).ingest(
        &anchor(),
        &[statement(OLD_FEED, NEW_FEED, Some(NOW), MANIFEST)],
    );
    assert!(reader.rotations(&anchor()).unwrap().is_empty());
    assert_eq!(reader.rotations_fresh(&anchor()).unwrap().len(), 1);
}

// ── unreadable record, refusal memory, lock, null lists ──────────────────────

/// A malformed record keeps every retirement — nothing is trusted, the
/// file is left exactly as it was (no new statement overwrites it), health
/// says so plainly, and the store recovers by itself once it is repaired.
#[test]
fn a_malformed_record_never_drops_a_retirement() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(FILE);
    FeedKeys::load(file.clone()).ingest(
        &anchor(),
        &[statement(OLD_FEED, NEW_FEED, Some(NOW), MANIFEST)],
    );
    let good = std::fs::read_to_string(&file).unwrap();
    let broken = format!("{}]", good);
    std::fs::write(&file, &broken).unwrap();

    let keys = FeedKeys::load(file.clone());
    // A feed now serving only the plain endorsement cannot revive OLD.
    assert_eq!(
        keys.ingest(&anchor(), &[statement(OLD_FEED, NEW_FEED, None, MANIFEST)]),
        0
    );
    let t = keys.trusted(&anchor(), addr(OLD_FEED));
    assert!(
        !t.accepts(addr(OLD_FEED), NOW - 10),
        "not even before the retirement"
    );
    assert!(!t.accepts(addr(NEW_FEED), NOW));
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        broken,
        "left untouched"
    );
    let health = keys.damaged().expect("health says so");
    assert_eq!(health["state"], "unreadable");
    assert!(health["note"].as_str().unwrap().contains("not trusting"));

    // Another format version is unreadable too, never "empty".
    let other = good.replacen("\"version\": 1", "\"version\": 2", 1);
    assert_ne!(other, good);
    std::fs::write(&file, &other).unwrap();
    assert!(FeedKeys::load(file.clone()).damaged().is_some());

    // Repaired: picked up again by the same process, retirement intact.
    std::fs::write(&file, &good).unwrap();
    assert!(keys.damaged().is_none());
    let t = keys.trusted(&anchor(), addr(OLD_FEED));
    assert!(!t.accepts(addr(OLD_FEED), NOW));
    assert!(t.accepts(addr(NEW_FEED), NOW));
}

/// An entry the file holds under ANOTHER anchor (an attacker key with
/// self-signed statements) is never consulted for the installed anchor.
#[test]
fn a_substituted_anchor_in_the_file_is_never_consulted() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(FILE);
    let theirs = Anchor::new(CURATOR, addr(STRANGER));
    let mut forged = serde_json::json!({
        "schema_version": "1",
        "curator": { "id": CURATOR, "pubkey": addr(STRANGER) },
        "from": addr(OLD_FEED), "to": addr(STRANGER),
    });
    sign(&mut forged, DOMAIN_KEY_ROTATION, STRANGER);
    let keys = FeedKeys::load(file.clone());
    assert_eq!(keys.ingest(&theirs, &[forged]), 1);
    let reloaded = FeedKeys::load(file);
    assert!(reloaded.damaged().is_none());
    let t = reloaded.trusted(&anchor(), addr(OLD_FEED));
    assert!(!t.accepts(addr(STRANGER), NOW));
    assert!(t.accepts(addr(OLD_FEED), NOW));
}

/// A statement refused once is remembered and not verified again; a
/// flood is looked at only up to the per-response cap.
#[test]
fn refused_statements_are_remembered_and_a_flood_is_capped() {
    let keys = FeedKeys::new();
    let junk: Vec<_> = (1..=200u8).map(|i| edge_to(i, STRANGER)).collect();
    assert_eq!(keys.ingest(&anchor(), &junk), 0);
    assert_eq!(keys.lock().refused.len(), MAX_ROTATIONS_PER_RESPONSE);
    assert_eq!(keys.ingest(&anchor(), &junk), 0);
    assert_eq!(keys.lock().refused.len(), MAX_ROTATIONS_PER_RESPONSE);
    assert!(keys.rotations(&anchor()).unwrap().is_empty());
}

/// The save takes the file lock; while another holder keeps it, the
/// change stays in memory and is saved on the next ingest.
#[cfg(unix)]
#[test]
fn a_busy_file_lock_defers_the_save_without_losing_it() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(FILE);
    let keys = FeedKeys::load(file.clone());
    let lock_file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(file.with_extension("lock"))
        .unwrap();
    let held = crate::file_lock::ExclusiveFileLock::try_lock(lock_file)
        .unwrap()
        .unwrap();
    assert_eq!(
        keys.ingest(
            &anchor(),
            &[statement(OLD_FEED, NEW_FEED, Some(NOW), MANIFEST)]
        ),
        1
    );
    assert!(!file.exists(), "nothing written while the lock is held");
    assert!(keys.lock().dirty);
    drop(held);
    keys.ingest(&anchor(), &[]);
    assert!(!keys.lock().dirty);
    let t = FeedKeys::load(file).trusted(&anchor(), addr(OLD_FEED));
    assert!(!t.accepts(addr(OLD_FEED), NOW));
}

/// `"key_rotations": null` (or a non-list) reads as absent; the feed
/// still verifies. A statement served only on /v1/status reaches the
/// feed path.
#[tokio::test]
async fn null_rotations_are_absent_and_status_rotations_reach_the_feed() {
    let rot = statement(OLD_FEED, NEW_FEED, None, MANIFEST);
    let port = serve(vec![
        serde_json::json!({ "positions": [position("p1", OLD_FEED)], "key_rotations": null })
            .to_string(),
        serde_json::json!({ "positions": [position("p1", OLD_FEED)], "key_rotations": {"x": 1} })
            .to_string(),
        serde_json::json!({ "status_states": [status("p1", OLD_FEED)], "key_rotations": [rot] })
            .to_string(),
        serde_json::json!({ "positions": [position("p1", NEW_FEED)] }).to_string(),
    ])
    .await;
    let cache = FeedCache::new();
    let c = client(port, true);
    assert_eq!(c.poll_feed("m", &cache).await.unwrap(), 1, "null is absent");
    assert_eq!(
        c.poll_feed("m", &cache).await.unwrap(),
        1,
        "an object is absent"
    );
    assert_eq!(c.poll_status("m", &cache).await.unwrap(), 1);
    assert_eq!(
        c.poll_feed("m", &cache).await.unwrap(),
        1,
        "learned on /v1/status"
    );
}

// ── refusal memory scoped to the anchor ────────────────────────

/// A statement refused under one anchor (here: a misconfigured curator key)
/// is still accepted under the anchor that signed it.
#[test]
fn a_statement_refused_under_one_anchor_is_accepted_under_another() {
    let keys = FeedKeys::new();
    let wrong = Anchor::new(CURATOR, addr(STRANGER));
    let st = statement(OLD_FEED, NEW_FEED, None, MANIFEST);
    assert_eq!(keys.ingest(&wrong, std::slice::from_ref(&st)), 0);
    assert_eq!(
        keys.lock().refused.len(),
        1,
        "remembered for the wrong anchor"
    );
    assert_eq!(keys.ingest(&anchor(), &[st]), 1);
    assert!(
        keys.trusted(&anchor(), addr(OLD_FEED))
            .accepts(addr(NEW_FEED), NOW)
    );
}

/// A statement claiming a retirement is never remembered as refused, so a
/// retirement for a known edge is verified again, even under the same
/// anchor and with the same bytes, after any refusal.
#[test]
fn a_retirement_is_always_verified_again() {
    let keys = FeedKeys::new();
    let wrong = Anchor::new(CURATOR, addr(STRANGER));
    assert_eq!(
        keys.ingest(&anchor(), &[statement(OLD_FEED, NEW_FEED, None, MANIFEST)]),
        1
    );
    let retire = statement(OLD_FEED, NEW_FEED, Some(NOW), MANIFEST);
    // Refused under the wrong anchor, then the same anchor sees a corrupted
    // copy first: neither refusal is remembered.
    assert_eq!(keys.ingest(&wrong, std::slice::from_ref(&retire)), 0);
    let mut corrupted = retire.clone();
    corrupted["signature"] = serde_json::json!(format!("0x{}", "0".repeat(130)));
    assert_eq!(keys.ingest(&anchor(), &[corrupted]), 0);
    assert!(
        keys.lock().refused.is_empty(),
        "no retirement refusal is remembered"
    );
    assert_eq!(
        keys.ingest(&anchor(), &[retire]),
        1,
        "verified again and accepted"
    );
    assert!(
        !keys
            .trusted(&anchor(), addr(OLD_FEED))
            .accepts(addr(OLD_FEED), NOW)
    );
}
