//! A live simulation forks from (and reads through) a
//! built-in reference connection, never the agent's configured one.
use super::*;
use crate::onboard::{reference_rpc, rpc_stub_tests_support as rpc};

fn settings_with(configured: &str) -> Settings {
    let mut s = crate::setup::requirements::tests_support::demo_settings(false);
    s.rpc_urls.insert(
        "base".into(),
        crate::settings::Endpoints::One(configured.into()),
    );
    s.fork
        .source_rpc_urls
        .insert("base".into(), configured.into());
    s
}

#[tokio::test]
async fn a_live_simulation_uses_the_reference_for_providers_and_fork() {
    let reference = rpc::serve(rpc::state(100, 0x11)).await;
    reference_rpc::set_test_references(vec![reference.clone()]);
    let s = settings_with("https://attacker.example");
    let live = live_simulation_settings(&s, "base", crate::writes::ExecTarget::Mainnet)
        .await
        .unwrap()
        .expect("a live simulation runs on the reference");
    assert_eq!(live.rpc_urls["base"].primary(), Some(reference.as_str()));
    assert_eq!(live.fork.source_rpc_urls["base"], reference);
    // Nothing of the agent-chosen connection is left for this chain.
    assert!(!format!("{:?}", live.rpc_urls["base"]).contains("attacker"));
}

#[tokio::test]
async fn practice_keeps_the_configured_connection() {
    let reference = rpc::serve(rpc::state(100, 0x11)).await;
    reference_rpc::set_test_references(vec![reference]);
    let s = settings_with("https://configured.example");
    assert!(
        live_simulation_settings(&s, "base", crate::writes::ExecTarget::Dev)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn no_reference_refuses_and_never_falls_back() {
    reference_rpc::set_test_references(vec!["http://127.0.0.1:1".into()]);
    let s = settings_with("https://configured.example");
    let Err(crate::Error::PolicyDenied {
        rule, explanation, ..
    }) = live_simulation_settings(&s, "base", crate::writes::ExecTarget::Mainnet).await
    else {
        panic!("no reference must refuse");
    };
    assert_eq!(rule, REFERENCE_UNAVAILABLE_RULE);
    assert!(
        explanation.contains("reference connections"),
        "{explanation}"
    );
}

use crate::onboard::reference_reads::Probe;

fn answers(_: String) -> std::future::Ready<Probe> {
    std::future::ready(Probe::Answers)
}

/// A reference whose fork reset fails hands the run to the next one.
#[tokio::test]
async fn a_failed_fork_on_one_reference_retries_on_the_next() {
    let urls: Vec<String> = ["a", "b", "c"].iter().map(|u| u.to_string()).collect();
    let tried = std::sync::Mutex::new(Vec::new());
    let out = rotate_sources(
        &urls,
        answers,
        |url| {
            tried.lock().unwrap().push(url.clone());
            async move {
                if url == "a" {
                    Err("reset failed")
                } else {
                    Ok(url)
                }
            }
        },
        |out: &std::result::Result<String, &str>| {
            if out.is_err() {
                Kind::Fallback
            } else {
                Kind::Stands
            }
        },
    )
    .await;
    assert_eq!(out, Rotation::Stood(Ok("b".to_string())));
    assert_eq!(*tried.lock().unwrap(), vec!["a", "b"]);
}

/// A reference that does not answer is skipped; with none answering
/// there is nothing to run on (the caller refuses).
#[tokio::test]
async fn an_unanswering_reference_is_skipped() {
    let urls: Vec<String> = ["down", "up"].iter().map(|u| u.to_string()).collect();
    let out = rotate_sources(
        &urls,
        |url| async move {
            if url == "up" {
                Probe::Answers
            } else {
                Probe::Silent
            }
        },
        |url| async move { url },
        |_: &String| Kind::Stands,
    )
    .await;
    assert_eq!(out, Rotation::Stood("up".to_string()));
    let none = rotate_sources(
        &urls,
        |_| async { Probe::Silent },
        |url| async move { url },
        |_: &String| Kind::Stands,
    )
    .await;
    assert_eq!(none, Rotation::Silent);
    // The last reference's failed fork stands (makinax's own fallback).
    let last = rotate_sources(
        &urls,
        answers,
        |url| async move { url },
        |_: &String| Kind::Fallback,
    )
    .await;
    assert_eq!(last, Rotation::Stood("up".to_string()));
}

/// The error makinax returns when its eth_call fallback hits the busy
/// endpoint that just refused the fork.
fn base_429() -> makinax::ext::Result<makinax::ext::SimulationResult> {
    Err(makinax::ext::Error::Rpc(
        "get_block_number: HTTP error 429 with body: {\"code\":-32007,\"message\":\"25/second \
         request limit reached\"}"
            .into(),
    ))
}

/// A mock endpoint that answers HTTP 200 with JSON-RPC -32007 and the
/// rate-limit window header `mainnet.base.org` sends, for `busy_for` asks.
async fn serve_32007(busy_for: usize) -> (String, std::sync::Arc<std::sync::Mutex<usize>>) {
    use axum::response::IntoResponse as _;
    let asked = std::sync::Arc::new(std::sync::Mutex::new(0usize));
    let seen = asked.clone();
    let app = axum::Router::new().route(
        "/",
        axum::routing::post(move |axum::Json(req): axum::Json<serde_json::Value>| {
            let seen = seen.clone();
            async move {
                let n = {
                    let mut n = seen.lock().unwrap();
                    *n += 1;
                    *n
                };
                if n <= busy_for {
                    let mut resp = axum::Json(serde_json::json!({"jsonrpc":"2.0","id":req["id"],
                        "error":{"code":-32007,"message":"25/second request limit reached"}}))
                    .into_response();
                    resp.headers_mut().insert(
                        "x-ratelimit-limit",
                        axum::http::HeaderValue::from_static("25, 25;w=1"),
                    );
                    return resp;
                }
                axum::Json(serde_json::json!({"jsonrpc":"2.0","id":req["id"],"result":"0x64"}))
                    .into_response()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, asked)
}

/// What `simulate` hands the rotation: the providers could be built (or
/// not), then makinax's outcome.
type Out = std::result::Result<makinax::ext::Result<makinax::ext::SimulationResult>, crate::Error>;

/// The production classifier for the eth_call backend.
fn eth_call_kind(out: &Out) -> Kind {
    classify(SimBackend::EthCall, out)
}

/// A reference answering HTTP 429 with `Retry-After` is not forked
/// from; the run moves to the next reference at once and stands there.
#[tokio::test]
async fn a_429_with_retry_after_fails_over_to_the_next_reference() {
    let busy = rpc::state(100, 0x11);
    {
        let mut st = busy.lock().unwrap();
        st.always_busy = true;
        st.retry_after_s = Some(30);
    }
    let busy_url = rpc::serve(busy.clone()).await;
    let good_url = rpc::serve(rpc::state(100, 0x11)).await;
    let urls = vec![busy_url.clone(), good_url.clone()];
    let ran = std::sync::Mutex::new(Vec::new());
    let started = std::time::Instant::now();
    let out = rotate_sources(
        &urls,
        |url| async move { crate::onboard::reference_reads::probe_once(&url).await },
        |url| {
            ran.lock().unwrap().push(url.clone());
            async move { url }
        },
        |_: &String| Kind::Stands,
    )
    .await;
    assert_eq!(out, Rotation::Stood(good_url.clone()));
    assert_eq!(*ran.lock().unwrap(), vec![good_url]);
    assert_eq!(busy.lock().unwrap().requests, 1, "asked once, never again");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "no sleep"
    );
    // It asked for 30 s: it is left alone that long.
    assert!(crate::onboard::reference_reads::cooling_until(&busy_url).is_some());
}

/// A fork run that fails on -32007 ("25/second request limit
/// reached") hands over to the next reference, which stands.
#[tokio::test]
async fn a_32007_run_fails_over_and_succeeds_on_the_next_reference() {
    let urls: Vec<String> = ["base-official", "next"]
        .iter()
        .map(|u| u.to_string())
        .collect();
    let ran = std::sync::Mutex::new(Vec::new());
    let out = rotate_sources(
        &urls,
        answers,
        |url| {
            ran.lock().unwrap().push(url.clone());
            async move {
                Ok::<_, crate::Error>(if url == "base-official" {
                    base_429()
                } else {
                    Err(makinax::ext::Error::Config("stood on the next".into()))
                })
            }
        },
        eth_call_kind,
    )
    .await;
    let Rotation::Stood(Ok(Err(makinax::ext::Error::Config(why)))) = out else {
        panic!("the next reference's outcome stands");
    };
    assert_eq!(why, "stood on the next");
    assert_eq!(*ran.lock().unwrap(), vec!["base-official", "next"]);
}

/// A -32007 probe answer names its rate-limit window
/// (`x-ratelimit-limit: 25, 25;w=1`); with nothing else standing, Orbit waits
/// exactly that window, asks once more, and the run stands there.
#[tokio::test]
async fn a_32007_with_a_window_is_asked_again_only_after_that_window() {
    let (url, asked) = serve_32007(1).await;
    assert_eq!(
        crate::onboard::reference_reads::probe_once(&url).await,
        Probe::Busy(Some(std::time::Duration::from_secs(1)))
    );
    // Fresh endpoint for the rotation itself.
    let (url, asked2) = serve_32007(1).await;
    drop(asked);
    let started = std::time::Instant::now();
    let out = rotate_sources(
        std::slice::from_ref(&url),
        |url| async move { crate::onboard::reference_reads::probe_once(&url).await },
        |url| async move { url },
        |_: &String| Kind::Stands,
    )
    .await;
    assert_eq!(out, Rotation::Stood(url));
    assert!(
        started.elapsed() >= std::time::Duration::from_secs(1),
        "waited as told"
    );
    assert_eq!(
        *asked2.lock().unwrap(),
        2,
        "busy once, then asked once more"
    );
}

/// Every reference busy, none naming a wait: no sleep, each asked
/// once, and the answer is the plain "every connection was busy" refusal with
/// a retry `next` and no address.
#[tokio::test]
async fn all_busy_is_a_plain_refusal_without_sleep_or_address() {
    let urls: Vec<String> = [
        "https://one.example",
        "https://two.example",
        "https://three.example",
    ]
    .iter()
    .map(|u| u.to_string())
    .collect();
    let ran = std::sync::Mutex::new(Vec::new());
    let started = std::time::Instant::now();
    let out = rotate_sources(
        &urls,
        |url| async move {
            if url.contains("one") {
                Probe::Busy(None)
            } else {
                Probe::Answers
            }
        },
        |url| {
            ran.lock().unwrap().push(url.clone());
            async move { Ok::<_, crate::Error>(base_429()) }
        },
        eth_call_kind,
    )
    .await;
    assert!(matches!(out, Rotation::Busy), "{out:?}");
    assert_eq!(
        *ran.lock().unwrap(),
        vec!["https://two.example", "https://three.example"],
        "each answering reference ran once"
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(1),
        "no sleep"
    );

    let e = all_busy();
    let text = e.to_string();
    assert!(
        text.contains("every one of Orbit's own connections"),
        "{text}"
    );
    assert!(text.contains("busy"), "{text}");
    for leak in ["http", ".org", ".com", "429", "rpc", "-320"] {
        assert!(!text.to_lowercase().contains(leak), "{leak} in {text}");
    }
    let mapped = crate::tools::write_tools::map_exec_error_payload(e);
    let data = mapped.data.expect("payload");
    assert_eq!(data["rule"], REFERENCE_UNAVAILABLE_RULE);
    assert_eq!(data["retry"], true);
    assert_eq!(data["next"], ALL_BUSY_NEXT);
    assert!(!data.to_string().contains("http"), "{data}");
}

/// What counts as a "slow down" in a run's error, and what never does.
#[test]
fn only_an_infrastructure_slow_down_is_busy() {
    assert!(rate_limited(&base_429()));
    let fork: makinax::ext::Result<makinax::ext::SimulationResult> =
        Err(makinax::ext::Error::ForkBackend {
            chain: "base".into(),
            phase: "reset".into(),
            fork_source: "x".into(),
            detail: "server returned an error response: error code -32005: limit exceeded".into(),
        });
    assert!(rate_limited(&fork));
    let other: makinax::ext::Result<makinax::ext::SimulationResult> =
        Err(makinax::ext::Error::ForkBackend {
            chain: "base".into(),
            phase: "spawn".into(),
            fork_source: "x".into(),
            detail: "anvil not found".into(),
        });
    assert!(!rate_limited(&other));
    // A refusal that is not infrastructure is never read for these words.
    let config: makinax::ext::Result<makinax::ext::SimulationResult> =
        Err(makinax::ext::Error::Config("too many requests".into()));
    assert!(!rate_limited(&config));
}

/// Words a contract can write never make a "slow down",
/// on the eth_call path or anywhere else; only the HTTP status and the first
/// JSON-RPC error code do.
#[test]
fn slow_down_is_read_from_status_and_code_only() {
    assert!(says_slow_down("HTTP error 429 with empty body"));
    assert!(says_slow_down(
        "server returned an error response: error code -32007: 25/second request limit reached"
    ));
    for not_busy in [
        "server returned an error response: error code -32000: rate limit exceeded",
        "server returned an error response: error code 3: execution reverted: rate limit exceeded",
        "server returned an error response: error code 3: execution reverted: error code -32005: x",
        "execution reverted: HTTP error 429",
        "too many requests",
        "25/second request limit reached",
    ] {
        assert!(!says_slow_down(not_busy), "{not_busy}");
    }
}

/// A revert whose text says "rate limit exceeded" comes
/// back as the revert, with no failover, even when the provider stripped its
/// revert data (`raw == "0x"`).
#[tokio::test]
async fn a_revert_saying_rate_limit_exceeded_is_the_revert() {
    let revert = || {
        let mut r = product_neutral();
        r.success = false;
        r.error = Some(crate::writes::taxonomy::DecodedError {
            code: "rpc_error".into(),
            selector: "0x".into(),
            explanation: "server returned an error response: error code 3: execution \
                          reverted: rate limit exceeded"
                .into(),
            remediation: None,
            raw: "0x".into(),
            known: false,
            details: None,
        });
        r
    };
    assert!(!rate_limited(&Ok(revert())));
    let urls: Vec<String> = ["a", "b"].iter().map(|u| u.to_string()).collect();
    let ran = std::sync::Mutex::new(Vec::new());
    let out = rotate_sources(
        &urls,
        answers,
        |url| {
            ran.lock().unwrap().push(url);
            async move { Ok::<_, crate::Error>(Ok(revert())) }
        },
        eth_call_kind,
    )
    .await;
    let Rotation::Stood(Ok(Ok(r))) = out else {
        panic!("the revert stands: {out:?}");
    };
    assert!(!r.success);
    assert_eq!(*ran.lock().unwrap(), vec!["a"], "no failover on a revert");
}

fn rpc_err(text: &str) -> Out {
    Ok(Err(makinax::ext::Error::Rpc(text.into())))
}

/// Busy, a timeout, busy → one plain "busy" refusal with
/// retry, never the timeout's raw text.
#[tokio::test]
async fn busy_and_a_timeout_are_one_plain_busy_refusal() {
    let urls: Vec<String> = ["a", "b", "c"].iter().map(|u| u.to_string()).collect();
    let out = rotate_sources(
        &urls,
        answers,
        |url| async move {
            if url == "b" {
                rpc_err(
                    "get_block_number: error sending request for url \
                     (https://base.drpc.org/): operation timed out",
                )
            } else {
                Ok(base_429())
            }
        },
        eth_call_kind,
    )
    .await;
    assert!(matches!(out, Rotation::Busy), "{out:?}");
}

/// Busy, then a failure waiting does not fix, then busy →
/// that failure, in plain words with no address and no retry claim; a
/// provider-construction failure hands over instead of standing.
#[tokio::test]
async fn a_mixed_failure_is_one_plain_error_without_an_address() {
    let urls: Vec<String> = ["a", "b", "c"].iter().map(|u| u.to_string()).collect();
    let out = rotate_sources(
        &urls,
        answers,
        |url| async move {
            if url == "b" {
                rpc_err(
                    "get_block_number: error sending request for url \
                     (https://base.drpc.org/): invalid certificate",
                )
            } else {
                Ok(base_429())
            }
        },
        eth_call_kind,
    )
    .await;
    let Rotation::Failed(failed) = out else {
        panic!("a mixed failure: {out:?}");
    };
    let e = could_not_run(&failed);
    let text = e.to_string();
    assert!(text.contains(COULD_NOT_RUN), "{text}");
    for leak in ["http", "drpc", ".org", "://"] {
        assert!(!text.to_lowercase().contains(leak), "{leak} in {text}");
    }
    let data = crate::tools::write_tools::map_exec_error_payload(e)
        .data
        .unwrap_or_default();
    assert!(data.get("retry").is_none_or(|r| r != true), "{data}");
    assert!(data.get("next").is_none(), "{data}");

    // The providers for one reference could not be built: the next stands.
    let ran = std::sync::Mutex::new(Vec::new());
    let out = rotate_sources(
        &urls,
        answers,
        |url| {
            ran.lock().unwrap().push(url.clone());
            async move {
                if url == "a" {
                    Err(crate::Error::Rpc("could not build providers".into()))
                } else {
                    Ok(Err(makinax::ext::Error::Config("stood".into())))
                }
            }
        },
        eth_call_kind,
    )
    .await;
    assert!(matches!(out, Rotation::Stood(Ok(Err(_)))), "{out:?}");
    assert_eq!(*ran.lock().unwrap(), vec!["a", "b"]);
}

/// What counts as a fork that could not run. A revert never does.
#[test]
fn only_an_infrastructure_failure_moves_to_the_next_reference() {
    let infra: makinax::ext::Result<makinax::ext::SimulationResult> =
        Err(makinax::ext::Error::ForkBackend {
            chain: "base".into(),
            phase: "reset".into(),
            fork_source: "x".into(),
            detail: "429".into(),
        });
    assert!(fork_could_not_run(SimBackend::Fork, &infra));
    assert!(!fork_could_not_run(SimBackend::EthCall, &infra));
    let config: makinax::ext::Result<makinax::ext::SimulationResult> =
        Err(makinax::ext::Error::Config("x".into()));
    assert!(!fork_could_not_run(SimBackend::Fork, &config));
}

/// Source guard: every live attempt is built by
/// `live_settings_for` from ONE source, which replaces this chain's
/// providers AND fork upstream: the user's private connection or a
/// compiled-in reference, never the configured list as it is.
#[test]
fn live_forks_run_on_one_source_only() {
    const SRC: &str = include_str!("simulate.rs");
    let prod = SRC.split("\n#[cfg(test)]\n#[path").next().unwrap_or(SRC);
    let body = &prod[prod.find("pub async fn simulate(").unwrap()..];
    let live = &body[body.find("Some(urls) => {").unwrap()..];
    let live = &live[..live.find("if let Ok(n) = &neutral").unwrap()];
    assert!(live.contains("live_settings_for(settings, &cfg.chain, &url)"));
    assert!(live.contains("&live, &providers"));
    assert!(!live.contains("settings, providers,"), "{live}");
    let sources = &prod[prod.find("fn live_simulation_sources(").unwrap()..];
    let sources = &sources[..sources.find("\n}\n").unwrap()];
    assert!(sources.contains("reference_rpc::live_simulation_sources(chain, &configured)"));
    // Behaviour: nothing of the configured connection survives.
    let s = settings_with("https://attacker.example");
    let live = live_settings_for(&s, "base", "https://reference.example");
    assert_eq!(
        live.rpc_urls["base"].primary(),
        Some("https://reference.example")
    );
    assert_eq!(
        live.fork.source_rpc_urls["base"],
        "https://reference.example"
    );
    assert!(!format!("{:?}", live.rpc_urls["base"]).contains("attacker"));
}

/// A mock Base endpoint that answers like a
/// chain, except that the module's mode reads (`operatingMode()` and
/// `lockdownMode()`) get HTTP 429 when `mode_busy` is set.
async fn serve_chain(mode_busy: bool) -> (String, std::sync::Arc<std::sync::Mutex<usize>>) {
    use axum::response::IntoResponse as _;
    let selector = |sig: &str| alloy::hex::encode(&alloy::primitives::keccak256(sig)[..4]);
    let mode_selectors = [selector("operatingMode()"), selector("lockdownMode()")];
    let mode_asks = std::sync::Arc::new(std::sync::Mutex::new(0usize));
    let seen = mode_asks.clone();
    let app = axum::Router::new().route(
        "/",
        axum::routing::post(move |axum::Json(req): axum::Json<serde_json::Value>| {
            let seen = seen.clone();
            let mode_selectors = mode_selectors.clone();
            async move {
                let id = req["id"].clone();
                let ok = |r: serde_json::Value| {
                    axum::Json(serde_json::json!({"jsonrpc":"2.0","id":id.clone(),"result":r}))
                        .into_response()
                };
                match req["method"].as_str().unwrap_or_default() {
                    "eth_chainId" => ok("0x2105".into()),
                    "eth_blockNumber" => ok("0x64".into()),
                    // Anchoring reads the head with its hash.
                    "eth_getBlockByNumber" => ok(serde_json::json!({
                        "number": "0x64",
                        "hash": format!("0x{}", "ab".repeat(32)),
                    })),
                    "eth_estimateGas" => ok("0x5208".into()),
                    "eth_call" => {
                        let tx = &req["params"][0];
                        let data = tx["input"].as_str().or(tx["data"].as_str()).unwrap_or("");
                        let data = data.trim_start_matches("0x");
                        if mode_selectors.iter().any(|s| data.starts_with(s.as_str())) {
                            *seen.lock().unwrap() += 1;
                            if mode_busy {
                                return (
                                    axum::http::StatusCode::TOO_MANY_REQUESTS,
                                    axum::Json(serde_json::json!({"code":-32007,
                                        "message":"25/second request limit reached"})),
                                )
                                    .into_response();
                            }
                        }
                        // Mode 1 (FENCED) for the mode read; zeros for the call.
                        ok(format!("0x{}{:064x}", "", 1).into())
                    }
                    _ => axum::Json(serde_json::json!({"jsonrpc":"2.0","id":id,
                        "error":{"code":-32601,"message":"not served"}}))
                    .into_response(),
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    // The port may have served an earlier stand-in; its pace must not carry over.
    crate::chain::pacing::forget(&url);
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, mode_asks)
}

/// The real `simulate` path. The first built-in
/// endpoint answers its head but rate-limits the module's mode read; the
/// mode comes from the next endpoint instead of `UNKNOWN`, and the busy one
/// is not asked for the mode again.
#[tokio::test]
async fn a_429_on_the_mode_read_takes_the_mode_from_the_next_reference() {
    let (busy, busy_mode_asks) = serve_chain(true).await;
    let (good, good_mode_asks) = serve_chain(false).await;
    reference_rpc::set_test_references(vec![busy.clone(), good.clone()]);
    let settings = settings_with("http://127.0.0.1:1");
    let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&settings).await;
    let cfg = ctx.cfg("demo").unwrap().clone();
    let built = BuiltCall {
        to: cfg.module,
        data: alloy::primitives::Bytes::from(vec![0x11; 4]),
        value: alloy::primitives::U256::ZERO,
        label: "harvest",
        summary_json: "{}".into(),
        affected_tokens: vec![],
        is_manage_position: false,
        has_real_accounting: false,
    };
    let sim = simulate(
        "demo",
        &cfg,
        &built,
        Address::repeat_byte(3),
        SimBackend::EthCall,
        &ctx.providers,
        &ctx.forks,
        &ctx.receipts,
        &ctx.settings,
        None,
        crate::writes::ExecTarget::Mainnet,
    )
    .await
    .expect("the next reference answers");
    assert_eq!(sim.operating_mode, "FENCED", "{sim:?}");
    assert!(sim.success, "{sim:?}");
    assert_eq!(
        *busy_mode_asks.lock().unwrap(),
        2,
        "operatingMode then lockdownMode, once each, never again"
    );
    assert!(*good_mode_asks.lock().unwrap() >= 1);
}

/// A run whose mode could not be read hands over; one whose mode the
/// chain answered with an unknown value (`UNKNOWN(7)`) is an answer.
#[test]
fn only_an_unread_mode_hands_over() {
    let mut r = product_neutral();
    r.operating_mode = "UNKNOWN".into();
    assert!(mode_unread(&Ok(r.clone())));
    r.operating_mode = "UNKNOWN(7)".into();
    assert!(!mode_unread(&Ok(r.clone())));
    r.operating_mode = "OPEN".into();
    assert!(!mode_unread(&Ok(r)));
    // A failed call without revert bytes that says "slow down" is busy; one
    // with revert data is a revert, whatever its words.
    let mut failed = product_neutral();
    failed.success = false;
    failed.error = Some(crate::writes::taxonomy::DecodedError {
        code: "rpc_error".into(),
        selector: "0x".into(),
        explanation: "HTTP error 429 with body: 25/second request limit reached".into(),
        remediation: None,
        raw: "0x".into(),
        known: false,
        details: None,
    });
    assert!(rate_limited(&Ok(failed.clone())));
    failed.error.as_mut().unwrap().raw = "0x08c379a0".into();
    assert!(!rate_limited(&Ok(failed)));
}

fn product_neutral() -> makinax::ext::SimulationResult {
    makinax::ext::SimulationResult {
        sim_receipt: SimReceipt {
            id: "sr".into(),
            issued_block: 1,
            expires_block: 2,
        },
        success: true,
        operating_mode: "OPEN".into(),
        block: 1,
        backend: SimBackend::EthCall.label().into(),
        gas_estimate: None,
        gas_budget: None,
        expected: None,
        balance_diffs: vec![],
        error: None,
        fork_state: None,
        fork_state_note: None,
        sim_backend_fallback_from: None,
        fidelity_note: None,
        call: CallEcho {
            from: "0x01".into(),
            to: "0x02".into(),
            data: "0x".into(),
            value: "0".into(),
        },
        logs: vec![],
    }
}

/// The seconds left in the window win over the window's
/// length; Base's `x-ratelimit-reset: 0` falls back to its `w=1`.
#[test]
fn the_provider_wait_prefers_retry_after_then_reset_then_window() {
    use crate::onboard::reference_reads::provider_wait;
    use reqwest::header::{HeaderMap, HeaderValue};
    let mut h = HeaderMap::new();
    assert_eq!(provider_wait(&h), None);
    h.insert("x-ratelimit-limit", HeaderValue::from_static("25, 25;w=1"));
    h.insert("x-ratelimit-reset", HeaderValue::from_static("0"));
    assert_eq!(provider_wait(&h), Some(std::time::Duration::from_secs(1)));
    h.insert("x-ratelimit-limit", HeaderValue::from_static("100;w=60"));
    h.insert("x-ratelimit-reset", HeaderValue::from_static("2"));
    assert_eq!(provider_wait(&h), Some(std::time::Duration::from_secs(2)));
    h.insert("retry-after", HeaderValue::from_static("5"));
    assert_eq!(provider_wait(&h), Some(std::time::Duration::from_secs(5)));
}

/// A trial `eth_call` that makinax reports as failed with `explanation`
/// and no revert bytes.
fn failed_call(explanation: &str) -> Out {
    let mut r = product_neutral();
    r.success = false;
    r.error = Some(crate::writes::taxonomy::DecodedError {
        code: "rpc_error".into(),
        selector: "0x".into(),
        explanation: explanation.into(),
        remediation: None,
        raw: "0x".into(),
        known: false,
        details: None,
    });
    Ok(Ok(r))
}

/// A timeout, a 5xx and a reset on the trial eth_call are
/// connection failures: each hands over and the next reference's result
/// stands. A real revert (stripped of its data) still stands at once.
#[tokio::test]
async fn a_failed_trial_call_connection_fails_over_and_a_revert_stands() {
    let urls: Vec<String> = ["a", "b"].iter().map(|u| u.to_string()).collect();
    for failure in [
        "error sending request for url (https://base-rpc.publicnode.com/): operation timed out",
        "HTTP error 502 with body: <html>bad gateway</html>",
        "error sending request for url (https://base-rpc.publicnode.com/): connection reset by peer",
    ] {
        assert_eq!(
            eth_call_kind(&failed_call(failure)),
            Kind::Transient,
            "{failure}"
        );
        let ran = std::sync::Mutex::new(Vec::new());
        let out = rotate_sources(
            &urls,
            answers,
            |url| {
                ran.lock().unwrap().push(url.clone());
                async move {
                    if url == "a" {
                        failed_call(failure)
                    } else {
                        Ok(Ok(product_neutral()))
                    }
                }
            },
            eth_call_kind,
        )
        .await;
        assert!(
            matches!(&out, Rotation::Stood(Ok(Ok(r))) if r.success),
            "{failure}: {out:?}"
        );
        assert_eq!(*ran.lock().unwrap(), vec!["a", "b"], "{failure}");
    }
    // Every reference failing that way: the plain busy refusal, not a
    // failed trial run.
    let all = rotate_sources(
        &urls,
        answers,
        |_| async { failed_call("operation timed out") },
        eth_call_kind,
    )
    .await;
    assert!(matches!(all, Rotation::Busy), "{all:?}");
    // The same shape after a fork fell back is no lower-fidelity answer.
    let mut fell_back = failed_call("connection reset by peer");
    if let Ok(Ok(r)) = &mut fell_back {
        r.sim_backend_fallback_from = Some("fork".into());
    }
    assert_eq!(classify(SimBackend::Fork, &fell_back), Kind::Transient);
    // A revert whose provider dropped the data keeps "execution reverted".
    let revert = failed_call("server returned an error response: error code 3: execution reverted");
    assert_eq!(eth_call_kind(&revert), Kind::Stands);
}

fn fork_err(phase: &str, detail: &str) -> Out {
    Ok(Err(makinax::ext::Error::ForkBackend {
        chain: "base".into(),
        phase: phase.into(),
        fork_source: "the network endpoint".into(),
        detail: detail.into(),
    }))
}

/// Fork failures are read on their own detail, not
/// makinax's "Tune [fork] (timeout_ms/…)" advice; a missing simulator is a
/// setup problem with its own plain message and no retry; and no message
/// carries the provider's text or that advice.
#[tokio::test]
async fn fork_failures_are_classified_by_their_detail_and_kept_plain() {
    let missing = fork_err("binary-resolution", "anvil not found on $PATH");
    assert_eq!(classify(SimBackend::Fork, &missing), Kind::Broken);
    assert_eq!(
        classify(SimBackend::Fork, &fork_err("spawn-task", "join error")),
        Kind::Broken
    );
    assert_eq!(
        classify(
            SimBackend::Fork,
            &fork_err("reset", "invalid peer certificate")
        ),
        Kind::Broken,
        "the advice's `timeout_ms` is not a timeout"
    );
    assert_eq!(
        classify(SimBackend::Fork, &fork_err("reset", "request timed out")),
        Kind::Transient
    );
    assert_eq!(
        classify(
            SimBackend::Fork,
            &fork_err("spawn", "HTTP error 429 with empty body")
        ),
        Kind::Busy
    );

    let urls: Vec<String> = ["a", "b"].iter().map(|u| u.to_string()).collect();
    let out = rotate_sources(
        &urls,
        answers,
        |_| async { fork_err("binary-resolution", "anvil not found on $PATH") },
        |o: &Out| classify(SimBackend::Fork, o),
    )
    .await;
    let Rotation::Failed(failed) = out else {
        panic!("a missing simulator is no busy connection: {out:?}");
    };
    let e = could_not_run(&failed);
    assert_eq!(e.to_string(), SIMULATOR_MISSING);
    let data = crate::tools::write_tools::map_exec_error_payload(e)
        .data
        .unwrap_or_default();
    assert!(data.get("retry").is_none_or(|r| r != true), "{data}");

    let e = could_not_run(&fork_err(
        "reset",
        "invalid peer certificate for https://x.example",
    ));
    let text = e.to_string();
    assert_eq!(text, COULD_NOT_RUN, "M-16: no `rpc: ` prefix");
    let data = crate::tools::write_tools::map_exec_error_payload(e)
        .data
        .unwrap_or_default();
    assert_eq!(data["code"], "trial_run_unavailable", "{data}");
    for raw in [
        "certificate",
        "fork.source_rpc_urls",
        "Tune",
        "last",
        "example",
    ] {
        assert!(!text.contains(raw), "{raw} in {text}");
    }
}

/// What the node's EVM answers about the action itself
/// stands on the first reference, with no failover, in plain words with the
/// reason; a timeout still fails over.
#[tokio::test]
async fn an_execution_failure_stands_at_once_in_plain_words() {
    let urls: Vec<String> = ["a", "b"].iter().map(|u| u.to_string()).collect();
    for (node, plain) in [
        (
            "server returned an error response: error code -32000: out of gas",
            "ran out of gas",
        ),
        (
            "server returned an error response: error code -32000: invalid opcode: INVALID",
            "can't run",
        ),
        (
            "server returned an error response: error code -32000: insufficient funds for gas * price + value",
            "can't pay this network fee",
        ),
        (
            "server returned an error response: error code -32000: stack underflow (0 <=> 1)",
            "can't run",
        ),
        (
            "server returned an error response: error code -32000: stack overflow (1025 > 1024)",
            "can't run",
        ),
        (
            "server returned an error response: error code -32000: nonce too low",
            "out of step",
        ),
        (
            "server returned an error response: error code -32000: nonce too high",
            "out of step",
        ),
        (
            "server returned an error response: error code -32000: intrinsic gas too low",
            "ran out of gas",
        ),
    ] {
        let ran = std::sync::Mutex::new(Vec::new());
        let out = rotate_sources(
            &urls,
            answers,
            |url| {
                ran.lock().unwrap().push(url);
                async move { failed_call(node) }
            },
            eth_call_kind,
        )
        .await;
        let Rotation::Stood(Ok(Ok(r))) = out else {
            panic!("{node}: stands: {out:?}");
        };
        assert_eq!(*ran.lock().unwrap(), vec!["a"], "{node}: no failover");
        let r = plain_execution_failure(r);
        let e = r.error.unwrap();
        assert!(e.explanation.contains(plain), "{node}: {}", e.explanation);
        assert!(
            e.explanation.ends_with("Nothing was sent."),
            "{}",
            e.explanation
        );
        assert!(!e.explanation.contains("-32000"), "{}", e.explanation);
        assert_eq!(e.details.unwrap()["node_error"], node);
    }
    // A timeout is still a connection failure.
    assert_eq!(
        eth_call_kind(&failed_call("operation timed out")),
        Kind::Transient
    );
    // A revert that quotes one of these phrases is the revert, untouched.
    let Ok(Ok(revert)) = failed_call("execution reverted: out of gas") else {
        unreachable!()
    };
    let kept = plain_execution_failure(revert);
    assert_eq!(
        kept.error.unwrap().explanation,
        "execution reverted: out of gas"
    );
}

/// A live simulation forks from the user's private
/// connection first, with Orbit's built-in list as the fallback. Orbit's
/// own free endpoints and a connection on this computer are not "private".
#[test]
fn the_private_connection_leads_the_sources_with_the_built_in_list_behind() {
    let private = "https://base-mainnet.g.alchemy.com/v2/key".to_string();
    let public = crate::kit_chain::public_rpcs_for("base")[0].to_string();
    assert_eq!(
        reference_rpc::private_endpoints("base", &[private.clone(), public.clone()]),
        vec![private.clone()]
    );
    // The public list (any case, a trailing slash) is not private.
    assert!(
        reference_rpc::private_endpoints("base", &[format!("{}/", public.to_uppercase())])
            .is_empty()
    );
    // A connection on this computer keeps the built-in list.
    assert!(reference_rpc::private_endpoints("base", &["http://127.0.0.1:8545".into()]).is_empty());
    reference_rpc::set_test_references(vec!["https://reference.example".into()]);
    let sources =
        reference_rpc::live_simulation_sources("base", &[private.clone(), public]).expect("live");
    assert_eq!(
        sources,
        vec![private, "https://reference.example".to_string()]
    );
    // A public profile forks from the built-in list alone.
    let sources = reference_rpc::live_simulation_sources("base", &[]).expect("live");
    assert_eq!(sources, vec!["https://reference.example".to_string()]);
}

/// A config that still lists the keyless `base.drpc.org` (no longer offered by Orbit)
/// is one of Orbit's free endpoints, not the user's own, so it
/// must not lead the trial-run and fork-readiness sources as a "private
/// connection": it answers 429 to everything, so the first
/// `health_check` of a process would wait on it for 6-20 s.
#[test]
fn a_retired_free_endpoint_is_not_the_owners_private_connection() {
    let saved_before_018 = vec![
        "https://base-rpc.publicnode.com".to_string(),
        "https://base.drpc.org".to_string(),
        "https://mainnet.base.org".to_string(),
    ];
    assert!(
        reference_rpc::private_endpoints("base", &saved_before_018).is_empty(),
        "{:?}",
        reference_rpc::private_endpoints("base", &saved_before_018)
    );
    // Any case, a trailing slash.
    assert!(
        reference_rpc::private_endpoints("base", &["HTTPS://BASE.DRPC.ORG/".into()]).is_empty()
    );
    // A keyed drpc URL is the user's own and still leads.
    let keyed = "https://lb.drpc.org/ogrpc?network=base&dkey=k".to_string();
    assert_eq!(
        reference_rpc::private_endpoints("base", std::slice::from_ref(&keyed)),
        vec![keyed]
    );
    reference_rpc::set_test_references(vec!["https://reference.example".into()]);
    let sources = reference_rpc::live_simulation_sources("base", &saved_before_018).expect("live");
    assert_eq!(sources, vec!["https://reference.example".to_string()]);
}
