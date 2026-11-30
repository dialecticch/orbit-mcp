use super::*;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

pub(crate) const SAFE: &str = "0x00000000000000000000000000000000000000a1";
pub(crate) const TERMS_URL: &str = "https://orbit.example.invalid/terms/1";
/// Billing's own withdrawal line, as the fake billing service sends it: Orbit
/// shows it verbatim in place of its own ([`WITHDRAWAL_LINE`]).
pub(crate) const LINE: &str = "By paying, you ask for your plan to start now and accept that you can't cancel it for a refund within 14 days.";
pub(crate) const NEEDS_ADDRESS: &str = "Your country doesn't match where you're connecting from. Please confirm your country and add your billing address there. You can type it here, or open the checkout link on your phone or computer.";
pub(crate) const CLOSED: &str =
    "Paid plans aren't available in your country yet. Your Free plan keeps working.";

pub(crate) fn scope() -> Scope {
    Scope {
        safe: SAFE.parse().unwrap(),
        chain_id: 8453,
    }
}

pub(crate) fn precontract(vat: bool) -> String {
    format!(
        "Basic plan: 20 USDC every 30 days{}.\nWhat you get:\n- Signals\nYour plan renews automatically every 30 days at no more than 20 USDC until you cancel.\nYou can cancel any time in Orbit under Billing, Change plan, Free. You keep your plan until the end of the period you paid for.\nTerms (version 1): {TERMS_URL}",
        if vat { ", VAT included" } else { "" }
    )
}

pub(crate) fn attestation(tier: &str) -> Value {
    json!({"payload": {"v": 1, "safe": SAFE, "chain_id": 8453, "tier": tier, "terms_version": 1,
        "country": "DE", "checkout_id": "c-1", "issued_at": 1_763_700_000u64}, "sig": format!("0x{}", "ab".repeat(65))})
}

/// A scripted billing service. Records every request (path, bearer, body).
#[derive(Default)]
pub(crate) struct Fake {
    pub start_line: Mutex<Option<String>>,
    pub submits: Mutex<VecDeque<Value>>,
    pub attestation: Mutex<Option<Value>>,
    pub down: std::sync::atomic::AtomicBool,
    pub seen: Mutex<Vec<(String, String, Value)>>,
    /// Countries billing refuses at start (403 closed_market); "prefill"
    /// stands for the pre-filled country when none is given.
    pub closed: Mutex<Vec<String>>,
    /// Countries billing refuses at start with 403 excluded_market; a
    /// lowercase entry (or `prefill:bare`, for no country given) is refused
    /// without `owner_words`.
    pub excluded: Mutex<Vec<String>>,
    /// A billing service from before `country` / `auto_renew` at start.
    pub old_start: std::sync::atomic::AtomicBool,
    /// A billing service from before the evidence-only country change (its
    /// start answers no `kind`).
    pub no_country_mode: std::sync::atomic::AtomicBool,
    /// Billing has no running plan for this customer (409 `no_plan`).
    pub no_plan: std::sync::atomic::AtomicBool,
    /// Every call answers this HTTP status (401 sign-in, 503 busy).
    pub status: Mutex<Option<u16>>,
    /// The link call answers this status and body.
    pub link_error: Mutex<Option<(u16, Value)>>,
    /// Billing's clock is behind this computer's: an acceptance that carries a time answers
    /// 400 `bad_accepted_at`; one without is taken.
    pub clock_ahead: std::sync::atomic::AtomicBool,
    /// Billing runs no checkout: every start answers `{"needed": false}`.
    pub checkout_off: std::sync::atomic::AtomicBool,
    /// The public address links are issued under, when it isn't the stub's own.
    pub link_base: Mutex<Option<String>>,
}

/// Billing's words for a country change to a closed country.
pub(crate) const COUNTRY_CLOSED_WORDS: &str = "Paid plans aren't available in that country yet, so your country wasn't changed. Your current plan keeps working as before.";

/// Billing's own question for a country change.
pub(crate) const COUNTRY_Q: &str = "Change your country of residence to Austria? Your plan and price stay the same; VAT is recorded for Austria from your next payment. Reply Confirm to save.";

pub(crate) const CLOSED_AT_START: &str =
    "Paid plans aren't available in your country yet. Your Free plan keeps working.";
/// Billing's words for a country of residence Orbit isn't offered in.
pub(crate) const EXCLUDED_WORDS: &str = "Orbit isn't available to people who live in the United States, so this plan can't be bought. Nothing was charged.";
pub(crate) const RENEWS: &str =
    "It renews every 30 days for up to 25 USDC until you turn renewal off.";

impl Fake {
    pub(crate) fn paths(&self) -> Vec<String> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .map(|s| s.0.clone())
            .collect()
    }
    pub(crate) fn bodies(&self, path: &str) -> Vec<Value> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.0 == path)
            .map(|s| s.2.clone())
            .collect()
    }
}

pub(crate) async fn fake_billing() -> (String, Arc<Fake>) {
    use axum::http::{HeaderMap, StatusCode, Uri};
    use axum::response::IntoResponse;
    let fake: Arc<Fake> = Arc::default();
    let f = fake.clone();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let b = base.clone();
    let app = axum::Router::new().fallback(
        move |method: axum::http::Method, uri: Uri, headers: HeaderMap, body: axum::body::Bytes| {
            let f = f.clone();
            let base = b.clone();
            async move {
                let path = uri.path().to_string();
                let auth = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default()
                    .to_string();
                let json_body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                let record = match uri.query() {
                    Some(q) => format!("{path}?{q}"),
                    None => path.clone(),
                };
                f.seen.lock().unwrap().push((record, auth, json_body.clone()));
                if f.down.load(std::sync::atomic::Ordering::SeqCst) {
                    return (StatusCode::SERVICE_UNAVAILABLE, "down").into_response();
                }
                if let Some(code) = *f.status.lock().unwrap() {
                    let code = StatusCode::from_u16(code).unwrap();
                    let slug = if code == StatusCode::FORBIDDEN { "key_revoked" } else { "unauthorized" };
                    return (code, axum::Json(json!({"error":slug,"owner_words":"Unauthorized."}))).into_response();
                }
                match (method.as_str(), path.as_str()) {
                    ("POST", "/v1/checkout/start") => {
                        if f.checkout_off.load(std::sync::atomic::Ordering::SeqCst) {
                            return axum::Json(json!({"needed": false})).into_response();
                        }
                        let extra = json_body.as_object().is_some_and(|o| o.len() > 1);
                        if extra && f.old_start.load(std::sync::atomic::Ordering::SeqCst) {
                            return (StatusCode::BAD_REQUEST, axum::Json(json!({"error":"bad_request","owner_words":"Something in the request wasn't right. Please try again."}))).into_response();
                        }
                        let asked = json_body["country"].as_str().unwrap_or("prefill").to_string();
                        let old = f.old_start.load(std::sync::atomic::Ordering::SeqCst);
                        let prefill_closed = f.closed.lock().unwrap().contains(&"prefill".to_string());
                        if f.excluded.lock().unwrap().contains(&asked) {
                            return (StatusCode::FORBIDDEN, axum::Json(json!({"error":"excluded_market","owner_words":EXCLUDED_WORDS}))).into_response();
                        }
                        if f.excluded.lock().unwrap().iter().any(|e| *e == asked.to_lowercase() || *e == format!("{asked}:bare")) {
                            return (StatusCode::FORBIDDEN, axum::Json(json!({"error":"excluded_market"}))).into_response();
                        }
                        if !old && f.closed.lock().unwrap().contains(&asked) {
                            let words = if json_body["purpose"] == "country_change" { COUNTRY_CLOSED_WORDS } else { CLOSED_AT_START };
                            return (StatusCode::FORBIDDEN, axum::Json(json!({"error":"closed_market","owner_words":words}))).into_response();
                        }
                        let mut words = precontract(true);
                        if json_body.get("auto_renew").is_some() {
                            words = words.replace("Your plan renews automatically every 30 days at no more than 20 USDC until you cancel.", RENEWS);
                        }
                        let country_mode = json_body["purpose"] == "country_change"
                            && !f.no_country_mode.load(std::sync::atomic::Ordering::SeqCst);
                        if country_mode && f.no_plan.load(std::sync::atomic::Ordering::SeqCst) {
                            return (StatusCode::CONFLICT, axum::Json(json!({"error":"no_plan","owner_words":"There's no running paid plan to update. Your Free plan keeps working."}))).into_response();
                        }
                        let au = json_body["country"] == "AU";
                        let mut answer = json!({
                            "checkout_id": "c-1", "ip_country": "DE", "prefill_country": "DE", "closed": old && prefill_closed,
                            "precontract": {"owner_words": words, "text_hash": hash_of(&words), "terms_version": 1,
                                "terms_url": TERMS_URL, "withdrawal_line": if country_mode { None } else { f.start_line.lock().unwrap().clone() }},
                        });
                        if country_mode {
                            answer["kind"] = json!("country_change");
                            answer["final_question"] = json!(if au { country_q_with_terms() } else { COUNTRY_Q.to_string() });
                            answer["terms_changed"] = json!(au);
                        }
                        axum::Json(answer).into_response()
                    }
                    ("POST", "/v1/terms/acceptance") => {
                        if f.clock_ahead.load(std::sync::atomic::Ordering::SeqCst) && json_body.get("accepted_at").is_some() {
                            return (StatusCode::BAD_REQUEST, axum::Json(json!({"error":"bad_accepted_at","owner_words":"Something in the request wasn't right. Please try again."}))).into_response();
                        }
                        StatusCode::NO_CONTENT.into_response()
                    }
                    ("POST", "/v1/checkout/submit") => match f.submits.lock().unwrap().pop_front() {
                        Some(r) if r.get("error").is_some() => {
                            let code = r["status_code"].as_u64().and_then(|c| StatusCode::from_u16(c as u16).ok()).unwrap_or(StatusCode::GONE);
                            (code, axum::Json(r)).into_response()
                        }
                        Some(r) => axum::Json(r).into_response(),
                        None => (StatusCode::NOT_FOUND, axum::Json(json!({"error":"not_found","owner_words":"We couldn't find that."}))).into_response(),
                    },
                    ("POST", "/v1/checkout/link") => {
                        if let Some((code, body)) = f.link_error.lock().unwrap().clone() {
                            return (StatusCode::from_u16(code).unwrap(), axum::Json(body)).into_response();
                        }
                        let base = f.link_base.lock().unwrap().clone().unwrap_or(base);
                        axum::Json(json!({
                            "link_url": format!("{base}/c/tok-1"), "expires_at": "2026-11-21T12:00:00Z"
                        }))
                        .into_response()
                    }
                    ("GET", "/v1/attestation") => match f.attestation.lock().unwrap().clone() {
                        Some(a) => axum::Json(a).into_response(),
                        None => (StatusCode::NOT_FOUND, axum::Json(json!({"error":"not_found","owner_words":"We couldn't find that."}))).into_response(),
                    },
                    ("GET", "/v1/documents/receipt") => {
                        if uri.query().unwrap_or_default().contains("log_index=3") {
                            (
                                [(axum::http::header::CONTENT_TYPE, "text/html")],
                                "<html><body>Receipt number 7</body></html>",
                            )
                                .into_response()
                        } else {
                            (StatusCode::NOT_FOUND, axum::Json(json!({"error":"not_found","owner_words":"We couldn't find that."}))).into_response()
                        }
                    }
                    ("POST", "/v1/documents/invoice-request") => {
                        axum::Json(json!({"status": "requested"})).into_response()
                    }
                    _ => StatusCode::NOT_FOUND.into_response(),
                }
            }
        },
    );
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (base, fake)
}

/// The agent passes the person's reply to the question open now (its id).
async fn answer(
    b: Option<&Billing<'_>>,
    dir: &Path,
    sc: Scope,
    d: &Details,
    reply: &str,
    now: i64,
) -> Value {
    let open = checkout(dir, sc).and_then(|c| c.question_id);
    submit(b, dir, sc, d, Some(reply), open.as_deref(), now).await
}

fn details(country: &str) -> Details {
    Details {
        email: "person@example.org".into(),
        country: country.into(),
        billing_address: None,
    }
}

#[tokio::test]
async fn agent_tool_returns_verbatim_text_and_hash() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    let s = start(
        Some(&b),
        dir.path(),
        scope(),
        "basic",
        &StartOpts::default(),
        100,
    )
    .await;
    assert_eq!(s["needed"], true, "{s}");
    // Exactly the served words, and the hash of exactly those bytes.
    assert_eq!(s["owner_words"], precontract(true));
    assert_eq!(s["text_hash"], hash_of(&precontract(true)));
    assert_eq!(s["ip_country"], "DE");
    // The withdrawal line first (Orbit's own: this billing sent none), then
    // the order ask. No price is known to this call, so the ask names none.
    assert_eq!(
        s["final_question"],
        "By paying, you ask for your plan to start now. If you withdraw within 14 days, you pay only for the days used and we refund the rest.\n\nTo order, reply Subscribe and pay."
    );
    assert_eq!(s["withdrawal_line"], WITHDRAWAL_LINE);
    // The key went to billing as the bearer.
    assert!(
        fake.seen
            .lock()
            .unwrap()
            .iter()
            .all(|r| r.1 == "Bearer dlk_test")
    );
    // A reply that doesn't subscribe is refused before anything is sent.
    let n = fake.paths().len();
    for reply in [
        "",
        "DE",
        "what is this?",
        "don't subscribe",
        "no, not now subscribe",
    ] {
        let r = answer(Some(&b), dir.path(), scope(), &details("DE"), reply, 101).await;
        assert_eq!(r["state"], "reply_needed", "{reply}: {r}");
        // A question is told in the person's words.
        // A plan checkout names only Subscribe.
        // A question or a condition next to the word gets the
        // not-sure words.
        // Anything else is the question again, for the person to read; what
        // was missing is told to the agent in `next`, never in owner_words.
        if reply_hedged(reply) {
            assert_eq!(r["owner_words"], HEDGED_SUBSCRIBE, "{reply}");
        } else {
            assert_eq!(r["owner_words"], s["final_question"], "{reply}");
            assert_eq!(r["owner_words"], r["final_question"], "{reply}");
            let next = r["next"].as_str().unwrap_or_default();
            assert!(next.starts_with(NEEDS_REPLY), "{reply}: {r}");
            assert!(next.contains("submit_checkout"), "{reply}: {r}");
        }
        for word in ["Not sent", "Orbit needs", "question_id", "submit_checkout"] {
            assert!(
                !r["owner_words"].as_str().unwrap().contains(word),
                "{reply}: an instruction to the agent in owner_words: {r}"
            );
        }
    }
    assert_eq!(fake.paths().len(), n, "nothing was sent for a non-reply");
    // The person's own "Subscribe and pay": the acceptance names the served hash.
    fake.submits.lock().unwrap().push_back(json!({"status":"complete","attestation":attestation("basic"),"owner_words":"Done. Your details are saved. You can now subscribe."}));
    let r = answer(
        Some(&b),
        dir.path(),
        scope(),
        &details("de"),
        "Subscribe and pay",
        102,
    )
    .await;
    assert_eq!(r["state"], "complete", "{r}");
    let acc = fake.bodies("/v1/terms/acceptance");
    assert_eq!(acc.len(), 1);
    assert_eq!(acc[0]["text_hash"], hash_of(&precontract(true)));
    assert_eq!(
        acc[0]["terms_version"], 1,
        "an integer, as billing takes it"
    );
    assert_eq!(acc[0]["method"], "agent");
    let sub = &fake.bodies("/v1/checkout/submit")[0];
    assert_eq!(sub["country"], "DE");
    // The reply was given under the withdrawal line, which every plan
    // question carries: it goes with the submit.
    assert_eq!(sub["withdrawal_reply"], "Subscribe and pay");
    assert!(attestation_for(dir.path(), scope(), "basic").is_some());
    // Nothing personal on this computer.
    let raw = std::fs::read_to_string(path(dir.path())).unwrap();
    assert!(!raw.contains("person@example.org"));
    // A plan that already has its statement needs no new checkout.
    let again = start(
        Some(&b),
        dir.path(),
        scope(),
        "basic",
        &StartOpts::default(),
        103,
    )
    .await;
    assert_eq!(again["needed"], false);
}

#[tokio::test]
async fn the_withdrawal_line_comes_before_the_order_ask_for_every_country() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    assert_eq!(
        WITHDRAWAL_LINE,
        "By paying, you ask for your plan to start now. If you withdraw within 14 days, you pay only for the days used and we refund the rest."
    );
    // Billing sent no line (any country it doesn't send one for): Orbit's
    // own line stands before the order ask, and the reply goes with the
    // submit all the same. No country is looked at.
    for country in [None, Some("CH"), Some("JP"), Some("BR")] {
        let dir = tempfile::tempdir().unwrap();
        let opts = StartOpts {
            country: country.map(str::to_string),
            ..StartOpts::default()
        };
        let s = start(Some(&b), dir.path(), scope(), "basic", &opts, 1).await;
        assert_eq!(s["withdrawal_line"], WITHDRAWAL_LINE, "{country:?}: {s}");
        assert_eq!(
            s["final_question"],
            format!("{WITHDRAWAL_LINE}\n\nTo order, reply Subscribe and pay."),
            "{country:?}"
        );
        fake.submits.lock().unwrap().push_back(
            json!({"status":"complete","attestation":attestation("basic"),"owner_words":"Done."}),
        );
        let n = fake.bodies("/v1/checkout/submit").len();
        answer(
            Some(&b),
            dir.path(),
            scope(),
            &details(country.unwrap_or("DE")),
            "Subscribe and pay",
            2,
        )
        .await;
        assert_eq!(
            fake.bodies("/v1/checkout/submit")[n]["withdrawal_reply"],
            "Subscribe and pay",
            "{country:?}"
        );
    }
    let sent = fake.bodies("/v1/checkout/submit").len();
    // Billing's own line is shown verbatim in the same place, and the
    // reply goes with the submit.
    *fake.start_line.lock().unwrap() = Some(LINE.into());
    let de = start(
        Some(&b),
        dir.path(),
        scope(),
        "pro",
        &StartOpts::default(),
        2,
    )
    .await;
    assert_eq!(de["withdrawal_line"], LINE);
    assert_eq!(
        de["final_question"],
        format!("{LINE}\n\nTo order, reply Subscribe and pay.")
    );
    fake.submits.lock().unwrap().push_back(
        json!({"status":"complete","attestation":attestation("pro"),"owner_words":"Done."}),
    );
    answer(
        Some(&b),
        dir.path(),
        scope(),
        &details("DE"),
        "Subscribe and pay",
        3,
    )
    .await;
    assert_eq!(
        fake.bodies("/v1/checkout/submit")[sent]["withdrawal_reply"],
        "Subscribe and pay"
    );
    // Billing asks for its own line for the declared country: that line
    // takes the place of Orbit's in the final question, and is asked again.
    *fake.start_line.lock().unwrap() = None;
    let dir2 = tempfile::tempdir().unwrap();
    start(
        Some(&b),
        dir2.path(),
        scope(),
        "basic",
        &StartOpts::default(),
        4,
    )
    .await;
    fake.submits.lock().unwrap().push_back(json!({"status":"needs_acceptance","owner_words":format!("Please read the line below and reply to continue.\n\n{LINE}")}));
    let r = answer(
        Some(&b),
        dir2.path(),
        scope(),
        &details("FR"),
        "Subscribe and pay",
        5,
    )
    .await;
    assert_eq!(r["state"], "needs_acceptance");
    assert_eq!(r["withdrawal_line"], LINE);
    assert!(r["final_question"].as_str().unwrap().contains(LINE));
    fake.submits.lock().unwrap().push_back(
        json!({"status":"complete","attestation":attestation("basic"),"owner_words":"Done."}),
    );
    answer(
        Some(&b),
        dir2.path(),
        scope(),
        &details("FR"),
        "Subscribe and pay",
        6,
    )
    .await;
    assert_eq!(
        fake.bodies("/v1/checkout/submit").last().unwrap()["withdrawal_reply"],
        "Subscribe and pay"
    );
}

fn quoted(amount: &str, period_s: u64) -> crate::onboard::subscribe::QuotedTier {
    crate::onboard::subscribe::QuotedTier {
        package_id: "dialectic/subscription".into(),
        tier_id: "pro".into(),
        amount_raw: "0".into(),
        amount_human: amount.into(),
        period_s,
        token: format!("{:#x}", crate::onboard::subscribe::USDC),
        token_symbol: "USDC".into(),
        spender: SAFE.into(),
        source: "signed_catalog".into(),
    }
}

/// The order ask, word for word: the reply, the price paid now, and the
/// repeat only when the owner has signed automatic renewal.
#[test]
fn the_order_ask_names_the_reply_the_price_and_a_signed_renewal() {
    let pro = quoted("0.02", 2_592_000);
    assert_eq!(
        order_ask(Some(&pro), false),
        "To order, reply Subscribe and pay. You will pay 0.02 USDC now."
    );
    assert_eq!(
        order_ask(Some(&pro), true),
        "To order, reply Subscribe and pay. You will pay 0.02 USDC now, and every 30 days until you stop."
    );
    assert_eq!(
        order_ask(Some(&quoted("20", 86_400)), true),
        "To order, reply Subscribe and pay. You will pay 20 USDC now, and every day until you stop."
    );
    // A price Orbit couldn't read is never guessed.
    assert_eq!(order_ask(None, true), "To order, reply Subscribe and pay.");
    assert_eq!(CONSENT_WORD, "Subscribe and pay");
}

/// The price shown with the checkout goes into its question, and every
/// later ask of that question says the same; renewal is said only for a
/// checkout started with the owner's signed renewal.
#[tokio::test]
async fn the_question_names_the_shown_price_and_keeps_it_when_asked_again() {
    let (base, _fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    for (renewal, want) in [
        (
            None,
            "To order, reply Subscribe and pay. You will pay 0.02 USDC now.",
        ),
        (
            Some("25".to_string()),
            "To order, reply Subscribe and pay. You will pay 0.02 USDC now, and every 30 days until you stop.",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let opts = StartOpts {
            auto_renew_max: renewal,
            ..StartOpts::default()
        };
        let s = start(Some(&b), dir.path(), scope(), "pro", &opts, 1).await;
        let id = s["checkout_id"].as_str().unwrap();
        let q = set_shown_terms(dir.path(), scope(), id, quoted("0.02", 2_592_000))
            .expect("the checkout is open");
        assert_eq!(q, format!("{WITHDRAWAL_LINE}\n\n{want}"));
        // Asked again (a reply that isn't the order): the same question.
        let again = answer(Some(&b), dir.path(), scope(), &details("DE"), "I agree", 2).await;
        assert_eq!(again["state"], "reply_needed", "{again}");
        assert_eq!(again["final_question"], q);
        // A country and an email with no yes are not the order either.
        let alone = answer(
            Some(&b),
            dir.path(),
            scope(),
            &details("DE"),
            "Germany, person@example.org",
            3,
        )
        .await;
        assert_eq!(alone["state"], "reply_needed", "{alone}");
        // The person reads the order question again; the instruction is the agent's.
        assert_eq!(alone["owner_words"], q);
        assert_eq!(alone["final_question"], q);
        assert!(
            alone["next"].as_str().unwrap().starts_with(NEEDS_REPLY),
            "{alone}"
        );
    }
    // A checkout that is no longer open takes no price.
    let dir = tempfile::tempdir().unwrap();
    assert!(set_shown_terms(dir.path(), scope(), "c-1", quoted("0.02", 60)).is_none());
}

#[tokio::test]
async fn needs_acceptance_reshows_text() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    start(
        Some(&b),
        dir.path(),
        scope(),
        "basic",
        &StartOpts::default(),
        1,
    )
    .await;
    // The declared country is taxed differently: billing re-renders the text.
    let new_text = precontract(false);
    fake.submits
        .lock()
        .unwrap()
        .push_back(json!({"status":"needs_acceptance","owner_words":new_text}));
    let r = answer(
        Some(&b),
        dir.path(),
        scope(),
        &details("US"),
        "Subscribe and pay",
        2,
    )
    .await;
    assert_eq!(r["state"], "needs_acceptance", "{r}");
    assert_eq!(r["changed"], "text");
    assert_eq!(r["owner_words"], new_text, "shown verbatim");
    assert_eq!(r["text_hash"], hash_of(&new_text));
    // The next reply accepts the NEW text (a second acceptance, new hash).
    fake.submits.lock().unwrap().push_back(
        json!({"status":"complete","attestation":attestation("basic"),"owner_words":"Done."}),
    );
    let done = answer(
        Some(&b),
        dir.path(),
        scope(),
        &details("US"),
        "Subscribe and pay",
        3,
    )
    .await;
    assert_eq!(done["state"], "complete");
    let acc = fake.bodies("/v1/terms/acceptance");
    assert_eq!(acc.len(), 2);
    assert_eq!(acc[0]["text_hash"], hash_of(&precontract(true)));
    assert_eq!(acc[1]["text_hash"], hash_of(&new_text));
}

#[tokio::test]
async fn needs_address_offers_type_or_link() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    start(
        Some(&b),
        dir.path(),
        scope(),
        "basic",
        &StartOpts::default(),
        1,
    )
    .await;
    // The link is never offered before the person's own reply.
    let early = link(Some(&b), dir.path(), scope()).await;
    assert_eq!(early["state"], "reply_needed");
    assert!(!fake.paths().contains(&"/v1/checkout/link".to_string()));
    fake.submits
        .lock()
        .unwrap()
        .push_back(json!({"status":"needs_address","owner_words":NEEDS_ADDRESS}));
    let r = answer(
        Some(&b),
        dir.path(),
        scope(),
        &details("CH"),
        "Subscribe and pay",
        2,
    )
    .await;
    assert_eq!(r["state"], "needs_address");
    assert_eq!(r["owner_words"], NEEDS_ADDRESS);
    let next = r["next"].as_str().unwrap();
    assert!(
        next.contains("billing_address") && next.contains("checkout_link"),
        "{next}"
    );
    // (A) the link: one-time, for the person's own browser.
    let l = link(Some(&b), dir.path(), scope()).await;
    assert_eq!(l["state"], "link");
    assert_eq!(
        l["next"], LINK_NEXT_PLAN,
        "a plan's link leads to the payment steps"
    );
    assert_eq!(l["link_url"], format!("{base}/c/tok-1"));
    assert!(
        l["owner_words"]
            .as_str()
            .unwrap()
            .contains(&format!("{base}/c/tok-1"))
    );
    // (B) typed in chat: the address goes to billing only.
    fake.submits.lock().unwrap().push_back(
        json!({"status":"complete","attestation":attestation("basic"),"owner_words":"Done."}),
    );
    let mut d = details("CH");
    d.billing_address = Some("Bahnhofstrasse 1, 8001 Zürich".into());
    // The address alone sends nothing: the final question comes back.
    let q = submit(Some(&b), dir.path(), scope(), &d, None, None, 3).await;
    assert_eq!(q["state"], "question", "{q}");
    assert_eq!(fake.bodies("/v1/checkout/submit").len(), 1);
    let done = submit(
        Some(&b),
        dir.path(),
        scope(),
        &d,
        Some("Subscribe and pay"),
        q["question_id"].as_str(),
        4,
    )
    .await;
    assert_eq!(done["state"], "complete", "{done}");
    assert_eq!(
        fake.bodies("/v1/checkout/submit")[1]["billing_address"],
        "Bahnhofstrasse 1, 8001 Zürich"
    );
    assert!(
        !std::fs::read_to_string(path(dir.path()))
            .unwrap()
            .contains("Bahnhofstrasse")
    );
    // Accepted once: the same text needs no second acceptance.
    assert_eq!(fake.bodies("/v1/terms/acceptance").len(), 1);
}

#[tokio::test]
async fn closed_market_plain_words_free_kept() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    start(
        Some(&b),
        dir.path(),
        scope(),
        "basic",
        &StartOpts::default(),
        1,
    )
    .await;
    fake.submits
        .lock()
        .unwrap()
        .push_back(json!({"status":"closed_market","owner_words":CLOSED}));
    let r = answer(
        Some(&b),
        dir.path(),
        scope(),
        &details("KP"),
        "Subscribe and pay",
        2,
    )
    .await;
    assert_eq!(r["state"], "closed_market");
    assert_eq!(r["owner_words"], CLOSED);
    assert_eq!(r["free_kept"], true);
    assert!(checkout(dir.path(), scope()).is_none());
    for w in ["sanction", "embargo", "HTTP", "403", "error"] {
        assert!(!r["owner_words"].as_str().unwrap().contains(w));
    }
}

#[tokio::test]
async fn billing_down_checkout_waits_existing_access_ok() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    // A Safe that already holds its statement keeps it for renewals.
    *fake.attestation.lock().unwrap() = Some(attestation("basic"));
    assert_eq!(
        start(
            Some(&b),
            dir.path(),
            scope(),
            "basic",
            &StartOpts::default(),
            1
        )
        .await["needed"],
        false
    );
    fake.down.store(true, std::sync::atomic::Ordering::SeqCst);
    // The renewal's statement is local: no billing call needed.
    assert!(
        statement_for_collect(Some(&b), dir.path(), scope(), "basic")
            .await
            .is_some()
    );
    // A new checkout (another plan) waits, in plain words.
    let r = start(
        Some(&b),
        dir.path(),
        scope(),
        "pro",
        &StartOpts::default(),
        2,
    )
    .await;
    assert_eq!(r["state"], "try_later");
    // The fake answers 503: busy, said as such.
    assert_eq!(r["owner_words"], BILLING_BUSY);
    assert_eq!(r["free_kept"], true);
    assert!(
        statement_for_collect(Some(&b), dir.path(), scope(), "pro")
            .await
            .is_none()
    );
    // Unreachable too (nothing listening).
    let gone = Billing::new(&http, Some("http://127.0.0.1:1"), "dlk_test").unwrap();
    assert_eq!(
        start(
            Some(&gone),
            dir.path(),
            scope(),
            "pro",
            &StartOpts::default(),
            3
        )
        .await["state"],
        "try_later"
    );
    // No billing configured: no checkout at all.
    assert_eq!(
        start(None, dir.path(), scope(), "pro", &StartOpts::default(), 4).await["needed"],
        false
    );
    // The key never goes to plain http off this computer.
    let plain = Billing::new(&http, Some("http://billing.example.invalid"), "dlk_test").unwrap();
    assert_eq!(
        start(
            Some(&plain),
            dir.path(),
            scope(),
            "pro",
            &StartOpts::default(),
            5
        )
        .await["state"],
        "try_later"
    );
}

#[tokio::test]
async fn page_checkout_mismatch_shows_address() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    start(
        Some(&b),
        dir.path(),
        scope(),
        "basic",
        &StartOpts::default(),
        1,
    )
    .await;
    let c = page_confirm(
        Some(&b),
        dir.path(),
        scope(),
        "c-1",
        &hash_of(&precontract(true)),
        2,
    )
    .await;
    assert_eq!(c["submit_url"], format!("{base}/c/tok-1/submit"));
    assert_eq!(fake.bodies("/v1/terms/acceptance")[0]["method"], "page");
    // The browser's own submit said the countries disagree: the page asks
    // for the address in its own words (no chat options).
    let r = page_result(
        Some(&b),
        dir.path(),
        scope(),
        &json!({"status":"needs_address","owner_words":NEEDS_ADDRESS}),
    )
    .await;
    assert_eq!(r["state"], "needs_address");
    assert_eq!(r["owner_words"], PAGE_NEEDS_ADDRESS);
    // Complete in the browser: the statement comes from billing, not the page.
    *fake.attestation.lock().unwrap() = Some(attestation("basic"));
    let forged =
        json!({"status":"complete","attestation":attestation("pro"),"owner_words":"Done."});
    let done = page_result(Some(&b), dir.path(), scope(), &forged).await;
    assert_eq!(done["state"], "complete");
    assert!(attestation_for(dir.path(), scope(), "basic").is_some());
    assert!(attestation_for(dir.path(), scope(), "pro").is_none());
    // A wrong checkout id is not this checkout.
    assert_eq!(
        page_confirm(Some(&b), dir.path(), scope(), "other", "00", 3).await["state"],
        "no_checkout"
    );
}

#[test]
fn curator_refusals_map_to_plain_words() {
    let (slug, words) = curator_refusal(
        403,
        r#"{"error":"checkout_needed","owner_words":"Please confirm your details."}"#,
    )
    .unwrap();
    assert_eq!(
        (slug, words.as_str()),
        ("checkout_needed", "Please confirm your details.")
    );
    let (slug, words) = curator_refusal(403, r#"{"error":"market_closed"}"#).unwrap();
    assert_eq!((slug, words.as_str()), ("market_closed", MARKET_CLOSED));
    assert!(curator_refusal(403, r#"{"error":"not_owner"}"#).is_none());
    assert!(curator_refusal(401, r#"{"error":"checkout_needed"}"#).is_none());
}

#[test]
fn needs_acceptance_kinds() {
    assert_eq!(
        needs_acceptance_kind(&precontract(false), TERMS_URL),
        Ask::NewText
    );
    assert_eq!(
        needs_acceptance_kind(
            &format!("Please read the line below and reply to continue.\n\n{LINE}"),
            TERMS_URL
        ),
        Ask::Line(LINE.into())
    );
    assert_eq!(
        needs_acceptance_kind(
            "Please read the plan details above and reply to accept them before paying.",
            TERMS_URL
        ),
        Ask::Again
    );
}

#[tokio::test]
async fn receipt_is_shown_not_a_local_path() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    let tx = format!("0x{}", "1f".repeat(32));
    // Orbit tries the payment's own Transfer log positions; billing serves
    // the receipt only for this Safe's payment.
    let r = receipt(
        Some(&b),
        dir.path(),
        scope(),
        &tx.to_uppercase().replace("0X", "0x"),
        &[1, 3],
    )
    .await;
    assert_eq!(r["state"], "ready", "{r}");
    assert_eq!(r["log_index"], 3);
    // The person reads the receipt itself, never a path on the
    // computer Orbit runs on.
    assert_eq!(r["text"], "Receipt number 7");
    let said = r["owner_words"].as_str().unwrap();
    assert!(said.contains("Receipt number 7"), "{said}");
    let all = r.to_string();
    for w in ["file://", "/receipts/", ".html", "scp", "AirDrop"] {
        assert!(!all.contains(w), "{w} in {all}");
    }
    assert!(r.get("file").is_none() && r.get("link").is_none(), "{r}");
    assert!(
        !dir.path().join("receipts").exists(),
        "nothing written for the person to look for"
    );
    // The page still gets the page itself, for its own frame.
    assert!(r["html"].as_str().unwrap().contains("Receipt number 7"));
    assert!(
        fake.paths()
            .iter()
            .any(|p| p.contains(&format!("tx_hash={tx}")) && p.contains("chain_id=8453"))
    );
    // Not this Safe's (billing says not found): plain words, no error.
    let none = receipt(Some(&b), dir.path(), scope(), &tx, &[0]).await;
    assert_eq!(none["state"], "not_found");
    assert_eq!(none["owner_words"], RECEIPT_NOT_FOUND);
    // The Transfer logs from the Safe are the positions tried.
    let usdc: Address = crate::onboard::subscribe::USDC;
    let transfer =
        <crate::chain::module::IERC20::Transfer as alloy::sol_types::SolEvent>::SIGNATURE_HASH;
    let from = scope().safe.into_word();
    let other = Address::repeat_byte(7).into_word();
    let logs = vec![
        (usdc, vec![transfer, other], Some(1)),
        (usdc, vec![transfer, from], Some(3)),
        (Address::repeat_byte(9), vec![transfer, from], Some(4)),
    ];
    assert_eq!(transfer_log_indexes(&logs, usdc, scope().safe), vec![3]);
}

#[tokio::test]
async fn invoice_request_tells_user_well_email_it() {
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    let tx = format!("0x{}", "2e".repeat(32));
    let empty = request_invoice(Some(&b), scope(), &tx, &[3], " ", "Main St 1").await;
    assert_eq!(empty["state"], "details_needed");
    assert!(fake.bodies("/v1/documents/invoice-request").is_empty());
    let r = request_invoice(
        Some(&b),
        scope(),
        &tx,
        &[3],
        "Ada Example",
        "Main St 1, 8001 Zürich",
    )
    .await;
    assert_eq!(r["state"], "requested");
    assert_eq!(r["owner_words"], "Thanks. We'll email your invoice.");
    let sent = &fake.bodies("/v1/documents/invoice-request")[0];
    assert_eq!(sent["name"], "Ada Example");
    assert_eq!(sent["log_index"], 3);
    assert_eq!(sent["chain_id"], 8453);
}

#[test]
fn terms_url_non_https_refused() {
    for bad in [
        "javascript:alert(1)",
        "http://orbit.example.invalid/terms/1",
        "data:text/html,x",
        " ",
        "https://",
        "https://x y",
    ] {
        assert!(!terms_url_ok(bad), "{bad}");
    }
    assert!(terms_url_ok(TERMS_URL));
}

#[tokio::test]
async fn terms_url_non_https_refused_at_start() {
    // A start whose Terms link isn't https is not shown at all.
    use axum::response::IntoResponse;
    let app = axum::Router::new().route(
        "/v1/checkout/start",
        axum::routing::post(|| async {
            let words = "Terms (version 1): javascript:alert(1)".to_string();
            axum::Json(json!({"checkout_id":"c-1","ip_country":"DE","prefill_country":"DE","closed":false,
                "precontract":{"owner_words":words,"text_hash":hash_of(&words),"terms_version":1,
                "terms_url":"javascript:alert(1)","withdrawal_line":null}})).into_response()
        }),
    ).route("/v1/attestation", axum::routing::get(|| async { axum::http::StatusCode::NOT_FOUND }));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    let r = start(
        Some(&b),
        dir.path(),
        scope(),
        "basic",
        &StartOpts::default(),
        1,
    )
    .await;
    assert_eq!(r["state"], "try_later", "{r}");
    assert!(r.get("terms_url").is_none());
    assert!(checkout(dir.path(), scope()).is_none());
}

#[test]
fn attestation_only_sent_to_dialectic_curator() {
    let catalog = Some("https://feed.dialectic.example/v1/catalog");
    assert!(is_billing_curator(
        "dialectic",
        "https://feed.dialectic.example",
        catalog
    ));
    assert!(is_billing_curator(
        "dialectic",
        "https://feed.dialectic.example/v1/feed",
        catalog
    ));
    // Another curator, or Dialectic's name on another origin, never gets it.
    assert!(!is_billing_curator(
        "acme",
        "https://feed.dialectic.example",
        catalog
    ));
    assert!(!is_billing_curator(
        "dialectic",
        "https://feed.acme.example",
        catalog
    ));
    assert!(!is_billing_curator(
        "dialectic",
        "https://feed.dialectic.example",
        None
    ));
}

#[test]
fn other_curator_refusal_does_not_forget_attestation() {
    let dir = tempfile::tempdir().unwrap();
    assert!(store_attestation(
        dir.path(),
        scope(),
        "pro",
        &attestation("pro")
    ));
    let catalog = Some("https://feed.dialectic.example/v1/catalog");
    let body = r#"{"error":"checkout_needed","owner_words":"x"}"#;
    for (curator, endpoint) in [
        ("acme", "https://feed.dialectic.example"),
        ("dialectic", "https://feed.acme.example"),
    ] {
        assert!(
            curator_refusal_for(
                dir.path(),
                scope(),
                "pro",
                curator,
                endpoint,
                catalog,
                403,
                body
            )
            .is_none()
        );
        assert!(
            attestation_for(dir.path(), scope(), "pro").is_some(),
            "{curator} {endpoint}"
        );
    }
    // Dialectic's own refusal: mapped, and the statement is dropped.
    let (slug, _) = curator_refusal_for(
        dir.path(),
        scope(),
        "pro",
        "dialectic",
        "https://feed.dialectic.example",
        catalog,
        403,
        body,
    )
    .unwrap();
    assert_eq!(slug, "checkout_needed");
    assert!(attestation_for(dir.path(), scope(), "pro").is_none());
}

/// The reply says "subscribe and pay" and isn't a refusal.
#[test]
fn consent_reply_table() {
    for yes in [
        "Subscribe and pay",
        "subscribe and pay",
        "SUBSCRIBE AND PAY.",
        "Subscribe and pay!",
        "I agree to the no-refund part. Subscribe and pay.",
        "Subscribe and pay. I agree to the 14-day no-refund part too.",
        "Subscribe and pay. I agree that I can't get a refund within 14 days.",
        "Subscribe and pay. I agree to the refund line too.",
        "Yes, subscribe and pay",
        "OK, subscribe and pay",
        "I understand I can't get a refund. Subscribe and pay",
        "No-refund is fine, subscribe and pay",
        "subscribe and pay — and yes, no refund within 14 days",
    ] {
        assert!(reply_consents(yes), "should consent: {yes:?}");
    }
    for no in [
        "",
        "I agree",
        "Subscribe and don't pay",
        "subscribed",
        "unsubscribe",
        "subscription",
        "No, subscribe and pay later",
        "no subscribe and pay",
        "Don't subscribe and pay",
        "don’t subscribe and pay",
        "Do not subscribe and pay",
        "do not subscribe and pay yet",
        "I don't want to subscribe and pay",
        "Please do not subscribe and pay",
        "I won't subscribe and pay",
        "Stop. Subscribe and pay? No",
        "Cancel, I don't want to subscribe and pay",
        "cancel subscribe and pay",
        "Wait, subscribe and pay?",
        "never subscribe and pay",
        "What happens if I subscribe and pay? Don't subscribe and pay yet.",
    ] {
        assert!(!reply_consents(no), "should refuse: {no:?}");
    }
}

/// A condition, a deferral or anything that isn't plain
/// agreement next to the word is no consent; friendly plain yeses still are.
#[test]
fn conditional_reply_is_no_consent_table() {
    for no in [
        "Yes but I want to think about it first. Subscribe and pay",
        "I refuse to subscribe and pay",
        "Subscribe and pay later",
        "I'll subscribe and pay next month",
        "Maybe. Subscribe and pay",
        "Hold on, subscribe and pay",
        "Should I subscribe and pay",
        "I'd rather not. Subscribe and pay is too expensive",
        "Yes, but not now. Subscribe and pay",
        "Not yet, subscribe and pay tomorrow",
        "Subscribe and pay if my wife agrees",
        "Subscribe and pay once I check with my accountant",
        "Let me ask my partner, then subscribe and pay",
        "Subscribe and pay to the cheaper one instead",
        "subscribe and pay (not really)",
        "Subscribe and pay. Actually no.",
        // Question-shaped, no '?'.
        "Is it okay to subscribe and pay",
        "Do I subscribe and pay",
        "Can I subscribe and pay now",
    ] {
        assert!(!reply_consents(no), "should refuse: {no:?}");
        assert!(reply_hedged(no), "should get the not-sure words: {no:?}");
    }
    for no in ["Confirm later", "Confirm if it's cheaper", "Maybe. Confirm"] {
        assert!(!reply_confirms(no), "should refuse: {no:?}");
    }
    for yes in [
        "Yes please, subscribe and pay, the Pro plan",
        "Subscribe and pay now please",
        "Go ahead and subscribe and pay",
        "Sounds good, subscribe and pay",
        "Okay, subscribe and pay. Thanks!",
        "Let's do it. Subscribe and pay",
    ] {
        assert!(reply_consents(yes), "should consent: {yes:?}");
    }
    for yes in [
        "Yes, confirm",
        "Okay, confirm it",
        "Confirm please",
        "Okay, I'm sending it now: Confirm",
        "Okay, just the word: **Confirm**",
        "**Confirm**",
        "Here is my answer: Confirm",
    ] {
        assert!(reply_confirms(yes), "should confirm: {yes:?}");
    }
}

/// After needs_address, the earlier "Subscribe and pay" is not a reply to
/// the question that is open now; nothing is sent, and the question is asked
/// again.
#[tokio::test]
async fn reply_from_before_address_step_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    *fake.start_line.lock().unwrap() = Some(LINE.into());
    let s = start(
        Some(&b),
        dir.path(),
        scope(),
        "basic",
        &StartOpts::default(),
        1,
    )
    .await;
    let first_q = s["question_id"].as_str().unwrap().to_string();
    fake.submits
        .lock()
        .unwrap()
        .push_back(json!({"status":"needs_address","owner_words":NEEDS_ADDRESS}));
    let r = submit(
        Some(&b),
        dir.path(),
        scope(),
        &details("FR"),
        Some("Subscribe and pay"),
        Some(&first_q),
        2,
    )
    .await;
    assert_eq!(r["state"], "needs_address");
    let sent = fake.bodies("/v1/checkout/submit").len();
    let mut d = details("FR");
    d.billing_address = Some("1 Rue de Rivoli, 75001 Paris".into());
    // The agent replays the earlier "Subscribe and pay" with the old question id, or
    // with none at all: refused, nothing sent, the question asked again.
    for old in [Some(first_q.as_str()), None] {
        let replay = submit(
            Some(&b),
            dir.path(),
            scope(),
            &d,
            Some("Subscribe and pay"),
            old,
            3,
        )
        .await;
        assert_eq!(replay["state"], "reply_outdated", "{replay}");
        assert_eq!(replay["owner_words"], replay["final_question"]);
        assert!(
            replay["next"].as_str().unwrap().starts_with(REPLY_OUTDATED),
            "{replay}"
        );
        assert!(
            replay["final_question"]
                .as_str()
                .unwrap()
                .starts_with(&format!("{LINE}\n\n"))
        );
        assert_ne!(replay["question_id"].as_str(), Some(first_q.as_str()));
    }
    assert_eq!(
        fake.bodies("/v1/checkout/submit").len(),
        sent,
        "nothing sent"
    );
    // The address step itself carries no reply: it asks the final question
    // again, with the withdrawal line.
    let q = submit(Some(&b), dir.path(), scope(), &d, None, None, 4).await;
    assert_eq!(q["state"], "question");
    assert_eq!(q["withdrawal_line"], LINE);
    assert_eq!(
        q["final_question"],
        format!("{LINE}\n\nTo order, reply Subscribe and pay.")
    );
    assert_eq!(
        fake.bodies("/v1/checkout/submit").len(),
        sent,
        "nothing sent"
    );
    // A reply bound to the question before this one is still refused.
    let stale = submit(
        Some(&b),
        dir.path(),
        scope(),
        &d,
        Some("Subscribe and pay"),
        Some(&first_q),
        5,
    )
    .await;
    assert_eq!(stale["state"], "reply_outdated");
    assert_eq!(fake.bodies("/v1/checkout/submit").len(), sent);
}

/// Only a new reply to the final question asked after the address
/// completes; it goes with the address and as the withdrawal reply.
#[tokio::test]
async fn fresh_reply_after_address_completes() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    *fake.start_line.lock().unwrap() = Some(LINE.into());
    let s = start(
        Some(&b),
        dir.path(),
        scope(),
        "basic",
        &StartOpts::default(),
        1,
    )
    .await;
    fake.submits
        .lock()
        .unwrap()
        .push_back(json!({"status":"needs_address","owner_words":NEEDS_ADDRESS}));
    submit(
        Some(&b),
        dir.path(),
        scope(),
        &details("FR"),
        Some("Subscribe and pay"),
        s["question_id"].as_str(),
        2,
    )
    .await;
    let mut d = details("FR");
    d.billing_address = Some("1 Rue de Rivoli, 75001 Paris".into());
    let q = submit(Some(&b), dir.path(), scope(), &d, None, None, 3).await;
    let qid = q["question_id"].as_str().unwrap().to_string();
    // A new reply that doesn't subscribe is still not consent.
    let no = submit(
        Some(&b),
        dir.path(),
        scope(),
        &d,
        Some("Wait, what is this?"),
        Some(&qid),
        4,
    )
    .await;
    assert_eq!(no["state"], "reply_needed");
    fake.submits.lock().unwrap().push_back(
        json!({"status":"complete","attestation":attestation("basic"),"owner_words":"Done."}),
    );
    let reply = "Yes. Subscribe and pay, I agree to the no-refund part.";
    let done = submit(
        Some(&b),
        dir.path(),
        scope(),
        &d,
        Some(reply),
        Some(&qid),
        5,
    )
    .await;
    assert_eq!(done["state"], "complete", "{done}");
    let last = fake.bodies("/v1/checkout/submit").last().unwrap().clone();
    assert_eq!(last["billing_address"], "1 Rue de Rivoli, 75001 Paris");
    assert_eq!(
        last["withdrawal_reply"], reply,
        "the new reply, not the old one"
    );
    // One acceptance of the one text.
    assert_eq!(fake.bodies("/v1/terms/acceptance").len(), 1);
    // The question is used up with the checkout.
    assert!(checkout(dir.path(), scope()).is_none());
}

/// A closed pre-filled country is said at start, before the email;
/// a declared country is checked at start too, and an open one continues.
#[tokio::test]
async fn closed_market_told_before_email() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    fake.closed
        .lock()
        .unwrap()
        .extend(["prefill".into(), "US".into()]);
    let s = start(
        Some(&b),
        dir.path(),
        scope(),
        "basic",
        &StartOpts::default(),
        1,
    )
    .await;
    assert_eq!(s["state"], "closed_market", "{s}");
    assert_eq!(s["owner_words"], CLOSED_AT_START);
    assert_eq!(s["free_kept"], true);
    let next = s["next"].as_str().unwrap();
    assert!(
        next.contains("don't ask for their email") && next.contains("country"),
        "{next}"
    );
    assert!(checkout(dir.path(), scope()).is_none());
    // The person lives elsewhere: start again with that country.
    let opts = |c: &str| StartOpts {
        country: Some(c.into()),
        ..StartOpts::default()
    };
    let us = start(Some(&b), dir.path(), scope(), "basic", &opts("US"), 2).await;
    assert_eq!(us["state"], "closed_market");
    let at = start(Some(&b), dir.path(), scope(), "basic", &opts("AT"), 3).await;
    assert_eq!(at["state"], "started", "{at}");
    assert_eq!(
        fake.bodies("/v1/checkout/start").last().unwrap()["country"],
        "AT"
    );
    assert!(
        at["question_id"]
            .as_str()
            .is_some_and(|q| q.starts_with("q-"))
    );
    // The start answer asks for the country before the email.
    let next = at["next"].as_str().unwrap();
    assert!(
        next.find("country").unwrap() < next.find("email").unwrap(),
        "{next}"
    );
    // Nothing was ever submitted (no email went anywhere).
    assert!(fake.bodies("/v1/checkout/submit").is_empty());
}

/// A billing service whose start only says `closed: true`: the
/// pre-filled closed country is still said first.
#[tokio::test]
async fn closed_prefill_told_first_on_older_billing() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    fake.old_start
        .store(true, std::sync::atomic::Ordering::SeqCst);
    fake.closed.lock().unwrap().push("prefill".into());
    let s = start(
        Some(&b),
        dir.path(),
        scope(),
        "basic",
        &StartOpts::default(),
        1,
    )
    .await;
    assert_eq!(s["state"], "closed_market", "{s}");
    assert_eq!(s["owner_words"], MARKET_CLOSED_AT_START);
}

/// The closed-market sentences, exactly; none tells the person to choose
/// another country.
#[test]
fn closed_market_sentences_are_pinned() {
    const CLOSED: &str =
        "Paid plans aren't available in your country yet. Your Free plan keeps working.";
    assert_eq!(MARKET_CLOSED, CLOSED);
    assert_eq!(MARKET_CLOSED_AT_START, CLOSED);
    assert_eq!(CLOSED_AT_START, CLOSED);
    assert_eq!(
        MARKET_EXCLUDED,
        "Orbit isn't available in your country, so this plan can't be bought. Nothing was charged."
    );
    assert_eq!(
        MARKET_EXCLUDED_US,
        "Orbit isn't available to people who live in the United States, so this plan can't be bought. Nothing was charged."
    );
    assert_eq!(EXCLUDED_WORDS, MARKET_EXCLUDED_US);
    // The United States is named only for a declared United States or one of
    // its territories; any other country, or none declared, is not told it.
    for us in ["US", "PR", "GU", "VI", "AS", "MP", "UM", "us", " pr "] {
        assert_eq!(excluded_words(Some(us)), MARKET_EXCLUDED_US, "{us}");
    }
    for other in [
        "RU", "IR", "KP", "CU", "SY", "BY", "DE", "CH", "USA", "", "U",
    ] {
        assert_eq!(excluded_words(Some(other)), MARKET_EXCLUDED, "{other}");
        assert!(!excluded_words(Some(other)).contains("United States"));
    }
    assert_eq!(excluded_words(None), MARKET_EXCLUDED);
    // A refused country change never says a plan can't be bought.
    assert!(!COUNTRY_NOT_CHANGED.contains("bought"));
    for words in [
        MARKET_CLOSED,
        MARKET_CLOSED_AT_START,
        MARKET_EXCLUDED,
        MARKET_EXCLUDED_US,
        COUNTRY_CLOSED,
    ] {
        let lower = words.to_lowercase();
        for said in [
            "another country",
            "choose",
            "elsewhere",
            "to continue",
            "http",
            "403",
            "_",
        ] {
            assert!(!lower.contains(said), "{words}");
        }
    }
}

/// Billing's excluded_market at start: its own words (or Orbit's mirror),
/// the reason, a `next` that stops, and nothing kept.
#[tokio::test]
async fn excluded_market_at_start_says_the_words_and_stops() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    fake.excluded.lock().unwrap().extend([
        "US".into(),
        "um".into(),
        "ru".into(),
        "prefill:bare".into(),
    ]);
    let opts = |c: &str| StartOpts {
        country: Some(c.into()),
        ..StartOpts::default()
    };
    // Billing's own words for the United States; Orbit's own sentence where
    // billing sent none: the United States one for a declared territory, the
    // plain one for any other country and for a country nobody declared.
    for (country, words) in [
        (Some("US"), EXCLUDED_WORDS),
        (Some("UM"), MARKET_EXCLUDED_US),
        (Some("RU"), MARKET_EXCLUDED),
        (None, MARKET_EXCLUDED),
    ] {
        let o = country.map(opts).unwrap_or_default();
        let s = start(Some(&b), dir.path(), scope(), "basic", &o, 1).await;
        assert_eq!(s["state"], "closed_market", "{s}");
        assert_eq!(s["reason"], "excluded_market", "{s}");
        assert_eq!(s["owner_words"], words, "{s}");
        assert_eq!(
            s["owner_words"].as_str().unwrap().contains("United States"),
            matches!(country, Some("US" | "UM")),
            "{s}"
        );
        assert!(s.get("free_kept").is_none(), "{s}");
        plain(&s);
        let next = s["next"].as_str().unwrap();
        assert!(
            next.contains("and stop")
                && next.contains("don't suggest choosing a different country"),
            "{next}"
        );
        assert!(!next.contains("start_checkout"), "{next}");
        assert!(checkout(dir.path(), scope()).is_none());
    }
    // A closed country keeps its own answer, with no reason.
    fake.closed.lock().unwrap().push("KR".into());
    let kr = start(Some(&b), dir.path(), scope(), "basic", &opts("KR"), 2).await;
    assert_eq!(kr["owner_words"], CLOSED_AT_START);
    assert!(kr.get("reason").is_none(), "{kr}");
    assert_eq!(kr["free_kept"], true);
    assert!(
        kr["next"]
            .as_str()
            .unwrap()
            .contains("Don't suggest choosing a different country"),
        "{kr}"
    );
    // An open country still starts afterwards: nothing is locked.
    let at = start(Some(&b), dir.path(), scope(), "basic", &opts("AT"), 3).await;
    assert_eq!(at["state"], "started", "{at}");
    assert!(fake.bodies("/v1/checkout/submit").is_empty());
}

/// Billing's excluded_market on a submit: the same answer, checkout dropped.
#[tokio::test]
async fn excluded_market_on_submit_says_the_words_and_stops() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    for (sent, declared, words) in [
        (
            json!({"status":"excluded_market","owner_words":EXCLUDED_WORDS}),
            "US",
            EXCLUDED_WORDS,
        ),
        (
            json!({"status":"excluded_market"}),
            "US",
            MARKET_EXCLUDED_US,
        ),
        (
            json!({"status":"excluded_market"}),
            "PR",
            MARKET_EXCLUDED_US,
        ),
        // Another refused country is never told about the United States.
        (json!({"status":"excluded_market"}), "RU", MARKET_EXCLUDED),
    ] {
        start(
            Some(&b),
            dir.path(),
            scope(),
            "basic",
            &StartOpts::default(),
            1,
        )
        .await;
        fake.submits.lock().unwrap().push_back(sent);
        let r = answer(
            Some(&b),
            dir.path(),
            scope(),
            &details(declared),
            "Subscribe and pay",
            2,
        )
        .await;
        assert_eq!(r["state"], "closed_market", "{r}");
        assert_eq!(r["reason"], "excluded_market", "{r}");
        assert_eq!(r["owner_words"], words, "{r}");
        assert!(r["next"].as_str().unwrap().contains("and stop"), "{r}");
        assert!(checkout(dir.path(), scope()).is_none());
    }
}

/// Plain words never carry a status code or one of billing's field names.
fn plain(r: &Value) {
    let words = r["owner_words"].as_str().unwrap();
    for w in [
        "400",
        "401",
        "403",
        "404",
        "410",
        "HTTP",
        "too_long",
        "unauthorized",
        "not_found",
        "bad_accepted_at",
        "key_revoked",
        "link_expired",
        "question_id",
        "_",
    ] {
        assert!(!words.contains(w), "{w}: {words}");
    }
    assert!(r.get("free_kept").is_none(), "{r}");
    assert!(r["next"].as_str().is_some_and(|n| !n.is_empty()), "{r}");
}

async fn started_plan(b: &Billing<'_>, dir: &Path) -> String {
    let s = start(Some(b), dir, scope(), "basic", &StartOpts::default(), 1).await;
    assert_eq!(s["state"], "started", "{s}");
    s["question_id"].as_str().unwrap().to_string()
}

/// A reply billing finds too long: the question stays open with the same id, the person is asked
/// for a shorter reply, and the shorter one completes.
#[tokio::test]
async fn a_reply_that_is_too_long_keeps_the_question_open() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    *fake.start_line.lock().unwrap() = Some(LINE.into());
    let id = started_plan(&b, dir.path()).await;
    fake.submits
        .lock()
        .unwrap()
        .push_back(json!({"error":"too_long","status_code":400,
        "owner_words":"That's longer than we can take. Please shorten it."}));
    let long = format!("Subscribe and pay {}", "please ".repeat(90));
    let r = answer(Some(&b), dir.path(), scope(), &details("DE"), &long, 2).await;
    assert_eq!(r["state"], "reply_needed", "{r}");
    assert_eq!(r["reason"], "too_long");
    assert_eq!(r["owner_words"], REPLY_TOO_LONG);
    assert_eq!(
        r["question_id"],
        id.as_str(),
        "the same question is still open"
    );
    assert!(
        r["final_question"]
            .as_str()
            .unwrap()
            .contains("Subscribe and pay")
    );
    let next = r["next"].as_str().unwrap();
    assert!(
        next.contains("shorter reply")
            && next.contains("submit_checkout")
            && next.contains("same question_id"),
        "{next}"
    );
    plain(&r);
    fake.submits.lock().unwrap().push_back(
        json!({"status":"complete","attestation":attestation("basic"),"owner_words":"Done."}),
    );
    let r = submit(
        Some(&b),
        dir.path(),
        scope(),
        &details("DE"),
        Some("Subscribe and pay"),
        Some(&id),
        3,
    )
    .await;
    assert_eq!(r["state"], "complete", "{r}");
}

/// This computer's clock is ahead of billing's: the acceptance is sent once more without a time
/// and the checkout goes on; the person is never asked about a clock.
#[tokio::test]
async fn an_acceptance_time_billing_refuses_is_sent_again_without_it() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    fake.clock_ahead
        .store(true, std::sync::atomic::Ordering::SeqCst);
    started_plan(&b, dir.path()).await;
    fake.submits.lock().unwrap().push_back(
        json!({"status":"complete","attestation":attestation("basic"),"owner_words":"Done."}),
    );
    let r = answer(
        Some(&b),
        dir.path(),
        scope(),
        &details("DE"),
        "Subscribe and pay",
        2,
    )
    .await;
    assert_eq!(r["state"], "complete", "{r}");
    let acc = fake.bodies("/v1/terms/acceptance");
    assert_eq!(acc.len(), 2);
    assert!(acc[0].get("accepted_at").is_some());
    assert!(acc[1].get("accepted_at").is_none());
    assert_eq!(acc[1]["text_hash"], acc[0]["text_hash"]);
    // Refused again for another reason: plain words, the question kept.
    let f = Fail::Refused {
        status: 400,
        error: "bad_accepted_at".into(),
        owner_words: Some("Something in the request wasn't right.".into()),
    };
    let dir = tempfile::tempdir().unwrap();
    fake.clock_ahead
        .store(false, std::sync::atomic::Ordering::SeqCst);
    let id = started_plan(&b, dir.path()).await;
    let c = checkout(dir.path(), scope()).unwrap();
    let r = f.answer_for(dir.path(), scope(), &c);
    assert_eq!(r["state"], "try_later", "{r}");
    assert_eq!(r["owner_words"], BILLING_NOT_TAKEN);
    assert_eq!(r["question_id"], id.as_str());
    assert!(r["next"].as_str().unwrap().contains("date and time"));
    plain(&r);
}

/// A revoked or expired key (401 now, 403 `key_revoked` before) reads as a sign-in problem with
/// a next step, never as a verdict on the plan; the checkout stays open.
#[tokio::test]
async fn a_refused_key_is_a_sign_in_problem_with_a_next_step() {
    for status in [401_u16, 403] {
        let dir = tempfile::tempdir().unwrap();
        let (base, fake) = fake_billing().await;
        let http = reqwest::Client::new();
        let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
        started_plan(&b, dir.path()).await;
        *fake.status.lock().unwrap() = Some(status);
        let r = answer(
            Some(&b),
            dir.path(),
            scope(),
            &details("DE"),
            "Subscribe and pay",
            2,
        )
        .await;
        assert_eq!(r["state"], "try_later", "{status}: {r}");
        assert_eq!(r["reason"], "billing_sign_in");
        assert_eq!(r["owner_words"], BILLING_SIGN_IN);
        plain(&r);
        assert!(checkout(dir.path(), scope()).is_some());
        let r = start(
            Some(&b),
            dir.path(),
            scope(),
            "pro",
            &StartOpts::default(),
            3,
        )
        .await;
        assert_eq!(r["reason"], "billing_sign_in", "{status}: {r}");
        plain(&r);
    }
}

/// A checkout id billing doesn't know for this Safe (404), or one that has ended (410): the
/// checkout is dropped here and `next` names the call that starts its kind again.
#[tokio::test]
async fn an_unknown_or_ended_checkout_says_to_start_again() {
    for (code, slug) in [(404_u64, "not_found"), (410, "checkout_ended")] {
        let dir = tempfile::tempdir().unwrap();
        let (base, fake) = fake_billing().await;
        let http = reqwest::Client::new();
        let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
        started_plan(&b, dir.path()).await;
        fake.submits
            .lock()
            .unwrap()
            .push_back(json!({"error":slug,"status_code":code,
            "owner_words":"We couldn't find that."}));
        let r = answer(
            Some(&b),
            dir.path(),
            scope(),
            &details("DE"),
            "Subscribe and pay",
            2,
        )
        .await;
        assert_eq!(r["state"], "expired", "{code}: {r}");
        assert_eq!(r["owner_words"], CHECKOUT_ENDED);
        assert!(
            r["next"].as_str().unwrap().contains("start_checkout"),
            "{r}"
        );
        plain(&r);
        assert!(checkout(dir.path(), scope()).is_none());
        // The same for a country change, which starts again with change_country.
        assert!(store_attestation(
            dir.path(),
            scope(),
            "basic",
            &attestation("basic")
        ));
        let s = change_country(Some(&b), dir.path(), scope(), "AT", "I moved", None, 3).await;
        assert_eq!(s["state"], "started", "{s}");
        fake.submits
            .lock()
            .unwrap()
            .push_back(json!({"error":slug,"status_code":code,
            "owner_words":"We couldn't find that."}));
        let r = answer(Some(&b), dir.path(), scope(), &details("AT"), "Confirm", 4).await;
        assert_eq!(r["state"], "expired", "{code}: {r}");
        let next = r["next"].as_str().unwrap();
        assert!(
            next.contains("change_country") && !next.contains("start_checkout"),
            "{next}"
        );
        plain(&r);
        assert!(checkout(dir.path(), scope()).is_none());
    }
}

/// A link asked for a checkout that has ended (410) or isn't this Safe's (404) says to start
/// again; a link that was issued says what to do if it stops opening.
#[tokio::test]
async fn an_ended_checkout_gets_no_link_and_says_to_start_again() {
    for code in [410_u16, 404] {
        let dir = tempfile::tempdir().unwrap();
        let (base, fake) = fake_billing().await;
        let http = reqwest::Client::new();
        let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
        started_plan(&b, dir.path()).await;
        fake.submits
            .lock()
            .unwrap()
            .push_back(json!({"status":"needs_address","owner_words":NEEDS_ADDRESS}));
        let r = answer(
            Some(&b),
            dir.path(),
            scope(),
            &details("AT"),
            "Subscribe and pay",
            2,
        )
        .await;
        assert_eq!(r["state"], "needs_address", "{r}");
        let l = link(Some(&b), dir.path(), scope()).await;
        assert_eq!(l["state"], "link", "{l}");
        let next = l["next"].as_str().unwrap();
        assert!(
            next.contains("checkout_link again") && next.contains("start_checkout again"),
            "{next}"
        );
        *fake.link_error.lock().unwrap() = Some((
            code,
            json!({"error":"link_expired",
            "owner_words":"This link has expired."}),
        ));
        let l = link(Some(&b), dir.path(), scope()).await;
        assert_eq!(l["state"], "expired", "{code}: {l}");
        assert_eq!(l["owner_words"], CHECKOUT_ENDED);
        assert!(
            l["next"].as_str().unwrap().contains("start_checkout"),
            "{l}"
        );
        plain(&l);
        assert!(checkout(dir.path(), scope()).is_none());
        let l = link(Some(&b), dir.path(), scope()).await;
        assert_eq!(l["state"], "no_checkout", "{l}");
    }
}

/// The hosted page's own submit answers only a status and words. A finished checkout is taken
/// from billing with the key, never from that answer.
#[tokio::test]
async fn a_page_submit_with_only_status_and_words_completes_from_billing() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    started_plan(&b, dir.path()).await;
    let from_page = json!({"status": "complete", "owner_words": "Done. Your details are saved."});
    let r = page_result(Some(&b), dir.path(), scope(), &from_page).await;
    assert_eq!(r["state"], "waiting", "billing has no statement yet: {r}");
    *fake.attestation.lock().unwrap() = Some(attestation("basic"));
    let r = page_result(Some(&b), dir.path(), scope(), &from_page).await;
    assert_eq!(r["state"], "complete", "{r}");
    assert!(attestation_for(dir.path(), scope(), "basic").is_some());
}

/// Billing answers "no checkout needed": the plan purchase goes on exactly as on an Orbit with no
/// billing service, nothing is kept, and no later step reaches billing.
#[tokio::test]
async fn billing_says_no_checkout_needed_is_the_plain_purchase_flow() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    fake.checkout_off
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let opts = StartOpts::default();
    let unset = start(None, dir.path(), scope(), "basic", &opts, 1).await;
    let off = start(Some(&b), dir.path(), scope(), "basic", &opts, 1).await;
    assert_eq!(off, unset);
    assert_eq!(off["needed"], false);
    assert_eq!(off["state"], "not_needed");
    assert!(
        off["next"]
            .as_str()
            .unwrap()
            .contains("present_subscription_quote")
    );
    assert!(checkout(dir.path(), scope()).is_none(), "nothing is kept");
    assert!(checkout_not_offered(&b, "basic").await);
    let d = Details {
        email: "person@example.org".into(),
        country: "DE".into(),
        billing_address: None,
    };
    let r = submit(
        Some(&b),
        dir.path(),
        scope(),
        &d,
        Some("Subscribe and pay"),
        None,
        2,
    )
    .await;
    assert_eq!(r["state"], "no_checkout", "{r}");
    let r = link(Some(&b), dir.path(), scope()).await;
    assert_eq!(r["state"], "no_checkout", "{r}");
    assert!(
        fake.paths()
            .iter()
            .all(|p| p == "/v1/checkout/start" || p == "/v1/attestation"),
        "{:?}",
        fake.paths()
    );
}

/// The answer is asked for on every call: a checkout runs as soon as billing offers one, and an
/// open checkout is dropped when billing stops offering it.
#[tokio::test]
async fn the_no_checkout_answer_is_never_remembered() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    let opts = StartOpts::default();
    let off = |on: bool| {
        fake.checkout_off
            .store(on, std::sync::atomic::Ordering::SeqCst)
    };
    off(true);
    let r = start(Some(&b), dir.path(), scope(), "basic", &opts, 1).await;
    assert_eq!(r["state"], "not_needed", "{r}");
    off(false);
    assert!(!checkout_not_offered(&b, "basic").await);
    let r = start(Some(&b), dir.path(), scope(), "basic", &opts, 2).await;
    assert_eq!(r["state"], "started", "{r}");
    assert_eq!(r["needed"], true);
    assert!(checkout(dir.path(), scope()).is_some());
    off(true);
    let r = start(Some(&b), dir.path(), scope(), "basic", &opts, 3).await;
    assert_eq!(r["state"], "not_needed", "{r}");
    assert!(
        checkout(dir.path(), scope()).is_none(),
        "the open one is dropped"
    );
    let r = link(Some(&b), dir.path(), scope()).await;
    assert_eq!(r["state"], "no_checkout", "{r}");
}

/// A country change while billing runs no checkout says plainly that it can't be made now; the
/// plan's statement stays as it is.
#[tokio::test]
async fn a_country_change_while_billing_runs_no_checkout_is_not_available() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    assert!(store_attestation(
        dir.path(),
        scope(),
        "basic",
        &attestation("basic")
    ));
    fake.checkout_off
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let r = change_country(
        Some(&b),
        dir.path(),
        scope(),
        "AT",
        "I moved to Austria",
        None,
        1,
    )
    .await;
    assert_eq!(r["state"], "refused", "{r}");
    assert_eq!(r["reason"], "country_change_unavailable");
    assert_eq!(r["owner_words"], COUNTRY_NOT_AVAILABLE);
    assert!(checkout(dir.path(), scope()).is_none());
    assert_eq!(
        declared_country(dir.path(), scope(), "basic").as_deref(),
        Some("DE")
    );
    assert!(
        !fake
            .paths()
            .iter()
            .any(|p| p.contains("submit") || p.contains("link"))
    );
}

/// A start billing refuses with 400 is never asked again
/// with the plan alone; the renewal consent and the country are never dropped.
#[tokio::test]
async fn start_400_not_retried_without_fields() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    fake.old_start
        .store(true, std::sync::atomic::Ordering::SeqCst);
    for opts in [
        StartOpts {
            auto_renew_max: Some("25".into()),
            ..StartOpts::default()
        },
        StartOpts {
            country: Some("AT".into()),
            ..StartOpts::default()
        },
    ] {
        let n = fake.bodies("/v1/checkout/start").len();
        let r = start(Some(&b), dir.path(), scope(), "basic", &opts, 1).await;
        assert_eq!(r["state"], "refused", "{r}");
        assert_eq!(r["owner_words"], START_REFUSED);
        assert_eq!(r["free_kept"], true);
        let starts = fake.bodies("/v1/checkout/start");
        assert_eq!(starts.len(), n + 1, "asked once, never again with less");
        assert!(
            r.get("owner_words")
                .unwrap()
                .as_str()
                .unwrap()
                .starts_with("Billing couldn't start this checkout")
        );
    }
    assert!(checkout(dir.path(), scope()).is_none());
    assert!(fake.bodies("/v1/checkout/submit").is_empty());
}

/// A country change whose start billing refuses stays
/// refused; it never becomes an ordinary plan start.
#[tokio::test]
async fn country_change_start_refused_on_400() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    assert!(store_attestation(
        dir.path(),
        scope(),
        "basic",
        &attestation("basic")
    ));
    fake.old_start
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let r = change_country(
        Some(&b),
        dir.path(),
        scope(),
        "AT",
        "I moved to Austria",
        None,
        1,
    )
    .await;
    assert_eq!(r["state"], "refused", "{r}");
    assert_eq!(r["owner_words"], START_REFUSED);
    let starts = fake.bodies("/v1/checkout/start");
    assert_eq!(starts.len(), 1);
    assert_eq!(starts[0]["country"], "AT");
    assert!(
        checkout(dir.path(), scope()).is_none(),
        "no plan checkout started"
    );
    // The plan's statement (old country) is untouched.
    assert_eq!(
        declared_country(dir.path(), scope(), "basic").as_deref(),
        Some("DE")
    );
}

/// With the owner's renewal consent for this plan, the start
/// carries `auto_renew {max_price}` and the text billing serves says so.
#[tokio::test]
async fn auto_renew_consent_sent_at_start() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    let opts = StartOpts {
        auto_renew_max: Some("25".into()),
        ..StartOpts::default()
    };
    let s = start(Some(&b), dir.path(), scope(), "basic", &opts, 1).await;
    assert_eq!(s["state"], "started");
    assert_eq!(
        fake.bodies("/v1/checkout/start")[0]["auto_renew"],
        json!({"max_price": "25"})
    );
    assert!(s["owner_words"].as_str().unwrap().contains(RENEWS));
    // Without consent: no field at all.
    let dir2 = tempfile::tempdir().unwrap();
    start(
        Some(&b),
        dir2.path(),
        scope(),
        "basic",
        &StartOpts::default(),
        2,
    )
    .await;
    assert!(
        fake.bodies("/v1/checkout/start")[1]
            .get("auto_renew")
            .is_none()
    );
}

/// Basic is paid; a newer Pro checkout was confirmed but never
/// paid. The country change is for Basic, never for the unpaid Pro, and a
/// Safe with no paid plan gets no_plan whatever statements are on file.
#[tokio::test]
async fn change_country_is_for_the_paid_plan_not_the_newest_statement() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    assert!(store_attestation(
        dir.path(),
        scope(),
        "basic",
        &attestation("basic")
    ));
    let mut pro = attestation("pro");
    pro["payload"]["issued_at"] = json!(1_763_900_000u64);
    assert!(store_attestation(dir.path(), scope(), "pro", &pro));
    let free = change_country_paid(
        Some(&b),
        dir.path(),
        scope(),
        "AT",
        "I moved to Austria",
        None,
        PaidTier::None,
        1,
    )
    .await;
    assert_eq!(free["state"], "no_plan", "{free}");
    assert!(fake.bodies("/v1/checkout/start").is_empty());
    let s = change_country_paid(
        Some(&b),
        dir.path(),
        scope(),
        "AT",
        "I moved to Austria",
        None,
        PaidTier::Tier("basic".into()),
        2,
    )
    .await;
    assert_eq!(s["state"], "started", "{s}");
    assert_eq!(s["tier"], "basic", "{s}");
    assert_eq!(fake.bodies("/v1/checkout/start")[0]["tier"], "basic");
}

/// A paid plan is never "no running plan". With no country on file (the plan was bought
/// without a checkout) the answer says so and asks billing for nothing; with billing not yet
/// holding the payment it says the payment is still being recorded. A plan Orbit couldn't
/// read keeps billing's own answer.
#[tokio::test]
async fn change_country_for_a_paid_plan_never_says_no_running_plan() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    let ask = |paid: PaidTier, now: i64| {
        change_country_paid(
            Some(&b),
            dir.path(),
            scope(),
            "AT",
            "I moved to Austria",
            None,
            paid,
            now,
        )
    };
    let bare = ask(PaidTier::Tier("basic".into()), 1).await;
    assert_eq!(bare["state"], "refused", "{bare}");
    assert_eq!(bare["reason"], "no_country_on_file");
    assert_eq!(bare["owner_words"], COUNTRY_NOT_ON_FILE);
    assert!(
        bare["next"]
            .as_str()
            .unwrap()
            .contains("Nothing was changed")
    );
    assert!(fake.bodies("/v1/checkout/start").is_empty());

    assert!(store_attestation(
        dir.path(),
        scope(),
        "basic",
        &attestation("basic")
    ));
    fake.no_plan
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let early = ask(PaidTier::Tier("basic".into()), 2).await;
    assert_eq!(early["state"], "refused", "{early}");
    assert_eq!(early["reason"], "payment_not_recorded");
    assert_eq!(early["owner_words"], COUNTRY_PAYMENT_RECORDING);
    assert!(
        early["next"]
            .as_str()
            .unwrap()
            .contains("change_country again")
    );
    assert!(checkout(dir.path(), scope()).is_none());
    for a in [&bare, &early] {
        let words = a["owner_words"].as_str().unwrap();
        assert!(!words.contains("no running plan"), "{words}");
        assert!(words.contains("Nothing was changed"), "{words}");
        assert!(words.contains("your plan keeps working"), "{words}");
    }
    let unread = ask(PaidTier::Unknown, 3).await;
    assert_eq!(unread["state"], "no_plan", "{unread}");

    // Recorded: the same request starts the change.
    fake.no_plan
        .store(false, std::sync::atomic::Ordering::SeqCst);
    let later = ask(PaidTier::Tier("basic".into()), 4).await;
    assert_eq!(later["state"], "started", "{later}");
}

/// A person who moved updates the country for the current plan:
/// a checkout for that plan in country-update mode, no payment after it.
#[tokio::test]
async fn change_country_updates_evidence_without_payment() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    // No plan: nothing to update.
    let none = change_country(
        Some(&b),
        dir.path(),
        scope(),
        "AT",
        "I moved to Austria",
        None,
        1,
    )
    .await;
    assert_eq!(none["state"], "no_plan");
    assert!(fake.bodies("/v1/checkout/start").is_empty());
    assert!(store_attestation(
        dir.path(),
        scope(),
        "basic",
        &attestation("basic")
    ));
    // The agent's own initiative (no words from the person): refused.
    let empty = change_country(Some(&b), dir.path(), scope(), "AT", " ", None, 2).await;
    assert_eq!(empty["state"], "reply_needed");
    // The same country as on file: nothing to do.
    let same = change_country(
        Some(&b),
        dir.path(),
        scope(),
        "de",
        "I live in Germany",
        None,
        3,
    )
    .await;
    assert_eq!(same["state"], "unchanged");
    assert_eq!(
        declared_country(dir.path(), scope(), "basic").as_deref(),
        Some("DE")
    );
    // A move: the current plan's checkout, for the new country.
    let s = change_country(
        Some(&b),
        dir.path(),
        scope(),
        "at",
        "I moved to Austria",
        None,
        4,
    )
    .await;
    assert_eq!(s["state"], "started", "{s}");
    assert_eq!(s["purpose"], "country_change");
    assert_eq!(s["tier"], "basic");
    let body = &fake.bodies("/v1/checkout/start")[0];
    assert_eq!(
        (body["tier"].as_str(), body["country"].as_str()),
        (Some("basic"), Some("AT"))
    );
    assert_eq!(
        body["purpose"], "country_change",
        "billing is asked for the mode by name"
    );
    // Billing's own country question: no "Subscribe and pay", no refund line, no email.
    assert_eq!(s["final_question"], COUNTRY_Q, "{s}");
    assert!(s["withdrawal_line"].is_null(), "{s}");
    let all = s.to_string();
    for w in ["Subscribe", "By paying", "refund"] {
        assert!(!all.contains(w), "{w} in {all}");
    }
    assert!(
        s["next"].as_str().unwrap().contains("no email is needed"),
        "{s}"
    );
    // The old statement keeps renewals going until the new one replaces it.
    assert!(attestation_for(dir.path(), scope(), "basic").is_some());
    let mut moved = attestation("basic");
    moved["payload"]["country"] = json!("AT");
    moved["payload"]["issued_at"] = json!(1_763_800_000u64);
    // "Subscribe and pay" is not the answer to a country question; "Confirm" is.
    let wrong = answer(
        Some(&b),
        dir.path(),
        scope(),
        &no_email("AT"),
        "Subscribe and pay",
        5,
    )
    .await;
    assert_eq!(wrong["state"], "reply_needed", "{wrong}");
    assert!(fake.bodies("/v1/checkout/submit").is_empty());
    fake.submits.lock().unwrap().push_back(json!({"status":"complete","kind":"country_change","attestation":moved,
        "owner_words":"Your country of residence is now Austria. Your plan and price stay the same."}));
    let done = answer(Some(&b), dir.path(), scope(), &no_email("AT"), "confirm", 6).await;
    assert_eq!(done["state"], "complete", "{done}");
    assert_eq!(done["purpose"], "country_change");
    let said = done["owner_words"].as_str().unwrap();
    assert!(
        said.contains("now Austria") && said.contains("Nothing was charged"),
        "{said}"
    );
    let next = done["next"].as_str().unwrap();
    assert!(
        next.contains("Nothing was charged") && !next.contains("confirm_subscription"),
        "{next}"
    );
    // Sent: the country and the person's own reply as confirm_reply; no email,
    // no withdrawal reply, and no pre-contract acceptance.
    let sub = &fake.bodies("/v1/checkout/submit")[0];
    assert_eq!(sub["confirm_reply"], "confirm", "{sub}");
    assert_eq!(sub["country"], "AT");
    assert!(
        sub.get("email").is_none() && sub.get("withdrawal_reply").is_none(),
        "{sub}"
    );
    assert!(
        fake.bodies("/v1/terms/acceptance").is_empty(),
        "nothing accepted"
    );
    assert_eq!(
        declared_country(dir.path(), scope(), "basic").as_deref(),
        Some("AT")
    );
}

fn no_email(country: &str) -> Details {
    Details {
        email: String::new(),
        country: country.into(),
        billing_address: None,
    }
}

/// Billing's other answers to a country change: the address step
/// asks its question again (a new id), a refusal changes nothing, and a
/// billing without the evidence-only mode is refused in plain words.
#[tokio::test]
async fn country_change_address_refusal_and_older_billing() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    assert!(store_attestation(
        dir.path(),
        scope(),
        "basic",
        &attestation("basic")
    ));
    let s = change_country(
        Some(&b),
        dir.path(),
        scope(),
        "AT",
        "I moved to Austria",
        None,
        1,
    )
    .await;
    assert_eq!(s["state"], "started", "{s}");
    fake.submits.lock().unwrap().push_back(json!({"status":"needs_address","kind":"country_change",
        "owner_words":"Your country doesn't match where you're connecting from. Please add your billing address there."}));
    let addr = answer(Some(&b), dir.path(), scope(), &no_email("AT"), "Confirm", 2).await;
    assert_eq!(addr["state"], "needs_address", "{addr}");
    // The address alone sends nothing; the same country question comes back.
    let mut with = no_email("AT");
    with.billing_address = Some("Ringstrasse 1, 1010 Wien".into());
    let q = submit(Some(&b), dir.path(), scope(), &with, None, None, 3).await;
    assert_eq!(q["state"], "question", "{q}");
    assert_eq!(q["final_question"], COUNTRY_Q);
    assert_eq!(fake.bodies("/v1/checkout/submit").len(), 1);
    // The person says no: billing changes nothing; Orbit says so plainly.
    fake.submits.lock().unwrap().push_back(
        json!({"status":"needs_confirmation","kind":"country_change","owner_words":COUNTRY_Q}),
    );
    let again = answer(Some(&b), dir.path(), scope(), &with, "Confirm", 4).await;
    assert_eq!(again["state"], "question", "{again}");
    assert_eq!(again["final_question"], COUNTRY_Q);
    fake.submits
        .lock()
        .unwrap()
        .push_back(json!({"status":"not_changed","kind":"country_change",
        "owner_words":"Your country wasn't changed. Your plan stays as it is."}));
    let no = answer(Some(&b), dir.path(), scope(), &with, "Confirm", 5).await;
    assert_eq!(no["state"], "not_changed", "{no}");
    assert_eq!(
        no["owner_words"],
        "Your country wasn't changed. Your plan stays as it is."
    );
    assert!(checkout(dir.path(), scope()).is_none(), "nothing left open");
    // A billing service without the evidence-only mode: never the plan
    // checkout's "Subscribe and pay" and refund line for a move.
    fake.no_country_mode
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let old = change_country(
        Some(&b),
        dir.path(),
        scope(),
        "AT",
        "I moved to Austria",
        None,
        6,
    )
    .await;
    assert_eq!(old["state"], "refused", "{old}");
    assert_eq!(old["owner_words"], COUNTRY_NOT_AVAILABLE);
    assert!(!old.to_string().contains("Subscribe"));
}

/// A country update finished in the browser replaces the
/// plan's statement with billing's new one for this checkout, never the old.
#[tokio::test]
async fn page_country_change_takes_new_statement() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    let mut old = attestation("basic");
    old["payload"]["checkout_id"] = json!("c-0");
    assert!(store_attestation(dir.path(), scope(), "basic", &old));
    let s = change_country(
        Some(&b),
        dir.path(),
        scope(),
        "AT",
        COUNTRY_REQUEST_PAGE,
        None,
        1,
    )
    .await;
    assert_eq!(s["state"], "started", "{s}");
    // "Confirm" on the page: no pre-contract acceptance, just where the browser submits.
    let ready = page_confirm(Some(&b), dir.path(), scope(), "c-1", "", 2).await;
    assert_eq!(ready["state"], "ready", "{ready}");
    assert!(fake.bodies("/v1/terms/acceptance").is_empty());
    // Billing still serves the old statement: not confirmed yet.
    *fake.attestation.lock().unwrap() = Some(old.clone());
    let wait = page_result(
        Some(&b),
        dir.path(),
        scope(),
        &json!({"status":"complete","owner_words":"Done."}),
    )
    .await;
    assert_eq!(wait["state"], "waiting", "{wait}");
    let mut moved = attestation("basic");
    moved["payload"]["country"] = json!("AT");
    *fake.attestation.lock().unwrap() = Some(moved);
    let done = page_result(
        Some(&b),
        dir.path(),
        scope(),
        &json!({"status":"complete","owner_words":"Done."}),
    )
    .await;
    assert_eq!(done["state"], "complete", "{done}");
    assert_eq!(done["purpose"], "country_change");
    assert!(done.get("note").is_none(), "{done}");
    assert_eq!(
        declared_country(dir.path(), scope(), "basic").as_deref(),
        Some("AT")
    );
}

const COUNTRY_REQUEST_PAGE: &str = "Change my country of residence";

/// Billing's receipt page as plain lines for the chat.
#[test]
fn receipt_text_reads_like_the_page() {
    let html = "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>Receipt 1</title><style>body{font:14px sans-serif}td{padding:2px}</style></head><body><main><div class=\"card\"><h1>Receipt</h1><div class=\"seller\">Dialectic Atelier AG</div><table><tr><th>Receipt number</th><td>1</td></tr><tr><th>Total paid</th><td>0.002000 USDC</td></tr><tr><th>Note</th><td>A &amp; B &lt;ok&gt;</td></tr></table></div></main></body></html>";
    assert_eq!(
        receipt_text(html),
        "Receipt\nDialectic Atelier AG\nReceipt number: 1\nTotal paid: 0.002000 USDC\nNote: A & B <ok>"
    );
}

/// A move into another tax treatment carries the
/// updated plan text (and the withdrawal line) in the country question
/// itself; the person's Confirm accepts it. Orbit shows it verbatim and adds
/// no note. A customer with no running plan: plain words. A closed country:
/// billing's words.
#[tokio::test]
async fn country_change_new_terms_in_question_no_plan_and_closed() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    assert!(store_attestation(
        dir.path(),
        scope(),
        "basic",
        &attestation("basic")
    ));
    let s = change_country(
        Some(&b),
        dir.path(),
        scope(),
        "AU",
        "I moved to Australia",
        None,
        1,
    )
    .await;
    assert_eq!(s["state"], "started", "{s}");
    assert_eq!(s["terms_changed"], true, "{s}");
    let q = s["final_question"].as_str().unwrap();
    assert_eq!(
        q,
        country_q_with_terms(),
        "verbatim, terms and line included"
    );
    assert_eq!(s["owner_words"], q);
    let mut moved = attestation("basic");
    moved["payload"]["country"] = json!("AU");
    moved["payload"]["issued_at"] = json!(1_763_800_000u64);
    fake.submits.lock().unwrap().push_back(json!({"status":"complete","kind":"country_change","attestation":moved,
        "owner_words":"Your country of residence is now Australia. Your plan and price stay the same."}));
    let done = answer(Some(&b), dir.path(), scope(), &no_email("AU"), "Confirm", 2).await;
    assert_eq!(done["state"], "complete", "{done}");
    assert!(done.get("note").is_none(), "{done}");
    assert!(
        !done.to_string().contains("next payment will show"),
        "{done}"
    );
    // The Confirm is the acceptance: it goes as confirm_reply, and Orbit
    // posts no acceptance of its own.
    assert_eq!(
        fake.bodies("/v1/checkout/submit")[0]["confirm_reply"],
        "Confirm"
    );
    assert!(fake.bodies("/v1/terms/acceptance").is_empty());
    // No running plan at billing (409 no_plan): plain words, nothing open.
    fake.no_plan
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let none = change_country(
        Some(&b),
        dir.path(),
        scope(),
        "AT",
        "I moved to Austria",
        None,
        3,
    )
    .await;
    assert_eq!(none["state"], "no_plan", "{none}");
    assert_eq!(none["owner_words"], COUNTRY_NO_PLAN);
    assert!(COUNTRY_NO_PLAN.starts_with("There's no running plan to update yet."));
    // The plan ended between start and submit: the same words.
    fake.no_plan
        .store(false, std::sync::atomic::Ordering::SeqCst);
    change_country(
        Some(&b),
        dir.path(),
        scope(),
        "AT",
        "I moved to Austria",
        None,
        4,
    )
    .await;
    fake.submits
        .lock()
        .unwrap()
        .push_back(json!({"error":"no_plan","status_code":409,
        "owner_words":"There's no running paid plan to update. Your Free plan keeps working."}));
    let gone = answer(Some(&b), dir.path(), scope(), &no_email("AT"), "Confirm", 5).await;
    assert_eq!(gone["state"], "no_plan", "{gone}");
    assert_eq!(gone["owner_words"], COUNTRY_NO_PLAN);
    assert!(checkout(dir.path(), scope()).is_none());
    // A closed country: billing's own plain words, nothing started.
    fake.closed.lock().unwrap().push("KR".into());
    let closed = change_country(
        Some(&b),
        dir.path(),
        scope(),
        "KR",
        "I moved to Korea",
        None,
        6,
    )
    .await;
    assert_eq!(closed["state"], "closed_market", "{closed}");
    assert_eq!(closed["owner_words"], COUNTRY_CLOSED_WORDS);
    assert!(!closed.to_string().contains("Free plan"), "{closed}");
    assert!(checkout(dir.path(), scope()).is_none());
    // The United States: billing's excluded_market at start, its words, nothing started.
    fake.excluded.lock().unwrap().push("US".into());
    let us = change_country(
        Some(&b),
        dir.path(),
        scope(),
        "US",
        "I moved to the US",
        None,
        7,
    )
    .await;
    assert_eq!(us["state"], "closed_market", "{us}");
    assert_eq!(us["reason"], "excluded_market", "{us}");
    assert_eq!(us["purpose"], "country_change", "{us}");
    assert_eq!(us["owner_words"], EXCLUDED_WORDS);
    assert!(checkout(dir.path(), scope()).is_none());
    // The same refusal without billing's words: Orbit's own sentence says
    // only that nothing changed. It never says a plan can't be bought, and
    // never names the United States.
    fake.excluded.lock().unwrap().push("ru".into());
    let ru = change_country(
        Some(&b),
        dir.path(),
        scope(),
        "RU",
        "I moved to Russia",
        None,
        7,
    )
    .await;
    assert_eq!(ru["state"], "closed_market", "{ru}");
    assert_eq!(ru["reason"], "excluded_market", "{ru}");
    assert_eq!(
        ru["owner_words"],
        "Your country wasn't changed. Your plan stays as it is."
    );
    assert!(checkout(dir.path(), scope()).is_none());
    // The same refusal on a submit ends the checkout; a repeated submit sends nothing.
    let s = change_country(
        Some(&b),
        dir.path(),
        scope(),
        "AT",
        "I moved to Austria",
        None,
        8,
    )
    .await;
    assert_eq!(s["state"], "started", "{s}");
    fake.submits.lock().unwrap().push_back(
        json!({"status":"excluded_market","kind":"country_change","owner_words":EXCLUDED_WORDS}),
    );
    let sent = fake.bodies("/v1/checkout/submit").len();
    let r = answer(Some(&b), dir.path(), scope(), &no_email("US"), "Confirm", 9).await;
    assert_eq!(r["state"], "closed_market", "{r}");
    assert_eq!(r["reason"], "excluded_market", "{r}");
    assert_eq!(r["owner_words"], EXCLUDED_WORDS);
    assert!(checkout(dir.path(), scope()).is_none());
    let again = answer(
        Some(&b),
        dir.path(),
        scope(),
        &no_email("US"),
        "Confirm",
        10,
    )
    .await;
    assert_eq!(again["state"], "no_checkout", "{again}");
    assert_eq!(fake.bodies("/v1/checkout/submit").len(), sent + 1);
}

/// Billing's question for a move to Australia (another tax treatment): the
/// updated plan text and the withdrawal line follow it.
pub(crate) fn country_q_with_terms() -> String {
    format!(
        "Change your country of residence to Australia? Your price stays the same; the updated terms below apply from now. Reply Confirm to save.\n\n{}\n\n{LINE}",
        precontract(false)
    )
}

/// The question changed between start and submit
/// (a VAT period rolled over, the catalog changed). Billing answers
/// needs_confirmation with NEW words: Orbit shows them and asks again with a
/// new id; a reply bound to the old question is refused.
#[tokio::test]
async fn country_question_changed_is_asked_again() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    assert!(store_attestation(
        dir.path(),
        scope(),
        "basic",
        &attestation("basic")
    ));
    let s = change_country(
        Some(&b),
        dir.path(),
        scope(),
        "AU",
        "I moved to Australia",
        None,
        1,
    )
    .await;
    let old_id = s["question_id"].as_str().unwrap().to_string();
    let newer = format!("{}\n(updated)", country_q_with_terms());
    fake.submits.lock().unwrap().push_back(
        json!({"status":"needs_confirmation","kind":"country_change",
        "terms_changed": true, "owner_words": newer}),
    );
    let again = submit(
        Some(&b),
        dir.path(),
        scope(),
        &no_email("AU"),
        Some("Confirm"),
        Some(&old_id),
        2,
    )
    .await;
    assert_eq!(again["state"], "question", "{again}");
    assert_eq!(
        again["final_question"],
        newer.as_str(),
        "the new words, verbatim"
    );
    let new_id = again["question_id"].as_str().unwrap().to_string();
    assert_ne!(new_id, old_id);
    // The old id again: refused, nothing sent.
    let sent = fake.bodies("/v1/checkout/submit").len();
    let stale = submit(
        Some(&b),
        dir.path(),
        scope(),
        &no_email("AU"),
        Some("Confirm"),
        Some(&old_id),
        3,
    )
    .await;
    assert_eq!(stale["state"], "reply_outdated", "{stale}");
    assert_eq!(fake.bodies("/v1/checkout/submit").len(), sent);
    // The person's new Confirm, to the new question, goes.
    let mut moved = attestation("basic");
    moved["payload"]["country"] = json!("AU");
    moved["payload"]["issued_at"] = json!(1_763_800_000u64);
    fake.submits.lock().unwrap().push_back(json!({"status":"complete","kind":"country_change","attestation":moved,
        "owner_words":"Your country of residence is now Australia. Your plan and price stay the same."}));
    let open = checkout(dir.path(), scope())
        .and_then(|c| c.question_id)
        .unwrap();
    let done = submit(
        Some(&b),
        dir.path(),
        scope(),
        &no_email("AU"),
        Some("Confirm"),
        Some(&open),
        4,
    )
    .await;
    assert_eq!(done["state"], "complete", "{done}");
}

/// The page's browser submit (the hosted link, no
/// key) for a move that changes the tax treatment saves the evidence and
/// answers needs_confirmation ("confirm the updated terms in Orbit"). That
/// is not a new question: the page's Save press finishes over Orbit's keyed
/// path with the same Confirm, and billing reuses the evidence.
#[tokio::test]
async fn page_country_change_confirms_on_the_keyed_path() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    assert!(store_attestation(
        dir.path(),
        scope(),
        "basic",
        &attestation("basic")
    ));
    let s = change_country(
        Some(&b),
        dir.path(),
        scope(),
        "AU",
        COUNTRY_REQUEST_PAGE,
        None,
        1,
    )
    .await;
    assert_eq!(s["state"], "started", "{s}");
    let r = page_result(Some(&b), dir.path(), scope(), &json!({"status":"needs_confirmation","kind":"country_change",
        "terms_changed": true, "owner_words":"Your details are saved. To finish, confirm the updated terms in Orbit."})).await;
    assert_eq!(r["state"], "confirm_in_orbit", "{r}");
    assert_eq!(
        checkout(dir.path(), scope())
            .and_then(|c| c.question)
            .as_deref(),
        Some(country_q_with_terms().as_str()),
        "the question shown stays the question"
    );
    let mut moved = attestation("basic");
    moved["payload"]["country"] = json!("AU");
    moved["payload"]["issued_at"] = json!(1_763_800_000u64);
    fake.submits.lock().unwrap().push_back(json!({"status":"complete","kind":"country_change","attestation":moved,
        "owner_words":"Your country of residence is now Australia. Your plan and price stay the same."}));
    let mut d = no_email("AU");
    d.billing_address = Some("1 George St, Sydney".into());
    let done = page_country_confirm(Some(&b), dir.path(), scope(), &d).await;
    assert_eq!(done["state"], "complete", "{done}");
    let sub = &fake.bodies("/v1/checkout/submit")[0];
    assert_eq!(sub["confirm_reply"], "Confirm", "{sub}");
    assert_eq!(sub["country"], "AU");
    assert!(sub.get("email").is_none());
    assert_eq!(
        declared_country(dir.path(), scope(), "basic").as_deref(),
        Some("AU")
    );
    // Nothing to confirm (no country change open): nothing sent.
    let none = page_country_confirm(Some(&b), dir.path(), scope(), &d).await;
    assert_eq!(none["state"], "no_checkout", "{none}");
    assert_eq!(fake.bodies("/v1/checkout/submit").len(), 1);
}

/// Billing's `reason` on needs_confirmation decides, not the wording:
/// `confirm_in_orbit` keeps the question (the page finishes over the keyed
/// path), `question_changed` and `country_mismatch` show the new words. The
/// wording is read only when `reason` is absent.
#[tokio::test]
async fn needs_confirmation_reason_decides() {
    let cases: [(Option<&str>, &str, &str, bool); 8] = [
        // (reason, words, surface, new question?)
        (
            Some("confirm_in_orbit"),
            "Reply Confirm to save. (not a question here)",
            "page",
            false,
        ),
        (
            Some("question_changed"),
            "New words without the usual ending.",
            "page",
            true,
        ),
        (
            Some("country_mismatch"),
            "Change your country of residence to France? Reply Confirm to save.",
            "page",
            true,
        ),
        (
            Some("question_changed"),
            "New words without the usual ending.",
            "agent",
            true,
        ),
        (
            None,
            "Your details are saved. To finish, confirm the updated terms in Orbit.",
            "page",
            false,
        ),
        (
            None,
            "Change your country of residence to Austria? Reply Confirm to save.",
            "page",
            true,
        ),
        // The question asked, no Confirm in this submit: the same question, no error.
        (
            Some("awaiting_confirm"),
            "Billing's question, as before.",
            "page",
            false,
        ),
        (
            Some("awaiting_confirm"),
            "Billing's question, as before.",
            "agent",
            false,
        ),
    ];
    for (reason, words, surface, new_question) in cases {
        let dir = tempfile::tempdir().unwrap();
        let (base, fake) = fake_billing().await;
        let http = reqwest::Client::new();
        let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
        assert!(store_attestation(
            dir.path(),
            scope(),
            "basic",
            &attestation("basic")
        ));
        let s = change_country(Some(&b), dir.path(), scope(), "AT", "I moved", None, 1).await;
        let mut r =
            json!({"status":"needs_confirmation","kind":"country_change","owner_words":words});
        if let Some(reason) = reason {
            r["reason"] = json!(reason);
        }
        let got = if surface == "page" {
            page_result(Some(&b), dir.path(), scope(), &r).await
        } else {
            fake.submits.lock().unwrap().push_back(r.clone());
            submit(
                Some(&b),
                dir.path(),
                scope(),
                &no_email("AT"),
                Some("Confirm"),
                s["question_id"].as_str(),
                2,
            )
            .await
        };
        let label = format!("{reason:?} {surface}: {got}");
        let kept = checkout(dir.path(), scope())
            .and_then(|c| c.question)
            .unwrap();
        if new_question {
            assert_eq!(got["state"], "question", "{label}");
            assert_eq!(got["final_question"], words, "{label}");
            assert_eq!(kept, words, "{label}");
        } else if reason == Some("awaiting_confirm") {
            assert_eq!(got["state"], "question", "{label}");
            assert_eq!(
                got["final_question"], COUNTRY_Q,
                "the same question: {label}"
            );
            assert!(
                got.get("reason").is_none() && got["owner_words"] == COUNTRY_Q,
                "no error: {label}"
            );
            assert_eq!(kept, COUNTRY_Q, "{label}");
        } else {
            assert_eq!(got["state"], "confirm_in_orbit", "{label}");
            assert_eq!(kept, COUNTRY_Q, "the question shown stays: {label}");
        }
    }
}

/// A hedged reply is no consent, even with the word in it. It
/// asks a question or says the person isn't sure: they are told, in plain
/// words, to reply the word once they're sure.
#[test]
fn hedged_reply_is_no_consent_table() {
    for hedged in [
        "I'm not sure what I'm confirming… Confirm",
        "Confirm? I think",
        "I don't understand this, but confirm",
        "I dont understand. Confirm",
        "What is this? Confirm",
        "what's the 14 days thing? confirm",
        "Not sure. Subscribe",
        "Subscribe, I guess? I'm unsure",
        "I do not understand the terms. Subscribe.",
        "I'm confused, subscribe",
        "No idea what this is, subscribe",
    ] {
        assert!(
            !reply_confirms(hedged) && !reply_consents(hedged),
            "hedged, should refuse: {hedged:?}"
        );
    }
    // Still yes: plain agreement, including words that only look close.
    for yes in [
        "Confirm",
        "confirm.",
        "Yes, confirm",
        "I'm sure. Confirm",
        "I understand. Confirm",
        "I understand I can't get a refund. Subscribe and pay",
    ] {
        assert!(
            reply_confirms(yes) || reply_consents(yes),
            "should consent: {yes:?}"
        );
    }
}

/// The hedged reply is refused before anything is sent, with plain words for
/// the person.
#[tokio::test]
async fn hedged_reply_refused_in_plain_words() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    assert!(store_attestation(
        dir.path(),
        scope(),
        "basic",
        &attestation("basic")
    ));
    change_country(Some(&b), dir.path(), scope(), "AT", "I moved", None, 1).await;
    let r = answer(
        Some(&b),
        dir.path(),
        scope(),
        &no_email("AT"),
        "I'm not sure what I'm confirming… Confirm",
        2,
    )
    .await;
    assert_eq!(r["state"], "reply_needed", "{r}");
    assert_eq!(r["reason"], "not_sure");
    // A country change names only its own word.
    assert_eq!(r["owner_words"], HEDGED_CONFIRM);
    assert_eq!(
        r["owner_words"],
        "To go ahead, reply Confirm once you're sure."
    );
    assert_eq!(r["final_question"], COUNTRY_Q);
    assert!(fake.bodies("/v1/checkout/submit").is_empty());
}

/// A country change met a billing sign-in error (401): Orbit says what
/// happened, not "no running plan". A busy billing (503) is "busy". "No
/// running plan" only when billing says no_plan.
#[tokio::test]
async fn billing_401_not_shown_as_no_plan() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    // No statement on this computer: Orbit asks billing for it.
    *fake.status.lock().unwrap() = Some(401);
    let r = change_country(Some(&b), dir.path(), scope(), "AT", "I moved", None, 1).await;
    assert_ne!(r["state"], "no_plan", "{r}");
    assert_eq!(r["owner_words"], BILLING_SIGN_IN, "{r}");
    assert!(!r.to_string().contains("no running plan"), "{r}");
    *fake.status.lock().unwrap() = Some(503);
    let r = change_country(Some(&b), dir.path(), scope(), "AT", "I moved", None, 2).await;
    assert_eq!(r["owner_words"], BILLING_BUSY, "{r}");
    // 401 at start (a statement on file): the same faithful words.
    *fake.status.lock().unwrap() = None;
    assert!(store_attestation(
        dir.path(),
        scope(),
        "basic",
        &attestation("basic")
    ));
    *fake.status.lock().unwrap() = Some(401);
    let r = change_country(Some(&b), dir.path(), scope(), "AT", "I moved", None, 3).await;
    assert_eq!(r["owner_words"], BILLING_SIGN_IN, "{r}");
    // Billing's own no_plan: the only way to "no running plan".
    *fake.status.lock().unwrap() = None;
    fake.no_plan
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let r = change_country(Some(&b), dir.path(), scope(), "AT", "I moved", None, 4).await;
    assert_eq!(r["state"], "no_plan", "{r}");
    assert_eq!(r["owner_words"], COUNTRY_NO_PLAN);
    for w in [BILLING_SIGN_IN, BILLING_BUSY] {
        assert!(!w.contains("401") && !w.contains("503") && !w.contains("HTTP"));
    }
}

/// The hedged-reply sentence names only the word the open question asks for.
#[tokio::test]
async fn hedged_reply_names_the_questions_own_word() {
    let dir = tempfile::tempdir().unwrap();
    let (base, _fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    start(
        Some(&b),
        dir.path(),
        scope(),
        "basic",
        &StartOpts::default(),
        1,
    )
    .await;
    let r = answer(
        Some(&b),
        dir.path(),
        scope(),
        &details("DE"),
        "Not sure. Subscribe and pay",
        2,
    )
    .await;
    assert_eq!(r["reason"], "not_sure", "{r}");
    assert_eq!(
        r["owner_words"],
        "To go ahead, reply Subscribe and pay once you're sure."
    );
    assert!(!r["owner_words"].as_str().unwrap().contains("Confirm"));
}

/// A country change's link leads back to the country
/// change (submit_checkout, nothing charged), never to the plan-payment
/// steps present_subscription_quote / confirm_subscription / check_now.
#[tokio::test]
async fn country_change_link_next_is_the_country_change() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    assert!(store_attestation(
        dir.path(),
        scope(),
        "basic",
        &attestation("basic")
    ));
    let s = change_country(
        Some(&b),
        dir.path(),
        scope(),
        "AT",
        "I moved to Austria",
        None,
        1,
    )
    .await;
    assert_eq!(s["state"], "started", "{s}");
    fake.submits
        .lock()
        .unwrap()
        .push_back(json!({"status":"needs_address","kind":"country_change",
        "owner_words":"Please add your billing address there."}));
    let addr = answer(Some(&b), dir.path(), scope(), &no_email("AT"), "Confirm", 2).await;
    assert_eq!(addr["state"], "needs_address", "{addr}");
    let l = link(Some(&b), dir.path(), scope()).await;
    assert_eq!(l["state"], "link", "{l}");
    assert_eq!(l["next"], LINK_NEXT_COUNTRY);
    let next = l["next"].as_str().unwrap();
    assert!(next.contains("submit_checkout"), "{next}");
    assert!(next.contains("Nothing is charged"), "{next}");
    let named: Vec<&str> = next
        .split(". ")
        .filter(|s| !s.contains("do not call"))
        .collect();
    for step in [
        "present_subscription_quote",
        "confirm_subscription",
        "check_now",
    ] {
        assert!(
            named.iter().all(|s| !s.contains(step)),
            "{step} is named only as a step not to take: {next}"
        );
        assert!(next.contains(step), "and it is named as such: {next}");
    }
    // The person finished on the page. With no reply, Orbit
    // reads billing's statement for this checkout: complete, the saved
    // words, no second Confirm and never "the payment comes next".
    let id = checkout(dir.path(), scope()).unwrap().checkout_id;
    let mut moved = attestation("basic");
    moved["payload"]["country"] = json!("AT");
    moved["payload"]["checkout_id"] = json!(id);
    moved["payload"]["issued_at"] = json!(1_763_800_000u64);
    *fake.attestation.lock().unwrap() = Some(moved);
    let done = submit(
        Some(&b),
        dir.path(),
        scope(),
        &no_email("AT"),
        None,
        None,
        3,
    )
    .await;
    assert_eq!(done["state"], "complete", "{done}");
    assert_eq!(done["owner_words"], COUNTRY_SAVED, "{done}");
    assert!(!done.to_string().contains("payment comes next"), "{done}");
    assert!(
        checkout(dir.path(), scope()).is_none(),
        "the checkout is closed"
    );
    assert_eq!(
        declared_country(dir.path(), scope(), "basic").as_deref(),
        Some("AT")
    );
}

/// Only an officially assigned country code is ever sent to billing. A code
/// that is no longer a country, a reserved one or a name sends nothing and
/// is asked again, in words the person can read, with the instruction for
/// the agent in `next`; the open question keeps its id, so the same reply
/// completes once the country is placed.
#[tokio::test]
async fn a_country_orbit_cannot_place_is_asked_again_and_never_sent() {
    const NOT_COUNTRIES: [&str; 17] = [
        "SU",
        "ZR",
        "FX",
        "UK",
        "DY",
        "HV",
        "YU",
        "TP",
        "AN",
        "CS",
        "DD",
        "BU",
        "NT",
        "ZZ",
        "Russia",
        "United Kingdom",
        "",
    ];
    for bad in NOT_COUNTRIES {
        assert_eq!(country_code(bad), None, "{bad}");
    }
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    let id = started_plan(&b, dir.path()).await;
    let sent = fake.paths().len();
    for bad in NOT_COUNTRIES {
        let r = answer(
            Some(&b),
            dir.path(),
            scope(),
            &details(bad),
            "Subscribe and pay",
            2,
        )
        .await;
        assert_eq!(r["state"], "country_needed", "{bad}: {r}");
        assert_eq!(r["owner_words"], "Which country do you live in?", "{bad}");
        assert_eq!(r["next"], COUNTRY_CODE_NEXT, "{bad}");
        assert!(r["next"].as_str().unwrap().contains("never guess"), "{bad}");
    }
    // The page's keyed steps hold the same line.
    for bad in ["SU", "UK", "France"] {
        let r = page_withdrawal_line(Some(&b), dir.path(), scope(), &details(bad)).await;
        assert_eq!(r["state"], "country_needed", "{bad}: {r}");
        let r = page_country_confirm(Some(&b), dir.path(), scope(), &details(bad)).await;
        assert_ne!(r["state"], "complete", "{bad}: {r}");
    }
    assert_eq!(fake.paths().len(), sent, "nothing was sent for any of them");
    // The question is still the one that was open.
    assert_eq!(
        checkout(dir.path(), scope())
            .unwrap()
            .question_id
            .as_deref(),
        Some(id.as_str())
    );
    // The same reply with the country placed goes through, as its code.
    fake.submits.lock().unwrap().push_back(
        json!({"status":"complete","attestation":attestation("basic"),"owner_words":"Done."}),
    );
    let r = answer(
        Some(&b),
        dir.path(),
        scope(),
        &details(" ru "),
        "Subscribe and pay",
        3,
    )
    .await;
    assert_eq!(r["state"], "complete", "{r}");
    let submits = fake.bodies("/v1/checkout/submit");
    assert_eq!(submits.len(), 1);
    assert_eq!(submits[0]["country"], "RU");

    // A country change: the same rule before anything is started.
    let sent = fake.paths().len();
    for bad in NOT_COUNTRIES {
        let r = change_country(Some(&b), dir.path(), scope(), bad, "I moved", None, 4).await;
        assert_eq!(r["state"], "country_needed", "{bad}: {r}");
        assert_eq!(r["owner_words"], COUNTRY_ASK, "{bad}");
        assert_eq!(r["next"], COUNTRY_CODE_NEXT, "{bad}");
    }
    assert_eq!(fake.paths().len(), sent, "no country change was started");
}

/// The country change's `next` speaks of no 14-day line: billing sends none there.
#[tokio::test]
async fn a_country_change_mentions_no_withdrawal_line() {
    let dir = tempfile::tempdir().unwrap();
    let (base, _fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    assert!(store_attestation(
        dir.path(),
        scope(),
        "basic",
        &attestation("basic")
    ));
    let r = change_country(
        Some(&b),
        dir.path(),
        scope(),
        "AT",
        "I moved to Austria",
        None,
        1,
    )
    .await;
    assert_eq!(r["state"], "started", "{r}");
    let next = r["next"].as_str().unwrap();
    assert!(
        !next.contains("14-day") && !next.contains("withdraw"),
        "{next}"
    );
    assert!(next.contains("Confirm"), "{next}");
    assert!(r["withdrawal_line"].is_null(), "{r}");
}

/// The two replies the owner gave at the order question in real purchases
/// (the address shortened here), both refused up to 0.1.11-rc.1.
const REAL_ORDER_REPLIES: [&str; 2] = [
    "yes",
    "swizterland, ab@example.org and yes subscribe and pay",
];

/// The order question: every form that counts as the order.
#[test]
fn the_order_reply_counts_on_a_clear_yes() {
    for yes in REAL_ORDER_REPLIES {
        assert_eq!(read_reply(yes, Asked::Order, None), Reading::Yes, "{yes:?}");
    }
    // The words the question asks for, anywhere, in any case, with harmless
    // words around them.
    for yes in [
        "Subscribe and pay",
        "SUBSCRIBE AND PAY",
        "subscribe and pay please",
        "Yes, subscribe and pay",
        "ok subscribe and pay",
        "Switzerland, subscribe and pay",
        "person@example.org subscribe and pay",
        "CH, person@example.org, Subscribe And Pay.",
        "Send me the plan. Subscribe and pay",
        "My email is person@example.org and I live in Austria. Subscribe and pay.",
        "I'd like the Pro plan for my company so subscribe and pay",
    ] {
        assert_eq!(read_reply(yes, Asked::Order, None), Reading::Yes, "{yes:?}");
    }
    // A plain yes from the closed list, alone.
    for yes in [
        "yes",
        "yep",
        "yeah",
        "ok",
        "okay",
        "sure",
        "confirm",
        "confirmed",
        "go ahead",
        "do it",
        "pay",
        "subscribe",
    ] {
        assert_eq!(read_reply(yes, Asked::Order, None), Reading::Yes, "{yes:?}");
        let loud = format!("{}!", yes.to_uppercase());
        assert_eq!(
            read_reply(&loud, Asked::Order, None),
            Reading::Yes,
            "{loud:?}"
        );
    }
    // A plain yes that opens the reply, with plain words after it.
    for yes in [
        "Yes please",
        "Yes.",
        "yes 👍",
        "Yes, go ahead",
        "OK, do it",
        "ok thanks",
        "Sure, the Pro plan please",
        "Okay, subscribe",
        "Yes, subscribe",
        "Subscribe. Pay.",
        "Pay now please",
        "Please go ahead",
        "Great, yes",
        "Let's do it",
        "Confirmed, thanks",
        "yes person@example.org",
    ] {
        assert_eq!(read_reply(yes, Asked::Order, None), Reading::Yes, "{yes:?}");
    }
}

/// The order question: what never counts, and which answer it gets.
#[test]
fn the_order_reply_does_not_count_when_it_is_not_a_clear_yes() {
    // A question, a doubt, a condition, a deferral or a no: the not-sure
    // sentence, whatever else the reply says.
    for not_sure in [
        "yes?",
        "ok?",
        "Subscribe and pay?",
        "ok, what does it cost",
        "ok how do I pay",
        "maybe",
        "yes maybe",
        "yes I think",
        "yes, I guess",
        "ok, not sure",
        "I think subscribe and pay",
        "no",
        "No.",
        "nope",
        "not now",
        "no thanks",
        "yes, no wait",
        "ok but later",
        "sure, later",
        "wait",
        "ok wait",
        "stop",
        "cancel",
        "yes, cancel it",
        "don't",
        "don't pay",
        "do not subscribe",
        "Don't subscribe and pay",
        "don’t subscribe and pay",
        "I won't subscribe and pay",
        "Switzerland, person@example.org, don't subscribe and pay",
        "Subscribe and pay, not the Pro plan",
        "yes if it is free",
        "ok, the other plan",
        "Is it ok to pay",
        "Do I pay now",
    ] {
        assert_eq!(
            read_reply(not_sure, Asked::Order, None),
            Reading::NotSure,
            "{not_sure:?}"
        );
        assert!(reply_hedged(not_sure), "{not_sure:?}");
        assert!(!reply_consents(not_sure), "{not_sure:?}");
    }
    // Nothing in it answers the question: a country or an email alone,
    // another subject, or a yes with words Orbit can't read as plain.
    for unanswered in [
        "",
        "   ",
        "Switzerland",
        "CH",
        "person@example.org",
        "Switzerland, person@example.org",
        "I agree",
        "I accept",
        "hello",
        "thanks",
        "sounds good",
        "the Pro plan",
        "subscribed",
        "unsubscribe",
        "subscription",
        "payment",
        "yes, Switzerland",
        "ok tell me more about Pro",
        "sure, send me the terms",
        "ok, I'll read the terms",
        "yes I understand there is a refund",
        "I pay",
        "so I pay now",
        "I confirm",
    ] {
        assert_eq!(
            read_reply(unanswered, Asked::Order, None),
            Reading::Unanswered,
            "{unanswered:?}"
        );
        assert!(!reply_consents(unanswered), "{unanswered:?}");
    }
}

/// A country change's question takes "Confirm" the same forgiving way, and
/// never the order's own words.
#[test]
fn the_country_change_reply_counts_on_a_clear_yes() {
    for yes in [
        "Confirm",
        "confirm",
        "CONFIRMED",
        "Confirm, Austria",
        "Yes, confirm",
        "I confirm",
        "ok confirm, person@example.org",
        "I moved to Vienna last month, confirm",
        "yes",
        "yep",
        "yeah",
        "ok",
        "okay",
        "sure",
        "go ahead",
        "do it",
        "Yes please",
        "OK, go ahead",
    ] {
        assert_eq!(
            read_reply(yes, Asked::CountryChange, None),
            Reading::Yes,
            "{yes:?}"
        );
        assert!(reply_confirms(yes), "{yes:?}");
    }
    for not_sure in [
        "Confirm?",
        "confirm what this costs",
        "Don't confirm",
        "no",
        "yes but later",
        "maybe",
        "Confirm if the price stays",
    ] {
        assert_eq!(
            read_reply(not_sure, Asked::CountryChange, None),
            Reading::NotSure,
            "{not_sure:?}"
        );
    }
    // "pay" and "subscribe" are a yes to an order only; a country alone
    // answers nothing.
    for unanswered in [
        "pay",
        "subscribe",
        "Subscribe and pay",
        "Austria",
        "AT",
        "yes, Austria",
    ] {
        assert_eq!(
            read_reply(unanswered, Asked::CountryChange, None),
            Reading::Unanswered,
            "{unanswered:?}"
        );
    }
}

/// The order's forgiving reading is the order's alone: Orbit's Terms still
/// need their own words, and the renewal offer its own yes.
#[test]
fn the_forgiving_reading_is_for_the_order_and_the_country_change_only() {
    for bare in [
        "yes",
        "ok",
        "sure",
        "confirm",
        "go ahead",
        "Subscribe and pay",
    ] {
        assert!(!crate::terms::reply_accepts(bare), "{bare:?}");
    }
    assert!(crate::terms::reply_accepts("I accept"));
}

/// The renewal offer takes the six plain yeses and nothing more.
#[cfg(feature = "write")]
#[test]
fn the_renewal_offer_takes_its_own_yes_only() {
    for y in YES {
        assert_eq!(read_renewal_reply(y), RenewalReply::Yes, "{y}");
    }
    for other in [
        "confirm",
        "confirmed",
        "go ahead",
        "do it",
        "pay",
        "subscribe",
    ] {
        assert_eq!(read_renewal_reply(other), RenewalReply::Unclear, "{other}");
    }
}

/// Both real replies place the order. The email and the country sent to
/// billing are the tool's own arguments, never words from the reply, and the
/// reply is kept whole, as typed.
#[tokio::test]
async fn the_real_order_replies_place_the_order_with_the_tools_own_details() {
    for reply in REAL_ORDER_REPLIES {
        let dir = tempfile::tempdir().unwrap();
        let (base, fake) = fake_billing().await;
        let http = reqwest::Client::new();
        let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
        start(
            Some(&b),
            dir.path(),
            scope(),
            "basic",
            &StartOpts::default(),
            1,
        )
        .await;
        fake.submits.lock().unwrap().push_back(json!({
            "status": "complete", "attestation": attestation("basic"), "owner_words": "Done."
        }));
        let done = answer(Some(&b), dir.path(), scope(), &details("DE"), reply, 2).await;
        assert_eq!(done["state"], "complete", "{reply:?}: {done}");
        let sent = fake.bodies("/v1/checkout/submit");
        assert_eq!(sent.len(), 1, "{reply:?}");
        assert_eq!(sent[0]["withdrawal_reply"], reply, "whole, as typed");
        assert_eq!(sent[0]["country"], "DE", "the argument, not the reply");
        assert_eq!(sent[0]["email"], "person@example.org", "the argument");
    }
}

/// A reply that isn't a clear yes keeps today's answers: nothing is sent,
/// the question stays open under the same id, and the sentence for a person
/// who isn't sure no longer asks for the words "on its own".
#[tokio::test]
async fn an_unclear_order_reply_is_asked_again_and_nothing_is_sent() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    let s = start(
        Some(&b),
        dir.path(),
        scope(),
        "basic",
        &StartOpts::default(),
        1,
    )
    .await;
    let q = s["final_question"].as_str().unwrap().to_string();
    for reply in ["Switzerland, person@example.org", "I agree"] {
        let r = answer(Some(&b), dir.path(), scope(), &details("DE"), reply, 2).await;
        assert_eq!(r["state"], "reply_needed", "{reply:?}: {r}");
        assert!(r.get("reason").is_none(), "{reply:?}: {r}");
        assert_eq!(r["owner_words"], q, "the question again: {reply:?}");
        assert_eq!(r["question_id"], s["question_id"], "{reply:?}");
        assert!(r["next"].as_str().unwrap().starts_with(NEEDS_REPLY), "{r}");
    }
    for reply in [
        "Don't subscribe and pay",
        "Subscribe and pay? Not sure",
        "no",
    ] {
        let r = answer(Some(&b), dir.path(), scope(), &details("DE"), reply, 3).await;
        assert_eq!(r["state"], "reply_needed", "{reply:?}: {r}");
        assert_eq!(r["reason"], "not_sure", "{reply:?}: {r}");
        assert_eq!(
            r["owner_words"],
            "To go ahead, reply Subscribe and pay once you're sure."
        );
        assert_eq!(r["final_question"], q);
    }
    assert!(fake.bodies("/v1/checkout/submit").is_empty());
    assert!(fake.bodies("/v1/terms/acceptance").is_empty());
    for words in [
        HEDGED_SUBSCRIBE,
        HEDGED_CONFIRM,
        NEEDS_REPLY,
        COUNTRY_NEEDS_CONFIRM,
    ] {
        assert!(!words.contains("on its own"), "{words}");
    }
}

/// The reply counts only for the question that is open: under an older
/// question's id, or under none, it is reply_outdated whatever it says.
#[tokio::test]
async fn a_reply_to_an_older_question_is_outdated_whatever_it_says() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    let s = start(
        Some(&b),
        dir.path(),
        scope(),
        "basic",
        &StartOpts::default(),
        1,
    )
    .await;
    let first = s["question_id"].as_str().unwrap().to_string();
    // A new question replaces the first one.
    let again = submit(Some(&b), dir.path(), scope(), &details("DE"), None, None, 2).await;
    let mut open = checkout(dir.path(), scope())
        .and_then(|c| c.question_id)
        .expect("a question is open");
    assert_ne!(open, first, "{again}");
    for reply in [
        "yes",
        "ok",
        "Subscribe and pay",
        "swizterland, ab@example.org and yes subscribe and pay",
    ] {
        for stale in [Some(first.as_str()), None, Some("")] {
            let r = submit(
                Some(&b),
                dir.path(),
                scope(),
                &details("DE"),
                Some(reply),
                stale,
                3,
            )
            .await;
            assert_eq!(r["state"], "reply_outdated", "{reply:?} {stale:?}: {r}");
            // Each refusal opens a new question; the one before it is stale too.
            let now_open = checkout(dir.path(), scope())
                .and_then(|c| c.question_id)
                .unwrap();
            assert_ne!(now_open, open);
            open = now_open;
        }
    }
    assert!(fake.bodies("/v1/checkout/submit").is_empty());
    assert!(fake.bodies("/v1/terms/acceptance").is_empty());
}

/// A "yes" given to the automatic-renewal offer is bound to the offer's own
/// question: sent as the order's reply under that id, it places no order.
#[cfg(feature = "write")]
#[tokio::test]
async fn a_yes_to_the_renewal_offer_cannot_be_replayed_as_the_order() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    let offer = offer_renewal(
        dir.path(),
        scope(),
        RenewalTerms {
            tier: "basic".into(),
            max_price_per_period: "0.02".into(),
            period_s: 2_592_000,
            replaces: None,
        },
    )
    .unwrap();
    let renewal_q = offer["question_id"].as_str().unwrap().to_string();
    assert_eq!(read_renewal_reply("yes"), RenewalReply::Yes);
    let s = start(
        Some(&b),
        dir.path(),
        scope(),
        "basic",
        &StartOpts::default(),
        1,
    )
    .await;
    assert_ne!(s["question_id"], renewal_q, "{s}");
    let replay = submit(
        Some(&b),
        dir.path(),
        scope(),
        &details("DE"),
        Some("yes"),
        Some(&renewal_q),
        2,
    )
    .await;
    assert_eq!(replay["state"], "reply_outdated", "{replay}");
    assert!(fake.bodies("/v1/checkout/submit").is_empty());
    assert!(fake.bodies("/v1/terms/acceptance").is_empty());
    // The same word under the order question's own id is the order.
    fake.submits.lock().unwrap().push_back(json!({
        "status": "complete", "attestation": attestation("basic"), "owner_words": "Done."
    }));
    let done = answer(Some(&b), dir.path(), scope(), &details("DE"), "yes", 3).await;
    assert_eq!(done["state"], "complete", "{done}");
}

/// A country change's reply goes to billing whole, as typed, once Orbit
/// reads it as a yes; a reply that isn't one is never sent.
#[tokio::test]
async fn the_country_change_confirm_is_read_the_same_forgiving_way() {
    for (reply, sent) in [
        ("Confirm, Austria", true),
        ("ok confirm please", true),
        ("yes", true),
        ("Austria", false),
        ("Subscribe and pay", false),
        ("Don't confirm", false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (base, fake) = fake_billing().await;
        let http = reqwest::Client::new();
        let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
        assert!(store_attestation(
            dir.path(),
            scope(),
            "basic",
            &attestation("basic")
        ));
        change_country(Some(&b), dir.path(), scope(), "AT", "I moved", None, 1).await;
        let mut moved = attestation("basic");
        moved["payload"]["country"] = json!("AT");
        moved["payload"]["issued_at"] = json!(1_763_800_000u64);
        fake.submits.lock().unwrap().push_back(json!({
            "status": "complete", "kind": "country_change", "attestation": moved,
            "owner_words": "Your country of residence is now Austria."
        }));
        let r = answer(Some(&b), dir.path(), scope(), &no_email("AT"), reply, 2).await;
        let bodies = fake.bodies("/v1/checkout/submit");
        if sent {
            assert_eq!(r["state"], "complete", "{reply:?}: {r}");
            assert_eq!(bodies.len(), 1, "{reply:?}");
            assert_eq!(bodies[0]["confirm_reply"], reply, "whole, as typed");
            assert_eq!(bodies[0]["country"], "AT", "the argument");
        } else {
            assert_eq!(r["state"], "reply_needed", "{reply:?}: {r}");
            assert!(bodies.is_empty(), "{reply:?}");
        }
    }
}

/// A reply that names another plan or another amount than the open
/// checkout's is no clear yes to it, with the order's words in it or
/// without: the question is asked again. The checkout's own plan, price and
/// period, the 14 days of the withdrawal line, a country and an email
/// address are harmless.
#[test]
fn a_reply_that_contradicts_the_open_checkout_is_asked_again() {
    let pro = Open {
        tier: "pro",
        price: Some("0.02"),
        period_s: Some(2_592_000),
    };
    for yes in [
        "yes",
        "yes subscribe and pay",
        "Switzerland, me@example.com and yes subscribe and pay",
        "swizterland, ab@… and yes subscribe and pay",
        "ok pay 0.02",
        "Subscribe and pay 0.02 USDC",
        "subscribe and pay 0,02",
        "Subscribe and pay, 0.02 USDC every 30 days",
        "Yes please, subscribe and pay, the Pro plan",
        "Sure, the Pro plan please",
        "Subscribe and pay. I agree that I can't get a refund within 14 days.",
        "user123@example.com subscribe and pay",
    ] {
        assert_eq!(
            read_reply(yes, Asked::Order, Some(&pro)),
            Reading::Yes,
            "{yes:?}"
        );
    }
    for unclear in [
        "subscribe and pay 0.05",
        "yes for basic",
        "Subscribe and pay for the Basic plan",
        "yes, the free plan",
        "ok pay 0.01",
        "ok pay 20",
        "subscribe and pay 0.02 every 7 days",
        "Subscribe and pay, 1010 Wien",
        "subscribe and pay 0.02.5",
    ] {
        assert_eq!(
            read_reply(unclear, Asked::Order, Some(&pro)),
            Reading::Unanswered,
            "{unclear:?}"
        );
    }
    // A condition beside it is the not-sure reading, as before.
    assert_eq!(
        read_reply(
            "subscribe and pay but monthly 0.01",
            Asked::Order,
            Some(&pro)
        ),
        Reading::NotSure
    );
    // The same words for the plan they name.
    let basic = Open {
        tier: "basic",
        price: Some("0.01"),
        period_s: Some(86_400),
    };
    for (reply, read) in [
        ("yes, the Basic plan", Reading::Yes),
        ("ok pay 0.01", Reading::Yes),
        ("ok pay 0.02", Reading::Unanswered),
        ("Subscribe and pay, the Pro plan", Reading::Unanswered),
    ] {
        assert_eq!(
            read_reply(reply, Asked::Order, Some(&basic)),
            read,
            "{reply:?}"
        );
    }
    // A price Orbit couldn't read: any amount in the reply is asked again.
    let unknown = Open {
        tier: "pro",
        price: None,
        period_s: None,
    };
    assert_eq!(
        read_reply("subscribe and pay 0.02", Asked::Order, Some(&unknown)),
        Reading::Unanswered
    );
    assert_eq!(
        read_reply("subscribe and pay", Asked::Order, Some(&unknown)),
        Reading::Yes
    );
}

/// The open checkout's own plan and shown price decide in `submit_checkout`.
#[tokio::test]
async fn submit_reads_the_reply_against_the_open_checkout() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    let s = start(
        Some(&b),
        dir.path(),
        scope(),
        "pro",
        &StartOpts::default(),
        1,
    )
    .await;
    let id = s["checkout_id"].as_str().unwrap();
    let q = set_shown_terms(dir.path(), scope(), id, quoted("0.02", 2_592_000)).unwrap();
    for reply in ["subscribe and pay 0.05", "yes for basic"] {
        let r = answer(Some(&b), dir.path(), scope(), &details("DE"), reply, 2).await;
        assert_eq!(r["state"], "reply_needed", "{reply:?}: {r}");
        assert!(r.get("reason").is_none(), "{reply:?}: {r}");
        assert_eq!(r["owner_words"], q, "{reply:?}");
    }
    assert!(fake.bodies("/v1/checkout/submit").is_empty());
    fake.submits.lock().unwrap().push_back(json!({
        "status": "complete", "attestation": attestation("pro"), "owner_words": "Done."
    }));
    let done = answer(
        Some(&b),
        dir.path(),
        scope(),
        &details("DE"),
        "ok pay 0.02",
        3,
    )
    .await;
    assert_eq!(done["state"], "complete", "{done}");
}

/// Only a piece that is an email address and nothing else is left out
/// before the reply is read: a refusal, a doubt or a question glued to an
/// address is still read.
#[test]
fn a_refusal_glued_to_an_email_address_is_still_read() {
    for not_sure in [
        "ab@x.com,no",
        "yes me@x.com;cancel",
        "yes me@x.com,cancel",
        "yes ab@x.com:stop",
        "yes (ab@x.com)no",
        "yes ab@x.com?",
        "subscribe and pay ab@x.com,not",
        "subscribe and pay ab@x.com;later",
        "yes me@x.com.no",
        "yes me@x.com. No",
        "yes me@x.com.no thanks",
        "subscribe and pay me@x.com.cancel",
        "yes me@x.com.wait",
        "yes no@",
        "yes @no",
        "yes ab@x,no",
    ] {
        assert_eq!(
            read_reply(not_sure, Asked::Order, None),
            Reading::NotSure,
            "{not_sure:?}"
        );
    }
    for yes in [
        "yes me@x.com",
        "yes, me@x.com.",
        "yes <me@x.com>",
        "me@x.com, yes",
        "will.smith@example.com subscribe and pay",
        "no-reply@example.org, subscribe and pay",
        "Subscribe and pay; first.last+orbit@mail.example.co.uk",
    ] {
        assert_eq!(read_reply(yes, Asked::Order, None), Reading::Yes, "{yes:?}");
    }
}

/// Today's billing texts (the plan details, the withdrawal line, the status
/// messages, a country question) and ordinary writing in other scripts are
/// shown exactly as sent: nothing in them is a character Orbit never shows.
#[test]
fn real_billing_texts_are_shown_unchanged() {
    let real = [
        precontract(true),
        precontract(false),
        LINE.to_string(),
        WITHDRAWAL_LINE.to_string(),
        NEEDS_ADDRESS.to_string(),
        CLOSED.to_string(),
        COUNTRY_Q.to_string(),
        COUNTRY_CLOSED_WORDS.to_string(),
        EXCLUDED_WORDS.to_string(),
        RENEWS.to_string(),
        "Basic plan: 20 USDC every 30 days, VAT included.\nYour plan renews automatically every 30 days at no more than 20 USDC until you cancel.\nWhat's in Basic: https://docs.example.invalid/plans\nTerms: https://docs.example.invalid/terms\nYour right to withdraw: https://docs.example.invalid/withdrawal\nAbout the seller: https://docs.example.invalid/seller".to_string(),
        "Done. Your details are saved. The payment comes next.".to_string(),
        "Please read the plan details above and reply to accept them before paying.".to_string(),
        "To order, reply Subscribe and pay. You will pay 20 USDC now, and every 30 days until you stop.".to_string(),
        "That country wasn't recognised. Please choose your country of residence again. Nothing was charged.".to_string(),
        // Tabs, typographic punctuation, accents, other scripts, emoji with a joiner, a word joiner.
        "a\tb\n“Zürich” — Österreich’s café · 東京 · Ελλάδα · مرحبا · שלום · 👩‍💻 · a\u{2060}b · a\u{00a0}b".to_string(),
    ];
    for text in real {
        assert!(
            matches!(shown(&text), std::borrow::Cow::Borrowed(_)),
            "{text:?}"
        );
        assert_eq!(shown(&text), text);
    }
}

/// Control characters (other than newline and tab) and direction overrides
/// are never shown; everything around them is, in order.
#[test]
fn control_and_direction_override_characters_are_never_shown() {
    for (sent, seen) in [
        ("pay \u{202e}won\u{202c} 20 USDC", "pay won 20 USDC"),
        ("a\u{0}b\u{7}c\u{8}d\u{1b}[31me\u{7f}f\rg", "abcd[31mefg"),
        ("a\u{85}b\u{9b}c", "abc"),
        (
            "\u{61c}a\u{200e}b\u{200f}c\u{2066}d\u{2067}e\u{2068}f\u{2069}g\u{202a}h\u{202b}i\u{202d}j",
            "abcdefghij",
        ),
        ("line one\n\tline two", "line one\n\tline two"),
    ] {
        assert_eq!(shown(sent), seen, "{sent:?}");
    }
    let answer = shown_answer(json!({
        "owner_words": "a\u{202e}b",
        "list": ["c\u{7}d", 1, null, {"deep": "e\u{1b}f"}],
        "text_hash": "ab12",
    }));
    assert_eq!(
        answer,
        json!({"owner_words": "ab", "list": ["cd", 1, null, {"deep": "ef"}], "text_hash": "ab12"})
    );
}

/// A text with such characters is shown without them, while the hash, the
/// kept checkout and the acceptance sent to billing stay those of the words
/// exactly as billing sent them.
#[tokio::test]
async fn hidden_characters_are_dropped_from_what_is_shown_and_the_hash_stays_billings() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    let sent_line = format!("\u{202e}{LINE}\u{202c}\u{7}");
    *fake.start_line.lock().unwrap() = Some(sent_line.clone());
    let s = start(
        Some(&b),
        dir.path(),
        scope(),
        "basic",
        &StartOpts::default(),
        1,
    )
    .await;
    assert_eq!(s["state"], "started", "{s}");
    assert_eq!(s["withdrawal_line"], LINE);
    assert!(
        s["final_question"]
            .as_str()
            .unwrap()
            .starts_with(&format!("{LINE}\n\n")),
        "{s}"
    );
    assert_eq!(
        checkout(dir.path(), scope()).unwrap().withdrawal_line,
        Some(sent_line),
        "kept as sent"
    );

    // New plan details with hidden characters: shown without them, hashed with them.
    let clean = precontract(false);
    let sent = clean.replacen("Basic plan", "Basic\u{202e} plan\u{1b}", 1) + "\u{200f}";
    assert_ne!(sent, clean);
    fake.submits
        .lock()
        .unwrap()
        .push_back(json!({"status":"needs_acceptance","owner_words":sent}));
    let r = answer(
        Some(&b),
        dir.path(),
        scope(),
        &details("US"),
        "Subscribe and pay",
        2,
    )
    .await;
    assert_eq!(r["state"], "needs_acceptance", "{r}");
    assert_eq!(r["changed"], "text");
    assert_eq!(r["owner_words"], clean);
    assert_eq!(r["text_hash"], hash_of(&sent));
    let kept = checkout(dir.path(), scope()).unwrap();
    assert_eq!(kept.owner_words, sent);
    assert_eq!(kept.text_hash, hash_of(&sent));
    // The person's next reply accepts billing's own hash, so billing takes it.
    fake.submits.lock().unwrap().push_back(
        json!({"status":"complete","attestation":attestation("basic"),"owner_words":"Done.\u{7}"}),
    );
    let done = answer(
        Some(&b),
        dir.path(),
        scope(),
        &details("US"),
        "Subscribe and pay",
        3,
    )
    .await;
    assert_eq!(done["state"], "complete", "{done}");
    assert_eq!(done["owner_words"], "Done.");
    let accepted = fake.bodies("/v1/terms/acceptance");
    assert_eq!(accepted.last().unwrap()["text_hash"], hash_of(&sent));
}

/// A refusal's words are shown without hidden characters too, and an answer
/// far larger than any billing answer is not read: the checkout waits.
#[tokio::test]
async fn a_refusals_words_are_cleaned_and_an_oversized_answer_is_not_read() {
    let dir = tempfile::tempdir().unwrap();
    let (base, fake) = fake_billing().await;
    let http = reqwest::Client::new();
    let b = Billing::new(&http, Some(&base), "dlk_test").unwrap();
    start(
        Some(&b),
        dir.path(),
        scope(),
        "basic",
        &StartOpts::default(),
        1,
    )
    .await;
    *fake.link_error.lock().unwrap() = Some((
        422,
        json!({"error":"not_now","owner_words":"Not \u{202e}now\u{1b}."}),
    ));
    let refused = b.link("c-1").await.unwrap_err();
    assert_eq!(refused.words(), "Not now.");

    // 300 KiB of words: past the cap, so nothing of it is read or shown.
    fake.submits.lock().unwrap().push_back(
        json!({"status":"complete","attestation":attestation("basic"),"owner_words":"x".repeat(300 * 1024)}),
    );
    let r = answer(
        Some(&b),
        dir.path(),
        scope(),
        &details("DE"),
        "Subscribe and pay",
        2,
    )
    .await;
    assert_eq!(
        r["state"],
        "try_later",
        "{}",
        &r.to_string()[..200.min(r.to_string().len())]
    );
    assert_eq!(r["owner_words"], BILLING_DOWN);
    assert!(attestation_for(dir.path(), scope(), "basic").is_none());
}
