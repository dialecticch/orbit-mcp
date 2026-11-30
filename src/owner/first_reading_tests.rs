//! A Safe's first reading: recorded when its setup is activated, never failing that activation,
//! and kept running when a caller stops waiting for it.
use super::*;
use crate::chain::module::{IERC20, IMakinaXModule};
use crate::onboard::rpc_stub_tests_support::{self as rpc, Stub};
use alloy::primitives::{Address, B256, U256};
use alloy::sol_types::{SolCall as _, SolValue as _};
use std::time::Duration;

const MODULE: Address = Address::repeat_byte(0x4d);
const SAFE: Address = Address::repeat_byte(0x5a);
const USDC: Address = Address::repeat_byte(0x0c);
const BLOCK: u64 = 1_000;

fn answer(st: &Stub, to: Address, data: Vec<u8>, value: Vec<u8>) {
    st.lock().unwrap().calls.insert((to, data), value);
}

/// What an idle module answers: its guardrails and its accounting currency.
fn idle_module(st: &Stub) {
    use IMakinaXModule as M;
    let u = |n: u64| U256::from(n).abi_encode();
    answer(st, MODULE, M::operatingModeCall {}.abi_encode(), u(1));
    answer(
        st,
        MODULE,
        M::pausedCall {}.abi_encode(),
        false.abi_encode(),
    );
    answer(
        st,
        MODULE,
        M::suspendedByProviderCall {}.abi_encode(),
        false.abi_encode(),
    );
    answer(
        st,
        MODULE,
        M::allowedInstrRootCall {}.abi_encode(),
        B256::repeat_byte(7).abi_encode(),
    );
    answer(st, MODULE, M::maxSwapLossBpsCall {}.abi_encode(), u(50));
    answer(
        st,
        MODULE,
        M::maxPositionIncreaseLossBpsCall {}.abi_encode(),
        u(40),
    );
    answer(
        st,
        MODULE,
        M::maxPositionDecreaseLossBpsCall {}.abi_encode(),
        u(30),
    );
    answer(
        st,
        MODULE,
        M::instrCooldownDurationCall {}.abi_encode(),
        u(60),
    );
    answer(
        st,
        MODULE,
        M::accountingCurrencyCall {}.abi_encode(),
        USDC.abi_encode(),
    );
    answer(
        st,
        USDC,
        IERC20::symbolCall {}.abi_encode(),
        "USDC".to_string().abi_encode(),
    );
    answer(st, USDC, IERC20::decimalsCall {}.abi_encode(), u(6));
}

/// A pipeline whose one Safe, `demo` on Base, is served by `rpc_url`.
async fn ctx_on(rpc_url: &str) -> PipelineCtx {
    let dir = tempfile::tempdir().unwrap();
    let mut s = crate::setup::requirements::tests_support::demo_settings_dead_rpc();
    s.state_dir = Some(dir.keep());
    s.rpc_urls =
        serde_json::from_value(serde_json::json!({"base": rpc_url, "mainnet": rpc_url})).unwrap();
    let demo = s.machines.get_mut("demo").unwrap();
    demo.module = MODULE;
    demo.safe = SAFE;
    demo.tracked_positions.clear();
    demo.deploy_block = None;
    demo.bridge_intents.clear();
    let mut ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
    ctx.libraries = std::sync::Arc::new(std::collections::BTreeMap::from([(
        "demo".to_string(),
        crate::instructions::InstructionLibrary::empty("first-reading"),
    )]));
    ctx.indexer
        .lock()
        .unwrap()
        .set_checkpoint("demo", BLOCK - 1)
        .unwrap();
    ctx
}

async fn stub_ctx(st: &Stub) -> PipelineCtx {
    ctx_on(&rpc::serve(st.clone()).await).await
}

fn has_reading(ctx: &PipelineCtx) -> bool {
    ctx.indexer
        .lock()
        .unwrap()
        .latest_snapshot("demo")
        .unwrap()
        .is_some()
}

/// Activating a Safe's setup records its first reading, without anyone asking for it.
#[tokio::test]
async fn activation_records_the_safes_first_reading() {
    let st = rpc::state(BLOCK, 1);
    idle_module(&st);
    let ctx = stub_ctx(&st).await;
    assert!(!has_reading(&ctx));
    assert!(after_activation(&ctx, "demo"), "a Safe never read is read");
    // The reading runs on its own; waiting here only joins it.
    let rows = wait(start(&ctx, &["demo".into()]), Duration::from_secs(30)).await;
    assert_eq!(rows[0]["snapshot"], "recorded", "{rows}");
    assert!(has_reading(&ctx));
    assert!(!in_flight(&ctx, "demo"));
    assert!(
        !after_activation(&ctx, "demo"),
        "a Safe that already has a reading is not read again at activation"
    );
}

/// A reading that fails is reported and logged, and the activation that started it is not
/// affected: starting it returns at once and nothing raises.
#[tokio::test]
async fn a_failed_first_reading_never_fails_the_activation() {
    let ctx = ctx_on("http://127.0.0.1:1").await;
    let started = std::time::Instant::now();
    assert!(after_activation(&ctx, "demo"));
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "starting the reading never waits for it"
    );
    let rows = wait(start(&ctx, &["demo".into()]), Duration::from_secs(30)).await;
    assert_eq!(rows[0]["snapshot"], "not_recorded", "{rows}");
    let next = rows[0]["next"].as_str().unwrap();
    assert!(
        next.contains("get_portfolio") && next.contains("fresh: true"),
        "{next}"
    );
    assert!(!rows.to_string().contains("127.0.0.1"), "{rows}");
    assert!(!has_reading(&ctx));
    assert!(!in_flight(&ctx, "demo"));
}

/// The write path waits only briefly, but the reading it started keeps going: a later call joins
/// the same reading and finds it recorded.
#[tokio::test]
async fn the_reading_keeps_going_after_a_caller_stops_waiting() {
    let st = rpc::state(BLOCK, 1);
    idle_module(&st);
    st.lock().unwrap().delay_ms = 100;
    let ctx = stub_ctx(&st).await;
    let rows = wait(start(&ctx, &["demo".into()]), Duration::from_millis(20)).await;
    assert_eq!(rows[0]["snapshot"], "not_recorded", "{rows}");
    assert_eq!(rows[0]["reason"], "the read took too long", "{rows}");
    assert!(in_flight(&ctx, "demo"), "the reading was not cut off");
    let requests_so_far = st.lock().unwrap().requests;
    let rows = wait(start(&ctx, &["demo".into()]), Duration::from_secs(30)).await;
    assert_eq!(rows[0]["snapshot"], "recorded", "{rows}");
    assert!(has_reading(&ctx));
    // Joined, not started twice: one idle reading is at most six requests.
    let total = st.lock().unwrap().requests;
    assert!(
        total <= 6,
        "one reading, not two: {total} requests ({requests_so_far} before the join)"
    );
}
