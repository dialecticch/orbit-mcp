//! No new transfer goes out through Across, whichever way it is asked for, and
//! the refusal comes before anything is read, built or sent.
use super::*;
use alloy::sol_types::SolCall;

const WETH_BASE: &str = "0x4200000000000000000000000000000000000006";
const WETH_MAINNET: &str = "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2";

/// A setup with Safes on Base and Ethereum, where an Across send would otherwise resolve.
async fn fixture() -> PipelineCtx {
    let mut s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
    s.mcp.dev_mode = true;
    s.state_dir = Some(tempfile::tempdir().unwrap().keep());
    // No recipient of its own on the lane: the money goes to the Safe on Ethereum.
    s.machines.get_mut("demo").unwrap().bridge_intents.clear();
    let mut there = s.machines["demo"].clone();
    there.chain = "mainnet".into();
    there.safe = Address::repeat_byte(0x22);
    s.machines.insert("there".into(), there);
    let mut ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
    ctx.libraries = std::sync::Arc::new(std::collections::BTreeMap::from([(
        "demo".to_string(),
        crate::setup::requirements::tests_support::base_lib().await,
    )]));
    ctx
}

/// The send as a bridge call.
fn as_bridge(bridge_id: u16) -> CallSpec {
    CallSpec::Bridge {
        order: crate::writes::BridgeOrderArgs {
            bridge_id,
            dest_chain: "mainnet".into(),
            recipient: None,
            input_token: WETH_BASE.into(),
            output_token: WETH_MAINNET.into(),
            input_amount: "1000000000000000".into(),
            min_output_amount: "990000000000000".into(),
            amounts: Default::default(),
            fill_deadline_offset_s: None,
            cctp_finality: None,
        },
    }
}

/// The same send as a raw call to `to`.
fn as_raw(to: Address, bridge_id: u16) -> CallSpec {
    let order = IMakinaXModule::BridgeOrder {
        bridgeId: bridge_id,
        destinationChainId: U256::from(1u64),
        recipient: Address::repeat_byte(0x22),
        inputToken: WETH_BASE.parse().unwrap(),
        inputAmount: U256::from(1_000_000_000_000_000u64),
        minOutputAmount: U256::from(990_000_000_000_000u64),
        extraData: Default::default(),
    };
    let data = IMakinaXModule::sendOutBridgeTransferCall { order }.abi_encode();
    CallSpec::Raw {
        to: format!("{to:?}"),
        data: format!("0x{}", alloy::primitives::hex::encode(data)),
        value: None,
    }
}

/// Every way to write a new Across send.
fn every_way(ctx: &PipelineCtx) -> [(&'static str, CallSpec); 2] {
    let across = crate::bridges::BridgeKind::AcrossV4.id();
    let module = ctx.settings.machines["demo"].module;
    [
        ("bridge", as_bridge(across)),
        ("raw", as_raw(module, across)),
    ]
}

fn assert_across_off(way: &str, e: &Error) {
    assert!(
        matches!(e, Error::InputRefused { code, .. } if *code == BRIDGE_ACROSS_OFF),
        "{way}: {e:?}"
    );
    assert_eq!(e.to_string(), BRIDGE_ACROSS_OFF_WORDS, "{way}");
}

#[test]
fn the_sentence_names_the_way_that_works() {
    for needed in [
        "Across",
        "nothing was sent",
        "Swap to USDC",
        "send the USDC",
        "swap back",
        "get_setup_bridge_eligibility",
    ] {
        assert!(BRIDGE_ACROSS_OFF_WORDS.contains(needed), "{needed}");
    }
}

#[tokio::test]
async fn a_simulation_is_refused_on_the_live_chain_and_on_a_fork() {
    let ctx = fixture().await;
    for (way, call) in every_way(&ctx) {
        for target in [ExecTarget::Mainnet, ExecTarget::Dev] {
            let e = simulate_with_policy(
                &ctx,
                "demo",
                &call,
                None,
                Address::repeat_byte(5),
                target,
                &crate::writes::timings::StallMarker::new(),
            )
            .await
            .unwrap_err();
            assert_across_off(way, &e);
        }
    }
}

#[tokio::test]
async fn an_execution_is_refused_before_anything_is_sent() {
    let ctx = fixture().await;
    for (way, call) in every_way(&ctx) {
        let e = execute_with_policy(
            &ctx,
            "demo",
            &call,
            ExecuteArgsCore {
                sim_receipt: "earlier".into(),
                idempotency_key: format!("new-{way}"),
                initiator: "agent".into(),
                target: ExecTarget::Mainnet,
            },
            &crate::writes::timings::StallMarker::new(),
        )
        .await
        .unwrap_err();
        assert_across_off(way, &e);
        assert!(
            ctx.indexer
                .lock()
                .unwrap()
                .get_execution(&format!("new-{way}"))
                .unwrap()
                .is_none(),
            "{way}: nothing was sent"
        );
    }
}

/// A review queued by an earlier Orbit and approved now is refused before its send. It ends with
/// its reason: it neither stays "being sent" nor goes back to waiting for a try that can't work.
#[tokio::test]
async fn an_approved_review_is_refused_and_ends_with_its_reason() {
    let ctx = fixture().await;
    let now = chrono::Utc::now().timestamp();
    for (way, call) in every_way(&ctx) {
        for (mode, resolution) in [
            (
                "explicit_approval",
                ReviewResolution::owner_page("approved"),
            ),
            ("veto_window", ReviewResolution::veto_elapsed()),
        ] {
            let id = format!("pc_{way}_{mode}");
            ctx.indexer
                .lock()
                .unwrap()
                .insert_pending(&PendingConfirmation {
                    id: id.clone(),
                    machine: "demo".into(),
                    call_spec_json: serde_json::to_string(&call).unwrap(),
                    summary_json: "{}".into(),
                    sim_json: "{}".into(),
                    reason: "r".into(),
                    initiator: "agent".into(),
                    created_unix: now,
                    expires_unix: now + 3600,
                    status: "pending".into(),
                    result_json: None,
                    mode: mode.into(),
                    resolve_after: (mode == "veto_window").then_some(now),
                    target: "mainnet".into(),
                })
                .unwrap();
            let e = run_confirmed(&ctx, &id, &resolution).await.unwrap_err();
            assert_across_off(&id, &e);

            let store = ctx.indexer.lock().unwrap();
            let review = store.get_pending(&id).unwrap().expect("still on record");
            assert_eq!(review.status, "failed", "{id}");
            assert_eq!(
                review.result_json.as_deref(),
                Some(BRIDGE_ACROSS_OFF_WORDS),
                "{id}"
            );
            let kinds: Vec<String> = store
                .events_for_review("demo", &id)
                .unwrap()
                .into_iter()
                .map(|event| event.kind)
                .collect();
            assert!(kinds.iter().any(|k| k == "ReviewFailed"), "{id}: {kinds:?}");
            assert!(!kinds.iter().any(|k| k == "ReviewKept"), "{id}: {kinds:?}");
            assert!(store.get_execution(&id).unwrap().is_none(), "{id}");
        }
    }
}

/// Only Across is refused here: Circle's id, and a raw call that isn't this module's bridge send,
/// go on to the checks they had before.
#[tokio::test]
async fn nothing_else_gets_this_refusal() {
    let ctx = fixture().await;
    let cfg = ctx.settings.machines["demo"].clone();
    let across = crate::bridges::BridgeKind::AcrossV4.id();
    let circle = crate::bridges::BridgeKind::CctpV2.id();
    for call in [as_raw(cfg.module, circle), as_raw(Address::ZERO, across)] {
        assert!(resolve_call(&ctx, "demo", &cfg, &call).await.is_ok());
    }
    let e = resolve_call(&ctx, "demo", &cfg, &as_bridge(circle))
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains("CCTP") && !e.contains("Across"), "{e}");
}
