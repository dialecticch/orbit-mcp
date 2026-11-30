//! A reading's plain reads go out as one Multicall3 request at
//! one block, and one by one (same values) where Multicall3 is absent.
use super::*;
use crate::onboard::rpc_stub_tests_support::{self as rpc, Stub};
use alloy::sol_types::{SolCall, SolValue};

const MODULE: Address = Address::repeat_byte(0x4d);
const SAFE: Address = Address::repeat_byte(0x5a);
const USDC: Address = Address::repeat_byte(0x0c);
const WETH: Address = Address::repeat_byte(0x0e);
const BLOCK: u64 = 1_000;

fn answer(st: &Stub, to: Address, data: Vec<u8>, value: Vec<u8>) {
    st.lock().unwrap().calls.insert((to, data), value);
}

fn module_answers(st: &Stub) {
    use IMakinaXModule as M;
    answer(
        st,
        MODULE,
        M::operatingModeCall {}.abi_encode(),
        U256::from(1).abi_encode(),
    );
    // lockdownMode left unanswered: current modules don't have it.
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
    answer(
        st,
        MODULE,
        M::maxSwapLossBpsCall {}.abi_encode(),
        U256::from(50).abi_encode(),
    );
    answer(
        st,
        MODULE,
        M::maxPositionIncreaseLossBpsCall {}.abi_encode(),
        U256::from(40).abi_encode(),
    );
    answer(
        st,
        MODULE,
        M::maxPositionDecreaseLossBpsCall {}.abi_encode(),
        U256::from(30).abi_encode(),
    );
    answer(
        st,
        MODULE,
        M::instrCooldownDurationCall {}.abi_encode(),
        U256::from(60).abi_encode(),
    );
    answer(
        st,
        MODULE,
        M::accountingCurrencyCall {}.abi_encode(),
        USDC.abi_encode(),
    );
}

fn balance_answers(st: &Stub) {
    answer(
        st,
        USDC,
        IERC20::balanceOfCall { account: SAFE }.abi_encode(),
        U256::from(5_000_000).abi_encode(),
    );
    answer(
        st,
        WETH,
        IERC20::balanceOfCall { account: SAFE }.abi_encode(),
        U256::from(2).abi_encode(),
    );
    answer(
        st,
        WETH,
        IERC20::symbolCall {}.abi_encode(),
        "WETH".to_string().abi_encode(),
    );
    answer(
        st,
        WETH,
        IERC20::decimalsCall {}.abi_encode(),
        U256::from(18).abi_encode(),
    );
}

async fn provider(st: &Stub) -> RootProvider {
    crate::chain::provider_from_endpoints(&[rpc::serve(st.clone()).await], "test").unwrap()
}

fn expected_facts() -> ModuleFacts {
    ModuleFacts {
        operating_mode: Some(1),
        lockdown_mode: None,
        paused: Some(false),
        suspended: Some(false),
        root: Some(B256::repeat_byte(7)),
        max_swap_loss_bps: Some(U256::from(50)),
        max_increase_loss_bps: Some(U256::from(40)),
        max_decrease_loss_bps: Some(U256::from(30)),
        cooldown: Some(U256::from(60)),
        accounting_currency: Some(USDC),
    }
}

/// Ten guardrail getters, one request, all at the reading's block.
#[tokio::test]
async fn the_module_getters_are_one_request_at_one_block() {
    let st = rpc::state(BLOCK, 1);
    module_answers(&st);
    let p = provider(&st).await;
    let facts = module_facts(&p, MODULE, BLOCK).await.unwrap();
    assert_eq!(facts, expected_facts());
    assert_eq!(st.lock().unwrap().requests, 1, "one Multicall3 request");
}

/// Where Multicall3 has no code, the same values come back one read at a time.
#[tokio::test]
async fn without_multicall_each_getter_is_read_on_its_own_with_the_same_values() {
    let st = rpc::state(BLOCK, 1);
    module_answers(&st);
    st.lock().unwrap().no_multicall = true;
    let p = provider(&st).await;
    let facts = module_facts(&p, MODULE, BLOCK).await.unwrap();
    assert_eq!(facts, expected_facts());
    assert_eq!(
        st.lock().unwrap().requests,
        11,
        "the empty batch answer, then each of the ten getters"
    );
}

/// A token with known metadata costs one batch entry; one without, three.
/// All in one request; the values match the one-by-one reads.
#[tokio::test]
async fn idle_balances_are_one_request_and_match_the_one_by_one_reads() {
    let st = rpc::state(BLOCK, 1);
    balance_answers(&st);
    let p = provider(&st).await;
    let tokens = vec![
        (USDC, Some((Some("USDC".to_string()), Some(6)))),
        (WETH, None),
    ];
    let batched = balances_at(&p, SAFE, &tokens, BLOCK).await.unwrap();
    assert_eq!(st.lock().unwrap().requests, 1);
    assert_eq!(st.lock().unwrap().call_log.len(), 4, "1 + 3 entries");

    let st2 = rpc::state(BLOCK, 1);
    balance_answers(&st2);
    st2.lock().unwrap().no_multicall = true;
    let p2 = provider(&st2).await;
    let each = balances_at(&p2, SAFE, &tokens, BLOCK).await.unwrap();
    assert!(st2.lock().unwrap().requests > 1);
    let view = |v: &[TokenBalance]| {
        v.iter()
            .map(|b| (b.token, b.symbol.clone(), b.decimals, b.balance.clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(view(&batched), view(&each));
    assert_eq!(batched[1].symbol.as_deref(), Some("WETH"));
    assert_eq!(batched[1].decimals, Some(18));
    assert_eq!(batched[0].balance, "5000000");
}

/// A balance that does not answer still fails the reading: a
/// missing balance is never a zero.
#[tokio::test]
async fn an_unanswered_balance_fails_the_reading() {
    let st = rpc::state(BLOCK, 1);
    balance_answers(&st);
    let p = provider(&st).await;
    let other = Address::repeat_byte(0x99);
    let tokens = vec![
        (USDC, Some((None, Some(6)))),
        (other, Some((None, Some(18)))),
    ];
    assert!(balances_at(&p, SAFE, &tokens, BLOCK).await.is_err());
}

#[tokio::test]
async fn nothing_to_read_sends_nothing() {
    let st = rpc::state(BLOCK, 1);
    let p = provider(&st).await;
    assert!(balances_at(&p, SAFE, &[], BLOCK).await.unwrap().is_empty());
    assert!(read_at(&p, &[], BLOCK).await.unwrap().is_empty());
    assert_eq!(st.lock().unwrap().requests, 0);
}

/// A matching chain id is remembered per endpoint set; a provider built
/// without its endpoints, or another chain, is not.
#[test]
fn the_chain_id_is_remembered_per_endpoint_set_only_when_it_matched() {
    let set = vec!["http://127.0.0.1:1/r2-chain-cache".to_string()];
    assert!(!chain_known(&set, 8453));
    remember_chain(&set, 8453);
    assert!(chain_known(&set, 8453));
    assert!(!chain_known(&set, 1), "another chain is asked again");
    let other = vec!["http://127.0.0.1:2/r2-chain-cache".to_string()];
    assert!(!chain_known(&other, 8453));
    remember_chain(&[], 8453);
    assert!(!chain_known(&[], 8453), "no endpoint list, never cached");
}

/// The call data the batch carries is exactly the per-call data.
#[test]
fn the_batch_carries_the_same_calls() {
    let data = IERC20::balanceOfCall { account: SAFE }.abi_encode();
    let batch = batch_calldata(&[(USDC, data.clone())]);
    let decoded =
        crate::onboard::reference_reads::IMulticall3::aggregate3Call::abi_decode(&batch).unwrap();
    assert_eq!(decoded.calls[0].target, USDC);
    assert_eq!(decoded.calls[0].callData.to_vec(), data);
}

/// A whole reading of an idle Safe, counted at the connection: chain id
/// once per process, the event sync's head and logs, the reading's head, one
/// batch of module getters and, the first time only, the accounting
/// currency's symbol and decimals: 6 requests. The next reading, with no new
/// block, sends three.
#[tokio::test]
async fn an_idle_reading_costs_three_requests_once_its_constants_are_known() {
    let st = rpc::state(BLOCK, 1);
    let mut cfg =
        crate::setup::requirements::tests_support::demo_settings_dead_rpc().machines["demo"]
            .clone();
    cfg.chain = "base".into();
    cfg.module = MODULE;
    cfg.safe = SAFE;
    cfg.tracked_positions.clear();
    cfg.deploy_block = None;
    module_answers(&st);
    answer(
        &st,
        USDC,
        IERC20::symbolCall {}.abi_encode(),
        "USDC".to_string().abi_encode(),
    );
    answer(
        &st,
        USDC,
        IERC20::decimalsCall {}.abi_encode(),
        U256::from(6).abi_encode(),
    );
    let url = rpc::serve(st.clone()).await;
    let endpoints = vec![url];
    let p = crate::chain::provider_from_endpoints(&endpoints, "test").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = std::sync::Mutex::new(
        crate::indexer::IndexerStore::open(&dir.path().join("positions.db")).unwrap(),
    );
    store
        .lock()
        .unwrap()
        .set_checkpoint("demo", BLOCK - 1)
        .unwrap();
    let lib = crate::instructions::InstructionLibrary::empty("r2");
    let doc =
        super::super::refresh_snapshot_on("demo", &cfg, &lib, &p, &endpoints, None, &store, 60)
            .await
            .unwrap();
    assert_eq!(doc.block, BLOCK);
    assert_eq!(doc.guardrails.operating_mode, "FENCED");
    assert_eq!(doc.guardrails.instr_cooldown_s, Some(60));
    assert_eq!(doc.nav.currency, "USDC");
    assert_eq!(doc.nav.decimals, Some(6));
    let first = std::mem::take(&mut st.lock().unwrap().requests);
    assert_eq!(
        first, 6,
        "chain id, sync head, logs, head, getters, currency metadata"
    );
    super::super::refresh_snapshot_on("demo", &cfg, &lib, &p, &endpoints, None, &store, 60)
        .await
        .unwrap();
    assert_eq!(
        st.lock().unwrap().requests,
        3,
        "sync head, head, getters: no new block to scan; the chain id and the currency's \
         metadata are known"
    );
}

/// A getter the module must have and that does not answer still fails the
/// reading (fail closed), batched or not.
#[tokio::test]
async fn a_missing_required_getter_fails_the_reading() {
    let st = rpc::state(BLOCK, 1);
    module_answers(&st);
    st.lock()
        .unwrap()
        .calls
        .remove(&(MODULE, IMakinaXModule::pausedCall {}.abi_encode()));
    let mut cfg =
        crate::setup::requirements::tests_support::demo_settings_dead_rpc().machines["demo"]
            .clone();
    cfg.chain = "base".into();
    cfg.module = MODULE;
    cfg.safe = SAFE;
    cfg.tracked_positions.clear();
    cfg.deploy_block = None;
    let endpoints = vec![rpc::serve(st.clone()).await];
    let p = crate::chain::provider_from_endpoints(&endpoints, "test").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = std::sync::Mutex::new(
        crate::indexer::IndexerStore::open(&dir.path().join("positions.db")).unwrap(),
    );
    store
        .lock()
        .unwrap()
        .set_checkpoint("demo", BLOCK - 1)
        .unwrap();
    let lib = crate::instructions::InstructionLibrary::empty("r2");
    let err =
        super::super::refresh_snapshot_on("demo", &cfg, &lib, &p, &endpoints, None, &store, 60)
            .await
            .unwrap_err();
    assert!(err.to_string().contains("paused"), "{err}");
    assert!(
        store
            .lock()
            .unwrap()
            .latest_snapshot("demo")
            .unwrap()
            .is_none()
    );
}
