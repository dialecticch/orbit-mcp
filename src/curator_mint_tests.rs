use super::*;
use alloy::signers::local::PrivateKeySigner;
use std::sync::{Arc, Mutex};

/// Anvil's first key: a stand-in operator.
const OPERATOR_KEY: &str = "0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80";
const SAFE: &str = "0x1111111111111111111111111111111111111111";

fn operator() -> PrivateKeySigner {
    OPERATOR_KEY.parse().unwrap()
}

#[derive(Clone, Default)]
struct Seen {
    bodies: Arc<Mutex<Vec<serde_json::Value>>>,
    payment_headers: Arc<Mutex<Vec<String>>>,
    residence_headers: Arc<Mutex<Vec<String>>>,
}

/// A scripted curator: answers every register call with `(status, body)` and
/// records what it was sent.
async fn curator(status: u16, answer: serde_json::Value) -> (String, Seen) {
    let seen = Seen::default();
    let s = seen.clone();
    let app = axum::Router::new().route(
        "/v1/register",
        axum::routing::post(
            move |headers: axum::http::HeaderMap,
                  axum::Json(body): axum::Json<serde_json::Value>| {
                let s = s.clone();
                let answer = answer.clone();
                async move {
                    s.bodies.lock().unwrap().push(body);
                    if let Some(v) = headers.get("x-orbit-residence") {
                        s.residence_headers
                            .lock()
                            .unwrap()
                            .push(v.to_str().unwrap_or_default().to_string());
                    }
                    for name in ["x-payment", "payment-signature"] {
                        if let Some(v) = headers.get(name) {
                            s.payment_headers
                                .lock()
                                .unwrap()
                                .push(v.to_str().unwrap_or_default().to_string());
                        }
                    }
                    (
                        axum::http::StatusCode::from_u16(status).unwrap(),
                        axum::Json(answer),
                    )
                }
            },
        ),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (url, seen)
}

fn minted(state: Option<&str>) -> serde_json::Value {
    let mut v = serde_json::json!({
        "receipt": {"key_id": "k1", "last4": "abcd", "expires_ns": 0, "safe": SAFE},
        "secret": {"api_key": "dlk_test_key_abcd"},
    });
    if let Some(s) = state {
        v["key_state"] = serde_json::json!(s);
    }
    v
}

fn request(endpoint: &str, issued_at: i64) -> MintRequest<'_> {
    MintRequest {
        endpoint,
        curator: "dialectic",
        safe: SAFE.parse().unwrap(),
        chain_id: 8453,
        issued_at,
        code: Some("ORB-TEST-CODE".into()),
        residence_ticket: None,
    }
}

#[tokio::test]
async fn register_without_payment_header() {
    let (url, seen) = curator(200, minted(Some("confirmed"))).await;
    let dir = tempfile::tempdir().unwrap();
    let store = crate::credentials::CredentialStore::new(dir.path().join("credentials"));
    let outcome = mint(
        &reqwest::Client::new(),
        &request(&url, 1_763_700_000),
        &operator(),
        &store,
    )
    .await
    .unwrap();
    assert!(
        matches!(
            outcome,
            Outcome::Minted {
                key_state: KeyState::Confirmed,
                ..
            }
        ),
        "{outcome:?}"
    );
    // One call, no payment header of any kind, and the body says free.
    let bodies = seen.bodies.lock().unwrap().clone();
    assert_eq!(bodies.len(), 1);
    assert!(seen.payment_headers.lock().unwrap().is_empty());
    let b = &bodies[0];
    assert_eq!(b["mint"], "free");
    assert_eq!(b["code"], "ORB-TEST-CODE");
    assert_eq!(b["chain_id"], 8453);
    let keys: std::collections::BTreeSet<_> = b.as_object().unwrap().keys().cloned().collect();
    assert_eq!(
        keys,
        [
            "aud",
            "chain_id",
            "code",
            "issued_at",
            "mint",
            "operator",
            "safe",
            "sig"
        ]
        .into_iter()
        .map(String::from)
        .collect()
    );
    // The key went to the store, filed under the Safe.
    assert!(
        store
            .key_for_safe("dialectic", SAFE.parse().unwrap())
            .is_some()
    );
}

#[tokio::test]
async fn mint_request_signed_by_operator() {
    // The JCS bytes, pinned: keys sorted, no spaces, integer issued_at, the
    // Safe exactly as sent (EIP-55).
    let safe = SAFE.parse::<Address>().unwrap().to_checksum(None);
    let message = mint_message("https://feed.dialectic.com", &safe, 8453, 1_763_700_000);
    assert_eq!(
        String::from_utf8(message.clone()).unwrap(),
        "dialectic-register/1\n{\"aud\":\"https://feed.dialectic.com\",\"chain_id\":8453,\"issued_at\":1763700000,\"safe\":\"0x1111111111111111111111111111111111111111\"}"
    );
    let body = signed_body(
        &request("https://feed.dialectic.com/", 1_763_700_000),
        &operator(),
    )
    .await
    .unwrap();
    assert_eq!(body["operator"], operator().address().to_checksum(None));
    assert_eq!(body["issued_at"], 1_763_700_000);
    assert_eq!(body["aud"], "https://feed.dialectic.com");
    // The signature recovers to the operator over exactly those bytes.
    let sig: alloy::primitives::Signature = body["sig"].as_str().unwrap().parse().unwrap();
    assert_eq!(
        sig.recover_address_from_msg(&message).unwrap(),
        operator().address()
    );
    assert_eq!(body["sig"].as_str().unwrap().len(), 2 + 65 * 2);
    // A cross-check vector for the curator (RFC 6979 signatures are deterministic).
    assert_eq!(body["sig"], PINNED_SIG);
}

/// `sig` for [`mint_message`]`("https://feed.dialectic.com", SAFE, 8453, 1763700000)`
/// signed by anvil key 0.
const PINNED_SIG: &str = "0x6ce44bf72fca0d25bfaf184c75ed5a4c675c1a1689aac3aa86a12355e5c95fcb74503b6bf933bd3e0ff837d135eb972d6b8cf6a868bfcd74d74d8702d3354e4f1b";

#[tokio::test]
async fn mint_signature_not_reused() {
    let (url, seen) = curator(200, minted(None)).await;
    let dir = tempfile::tempdir().unwrap();
    let store = crate::credentials::CredentialStore::new(dir.path().join("credentials"));
    let http = reqwest::Client::new();
    // Two attempts within the same second still sign different messages.
    let now = 1_763_700_000;
    for _ in 0..2 {
        mint(
            &http,
            &request(&url, fresh_issued_at(now)),
            &operator(),
            &store,
        )
        .await
        .unwrap();
    }
    let bodies = seen.bodies.lock().unwrap().clone();
    assert_eq!(bodies.len(), 2);
    assert_ne!(bodies[0]["issued_at"], bodies[1]["issued_at"]);
    assert_ne!(bodies[0]["sig"], bodies[1]["sig"]);
    assert!(fresh_issued_at(now) > bodies[1]["issued_at"].as_i64().unwrap());
}

#[tokio::test]
async fn provisional_key_state_is_read_and_worded_plainly() {
    let (url, _) = curator(200, minted(Some("provisional"))).await;
    let dir = tempfile::tempdir().unwrap();
    let store = crate::credentials::CredentialStore::new(dir.path().join("credentials"));
    let outcome = mint(
        &reqwest::Client::new(),
        &request(&url, 1),
        &operator(),
        &store,
    )
    .await
    .unwrap();
    let Outcome::Minted { key_state, .. } = outcome else {
        panic!("{outcome:?}")
    };
    assert_eq!(key_state, KeyState::Provisional);
    let words = key_state.owner_words();
    for technical in ["provisional", "curator", "module", "key_state", "x402"] {
        assert!(!words.to_lowercase().contains(technical), "{words}");
    }
}

#[tokio::test]
async fn an_old_curator_demanding_payment_says_update_orbit() {
    let (url, seen) = curator(
        402,
        serde_json::json!({"error": "payment_required", "x402": {"amount": "200000000000000"}}),
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let store = crate::credentials::CredentialStore::new(dir.path().join("credentials"));
    let outcome = mint(
        &reqwest::Client::new(),
        &request(&url, 1),
        &operator(),
        &store,
    )
    .await
    .unwrap();
    let Outcome::Refused { code, why, hint } = outcome else {
        panic!("{outcome:?}")
    };
    assert_eq!(code, PAYMENT_REQUIRED);
    assert!(why.contains("Nothing was charged"), "{why}");
    assert_eq!(hint, "Update Orbit, then try again.");
    // Never a second (paid) call.
    assert_eq!(seen.bodies.lock().unwrap().len(), 1);
    assert!(
        store
            .key_for_safe("dialectic", SAFE.parse().unwrap())
            .is_none()
    );
}

#[test]
fn refusals_are_plain_words() {
    let cases = [
        (403, "registration_refused"),
        (403, "not_operator"),
        (403, "code_invalid"),
        (403, "code_required"),
        (401, "bad_signature"),
        (400, "replayed"),
        (503, ""),
        (429, "rate_limited"),
        (500, ""),
        (418, ""),
    ];
    for (status, slug) in cases {
        let out = classify(status, &serde_json::json!({"error": slug}));
        let text = match &out {
            Outcome::Refused { why, hint, .. } => format!("{why} {hint}"),
            Outcome::Wait { why, .. } => why.clone(),
            other => panic!("{status} {slug}: {other:?}"),
        };
        for technical in [
            "x402", "curator", "HTTP 4", "HTTP 5", "slug", "Permit2", "WETH",
        ] {
            assert!(!text.contains(technical), "{status} {slug}: {text}");
        }
        assert!(
            text.contains("Nothing was charged") || text.contains("access code"),
            "{text}"
        );
    }
    // A replay or stale window is worth a fresh try, never a refusal.
    assert!(matches!(
        classify(400, &serde_json::json!({"error": "replayed"})),
        Outcome::Wait { .. }
    ));
}

#[test]
fn a_country_refusal_is_its_own_outcome() {
    assert_eq!(
        classify(403, &serde_json::json!({"error": "country_not_supported"})),
        Outcome::CountryNotSupported
    );
    // Every other 403 keeps its own answer.
    for slug in ["registration_refused", "not_operator", "code_invalid", ""] {
        assert!(
            matches!(
                classify(403, &serde_json::json!({"error": slug})),
                Outcome::Refused { .. }
            ),
            "{slug}"
        );
    }
    // The slug counts only on a 403.
    for status in [400, 401] {
        let Outcome::Refused { why, .. } = classify(
            status,
            &serde_json::json!({"error": "country_not_supported"}),
        ) else {
            panic!("{status}")
        };
        assert_eq!(why, REFUSED_WHY);
    }
}

#[tokio::test]
async fn a_country_refusal_at_the_mint_stores_nothing() {
    let (url, seen) = curator(403, serde_json::json!({"error": "country_not_supported"})).await;
    let dir = tempfile::tempdir().unwrap();
    let store = crate::credentials::CredentialStore::new(dir.path().join("credentials"));
    let outcome = mint(
        &reqwest::Client::new(),
        &request(&url, 1),
        &operator(),
        &store,
    )
    .await
    .unwrap();
    assert_eq!(outcome, Outcome::CountryNotSupported);
    assert_eq!(seen.bodies.lock().unwrap().len(), 1);
    assert!(
        store
            .key_for_safe("dialectic", SAFE.parse().unwrap())
            .is_none()
    );
}

/// The signature names the origin it was made for, so another endpoint can't
/// replay it to Dialectic's curator inside the window.
#[tokio::test]
async fn mint_signature_binds_audience() {
    assert_eq!(
        audience("HTTPS://Feed.Dialectic.COM/v1/x?y=1").unwrap(),
        "https://feed.dialectic.com"
    );
    assert_eq!(
        audience("https://feed.dialectic.com:443").unwrap(),
        "https://feed.dialectic.com"
    );
    assert_eq!(
        audience("http://127.0.0.1:8437/").unwrap(),
        "http://127.0.0.1:8437"
    );
    assert!(audience("not a url").is_none());
    let mut other = request("https://evil.example/", 1_763_700_000);
    other.curator = "dialectic";
    let theirs = signed_body(&other, &operator()).await.unwrap();
    let ours = signed_body(
        &request("https://feed.dialectic.com", 1_763_700_000),
        &operator(),
    )
    .await
    .unwrap();
    assert_eq!(theirs["aud"], "https://evil.example");
    assert_ne!(theirs["sig"], ours["sig"]);
    // The signature over the other origin does not verify for Dialectic's.
    let sig: alloy::primitives::Signature = theirs["sig"].as_str().unwrap().parse().unwrap();
    let safe = SAFE.parse::<Address>().unwrap().to_checksum(None);
    let for_dialectic = mint_message("https://feed.dialectic.com", &safe, 8453, 1_763_700_000);
    assert_ne!(
        sig.recover_address_from_msg(&for_dialectic).unwrap(),
        operator().address()
    );
    // No usable origin: nothing is signed.
    assert!(
        signed_body(&request("feed.dialectic.com", 1), &operator())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn access_code_not_sent_to_other_curator() {
    // The code belongs to Dialectic; a package from another curator never carries it.
    let mut req = request("https://other-curator.example", 1);
    req.curator = "acme";
    let body = signed_body(&req, &operator()).await.unwrap();
    assert!(body.get("code").is_none(), "{body}");
    let (url, seen) = curator(200, minted(None)).await;
    let dir = tempfile::tempdir().unwrap();
    let store = crate::credentials::CredentialStore::new(dir.path().join("credentials"));
    let mut req = request(&url, 2);
    req.curator = "acme";
    mint(&reqwest::Client::new(), &req, &operator(), &store)
        .await
        .unwrap();
    assert!(seen.bodies.lock().unwrap()[0].get("code").is_none());
    // Dialectic's own package still sends it.
    let body = signed_body(&request("https://feed.dialectic.com", 3), &operator())
        .await
        .unwrap();
    assert_eq!(body["code"], "ORB-TEST-CODE");
}

#[test]
fn audience_refusals_are_plain_words() {
    for (status, slug) in [(400, "mint_signature_invalid"), (403, "wrong_audience")] {
        let Outcome::Refused { why, hint, .. } =
            classify(status, &serde_json::json!({"error": slug}))
        else {
            panic!("{slug}")
        };
        assert_eq!(
            why,
            "This package's provider couldn't be reached correctly; update Orbit or try again."
        );
        assert_eq!(hint, "Nothing was charged.");
    }
    // The signed form: lowercase, no trailing slash, no path.
    assert_eq!(
        audience("https://FEED.dialectic.com/").unwrap(),
        "https://feed.dialectic.com"
    );
}

/// The curator mints only for a Safe owner or the operator of a module enabled on the Safe.
/// Its refusal says the wallet isn't set up yet, never "trying again will not change this".
#[test]
fn a_signer_the_safe_does_not_know_yet_is_told_to_finish_setup() {
    for slug in ["not_safe_operator", "not_operator", "not_owner"] {
        let Outcome::Refused { code, why, hint } =
            classify(403, &serde_json::json!({"error": slug}))
        else {
            panic!("{slug}")
        };
        assert_eq!(code, slug);
        assert_eq!(why, NOT_OPERATOR_WHY, "{slug}");
        assert_eq!(hint, NOT_OPERATOR_HINT, "{slug}");
        assert_ne!(hint, REFUSED_HINT);
    }
    // The slug counts only on a 403.
    let Outcome::Refused { why, .. } =
        classify(400, &serde_json::json!({"error": "not_safe_operator"}))
    else {
        panic!("400")
    };
    assert_eq!(why, REFUSED_WHY);
}

/// The curator couldn't read the chain to check the Safe: a wait, never a refusal.
#[test]
fn a_curator_that_cannot_read_the_safe_is_a_wait() {
    let out = classify(
        503,
        &serde_json::json!({"error": "safe_control_unavailable"}),
    );
    assert_eq!(
        out,
        Outcome::Wait {
            code: "safe_control_unavailable".into(),
            why: CHECKS_UNAVAILABLE_WHY.into(),
        }
    );
}

// ── the residence check ─────────────────────────────────────────────────────

const RESIDENCE_LINK: &str = "https://feed.dialectic.com/residence/rt_ABCDEF234567";

fn residence(code: &str, link: &str) -> serde_json::Value {
    serde_json::json!({"error": code, "link": link, "ticket": "rt_ABCDEF234567", "expires_in_s": 900})
}

/// Every register call says Orbit understands the residence codes; a
/// residence answer is its own outcome, with the link verbatim, and no key.
#[tokio::test]
async fn a_residence_answer_at_the_mint_relays_the_feed_link() {
    for code in [crate::residence::NEEDED, crate::residence::PENDING] {
        let (url, seen) = curator(403, residence(code, RESIDENCE_LINK)).await;
        let dir = tempfile::tempdir().unwrap();
        let store = crate::credentials::CredentialStore::new(dir.path().join("credentials"));
        let outcome = mint(
            &reqwest::Client::new(),
            &request(&url, 1_763_700_000),
            &operator(),
            &store,
        )
        .await
        .unwrap();
        let Outcome::Residence(check) = outcome else {
            panic!("{code}: {outcome:?}");
        };
        assert_eq!(check.code, code);
        assert_eq!(check.link, RESIDENCE_LINK);
        assert_eq!(check.ticket, "rt_ABCDEF234567");
        assert_eq!(
            *seen.residence_headers.lock().unwrap(),
            vec!["1".to_string()]
        );
        // No ticket was kept, so none was sent.
        assert!(
            seen.bodies.lock().unwrap()[0]
                .get("residence_ticket")
                .is_none()
        );
        assert!(
            store
                .key_for_safe("dialectic", SAFE.parse().unwrap())
                .is_none()
        );
    }
}

/// A link that isn't the curator's residence page is never relayed.
#[test]
fn a_residence_answer_with_another_link_is_a_wait() {
    for link in [
        "https://evil.example/residence/rt_ABCDEF234567",
        "http://feed.dialectic.com/residence/rt_ABCDEF234567",
        "https://feed.dialectic.com/sign/rt_ABCDEF234567",
    ] {
        let outcome = classify(403, &residence(crate::residence::NEEDED, link));
        let Outcome::Wait { why, .. } = &outcome else {
            panic!("{link}: {outcome:?}");
        };
        assert!(!why.contains("evil") && !why.contains("http"), "{why}");
    }
}

/// The kept ticket rides on the retry, for Dialectic only, outside the signed message.
#[tokio::test]
async fn the_retry_carries_the_residence_ticket() {
    let (url, seen) = curator(200, minted(Some("confirmed"))).await;
    let dir = tempfile::tempdir().unwrap();
    let store = crate::credentials::CredentialStore::new(dir.path().join("credentials"));
    let mut req = request(&url, 1_763_700_100);
    req.residence_ticket = Some("rt_ABCDEF234567".into());
    let outcome = mint(&reqwest::Client::new(), &req, &operator(), &store)
        .await
        .unwrap();
    assert!(matches!(outcome, Outcome::Minted { .. }), "{outcome:?}");
    let body = seen.bodies.lock().unwrap()[0].clone();
    assert_eq!(body["residence_ticket"], "rt_ABCDEF234567");
    // The signature covers {aud, chain_id, issued_at, safe} as before.
    let message = mint_message(
        body["aud"].as_str().unwrap(),
        body["safe"].as_str().unwrap(),
        8453,
        1_763_700_100,
    );
    let sig: alloy::primitives::Signature = body["sig"].as_str().unwrap().parse().unwrap();
    assert_eq!(
        sig.recover_address_from_msg(&message).unwrap(),
        operator().address()
    );

    let mut other = request(&url, 1_763_700_200);
    other.curator = "someone-else";
    other.residence_ticket = Some("rt_ABCDEF234567".into());
    let body = signed_body(&other, &operator()).await.unwrap();
    assert!(body.get("residence_ticket").is_none(), "{body}");
}

/// A country refusal at the mint is unchanged by the residence codes.
#[test]
fn country_not_supported_at_the_mint_is_unchanged() {
    assert_eq!(
        classify(403, &serde_json::json!({"error": "country_not_supported"})),
        Outcome::CountryNotSupported
    );
}
