use super::*;
use alloy::primitives::{Address, B256};
use alloy::providers::{Provider, ProviderBuilder};
use alloy::rpc::types::Filter;
use serde_json::{Value, json};
use std::collections::BTreeMap;

const DAYS_OLD: u64 = 151_200;

/// One connection: what it was asked, and how it answers.
#[derive(Default)]
struct Node {
    asked: Vec<String>,
    age: u64,
    settled_age: u64,
    busy: bool,
    delay_ms: u64,
    balance: u64,
    /// Answers by method, before the ones below.
    says: BTreeMap<&'static str, Value>,
}
type Shared = Arc<Mutex<Node>>;

async fn serve(node: Shared) -> url::Url {
    let app = axum::Router::new().route(
        "/",
        axum::routing::post(move |axum::Json(req): axum::Json<Value>| {
            let node = node.clone();
            async move {
                use axum::response::IntoResponse as _;
                let m = req["method"].as_str().unwrap().to_string();
                let delay = {
                    let mut n = node.lock().unwrap();
                    n.asked.push(m.clone());
                    n.delay_ms
                };
                tokio::time::sleep(Duration::from_millis(delay)).await;
                let n = node.lock().unwrap();
                if n.busy {
                    return axum::http::StatusCode::TOO_MANY_REQUESTS.into_response();
                }
                let mut body = if let Some(v) = n.says.get(m.as_str()) {
                    v.clone()
                } else {
                    json!({"result": match m.as_str() {
                        "eth_getBlockByNumber" => {
                            let settled = req["params"][0] != "latest";
                            let age = if settled { n.settled_age } else { n.age };
                            let at = chrono::Utc::now().timestamp().unsigned_abs() - age;
                            let mut b = serde_json::to_value(
                                alloy::rpc::types::Block::<alloy::rpc::types::Transaction>::default(),
                            )
                            .unwrap();
                            b["timestamp"] = json!(format!("{at:#x}"));
                            b
                        }
                        "eth_getCode" => json!("0x01"),
                        "eth_getLogs" => json!([]),
                        _ => json!(format!("{:#x}", n.balance)),
                    }})
                };
                body["jsonrpc"] = json!("2.0");
                body["id"] = req["id"].clone();
                axum::Json(body).into_response()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    forget(&url);
    url.parse().unwrap()
}

struct Two {
    a: Shared,
    b: Shared,
    p: crate::chain::RootProvider,
}

async fn two(free: bool, a: Node, b: Node) -> Two {
    let (a, b): (Shared, Shared) = (Arc::new(Mutex::new(a)), Arc::new(Mutex::new(b)));
    let urls = [serve(a.clone()).await, serve(b.clone()).await];
    let list: Vec<String> = urls.iter().map(|u| u.to_string()).collect();
    let raw = makinax::ext::provider_from_endpoints(&list, "t").unwrap();
    let all = Paced::new(raw.client().transport().clone(), &list);
    let client = alloy::rpc::client::RpcClient::new(OneFirst::with(all, &urls, free, true), false);
    let p = ProviderBuilder::new().connect_client(client).erased();
    Two { a, b, p }
}

fn node(balance: u64) -> Node {
    Node {
        balance,
        ..Default::default()
    }
}

fn asked(n: &Shared, method: &str) -> usize {
    let n = n.lock().unwrap();
    n.asked.iter().filter(|m| *m == method).count()
}

async fn balance(t: &Two) -> u64 {
    t.p.get_balance(Address::ZERO).await.unwrap().to()
}

#[tokio::test]
async fn a_plain_read_asks_one_connection() {
    let t = two(false, node(1), node(2)).await;
    for _ in 0..5 {
        assert_eq!(balance(&t).await, 1);
    }
    assert_eq!(asked(&t.a, "eth_getBalance"), 5);
    assert_eq!(asked(&t.a, "eth_getBlockByNumber"), 1, "its age, once");
    assert!(t.b.lock().unwrap().asked.is_empty());
}

/// A final block is minutes old even on a connection that keeps up.
#[tokio::test]
async fn a_normal_final_block_puts_nobody_second() {
    let mut a = node(1);
    a.settled_age = 1_500;
    let t = two(false, a, node(2)).await;
    let tag = alloy::eips::BlockNumberOrTag::Finalized;
    assert!(t.p.get_block_by_number(tag).await.unwrap().is_some());
    assert_eq!(balance(&t).await, 1);
    assert!(t.b.lock().unwrap().asked.is_empty());
}

/// The network stands still: every newest block is old, and reads still get their answer.
#[tokio::test]
async fn a_network_that_stands_still_blocks_no_read() {
    let (mut a, mut b) = (node(1), node(1));
    (a.age, b.age) = (DAYS_OLD, DAYS_OLD);
    let t = two(false, a, b).await;
    assert_eq!(balance(&t).await, 1);
}

/// A list with a loopback connection isn't judged by age, but the next one still steps in.
#[tokio::test]
async fn a_local_connection_that_refuses_or_hangs_is_followed_by_the_next() {
    for busy in [true, false] {
        let mut first = node(1);
        (first.busy, first.age) = (busy, DAYS_OLD);
        first.delay_ms = if busy { 0 } else { 60_000 };
        let list = [
            serve(Arc::new(Mutex::new(first))).await.to_string(),
            serve(Arc::new(Mutex::new(node(2)))).await.to_string(),
        ];
        let raw = makinax::ext::provider_from_endpoints(&list, "t").unwrap();
        let p = one_first_provider(&raw, &list);
        let got: u64 = p.get_balance(Address::ZERO).await.unwrap().to();
        assert_eq!(got, 2);
    }
}

/// The watchdog builds its own readers: neither its checks nor its pause ask one connection first.
#[test]
fn the_watchdog_never_asks_one_connection_first() {
    let watchdog = include_str!("../bin/watchdog.rs");
    for way_in in ["Providers", "one_first"] {
        assert!(!watchdog.contains(way_in), "{way_in}");
    }
    assert!(watchdog.contains("provider_from_endpoints"));
}

#[tokio::test]
async fn a_refusal_asks_the_next_one() {
    let t = two(false, node(1), node(2)).await;
    t.a.lock().unwrap().busy = true;
    assert_eq!(balance(&t).await, 2);
    assert_eq!(asked(&t.a, "eth_getBalance"), 1, "not asked again first");
}

#[tokio::test]
async fn a_connection_that_hangs_costs_the_short_wait_only() {
    let mut slow = node(1);
    slow.delay_ms = 60_000;
    let t = two(false, slow, node(2)).await;
    for _ in 0..LATE_IN_A_ROW {
        let started = std::time::Instant::now();
        assert_eq!(balance(&t).await, 2);
        // Once more for its age on the first read.
        assert!(started.elapsed() < SECOND_AFTER * 2 + Duration::from_secs(1));
    }
    assert_eq!(balance(&t).await, 2);
    assert_eq!(
        asked(&t.a, "eth_getBalance"),
        LATE_IN_A_ROW as usize,
        "then it goes second"
    );
}

/// Its newest block shows that it is behind, so it is second for every other read, too.
#[tokio::test]
async fn a_connection_that_is_behind_goes_second() {
    for (free, age) in [
        (false, DAYS_OLD),
        (true, DAYS_OLD),
        (false, NEWEST_MAX_AGE_S + 30),
    ] {
        let mut old = node(1);
        old.age = age;
        let t = two(free, old, node(2)).await;
        assert_eq!(balance(&t).await, 2);
        assert_eq!(asked(&t.a, "eth_getBalance"), 0);
    }
}

#[tokio::test]
async fn an_old_final_block_is_no_answer() {
    use alloy::eips::BlockNumberOrTag::{Finalized, Latest, Safe};
    let mut old = node(1);
    old.settled_age = DAYS_OLD;
    let t = two(false, old, node(2)).await;
    let now = chrono::Utc::now().timestamp().unsigned_abs();
    for tag in [Safe, Finalized] {
        let b = t.p.get_block_by_number(tag).await.unwrap().unwrap();
        assert!(now.saturating_sub(b.header.timestamp) < 60);
    }
    // It gave an old block, so it goes second for the next read.
    assert_eq!(balance(&t).await, 2);

    // Both old: a settled block couldn't be checked, the newest one still shows.
    {
        let mut b = t.b.lock().unwrap();
        (b.settled_age, b.age) = (DAYS_OLD + 60, DAYS_OLD + 60);
        t.a.lock().unwrap().age = DAYS_OLD;
    }
    let e = t.p.get_block_by_number(Finalized).await.unwrap_err();
    assert!(e.to_string().contains(NO_RECENT_SETTLED), "{e}");
    let b = t.p.get_block_by_number(Latest).await.unwrap().unwrap();
    let age = chrono::Utc::now().timestamp().unsigned_abs() - b.header.timestamp;
    assert!(age.abs_diff(DAYS_OLD) < 30, "{age}");
}

#[tokio::test]
async fn nothing_there_asks_the_next_one() {
    let mut empty = node(1);
    empty.says.insert("eth_getCode", json!({"result":"0x"}));
    let t = two(false, empty, node(2)).await;
    let code = t.p.get_code_at(Address::ZERO).await.unwrap();
    assert_eq!(code.as_ref(), [1]);
    assert!(t.p.get_logs(&Filter::new()).await.unwrap().is_empty());
    assert_eq!(asked(&t.b, "eth_getLogs"), 1);
}

/// One connection is a block behind: a read at the newer block comes from the other, a revert is
/// the answer.
#[tokio::test]
async fn a_missing_block_asks_the_next_one_and_a_revert_does_not() {
    let missing = json!({"error":{"code":-32000,"message":"header not found"}});
    let mut behind = node(1);
    behind.says.insert("eth_call", missing);
    let mut other = node(2);
    other.says.insert("eth_call", json!({"result":"0x02"}));
    let t = two(false, behind, other).await;
    let call = || {
        t.p.call(Default::default())
            .block(alloy::eips::BlockId::number(11))
    };
    assert_eq!(call().await.unwrap().as_ref(), [2]);
    let revert = json!({"error":{"code":3,"message":"execution reverted","data":"0x01"}});
    t.a.lock().unwrap().says.insert("eth_call", revert);
    assert!(call().await.is_err());
    assert_eq!(asked(&t.b, "eth_call"), 1);
}

/// A connection that answers a call with its own trouble isn't the contract's answer. A call that
/// ran and failed is, also without data. When every one fails, the first one's error is given.
#[tokio::test]
async fn a_connections_own_error_asks_the_next_one_and_a_failed_call_does_not() {
    let error = |code: i64, m: &str| json!({"error":{"code":code,"message":m}});
    for (code, message, next_is_asked) in [
        (-32603, "internal error", true),
        (-32000, "unauthorized", true),
        (-32000, "execution reverted", false),
        (-32000, "out of gas", false),
        (-32015, "invalid opcode: INVALID", false),
        (3, "it failed", false),
    ] {
        let (mut a, mut b) = (node(1), node(2));
        a.says.insert("eth_call", error(code, message));
        b.says.insert("eth_call", json!({"result":"0x02"}));
        let t = two(false, a, b).await;
        let got = t.p.call(Default::default()).await;
        assert_eq!(got.is_ok(), next_is_asked, "{message}");
        assert_eq!(asked(&t.b, "eth_call"), usize::from(next_is_asked));
        if next_is_asked {
            t.b.lock()
                .unwrap()
                .says
                .insert("eth_call", error(-32603, "the second one's trouble"));
            let e = t.p.call(Default::default()).await.unwrap_err();
            assert!(e.to_string().contains(message), "{e}");
        }
    }
}

#[tokio::test]
async fn what_only_one_may_know_is_still_asked_of_all() {
    let mut nodes = [node(1), node(1)];
    for n in &mut nodes {
        for m in ["eth_getTransactionReceipt", "eth_getTransactionByHash"] {
            n.says.insert(m, json!({"result":null}));
        }
    }
    let [a, b] = nodes;
    let t = two(false, a, b).await;
    let _ = t.p.get_transaction_receipt(B256::ZERO).await;
    let _ = t.p.get_transaction_by_hash(B256::ZERO).await;
    let _ = t.p.get_transaction_count(Address::ZERO).await;
    let _ = t.p.estimate_gas(Default::default()).await;
    let _ =
        t.p.get_balance(Address::ZERO)
            .block_id(alloy::eips::BlockId::finalized())
            .await;
    for m in [
        "eth_getTransactionReceipt",
        "eth_getTransactionByHash",
        "eth_getTransactionCount",
        "eth_estimateGas",
        "eth_getBalance",
    ] {
        // The one that answers second may be cut off only after it was asked.
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!((asked(&t.a, m), asked(&t.b, m)), (1, 1), "{m}");
    }
}

/// On the free list the connection that is held back goes second; the owner's list keeps its order.
#[tokio::test]
async fn only_the_free_list_moves_on_from_a_connection_that_is_held_back() {
    for free in [false, true] {
        let urls = [serve(Arc::default()).await, serve(Arc::default()).await];
        let list: Vec<String> = urls.iter().map(|u| u.to_string()).collect();
        let raw = makinax::ext::provider_from_endpoints(&list, "t").unwrap();
        let all = Paced::new(raw.client().transport().clone(), &list);
        let reads = OneFirst::with(all, &urls, free, true);
        assert_eq!(reads.order()[0].url, urls[0]);
        bucket(&list[0]).on_rate_limited(Some(Duration::from_secs(1)));
        assert_eq!(reads.order()[0].url, urls[usize::from(free)]);
    }
}
