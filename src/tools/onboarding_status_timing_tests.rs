//! `get_onboarding_status` on a live-shaped Base Safe, against an RPC that answers every request
//! after a fixed delay, so the time a call spends is the number of round trips it waits on in a row.
//! The numbers print with `--nocapture`; the assertions hold the answer and the round trips.
use super::*;
use alloy::primitives::{Address, B256, Bytes, U256};
use alloy::sol_types::{SolCall, SolValue};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

/// One round trip on a public endpoint under load (100-300 ms each); only the ratio before/after matters.
const LATENCY_MS: u64 = 100;

fn owner() -> Address {
    Address::repeat_byte(0x0e)
}
fn operator() -> Address {
    Address::repeat_byte(0x0a)
}
fn guardian() -> Address {
    Address::repeat_byte(0x0b)
}

fn selector(signature: &str) -> [u8; 4] {
    alloy::primitives::keccak256(signature)[..4]
        .try_into()
        .unwrap()
}

type Counts = Arc<Mutex<BTreeMap<String, usize>>>;

/// What the mock answers "429, slow down" to, and how many requests it held at once.
#[derive(Default)]
struct Knobs {
    /// Request keys answered with HTTP 429: `eth_call:<name>`, a method, or
    /// `eth_getBalance:<address>` (lowercase hex).
    limited: Mutex<Vec<String>>,
    /// Request keys answered with a revert (not a busy network).
    reverted: Mutex<Vec<String>>,
    /// The module's live root, when it is no longer the one the Safe was finished with.
    live_root: Mutex<Option<B256>>,
    /// The Safe finished its setup without permissions: its config names no rootfile.
    no_rootfile: bool,
    in_flight: std::sync::atomic::AtomicUsize,
    max_in_flight: std::sync::atomic::AtomicUsize,
}

/// A Base RPC for a finished Safe: the module is enabled, the operator and
/// guardian are registered, the live root is `root`, and every request waits
/// [`LATENCY_MS`]. Every request is counted by method (and call selector).
async fn slow_base_rpc(
    root: B256,
    knobs: Arc<Knobs>,
) -> (String, Counts, tokio::task::JoinHandle<()>) {
    use crate::chain::module::{IERC20, IMakinaXModule, ISafe};
    use axum::response::IntoResponse;
    use std::sync::atomic::Ordering::SeqCst;
    let counts: Counts = Arc::default();
    let seen = counts.clone();
    let app = axum::Router::new().route(
        "/",
        axum::routing::post(move |axum::Json(rpc): axum::Json<serde_json::Value>| {
            let seen = seen.clone();
            let knobs = knobs.clone();
            async move {
                let now = knobs.in_flight.fetch_add(1, SeqCst) + 1;
                knobs.max_in_flight.fetch_max(now, SeqCst);
                tokio::time::sleep(std::time::Duration::from_millis(LATENCY_MS)).await;
                knobs.in_flight.fetch_sub(1, SeqCst);
                let limited = knobs.limited.lock().unwrap().clone();
                let reverted = knobs.reverted.lock().unwrap().clone();
                let root = knobs.live_root.lock().unwrap().unwrap_or(root);
                let mut slowed = false;
                let mut revert = false;
                let mut one = |m: &serde_json::Value| -> serde_json::Value {
                    let method = m["method"].as_str().unwrap_or_default().to_string();
                    let mut key = method.clone();
                    let result = match method.as_str() {
                        "eth_chainId" => serde_json::json!("0x2105"),
                        "eth_blockNumber" => serde_json::json!("0x1000"),
                        "eth_getLogs" => serde_json::json!([]),
                        "eth_gasPrice" => serde_json::json!("0x3b9aca00"),
                        "eth_getBalance" => serde_json::json!("0xde0b6b3a7640000"),
                        "eth_getCode" => serde_json::json!("0x6080"),
                        "eth_getTransactionReceipt" => serde_json::Value::Null,
                        "eth_getBlockByNumber" => {
                            let mut block = alloy::rpc::types::Block::<
                                alloy::rpc::types::Transaction,
                            >::default();
                            block.header.inner.number = 0x1000;
                            block.header.inner.timestamp = chrono::Utc::now().timestamp() as u64;
                            serde_json::to_value(block).unwrap()
                        }
                        "eth_getStorageAt" => serde_json::json!(format!(
                            "0x{:0>64}",
                            "fd0732dc9e303f09fcef3a7388ad10a83459ec99"
                        )),
                        "eth_call" => {
                            let data = m["params"][0]["input"]
                                .as_str()
                                .or_else(|| m["params"][0]["data"].as_str())
                                .unwrap_or("0x");
                            let bytes: Bytes = data.parse().unwrap_or_default();
                            let sel: [u8; 4] = bytes
                                .get(..4)
                                .and_then(|s| s.try_into().ok())
                                .unwrap_or_default();
                            let (name, value): (&str, Vec<u8>) =
                                if sel == ISafe::getOwnersCall::SELECTOR {
                                    ("getOwners", vec![owner()].abi_encode())
                                } else if sel == ISafe::isModuleEnabledCall::SELECTOR {
                                    ("isModuleEnabled", true.abi_encode())
                                } else if sel == IMakinaXModule::isOperatorCall::SELECTOR {
                                    ("isOperator", true.abi_encode())
                                } else if sel == IMakinaXModule::isGuardianCall::SELECTOR {
                                    ("isGuardian", true.abi_encode())
                                } else if sel == IMakinaXModule::allowedInstrRootCall::SELECTOR {
                                    ("allowedInstrRoot", root.abi_encode())
                                } else if sel == selector("proxyCreationCode()") {
                                    (
                                    "proxyCreationCode",
                                    include_str!(
                                        "../../tests/fixtures/safe_proxy_creation_code_1_4_1.hex"
                                    )
                                    .trim()
                                    .parse::<Bytes>()
                                    .unwrap()
                                    .abi_encode(),
                                )
                                } else if sel == selector("operatingMode()") {
                                    ("operatingMode", U256::from(2).abi_encode())
                                } else if sel == selector("getThreshold()") {
                                    ("getThreshold", U256::from(1).abi_encode())
                                } else if sel == IERC20::balanceOfCall::SELECTOR {
                                    ("balanceOf", U256::from(5_000_000u64).abi_encode())
                                } else {
                                    ("other", U256::ZERO.abi_encode())
                                };
                            key = format!("eth_call:{name}");
                            serde_json::json!(Bytes::from(value))
                        }
                        _ => serde_json::json!(format!("0x{:064x}", 0)),
                    };
                    let balance_of = (method == "eth_getBalance")
                        .then(|| format!("eth_getBalance:{}", m["params"][0].as_str().unwrap_or_default().to_lowercase()));
                    if limited.iter().any(|l| *l == key || *l == method || Some(l) == balance_of.as_ref()) {
                        slowed = true;
                    }
                    if reverted.contains(&key) {
                        revert = true;
                    }
                    *seen.lock().unwrap().entry(key).or_default() += 1;
                    serde_json::json!({"jsonrpc": "2.0", "id": m["id"], "result": result})
                };
                let answer = match rpc.as_array() {
                    Some(batch) => serde_json::Value::Array(batch.iter().map(&mut one).collect()),
                    None => one(&rpc),
                };
                if revert {
                    return axum::Json(serde_json::json!({"jsonrpc": "2.0", "id": rpc["id"],
                        "error": {"code": 3, "message": "execution reverted"}}))
                    .into_response();
                }
                if slowed {
                    // A rate-limited plan's answer.
                    return (
                        axum::http::StatusCode::TOO_MANY_REQUESTS,
                        axum::Json(serde_json::json!({"jsonrpc": "2.0", "id": rpc["id"],
                            "error": {"code": -32007, "message": "25/second request limit reached"}})),
                    )
                        .into_response();
                }
                axum::Json(answer).into_response()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    // The port may have served an earlier stand-in; its pace must not carry over.
    crate::chain::pacing::forget(&url);
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (url, counts, server)
}

/// A Base Safe Orbit deployed and handed over, chosen in chat, with a fresh
/// balance reading, its operator and guardian known.
async fn finished_base_safe(
    dir: &std::path::Path,
) -> (Service, Counts, tokio::task::JoinHandle<()>) {
    finished_base_safe_with(dir, Arc::default()).await
}

async fn finished_base_safe_with(
    dir: &std::path::Path,
    knobs: Arc<Knobs>,
) -> (Service, Counts, tokio::task::JoinHandle<()>) {
    // The fixture rootfile's root, read once from a throwaway service.
    let root = {
        let probe = base_service(dir, "http://127.0.0.1:1").await;
        probe.libraries()["demo"].root()
    };
    let no_rootfile = knobs.no_rootfile;
    let (url, counts, server) = slow_base_rpc(root, knobs).await;
    let svc = if no_rootfile {
        base_service_without_permissions(dir, &url).await
    } else {
        base_service(dir, &url).await
    };
    svc.set_test_operator(Some(operator()));
    crate::onboard::surface::record(dir, crate::onboard::surface::Surface::Chat).unwrap();
    // Owner export, as the Safe's setup was approved.
    crate::onboard::setup_plan::record(
        dir,
        "base",
        &crate::onboard::setup_plan::SetupPlan {
            package_ids: crate::onboard::setup_plan::required_package_ids(8453),
            proposal_transport: crate::onboard::setup_plan::ProposalTransport::OwnerExport,
        },
    )
    .unwrap();
    let cfg = svc.settings().machines["demo"].clone();
    let store = crate::onboard::quick_setup::Store::new(dir.join("quick-setup"));
    // The owner's recorded wallets, so the on-chain steps are asked as they are for a Safe Orbit created.
    store
        .put(&crate::onboard::quick_setup::Receipt {
            state: crate::onboard::quick_setup::QuickSetupState::CollectInputs,
            chain: "base".into(),
            predicted: None,
            actual: None,
            detail: BTreeMap::new(),
            expected_owners: None,
            inputs: Some(crate::onboard::quick_setup::QuickSetupInputs::d3_only(
                vec![owner()],
                1,
            )),
        })
        .unwrap();
    for (state, addr) in [
        (
            crate::onboard::quick_setup::QuickSetupState::SafeDeployed,
            cfg.safe,
        ),
        (
            crate::onboard::quick_setup::QuickSetupState::ModuleDeployed,
            cfg.module,
        ),
    ] {
        store
            .put(&crate::onboard::quick_setup::Receipt {
                state,
                chain: "base".into(),
                predicted: Some(addr),
                actual: Some(addr),
                detail: BTreeMap::from([(
                    crate::chain::module_factory::WALLED_RECEIPT_KEY.into(),
                    "WALLED".into(),
                )]),
                expected_owners: None,
                inputs: None,
            })
            .unwrap();
    }
    svc.inner
        .indexer
        .lock()
        .unwrap()
        .insert_snapshot(&crate::indexer::SnapshotRow {
            machine: "demo".into(),
            block: 0x1000,
            ts_unix: chrono::Utc::now().timestamp(),
            nav: "5.00".into(),
            nav_currency: crate::portfolio::ORACLE_REFERENCE_CURRENCY.into(),
            positions_json: "[]".into(),
            // Held, registered tokens, so a status that reads them (the swappable check) does so on this paced endpoint.
            balances_json: r#"[{"address":"0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913","symbol":"USDC","decimals":6,"raw":"5000000","amount":"5","registered_in":"both"},{"address":"0x50c5725949A6F0c72E6C4a641F24049A917DB0Cb","symbol":"DAI","decimals":18,"raw":"5000000000000000000","amount":"5","registered_in":"both"},{"address":"0x940181a94A35A4569E4529A3CDfB74e38FD98631","symbol":"AERO","decimals":18,"raw":"5000000000000000000","amount":"5","registered_in":"feed_only"}]"#.into(),
            guardrails_json: "{}".into(),
            warnings_json: "[]".into(),
            nav_decimals: Some(6),
        })
        .unwrap();
    // Drop the receipts' own counts: only the status call is measured.
    counts.lock().unwrap().clear();
    (svc, counts, server)
}

async fn base_service(dir: &std::path::Path, rpc: &str) -> Service {
    service_of(dir, base_settings(dir, rpc)).await
}

/// [`base_service`] for a Safe whose config names no rootfile.
async fn base_service_without_permissions(dir: &std::path::Path, rpc: &str) -> Service {
    let mut settings = base_settings(dir, rpc);
    settings.machines.get_mut("demo").unwrap().rootfile = None;
    service_of(dir, settings).await
}

fn base_settings(dir: &std::path::Path, rpc: &str) -> crate::settings::Settings {
    let toml = format!(
        r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"

[rpc_urls]
base = "{rpc}"

[packages]
dir = "{pkgs}"

[safes.demo]
chain = "base"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000b001"
guardian_address = "{guardian}"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
default_context = true
"#,
        db = dir.join("t.db").display(),
        audit = dir.join("audit.jsonl").display(),
        pkgs = dir.join("pkgs").display(),
        guardian = guardian(),
        root = env!("CARGO_MANIFEST_DIR"),
    );
    toml::from_str(&toml).unwrap()
}

async fn service_of(dir: &std::path::Path, mut settings: crate::settings::Settings) -> Service {
    settings.state_dir = Some(dir.to_path_buf());
    settings.owner.token_file = dir.join("owner-token");
    settings.config_path = Some(dir.join("config.toml"));
    Service::new(settings).await.unwrap()
}

/// What one status call costs: wall time, per sub-read, per RPC method.
async fn measure(svc: &Service, counts: &Counts) -> (serde_json::Value, u128, Vec<(String, u128)>) {
    let start = std::time::Instant::now();
    let (res, spans) =
        crate::read_timing::collect(svc.get_onboarding_status(Parameters(OnboardingStatusArgs {
            detail: None,
            machine: Some("demo".into()),
            chain: None,
        })))
        .await;
    let total = start.elapsed().as_millis();
    let body: serde_json::Value =
        serde_json::from_str(&res.unwrap().content[0].as_text().unwrap().text).unwrap();
    let rpc = counts.lock().unwrap().clone();
    let requests: usize = rpc.values().sum();
    eprintln!("total {total} ms, {requests} RPC requests at {LATENCY_MS} ms each");
    for (label, ms) in &spans {
        eprintln!("  {label:<24} {ms:>6} ms");
    }
    for (method, n) in &rpc {
        eprintln!("  rpc {method:<32} x{n}");
    }
    (body, total, spans)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_finished_base_safe_status_is_timed_per_sub_read() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, counts, server) = finished_base_safe(dir.path()).await;
    let (body, _total, spans) = measure(&svc, &counts).await;
    assert_eq!(body["safe"], "demo", "{body}");
    assert!(!spans.is_empty());
    // The request budget of one status call, so growth fails here. The module's root is read twice
    // (the identity probe, shared with the root check, and the batch target).
    let rpc = counts.lock().unwrap().clone();
    let requests: usize = rpc.values().sum();
    // Plus 2: one fee-history read wherever an agent wallet's gas is judged (the fee a send signs with,
    // not the going price).
    assert!(requests <= 34, "{requests} requests: {rpc:?}");
    let budget: &[(&str, usize)] = &[
        ("eth_call:allowedInstrRoot", 2),
        ("eth_call:isModuleEnabled", 2),
        ("eth_call:isOperator", 2),
        ("eth_call:getOwners", 3),
        ("eth_chainId", 3),
        ("eth_gasPrice", 3),
        ("eth_feeHistory", 2),
        ("eth_getBalance", 5),
        ("eth_getCode", 3),
    ];
    for (key, n) in rpc.iter() {
        let most = budget.iter().find(|(k, _)| k == key).map_or(2, |(_, m)| *m);
        assert!(
            *n <= most,
            "{key} asked {n} times (at most {most}): {rpc:?}"
        );
    }
    server.abort();
}

/// The owner page's first screen (`/api/onboarding/rail`) waits on the same
/// per-chain verdicts; timed on their own.
#[tokio::test(flavor = "multi_thread")]
async fn the_rail_verdicts_are_timed() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, counts, server) = finished_base_safe(dir.path()).await;
    let start = std::time::Instant::now();
    let ((operator, _safe, verdicts), spans) =
        crate::read_timing::collect(svc.quick_setup_verdicts("base")).await;
    let total = start.elapsed().as_millis();
    let requests: usize = counts.lock().unwrap().values().sum();
    eprintln!("rail verdicts {total} ms, {requests} RPC requests at {LATENCY_MS} ms each");
    for (label, ms) in &spans {
        eprintln!("  {label:<24} {ms:>6} ms");
    }
    assert_eq!(
        operator,
        Some(super::onboarding_status_timing_tests::operator())
    );
    assert!(!verdicts.is_empty());
    server.abort();
}

/// The futures callers hold for these reads, by size. Printed for the report; the boxed reads keep them small.
#[tokio::test]
async fn the_status_futures_stay_small() {
    let dir = tempfile::tempdir().unwrap();
    let svc = base_service(dir.path(), "http://127.0.0.1:1").await;
    let status = svc.get_onboarding_status(Parameters(OnboardingStatusArgs {
        detail: None,
        machine: Some("demo".into()),
        chain: None,
    }));
    let facts = svc.onboarding_status_for("demo");
    let verdicts = svc.quick_setup_verdicts("base");
    let safes = serde_json::json!(["demo"]);
    let after_mandate = svc.setup_next_after_mandate(&safes);
    let submit = svc.submit_mandate_signature(Parameters(
        crate::tools::write_tools::SubmitMandateSignatureArgs {
            presentation_id: "x".into(),
            signature: "0x00".into(),
            signer_address: None,
        },
    ));
    let gas = svc.gas_health("demo", None);
    let protection = svc.protection_status_with_root("demo", None);
    let facts_only = svc.onboarding_facts_with("demo", true);
    let completion = svc.completion_summary("demo");
    let verify = svc.verify_setup(Parameters(crate::tools::VerifySetupArgs {
        machine: Some("demo".into()),
    }));
    let swap = svc.first_swap_status("base");
    let funding = svc.remaining_operator_funding("base", Address::ZERO, None);
    let portfolio = svc.portfolio_read("demo", crate::portfolio::Freshness::Cached, &[]);
    eprintln!(
        "body sizes: completion_summary {} B, verify_setup {} B, first_swap {} B, operator_funding {} B, portfolio_read {} B",
        std::mem::size_of_val(&completion),
        std::mem::size_of_val(&verify),
        std::mem::size_of_val(&swap),
        std::mem::size_of_val(&funding),
        std::mem::size_of_val(&portfolio),
    );
    eprintln!(
        "more sizes: setup_next_after_mandate {} B, submit_mandate_signature {} B, gas_health {} B, protection_status {} B, onboarding_facts_with {} B",
        std::mem::size_of_val(&after_mandate),
        std::mem::size_of_val(&submit),
        std::mem::size_of_val(&gas),
        std::mem::size_of_val(&protection),
        std::mem::size_of_val(&facts_only),
    );
    eprintln!(
        "future sizes: get_onboarding_status {} B, onboarding_status_for {} B, quick_setup_verdicts {} B",
        std::mem::size_of_val(&status),
        std::mem::size_of_val(&facts),
        std::mem::size_of_val(&verdicts),
    );
    // Boxed: a caller holds a pointer and a few words, not the joined reads.
    assert!(std::mem::size_of_val(&status) <= 128);
    assert!(std::mem::size_of_val(&facts) <= 128);
}

/// On a 25 req/s Base plan, a cold status call reads the chain one request at a time. Two at once
/// only where gas health asks two at once (head and gas price).
#[tokio::test(flavor = "multi_thread")]
async fn a_cold_status_reads_the_chain_as_0_1_7_paced_it() {
    let dir = tempfile::tempdir().unwrap();
    let knobs = Arc::new(Knobs::default());
    let (svc, _counts, server) = finished_base_safe_with(dir.path(), knobs.clone()).await;
    knobs
        .max_in_flight
        .store(0, std::sync::atomic::Ordering::SeqCst);
    let res = svc
        .get_onboarding_status(Parameters(OnboardingStatusArgs {
            detail: None,
            machine: Some("demo".into()),
            chain: None,
        }))
        .await
        .unwrap();
    assert!(!res.content.is_empty());
    let most = knobs
        .max_in_flight
        .load(std::sync::atomic::Ordering::SeqCst);
    eprintln!("most requests in flight at once: {most}");
    assert!(most <= 2, "{most} requests in flight at once");
    server.abort();
}

fn protection_of(body: &serde_json::Value) -> &serde_json::Value {
    let p = &body["protection"];
    assert!(p.is_object(), "protection is never left out: {body}");
    p
}

/// A rate-limited execution check leaves `protection` present, `unknown`,
/// with its reason.
#[tokio::test(flavor = "multi_thread")]
async fn a_rate_limited_execution_check_says_protection_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let knobs = Arc::new(Knobs::default());
    let (svc, counts, server) = finished_base_safe_with(dir.path(), knobs.clone()).await;
    *knobs.limited.lock().unwrap() = vec!["eth_call:isModuleEnabled".into()];
    let (body, _, _) = measure(&svc, &counts).await;
    let p = protection_of(&body);
    assert_eq!(p["status"], "unknown", "{p}");
    assert_eq!(
        p["reason"],
        crate::tools::gas_health::PROTECTION_UNCHECKED,
        "{p}"
    );
    server.abort();
}

/// An execution read that failed for another reason (a revert, a wrong answer) is not "the network
/// was busy": the reason says what could not be read.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_execution_check_is_not_called_busy() {
    let dir = tempfile::tempdir().unwrap();
    let knobs = Arc::new(Knobs::default());
    let (svc, counts, server) = finished_base_safe_with(dir.path(), knobs.clone()).await;
    *knobs.reverted.lock().unwrap() = vec!["eth_call:isModuleEnabled".into()];
    let (body, _, _) = measure(&svc, &counts).await;
    let p = protection_of(&body);
    assert_eq!(p["status"], "unknown", "{p}");
    assert_eq!(
        p["reason"],
        crate::tools::gas_health::PROTECTION_SETUP_UNREAD,
        "{p}"
    );
    server.abort();
}

/// Each read the protection verdict makes, rate limited: `unknown`, never
/// `needs_watchdog` / `watchdog_unverified`.
#[tokio::test(flavor = "multi_thread")]
async fn a_rate_limited_protection_read_is_unknown_never_an_action() {
    let guardian_balance = format!(
        "eth_getBalance:{}",
        format!("{:?}", guardian()).to_lowercase()
    );
    for limited in [guardian_balance.as_str(), "eth_gasPrice", "eth_chainId"] {
        let dir = tempfile::tempdir().unwrap();
        let knobs = Arc::new(Knobs::default());
        let (svc, _counts, server) = finished_base_safe_with(dir.path(), knobs.clone()).await;
        *knobs.limited.lock().unwrap() = vec![limited.to_string()];
        let p = svc.protection_status_with_root("demo", None).await;
        assert_eq!(p["status"], "unknown", "{limited}: {p}");
        server.abort();
    }
}

/// Rootfile fixtures: the permissions in force, and the ones an update would bring.
const IN_FORCE: &str = "base_rootfile.toml";
const UPDATED: &str = "mainnet_rootfile.toml";

/// Save a fixture rootfile as what Orbit composed for the Safe at `ts`; its root.
async fn composed(dir: &std::path::Path, ts: i64, fixture: &str) -> B256 {
    let from = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    std::fs::create_dir_all(dir.join("calibers")).unwrap();
    let to = dir.join(format!("calibers/demo-{ts}.rootfile.toml"));
    std::fs::copy(from.join(fixture), &to).unwrap();
    let source = makinax::ext::RootfileSource::Local(to);
    let lib = crate::instructions::library::InstructionLibrary::load(&source).await;
    lib.unwrap().root()
}

fn install(svc: &Service, id: &str, mut manifest: serde_json::Value) {
    manifest["verification"]["manifest_sig"] = serde_json::json!("");
    let package = crate::packages::registry::InstalledPackage {
        package_id: id.into(),
        version: "test".into(),
        installed_at_unix: 0,
        api_key: None,
        content_hash: None,
        signed_manifest: None,
        manifest: serde_json::from_value(manifest).unwrap(),
    };
    svc.inner.packages.install("demo", package).unwrap();
}

/// [`finished_base_safe_with`] with its packages installed and its permissions composed by Orbit.
async fn finished_with_packages(
    dir: &std::path::Path,
    knobs: Arc<Knobs>,
) -> (Service, Counts, tokio::task::JoinHandle<()>, B256) {
    let (svc, counts, server) = finished_base_safe_with(dir, knobs).await;
    for id in crate::onboard::setup_plan::required_package_ids(8453) {
        let manifest = crate::packages::test_support::demo_manifest(&id, None);
        install(&svc, &id, manifest);
    }
    let root = composed(dir, 100, IN_FORCE).await;
    assert_eq!(svc.libraries()["demo"].root(), root);
    (svc, counts, server, root)
}

/// A finished Safe with an update prepared; `(service, counts, server, in force, prepared)`.
async fn with_a_prepared_update(
    dir: &std::path::Path,
    knobs: Arc<Knobs>,
) -> (Service, Counts, tokio::task::JoinHandle<()>, B256, B256) {
    let (svc, counts, server, root) = finished_with_packages(dir, knobs).await;
    let next = composed(dir, 200, UPDATED).await;
    assert_ne!(root, next);
    crate::tools::finalize_setup::save_update_between(&svc, Some(root), next, 0);
    (svc, counts, server, root, next)
}

/// The watchdog's own record of a healthy check of this Safe by a running process.
fn watchdog_checks(svc: &Service) {
    let cfg = svc.machine_cfg("demo").unwrap();
    let scope = crate::watchdog_runtime::Scope {
        chain_id: 8453,
        safe: cfg.safe,
        module: cfg.module,
        guardian: guardian(),
    };
    let state = svc.settings().state_dir();
    crate::watchdog_runtime::record(&state, "d", vec![scope], None).unwrap();
}

/// The same record, left by a process that is gone.
fn watchdog_stops(svc: &Service) {
    let dir = crate::watchdog_runtime::directory(&svc.settings().state_dir());
    let mut changed = 0;
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(mut v) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        if v["pid"].is_null() {
            continue;
        }
        v["pid"] = 4_000_000.into();
        v["process_start"] = "not-this-process".into();
        std::fs::write(&path, v.to_string()).unwrap();
        changed += 1;
    }
    assert!(changed > 0);
}

/// What the pages list for this status.
fn listed(svc: &Service, status: &serde_json::Value) -> Vec<String> {
    use crate::owner::needs_sources::Listed;
    use crate::owner::overview::{WalletRead, WalletReads, overview};
    let mut status = status.clone();
    // The backup has its own item; it is not what these tests are about.
    status["recovery_backup"] = serde_json::json!({"required": false});
    let reads = WalletReads {
        wallets: vec![WalletRead {
            safe: "demo".into(),
            address: svc.machine_cfg("demo").unwrap().safe.to_checksum(None),
            chain: "base".into(),
            status: Some(status),
            not_confirmed: false,
        }],
        ..Default::default()
    };
    let list = Listed {
        items: vec![],
        unread: vec![],
    };
    let needs = overview(Some(list), &reads, None, 1).needs.unwrap();
    needs.into_iter().map(|n| n.title).collect()
}

/// After a withdrawal the Safe is finished with the permissions in force: protection is read and
/// shown, and the pages ask for nothing. Before it, the waiting update is shown as it was.
#[tokio::test(flavor = "multi_thread")]
async fn a_withdrawn_update_leaves_a_finished_safe_with_its_protection() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, counts, server, root, _) = with_a_prepared_update(dir.path(), Arc::default()).await;
    watchdog_checks(&svc);
    let (waiting, _, _) = measure(&svc, &counts).await;
    let p = &waiting["batch_prerequisites"];
    assert_eq!(p["root_update"]["state"], "waiting", "{p}");
    assert_eq!(p["execution_confirmed"], false, "{p}");
    assert_eq!(svc.root_kept_by_withdrawal("demo", Some(root)), None);
    assert_eq!(
        listed(&svc, &waiting),
        ["Approve a permissions update on Base"]
    );

    assert!(svc.withdraw_waiting_update("demo").await.unwrap().is_some());
    let (body, _, _) = measure(&svc, &counts).await;
    let p = &body["batch_prerequisites"];
    assert_eq!(p["root_update"]["state"], "withdrawn", "{p}");
    assert_eq!(p["first_setup_complete"], true, "{p}");
    assert_eq!(p["execution_confirmed"], true, "{p}");
    assert_eq!(p["local_root_active"], true, "{p}");
    assert_eq!(body["next"], p["root_update"]["next"], "{body}");
    assert_eq!(protection_of(&body)["status"], "healthy", "{body}");
    assert!(listed(&svc, &body).is_empty(), "{:?}", listed(&svc, &body));
    server.abort();
}

/// A watchdog that stopped is listed after a withdrawal like at any other time.
#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_watchdog_is_listed_after_a_withdrawal() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, counts, server, _, _) = with_a_prepared_update(dir.path(), Arc::default()).await;
    watchdog_checks(&svc);
    watchdog_stops(&svc);
    assert!(svc.withdraw_waiting_update("demo").await.unwrap().is_some());
    let (body, _, _) = measure(&svc, &counts).await;
    assert_eq!(protection_of(&body)["status"], "needs_watchdog", "{body}");
    assert_eq!(listed(&svc, &body), ["Protection isn’t running on Base"]);
    server.abort();
}

/// The owner signs the earlier file after all: the withdrawn update is an executed one that Orbit
/// finishes, as without the withdrawal.
#[tokio::test(flavor = "multi_thread")]
async fn a_withdrawn_update_that_ran_after_all_is_an_executed_one() {
    let mut seen = Vec::new();
    for withdraw in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let knobs = Arc::new(Knobs::default());
        let (svc, counts, server, _, next) =
            with_a_prepared_update(dir.path(), knobs.clone()).await;
        if withdraw {
            assert!(svc.withdraw_waiting_update("demo").await.unwrap().is_some());
        }
        *knobs.live_root.lock().unwrap() = Some(next);
        assert_eq!(svc.root_kept_by_withdrawal("demo", Some(next)), None);
        let (body, _, _) = measure(&svc, &counts).await;
        let p = &body["batch_prerequisites"];
        assert_eq!(p["root_update"]["state"], "executed", "{p}");
        assert_eq!(p["execution_confirmed"], true, "{p}");
        // The new permissions are not loaded yet: Orbit still has to finish.
        assert_eq!(p["local_root_active"], false, "{p}");
        seen.push((
            body["current"].clone(),
            body["next"].clone(),
            p["next"].clone(),
        ));
        server.abort();
    }
    assert_eq!(seen[0], seen[1]);
}

/// Only a withdrawn update, over the permissions it would have replaced: never a first setup, never
/// other live permissions, never none.
#[tokio::test(flavor = "multi_thread")]
async fn a_withdrawal_keeps_only_the_permissions_it_would_have_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, counts, server, root, _) = with_a_prepared_update(dir.path(), Arc::default()).await;
    assert!(svc.withdraw_waiting_update("demo").await.unwrap().is_some());
    let kept = |live| svc.root_kept_by_withdrawal("demo", live);
    assert_eq!(kept(Some(root)), Some(root));
    for live in [None, Some(B256::ZERO), Some(B256::repeat_byte(9))] {
        assert_eq!(kept(live), None, "{live:?}");
    }
    // A first setup's batch is not an update: even a mark naming it leaves the setup unfinished.
    let next = composed(dir.path(), 300, UPDATED).await;
    let digest = crate::tools::finalize_setup::save_update_between(&svc, None, next, 0);
    let mark = dir
        .path()
        .join("withdrawn-permission-updates")
        .join(format!("{}.json", hex::encode("demo")));
    std::fs::write(
        mark,
        serde_json::json!({"safe_tx_hash": digest}).to_string(),
    )
    .unwrap();
    assert_eq!(kept(Some(root)), None);
    let (body, _, _) = measure(&svc, &counts).await;
    let p = &body["batch_prerequisites"];
    assert_eq!(p["execution_confirmed"], false, "{p}");
    assert_eq!(p["first_setup_complete"], false, "{p}");
    assert!(body["protection"].is_null(), "{body}");
    assert_eq!(listed(&svc, &body), ["Finish setting up Base"]);
    server.abort();
}

/// A package with positions, picked after setup finished without permissions.
const PICKED: &str = "dialectic/picked-later";

/// A Safe whose setup finished without permissions, its packages having no positions, and then the
/// first permissions update prepared for [`PICKED`]. `selected`: the package went through the
/// selection, so the setup plan names it. `(service, counts, server, prepared, knobs)`.
async fn with_a_first_update(
    dir: &std::path::Path,
    selected: bool,
) -> (
    Service,
    Counts,
    tokio::task::JoinHandle<()>,
    B256,
    Arc<Knobs>,
) {
    use crate::onboard::quick_setup::{QuickSetupState, Receipt, Store};
    use crate::onboard::setup_plan;
    use crate::packages::test_support::{content_only_manifest, demo_manifest};
    let knobs = Arc::new(Knobs {
        live_root: Mutex::new(Some(B256::ZERO)),
        no_rootfile: true,
        ..Default::default()
    });
    let (svc, counts, server) = finished_base_safe_with(dir, knobs.clone()).await;
    let mut ids = setup_plan::required_package_ids(8453);
    for id in &ids {
        install(&svc, id, content_only_manifest(id));
    }
    Store::new(dir.join("quick-setup"))
        .put(&Receipt {
            state: QuickSetupState::BatchProposed,
            chain: "base".into(),
            predicted: None,
            actual: None,
            detail: BTreeMap::new(),
            expected_owners: None,
            inputs: None,
        })
        .unwrap();
    if selected {
        ids.push(PICKED.into());
        let plan = setup_plan::SetupPlan {
            package_ids: ids,
            proposal_transport: setup_plan::ProposalTransport::OwnerExport,
        };
        let finished = setup_plan::LiveSetupFacts {
            live_root_zero: true,
            initial_binding: false,
            rootfile: false,
        };
        setup_plan::select_before_composition(dir, "base", &plan, &finished).unwrap();
    }
    install(&svc, PICKED, demo_manifest(PICKED, None));
    let next = composed(dir, 100, UPDATED).await;
    crate::tools::finalize_setup::save_update_between(&svc, Some(B256::ZERO), next, 0);
    watchdog_checks(&svc);
    (svc, counts, server, next, knobs)
}

/// The first permissions update is shown as waiting until its own permissions are live, whether or
/// not the setup plan names its package. Then it is an executed one.
#[tokio::test(flavor = "multi_thread")]
async fn a_first_update_waits_until_its_permissions_are_live() {
    for selected in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let (svc, counts, server, next, knobs) = with_a_first_update(dir.path(), selected).await;
        let (body, _, _) = measure(&svc, &counts).await;
        let p = &body["batch_prerequisites"];
        assert_eq!(p["configuration_only"], !selected, "{p}");
        assert_eq!(p["root_update"]["state"], "waiting", "{selected}: {p}");
        assert!(!p["root_update"]["tx_builder_json"].is_null(), "{p}");
        assert_eq!(
            listed(&svc, &body),
            ["Approve a permissions update on Base"],
            "{selected}"
        );

        *knobs.live_root.lock().unwrap() = Some(next);
        let (body, _, _) = measure(&svc, &counts).await;
        let p = &body["batch_prerequisites"];
        assert_eq!(p["root_update"]["state"], "executed", "{selected}: {p}");
        server.abort();
    }
}

/// An update that ran and was finalized never reads as waiting again, also when its permissions file
/// isn't the loaded one any more: the owner is not handed the same batch twice.
#[tokio::test(flavor = "multi_thread")]
async fn a_finalized_update_whose_file_is_not_loaded_is_an_executed_one() {
    for first in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let (svc, counts, server, next, knobs) = if first {
            with_a_first_update(dir.path(), true).await
        } else {
            let knobs = Arc::new(Knobs::default());
            let (svc, counts, server, _, next) =
                with_a_prepared_update(dir.path(), knobs.clone()).await;
            (svc, counts, server, next, knobs)
        };
        let path = crate::onboard::zero_root_update::binding_path(dir.path(), "demo");
        let mut bound: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        bound["finalized"] = true.into();
        std::fs::write(&path, bound.to_string()).unwrap();
        *knobs.live_root.lock().unwrap() = Some(next);
        assert!(svc.root_update_pending("demo"), "its file is not loaded");
        let (body, _, _) = measure(&svc, &counts).await;
        let p = &body["batch_prerequisites"];
        assert_eq!(p["root_update"]["state"], "executed", "{first}: {p}");
        assert_eq!(body["current"], "finalize_root_update", "{first}: {body}");
        server.abort();
    }
}

/// Withdrawing it leaves the wallet as it was: set up, without permissions, its protection read and
/// shown, and nothing asked of the owner.
#[tokio::test(flavor = "multi_thread")]
async fn a_withdrawn_first_update_leaves_a_finished_safe_with_its_protection() {
    for selected in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let (svc, counts, server, _, _) = with_a_first_update(dir.path(), selected).await;
        assert!(svc.withdraw_waiting_update("demo").await.unwrap().is_some());
        let (body, _, _) = measure(&svc, &counts).await;
        let p = &body["batch_prerequisites"];
        assert_eq!(p["root_update"]["state"], "withdrawn", "{selected}: {p}");
        assert_eq!(p["execution_confirmed"], true, "{selected}: {p}");
        assert_eq!(p["first_setup_complete"], true, "{selected}: {p}");
        // Nothing is live, so nothing is active and nothing is left to activate.
        assert_eq!(p["local_root_active"], false, "{p}");
        assert_ne!(body["current"], "finalize_setup", "{body}");
        assert_eq!(body["next"], p["root_update"]["next"], "{body}");
        assert_eq!(protection_of(&body)["status"], "healthy", "{body}");
        assert!(listed(&svc, &body).is_empty(), "{:?}", listed(&svc, &body));

        watchdog_stops(&svc);
        let (body, _, _) = measure(&svc, &counts).await;
        assert_eq!(listed(&svc, &body), ["Protection isn’t running on Base"]);
        server.abort();
    }
}

/// Zero live permissions finish a setup only through a withdrawn update from none: not while the
/// update waits, not when the root couldn't be read, and never for a first setup or an update from
/// permissions that are gone.
#[tokio::test(flavor = "multi_thread")]
async fn no_permissions_count_as_kept_only_after_a_withdrawn_first_update() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, counts, server, next, _) = with_a_first_update(dir.path(), true).await;
    let none_kept = |live| svc.no_permissions_kept_by_withdrawal("demo", live);
    assert!(!none_kept(Some(B256::ZERO)), "it still waits");
    assert!(svc.withdraw_waiting_update("demo").await.unwrap().is_some());
    assert!(none_kept(Some(B256::ZERO)));
    assert!(!none_kept(None) && !none_kept(Some(next)));
    for previous in [None, Some(B256::repeat_byte(9))] {
        let digest = crate::tools::finalize_setup::save_update_between(&svc, previous, next, 0);
        let mark = dir
            .path()
            .join("withdrawn-permission-updates")
            .join(format!("{}.json", hex::encode("demo")));
        let named = serde_json::json!({"safe_tx_hash": digest}).to_string();
        std::fs::write(mark, named).unwrap();
        assert!(!none_kept(Some(B256::ZERO)), "{previous:?}");
        let (body, _, _) = measure(&svc, &counts).await;
        let p = &body["batch_prerequisites"];
        assert_eq!(p["execution_confirmed"], false, "{previous:?}: {p}");
    }
    server.abort();
}
