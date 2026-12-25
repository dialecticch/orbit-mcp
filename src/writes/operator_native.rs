//! Reviewed native sends signed by one of Orbit's own wallets (operator or
//! guardian): the gas route and the leftover-gas return. One
//! persisted plan per approval, one signed transaction per plan, identical
//! bytes on every retry (at most three broadcasts, as guardian funding).
//! Ledger rows use kind `operator_native`: nothing here is a bridge and
//! nothing here moves NAV. Each row saved before a broadcast carries the
//! send's slot (`broadcast_probe`: sender, network, nonce), the lost-send
//! marker the cancel's slot check and the nonce resolver read.
use crate::pipeline::PipelineCtx;
use alloy::{
    consensus::{Transaction, TxEnvelope, transaction::SignerRecoverable},
    eips::{Decodable2718, Encodable2718},
    network::{EthereumWallet, TransactionBuilder},
    primitives::{Address, B256, Bytes, TxKind, U256},
    providers::{Provider, ProviderBuilder},
    rpc::types::TransactionRequest,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, String>;
pub const KIND: &str = "operator_native";
pub const MAX_BROADCASTS: u8 = 3;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeTx {
    pub chain: String,
    pub chain_id: u64,
    pub from: Address,
    pub to: Address,
    pub value: U256,
    pub data: Bytes,
    pub gas_limit: u64,
    pub gas_price: u128,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Attempt {
    pub nonce: u64,
    pub tx_hash: B256,
    pub signed_raw: Bytes,
    pub broadcasts: u8,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record<P, S> {
    pub plan: P,
    pub sent: Option<S>,
}

pub fn plan_id<P: Serialize>(plan: &P) -> Result<B256> {
    serde_json::to_vec(plan)
        .map(alloy::primitives::keccak256)
        .map_err(|_| "Could not encode the plan".into())
}

fn path(dir: &Path, id: B256) -> PathBuf {
    dir.join(format!("{id:x}.json"))
}

fn sync_directory(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    std::fs::File::open(dir)
        .and_then(|f| f.sync_all())
        .map_err(|_| "Could not sync the plan directory")?;
    Ok(())
}

/// Create-if-absent: a concurrent CLI preparation of the same plan gets the
/// existing record, never a second one.
pub fn create<P, S>(dir: &Path, plan: P) -> Result<(B256, Record<P, S>)>
where
    P: Serialize + DeserializeOwned,
    S: Serialize + DeserializeOwned,
{
    use std::io::Write;
    let id = plan_id(&plan)?;
    std::fs::create_dir_all(dir).map_err(|_| "Could not create the plan directory")?;
    crate::perms::harden_dir(dir).map_err(|_| "Could not secure the plan directory")?;
    let record = Record { plan, sent: None };
    let bytes = serde_json::to_vec(&record).map_err(|_| "Could not encode the plan")?;
    let mut staged =
        tempfile::NamedTempFile::new_in(dir).map_err(|_| "Could not stage the plan")?;
    staged
        .write_all(&bytes)
        .and_then(|_| staged.as_file().sync_all())
        .map_err(|_| "Could not save the plan")?;
    match staged.persist_noclobber(path(dir, id)) {
        Ok(_) => {
            sync_directory(dir)?;
            Ok((id, record))
        }
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => Ok((id, load(dir, id)?)),
        Err(_) => Err("Could not create the plan".into()),
    }
}

pub fn load<P, S>(dir: &Path, id: B256) -> Result<Record<P, S>>
where
    P: Serialize + DeserializeOwned,
    S: DeserializeOwned,
{
    let bytes = crate::watchdog_config::read(&path(dir, id))?;
    let record: Record<P, S> =
        serde_json::from_slice(&bytes).map_err(|_| "The plan is unavailable or invalid")?;
    if plan_id(&record.plan)? != id {
        return Err("The plan does not match its reviewed identity".into());
    }
    Ok(record)
}

pub fn save<P: Serialize, S: Serialize>(dir: &Path, id: B256, record: &Record<P, S>) -> Result<()> {
    if plan_id(&record.plan)? != id {
        return Err("The plan identity changed".into());
    }
    let bytes = serde_json::to_vec(record).map_err(|_| "Could not encode the record")?;
    crate::watchdog_config::save(&path(dir, id), &bytes)?;
    sync_directory(dir)
}

/// Delete one plan file (best effort; housekeeping).
pub fn remove(dir: &Path, id: B256) {
    let _ = std::fs::remove_file(path(dir, id));
    let _ = sync_directory(dir);
}

/// Every plan id in a directory. A missing directory has none; any other
/// listing error (the directory or one of its entries) is an error, never
/// "no plans". Names that are not plan files are skipped.
pub fn ids(dir: &Path) -> Result<Vec<B256>> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(_) => return Err("The plan folder can't be read".into()),
    };
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|_| "The plan folder can't be read")?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if let Some(id) = name
            .strip_suffix(".json")
            .and_then(|stem| format!("0x{stem}").parse().ok())
        {
            out.push(id);
        }
    }
    out.sort();
    Ok(out)
}

pub fn validate_attempt(tx: &NativeTx, a: &Attempt) -> Result<()> {
    // Never value to a HyperCore system address, even a saved retry.
    crate::gas_top_up::refuse_native_to_core_system(tx.chain_id, tx.to, tx.value)?;
    let mut bytes = a.signed_raw.as_ref();
    let envelope =
        TxEnvelope::decode_2718(&mut bytes).map_err(|_| "The saved transaction is invalid")?;
    if !bytes.is_empty()
        || !matches!(envelope, TxEnvelope::Legacy(_))
        || alloy::primitives::keccak256(&a.signed_raw) != a.tx_hash
        || envelope.recover_signer().ok() != Some(tx.from)
        || envelope.chain_id() != Some(tx.chain_id)
        || envelope.to() != Some(tx.to)
        || envelope.value() != tx.value
        || envelope.input() != &tx.data
        || envelope.nonce() != a.nonce
        || envelope.gas_limit() != tx.gas_limit
        || envelope.gas_price() != Some(tx.gas_price)
        || a.broadcasts > MAX_BROADCASTS
    {
        return Err("The saved transaction differs from the reviewed one".into());
    }
    Ok(())
}

/// Sign exactly `tx` at `nonce` (legacy, fixed gas price), nothing filled
/// from the network but the chain identity check. The signing site is Orbit's
/// existing signer path: the wallet the pipeline already holds.
pub async fn sign(
    wallet: EthereumWallet,
    endpoint: &str,
    tx: &NativeTx,
    nonce: u64,
) -> Result<Attempt> {
    crate::gas_top_up::refuse_native_to_core_system(tx.chain_id, tx.to, tx.value)?;
    let transport = crate::chain::pacing::PacedHttp::new(
        crate::chain::provider::http_client().map_err(|_| "Signing transport unavailable")?,
        endpoint.parse().map_err(|_| "Signing RPC invalid")?,
    );
    let signing = ProviderBuilder::new()
        .wallet(wallet)
        .connect_client(alloy::rpc::client::RpcClient::new(transport, false));
    if signing
        .get_chain_id()
        .await
        .map_err(|_| "Signing RPC identity unavailable")?
        != tx.chain_id
    {
        return Err("Signing RPC chain mismatch".into());
    }
    let request = TransactionRequest::default()
        .with_from(tx.from)
        .with_kind(TxKind::Call(tx.to))
        .with_value(tx.value)
        .with_input(tx.data.clone())
        .with_chain_id(tx.chain_id)
        .with_nonce(nonce)
        .with_gas_limit(tx.gas_limit)
        .with_gas_price(tx.gas_price);
    let filled = signing
        .fill(request)
        .await
        .map_err(|_| "The transaction could not be signed")?;
    let raw: Bytes = filled
        .as_envelope()
        .ok_or("Signature unavailable")?
        .encoded_2718()
        .into();
    let attempt = Attempt {
        nonce,
        tx_hash: alloy::primitives::keccak256(&raw),
        signed_raw: raw,
        broadcasts: 0,
    };
    validate_attempt(tx, &attempt)?;
    Ok(attempt)
}

/// A legacy price for a send: today's `price` plus one block's largest base-fee step (an
/// eighth), so it is still included if fees rise a little before it is mined; never above the
/// reviewed `ceiling`, and never below today's price.
pub fn with_headroom(price: u128, ceiling: u128) -> u128 {
    price.saturating_add(price / 8).min(ceiling).max(price)
}

/// The same gate guardian funding applies.
pub fn can_broadcast(ctx: &PipelineCtx) -> Result<()> {
    if ctx.settings.mcp.dev_mode
        || ctx
            .indexer
            .lock()
            .map_err(|_| "Execution status unavailable")?
            .execution_paused(ctx.settings.mcp.execution_paused)
            .map_err(|_| "Execution status unavailable")?
    {
        return Err("Sending gas needs a non-dev signer and unpaused execution".into());
    }
    Ok(())
}

/// The ledger detail: the reviewed transaction's identity and the saved slot
/// marker, never the signed bytes.
pub(crate) fn row_detail(
    id: B256,
    purpose: &str,
    tx: &NativeTx,
    attempt: &Attempt,
    detail: serde_json::Value,
) -> serde_json::Value {
    // After Relay refunds or fails a route, the activity says so rather than
    // reading as a plain success.
    let kind = match (
        purpose,
        detail.get("delivery").and_then(serde_json::Value::as_str),
    ) {
        ("gas_route", Some("refunded")) => "gas_route_refunded",
        ("gas_route", Some("failed" | "failed_for_good")) => "gas_route_failed",
        _ => purpose,
    };
    let provenance = crate::activity::record(&serde_json::json!({ "kind": kind }), &tx.chain);
    serde_json::json!({"plan_id": id, "purpose": purpose, "chain": tx.chain,
        "chain_id": tx.chain_id, "from": tx.from, "to": tx.to,
        "value_raw": tx.value.to_string(), "nonce": attempt.nonce, "detail": detail,
        "broadcast_probe": {"from": format!("{:?}", tx.from), "chain": tx.chain,
            "nonce": attempt.nonce, "target": "mainnet"},
        "activity_provenance": provenance})
}

#[allow(clippy::too_many_arguments)]
pub fn ledger(
    ctx: &PipelineCtx,
    id: B256,
    machine: &str,
    purpose: &str,
    tx: &NativeTx,
    attempt: &Attempt,
    status: &str,
    detail: serde_json::Value,
) -> Result<()> {
    let now = chrono::Utc::now().timestamp();
    let row_id = format!("{purpose}:{id}");
    let store = ctx
        .indexer
        .lock()
        .map_err(|_| "Activity store unavailable")?;
    let created_unix = store
        .get_operation(&row_id)
        .ok()
        .flatten()
        .map_or(now, |r| r.created_unix);
    let row = crate::indexer::store::OperationRow {
        id: row_id,
        machine: machine.into(),
        kind: KIND.into(),
        status: status.into(),
        reason_code: None,
        reason: None,
        remediation: None,
        tx_hash: Some(attempt.tx_hash.to_string()),
        detail_json: row_detail(id, purpose, tx, attempt, detail).to_string(),
        created_unix,
        updated_unix: now,
    };
    store
        .record_operation(&row)
        .map_err(|_| "Could not record the send".into())
}

/// A gas amount is sized at the network's gas price at quote time, so
/// a busy moment makes it larger. Orbit keeps no "normal" price to call a
/// spike against; it says so plainly and names when the quote can be asked
/// for again: this quote's own expiry.
pub fn gas_price_note(expires_at: i64) -> String {
    let at = chrono::DateTime::from_timestamp(expires_at, 0)
        .map(|t| t.format("%H:%M UTC").to_string())
        .unwrap_or_else(|| "this quote expires".into());
    format!(
        "This amount is sized at the network's gas price right now. When the network is busy that price is high, and so is the amount. This quote holds until {at}; ask for a new quote after then and it is priced again."
    )
}

/// Every gas send leaves an audit record, like other writes: the
/// signed send is recorded before it goes out (`SignatureRequested`), and
/// its outcome after (`MainnetBroadcast` with the hash, or `Errored` when
/// the answer did not confirm the submission).
pub fn audit_send_requested(ctx: &PipelineCtx, tool: &str, machine: &str, id: B256, tx_hash: B256) {
    ctx.audit.record(
        tool,
        machine,
        "mainnet",
        crate::safety::audit_log::AuditOutcome::SignatureRequested,
        &serde_json::json!({"plan_id": id}).to_string(),
        None,
        Some(&format!("{tx_hash:?}")),
        None,
        None,
    );
}

/// The outcome half of [`audit_send_requested`]. `outcome` is the
/// broadcast's own word (`submitted`, or why it is unverified).
pub fn audit_send_outcome(
    ctx: &PipelineCtx,
    tool: &str,
    machine: &str,
    id: B256,
    tx_hash: B256,
    outcome: &str,
) {
    let submitted = outcome == "submitted";
    ctx.audit.record(
        tool,
        machine,
        "mainnet",
        if submitted {
            crate::safety::audit_log::AuditOutcome::MainnetBroadcast
        } else {
            crate::safety::audit_log::AuditOutcome::Errored
        },
        &serde_json::json!({"plan_id": id, "outcome": outcome}).to_string(),
        None,
        Some(&format!("{tx_hash:?}")),
        None,
        (!submitted).then_some(outcome),
    );
}

/// Broadcast the saved bytes once; never a verdict on a lost response.
pub async fn broadcast(provider: &crate::chain::RootProvider, attempt: &Attempt) -> &'static str {
    match provider.send_raw_transaction(&attempt.signed_raw).await {
        Ok(pending) if *pending.tx_hash() == attempt.tx_hash => "submitted",
        _ => "submission_unverified",
    }
}

/// The receipt this endpoint holds for `hash`. `Ok(Some(true))` mined and
/// succeeded, `Ok(Some(false))` mined and reverted, `Ok(None)` this endpoint
/// answered "no receipt" (it may lag, or have pruned it), `Err` the read
/// failed or the answer did not match. Neither `Ok(None)` nor `Err` is ever
/// evidence that nothing moved: callers treat both as "can't confirm yet"
/// and keep blocking. Closing a send as "it can never land" needs positive
/// evidence on every endpoint, as in `bridges::absence` observe/decide.
pub async fn mined(provider: &crate::chain::RootProvider, hash: B256) -> Result<Option<bool>> {
    Ok(mined_in_block(provider, hash).await?.map(|(ok, _)| ok))
}

/// [`mined`], plus the block the receipt names.
pub async fn mined_in_block(
    provider: &crate::chain::RootProvider,
    hash: B256,
) -> Result<Option<(bool, Option<u64>)>> {
    let receipt = provider
        .get_transaction_receipt(hash)
        .await
        .map_err(|_| "The transaction's receipt can't be read right now")?;
    let Some(receipt) = receipt else {
        return Ok(None);
    };
    if receipt.transaction_hash != hash {
        return Err("The network answered for another transaction".into());
    }
    // A receipt without a block is not final evidence either way.
    Ok(receipt
        .block_hash
        .is_some()
        .then(|| (receipt.status(), receipt.block_number)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy::signers::local::PrivateKeySigner;

    #[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
    #[serde(deny_unknown_fields)]
    struct DemoPlan {
        n: u64,
    }

    #[test]
    fn a_plan_is_created_once_and_reloads_by_its_identity() {
        let dir = tempfile::tempdir().unwrap();
        let (id, record) = create::<DemoPlan, ()>(dir.path(), DemoPlan { n: 1 }).unwrap();
        assert!(record.sent.is_none());
        let (again, _) = create::<DemoPlan, ()>(dir.path(), DemoPlan { n: 1 }).unwrap();
        assert_eq!(id, again);
        assert_eq!(
            load::<DemoPlan, ()>(dir.path(), id).unwrap().plan,
            DemoPlan { n: 1 }
        );
        assert_eq!(ids(dir.path()), Ok(vec![id]));
        assert_eq!(
            ids(&dir.path().join("missing")),
            Ok(vec![]),
            "no folder, no plans"
        );
        assert!(load::<DemoPlan, ()>(dir.path(), B256::repeat_byte(1)).is_err());
    }

    fn demo_tx(from: Address) -> NativeTx {
        NativeTx {
            chain: "mainnet".into(),
            chain_id: 1,
            from,
            to: Address::repeat_byte(0x33),
            value: U256::from(1_000u64),
            data: Bytes::from(vec![0xab; 40]),
            gas_limit: 60_000,
            gas_price: 1_000_000_000,
        }
    }

    #[tokio::test]
    async fn a_signed_attempt_matches_the_reviewed_transaction_and_nothing_else() {
        let app = axum::Router::new().route(
            "/",
            axum::routing::post(
                |axum::Json(req): axum::Json<serde_json::Value>| async move {
                    assert_eq!(req["method"], "eth_chainId", "signing reads nothing else");
                    axum::Json(serde_json::json!({"jsonrpc":"2.0","id":req["id"],"result":"0x1"}))
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let signer = PrivateKeySigner::random();
        let tx = demo_tx(signer.address());
        let attempt = sign(signer.into(), &url, &tx, 7).await.unwrap();
        server.abort();
        validate_attempt(&tx, &attempt).unwrap();
        assert_eq!(attempt.nonce, 7);
        for tamper in 0..4 {
            let mut other = tx.clone();
            match tamper {
                0 => other.to = Address::repeat_byte(0x44),
                1 => other.value = U256::from(1_001u64),
                2 => other.data = Bytes::new(),
                _ => other.gas_price += 1,
            }
            assert!(
                validate_attempt(&other, &attempt).is_err(),
                "tamper {tamper}"
            );
        }
        let mut many = attempt.clone();
        many.broadcasts = MAX_BROADCASTS + 1;
        assert!(validate_attempt(&tx, &many).is_err());
    }

    /// Orbit's own wallet never sends HYPE to a HyperCore system
    /// address on HyperEVM (it would credit Orbit's Core account, or no
    /// wallet): refused before signing and on a saved retry.
    #[tokio::test]
    async fn no_native_send_to_a_core_system_address_on_hyperevm() {
        let app = axum::Router::new().route(
            "/",
            axum::routing::post(
                |axum::Json(req): axum::Json<serde_json::Value>| async move {
                    axum::Json(serde_json::json!({"jsonrpc":"2.0","id":req["id"],"result":"0x3e7"}))
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let signer = PrivateKeySigner::random();
        let mut fine = demo_tx(signer.address());
        fine.chain = "hyperevm".into();
        fine.chain_id = 999;
        // demo_tx's 0x3333…3333 is CoreWriter itself on 999; a plain wallet here.
        fine.to = Address::repeat_byte(0x44);
        let attempt = sign(signer.clone().into(), &url, &fine, 3).await.unwrap();
        for raw in [
            "0x2222222222222222222222222222222222222222",
            "0x20000000000000000000000000000000000000c8",
            "0x3333333333333333333333333333333333333333",
        ] {
            let mut tx = fine.clone();
            tx.to = raw.parse().unwrap();
            let refused = sign(signer.clone().into(), &url, &tx, 3).await.unwrap_err();
            assert!(
                refused.contains("HyperCore system address"),
                "{raw}: {refused}"
            );
            assert!(
                validate_attempt(&tx, &attempt)
                    .unwrap_err()
                    .contains("HyperCore")
            );
        }
        server.abort();
    }

    /// The row written BEFORE the broadcast carries
    /// the saved slot (sender, network, nonce), so the cancel's slot check and
    /// the nonce resolver see this send at that slot.
    #[test]
    fn the_row_saved_before_broadcast_carries_the_slot_marker() {
        let from = Address::repeat_byte(0x0a);
        let tx = demo_tx(from);
        let attempt = Attempt {
            nonce: 9,
            tx_hash: B256::repeat_byte(4),
            signed_raw: Bytes::new(),
            broadcasts: 1,
        };
        let detail = row_detail(
            B256::repeat_byte(1),
            "gas_route",
            &tx,
            &attempt,
            serde_json::json!({"x": 1}),
        );
        let probe = crate::reliability::parse_broadcast_probe(&detail.to_string())
            .expect("slot marker present");
        assert_eq!(probe.from, from);
        assert_eq!(probe.chain, "mainnet");
        assert_eq!(probe.nonce, 9);
        assert_eq!(probe.target, "mainnet", "a live send, never a practice run");
        assert_eq!(detail["purpose"], "gas_route");
        assert_eq!(detail["value_raw"], "1000");
        assert_eq!(detail["chain_id"], 1);
    }

    #[test]
    fn an_operator_native_row_is_never_an_in_flight_bridge() {
        let dir = tempfile::tempdir().unwrap();
        let store = std::sync::Mutex::new(
            crate::indexer::IndexerStore::open(&dir.path().join("index.db")).unwrap(),
        );
        store
            .lock()
            .unwrap()
            .record_operation(&crate::indexer::store::OperationRow {
                id: "gas_route:0x01".into(),
                machine: "demo".into(),
                kind: KIND.into(),
                status: crate::reliability::status::PENDING.into(),
                reason_code: None,
                reason: None,
                remediation: None,
                tx_hash: Some(format!("{:#x}", B256::repeat_byte(2))),
                detail_json:
                    serde_json::json!({"purpose": "gas_route", "chain": "base", "chain_id": 8453})
                        .to_string(),
                created_unix: 1,
                updated_unix: 1,
            })
            .unwrap();
        let (entries, warnings, complete) = crate::portfolio::in_flight_entries(&store, "demo");
        assert!(entries.is_empty());
        assert!(warnings.is_empty());
        assert!(complete);
    }
}

#[cfg(test)]
mod gas_price_note_tests {
    /// The note says the amount follows today's price and names when
    /// to ask again from the quote's own expiry; it invents no threshold.
    #[test]
    fn the_gas_note_names_the_quote_expiry_and_no_threshold() {
        let note = super::gas_price_note(1_795_195_767);
        assert!(note.contains("right now"), "{note}");
        assert!(note.contains("UTC"), "{note}");
        assert!(note.contains("new quote"), "{note}");
        assert!(!note.contains("gwei") && !note.contains('%'), "{note}");
    }
}
