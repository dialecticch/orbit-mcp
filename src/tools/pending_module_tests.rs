//! A Safe whose module is still in the owner's setup batch has no module code
//! until the owner executes that batch. The owner page's reads answer "not yet"
//! and never fail; a module recorded any other way with no code still fails
//! loudly.
use crate::onboard::quick_setup::{
    QuickSetupState, Receipt, Store, module_in_owner_batch, module_in_owner_batch_receipt,
    module_pending_in_owner_batch,
};
use crate::tools::{EmptyArgs, GetPortfolioArgs, Service};
use alloy::primitives::Address;
use alloy::providers::{ProviderBuilder, mock::Asserter};
use rmcp::handler::server::wrapper::Parameters;

const PENDING_SAFE: Address = Address::repeat_byte(0x5a);
const PENDING_MODULE: Address = Address::repeat_byte(0x41);
const DEPLOYED_SAFE: Address = Address::repeat_byte(0x5b);
const DEPLOYED_MODULE: Address = Address::repeat_byte(0x42);

/// The receipt quick setup writes for a module the owner batch creates
/// (`runner.rs`), on `base`.
fn record_pending(dir: &std::path::Path) {
    Store::new(dir.join("quick-setup"))
        .put(&module_in_owner_batch_receipt(
            "base",
            PENDING_MODULE,
            Some(100),
        ))
        .unwrap();
}

/// A module recorded as deployed the ordinary way (no owner-batch mark), on
/// `mainnet`.
fn record_deployed(dir: &std::path::Path) {
    Store::new(dir.join("quick-setup"))
        .put(&Receipt {
            state: QuickSetupState::ModuleDeployed,
            chain: "mainnet".into(),
            predicted: Some(DEPLOYED_MODULE),
            actual: Some(DEPLOYED_MODULE),
            detail: Default::default(),
            expected_owners: None,
            inputs: None,
        })
        .unwrap();
}

async fn service(dir: &std::path::Path) -> Service {
    let mut settings: crate::settings::Settings = toml::from_str(&format!(
        "[mcp]\nposition_index_db = {:?}\naudit_log = {:?}\n\
         [rpc_urls]\nbase = \"http://127.0.0.1:1\"\nmainnet = \"http://127.0.0.1:1\"\n\
         [safes.qwen]\nchain = \"base\"\nsafe = \"{PENDING_SAFE:?}\"\nmodule = \"{PENDING_MODULE:?}\"\n\
         [safes.older]\nchain = \"mainnet\"\nsafe = \"{DEPLOYED_SAFE:?}\"\nmodule = \"{DEPLOYED_MODULE:?}\"\n",
        dir.join("t.db"),
        dir.join("audit.jsonl")
    ))
    .unwrap();
    settings.state_dir = Some(dir.to_path_buf());
    settings.owner.token_file = dir.join("owner-token");
    settings.config_path = Some(dir.join("config.toml"));
    Service::new(settings).await.unwrap()
}

const FALSE: &str = "0x0000000000000000000000000000000000000000000000000000000000000000";
const TRUE: &str = "0x0000000000000000000000000000000000000000000000000000000000000001";

/// Before the owner batch runs: the Safe has not enabled the module
/// (`isModuleEnabled` false) and there is no code there (`eth_getCode` "0x").
fn not_enabled_no_code() -> Asserter {
    let a = Asserter::new();
    a.push_success(&FALSE);
    a.push_success(&"0x");
    a
}

fn mocked(a: Asserter) -> impl alloy::providers::Provider<alloy::network::Ethereum> {
    ProviderBuilder::new().connect_mocked_client(a)
}

#[test]
fn only_a_module_recorded_in_the_owner_batch_counts() {
    let dir = tempfile::tempdir().unwrap();
    assert!(!module_in_owner_batch(dir.path(), "base", PENDING_MODULE));
    record_pending(dir.path());
    record_deployed(dir.path());
    assert!(module_in_owner_batch(dir.path(), "base", PENDING_MODULE));
    // Another address on the same chain, or a module deployed the ordinary
    // way, is not pending.
    assert!(!module_in_owner_batch(dir.path(), "base", DEPLOYED_MODULE));
    assert!(!module_in_owner_batch(
        dir.path(),
        "mainnet",
        DEPLOYED_MODULE
    ));
}

#[tokio::test]
async fn pending_needs_a_disabled_module_and_a_code_read_that_found_nothing() {
    let dir = tempfile::tempdir().unwrap();
    record_pending(dir.path());
    record_deployed(dir.path());
    let pending = |a: Asserter, chain: &'static str, module: Address| {
        let dir = dir.path().to_path_buf();
        async move {
            module_pending_in_owner_batch(&mocked(a), &dir, chain, PENDING_SAFE, module, None).await
        }
    };
    assert!(pending(not_enabled_no_code(), "base", PENDING_MODULE).await);
    // After the owner executes the batch the module has code: runs as today.
    let a = Asserter::new();
    a.push_success(&FALSE);
    a.push_success(&"0x6080");
    assert!(!pending(a, "base", PENDING_MODULE).await);
    // A code read that failed settles nothing.
    let a = Asserter::new();
    a.push_success(&FALSE);
    a.push_failure_msg("boom");
    assert!(!pending(a, "base", PENDING_MODULE).await);
    // The Safe enabled the module (the batch ran) but there is no code there: a
    // wrong recorded address, a real fault, never pending.
    let a = Asserter::new();
    a.push_success(&TRUE);
    a.push_success(&"0x");
    assert!(!pending(a, "base", PENDING_MODULE).await);
    // An enablement read that failed settles nothing.
    let a = Asserter::new();
    a.push_failure_msg("boom");
    assert!(!pending(a, "base", PENDING_MODULE).await);
    // A module recorded as deployed with no code is never "pending".
    assert!(!pending(not_enabled_no_code(), "mainnet", DEPLOYED_MODULE).await);
}

/// list_safes answers with the Safe, its module marked as not created yet, and
/// no error; a module recorded as deployed is not marked.
#[tokio::test]
async fn list_safes_answers_with_the_pending_module_marked() {
    let dir = tempfile::tempdir().unwrap();
    record_pending(dir.path());
    record_deployed(dir.path());
    let svc = service(dir.path()).await;
    let r = svc.list_safes(Parameters(EmptyArgs {})).await.unwrap();
    let text = &r.content[0].as_text().unwrap().text;
    let rows: Vec<serde_json::Value> = serde_json::from_str(text).unwrap();
    let row = |name: &str| rows.iter().find(|r| r["name"] == name).unwrap().clone();
    let qwen = row("qwen");
    assert_eq!(qwen["module"], format!("{PENDING_MODULE:?}"), "{qwen}");
    assert_eq!(qwen["module_pending_in_owner_batch"], true, "{qwen}");
    assert_eq!(row("older")["module_pending_in_owner_batch"], false);
    // Once Orbit has read the module (its deploy block found), it is no
    // longer marked.
    svc.inner
        .indexer
        .lock()
        .unwrap()
        .set_flag("deploy_block:qwen", "120")
        .unwrap();
    let r = svc.list_safes(Parameters(EmptyArgs {})).await.unwrap();
    let rows: Vec<serde_json::Value> =
        serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap();
    let qwen = rows.iter().find(|r| r["name"] == "qwen").unwrap();
    assert_eq!(qwen["module_pending_in_owner_batch"], false, "{qwen}");
}

/// The reviewed setup batch's status (the owner page's review route, read on
/// reload) answers operator_active=false for a module still in that batch
/// instead of failing; a module recorded as deployed with no code still
/// fails, and a module with code reads as today.
#[cfg(feature = "write")]
#[tokio::test]
async fn reviewed_batch_operator_check_answers_not_yet_for_a_pending_module() {
    use crate::tools::finalize_setup::operator_active_at;
    let dir = tempfile::tempdir().unwrap();
    record_pending(dir.path());
    record_deployed(dir.path());
    let operator = Address::repeat_byte(0x0b);
    let check = |a: Asserter, chain: &'static str, module: Address, batch_pending: bool| {
        let dir = dir.path().to_path_buf();
        async move {
            operator_active_at(
                &mocked(a),
                &dir,
                chain,
                PENDING_SAFE,
                module,
                operator,
                200,
                batch_pending,
            )
            .await
        }
    };
    // isOperator against no code: the call answers empty bytes, which do
    // not decode; then the Safe has not enabled it and there is no code.
    let a = Asserter::new();
    a.push_success(&"0x");
    a.push_success(&FALSE);
    a.push_success(&"0x");
    assert!(!check(a, "base", PENDING_MODULE, true).await.unwrap());
    // Negative: a module recorded as deployed (not in the owner batch) with
    // no code fails loudly, as before.
    let a = Asserter::new();
    a.push_success(&"0x");
    assert!(check(a, "mainnet", DEPLOYED_MODULE, true).await.is_err());
    // A pending module whose code read fails also fails.
    let a = Asserter::new();
    a.push_success(&"0x");
    a.push_success(&FALSE);
    a.push_failure_msg("boom");
    assert!(check(a, "base", PENDING_MODULE, true).await.is_err());
    // With code (after execution) the answer is the module's own.
    let a = Asserter::new();
    a.push_success(&TRUE);
    assert!(check(a, "base", PENDING_MODULE, false).await.unwrap());
}

/// Right after the owner executed the batch, a lagging endpoint at `at` still
/// sees no module (not enabled, no code). The batch has run (the Safe's nonce
/// advanced), so this is the earlier retryable failure, never
/// operator_active=false (which would read "executed, but its required current
/// state is not present").
#[cfg(feature = "write")]
#[tokio::test]
async fn a_lagging_read_after_execution_is_retryable_not_a_missing_state() {
    use crate::tools::finalize_setup::operator_active_at;
    let dir = tempfile::tempdir().unwrap();
    record_pending(dir.path());
    let a = Asserter::new();
    a.push_success(&"0x");
    a.push_success(&FALSE);
    a.push_success(&"0x");
    let answer = operator_active_at(
        &mocked(a),
        dir.path(),
        "base",
        PENDING_SAFE,
        PENDING_MODULE,
        Address::repeat_byte(0x0b),
        200,
        false,
    )
    .await;
    assert!(answer.is_err(), "{answer:?}");
}

/// The owner rejected the setup batch in the Safe app (another transaction took
/// its nonce, or it ran and reverted). The module that batch would have created
/// never exists, so the review's operator check answers "not yet" instead of
/// failing: the status read answers, and the page can offer "Prepare again".
/// Only a batch still pending, or one proven never to have run or to have
/// reverted, counts; an executed batch or an unknown outcome keeps the loud
/// failure.
#[cfg(feature = "write")]
#[test]
fn a_rejected_setup_batch_never_created_its_module() {
    use crate::tools::finalize_setup::{Observed, batch_left_module_uncreated};
    assert!(batch_left_module_uncreated(&Observed::Pending));
    assert!(batch_left_module_uncreated(&Observed::NeverRan));
    assert!(!batch_left_module_uncreated(&Observed::Unknown {
        why: "x".into(),
        detail: None
    }));
}

/// With the batch rejected, the module check answers not-yet (the same chain
/// answers as before execution: no code, not enabled).
#[cfg(feature = "write")]
#[tokio::test]
async fn a_rejected_setup_batch_reads_operator_not_yet() {
    use crate::tools::finalize_setup::{Observed, batch_left_module_uncreated, operator_active_at};
    let dir = tempfile::tempdir().unwrap();
    record_pending(dir.path());
    let a = Asserter::new();
    a.push_success(&"0x");
    a.push_success(&FALSE);
    a.push_success(&"0x");
    let answer = operator_active_at(
        &mocked(a),
        dir.path(),
        "base",
        PENDING_SAFE,
        PENDING_MODULE,
        Address::repeat_byte(0x0b),
        200,
        batch_left_module_uncreated(&Observed::NeverRan),
    )
    .await;
    assert!(!answer.unwrap());
}

/// The batch ran and the Safe enabled the recorded module, but no code is there
/// (a wrong recorded address): the review check fails loudly.
#[cfg(feature = "write")]
#[tokio::test]
async fn an_enabled_module_with_no_code_fails_the_review_check() {
    use crate::tools::finalize_setup::operator_active_at;
    let dir = tempfile::tempdir().unwrap();
    record_pending(dir.path());
    let a = Asserter::new();
    a.push_success(&"0x");
    a.push_success(&TRUE);
    a.push_success(&"0x");
    let answer = operator_active_at(
        &mocked(a),
        dir.path(),
        "base",
        PENDING_SAFE,
        PENDING_MODULE,
        Address::repeat_byte(0x0b),
        200,
        true,
    )
    .await;
    assert!(answer.is_err(), "{answer:?}");
}

const NO_CODE_FAILURE: &str = "Portfolio token inventory could not be synchronized: rpc: no code at \
     0x4141414141414141414141414141414141414141 at head block 100 — deploy-block \
     auto-discovery could not complete. Verify the configured chain and module \
     address; the RPC returned no module code at the current head.";

/// One failed background reading of `machine` with the chain answering `a`;
/// the chains whose network is then paused (health_check's blocking
/// network_check rows).
async fn paused_after_failed_reading(
    a: Asserter,
    machine: &str,
    seen_before: bool,
) -> Vec<serde_json::Value> {
    let dir = tempfile::tempdir().unwrap();
    record_pending(dir.path());
    record_deployed(dir.path());
    let svc = service(dir.path()).await;
    if seen_before {
        svc.inner
            .indexer
            .lock()
            .unwrap()
            .set_flag(&format!("deploy_block:{machine}"), "120")
            .unwrap();
    }
    let settings = svc.settings();
    crate::portfolio::poller::record_failed_reading(
        &mocked(a),
        dir.path(),
        &svc.inner.indexer,
        machine,
        &settings.machines[machine],
        &crate::onboard::reference_rpc::SpotOutcome::Agreed,
        NO_CODE_FAILURE,
    )
    .await;
    crate::tools::setup_tools::network_pause_report(&settings)
}

/// The background reading of a Safe whose module is in the owner batch fails on
/// "no code at <module>"; nothing is recorded for it, so health_check does not
/// list it as blocking. The same failure for a module recorded as deployed
/// still pauses and blocks.
#[tokio::test]
async fn a_failed_reading_of_a_pending_module_pauses_nothing() {
    let blocking = paused_after_failed_reading(not_enabled_no_code(), "qwen", false).await;
    assert!(blocking.is_empty(), "{blocking:?}");
    // Negative: the module recorded as deployed, no code there: still a
    // blocking entry naming the failed read.
    let blocking = paused_after_failed_reading(not_enabled_no_code(), "older", false).await;
    assert_eq!(blocking.len(), 1, "{blocking:?}");
    assert_eq!(blocking[0]["status"], "blocking");
    assert_eq!(blocking[0]["chain"], "mainnet");
}

const NO_MODULE_FAILURE: &str =
    "rpc: no code at 0x0000000000000000000000000000000000000000 at head block 100";

/// `qwen` as a Safe connected without Orbit's module, and what its failed reading leaves behind.
async fn after_failed_reading_without_a_module(
    dir: &std::path::Path,
    svc: &Service,
    deploy_block: Option<u64>,
) -> Vec<serde_json::Value> {
    let settings = svc.settings();
    let mut cfg = settings.machines["qwen"].clone();
    cfg.module = Address::ZERO;
    cfg.deploy_block = deploy_block;
    crate::portfolio::poller::record_failed_reading(
        &mocked(Asserter::new()),
        dir,
        &svc.inner.indexer,
        "qwen",
        &cfg,
        &crate::onboard::reference_rpc::SpotOutcome::Agreed,
        NO_MODULE_FAILURE,
    )
    .await;
    crate::tools::setup_tools::network_pause_report(&settings)
}

/// The gate every live send takes, closes included, for a working Safe on `base` beside `qwen`.
async fn the_working_safes_send(dir: &std::path::Path) -> crate::Result<Option<String>> {
    crate::onboard::reference_rpc::confirm_unless_checked_clearing(
        dir,
        "base",
        None,
        DEPLOYED_SAFE,
        DEPLOYED_MODULE,
        None,
        &[PENDING_SAFE, DEPLOYED_SAFE],
        Default::default(),
        true,
        false,
    )
    .await
}

/// A Safe that was never set up has no module to read: its failed reading is recorded nowhere, and
/// a close on the working Safe of the same network passes the gate.
#[tokio::test]
async fn a_safe_never_set_up_does_not_hold_the_working_one() {
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path()).await;
    let paused = after_failed_reading_without_a_module(dir.path(), &svc, None).await;
    assert!(paused.is_empty(), "{paused:?}");
    the_working_safes_send(dir.path()).await.unwrap();

    // health_check says so, for that Safe only. No simulator: starting one without a network
    // blocks this test's only thread.
    {
        let mut settings = svc.inner.settings.write().unwrap();
        settings.fork.probe = "off".into();
        settings.machines.get_mut("qwen").unwrap().module = Address::ZERO;
    }
    let health = svc
        .health_check(Parameters(crate::tools::HealthCheckArgs::default()))
        .await
        .unwrap();
    let health: serde_json::Value =
        serde_json::from_str(&health.content[0].as_text().unwrap().text).unwrap();
    let rows = health["machines"].as_array().unwrap();
    let row = |name: &str| rows.iter().find(|r| r["name"] == name).unwrap();
    assert_eq!(
        row("qwen")["never_set_up"],
        crate::portfolio::poller::NEVER_SET_UP,
        "{health}"
    );
    assert!(row("older")["never_set_up"].is_null(), "{health}");
}

/// A difference the check finds on a Safe that was never set up is about the connection: it stops
/// every Safe of the network, and the failed reading that follows doesn't cover it up.
#[tokio::test]
async fn a_real_disagreement_on_a_safe_never_set_up_stops_every_safe() {
    use crate::onboard::reference_rpc as rr;
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path()).await;
    rr::record_outcome(
        dir.path(),
        "base",
        PENDING_SAFE,
        &rr::SpotOutcome::Diverged("the owners differ".into()),
    );
    let paused = after_failed_reading_without_a_module(dir.path(), &svc, None).await;
    assert_eq!(paused.len(), 1, "{paused:?}");
    let e = the_working_safes_send(dir.path()).await.unwrap_err();
    assert!(
        matches!(
            &e,
            crate::Error::NetworkPaused {
                failed_read: None,
                ..
            }
        ),
        "{e:?}"
    );
}

/// A wallet that was set up and names no module now, or that may have been, stays strict: any one
/// of its records is enough, and so is one that can't be read.
#[tokio::test]
async fn a_wallet_that_was_set_up_stays_strict_when_its_module_is_gone() {
    type Before = fn(&std::path::Path, &Service);
    let cases: [(&str, Before, Option<u64>); 6] = [
        ("a start block in the config", |_, _| {}, Some(7)),
        (
            "a saved start block",
            |_, svc| {
                let store = svc.inner.indexer.lock().unwrap();
                store.set_flag("deploy_block:qwen", "120").unwrap();
            },
            None,
        ),
        (
            "a checked start block",
            |_, svc| {
                let store = svc.inner.indexer.lock().unwrap();
                store.set_flag("deploy_block_checked:qwen", "120").unwrap();
            },
            None,
        ),
        (
            "a saved reading",
            |_, svc| {
                let store = svc.inner.indexer.lock().unwrap();
                store.insert_snapshot(&reading()).unwrap();
            },
            None,
        ),
        ("a setup record", |dir, _| record_module_of(dir), None),
        (
            "a setup record that can't be read",
            |dir, _| {
                record_module_of(dir);
                std::fs::write(module_record(dir), "{").unwrap();
            },
            None,
        ),
    ];
    for (what, before, deploy_block) in cases {
        let dir = tempfile::tempdir().unwrap();
        let svc = service(dir.path()).await;
        before(dir.path(), &svc);
        let paused = after_failed_reading_without_a_module(dir.path(), &svc, deploy_block).await;
        assert_eq!(paused.len(), 1, "{what}: {paused:?}");
        assert!(
            the_working_safes_send(dir.path()).await.is_err(),
            "{what}: the working Safe waits, as before"
        );
    }
    // Another Safe's module record on this network says nothing about this one.
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path()).await;
    let mut other = module_in_owner_batch_receipt("base", DEPLOYED_MODULE, Some(100));
    other.detail.insert(
        crate::onboard::quick_setup::MODULE_SAFE_KEY.into(),
        format!("{DEPLOYED_SAFE:?}"),
    );
    Store::new(dir.path().join("quick-setup"))
        .put(&other)
        .unwrap();
    let paused = after_failed_reading_without_a_module(dir.path(), &svc, None).await;
    assert!(paused.is_empty(), "{paused:?}");
}

fn reading() -> crate::indexer::SnapshotRow {
    crate::indexer::SnapshotRow {
        machine: "qwen".into(),
        block: 1,
        ts_unix: 1,
        nav: "0".into(),
        nav_currency: "USDC".into(),
        positions_json: "[]".into(),
        balances_json: "[]".into(),
        guardrails_json: "{}".into(),
        warnings_json: "[]".into(),
        nav_decimals: Some(6),
    }
}

fn module_record(dir: &std::path::Path) -> std::path::PathBuf {
    Store::new(dir.join("quick-setup")).path_for("base", QuickSetupState::ModuleDeployed)
}

fn record_module_of(dir: &std::path::Path) {
    let mut receipt = module_in_owner_batch_receipt("base", PENDING_MODULE, Some(100));
    receipt.detail.insert(
        crate::onboard::quick_setup::MODULE_SAFE_KEY.into(),
        format!("{PENDING_SAFE:?}"),
    );
    Store::new(dir.join("quick-setup")).put(&receipt).unwrap();
}

/// A module Orbit has read before is never pending again, and one the Safe has
/// enabled with no code there (a wrong recorded address after the batch ran) is
/// a real fault: both still pause.
#[tokio::test]
async fn a_module_seen_before_or_enabled_without_code_still_pauses() {
    let blocking = paused_after_failed_reading(not_enabled_no_code(), "qwen", true).await;
    assert_eq!(blocking.len(), 1, "{blocking:?}");
    assert_eq!(blocking[0]["chain"], "base");
    let a = Asserter::new();
    a.push_success(&TRUE);
    a.push_success(&"0x");
    let blocking = paused_after_failed_reading(a, "qwen", false).await;
    assert_eq!(blocking.len(), 1, "{blocking:?}");
    assert_eq!(blocking[0]["chain"], "base");
}

/// Before the owner's setup batch runs, a module still in the owner batch has
/// no operator yet: the setup status answers "not yet" instead of reporting the
/// whole setup as unreadable, the same rule as the review's
/// `operator_active_at`.
#[tokio::test]
async fn the_status_reads_no_operator_yet_on_a_module_in_the_owner_batch() {
    use crate::onboard::quick_setup::operator_now_or_not_yet;
    let dir = tempfile::tempdir().unwrap();
    record_pending(dir.path());
    let a = Asserter::new();
    a.push_success(&"0x");
    a.push_success(&FALSE);
    a.push_success(&"0x");
    let answer = operator_now_or_not_yet(
        &mocked(a),
        dir.path(),
        "base",
        PENDING_SAFE,
        PENDING_MODULE,
        Address::repeat_byte(0x0b),
    )
    .await;
    assert!(!answer.unwrap());
    // A module recorded any other way keeps the failed read: unread, never "no".
    let other = tempfile::tempdir().unwrap();
    record_deployed(other.path());
    let a = Asserter::new();
    a.push_success(&"0x");
    a.push_success(&FALSE);
    a.push_success(&"0x");
    let answer = operator_now_or_not_yet(
        &mocked(a),
        other.path(),
        "mainnet",
        DEPLOYED_SAFE,
        DEPLOYED_MODULE,
        Address::repeat_byte(0x0b),
    )
    .await;
    assert!(answer.is_err());
}

/// list_safes says a wallet is not set up only after its own list of modules was read and none
/// was there: a wallet set up on another computer has no module and no records here either.
#[tokio::test]
async fn list_safes_says_which_wallet_is_not_set_up() {
    let old_safe = Address::repeat_byte(0x77);
    let dir = tempfile::tempdir().unwrap();
    // Only on the other network: one here that names no Safe would count as this wallet's.
    record_deployed(dir.path());
    let mut settings = service(dir.path()).await.settings();
    let mut old = settings.machines["qwen"].clone();
    old.safe = old_safe;
    old.module = Address::ZERO;
    let mut placeholder = old.clone();
    placeholder.safe = Address::ZERO;
    settings.machines.insert("old-wallet".into(), old);
    settings.machines.insert("placeholder".into(), placeholder);
    let svc = Service::new(settings).await.unwrap();
    let said = || {
        [true, false].map(|for_agent| {
            let rows = serde_json::to_value(svc.safe_list(for_agent)).unwrap();
            let rows = rows.as_array().unwrap().iter();
            rows.filter(|r| r.get("not_set_up").is_some())
                .map(|r| r["name"].as_str().unwrap().to_string())
                .collect::<Vec<_>>()
        })
    };
    let found = |fact: Option<(&str, Address)>| {
        for name in ["qwen", "older", "old-wallet", "placeholder"] {
            let mut statuses = svc.inner.poll_status.lock().unwrap();
            statuses.entry(name.into()).or_default().no_module = fact.map(|(c, s)| (c.into(), s));
        }
    };
    let nobody: [Vec<String>; 2] = Default::default();
    // Not read yet, or the reading failed.
    assert_eq!(said(), nobody);
    found(None);
    assert_eq!(said(), nobody);
    // Read for another wallet that had this name, or on another network.
    found(Some(("base", Address::repeat_byte(0x78))));
    assert_eq!(said(), nobody);
    found(Some(("mainnet", old_safe)));
    assert_eq!(said(), nobody);
    found(Some(("base", old_safe)));
    assert_eq!(said(), [["old-wallet"], ["old-wallet"]]);
    // A setup record that can't be read: whose module it names isn't known.
    let records = std::fs::read_dir(dir.path().join("quick-setup")).unwrap();
    for record in records {
        let file = record
            .unwrap()
            .path()
            .join(format!("{}.json", QuickSetupState::ModuleDeployed.label()));
        assert!(file.exists());
        std::fs::write(file, "{").unwrap();
    }
    assert_eq!(said(), nobody);
}

/// In the whole portfolio such a wallet is named beside the total. Before Orbit has read that it
/// isn't set up, it is a failed read, and the total says so.
#[tokio::test]
async fn the_total_names_a_wallet_that_is_not_set_up_instead_of_failing() {
    let old_safe = Address::repeat_byte(0x77);
    let dir = tempfile::tempdir().unwrap();
    let mut settings = service(dir.path()).await.settings();
    let mut old = settings.machines["qwen"].clone();
    (old.safe, old.module) = (old_safe, Address::ZERO);
    let chain = old.chain.clone();
    settings.machines = [("old-wallet".to_string(), old)].into();
    let svc = Service::new(settings).await.unwrap();
    let read = || async {
        let args = GetPortfolioArgs {
            machine: Some("*".into()),
            fresh: false,
            tokens: None,
            saved_only: true,
            detail: None,
        };
        let limit = std::time::Duration::from_secs(10);
        let out = svc.get_portfolio_within(args, limit).await.unwrap();
        let rmcp::model::RawContent::Text(t) = &out.content[0].raw else {
            panic!("expected text")
        };
        serde_json::from_str::<serde_json::Value>(&t.text).unwrap()
    };
    let v = read().await;
    assert!(v["global"].get("left_out").is_none(), "{v}");
    assert!(v["safes"][0]["error"].is_string(), "{v}");

    use crate::portfolio::left_out::{Holds, Look, NO_TOTAL};
    let known = |look: Option<(Address, Holds)>| {
        let mut statuses = svc.inner.poll_status.lock().unwrap();
        let status = statuses.entry("old-wallet".into()).or_default();
        status.no_module = Some((chain.clone(), old_safe));
        status.left_out_look = look.map(|(safe, holds)| Look {
            chain: chain.clone(),
            safe,
            at: 1,
            holds,
        });
    };
    // Not looked at yet, or looked at when the name stood for another wallet.
    let other = Address::repeat_byte(0x78);
    for (look, holds) in [
        (None, "unknown"),
        (Some((other, Holds::NothingFound)), "unknown"),
        (Some((old_safe, Holds::Something)), "something"),
        (Some((old_safe, Holds::NothingFound)), "nothing_found"),
    ] {
        known(look);
        let v = read().await;
        let global = &v["global"];
        assert_eq!(
            global["left_out"],
            serde_json::json!([{"safe": "old-wallet", "display_name": null,
                "address": format!("{old_safe:#x}"), "chain": chain,
                "reason": "not_set_up", "holds": holds}]),
            "{v}"
        );
        assert_eq!(v["safes"], serde_json::json!([]), "{v}");
        // The only wallet is left out: no figure, and the reason, never zero.
        assert_eq!(global["nav"]["amount"], "unverifiable", "{v}");
        assert_eq!(global["value_note"], NO_TOTAL, "{v}");
        assert!(global["sleeves"].is_null(), "{v}");
        let summary = global["summary"].as_array().unwrap();
        assert_eq!(summary[0], NO_TOTAL);
        assert!(!global["summary"].to_string().contains('$'), "{v}");
        let gap = holds != "nothing_found";
        assert_eq!(global["partial"] == true, gap, "{v}");
        assert_eq!(summary.len(), if gap { 2 } else { 1 }, "{v}");
        if gap {
            let said = summary[1].as_str().unwrap();
            assert!(said.starts_with("old-wallet isn't set up"), "{said}");
        }
    }
}

/// A transfer without a known outcome is said on the wallet's own row, whether it could be read
/// or not.
#[tokio::test]
async fn a_transfer_without_an_outcome_is_said_on_the_wallets_row() {
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path()).await;
    let row = |status: &str| crate::indexer::store::OperationRow {
        id: "sent".into(),
        machine: "qwen".into(),
        kind: "bridge".into(),
        status: status.into(),
        reason_code: None,
        reason: None,
        remediation: None,
        tx_hash: None,
        detail_json: match status {
            "pending" => "{".into(),
            _ => crate::bridges::transfer_check::sent_without_an_answer("mainnet", "base"),
        },
        created_unix: 1,
        updated_unix: 1,
    };
    let args = || GetPortfolioArgs {
        machine: Some("*".into()),
        fresh: false,
        tokens: None,
        saved_only: true,
        detail: None,
    };
    let sentence = |status: &str| match status {
        "send_unconfirmed" => "Orbit is still checking a transfer from or to qwen,",
        // Its record can't be read (below): nothing is said about a transfer.
        "pending" => "Orbit couldn't read all its records of transfers for qwen,",
        _ => "Orbit couldn't confirm what happened to a transfer from or to qwen,",
    };
    for (status, said) in [
        ("send_unconfirmed", serde_json::json!("checking")),
        ("manual_check_required", serde_json::json!("not_found")),
        ("pending", serde_json::json!("unknown")),
        ("executed", serde_json::Value::Null),
    ] {
        let _ = svc
            .inner
            .indexer
            .lock()
            .unwrap()
            .record_operation(&row(status));
        let limit = std::time::Duration::from_secs(10);
        let out = svc.get_portfolio_within(args(), limit).await.unwrap();
        let rmcp::model::RawContent::Text(t) = &out.content[0].raw else {
            panic!("expected text")
        };
        let v: serde_json::Value = serde_json::from_str(&t.text).unwrap();
        let rows = v["safes"].as_array().unwrap();
        let of = rows
            .iter()
            .find(|r| r["aliases"].as_array().unwrap().contains(&"qwen".into()));
        assert_eq!(of.unwrap()["transfer_check"], said, "{status}: {v}");
        // The total says so too, and isn't marked as partly read for it.
        let summary = v["global"]["summary"].as_array().unwrap();
        let lines = summary.iter().map(|l| l.as_str().unwrap());
        let lines: Vec<&str> = lines
            .filter(|l| l.contains("transfer") && l.contains("the total may be off"))
            .collect();
        assert_eq!(lines.len(), usize::from(!said.is_null()), "{v}");
        assert!(lines.iter().all(|l| l.starts_with(sentence(status))), "{v}");
        let again = lines.iter().any(|l| l.ends_with("Don't send it again."));
        let known = status == "send_unconfirmed" || status == "manual_check_required";
        assert_eq!(again, known, "{v}");
        assert!(v["global"].get("partial").is_none(), "{v}");
    }
}
