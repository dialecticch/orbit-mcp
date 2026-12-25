//! The guardian transfer is priced from today's fees with headroom, never above the plan's
//! reviewed ceiling, which the owner's approval already covers. A transfer the network has
//! priced out is sent again at the same nonce, higher but still within that ceiling, and
//! whichever of the saved attempts is mined is the reviewed funding.
use super::tests::{Fixture, fixture, quote};
use super::*;
use alloy::signers::local::PrivateKeySigner;
use serde_json::{Value, json};

const GWEI: u128 = 1_000_000_000;

fn sent(f: &Fixture) -> Vec<TxEnvelope> {
    f.rpc
        .lock()
        .unwrap()
        .sends
        .iter()
        .map(|raw| TxEnvelope::decode_2718(&mut raw.as_ref()).unwrap())
        .collect()
}
fn fees(tx: &TxEnvelope) -> (u128, u128) {
    (
        tx.max_fee_per_gas(),
        tx.max_priority_fee_per_gas()
            .unwrap_or(tx.max_fee_per_gas()),
    )
}
fn mined(hash: B256, from: Address) -> Value {
    json!({"transactionHash":hash,"transactionIndex":"0x0",
        "blockHash":B256::repeat_byte(5),"blockNumber":"0x10","from":from,
        "to":Address::repeat_byte(3),"cumulativeGasUsed":"0x5208","gasUsed":"0x5208",
        "contractAddress":null,"logs":[],"logsBloom":format!("0x{}","00".repeat(256)),
        "status":"0x1","effectiveGasPrice":"0x77359400","type":"0x2"})
}
fn set_fees(f: &Fixture, price: u128, base: u128, tip: u128) {
    let mut rpc = f.rpc.lock().unwrap();
    rpc.price = price;
    rpc.base_fee = Some(base);
    rpc.tip = tip;
}

/// On a network with a base fee, the transfer is a type-2 transaction: its fee cap has room
/// for the base fee to double, never past the reviewed ceiling, and the tip is today's.
#[tokio::test]
async fn a_transfer_is_priced_from_todays_base_fee_with_headroom_under_the_ceiling() {
    let f = fixture().await;
    set_fees(&f, GWEI, 9 * GWEI / 10, GWEI / 10);
    let id = quote(&f).await;
    let plan = load(&f.ctx.settings.state_dir(), id).unwrap().plan;
    assert_eq!(plan.gas_price, 2 * GWEI, "the reviewed ceiling");
    execute(f.ctx.clone(), id, &f.identity, || true)
        .await
        .unwrap();
    let txs = sent(&f);
    assert_eq!(txs.len(), 1);
    assert!(matches!(txs[0], TxEnvelope::Eip1559(_)), "type 2");
    assert_eq!(fees(&txs[0]), (19 * GWEI / 10, GWEI / 10));
    // Gas rising further is capped at the reviewed ceiling.
    let f = fixture().await;
    set_fees(&f, GWEI, 9 * GWEI / 10, GWEI / 10);
    let id = quote(&f).await;
    set_fees(&f, 13 * GWEI / 10, 12 * GWEI / 10, GWEI / 10);
    execute(f.ctx.clone(), id, &f.identity, || true)
        .await
        .unwrap();
    assert_eq!(fees(&sent(&f)[0]), (2 * GWEI, GWEI / 10));
}

/// The stuck case: the base fee rose just above the price observed at review. The transfer
/// is still sent, within the reviewed ceiling, and can be included now.
#[tokio::test]
async fn a_base_fee_just_above_the_observed_price_still_sends_within_the_ceiling() {
    let f = fixture().await;
    set_fees(&f, GWEI, 9 * GWEI / 10, GWEI / 10);
    let id = quote(&f).await;
    set_fees(&f, GWEI + GWEI / 50, GWEI + GWEI / 100, GWEI / 100);
    execute(f.ctx.clone(), id, &f.identity, || true)
        .await
        .unwrap();
    let txs = sent(&f);
    assert_eq!(txs.len(), 1);
    let (cap, _) = fees(&txs[0]);
    assert!(cap > GWEI + GWEI / 100, "includable at today's base fee");
    assert!(cap <= 2 * GWEI, "within the reviewed ceiling");
    // A network without a base fee: legacy, today's price with headroom, under the ceiling.
    let f = fixture().await;
    let id = quote(&f).await;
    f.rpc.lock().unwrap().price = GWEI + 1;
    execute(f.ctx.clone(), id, &f.identity, || true)
        .await
        .unwrap();
    let txs = sent(&f);
    assert!(matches!(txs[0], TxEnvelope::Legacy(_)));
    assert_eq!(txs[0].gas_price(), Some((GWEI + 1) + (GWEI + 1) / 8));
}

/// Past the reviewed ceiling nothing is sent: that needs a new review.
#[tokio::test]
async fn a_base_fee_past_the_ceiling_sends_nothing() {
    let f = fixture().await;
    set_fees(&f, GWEI, 9 * GWEI / 10, GWEI / 10);
    let id = quote(&f).await;
    set_fees(&f, 2 * GWEI, 2 * GWEI + 1, 0);
    let err = execute(f.ctx.clone(), id, &f.identity, || true)
        .await
        .unwrap_err();
    assert!(err.contains("increased"), "{err}");
    assert!(f.rpc.lock().unwrap().sends.is_empty());
}

/// A saved transfer the network has priced out is signed again at the same nonce, recipient,
/// value and gas limit, higher by the network's replacement step and within the ceiling. One
/// still includable is only sent again as the same bytes.
#[tokio::test]
async fn a_priced_out_transfer_is_replaced_at_the_same_nonce_within_the_ceiling() {
    let f = fixture().await;
    set_fees(&f, GWEI, GWEI / 2, GWEI / 2);
    let id = quote(&f).await;
    execute(f.ctx.clone(), id, &f.identity, || true)
        .await
        .unwrap();
    let first = sent(&f)[0].clone();
    assert_eq!(fees(&first), (3 * GWEI / 2, GWEI / 2));
    // Still includable: the same bytes again, nothing new signed.
    set_fees(&f, GWEI, 14 * GWEI / 10, GWEI / 10);
    execute(f.ctx.clone(), id, &f.identity, || true)
        .await
        .unwrap();
    assert_eq!(sent(&f)[1], first);
    // Priced out: the base fee is past its fee cap.
    set_fees(&f, 17 * GWEI / 10, 16 * GWEI / 10, GWEI / 10);
    let out = execute(f.ctx.clone(), id, &f.identity, || true)
        .await
        .unwrap();
    let txs = sent(&f);
    assert_eq!(txs.len(), 3);
    let second = &txs[2];
    assert_ne!(second, &first);
    assert_eq!(second.nonce(), first.nonce());
    assert_eq!(second.to(), first.to());
    assert_eq!(second.value(), first.value());
    assert_eq!(second.gas_limit(), first.gas_limit());
    let (cap, tip) = fees(second);
    assert_eq!(cap, 2 * GWEI, "never past the reviewed ceiling");
    assert!(tip >= GWEI / 2 + GWEI / 20, "the replacement step");
    assert_eq!(out["transaction_hash"], json!(second.tx_hash()));
    let record = load(&f.ctx.settings.state_dir(), id).unwrap();
    assert_eq!(record.replaced.len(), 1, "the first attempt is kept");
    // Includable again: no third signature.
    execute(f.ctx.clone(), id, &f.identity, || true)
        .await
        .unwrap();
    let txs = sent(&f);
    assert_eq!(txs.len(), 4);
    assert_eq!(&txs[3], second);
    // Whichever attempt mined is the reviewed funding: here the first.
    let hash = *first.tx_hash();
    f.rpc
        .lock()
        .unwrap()
        .receipts
        .insert(hash, mined(hash, f.ctx.operator.unwrap()));
    let observed = status(&f.ctx, id, &f.identity).await.unwrap();
    assert_eq!(observed["status"], "transfer_confirmed", "{observed}");
    assert_eq!(observed["execution"]["transaction_hash"], json!(hash));
    let done = execute(f.ctx.clone(), id, &f.identity, || true)
        .await
        .unwrap();
    assert_eq!(done["status"], "transfer_confirmed");
    assert_eq!(sent(&f).len(), 4, "nothing more is sent");
}

/// When something else took the nonce, nothing is signed again: the slot is not ours to reuse.
#[tokio::test]
async fn a_taken_nonce_is_never_signed_again() {
    let f = fixture().await;
    set_fees(&f, GWEI, GWEI / 2, GWEI / 2);
    let id = quote(&f).await;
    execute(f.ctx.clone(), id, &f.identity, || true)
        .await
        .unwrap();
    set_fees(&f, 17 * GWEI / 10, 16 * GWEI / 10, GWEI / 10);
    f.rpc.lock().unwrap().latest_nonce = Some(8);
    let out = execute(f.ctx.clone(), id, &f.identity, || true)
        .await
        .unwrap();
    assert_eq!(out["status"], "submission_unverified");
    let txs = sent(&f);
    assert!(txs.iter().all(|t| t == &txs[0]), "no new transaction");
    assert!(
        load(&f.ctx.settings.state_dir(), id)
            .unwrap()
            .replaced
            .is_empty()
    );
}

/// A transfer saved by the previous release (legacy, at exactly the observed price) still
/// loads, reconciles when it mines, and is replaced at its nonce when priced out.
#[tokio::test]
async fn a_saved_transfer_from_the_previous_release_still_reconciles() {
    let f = fixture().await;
    let id = quote(&f).await;
    let record = load(&f.ctx.settings.state_dir(), id).unwrap();
    let plan = record.plan.clone();
    let signing = ProviderBuilder::new()
        .wallet(f.ctx.wallet.clone().unwrap())
        .connect_mocked_client(alloy::transports::mock::Asserter::new());
    let filled = signing
        .fill(
            TransactionRequest::default()
                .with_from(plan.operator)
                .with_to(plan.guardian)
                .with_value(plan.amount_raw)
                .with_input(Bytes::new())
                .with_chain_id(1)
                .with_nonce(7)
                .with_gas_limit(TRANSFER_GAS)
                .with_gas_price(plan.gas_bid.unwrap()),
        )
        .await
        .unwrap();
    let raw: Bytes = filled.as_envelope().unwrap().encoded_2718().into();
    let hash = alloy::primitives::keccak256(&raw);
    // The previous release's record, byte for byte: no list of replaced attempts.
    let old = json!({"plan": plan, "attempt": {"nonce": 7, "tx_hash": hash,
        "signed_raw": raw, "broadcasts": 1}});
    std::fs::write(
        path(&f.ctx.settings.state_dir(), id),
        serde_json::to_vec(&old).unwrap(),
    )
    .unwrap();
    load(&f.ctx.settings.state_dir(), id).unwrap();
    // The node still holds it pending.
    f.rpc.lock().unwrap().pool.insert(hash);
    // The base fee rose above it: it is replaced at its nonce, within the ceiling.
    set_fees(&f, GWEI + GWEI / 50, GWEI + GWEI / 100, GWEI / 100);
    execute(f.ctx.clone(), id, &f.identity, || true)
        .await
        .unwrap();
    let txs = sent(&f);
    assert_eq!(txs.len(), 1);
    assert_eq!(txs[0].nonce(), 7);
    let (cap, tip) = fees(&txs[0]);
    assert!(
        cap <= plan.gas_price && tip >= GWEI + GWEI / 10,
        "{cap} {tip}"
    );
    // The old one mines after all: it is the reviewed funding.
    f.rpc
        .lock()
        .unwrap()
        .receipts
        .insert(hash, mined(hash, plan.operator));
    let observed = status(&f.ctx, id, &f.identity).await.unwrap();
    assert_eq!(observed["status"], "transfer_confirmed");
    assert_eq!(observed["execution"]["transaction_hash"], json!(hash));
}

/// A saved attempt signed by another key, or above the reviewed ceiling, is never accepted.
#[tokio::test]
async fn a_saved_attempt_above_the_ceiling_is_refused() {
    let f = fixture().await;
    let id = quote(&f).await;
    let mut record = load(&f.ctx.settings.state_dir(), id).unwrap();
    let plan = record.plan.clone();
    let other = PrivateKeySigner::random();
    for (wallet, from, price) in [
        (
            f.ctx.wallet.clone().unwrap(),
            plan.operator,
            plan.gas_price + 1,
        ),
        (
            alloy::network::EthereumWallet::from(other.clone()),
            other.address(),
            plan.gas_price,
        ),
    ] {
        let signing = ProviderBuilder::new()
            .wallet(wallet)
            .connect_mocked_client(alloy::transports::mock::Asserter::new());
        let filled = signing
            .fill(
                TransactionRequest::default()
                    .with_from(from)
                    .with_to(plan.guardian)
                    .with_value(plan.amount_raw)
                    .with_input(Bytes::new())
                    .with_chain_id(1)
                    .with_nonce(7)
                    .with_gas_limit(TRANSFER_GAS)
                    .with_max_fee_per_gas(price)
                    .with_max_priority_fee_per_gas(1),
            )
            .await
            .unwrap();
        let raw: Bytes = filled.as_envelope().unwrap().encoded_2718().into();
        record.attempt = Some(Attempt {
            nonce: 7,
            tx_hash: alloy::primitives::keccak256(&raw),
            signed_raw: raw,
            broadcasts: 0,
        });
        assert!(validate_record(&record).is_err());
    }
}

/// Another Orbit send's unresolved ledger row at `nonce` from the agent wallet.
fn foreign_send_at(f: &Fixture, nonce: u64) {
    let now = chrono::Utc::now().timestamp();
    f.ctx
        .indexer
        .lock()
        .unwrap()
        .record_operation(&crate::indexer::store::OperationRow {
            id: "gas_return:other".into(),
            machine: "demo".into(),
            kind: "operator_native".into(),
            status: crate::reliability::status::PENDING.into(),
            reason_code: None,
            reason: None,
            remediation: None,
            tx_hash: Some(B256::repeat_byte(0x44).to_string()),
            detail_json:
                json!({"broadcast_probe": {"from": format!("{:?}", f.ctx.operator.unwrap()),
                "chain": "mainnet", "nonce": nonce, "target": "mainnet"}})
                .to_string(),
            created_unix: now,
            updated_unix: now,
        })
        .unwrap();
}

/// The network dropped our transfer, or never took it, and today's fees have priced it out: while
/// nothing else waits at its nonce it is signed again there, within the approved ceiling. While
/// something else waits, or that can't be read, nothing is signed again.
#[tokio::test]
async fn a_dropped_transfer_is_signed_again_only_while_its_nonce_is_free() {
    for (pending, failing) in [
        (None, None),
        (Some(8), None),
        (None, Some("eth_getTransactionByHash")),
    ] {
        let f = fixture().await;
        set_fees(&f, GWEI, GWEI / 2, GWEI / 2);
        let id = quote(&f).await;
        execute(f.ctx.clone(), id, &f.identity, || true)
            .await
            .unwrap();
        set_fees(&f, 17 * GWEI / 10, 16 * GWEI / 10, GWEI / 10);
        {
            let mut rpc = f.rpc.lock().unwrap();
            rpc.pool.clear();
            rpc.pending_nonce = pending;
            rpc.failing = failing;
        }
        let answer = execute(f.ctx.clone(), id, &f.identity, || true).await;
        let txs = sent(&f);
        let record = load(&f.ctx.settings.state_dir(), id).unwrap();
        if pending.is_none() && failing.is_none() {
            assert_eq!(txs.len(), 2);
            assert_eq!((txs[1].nonce(), txs[1].to()), (txs[0].nonce(), txs[0].to()));
            assert_eq!(txs[1].value(), txs[0].value());
            assert!(fees(&txs[1]).0 > fees(&txs[0]).0);
            assert!(fees(&txs[1]).0 <= record.plan.gas_price);
            assert_eq!(record.replaced.len(), 1);
        } else {
            assert_eq!(answer.is_err(), failing.is_some());
            assert!(txs.iter().all(|tx| *tx == txs[0]), "no new signature");
            assert!(record.replaced.is_empty());
        }
    }
}

/// Another Orbit send that saved our nonce is never replaced or overtaken: our transfer waits,
/// with nothing sent, and a new transfer never takes a nonce another unresolved send holds.
#[tokio::test]
async fn another_sends_nonce_is_never_replaced() {
    let f = fixture().await;
    set_fees(&f, GWEI, GWEI / 2, GWEI / 2);
    let id = quote(&f).await;
    execute(f.ctx.clone(), id, &f.identity, || true)
        .await
        .unwrap();
    set_fees(&f, 17 * GWEI / 10, 16 * GWEI / 10, GWEI / 10);
    f.rpc.lock().unwrap().pool.clear();
    foreign_send_at(&f, 7);
    let out = execute(f.ctx.clone(), id, &f.identity, || true)
        .await
        .unwrap();
    assert_eq!(out["status"], WAITING_ON_ANOTHER_SEND);
    assert_eq!(sent(&f).len(), 1, "nothing over the other send");
    assert!(
        load(&f.ctx.settings.state_dir(), id)
            .unwrap()
            .replaced
            .is_empty()
    );

    let f = fixture().await;
    let id = quote(&f).await;
    foreign_send_at(&f, 7);
    let err = execute(f.ctx.clone(), id, &f.identity, || true)
        .await
        .unwrap_err();
    assert!(err.starts_with(nonce_slot::HELD), "{err}");
    assert_eq!(
        nonce_slot::refusal_data(&err).unwrap()["operation"]["id"],
        "gas_return:other"
    );
    assert!(f.rpc.lock().unwrap().sends.is_empty());
}
