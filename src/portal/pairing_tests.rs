//! Pairing by link against a simulated page (the page's steps, built from the
//! same primitives the page-vector tests pin) and an in-memory code mailbox.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use alloy::signers::SignerSync;
use alloy::signers::local::PrivateKeySigner;
use curve25519_dalek::scalar::Scalar;

use super::*;
use crate::portal::cpace;
use crate::relay::transport::{HttpRequest, HttpResponse, Method};

const START: u64 = 1_800_000_000;

/// The page's side of one attempt.
struct PageAttempt {
    ya: Zeroizing<Scalar>,
    ya_share: [u8; 32],
}

fn page_hello(l: &[u8; 32], pv: &str) -> (PageAttempt, Vec<u8>) {
    let sid = PageTokens::code(l).m;
    let g = cpace::calculate_generator(l, &keys::ci(), &sid);
    let ya = cpace::sample_scalar(|b| {
        use rand::RngCore;
        rand::rngs::OsRng.fill_bytes(b)
    });
    let ya_share = cpace::scalar_mult(&ya, &g);
    let body = format!(
        r#"{{"v":1,"t":"hello","pv":{pv},"ya":"{}"}}"#,
        B64.encode(ya_share)
    );
    (PageAttempt { ya, ya_share }, body.into_bytes())
}

/// What the page derives from Orbit's share; `None` when Orbit's tag is wrong.
fn page_keys(l: &[u8; 32], a: &PageAttempt, share: &[u8]) -> Option<(SessionKeys, [u8; 32])> {
    let v: serde_json::Value = serde_json::from_slice(share).ok()?;
    if v["t"] != "share" {
        return None;
    }
    let sid = PageTokens::code(l).m;
    let yb: [u8; 32] = b64_exact(v["yb"].as_str()?)?;
    let k = cpace::scalar_mult_vfy(&a.ya, &yb)?;
    let isk = cpace::isk(&sid, k.as_slice(), &a.ya_share, b"", &yb, b"");
    let th = keys::transcript_hash(&sid, &a.ya_share, "[1]", &yb, 1);
    let keys = SessionKeys::from_isk(isk);
    let tag: [u8; 32] = b64_exact(v["tag"].as_str()?)?;
    (tag == keys.orbit_tag(&th)).then_some((keys, th))
}

#[derive(Clone)]
enum Sign {
    With(PrivateKeySigner),
    Garbage,
}

#[derive(Clone)]
struct PagePlan {
    sign: Sign,
    /// "Valid until" relative to now, seconds.
    until_in: i64,
    wrong_tag: bool,
    wrong_session: bool,
    /// The page starts over instead of sending its login, this many attempts on; 0: it doesn't.
    leaves: u32,
    pv: &'static str,
}

impl PagePlan {
    fn good(signer: &PrivateKeySigner) -> Self {
        Self {
            sign: Sign::With(signer.clone()),
            until_in: 7 * 86_400,
            wrong_tag: false,
            wrong_session: false,
            leaves: 0,
            pv: "[1]",
        }
    }
}

fn page_login(
    keys: &SessionKeys,
    th: &[u8; 32],
    plan: &PagePlan,
    now: u64,
    sid: &[u8; 16],
    seq: u32,
) -> Vec<u8> {
    let until = ((now as i64 / 60) * 60 + plan.until_in) as u64;
    let session = if plan.wrong_session {
        "0".repeat(32)
    } else {
        keys::session_text(th)
    };
    let message = login_text(&session, &format_utc_minute(until).unwrap());
    let (signature, signer) = match &plan.sign {
        Sign::With(s) => {
            let sig = s.sign_message_sync(message.as_bytes()).unwrap();
            (
                format!("0x{}", hex::encode(sig.as_bytes())),
                serde_json::Value::Null,
            )
        }
        Sign::Garbage => (format!("0x{}", "11".repeat(65)), serde_json::Value::Null),
    };
    let tag = if plan.wrong_tag {
        [0u8; 32]
    } else {
        // The page's tag, as the page computes it: HMAC(Kp, "page|" ‖ th).
        use hmac::Mac;
        let kp = keys::tests_kp(keys);
        let mut m = <hmac::Hmac<sha2::Sha256> as Mac>::new_from_slice(kp.as_slice()).unwrap();
        m.update(b"page|");
        m.update(th);
        m.finalize().into_bytes().into()
    };
    let body = serde_json::json!({
        "v": 1, "t": "login", "tag": B64.encode(tag), "message": message,
        "signature": signature, "signer_address": signer,
    });
    keys::tests_seal_p2o_code(keys, sid, seq, body.to_string().as_bytes())
}

/// The in-memory code mailbox, with the page acting on what Orbit writes.
struct Fake {
    l: [u8; 32],
    plans: Vec<PagePlan>,
    clock: Arc<AtomicU64>,
    p2o: Mutex<BTreeMap<u32, Vec<u8>>>,
    o2p: Mutex<BTreeMap<u32, Vec<u8>>>,
    attempt: Mutex<Option<PageAttempt>>,
    page_keys: Mutex<BTreeMap<u32, SessionKeys>>,
    closed: AtomicBool,
    reads: AtomicU64,
}

impl Fake {
    fn new(l: [u8; 32], plans: Vec<PagePlan>, clock: Arc<AtomicU64>) -> Arc<Self> {
        let f = Arc::new(Self {
            l,
            plans,
            clock,
            p2o: Mutex::new(BTreeMap::new()),
            o2p: Mutex::new(BTreeMap::new()),
            attempt: Mutex::new(None),
            page_keys: Mutex::new(BTreeMap::new()),
            closed: AtomicBool::new(false),
            reads: AtomicU64::new(0),
        });
        f.hello(1);
        f
    }

    fn plan(&self, attempt: u32) -> &PagePlan {
        &self.plans[(attempt as usize - 1).min(self.plans.len() - 1)]
    }

    fn hello(&self, attempt: u32) {
        let (a, body) = page_hello(&self.l, self.plan(attempt).pv);
        *self.attempt.lock().unwrap() = Some(a);
        self.p2o.lock().unwrap().insert(2 * attempt - 1, body);
    }

    /// The page's move after Orbit wrote o2p `seq`.
    fn on_o2p(&self, seq: u32, body: &[u8]) {
        let attempt = seq.div_ceil(2);
        let sid = PageTokens::code(&self.l).m;
        if seq % 2 == 1 {
            let derived = {
                let a = self.attempt.lock().unwrap();
                let Some(a) = a.as_ref() else { return };
                page_keys(&self.l, a, body)
            };
            let leaves = self.plan(attempt).leaves;
            if derived.is_some() && leaves > 0 {
                if attempt + leaves <= MAX_ATTEMPTS {
                    self.hello(attempt + leaves);
                }
            } else if let Some((keys, th)) = derived {
                let now = self.clock.load(Ordering::SeqCst);
                let login = page_login(&keys, &th, self.plan(attempt), now, &sid, seq + 1);
                self.page_keys.lock().unwrap().insert(seq + 1, keys);
                self.p2o.lock().unwrap().insert(seq + 1, login);
            } else if attempt < MAX_ATTEMPTS {
                self.hello(attempt + 1);
            }
        } else {
            let keys = self.page_keys.lock().unwrap();
            let paired = keys
                .get(&seq)
                .and_then(|k| keys::tests_open_o2p_code(k, &sid, seq, body))
                .map(|p| serde_json::from_slice::<serde_json::Value>(&p).unwrap())
                .is_some_and(|v| v["t"] == "paired");
            drop(keys);
            if !paired && attempt < MAX_ATTEMPTS {
                self.hello(attempt + 1);
            }
        }
    }

    fn page_result(&self, seq: u32) -> Option<serde_json::Value> {
        let sid = PageTokens::code(&self.l).m;
        let body = self.o2p.lock().unwrap().get(&seq).cloned()?;
        let keys = self.page_keys.lock().unwrap();
        let plain = keys::tests_open_o2p_code(keys.get(&seq)?, &sid, seq, &body)?;
        serde_json::from_slice(&plain).ok()
    }
}

struct FakeTransport(Arc<Fake>);

impl crate::relay::Transport for FakeTransport {
    fn send(&self, req: HttpRequest) -> impl Future<Output = Result<HttpResponse, String>> + Send {
        let f = self.0.clone();
        async move {
            let h = |n: &str| {
                req.headers
                    .iter()
                    .find(|(k, _)| *k == n)
                    .map(|(_, v)| v.clone())
            };
            let ok = |status: u16| HttpResponse {
                status,
                ..Default::default()
            };
            if f.closed.load(Ordering::SeqCst) {
                return Ok(ok(404));
            }
            Ok(match (req.method, req.url.ends_with("/v1/mailbox")) {
                (Method::Delete, true) => {
                    f.closed.store(true, Ordering::SeqCst);
                    ok(204)
                }
                (Method::Get, false) => {
                    f.reads.fetch_add(1, Ordering::SeqCst);
                    // Each poll lets time pass, as a long poll would.
                    f.clock.fetch_add(25, Ordering::SeqCst);
                    let after: u32 = h("x-relay-after").unwrap().parse().unwrap();
                    let p2o = f.p2o.lock().unwrap();
                    match p2o.range(after + 1..).next() {
                        Some((seq, body)) => HttpResponse {
                            status: 200,
                            headers: vec![("x-relay-seq".into(), seq.to_string())],
                            body: body.clone(),
                        },
                        None => ok(204),
                    }
                }
                (Method::Put, false) => {
                    let seq: u32 = h("x-relay-seq").unwrap().parse().unwrap();
                    if f.o2p
                        .lock()
                        .unwrap()
                        .insert(seq, req.body.clone())
                        .is_some()
                    {
                        return Ok(ok(409));
                    }
                    f.on_o2p(seq, &req.body);
                    ok(201)
                }
                _ => ok(400),
            })
        }
    }
}

/// Owners of the managed wallets, by plain ecrecover (the live check also reads
/// them on chain and accepts EIP-1271).
struct Owners(Vec<Address>);

impl OwnerCheck for Owners {
    fn owner(
        &self,
        message: &str,
        signature: &[u8],
        _hint: Option<Address>,
    ) -> impl Future<Output = Result<Address, Refusal>> + Send {
        let got = alloy::primitives::Signature::try_from(signature)
            .ok()
            .and_then(|s| s.recover_address_from_msg(message.as_bytes()).ok());
        let r = match got {
            None => Err(Refusal::BadSignature),
            Some(a) if self.0.contains(&a) => Ok(a),
            Some(_) => Err(Refusal::NotOwner),
        };
        async move { r }
    }
}

struct Run {
    outcome: Outcome,
    fake: Arc<Fake>,
    stored: Vec<StoredPairing>,
}

async fn run(plans: Vec<PagePlan>, owners: Vec<Address>) -> Run {
    let clock = Arc::new(AtomicU64::new(START));
    let (l, _url) = new_link();
    let fake = Fake::new(*l, plans, clock.clone());
    let client = Client::new(
        FakeTransport(fake.clone()),
        "http://127.0.0.1:1",
        "http://127.0.0.1:2",
    )
    .unwrap();
    let mb = PortalMailbox::code(&l, START);
    let stored = Mutex::new(Vec::new());
    let c = clock.clone();
    let outcome = run_code_session(
        &client,
        &mb,
        l,
        &Owners(owners),
        |p: &StoredPairing| {
            stored
                .lock()
                .unwrap()
                .push(serde_json::from_value(serde_json::to_value(p).unwrap()).unwrap());
            Ok(())
        },
        move || c.load(Ordering::SeqCst),
        |_| Box::pin(async {}),
    )
    .await;
    Run {
        outcome,
        fake,
        stored: stored.into_inner().unwrap(),
    }
}

#[tokio::test]
async fn an_owner_pairs_and_the_page_gets_its_signed_expiry() {
    let owner = PrivateKeySigner::random();
    let r = run(vec![PagePlan::good(&owner)], vec![owner.address()]).await;
    let Outcome::Paired {
        pairing_id,
        owner: got,
        expires_at,
    } = r.outcome.clone()
    else {
        panic!("{:?}", r.outcome)
    };
    assert_eq!(got, owner.address());
    // The page signed "Valid until" = now rounded to the minute + 7 days; that is the expiry.
    assert_eq!(expires_at % 60, 0);
    assert!(expires_at > START + 7 * 86_400 - 120 && expires_at <= START + 7 * 86_400 + 600);
    let paired = r.fake.page_result(2).expect("the page reads step 4");
    assert_eq!(paired["t"], "paired");
    assert_eq!(paired["pairing_id"], pairing_id);
    assert_eq!(paired["expires_at"], expires_at);
    assert_eq!(paired["pv"], 1);
    // Stored: one row with S and the inbox (t_o), expiring when the login said.
    assert_eq!(r.stored.len(), 1);
    let row = &r.stored[0];
    assert_eq!(row.id, pairing_id);
    assert_eq!(row.expires_unix as u64, expires_at);
    assert_eq!(row.secret.len(), 64);
    assert_eq!(
        row.inbox.expires_at,
        expires_at.min(row.created_unix as u64 + 7 * 86_400)
    );
    // The code mailbox is deleted at the end.
    assert!(r.fake.closed.load(Ordering::SeqCst));
}

#[tokio::test]
async fn a_wrong_page_tag_ends_the_link_at_once() {
    let owner = PrivateKeySigner::random();
    let mut bad = PagePlan::good(&owner);
    bad.wrong_tag = true;
    let r = run(vec![bad, PagePlan::good(&owner)], vec![owner.address()]).await;
    assert_eq!(
        r.outcome,
        Outcome::NotPaired {
            last: Some(Refusal::BadTag)
        }
    );
    assert!(r.stored.is_empty());
    // No second attempt was answered under this L.
    assert!(!r.fake.o2p.lock().unwrap().contains_key(&3));
    assert!(r.fake.closed.load(Ordering::SeqCst));
}

#[tokio::test]
async fn someone_who_is_not_an_owner_uses_the_three_attempts_and_nothing_is_kept() {
    let owner = PrivateKeySigner::random();
    let stranger = PrivateKeySigner::random();
    let r = run(vec![PagePlan::good(&stranger)], vec![owner.address()]).await;
    assert_eq!(
        r.outcome,
        Outcome::NotPaired {
            last: Some(Refusal::NotOwner)
        }
    );
    assert!(r.stored.is_empty());
    for seq in [2, 4, 6] {
        assert_eq!(
            r.fake.page_result(seq).unwrap()["code"],
            "not_owner",
            "slot {seq}"
        );
    }
    assert!(r.fake.closed.load(Ordering::SeqCst));
}

#[tokio::test]
async fn a_bad_signature_then_a_good_one_pairs_on_the_second_attempt() {
    let owner = PrivateKeySigner::random();
    let mut garbage = PagePlan::good(&owner);
    garbage.sign = Sign::Garbage;
    let r = run(vec![garbage, PagePlan::good(&owner)], vec![owner.address()]).await;
    assert!(
        matches!(r.outcome, Outcome::Paired { .. }),
        "{:?}",
        r.outcome
    );
    assert_eq!(r.fake.page_result(2).unwrap()["code"], "bad_signature");
    assert_eq!(r.fake.page_result(4).unwrap()["t"], "paired");
}

fn leaving(owner: &PrivateKeySigner) -> PagePlan {
    PagePlan {
        leaves: 1,
        ..PagePlan::good(owner)
    }
}

#[tokio::test]
async fn a_page_that_starts_over_pairs_on_its_next_attempt() {
    let owner = PrivateKeySigner::random();
    let r = run(
        vec![leaving(&owner), PagePlan::good(&owner)],
        vec![owner.address()],
    )
    .await;
    assert!(
        matches!(r.outcome, Outcome::Paired { .. }),
        "{:?}",
        r.outcome
    );
    assert_eq!(r.fake.page_result(4).unwrap()["t"], "paired");
    // Nothing was said about the login that never came.
    assert!(!r.fake.o2p.lock().unwrap().contains_key(&2));
    assert_eq!(r.stored.len(), 1);
}

#[tokio::test]
async fn attempts_the_page_left_count_towards_the_three() {
    let owner = PrivateKeySigner::random();
    let r = run(vec![leaving(&owner)], vec![owner.address()]).await;
    assert_eq!(r.outcome, Outcome::NotPaired { last: None });
    let o2p = r.fake.o2p.lock().unwrap();
    assert_eq!(o2p.keys().copied().collect::<Vec<_>>(), [1, 3, 5]);
    assert!(r.stored.is_empty());
    assert!(r.fake.closed.load(Ordering::SeqCst));
}

#[tokio::test]
async fn attempts_the_page_skips_are_used_up() {
    let owner = PrivateKeySigner::random();
    let to_the_third = PagePlan {
        leaves: 2,
        ..PagePlan::good(&owner)
    };
    let good = PagePlan::good(&owner);
    let r = run(
        vec![to_the_third.clone(), good.clone(), good.clone()],
        vec![owner.address()],
    )
    .await;
    assert!(
        matches!(r.outcome, Outcome::Paired { .. }),
        "{:?}",
        r.outcome
    );
    assert_eq!(r.fake.page_result(6).unwrap()["t"], "paired");
    let answered = |r: &Run| {
        r.fake
            .o2p
            .lock()
            .unwrap()
            .keys()
            .copied()
            .collect::<Vec<_>>()
    };
    assert_eq!(answered(&r), [1, 5, 6]);

    // Refused on the third: the link is over.
    let stranger = PagePlan::good(&PrivateKeySigner::random());
    let r = run(vec![to_the_third, good, stranger], vec![owner.address()]).await;
    assert_eq!(
        r.outcome,
        Outcome::NotPaired {
            last: Some(Refusal::NotOwner)
        }
    );
    assert_eq!(answered(&r), [1, 5, 6]);
    assert!(r.stored.is_empty());
    assert!(r.fake.closed.load(Ordering::SeqCst));
}

#[tokio::test]
async fn a_wrong_tag_after_starting_over_still_ends_the_link() {
    let owner = PrivateKeySigner::random();
    let mut bad = PagePlan::good(&owner);
    bad.wrong_tag = true;
    let r = run(
        vec![leaving(&owner), bad, PagePlan::good(&owner)],
        vec![owner.address()],
    )
    .await;
    assert_eq!(
        r.outcome,
        Outcome::NotPaired {
            last: Some(Refusal::BadTag)
        }
    );
    assert!(!r.fake.o2p.lock().unwrap().contains_key(&5));
    assert!(r.stored.is_empty());
}

#[tokio::test]
async fn valid_until_must_be_ahead_and_at_most_seven_days() {
    let owner = PrivateKeySigner::random();
    let mut long = PagePlan::good(&owner);
    long.until_in = 8 * 86_400;
    let r = run(vec![long], vec![owner.address()]).await;
    assert_eq!(
        r.outcome,
        Outcome::NotPaired {
            last: Some(Refusal::BadMessage)
        }
    );
    let mut past = PagePlan::good(&owner);
    past.until_in = -3_600;
    let r = run(vec![past], vec![owner.address()]).await;
    assert_eq!(
        r.outcome,
        Outcome::NotPaired {
            last: Some(Refusal::Expired)
        }
    );
    assert!(r.stored.is_empty());
}

#[tokio::test]
async fn a_login_for_another_session_is_refused() {
    let owner = PrivateKeySigner::random();
    let mut other = PagePlan::good(&owner);
    other.wrong_session = true;
    let r = run(vec![other], vec![owner.address()]).await;
    assert_eq!(
        r.outcome,
        Outcome::NotPaired {
            last: Some(Refusal::BadMessage)
        }
    );
}

#[tokio::test]
async fn a_page_without_a_version_this_orbit_speaks_is_refused_in_the_clear() {
    let owner = PrivateKeySigner::random();
    let mut v2 = PagePlan::good(&owner);
    v2.pv = "[2]";
    let r = run(vec![v2], vec![owner.address()]).await;
    assert_eq!(
        r.outcome,
        Outcome::NotPaired {
            last: Some(Refusal::PvUnsupported)
        }
    );
    let first = r.fake.o2p.lock().unwrap().get(&1).cloned().unwrap();
    let v: serde_json::Value = serde_json::from_slice(&first).unwrap();
    assert_eq!(
        v,
        serde_json::json!({"v": 1, "t": "refused", "code": "pv_unsupported"})
    );
}

#[test]
fn the_hello_is_parsed_strictly() {
    let l = [9u8; 32];
    let (_, good) = page_hello(&l, "[1]");
    assert!(answer_hello(&l, &good).is_ok());
    let text = String::from_utf8(good).unwrap();
    let extra = text.replacen("{", r#"{"x":1,"#, 1);
    assert_eq!(
        answer_hello(&l, extra.as_bytes()).unwrap_err(),
        Refusal::BadMessage
    );
    let dup = text.replacen(r#""v":1,"#, r#""v":1,"v":1,"#, 1);
    assert_eq!(
        answer_hello(&l, dup.as_bytes()).unwrap_err(),
        Refusal::BadMessage
    );
    let identity = format!(
        r#"{{"v":1,"t":"hello","pv":[1],"ya":"{}"}}"#,
        B64.encode([0u8; 32])
    );
    assert_eq!(
        answer_hello(&l, identity.as_bytes()).unwrap_err(),
        Refusal::BadMessage
    );
    let padded = text.replacen(r#""ya":""#, r#""ya":"=="#, 1);
    assert_eq!(
        answer_hello(&l, padded.as_bytes()).unwrap_err(),
        Refusal::BadMessage
    );
}

#[test]
fn the_login_text_is_the_pages_byte_for_byte() {
    let v: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/testdata/portal-v1-pairing-vectors.json"
        ))
        .unwrap(),
    )
    .unwrap();
    assert_eq!(v["pairing_days"], PAIRING_MAX_DAYS);
    for c in v["cases"].as_array().unwrap() {
        let until = START - START % 60 + 7 * 86_400;
        assert_eq!(
            login_text(
                c["session"].as_str().unwrap(),
                &format_utc_minute(until).unwrap()
            ),
            c["login_text"].as_str().unwrap()
        );
    }
    let minute = START - START % 60;
    assert_eq!(
        parse_utc_minute(&format_utc_minute(minute).unwrap()),
        Some(minute)
    );
    // Only the canonical spelling.
    assert_eq!(parse_utc_minute("2027-1-15 08:00"), None);
    assert_eq!(parse_utc_minute("2027-01-15 08:00:00"), None);
    assert_eq!(parse_utc_minute("2027-01-15T08:00"), None);
}
