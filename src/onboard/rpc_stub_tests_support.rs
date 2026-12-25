//! Test-only JSON-RPC stand-in for an EVM endpoint: one chain id, a head, a block hash per
//! height, Safe owner sets, and exact answers to chosen calls. Everything else is an RPC error.
use alloy::{
    primitives::{Address, B256, U256},
    sol_types::{SolCall as _, SolValue as _},
};
use axum::{Json, response::IntoResponse as _};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

#[derive(Clone, Default)]
pub struct StubState {
    /// 0 means Base (8453).
    pub chain_id: u64,
    pub head: u64,
    /// The hash served for every height (enough for these tests).
    pub hash: B256,
    /// The timestamp served for every height.
    pub timestamp: u64,
    /// The final block and its age in seconds; `None`: the newest one, just made.
    pub final_block: Option<(u64, u64)>,
    pub final_requests: usize,
    /// Final blocks (number, age in seconds) answered first, one per request.
    pub final_first: Vec<(u64, u64)>,
    /// The `finalized` tag isn't served, and the newest block is this many seconds old.
    pub no_final_tag: Option<u64>,
    pub owners: BTreeMap<Address, (Vec<Address>, u64)>,
    /// Exact answers: (to, calldata) → return bytes.
    pub calls: BTreeMap<(Address, Vec<u8>), Vec<u8>>,
    /// Answers served only to reads at the `latest` tag (a proxy that lies about the newest
    /// block alone). Reads at a block number get `calls`.
    pub latest_calls: BTreeMap<(Address, Vec<u8>), Vec<u8>>,
    /// Answers served to reads at this block or a later one (and at `latest`): a value that
    /// changed on chain at that block.
    pub calls_from: BTreeMap<(Address, Vec<u8>), (u64, Vec<u8>)>,
    /// From this block on (and at `latest`), the Safe's owners are these.
    pub owners_from: Option<(u64, Vec<Address>)>,
    /// From this block on (and at `latest`), this address has contract code.
    pub code_from: Option<(Address, u64)>,
    /// This address has no contract before this block: earlier reads find nothing there, and blocks
    /// up to `final_block` are as old as that one.
    pub made_at: Option<(Address, u64)>,
    /// These addresses have contract code at every block.
    pub code_also: Vec<Address>,
    /// Answer blocks and heads, but every `eth_call` and `eth_getCode` with HTTP 429.
    pub reads_busy: bool,
    /// This address has no code yet: a call to it answers empty data, as a real node does.
    pub no_code_at: Option<Address>,
    /// Count of getOwners calls answered.
    pub owner_reads: usize,
    /// Claim this address is a contract whose `isValidSignature` approves anything.
    pub fake_contract: Option<Address>,
    /// Refuse every `eth_getCode` (an endpoint that withholds code).
    pub withhold_code: bool,
    /// Transaction receipts by hash (see [`receipt`]); any other hash has none.
    pub receipts: BTreeMap<B256, serde_json::Value>,
    /// Answer this many requests with HTTP 429 before serving normally.
    pub busy_for: usize,
    /// The `Retry-After` (seconds) sent with each 429.
    pub retry_after_s: Option<u64>,
    /// Answer every request with HTTP 429 (a reference that stays busy).
    pub always_busy: bool,
    /// Requests received (including the busy ones).
    pub requests: usize,
    /// Multicall3 has no code here, so batched reads come back empty.
    pub no_multicall: bool,
    /// The Safe's native balance (`eth_getBalance` and Multicall3's `getEthBalance`).
    pub eth_balance: U256,
    /// Wait this long before answering (a slow connection).
    pub delay_ms: u64,
    /// Answer every request with this HTTP status and no JSON body.
    pub http_status: Option<u16>,
    /// Answer every request with HTTP 200 and a JSON-RPC rate-limit error.
    pub rpc_rate_limited: bool,
    /// An `eth_call` with no answer reverts with this reason (code 3, "execution reverted:
    /// <reason>") instead of a bare revert.
    pub revert_message: Option<String>,
    /// An `eth_call` with no answer gets this JSON-RPC error (code -32000, not a revert:
    /// "missing trie node", "header not found").
    pub unknown_call_error: Option<String>,
    /// `eth_blockNumber` reports this instead of `head` (a load-balanced URL whose backends
    /// are a block apart).
    pub claims_head: Option<u64>,
    /// Every `eth_call` answers this JSON-RPC error (code -32000), as a node without the
    /// state at that block does.
    pub call_error: Option<String>,
    /// Answer this many `eth_call` with JSON-RPC error -32000 ("header not found"), then serve
    /// normally: a call that fails once and then answers.
    pub call_error_for: usize,
    /// Answer this many `eth_getLogs` with -32602 "invalid block range" before answering `[]`.
    pub logs_refuse_for: usize,
    /// Answer every `eth_getLogs` with -32602 "invalid block range".
    pub logs_always_refuse: bool,
    /// `eth_getLogs` requests received.
    pub logs_requests: usize,
    /// Every `eth_call` asked, as (to, calldata), in order (inside a Multicall3 batch too).
    pub call_log: Vec<(Address, Vec<u8>)>,
    /// Transaction sends asked (raw or unsigned); every one is refused.
    pub sends: usize,
    /// The wallets' transaction count in the newest and in the final block; `None` keeps it an RPC
    /// error.
    pub counts: Option<(u64, u64)>,
    /// Refuse a send with this error text; `None` gives the usual error, which says nothing.
    pub refuses_sends: Option<String>,
    /// Transactions the endpoint knows by hash; `None` keeps the lookup an RPC error.
    pub known: Option<Vec<B256>>,
    /// Answer `eth_gasPrice` with this (wei); `None` keeps it an RPC error.
    pub gas_price: Option<u128>,
}

/// A receipt for `hash` mined in `block`, with `status` and ERC-20
/// `Transfer(from, to, value)` logs emitted by each `token`.
pub fn receipt(
    hash: B256,
    block: u64,
    status: bool,
    transfers: &[(Address, Address, Address, U256)],
) -> serde_json::Value {
    use alloy::sol_types::SolEvent as _;
    let z32 = format!("{:?}", B256::ZERO);
    let logs: Vec<serde_json::Value> = transfers
        .iter()
        .enumerate()
        .map(|(i, (token, from, to, value))| {
            serde_json::json!({
                "address": format!("{token:?}"),
                "topics": [
                    format!("{:?}", crate::chain::module::IERC20::Transfer::SIGNATURE_HASH),
                    format!("{:?}", from.into_word()),
                    format!("{:?}", to.into_word()),
                ],
                "data": format!("0x{}", alloy::hex::encode(value.to_be_bytes::<32>())),
                "blockNumber": format!("{block:#x}"),
                "blockHash": z32,
                "transactionHash": format!("{hash:?}"),
                "transactionIndex": "0x0",
                "logIndex": format!("{i:#x}"),
                "removed": false,
            })
        })
        .collect();
    serde_json::json!({
        "transactionHash": format!("{hash:?}"),
        "transactionIndex": "0x0",
        "blockHash": z32,
        "blockNumber": format!("{block:#x}"),
        "from": format!("{:?}", Address::ZERO),
        "to": format!("{:?}", Address::ZERO),
        "cumulativeGasUsed": "0x0",
        "gasUsed": "0x0",
        "effectiveGasPrice": "0x0",
        "contractAddress": null,
        "logs": logs,
        "logsBloom": format!("0x{}", "00".repeat(256)),
        "status": if status { "0x1" } else { "0x0" },
        "type": "0x2",
    })
}

pub type Stub = Arc<Mutex<StubState>>;

pub fn state(head: u64, hash: u8) -> Stub {
    Arc::new(Mutex::new(StubState {
        head,
        hash: B256::repeat_byte(hash),
        ..Default::default()
    }))
}

/// `safe` has `module` enabled, and it answers as Orbit's.
pub fn enable_module(stub: &Stub, safe: Address, module: Address) {
    use crate::chain::module::{IMakinaXModule as M, ISafe};
    let first = Address::with_last_byte(1);
    let mut st = stub.lock().unwrap();
    st.code_also.push(module);
    st.calls.insert(
        (
            safe,
            ISafe::getModulesPaginatedCall {
                start: first,
                pageSize: U256::from(50u64),
            }
            .abi_encode(),
        ),
        (vec![module], first).abi_encode_params(),
    );
    for (call, answer) in [
        (M::allowedInstrRootCall {}.abi_encode(), U256::from(7)),
        (M::accountingCurrencyCall {}.abi_encode(), U256::ZERO),
        (
            M::maxPositionIncreaseLossBpsCall {}.abi_encode(),
            U256::from(100),
        ),
        (M::maxSwapLossBpsCall {}.abi_encode(), U256::from(100)),
    ] {
        st.calls.insert((module, call), answer.abi_encode());
    }
}

/// `safe` has no module enabled at all.
pub fn no_modules(stub: &Stub, safe: Address) {
    let first = Address::with_last_byte(1);
    stub.lock().unwrap().calls.insert(
        (
            safe,
            crate::chain::module::ISafe::getModulesPaginatedCall {
                start: first,
                pageSize: U256::from(50u64),
            }
            .abi_encode(),
        ),
        (Vec::<Address>::new(), first).abi_encode_params(),
    );
}

fn block(number: u64, hash: B256, timestamp: u64) -> serde_json::Value {
    let z32 = format!("{:?}", B256::ZERO);
    serde_json::json!({
        "hash": format!("{hash:?}"),
        "parentHash": z32,
        "sha3Uncles": z32,
        "miner": format!("{:?}", Address::ZERO),
        "stateRoot": z32,
        "transactionsRoot": z32,
        "receiptsRoot": z32,
        "logsBloom": format!("0x{}", "00".repeat(256)),
        "difficulty": "0x0",
        "number": format!("{number:#x}"),
        "gasLimit": "0x0",
        "gasUsed": "0x0",
        "timestamp": format!("{timestamp:#x}"),
        "extraData": "0x",
        "mixHash": z32,
        "nonce": "0x0000000000000000",
        "baseFeePerGas": "0x0",
        "size": "0x0",
        "uncles": [],
        "transactions": [],
    })
}

/// HTTP 429 the way `mainnet.base.org` sends it.
fn busy(retry_after_s: Option<u64>) -> axum::response::Response {
    let mut resp = (
        axum::http::StatusCode::TOO_MANY_REQUESTS,
        Json(serde_json::json!({"code":-32007,"message":"25/second request limit reached"})),
    )
        .into_response();
    if let Some(s) = retry_after_s {
        resp.headers_mut().insert(
            axum::http::header::RETRY_AFTER,
            axum::http::HeaderValue::from_str(&s.to_string()).unwrap(),
        );
    }
    resp
}

/// The answer to one plain `eth_call`, or `None` (an RPC error).
/// `at` is the block number asked for (`None`: a tag).
fn answer_call_at(
    st: &mut StubState,
    to: Address,
    data: &[u8],
    at_latest: bool,
    at: Option<u64>,
) -> Option<Vec<u8>> {
    st.call_log.push((to, data.to_vec()));
    if st.no_code_at == Some(to) {
        return Some(Vec::new());
    }
    if let Some((who, from)) = st.made_at
        && who == to
        && at.is_some_and(|n| n < from)
    {
        return Some(Vec::new());
    }
    if let Some((from, b)) = st.calls_from.get(&(to, data.to_vec()))
        && (at_latest || at.is_some_and(|n| n >= *from))
    {
        return Some(b.clone());
    }
    let get_owners = crate::chain::module::ISafe::getOwnersCall::SELECTOR;
    let get_threshold = crate::chain::module::ISafe::getThresholdCall::SELECTOR;
    if data.len() >= 4
        && let Some((owners, t)) = st.owners.get(&to).cloned()
    {
        if data[..4] == get_owners {
            st.owner_reads += 1;
            if let Some((from, later)) = st.owners_from.clone()
                && (at_latest || at.is_some_and(|n| n >= from))
            {
                return Some((later,).abi_encode_params());
            }
            return Some((owners,).abi_encode_params());
        }
        if data[..4] == get_threshold {
            return Some(U256::from(t).abi_encode());
        }
    }
    if st.fake_contract == Some(to) {
        let mut m = [0u8; 32];
        m[..4].copy_from_slice(&[0x16, 0x26, 0xba, 0x7e]);
        return Some(m.to_vec());
    }
    if at_latest && let Some(b) = st.latest_calls.get(&(to, data.to_vec())) {
        return Some(b.clone());
    }
    st.calls.get(&(to, data.to_vec())).cloned()
}

/// Multicall3 `aggregate3` over [`answer_call_at`] (and `getEthBalance`), the
/// way the deployed contract answers: one entry per read, failures inside.
fn multicall(st: &mut StubState, data: &[u8], at_latest: bool, at: Option<u64>) -> Option<Vec<u8>> {
    use crate::onboard::reference_reads::IMulticall3;
    let calls = IMulticall3::aggregate3Call::abi_decode(data).ok()?.calls;
    let balance = IMulticall3::getEthBalanceCall::SELECTOR;
    let out: Vec<IMulticall3::Result3> = calls
        .into_iter()
        .map(|c| {
            let got = if c.target == crate::onboard::reference_reads::MULTICALL3
                && c.callData.len() >= 4
                && c.callData[..4] == balance
            {
                Some(st.eth_balance.abi_encode())
            } else if c.target == crate::onboard::reference_reads::MULTICALL3
                && c.callData[..] == alloy::primitives::keccak256("getBlockNumber()")[..4]
            {
                // The block the batch ran at.
                Some(U256::from(at.unwrap_or(st.head)).abi_encode())
            } else {
                answer_call_at(st, c.target, &c.callData, at_latest, at)
            };
            IMulticall3::Result3 {
                success: got.is_some(),
                returnData: got.unwrap_or_default().into(),
            }
        })
        .collect();
    Some(IMulticall3::aggregate3Call::abi_encode_returns(&out))
}

/// Pays the process's one-time TLS setup of the first HTTP client (over 6 s under load), so a
/// test that times its own reads measures only what it asserts.
pub async fn warm() {
    static WARM: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();
    WARM.get_or_init(|| async {
        let url = serve(state(1, 0x01)).await;
        let _ = crate::onboard::reference_reads::RefClient::new(
            &url,
            crate::onboard::reference_reads::Tuning {
                retries: 0,
                backoff: std::time::Duration::from_millis(1),
                budget: std::time::Duration::from_secs(30),
            },
        )
        .head()
        .await;
    })
    .await;
}

pub async fn serve(stub: Stub) -> String {
    let app = axum::Router::new().route(
        "/",
        axum::routing::post(move |Json(req): Json<serde_json::Value>| {
            let stub = stub.clone();
            async move {
                let id = req["id"].clone();
                let ok = |result: serde_json::Value| {
                    Json(serde_json::json!({"jsonrpc":"2.0","id":id.clone(),"result":result}))
                        .into_response()
                };
                let fail = || {
                    Json(serde_json::json!({"jsonrpc":"2.0","id":id.clone(),
                        "error":{"code":-32000,"message":"not served"}}))
                    .into_response()
                };
                let delay = stub.lock().unwrap().delay_ms;
                if delay > 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
                }
                let mut st = stub.lock().unwrap();
                st.requests += 1;
                if st.rpc_rate_limited {
                    return Json(serde_json::json!({"jsonrpc":"2.0","id":id.clone(),
                        "error":{"code":-32005,"message":"limit exceeded"}}))
                    .into_response();
                }
                if let Some(code) = st.http_status {
                    return (
                        axum::http::StatusCode::from_u16(code).unwrap(),
                        "<html>upstream error</html>",
                    )
                        .into_response();
                }
                if st.reads_busy
                    && matches!(
                        req["method"].as_str(),
                        Some("eth_call") | Some("eth_getCode")
                    )
                {
                    return busy(st.retry_after_s);
                }
                if st.always_busy || st.busy_for > 0 {
                    st.busy_for = st.busy_for.saturating_sub(1);
                    return busy(st.retry_after_s);
                }
                match req["method"].as_str().unwrap_or_default() {
                    "eth_chainId" => ok(serde_json::json!(format!(
                        "{:#x}",
                        if st.chain_id == 0 { 8453 } else { st.chain_id }
                    ))),
                    "eth_blockNumber" => ok(serde_json::json!(format!(
                        "{:#x}",
                        st.claims_head.unwrap_or(st.head)
                    ))),
                    "eth_getBlockByNumber" => {
                        let tag = req["params"][0].as_str().unwrap_or_default();
                        let ago = |s: u64| {
                            (chrono::Utc::now().timestamp().unsigned_abs()).saturating_sub(s)
                        };
                        match (tag, st.no_final_tag) {
                            ("finalized", Some(_)) => return fail(),
                            ("finalized", None) => {
                                st.final_requests += 1;
                                let (n, age) = if st.final_first.is_empty() {
                                    st.final_block.unwrap_or((st.head, 0))
                                } else {
                                    st.final_first.remove(0)
                                };
                                return ok(block(n, st.hash, ago(age)));
                            }
                            ("latest", Some(age)) => {
                                return ok(block(st.head, st.hash, ago(age)));
                            }
                            _ => {}
                        }
                        let n = match tag {
                            "latest" | "finalized" | "safe" => st.head,
                            hex => u64::from_str_radix(hex.trim_start_matches("0x"), 16)
                                .unwrap_or(u64::MAX),
                        };
                        if n > st.head {
                            return ok(serde_json::Value::Null);
                        }
                        if st.made_at.is_some()
                            && tag != "latest"
                            && let Some((last, age)) = st.final_block
                            && n <= last
                        {
                            return ok(block(n, st.hash, ago(age)));
                        }
                        ok(block(n, st.hash, st.timestamp))
                    }
                    "eth_getTransactionByHash" if st.known.is_some() => {
                        let hash = req["params"][0].as_str().and_then(|h| h.parse().ok());
                        let known = st.known.iter().flatten().any(|k| Some(*k) == hash);
                        ok(known.then(|| serde_json::json!({"hash": hash})).into())
                    }
                    "eth_getTransactionCount" if st.counts.is_some() => {
                        let (newest, last) = st.counts.unwrap_or_default();
                        let n = if req["params"][1] == "finalized" {
                            last
                        } else {
                            newest
                        };
                        ok(serde_json::json!(format!("{n:#x}")))
                    }
                    "eth_getTransactionReceipt" => {
                        let h: B256 = req["params"][0]
                            .as_str()
                            .unwrap_or_default()
                            .parse()
                            .unwrap_or_default();
                        // A receipt built with a zero block hash carries this
                        // endpoint's own block hash (as a real node's would).
                        let mut r = st
                            .receipts
                            .get(&h)
                            .cloned()
                            .unwrap_or(serde_json::Value::Null);
                        if r["blockHash"] == serde_json::json!(format!("{:?}", B256::ZERO)) {
                            r["blockHash"] = serde_json::json!(format!("{:?}", st.hash));
                        }
                        ok(r)
                    }
                    "eth_getCode" if st.withhold_code => fail(),
                    "eth_getCode" => {
                        let a: Address = req["params"][0]
                            .as_str()
                            .unwrap_or_default()
                            .parse()
                            .unwrap_or_default();
                        if st.fake_contract == Some(a) || st.code_also.contains(&a) {
                            return ok(serde_json::json!("0x6080604052"));
                        }
                        let at = req["params"][1]
                            .as_str()
                            .and_then(|t| u64::from_str_radix(t.strip_prefix("0x")?, 16).ok());
                        if let Some((who, from)) = st.made_at
                            && who == a
                            && at.is_none_or(|n| n >= from)
                        {
                            return ok(serde_json::json!("0x6080604052"));
                        }
                        if let Some((who, from)) = st.code_from
                            && who == a
                            && at.is_none_or(|n| n >= from)
                        {
                            return ok(serde_json::json!("0x6080604052"));
                        }
                        ok(serde_json::json!("0x"))
                    }
                    "eth_gasPrice" if st.gas_price.is_some() => {
                        ok(serde_json::json!(format!("{:#x}", st.gas_price.unwrap())))
                    }
                    "eth_getBalance" => ok(serde_json::json!(format!("{:#x}", st.eth_balance))),
                    "eth_getLogs" => {
                        st.logs_requests += 1;
                        if st.logs_always_refuse || st.logs_refuse_for > 0 {
                            st.logs_refuse_for = st.logs_refuse_for.saturating_sub(1);
                            return Json(serde_json::json!({"jsonrpc":"2.0","id":id.clone(),
                                "error":{"code":-32602,"message":"invalid block range"}}))
                            .into_response();
                        }
                        ok(serde_json::json!([]))
                    }
                    "eth_call" if st.call_error_for > 0 => {
                        st.call_error_for -= 1;
                        Json(serde_json::json!({"jsonrpc":"2.0","id":id.clone(),
                            "error":{"code":-32000,"message":"header not found"}}))
                        .into_response()
                    }
                    "eth_call" if st.call_error.is_some() => {
                        let m = st.call_error.clone().unwrap_or_default();
                        Json(serde_json::json!({"jsonrpc":"2.0","id":id.clone(),
                            "error":{"code":-32000,"message":m}}))
                        .into_response()
                    }
                    "eth_call" => {
                        let tx = &req["params"][0];
                        let to: Address = tx["to"]
                            .as_str()
                            .unwrap_or_default()
                            .parse()
                            .unwrap_or_default();
                        let data = tx["input"]
                            .as_str()
                            .or(tx["data"].as_str())
                            .unwrap_or_default();
                        let data =
                            alloy::hex::decode(data.trim_start_matches("0x")).unwrap_or_default();
                        let hex = |b: Vec<u8>| {
                            ok(serde_json::json!(format!("0x{}", alloy::hex::encode(b))))
                        };
                        let at_latest = matches!(
                            req["params"][1].as_str(),
                            None | Some("latest") | Some("pending")
                        );
                        let at = req["params"][1]
                            .as_str()
                            .and_then(|t| u64::from_str_radix(t.strip_prefix("0x")?, 16).ok());
                        if to == crate::onboard::reference_reads::MULTICALL3 {
                            if st.no_multicall {
                                return hex(Vec::new());
                            }
                            return match multicall(&mut st, &data, at_latest, at) {
                                Some(b) => hex(b),
                                None => fail(),
                            };
                        }
                        match answer_call_at(&mut st, to, &data, at_latest, at) {
                            Some(b) => hex(b),
                            None => match st.revert_message.clone() {
                                // A revert with a reason, as geth sends it.
                                Some(m) => {
                                    Json(serde_json::json!({"jsonrpc":"2.0","id":id.clone(),
                                    "error":{"code":3,"message":format!("execution reverted: {m}"),
                                        "data":"0x08c379a0"}}))
                                    .into_response()
                                }
                                None if st.unknown_call_error.is_some() => {
                                    let m = st.unknown_call_error.clone().unwrap_or_default();
                                    Json(serde_json::json!({"jsonrpc":"2.0","id":id.clone(),
                                        "error":{"code":-32000,"message":m}}))
                                    .into_response()
                                }
                                // A real node answers a call that fails on chain with a revert, never "not served".
                                None => Json(serde_json::json!({"jsonrpc":"2.0","id":id.clone(),
                                    "error":{"code":3,"message":"execution reverted"}}))
                                .into_response(),
                            },
                        }
                    }
                    "eth_sendRawTransaction"
                    | "eth_sendTransaction"
                    | "eth_sendRawTransactionSync" => {
                        st.sends += 1;
                        match &st.refuses_sends {
                            None => fail(),
                            Some(why) => Json(serde_json::json!({"jsonrpc":"2.0","id":id.clone(),
                                "error":{"code":-32000,"message":why}}))
                            .into_response(),
                        }
                    }
                    _ => fail(),
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let url = format!("http://{addr}");
    // The port may have served an earlier stand-in; its pace must not carry over.
    crate::chain::pacing::forget(&url);
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    url
}

/// Append a log emitted by `address` to a [`receipt`], with the next index.
pub fn push_log(
    receipt: &mut serde_json::Value,
    address: Address,
    log: alloy::primitives::LogData,
) {
    let block = receipt["blockNumber"].clone();
    let tx = receipt["transactionHash"].clone();
    let logs = receipt["logs"].as_array_mut().expect("a receipt");
    let index = format!("{:#x}", logs.len());
    logs.push(serde_json::json!({
        "address": format!("{address:?}"),
        "topics": log.topics().iter().map(|t| format!("{t:?}")).collect::<Vec<_>>(),
        "data": format!("0x{}", alloy::hex::encode(&log.data)),
        "blockNumber": block,
        "blockHash": format!("{:?}", B256::ZERO),
        "transactionHash": tx,
        "transactionIndex": "0x0",
        "logIndex": index,
        "removed": false,
    }));
}

/// An ERC-20 `Transfer` log's data.
pub fn transfer_log(from: Address, to: Address, value: U256) -> alloy::primitives::LogData {
    use alloy::sol_types::SolEvent as _;
    crate::chain::module::IERC20::Transfer { from, to, value }.encode_log_data()
}

/// An Across `FundsDeposited` of `amount` of `token` by `depositor`, with
/// `fill_deadline`.
pub fn across_deposit(
    token: Address,
    amount: U256,
    depositor: Address,
    fill_deadline: u32,
) -> alloy::primitives::LogData {
    use alloy::sol_types::SolEvent as _;
    alloy::sol! {
        // Across V4's deposit event, as the spoke pool emits it.
        event FundsDeposited(
            bytes32 inputToken, bytes32 outputToken,
            uint256 inputAmount, uint256 outputAmount,
            uint256 indexed destinationChainId, uint256 indexed depositId,
            uint32 quoteTimestamp, uint32 fillDeadline, uint32 exclusivityDeadline,
            bytes32 indexed depositor, bytes32 recipient, bytes32 exclusiveRelayer,
            bytes message
        );
    }
    FundsDeposited {
        inputToken: token.into_word(),
        outputToken: token.into_word(),
        inputAmount: amount,
        outputAmount: amount,
        destinationChainId: U256::from(42161u64),
        depositId: U256::from(42u64),
        quoteTimestamp: 0,
        fillDeadline: fill_deadline,
        exclusivityDeadline: 0,
        depositor: depositor.into_word(),
        recipient: B256::ZERO,
        exclusiveRelayer: B256::ZERO,
        message: Default::default(),
    }
    .encode_log_data()
}

/// `inner`, answering a JSON-RPC batch (an array body) the way a node does: each request
/// answered in turn by `inner`, returned as one array. A single request is passed through.
#[cfg(feature = "write")]
pub fn answering_batches(inner: axum::Router) -> axum::Router {
    axum::Router::new().route(
        "/",
        axum::routing::post(move |Json(body): Json<serde_json::Value>| {
            let inner = inner.clone();
            async move {
                let one = |v: serde_json::Value| {
                    let inner = inner.clone();
                    async move {
                        let req = axum::http::Request::post("/")
                            .header("content-type", "application/json")
                            .body(axum::body::Body::from(v.to_string()))
                            .unwrap();
                        let resp = tower::ServiceExt::oneshot(inner, req).await.unwrap();
                        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
                            .await
                            .unwrap_or_default();
                        serde_json::from_slice::<serde_json::Value>(&bytes)
                            .unwrap_or(serde_json::Value::Null)
                    }
                };
                match body {
                    serde_json::Value::Array(items) => {
                        let mut out = Vec::with_capacity(items.len());
                        for item in items {
                            out.push(one(item).await);
                        }
                        Json(serde_json::Value::Array(out))
                    }
                    single => Json(one(single).await),
                }
            }
        }),
    )
}
