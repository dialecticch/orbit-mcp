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
    // Broadcast longer ago than the window a drop is never declared within.
    let at = chrono::Utc::now().timestamp() - crate::reliability::NONCE_UNCONSUMED_CONFIRM_S - 1;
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
        created_unix: at,
        updated_unix: at,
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
            // The payment to the protection wallet has its own place where a person settles it.
            let words = if row.kind == "guardian_funding" {
                nonce_slot::HELD_BY_PROTECTION
            } else {
                nonce_slot::HELD
            };
            assert_eq!(data["owner_words"], words, "{case}");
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
            } else if kind != "execute" {
                assert!(next.contains("get_gas_send_status"), "{next}");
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
                    // While its nonce reads as used, and not for good yet, "dropped" is not taken
                    // on a person's word: this send may be what used it.
                    {
                        let mut rpc = f.rpc.lock().unwrap();
                        (rpc.nonce, rpc.final_nonce) = (8, Some(7));
                    }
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

fn row_of(f: &Fixture, id: &str) -> OperationRow {
    f.ctx
        .indexer
        .lock()
        .unwrap()
        .get_operation(id)
        .unwrap()
        .unwrap()
}

/// A pending send is recorded as dropped only when every check holds: it is older than the
/// window, the reference node doesn't know its transaction, and its nonce is unused both with the
/// pending pool and at the head. Then its nonce is freed but its amount stays counted.
#[tokio::test]
async fn a_pending_send_is_dropped_only_when_every_check_holds() {
    let f = fixture().await;
    let url = f.ctx.settings.rpc_urls["mainnet"].list()[0].clone();
    crate::onboard::reference_rpc::set_test_references(vec![url]);
    let own = B256::repeat_byte(0x72);
    // Broadcast just now: too recent.
    let mut row = held_row(&f, "gas_return", own);
    row.updated_unix = chrono::Utc::now().timestamp();
    f.ctx
        .indexer
        .lock()
        .unwrap()
        .record_operation(&row)
        .unwrap();
    let e = resolve(&f, &row.id, "not_executed", "nonce 7 unused")
        .await
        .unwrap_err();
    assert_eq!(e.data.unwrap()["reference_check"], "too_recent");
    // Old enough, but the reference node still holds its transaction pending.
    let row = held_row(&f, "gas_return", own);
    f.ctx
        .indexer
        .lock()
        .unwrap()
        .record_operation(&row)
        .unwrap();
    f.rpc.lock().unwrap().transactions.insert(
        own,
        json!({"hash": own, "nonce": "0x7", "blockNumber": null}),
    );
    let e = resolve(&f, &row.id, "not_executed", "nonce 7 unused")
        .await
        .unwrap_err();
    assert_eq!(e.data.unwrap()["reference_check"], "transaction_known");
    assert_eq!(row_of(&f, &row.id).status, st::PENDING, "nothing recorded");
    // Every check holds: recorded, nonce freed, amount kept, slot watched.
    f.rpc.lock().unwrap().transactions.remove(&own);
    resolve(&f, &row.id, "not_executed", "nonce 7 unused")
        .await
        .unwrap();
    let settled = row_of(&f, &row.id);
    assert_eq!(settled.status, st::NOT_EXECUTED_ATTESTED);
    let detail: Value = serde_json::from_str(&settled.detail_json).unwrap();
    assert_eq!(detail["attestation"]["hold_kept"], true, "{detail}");
    assert_eq!(detail["attestation"]["watch_slot"], true, "{detail}");
    let operator = f.ctx.operator.unwrap();
    assert!(
        nonce_slot::held_by_another(&f.ctx.indexer.lock().unwrap(), operator, "mainnet", 7, "x")
            .unwrap()
            .is_none(),
        "the nonce is free"
    );
}

/// A person's "executed" on a pending send that holds its nonce needs its mined receipt: a hash
/// Orbit can't read on chain, or plain words, is refused.
#[tokio::test]
async fn executed_on_a_pending_send_needs_a_confirmed_bound_receipt() {
    let f = fixture().await;
    let row = held_row(&f, "execute", B256::repeat_byte(0x73));
    f.ctx
        .indexer
        .lock()
        .unwrap()
        .record_operation(&row)
        .unwrap();
    for evidence in [
        B256::repeat_byte(0x74).to_string(),
        "I saw it go through".into(),
    ] {
        let e = resolve(&f, &row.id, "executed", &evidence)
            .await
            .unwrap_err();
        assert_eq!(e.data.unwrap()["code"], "receipt_required", "{evidence}");
        assert_eq!(row_of(&f, &row.id).status, st::PENDING, "nothing recorded");
    }
    // A mined transaction from another wallet is not this send's.
    let stranger = B256::repeat_byte(0x75);
    {
        let mut rpc = f.rpc.lock().unwrap();
        let guardian = rpc.guardian;
        rpc.receipts.insert(
            stranger,
            receipt(stranger, Address::repeat_byte(0x0e), guardian),
        );
    }
    let e = resolve(&f, &row.id, "executed", &stranger.to_string())
        .await
        .unwrap_err();
    assert_eq!(e.data.unwrap()["code"], "evidence_not_this_operation");
    assert_eq!(row_of(&f, &row.id).status, st::PENDING);
}

/// A send recorded as dropped that mines after all is recorded executed by the reconciler from its
/// own receipt; one whose nonce another transaction used is released. Until then nothing changes.
#[tokio::test]
async fn a_dropped_send_that_mines_later_is_recorded_executed() {
    for mines in [true, false] {
        let f = fixture().await;
        let url = f.ctx.settings.rpc_urls["mainnet"].list()[0].clone();
        crate::onboard::reference_rpc::set_test_references(vec![url]);
        let own = B256::repeat_byte(0x76);
        let row = held_row(&f, "gas_route", own);
        f.ctx
            .indexer
            .lock()
            .unwrap()
            .record_operation(&row)
            .unwrap();
        resolve(&f, &row.id, "not_executed", "nonce 7 unused")
            .await
            .unwrap();
        let reconcile = || {
            crate::reliability::reconcile_pending(
                &f.ctx.indexer,
                &f.ctx.providers,
                &f.ctx.settings,
                chrono::Utc::now().timestamp(),
            )
        };
        // Nothing seen yet: it stays recorded and watched.
        reconcile().await;
        let watched = row_of(&f, &row.id);
        assert_eq!(watched.status, st::NOT_EXECUTED_ATTESTED);
        if mines {
            {
                let mut rpc = f.rpc.lock().unwrap();
                let guardian = rpc.guardian;
                rpc.receipts
                    .insert(own, receipt(own, f.ctx.operator.unwrap(), guardian));
                rpc.nonce = 8;
            }
            reconcile().await;
            let mined = row_of(&f, &row.id);
            assert_eq!(mined.status, st::EXECUTED, "no ledger hole");
            assert_eq!(
                mined.reason_code.as_deref(),
                Some("mined_after_attestation")
            );
        } else {
            f.rpc.lock().unwrap().nonce = 8;
            reconcile().await;
            let released = row_of(&f, &row.id);
            assert_eq!(released.status, st::NOT_EXECUTED_ATTESTED);
            let detail: Value = serde_json::from_str(&released.detail_json).unwrap();
            assert_eq!(detail["attestation"]["watch_slot"], false, "{detail}");
            assert_eq!(detail["attestation"]["slot_used_by_another"], true);
        }
    }
}

/// The send can mine between the reconciler's receipt read and its nonce read. Its receipt is read
/// again after the nonce read: found then, it is recorded executed, never released as another
/// transaction's; a failed second read leaves it watched for the next pass.
#[tokio::test]
async fn a_send_that_mines_between_the_two_reads_is_recorded_executed() {
    for second_read_fails in [false, true] {
        let f = fixture().await;
        let url = f.ctx.settings.rpc_urls["mainnet"].list()[0].clone();
        crate::onboard::reference_rpc::set_test_references(vec![url]);
        let own = B256::repeat_byte(0x77);
        let row = held_row(&f, "gas_return", own);
        f.ctx
            .indexer
            .lock()
            .unwrap()
            .record_operation(&row)
            .unwrap();
        resolve(&f, &row.id, "not_executed", "nonce 7 unused")
            .await
            .unwrap();
        {
            let mut rpc = f.rpc.lock().unwrap();
            let guardian = rpc.guardian;
            // No receipt at the first read; the nonce read finds it used, and the receipt appears
            // right after it.
            rpc.nonce = 8;
            rpc.receipt_after_count = Some((own, receipt(own, f.ctx.operator.unwrap(), guardian)));
            rpc.receipts_fail_after_count = second_read_fails;
        }
        crate::reliability::reconcile_pending(
            &f.ctx.indexer,
            &f.ctx.providers,
            &f.ctx.settings,
            chrono::Utc::now().timestamp(),
        )
        .await;
        let after = row_of(&f, &row.id);
        let detail: Value = serde_json::from_str(&after.detail_json).unwrap();
        assert_ne!(
            detail["attestation"]["slot_used_by_another"], true,
            "{detail}"
        );
        if second_read_fails {
            assert_eq!(after.status, st::NOT_EXECUTED_ATTESTED);
            assert_eq!(detail["attestation"]["watch_slot"], true, "still watched");
        } else {
            assert_eq!(after.status, st::EXECUTED, "the send went through");
            assert_eq!(
                after.reason_code.as_deref(),
                Some("mined_after_attestation")
            );
        }
    }
}

/// A watched dropped send, recorded on `f`, with its reference connection then pointed at `reference`.
async fn watched_drop(f: &Fixture, own: B256) -> OperationRow {
    let url = f.ctx.settings.rpc_urls["mainnet"].list()[0].clone();
    crate::onboard::reference_rpc::set_test_references(vec![url]);
    let row = held_row(f, "gas_return", own);
    f.ctx
        .indexer
        .lock()
        .unwrap()
        .record_operation(&row)
        .unwrap();
    resolve(f, &row.id, "not_executed", "nonce 7 unused")
        .await
        .unwrap();
    row
}

async fn reconcile_now(f: &Fixture) {
    crate::reliability::reconcile_pending(
        &f.ctx.indexer,
        &f.ctx.providers,
        &f.ctx.settings,
        chrono::Utc::now().timestamp(),
    )
    .await;
}

/// The hold is released only on Orbit's reference connection: the configured connection saying "no
/// receipt" while the reference has the send's receipt records it executed, never released.
#[tokio::test]
async fn the_reference_decides_a_release_and_its_receipt_records_executed() {
    let f = fixture().await;
    let reference = fixture().await;
    let own = B256::repeat_byte(0x78);
    let row = watched_drop(&f, own).await;
    // The configured connection: no receipt, nonce used.
    f.rpc.lock().unwrap().nonce = 8;
    // The reference: the send mined.
    {
        let mut rpc = reference.rpc.lock().unwrap();
        let guardian = rpc.guardian;
        rpc.nonce = 8;
        rpc.receipts
            .insert(own, receipt(own, f.ctx.operator.unwrap(), guardian));
    }
    let url = reference.ctx.settings.rpc_urls["mainnet"].list()[0].clone();
    crate::onboard::reference_rpc::set_test_references(vec![url]);
    reconcile_now(&f).await;
    let after = row_of(&f, &row.id);
    let detail: Value = serde_json::from_str(&after.detail_json).unwrap();
    assert_eq!(after.status, st::EXECUTED, "{detail}");
    assert_eq!(
        after.reason_code.as_deref(),
        Some("mined_after_attestation")
    );
    assert_ne!(detail["attestation"]["slot_used_by_another"], true);
}

/// Without an answer from the reference connection, or when it and the configured connection
/// disagree, nothing is released: the send stays watched.
#[tokio::test]
async fn an_unavailable_or_disagreeing_reference_keeps_watching() {
    for case in ["unavailable", "disagrees"] {
        let f = fixture().await;
        let reference = fixture().await;
        let own = B256::repeat_byte(0x79);
        let row = watched_drop(&f, own).await;
        let url = match case {
            "unavailable" => {
                // The configured connection alone would release it: no receipt, nonce used.
                f.rpc.lock().unwrap().nonce = 8;
                "http://127.0.0.1:1".to_string()
            }
            _ => {
                // The reference says the nonce is used; the configured connection says it isn't.
                reference.rpc.lock().unwrap().nonce = 8;
                reference.ctx.settings.rpc_urls["mainnet"].list()[0].clone()
            }
        };
        crate::onboard::reference_rpc::set_test_references(vec![url]);
        reconcile_now(&f).await;
        let after = row_of(&f, &row.id);
        let detail: Value = serde_json::from_str(&after.detail_json).unwrap();
        assert_eq!(after.status, st::NOT_EXECUTED_ATTESTED, "{case}");
        assert_eq!(
            detail["attestation"]["watch_slot"], true,
            "{case}: still watched"
        );
        assert_ne!(
            detail["attestation"]["slot_used_by_another"], true,
            "{case}"
        );
        // Once both agree, it is released.
        if case == "disagrees" {
            f.rpc.lock().unwrap().nonce = 8;
            reconcile_now(&f).await;
            let released: Value = serde_json::from_str(&row_of(&f, &row.id).detail_json).unwrap();
            assert_eq!(released["attestation"]["slot_used_by_another"], true);
        }
    }
}
