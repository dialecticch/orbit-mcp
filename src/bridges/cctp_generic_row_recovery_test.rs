//! Interrupted CCTP broadcast: the pre-receipt probe row must recover into exactly one
//! canonical record, once, across restarts.
//!
//! The probe row is what `writes/execute.rs::broadcast_probe_json` persists: kind "bridge",
//! status pending (hash known) or send_unconfirmed (no hash), detail_json
//! `{broadcast_probe, call:{kind:"bridge", order, cctp_route}, gas}`. "Restart" here is boot
//! `reliability::reconcile_pending` followed by one `resolve::poll_pending` cycle at a fixed clock.
//!
//! Every case runs against a loopback JSON-RPC pair replaying
//! `tests/fixtures/cctp-identical-source-burns.json`: an isolated Anvil HyperEVM→Ethereum
//! transaction with two identical DepositForBurn logs (indexes 8 and 18, 1 USDC each,
//! destination domain 0). The real receipt was sent through Multicall3, so the positive cases
//! serve this machine's module as the callee; the raw callee is its own refusal case. No Circle
//! attestation is proven, so settlement stays unresolved by design; the CCTP arm may issue one
//! outbound Iris GET for the fork-only hash, which cannot succeed.
use super::*;
use crate::chain::ProvidersExt as _;
use crate::{
    chain::Providers,
    indexer::{IndexerStore, store::OperationRow},
    reliability::{self, NONCE_UNCONSUMED_CONFIRM_S, reason_code, status},
    settings::Settings,
};
use alloy::primitives::{Address, B256, U256};
use axum::{Json, Router, routing::post};
use serde_json::{Value, json};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

const OPERATOR: &str = "0x000000000000000000000000000000000000a111"; // receipt.from
const MODULE: &str = "0x9000000000000000000000000000000000000009"; // DepositForBurn.depositor
const SAFE: &str = "0x9000000000000000000000000000000000000010"; // mintRecipient
const BURN_TX: &str = "0x4e22f3c9e735e7fc27527e0584aa58acad6df3a085b71dbbad2ab6971e744554";
const BURN_BLOCK: u64 = 0x2b8b929;
/// Where the destination received the message, well before its head.
const CLAIM_BLOCK: u64 = BURN_BLOCK + 10;
const NONCE: u64 = 7;
const NOW: i64 = 1_789_171_554 + 600; // receipt.blockTimestamp + 10 min
/// The burn carries maxFee 100, so the chain's floor is 999900; the exact path.
const EXACT_FLOOR: &str = "999900";
const EXACT_AMOUNT: &str = "1000000";

/// One address as an ABI word, without the prefix.
static NAMED: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| alloy::hex::encode(Address::repeat_byte(9).into_word()));

/// What the fixture RPC answers. Each case flips one knob.
#[derive(Default)]
struct Knobs {
    /// eth_getTransactionReceipt(BURN_TX) returns null: nothing mined yet.
    receipt_missing: AtomicBool,
    /// Receipt and tx `from` reported as a stranger, not the probe operator.
    wrong_from: AtomicBool,
    /// Serve the receipt's real callee (Multicall3) instead of the module.
    raw_callee: AtomicBool,
    /// Receipt logs stripped of DepositForBurn: a mined non-burn transaction.
    non_burn: AtomicBool,
    /// Transaction nonce differs from the probe nonce.
    wrong_nonce: AtomicBool,
    /// eth_getTransactionCount(pending) for OPERATOR.
    pending_count: AtomicU64,
    /// Any broadcast attempt is a defect; recovery never resends.
    send_calls: AtomicU64,
    /// The networks those were sent on.
    sent_on: Mutex<Vec<u64>>,
    /// The destination answers like real Circle contracts, so a ready
    /// claim can be verified and sent (recovery cases leave this off).
    claimable: AtomicBool,
    /// The transfer goes the other way: HyperEVM is the destination.
    to_hyperevm: AtomicBool,
    /// The burn names one address as its only claimer.
    named_claimer: AtomicBool,
    /// The claim would revert: its attestation has expired.
    expired: AtomicBool,
    estimates: AtomicU64,
    /// The server under HyperEVM's address says it is another network.
    other_chain_id: AtomicBool,
    /// The receipt keeps only the first burn, so it is unambiguous.
    single_burn: AtomicBool,
    /// `usedNonces` on the destination says the message was received.
    nonce_used: AtomicBool,
    /// The destination answers everything but that question; the count says it was asked.
    nonce_unread: AtomicBool,
    nonce_unread_asked: AtomicU64,
    /// Our message was claimed in one transaction with another one: the nonce the scan
    /// asked for, once it asked.
    bundled_claim: AtomicBool,
    claimed_nonce: Mutex<Option<String>>,
    /// The source answers every burn-discovery `eth_getLogs` with
    /// an error that is not a range limit (a dead or refusing endpoint).
    burn_logs_fail: AtomicBool,
    /// The same, only for windows that reach this block or a later one (0: off).
    burn_logs_fail_from: AtomicU64,
    /// The burn search gets only the logs it asked for, as from a real server. Without it the
    /// search meets the receipt's other logs, which it can't read, and stops before the burn.
    logs_by_topic: AtomicBool,
    /// Both chains refuse larger log ranges than this (0: off), without saying why.
    logs_at_most: AtomicU64,
    /// The destination keeps no logs below this block and says so in words about age.
    arrival_logs_from: AtomicU64,
    /// The destination answers every `eth_getLogs` with such an error: the search stands still.
    claim_logs_fail: AtomicBool,
    /// Blocks carry the time of a network with this many a second (0: all the same time).
    blocks_per_second: AtomicU64,
    /// The source keeps no logs below this block and says so in words about age.
    logs_kept_from: AtomicU64,
    /// The ranges it refused for that.
    refused_scans: Mutex<Vec<(u64, u64)>>,
    /// How often the source was asked for the receipt of the burn.
    receipts_read: AtomicU64,
    /// Burn-discovery `eth_getLogs` calls the source received,
    /// with the window each asked for.
    burn_scans: Mutex<Vec<(u64, u64)>>,
}

impl Knobs {
    fn refuses(&self, filter: &Value) -> bool {
        let most = self.logs_at_most.load(Ordering::SeqCst);
        let at = |k: &str| hex_u64(&filter[k]).unwrap_or(0);
        most > 0 && at("toBlock") - at("fromBlock") + 1 > most
    }
}

/// The first four bytes of a function's selector, as hex.
fn selector(signature: &str) -> String {
    format!(
        "0x{}",
        alloy::hex::encode(&alloy::primitives::keccak256(signature.as_bytes())[..4])
    )
}

/// An ABI word for one value.
fn word_of(v: impl Into<U256>) -> String {
    format!("0x{}", alloy::hex::encode(v.into().to_be_bytes::<32>()))
}

/// What the Circle contracts on `here`, the destination, answer for one `eth_call`.
fn destination_call(data: &str, deployments: &Value, here: u64, used: bool) -> Value {
    let (here, from) = if here == 1 {
        ("1", "999")
    } else {
        ("999", "1")
    };
    let addr = |k: &str| {
        let a: Address = deployments[here][k].as_str().unwrap().parse().unwrap();
        format!("0x{}", alloy::hex::encode(a.into_word()))
    };
    let src_messenger: Address = deployments[from]["token_messenger"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let sel = &data[..10.min(data.len())];
    let answer = if sel == selector("localDomain()") {
        word_of(U256::from(deployments[here]["domain"].as_u64().unwrap()))
    } else if sel == selector("version()") {
        word_of(U256::from(1u64))
    } else if sel == selector("localMessageTransmitter()") {
        addr("message_transmitter")
    } else if sel == selector("decimals()") {
        word_of(U256::from(6u64))
    } else if sel == selector("remoteTokenMessengers(uint32)") {
        format!("0x{}", alloy::hex::encode(src_messenger.into_word()))
    } else if sel == selector("localMinter()") {
        format!(
            "0x{}",
            alloy::hex::encode(Address::repeat_byte(0x77).into_word())
        )
    } else if sel == selector("getLocalToken(uint32,bytes32)") {
        addr("usdc")
    } else if sel == selector("usedNonces(bytes32)") {
        word_of(U256::from(used as u64))
    } else {
        "0x".to_string()
    };
    json!(answer)
}

/// Whether a log query's block window includes `block`.
fn window_holds(filter: &Value, block: u64) -> bool {
    let at = |k: &str| {
        u64::from_str_radix(filter[k].as_str().unwrap().trim_start_matches("0x"), 16).unwrap()
    };
    (at("fromBlock")..=at("toBlock")).contains(&block)
}

/// A claim transaction that delivered another message first and ours second, both to the Safe.
fn bundled_claim_receipt(source: &Value, deployments: &Value, knobs: &Knobs) -> Value {
    use alloy::sol_types::SolEvent as _;
    let at = |k: &str| -> Address { deployments["1"][k].as_str().unwrap().parse().unwrap() };
    let mint = |amount: U256| {
        cctp::MintAndWithdraw {
            mintRecipient: SAFE.parse().unwrap(),
            mintToken: at("usdc"),
            amount,
            feeCollected: U256::ZERO,
        }
        .encode_log_data()
    };
    let received = |nonce: B256| {
        alloy::primitives::LogData::new_unchecked(
            vec![
                super::cctp_resolve::MESSAGE_RECEIVED_TOPIC0
                    .parse()
                    .unwrap(),
                B256::ZERO,
                nonce,
                B256::ZERO,
            ],
            Default::default(),
        )
    };
    let ours: B256 = knobs
        .claimed_nonce
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .parse()
        .unwrap();
    let mut r = source.clone();
    r["transactionHash"] = json!(B256::repeat_byte(0xc1));
    r["blockNumber"] = json!(format!("{CLAIM_BLOCK:#x}"));
    r["logs"] = json!([]);
    for (address, log) in [
        (at("token_messenger"), mint(U256::from(7u64))),
        (at("message_transmitter"), received(B256::repeat_byte(0x71))),
        (at("token_messenger"), mint(EXACT_AMOUNT.parse().unwrap())),
        (at("message_transmitter"), received(ours)),
    ] {
        crate::onboard::rpc_stub_tests_support::push_log(&mut r, address, log);
    }
    r
}

/// The logs of a transfer this module sent from Ethereum to HyperEVM.
fn burn_to_hyperevm(receipt: &Value, deployments: &Value) -> Value {
    use alloy::sol_types::SolEvent as _;
    let at = |c: &str, k: &str| -> Address { deployments[c][k].as_str().unwrap().parse().unwrap() };
    let burn = super::cctp_discover::DepositForBurn {
        burnToken: at("1", "usdc"),
        amount: EXACT_AMOUNT.parse().unwrap(),
        depositor: MODULE.parse().unwrap(),
        mintRecipient: SAFE.parse::<Address>().unwrap().into_word(),
        destinationDomain: 19,
        destinationTokenMessenger: at("999", "token_messenger").into_word(),
        destinationCaller: B256::ZERO,
        maxFee: U256::from(100u64),
        minFinalityThreshold: 2000,
        hookData: Default::default(),
    };
    let mut r = receipt.clone();
    r["transactionHash"] = json!(BURN_TX);
    r["logs"] = json!([]);
    crate::onboard::rpc_stub_tests_support::push_log(
        &mut r,
        at("1", "token_messenger"),
        burn.encode_log_data(),
    );
    r["logs"].clone()
}

fn fixture() -> (Value, Value) {
    let burns: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/cctp-identical-source-burns.json"
    ))
    .unwrap();
    let manifest: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/cctp-six-paths.unsigned.json"
    ))
    .unwrap();
    (burns, manifest)
}

fn route(manifest: &Value) -> metadata::Route {
    let deployments = &manifest["bridge_configuration"]["deployments"];
    metadata::Route {
        from_chain: 999,
        to_chain: 1,
        source: serde_json::from_value(deployments["999"].clone()).unwrap(),
        destination: serde_json::from_value(deployments["1"].clone()).unwrap(),
        finality: metadata::Finality::Standard,
        message_sender: Some(MODULE.parse().unwrap()),
    }
}

/// Exactly the bytes `broadcast_probe_json` writes for a CCTP bridge call, built from raw
/// JSON so the test cannot drift from what production persists.
fn probe_detail(manifest: &Value) -> String {
    probe_detail_with(manifest, EXACT_AMOUNT, EXACT_FLOOR)
}

fn probe_detail_with(manifest: &Value, input_amount: &str, min_output_amount: &str) -> String {
    let deployments = &manifest["bridge_configuration"]["deployments"];
    json!({
        "broadcast_probe": {"from": OPERATOR, "chain": "hyperevm", "nonce": NONCE, "target": "mainnet"},
        "call": {
            "kind": "bridge",
            "order": {
                "bridge_id": 3, "dest_chain": "mainnet", "recipient": null,
                "input_token": deployments["999"]["usdc"],
                "output_token": deployments["1"]["usdc"],
                "input_amount": input_amount, "min_output_amount": min_output_amount
            },
            "cctp_route": serde_json::to_value(route(manifest)).unwrap()
        },
        "gas": {"gas_limit": "0x4e87f", "max_fee_per_gas": "0x3ba2cf5e"}
    })
    .to_string()
}

fn probe_row(id: &str, status: &str, tx_hash: Option<&str>, detail_json: String) -> OperationRow {
    OperationRow {
        id: id.into(),
        machine: "source".into(),
        kind: "bridge".into(),
        status: status.into(),
        reason_code: None,
        reason: None,
        remediation: None,
        tx_hash: tx_hash.map(str::to_string),
        detail_json,
        created_unix: NOW - 500,
        updated_unix: NOW - 500,
    }
}

fn hex_u64(v: &Value) -> Option<u64> {
    v.as_str()
        .and_then(|s| s.strip_prefix("0x"))
        .and_then(|s| u64::from_str_radix(s, 16).ok())
}

fn block_json(number: u64) -> Value {
    json!({
        "number": format!("{number:#x}"), "hash": B256::repeat_byte(9), "parentHash": B256::ZERO,
        "timestamp": format!("{:#x}", NOW - 30), "transactions": [], "uncles": [],
        "logsBloom": format!("0x{}", "00".repeat(256)), "gasLimit": "0x1", "gasUsed": "0x0",
        "difficulty": "0x0", "extraData": "0x", "miner": Address::ZERO, "stateRoot": B256::ZERO,
        "baseFeePerGas": "0x1",
        "receiptsRoot": B256::ZERO, "transactionsRoot": B256::ZERO, "sha3Uncles": B256::ZERO,
        "mixHash": B256::ZERO, "nonce": "0x0000000000000000"
    })
}

async fn rpc(chain_id: u64, burns: Value, knobs: Arc<Knobs>) -> String {
    let receipt = burns["receipt"].clone();
    let (_, manifest) = fixture();
    let deployments = manifest["bridge_configuration"]["deployments"].clone();
    let app = Router::new().route(
        "/",
        post(move |Json(req): Json<Value>| {
            let mut receipt = receipt.clone();
            let knobs = knobs.clone();
            let deployments = deployments.clone();
            async move {
                if knobs.single_burn.load(Ordering::SeqCst) {
                    let logs: Vec<Value> = receipt["logs"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter(|l| hex_u64(&l["logIndex"]).is_some_and(|i| i < 0xa))
                        .cloned()
                        .collect();
                    receipt["logs"] = json!(logs);
                }
                let to_hyperevm = knobs.to_hyperevm.load(Ordering::SeqCst);
                if knobs.named_claimer.load(Ordering::SeqCst) {
                    let topic = json!(<super::cctp_discover::DepositForBurn as alloy::sol_types::SolEvent>::SIGNATURE_HASH);
                    for log in receipt["logs"].as_array_mut().unwrap() {
                        if log["topics"][0] == topic {
                            // The fifth word of its data: destinationCaller.
                            let mut data = log["data"].as_str().unwrap().to_string();
                            data.replace_range(2 + 4 * 64..2 + 5 * 64, &NAMED);
                            log["data"] = json!(data);
                        }
                    }
                }
                let claimable = knobs.claimable.load(Ordering::SeqCst)
                    && chain_id == if to_hyperevm { 999 } else { 1 };
                let from = if knobs.wrong_from.load(Ordering::SeqCst) {
                    "0x000000000000000000000000000000000000beef"
                } else {
                    OPERATOR
                };
                let to = if knobs.raw_callee.load(Ordering::SeqCst) {
                    receipt["to"].clone()
                } else {
                    json!(MODULE)
                };
                let method = req["method"].as_str().unwrap_or("");
                let result: Option<Value> = match method {
                    "eth_chainId" if chain_id == 999 && knobs.other_chain_id.load(Ordering::SeqCst) => {
                        Some(json!("0x2105"))
                    }
                    "eth_chainId" => Some(json!(format!("{chain_id:#x}"))),
                    "eth_blockNumber" => Some(json!(format!("{:#x}", BURN_BLOCK + 20))),
                    "eth_getBlockByNumber" => {
                        let number = hex_u64(&req["params"][0]).unwrap_or(BURN_BLOCK + 20);
                        let mut block = block_json(number);
                        let speed = knobs.blocks_per_second.load(Ordering::SeqCst);
                        if let Some(age) = (BURN_BLOCK + 20 - number).checked_div(speed) {
                            block["timestamp"] = json!(format!("{:#x}", NOW as u64 - age));
                        }
                        Some(block)
                    }
                    "eth_getTransactionCount" => {
                        Some(json!(format!("{:#x}", knobs.pending_count.load(Ordering::SeqCst))))
                    }
                    "eth_getTransactionReceipt" if chain_id == 999 => {
                        knobs.receipts_read.fetch_add(1, Ordering::SeqCst);
                        Some(if knobs.receipt_missing.load(Ordering::SeqCst) {
                            Value::Null
                        } else {
                            let mut r = receipt.clone();
                            r["from"] = json!(from);
                            r["to"] = to;
                            if knobs.non_burn.load(Ordering::SeqCst) {
                                r["logs"] = json!([]);
                            }
                            r
                        })
                    }
                    "eth_getTransactionByHash" if chain_id == 999 => {
                        let nonce = if knobs.wrong_nonce.load(Ordering::SeqCst) { NONCE + 1 } else { NONCE };
                        Some(json!({
                            "hash": BURN_TX, "from": from, "to": to, "nonce": format!("{nonce:#x}"),
                            "blockNumber": receipt["blockNumber"], "blockHash": receipt["blockHash"],
                            "transactionIndex": "0x0", "value": "0x0", "gas": "0x4e87f", "input": "0x",
                            "gasPrice": "0x3ba2cf5e", "maxFeePerGas": "0x3ba2cf5e", "maxPriorityFeePerGas": "0x1",
                            "chainId": "0x3e7", "type": "0x2", "accessList": [],
                            "v": "0x0", "yParity": "0x0", "r": "0x1", "s": "0x1"
                        }))
                    }
                    "eth_getTransactionReceipt" if chain_id == 1 && to_hyperevm => {
                        let mut r = receipt.clone();
                        r["transactionHash"] = json!(BURN_TX);
                        r["logs"] = burn_to_hyperevm(&receipt, &deployments);
                        Some(r)
                    }
                    "eth_getTransactionReceipt" if chain_id == 1 && knobs.claimed_nonce.lock().unwrap().is_some() => {
                        Some(bundled_claim_receipt(&receipt, &deployments, &knobs))
                    }
                    "eth_getLogs" if knobs.refuses(&req["params"][0]) => {
                        return Json(json!({"jsonrpc": "2.0", "id": req["id"],
                            "error": {"code": -32603, "message": "403 Forbidden"}}));
                    }
                    "eth_getLogs"
                        if chain_id == 999
                            && hex_u64(&req["params"][0]["fromBlock"])
                                .is_some_and(|b| b < knobs.logs_kept_from.load(Ordering::SeqCst)) =>
                    {
                        let at = |k: &str| hex_u64(&req["params"][0][k]).unwrap_or(0);
                        knobs.refused_scans.lock().unwrap().push((at("fromBlock"), at("toBlock")));
                        return Json(json!({"jsonrpc": "2.0", "id": req["id"], "error": {"code": -32602,
                            "message": "Archive requests require a personal token"}}));
                    }
                    "eth_getLogs"
                        if chain_id == 1
                            && hex_u64(&req["params"][0]["fromBlock"])
                                .is_some_and(|b| b < knobs.arrival_logs_from.load(Ordering::SeqCst)) =>
                    {
                        return Json(json!({"jsonrpc": "2.0", "id": req["id"], "error": {"code": -32602,
                            "message": "Archive requests require a personal token"}}));
                    }
                    "eth_getLogs" if chain_id == 1 && knobs.claim_logs_fail.load(Ordering::SeqCst) => {
                        return Json(json!({"jsonrpc": "2.0", "id": req["id"],
                            "error": {"code": -32603, "message": "internal error"}}));
                    }
                    "eth_getLogs"
                        if chain_id == 1
                            && knobs.bundled_claim.load(Ordering::SeqCst)
                            && req["params"][0]["topics"][2].is_string()
                            && window_holds(&req["params"][0], CLAIM_BLOCK) =>
                    {
                        *knobs.claimed_nonce.lock().unwrap() =
                            req["params"][0]["topics"][2].as_str().map(str::to_string);
                        let r = bundled_claim_receipt(&receipt, &deployments, &knobs);
                        Some(json!([r["logs"][3]]))
                    }
                    // Source discovery sees the real burn logs only in a window
                    // that contains the burn block, so chunked scans cannot
                    // duplicate them. The destination fixture has no mint.
                    "eth_getLogs" => {
                        let filter = &req["params"][0];
                        let from_block = hex_u64(&filter["fromBlock"]).unwrap_or(0);
                        let to_block = hex_u64(&filter["toBlock"]).unwrap_or(u64::MAX);
                        let burn_topic = format!("{:?}", <super::cctp_discover::DepositForBurn as alloy::sol_types::SolEvent>::SIGNATURE_HASH);
                        if chain_id == 999 && filter["topics"][0].to_string().contains(&burn_topic) {
                            knobs.burn_scans.lock().unwrap().push((from_block, to_block));
                            let fail_from = knobs.burn_logs_fail_from.load(Ordering::SeqCst);
                            if knobs.burn_logs_fail.load(Ordering::SeqCst)
                                || (fail_from > 0 && to_block >= fail_from)
                            {
                                return Json(json!({"jsonrpc": "2.0", "id": req["id"],
                                    "error": {"code": -32603, "message": "internal error"}}));
                            }
                        }
                        Some(if chain_id == 999 && from_block <= BURN_BLOCK && BURN_BLOCK <= to_block {
                            let mut logs = receipt["logs"].as_array().unwrap().clone();
                            if knobs.logs_by_topic.load(Ordering::SeqCst) {
                                logs.retain(|l| l["topics"][0] == json!(burn_topic));
                            }
                            json!(logs)
                        } else {
                            json!([])
                        })
                    }
                    "eth_getCode" if claimable => Some(json!("0x6001")),
                    "eth_getCode" => Some(json!("0x")),
                    "eth_call"
                        if knobs.nonce_unread.load(Ordering::SeqCst)
                            && req["params"][0]
                                .to_string()
                                .contains(&selector("usedNonces(bytes32)")) =>
                    {
                        knobs.nonce_unread_asked.fetch_add(1, Ordering::SeqCst);
                        return Json(json!({"jsonrpc": "2.0", "id": req["id"],
                            "error": {"code": -32603, "message": "internal error"}}));
                    }
                    "eth_call" if claimable => Some(destination_call(
                        req["params"][0]["data"]
                            .as_str()
                            .or(req["params"][0]["input"].as_str())
                            .unwrap_or(""),
                        &deployments,
                        chain_id,
                        knobs.nonce_used.load(Ordering::SeqCst),
                    )),
                    "eth_call" => Some(json!("0x")),
                    "eth_estimateGas" if claimable && knobs.expired.load(Ordering::SeqCst) => {
                        knobs.estimates.fetch_add(1, Ordering::SeqCst);
                        return Json(json!({"jsonrpc": "2.0", "id": req["id"], "error": {"code": 3,
                            "message": "execution reverted: Message expired and must be re-signed"}}));
                    }
                    "eth_estimateGas" if claimable => Some(json!("0x30000")),
                    "eth_gasPrice" | "eth_maxPriorityFeePerGas" if claimable => Some(json!("0x1")),
                    "eth_feeHistory" if claimable => Some(json!({
                        "oldestBlock": "0x1", "baseFeePerGas": ["0x1", "0x1"],
                        "gasUsedRatio": [0.5], "reward": [["0x1"]]
                    })),
                    "eth_sendRawTransaction" | "eth_sendTransaction" => {
                        knobs.send_calls.fetch_add(1, Ordering::SeqCst);
                        knobs.sent_on.lock().unwrap().push(chain_id);
                        // The node's acknowledgement is the raw bytes' hash.
                        let raw = req["params"][0].as_str().unwrap_or("0x");
                        Some(json!(alloy::primitives::keccak256(
                            alloy::hex::decode(raw).unwrap_or_default()
                        )))
                    }
                    _ => None,
                };
                match result {
                    Some(result) => Json(json!({"jsonrpc": "2.0", "id": req["id"], "result": result})),
                    None => {
                        eprintln!("fixture rpc {chain_id}: unmodelled method {method}");
                        Json(json!({"jsonrpc": "2.0", "id": req["id"],
                            "error": {"code": -32601, "message": format!("fixture does not model {method}")}}))
                    }
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    endpoint
}

struct Harness {
    settings: Settings,
    providers: Providers,
    store: Arc<Mutex<IndexerStore>>,
    manifest: Value,
    knobs: Arc<Knobs>,
}

async fn harness(knobs: Arc<Knobs>) -> Harness {
    let (burns, manifest) = fixture();
    let source = rpc(999, burns.clone(), knobs.clone()).await;
    let dest = rpc(1, burns, knobs.clone()).await;
    let state = tempfile::tempdir().unwrap();
    let mut settings: Settings = serde_json::from_value(json!({
        "state_dir": state.path(), "mcp": {"mode": "read-write", "event_chunk_size": 100},
        "rpc_urls": {"hyperevm": source, "mainnet": dest},
        "safes": {
            "source": {"chain": "hyperevm", "safe": SAFE, "module": MODULE, "operator_address": OPERATOR},
            "destination": {"chain": "mainnet", "safe": SAFE, "module": MODULE}
        }
    }))
    .unwrap();
    settings.state_dir = Some(state.path().to_path_buf());
    std::mem::forget(state);
    // The unsigned deployment fixture supplies reviewed CCTP facts; this is not
    // an installation-signature claim (same normalization as the lifecycle test).
    let mut unsigned = manifest.clone();
    unsigned["verification"]["manifest_sig"] = json!("");
    let pkg: crate::packages::PackageManifest = serde_json::from_value(unsigned).unwrap();
    crate::packages::registry::PackageRegistry::new(settings.registry_dir())
        .install(
            "source",
            crate::packages::registry::InstalledPackage {
                package_id: pkg.package_id.clone(),
                version: pkg.version.clone(),
                installed_at_unix: 0,
                api_key: None,
                manifest: pkg,
                content_hash: None,
                signed_manifest: None,
            },
        )
        .unwrap();
    let providers = Providers::from_settings(&settings).await.unwrap();
    let store = Arc::new(Mutex::new(
        IndexerStore::open(&settings.state_dir.as_ref().unwrap().join("ops.db")).unwrap(),
    ));
    Harness {
        settings,
        providers,
        store,
        manifest,
        knobs,
    }
}

impl Harness {
    fn persist(&self, row: OperationRow) {
        self.store.lock().unwrap().record_operation(&row).unwrap();
    }
    /// Boot reconcile, then one poll cycle: what a restart does.
    async fn restart(&self) {
        reliability::reconcile_pending(&self.store, &self.providers, &self.settings, NOW).await;
        resolve::poll_pending(&self.store, &self.providers, &self.settings, None, NOW).await;
    }
    fn row(&self, id: &str) -> OperationRow {
        self.store
            .lock()
            .unwrap()
            .get_operation(id)
            .unwrap()
            .expect("row survives")
    }
    fn bridge_rows(&self) -> Vec<OperationRow> {
        let mut rows: Vec<OperationRow> = self
            .store
            .lock()
            .unwrap()
            .pending_operations()
            .unwrap()
            .into_iter()
            .filter(|op| op.kind == "bridge")
            .collect();
        rows.sort_by(|a, b| a.id.cmp(&b.id));
        rows
    }
    fn recovered_events(&self) -> Vec<crate::indexer::EventRow> {
        self.store
            .lock()
            .unwrap()
            .events_between("source", 0, u64::MAX, 1000)
            .unwrap()
            .into_iter()
            .filter(|e| {
                e.kind == "BridgeSent" && e.payload_json.contains("\"recovered_from_receipt\":true")
            })
            .collect()
    }
}

fn discovered_id(log_index: u64) -> String {
    format!("cctp-discovered:{}:{}", BURN_TX, log_index)
}

#[tokio::test]
async fn c_confirmed_burn_recovers_the_pipeline_row_once_and_restarts_are_idempotent() {
    let knobs = Arc::new(Knobs::default());
    knobs.pending_count.store(NONCE + 1, Ordering::SeqCst);
    let h = harness(knobs).await;
    h.persist(probe_row(
        "op-1",
        status::PENDING,
        Some(BURN_TX),
        probe_detail(&h.manifest),
    ));
    // The persisted shape is a probe, not a record.
    assert!(matches!(
        recovery::classify(&h.row("op-1")),
        recovery::BridgeRow::Probe(_)
    ));
    assert!(recovery::canonical(&h.row("op-1")).is_none());

    h.restart().await;

    let op = h.row("op-1");
    assert_eq!(
        op.status,
        status::PENDING,
        "recovered rows resolve like any bridge row"
    );
    assert_eq!(
        op.reason_code.as_deref(),
        Some(reason_code::BRIDGE_RECORD_RECOVERED)
    );
    let p = recovery::canonical(&op).expect("canonical PendingBridge after recovery");
    assert!(
        !op.reason.as_deref().unwrap_or("").contains("differs"),
        "an exact floor leaves no note: {:?}",
        op.reason
    );
    assert_eq!(p.min_output_amount, EXACT_FLOOR);
    assert_eq!(p.state, BridgeState::Sent);
    assert_eq!(p.settled_by, None, "a recovered send is a normal one");
    assert_eq!(
        p.source_tx.as_deref().map(str::to_lowercase),
        Some(BURN_TX.into())
    );
    assert_eq!(p.sent_block, Some(BURN_BLOCK));
    assert_eq!(p.bridge, BridgeKind::CctpV2.label());
    assert_eq!(p.input_amount, "1000000");
    assert_eq!(p.recipient.to_lowercase(), SAFE);
    assert_eq!(
        p.cctp_route.as_ref().map(|r| (r.from_chain, r.to_chain)),
        Some((999, 1))
    );
    assert_eq!(
        h.recovered_events().len(),
        1,
        "one BridgeSent event says the record came from a receipt"
    );

    // The receipt holds two identical burns. Log 8 is the pipeline row's; log 18
    // is a second real burn that discovery must record under its own id. What
    // must never exist is a discovered twin of log 8 or a legacy whole-tx row.
    let ids: Vec<String> = h.bridge_rows().iter().map(|op| op.id.clone()).collect();
    assert!(ids.contains(&"op-1".to_string()));
    assert!(
        !ids.contains(&discovered_id(8)),
        "no duplicate for the burn the pipeline row owns: {ids:?}"
    );
    assert!(
        !ids.contains(&format!("cctp-discovered:{BURN_TX}")),
        "no legacy whole-transaction row: {ids:?}"
    );
    assert!(
        ids.len() <= 2
            && ids
                .iter()
                .all(|id| id == "op-1" || id == &discovered_id(18)),
        "{ids:?}"
    );
    let credited = in_flight_raw_by_token(
        &h.bridge_rows()
            .iter()
            .filter_map(recovery::canonical)
            .collect::<Vec<_>>(),
    )
    .0;
    let token: Address = p.input_token.parse().unwrap();
    assert_eq!(
        credited.get(&token).copied(),
        Some(U256::from(1_000_000u64) * U256::from(ids.len() as u64)),
        "each real burn is credited in flight exactly once"
    );

    // Restarting again learns nothing new: same rows, same bytes, no sends.
    h.restart().await;
    let second = serde_json::to_string(&h.bridge_rows()).unwrap();
    h.restart().await;
    assert_eq!(
        serde_json::to_string(&h.bridge_rows()).unwrap(),
        second,
        "third restart equals second"
    );
    assert_eq!(h.recovered_events().len(), 1, "recovery is recorded once");
    assert_eq!(
        h.knobs.send_calls.load(Ordering::SeqCst),
        0,
        "recovery never rebroadcasts"
    );
}

#[tokio::test]
async fn a_hashless_row_with_unconsumed_nonce_closes_never_broadcast_only_after_two_reads() {
    let knobs = Arc::new(Knobs::default());
    knobs.pending_count.store(NONCE, Ordering::SeqCst); // unconsumed
    knobs.receipt_missing.store(true, Ordering::SeqCst);
    let h = harness(knobs).await;
    h.persist(probe_row(
        "op-a",
        status::SEND_UNCONFIRMED,
        None,
        probe_detail(&h.manifest),
    ));

    h.restart().await;
    let first = h.row("op-a");
    assert_eq!(
        first.status,
        status::PENDING,
        "one unconsumed read is not proof"
    );
    let stamped = reliability::parse_broadcast_probe(&first.detail_json).expect("still a probe");
    assert!(
        stamped.unconsumed_since.is_some(),
        "the first observation is stamped, not lost"
    );
    assert!(recovery::canonical(&first).is_none());

    // resolve_by_nonce reads the wall clock; backdate the stamp instead of sleeping.
    let backdated = reliability::with_unconsumed_since(
        &first.detail_json,
        chrono::Utc::now().timestamp() - NONCE_UNCONSUMED_CONFIRM_S - 1,
    );
    h.persist(OperationRow {
        detail_json: backdated,
        ..first
    });
    h.restart().await;
    let second = h.row("op-a");
    assert_eq!(second.status, status::NEVER_BROADCAST);
    assert!(
        h.bridge_rows().is_empty(),
        "never_broadcast is terminal; nothing is in flight"
    );
    assert_eq!(h.knobs.send_calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn b_hashless_row_with_consumed_nonce_is_terminal_manual_check_with_no_resend() {
    let knobs = Arc::new(Knobs::default());
    knobs.pending_count.store(NONCE + 1, Ordering::SeqCst); // consumed
    knobs.receipt_missing.store(true, Ordering::SeqCst);
    let h = harness(knobs).await;
    h.persist(probe_row(
        "op-b",
        status::SEND_UNCONFIRMED,
        None,
        probe_detail(&h.manifest),
    ));
    h.restart().await;
    let row = h.row("op-b");
    assert_eq!(
        row.status,
        status::MANUAL_CHECK_REQUIRED,
        "same terminal outcome as execute/swap rows"
    );
    assert!(
        row.reason
            .as_deref()
            .is_some_and(|r| r.contains("consumed")),
        "explicit reason: {:?}",
        row.reason
    );
    assert!(
        recovery::canonical(&row).is_none(),
        "no receipt, no coerced PendingBridge"
    );
    assert!(
        h.bridge_rows().is_empty(),
        "terminal rows are not in flight"
    );
    assert_eq!(h.knobs.send_calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn hash_without_receipt_stays_pending_with_receipt_pending_reason() {
    let knobs = Arc::new(Knobs::default());
    knobs.pending_count.store(NONCE + 1, Ordering::SeqCst);
    knobs.receipt_missing.store(true, Ordering::SeqCst);
    let h = harness(knobs).await;
    h.persist(probe_row(
        "op-h",
        status::PENDING,
        Some(BURN_TX),
        probe_detail(&h.manifest),
    ));
    h.restart().await;
    let row = h.row("op-h");
    assert_eq!(row.status, status::PENDING);
    assert_eq!(
        row.reason_code.as_deref(),
        Some(reason_code::BRIDGE_RECEIPT_PENDING)
    );
    assert!(
        recovery::canonical(&row).is_none(),
        "no receipt, no record, no in-flight credit"
    );
    assert!(h.recovered_events().is_empty());
    assert_eq!(h.knobs.send_calls.load(Ordering::SeqCst), 0);
}

async fn refused(configure: impl Fn(&Knobs)) -> OperationRow {
    let knobs = Arc::new(Knobs::default());
    knobs.pending_count.store(NONCE + 1, Ordering::SeqCst);
    configure(&knobs);
    let h = harness(knobs).await;
    h.persist(probe_row(
        "op-r",
        status::PENDING,
        Some(BURN_TX),
        probe_detail(&h.manifest),
    ));
    h.restart().await;
    let row = h.row("op-r");
    assert_eq!(
        row.status,
        status::PENDING,
        "refused rows stay visible and pending"
    );
    assert_eq!(
        row.reason_code.as_deref(),
        Some(reason_code::BRIDGE_RECOVERY_REFUSED)
    );
    assert!(
        recovery::canonical(&row).is_none(),
        "a refused receipt never becomes this row's burn"
    );
    assert!(
        matches!(recovery::classify(&row), recovery::BridgeRow::Probe(_)),
        "the probe is preserved"
    );
    assert!(
        h.recovered_events().is_empty(),
        "nothing changed on chain, so no event"
    );
    assert_eq!(h.knobs.send_calls.load(Ordering::SeqCst), 0);
    // The refusal does not bleed into discovery either way: no row claims log 8
    // under a discovered id while the pipeline row still owns the hash.
    assert!(!h.bridge_rows().iter().any(|op| op.id == discovered_id(8)));
    row
}

#[tokio::test]
async fn e_receipt_from_another_sender_is_refused() {
    let row = refused(|k| k.wrong_from.store(true, Ordering::SeqCst)).await;
    assert!(
        row.reason.as_deref().is_some_and(|r| r.contains("sender")),
        "{:?}",
        row.reason
    );
}

#[tokio::test]
async fn e2_receipt_to_another_callee_is_refused() {
    // The fixture's real callee is Multicall3, not the module.
    let row = refused(|k| k.raw_callee.store(true, Ordering::SeqCst)).await;
    assert!(
        row.reason.as_deref().is_some_and(|r| r.contains("callee")),
        "{:?}",
        row.reason
    );
}

#[tokio::test]
async fn e3_transaction_nonce_mismatch_is_refused() {
    let row = refused(|k| k.wrong_nonce.store(true, Ordering::SeqCst)).await;
    assert!(
        row.reason.as_deref().is_some_and(|r| r.contains("nonce")),
        "{:?}",
        row.reason
    );
}

#[tokio::test]
async fn f_mined_transaction_without_this_burn_is_refused() {
    let row = refused(|k| k.non_burn.store(true, Ordering::SeqCst)).await;
    assert!(
        row.reason
            .as_deref()
            .is_some_and(|r| r.contains("DepositForBurn")),
        "{:?}",
        row.reason
    );
}

/// A persisted floor that differs from the burn's fee is still this row's
/// transaction: hash, sender, nonce, callee, depositor, token, amount and domain
/// all bound it. The record takes the chain's values and says so.
#[tokio::test]
async fn c2_floor_mismatch_recovers_with_a_note_and_the_chain_floor() {
    let knobs = Arc::new(Knobs::default());
    knobs.pending_count.store(NONCE + 1, Ordering::SeqCst);
    let h = harness(knobs).await;
    h.persist(probe_row(
        "op-c2",
        status::PENDING,
        Some(BURN_TX),
        probe_detail_with(&h.manifest, EXACT_AMOUNT, "1000000"),
    ));
    h.restart().await;
    let op = h.row("op-c2");
    assert_eq!(
        op.reason_code.as_deref(),
        Some(reason_code::BRIDGE_RECORD_RECOVERED)
    );
    // The row's reason is overwritten by the CCTP resolver's own observation in
    // the same restart; the BridgeSent event is where the note stays durable.
    let events = h.recovered_events();
    assert!(
        events.iter().any(|e| e.payload_json.contains(
            "the persisted order floor 1000000 differs from the burn's 999900 (maxFee 100)"
        )),
        "{:?}",
        events
            .iter()
            .map(|e| e.payload_json.clone())
            .collect::<Vec<_>>()
    );
    let p = recovery::canonical(&op).expect("recovered despite the floor difference");
    assert_eq!(
        p.min_output_amount, EXACT_FLOOR,
        "the record uses the chain's floor"
    );
    assert_eq!(p.input_amount, EXACT_AMOUNT);
    assert_eq!(p.state, BridgeState::Sent);
    assert_eq!(h.recovered_events().len(), 1);
    assert_eq!(h.knobs.send_calls.load(Ordering::SeqCst), 0);
}

/// The floor is the only tolerated difference. A different amount is a
/// different burn, and the row is refused rather than re-bound.
#[tokio::test]
async fn f2_different_amount_is_refused_so_the_floor_tolerance_stays_narrow() {
    let knobs = Arc::new(Knobs::default());
    knobs.pending_count.store(NONCE + 1, Ordering::SeqCst);
    let h = harness(knobs).await;
    h.persist(probe_row(
        "op-f2",
        status::PENDING,
        Some(BURN_TX),
        probe_detail_with(&h.manifest, "999999", "999899"),
    ));
    h.restart().await;
    let row = h.row("op-f2");
    assert_eq!(row.status, status::PENDING);
    assert_eq!(
        row.reason_code.as_deref(),
        Some(reason_code::BRIDGE_RECOVERY_REFUSED)
    );
    assert!(
        row.reason
            .as_deref()
            .is_some_and(|r| r.contains("DepositForBurn")),
        "{:?}",
        row.reason
    );
    assert!(recovery::canonical(&row).is_none());
    assert!(h.recovered_events().is_empty());
}

#[tokio::test]
#[ignore = "needs a destination mint receipt whose message nonce matches the identical-source-burns fixture; the recovered-original-destination fixture is a different transfer"]
async fn d_already_minted_destination_credits_without_a_second_claim() {
    // Expected once the fixture exists: destination eth_getLogs returns the matched mint;
    // after restart the recovered row is Credited with received_tx set, and send_calls == 0.
}

#[test]
fn the_probe_shape_is_what_execute_persists_and_is_not_a_record() {
    let (_, manifest) = fixture();
    let detail = probe_detail(&manifest);
    let v: Value = serde_json::from_str(&detail).unwrap();
    assert_eq!(
        v.as_object().unwrap().keys().collect::<Vec<_>>(),
        ["broadcast_probe", "call", "gas"]
    );
    assert_eq!(v["call"]["kind"], "bridge");
    assert!(serde_json::from_value::<recovery::ProbeOrder>(v["call"]["order"].clone()).is_ok());
    assert!(serde_json::from_value::<metadata::Route>(v["call"]["cctp_route"].clone()).is_ok());
    assert!(reliability::parse_broadcast_probe(&detail).is_some());
    assert!(serde_json::from_str::<PendingBridge>(&detail).is_err());
    #[cfg(feature = "write")]
    assert!(
        serde_json::from_value::<crate::writes::build::BridgeOrderArgs>(v["call"]["order"].clone())
            .is_ok(),
        "the fixture order is the order the write path serializes"
    );
}

/// A ready CCTP claim through the same pass the poller, a one-shot and the owner page run,
/// against the fixture's attested message served by a local Circle (Iris) stub.
#[cfg(feature = "write")]
mod claims_159 {
    use super::*;
    use crate::bridges::claim_pass::{self, PassOutcome};
    use crate::single_instance::HolderKind;

    /// A local Iris that serves the fixture's one completed message.
    async fn iris() -> String {
        iris_with(|_| {}).await
    }

    /// The same with each message changed by `edit`.
    async fn iris_with(edit: impl Fn(&mut Value)) -> String {
        let (burns, _) = fixture();
        let mut complete: Vec<Value> = burns["partial_iris"]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["status"] == "complete")
            .cloned()
            .collect();
        complete.iter_mut().for_each(edit);
        let body = json!({ "messages": complete });
        let app = Router::new().fallback(move || {
            let body = body.clone();
            async move { Json(body) }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        url
    }

    const OP: &str = "op-claim";

    /// The canonical record a pipeline send writes for the fixture's first burn.
    fn canonical_row(manifest: &Value) -> OperationRow {
        let deployments = &manifest["bridge_configuration"]["deployments"];
        let p = crate::bridges::PendingBridge {
            cctp_route: Some(route(manifest)),
            bridge: crate::bridges::BridgeKind::CctpV2.label().into(),
            bridge_id: 3,
            source_chain: "hyperevm".into(),
            dest_chain: "mainnet".into(),
            dest_chain_id: 1,
            input_token: deployments["999"]["usdc"].as_str().unwrap().into(),
            output_token: deployments["1"]["usdc"].as_str().unwrap().into(),
            input_amount: EXACT_AMOUNT.into(),
            min_output_amount: EXACT_FLOOR.into(),
            output_amount: EXACT_AMOUNT.into(),
            recipient: SAFE.into(),
            deposit_id: None,
            source_tx: Some(BURN_TX.into()),
            sent_block: Some(BURN_BLOCK),
            sent_unix: NOW - 600,
            fill_deadline_unix: None,
            state: crate::bridges::BridgeState::Sent,
            received_tx: None,
            received_amount: None,
            shortfall: None,
            timeout_notified: false,
            // The destination scan has caught up to the fixture's head.
            dest_scan_from: Some(BURN_BLOCK + 21),
            dest_scan_window: None,
            refund_scan_from: None,
            dest_scanned_unix: None,
            tracking: None,
            claim_tx: None,
            claim_submitted_unix: None,
            attestation_status: None,
            escalation_notified: false,
            forward_state: None,
            settled_by: None,
        };
        OperationRow {
            id: OP.into(),
            machine: "source".into(),
            kind: "bridge".into(),
            status: status::PENDING.into(),
            reason_code: None,
            reason: None,
            remediation: None,
            tx_hash: Some(BURN_TX.into()),
            detail_json: serde_json::to_string(&p).unwrap(),
            created_unix: NOW - 600,
            updated_unix: NOW - 600,
        }
    }

    struct Claims {
        h: Harness,
        iris: String,
        wallet: alloy::network::EthereumWallet,
    }

    async fn claims() -> Claims {
        let knobs = Arc::new(Knobs::default());
        knobs.claimable.store(true, Ordering::SeqCst);
        knobs.single_burn.store(true, Ordering::SeqCst);
        let h = harness(knobs).await;
        h.persist(canonical_row(&h.manifest));
        Claims {
            iris: iris().await,
            wallet: alloy::network::EthereumWallet::from(
                alloy::signers::local::PrivateKeySigner::random(),
            ),
            h,
        }
    }

    impl Claims {
        fn state_dir(&self) -> std::path::PathBuf {
            self.h.settings.state_dir()
        }
        /// One one-shot pass at `now`, as `orbit-mcp <tool>` runs it, over
        /// `store` (a fresh handle stands in for a fresh process).
        async fn one_shot(&self, store: &Arc<Mutex<IndexerStore>>, now: i64) -> PassOutcome {
            let (providers, settings, wallet, iris) = (
                &self.h.providers,
                &self.h.settings,
                &self.wallet,
                &self.iris,
            );
            claim_pass::run_once(&self.state_dir(), HolderKind::Cli, store, false, || async {
                resolve::poll_pending_with_iris(store, providers, settings, Some(wallet), now, iris)
                    .await
            })
            .await
        }
        fn detail(&self) -> crate::bridges::PendingBridge {
            recovery::canonical(&self.h.row(OP)).unwrap()
        }
        fn sends(&self) -> u64 {
            self.h.knobs.send_calls.load(Ordering::SeqCst)
        }
        fn fresh_store(&self) -> Arc<Mutex<IndexerStore>> {
            Arc::new(Mutex::new(
                IndexerStore::open(&self.state_dir().join("ops.db")).unwrap(),
            ))
        }
    }

    /// Circle has seen the burn but not attested it: that alone is saved, once.
    #[tokio::test]
    async fn an_attestation_still_pending_is_saved_by_itself() {
        let mut c = claims().await;
        c.iris = iris_with(|m| {
            m["status"] = json!("pending_confirmations");
            m["attestation"] = json!("PENDING");
        })
        .await;
        assert_eq!(c.one_shot(&c.h.store, NOW).await, PassOutcome::Ran);
        assert_eq!(c.detail().attestation_status.as_deref(), Some("pending"));
        let saved = c.h.row(OP);
        assert_eq!(c.one_shot(&c.h.store, NOW + 60).await, PassOutcome::Ran);
        assert_eq!(c.h.row(OP).updated_unix, saved.updated_unix, "nothing new");
        assert_eq!(c.sends(), 0);
    }

    /// A one-shot with a ready attestation claims it, once, and gives the
    /// role back; a second process after it sends nothing more.
    #[tokio::test]
    async fn a_one_shot_claims_a_ready_attestation_and_a_second_process_does_not_double_claim() {
        let c = claims().await;
        assert_eq!(c.one_shot(&c.h.store, NOW).await, PassOutcome::Ran);
        assert_eq!(
            c.sends(),
            1,
            "exactly one claim broadcast: {:?}",
            c.h.row(OP)
        );
        let d = c.detail();
        assert!(d.claim_tx.is_some(), "{:?}", c.h.row(OP));
        assert_eq!(d.attestation_status.as_deref(), Some("complete"));
        assert!(!c.state_dir().join("kit.lock").exists(), "role given back");
        assert_eq!(
            claim_pass::plain_state(&d, c.h.row(OP).reason.as_deref(), NOW).code,
            "claim_sent"
        );

        // A second process (its own store handle, its own pass) inside the
        // claim's in-flight window sends nothing.
        let second = c.fresh_store();
        assert_eq!(c.one_shot(&second, NOW + 10).await, PassOutcome::Ran);
        assert_eq!(c.sends(), 1, "no second claim");
        // Once the destination says the message was received, nothing is
        // sent however late the next pass is.
        c.h.knobs.nonce_used.store(true, Ordering::SeqCst);
        let third = c.fresh_store();
        c.one_shot(&third, NOW + 3_600).await;
        assert_eq!(c.sends(), 1, "a received message is never claimed again");
    }

    /// Circle's message with these bytes in place.
    async fn iris_message(at: std::ops::Range<usize>, word: &str) -> String {
        iris_with(|m| {
            let mut message = m["message"].as_str().unwrap().to_string();
            message.replace_range(2 + 2 * at.start..2 + 2 * at.end, word);
            m["message"] = json!(message);
        })
        .await
    }

    /// An expired attestation is seen in the message: the claim isn't even tried, and Orbit looks
    /// again only every five minutes. A claim that would revert for a reason not seen there costs
    /// no fee either. With a new attestation from Circle the claim goes out.
    #[tokio::test]
    async fn an_expired_attestation_costs_nothing_and_a_new_one_is_claimed() {
        let mut c = claims().await;
        // The fixture's newest block is BURN_BLOCK + 20.
        let last = |block: u64| word_of(U256::from(block))[2..].to_string();
        c.iris = iris_message(344..376, &last(BURN_BLOCK + 20)).await;
        c.h.knobs.expired.store(true, Ordering::SeqCst);
        c.one_shot(&c.h.store, NOW).await;
        let looked = c.h.knobs.receipts_read.load(Ordering::SeqCst);
        assert!(looked > 0);
        for after in [5, 60, 299] {
            c.one_shot(&c.h.store, NOW + after).await;
        }
        let again = c.h.knobs.receipts_read.load(Ordering::SeqCst);
        assert_eq!(again, looked, "nothing asked within five minutes");
        let late = NOW + crate::bridges::cctp_claim::ESCALATE_AFTER_S + 60;
        c.one_shot(&c.h.store, late).await;
        assert!(c.h.knobs.receipts_read.load(Ordering::SeqCst) > looked);
        assert_eq!(c.h.knobs.estimates.load(Ordering::SeqCst), 0, "not tried");
        let row = c.h.row(OP);
        assert_eq!(row.reason.as_deref(), Some(claim_pass::EXPIRED_ATTESTATION));
        let alert =
            c.h.store
                .lock()
                .unwrap()
                .events_between("source", 0, u64::MAX, 1000)
                .unwrap()
                .into_iter()
                .find(|e| e.kind == "bridge_unclaimed")
                .expect("said once");
        assert!(
            alert.payload_json.contains("has expired"),
            "{}",
            alert.payload_json
        );
        assert!(
            !alert.payload_json.contains("remedy"),
            "no claim that can't work"
        );

        // One block before the last: tried, refused by the estimate, nothing signed.
        c.iris = iris_message(344..376, &last(BURN_BLOCK + 21)).await;
        c.one_shot(&c.h.store, late + 400).await;
        assert!(c.h.knobs.estimates.load(Ordering::SeqCst) > 0);
        assert!(
            !c.state_dir().join("cctp-claims").exists(),
            "nothing signed"
        );
        assert_eq!(c.sends(), 0);

        c.h.knobs.expired.store(false, Ordering::SeqCst);
        c.one_shot(&c.h.store, late + 800).await;
        assert_eq!(c.sends(), 1, "{:?}", c.h.row(OP));
    }

    /// Our message claimed in one transaction with another one settles with its own mint and
    /// leaves the transfers in transit, whether the scan meets the claim for the first time
    /// or an earlier version already read past it (with or without noting that it arrived).
    #[tokio::test]
    async fn a_transfer_claimed_in_a_bundle_settles_with_its_own_mint() {
        let read_past = Some(BURN_BLOCK + 21);
        for (scan_from, noted) in [
            (None, None),
            (read_past, None),
            (read_past, Some(crate::bridges::RECEIVED_MINT_UNREAD)),
        ] {
            let c = claims().await;
            c.h.knobs.bundled_claim.store(true, Ordering::SeqCst);
            c.h.knobs.nonce_used.store(true, Ordering::SeqCst);
            let mut p = c.detail();
            p.dest_scan_from = scan_from;
            p.settled_by = noted.map(str::to_string);
            let mut row = c.h.row(OP);
            row.detail_json = serde_json::to_string(&p).unwrap();
            c.h.persist(row);
            let listed = || {
                crate::portfolio::in_flight_entries(&c.h.store, "source")
                    .0
                    .len()
            };
            assert_eq!(listed(), 1);
            // Read past without a note: one pass notes the arrival, one starts the search again,
            // one finds the mint.
            for pass in 0..3 {
                c.one_shot(&c.h.store, NOW + 10 * pass).await;
            }
            let (row, p) = (c.h.row(OP), c.detail());
            assert_eq!(row.status, status::EXECUTED, "{noted:?}: {:?}", row.reason);
            assert_eq!(p.state, crate::bridges::BridgeState::Credited);
            assert_eq!(p.received_amount.as_deref(), Some(EXACT_AMOUNT));
            assert_eq!(p.shortfall.as_deref(), Some("0"));
            assert_eq!(listed(), 0, "{noted:?}: no longer in transit");
            assert_eq!(c.sends(), 0, "a received message is never claimed again");
        }
    }

    /// A step saved as 1 grows back within a pass, without a restart. Every block is read once and
    /// in order, and a transfer that is already recorded, open or settled, gets no second record
    /// and no claim.
    #[tokio::test]
    async fn a_saved_step_of_one_grows_back_and_finds_nothing_twice() {
        use crate::bridges::cctp_discover::cursor_key;
        for settled in [false, true] {
            let c = claims().await;
            c.h.knobs.logs_by_topic.store(true, Ordering::SeqCst);
            let mut row = c.h.row(OP);
            if settled {
                let mut p = c.detail();
                p.state = crate::bridges::BridgeState::Credited;
                row.status = status::EXECUTED.into();
                row.detail_json = serde_json::to_string(&p).unwrap();
                c.h.persist(row);
            }
            let window = format!("{}:window", cursor_key("source"));
            {
                let s = c.h.store.lock().unwrap();
                s.set_checkpoint(&cursor_key("source"), BURN_BLOCK - 300)
                    .unwrap();
                s.set_checkpoint(&window, 1).unwrap();
            }
            facts_checked(&c.h);
            reconcile_at(&c.h, NOW).await;
            let scans = c.h.knobs.burn_scans.lock().unwrap().clone();
            assert!(scans[0].0 <= BURN_BLOCK - 299, "{scans:?}");
            assert_eq!(scans[0].0, scans[0].1, "starts with the saved step");
            assert!(
                scans.windows(2).all(|w| w[1].0 == w[0].1 + 1),
                "no block skipped or read twice: {scans:?}"
            );
            assert_eq!(scans.last().unwrap().1, BURN_BLOCK + 20, "up to the head");
            assert!(scans.len() <= 9, "{scans:?}");
            let saved = c.h.store.lock().unwrap().checkpoint(&window).unwrap();
            assert_eq!(saved, Some(100), "the configured size again");
            assert_eq!(discovery_cursor(&c.h), Some(BURN_BLOCK + 20));
            let rows =
                c.h.store
                    .lock()
                    .unwrap()
                    .operations_by_tx_hash(BURN_TX)
                    .unwrap();
            assert_eq!(rows.len(), 1, "settled {settled}: one transfer, one record");
            assert_eq!(c.sends(), 0);
        }
    }

    /// A read that fails while the step grows leaves the position at the last block read. A new
    /// process goes on from there with the step it had reached.
    #[tokio::test]
    async fn a_failed_read_and_a_restart_leave_no_gap_while_the_step_grows() {
        use crate::bridges::cctp_discover::cursor_key;
        let c = claims().await;
        c.h.knobs.logs_by_topic.store(true, Ordering::SeqCst);
        let window = format!("{}:window", cursor_key("source"));
        {
            let s = c.h.store.lock().unwrap();
            s.set_checkpoint(&cursor_key("source"), BURN_BLOCK - 300)
                .unwrap();
            s.set_checkpoint(&window, 1).unwrap();
        }
        facts_checked(&c.h);
        let fail_from = BURN_BLOCK - 250;
        c.h.knobs
            .burn_logs_fail_from
            .store(fail_from, Ordering::SeqCst);
        reconcile_at(&c.h, NOW).await;
        let stopped = discovery_cursor(&c.h).unwrap();
        let read = |scans: Vec<(u64, u64)>| -> Vec<(u64, u64)> {
            scans.into_iter().filter(|s| s.1 < fail_from).collect()
        };
        let first = read(c.h.knobs.burn_scans.lock().unwrap().clone());
        assert_eq!(first.last().unwrap().1, stopped, "at the last block read");
        let reached = c.h.store.lock().unwrap().checkpoint(&window).unwrap();
        assert!(reached > Some(1), "{reached:?}");

        c.h.knobs.burn_logs_fail_from.store(0, Ordering::SeqCst);
        c.h.knobs.burn_scans.lock().unwrap().clear();
        let store = c.fresh_store();
        reliability::reconcile_pending(&store, &c.h.providers, &c.h.settings, NOW + 86_400).await;
        let second = c.h.knobs.burn_scans.lock().unwrap().clone();
        assert!(second[0].0 <= stopped + 1, "no gap: {stopped} {second:?}");
        assert!(second.windows(2).all(|w| w[1].0 == w[0].1 + 1));
        assert_eq!(second.last().unwrap().1, BURN_BLOCK + 20);
        let saved = store.lock().unwrap().checkpoint(&cursor_key("source"));
        assert_eq!(saved.unwrap(), Some(BURN_BLOCK + 20), "read up to the head");
        assert_eq!(
            store
                .lock()
                .unwrap()
                .operations_by_tx_hash(BURN_TX)
                .unwrap()
                .len(),
            1
        );
    }

    /// Both searches against a connection that refuses more than 4 blocks with words that say
    /// nothing about ranges: the saved step is the last one answered, and every pass gets further.
    #[tokio::test]
    async fn a_refused_larger_step_is_never_saved_and_both_searches_move_on() {
        use crate::bridges::cctp_discover::cursor_key;
        let c = claims().await;
        c.h.knobs.logs_at_most.store(4, Ordering::SeqCst);
        c.h.knobs.nonce_used.store(true, Ordering::SeqCst);
        let window = format!("{}:window", cursor_key("source"));
        let start = BURN_BLOCK - 1_000;
        {
            let s = c.h.store.lock().unwrap();
            s.set_checkpoint(&cursor_key("source"), start).unwrap();
            s.set_checkpoint(&window, 1).unwrap();
        }
        let mut p = c.detail();
        p.dest_scan_from = Some(start);
        // Sent before `start`, so the search goes on from there.
        p.sent_unix = NOW - 86_400;
        p.dest_scan_window = Some(1);
        p.settled_by = Some(crate::bridges::RECEIVED_MINT_SEARCHED_AGAIN.into());
        let mut row = c.h.row(OP);
        row.detail_json = serde_json::to_string(&p).unwrap();
        c.h.persist(row);
        facts_checked(&c.h);
        let (mut burns_at, mut arrivals_at) = (start, start);
        for round in 0..3 {
            let at = NOW + 3_600 * round;
            reconcile_at(&c.h, at).await;
            c.one_shot(&c.h.store, at + 60).await;
            let saved = c.h.store.lock().unwrap().checkpoint(&window).unwrap();
            assert_eq!(saved, Some(4), "round {round}");
            assert_eq!(c.detail().dest_scan_window, Some(4), "round {round}");
            let burns = discovery_cursor(&c.h).unwrap();
            let arrivals = c.detail().dest_scan_from.unwrap();
            assert!(burns > burns_at, "round {round}: {burns}");
            assert!(arrivals > arrivals_at, "round {round}: {arrivals}");
            (burns_at, arrivals_at) = (burns, arrivals);
        }
    }

    /// The only open row is one the search found, with the note of this version or without it.
    async fn found_row(noted: bool) -> Claims {
        let c = claims().await;
        let mut row = c.h.row(OP);
        let mut sent = row.clone();
        sent.status = status::EXECUTED.into();
        c.h.persist(sent);
        let mut detail: Value = serde_json::from_str(&row.detail_json).unwrap();
        let fields = detail.as_object_mut().unwrap();
        fields.remove("settled_by");
        if noted {
            fields.insert(
                "settled_by".into(),
                json!(crate::bridges::FOUND_LATER_UNCHECKED),
            );
        }
        row.id = discovered_id(8);
        row.reason_code = Some("discovered_unrecorded_burn".into());
        row.detail_json = detail.to_string();
        c.h.persist(row);
        c
    }

    /// What the found row adds to the total. USDC is the accounting currency here, so it needs no
    /// price. The rest of the total has to stay known.
    async fn counted(c: &Claims, store: &Arc<Mutex<IndexerStore>>) -> U256 {
        let provider = c.h.providers.get("hyperevm").unwrap();
        let (credit, entries, _, readable, _) = crate::portfolio::in_flight_credit(
            store,
            "source",
            provider,
            MODULE.parse().unwrap(),
            c.detail().input_token.parse().unwrap(),
            BURN_BLOCK,
        )
        .await;
        assert!(readable, "the rest of the total stays known");
        assert_eq!(entries.len(), 1, "still listed");
        assert_eq!(entries[0].valuation_complete, Some(true));
        credit
    }

    /// A row this version found counts only once the destination said it has not received the
    /// transfer; a restart before the answer changes nothing. A row an older version found counts
    /// from the first moment, so an update moves no total. Once received, neither counts.
    #[tokio::test]
    async fn a_transfer_found_later_waits_for_the_answer_and_an_older_row_counts_as_before() {
        let amount: U256 = EXACT_AMOUNT.parse().unwrap();
        for (noted, received) in [(true, false), (true, true), (false, false), (false, true)] {
            let c = found_row(noted).await;
            c.h.knobs.nonce_used.store(received, Ordering::SeqCst);
            let before = if noted { U256::ZERO } else { amount };
            assert_eq!(counted(&c, &c.h.store).await, before, "nobody asked yet");
            c.h.knobs.claimable.store(false, Ordering::SeqCst);
            c.one_shot(&c.h.store, NOW).await;
            assert_eq!(counted(&c, &c.h.store).await, before, "no answer");
            c.h.knobs.claimable.store(true, Ordering::SeqCst);
            c.h.knobs.nonce_unread.store(true, Ordering::SeqCst);
            c.one_shot(&c.h.store, NOW + 5).await;
            assert!(c.h.knobs.nonce_unread_asked.load(Ordering::SeqCst) > 0);
            assert_eq!(counted(&c, &c.h.store).await, before, "only this unread");
            assert_eq!(c.sends(), 0, "unread is no permission to claim");
            let store = c.fresh_store();
            assert_eq!(counted(&c, &store).await, before, "after a restart");
            c.h.knobs.nonce_unread.store(false, Ordering::SeqCst);
            let after = if received { U256::ZERO } else { amount };
            for round in 1..4 {
                c.one_shot(&store, NOW + 10 * round).await;
                assert_eq!(
                    counted(&c, &store).await,
                    after,
                    "{noted} {received}, round {round}"
                );
            }
        }
    }

    /// Every row the search writes has the note from its first write, also two in one pass.
    /// Finding them again changes nothing, neither while the note stands nor after it is gone.
    #[tokio::test]
    async fn every_row_the_search_writes_has_the_note_and_finding_it_again_changes_nothing() {
        use crate::bridges::{FOUND_LATER_UNCHECKED, cctp_discover::cursor_key};
        let h = harness(Arc::new(Knobs::default())).await;
        facts_checked(&h);
        h.knobs.logs_by_topic.store(true, Ordering::SeqCst);
        let search = async |at: i64| {
            h.store
                .lock()
                .unwrap()
                .set_checkpoint(&cursor_key("source"), BURN_BLOCK - 10)
                .unwrap();
            reconcile_at(&h, at).await;
        };
        let notes = || -> Vec<Option<String>> {
            h.bridge_rows()
                .iter()
                .map(|row| recovery::canonical(row).unwrap().settled_by)
                .collect()
        };
        let noted = Some(FOUND_LATER_UNCHECKED.to_string());
        search(NOW).await;
        assert_eq!(notes(), [noted.clone(), noted.clone()]);
        search(NOW + 3_600).await;
        assert_eq!(notes(), [noted.clone(), noted.clone()]);
        let mut row = h.row(&discovered_id(8));
        let mut p = recovery::canonical(&row).unwrap();
        p.settled_by = None;
        row.detail_json = serde_json::to_string(&p).unwrap();
        h.persist(row);
        search(NOW + 7_200).await;
        assert_eq!(h.bridge_rows().len(), 2);
        let again = recovery::canonical(&h.row(&discovered_id(8))).unwrap();
        assert_eq!(again.settled_by, None, "not noted a second time");
    }

    /// Orbit was closed for two hours, someone else completed the transfer to Ethereum, and the
    /// connection keeps the logs of the last 10,000 blocks only. One pass settles it, also when an
    /// earlier version saved a start from long before the send.
    #[tokio::test]
    async fn an_arrival_on_ethereum_settles_with_a_connection_that_keeps_few_logs() {
        let head = BURN_BLOCK + 20;
        for saved in [None, Some(head - 7_200 * 6)] {
            let mut c = claims().await;
            c.h.settings.mcp.event_chunk_size = 10_000;
            c.h.knobs.bundled_claim.store(true, Ordering::SeqCst);
            c.h.knobs.nonce_used.store(true, Ordering::SeqCst);
            c.h.knobs
                .arrival_logs_from
                .store(head - 9_999, Ordering::SeqCst);
            let mut p = c.detail();
            p.sent_unix = NOW - 7_200;
            p.dest_scan_from = saved;
            let mut row = c.h.row(OP);
            row.detail_json = serde_json::to_string(&p).unwrap();
            c.h.persist(row);
            c.one_shot(&c.h.store, NOW).await;
            let (row, p) = (c.h.row(OP), c.detail());
            assert_eq!(row.status, status::EXECUTED, "{saved:?}: {:?}", row.reason);
            assert_eq!(p.received_amount.as_deref(), Some(EXACT_AMOUNT));
            let listed = crate::portfolio::in_flight_entries(&c.h.store, "source").0;
            assert!(listed.is_empty(), "{saved:?}: no longer in transit");
            assert_eq!(c.sends(), 0, "a received message is never claimed again");
        }
    }

    /// Received by someone else, and the connection doesn't keep the logs: the owner page
    /// names the transfer from the second refusal on, until a connection has them. It never counts as
    /// in transit again in between.
    #[tokio::test]
    async fn an_arrival_the_connection_refuses_is_named_until_it_is_found() {
        let c = claims().await;
        c.h.knobs.bundled_claim.store(true, Ordering::SeqCst);
        c.h.knobs.nonce_used.store(true, Ordering::SeqCst);
        c.h.knobs
            .arrival_logs_from
            .store(BURN_BLOCK + 1_000, Ordering::SeqCst);
        let mut p = c.detail();
        p.dest_scan_from = Some(CLAIM_BLOCK - 5);
        let mut row = c.h.row(OP);
        row.detail_json = serde_json::to_string(&p).unwrap();
        c.h.persist(row);
        let named = || {
            let ops = c.h.store.lock().unwrap().pending_operations().unwrap();
            crate::owner::needs_sources::arrivals_refused(&ops)
        };
        for pass in 0..4 {
            c.one_shot(&c.h.store, NOW + 60 * pass).await;
            assert_eq!(named().len(), usize::from(pass >= 1), "pass {pass}");
            assert!(crate::bridges::arrived_mint_unread(&c.detail()));
        }
        let item = named().remove(0);
        assert_eq!(
            item.title,
            "Orbit can’t look up the arrival of 1 USDC on Ethereum"
        );
        assert_eq!(item.open, Some("connections"));
        assert_eq!(item.open_safe.as_deref(), Some("source"));

        c.h.knobs.arrival_logs_from.store(0, Ordering::SeqCst);
        for pass in 4..6 {
            c.one_shot(&c.h.store, NOW + 60 * pass).await;
        }
        assert_eq!(c.h.row(OP).status, status::EXECUTED);
        assert!(named().is_empty());
        assert_eq!(c.sends(), 0);
    }

    /// The last search of `machine` ended well at `at`.
    fn searched_at(h: &Harness, machine: &str, at: i64) {
        let schedule = super::super::cctp_discover::Schedule {
            run: super::super::cctp_discover::run_id(),
            next_due: at as u64,
            failures: 0,
        };
        super::super::cctp_discover::save_schedule(&h.store.lock().unwrap(), machine, schedule);
    }

    /// Right after a claim the search for unrecorded burns waits: a minute at most when the claim
    /// never shows up, not at all once the destination has the message, and not for ever when one
    /// claim follows another. The clock may have been set back.
    #[tokio::test]
    async fn the_burn_search_waits_for_a_claim_just_sent() {
        for (age, received, last_search, searches) in [
            (0, false, 30, false),
            (59, false, 30, false),
            (60, false, 30, true),
            (5, true, 30, true),
            (0, false, 239, false),
            (0, false, 240, true),
            (-5, false, 30, true),
        ] {
            let c = claims().await;
            facts_checked(&c.h);
            searched_at(&c.h, "source", NOW - last_search);
            let mut p = c.detail();
            p.claim_submitted_unix = Some(NOW - age);
            p.settled_by = received.then(|| crate::bridges::RECEIVED_MINT_SEARCHED_AGAIN.into());
            let mut row = c.h.row(OP);
            row.detail_json = serde_json::to_string(&p).unwrap();
            c.h.persist(row);
            c.h.knobs.burn_scans.lock().unwrap().clear();
            reconcile_at(&c.h, NOW).await;
            let searched = !c.h.knobs.burn_scans.lock().unwrap().is_empty();
            assert_eq!(
                searched, searches,
                "claim {age} s ago, received: {received}, last search {last_search} s ago"
            );
        }
    }

    /// Two wallets: a claim of one puts off the searches of both, because they run one after the
    /// other, but not the check of the known transfer. A minute later both are searched again,
    /// although the claim never showed up.
    #[tokio::test]
    async fn a_claim_just_sent_puts_off_the_searches_of_all_wallets_only() {
        let mut c = claims().await;
        let registry = crate::packages::registry::PackageRegistry::new(c.h.settings.registry_dir());
        for package in registry.list("source").unwrap() {
            registry.install("second", package).unwrap();
        }
        let second = c.h.settings.machines["source"].clone();
        c.h.settings.machines.insert("second".into(), second);
        facts_checked(&c.h);
        for machine in ["source", "second"] {
            searched_at(&c.h, machine, NOW - 30);
            let key = super::super::cctp_discover::cursor_key(machine);
            let store = c.h.store.lock().unwrap();
            store.set_checkpoint(&key, QUIET_CURSOR).unwrap();
        }
        let mut p = c.detail();
        p.claim_submitted_unix = Some(NOW);
        let mut row = c.h.row(OP);
        row.detail_json = serde_json::to_string(&p).unwrap();
        c.h.persist(row);
        c.h.knobs.burn_scans.lock().unwrap().clear();
        c.h.knobs.receipts_read.store(0, Ordering::SeqCst);
        reconcile_at(&c.h, NOW).await;
        assert!(c.h.knobs.burn_scans.lock().unwrap().is_empty());
        assert!(
            c.h.knobs.receipts_read.load(Ordering::SeqCst) > 0,
            "the known transfer is checked all the same"
        );

        reconcile_at(&c.h, NOW + 60).await;
        for machine in ["source", "second"] {
            let key = super::super::cctp_discover::cursor_key(machine);
            let cursor = c.h.store.lock().unwrap().checkpoint(&key).unwrap();
            assert!(cursor > Some(QUIET_CURSOR), "{machine} was searched");
        }
    }

    /// The search for the arrival heals the same way and still finds it.
    #[tokio::test]
    async fn an_arrival_is_found_from_a_saved_step_of_one() {
        let c = claims().await;
        c.h.knobs.bundled_claim.store(true, Ordering::SeqCst);
        c.h.knobs.nonce_used.store(true, Ordering::SeqCst);
        let mut p = c.detail();
        p.dest_scan_from = Some(CLAIM_BLOCK - 300);
        p.dest_scan_window = Some(1);
        let mut row = c.h.row(OP);
        row.detail_json = serde_json::to_string(&p).unwrap();
        c.h.persist(row);
        c.one_shot(&c.h.store, NOW).await;
        let (row, p) = (c.h.row(OP), c.detail());
        assert_eq!(row.status, status::EXECUTED, "{:?}", row.reason);
        assert_eq!(p.received_amount.as_deref(), Some(EXACT_AMOUNT));
        assert_eq!(p.dest_scan_window, Some(100));
        assert_eq!(c.sends(), 0, "a received message is never claimed again");
    }

    /// A search still on its way when the arrival is noticed carries on from where it is. Starting
    /// again from the send would only make the wait longer.
    #[tokio::test]
    async fn an_arrival_noticed_during_the_search_does_not_start_it_again() {
        let c = claims().await;
        c.h.knobs.bundled_claim.store(true, Ordering::SeqCst);
        c.h.knobs.nonce_used.store(true, Ordering::SeqCst);
        c.h.knobs.claim_logs_fail.store(true, Ordering::SeqCst);
        let mut p = c.detail();
        p.dest_scan_from = Some(BURN_BLOCK + 5);
        let mut row = c.h.row(OP);
        row.detail_json = serde_json::to_string(&p).unwrap();
        c.h.persist(row);
        for pass in 0..3 {
            c.one_shot(&c.h.store, NOW + 10 * pass).await;
            assert_eq!(c.detail().dest_scan_from, Some(BURN_BLOCK + 5));
            assert!(crate::bridges::arrived_mint_unread(&c.detail()));
        }
        c.h.knobs.claim_logs_fail.store(false, Ordering::SeqCst);
        c.one_shot(&c.h.store, NOW + 40).await;
        assert_eq!(c.h.row(OP).status, status::EXECUTED);
        assert_eq!(c.detail().received_amount.as_deref(), Some(EXACT_AMOUNT));
    }

    /// A record without the block of its send gets it from the receipt the search reads anyway.
    /// The next reading then values the transfer, although its mint is still not matched.
    #[tokio::test]
    async fn an_arrived_transfer_gets_the_block_it_was_sent_in() {
        let c = claims().await;
        c.h.knobs.nonce_used.store(true, Ordering::SeqCst);
        let mut p = c.detail();
        p.sent_block = None;
        p.settled_by = Some(crate::bridges::RECEIVED_MINT_UNREAD.into());
        let mut row = c.h.row(OP);
        row.detail_json = serde_json::to_string(&p).unwrap();
        c.h.persist(row);
        c.one_shot(&c.h.store, NOW).await;
        assert_eq!(c.h.row(OP).status, status::PENDING, "still not matched");
        assert!(crate::bridges::arrived_mint_unread(&c.detail()));
        assert_eq!(c.detail().sent_block, Some(BURN_BLOCK));
    }

    /// The first block that showed the arrival is noted and stays, also for a record an older
    /// version marked without one. Once the mint is found, the search's end takes its place.
    #[tokio::test]
    async fn the_block_of_an_arrival_is_noted_once() {
        use crate::bridges::arrived_by_block;
        for (before, noted) in [
            (None, BURN_BLOCK + 20),
            (Some(crate::bridges::RECEIVED_MINT_UNREAD), BURN_BLOCK + 20),
            (Some("received_mint_unread@7"), 7),
        ] {
            let c = claims().await;
            c.h.knobs.nonce_used.store(true, Ordering::SeqCst);
            c.h.knobs.claim_logs_fail.store(true, Ordering::SeqCst);
            let mut p = c.detail();
            p.dest_scan_from = Some(BURN_BLOCK + 5);
            p.settled_by = before.map(str::to_string);
            assert_ne!(arrived_by_block(&p), Some(BURN_BLOCK + 20));
            let mut row = c.h.row(OP);
            row.detail_json = serde_json::to_string(&p).unwrap();
            c.h.persist(row);
            for pass in 0..2 {
                c.one_shot(&c.h.store, NOW + 10 * pass).await;
                assert_eq!(arrived_by_block(&c.detail()), Some(noted), "{before:?}");
            }
            c.h.knobs.claim_logs_fail.store(false, Ordering::SeqCst);
            c.h.knobs.bundled_claim.store(true, Ordering::SeqCst);
            c.one_shot(&c.h.store, NOW + 40).await;
            assert_eq!(c.h.row(OP).status, status::EXECUTED);
            assert!(arrived_by_block(&c.detail()) >= Some(CLAIM_BLOCK));
        }
    }

    /// A received message whose mint can't be found is searched from the send on once more,
    /// not on every pass; it stays pending.
    #[tokio::test]
    async fn an_unmatched_arrival_is_searched_again_only_once() {
        let c = claims().await;
        c.h.knobs.nonce_used.store(true, Ordering::SeqCst);
        c.one_shot(&c.h.store, NOW).await;
        assert!(c.detail().dest_scan_from > Some(BURN_BLOCK), "noted first");
        c.one_shot(&c.h.store, NOW + 5).await;
        assert_eq!(
            c.detail().dest_scan_from,
            None,
            "searched again from the send"
        );
        for pass in 1..3 {
            c.one_shot(&c.h.store, NOW + 10 * pass).await;
            assert!(
                c.detail().dest_scan_from > Some(BURN_BLOCK),
                "then carries on"
            );
        }
        assert_eq!(c.h.row(OP).status, status::PENDING);
        assert!(c.detail().settled_by.is_some(), "noted as received");
    }

    /// A real second process holding the acting role: the one-shot runs
    /// nothing, so it cannot claim beside it.
    #[tokio::test]
    async fn a_one_shot_beside_a_live_acting_process_does_not_claim() {
        let c = claims().await;
        let mut other = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        std::fs::write(c.state_dir().join("kit.lock"), other.id().to_string()).unwrap();
        let out = c.one_shot(&c.h.store, NOW).await;
        let _ = other.kill();
        let _ = other.wait();
        assert_eq!(out, PassOutcome::OtherProcessActs { pid: other.id() });
        assert_eq!(c.sends(), 0);
        assert!(c.detail().claim_tx.is_none());
    }

    /// A claim runs while actions are paused.
    #[tokio::test]
    async fn a_claim_runs_during_an_actions_pause() {
        let c = claims().await;
        c.h.store
            .lock()
            .unwrap()
            .set_flag("execution_paused", "true")
            .unwrap();
        assert_eq!(c.one_shot(&c.h.store, NOW).await, PassOutcome::Ran);
        assert_eq!(c.sends(), 1);
        assert!(c.detail().claim_tx.is_some());
    }

    /// A paused receiving network holds the claim, says so, raises no
    /// "send it by hand" warning even past its time, and the claim goes
    /// out once the network check clears.
    #[tokio::test]
    async fn a_claim_waits_on_a_paused_receiving_network_and_claims_after_it_clears() {
        let c = claims().await;
        let dir = c.state_dir();
        let safe: Address = SAFE.parse().unwrap();
        crate::onboard::reference_rpc::record_outcome_bound(
            &dir,
            "mainnet",
            safe,
            None,
            NOW - 100,
            &crate::onboard::reference_rpc::SpotOutcome::Diverged("a balance differs".into()),
        );
        assert!(crate::onboard::reference_rpc::divergence(&dir, "mainnet").is_some());
        let late = NOW + crate::bridges::cctp_claim::ESCALATE_AFTER_S + 60;
        c.one_shot(&c.h.store, late).await;
        assert_eq!(c.sends(), 0, "held while the network is paused");
        let row = c.h.row(OP);
        let reason = row.reason.clone().unwrap_or_default();
        assert!(reason.contains(claim_pass::NETWORK_HELD_CLAIM), "{reason}");
        let d = c.detail();
        let plain = claim_pass::plain_state(&d, row.reason.as_deref(), late);
        assert_eq!(plain.hold, Some(claim_pass::Hold::Network));
        assert!(
            !d.escalation_notified,
            "no hand-send warning for a network hold"
        );
        let escalations =
            c.h.store
                .lock()
                .unwrap()
                .events_between("source", 0, u64::MAX, 1000)
                .unwrap()
                .into_iter()
                .filter(|e| e.kind == "bridge_unclaimed")
                .count();
        assert_eq!(escalations, 0);
        // The same pass again changes nothing on the row.
        let before = c.h.row(OP).updated_unix;
        c.one_shot(&c.h.store, late + 5).await;
        assert_eq!(c.h.row(OP).updated_unix, before, "not rewritten while held");

        // The network check clears (a newer agreeing check), then it claims.
        crate::onboard::reference_rpc::record_outcome_bound(
            &dir,
            "mainnet",
            safe,
            None,
            chrono::Utc::now().timestamp() + 5,
            &crate::onboard::reference_rpc::SpotOutcome::Agreed,
        );
        assert!(crate::onboard::reference_rpc::divergence(&dir, "mainnet").is_none());
        c.one_shot(&c.h.store, late + 10).await;
        assert_eq!(c.sends(), 1, "claimed once the check cleared");
    }

    /// The gate matches the receiving network by chain id, so a Safe configured under an
    /// alias still holds the claim.
    #[tokio::test]
    async fn an_aliased_network_name_still_holds_the_claim() {
        let mut c = claims().await;
        let dest = c.h.settings.machines.remove("destination").unwrap();
        c.h.settings.machines.insert(
            "destination".into(),
            crate::settings::MachineConfig {
                chain: "ethereum".into(),
                ..dest
            },
        );
        let dir = c.state_dir();
        crate::onboard::reference_rpc::record_outcome_bound(
            &dir,
            "ethereum",
            SAFE.parse().unwrap(),
            None,
            NOW - 100,
            &crate::onboard::reference_rpc::SpotOutcome::Diverged("a balance differs".into()),
        );
        c.one_shot(&c.h.store, NOW).await;
        assert_eq!(c.sends(), 0, "held under the alias");
        assert!(
            c.h.row(OP)
                .reason
                .unwrap_or_default()
                .contains(claim_pass::NETWORK_HELD_CLAIM)
        );
    }
}

/// Right after a CCTP bridge executed, its row still carries the pre-send probe. Both `call`
/// shapes (JSON object or JSON string) read as the bridge, and a sent one is in transit.
#[test]
fn a_just_sent_bridge_probe_is_a_bridge_in_transit() {
    let (_, manifest) = fixture();
    let object_form = probe_detail(&manifest);
    let mut v: Value = serde_json::from_str(&object_form).unwrap();
    // `call` as a string of JSON.
    v["call"] = json!(v["call"].to_string());
    let string_form = v.to_string();
    for detail in [object_form, string_form] {
        let op = probe_row("b2h", "pending", Some(BURN_TX), detail);
        let recovery::BridgeRow::Probe(probe) = recovery::classify(&op) else {
            panic!("a bridge probe, never unreadable");
        };
        let p = recovery::provisional_record(&op, &probe).expect("in transit");
        assert_eq!(p.state, BridgeState::Sent);
        assert_eq!(p.source_tx.as_deref(), Some(BURN_TX));
        assert_eq!(p.input_amount, EXACT_AMOUNT);
        assert_eq!(p.dest_chain_id, 1);
        assert_eq!(p.bridge, "cctp_v2");
        assert!(
            p.sent_block.is_none(),
            "counted only once its receipt says it left"
        );
        // No hash: nothing is known to have been sent.
        let unsent = probe_row("b2h", "send_unconfirmed", None, probe_detail(&manifest));
        let recovery::BridgeRow::Probe(probe) = recovery::classify(&unsent) else {
            panic!("a bridge probe");
        };
        assert!(recovery::provisional_record(&unsent, &probe).is_none());
    }
}

/// Execute writes the probe's `call` as JSON.
#[cfg(feature = "write")]
#[test]
fn the_probe_call_is_written_as_json() {
    let call = crate::writes::execute::probe_call(r#"{"kind":"bridge","order":{"bridge_id":3}}"#);
    assert_eq!(call["kind"], "bridge");
    assert_eq!(
        crate::writes::execute::probe_call("not json"),
        json!("not json")
    );
}

/// The window after the stored cursor, past the fixture burn,
/// so a pass finds nothing and the head is `BURN_BLOCK + 20`.
const QUIET_CURSOR: u64 = BURN_BLOCK + 5;

fn discovery_cursor(h: &Harness) -> Option<u64> {
    h.store
        .lock()
        .unwrap()
        .checkpoint(&super::cctp_discover::cursor_key("source"))
        .unwrap()
}

fn burn_scans(h: &Harness) -> usize {
    h.knobs.burn_scans.lock().unwrap().len()
}

/// The source's fixed CCTP facts count as checked, as after a first pass in
/// a real process: the fixture does not model them, and the passes under
/// test are the later ones (head, then logs).
fn facts_checked(h: &Harness) {
    let endpoints = h.providers.endpoints("hyperevm").unwrap_or(&[]).to_vec();
    super::cctp_discover::remember_verified(super::cctp_discover::verified_key(
        999,
        &endpoints,
        &route(&h.manifest).source,
    ));
}

async fn reconcile_at(h: &Harness, at: i64) {
    reliability::reconcile_pending(&h.store, &h.providers, &h.settings, at).await;
}

/// A failed discovery window keeps the stored cursor, so the window is asked again only
/// after the backoff.
#[tokio::test]
async fn rpc_scans_a_failed_discovery_window_keeps_the_cursor_and_backs_off() {
    let knobs = Arc::new(Knobs::default());
    knobs.burn_logs_fail.store(true, Ordering::SeqCst);
    let h = harness(knobs).await;
    h.store
        .lock()
        .unwrap()
        .set_checkpoint(&super::cctp_discover::cursor_key("source"), QUIET_CURSOR)
        .unwrap();
    facts_checked(&h);

    reconcile_at(&h, NOW).await;
    assert_eq!(burn_scans(&h), 1, "the first pass asks once");
    assert_eq!(
        discovery_cursor(&h),
        Some(QUIET_CURSOR),
        "a failed window never moves the cursor back"
    );
    // The caller's own 30 s passes inside the backoff ask nothing.
    for later in [30, 60, 90] {
        reconcile_at(&h, NOW + later).await;
    }
    assert_eq!(
        burn_scans(&h),
        1,
        "the failed window is not asked again yet"
    );
    // Past the backoff (twice the 60 s medium cadence) it is asked once more,
    // from the same cursor.
    reconcile_at(&h, NOW + 120).await;
    assert_eq!(burn_scans(&h), 2);
    let asked = h.knobs.burn_scans.lock().unwrap().clone();
    assert_eq!(asked[0].0, QUIET_CURSOR);
    assert_eq!(
        asked[1].0, QUIET_CURSOR,
        "the same start, never one block back"
    );
    // A second failure in a row waits longer.
    reconcile_at(&h, NOW + 300).await;
    assert_eq!(burn_scans(&h), 2);
    reconcile_at(&h, NOW + 360).await;
    // The window is smaller by now and ends before the newest block, so the newest blocks are
    // asked once as well: were they answered, the age would be the reason.
    let asked = h.knobs.burn_scans.lock().unwrap().clone();
    assert_eq!(asked.len(), 4, "{asked:?}");
    assert_eq!(asked[2].0, QUIET_CURSOR);
    assert_eq!(asked[3].1, BURN_BLOCK + 20);
    assert_eq!(discovery_cursor(&h), Some(QUIET_CURSOR));

    // The endpoint answers again: the next due pass reads to the head, in small steps that grow
    // because nothing was answered so far, and the next one waits for the cadence.
    h.knobs.burn_logs_fail.store(false, Ordering::SeqCst);
    reconcile_at(&h, NOW + 360 + 480).await;
    let healed = h.knobs.burn_scans.lock().unwrap().clone();
    assert_eq!(healed[4].0, QUIET_CURSOR);
    assert!(
        healed[4..].windows(2).all(|w| w[1].0 == w[0].1 + 1),
        "no block skipped or read twice: {healed:?}"
    );
    assert_eq!(healed.last().unwrap().1, BURN_BLOCK + 20);
    assert!(healed.len() <= 4 + 5, "{healed:?}");
    assert_eq!(discovery_cursor(&h), Some(BURN_BLOCK + 20));
    reconcile_at(&h, NOW + 360 + 510).await;
    assert_eq!(
        burn_scans(&h),
        healed.len(),
        "idle: the mode's cadence, not every pass"
    );
    reconcile_at(&h, NOW + 360 + 540).await;
    assert_eq!(burn_scans(&h), healed.len() + 1);
}

/// With no bridge in flight, discovery runs at the background
/// cadence (medium: 60 s), not on every 30 s reconcile pass.
#[tokio::test]
async fn rpc_scans_idle_discovery_follows_the_background_cadence() {
    let h = harness(Arc::new(Knobs::default())).await;
    h.store
        .lock()
        .unwrap()
        .set_checkpoint(&super::cctp_discover::cursor_key("source"), QUIET_CURSOR)
        .unwrap();
    facts_checked(&h);
    reconcile_at(&h, NOW).await;
    assert_eq!(burn_scans(&h), 1, "boot always scans");
    reconcile_at(&h, NOW + 30).await;
    assert_eq!(burn_scans(&h), 1, "nothing in flight: not every pass");
    reconcile_at(&h, NOW + 60).await;
    assert_eq!(burn_scans(&h), 2, "due again at the cadence");
}

/// A bridge in flight keeps discovery on every reconcile pass.
#[tokio::test]
async fn rpc_scans_discovery_keeps_every_pass_while_a_bridge_is_in_flight() {
    let knobs = Arc::new(Knobs::default());
    knobs.pending_count.store(NONCE + 1, Ordering::SeqCst);
    let h = harness(knobs).await;
    h.persist(probe_row(
        "op-1",
        status::PENDING,
        Some(BURN_TX),
        probe_detail(&h.manifest),
    ));
    h.store
        .lock()
        .unwrap()
        .set_checkpoint(&super::cctp_discover::cursor_key("source"), QUIET_CURSOR)
        .unwrap();
    facts_checked(&h);
    reconcile_at(&h, NOW).await;
    let first = burn_scans(&h);
    assert!(first >= 1);
    reconcile_at(&h, NOW + 30).await;
    assert!(burn_scans(&h) > first, "in flight: every pass, as before");
}

/// An install that comes from 0.1.18 with a saved size of 1 and 4.58 million blocks behind, on a
/// connection that answers normally: full size within the first pass, closer with every pass, at
/// the newest block after 8. A transfer made outside Orbit near the head is found when the search
/// gets there, not before.
#[tokio::test]
async fn a_saved_size_of_one_millions_of_blocks_behind_catches_up() {
    use crate::bridges::cctp_discover::cursor_key;
    let knobs = Arc::new(Knobs::default());
    knobs.logs_by_topic.store(true, Ordering::SeqCst);
    let mut h = harness(knobs).await;
    h.settings.mcp.event_chunk_size = 10_000;
    let head = BURN_BLOCK + 20;
    let window = format!("{}:window", cursor_key("source"));
    let mut at = head - 4_580_000;
    {
        let s = h.store.lock().unwrap();
        s.set_checkpoint(&cursor_key("source"), at).unwrap();
        s.set_checkpoint(&window, 1).unwrap();
    }
    facts_checked(&h);
    let mut passes = 0;
    while at < head {
        let rows = h.store.lock().unwrap().operations_by_tx_hash(BURN_TX);
        assert!(rows.unwrap().is_empty(), "pass {passes}: found too early");
        reconcile_at(&h, NOW + 30 * passes).await;
        passes += 1;
        let reached = discovery_cursor(&h).unwrap();
        assert!(
            reached >= (at + 500_000).min(head),
            "pass {passes}: {at} to {reached}"
        );
        at = reached;
        let saved = h.store.lock().unwrap().checkpoint(&window).unwrap();
        assert_eq!(saved, Some(10_000), "pass {passes}");
    }
    assert!(passes <= 8, "{passes}");
    let rows = h.store.lock().unwrap().operations_by_tx_hash(BURN_TX);
    assert!(
        !rows.unwrap().is_empty(),
        "found once the search gets there"
    );
}

/// A wallet without any records, on a network with this many blocks a second.
async fn new_wallet(knobs: Arc<Knobs>, blocks_per_second: u64) -> Harness {
    knobs.logs_by_topic.store(true, Ordering::SeqCst);
    knobs
        .blocks_per_second
        .store(blocks_per_second, Ordering::SeqCst);
    let mut h = harness(knobs).await;
    h.settings.mcp.event_chunk_size = 10_000;
    facts_checked(&h);
    h
}

fn older_next(h: &Harness) -> Option<u64> {
    let key = format!("{}:older_next", super::cctp_discover::cursor_key("source"));
    h.store.lock().unwrap().checkpoint(&key).unwrap()
}

fn older_refused(h: &Harness) -> Option<i64> {
    super::cctp_discover::older_refused_since(&h.store.lock().unwrap(), "source")
}

/// A wallet that is new on this computer, on a network with 5 blocks a second: new blocks are read
/// first, then the last 7 days (3,024,000 blocks), newest first, without a gap, and no further.
#[tokio::test]
async fn a_new_wallet_is_searched_seven_days_back_beside_the_new_blocks() {
    let h = new_wallet(Arc::new(Knobs::default()), 5).await;
    let head = BURN_BLOCK + 20;
    reconcile_at(&h, NOW).await;
    let scans = h.knobs.burn_scans.lock().unwrap().clone();
    assert_eq!(scans[0], (head, head), "the newest block first");
    assert_eq!(discovery_cursor(&h), Some(head));
    assert_eq!(scans[1].1, head - 1, "then the block below it");
    let rows = h.store.lock().unwrap().operations_by_tx_hash(BURN_TX);
    assert!(!rows.unwrap().is_empty(), "a recent transfer at once");
    let mut passes = 1;
    while older_next(&h) != Some(0) {
        reconcile_at(&h, NOW + 60 * passes).await;
        passes += 1;
        assert!(passes <= 6, "7 days in 5 passes of 64 requests");
    }
    let older: Vec<(u64, u64)> = h
        .knobs
        .burn_scans
        .lock()
        .unwrap()
        .iter()
        .copied()
        .filter(|s| s.1 < head)
        .collect();
    assert!(
        older.windows(2).all(|w| w[1].1 + 1 == w[0].0),
        "downwards without a gap or an overlap: {older:?}"
    );
    let lowest = older.last().unwrap().0;
    assert!(lowest <= head - 3_024_000, "all of the 7 days: {lowest}");
    assert!(lowest > head - 3_024_000 - 64 * 10_000, "and not much more");
    let before = burn_scans(&h);
    reconcile_at(&h, NOW + 3_600).await;
    assert_eq!(
        burn_scans(&h),
        before + 1,
        "only the new blocks from now on"
    );
}

/// A free connection that keeps no old logs: the older search waits longer from time to time, and
/// the search for new burns goes on at every pass with its full size.
#[tokio::test]
async fn a_connection_without_old_logs_never_holds_back_new_burns() {
    let knobs = Arc::new(Knobs::default());
    knobs
        .logs_kept_from
        .store(BURN_BLOCK + 20, Ordering::SeqCst);
    let h = new_wallet(knobs, 5).await;
    let head = BURN_BLOCK + 20;
    for pass in 0..30 {
        let before = burn_scans(&h);
        reconcile_at(&h, NOW + 60 * pass).await;
        assert!(
            burn_scans(&h) > before,
            "pass {pass}: the new blocks are read"
        );
        assert_eq!(discovery_cursor(&h), Some(head));
        // Refused at passes 0, 2 and 6: said from the third on.
        assert_eq!(older_refused(&h).is_some(), pass >= 6, "pass {pass}");
    }
    assert_eq!(older_next(&h), Some(head - 1), "nothing is taken as read");
    assert_eq!(older_refused(&h), Some(NOW), "since the first refusal");
    let key = |name: &str| format!("{}:{name}", super::cctp_discover::cursor_key("source"));
    let get = |name: &str| h.store.lock().unwrap().checkpoint(&key(name)).unwrap();
    assert!(
        get("older_failures") <= Some(6),
        "waits grow: {:?}",
        get("older_failures")
    );
    assert_ne!(get("window"), Some(1), "the other search keeps its size");

    // A connection that keeps them: the older search goes on where it was.
    h.knobs.logs_kept_from.store(0, Ordering::SeqCst);
    reconcile_at(&h, NOW + 60 * 60).await;
    assert!(older_next(&h) < Some(head - 1));
    assert_eq!(older_refused(&h), None, "gone as soon as it works");
    let rows = h.store.lock().unwrap().operations_by_tx_hash(BURN_TX);
    assert!(!rows.unwrap().is_empty());
}

/// An install that already has a position keeps it; nothing older is searched.
#[tokio::test]
async fn an_install_with_a_position_starts_no_older_search() {
    let h = new_wallet(Arc::new(Knobs::default()), 5).await;
    h.store
        .lock()
        .unwrap()
        .set_checkpoint(&super::cctp_discover::cursor_key("source"), QUIET_CURSOR)
        .unwrap();
    reconcile_at(&h, NOW).await;
    assert_eq!(burn_scans(&h), 1);
    assert_eq!(older_next(&h), None);
}

/// The saved position is older than what the connection keeps: an install whose first search was
/// refused about 42 days back on Ethereum, and one that was off for four days. New burns are found at
/// once, and the blocks in between are read as far as the connection has them, later down to the
/// saved position without a gap.
#[tokio::test]
async fn a_position_the_connection_no_longer_has_never_blocks_the_new_burns() {
    let head = BURN_BLOCK + 20;
    for behind in [302_400u64, 4 * 7_200] {
        let knobs = Arc::new(Knobs::default());
        knobs.logs_kept_from.store(head - 11_000, Ordering::SeqCst);
        let h = new_wallet(knobs, 1).await;
        let position = head - behind;
        let key = super::cctp_discover::cursor_key("source");
        h.store
            .lock()
            .unwrap()
            .set_checkpoint(&key, position)
            .unwrap();
        reconcile_at(&h, NOW).await;
        assert_eq!(discovery_cursor(&h), Some(head), "{behind}");
        let rows = h.store.lock().unwrap().operations_by_tx_hash(BURN_TX);
        assert!(
            !rows.unwrap().is_empty(),
            "{behind}: a recent transfer at once"
        );
        let next = older_next(&h).unwrap();
        assert!(next > position && next < head, "{behind}: {next}");

        // Another connection, which has them all.
        h.knobs.logs_kept_from.store(0, Ordering::SeqCst);
        h.knobs.burn_scans.lock().unwrap().clear();
        let mut passes = 0;
        while older_next(&h) != Some(0) {
            passes += 1;
            assert!(passes < 10, "{behind}: {:?}", older_next(&h));
            reconcile_at(&h, NOW + 3_600 * passes).await;
        }
        let older: Vec<(u64, u64)> = h
            .knobs
            .burn_scans
            .lock()
            .unwrap()
            .iter()
            .copied()
            .filter(|s| s.1 < head)
            .collect();
        assert_eq!(older[0].1, next, "{behind}: on from the last block read");
        assert!(older.windows(2).all(|w| w[1].1 + 1 == w[0].0), "{older:?}");
        assert_eq!(
            older.last().unwrap().0,
            position,
            "{behind}: and no further"
        );
    }
}

/// A connection that refuses everything, or only the size: the position stays where it is.
#[tokio::test]
async fn a_refusal_that_is_not_about_age_leaves_the_position() {
    let knobs = Arc::new(Knobs::default());
    knobs
        .logs_kept_from
        .store(BURN_BLOCK + 1_000, Ordering::SeqCst);
    let h = new_wallet(knobs, 1).await;
    let position = BURN_BLOCK - 50_000;
    h.store
        .lock()
        .unwrap()
        .set_checkpoint(&super::cctp_discover::cursor_key("source"), position)
        .unwrap();
    reconcile_at(&h, NOW).await;
    assert_eq!(discovery_cursor(&h), Some(position));
    assert_eq!(older_next(&h), None);
}

/// An install from before the 7 days, set up three days ago, at one block a second.
async fn earlier_install(knobs: Arc<Knobs>) -> Harness {
    let h = new_wallet(knobs, 1).await;
    let s = h.store.lock().unwrap();
    s.set_checkpoint(&super::cctp_discover::cursor_key("source"), QUIET_CURSOR)
        .unwrap();
    s.insert_snapshot(&crate::indexer::SnapshotRow {
        machine: "source".into(),
        block: 1,
        ts_unix: NOW - 3 * 86_400,
        nav: "0".into(),
        nav_currency: "USD".into(),
        positions_json: "[]".into(),
        balances_json: "[]".into(),
        guardrails_json: "{}".into(),
        warnings_json: "[]".into(),
        nav_decimals: None,
    })
    .unwrap();
    drop(s);
    h
}

/// The ranges read below the saved position.
fn looked_back(h: &Harness) -> Vec<(u64, u64)> {
    let scans = h.knobs.burn_scans.lock().unwrap();
    scans
        .iter()
        .copied()
        .filter(|s| s.1 < QUIET_CURSOR)
        .collect()
}

/// The days before the setup are read once, a pass every five minutes at most, without a gap, and
/// never again.
#[tokio::test]
async fn an_earlier_install_looks_back_once_and_slowly() {
    let h = earlier_install(Arc::new(Knobs::default())).await;
    let mut passes_with_reads = Vec::new();
    for minute in 0..60 {
        let before = looked_back(&h).len();
        reconcile_at(&h, NOW + 60 * minute).await;
        if looked_back(&h).len() > before {
            passes_with_reads.push(minute);
        }
    }
    assert!(passes_with_reads.len() >= 2, "{passes_with_reads:?}");
    assert!(passes_with_reads.windows(2).all(|w| w[1] - w[0] >= 5));
    let read = looked_back(&h);
    assert!(read.windows(2).all(|w| w[1].1 + 1 == w[0].0), "{read:?}");
    let setup = BURN_BLOCK + 20 - 3 * 86_400;
    assert!(read[0].1.abs_diff(setup) <= 1, "{:?}", read[0]);
    assert!(read.last().unwrap().0 <= setup - 7 * 86_400, "all 7 days");
    assert_eq!(older_next(&h), Some(0));
    reconcile_at(&h, NOW + 86_400).await;
    assert_eq!(looked_back(&h).len(), read.len(), "once");
}

/// A connection without logs that old: three refusals and it stops, without a word. The same
/// connection is never asked again; another one goes on where it stopped, to the end, once.
#[tokio::test]
async fn a_refused_look_back_goes_on_with_another_connection() {
    let knobs = Arc::new(Knobs::default());
    knobs
        .logs_kept_from
        .store(QUIET_CURSOR - 1_000, Ordering::SeqCst);
    let mut h = earlier_install(knobs).await;
    for minute in 0..40 {
        reconcile_at(&h, NOW + 60 * minute).await;
        assert_eq!(older_refused(&h), None);
        assert_eq!(discovery_cursor(&h), Some(BURN_BLOCK + 20));
    }
    let refused = || h.knobs.refused_scans.lock().unwrap().len();
    assert_eq!(refused(), 3);
    assert_eq!(looked_back(&h), []);
    let stopped_at = older_next(&h).unwrap();
    assert!(stopped_at > 0);
    h.knobs.logs_kept_from.store(0, Ordering::SeqCst);
    reconcile_at(&h, NOW + 86_400).await;
    assert_eq!(looked_back(&h), [], "the same connection");

    // The same server under another address.
    let other = format!("{}/?other", h.providers.endpoints("hyperevm").unwrap()[0]);
    h.settings.rpc_urls.insert(
        "hyperevm".into(),
        serde_json::from_value(json!(other)).unwrap(),
    );
    h.providers = Providers::from_settings(&h.settings).await.unwrap();
    facts_checked(&h);
    for minute in 0..60 {
        reconcile_at(&h, NOW + 90_000 + 60 * minute).await;
    }
    let read = looked_back(&h);
    assert_eq!(read[0].1, stopped_at);
    assert!(read.windows(2).all(|w| w[1].1 + 1 == w[0].0), "{read:?}");
    assert_eq!(older_next(&h), Some(0), "done");

    // Done is done, also with yet another connection.
    h.settings.rpc_urls.insert(
        "hyperevm".into(),
        serde_json::from_value(json!(format!("{other}2"))).unwrap(),
    );
    h.providers = Providers::from_settings(&h.settings).await.unwrap();
    facts_checked(&h);
    reconcile_at(&h, NOW + 2 * 86_400).await;
    assert_eq!(looked_back(&h).len(), read.len());
}
