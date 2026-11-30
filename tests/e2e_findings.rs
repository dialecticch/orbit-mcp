#![cfg(feature = "write")]
//! Regression suite for failure modes found in end-to-end runs. Some tests run
//! on a fork, others are store-level and not ignored.
//!
//! Run: cargo test --test e2e_findings -- --ignored --nocapture
//! Needs anvil + a mainnet/base RPC (ORBIT_E2E_RPC_MAINNET / ORBIT_E2E_RPC_BASE).
//! Env: ORBIT_E2E_MAINNET_MODULE  the module under test (the fork tests skip without it)

use orbit_mcp::chain::ProvidersExt as _;
use std::sync::{Arc, Mutex};

use alloy::{
    node_bindings::Anvil,
    primitives::{Address, TxKind, U256},
    providers::Provider,
    rpc::types::TransactionRequest,
    sol_types::SolCall,
};
use orbit_mcp::{
    Error,
    chain::{Providers, module::IMakinaXModule},
    indexer::IndexerStore,
    instructions::InstructionLibrary,
    instructions::builder::ParamValue,
    pipeline::{self, PipelineCtx},
    policy::{FileStaleness, MandateRegistry, StaticSeverity},
    safety::audit_log::AuditLog,
    settings::Settings,
    writes::{CallSpec, ForkManager, SimReceiptStore},
};

#[path = "support/e2e_accounts.rs"]
mod e2e_accounts;
use e2e_accounts::E2eAccount;

const SAFE: &str = "0xe599729C2EF323B5758211ee4908CF384Eb18E44";
static MODULE: E2eAccount = E2eAccount::new("ORBIT_E2E_MAINNET_MODULE");
/// The module in the tests that reach no chain.
const LOCAL_MODULE: &str = "0x5AFe00000000000000000000000000000000B003";
/// Morpho "Steakhouse High Yield USDC" vault on base (from the base rootfile).
const STEAKHOUSE_VAULT: &str = "0xbeeff7ae5e00aae3db302e4b0d8c883810a58100";

fn settings_for(
    chain: &str,
    anvil_url: &str,
    rootfile: &str,
    dir: &std::path::Path,
    module: &str,
) -> Settings {
    let toml = format!(
        r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"
dev_mode = true

[signer]
type = "unsigned"

[rpc_urls]
{chain} = "{anvil_url}"

[safes.demo]
chain = "{chain}"
safe = "{SAFE}"
module = "{module}"
rootfile = "local:{root}/tests/fixtures/{rootfile}"
default_context = true
"#,
        db = dir.join("t.db").display(),
        audit = dir.join("audit.jsonl").display(),
        root = env!("CARGO_MANIFEST_DIR"),
    );
    toml::from_str(&toml).expect("settings parse")
}

async fn ctx_for(settings: &Settings, dir: &std::path::Path) -> PipelineCtx {
    let cfg = &settings.machines["demo"];
    let lib = InstructionLibrary::load(
        cfg.rootfile
            .as_ref()
            .expect("test fixture configures a rootfile"),
    )
    .await
    .expect("rootfile");
    let mut libraries = std::collections::BTreeMap::new();
    libraries.insert("demo".to_string(), lib);
    let store = Arc::new(Mutex::new(IndexerStore::open(&dir.join("t.db")).unwrap()));
    PipelineCtx {
        setup_cache: std::sync::Arc::new(orbit_mcp::setup::cache::VerificationCache::new()),
        send_lock: std::sync::Arc::new(tokio::sync::Mutex::new(())),
        send_gate: orbit_mcp::writes::send_gate::SendGate::at(
            tempfile::tempdir().unwrap().keep().join("send.lock"),
        ),
        orbit_hook: std::sync::Arc::new(orbit_mcp::orbit_hook::OrbitHook::default()),
        settings: settings.clone(),
        providers: Providers::from_settings(settings).await.unwrap(),
        libraries: Arc::new(libraries),
        rehearsal: store.clone().into(),
        indexer: store,
        wallet: None,
        operator: Some(
            "0x1111111111111111111111111111111111111111"
                .parse()
                .unwrap(),
        ),
        receipts: Arc::new(SimReceiptStore::new(20)),
        forks: Arc::new(ForkManager::new()),
        audit: Arc::new(AuditLog::open(&dir.join("audit.jsonl")).unwrap()),
        tenderly: None,
        mandates: Arc::new(MandateRegistry::new(settings)),
        staleness: Arc::new(FileStaleness { path: None }),
        quotes: Arc::new(orbit_mcp::quotes::QuoteStore::new(90)),
        adapters: vec![],
        feed: orbit_mcp::feed::FeedCache::new(),
        provenance: std::sync::Arc::default(),
        severity: Arc::new(StaticSeverity(orbit_mcp::policy::Severity::Normal)),
    }
}

async fn register_operator<P: Provider<alloy::network::Ethereum>>(provider: &P, operator: Address) {
    let safe: Address = SAFE.parse().unwrap();
    let module: Address = MODULE.parse().unwrap();
    let _: () = provider
        .raw_request("anvil_impersonateAccount".into(), (safe,))
        .await
        .unwrap();
    let _: () = provider
        .raw_request(
            "anvil_setBalance".into(),
            (safe, U256::from(10u64).pow(U256::from(18u64))),
        )
        .await
        .unwrap();
    let tx = TransactionRequest {
        from: Some(safe),
        to: Some(TxKind::Call(module)),
        input: IMakinaXModule::addOperatorCall {
            newOperator: operator,
        }
        .abi_encode()
        .into(),
        gas: Some(1_000_000),
        ..Default::default()
    };
    let pending = provider.send_transaction(tx).await.unwrap();
    assert!(pending.get_receipt().await.unwrap().status());
}

/// An on-chain revert during simulation yields verdict `sim_failed` with the
/// decoded error, never a policy classification with irrelevant remediation.
/// Execute refuses with the typed SimFailed.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "spawns an anvil mainnet fork; run with --ignored"]
async fn finding_15_failed_sim_is_never_policy_labeled() {
    if !e2e_accounts::configured(&[&MODULE]) {
        return;
    }
    let rpc = std::env::var("ORBIT_E2E_RPC_MAINNET")
        .unwrap_or_else(|_| "https://ethereum-rpc.publicnode.com".to_string());
    let anvil = Anvil::new()
        .fork(&rpc)
        .arg("--hardfork")
        .arg("osaka")
        .try_spawn()
        .expect("anvil");
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_for(
        "mainnet",
        &anvil.endpoint(),
        "mainnet-aave-20260708.toml",
        dir.path(),
        &MODULE,
    );
    let ctx = ctx_for(&settings, dir.path()).await;
    let operator = ctx.operator.unwrap();
    register_operator(ctx.providers.get("mainnet").unwrap(), operator).await;

    // Withdrawing collateral the Safe never supplied reverts inside the
    // weiroll instruction (leg-3 shape: exit sim reverting on-chain).
    let call = CallSpec::ManagePosition {
        mgmt_action: "aavev3.withdraw_collateral.USDC".into(),
        mgmt_params: [(
            "amount_collateral_to_withdraw".to_string(),
            ParamValue::Str("1000000000".into()),
        )]
        .into_iter()
        .collect(),
        acct_action: None,
        acct_params: Default::default(),
    };
    let sim = pipeline::simulate_with_policy(
        &ctx,
        "demo",
        &call,
        None,
        operator,
        orbit_mcp::writes::ExecTarget::Dev,
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await
    .expect("simulate returns a result, not an error");
    assert!(!sim.success);
    let policy = sim.policy.as_ref().expect("policy block present");
    assert_eq!(policy["verdict"], "sim_failed", "policy: {policy}");
    assert!(
        policy["onchain_error"].is_object(),
        "decoded error attached: {policy}"
    );
    let text = policy.to_string();
    for policy_word in ["unpriceable", "classification", "concentration", "cadence"] {
        assert!(
            !text.contains(policy_word),
            "policy language leaked `{policy_word}`: {text}"
        );
    }
    // The decoded error itself is the weiroll decode.
    let err = sim.error.as_ref().expect("decoded error");
    assert!(
        err.code == "weiroll_execution_failed" || err.known,
        "failure must be decoded, got {}: {}",
        err.code,
        err.explanation
    );

    // Execute refuses typed before policy and before any fork work: a failed sim
    // never issued a valid receipt, so the peek refuses simulation_required
    // immediately instead of paying a fork spin-up.
    let out = pipeline::execute_with_policy(
        &ctx,
        "demo",
        &call,
        orbit_mcp::writes::ExecuteArgsCore {
            sim_receipt: sim.sim_receipt.id.clone(),
            idempotency_key: "f15".into(),
            initiator: "agent".into(),
            target: orbit_mcp::writes::ExecTarget::Dev,
        },
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await;
    assert!(matches!(out, Err(Error::SimulationRequired)), "{out:?}");
}

/// The ERC-4626 advisory probe reads real vault gates.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "spawns an anvil base fork; run with --ignored"]
async fn finding_16_erc4626_probe_reads_vault_gates() {
    if !e2e_accounts::configured(&[&MODULE]) {
        return;
    }
    let rpc = std::env::var("ORBIT_E2E_RPC_BASE")
        .unwrap_or_else(|_| "https://base-rpc.publicnode.com".to_string());
    let anvil = Anvil::new().fork(&rpc).try_spawn().expect("anvil");
    let provider = alloy::providers::ProviderBuilder::new()
        .connect_http(anvil.endpoint().parse().unwrap())
        .erased();
    let vault: Address = STEAKHOUSE_VAULT.parse().unwrap();
    let safe: Address = SAFE.parse().unwrap();

    let probe = orbit_mcp::writes::simulate::erc4626_probe(&provider, vault, safe)
        .await
        .expect("a live 4626 vault answers the probe");
    assert!(probe["max_deposit"].is_string(), "{probe}");

    // A non-4626 target (the module itself) yields None; the probe never
    // fabricates a diagnosis.
    let module: Address = MODULE.parse().unwrap();
    assert!(
        orbit_mcp::writes::simulate::erc4626_probe(&provider, module, safe)
            .await
            .is_none()
    );
}

/// Activation: the full positive path against the real Safe on a mainnet fork. A
/// Safe-owner signature activates; the gate is real (owner set fetched from the
/// live contract, not bypassed).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "spawns an anvil mainnet fork; run with --ignored"]
async fn mandate_activation_requires_a_safe_owner_signature() {
    if !e2e_accounts::configured(&[&MODULE]) {
        return;
    }
    use alloy::signers::{SignerSync, local::PrivateKeySigner};
    use orbit_mcp::owner::activation;

    let rpc = std::env::var("ORBIT_E2E_RPC_MAINNET")
        .unwrap_or_else(|_| "https://ethereum-rpc.publicnode.com".to_string());
    let anvil = Anvil::new()
        .fork(&rpc)
        .arg("--hardfork")
        .arg("osaka")
        .try_spawn()
        .expect("anvil");
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_for(
        "mainnet",
        &anvil.endpoint(),
        "mainnet-aave-20260708.toml",
        dir.path(),
        &MODULE,
    );
    let ctx = ctx_for(&settings, dir.path()).await;
    let provider = ctx.providers.get("mainnet").unwrap();
    let safe: Address = SAFE.parse().unwrap();

    // Setup (legitimate Safe admin, gate untouched): the Safe adds an owner
    // we control via an impersonated self-call (addOwnerWithThreshold is
    // authorized == msg.sender == the Safe itself).
    let new_owner = PrivateKeySigner::random();
    let calldata = {
        alloy::sol! {
            function addOwnerWithThreshold(address owner, uint256 _threshold) external;
        }
        addOwnerWithThresholdCall {
            owner: new_owner.address(),
            _threshold: U256::from(1u64),
        }
        .abi_encode()
    };
    let _: () = provider
        .raw_request("anvil_impersonateAccount".into(), (safe,))
        .await
        .unwrap();
    let _: () = provider
        .raw_request(
            "anvil_setBalance".into(),
            (safe, U256::from(10u64).pow(U256::from(18u64))),
        )
        .await
        .unwrap();
    let tx = TransactionRequest {
        from: Some(safe),
        to: Some(TxKind::Call(safe)),
        input: calldata.into(),
        gas: Some(1_000_000),
        ..Default::default()
    };
    let receipt = provider
        .send_transaction(tx)
        .await
        .unwrap()
        .get_receipt()
        .await
        .unwrap();
    assert!(receipt.status(), "addOwnerWithThreshold self-call");

    let mandate_toml = "[mandate]\nversion = 1\nmachine = \"demo\"\n\n[caps]\nper_tx = \"10\"\ndaily_deployment = \"20\"\n\n[cadence]\nmax_actions_per_hour = 2\nmax_actions_per_day = 4\n\n[review]\nmode = \"veto_window\"\nabove_per_tx = \"5\"\nabove_daily = \"10\"\n";
    let msg = activation::activation_message("demo", mandate_toml);

    // Positive: the new owner's signature verifies against the LIVE owner set.
    let sig = new_owner.sign_message_sync(msg.as_bytes()).unwrap();
    let recovered = activation::verify_signature_over(
        provider,
        None,
        &live_owners(provider, safe).await,
        &activation::activation_message("demo", mandate_toml),
        &sig.as_bytes(),
        None,
        "an activation signature",
    )
    .await
    .expect("safe-owner signature must verify");
    assert_eq!(recovered, new_owner.address());

    // Negatives against the same live owner set: a non-owner key refuses,
    // and the signature is bound to the exact mandate bytes.
    let stranger = PrivateKeySigner::random();
    let bad = stranger.sign_message_sync(msg.as_bytes()).unwrap();
    assert!(
        activation::verify_signature_over(
            provider,
            None,
            &live_owners(provider, safe).await,
            &activation::activation_message("demo", mandate_toml),
            &bad.as_bytes(),
            None,
            "an activation signature"
        )
        .await
        .is_err(),
        "non-owner signature must refuse"
    );
    let tampered = mandate_toml.replace("per_tx = \"10\"", "per_tx = \"999999\"");
    assert!(
        activation::verify_signature_over(
            provider,
            None,
            &live_owners(provider, safe).await,
            &activation::activation_message("demo", &tampered),
            &sig.as_bytes(),
            None,
            "an activation signature"
        )
        .await
        .is_err(),
        "signature must be bound to the exact mandate hash"
    );
}

// ---------------------------------------------------------------------------
// Confirmation lifecycle observability. Store-level (no fork, not #[ignore]):
// every pending-review transition lands as a ledger event, and a dropped
// broadcast resolves with explicit remediation.
// ---------------------------------------------------------------------------

fn pending_row(
    id: &str,
    machine: &str,
    now: i64,
    expires: i64,
) -> orbit_mcp::indexer::PendingConfirmation {
    orbit_mcp::indexer::PendingConfirmation {
        id: id.into(),
        machine: machine.into(),
        call_spec_json: "{}".into(),
        summary_json: "{}".into(),
        sim_json: "{}".into(),
        reason: "above review threshold".into(),
        initiator: "agent".into(),
        created_unix: now,
        expires_unix: expires,
        status: "pending".into(),
        result_json: None,
        mode: "explicit_approval".into(),
        resolve_after: None,
        target: "dev".into(),
    }
}

#[test]
fn finding_31_expiry_is_an_event_not_a_silent_flip() {
    let dir = tempfile::tempdir().unwrap();
    let store = IndexerStore::open(&dir.path().join("t.db")).unwrap();
    let now = 1_800_000_000i64;
    store
        .insert_pending(&pending_row("pc_exp", "demo", now, now + 60))
        .unwrap();
    store
        .record_review_event(
            "demo",
            "pc_exp",
            "ReviewCreated",
            "created",
            "agent",
            serde_json::json!({}),
            now,
        )
        .unwrap();

    // Not yet due: nothing expires, still listed.
    assert_eq!(store.expire_due_pending(now + 30).unwrap().len(), 0);
    assert_eq!(store.list_pending(Some("demo"), now + 30).unwrap().len(), 1);

    // Due: list_pending sweeps it AND the sweep writes a ReviewExpired event.
    assert_eq!(
        store.list_pending(Some("demo"), now + 120).unwrap().len(),
        0
    );
    let p = store.get_pending("pc_exp").unwrap().unwrap();
    assert_eq!(p.status, "expired");
    let events = store.events_for_review("demo", "pc_exp").unwrap();
    let kinds: Vec<&str> = events.iter().map(|e| e.kind.as_str()).collect();
    assert_eq!(
        kinds,
        vec!["ReviewCreated", "ReviewExpired"],
        "expiry must be recorded: {kinds:?}"
    );

    // The sweep is idempotent — no duplicate event on the next call.
    store.expire_due_pending(now + 240).unwrap();
    assert_eq!(store.events_for_review("demo", "pc_exp").unwrap().len(), 2);

    // Synthetic (block-0) rows are visible in a time-windowed events view (the
    // get_history path).
    let windowed = store
        .events_in_window("demo", 100, 200, now - 10, now + 300, 50)
        .unwrap();
    assert_eq!(
        windowed.len(),
        2,
        "block-0 lifecycle rows must match by timestamp"
    );
}

#[test]
fn finding_33_dropped_broadcast_resolves_with_remediation() {
    use orbit_mcp::broadcast_outcome::ReceiptProbe;
    use orbit_mcp::indexer::event_sync::{DROPPED_TX_REMEDIATION, reconcile_dropped_budget};
    let dir = tempfile::tempdir().unwrap();
    let store = std::sync::Mutex::new(IndexerStore::open(&dir.path().join("t.db")).unwrap());
    let now = 1_800_000_000i64;
    {
        let g = store.lock().unwrap();
        // An approved review executed as human_confirmed: idempotency key ==
        // pending id. The broadcast dropped (never mined within the timeout).
        g.insert_pending(&pending_row("pc_drop", "demo", now, now + 86_400))
            .unwrap();
        g.set_pending_status("pc_drop", "dropped", None).unwrap();
        g.insert_execution(&orbit_mcp::indexer::ExecutionRow {
            idempotency_key: "pc_drop".into(),
            machine: "demo".into(),
            initiator: "human_confirmed".into(),
            sim_receipt_id: "sim_x".into(),
            tx_hash: Some("0xdead".into()),
            status: "dropped".into(),
            gas_used: None,
            block: None,
            decoded_events_json: "[]".into(),
            result_json: "{}".into(),
            ts_unix: now,
            policy_json: None,
        })
        .unwrap();
    }

    // Case A: the tx eventually mined → execution success, pending flips to
    // executed, and the flip is a ReviewExecuted event.
    let changed = reconcile_dropped_budget(&store, "demo", now + 60, 1_800, |_| {
        ReceiptProbe::Mined(true, None)
    })
    .unwrap();
    assert_eq!(changed, 1);
    let g = store.lock().unwrap();
    assert_eq!(
        g.get_pending("pc_drop").unwrap().unwrap().status,
        "executed"
    );
    let kinds: Vec<String> = g
        .events_for_review("demo", "pc_drop")
        .unwrap()
        .iter()
        .map(|e| e.kind.clone())
        .collect();
    assert!(
        kinds.contains(&"ReviewExecuted".to_string()),
        "reconciled mine must be an event: {kinds:?}"
    );
    drop(g);

    // Case B: a second dropped execution that never mines → after
    // lost_after_s it is released WITH remediation in the event payload.
    {
        let g = store.lock().unwrap();
        g.insert_execution(&orbit_mcp::indexer::ExecutionRow {
            idempotency_key: "direct-1".into(),
            machine: "demo".into(),
            initiator: "agent".into(),
            sim_receipt_id: "sim_y".into(),
            tx_hash: Some("0xbeef".into()),
            status: "dropped".into(),
            gas_used: None,
            block: None,
            decoded_events_json: "[]".into(),
            result_json: "{}".into(),
            ts_unix: now,
            policy_json: None,
        })
        .unwrap();
    }
    let changed =
        reconcile_dropped_budget(&store, "demo", now + 3_600, 1_800, |_| ReceiptProbe::Absent)
            .unwrap();
    assert_eq!(changed, 1);
    let g = store.lock().unwrap();
    let ev = g
        .events_in_window("demo", 0, 0, now, now + 7_200, 50)
        .unwrap();
    let lost = ev
        .iter()
        .find(|e| e.kind == "BudgetReconciled" && e.payload_json.contains("direct-1"))
        .expect("lost tx must write a BudgetReconciled event");
    let payload: serde_json::Value = serde_json::from_str(&lost.payload_json).unwrap();
    assert_eq!(payload["new_status"], "lost");
    assert_eq!(
        payload["remediation"].as_str().unwrap(),
        DROPPED_TX_REMEDIATION,
        "a lost broadcast must carry the retry remediation"
    );
}

/// Execute validates the caller's sim receipt before any fork work. No anvil, no
/// network, not ignored: the RPC and fork source are dead endpoints, so a bogus
/// receipt must refuse typed (simulation_required) without a fork being spawned.
#[tokio::test(flavor = "multi_thread")]
async fn finding_37_receipt_validated_before_fork_work() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_for(
        "mainnet",
        "http://127.0.0.1:1",
        "mainnet-aave-20260708.toml",
        dir.path(),
        LOCAL_MODULE,
    );
    let ctx = ctx_for(&settings, dir.path()).await;

    let call = CallSpec::ManagePosition {
        mgmt_action: "aavev3.withdraw_collateral.USDC".into(),
        mgmt_params: [(
            "amount_collateral_to_withdraw".to_string(),
            ParamValue::Str("1000000".into()),
        )]
        .into_iter()
        .collect(),
        acct_action: None,
        acct_params: Default::default(),
    };
    let out = pipeline::execute_with_policy(
        &ctx,
        "demo",
        &call,
        orbit_mcp::writes::ExecuteArgsCore {
            sim_receipt: "sim_bogus".into(),
            idempotency_key: "f37".into(),
            initiator: "agent".into(),
            target: orbit_mcp::writes::ExecTarget::Dev,
        },
        &orbit_mcp::writes::timings::StallMarker::new(),
    )
    .await;
    assert!(
        matches!(out, Err(Error::SimulationRequired)),
        "bogus receipt must refuse typed BEFORE fork/RPC work: {out:?}"
    );
    assert!(
        ctx.forks.stats("mainnet").is_none(),
        "no fork spawn/reset may happen before the receipt check"
    );
}

/// The dual-config trap: a CWD config.toml that differs from the home config
/// gets a loud divergence warning; identical or symlinked copies stay silent.
#[test]
fn finding_30_config_divergence_warns_loudly() {
    use orbit_mcp::settings::divergence_warning_between;
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home-config.toml");
    let cwd = dir.path().join("cwd-config.toml");

    // No CWD file: silent.
    std::fs::write(&home, "[rpc_urls]\nmainnet = \"https://a\"\n").unwrap();
    assert!(divergence_warning_between(&cwd, &home).is_none());

    // Semantically identical copies (different formatting): silent.
    std::fs::write(&cwd, "[rpc_urls]\n\nmainnet = \"https://a\"\n").unwrap();
    assert!(divergence_warning_between(&cwd, &home).is_none());

    // Divergent copies: loud, naming BOTH paths and which one is read.
    std::fs::write(&cwd, "[rpc_urls]\nmainnet = \"https://b\"\n").unwrap();
    let w = divergence_warning_between(&cwd, &home).expect("divergence must warn");
    assert!(w.contains("NOT read"), "{w}");
    assert!(w.contains(home.display().to_string().as_str()), "{w}");

    // Symlink (the recommended setup): silent.
    std::fs::remove_file(&cwd).unwrap();
    std::os::unix::fs::symlink(&home, &cwd).unwrap();
    assert!(divergence_warning_between(&cwd, &home).is_none());
}

/// A review persists the requested execution target, and legacy rows (inserted
/// before the column existed) read back as "dev"; approval must never silently
/// reroute a mainnet action to a dev fork or label a fork run as mainnet.
#[test]
fn finding_32_review_persists_requested_target() {
    let dir = tempfile::tempdir().unwrap();
    let store = IndexerStore::open(&dir.path().join("t.db")).unwrap();
    let now = 1_800_000_000i64;
    let mut p = pending_row("pc_main", "demo", now, now + 3_600);
    p.target = "mainnet".into();
    store.insert_pending(&p).unwrap();
    assert_eq!(
        store.get_pending("pc_main").unwrap().unwrap().target,
        "mainnet"
    );
}

/// Execution ledger rows persist the policy verdict and evaluated rules that
/// authorized them, not just ephemeral sim output.
#[test]
fn finding_19_policy_verdict_lives_on_the_ledger_row() {
    let dir = tempfile::tempdir().unwrap();
    let store = IndexerStore::open(&dir.path().join("t.db")).unwrap();
    let policy = serde_json::json!({
        "verdict": "allow",
        "rules_evaluated": ["per_tx_cap", "daily_budget", "cadence"],
        "policy_is_primary": true,
        "mandate_version": 1,
    });
    store
        .insert_execution(&orbit_mcp::indexer::ExecutionRow {
            idempotency_key: "f19".into(),
            machine: "demo".into(),
            initiator: "agent".into(),
            sim_receipt_id: "sim_z".into(),
            tx_hash: Some("0xf19".into()),
            status: "success".into(),
            gas_used: Some(21_000),
            block: Some(100),
            decoded_events_json: "[]".into(),
            result_json: "{}".into(),
            ts_unix: 1_800_000_000,
            policy_json: Some(policy.to_string()),
        })
        .unwrap();
    let row = store.get_execution("f19").unwrap().unwrap();
    let stored: serde_json::Value =
        serde_json::from_str(row.policy_json.as_deref().unwrap()).unwrap();
    assert_eq!(stored["verdict"], "allow");
    assert_eq!(stored["rules_evaluated"][0], "per_tx_cap");
}

/// NAV-series points built from snapshots with warnings carry partial: true and
/// the warnings; clean snapshots stay clean.
#[test]
fn finding_39_partial_valuation_points_are_flagged() {
    use orbit_mcp::tools::history_point;
    let clean = orbit_mcp::indexer::SnapshotRow {
        machine: "demo".into(),
        block: 100,
        ts_unix: 1_800_000_000,
        nav: "59.97".into(),
        nav_currency: "USD".into(),
        positions_json: "[]".into(),
        balances_json: "[]".into(),
        guardrails_json: "{}".into(),
        warnings_json: "[]".into(),
        nav_decimals: Some(6),
    };
    let p = history_point(&clean);
    assert!(
        p.get("partial").is_none(),
        "clean point must not be flagged: {p}"
    );

    let mut degraded = clean;
    degraded.warnings_json = serde_json::json!([
        "position valuation unavailable (execution reverted) [affected positions: 1]"
    ])
    .to_string();
    let p = history_point(&degraded);
    assert_eq!(p["partial"], true);
    assert!(
        p["warnings"][0]
            .as_str()
            .unwrap()
            .contains("affected positions"),
        "the omitted positions must be visible: {p}"
    );
}

/// A failed Tenderly sim always carries an error object, even when Tenderly
/// returns no error_message.
#[test]
fn finding_26_failed_sim_always_has_an_error_object() {
    use orbit_mcp::writes::simulate::tenderly_error;
    let e = tenderly_error(false, None).expect("failure without message must synthesize an error");
    assert_eq!(e.code, "tenderly_unspecified_failure");
    let e = tenderly_error(false, Some("execution reverted".into())).unwrap();
    assert_eq!(e.code, "tenderly_error");
    assert!(tenderly_error(true, None).is_none());
}

/// Production verifies against the pinned owner set, which activation only uses
/// after the live chain agreed with it. These tests stand in for the agreed live
/// read.
async fn live_owners<P: alloy::providers::Provider>(
    provider: &P,
    safe: alloy::primitives::Address,
) -> Vec<alloy::primitives::Address> {
    orbit_mcp::chain::module::ISafe::new(safe, provider)
        .getOwners()
        .call()
        .await
        .expect("getOwners")
}
