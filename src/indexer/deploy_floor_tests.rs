//! Deploy-block search: one endpoint per search, block 0 is never a deploy
//! block, a start below a checked deploy block is raised, and a deploy block
//! that can't be checked moves nothing. HyperEVM's free connection answers
//! `eth_getCode` at any block with the code it has now.
use super::IndexerStore;
use super::event_sync::{
    self, checked_deploy_block, deploy_raised_key, history_start_unchecked, last_sync_start,
    sync_machine_with_endpoints,
};
use crate::onboard::discover::{find_deploy_block, find_deploy_block_each};
use crate::onboard::rpc_stub_tests_support::{self as rpc, Stub};
use crate::settings::MachineConfig;
use alloy::primitives::Address;
use std::sync::Mutex;

const MODULE: Address = Address::repeat_byte(0x12);
const HEAD: u64 = 5_000;
const DEPLOYED_AT: u64 = 1_000;

fn temp_store() -> (tempfile::TempDir, Mutex<IndexerStore>) {
    let dir = tempfile::tempdir().unwrap();
    let store = IndexerStore::open(&dir.path().join("idx.sqlite3")).unwrap();
    (dir, Mutex::new(store))
}

fn hyperevm_cfg(deploy_block: Option<u64>) -> MachineConfig {
    let mut cfg: MachineConfig = toml::from_str(&format!(
        "chain = \"hyperevm\"\nsafe = \"{}\"\nmodule = \"{}\"\n",
        Address::repeat_byte(0x11),
        MODULE
    ))
    .unwrap();
    cfg.deploy_block = deploy_block;
    cfg
}

/// An endpoint that reads past state: the module has code from
/// [`DEPLOYED_AT`] on.
fn honest() -> Stub {
    let st = rpc::state(HEAD, 0x01);
    {
        let mut g = st.lock().unwrap();
        g.chain_id = 999;
        g.code_from = Some((MODULE, DEPLOYED_AT));
    }
    st
}

/// HyperEVM's free connection: the code it has now, at any block asked.
fn ignores_block_number() -> Stub {
    let st = rpc::state(HEAD, 0x01);
    {
        let mut g = st.lock().unwrap();
        g.chain_id = 999;
        g.fake_contract = Some(MODULE);
    }
    st
}

async fn urls(stubs: &[Stub]) -> Vec<String> {
    let mut out = Vec::new();
    for s in stubs {
        out.push(rpc::serve(s.clone()).await);
    }
    out
}

/// Block 0 from an endpoint that answers every block with today's code is
/// that endpoint not reading past state, never a deploy block.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_endpoint_that_ignores_the_block_number_establishes_no_deploy_block() {
    let urls = urls(&[ignores_block_number()]).await;
    let p = crate::chain::provider_from_endpoints(&urls, "rpc_urls").unwrap();
    let err = find_deploy_block(&p, MODULE).await.unwrap_err().to_string();
    assert!(err.contains("historical get_code_at(0)"), "{err}");
    assert!(err.contains("historical state is unavailable"), "{err}");
}

/// Endpoint preference: with the free connection listed first or second,
/// each endpoint is searched on its own and the one that reads past state
/// gives the real block.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_endpoint_is_searched_on_its_own_in_either_order() {
    for order in [[true, false], [false, true]] {
        let stubs: Vec<Stub> = order
            .iter()
            .map(|free_first| {
                if *free_first {
                    ignores_block_number()
                } else {
                    honest()
                }
            })
            .collect();
        let urls = urls(&stubs).await;
        let hedged = crate::chain::provider_from_endpoints(&urls, "rpc_urls").unwrap();
        assert_eq!(
            find_deploy_block_each(&hedged, &urls, MODULE)
                .await
                .unwrap(),
            DEPLOYED_AT,
            "order {order:?}"
        );
    }
}

/// The live state: a checkpoint set from the earlier search (the cache says
/// a block far below the real one). The sync checks the deploy block on one
/// endpoint at a time, raises the start to it, and records both.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_checkpoint_below_the_deploy_block_is_raised_to_it() {
    let urls = urls(&[ignores_block_number(), honest()]).await;
    let provider = crate::chain::provider_from_endpoints(&urls, "rpc_urls").unwrap();
    let (_d, store) = temp_store();
    {
        let g = store.lock().unwrap();
        g.set_flag(&event_sync::deploy_cache_key("hl"), "3")
            .unwrap();
        g.set_checkpoint("hl", 449).unwrap();
    }
    sync_machine_with_endpoints(&provider, &urls, "hl", &hyperevm_cfg(None), &store, 1_000)
        .await
        .expect("syncs from the deploy block");
    let g = store.lock().unwrap();
    assert_eq!(
        last_sync_start(&g, "hl"),
        Some(DEPLOYED_AT),
        "read from the deploy block"
    );
    assert_eq!(g.checkpoint("hl").unwrap(), Some(HEAD));
    assert_eq!(checked_deploy_block(&g, "hl"), Some(DEPLOYED_AT));
    assert_eq!(
        event_sync::cached_deploy_block(&g, "hl"),
        Some(DEPLOYED_AT),
        "the cache every older reader uses is corrected too"
    );
    assert_eq!(
        g.get_flag(&deploy_raised_key("hl")).unwrap().as_deref(),
        Some("450->1000")
    );
    assert!(!history_start_unchecked(&g, "hl"));
}

/// A config `deploy_block` is the floor without asking the chain; a pinned
/// `0` is a placeholder, not a block.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pinned_deploy_block_raises_without_a_search_and_a_pinned_zero_is_none() {
    let free = ignores_block_number();
    let urls = urls(std::slice::from_ref(&free)).await;
    let provider = crate::chain::provider_from_endpoints(&urls, "rpc_urls").unwrap();
    let (_d, store) = temp_store();
    store.lock().unwrap().set_checkpoint("hl", 449).unwrap();
    sync_machine_with_endpoints(
        &provider,
        &urls,
        "hl",
        &hyperevm_cfg(Some(2_000)),
        &store,
        10_000,
    )
    .await
    .unwrap();
    assert_eq!(last_sync_start(&store.lock().unwrap(), "hl"), Some(2_000));

    let (_d, store) = temp_store();
    let err = sync_machine_with_endpoints(
        &provider,
        &urls,
        "hl",
        &hyperevm_cfg(Some(0)),
        &store,
        10_000,
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(err.contains("historical get_code_at(0)"), "{err}");
    assert_eq!(
        store.lock().unwrap().checkpoint("hl").unwrap(),
        None,
        "never a scan from 0"
    );
}

/// No endpoint reads past state: nothing moves, the sync reads on from
/// where it is, and `could not check` is recorded. Never a guessed block.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unreadable_deploy_block_leaves_the_start_and_says_could_not_check() {
    let urls = urls(&[ignores_block_number(), ignores_block_number()]).await;
    let provider = crate::chain::provider_from_endpoints(&urls, "rpc_urls").unwrap();
    let (_d, store) = temp_store();
    {
        let g = store.lock().unwrap();
        g.set_flag(&event_sync::deploy_cache_key("hl"), "3")
            .unwrap();
        g.set_checkpoint("hl", 449).unwrap();
    }
    sync_machine_with_endpoints(&provider, &urls, "hl", &hyperevm_cfg(None), &store, 1_000)
        .await
        .unwrap();
    let g = store.lock().unwrap();
    assert_eq!(last_sync_start(&g, "hl"), Some(450), "unchanged");
    assert_eq!(checked_deploy_block(&g, "hl"), None);
    assert!(g.get_flag(&deploy_raised_key("hl")).unwrap().is_none());
    assert!(history_start_unchecked(&g, "hl"));
}

/// A machine at its head is not searched: there is nothing below it to skip,
/// and no `could not check` for a healthy record.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_record_at_its_head_is_not_searched() {
    let free = ignores_block_number();
    let urls = urls(std::slice::from_ref(&free)).await;
    let provider = crate::chain::provider_from_endpoints(&urls, "rpc_urls").unwrap();
    let (_d, store) = temp_store();
    {
        let g = store.lock().unwrap();
        g.set_flag(&event_sync::deploy_cache_key("hl"), "3")
            .unwrap();
        g.set_checkpoint("hl", HEAD - 5).unwrap();
    }
    let before = free.lock().unwrap().requests;
    sync_machine_with_endpoints(&provider, &urls, "hl", &hyperevm_cfg(None), &store, 10)
        .await
        .unwrap();
    let g = store.lock().unwrap();
    assert!(!history_start_unchecked(&g, "hl"));
    assert_eq!(g.checkpoint("hl").unwrap(), Some(HEAD));
    // head + one log read only.
    assert!(free.lock().unwrap().requests - before <= 2);
}

/// add-network / quick setup: a new Safe's block records the module's own
/// deploy block when the receipt has none; a receipt's block is kept; a
/// module the setup approval has not created yet records none.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_safe_records_its_modules_deploy_block() {
    use crate::onboard::corridor::deploy_block_to_record;
    let budget = std::time::Duration::from_secs(10);
    let urls = urls(&[ignores_block_number(), honest()]).await;
    let hedged = crate::chain::provider_from_endpoints(&urls, "rpc_urls").unwrap();
    assert_eq!(
        deploy_block_to_record(None, false, Some(&hedged), &urls, MODULE, budget).await,
        Some(DEPLOYED_AT)
    );
    assert_eq!(
        deploy_block_to_record(Some(7), false, Some(&hedged), &urls, MODULE, budget).await,
        Some(7)
    );
    assert_eq!(
        deploy_block_to_record(None, true, Some(&hedged), &urls, MODULE, budget).await,
        None,
        "an already recorded Safe is not rewritten"
    );
    let not_created = Address::repeat_byte(0x77);
    assert_eq!(
        deploy_block_to_record(None, false, Some(&hedged), &urls, not_created, budget).await,
        None
    );
}

// ── a configured deploy_block checked against agreed sources ──

/// Live HyperEVM: the configured start 51448400 against the module's real
/// creation block 51444096.
const LIVE_CONFIGURED: u64 = 51_448_400;
const LIVE_CREATED: u64 = 51_444_096;
const LIVE_HEAD: u64 = 51_450_000;

/// An endpoint that reads past state, with the module created at `created`.
fn reads_history(created: u64) -> Stub {
    let st = rpc::state(LIVE_HEAD, 0x01);
    {
        let mut g = st.lock().unwrap();
        g.chain_id = 999;
        g.code_from = Some((MODULE, created));
    }
    st
}

fn live_head_ignores_block_number() -> Stub {
    let st = rpc::state(LIVE_HEAD, 0x01);
    {
        let mut g = st.lock().unwrap();
        g.chain_id = 999;
        g.fake_contract = Some(MODULE);
    }
    st
}

/// Too high is flagged and the scan reads from the lower value, also for a
/// record the too-high value already started (its start is lowered once).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_configured_start_above_the_agreed_creation_block_is_flagged_and_read_from_the_lower() {
    crate::onboard::reference_rpc::set_test_references(vec![]);
    for checkpoint in [None, Some(LIVE_CONFIGURED + 500)] {
        let urls = urls(&[reads_history(LIVE_CREATED), reads_history(LIVE_CREATED)]).await;
        let provider = crate::chain::provider_from_endpoints(&urls, "rpc_urls").unwrap();
        let (_d, store) = temp_store();
        if let Some(cp) = checkpoint {
            store.lock().unwrap().set_checkpoint("hl", cp).unwrap();
        }
        let cfg = hyperevm_cfg(Some(LIVE_CONFIGURED));
        sync_machine_with_endpoints(&provider, &urls, "hl", &cfg, &store, 10_000)
            .await
            .unwrap();
        {
            let g = store.lock().unwrap();
            assert_eq!(
                event_sync::agreed_deploy_block(&g, "hl", MODULE),
                Some(LIVE_CREATED)
            );
            assert_eq!(
                last_sync_start(&g, "hl"),
                Some(LIVE_CREATED),
                "read from the lower value ({checkpoint:?})"
            );
            assert_eq!(g.checkpoint("hl").unwrap(), Some(LIVE_HEAD));
            let flag = event_sync::deploy_block_mismatch(&g, "hl", &cfg).expect("flagged");
            assert_eq!(flag["configured"], LIVE_CONFIGURED);
            assert_eq!(flag["checked"], LIVE_CREATED);
            assert_eq!(flag["reading_from"], LIVE_CREATED);
            let note = flag["note"].as_str().unwrap();
            assert!(
                note.contains("later than the block its module was created at"),
                "{note}"
            );
        }
        // Once per pair: the next sync goes on from its checkpoint.
        sync_machine_with_endpoints(&provider, &urls, "hl", &cfg, &store, 10_000)
            .await
            .unwrap();
        assert_eq!(
            store
                .lock()
                .unwrap()
                .get_flag(&event_sync::deploy_lowered_key("hl"))
                .unwrap()
                .as_deref(),
            Some("51448400->51444096"),
            "a start above the agreed block is lowered once"
        );
        assert_eq!(
            store.lock().unwrap().checkpoint("hl").unwrap(),
            Some(LIVE_HEAD)
        );
    }
}

/// One source's historical eth_getCode is never enough: an endpoint that
/// answers today's code at old blocks (it lands its search elsewhere, or is
/// refused by the block-0 rule) leaves the creation block unknown. No flag,
/// and the configured value is kept.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_source_or_sources_that_disagree_flag_nothing_and_keep_the_configured_value() {
    crate::onboard::reference_rpc::set_test_references(vec![]);
    for (stubs, stored) in [
        (
            vec![
                live_head_ignores_block_number(),
                reads_history(LIVE_CREATED),
            ],
            "unknown:",
        ),
        (
            vec![reads_history(1_000_000), reads_history(LIVE_CREATED)],
            "disagree:51448400",
        ),
    ] {
        let urls = urls(&stubs).await;
        let provider = crate::chain::provider_from_endpoints(&urls, "rpc_urls").unwrap();
        let (_d, store) = temp_store();
        let cfg = hyperevm_cfg(Some(LIVE_CONFIGURED));
        sync_machine_with_endpoints(&provider, &urls, "hl", &cfg, &store, 10_000)
            .await
            .unwrap();
        let g = store.lock().unwrap();
        assert_eq!(event_sync::agreed_deploy_block(&g, "hl", MODULE), None);
        assert!(
            g.get_flag(&event_sync::deploy_agreed_key("hl", MODULE))
                .unwrap()
                .unwrap()
                .starts_with(stored)
        );
        assert_eq!(last_sync_start(&g, "hl"), Some(LIVE_CONFIGURED), "kept");
        assert!(event_sync::deploy_block_mismatch(&g, "hl", &cfg).is_none());
    }
}

/// A single configured endpoint and no other source: nothing is asked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_single_source_is_not_searched() {
    crate::onboard::reference_rpc::set_test_references(vec![]);
    let urls = urls(&[reads_history(LIVE_CREATED)]).await;
    let provider = crate::chain::provider_from_endpoints(&urls, "rpc_urls").unwrap();
    let (_d, store) = temp_store();
    sync_machine_with_endpoints(
        &provider,
        &urls,
        "hl",
        &hyperevm_cfg(Some(LIVE_CONFIGURED)),
        &store,
        10_000,
    )
    .await
    .unwrap();
    let g = store.lock().unwrap();
    assert!(
        g.get_flag(&event_sync::deploy_agreed_key("hl", MODULE))
            .unwrap()
            .is_none()
    );
    assert_eq!(last_sync_start(&g, "hl"), Some(LIVE_CONFIGURED));
}
