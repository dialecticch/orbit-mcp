//! The access code is the first setup step, it gates every other
//! first-setup step before any chain write, and it never gates a working
//! install.

use super::Service;
use rmcp::handler::server::wrapper::Parameters;

const CODE: &str = "ORB-7K2P-9QXM";

async fn blank(dir: &std::path::Path, private_beta: bool) -> Service {
    let toml = format!(
        "[mcp]\nposition_index_db = {:?}\naudit_log = {:?}\n[packages]\nprivate_beta = {private_beta}\n",
        dir.join("t.db"),
        dir.join("audit.jsonl"),
    );
    let mut settings: crate::settings::Settings = toml::from_str(&toml).unwrap();
    settings.state_dir = Some(dir.to_path_buf());
    settings.owner.token_file = dir.join("owner-token");
    settings.config_path = Some(dir.join("config.toml"));
    // The Terms gate is always on in a real Orbit; fixtures turn it on with
    // the access code so these tests read the first answer whole.
    settings.packages.terms_gate = private_beta;
    Service::new(settings).await.unwrap()
}

fn text(r: &rmcp::model::CallToolResult) -> serde_json::Value {
    let t = r
        .content
        .iter()
        .find_map(|c| c.as_text().map(|t| t.text.clone()))
        .unwrap();
    serde_json::from_str(&t).unwrap()
}

async fn status(svc: &Service) -> serde_json::Value {
    let args = serde_json::from_value(serde_json::json!({})).unwrap();
    text(&svc.get_onboarding_status(Parameters(args)).await.unwrap())
}

fn refused_for_code(r: Result<rmcp::model::CallToolResult, rmcp::ErrorData>, what: &str) {
    let e = r.expect_err(what);
    assert_eq!(
        e.data.as_ref().and_then(|d| d["code"].as_str()),
        Some("access_code_needed"),
        "{what}: {e:?}"
    );
}

/// Every gated first-setup step, in the order setup meets them.
async fn assert_every_step_refuses(svc: &Service) {
    refused_for_code(
        svc.record_onboarding_surface(Parameters(
            serde_json::from_value(serde_json::json!({"surface": "chat", "chain": "base"}))
                .unwrap(),
        ))
        .await,
        "record_onboarding_surface",
    );
    refused_for_code(
        svc.record_rpc_profile(Parameters(
            serde_json::from_value(serde_json::json!({"kind": "public", "chain": "base"})).unwrap(),
        ))
        .await,
        "record_rpc_profile",
    );
    refused_for_code(
        svc.record_quick_setup_inputs(Parameters(
            serde_json::from_value(serde_json::json!({
                "chain": "base",
                "signers": ["0x00000000000000000000000000000000000000Aa"],
                "threshold": 1
            }))
            .unwrap(),
        ))
        .await,
        "record_quick_setup_inputs",
    );
    refused_for_code(
        svc.configure_safe(Parameters(
            serde_json::from_value(serde_json::json!({
                "safe": "0x0000000000000000000000000000000000000001"
            }))
            .unwrap(),
        ))
        .await,
        "configure_safe",
    );
    refused_for_code(
        svc.generate_onboarding_batch(Parameters(
            serde_json::from_value(serde_json::json!({})).unwrap(),
        ))
        .await,
        "generate_onboarding_batch",
    );
    #[cfg(feature = "write")]
    {
        refused_for_code(
            svc.create_operator_keystore(Parameters(
                serde_json::from_value(serde_json::json!({})).unwrap(),
            ))
            .await,
            "create_operator_keystore",
        );
        refused_for_code(
            svc.run_quick_setup(Parameters(
                serde_json::from_value(serde_json::json!({"chain": "base"})).unwrap(),
            ))
            .await,
            "run_quick_setup",
        );
        refused_for_code(
            svc.propose_onboarding_batch(Parameters(
                serde_json::from_value(serde_json::json!({})).unwrap(),
            ))
            .await,
            "propose_onboarding_batch",
        );
    }
}

fn state_files(dir: &std::path::Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| !n.starts_with("t.db") && n != "audit.jsonl")
        .collect();
    v.sort();
    v
}

#[tokio::test]
async fn the_access_code_is_the_first_stage_and_gates_setup_before_any_chain_step() {
    let dir = tempfile::tempdir().unwrap();
    let svc = blank(dir.path(), true).await;
    // The Terms are accepted here so this test reads the code alone.
    crate::terms::accept(
        dir.path(),
        crate::terms::VERSION,
        &crate::terms::text_hash(),
        crate::terms::Method::Page,
        1,
    )
    .unwrap();
    let st = status(&svc).await;
    assert_eq!(st["access_code"]["needed"], true, "{st}");
    assert!(st["access_code"]["masked"].is_null());
    assert_eq!(st["stages"][0]["stage"], "access_code", "{st}");
    assert_eq!(st["stages"][0]["state"], "needed");
    assert_eq!(st["stages"][0]["question"], crate::access_code::QUESTION);
    assert_eq!(st["current"], "access_code");
    // The stage carries an `id`, and `ask_first` asks for
    // the code, with the surface question after it.
    assert_eq!(st["stages"][0]["id"], "access_code", "{st}");
    assert_eq!(st["ask_first"]["id"], "access_code", "{st}");
    assert_eq!(st["ask_first"]["question"], crate::access_code::QUESTION);
    assert_eq!(st["ask_first"]["record_with"], "record_access_code");
    assert_eq!(st["ask_first"]["then"]["id"], "surface", "{st}");
    let next = st["next"].as_str().unwrap();
    assert!(next.contains("already contains an access code"), "{next}");
    assert!(next.contains(crate::access_code::QUESTION));

    let before = state_files(dir.path());
    assert_every_step_refuses(&svc).await;
    // Nothing was written: no surface, chain, config or setup receipt.
    assert_eq!(state_files(dir.path()), before);
    assert!(!dir.path().join("config.toml").exists());

    // Once a code is recorded, setup starts.
    crate::access_code::record(dir.path(), CODE).unwrap();
    let st = status(&svc).await;
    assert_eq!(st["access_code"]["needed"], false);
    assert_eq!(st["access_code"]["masked"], "ORB-…9QXM");
    assert_ne!(st["stages"][0]["stage"], "access_code");
    assert_eq!(st["ask_first"]["id"], "surface", "{st}");
    assert!(!st.to_string().contains(CODE), "never in full: {st}");
    svc.record_onboarding_surface(Parameters(
        serde_json::from_value(serde_json::json!({"surface": "chat"})).unwrap(),
    ))
    .await
    .expect("the first step runs once the code is recorded");
}

#[tokio::test]
async fn with_the_switch_off_nothing_asks() {
    let dir = tempfile::tempdir().unwrap();
    let svc = blank(dir.path(), false).await;
    let st = status(&svc).await;
    assert_eq!(st["access_code"]["needed"], false, "{st}");
    assert_ne!(st["current"], "access_code");
    svc.record_onboarding_surface(Parameters(
        serde_json::from_value(serde_json::json!({"surface": "chat"})).unwrap(),
    ))
    .await
    .expect("not gated");
}

#[tokio::test]
async fn an_existing_install_with_a_working_key_is_not_gated() {
    let dir = tempfile::tempdir().unwrap();
    let svc = blank(dir.path(), true).await;
    let creds = svc.settings().credentials_dir();
    std::fs::create_dir_all(&creds).unwrap();
    crate::credentials::CredentialStore::new(creds)
        .store(
            "dialectic",
            "dlk_live_existing_owner_0123",
            "https://feed.dialectic.com/v1/register",
            1,
            None,
        )
        .unwrap();
    let st = status(&svc).await;
    assert_eq!(st["access_code"]["needed"], false, "{st}");
    svc.record_onboarding_surface(Parameters(
        serde_json::from_value(serde_json::json!({"surface": "chat"})).unwrap(),
    ))
    .await
    .expect("an upgrade never locks out a working owner");
}

#[tokio::test]
async fn an_install_with_a_configured_safe_is_not_gated() {
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    svc.inner.settings.write().unwrap().packages.private_beta = true;
    // Not even after a purchase was refused for its code.
    crate::access_code::clear(dir.path(), true).unwrap();
    assert!(!crate::access_code::needed(&svc.settings()));
    let st = status(&svc).await;
    assert_eq!(st["access_code"]["needed"], false, "{st}");
    // A setup step on the working install is not refused for the code.
    let r = svc
        .record_onboarding_surface(Parameters(
            serde_json::from_value(serde_json::json!({"surface": "chat"})).unwrap(),
        ))
        .await;
    if let Err(e) = r {
        assert_ne!(
            e.data.as_ref().and_then(|d| d["code"].as_str()),
            Some("access_code_needed"),
            "{e:?}"
        );
    }
}

#[test]
fn the_tool_answer_masks_the_code_and_names_each_state() {
    let dir = tempfile::tempdir().unwrap();
    let mut s: crate::settings::Settings = toml::from_str("").unwrap();
    s.state_dir = Some(dir.path().to_path_buf());
    s.packages.private_beta = true;
    crate::access_code::record(dir.path(), CODE).unwrap();
    use crate::access_code::CheckOutcome::*;
    for (o, state, message) in [
        (Accepted, "accepted", crate::access_code::ACCEPTED),
        (
            NeedsAccessCode,
            "needs_access_code",
            crate::access_code::NEEDS_ACCESS,
        ),
        (
            Invalid,
            "invalid",
            "That code isn't valid. Nothing was charged.",
        ),
        (
            TryLater,
            "try_later",
            "Orbit couldn't check the code right now. Try again in a few minutes.",
        ),
        (
            SlowDown,
            "slow_down",
            "Too many tries. Wait a few minutes, then try again.",
        ),
        (
            CountryNotSupported,
            "country_not_supported",
            "Orbit isn't available in the country you're connecting from, so setup can't start. Nothing was created or charged. If you live elsewhere and are travelling, set Orbit up once you're home.",
        ),
    ] {
        let body = super::onboard_tools::record_access_code_body(&s, o);
        assert_eq!(body["state"], state);
        assert_eq!(body["message"], message);
        assert_eq!(body["access_code"]["masked"], "ORB-…9QXM");
        assert!(!body.to_string().contains(CODE));
    }
    // A country refusal stops: no new code is asked for and nothing is retried.
    let body = super::onboard_tools::record_access_code_body(&s, CountryNotSupported);
    let next = body["next"].as_str().unwrap();
    for said in ["and stop", "another access code", "VPN", "another country"] {
        assert!(next.contains(said), "{next}");
    }
    for other in [NeedsAccessCode, Invalid] {
        let next = super::onboard_tools::record_access_code_body(&s, other)["next"].to_string();
        assert!(next.contains("wait for the owner's access code"), "{next}");
    }
}

/// The diagnostic first answer hands over to get_onboarding_status after
/// `init`. Pins what that hand-over returns on the config `init` writes:
/// the code question first with the surface question after it, then, once a
/// code is stored, the surface question alone with `blank_slate_next`.
#[tokio::test]
async fn after_init_the_status_takes_over_the_first_answer() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    // init's starter, with its public endpoints swapped for a dead local one
    // so the test makes no network call.
    let starter = crate::host_ops::starter_config()
        .lines()
        .map(|l| match l.split_once('=') {
            Some((k, _)) if matches!(k.trim(), "mainnet" | "base") => {
                format!("{} = \"http://127.0.0.1:1\"", k.trim())
            }
            _ => l.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&path, starter).unwrap();
    let mut settings = crate::settings::Settings::load_from(&path).expect("starter loads");
    settings.state_dir = Some(dir.path().to_path_buf());
    settings.owner.token_file = dir.path().join("owner-token");
    settings.mcp.position_index_db = dir.path().join("t.db");
    settings.mcp.audit_log = dir.path().join("audit.jsonl");
    settings.packages.private_beta = true;
    let svc = Service::new(settings).await.unwrap();
    // The Terms are accepted here so this test reads the code alone.
    crate::terms::accept(
        dir.path(),
        crate::terms::VERSION,
        &crate::terms::text_hash(),
        crate::terms::Method::Page,
        1,
    )
    .unwrap();

    let st = status(&svc).await;
    assert_eq!(st["ask_first"]["id"], "access_code", "{st}");
    assert_eq!(st["ask_first"]["then"]["id"], "surface", "{st}");

    crate::access_code::record(dir.path(), CODE).unwrap();
    let st = status(&svc).await;
    assert_eq!(st["ask_first"]["id"], "surface", "{st}");
    assert_eq!(
        st["next"],
        crate::onboard::surface::blank_slate_next(dir.path()),
        "{st}"
    );
}

/// On a blank install the first answer shows the Terms AND asks for the
/// access code in one message; the agent can't accept for the owner. A code
/// recorded without the acceptance leaves the Terms to the owner's own reply.
#[tokio::test]
async fn first_answer_asks_code_and_terms_in_one_message() {
    let dir = tempfile::tempdir().unwrap();
    let svc = blank(dir.path(), true).await;
    let st = status(&svc).await;
    let question = st["ask_first"]["question"].as_str().unwrap().to_string();
    // The owner's words of 26 Nov: the Terms sentence, then the ask for the code.
    assert_eq!(
        question,
        format!(
            "{} Send your access code to accept Orbit's Terms and continue.",
            crate::terms::TEXT
        )
    );
    // `terms.chat_ask` is the line actually asked in this stage.
    assert_eq!(
        st["terms"]["chat_ask"], "Send your access code to accept Orbit's Terms and continue.",
        "{st}"
    );
    assert!(
        !question.contains(crate::access_code::QUESTION) && !question.contains("I accept"),
        "{question}"
    );
    assert_eq!(st["stages"][0]["question"], question.as_str());
    assert_eq!(st["summary"], question.as_str());
    assert_eq!(st["ask_first"]["record_with"], "record_access_code");
    assert_eq!(st["ask_first"]["terms"]["pass_hash_as"], "shown_terms_hash");
    assert_eq!(st["ask_first"]["terms"]["pass_reply_as"], "terms_reply");
    let next = st["next"].as_str().unwrap();
    for said in [
        "shown_terms_hash",
        "ask_first.terms.text_hash",
        "only when you showed `question` before they sent the code",
        "Never accept for the owner",
    ] {
        assert!(next.contains(said), "{said}: {next}");
    }
    assert_eq!(
        st["ask_first"]["terms"]["text_hash"],
        crate::terms::text_hash()
    );
    assert_eq!(st["terms"]["needed"], true);
    assert_eq!(st["terms"]["owner_words"], crate::terms::TEXT);
    assert!(st["next"].as_str().unwrap().contains("ONE message"));
    // A code alone (or the agent's own words) doesn't accept: setup stays gated.
    crate::access_code::record(dir.path(), CODE).unwrap();
    let e = svc
        .record_onboarding_surface(Parameters(
            serde_json::from_value(serde_json::json!({"surface": "chat"})).unwrap(),
        ))
        .await
        .expect_err("Terms still needed");
    assert_eq!(e.data.as_ref().unwrap()["code"], "terms_acceptance_needed");
    let st = status(&svc).await;
    assert_eq!(st["ask_first"]["id"], "terms", "{st}");
    assert_eq!(st["ask_first"]["record_with"], "record_terms_reply");
    let refused = text(
        &svc.record_terms_reply(Parameters(
            serde_json::from_value(serde_json::json!({"user_reply": "ok go ahead"})).unwrap(),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(refused["terms"]["state"], "terms_reply_needed", "{refused}");
    // With no code involved the answer is as before: nothing was recorded.
    assert_eq!(refused["terms"]["message"], crate::terms::NEEDS_REPLY);
    assert!(!crate::terms::accepted_current(dir.path()));
    // The owner's own reply.
    let ok = text(
        &svc.record_terms_reply(Parameters(
            serde_json::from_value(serde_json::json!({"user_reply": "I accept"})).unwrap(),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(ok["terms"]["state"], "accepted", "{ok}");
    assert_eq!(
        crate::terms::load(dir.path()).unwrap().method,
        crate::terms::Method::Agent
    );
    svc.record_onboarding_surface(Parameters(
        serde_json::from_value(serde_json::json!({"surface": "chat"})).unwrap(),
    ))
    .await
    .expect("setup starts once both are recorded");
}

/// With no access-code step (`private_beta` off) the
/// Terms are still asked, alone, riding on the first answer; setup stays
/// gated until the owner's own reply accepts them.
#[tokio::test]
async fn terms_required_when_private_beta_off_chat() {
    let dir = tempfile::tempdir().unwrap();
    let svc = blank(dir.path(), false).await;
    svc.inner.settings.write().unwrap().packages.terms_gate = true;
    let st = status(&svc).await;
    assert_eq!(st["access_code"]["needed"], false, "{st}");
    assert_eq!(st["terms"]["needed"], true, "{st}");
    assert_eq!(st["ask_first"]["id"], "terms", "{st}");
    let question = st["ask_first"]["question"].as_str().unwrap();
    assert!(question.contains(crate::terms::TEXT), "{question}");
    assert!(
        !question.contains(crate::access_code::QUESTION),
        "Terms alone: {question}"
    );
    // It rides on the first turn: the first setup question comes with it.
    assert!(!st["ask_first"]["then"].is_null(), "{st}");
    assert!(
        st["next"].as_str().unwrap().contains("same message"),
        "{st}"
    );
    let e = svc
        .record_onboarding_surface(Parameters(
            serde_json::from_value(serde_json::json!({"surface": "chat"})).unwrap(),
        ))
        .await
        .expect_err("Terms needed without the access-code step");
    assert_eq!(e.data.as_ref().unwrap()["code"], "terms_acceptance_needed");
    let ok = text(
        &svc.record_terms_reply(Parameters(
            serde_json::from_value(serde_json::json!({"user_reply": "chat please. I accept"}))
                .unwrap(),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(ok["terms"]["state"], "accepted", "{ok}");
    svc.record_onboarding_surface(Parameters(
        serde_json::from_value(serde_json::json!({"surface": "chat"})).unwrap(),
    ))
    .await
    .expect("setup starts once the Terms are accepted");
}

/// An install set up before the Terms existed
/// is asked quietly and never blocked. Every status read carries the
/// `terms_pending` hint until the Terms are accepted (no one-time state, so
/// the page and the agent see the same status); setup steps on the working
/// install keep running; the person's own "I accept" records it, and
/// nothing is pending after that.
#[tokio::test]
async fn existing_install_asked_once_nonblocking() {
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    svc.inner.settings.write().unwrap().packages.terms_gate = true;
    assert!(crate::terms::not_accepted(&svc.settings()));
    let st = status(&svc).await;
    // Not first setup: nothing is asked first and `next` is untouched.
    assert_eq!(st["terms"]["needed"], false, "{st}");
    assert_ne!(st["current"], "terms", "{st}");
    assert_ne!(st["ask_first"]["id"], "terms", "{st}");
    assert_eq!(st["terms"]["pending"], true, "{st}");
    let hint = &st["terms_pending"];
    assert_eq!(hint["record_with"], "record_terms_reply", "{st}");
    assert_eq!(hint["blocking"], false, "{st}");
    assert_eq!(hint["owner_words"], crate::terms::TEXT);
    let says = hint["hint"].as_str().unwrap();
    assert!(
        says.to_lowercase().contains("once") && says.contains("Nothing is blocked"),
        "{says}"
    );
    // Stateless: the next read carries the same hint.
    let again = status(&svc).await;
    assert_eq!(again["terms_pending"], st["terms_pending"], "{again}");
    assert_eq!(again["terms"]["pending"], true);
    // Never blocking: a setup step on the working install isn't refused
    // for the Terms.
    if let Err(e) = svc
        .record_onboarding_surface(Parameters(
            serde_json::from_value(serde_json::json!({"surface": "chat"})).unwrap(),
        ))
        .await
    {
        assert_ne!(
            e.data.as_ref().and_then(|d| d["code"].as_str()),
            Some(crate::access_code::TERMS_NEEDED_CODE),
            "{e:?}"
        );
    }
    let ok = text(
        &svc.record_terms_reply(Parameters(
            serde_json::from_value(serde_json::json!({"user_reply": "I accept"})).unwrap(),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(ok["terms"]["state"], "accepted", "{ok}");
    assert!(
        ok["next"].as_str().unwrap().contains("start_checkout"),
        "{ok}"
    );
    assert!(!crate::terms::not_accepted(&svc.settings()));
    let after = status(&svc).await;
    assert_eq!(after["terms"]["pending"], false);
    assert!(after.get("terms_pending").is_none(), "{after}");
}

/// A loopback curator whose `/v1/codes/check` answers what `mode` holds.
async fn code_check_curator(mode: std::sync::Arc<std::sync::Mutex<(u16, &'static str)>>) -> String {
    let app = axum::Router::new().route(
        "/v1/codes/check",
        axum::routing::post(move || {
            let (status, body) = *mode.lock().unwrap();
            async move {
                (
                    axum::http::StatusCode::from_u16(status).unwrap(),
                    [("content-type", "application/json")],
                    body,
                )
            }
        }),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    url
}

/// A code check refused for the country records no Terms acceptance, and the
/// status afterwards carries the same sentence and the same stop instead of
/// asking for a code. A later check from an allowed country still works.
#[tokio::test]
async fn a_country_refused_code_check_is_remembered_and_records_no_terms() {
    use crate::access_code::{
        COUNTRY_NOT_SUPPORTED, COUNTRY_NOT_SUPPORTED_NEXT, COUNTRY_REMEMBERED_NEXT,
    };
    let dir = tempfile::tempdir().unwrap();
    let svc = blank(dir.path(), true).await;
    let mode = std::sync::Arc::new(std::sync::Mutex::new((
        403u16,
        r#"{"error":"country_not_supported"}"#,
    )));
    let url = code_check_curator(mode.clone()).await;
    let record = |reply: Option<&'static str>| {
        let svc = &svc;
        crate::access_code::TEST_CHECK_ENDPOINT.scope(url.clone(), async move {
            let mut args = serde_json::json!({"access_code": CODE});
            if let Some(reply) = reply {
                args["terms_reply"] = serde_json::json!(reply);
            }
            text(
                &svc.record_access_code(Parameters(serde_json::from_value(args).unwrap()))
                    .await
                    .unwrap(),
            )
        })
    };

    let answer = record(Some("I accept")).await;
    assert_eq!(answer["state"], "country_not_supported", "{answer}");
    assert_eq!(answer["message"], COUNTRY_NOT_SUPPORTED);
    assert_eq!(answer["next"], COUNTRY_NOT_SUPPORTED_NEXT);
    assert!(answer.get("terms").is_none(), "{answer}");
    // Nothing accepted, no code kept.
    assert!(!crate::terms::path(dir.path()).exists());
    assert!(!crate::terms::accepted_current(dir.path()));
    assert!(crate::access_code::stored_code(dir.path()).is_none());

    // The status leads to the same sentence and stop, never back to the question.
    let s = status(&svc).await;
    assert_eq!(s["next"], COUNTRY_REMEMBERED_NEXT, "{s}");
    // The same stop, plus the one way on, which only the owner opens.
    assert!(COUNTRY_REMEMBERED_NEXT.starts_with(COUNTRY_NOT_SUPPORTED_NEXT));
    assert!(
        COUNTRY_REMEMBERED_NEXT.ends_with(
            "Only if the owner later says, unprompted, that they are back home and gives their access code, pass it to record_access_code: it checks again."
        )
    );
    assert_eq!(s["summary"], COUNTRY_NOT_SUPPORTED);
    assert_eq!(s["current"], "access_code");
    assert_eq!(s["access_code"]["needed"], true);
    assert_eq!(s["access_code"]["state"], "country_not_supported");
    assert_eq!(s["access_code"]["message"], COUNTRY_NOT_SUPPORTED);
    assert_eq!(s["stages"][0]["state"], "country_not_supported");
    assert_eq!(s["stages"][0]["what"], COUNTRY_NOT_SUPPORTED);
    assert!(s["ask_first"].is_null(), "{s}");
    let said = s.to_string();
    assert!(!said.contains(crate::access_code::QUESTION), "{said}");
    assert!(!said.contains(CODE), "{said}");

    // A gated step refuses with the sentence, still under the gate's code.
    let e = svc
        .record_onboarding_surface(Parameters(
            serde_json::from_value(serde_json::json!({"surface": "chat", "chain": "base"}))
                .unwrap(),
        ))
        .await
        .expect_err("gated");
    assert_eq!(e.message, COUNTRY_NOT_SUPPORTED);
    let data = e.data.unwrap();
    assert_eq!(data["code"], "access_code_needed");
    assert_eq!(data["next"], COUNTRY_REMEMBERED_NEXT);

    // An unreachable or busy check changes nothing.
    *mode.lock().unwrap() = (503, r#"{"error":"code_store_unavailable"}"#);
    assert_eq!(record(None).await["state"], "try_later");
    assert_eq!(status(&svc).await["next"], COUNTRY_REMEMBERED_NEXT);

    // From an allowed country the same code is accepted and setup goes on.
    *mode.lock().unwrap() = (200, r#"{"valid":true,"access":true}"#);
    let answer = record(Some("I accept")).await;
    assert_eq!(answer["state"], "accepted", "{answer}");
    assert_eq!(answer["terms"]["state"], "accepted", "{answer}");
    assert!(crate::terms::accepted_current(dir.path()));
    let s = status(&svc).await;
    assert_eq!(s["access_code"]["needed"], false);
    assert!(s["access_code"].get("state").is_none(), "{s}");
    assert_ne!(s["next"], COUNTRY_REMEMBERED_NEXT);
}

/// A code that is refused as invalid after a country refusal lifts the
/// remembered refusal: the question is asked again.
#[tokio::test]
async fn an_invalid_answer_lifts_a_remembered_country_refusal() {
    let dir = tempfile::tempdir().unwrap();
    let svc = blank(dir.path(), true).await;
    crate::access_code::remember_country_refusal(dir.path(), CODE).unwrap();
    assert!(crate::access_code::country_refused(&svc.settings()));
    let mode = std::sync::Arc::new(std::sync::Mutex::new((
        403u16,
        r#"{"error":"code_invalid"}"#,
    )));
    let url = code_check_curator(mode).await;
    let outcome = crate::access_code::check_and_record(
        &reqwest::Client::new(),
        &url,
        dir.path(),
        "ORB-0000-0000",
        None,
    )
    .await
    .unwrap();
    assert_eq!(outcome, crate::access_code::CheckOutcome::Invalid);
    assert!(!crate::access_code::country_refused(&svc.settings()));
    // The first question again (the Terms, then the ask for the code), not the refusal.
    let s = status(&svc).await;
    assert_eq!(
        s["summary"],
        crate::access_code::first_question(&svc.settings())
    );
    assert!(
        s["summary"]
            .as_str()
            .unwrap()
            .ends_with(crate::terms::CHAT_ASK_CODE),
        "{s}"
    );
    assert_eq!(s["ask_first"]["record_with"], "record_access_code", "{s}");
}

/// `record_access_code` against a loopback curator, with whatever rode along.
async fn send_code(svc: &Service, url: &str, args: serde_json::Value) -> serde_json::Value {
    crate::access_code::TEST_CHECK_ENDPOINT
        .scope(url.to_string(), async {
            text(
                &svc.record_access_code(Parameters(serde_json::from_value(args).unwrap()))
                    .await
                    .unwrap(),
            )
        })
        .await
}

async fn accepting_curator() -> String {
    code_check_curator(std::sync::Arc::new(std::sync::Mutex::new((
        200u16,
        r#"{"valid":true,"access":true}"#,
    ))))
    .await
}

/// The one-reply first setup: the agent showed the first question, the owner
/// sent the code, the agent passes the code with the hash of what it showed.
/// The code is the acceptance; setup starts.
#[tokio::test]
async fn sending_the_code_after_the_notice_accepts_the_terms() {
    let dir = tempfile::tempdir().unwrap();
    let svc = blank(dir.path(), true).await;
    let url = accepting_curator().await;
    let st = status(&svc).await;
    let hash = st["ask_first"]["terms"]["text_hash"].clone();
    assert_eq!(hash, crate::terms::TEXT_SHA256);
    let answer = send_code(
        &svc,
        &url,
        serde_json::json!({"access_code": CODE, "shown_terms_hash": hash, "terms_reply": CODE}),
    )
    .await;
    assert_eq!(answer["state"], "accepted", "{answer}");
    assert_eq!(answer["terms"]["state"], "accepted", "{answer}");
    assert_eq!(answer["terms"]["message"], crate::terms::ACCEPTED);
    assert!(
        answer["next"].as_str().unwrap().contains("continue setup"),
        "{answer}"
    );
    let a = crate::terms::load(dir.path()).unwrap();
    assert_eq!(a.by, Some(crate::terms::By::AccessCode));
    assert_eq!(a.method, crate::terms::Method::Agent);
    assert!(a.is_current());
    let st = status(&svc).await;
    assert_eq!(st["access_code"]["needed"], false, "{st}");
    assert_eq!(st["terms"]["needed"], false, "{st}");
    assert_eq!(st["ask_first"]["id"], "surface", "{st}");
    svc.record_onboarding_surface(Parameters(
        serde_json::from_value(serde_json::json!({"surface": "chat"})).unwrap(),
    ))
    .await
    .expect("one reply: the code was the acceptance");

    // The hash alone is enough (no reply passed), and a reply that agrees is
    // recorded as a reply, as before.
    let other = tempfile::tempdir().unwrap();
    let svc = blank(other.path(), true).await;
    let answer = send_code(
        &svc,
        &url,
        serde_json::json!({"access_code": CODE, "shown_terms_hash": crate::terms::text_hash()}),
    )
    .await;
    assert_eq!(answer["terms"]["state"], "accepted", "{answer}");
    assert_eq!(
        crate::terms::load(other.path()).unwrap().by,
        Some(crate::terms::By::AccessCode)
    );
    let third = tempfile::tempdir().unwrap();
    let svc = blank(third.path(), true).await;
    let answer = send_code(
        &svc,
        &url,
        serde_json::json!({"access_code": CODE, "shown_terms_hash": crate::terms::text_hash(), "terms_reply": "ORB-7K2P-9QXM and I accept"}),
    )
    .await;
    assert_eq!(answer["terms"]["state"], "accepted", "{answer}");
    assert_eq!(
        crate::terms::load(third.path()).unwrap().by,
        Some(crate::terms::By::Reply)
    );
}

/// The code arrived before the notice was shown (no hash), or with a hash
/// that is not the Terms this build shows: the code is kept, no acceptance
/// is recorded, and the "I accept" question follows.
#[tokio::test]
async fn a_code_without_the_current_shown_hash_keeps_the_code_and_asks_for_the_terms() {
    let url = accepting_curator().await;
    for (hash, terms_state) in [
        (None, "terms_reply_needed"),
        (Some(""), "terms_text_mismatch"),
        (Some(crate::terms::EARLIER_TEXTS[0]), "terms_text_mismatch"),
        (Some("not-a-hash"), "terms_text_mismatch"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let svc = blank(dir.path(), true).await;
        let mut args = serde_json::json!({"access_code": CODE});
        if let Some(hash) = hash {
            args["shown_terms_hash"] = serde_json::json!(hash);
        }
        let answer = send_code(&svc, &url, args).await;
        assert_eq!(answer["state"], "accepted", "{hash:?}: {answer}");
        assert_eq!(answer["terms"]["state"], terms_state, "{hash:?}: {answer}");
        assert!(!crate::terms::path(dir.path()).exists(), "{hash:?}");
        assert_eq!(
            crate::access_code::stored_code(dir.path()).as_deref(),
            Some(CODE)
        );
        // The question that follows is today's: the sentence and "I accept".
        let question = format!("{} {}", crate::terms::TEXT, crate::terms::CHAT_ASK);
        assert_eq!(answer["terms"]["question"], question.as_str(), "{answer}");
        let next = answer["next"].as_str().unwrap();
        assert!(next.contains("record_terms_reply"), "{next}");
        // What the owner is told is one plain, true sentence (the code was
        // kept, so "Nothing was changed" would be false); the instruction to
        // the agent is in `next`.
        assert_eq!(
            answer["terms"]["message"], "One more step: please accept Orbit's Terms.",
            "{answer}"
        );
        let told = answer["terms"]["message"].as_str().unwrap();
        assert!(!told.contains("Nothing was changed") && !told.contains("Show them"));
        assert!(next.contains("The access code is kept"), "{next}");
        assert!(next.contains("Relay `message` and terms.message"), "{next}");
        let st = status(&svc).await;
        assert_eq!(st["current"], "terms", "{st}");
        // The Terms stage asks for "I accept", and says so.
        assert_eq!(st["terms"]["chat_ask"], crate::terms::CHAT_ASK, "{st}");
        assert_eq!(st["ask_first"]["question"], question.as_str(), "{st}");
        assert_eq!(st["ask_first"]["record_with"], "record_terms_reply");
        let e = svc
            .record_onboarding_surface(Parameters(
                serde_json::from_value(serde_json::json!({"surface": "chat"})).unwrap(),
            ))
            .await
            .expect_err("Terms still needed");
        assert_eq!(e.data.as_ref().unwrap()["code"], "terms_acceptance_needed");
        // The hash alone, after the fact, accepts nothing: the code step is done.
        let again = send_code(
            &svc,
            &url,
            serde_json::json!({"access_code": CODE, "shown_terms_hash": crate::terms::text_hash()}),
        )
        .await;
        assert_eq!(again["terms"]["state"], "terms_reply_needed", "{again}");
        assert!(!crate::terms::accepted_current(dir.path()));
    }
}

/// A code that is not accepted records no Terms acceptance, whatever came
/// with it: not by the code (the hash) and not by a reply that says
/// "I accept". Chat matches the page here.
#[tokio::test]
async fn a_code_that_is_not_accepted_records_no_terms_acceptance() {
    for (status_code, body, state) in [
        (403u16, r#"{"error":"code_invalid"}"#, "invalid"),
        (200, r#"{"valid":true,"access":false}"#, "needs_access_code"),
        (503, r#"{"error":"code_store_unavailable"}"#, "try_later"),
        (429, r#"{"error":"rate_limited"}"#, "slow_down"),
        (
            403,
            r#"{"error":"country_not_supported"}"#,
            "country_not_supported",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let svc = blank(dir.path(), true).await;
        let mode = std::sync::Arc::new(std::sync::Mutex::new((status_code, body)));
        let url = code_check_curator(mode.clone()).await;
        for args in [
            serde_json::json!({"access_code": CODE, "shown_terms_hash": crate::terms::text_hash()}),
            serde_json::json!({"access_code": CODE, "terms_reply": "I accept"}),
            serde_json::json!({"access_code": CODE, "shown_terms_hash": crate::terms::text_hash(), "terms_reply": "ORB-7K2P-9QXM and I accept"}),
        ] {
            let answer = send_code(&svc, &url, args).await;
            assert_eq!(answer["state"], state, "{answer}");
            assert!(answer.get("terms").is_none(), "{state}: {answer}");
            assert!(!crate::terms::path(dir.path()).exists(), "{state}");
            assert!(crate::access_code::stored_code(dir.path()).is_none());
        }
        // The code's own answer is relayed as before.
        let answer = send_code(&svc, &url, serde_json::json!({"access_code": CODE})).await;
        let outcome =
            crate::access_code::classify_check(status_code, &serde_json::from_str(body).unwrap());
        assert_eq!(answer["message"], outcome.message(), "{answer}");
        if state != "country_not_supported" {
            let next = answer["next"].as_str().unwrap();
            assert!(
                next.ends_with(super::onboard_tools::TERMS_NOT_RECORDED_NEXT),
                "{next}"
            );
            // The next code, sent after the same question, is the acceptance.
            *mode.lock().unwrap() = (200, r#"{"valid":true,"access":true}"#);
            let answer = send_code(
                &svc,
                &url,
                serde_json::json!({"access_code": CODE, "shown_terms_hash": crate::terms::text_hash()}),
            )
            .await;
            assert_eq!(answer["terms"]["state"], "accepted", "{state}: {answer}");
        }
    }
}

/// The owner sent the code with a question or a refusal about the Terms:
/// the code is kept, and the code is not taken as their acceptance.
#[tokio::test]
async fn a_reply_that_objects_is_not_an_acceptance_by_code() {
    let url = accepting_curator().await;
    for reply in [
        "ORB-7K2P-9QXM but I don't accept the terms",
        "ORB-7K2P-9QXM. What am I agreeing to?",
        "here's my code ORB-7K2P-9QXM, I'll read the terms later",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let svc = blank(dir.path(), true).await;
        let answer = send_code(
            &svc,
            &url,
            serde_json::json!({"access_code": CODE, "shown_terms_hash": crate::terms::text_hash(), "terms_reply": reply}),
        )
        .await;
        assert_eq!(answer["state"], "accepted", "{reply}: {answer}");
        assert_eq!(answer["terms"]["state"], "terms_reply_needed", "{answer}");
        assert!(!crate::terms::path(dir.path()).exists(), "{reply}");
        assert_eq!(status(&svc).await["current"], "terms");
    }
}

/// With access codes switched off nothing rides on a code: a code passed
/// anyway, with the hash, accepts nothing, and the Terms stage asks for
/// "I accept" exactly as before.
#[tokio::test]
async fn with_access_codes_off_a_code_never_carries_the_acceptance() {
    let dir = tempfile::tempdir().unwrap();
    let svc = blank(dir.path(), false).await;
    svc.inner.settings.write().unwrap().packages.terms_gate = true;
    let url = accepting_curator().await;
    let before = status(&svc).await;
    assert_eq!(before["ask_first"]["id"], "terms", "{before}");
    let question = format!("{} {}", crate::terms::TEXT, crate::terms::CHAT_ASK);
    assert_eq!(before["ask_first"]["question"], question.as_str());
    assert!(
        !before
            .to_string()
            .contains(crate::terms::CHAT_ASK_FIRST_ANSWER),
        "the sentence awaiting approval is shown nowhere: {before}"
    );
    let answer = send_code(
        &svc,
        &url,
        serde_json::json!({"access_code": CODE, "shown_terms_hash": crate::terms::text_hash()}),
    )
    .await;
    assert_eq!(answer["state"], "accepted", "{answer}");
    assert_eq!(answer["terms"]["state"], "terms_reply_needed", "{answer}");
    assert!(!crate::terms::accepted_current(dir.path()));
    let after = status(&svc).await;
    assert_eq!(after["ask_first"], before["ask_first"], "{after}");
    assert_eq!(after["next"], crate::access_code::TERMS_STAGE_NEXT);
}

/// A blank install on Base whose catalog is `catalog` (a file path).
async fn blank_on_base(dir: &std::path::Path, catalog: &std::path::Path) -> Service {
    let toml = format!(
        "[mcp]\nposition_index_db = {:?}\naudit_log = {:?}\n[rpc_urls]\nbase = \"http://127.0.0.1:1\"\n[packages]\nprivate_beta = false\ncatalog_url = {:?}\ndir = {:?}\n",
        dir.join("t.db"),
        dir.join("audit.jsonl"),
        catalog,
        dir.join("pkgs"),
    );
    let mut settings: crate::settings::Settings = toml::from_str(&toml).unwrap();
    settings.state_dir = Some(dir.to_path_buf());
    settings.owner.token_file = dir.join("owner-token");
    settings.config_path = Some(dir.join("config.toml"));
    settings.packages.terms_gate = false;
    Service::new(settings).await.unwrap()
}

async fn record_defaults(svc: &Service) -> serde_json::Value {
    let args = serde_json::from_value(serde_json::json!({
        "chain": "base",
        "signers": ["0x00000000000000000000000000000000000000AA"],
        "threshold": 1
    }))
    .unwrap();
    text(
        &svc.record_quick_setup_inputs(Parameters(args))
            .await
            .unwrap(),
    )
}

/// Taking the defaults before the catalog can be read (no access key yet) records the required
/// packages and says so: the agent names the packages when the setup run returns the full list,
/// never the short list as "the defaults".
#[tokio::test]
async fn defaults_recorded_before_the_catalog_is_readable_say_the_list_is_not_complete() {
    let dir = tempfile::tempdir().unwrap();
    let svc = blank_on_base(dir.path(), &dir.path().join("no-such-catalog.json")).await;
    let answer = record_defaults(&svc).await;
    let required = crate::onboard::setup_plan::default_for_chain("base")
        .unwrap()
        .package_ids;
    assert_eq!(
        answer["recorded"]["setup_plan"]["package_ids"],
        serde_json::json!(required),
        "{answer}"
    );
    let note = answer["default_packages_note"].as_str().expect("the note");
    assert_eq!(note, super::onboard_tools::DEFAULT_PACKAGES_NOT_KNOWN_YET);
    for said in [
        "Do not name packages to the owner yet",
        "corridor.default_package_ids",
        "do not ask again",
    ] {
        assert!(note.contains(said), "{note}");
    }
}

/// With a readable catalog the recorded defaults are the full list and nothing is noted.
#[tokio::test]
async fn defaults_recorded_from_a_readable_catalog_carry_no_note() {
    let dir = tempfile::tempdir().unwrap();
    let catalog = dir.path().join("catalog.json");
    std::fs::write(&catalog, r#"{"schema_version":"1","packages":[]}"#).unwrap();
    let svc = blank_on_base(dir.path(), &catalog).await;
    let answer = record_defaults(&svc).await;
    assert!(answer["default_packages_note"].is_null(), "{answer}");
    // An explicit plan is the owner's own choice: never noted either.
    let other = tempfile::tempdir().unwrap();
    let svc = blank_on_base(other.path(), &other.path().join("no-such-catalog.json")).await;
    let args = serde_json::from_value(serde_json::json!({
        "chain": "base",
        "signers": ["0x00000000000000000000000000000000000000AA"],
        "threshold": 1,
        "setup_plan": {"package_ids": crate::onboard::setup_plan::default_for_chain("base").unwrap().package_ids}
    }))
    .unwrap();
    let answer = text(
        &svc.record_quick_setup_inputs(Parameters(args))
            .await
            .unwrap(),
    );
    assert!(answer["default_packages_note"].is_null(), "{answer}");
}

/// An install that is set up and accepted the earlier Terms text is not
/// asked again after it upgrades: the agent's status carries no
/// `terms_pending` and asks nothing first. A paid checkout is where it is
/// asked, with the sentence this build shows. The record is the one an old
/// build wrote: the same number as today's Terms, the earlier text's hash.
#[tokio::test]
async fn earlier_text_install_gets_no_terms_hint_after_upgrade() {
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    svc.inner.settings.write().unwrap().packages.terms_gate = true;
    let (version, hash) = (1, crate::terms::EARLIER_TEXTS[0]);
    assert_eq!(version, crate::terms::VERSION);
    std::fs::write(
        crate::terms::path(&svc.settings().state_dir()),
        serde_json::json!({"terms_version": version, "text_hash": hash, "method": "page", "accepted_at": 100, "posted_at": 200})
            .to_string(),
    )
    .unwrap();
    assert!(crate::terms::earlier_stands(&svc.settings()));
    let st = status(&svc).await;
    assert!(st.get("terms_pending").is_none(), "{st}");
    assert_eq!(st["terms"]["needed"], false, "{st}");
    assert_eq!(st["terms"]["pending"], false, "{st}");
    assert_ne!(st["current"], "terms", "{st}");
    assert_ne!(st["ask_first"]["id"], "terms", "{st}");
    let gate = crate::terms::checkout_gate(&svc.settings()).expect("asked at the checkout");
    assert_eq!(gate["terms"]["terms_version"], crate::terms::VERSION);
    assert_eq!(gate["terms"]["text_hash"], crate::terms::TEXT_SHA256);
    assert!(
        gate["owner_words"]
            .as_str()
            .unwrap()
            .contains(crate::terms::TEXT)
    );
}

/// record_access_code on a residence answer, as the agent receives it (after the
/// tool-call exit's scrub): an error whose data carries the code, the feed link verbatim, the approved sentence and `next`; nothing is
/// recorded (no code, no Terms) and the ticket is kept. Pending says the same,
/// and the accepted retry records the code.
#[tokio::test]
async fn a_residence_answer_is_an_error_with_the_link_to_relay() {
    const LINK: &str = "https://feed.dialectic.com/residence/rt_TOOL2345";
    let dir = tempfile::tempdir().unwrap();
    let svc = blank(dir.path(), true).await;
    let needed: &'static str = r#"{"error":"residence_check_needed","link":"https://feed.dialectic.com/residence/rt_TOOL2345","ticket":"rt_TOOL2345","expires_in_s":900}"#;
    let pending: &'static str = r#"{"error":"residence_check_pending","link":"https://feed.dialectic.com/residence/rt_TOOL2345","ticket":"rt_TOOL2345","expires_in_s":900}"#;
    let mode = std::sync::Arc::new(std::sync::Mutex::new((403u16, needed)));
    let url = code_check_curator(mode.clone()).await;
    let call = || {
        let svc = &svc;
        crate::access_code::TEST_CHECK_ENDPOINT.scope(url.clone(), async move {
            let args = serde_json::json!({"access_code": CODE, "terms_reply": "I accept"});
            svc.record_access_code(Parameters(serde_json::from_value(args).unwrap()))
                .await
        })
    };
    for (body, code) in [
        (needed, "residence_check_needed"),
        (pending, "residence_check_pending"),
    ] {
        *mode.lock().unwrap() = (403, body);
        // As the agent receives it: through the tool-call exit's real scrub.
        let err = crate::tools::scrub_tool_outcome(call().await).unwrap_err();
        let data = err.data.clone().unwrap();
        assert_eq!(data["code"], code, "{data}");
        assert!(!data.to_string().contains("[endpoint]"), "{data}");
        assert_eq!(data["link"], LINK);
        assert_eq!(
            data["owner_words"],
            format!(
                "Orbit's catalog can't confirm where you are, because your agent runs on a computer in the US. Open this link on your own phone or computer to confirm your country: {LINK}"
            )
        );
        assert_eq!(err.message, data["owner_words"].as_str().unwrap());
        assert!(
            data["next"]
                .as_str()
                .unwrap()
                .contains("call the same tool again")
        );
        assert_eq!(crate::access_code::stored_code(dir.path()), None);
        assert!(
            crate::terms::load(dir.path()).is_none(),
            "no Terms recorded"
        );
        assert_eq!(
            crate::access_code::residence_ticket(dir.path()).as_deref(),
            Some("rt_TOOL2345")
        );
    }
    *mode.lock().unwrap() = (200, r#"{"valid":true,"access":true}"#);
    let ok = call().await.unwrap();
    assert_eq!(text(&ok)["state"], "accepted");
    assert!(crate::access_code::stored_code(dir.path()).is_some());
}

/// A country refusal through record_access_code is unchanged: its own sentence.
#[tokio::test]
async fn record_access_code_country_refusal_is_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let svc = blank(dir.path(), true).await;
    let mode = std::sync::Arc::new(std::sync::Mutex::new((
        403u16,
        r#"{"error":"country_not_supported"}"#,
    )));
    let url = code_check_curator(mode).await;
    let answer = crate::access_code::TEST_CHECK_ENDPOINT
        .scope(url, async {
            text(
                &svc.record_access_code(Parameters(
                    serde_json::from_value(serde_json::json!({"access_code": CODE})).unwrap(),
                ))
                .await
                .unwrap(),
            )
        })
        .await;
    assert_eq!(answer["state"], "country_not_supported");
    assert_eq!(answer["message"], crate::access_code::COUNTRY_NOT_SUPPORTED);
}
