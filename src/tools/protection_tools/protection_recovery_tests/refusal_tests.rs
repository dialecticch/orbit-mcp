//! An enable that turns nothing on always says why: a stable `code` and the owner's sentence
//! (`data.owner_words`). Gas moving within the approved ceiling is not a reason, and a transfer
//! on its way reads as pending, with its hash. A child of `protection_recovery_tests`, so it
//! reuses that module's fixture.
use super::*;
use alloy::eips::Decodable2718;
use rmcp::handler::server::wrapper::Parameters;

async fn enable_tool(f: &Fixture, revision: B256) -> std::result::Result<Value, rmcp::ErrorData> {
    f.service
        .enable_guardian_protection(Parameters(EnableArgs {
            identity: f.identity.clone(),
            revision,
            replaces: None,
            close_fee_max: None,
        }))
        .await
        .map(|r| serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap())
}
async fn approved_plan(f: &Fixture) -> B256 {
    f.rpc.lock().unwrap().root = B256::ZERO;
    let plan = f.service.protection_plan(f.identity.clone()).await.unwrap();
    assert_eq!(plan["route"], "operator_native", "{plan}");
    serde_json::from_value(plan["revision"].clone()).unwrap()
}

/// Gas creeping up a wei at every read, within the approved ceiling, never refuses the
/// approved plan or moves its revision: the transfer goes out under the same approval.
#[tokio::test]
async fn gas_moving_within_the_ceiling_never_refuses_or_moves_the_revision() {
    let f = fixture().await;
    let revision = approved_plan(&f).await;
    {
        let mut rpc = f.rpc.lock().unwrap();
        rpc.gas_price_step = 1;
        // The transfer is mined reverted, so the run ends right after the send.
        rpc.revert_sends = true;
    }
    let err = enable_tool(&f, revision).await.unwrap_err();
    assert_eq!(
        f.rpc.lock().unwrap().sends.len(),
        1,
        "the transfer went out"
    );
    let data = err.data.unwrap();
    assert_eq!(data["code"], "protection_transfer_reverted", "{data}");
    assert_eq!(data["owner_words"], TRANSFER_REVERTED_WORDS);
    assert_eq!(data["plan"]["revision"], json!(revision), "{data}");
}

/// Every refusal carries a code and the owner's sentence: a replaced plan, and a refresh past
/// the approved ceiling that needs a new approval.
#[tokio::test]
async fn every_refusal_names_a_code_and_the_owners_sentence() {
    let f = fixture().await;
    let old = f.seed(&f.record(Source::AlreadyFunded, vec![], "funded"));
    let mut newer = f.record(Source::AlreadyFunded, vec![], "prepared");
    newer.review.amount = U256::ZERO;
    f.seed(&newer);
    let data = enable_tool(&f, old).await.unwrap_err().data.unwrap();
    assert_eq!(data["code"], "protection_plan_changed");
    assert_eq!(
        data["owner_words"],
        "The protection plan changed since you approved it. Approve it again."
    );

    let f = fixture().await;
    let revision = approved_plan(&f).await;
    f.rpc.lock().unwrap().gas_price = 2_000_000_001;
    let err = enable_tool(&f, revision).await.unwrap_err();
    let data = err.data.unwrap();
    assert_eq!(data["code"], "protection_plan_changed", "{data}");
    assert_eq!(data["owner_words"], PLAN_CHANGED_WORDS);
    assert_ne!(
        data["plan"]["revision"],
        json!(revision),
        "the new plan rides along"
    );
    assert!(
        err.message.contains("Network fees moved"),
        "{}",
        err.message
    );
    assert!(f.rpc.lock().unwrap().sends.is_empty());

    // A refused run without a reason of its own still names one.
    let f = fixture().await;
    let revision = f.seed(&f.record(f.source(), vec![f.step(0x11)], "running"));
    let data = enable_tool(&f, revision).await.unwrap_err().data.unwrap();
    assert_eq!(data["code"], "protection_not_turned_on", "{data}");
    assert_eq!(data["owner_words"], NOT_TURNED_ON_WORDS);
}

/// While the transfer is on its way, the status says pending with its hash, not "unknown";
/// a transfer the network has priced out is signed again at its nonce within the ceiling.
#[tokio::test]
async fn a_transfer_on_its_way_is_pending_with_its_hash_and_replaced_when_priced_out() {
    let f = fixture().await;
    let quote = writes::guardian_funding::prepare(&f.ctx, &f.identity)
        .await
        .unwrap();
    let plan_id: B256 = serde_json::from_value(quote["plan_id"].clone()).unwrap();
    let sent = writes::guardian_funding::execute(f.ctx.clone(), plan_id, &f.identity, || true)
        .await
        .unwrap();
    let first: B256 = serde_json::from_value(sent["transaction_hash"].clone()).unwrap();
    let revision = f.seed(&f.record(Source::OperatorNative { plan_id }, vec![], "unknown"));
    let answer = f.recover(revision).await.unwrap();
    assert_eq!(answer["lastEnable"], "pending", "{answer}");
    assert_eq!(answer["transactionHash"], json!(first));
    let plan = f.service.protection_plan(f.identity.clone()).await.unwrap();
    assert_eq!(plan["lastEnable"], "pending", "{plan}");
    assert_eq!(
        f.rpc.lock().unwrap().sends.len(),
        1,
        "an includable one is left alone"
    );
    // Gas rises past the transfer's price, still within the approved ceiling, while the node
    // still holds it pending.
    {
        let mut rpc = f.rpc.lock().unwrap();
        rpc.gas_price = 1_500_000_000;
        rpc.transactions.insert(
            first,
            json!({"hash": first, "nonce": "0x7", "blockNumber": null}),
        );
    }
    let answer = enable_tool(&f, revision).await.unwrap();
    assert_eq!(answer["lastEnable"], "pending", "{answer}");
    let sends = f.rpc.lock().unwrap().sends.clone();
    assert_eq!(sends.len(), 2);
    let (a, b) = (
        alloy::consensus::TxEnvelope::decode_2718(&mut sends[0].as_ref()).unwrap(),
        alloy::consensus::TxEnvelope::decode_2718(&mut sends[1].as_ref()).unwrap(),
    );
    assert_eq!(a.nonce(), b.nonce(), "the same nonce");
    assert_eq!((a.to(), a.value()), (b.to(), b.value()));
    assert!(b.max_fee_per_gas() > a.max_fee_per_gas() && b.max_fee_per_gas() <= 2_000_000_000);
    assert_eq!(answer["transactionHash"], json!(b.tx_hash()));
    // The first one mines after all: protection is funded by it.
    {
        let mut rpc = f.rpc.lock().unwrap();
        rpc.guardian_funded = true;
        let guardian = rpc.guardian;
        rpc.receipts
            .insert(first, receipt(first, f.ctx.operator.unwrap(), guardian));
    }
    f.starts(StandIn::Starts);
    assert_eq!(
        f.recover(revision).await.unwrap()["lastEnable"],
        "confirmed"
    );
    assert_eq!(f.starts_asked(), 1);
    assert_eq!(f.rpc.lock().unwrap().sends.len(), 2);
}

/// An enable whose transfer the network refused `refused` times so far; the last of them was this one.
async fn refused_transfer(refused: usize) -> (Fixture, B256, B256) {
    let f = fixture().await;
    f.rpc.lock().unwrap().refuse_sends = refused;
    let quote = writes::guardian_funding::prepare(&f.ctx, &f.identity)
        .await
        .unwrap();
    let plan_id: B256 = serde_json::from_value(quote["plan_id"].clone()).unwrap();
    let sent = writes::guardian_funding::execute(f.ctx.clone(), plan_id, &f.identity, || true)
        .await
        .unwrap();
    let hash: B256 = serde_json::from_value(sent["transaction_hash"].clone()).unwrap();
    let mut record = f.record(Source::OperatorNative { plan_id }, vec![], "unknown");
    record.consent = Some(Consent {
        original: record.review.clone(),
        approved: true,
        approved_by: None,
        text: None,
    });
    let revision = f.seed(&record);
    (f, revision, hash)
}
fn plan_of(f: &Fixture, revision: B256) -> B256 {
    match load(f.dir.path(), revision).unwrap().review.source {
        Source::OperatorNative { plan_id } => plan_id,
        _ => unreachable!(),
    }
}
fn same_bytes(f: &Fixture, sends: usize) {
    let rpc = f.rpc.lock().unwrap();
    assert_eq!(rpc.sends.len(), sends);
    assert!(
        rpc.sends.iter().all(|s| *s == rpc.sends[0]),
        "one signed transfer"
    );
}

/// The network refused the transfer: the plan says so, reading it sends nothing, and asking again
/// sends the same signed bytes. Once they mine, a plan with nothing left to send can be enabled.
#[tokio::test]
async fn a_refused_transfer_is_sent_again_as_the_same_bytes_on_request() {
    let (f, revision, hash) = refused_transfer(1).await;
    // Right after the send a node may only be behind.
    let plan = f.service.protection_plan(f.identity.clone()).await.unwrap();
    assert_eq!(plan["transfer_state"], "unconfirmed", "{plan}");
    writes::guardian_funding::sent_long_ago(f.dir.path(), plan_of(&f, revision));
    let plan = f.service.protection_plan(f.identity.clone()).await.unwrap();
    assert_eq!(plan["lastEnable"], "pending", "{plan}");
    assert_eq!(plan["transfer_state"], "not_on_network", "{plan}");
    same_bytes(&f, 1);
    let answer = enable_tool(&f, revision).await.unwrap();
    assert_eq!(answer["transfer_state"], "on_network", "{answer}");
    assert_eq!(answer["transactionHash"], json!(hash));
    same_bytes(&f, 2);
    // Asked again while the network has it: nothing is sent.
    f.recover(revision).await.unwrap();
    same_bytes(&f, 2);
    {
        let mut rpc = f.rpc.lock().unwrap();
        rpc.guardian_funded = true;
        let guardian = rpc.guardian;
        rpc.receipts
            .insert(hash, receipt(hash, f.ctx.operator.unwrap(), guardian));
    }
    let plan = f.service.protection_plan(f.identity.clone()).await.unwrap();
    assert_eq!(plan["amountBaseUnits"], "0", "{plan}");
    assert_eq!(plan["available"], true, "{plan}");
    assert!(plan["transfer_state"].is_null(), "{plan}");
    // Nothing is left to send. The earlier request is settled under the revision that was approved,
    // and since nothing started protection for it, that is what the plan says.
    assert_eq!(plan["route"], "already_funded", "{plan}");
    assert_eq!(plan["approved"], false, "{plan}");
    assert_eq!(plan["lastEnable"], WATCHDOG_START_FAILED_OUTCOME, "{plan}");
    assert_eq!(plan["watchdog_start_failed"], true, "{plan}");
    assert_eq!(plan["lastEnableRevision"], json!(revision), "{plan}");
    // Enabling it starts the watchdog (here one that doesn't answer) and sends nothing.
    let _hung = HungWatchdogForTest::new(f.service.state_dir());
    let next: B256 = serde_json::from_value(plan["revision"].clone()).unwrap();
    let answer = f.recover(next).await.unwrap();
    assert_eq!(answer["watchdog_not_answering"], true, "{answer}");
    same_bytes(&f, 2);
}

/// Refusals never use up the enable requests, and the saved record stays readable past the limit.
#[tokio::test]
async fn a_transfer_refused_four_times_still_goes_out_once() {
    let (f, revision, _) = refused_transfer(4).await;
    for sends in 2..=5 {
        f.recover(revision).await.unwrap();
        same_bytes(&f, sends);
        writes::guardian_funding::sent_long_ago(f.dir.path(), plan_of(&f, revision));
        let plan = f.service.protection_plan(f.identity.clone()).await.unwrap();
        let state = if sends < 5 {
            "not_on_network"
        } else {
            "on_network"
        };
        assert_eq!(plan["transfer_state"], state, "{sends}: {plan}");
    }
    f.recover(revision).await.unwrap();
    same_bytes(&f, 5);
}

/// The page's poll while the transfer is pending only reads.
#[tokio::test]
async fn reading_the_plan_of_a_refused_transfer_never_sends() {
    let (f, revision, _) = refused_transfer(1).await;
    writes::guardian_funding::sent_long_ago(f.dir.path(), plan_of(&f, revision));
    for _ in 0..5 {
        let plan = f.service.protection_plan(f.identity.clone()).await.unwrap();
        assert_eq!(plan["transfer_state"], "not_on_network", "{plan}");
    }
    same_bytes(&f, 1);
}

/// Any other caller keeps the limit of three.
#[tokio::test]
async fn only_an_enable_request_goes_past_the_limit() {
    let (f, revision, _) = refused_transfer(9).await;
    let plan_id = plan_of(&f, revision);
    for _ in 0..4 {
        writes::guardian_funding::execute(f.ctx.clone(), plan_id, &f.identity, || true)
            .await
            .unwrap();
    }
    same_bytes(&f, 3);
    f.recover(revision).await.unwrap();
    same_bytes(&f, 4);
}

/// Without proof nothing is sent: the network knows the transfer (pending, or in a block whose
/// receipt isn't there yet), its nonce was used, or any one of the reads fails.
#[tokio::test]
async fn a_transfer_the_network_may_have_is_never_sent_again() {
    for block in [Value::Null, json!("0x10")] {
        let (f, revision, hash) = refused_transfer(1).await;
        f.rpc.lock().unwrap().transactions.insert(
            hash,
            json!({"hash": hash, "nonce": "0x7", "blockNumber": block}),
        );
        let answer = f.recover(revision).await.unwrap();
        assert_eq!(answer["transfer_state"], "on_network", "{answer}");
        same_bytes(&f, 1);
    }
    let (f, revision, _) = refused_transfer(1).await;
    writes::guardian_funding::sent_long_ago(f.dir.path(), plan_of(&f, revision));
    f.rpc.lock().unwrap().nonce += 1;
    let answer = f.recover(revision).await.unwrap();
    assert_eq!(answer["transfer_state"], "unconfirmed", "{answer}");
    same_bytes(&f, 1);
    for method in [
        "eth_chainId",
        "eth_getTransactionReceipt",
        "eth_getTransactionByHash",
        "eth_getTransactionCount",
    ] {
        let (f, revision, _) = refused_transfer(1).await;
        writes::guardian_funding::sent_long_ago(f.dir.path(), plan_of(&f, revision));
        f.rpc.lock().unwrap().failing = Some(method);
        if let Ok(answer) = f.recover(revision).await {
            assert_eq!(
                answer["transfer_state"], "unconfirmed",
                "{method}: {answer}"
            );
        }
        same_bytes(&f, 1);
        f.rpc.lock().unwrap().failing = None;
        f.recover(revision).await.unwrap();
        same_bytes(&f, 2);
    }
}

/// Two requests at once send the transfer once.
#[tokio::test]
async fn a_double_request_sends_a_refused_transfer_once() {
    let (f, revision, _) = refused_transfer(1).await;
    let (a, b) = tokio::join!(f.recover(revision), f.recover(revision));
    assert!(a.is_ok() || b.is_ok());
    same_bytes(&f, 2);
}
