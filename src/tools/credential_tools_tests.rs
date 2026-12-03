use super::*;

fn identity() -> Identity {
    Identity {
        safe: "base-safe".into(),
        expected_safe: alloy::primitives::Address::repeat_byte(0x11),
        expected_chain_id: 8453,
    }
}

/// A provisional key is said plainly, with no technical words, and
/// the answer carries the state for the page.
#[test]
fn provisional_key_state_shown_plainly() {
    let ctx = crate::install_mint::Context {
        package_id: "package access",
        curator: "dialectic",
        chain: "base",
        safe: None,
    };
    let report = crate::install_mint::Report::minted_key(
        crate::install_mint::Minted {
            key_id: "k1".into(),
            last4: "abcd".into(),
            key_state: crate::curator_mint::KeyState::Provisional,
        },
        ctx,
    );
    let answer = access_answer(&identity(), &report, true).unwrap();
    assert_eq!(answer["status"], "complete");
    assert_eq!(answer["key_state"], "provisional");
    assert_eq!(answer["free"], true);
    let words = answer["owner_words"].as_str().unwrap();
    assert_eq!(words, crate::curator_mint::PROVISIONAL_WORDS);
    for technical in ["provisional", "curator", "module", "x402", "WETH", "pay"] {
        assert!(!words.contains(technical), "{words}");
    }
    for gone in [
        "amount_base_units",
        "revision",
        "wrap_wei",
        "fee_cap_wei",
        "payer",
        "recipient",
    ] {
        assert!(answer.get(gone).is_none(), "{gone}: {answer}");
    }
}

#[test]
fn a_country_refusal_is_its_own_status_with_the_exact_words() {
    // The key is asked for a wallet that exists: the sentence says so, and
    // never that nothing was created.
    let report = crate::install_mint::Report::country_not_supported(true);
    let answer = access_answer(&identity(), &report, false).unwrap_err();
    assert_eq!(answer["status"], "country_not_supported");
    assert_eq!(answer["credential_available"], false);
    assert_eq!(
        answer["owner_words"],
        "Orbit isn't available in the country you're connecting from, so setup can't continue. Your wallet is yours and keeps working without Orbit. Orbit charged you nothing; network fees already paid can't be returned. If you live elsewhere and are travelling, continue once you're home."
    );
    assert_eq!(answer["reason"], answer["owner_words"]);
    assert!(
        answer["next"]
            .as_str()
            .unwrap()
            .contains("setup can't continue from here")
    );
    // Without a wallet the earlier sentence stands.
    let none = access_answer(
        &identity(),
        &crate::install_mint::Report::country_not_supported(false),
        false,
    )
    .unwrap_err();
    assert_eq!(
        none["owner_words"],
        crate::access_code::COUNTRY_NOT_SUPPORTED
    );
    let next = answer["next"].as_str().unwrap();
    for said in ["and stop", "another access code", "VPN", "another country"] {
        assert!(next.contains(said), "{next}");
    }
    assert!(!next.contains("again in a minute"), "{next}");
    let words = answer["owner_words"].as_str().unwrap();
    for technical in [
        "curator",
        "HTTP",
        "403",
        "country_not_supported",
        "NOT installed",
    ] {
        assert!(!words.contains(technical), "{words}");
    }
    // install_package names the code and the next step after the same words.
    let refusal = report.install_refusal("dialectic/usd-yield");
    assert!(
        refusal.contains(words) && refusal.contains("[country_not_supported]"),
        "{refusal}"
    );
    // Any other refusal keeps its status and text.
    let other = unminted(403, serde_json::json!({"error": "registration_refused"}));
    assert_eq!(
        access_answer(&identity(), &other, false).unwrap_err()["status"],
        "refused"
    );
    assert_eq!(
        other.install_refusal("p"),
        "REFUSED: `p` was not installed. the package was NOT installed: Orbit can't get an access key for this wallet. Nothing was charged and nothing was created. Trying again will not change this. Nothing was charged."
    );
}

#[test]
fn an_old_service_asking_for_payment_reads_update_orbit() {
    let report = unminted(402, serde_json::json!({"error": "payment_required"}));
    let answer = access_answer(&identity(), &report, false).unwrap_err();
    assert_eq!(answer["status"], "update_needed");
    let words = answer["owner_words"].as_str().unwrap();
    assert!(words.contains("Update Orbit, then try again."), "{words}");
    assert!(words.contains("Nothing was charged."), "{words}");
    assert!(!words.contains("NOT installed"), "{words}");
}

/// First setup against a curator that mints only for a Safe owner or the operator of a module
/// enabled on the Safe. The Safe is created owned by the owner's wallets and its module is created
/// by the owner's setup approval, so the mint setup makes before packages are chosen is refused,
/// every time, until that approval has run. This pins what the owner and the agent are told
/// meanwhile, and that the same request mints once the module is enabled.
#[cfg(feature = "write")]
#[tokio::test]
async fn first_setup_mint_is_refused_until_the_module_is_enabled() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    let enabled = Arc::new(AtomicBool::new(false));
    let asked = Arc::new(AtomicUsize::new(0));
    let (module_enabled, calls) = (enabled.clone(), asked.clone());
    let app = axum::Router::new().route(
        "/v1/register",
        axum::routing::post(move || {
            let (module_enabled, calls) = (module_enabled.clone(), calls.clone());
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                if module_enabled.load(Ordering::SeqCst) {
                    (
                        axum::http::StatusCode::OK,
                        axum::Json(serde_json::json!({
                            "receipt": {"key_id": "k1", "last4": "abcd", "expires_ns": 0,
                                        "safe": "0x1111111111111111111111111111111111111111"},
                            "secret": {"api_key": "dlk_free_abcd"},
                            "key_state": "confirmed",
                        })),
                    )
                } else {
                    (
                        axum::http::StatusCode::FORBIDDEN,
                        axum::Json(serde_json::json!({"error": "not_safe_operator"})),
                    )
                }
            }
        }),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let store = crate::credentials::CredentialStore::new(dir.path().join("credentials"));
    let signer = alloy::signers::local::PrivateKeySigner::random();
    let safe = identity().expected_safe;
    let ctx = || crate::install_mint::Context {
        package_id: "package access",
        curator: "dialectic",
        chain: "base",
        safe: Some(safe),
    };
    let http = reqwest::Client::new();
    let mint = |now: i64| {
        crate::install_mint::buy(
            &http,
            &url,
            safe,
            8453,
            &signer,
            &store,
            now,
            ctx(),
            dir.path(),
        )
    };

    // Before the owner's setup approval: no module on the Safe, the agent's key not an owner.
    for attempt in 0..2 {
        let report = mint(1_763_700_000 + attempt).await;
        assert!(!report.allows_persist());
        assert!(store.key_for_safe("dialectic", safe).is_none());
        let answer = access_answer(&identity(), &report, false).unwrap_err();
        // A stop, not a wait: neither the page nor the agent tries again by itself.
        assert_eq!(answer["status"], "refused", "{answer}");
        let words = answer["owner_words"].as_str().unwrap();
        assert_eq!(
            words,
            format!(
                "{} {} Nothing was charged.",
                crate::curator_mint::NOT_OPERATOR_WHY,
                crate::curator_mint::NOT_OPERATOR_HINT
            )
        );
        assert!(
            !words.contains(crate::curator_mint::REFUSED_HINT),
            "{words}"
        );
        // What run_quick_setup's credential_step says next.
        let step = serde_json::json!({"status": answer["status"], "reason": answer["owner_words"]});
        let next = credential_setup_step::credential_next(&step);
        assert!(
            next.starts_with("Package access for this Safe couldn't be set up:"),
            "{next}"
        );
        // install_package (the catalog and the manifest need the key) refuses the same way.
        assert!(
            report
                .install_refusal("dialectic/starter-kit")
                .contains(crate::curator_mint::NOT_OPERATOR_HINT)
        );
    }

    // Once the setup approval has run (module enabled, the agent its operator), it mints.
    enabled.store(true, Ordering::SeqCst);
    let report = mint(1_763_700_010).await;
    assert!(report.allows_persist());
    let answer = access_answer(&identity(), &report, true).unwrap();
    assert_eq!(answer["status"], "complete");
    assert!(store.key_for_safe("dialectic", safe).is_some());
    // One request per attempt: nothing retried inside.
    assert_eq!(asked.load(Ordering::SeqCst), 3);
}

/// The report for one `/v1/register` answer, as the mint path makes it.
fn unminted(status: u16, body: serde_json::Value) -> crate::install_mint::Report {
    crate::install_mint::Report::from_unminted(
        &crate::curator_mint::classify(status, &body),
        "dialectic",
        true,
    )
}

/// What the agent and the setup run are told for one service answer.
struct Told {
    answer: serde_json::Value,
    step: serde_json::Value,
    run_next: String,
    remembered: bool,
}

fn told(report: &crate::install_mint::Report) -> Told {
    let answer = access_answer(&identity(), report, false).unwrap_err();
    let step = credential_setup_step::credential_step_for(
        &answer,
        serde_json::to_value(identity()).unwrap(),
    );
    Told {
        run_next: credential_setup_step::credential_next(&step),
        remembered: is_key_stop(&answer),
        answer,
        step,
    }
}

const RC3_RELAY: &str = "Relay owner_words as written. Nothing was charged.";
const RC3_WAITING: &str =
    "Relay owner_words; call acquire_credential again in a minute. Nothing was charged.";

/// Every answer of the key service is told by what it is, not by its words: a wait stays a wait
/// with its retry, a wallet the service doesn't accept yet waits for the owner's word, and only
/// a refused registration and the country are stops that later reads repeat.
#[test]
fn each_service_answer_is_a_wait_a_not_yet_or_a_stop_by_its_kind() {
    use serde_json::json;
    let calls_acquire = |t: &Told| t.step["next"]["tool"] == "acquire_credential";

    // 429: too many tries. A hold: relayed, not remembered, the step still names the tool.
    let t = told(&unminted(429, json!({"error": "rate_limited"})));
    assert_eq!(t.answer["status"], "refused", "{}", t.answer);
    assert!(
        t.answer["owner_words"]
            .as_str()
            .unwrap()
            .contains("Wait a few minutes, then try again.")
    );
    assert_eq!(t.answer["next"], RC3_RELAY);
    assert!(t.answer.get("refusal").is_none());
    assert!(!t.remembered && calls_acquire(&t), "{}", t.step);
    assert!(
        t.run_next
            .ends_with("Relay it as written; nothing was charged."),
        "{}",
        t.run_next
    );

    // 503 code_store_unavailable: the code can't be checked right now. The same hold.
    let t = told(&unminted(503, json!({"error": "code_store_unavailable"})));
    assert_eq!(t.answer["status"], "refused", "{}", t.answer);
    assert!(
        t.answer["owner_words"]
            .as_str()
            .unwrap()
            .contains("Try again later.")
    );
    assert_eq!(t.answer["next"], RC3_RELAY);
    assert!(!t.remembered && calls_acquire(&t), "{}", t.step);

    // 503 safe_control_unavailable (the service couldn't read the chain): a short wait with its retry.
    let t = told(&unminted(503, json!({"error": "safe_control_unavailable"})));
    assert_eq!(t.answer["status"], "waiting", "{}", t.answer);
    assert_eq!(t.answer["next"], RC3_WAITING);
    assert!(!t.remembered && calls_acquire(&t), "{}", t.step);
    assert!(
        t.run_next.contains("Run run_quick_setup again in a minute"),
        "{}",
        t.run_next
    );

    // 403 not_safe_operator: its own sentence; wait for the owner's word, nothing to call, not
    // remembered (the service can accept the wallet later).
    for slug in ["not_safe_operator", "not_operator", "not_owner"] {
        let t = told(&unminted(403, json!({"error": slug})));
        assert_eq!(t.answer["status"], "refused", "{}", t.answer);
        assert_eq!(t.answer["refusal"], "not_yet");
        assert_eq!(
            t.answer["owner_words"],
            format!(
                "{} {} Nothing was charged.",
                crate::curator_mint::NOT_OPERATOR_WHY,
                crate::curator_mint::NOT_OPERATOR_HINT
            )
        );
        assert_eq!(t.answer["next"], NOT_YET_NEXT);
        assert!(!t.remembered, "{slug}");
        assert!(t.step["next"].is_null(), "{}", t.step);
        assert!(
            t.run_next.ends_with("Relay it as written and wait; nothing was charged. Do not retry on your own; run run_quick_setup again when the owner says to try again."),
            "{}",
            t.run_next
        );
    }

    // 403 registration refused: the stop that trying again will not change. Remembered.
    for body in [json!({"error": "registration_refused"}), json!({})] {
        let t = told(&unminted(403, body));
        assert_eq!(t.answer["status"], "refused", "{}", t.answer);
        assert_eq!(t.answer["refusal"], "final");
        assert!(
            t.answer["owner_words"]
                .as_str()
                .unwrap()
                .contains(crate::curator_mint::REFUSED_HINT)
        );
        assert_eq!(t.answer["next"], FINAL_NEXT);
        assert!(t.remembered);
        assert!(t.step["next"].is_null(), "{}", t.step);
        assert!(
            t.run_next.ends_with("Relay it as written and stop; nothing was charged. Do not run run_quick_setup again for this: trying again will not change it."),
            "{}",
            t.run_next
        );
    }

    // 403 country_not_supported: the country's own stop. Remembered.
    let t = told(&unminted(403, json!({"error": "country_not_supported"})));
    assert_eq!(t.answer["status"], "country_not_supported");
    // The key is asked for a wallet that exists: the stop says "continue".
    assert_eq!(
        t.answer["next"],
        crate::access_code::COUNTRY_NOT_SUPPORTED_AFTER_WALLET_NEXT
    );
    assert_eq!(
        t.answer["owner_words"],
        crate::access_code::COUNTRY_NOT_SUPPORTED_AFTER_WALLET
    );
    assert!(t.remembered);
    assert!(t.step["next"].is_null(), "{}", t.step);
    assert!(t.run_next.contains("and stop"), "{}", t.run_next);

    // Answers with no kind of their own are relayed, not remembered.
    for (status, body) in [
        (403, json!({"error": "code_invalid"})),
        (403, json!({"error": "code_required"})),
        (403, json!({"error": "wrong_audience"})),
        (404, json!({})),
        (400, json!({"error": "bad_safe"})),
    ] {
        let t = told(&unminted(status, body.clone()));
        assert_eq!(t.answer["status"], "refused", "{status} {body}");
        assert_eq!(t.answer["next"], RC3_RELAY, "{status} {body}");
        assert!(!t.remembered && calls_acquire(&t), "{status} {body}");
    }
    // A replayed or late request and any other 5xx are short waits.
    for (status, body) in [(401, json!({"error": "replayed"})), (500, json!({}))] {
        let t = told(&unminted(status, body.clone()));
        assert_eq!(t.answer["status"], "waiting", "{status} {body}");
        assert!(!t.remembered, "{status} {body}");
    }
    // Words alone never make a stop or a wait: a report without a kind is relayed as it is.
    for words in [
        "Trying again will not change this.",
        "it tries again by itself",
        crate::curator_mint::UPDATE_ORBIT_HINT,
    ] {
        let t = told(&crate::install_mint::Report::not_minted(words));
        assert_eq!(t.answer["status"], "refused", "{words}");
        assert_eq!(t.answer["next"], RC3_RELAY, "{words}");
        assert!(!t.remembered, "{words}");
    }
    // Orbit already getting this wallet's key is a short wait.
    let busy = crate::install_mint::Report::not_minted(crate::install_mint::PURCHASE_BUSY)
        .of_kind(crate::install_mint::Kind::Wait);
    assert_eq!(told(&busy).answer["status"], "waiting");
}

/// A service that doesn't answer in time is a short wait with its retry, never a stop.
#[cfg(feature = "write")]
#[tokio::test]
async fn a_key_request_that_times_out_is_a_wait() {
    let app = axum::Router::new().route(
        "/v1/register",
        axum::routing::post(|| async {
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            axum::http::StatusCode::OK
        }),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let store = crate::credentials::CredentialStore::new(dir.path().join("credentials"));
    let signer = alloy::signers::local::PrivateKeySigner::random();
    let safe = identity().expected_safe;
    let http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_millis(300))
        .build()
        .unwrap();
    let report = crate::install_mint::buy(
        &http,
        &url,
        safe,
        8453,
        &signer,
        &store,
        1_763_700_000,
        crate::install_mint::Context {
            package_id: "package access",
            curator: "dialectic",
            chain: "base",
            safe: Some(safe),
        },
        dir.path(),
    )
    .await;
    assert_eq!(report.kind(), crate::install_mint::Kind::Wait);
    let t = told(&report);
    assert_eq!(t.answer["status"], "waiting", "{}", t.answer);
    assert_eq!(t.answer["next"], RC3_WAITING);
    assert!(!t.remembered);
    assert_eq!(t.step["next"]["tool"], "acquire_credential");
    assert!(store.key_for_safe("dialectic", safe).is_none());
}

/// A residence answer at the key request: the agent gets an error whose data
/// carries the code, the feed link verbatim, the approved sentence and `next`;
/// it is not remembered as a stop.
#[test]
fn a_residence_answer_is_an_error_with_the_link_and_not_a_stop() {
    const LINK: &str = "https://feed.dialectic.com/residence/rt_KEY23456";
    for code in [crate::residence::NEEDED, crate::residence::PENDING] {
        let outcome = crate::curator_mint::classify(
            403,
            &serde_json::json!({"error": code, "link": LINK, "ticket": "rt_KEY23456", "expires_in_s": 900}),
        );
        let report = crate::install_mint::Report::from_unminted(&outcome, "dialectic", true);
        assert!(!report.allows_persist());
        let answer = access_answer(&identity(), &report, false).unwrap_err();
        assert_eq!(answer["status"], code, "{answer}");
        assert_eq!(answer["link"], LINK);
        assert!(!is_key_stop(&answer), "never remembered as a stop");
        let err = residence_error(&answer).expect("an error");
        let data = err.data.clone().unwrap();
        assert_eq!(data["code"], code);
        assert_eq!(data["link"], LINK);
        assert_eq!(
            data["owner_words"],
            format!(
                "Orbit's catalog can't confirm where you are, because your agent runs on a computer in the US. Open this link on your own phone or computer to confirm your country: {LINK}"
            )
        );
        assert_eq!(data["next"], crate::residence::NEXT);
        assert_eq!(err.message, data["owner_words"].as_str().unwrap());
        // install_package's refusal carries the same data.
        assert_eq!(report.error_data().unwrap()["link"], LINK);
        assert!(report.install_refusal("pkg").contains(LINK));
    }
    // Anything else is not turned into a residence error.
    let report = crate::install_mint::Report::country_not_supported(true);
    let answer = access_answer(&identity(), &report, false).unwrap_err();
    assert!(residence_error(&answer).is_none());
    assert!(report.error_data().is_none());
}

/// A residence answer from the key service, as the agent receives it from acquire_credential:
/// through the real mint path and the tool-call exit's scrub, the link is whole in `data.link`,
/// in `data.owner_words` and in the error message.
#[cfg(feature = "write")]
#[tokio::test]
async fn the_residence_link_survives_the_tool_exit_scrub() {
    const LINK: &str = "https://feed.dialectic.com/residence/rt_KEYEXIT234";
    let app = axum::Router::new().route(
        "/v1/register",
        axum::routing::post(|| async {
            (
                axum::http::StatusCode::FORBIDDEN,
                axum::Json(serde_json::json!({
                    "error": "residence_check_needed",
                    "link": LINK,
                    "ticket": "rt_KEYEXIT234",
                    "expires_in_s": 900,
                })),
            )
        }),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let store = crate::credentials::CredentialStore::new(dir.path().join("credentials"));
    let signer = alloy::signers::local::PrivateKeySigner::random();
    let safe = identity().expected_safe;
    let report = crate::install_mint::buy(
        &reqwest::Client::new(),
        &url,
        safe,
        8453,
        &signer,
        &store,
        1_763_700_000,
        crate::install_mint::Context {
            package_id: "package access",
            curator: "dialectic",
            chain: "base",
            safe: Some(safe),
        },
        dir.path(),
    )
    .await;
    let answer = access_answer(&identity(), &report, false).unwrap_err();
    let err = residence_error(&answer).expect("a residence error");
    let err = crate::tools::scrub_tool_outcome(Err(err)).unwrap_err();
    let data = err.data.clone().unwrap();
    assert_eq!(data["code"], crate::residence::NEEDED, "{data}");
    assert_eq!(data["link"], LINK, "{data}");
    assert_eq!(data["owner_words"], crate::residence::owner_words(LINK));
    assert_eq!(err.message, crate::residence::owner_words(LINK));
    assert!(!data.to_string().contains("[endpoint]"), "{data}");
}
