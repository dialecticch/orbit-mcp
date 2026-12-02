//! A send that is still unresolved holds its wallet's nonce for every other Orbit send. The
//! refusal names it (`send_unresolved`, the operation, the call that settles it), and every kind
//! of row that can hold a nonce settles through that call, whether it mined, was replaced at its
//! nonce, or was dropped. After it settles, the next send goes through. A child of
//! `protection_recovery_tests`, so it reuses that module's fixture.
use super::*;
use crate::reliability::status as st;
use crate::writes::nonce_slot;
use alloy::eips::Decodable2718 as _;
use rmcp::handler::server::wrapper::Parameters;

#[derive(Clone, Copy, Debug)]
enum Outcome {
    Mined,
    Replaced,
    Dropped,
}

/// An unresolved ledger row of `kind` at nonce 7 from the agent wallet, as its sender saves it.
fn held_row(f: &Fixture, kind: &str, hash: B256) -> OperationRow {
    let operator = f.ctx.operator.unwrap();
    let probe = json!({"from": format!("{operator:?}"), "chain": "mainnet", "nonce": 7,
        "target": "mainnet"});
    let plan = B256::repeat_byte(0x61);
    let (id, row_kind, detail) = match kind {
        "guardian_funding" => (
            format!("guardian-funding:{plan}"),
            "guardian_funding",
            json!({"plan_id": plan, "chain": "mainnet", "operator": operator, "nonce": 7,
                "broadcast_probe": probe}),
        ),
        "gas_return" | "gas_route" => (
            format!("{kind}:{plan}"),
            "operator_native",
            json!({"plan_id": plan, "purpose": kind, "chain": "mainnet", "chain_id": 1,
                "from": operator, "nonce": 7, "broadcast_probe": probe}),
        ),
        _ => (
            "module-action-key".into(),
            "execute",
            json!({"broadcast_probe": probe}),
        ),
    };
    let now = chrono::Utc::now().timestamp();
    OperationRow {
        id,
        machine: "demo".into(),
        kind: row_kind.into(),
        status: st::PENDING.into(),
        reason_code: None,
        reason: None,
        remediation: None,
        tx_hash: Some(hash.to_string()),
        detail_json: detail.to_string(),
        created_unix: now,
        updated_unix: now,
    }
}

/// A transaction from the agent wallet at nonce 7, known to the node with `mined` receipt.
async fn agent_tx(f: &Fixture, to: Address, mined: bool) -> B256 {
    let envelope = TransactionRequest::default()
        .with_from(f.ctx.operator.unwrap())
        .with_to(to)
        .with_value(U256::from(1u64))
        .with_chain_id(1)
        .with_nonce(7)
        .with_gas_limit(21_000)
        .with_gas_price(2_000_000_000)
        .build(f.ctx.wallet.as_ref().unwrap())
        .await
        .unwrap();
    let hash = alloy::primitives::keccak256(envelope.encoded_2718());
    let tx = RpcTransaction {
        inner: Recovered::new_unchecked(envelope, f.ctx.operator.unwrap()),
        block_hash: Some(B256::repeat_byte(5)),
        block_number: Some(16),
        transaction_index: Some(0),
        effective_gas_price: Some(2_000_000_000),
    };
    let mut rpc = f.rpc.lock().unwrap();
    rpc.transactions
        .insert(hash, serde_json::to_value(tx).unwrap());
    if mined {
        rpc.receipts
            .insert(hash, receipt(hash, f.ctx.operator.unwrap(), to));
    }
    hash
}

async fn resolve(
    f: &Fixture,
    id: &str,
    finding: &str,
    evidence: &str,
) -> std::result::Result<(), rmcp::ErrorData> {
    f.service
        .resolve_operation(Parameters(
            crate::tools::write_tools::ResolveOperationArgs {
                operation_id: id.into(),
                finding: finding.into(),
                evidence: evidence.into(),
                attested_by: "owner".into(),
            },
        ))
        .await
        .map(|_| ())
}

async fn guardian_send(f: &Fixture) -> Result<Value> {
    let quote = writes::guardian_funding::prepare(&f.ctx, &f.identity)
        .await
        .unwrap();
    let plan_id: B256 = serde_json::from_value(quote["plan_id"].clone()).unwrap();
    writes::guardian_funding::execute(f.ctx.clone(), plan_id, &f.identity, || true).await
}

#[tokio::test]
async fn every_send_that_holds_a_nonce_settles_through_the_named_call() {
    for kind in ["guardian_funding", "gas_return", "gas_route", "execute"] {
        for outcome in [Outcome::Mined, Outcome::Replaced, Outcome::Dropped] {
            let f = fixture().await;
            let url = f.ctx.settings.rpc_urls["mainnet"].list()[0].clone();
            crate::onboard::reference_rpc::set_test_references(vec![url]);
            let own = B256::repeat_byte(0x71);
            let row = held_row(&f, kind, own);
            f.ctx
                .indexer
                .lock()
                .unwrap()
                .record_operation(&row)
                .unwrap();
            let case = format!("{kind} {outcome:?}");

            // The next send is refused, and the refusal names the holder and how to settle it.
            let err = guardian_send(&f).await.unwrap_err();
            let data = nonce_slot::refusal_data(&err).unwrap_or_else(|| panic!("{case}: {err}"));
            assert_eq!(data["code"], "send_unresolved", "{case}");
            assert_eq!(data["owner_words"], nonce_slot::HELD, "{case}");
            assert_eq!(data["operation"]["id"], row.id, "{case}");
            assert_eq!(data["operation"]["kind"], row.kind, "{case}");
            let next = data["next"].as_str().unwrap();
            assert!(
                next.contains(&format!("operation_id `{}`", row.id)),
                "{case}: {next}"
            );
            assert!(next.contains("resolve_operation"), "{case}: {next}");
            if kind == "guardian_funding" {
                assert!(next.contains("execute_operator_guardian_funding"), "{next}");
            } else {
                assert!(next.contains("list_incomplete_operations"), "{next}");
            }
            assert!(
                !next.contains(&format!("{:?}", f.ctx.operator.unwrap())),
                "no address"
            );
            assert!(f.rpc.lock().unwrap().sends.is_empty(), "{case}");

            // Settle it the way `next` says.
            match outcome {
                Outcome::Mined => {
                    {
                        let mut rpc = f.rpc.lock().unwrap();
                        let guardian = rpc.guardian;
                        rpc.receipts
                            .insert(own, receipt(own, f.ctx.operator.unwrap(), guardian));
                    }
                    resolve(&f, &row.id, "executed", &own.to_string())
                        .await
                        .unwrap();
                }
                Outcome::Replaced => {
                    let other = agent_tx(&f, Address::repeat_byte(0x09), true).await;
                    resolve(&f, &row.id, "executed", &other.to_string())
                        .await
                        .unwrap();
                }
                Outcome::Dropped => {
                    // While its nonce reads as used, "dropped" is not taken on a person's word.
                    f.rpc.lock().unwrap().nonce = 8;
                    let refused = resolve(&f, &row.id, "not_executed", "nonce 7 unused")
                        .await
                        .unwrap_err();
                    assert_eq!(refused.data.unwrap()["code"], "not_attestable", "{case}");
                    f.rpc.lock().unwrap().nonce = 7;
                    resolve(&f, &row.id, "not_executed", "nonce 7 unused at the head")
                        .await
                        .unwrap();
                }
            }
            let settled = f
                .ctx
                .indexer
                .lock()
                .unwrap()
                .get_operation(&row.id)
                .unwrap()
                .unwrap();
            assert!(
                [st::EXECUTED, st::NOT_EXECUTED_ATTESTED].contains(&settled.status.as_str()),
                "{case}: {}",
                settled.status
            );

            // Settled: the next send goes through at that nonce.
            f.rpc.lock().unwrap().revert_sends = true;
            let _ = guardian_send(&f).await;
            let sends = f.rpc.lock().unwrap().sends.clone();
            assert_eq!(sends.len(), 1, "{case}: the next send went out");
            let sent = alloy::consensus::TxEnvelope::decode_2718(&mut sends[0].as_ref()).unwrap();
            assert_eq!(sent.nonce(), 7, "{case}");
        }
    }
}

/// The tool refusal itself carries the data, on the wire and on the owner page.
#[test]
fn a_held_nonce_refusal_carries_code_operation_and_next() {
    let holder = nonce_slot::Holder {
        id: "gas_return:0xabc".into(),
        kind: "operator_native".into(),
    };
    let e = nonce_slot::with_data(rmcp::ErrorData::invalid_params(
        format!("config: {}", holder.refusal()),
        None,
    ));
    let data = e.data.unwrap();
    assert_eq!(data["code"], "send_unresolved");
    assert_eq!(data["owner_words"], nonce_slot::HELD);
    assert_eq!(
        data["operation"],
        json!({"id": "gas_return:0xabc", "kind": "operator_native"})
    );
    assert_eq!(data["next"], holder.next());
    // Any other refusal is left as it is.
    let other = nonce_slot::with_data(rmcp::ErrorData::invalid_params("other", None));
    assert!(other.data.is_none());
}
