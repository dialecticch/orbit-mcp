//! The funding plan's Safe top-up runs through simulate on a 2 MiB tokio worker stack without
//! overflowing it. Drives the owner page's route, `POST /api/console/run_funding_plan`, with an
//! approved plan whose first line is the Safe top-up, and measures how deep the worker's stack is
//! where Orbit hands the trial run to makinax.
use super::*;
use crate::onboard::funding_plan as fp;
use alloy::primitives::{Address, Bytes, U256};
use alloy::sol_types::{SolCall, SolValue};

const OPERATOR: Address = Address::repeat_byte(0x0a);
const OWNER: Address = Address::repeat_byte(0x0e);
const GUARDIAN: Address = Address::repeat_byte(0x0b);
const SAFE: &str = "0x5aFE00000000000000000000000000000000A001";
const MODULE: &str = "0x5AfE00000000000000000000000000000000b001";
/// The owner page's token in this fixture (hex as on disk).
const TOKEN: [u8; 32] = [0x5e; 32];
/// tokio's default worker stack, the one that overflowed.
const CRASHED_WORKER_STACK: usize = 2 << 20;
/// What the walk into simulate may use of a worker's stack. makinax's own
/// calls below the mark (eth_call, reqwest, url parsing) and the rest of a
/// send need room under it.
const DEPTH_BUDGET: usize = 512 << 10;

/// A Base network that answers every read: the agent's wallet holds 1 gwei,
/// gas costs 1 wei, and every other contract call returns zero words.
async fn base_rpc() -> (String, tokio::task::JoinHandle<()>) {
    use crate::chain::module::{IMakinaXModule, ISafe};
    let app = axum::Router::new().route(
        "/",
        axum::routing::post(
            |axum::Json(rpc): axum::Json<serde_json::Value>| async move {
                let one = |m: &serde_json::Value| -> serde_json::Value {
                    let result = match m["method"].as_str().unwrap_or_default() {
                        "eth_chainId" => serde_json::json!("0x2105"),
                        "eth_blockNumber" => serde_json::json!("0x1000"),
                        "eth_getLogs" => serde_json::json!([]),
                        "eth_gasPrice" | "eth_maxPriorityFeePerGas" => serde_json::json!("0x1"),
                        "eth_getBalance" => serde_json::json!("0x3b9aca00"),
                        "eth_getCode" => serde_json::json!("0x6080"),
                        "eth_getTransactionCount" => serde_json::json!("0x0"),
                        "eth_estimateGas" => serde_json::json!("0x5208"),
                        "eth_getTransactionReceipt" => serde_json::Value::Null,
                        "eth_getBlockByNumber" => {
                            let mut block = alloy::rpc::types::Block::<
                                alloy::rpc::types::Transaction,
                            >::default();
                            block.header.inner.number = 0x1000;
                            block.header.inner.timestamp = chrono::Utc::now().timestamp() as u64;
                            serde_json::to_value(block).unwrap()
                        }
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
                            let value = if sel == ISafe::getOwnersCall::SELECTOR {
                                vec![OWNER].abi_encode()
                            } else if sel == ISafe::isModuleEnabledCall::SELECTOR
                                || sel == IMakinaXModule::isOperatorCall::SELECTOR
                                || sel == IMakinaXModule::isGuardianCall::SELECTOR
                            {
                                true.abi_encode()
                            } else {
                                U256::ZERO.abi_encode()
                            };
                            serde_json::json!(Bytes::from(value))
                        }
                        _ => serde_json::json!(format!("0x{:064x}", 0)),
                    };
                    serde_json::json!({"jsonrpc": "2.0", "id": m["id"], "result": result})
                };
                axum::Json(match rpc.as_array() {
                    Some(batch) => serde_json::Value::Array(batch.iter().map(one).collect()),
                    None => one(&rpc),
                })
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

/// The Gas Top Up leaf the plan sends through (a Harvest, as the package's).
const TOP_UP_ACTION: &str = "gas_top_up.unwrap_and_transfer_native_fixed.operator";

/// The Base fixture root plus a Gas Top Up harvest leaf.
fn rootfile(dir: &std::path::Path) -> std::path::PathBuf {
    let base = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/base_rootfile.toml"
    ))
    .unwrap();
    let leaf = r#"
[instructions.gas_top_up.unwrap_and_transfer_native_fixed.operator]
position_id = "7"
description = "Gas Top Up to the agent"
is_debt = false
group_id = "0"
instruction_type = 2
affected_tokens = []
position_tokens = []
commands = [
  "0x70a082310102ff0000000002fefec33668e22677c4762d0853d56245a800ff08",
]
state = [
  "0x",
  "0xffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
  "0x000000000000000000000000e599729C2EF323B5758211ee4908CF384Eb18E44",
]
bitmap = "0"
inputs_slots = []
"#;
    let path = dir.join("rootfile.toml");
    std::fs::write(&path, format!("{base}{leaf}")).unwrap();
    path
}

async fn base_service(dir: &std::path::Path, rpc: &str) -> Service {
    let rootfile = rootfile(dir);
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
safe = "{SAFE}"
module = "{MODULE}"
guardian_address = "{GUARDIAN}"
rootfile = "local:{rootfile}"
default_context = true
"#,
        db = dir.join("t.db").display(),
        audit = dir.join("audit.jsonl").display(),
        pkgs = dir.join("pkgs").display(),
        rootfile = rootfile.display(),
    );
    let mut settings: crate::settings::Settings = toml::from_str(&toml).unwrap();
    settings.state_dir = Some(dir.to_path_buf());
    settings.owner.token_file = dir.join("owner-token");
    settings.config_path = Some(dir.join("config.toml"));
    std::fs::write(
        dir.join("owner-token"),
        alloy::primitives::hex::encode(TOKEN),
    )
    .unwrap();
    let svc = Service::new(settings).await.unwrap();
    svc.pipeline_handle().write().unwrap().operator = Some(OPERATOR);
    svc.set_test_operator(Some(OPERATOR));
    svc
}

/// The approval key, derived from the owner page's token as it is on disk.
fn key() -> Vec<u8> {
    crate::owner::derive_funding_plan_key(alloy::primitives::hex::encode(TOKEN).as_bytes()).to_vec()
}

/// A Base spend the top-up is sized for (it waits for the top-up first).
fn guardian_line() -> Line {
    Line {
        id: "guardian:base".into(),
        kind: Kind::Guardian,
        chain: "base".into(),
        chain_id: 8453,
        from_chain: "base".into(),
        recipient: Some(GUARDIAN),
        endpoint: None,
        safe_address: None,
        // More than the agent holds, so the top-up is due.
        amount_cap: U256::from(1_000_000_000_000u64),
        deliver_cap: None,
        fee_cap: U256::from(20u64),
        reserve_kept: U256::from(200u64),
        gas_ceiling: Some(U256::from(10u64)),
        relay_fee_cap: None,
        top_up: None,
    }
}

/// An approved plan whose first line is the Safe top-up: the Safe already
/// holds the wrapped native, so the top-up's sends go straight to
/// `send_through_policy` (simulate, then execute), as after its swap.
async fn approved_top_up_plan(svc: &Service, dir: &std::path::Path) {
    // The Gas Top Up the Safe's root signs (a stub network can't serve one).
    let action = TOP_UP_ACTION.to_string();
    let wrapped = Address::repeat_byte(4);
    let per_call = U256::from(1_000u64);
    let cfg = svc.settings().machines["demo"].clone();
    crate::tools::base_gas_top_up::set_test_top_up_source(
        dir,
        crate::tools::base_gas_top_up::TopUpSource {
            machine: "demo".into(),
            cfg: cfg.clone(),
            action: action.clone(),
            per_call,
            wrapped,
            held: Some(U256::from(1_000_000u64)),
            operator_can_send: true,
            min_interval: None,
            timer: crate::tools::base_gas_top_up::TopUpTimer::Clear,
        },
    );
    let top_up = fp::top_up_line(
        OPERATOR,
        cfg.safe,
        fp::TopUpTerms {
            action,
            wrapped,
            per_call,
            calls: 2,
            swap: None,
        },
        U256::from(100_000_000u64),
    );
    let r = Record::new(fp::Terms::new(
        OPERATOR,
        vec![top_up, guardian_line()],
        now(),
    ))
    .unwrap();
    fp::replace(dir, &key(), &r, |_| Ok(())).unwrap();
    svc.approve_funding_plan_for_owner(r.digest).await.unwrap();
}

#[test]
fn the_top_up_reaches_simulate_on_a_two_mib_worker_with_room_to_spare() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_stack_size(CRASHED_WORKER_STACK)
        .on_thread_start(crate::stack_probe::watch_this_thread)
        .enable_all()
        .build()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (body, status) = runtime.block_on(async {
        let (rpc, server) = base_rpc().await;
        let svc = base_service(dir.path(), &rpc).await;
        approved_top_up_plan(&svc, dir.path()).await;
        let port = crate::owner::spawn(crate::owner::Substrate::Orbit(svc), 0)
            .await
            .unwrap();
        let answer = reqwest::Client::new()
            .post(format!(
                "http://127.0.0.1:{port}/api/console/run_funding_plan"
            ))
            .bearer_auth(alloy::primitives::hex::encode(TOKEN))
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap();
        let status = answer.status().as_u16();
        let body: serde_json::Value = answer.json().await.unwrap();
        server.abort();
        (body, status)
    });
    // The process is still here: no worker overflowed. Now how close it came.
    let (depth, marks) = crate::stack_probe::deepest_mark()
        .unwrap_or_else(|| panic!("the top-up never reached simulate ({status}): {body}"));
    eprintln!(
        "0.1.8 stable: run_funding_plan's top-up reached simulate {marks}x; deepest worker stack there {depth} B of {CRASHED_WORKER_STACK} B"
    );
    assert!(
        depth <= DEPTH_BUDGET,
        "the walk into simulate used {depth} B of a {CRASHED_WORKER_STACK} B worker stack; box the large futures on it"
    );
    let steps = body["steps"].as_array().cloned().unwrap_or_default();
    assert_eq!(
        steps.first().map(|s| s["id"].clone()),
        Some(fp::TOP_UP_ID.into()),
        "{body}"
    );
}

/// The futures on that walk, by size (printed for the report), and what a
/// caller holds once it awaits them through `on_heap`: one pointer.
#[tokio::test]
async fn the_walks_futures_are_held_as_one_pointer() {
    use crate::heap_future::on_heap;
    let dir = tempfile::tempdir().unwrap();
    let svc = base_service(dir.path(), "http://127.0.0.1:1").await;
    let ctx = svc.pipeline();
    let stall = crate::writes::timings::StallMarker::new();
    let call = crate::writes::CallSpec::Harvest {
        action: TOP_UP_ACTION.into(),
        params: Default::default(),
        swap_orders: vec![],
    };
    let core = || crate::writes::ExecuteArgsCore {
        sim_receipt: "r".into(),
        idempotency_key: "k".into(),
        initiator: "agent".into(),
        target: crate::writes::ExecTarget::Mainnet,
    };
    let sizes = [
        (
            "funding_plan_run",
            std::mem::size_of_val(&svc.funding_plan_run()),
        ),
        (
            "top_up_send",
            std::mem::size_of_val(&svc.top_up_send("demo", TOP_UP_ACTION, "k".into())),
        ),
        (
            "swap_into_wrapped",
            std::mem::size_of_val(&svc.swap_into_wrapped(
                "demo",
                Address::ZERO,
                Address::ZERO,
                U256::ZERO,
                U256::ZERO,
                None,
                |_| String::new(),
            )),
        ),
        (
            "simulate_with_policy",
            std::mem::size_of_val(&crate::pipeline::simulate_with_policy(
                &ctx,
                "demo",
                &call,
                None,
                OPERATOR,
                crate::writes::ExecTarget::Mainnet,
                &stall,
            )),
        ),
        (
            "execute_with_policy",
            std::mem::size_of_val(&crate::pipeline::execute_with_policy(
                &ctx,
                "demo",
                &call,
                core(),
                &stall,
            )),
        ),
    ];
    for (name, size) in sizes {
        eprintln!("0.1.8 stable: {name}'s future is {size} B");
    }
    let held = [
        std::mem::size_of_val(&on_heap(|| svc.funding_plan_run())),
        std::mem::size_of_val(&on_heap(|| {
            crate::pipeline::execute_with_policy(&ctx, "demo", &call, core(), &stall)
        })),
    ];
    assert!(
        held.iter().all(|&h| h == 2 * std::mem::size_of::<usize>()),
        "{held:?}"
    );
}
