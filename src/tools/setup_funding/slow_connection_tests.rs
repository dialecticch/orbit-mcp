//! The funding answer over a connection that refuses, hangs, or loses the block.
use super::*;
use crate::chain::module::{IERC20, IMakinaXModule, IOracleRegistry, ISafe};
use alloy::{
    primitives::{B256, Bytes},
    sol_types::SolCall,
};
use axum::{http::StatusCode, response::IntoResponse as _};
use std::sync::{Arc, Mutex};

/// What the stand-in does with one request.
enum Does {
    Answer,
    /// HTTP 429, with this many seconds of `Retry-After`.
    Busy(u32),
    Hang,
    Error(&'static str),
}
/// One request as the stand-in saw it: its method, or the call's name with its token.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Seen {
    what: String,
    block: String,
}
struct Chain {
    /// The newest block. A balance is worth its block number, so mixed blocks show.
    head: u64,
    /// The first byte of every block hash.
    fork: u8,
    latency: Duration,
    /// Every request, and every one that was answered.
    asked: Vec<Seen>,
    answered: Vec<Seen>,
}
type Rule = Arc<dyn Fn(&Chain, &Seen) -> Does + Send + Sync>;
struct Rig {
    _dir: tempfile::TempDir,
    service: Service,
    chain: Arc<Mutex<Chain>>,
    rule: Arc<Mutex<Rule>>,
    server: tokio::task::JoinHandle<()>,
}
impl Drop for Rig {
    fn drop(&mut self) {
        self.server.abort();
    }
}

fn scope() -> Scope {
    Scope {
        safe: "demo".into(),
        expected_safe: Address::with_last_byte(1),
        module: Address::with_last_byte(2),
        expected_chain_id: 1,
    }
}
fn quick() -> Limits {
    Limits {
        reads: Duration::from_secs(3),
        one: Duration::from_millis(300),
        pause: Duration::from_millis(20),
    }
}
fn number(v: &Value) -> u64 {
    u64::from_str_radix(v.as_str().unwrap().trim_start_matches("0x"), 16).unwrap()
}
fn seen(req: &Value) -> Seen {
    let method = req["method"].as_str().unwrap();
    if method != "eth_call" {
        let at = if method == "eth_getBlockByNumber" {
            0
        } else {
            1
        };
        return Seen {
            what: method.into(),
            block: req["params"][at].as_str().unwrap_or_default().into(),
        };
    }
    let to = req["params"][0]["to"].as_str().unwrap().to_lowercase();
    let input = input(req);
    let four: [u8; 4] = input[..4].try_into().unwrap();
    let what = match four {
        IERC20::balanceOfCall::SELECTOR => format!("balance {to}"),
        IERC20::symbolCall::SELECTOR => format!("symbol {to}"),
        IERC20::decimalsCall::SELECTOR => format!("decimals {to}"),
        ISafe::isModuleEnabledCall::SELECTOR => "enabled".into(),
        IOracleRegistry::isFeedRouteRegisteredCall::SELECTOR => "registered".into(),
        ISafe::getOwnersCall::SELECTOR | ISafe::getThresholdCall::SELECTOR => "owners".into(),
        IMakinaXModule::getSwapperTargetsCall::SELECTOR => "swapper".into(),
        _ => "other call".into(),
    };
    Seen {
        what,
        block: req["params"][1].as_str().unwrap_or_default().into(),
    }
}
fn input(req: &Value) -> Bytes {
    let call = &req["params"][0];
    call.get("input")
        .or_else(|| call.get("data"))
        .unwrap()
        .as_str()
        .unwrap()
        .parse()
        .unwrap()
}
fn answer(chain: &Chain, req: &Value, s: &Seen) -> std::result::Result<Value, &'static str> {
    use alloy::sol_types::SolValue as _;
    Ok(match req["method"].as_str().unwrap() {
        "eth_chainId" => json!("0x1"),
        "eth_blockNumber" => json!(format!("0x{:x}", chain.head)),
        "eth_getBlockByNumber" => {
            let n = number(&req["params"][0]);
            let mut block = alloy::rpc::types::Block::<alloy::rpc::types::Transaction>::default();
            block.header.inner.number = n;
            block.header.hash =
                B256::with_last_byte(n as u8) | B256::right_padding_from(&[chain.fork]);
            serde_json::to_value(block).unwrap()
        }
        "eth_getCode" => json!("0x6000"),
        "eth_call" => {
            let value = match s.what.split(' ').next().unwrap() {
                "balance" => U256::from(number(&req["params"][1])).abi_encode(),
                "symbol" => "TKN".to_string().abi_encode(),
                "decimals" => U256::from(6).abi_encode(),
                "enabled" => U256::from(1).abi_encode(),
                "registered" => U256::ZERO.abi_encode(),
                _ => return Err("not read by this check"),
            };
            json!(Bytes::from(value))
        }
        _ => return Err("history unavailable"),
    })
}

async fn rig(rule: impl Fn(&Chain, &Seen) -> Does + Send + Sync + 'static) -> Rig {
    let chain = Arc::new(Mutex::new(Chain {
        head: 7,
        fork: 3,
        latency: Duration::ZERO,
        asked: vec![],
        answered: vec![],
    }));
    let rule: Arc<Mutex<Rule>> = Arc::new(Mutex::new(Arc::new(rule)));
    let (c, r) = (chain.clone(), rule.clone());
    let app = axum::Router::new().route(
        "/",
        axum::routing::post(move |axum::Json(req): axum::Json<Value>| {
            let (c, r) = (c.clone(), r.clone());
            async move {
                let s = seen(&req);
                let rule = r.lock().unwrap().clone();
                let (does, wait) = {
                    let mut c = c.lock().unwrap();
                    c.asked.push(s.clone());
                    (rule(&c, &s), c.latency)
                };
                tokio::time::sleep(wait).await;
                let fail = |m: &str| {
                    axum::Json(
                        json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":-32000,"message":m}}),
                    )
                    .into_response()
                };
                match does {
                    Does::Busy(after) => (
                        StatusCode::TOO_MANY_REQUESTS,
                        [("retry-after", after.to_string())],
                        "",
                    )
                        .into_response(),
                    Does::Hang => {
                        tokio::time::sleep(Duration::from_secs(60)).await;
                        fail("late")
                    }
                    Does::Error(m) => fail(m),
                    Does::Answer => {
                        let mut c = c.lock().unwrap();
                        match answer(&c, &req, &s) {
                            Ok(v) => {
                                c.answered.push(s);
                                axum::Json(json!({"jsonrpc":"2.0","id":req["id"],"result":v}))
                                    .into_response()
                            }
                            Err(m) => fail(m),
                        }
                    }
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    crate::chain::pacing::forget(&url);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let dir = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let mut settings = crate::tools::tests::offline_service(dir.path())
        .await
        .settings();
    settings
        .rpc_urls
        .insert("mainnet".into(), crate::settings::Endpoints::One(url));
    let service = Service::new(settings).await.unwrap();
    Rig {
        _dir: dir,
        service,
        chain,
        rule,
        server,
    }
}
impl Rig {
    async fn check(&self) -> Result<Value> {
        self.service
            .setup_funding_balances_within(&scope(), quick())
            .await
    }
    fn now(&self, rule: impl Fn(&Chain, &Seen) -> Does + Send + Sync + 'static) {
        *self.rule.lock().unwrap() = Arc::new(rule);
    }
    fn clear(&self) {
        let mut c = self.chain.lock().unwrap();
        c.asked.clear();
        c.answered.clear();
    }
    fn asked(&self, what: &str) -> Vec<Seen> {
        let c = self.chain.lock().unwrap();
        let hits = c.asked.iter().filter(|s| s.what.starts_with(what));
        hits.cloned().collect()
    }
    /// One token this wallet's check asks for.
    async fn a_token(&self) -> String {
        let all = self.check().await.unwrap();
        assert_eq!(complete(&all), json!(true), "{all}");
        let token = all["balances"][0]["address"]
            .as_str()
            .unwrap()
            .to_lowercase();
        self.clear();
        token
    }
}
fn complete(v: &Value) -> Value {
    v["balance_observation"]["complete_for_requested_tokens"].clone()
}
fn missing(v: &Value) -> Vec<(String, String)> {
    let text = |m: &Value, k: &str| m[k].as_str().unwrap().to_lowercase();
    v["balance_observation"]["missing"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| (text(m, "address"), text(m, "reason")))
        .collect()
}
fn raws(v: &Value) -> BTreeSet<String> {
    let rows = v["balances"].as_array().unwrap();
    rows.iter()
        .map(|b| b["raw"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn every_third_read_refused_still_finishes() {
    let r = rig(|c, _| {
        if c.asked.len().is_multiple_of(3) {
            Does::Busy(0)
        } else {
            Does::Answer
        }
    })
    .await;
    let v = r.check().await.unwrap();
    assert_eq!(complete(&v), json!(true), "{v}");
    assert_eq!(v["balance_observation"]["missing"], json!([]));
    assert_eq!(raws(&v), BTreeSet::from(["7".to_string()]));
    // Each balance was answered once: nothing that worked was read again.
    let c = r.chain.lock().unwrap();
    let balances: Vec<_> = (c.answered.iter())
        .filter(|s| s.what.starts_with("balance"))
        .map(|s| &s.what)
        .collect();
    assert_eq!(
        balances.iter().collect::<BTreeSet<_>>().len(),
        balances.len()
    );
}

#[tokio::test]
async fn a_read_that_never_answers_is_named_and_the_rest_is_there() {
    let r = rig(|_, _| Does::Answer).await;
    let token = r.a_token().await;
    let stuck = format!("balance {token}");
    r.now(move |_, s| {
        if s.what == stuck {
            Does::Hang
        } else {
            Does::Answer
        }
    });
    let v = r.check().await.unwrap();
    assert_eq!(complete(&v), json!(false));
    assert_eq!(
        missing(&v),
        [(
            token.clone(),
            "the connection did not answer in time".into()
        )]
    );
    let rows = v["balances"].as_array().unwrap();
    assert!(
        rows.iter()
            .all(|b| b["address"].as_str().unwrap().to_lowercase() != token)
    );
    assert_eq!(v["balance_observation"]["status"], "observed");
}

#[tokio::test]
async fn the_next_check_reads_only_what_is_missing_at_the_same_block() {
    let r = rig(|_, _| Does::Answer).await;
    let token = r.a_token().await;
    let refused = format!("balance {token}");
    let again = refused.clone();
    r.now(move |_, s| {
        if s.what == refused {
            Does::Busy(0)
        } else {
            Does::Answer
        }
    });
    let first = r.check().await.unwrap();
    assert_eq!(missing(&first).len(), 1);
    assert_eq!(first["data_age_seconds"], 0);
    // The connection recovers, and the chain has moved on.
    r.clear();
    r.chain.lock().unwrap().head = 9;
    r.now(|_, _| Does::Answer);
    let second = r.check().await.unwrap();
    assert_eq!(complete(&second), json!(true), "{second}");
    assert_eq!(second["block"], 7);
    assert_eq!(second["observed_at"], first["observed_at"]);
    assert!(second["data_age_seconds"].as_u64().unwrap() >= 1);
    assert_eq!(raws(&second), BTreeSet::from(["7".to_string()]));
    assert_eq!(
        r.asked("balance"),
        [Seen {
            what: again,
            block: "0x7".into()
        }],
        "only the missing one"
    );
    assert!(r.asked("registered").is_empty() && r.asked("enabled").is_empty());
    // A complete answer is not used again: new money must show up.
    assert_eq!(r.check().await.unwrap()["block"], 9);
}

#[tokio::test]
async fn a_token_that_stays_unread_does_not_hold_the_others_at_an_old_block() {
    let r = rig(|_, _| Does::Answer).await;
    let token = r.a_token().await;
    let refused = format!("balance {token}");
    r.now(move |_, s| {
        if s.what == refused {
            Does::Busy(0)
        } else {
            Does::Answer
        }
    });
    r.check().await.unwrap();
    r.chain.lock().unwrap().head = 9;
    assert_eq!(r.check().await.unwrap()["block"], 7);
    let third = r.check().await.unwrap();
    assert_eq!(third["block"], 9);
    assert_eq!(raws(&third), BTreeSet::from(["9".to_string()]));
    assert_eq!(missing(&third).len(), 1);
}

#[tokio::test]
async fn a_block_the_connection_lost_is_replaced_whole() {
    for lost_hash in [false, true] {
        let r = rig(|_, _| Does::Answer).await;
        let token = r.a_token().await;
        let refused = format!("balance {token}");
        r.now(move |_, s| {
            if s.what == refused {
                Does::Busy(0)
            } else {
                Does::Answer
            }
        });
        assert_eq!(missing(&r.check().await.unwrap()).len(), 1);
        // Block 7 is gone here: its state, or its hash too. No value of it may remain.
        r.chain.lock().unwrap().head = 9;
        r.now(move |_, s| {
            if s.block == "0x7" && (lost_hash || s.what != "eth_getBlockByNumber") {
                Does::Error("header not found")
            } else {
                Does::Answer
            }
        });
        let v = r.check().await.unwrap();
        assert_eq!(complete(&v), json!(true), "{v}");
        assert_eq!(v["block"], 9);
        assert_eq!(raws(&v), BTreeSet::from(["9".to_string()]));
    }
}

#[tokio::test]
async fn a_replaced_block_with_the_same_number_drops_what_was_kept() {
    let r = rig(|_, _| Does::Answer).await;
    let token = r.a_token().await;
    let refused = format!("balance {token}");
    r.now(move |_, s| {
        if s.what == refused {
            Does::Busy(0)
        } else {
            Does::Answer
        }
    });
    let first = r.check().await.unwrap();
    r.clear();
    r.chain.lock().unwrap().fork = 4;
    r.now(|_, _| Does::Answer);
    let second = r.check().await.unwrap();
    assert_ne!(first["block_hash"], second["block_hash"]);
    assert_eq!(second["data_age_seconds"], 0);
    assert_eq!(
        r.asked("balance").len(),
        second["balances"].as_array().unwrap().len(),
        "every balance is read again"
    );
}

#[tokio::test]
async fn a_refused_look_at_the_kept_block_does_not_throw_it_away() {
    let r = rig(|_, _| Does::Answer).await;
    let token = r.a_token().await;
    let refused = format!("balance {token}");
    r.now(move |_, s| {
        if s.what == refused {
            Does::Busy(0)
        } else {
            Does::Answer
        }
    });
    assert_eq!(missing(&r.check().await.unwrap()).len(), 1);
    r.clear();
    r.chain.lock().unwrap().head = 9;
    r.now(|c, s| {
        let looks = c.asked.iter().filter(|a| a.what == s.what).count();
        if s.what == "eth_getBlockByNumber" && looks <= 2 {
            Does::Hang
        } else {
            Does::Answer
        }
    });
    let v = r.check().await.unwrap();
    assert_eq!(complete(&v), json!(true), "{v}");
    assert_eq!(v["block"], 7);
    assert_eq!(r.asked("balance").len(), 1);
}

#[tokio::test]
async fn an_unread_module_check_fails_the_whole_answer() {
    for what in ["enabled", "eth_getCode", "eth_chainId"] {
        let r = rig(move |_, s| {
            if s.what == what {
                Does::Busy(0)
            } else {
                Does::Answer
            }
        })
        .await;
        assert!(r.check().await.is_err(), "{what}");
        // What was read is kept: once it answers, the check finishes.
        r.now(|_, _| Does::Answer);
        assert_eq!(complete(&r.check().await.unwrap()), json!(true), "{what}");
    }
}

#[tokio::test]
async fn a_refusal_with_a_waiting_time_is_waited_for() {
    let r = rig(|_, _| Does::Answer).await;
    let token = r.a_token().await;
    let busy = format!("balance {token}");
    r.now(move |c, s| {
        let times = c.asked.iter().filter(|a| a.what == busy).count();
        if s.what == busy && times < 2 {
            Does::Busy(1)
        } else {
            Does::Answer
        }
    });
    let limits = Limits {
        one: Duration::from_secs(2),
        ..quick()
    };
    let v = r
        .service
        .setup_funding_balances_within(&scope(), limits)
        .await
        .unwrap();
    assert_eq!(complete(&v), json!(true), "{v}");
}

#[tokio::test]
async fn only_what_the_answer_needs_is_read() {
    let r = rig(|_, _| Does::Answer).await;
    r.check().await.unwrap();
    assert!(r.asked("owners").is_empty() && r.asked("swapper").is_empty());
}

#[test]
fn kept_values_belong_to_their_settings() {
    let (a, b) = (json!({"rpc":"kept-a"}), json!({"rpc":"kept-b"}));
    assert!(Arc::ptr_eq(&reads::kept_for(&a), &reads::kept_for(&a)));
    assert!(!Arc::ptr_eq(&reads::kept_for(&a), &reads::kept_for(&b)));
}
