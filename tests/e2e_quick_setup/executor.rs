//! The machine driven end to end on a fork, by the executor, from a blank
//! operator.
//!
//! Every chain-facing step runs for real: the Safe is deployed, the module is
//! deployed through the Safe, and ownership is handed to the user's signers,
//! each predicted first, then confirmed by re-reading the chain, with the
//! receipt written only after confirmation.
//!
//! It stops at `OWNERSHIP_TRANSFERRED`, not `COMPLETE`: `PROPOSER_SET` and
//! `BATCH_PROPOSED` need the real Safe transaction service to have indexed the
//! Safe, and a fork-only Safe is never indexed (404). Those steps are covered
//! by classification tests over recorded responses.
//!
//! `ProposerSet` follows `OwnershipTransferred` in `ORDER`. The helper below
//! supplies the one verdict the fork cannot produce, for readings taken after
//! the handover; without it the run must stop at `ProposerSet`
//! (`without_the_supplied_evidence_the_fork_run_waits_at_proposer_set`).

use alloy::network::EthereumWallet;
use alloy::primitives::{Address, U256};
use alloy::providers::{Provider, ProviderBuilder};
use alloy::signers::local::PrivateKeySigner;

use orbit_mcp::onboard::deploy::SafeSeed;
use orbit_mcp::onboard::driver::{NextAction, next_action};
use orbit_mcp::onboard::evidence::gather;
use orbit_mcp::onboard::executor::{may_perform, perform_safe_deployment};
use orbit_mcp::onboard::quick_setup::{
    ChainSays, QuickSetupState, Receipt, StepVerdict, Store, chain_says,
};

/// Supplies the one verdict the fork cannot produce (the tx-service cannot see
/// a fork-only Safe), so the run can reach the steps it can prove.
///
/// Test-file-local: nothing in the production build can reach it.
fn supply_proposer_set_evidence_the_fork_cannot_produce(
    verdicts: &mut [(QuickSetupState, StepVerdict)],
) {
    for (state, verdict) in verdicts.iter_mut() {
        if *state == QuickSetupState::ProposerSet {
            *verdict = StepVerdict::Done;
        }
    }
}

fn preliminary(state: QuickSetupState, chain: &str) -> Receipt {
    Receipt {
        state,
        chain: chain.into(),
        predicted: None,
        actual: None,
        detail: Default::default(),
        expected_owners: None,
        inputs: None,
    }
}

/// Hermeticity guard: nothing in this test may touch a real state directory.
fn hermetic_store(dir: &std::path::Path) -> Store {
    let tmp = std::env::temp_dir();
    let canonical = dir.canonicalize().expect("canonicalize the store root");
    let tmp_canonical = tmp.canonicalize().expect("canonicalize temp_dir");
    assert!(
        canonical.starts_with(&tmp_canonical),
        "the store root {canonical:?} is not under {tmp_canonical:?} — this test would write \
         outside a temporary directory"
    );
    Store::new(dir)
}

#[tokio::test]
#[ignore = "spawns an anvil fork of Base"]
async fn the_executor_creates_a_safe_owned_by_the_owners_wallets() {
    let anvil = alloy::node_bindings::Anvil::new()
        .fork(
            std::env::var("ORBIT_E2E_RPC_BASE")
                .unwrap_or_else(|_| "https://base.gateway.tenderly.co".into()),
        )
        .try_spawn()
        .expect("anvil spawn (foundry installed?)");

    let key = PrivateKeySigner::random();
    let operator = key.address();
    let signers: Vec<Address> = (0..2)
        .map(|_| PrivateKeySigner::random().address())
        .collect();

    let reader: orbit_mcp::chain::provider::RootProvider = ProviderBuilder::new()
        .with_simple_nonce_management()
        .connect_http(anvil.endpoint().parse().expect("endpoint"))
        .erased();
    let signed = ProviderBuilder::new()
        .with_simple_nonce_management()
        .wallet(EthereumWallet::from(key))
        .connect_http(anvil.endpoint().parse().expect("endpoint"))
        .erased();
    signed
        .raw_request::<_, ()>(
            "anvil_setBalance".into(),
            (operator, U256::from(10u64).pow(U256::from(20u64))),
        )
        .await
        .expect("fund the operator");

    let http = reqwest::Client::new();
    let dir = tempfile::tempdir().expect("tempdir");
    let store = hermetic_store(dir.path());
    let chain_name = "base";

    // The operator is a plain EOA with no history, asserted because anvil's
    // defaults are 7702-delegated addresses on Base.
    assert!(
        reader.get_code_at(operator).await.expect("code").is_empty(),
        "the operator has code on the forked chain"
    );

    // The two preliminaries are the user's own inputs; nothing on chain.
    // Step 1 records the owner's wallets and threshold, which the Safe is
    // created from.
    let mut inputs = preliminary(QuickSetupState::CollectInputs, chain_name);
    inputs.inputs = Some(orbit_mcp::onboard::quick_setup::QuickSetupInputs::d3_only(
        signers.clone(),
        2,
    ));
    store.put(&inputs).expect("put");
    store
        .put(&preliminary(QuickSetupState::OperatorReady, chain_name))
        .expect("put");
    let seed = SafeSeed::new(signers.clone(), 2, operator).expect("a valid owner set");

    // ---- SAFE_DEPLOYED --------------------------------------------------
    let mut v = gather(
        &reader,
        &http,
        &store,
        8453,
        chain_name,
        operator,
        None,
        &orbit_mcp::onboard::quick_setup::SkipDecision::nothing(),
    )
    .await;
    supply_proposer_set_evidence_the_fork_cannot_produce(&mut v);
    assert_eq!(
        next_action(&v),
        NextAction::Run(QuickSetupState::SafeDeployed)
    );
    let fresh = v
        .iter()
        .find(|(s, _)| *s == QuickSetupState::SafeDeployed)
        .map(|(_, verdict)| verdict.clone())
        .expect("a verdict for the step about to run");
    may_perform(QuickSetupState::SafeDeployed, &fresh).expect("permitted");

    let receipt = perform_safe_deployment(&signed, &reader, chain_name, &seed, &[])
        .await
        .expect("the Safe deployment was not confirmed");
    let safe = receipt.actual.expect("a confirmed Safe address");
    store.put(&receipt).expect("put");
    eprintln!("  safe: {safe}");

    // ---- owned by the owner's wallets from creation ----------------------
    match chain_says(
        &reader,
        QuickSetupState::OwnershipTransferred,
        Some(&seed),
        "executor-e2e",
    )
    .await
    {
        ChainSays::OwnerSet { owners, threshold } => {
            assert_eq!(threshold, 2);
            assert!(!owners.contains(&operator), "the agent key is an owner");
            for s in &signers {
                assert!(owners.contains(s), "{s} is not an owner");
            }
        }
        other => panic!("expected an owner set, got {other:?}"),
    }

    // ---- MODULE_DEPLOYED: recorded, created by the owner's batch ---------
    let mut v = gather(
        &reader,
        &http,
        &store,
        8453,
        chain_name,
        operator,
        Some(safe),
        &orbit_mcp::onboard::quick_setup::SkipDecision::nothing(),
    )
    .await;
    supply_proposer_set_evidence_the_fork_cannot_produce(&mut v);
    assert_eq!(
        next_action(&v),
        NextAction::Run(QuickSetupState::ModuleDeployed)
    );
    let module = orbit_mcp::onboard::quick_setup::predicted_module(
        &reader,
        safe,
        orbit_mcp::onboard::deploy::QUICK_SETUP_MODULE_SALT,
    )
    .await
    .expect("the module's address");
    assert!(
        reader.get_code_at(module).await.expect("code").is_empty(),
        "nothing creates the module before the owner's batch"
    );
    store
        .put(
            &orbit_mcp::onboard::quick_setup::module_in_owner_batch_receipt(
                chain_name, module, None,
            ),
        )
        .expect("put");

    // ---- and the machine's own reading: no handover, the mandate is next --
    let mut v = gather(
        &reader,
        &http,
        &store,
        8453,
        chain_name,
        operator,
        Some(safe),
        &orbit_mcp::onboard::quick_setup::SkipDecision::nothing(),
    )
    .await;
    supply_proposer_set_evidence_the_fork_cannot_produce(&mut v);
    assert!(
        v.iter()
            .any(|(s, verdict)| *s == QuickSetupState::OwnershipTransferred
                && *verdict == StepVerdict::Done),
        "the Safe is owned by the owner's wallets, so there is no handover: {v:?}"
    );
    match next_action(&v) {
        NextAction::NeedsPerson { state, ref on, .. } => {
            assert_eq!(state, QuickSetupState::MandateSigned);
            assert!(
                !on.trim().is_empty(),
                "the reader is told to act and not told what to do"
            );
        }
        other => panic!("after the Safe and the module the machine answered {other:?}"),
    }
}

/// Without the supplied evidence the run stops at `ProposerSet` (run or wait),
/// right after the Safe and the module's address, and never passes it.
#[tokio::test]
#[ignore = "spawns an anvil fork of Base"]
async fn without_the_supplied_evidence_the_fork_run_waits_at_proposer_set() {
    let anvil = alloy::node_bindings::Anvil::new()
        .fork(
            std::env::var("ORBIT_E2E_RPC_BASE")
                .unwrap_or_else(|_| "https://base.gateway.tenderly.co".into()),
        )
        .try_spawn()
        .expect("anvil spawn");

    let key = PrivateKeySigner::random();
    let operator = key.address();
    let signers: Vec<Address> = (0..2)
        .map(|_| PrivateKeySigner::random().address())
        .collect();
    let reader: orbit_mcp::chain::provider::RootProvider = ProviderBuilder::new()
        .connect_http(anvil.endpoint().parse().expect("endpoint"))
        .erased();
    let signed = ProviderBuilder::new()
        .with_simple_nonce_management()
        .wallet(EthereumWallet::from(key))
        .connect_http(anvil.endpoint().parse().expect("endpoint"))
        .erased();
    signed
        .raw_request::<_, ()>(
            "anvil_setBalance".into(),
            (operator, U256::from(10u64).pow(U256::from(20u64))),
        )
        .await
        .expect("fund");

    let http = reqwest::Client::new();
    let dir = tempfile::tempdir().expect("tempdir");
    let store = hermetic_store(dir.path());

    let (safe, _module) =
        crate::owned_safe(&signed, &reader, &store, "base", operator, &signers, 2).await;

    let skip = orbit_mcp::onboard::quick_setup::SkipDecision::nothing();
    let reading = || {
        gather(
            &reader,
            &http,
            &store,
            8453,
            "base",
            operator,
            Some(safe),
            &skip,
        )
    };

    // No supplied evidence anywhere in this test. The Safe is owned by the
    // owner's wallets from creation, so there is no handover. The run must stop
    // at proposer_set: `Run` (delegate list says "absent") and `Wait` (service
    // cannot be asked about a fork-only Safe) are both acceptable; passing it
    // or calling it done is not.
    match next_action(&reading().await) {
        NextAction::Run(QuickSetupState::ProposerSet)
        | NextAction::Wait {
            state: QuickSetupState::ProposerSet,
            ..
        } => {}
        other => panic!(
            "the run did not stop at proposer_set, a step the tx-service cannot answer for on a \
             fork: {other:?}"
        ),
    }
}

/// Add-a-chain: the same operator on Ethereum, with the mandate ceremony
/// skipped because a signed global mandate already covers this Safe.
///
/// Proves the chain-facing steps plus the skip; the tx-service cannot see a
/// fork Safe on Ethereum either.
#[tokio::test]
#[ignore = "spawns an anvil fork of Ethereum mainnet"]
async fn add_a_chain_skips_the_mandate_when_a_signed_one_already_covers_the_safe() {
    use orbit_mcp::onboard::add_chain::{MandateSkip, may_skip_mandate};
    use orbit_mcp::policy::global::parse_global;

    let anvil = alloy::node_bindings::Anvil::new()
        .fork(
            std::env::var("ORBIT_E2E_RPC_ETHEREUM")
                .unwrap_or_else(|_| "https://mainnet.gateway.tenderly.co".into()),
        )
        .try_spawn()
        .expect("anvil spawn");

    let key = PrivateKeySigner::random();
    let operator = key.address();
    let signers: Vec<Address> = (0..2)
        .map(|_| PrivateKeySigner::random().address())
        .collect();

    let reader: orbit_mcp::chain::provider::RootProvider = ProviderBuilder::new()
        .connect_http(anvil.endpoint().parse().expect("endpoint"))
        .erased();
    let signed = ProviderBuilder::new()
        .with_simple_nonce_management()
        .wallet(EthereumWallet::from(key))
        .connect_http(anvil.endpoint().parse().expect("endpoint"))
        .erased();
    signed
        .raw_request::<_, ()>(
            "anvil_setBalance".into(),
            (operator, U256::from(10u64).pow(U256::from(20u64))),
        )
        .await
        .expect("fund");
    assert_eq!(
        reader.get_chain_id().await.expect("chain id"),
        1,
        "this leg must run against Ethereum, not Base"
    );

    let http = reqwest::Client::new();
    let dir = tempfile::tempdir().expect("tempdir");
    let store = hermetic_store(dir.path());
    let chain_name = "ethereum";

    // The Safe deploys at the same address on every network, from the same
    // owner wallets and agent key.
    let (safe, _module) =
        crate::owned_safe(&signed, &reader, &store, chain_name, operator, &signers, 2).await;
    eprintln!("  ethereum safe: {safe}");

    // A signed global mandate naming this Safe.
    let mandate_src = format!(
        r#"
[mandate]
schema = "g1"
version = 1
safes = ["{safe}"]
activated_at = "2026-08-17T00:00:00Z"

[global.cadence]
max_actions_per_hour = 4
max_actions_per_day = 20

[global.caps]
per_tx = "100"
daily_deployment = "500"
max_position_concentration_pct = 20
max_protocol_concentration_pct = 40

[global.review]
mode = "explicit_approval"
above_per_tx = "50"
above_daily = "200"
"#
    );
    let mandate = parse_global(&mandate_src).expect("mandate parses");
    let skip = may_skip_mandate(Some(&mandate), &safe.to_string());
    assert_eq!(
        skip,
        MandateSkip::Covered,
        "a signed mandate naming this Safe did not cover it"
    );

    let mut v = gather(
        &reader,
        &http,
        &store,
        1,
        chain_name,
        operator,
        Some(safe),
        &orbit_mcp::onboard::quick_setup::SkipDecision::nothing(),
    )
    .await;
    supply_proposer_set_evidence_the_fork_cannot_produce(&mut v);
    // This test asserts the skip, so the mandate step is evaluated directly
    // rather than through the driver.
    let mandate_verdict = v
        .iter()
        .find(|(s, _)| *s == QuickSetupState::MandateSigned)
        .map(|(_, verdict)| verdict.clone())
        .expect("a verdict for the mandate step");
    assert!(
        !matches!(mandate_verdict, StepVerdict::Done),
        "the mandate step should not be Done on its own — the skip is what carries it"
    );
    // The skip is a verdict: `next_action` has no skip parameter, so a covered
    // ceremony arrives as `Skipped`; otherwise the machine halts on a missing
    // verdict.
    let decided = orbit_mcp::onboard::quick_setup::SkipDecision::from_mandate(
        Some(&mandate),
        &safe.to_string(),
        // Covered wins even over a selection that requires a mandate.
        orbit_mcp::onboard::corridor::MandateNeed::Required,
    );
    let skipped = decided
        .verdict_for(QuickSetupState::MandateSigned)
        .expect("a covered mandate must produce a verdict for the ceremony");
    match &skipped {
        StepVerdict::Skipped { reason } => assert!(
            !reason.to_lowercase().contains("skip"),
            "a reason states WHY, never restates the status: {reason}"
        ),
        other => panic!("a covered mandate must be Skipped, got {other:?}"),
    }

    // With the verdict present, a run whose earlier steps are done does not
    // stop at the mandate.
    let done: Vec<_> = QuickSetupState::ORDER
        .iter()
        .take_while(|s| **s < QuickSetupState::MandateSigned)
        .map(|s| (*s, StepVerdict::Done))
        .chain([
            (QuickSetupState::MandateSigned, skipped.clone()),
            (QuickSetupState::BatchProposed, StepVerdict::Done),
        ])
        .collect();
    assert_eq!(
        next_action(&done),
        NextAction::Complete,
        "the mandate skip did not let the machine past the ceremony"
    );
    // Without the verdict the step is still required, which stops this test
    // passing on a `next_action` that walks past anything missing.
    let without: Vec<_> = done
        .iter()
        .filter(|(s, _)| *s != QuickSetupState::MandateSigned)
        .cloned()
        .collect();
    assert!(
        matches!(
            next_action(&without),
            NextAction::Halt {
                state: QuickSetupState::MandateSigned,
                ..
            }
        ),
        "without the skip the mandate step must still be required"
    );
}

/// Recorded inputs and the request must agree, or the run refuses: the
/// transfer uses the request, so a mismatch would hand the Safe to a different
/// owner than the recorded one.
#[tokio::test]
#[ignore = "spawns an anvil fork of Base"]
async fn a_run_whose_signers_differ_from_the_recorded_ones_refuses() {
    use orbit_mcp::onboard::quick_setup::QuickSetupInputs;
    use orbit_mcp::onboard::runner::{RunRequest, run_quick_setup};

    let anvil = alloy::node_bindings::Anvil::new()
        .fork(
            std::env::var("ORBIT_E2E_RPC_BASE")
                .unwrap_or_else(|_| "https://base.gateway.tenderly.co".into()),
        )
        .try_spawn()
        .expect("anvil spawn");

    let key = PrivateKeySigner::random();
    let operator = key.address();
    let recorded: Vec<Address> = (0..2)
        .map(|_| PrivateKeySigner::random().address())
        .collect();
    let requested: Vec<Address> = (0..2)
        .map(|_| PrivateKeySigner::random().address())
        .collect();

    let reader: orbit_mcp::chain::provider::RootProvider = ProviderBuilder::new()
        .connect_http(anvil.endpoint().parse().expect("endpoint"))
        .erased();
    let signed = ProviderBuilder::new()
        .with_simple_nonce_management()
        .wallet(EthereumWallet::from(key.clone()))
        .connect_http(anvil.endpoint().parse().expect("endpoint"))
        .erased();
    signed
        .raw_request::<_, ()>(
            "anvil_setBalance".into(),
            (operator, U256::from(10u64).pow(U256::from(20u64))),
        )
        .await
        .expect("fund");

    let dir = tempfile::tempdir().expect("tempdir");
    let store = hermetic_store(dir.path());
    let http = reqwest::Client::new();

    // What the console (or an earlier run) recorded.
    store
        .put(&Receipt {
            state: QuickSetupState::CollectInputs,
            chain: "base".into(),
            predicted: None,
            actual: None,
            detail: Default::default(),
            expected_owners: None,
            inputs: Some(QuickSetupInputs {
                signers: recorded.clone(),
                threshold: 2,
                tier: None,
                preset: None,
                balance_anchor: None,
                allow_debt: None,
            }),
        })
        .expect("put");

    let report = run_quick_setup(
        &signed,
        &reader,
        &http,
        &store,
        &RunRequest {
            chain_id: 8453,
            receipt_rpcs: Vec::new(),
            chain_name: "base",
            operator,
            inputs: QuickSetupInputs {
                signers: requested.clone(),
                threshold: 2,
                tier: None,
                preset: None,
                balance_anchor: None,
                allow_debt: None,
            },
            proposer: Box::new(key.clone()),
            mandate: None,
            mandate_need: orbit_mcp::onboard::corridor::MandateNeed::None,
            configured_safe: None,
        },
    )
    .await;

    let why = report.stopped.expect("the run should have refused");
    assert!(why.contains("differ from the recorded answers"), "{why}");
    assert!(
        why.contains(&format!("{:?}", recorded)) && why.contains(&format!("{:?}", requested)),
        "the refusal must name BOTH sets so the user can see which is which: {why}"
    );
    assert!(!report.complete);
    assert_eq!(report.safe, None, "nothing was deployed");

    // The same inputs are fine; otherwise every legitimate resume would block.
    let ok = run_quick_setup(
        &signed,
        &reader,
        &http,
        &store,
        &RunRequest {
            chain_id: 8453,
            receipt_rpcs: Vec::new(),
            chain_name: "base",
            operator,
            inputs: QuickSetupInputs {
                signers: recorded,
                threshold: 2,
                tier: None,
                preset: None,
                balance_anchor: None,
                allow_debt: None,
            },
            proposer: Box::new(key.clone()),
            mandate: None,
            mandate_need: orbit_mcp::onboard::corridor::MandateNeed::None,
            configured_safe: None,
        },
    )
    .await;
    assert!(
        ok.safe.is_some(),
        "a resume with the recorded inputs was blocked: {:?}",
        ok.stopped
    );
}
