use super::*;
use std::sync::{Arc, Mutex};

/// A scripted billing service recording each acceptance POST.
async fn billing(status: u16) -> (String, Arc<Mutex<Vec<(String, serde_json::Value)>>>) {
    let seen: Arc<Mutex<Vec<(String, serde_json::Value)>>> = Arc::default();
    let s = seen.clone();
    let app = axum::Router::new().route(
        "/v1/terms/acceptance",
        axum::routing::post(
            move |headers: axum::http::HeaderMap,
                  axum::Json(body): axum::Json<serde_json::Value>| {
                let s = s.clone();
                async move {
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default()
                        .to_string();
                    s.lock().unwrap().push((auth, body));
                    axum::http::StatusCode::from_u16(status).unwrap()
                }
            },
        ),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (url, seen)
}

#[test]
fn terms_text_shown_verbatim_hash_matches() {
    let dir = tempfile::tempdir().unwrap();
    let mut settings: crate::settings::Settings = toml::from_str("").unwrap();
    settings.packages.private_beta = false;
    settings.packages.terms_gate = true;
    settings.state_dir = Some(dir.path().to_path_buf());
    let status = status_json(&settings);
    // What both surfaces show is the bundled text, unchanged, and the hash is
    // the SHA-256 of exactly those bytes.
    assert_eq!(status["owner_words"], TEXT);
    assert_eq!(status["terms_version"], VERSION);
    assert_eq!(status["terms_url"], URL);
    assert_eq!(status["button"], "Accept Terms and continue");
    assert!(TEXT.contains(&format!("(version {VERSION})")) && TEXT.contains(URL));
    assert!(TEXT.contains(PRIVACY_URL));
    assert_eq!(status["privacy_url"], PRIVACY_URL);
    use sha2::Digest as _;
    let want = alloy::hex::encode(sha2::Sha256::digest(
        status["owner_words"].as_str().unwrap().as_bytes(),
    ));
    assert_eq!(status["text_hash"], want);
    assert_eq!(text_hash().len(), 64);
    assert_eq!(status["needed"], true);
    // A paraphrase is not the shown text: its acceptance is refused.
    assert_eq!(
        accept(
            dir.path(),
            VERSION,
            &hash_of("Orbit has terms."),
            Method::Page,
            1
        ),
        Err(Refusal::WrongText)
    );
    assert_eq!(
        accept(dir.path(), VERSION + 1, &text_hash(), Method::Page, 1),
        Err(Refusal::WrongText)
    );
    assert!(!accepted_current(dir.path()));
    accept(dir.path(), VERSION, &text_hash(), Method::Page, 7).unwrap();
    assert!(accepted_current(dir.path()));
    assert_eq!(status_json(&settings)["needed"], false);
    // No personal data on disk: only the four fields, and how it was given
    // (plus local bookkeeping).
    let raw: serde_json::Value =
        serde_json::from_slice(&std::fs::read(path(dir.path())).unwrap()).unwrap();
    let keys: Vec<_> = raw.as_object().unwrap().keys().cloned().collect();
    assert_eq!(
        keys,
        ["accepted_at", "by", "method", "terms_version", "text_hash"]
    );
    assert_eq!(raw["method"], "page");
    assert_eq!(raw["by"], "button");
}

#[test]
fn agent_cannot_accept_without_user_reply() {
    let dir = tempfile::tempdir().unwrap();
    for reply in [
        "",
        "ORB-ABCD-1234",
        "ok",
        "sure, go ahead",
        "I don't accept",
        "accept",
    ] {
        assert_eq!(
            accept_from_agent(dir.path(), VERSION, &text_hash(), reply, 1),
            Err(Refusal::NeedsReply),
            "{reply:?}"
        );
        assert!(load(dir.path()).is_none(), "{reply:?}");
    }
    // A refusal, a condition, a hedge or a question that also says
    // "I accept" is no acceptance.
    for reply in [
        "No, I accept nothing until my lawyer reads them",
        "I don't think I accept these",
        "I accept? What are these terms about",
        "I accept, but only after I read them",
        "Maybe I accept later",
        "I accept if it's free",
        "I won't accept",
        "I accept nothing",
    ] {
        assert!(!reply_accepts(reply), "should refuse: {reply:?}");
    }
    for reply in [
        "I accept",
        "i accept.",
        "Yes, I accept",
        "OK, I accept the terms",
        "I've read them. I accept",
        "chat please. I accept",
        "ORB-ABCD-1234, I accept",
    ] {
        assert!(reply_accepts(reply), "should accept: {reply:?}");
    }
    // The person's own words, with the code in the same message.
    accept_from_agent(
        dir.path(),
        VERSION,
        &text_hash(),
        "ORB-ABCD-1234, I accept",
        9,
    )
    .unwrap();
    let a = load(dir.path()).unwrap();
    assert_eq!(a.method, Method::Agent);
    assert_eq!(a.accepted_at, 9);
    assert!(NEEDS_REPLY.contains("I accept"));
}

/// The access code and the acceptance in one message, even in one sentence:
/// the code is left out before the sentence is read.
#[test]
fn a_reply_with_the_code_and_the_acceptance_in_one_message_accepts() {
    for reply in [
        "ORB-ABCD-1234 and i accept",
        "here is my access code ORB-ABCD-1234 and I accept",
        "ORB-ABCD-1234 I accept",
        "I accept, my code is ORB-7K2P-9QXM",
        "My access code: orb-7k2p-9qxm. I agree.",
        "I accept ORB7K2P9QXM",
        "7K2P-9QXM I agree",
        "ORB-ABCD-EFGH accepted",
        "Here is my code ORB-ABCD-1234, agreed",
    ] {
        assert!(reply_accepts(reply), "should accept: {reply:?}");
    }
    let dir = tempfile::tempdir().unwrap();
    accept_from_agent(
        dir.path(),
        VERSION,
        &text_hash(),
        "here is my access code ORB-ABCD-1234 and I accept",
        11,
    )
    .unwrap();
    assert_eq!(load(dir.path()).unwrap().method, Method::Agent);
}

/// The closed list: "I accept", "I agree", "accepted", "agreed", any case,
/// alone or among plain words.
#[test]
fn the_closed_list_of_agreement_phrases_accepts() {
    for reply in [
        "I accept",
        "i agree",
        "I AGREE",
        "Accepted",
        "agreed.",
        "Yes, I accept",
        "yes I agree",
        "I agree to the Terms",
        "I agree with the terms and the privacy policy",
        "I have read them, agreed",
        "Ok. Accepted!",
        "I’ve read it. I agree",
    ] {
        assert!(reply_accepts(reply), "should accept: {reply:?}");
    }
}

/// What never counted still does not: a bare "yes", "ok" or "accept", a code
/// alone, and agreement that is not one of the listed phrases.
#[test]
fn bare_yes_ok_accept_and_a_code_alone_still_do_not_accept() {
    for reply in [
        "",
        "yes",
        "Yes.",
        "ok",
        "okay",
        "sure",
        "accept",
        "agree",
        "ORB-ABCD-1234",
        "here is my access code ORB-ABCD-1234",
        "ORB-ABCD-1234 yes",
        "ORB-ABCD-1234 ok",
        "ORB-ABCD-1234 accept",
        "sounds good",
        "go ahead",
        "I do accept",
        "I consent",
        // Said about the code, not about the Terms.
        "my access code is accepted",
        "is my code accepted",
        "the code was accepted",
    ] {
        assert!(!reply_accepts(reply), "should refuse: {reply:?}");
    }
}

/// A question, a hedge, a condition or a refusal is still refused, exactly as
/// before, with or without a code beside it and whichever phrase it uses.
#[test]
fn questions_hedges_and_refusals_are_still_refused_with_a_code_beside_them() {
    for reply in [
        "ORB-ABCD-1234 and I accept?",
        "ORB-ABCD-1234, do I agree to something",
        "ORB-ABCD-1234 but I don't accept",
        "ORB-ABCD-1234 and I do not agree",
        "here is my code ORB-ABCD-1234, I accept if it's free",
        "ORB-ABCD-1234. Not sure I agree",
        "I agree? What is this",
        "I agree, but only after I read them",
        "Maybe agreed",
        "not accepted",
        "I haven't accepted anything",
        "never agreed",
        "I disagree",
        "I agree to disagree",
        "agreed, unless it costs money",
        "I accept nothing",
        "I guess I agree",
        "I accept 2 of them",
    ] {
        assert!(!reply_accepts(reply), "should refuse: {reply:?}");
    }
}

/// Only a word shaped like an access code is left out of a sentence. An
/// ordinary word is never taken for one.
#[test]
fn only_code_shaped_words_are_left_out() {
    for code in [
        "orb-abcd-1234",
        "orb-7k2p-9qxm",
        "orb-abcd-efgh",
        "orb7k2p9qxm",
        "7k2p-9qxm",
        "7k2p9qxm",
    ] {
        assert!(code_shaped(code), "{code}");
    }
    for word in [
        "accepted",
        "orbit",
        "orbital",
        "orb",
        "orb-x",
        "half-heartedly",
        "agreement",
        "2026",
        "50",
        "terms",
        "orb-1234-abcd!",
    ] {
        assert!(!code_shaped(word), "{word}");
    }
}

#[tokio::test]
async fn acceptance_held_then_posted_once_after_mint() {
    let dir = tempfile::tempdir().unwrap();
    let http = reqwest::Client::new();
    // Before setup's first step nothing is queued.
    assert_eq!(
        flush(&http, Some("http://127.0.0.1:9"), "k", dir.path(), 1).await,
        Flush::NothingQueued
    );
    accept(dir.path(), VERSION, &text_hash(), Method::Page, 100).unwrap();
    // No billing URL configured: held.
    assert_eq!(
        flush(&http, None, "dlk_k", dir.path(), 200).await,
        Flush::NotConfigured
    );
    // Billing unreachable: held, and retried only after a pause.
    assert_eq!(
        flush(&http, Some("http://127.0.0.1:9"), "dlk_k", dir.path(), 300).await,
        Flush::Queued
    );
    assert_eq!(
        flush(&http, Some("http://127.0.0.1:9"), "dlk_k", dir.path(), 301).await,
        Flush::NotYet
    );
    // Billing answers an error: still held.
    let (down, _) = billing(503).await;
    assert_eq!(
        flush(&http, Some(&down), "dlk_k", dir.path(), 400).await,
        Flush::Queued
    );
    // Billing up, after the mint: posted once, with the key, the frozen body.
    let (up, seen) = billing(204).await;
    assert_eq!(
        flush(&http, Some(&up), "dlk_k", dir.path(), 500).await,
        Flush::Posted
    );
    assert_eq!(
        flush(&http, Some(&up), "dlk_k", dir.path(), 900).await,
        Flush::NothingQueued
    );
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].0, "Bearer dlk_k");
    assert_eq!(
        seen[0].1,
        serde_json::json!({"terms_version": VERSION, "text_hash": text_hash(), "method": "page", "accepted_at": "1970-01-01T00:01:40Z"})
    );
}

/// The text and its pinned hash move together. Changing the words (or an
/// address) fails here and says which value to pin; billing must hold the
/// same text as `setup_text` for this version, and pins the same hash.
#[test]
fn setup_terms_hash_is_pinned() {
    assert!(
        TEXT.contains(&format!("(version {VERSION})")),
        "the Terms text must name version {VERSION}: {TEXT}"
    );
    assert!(
        TEXT.contains(URL) && TEXT.contains(PRIVACY_URL),
        "the Terms text must carry both addresses: {TEXT}"
    );
    assert_eq!(
        text_hash(),
        TEXT_SHA256,
        "the Terms text changed: set TEXT_SHA256 in src/terms.rs to {} and give billing the \
         same text as setup_text for version {VERSION} (config/texts/terms.toml)",
        text_hash()
    );
    assert_eq!(
        TEXT_SHA256, "c0cb5f47ebd7e2a17990b0dac0c84b91106856a20ab49d39330fc4975156d3d0",
        "the owner's sentence of 25 Nov, version 1"
    );
    assert_eq!(TEXT.len(), 266);
    assert_eq!(VERSION, 1);
    // The earlier text is told apart by its hash, never by a number: the
    // builds that showed it called it version 1 too. Its hash is never edited.
    assert_eq!(
        EARLIER_TEXTS,
        ["c1bd1f40a7ab041d8a0f822eec5d56f76e97a1e7d2f073fcd8f8a98d260d24af"]
    );
    assert!(EARLIER_TEXTS.iter().all(|h| !is_current_text(h)));
    assert_eq!(
        hash_of(
            "Orbit's Terms of Service and Privacy Policy (version 1): https://dialectic-orbit-docs.vercel.app/terms"
        ),
        EARLIER_TEXTS[0]
    );
    // When ORBIT_BILLING_DIR names a billing checkout, read its file:
    // once it lists this text, the number and the address beside it are
    // these, byte for byte. A checkout that still lists an earlier text under
    // this number has not moved yet and says nothing.
    let found = std::env::var_os("ORBIT_BILLING_DIR")
        .map(|d| std::path::Path::new(&d).join("config/texts/terms.toml"))
        .and_then(|p| std::fs::read_to_string(p).ok());
    if let Some(raw) = found {
        let v: toml::Value = toml::from_str(&raw).unwrap();
        for e in v["version"].as_array().unwrap() {
            let text = e["setup_text"].as_str().unwrap_or_default();
            let number = e["version"].as_integer();
            if is_current_text(&hash_of(text)) {
                assert_eq!(number, Some(VERSION.into()));
                assert_eq!(e["url"].as_str().unwrap(), URL);
            } else if number == Some(VERSION.into()) {
                assert!(
                    EARLIER_TEXTS.contains(&hash_of(text).as_str()),
                    "billing lists other words as version {VERSION}: {text}"
                );
            }
        }
    }
}

/// The final words, byte for byte: the sentence both surfaces show, and the
/// chat line after it wherever chat produces it (the first setup question,
/// `terms_pending`, `start_checkout`'s `terms_needed`).
#[test]
fn the_final_sentence_and_the_chat_line_are_exact_everywhere() {
    const SENTENCE: &str = "By accepting, you agree to Orbit's Terms of Service (version 1) and confirm that you don't live in the United States and aren't there now. Terms: https://docs.orbit.dialectic.com/terms/v1 Privacy Policy, for your information: https://docs.orbit.dialectic.com/privacy";
    const ASK: &str = "To continue, reply \"I accept\".";
    assert_eq!(TEXT, SENTENCE);
    assert_eq!(CHAT_ASK, ASK);
    assert_eq!(URL, "https://docs.orbit.dialectic.com/terms/v1");
    assert_eq!(PRIVACY_URL, "https://docs.orbit.dialectic.com/privacy");
    assert_eq!(PAGE_BUTTON, "Accept Terms and continue");
    let dir = tempfile::tempdir().unwrap();
    let settings = gated_settings(dir.path());
    // The first setup question (with and without the access-code question).
    let first = crate::access_code::first_question(&settings);
    assert!(first.ends_with(&format!("{SENTENCE} {ASK}")), "{first}");
    // terms_pending.
    let pending = pending_hint_json();
    assert_eq!(pending["owner_words"], SENTENCE);
    assert_eq!(pending["chat_ask"], ASK);
    // start_checkout's terms_needed.
    let gate = checkout_gate(&settings).expect("asked first");
    assert_eq!(
        gate["owner_words"],
        format!("{CHECKOUT_FIRST} {SENTENCE} {ASK}")
    );
    assert_eq!(gate["terms"]["chat_ask"], ASK);
    for said in [first.as_str(), gate["owner_words"].as_str().unwrap()] {
        assert!(!said.contains("to accept them"), "{said}");
    }
}

/// The acceptance body is exactly what the billing service's
/// `AcceptanceReq` takes (deny_unknown_fields; u32 version; RFC 3339 time).
#[tokio::test]
async fn terms_post_accepted_by_billing() {
    use std::sync::{Arc, Mutex};
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    struct AcceptanceReq {
        terms_version: u32,
        text_hash: String,
        method: String,
        accepted_at: chrono::DateTime<chrono::Utc>,
    }
    let ok: Arc<Mutex<Vec<bool>>> = Arc::default();
    let o = ok.clone();
    let app = axum::Router::new().route(
        "/v1/terms/acceptance",
        axum::routing::post(move |body: axum::body::Bytes| {
            let o = o.clone();
            async move {
                // Billing's own rule: the setup text of a listed version, by hash.
                let good = serde_json::from_slice::<AcceptanceReq>(&body).is_ok_and(|r| {
                    let listed = r.terms_version == VERSION && r.text_hash == TEXT_SHA256;
                    listed && matches!(r.method.as_str(), "page" | "agent")
                });
                o.lock().unwrap().push(good);
                if good {
                    axum::http::StatusCode::NO_CONTENT
                } else {
                    axum::http::StatusCode::BAD_REQUEST
                }
            }
        }),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    accept(
        dir.path(),
        VERSION,
        &text_hash(),
        Method::Page,
        1_763_700_000,
    )
    .unwrap();
    let r = flush(
        &reqwest::Client::new(),
        Some(&url),
        "dlk_k",
        dir.path(),
        1_763_700_100,
    )
    .await;
    assert_eq!(r, Flush::Posted);
    assert_eq!(*ok.lock().unwrap(), vec![true]);
}

/// A blank install while access codes are asked: a code is needed and the
/// Terms are to be accepted.
fn beta_settings(dir: &std::path::Path) -> crate::settings::Settings {
    let mut settings = gated_settings(dir);
    settings.packages.private_beta = true;
    settings
}

/// The first chat question while access codes are asked, byte for byte: the hashed sentence,
/// unchanged, then the owner's line. No "I accept", no separate code question.
#[test]
fn the_first_question_in_the_beta_is_the_terms_then_send_your_code() {
    const FIRST: &str = "By accepting, you agree to Orbit's Terms of Service (version 1) and confirm that you don't live in the United States and aren't there now. Terms: https://docs.orbit.dialectic.com/terms/v1 Privacy Policy, for your information: https://docs.orbit.dialectic.com/privacy Send your access code to accept Orbit's Terms and continue.";
    let dir = tempfile::tempdir().unwrap();
    let settings = beta_settings(dir.path());
    assert_eq!(crate::access_code::first_question(&settings), FIRST);
    assert_eq!(
        CHAT_ASK_CODE,
        "Send your access code to accept Orbit's Terms and continue."
    );
    assert_eq!(FIRST, format!("{TEXT} {CHAT_ASK_CODE}"));
    // The hashed sentence is the same bytes as before.
    assert_eq!(hash_of(TEXT), TEXT_SHA256);
    assert_eq!(
        hash_of(&FIRST[..TEXT.len()]),
        "c0cb5f47ebd7e2a17990b0dac0c84b91106856a20ab49d39330fc4975156d3d0"
    );
    assert!(!FIRST.contains("I accept") && !FIRST.contains(crate::access_code::QUESTION));
    // With the Terms already accepted (on the page, say) the code is asked alone.
    accept(dir.path(), VERSION, &text_hash(), Method::Page, 1).unwrap();
    assert_eq!(
        crate::access_code::first_question(&settings),
        crate::access_code::QUESTION
    );
}

/// The notice rides on the first required owner action: the access code
/// while one is asked, otherwise the first setup answer.
#[test]
fn notice_action_follows_the_access_code_switch() {
    let dir = tempfile::tempdir().unwrap();
    let mut settings = beta_settings(dir.path());
    assert_eq!(notice_action(&settings), NoticeAction::AccessCode);
    assert_eq!(NoticeAction::AccessCode.chat_ask(), CHAT_ASK_CODE);
    assert_eq!(NoticeAction::AccessCode.by(), By::AccessCode);
    assert!(NoticeAction::AccessCode.carries_acceptance());
    // Access codes switched off: the notice moves to the first setup question.
    settings.packages.private_beta = false;
    assert_eq!(notice_action(&settings), NoticeAction::FirstSetupAnswer);
    assert_eq!(NoticeAction::FirstSetupAnswer.by(), By::FirstAnswer);
    // A code the server asked for at mint is asked for with the switch off too.
    crate::access_code::clear(dir.path(), true).unwrap();
    assert_eq!(notice_action(&settings), NoticeAction::AccessCode);
    // Once a code is recorded, no code step is left to carry the notice.
    settings.packages.private_beta = true;
    crate::access_code::record(dir.path(), "ORB-7K2P-9QXM").unwrap();
    assert_eq!(notice_action(&settings), NoticeAction::FirstSetupAnswer);
    assert_eq!(
        crate::access_code::first_question(&settings),
        format!("{TEXT} {CHAT_ASK}")
    );
}

/// With access codes off, the sentence for the first setup answer is not approved
/// yet: that action accepts nothing, and the question it rides on still asks
/// for the reply "I accept", exactly as today.
#[test]
fn the_first_setup_answer_does_not_accept_until_its_wording_is_approved() {
    let dir = tempfile::tempdir().unwrap();
    let settings = gated_settings(dir.path());
    assert!(!settings.packages.private_beta);
    assert_eq!(notice_action(&settings), NoticeAction::FirstSetupAnswer);
    assert!(!NoticeAction::FirstSetupAnswer.carries_acceptance());
    assert_eq!(NoticeAction::FirstSetupAnswer.chat_ask(), CHAT_ASK);
    assert_eq!(
        crate::access_code::first_question(&settings),
        format!("{TEXT} {CHAT_ASK}")
    );
    assert_eq!(
        accept_by_action(dir.path(), NoticeAction::FirstSetupAnswer, &text_hash(), 1),
        Err(Refusal::NeedsReply)
    );
    assert!(load(dir.path()).is_none());
    // The sentence kept for later is not shown anywhere.
    assert_eq!(
        CHAT_ASK_FIRST_ANSWER,
        "Answer the question below to accept Orbit's Terms and continue."
    );
    assert!(
        !status_json(&settings)
            .to_string()
            .contains(CHAT_ASK_FIRST_ANSWER)
    );
}

/// The access code as the acceptance: recorded only with the hash of the
/// Terms this build shows, kept locally as `by: access_code`, and `method`
/// stays `agent`.
#[test]
fn acceptance_by_access_code_needs_the_current_hash_and_records_how() {
    let dir = tempfile::tempdir().unwrap();
    for wrong in [
        "",
        "c0cb5f47",
        EARLIER_TEXTS[0],
        &hash_of("Orbit has terms."),
    ] {
        assert_eq!(
            accept_by_action(dir.path(), NoticeAction::AccessCode, wrong, 1),
            Err(Refusal::WrongText),
            "{wrong:?}"
        );
        assert!(load(dir.path()).is_none(), "{wrong:?}");
    }
    accept_by_action(dir.path(), NoticeAction::AccessCode, &text_hash(), 42).unwrap();
    let a = load(dir.path()).unwrap();
    assert_eq!((a.by, a.how()), (Some(By::AccessCode), By::AccessCode));
    assert_eq!(a.method, Method::Agent);
    assert_eq!((a.terms_version, a.accepted_at), (VERSION, 42));
    assert!(a.is_current() && a.waits_to_be_sent());
    let raw: serde_json::Value =
        serde_json::from_slice(&std::fs::read(path(dir.path())).unwrap()).unwrap();
    assert_eq!(raw["by"], "access_code");
    assert_eq!(raw["method"], "agent");
    // The same text again keeps the first record, however it is given.
    accept(dir.path(), VERSION, &text_hash(), Method::Page, 99).unwrap();
    assert_eq!(load(dir.path()).unwrap(), a);
    // Each way of accepting names itself; billing's `method` follows from it.
    for (by, name, method) in [
        (By::Reply, "reply", Method::Agent),
        (By::Button, "button", Method::Page),
        (By::AccessCode, "access_code", Method::Agent),
        (By::FirstAnswer, "first_answer", Method::Agent),
    ] {
        assert_eq!(serde_json::to_value(by).unwrap(), name);
        assert_eq!(by.method(), method);
    }
    let reply = tempfile::tempdir().unwrap();
    accept_from_agent(reply.path(), VERSION, &text_hash(), "I accept", 1).unwrap();
    assert_eq!(load(reply.path()).unwrap().by, Some(By::Reply));
}

/// What billing receives is byte for byte what it received before `by`
/// existed: the four fields, `method` `agent` for an acceptance by access
/// code, and never `by`.
#[tokio::test]
async fn what_billing_receives_is_unchanged_by_how_it_was_accepted() {
    let before = |method: &str| {
        serde_json::json!({
            "terms_version": VERSION,
            "text_hash": TEXT_SHA256,
            "method": method,
            "accepted_at": "2025-11-21T04:40:00Z",
        })
    };
    let at = 1_763_700_000;
    for (by, method) in [
        (By::AccessCode, "agent"),
        (By::Reply, "agent"),
        (By::FirstAnswer, "agent"),
        (By::Button, "page"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        accept_as(dir.path(), VERSION, &text_hash(), by, at).unwrap();
        let a = load(dir.path()).unwrap();
        assert_eq!(a.by, Some(by));
        let wire = a.wire();
        assert_eq!(
            serde_json::to_vec(&wire).unwrap(),
            serde_json::to_vec(&before(method)).unwrap(),
            "{by:?}"
        );
        // The same record without `by` (as an older Orbit wrote it) sends the same bytes.
        let old = Acceptance {
            by: None,
            ..a.clone()
        };
        assert_eq!(
            serde_json::to_vec(&old.wire()).unwrap(),
            serde_json::to_vec(&wire).unwrap()
        );
        assert!(wire.get("by").is_none());
    }
    // And the request itself, as billing reads it.
    let dir = tempfile::tempdir().unwrap();
    accept_by_action(dir.path(), NoticeAction::AccessCode, &text_hash(), at).unwrap();
    let (up, seen) = billing(204).await;
    assert_eq!(
        flush(
            &reqwest::Client::new(),
            Some(&up),
            "dlk_k",
            dir.path(),
            at + 100
        )
        .await,
        Flush::Posted
    );
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].1, before("agent"));
    // Sending it does not drop the local field.
    assert_eq!(load(dir.path()).unwrap().by, Some(By::AccessCode));
}

/// A record written before `by` existed loads as it is, reads as the way
/// its `method` names, and is not rewritten with a guess.
#[test]
fn a_record_without_by_loads_and_reads_from_its_method() {
    for (method, how) in [("page", By::Button), ("agent", By::Reply)] {
        let dir = tempfile::tempdir().unwrap();
        let raw = serde_json::json!({"terms_version": VERSION, "text_hash": TEXT_SHA256, "method": method, "accepted_at": 100, "posted_at": 200});
        std::fs::write(path(dir.path()), raw.to_string()).unwrap();
        let a = load(dir.path()).expect("an old record loads");
        assert_eq!((a.by, a.how()), (None, how));
        assert!(a.is_current() && accepted_current(dir.path()));
        save(dir.path(), &a).unwrap();
        let back: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path(dir.path())).unwrap()).unwrap();
        assert_eq!(back, raw);
    }
}

/// A reply that asks, hedges, refuses or sets a condition objects; a code,
/// a greeting or plain agreement does not.
#[test]
fn a_reply_that_asks_or_refuses_objects() {
    for reply in [
        "ORB-ABCD-1234 but I don't accept the terms",
        "ORB-ABCD-1234. What are these terms?",
        "here is my code ORB-ABCD-1234, not sure about the terms",
        "ORB-ABCD-1234, I'll read them later",
        "no",
        "ORB-ABCD-1234 if it's free",
    ] {
        assert!(reply_objects(reply), "{reply:?}");
        assert!(!reply_accepts(reply), "{reply:?}");
    }
    for reply in [
        "",
        "ORB-ABCD-1234",
        "here is my access code ORB-ABCD-1234",
        "Hi! My code: orb-7k2p-9qxm",
        "ORB-ABCD-1234 thanks",
        "ORB-ABCD-1234 and I accept",
    ] {
        assert!(!reply_objects(reply), "{reply:?}");
    }
}

fn gated_settings(dir: &std::path::Path) -> crate::settings::Settings {
    let mut settings: crate::settings::Settings = toml::from_str("").unwrap();
    settings.packages.terms_gate = true;
    settings.state_dir = Some(dir.to_path_buf());
    settings
}

/// `not_accepted` is true for ANY install (working or blank)
/// without an acceptance of the current version; `needed` (first setup)
/// stays as it was. With the gate off (unit fixtures), nothing is pending.
#[test]
fn not_accepted_is_the_current_version_for_any_install() {
    let dir = tempfile::tempdir().unwrap();
    let mut settings = gated_settings(dir.path());
    assert!(not_accepted(&settings));
    assert_eq!(status_json(&settings)["pending"], true);
    accept(dir.path(), VERSION, &text_hash(), Method::Agent, 1).unwrap();
    assert!(!not_accepted(&settings));
    assert_eq!(status_json(&settings)["pending"], false);
    // An acceptance of an older text is not the current one.
    let mut old = load(dir.path()).unwrap();
    old.text_hash = hash_of("Orbit's Terms (version 0)");
    save(dir.path(), &old).unwrap();
    assert!(not_accepted(&settings));
    settings.packages.terms_gate = false;
    assert!(!not_accepted(&settings));
}

/// The hint is stateless: every status read carries it, the
/// page's and the agent's alike, until the Terms are accepted.
#[test]
fn pending_hint_shows_on_every_read_until_accepted() {
    let dir = tempfile::tempdir().unwrap();
    let settings = gated_settings(dir.path());
    assert!(pending_hint(&settings), "first read");
    assert!(pending_hint(&settings), "every read, no one-time state");
    assert!(!dir.path().join("terms-pending-hint.json").exists());
    // Accepted: nothing to hint, ever.
    let other = tempfile::tempdir().unwrap();
    let s2 = gated_settings(other.path());
    accept(other.path(), VERSION, &text_hash(), Method::Page, 1).unwrap();
    assert!(!pending_hint(&s2));
}

/// A paid checkout asks for the Terms first, with the same
/// words and accept paths as first setup; nothing when they're accepted.
#[test]
fn checkout_gate_carries_the_terms_and_both_accept_paths() {
    let dir = tempfile::tempdir().unwrap();
    let settings = gated_settings(dir.path());
    let g = checkout_gate(&settings).expect("asked first");
    assert_eq!(g["state"], "terms_needed");
    assert_eq!(g["needed"], true);
    let words = g["owner_words"].as_str().unwrap();
    assert!(words.contains(TEXT) && words.contains(CHAT_ASK), "{words}");
    assert_eq!(g["terms"]["owner_words"], TEXT);
    assert_eq!(g["terms"]["button"], PAGE_BUTTON);
    assert_eq!(g["next_action"]["tool"], "record_terms_reply");
    let next = g["next"].as_str().unwrap();
    assert!(
        next.contains("start_checkout") && next.contains("I accept"),
        "{next}"
    );
    accept(dir.path(), VERSION, &text_hash(), Method::Page, 1).unwrap();
    assert!(checkout_gate(&settings).is_none());
}

/// An install that is already set up: its wallet is configured.
fn set_up(dir: &std::path::Path) -> crate::settings::Settings {
    let mut settings = gated_settings(dir);
    let machine: crate::settings::MachineConfig = toml::from_str(
        "chain = \"base\"\nsafe = \"0x0000000000000000000000000000000000000001\"\nmodule = \"0x0000000000000000000000000000000000000002\"\n",
    )
    .unwrap();
    settings.machines.insert("base-safe".into(), machine);
    assert!(crate::access_code::has_configured_safe(&settings));
    settings
}

/// The record an install holds after accepting the earlier text, exactly as
/// an old build wrote it: the same number as today's Terms, another hash.
fn accepted_the_earlier_text(dir: &std::path::Path, posted_at: Option<i64>) {
    save(
        dir,
        &Acceptance {
            terms_version: 1,
            text_hash: EARLIER_TEXTS[0].to_string(),
            method: Method::Page,
            accepted_at: 100,
            by: None,
            posted_at,
            last_try_at: None,
            not_sent_at: None,
            last_outcome: None,
            dead_key_refusals: None,
            bound_safe: None,
            context_safe: None,
        },
    )
    .unwrap();
}

/// The number never decides. A record with today's number and the earlier
/// text's hash is not an acceptance of the current Terms, and the earlier
/// text cannot be accepted under today's number.
#[test]
fn the_text_hash_decides_never_the_number() {
    let dir = tempfile::tempdir().unwrap();
    accepted_the_earlier_text(dir.path(), Some(200));
    let a = load(dir.path()).unwrap();
    assert_eq!(a.terms_version, VERSION, "the same number as today's Terms");
    assert!(!a.is_current() && a.is_earlier());
    assert!(!accepted_current(dir.path()) && accepted_earlier(dir.path()));
    assert_eq!(
        accept(dir.path(), VERSION, EARLIER_TEXTS[0], Method::Page, 300),
        Err(Refusal::WrongText)
    );
    assert_eq!(
        accept_from_agent(dir.path(), VERSION, EARLIER_TEXTS[0], "I accept", 300),
        Err(Refusal::WrongText)
    );
    assert!(!accepted_current(dir.path()));
    // The current text under another number is refused too, and a record
    // holding the current hash counts whatever case it is written in.
    assert_eq!(
        accept(dir.path(), 2, &text_hash(), Method::Page, 300),
        Err(Refusal::WrongText)
    );
    accept(
        dir.path(),
        VERSION,
        &text_hash().to_uppercase(),
        Method::Page,
        300,
    )
    .unwrap();
    assert!(accepted_current(dir.path()));
}

/// An install that is set up and accepted the earlier text is not asked
/// again when it upgrades: no first-setup question, no banner, no agent
/// hint, and its record is left as it is.
#[test]
fn earlier_text_install_is_not_asked_again_at_upgrade() {
    let dir = tempfile::tempdir().unwrap();
    let settings = set_up(dir.path());
    accepted_the_earlier_text(dir.path(), Some(200));
    let before = std::fs::read(path(dir.path())).unwrap();
    assert!(accepted_earlier(dir.path()) && earlier_stands(&settings));
    assert!(!accepted_current(dir.path()));
    assert!(!needed(&settings), "no first-setup question");
    assert!(!not_accepted(&settings), "no banner");
    assert!(!pending_hint(&settings), "no agent hint");
    let status = status_json(&settings);
    assert_eq!(status["needed"], false);
    assert_eq!(status["pending"], false);
    assert_eq!(status["accepted"], false);
    assert_eq!(std::fs::read(path(dir.path())).unwrap(), before);
}

/// The same install is asked the new sentence at its next plan purchase, in
/// the place a checkout already asks for the Terms, and the acceptance it
/// gives there carries the new hash, still to be posted.
#[test]
fn earlier_text_install_is_asked_the_new_sentence_at_its_next_plan_purchase() {
    let dir = tempfile::tempdir().unwrap();
    let settings = set_up(dir.path());
    accepted_the_earlier_text(dir.path(), Some(200));
    let g = checkout_gate(&settings).expect("asked at the checkout");
    assert_eq!(g["state"], "terms_needed");
    assert!(g["owner_words"].as_str().unwrap().contains(TEXT));
    assert_eq!(g["terms"]["terms_version"], VERSION);
    assert_eq!(g["terms"]["text_hash"], TEXT_SHA256);
    // The earlier text can no longer be accepted here, though its number is
    // the one this build shows.
    assert_eq!(
        accept(dir.path(), 1, EARLIER_TEXTS[0], Method::Page, 300),
        Err(Refusal::WrongText)
    );
    assert!(checkout_gate(&settings).is_some());
    accept(dir.path(), VERSION, &text_hash(), Method::Page, 300).unwrap();
    assert!(checkout_gate(&settings).is_none());
    let a = load(dir.path()).unwrap();
    assert_eq!(
        (a.terms_version, a.text_hash.as_str()),
        (VERSION, TEXT_SHA256)
    );
    assert_eq!((a.accepted_at, a.posted_at), (300, None));
    assert!(a.waits_to_be_sent());
    assert_eq!(a.wire()["terms_version"], VERSION);
    assert_eq!(a.wire()["text_hash"], TEXT_SHA256);
}

/// A fresh setup is asked the new sentence. An acceptance of the earlier
/// text on an install that never finished setup (no key, no wallet) does
/// not stand.
#[test]
fn fresh_setup_is_asked_the_new_sentence() {
    let dir = tempfile::tempdir().unwrap();
    let settings = gated_settings(dir.path());
    assert!(needed(&settings));
    assert_eq!(status_json(&settings)["terms_version"], 1);
    assert_eq!(status_json(&settings)["owner_words"], TEXT);
    assert_eq!(status_json(&settings)["text_hash"], TEXT_SHA256);
    accepted_the_earlier_text(dir.path(), None);
    assert!(accepted_earlier(dir.path()) && !earlier_stands(&settings));
    assert!(needed(&settings) && not_accepted(&settings));
    accept(dir.path(), VERSION, &text_hash(), Method::Agent, 5).unwrap();
    assert!(!needed(&settings) && !not_accepted(&settings));
    assert_eq!(load(dir.path()).unwrap().text_hash, TEXT_SHA256);
}

/// An install set up before the Terms existed (nothing accepted) is still
/// asked quietly, as before, with the new sentence.
#[test]
fn install_with_no_acceptance_is_still_asked_quietly() {
    let dir = tempfile::tempdir().unwrap();
    let settings = set_up(dir.path());
    assert!(!needed(&settings));
    assert!(not_accepted(&settings) && pending_hint(&settings));
    assert_eq!(pending_hint_json()["terms_version"], VERSION);
    assert_eq!(pending_hint_json()["owner_words"], TEXT);
    assert_eq!(pending_hint_json()["text_hash"], TEXT_SHA256);
    assert_eq!(pending_hint_json()["privacy_url"], PRIVACY_URL);
}

/// A scripted billing that answers every acceptance the way the real one
/// answers a text it does not hold.
async fn billing_with_only_the_current_text() -> (String, Arc<Mutex<Vec<serde_json::Value>>>) {
    let seen: Arc<Mutex<Vec<serde_json::Value>>> = Arc::default();
    let s = seen.clone();
    let app = axum::Router::new().route(
        "/v1/terms/acceptance",
        axum::routing::post(move |axum::Json(body): axum::Json<serde_json::Value>| {
            let s = s.clone();
            async move {
                use axum::response::IntoResponse;
                let current = body["text_hash"] == TEXT_SHA256;
                s.lock().unwrap().push(body);
                if current {
                    axum::http::StatusCode::NO_CONTENT.into_response()
                } else {
                    (
                        axum::http::StatusCode::UNPROCESSABLE_ENTITY,
                        axum::Json(serde_json::json!({"error": "unknown_text", "owner_words": "These aren't the current terms."})),
                    )
                        .into_response()
                }
            }
        }),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (url, seen)
}

/// An acceptance of the earlier text that was still waiting to be sent when
/// the install upgraded is offered once, as what it is (its own hash, never
/// the new one). Billing answers 422 `unknown_text`; it then leaves the
/// queue for good: no second request, nothing owner-visible, and the record
/// stays, so the install is still not asked again at upgrade.
#[tokio::test]
async fn a_queued_acceptance_of_the_earlier_text_refused_by_billing_is_dropped_quietly() {
    let dir = tempfile::tempdir().unwrap();
    let settings = set_up(dir.path());
    accepted_the_earlier_text(dir.path(), None);
    let (up, seen) = billing_with_only_the_current_text().await;
    let http = reqwest::Client::new();
    assert_eq!(
        flush(&http, Some(&up), "dlk_k", dir.path(), 500).await,
        Flush::NotSentAgain
    );
    // Never again, however long it waits.
    for later in [501, 600, 100_000] {
        assert_eq!(
            flush(&http, Some(&up), "dlk_k", dir.path(), later).await,
            Flush::NothingQueued
        );
    }
    let seen_now = seen.lock().unwrap().clone();
    assert_eq!(seen_now.len(), 1, "one request, no retry");
    assert_eq!(seen_now[0]["text_hash"], EARLIER_TEXTS[0]);
    assert_ne!(seen_now[0]["text_hash"], TEXT_SHA256);
    let a = load(dir.path()).unwrap();
    assert_eq!((a.posted_at, a.not_sent_at), (None, Some(500)));
    assert!(!a.waits_to_be_sent());
    // Nothing changes for the owner: not asked at upgrade, asked at purchase.
    assert!(earlier_stands(&settings) && !not_accepted(&settings));
    assert!(!status_json(&settings)["pending"].as_bool().unwrap());
    assert!(checkout_gate(&settings).is_some());
    // The acceptance given at the purchase is a new record and is posted.
    accept(dir.path(), VERSION, &text_hash(), Method::Page, 700).unwrap();
    assert_eq!(
        flush(&http, Some(&up), "dlk_k", dir.path(), 800).await,
        Flush::Posted
    );
    assert_eq!(seen.lock().unwrap().len(), 2);
}

/// The current text refused as unknown (billing not updated yet) is another
/// matter: it stays queued and is offered again after the usual pause. Any
/// other refusal of an earlier text keeps it queued too.
#[tokio::test]
async fn only_an_earlier_text_billing_does_not_hold_leaves_the_queue() {
    let http = reqwest::Client::new();
    let refuse_all = {
        let app = axum::Router::new().route(
            "/v1/terms/acceptance",
            axum::routing::post(|| async {
                (
                    axum::http::StatusCode::UNPROCESSABLE_ENTITY,
                    axum::Json(serde_json::json!({"error": "unknown_text"})),
                )
            }),
        );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        url
    };
    let dir = tempfile::tempdir().unwrap();
    accept(dir.path(), VERSION, &text_hash(), Method::Page, 100).unwrap();
    assert_eq!(
        flush(&http, Some(&refuse_all), "dlk_k", dir.path(), 500).await,
        Flush::Queued
    );
    assert!(load(dir.path()).unwrap().waits_to_be_sent());
    assert_eq!(
        flush(&http, Some(&refuse_all), "dlk_k", dir.path(), 501).await,
        Flush::NotYet
    );
    // The earlier text, billing down or the key not confirmed yet: kept.
    for status in [503, 403] {
        let other = tempfile::tempdir().unwrap();
        accepted_the_earlier_text(other.path(), None);
        let (url, _) = billing(status).await;
        assert_eq!(
            flush(&http, Some(&url), "dlk_k", other.path(), 500).await,
            Flush::Queued,
            "{status}"
        );
        assert!(load(other.path()).unwrap().waits_to_be_sent());
    }
}

/// The shipped Terms are the published page, never the placeholder. Off by
/// default; run with
/// `cargo test --lib --features release-gate terms::tests::release_gate`.
#[cfg(feature = "release-gate")]
#[test]
fn release_gate_terms_url_is_not_the_placeholder() {
    let host = reqwest::Url::parse(URL)
        .ok()
        .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
        .unwrap_or_default();
    assert!(
        !host.is_empty() && host != "example.invalid" && !host.ends_with(".example.invalid"),
        "the Terms URL is still the placeholder: {URL}"
    );
    assert!(URL.starts_with("https://"), "{URL}");
    assert!(
        !TEXT.contains("example.invalid") && TEXT.contains(URL),
        "{TEXT}"
    );
    assert_eq!(text_hash(), TEXT_SHA256);
}

/// A held acceptance whose time is ahead of billing's clock is refused once (400
/// `bad_accepted_at`), sent again without the time, and then marked posted: it never stays
/// queued forever. Any other 400 keeps it queued and is not sent twice.
#[tokio::test]
async fn a_held_acceptance_with_a_time_ahead_is_posted_without_it() {
    for slug in ["bad_accepted_at", "bad_request"] {
        let seen: Arc<Mutex<Vec<serde_json::Value>>> = Arc::default();
        let s = seen.clone();
        let app = axum::Router::new().route(
            "/v1/terms/acceptance",
            axum::routing::post(move |axum::Json(body): axum::Json<serde_json::Value>| {
                let s = s.clone();
                async move {
                    use axum::response::IntoResponse;
                    let timed = body.get("accepted_at").is_some();
                    s.lock().unwrap().push(body);
                    if timed {
                        (
                            axum::http::StatusCode::BAD_REQUEST,
                            axum::Json(serde_json::json!({"error": slug})),
                        )
                            .into_response()
                    } else {
                        axum::http::StatusCode::NO_CONTENT.into_response()
                    }
                }
            }),
        );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        let dir = tempfile::tempdir().unwrap();
        accept(
            dir.path(),
            VERSION,
            &text_hash(),
            Method::Page,
            1_763_700_000,
        )
        .unwrap();
        let http = reqwest::Client::new();
        let did = flush(&http, Some(&url), "dlk_test", dir.path(), 1_763_700_100).await;
        let bodies = seen.lock().unwrap().clone();
        if slug == "bad_accepted_at" {
            assert_eq!(did, Flush::Posted);
            assert_eq!(bodies.len(), 2);
            assert!(bodies[1].get("accepted_at").is_none());
            assert_eq!(bodies[1]["text_hash"], bodies[0]["text_hash"]);
            assert!(load(dir.path()).unwrap().posted_at.is_some());
        } else {
            assert_eq!(did, Flush::Queued);
            assert_eq!(bodies.len(), 1);
            assert!(load(dir.path()).unwrap().posted_at.is_none());
        }
    }
}

/// Each try leaves its outcome as a code; health shows it while waiting and
/// drops it once posted.
#[tokio::test]
async fn every_try_records_its_outcome_and_health_shows_it_while_waiting() {
    let dir = tempfile::tempdir().unwrap();
    let http = reqwest::Client::new();
    assert!(health_json(dir.path()).is_none());
    accept(dir.path(), VERSION, &text_hash(), Method::Page, 100).unwrap();
    let outcome = || load(dir.path()).unwrap().last_outcome.unwrap();
    assert_eq!(
        flush(&http, None, "dlk_k", dir.path(), 200).await,
        Flush::NotConfigured
    );
    assert_eq!(outcome(), "no_billing_url");
    assert_eq!(
        flush(&http, Some("http://127.0.0.1:9"), "dlk_k", dir.path(), 300).await,
        Flush::Queued
    );
    assert_eq!(outcome(), "unreachable");
    let (down, _) = billing(503).await;
    assert_eq!(
        flush(&http, Some(&down), "dlk_k", dir.path(), 400).await,
        Flush::Queued
    );
    assert_eq!(outcome(), "refused:503");
    let h = health_json(dir.path()).unwrap();
    assert_eq!(
        h,
        serde_json::json!({"waiting": true, "since": 100, "last_try_at": 400, "last_outcome": "refused:503"})
    );
    let (up, seen) = billing(204).await;
    assert_eq!(
        flush(&http, Some(&up), "dlk_k", dir.path(), 500).await,
        Flush::Posted
    );
    assert_eq!(outcome(), "posted");
    assert!(health_json(dir.path()).is_none());
    // The original acceptance time is what was sent; nothing re-stamped.
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen[0].1["accepted_at"], "1970-01-01T00:01:40Z");
}

/// Three 401/403 refusals in a row: one try a day after that. Any other answer
/// starts the count again.
#[tokio::test]
async fn a_dead_key_is_tried_once_a_day_after_three_refusals() {
    let dir = tempfile::tempdir().unwrap();
    let http = reqwest::Client::new();
    accept(dir.path(), VERSION, &text_hash(), Method::Page, 100).unwrap();
    let (dead, seen) = billing(401).await;
    for t in [1_000, 2_000, 3_000] {
        assert_eq!(
            flush(&http, Some(&dead), "dlk_x", dir.path(), t).await,
            Flush::Queued
        );
    }
    assert_eq!(load(dir.path()).unwrap().dead_key_refusals, Some(3));
    // Six hours later (a renewal tick): not tried.
    assert_eq!(
        flush(&http, Some(&dead), "dlk_x", dir.path(), 3_000 + 6 * 3_600).await,
        Flush::NotYet
    );
    assert_eq!(seen.lock().unwrap().len(), 3);
    // A day later: tried once more.
    assert_eq!(
        flush(&http, Some(&dead), "dlk_x", dir.path(), 3_000 + 86_400).await,
        Flush::Queued
    );
    assert_eq!(seen.lock().unwrap().len(), 4);
    // Another kind of refusal resets the count.
    let (busy, _) = billing(503).await;
    assert_eq!(
        flush(&http, Some(&busy), "dlk_x", dir.path(), 3_000 + 2 * 86_400).await,
        Flush::Queued
    );
    assert_eq!(load(dir.path()).unwrap().dead_key_refusals, None);
}

/// At setup the acceptance comes before any key: it goes out with the first key registered at
/// or after it, and stays bound to that Safe.
#[test]
fn at_setup_the_acceptance_is_bound_to_the_first_key_made_after_it() {
    let dir = tempfile::tempdir().unwrap();
    let store = crate::credentials::CredentialStore::new(dir.path().join("creds"));
    let (first, later) = (
        alloy::primitives::Address::repeat_byte(2),
        alloy::primitives::Address::repeat_byte(3),
    );
    accept(dir.path(), VERSION, &text_hash(), Method::Page, 1_000).unwrap();
    let a = load(dir.path()).unwrap();
    assert_eq!(bound_key(&a, &store, "dialectic", &[first, later]), None);
    store
        .store("dialectic", "dlk_later", "https://c", 2_000, Some(later))
        .unwrap();
    store
        .store("dialectic", "dlk_first", "https://c", 1_500, Some(first))
        .unwrap();
    assert_eq!(
        bound_key(&a, &store, "dialectic", &[later, first]),
        Some((first, "dlk_first".to_string()))
    );
    // Once bound, only that Safe's key.
    let bound = Acceptance {
        bound_safe: Some(later),
        ..a
    };
    assert_eq!(
        bound_key(&bound, &store, "dialectic", &[first, later]),
        Some((later, "dlk_later".to_string()))
    );
}

/// `flush_for` against the billing stand-in: what it answered and the keys it posted with.
async fn flush_with(
    dir: &std::path::Path,
    store: &crate::credentials::CredentialStore,
    safes: &[alloy::primitives::Address],
) -> (Flush, Vec<String>) {
    let (url, seen) = billing(204).await;
    let mut settings: crate::settings::Settings = toml::from_str("").unwrap();
    settings.state_dir = Some(dir.to_path_buf());
    settings.packages.billing_url = Some(url);
    let f = flush_for(&settings, store, "dialectic", safes).await;
    let keys = seen
        .lock()
        .unwrap()
        .iter()
        .map(|(k, _)| k.clone())
        .collect();
    (f, keys)
}

/// Asked once outside setup (the Terms skipped at setup, say): the person accepts after the
/// Safe's key exists. It is posted with that key, and a key made later never takes it over.
/// Before 21 Dec it waited as no_key for ever.
#[tokio::test]
async fn an_acceptance_given_after_the_key_exists_is_posted_with_that_key() {
    let dir = tempfile::tempdir().unwrap();
    let store = crate::credentials::CredentialStore::new(dir.path().join("creds"));
    let (had, made_later) = (
        alloy::primitives::Address::repeat_byte(6),
        alloy::primitives::Address::repeat_byte(7),
    );
    let now = chrono::Utc::now().timestamp();
    store
        .store("dialectic", "dlk_had", "https://c", now - 1_000, Some(had))
        .unwrap();
    accept(dir.path(), VERSION, &text_hash(), Method::Agent, now - 10).unwrap();
    // A key made after the acceptance, before the first post.
    store
        .store(
            "dialectic",
            "dlk_later",
            "https://c",
            now - 5,
            Some(made_later),
        )
        .unwrap();
    let (f, keys) = flush_with(dir.path(), &store, &[made_later, had]).await;
    assert_eq!(
        (f, keys),
        (Flush::Posted, vec!["Bearer dlk_had".to_string()])
    );
    assert_eq!(load(dir.path()).unwrap().bound_safe, Some(had));

    // Several keys at the acceptance and no checkout: the most recently registered.
    let a = Acceptance {
        bound_safe: None,
        ..load(dir.path()).unwrap()
    };
    let newer = alloy::primitives::Address::repeat_byte(8);
    store
        .store(
            "dialectic",
            "dlk_newer",
            "https://c",
            now - 500,
            Some(newer),
        )
        .unwrap();
    assert_eq!(
        bound_key(&a, &store, "dialectic", &[had, newer, made_later]),
        Some((newer, "dlk_newer".to_string()))
    );
}

/// A paid checkout asks an install that accepted an earlier text (never bound to a Safe, as
/// 0.1.18 left it) for the current one: it is posted with the key of that checkout's Safe, not
/// the most recent one. Before 21 Dec it waited as no_key for ever.
#[tokio::test]
async fn a_re_acceptance_at_a_paid_checkout_is_posted_with_that_checkouts_key() {
    let now = chrono::Utc::now().timestamp();
    let (paying, other) = (
        alloy::primitives::Address::repeat_byte(9),
        alloy::primitives::Address::repeat_byte(10),
    );
    let earlier_posted = Acceptance {
        terms_version: 1,
        text_hash: EARLIER_TEXTS[0].to_string(),
        method: Method::Page,
        accepted_at: now - 5_000,
        by: None,
        posted_at: Some(now - 4_000),
        last_try_at: Some(now - 4_000),
        not_sent_at: None,
        last_outcome: Some("posted".into()),
        dead_key_refusals: None,
        bound_safe: None,
        context_safe: None,
    };
    for (noted_at, expect) in [
        (Some(now - 60), "Bearer dlk_paying"),
        (Some(now - CHECKOUT_CONTEXT_SECS - 60), "Bearer dlk_other"),
        (None, "Bearer dlk_other"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::credentials::CredentialStore::new(dir.path().join("creds"));
        store
            .store(
                "dialectic",
                "dlk_paying",
                "https://c",
                now - 3_000,
                Some(paying),
            )
            .unwrap();
        store
            .store(
                "dialectic",
                "dlk_other",
                "https://c",
                now - 2_000,
                Some(other),
            )
            .unwrap();
        save(dir.path(), &earlier_posted).unwrap();
        if let Some(at) = noted_at {
            note_checkout_safe(dir.path(), paying, at);
        }
        accept(dir.path(), VERSION, &text_hash(), Method::Agent, now - 10).unwrap();
        let (f, keys) = flush_with(dir.path(), &store, &[paying, other]).await;
        assert_eq!(
            (f, keys),
            (Flush::Posted, vec![expect.to_string()]),
            "{noted_at:?}"
        );
    }
}

/// start_checkout notes its Safe when it asks for the Terms, before answering.
#[test]
fn the_checkout_gate_notes_its_safe() {
    let src = include_str!("tools/vat_checkout_tools.rs");
    let gate = &src[src.find("crate::terms::checkout_gate(").unwrap()..];
    let gate = &gate[..gate.find("return answer(first);").unwrap()];
    assert!(gate.contains("crate::terms::note_checkout_safe("), "{gate}");
}

/// A key stored for a Safe that is no longer configured is never used, bound or not.
#[test]
fn a_key_of_a_safe_no_longer_configured_is_never_used() {
    let dir = tempfile::tempdir().unwrap();
    let store = crate::credentials::CredentialStore::new(dir.path().join("creds"));
    let gone = alloy::primitives::Address::repeat_byte(11);
    let kept = alloy::primitives::Address::repeat_byte(12);
    store
        .store("dialectic", "dlk_gone", "https://c", 500, Some(gone))
        .unwrap();
    accept(dir.path(), VERSION, &text_hash(), Method::Page, 1_000).unwrap();
    let a = load(dir.path()).unwrap();
    assert_eq!(bound_key(&a, &store, "dialectic", &[kept]), None);
    let bound = Acceptance {
        bound_safe: Some(gone),
        ..a
    };
    assert_eq!(bound_key(&bound, &store, "dialectic", &[kept]), None);
}

/// A re-acceptance after a posted one keeps the Safe that sent it; with that
/// key gone it waits as no_key, never an older key.
#[test]
fn a_re_acceptance_after_a_posted_one_keeps_its_safe() {
    let dir = tempfile::tempdir().unwrap();
    let store = crate::credentials::CredentialStore::new(dir.path().join("creds"));
    let (bound, other) = (
        alloy::primitives::Address::repeat_byte(4),
        alloy::primitives::Address::repeat_byte(5),
    );
    store
        .store("dialectic", "dlk_bound", "https://c", 50, Some(bound))
        .unwrap();
    store
        .store("dialectic", "dlk_other", "https://c", 60, Some(other))
        .unwrap();
    // An earlier text, posted with `bound`'s key.
    save(
        dir.path(),
        &Acceptance {
            terms_version: 1,
            text_hash: EARLIER_TEXTS[0].to_string(),
            method: Method::Page,
            accepted_at: 10,
            by: None,
            posted_at: Some(70),
            last_try_at: Some(70),
            not_sent_at: None,
            last_outcome: Some("posted".into()),
            dead_key_refusals: None,
            bound_safe: Some(bound),
            context_safe: None,
        },
    )
    .unwrap();
    // The current text accepted later: both keys are older than it.
    accept(dir.path(), VERSION, &text_hash(), Method::Page, 1_000).unwrap();
    let a = load(dir.path()).unwrap();
    assert_eq!(a.bound_safe, Some(bound));
    assert_eq!(
        bound_key(&a, &store, "dialectic", &[other, bound]),
        Some((bound, "dlk_bound".to_string()))
    );
    // The inherited key gone: nothing, not the other (older) key.
    std::fs::remove_dir_all(dir.path().join("creds")).unwrap();
    store
        .store("dialectic", "dlk_other", "https://c", 60, Some(other))
        .unwrap();
    assert_eq!(bound_key(&a, &store, "dialectic", &[other, bound]), None);
}
