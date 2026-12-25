//! `get_portfolio` has one deadline for the whole call: past it, the saved reading is served with
//! its plain warning (or a plain error when nothing is saved), and a fleet read names the Safe as
//! not answering in time.
use super::*;

/// An RPC that answers the chain (id 1) and a head of 5,000, and never
/// answers a log range.
async fn rpc_that_never_answers_logs() -> (String, tokio::task::JoinHandle<()>) {
    rpc_that_never_answers(&["eth_getLogs"]).await
}

/// An RPC that answers the chain (id 1) and a head of 5,000, never answers
/// any method in `hung`, and answers zero to anything else.
pub(crate) async fn rpc_that_never_answers(
    hung: &'static [&'static str],
) -> (String, tokio::task::JoinHandle<()>) {
    let app = axum::Router::new().route(
        "/",
        axum::routing::post(
            move |axum::Json(rpc): axum::Json<serde_json::Value>| async move {
                let method = rpc["method"].as_str().unwrap_or_default();
                if hung.contains(&method) {
                    std::future::pending::<()>().await;
                }
                let result = match method {
                    "eth_blockNumber" => serde_json::json!("0x1388"),
                    "eth_chainId" => serde_json::json!("0x1"),
                    _ => serde_json::json!(format!("0x{:064x}", 0)),
                };
                axum::Json(serde_json::json!({"jsonrpc": "2.0", "id": rpc["id"], "result": result}))
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (url, server)
}

async fn service(dir: &std::path::Path, url: &str) -> Service {
    let url = url.to_string();
    let svc = super::tests::offline_service_with(dir, move |s| {
        s.rpc_urls.insert(
            "mainnet".into(),
            crate::settings::Endpoints::from(url.as_str()),
        );
        s.fork.probe = "off".into();
    })
    .await;
    // Past activity is read from block 1,001: the first log range asked
    // never answers.
    svc.inner
        .indexer
        .lock()
        .unwrap()
        .set_checkpoint("demo", 1_000)
        .unwrap();
    svc
}

fn save_reading(svc: &Service) {
    let guardrails = crate::portfolio::Guardrails {
        operating_mode: "OPEN".into(),
        paused: false,
        suspended: false,
        max_swap_loss_bps: 30,
        max_pos_increase_loss_bps: 50,
        max_pos_decrease_loss_bps: 50,
        instr_cooldown_s: Some(0),
        root: "0xabc".into(),
        root_matches_local_rootfile: crate::portfolio::RootMatch::Known(true),
    };
    svc.inner
        .indexer
        .lock()
        .unwrap()
        .insert_snapshot(&crate::indexer::SnapshotRow {
            machine: "demo".into(),
            block: 100,
            ts_unix: chrono::Utc::now().timestamp() - 120,
            nav: "42.00".into(),
            nav_currency: "USDC".into(),
            positions_json: "[]".into(),
            balances_json: "[]".into(),
            guardrails_json: serde_json::to_string(&guardrails).unwrap(),
            warnings_json: "[]".into(),
            nav_decimals: Some(6),
        })
        .unwrap();
}

fn args(machine: &str, fresh: bool) -> GetPortfolioArgs {
    GetPortfolioArgs {
        machine: Some(machine.into()),
        fresh,
        tokens: None,
        saved_only: false,
        detail: None,
    }
}

fn json_of(res: &rmcp::model::CallToolResult) -> serde_json::Value {
    match &res.content[0].raw {
        rmcp::model::RawContent::Text(t) => serde_json::from_str(&t.text).unwrap(),
        _ => panic!("expected text"),
    }
}

/// The test's deadline, and how long it waits before calling the read a hang.
const DEADLINE: std::time::Duration = std::time::Duration::from_secs(2);
const HANG: std::time::Duration = std::time::Duration::from_secs(25);
/// How far past its deadline a call may answer: local work only.
const MARGIN: std::time::Duration = std::time::Duration::from_secs(1);

// Most of these tests run on tokio's paused clock: it moves only when every
// task is waiting (here, on reads that never answer), so the call's own work
// takes none of it however slow or loaded the machine is, and the answer time
// is exactly what the deadline makes it. What is left of the deadline after a
// cut-off, though, the read path measures with `std::time::Instant`, which the
// paused clock does not move: the test of exactly that (the steps after the
// re-read) stays on the wall clock.

/// On the paused clock (see the note above), so the answer time is the
/// deadline's alone.
#[tokio::test(start_paused = true)]
async fn a_fresh_read_past_its_deadline_serves_the_saved_reading_with_a_reason() {
    let dir = tempfile::tempdir().unwrap();
    let (url, server) = rpc_that_never_answers_logs().await;
    let svc = service(dir.path(), &url).await;
    save_reading(&svc);
    let started = tokio::time::Instant::now();
    let res = tokio::time::timeout(HANG, svc.get_portfolio_within(args("demo", true), DEADLINE))
        .await
        .expect("get_portfolio must answer by its deadline, not wait on the backfill")
        .expect("a saved reading is served");
    let took = started.elapsed();
    assert!(took <= DEADLINE, "answered within its deadline: {took:?}");
    let v = json_of(&res);
    assert_eq!(v["nav"]["evm_amount"], "42.00", "{v}");
    assert!(
        v["warnings"].as_array().unwrap().iter().any(|w| w
            .as_str()
            .unwrap()
            .starts_with("Showing your last saved balances")),
        "the saved reading says why: {v}"
    );
    server.abort();
}

/// On the paused clock (see the note above), so the answer time is the
/// deadline's alone.
#[tokio::test(start_paused = true)]
async fn a_first_read_past_its_deadline_answers_with_a_plain_error() {
    let dir = tempfile::tempdir().unwrap();
    let (url, server) = rpc_that_never_answers_logs().await;
    let svc = service(dir.path(), &url).await;
    let started = tokio::time::Instant::now();
    let err = tokio::time::timeout(
        HANG,
        svc.get_portfolio_within(args("demo", false), DEADLINE),
    )
    .await
    .expect("get_portfolio must answer by its deadline, not wait on the backfill")
    .expect_err("nothing is saved yet");
    let took = started.elapsed();
    assert!(took <= DEADLINE, "answered within its deadline: {took:?}");
    assert!(!err.message.contains("://"), "{}", err.message);
    assert!(
        err.message.contains("no saved balances yet"),
        "{}",
        err.message
    );
    server.abort();
}

/// On the paused clock (see the note above). The steps after the cut-off get
/// what is left by the wall clock, which barely moves here, so the answer
/// lands between the cut-off and twice the deadline; the bound is unchanged.
#[tokio::test(start_paused = true)]
async fn a_fresh_fleet_read_past_its_deadline_shows_the_saved_reading_with_a_reason() {
    // A Safe with saved balances is shown with them and the reason, not dropped from the totals.
    let dir = tempfile::tempdir().unwrap();
    let (url, server) = rpc_that_never_answers_logs().await;
    let svc = service(dir.path(), &url).await;
    save_reading(&svc);
    let started = tokio::time::Instant::now();
    let res = tokio::time::timeout(HANG, svc.get_portfolio_within(args("*", true), DEADLINE))
        .await
        .expect("get_portfolio must answer by its deadline, not wait on the backfill")
        .expect("a fleet read answers");
    assert!(started.elapsed() < DEADLINE * 3, "{:?}", started.elapsed());
    let v = json_of(&res);
    let safe = &v["safes"][0];
    assert!(safe.get("error").is_none(), "{v}");
    assert_eq!(safe["nav"]["evm_amount"], "42.00", "{v}");
    assert!(
        safe["warnings"].as_array().unwrap().iter().any(|w| w
            .as_str()
            .unwrap()
            .starts_with("Showing your last saved balances")),
        "the saved reading says why: {v}"
    );
    assert!(v["global"].get("stalled_safes").is_none(), "{v}");
    server.abort();
}

/// On the runtime's paused clock, which moves only when every task is waiting
/// (here, on the log range that never answers): the call's own work takes none
/// of it however slow or loaded the machine is, so the answer is held to the
/// deadline exactly, and a wait on anything but the deadline would show.
#[tokio::test(start_paused = true)]
async fn a_fresh_fleet_read_past_its_deadline_names_the_safe_with_nothing_saved() {
    let dir = tempfile::tempdir().unwrap();
    let (url, server) = rpc_that_never_answers_logs().await;
    let svc = service(dir.path(), &url).await;
    let started = tokio::time::Instant::now();
    let res = tokio::time::timeout(HANG, svc.get_portfolio_within(args("*", true), DEADLINE))
        .await
        .expect("get_portfolio must answer by its deadline, not wait on the backfill")
        .expect("a fleet read answers");
    let took = started.elapsed();
    assert!(
        took >= DEADLINE && took < DEADLINE + MARGIN,
        "answered at its deadline: {took:?}"
    );
    let v = json_of(&res);
    assert_eq!(v["global"]["partial"], true, "{v}");
    assert_eq!(v["global"]["stalled_safes"], serde_json::json!(["demo"]));
    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_steps_after_the_re_read_stay_inside_the_deadline() {
    // The connection answers nothing but the chain and the head. With nothing saved and the module
    // recorded in the setup batch, the "not yet" check re-reads the chain; those reads get only
    // what is left of the deadline.
    let dir = tempfile::tempdir().unwrap();
    let (url, server) = rpc_that_never_answers(&["eth_getLogs", "eth_call", "eth_getCode"]).await;
    let svc = service(dir.path(), &url).await;
    let cfg = svc.settings().machines["demo"].clone();
    crate::onboard::quick_setup::Store::new(svc.settings().state_dir().join("quick-setup"))
        .put(&crate::onboard::quick_setup::module_in_owner_batch_receipt(
            &cfg.chain, cfg.module, None,
        ))
        .unwrap();
    let started = std::time::Instant::now();
    let err = tokio::time::timeout(
        HANG,
        svc.get_portfolio_within(args("demo", false), DEADLINE),
    )
    .await
    .expect("get_portfolio must answer by its deadline")
    .expect_err("nothing is saved yet");
    let took = started.elapsed();
    assert!(took < DEADLINE + MARGIN, "{took:?}");
    // The check could not read, so it is not "not yet": the plain failure.
    assert!(
        err.message.contains("no saved balances yet"),
        "{}",
        err.message
    );
    server.abort();
}

/// On the paused clock (see the note above), so the answer time is the
/// deadline's alone.
#[tokio::test(start_paused = true)]
async fn get_balances_past_its_deadline_serves_the_saved_balances() {
    // The same capped read and deadline as get_portfolio.
    let dir = tempfile::tempdir().unwrap();
    let (url, server) = rpc_that_never_answers_logs().await;
    let svc = service(dir.path(), &url).await;
    save_reading(&svc);
    let started = tokio::time::Instant::now();
    let res = tokio::time::timeout(
        HANG,
        svc.get_balances_within(
            GetBalancesArgs {
                machine: Some("demo".into()),
                fresh: true,
            },
            DEADLINE,
        ),
    )
    .await
    .expect("get_balances must answer by its deadline, not wait on the backfill")
    .expect("saved balances are served");
    let took = started.elapsed();
    assert!(took <= DEADLINE, "answered within its deadline: {took:?}");
    let v = json_of(&res);
    assert!(
        v["warnings"].as_array().unwrap().iter().any(|w| w
            .as_str()
            .unwrap()
            .starts_with("Showing your last saved balances")),
        "the saved balances say why: {v}"
    );
    server.abort();
}

#[test]
fn the_call_deadline_is_the_polls_own_bound() {
    assert_eq!(
        super::read_tools::PORTFOLIO_CALL_DEADLINE,
        std::time::Duration::from_secs(crate::portfolio::poller::MACHINE_POLL_TIMEOUT_S)
    );
    const { assert!(crate::portfolio::poller::MACHINE_POLL_TIMEOUT_S < 120) };
}

#[test]
fn the_read_keeps_one_probes_time_for_the_steps_after_it() {
    #[cfg(feature = "write")]
    assert_eq!(
        super::READ_TAIL,
        crate::pending_collect::probe::PROBE_DEADLINE
    );
    let bound = std::time::Duration::from_secs(crate::portfolio::poller::MACHINE_POLL_TIMEOUT_S);
    assert_eq!(super::read_tail(bound), super::READ_TAIL);
    assert_eq!(
        super::read_tail(DEADLINE),
        std::time::Duration::from_millis(500)
    );
}

#[tokio::test]
async fn a_step_cut_off_reads_as_its_fallback() {
    let limit = Some(std::time::Duration::from_millis(20));
    assert!(!super::within(limit, std::future::pending::<bool>(), false).await);
    assert_eq!(
        super::within(limit, async { Some(6u8) }, None).await,
        Some(6)
    );
    assert_eq!(super::within(None, async { 7u8 }, 0).await, 7);
}

/// Beside a wallet that isn't set up, the others keep their total. It is marked as missing
/// something unless nothing was found in that wallet.
#[tokio::test]
async fn a_left_out_wallet_marks_the_total_and_keeps_the_figure() {
    use crate::portfolio::left_out::{Holds, Look};
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path(), "http://127.0.0.1:1").await;
    save_reading(&svc);
    let saved = || GetPortfolioArgs {
        saved_only: true,
        ..args("*", false)
    };
    let alone = json_of(&svc.get_portfolio_within(saved(), DEADLINE).await.unwrap());
    let figure = alone["global"]["nav"]["amount"].clone();
    assert_ne!(figure, "unverifiable", "{alone}");

    let mut settings = svc.settings();
    let mut old = settings.machines["demo"].clone();
    old.safe = alloy::primitives::Address::repeat_byte(0x77);
    old.module = alloy::primitives::Address::ZERO;
    settings.machines.insert("old-wallet".into(), old.clone());
    let svc = Service::new(settings).await.unwrap();
    for (holds, gap) in [
        (Holds::NothingFound, false),
        (Holds::Something, true),
        (Holds::Unknown, true),
    ] {
        {
            let mut statuses = svc.inner.poll_status.lock().unwrap();
            let status = statuses.entry("old-wallet".into()).or_default();
            status.no_module = Some((old.chain.clone(), old.safe));
            status.left_out_look = Some(Look {
                chain: old.chain.clone(),
                safe: old.safe,
                at: 1,
                holds,
            });
        }
        let v = json_of(&svc.get_portfolio_within(saved(), DEADLINE).await.unwrap());
        let global = &v["global"];
        assert_eq!(global["nav"]["amount"], figure, "{v}");
        assert_eq!(v["safes"].as_array().unwrap().len(), 1, "{v}");
        assert_eq!(global["left_out"][0]["safe"], "old-wallet", "{v}");
        assert_eq!(global["partial"] == true, gap, "{v}");
        let said = global["summary"].to_string().contains("old-wallet");
        assert_eq!(said, gap, "{v}");
    }
}
