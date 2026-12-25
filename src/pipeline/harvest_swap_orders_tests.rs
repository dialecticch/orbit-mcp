//! A harvest takes no swap orders and a swap needs a quote, whichever way they are asked for. The
//! refusals look at the call alone and come before anything is read, built or sent.
use super::*;
use alloy::sol_types::SolCall;

/// A name for each kind of harvest: a gas top-up, a rewards claim, a plain reward harvest, and what
/// the Hyperliquid package cancels, moves, registers, closes, withdraws, sells and opens. Only names:
/// the refusal never looks at them, which is what the tests show.
const EVERY_KIND: [&str; 10] = [
    "gas-top-up.operator.unwrap_and_transfer_native_fixed_cooldown",
    "merkl.rewards.claim",
    "curve.usdc-rlusd.harvest",
    "hyperliquid.hype.cancel_order",
    "hyperliquid.usdc.move_usdc_to_dex",
    "hyperliquid.account.add_api_wallet",
    "hyperliquid.hype.close_position",
    "hyperliquid.usdc.withdraw_usdc_to_evm",
    "hyperliquid.hype.sell_spot",
    "hyperliquid.hype.place_limit_order",
];

/// The three networks a Safe can be on.
const NETWORKS: [&str; 3] = ["base", "mainnet", "hyperevm"];

async fn fixture(dev_mode: bool) -> PipelineCtx {
    let mut s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
    s.mcp.dev_mode = dev_mode;
    s.state_dir = Some(tempfile::tempdir().unwrap().keep());
    let mut ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
    ctx.libraries = std::sync::Arc::new(std::collections::BTreeMap::from([(
        "demo".to_string(),
        crate::setup::requirements::tests_support::base_lib().await,
    )]));
    ctx
}

fn order() -> crate::writes::SwapOrderArgs {
    crate::writes::SwapOrderArgs {
        swapper_id: 1,
        input_token: format!("{:?}", Address::repeat_byte(0x31)),
        output_token: format!("{:?}", Address::repeat_byte(0x32)),
        input_amount: "1".into(),
        min_output_amount: "0".into(),
        data: "0x".into(),
    }
}

fn harvest(action: &str, swap_orders: Vec<crate::writes::SwapOrderArgs>) -> CallSpec {
    CallSpec::Harvest {
        action: action.into(),
        params: Default::default(),
        swap_orders,
    }
}

/// The same harvest written by hand, as a raw call to `to`.
fn raw_harvest(to: Address, orders: usize) -> CallSpec {
    let one = IMakinaXModule::SwapOrder {
        swapperId: 1,
        data: Default::default(),
        inputToken: Address::repeat_byte(0x31),
        outputToken: Address::repeat_byte(0x32),
        inputAmount: U256::from(1u64),
        minOutputAmount: U256::ZERO,
    };
    let data = IMakinaXModule::harvestCall {
        instruction: IMakinaXModule::Instruction {
            positionId: U256::from(1u64),
            isDebt: false,
            groupId: U256::ZERO,
            instructionType: 2,
            affectedTokens: vec![],
            positionTokens: vec![],
            commands: vec![],
            state: vec![],
            stateBitmap: 0,
            merkleProof: vec![],
        },
        swapOrders: vec![one; orders],
    }
    .abi_encode();
    raw(to, &data)
}

fn raw(to: Address, data: &[u8]) -> CallSpec {
    CallSpec::Raw {
        to: format!("{to:?}"),
        data: format!("0x{}", alloy::primitives::hex::encode(data)),
        value: None,
    }
}

/// The module's own swap written by hand, as a raw call to `to`.
fn raw_swap(to: Address) -> CallSpec {
    let order = IMakinaXModule::SwapOrder {
        swapperId: 1,
        data: Default::default(),
        inputToken: Address::repeat_byte(0x31),
        outputToken: Address::repeat_byte(0x32),
        inputAmount: U256::from(1u64),
        minOutputAmount: U256::ZERO,
    };
    raw(to, &IMakinaXModule::swapCall { order }.abi_encode())
}

/// The name of the raw swap in [`every_way`]; it has its own refusal.
const RAW_SWAP: &str = "raw-swap";

fn words(way: &str) -> &'static str {
    if way.contains(RAW_SWAP) {
        RAW_SWAP_ORDER_WORDS
    } else {
        HARVEST_SWAP_ORDERS_WORDS
    }
}

fn assert_refused(way: &str, e: &Error) {
    let expected = if way.contains(RAW_SWAP) {
        RAW_SWAP_ORDER
    } else {
        HARVEST_SWAP_ORDERS
    };
    assert!(
        matches!(e, Error::InputRefused { code, .. } if *code == expected),
        "{way}: {e:?}"
    );
    assert_eq!(e.to_string(), words(way), "{way}");
}

/// Every way to write it: each kind of harvest, a raw harvest and a raw swap.
fn every_way(ctx: &PipelineCtx) -> Vec<(String, CallSpec)> {
    let module = ctx.settings.machines["demo"].module;
    EVERY_KIND
        .iter()
        .map(|a| (a.to_string(), harvest(a, vec![order()])))
        .chain([
            ("raw-harvest".to_string(), raw_harvest(module, 1)),
            (RAW_SWAP.to_string(), raw_swap(module)),
        ])
        .collect()
}

async fn simulated(ctx: &PipelineCtx, call: &CallSpec, target: ExecTarget) -> Error {
    simulate_with_policy(
        ctx,
        "demo",
        call,
        None,
        Address::repeat_byte(5),
        target,
        &crate::writes::timings::StallMarker::new(),
    )
    .await
    .unwrap_err()
}

#[tokio::test]
async fn a_simulated_call_with_its_own_swap_order_is_refused() {
    let ctx = fixture(false).await;
    for (way, call) in every_way(&ctx) {
        let e = simulated(&ctx, &call, ExecTarget::Mainnet).await;
        assert_refused(&way, &e);
    }
}

#[tokio::test]
async fn an_executed_call_with_its_own_swap_order_is_refused_before_anything_is_sent() {
    let ctx = fixture(false).await;
    for (way, call) in every_way(&ctx) {
        let key = format!("new-{way}");
        let e = execute_with_policy(
            &ctx,
            "demo",
            &call,
            ExecuteArgsCore {
                sim_receipt: "earlier".into(),
                idempotency_key: key.clone(),
                initiator: "agent".into(),
                target: ExecTarget::Mainnet,
            },
            &crate::writes::timings::StallMarker::new(),
        )
        .await
        .unwrap_err();
        assert_refused(&way, &e);
        let sent = ctx.indexer.lock().unwrap().get_execution(&key).unwrap();
        assert!(sent.is_none(), "{way}: nothing was sent");
    }
}

/// A saved review that is approved, or whose waiting period ends, is refused before its send and
/// ends with its reason.
#[tokio::test]
async fn a_saved_review_with_its_own_swap_order_is_refused_and_ends_with_its_reason() {
    let ctx = fixture(false).await;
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
            assert_refused(&id, &e);

            let store = ctx.indexer.lock().unwrap();
            let review = store.get_pending(&id).unwrap().expect("still on record");
            assert_eq!(review.status, "failed", "{id}");
            assert_eq!(review.result_json.as_deref(), Some(words(&way)), "{id}");
            assert!(store.get_execution(&id).unwrap().is_none(), "{id}");
        }
    }
}

/// Without a swap order nothing changes: cancelling, closing, withdrawing, topping up and
/// harvesting resolve to the very call that was asked for, on each network, with no connection.
#[tokio::test]
async fn a_harvest_without_a_swap_order_goes_through_as_before() {
    let ctx = fixture(false).await;
    for network in NETWORKS {
        let mut cfg = ctx.settings.machines["demo"].clone();
        cfg.chain = network.into();
        for action in EVERY_KIND {
            let way = format!("{network} {action}");
            let plain = harvest(action, vec![]);
            let resolved = resolve_call(&ctx, "demo", &cfg, &plain)
                .await
                .unwrap_or_else(|e| panic!("{way}: {e:?}"));
            assert_eq!(
                serde_json::to_value(&resolved.call).unwrap(),
                serde_json::to_value(&plain).unwrap(),
                "{way}"
            );
            let e = resolve_call(&ctx, "demo", &cfg, &harvest(action, vec![order()]))
                .await
                .err()
                .unwrap_or_else(|| panic!("{way}: went through"));
            assert_refused(&way, &e);
        }
    }
}

/// A raw call is judged by where it goes and what it carries.
#[tokio::test]
async fn a_raw_harvest_is_refused_only_with_a_swap_order_and_only_to_the_module() {
    let ctx = fixture(false).await;
    let cfg = ctx.settings.machines["demo"].clone();
    for (way, call) in [
        ("no swap order", raw_harvest(cfg.module, 0)),
        ("another contract", raw_harvest(Address::ZERO, 1)),
        (
            "another function",
            raw(cfg.module, &[0xde, 0xad, 0xbe, 0xef]),
        ),
    ] {
        assert!(
            resolve_call(&ctx, "demo", &cfg, &call).await.is_ok(),
            "{way}"
        );
    }
    let mut cut = IMakinaXModule::harvestCall::SELECTOR.to_vec();
    cut.extend([0u8; 31]);
    for (way, call) in [
        ("two swap orders", raw_harvest(cfg.module, 2)),
        ("data that doesn't decode", raw(cfg.module, &cut)),
    ] {
        let e = resolve_call(&ctx, "demo", &cfg, &call)
            .await
            .err()
            .unwrap_or_else(|| panic!("{way}: went through"));
        assert_refused(way, &e);
    }
}

/// A raw swap is refused by its function alone, and only to the module.
#[tokio::test]
async fn a_raw_swap_is_refused_only_to_the_module() {
    let ctx = fixture(false).await;
    let cfg = ctx.settings.machines["demo"].clone();
    let elsewhere = raw_swap(Address::ZERO);
    assert!(
        resolve_call(&ctx, "demo", &cfg, &elsewhere).await.is_ok(),
        "another contract"
    );
    let cut = raw(cfg.module, &IMakinaXModule::swapCall::SELECTOR);
    let e = resolve_call(&ctx, "demo", &cfg, &cut).await.err();
    assert_refused("raw-swap, data that doesn't decode", &e.expect("refused"));
}

/// Stops at the quote and counts how often it was asked.
struct Asked(std::sync::Arc<std::sync::atomic::AtomicUsize>);
#[async_trait::async_trait]
impl crate::quotes::QuoteAdapter for Asked {
    fn name(&self) -> &'static str {
        "fake"
    }
    async fn quote(
        &self,
        _req: &crate::quotes::QuoteRequest<'_>,
    ) -> makinax::ext::Result<crate::quotes::Quote> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Err(makinax::ext::Error::InvalidParams("no route".into()))
    }
}

/// An approved swap still asks for a fresh quote; that its answer resolves is
/// `a_requote_for_the_asked_question_resolves`.
#[tokio::test]
async fn an_approved_swap_still_asks_for_a_fresh_quote() {
    let mut ctx = fixture(false).await;
    let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    ctx.adapters = vec![std::sync::Arc::new(Asked(asked.clone()))];
    let now = chrono::Utc::now().timestamp();
    let call = CallSpec::Swap {
        quote_id: None,
        order: Some(order()),
    };
    ctx.indexer
        .lock()
        .unwrap()
        .insert_pending(&PendingConfirmation {
            id: "pc_swap".into(),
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
            mode: "explicit_approval".into(),
            resolve_after: None,
            target: "mainnet".into(),
        })
        .unwrap();
    let e = run_confirmed(&ctx, "pc_swap", &ReviewResolution::owner_page("approved"))
        .await
        .unwrap_err();
    assert!(!matches!(e, Error::InputRefused { .. }), "{e:?}");
    assert!(asked.load(std::sync::atomic::Ordering::SeqCst) > 0, "{e:?}");
}

/// Dev mode keeps them all, as a swap's own raw order does.
#[tokio::test]
async fn dev_mode_still_takes_them() {
    let ctx = fixture(true).await;
    let cfg = ctx.settings.machines["demo"].clone();
    for (way, call) in every_way(&ctx) {
        assert!(
            resolve_call(&ctx, "demo", &cfg, &call).await.is_ok(),
            "{way}"
        );
    }
}
