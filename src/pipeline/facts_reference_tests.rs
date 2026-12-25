//! At action time every chain fact policy reads is pinned to the simulation's block and
//! confirmed, at that block, against a reference connection. A difference, or no reference, refuses.
use super::*;
use crate::onboard::{
    reference_rpc,
    rpc_stub_tests_support::{self as rpc, Stub},
};
use alloy::sol_types::{SolCall as _, SolValue as _};

const SAFE: Address = Address::repeat_byte(0x5a);
const MODULE: Address = Address::repeat_byte(0x6b);
const TOKEN: Address = Address::repeat_byte(0x7c);
const ACCT: Address = Address::repeat_byte(0x8d);
const BLOCK: u64 = 100;

fn facts() -> Vec<(&'static str, Address, Vec<u8>, Vec<u8>)> {
    use crate::chain::module::{IERC20, IMakinaXModule, IOracleRegistry};
    vec![
        (
            "operating mode",
            MODULE,
            IMakinaXModule::operatingModeCall {}.abi_encode(),
            U256::from(0).abi_encode(),
        ),
        (
            "accounting currency",
            MODULE,
            IMakinaXModule::accountingCurrencyCall {}.abi_encode(),
            ACCT.abi_encode(),
        ),
        (
            "module root",
            MODULE,
            IMakinaXModule::allowedInstrRootCall {}.abi_encode(),
            alloy::primitives::B256::repeat_byte(0x11).abi_encode(),
        ),
        (
            "balance",
            TOKEN,
            IERC20::balanceOfCall { account: SAFE }.abi_encode(),
            U256::from(5).abi_encode(),
        ),
        (
            "price",
            MODULE,
            IOracleRegistry::getPriceCall {
                baseToken: TOKEN,
                quoteToken: ACCT,
            }
            .abi_encode(),
            U256::from(7).abi_encode(),
        ),
        (
            "token decimals",
            TOKEN,
            IERC20::decimalsCall {}.abi_encode(),
            U256::from(6).abi_encode(),
        ),
        (
            "accounting decimals",
            ACCT,
            IERC20::decimalsCall {}.abi_encode(),
            U256::from(6).abi_encode(),
        ),
    ]
}

/// An endpoint at head `BLOCK` that answers every fact truthfully.
fn honest() -> Stub {
    let s = rpc::state(BLOCK, 0x11);
    s.lock()
        .unwrap()
        .owners
        .insert(SAFE, (vec![Address::repeat_byte(0xa1)], 1));
    for (_, to, data, ret) in facts() {
        s.lock().unwrap().calls.insert((to, data), ret);
    }
    s
}

fn lie(s: &Stub, fact: &str, latest_only: bool) {
    let (_, to, data, _) = facts().into_iter().find(|f| f.0 == fact).unwrap();
    let wrong = U256::from(999_999).abi_encode();
    let mut st = s.lock().unwrap();
    if latest_only {
        st.latest_calls.insert((to, data), wrong);
    } else {
        st.calls.insert((to, data), wrong);
    }
}

async fn ctx_on(configured: Stub, reference: Option<Stub>) -> PipelineCtx {
    let url = rpc::serve(configured).await;
    match reference {
        Some(r) => reference_rpc::set_test_references(vec![rpc::serve(r).await]),
        None => reference_rpc::set_test_references(vec!["http://127.0.0.1:1".into()]),
    }
    let root = env!("CARGO_MANIFEST_DIR");
    let toml = format!(
        r#"
[mcp]
[rpc_urls]
base = "{url}"
[safes.north]
chain = "base"
safe = "{SAFE:?}"
module = "{MODULE:?}"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
"#
    );
    let mut s: crate::settings::Settings = ::config::Config::builder()
        .add_source(::config::File::from_str(&toml, ::config::FileFormat::Toml))
        .build()
        .unwrap()
        .try_deserialize()
        .unwrap();
    s.state_dir = Some(tempfile::tempdir().unwrap().keep());
    crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await
}

fn sim(fork_state: &str) -> SimulationResult {
    SimulationResult {
        core_writer: None,
        gas_budget: None,
        fork_state: Some(fork_state.into()),
        fork_state_note: None,
        sim_receipt: crate::writes::SimReceipt {
            id: "sim_i3".into(),
            issued_block: BLOCK,
            expires_block: BLOCK + 20,
        },
        success: true,
        operating_mode: "OPEN".into(),
        block: BLOCK,
        backend: "fork".into(),
        gas_estimate: None,
        expected: None,
        balance_diffs: vec![crate::writes::simulate::BalanceDiff {
            token: format!("{TOKEN:?}"),
            before: None,
            after: None,
            delta: "-5".into(),
        }],
        error: None,
        backend_override_ignored: None,
        sim_backend_fallback_from: None,
        fidelity_note: None,
        call: crate::writes::simulate::CallEcho {
            from: "0x".into(),
            to: "0x".into(),
            data: "0x".into(),
            value: "0".into(),
        },
        policy: None,
        timings: None,
        ready_to_execute: None,
        next: None,
    }
}

async fn check(
    ctx: &PipelineCtx,
    fork_state: &str,
) -> Result<crate::onboard::reference_rpc::VerifiedFacts> {
    let cfg = ctx.cfg("north").unwrap().clone();
    let call = CallSpec::Swap {
        quote_id: None,
        order: None,
    };
    facts_reference_check(
        ctx,
        "north",
        &cfg,
        &call,
        &sim(fork_state),
        fork_state == "practice",
    )
    .await
    .map(|(facts, ..)| facts)
}

/// [`check`], with why the facts are unconfirmed.
async fn check_full(
    ctx: &PipelineCtx,
    fork_state: &str,
) -> Result<(
    crate::onboard::reference_rpc::VerifiedFacts,
    Option<crate::portfolio::confirmed_nav::NavInputs>,
    Option<String>,
)> {
    let cfg = ctx.cfg("north").unwrap().clone();
    let call = CallSpec::Swap {
        quote_id: None,
        order: None,
    };
    facts_reference_check(
        ctx,
        "north",
        &cfg,
        &call,
        &sim(fork_state),
        fork_state == "practice",
    )
    .await
}

#[tokio::test]
async fn an_honest_connection_passes() {
    let ctx = ctx_on(honest(), Some(honest())).await;
    check(&ctx, "clean").await.unwrap();
}

/// A connection that lies about any one fact at the facts block is refused.
#[tokio::test]
async fn a_lie_about_any_fact_at_the_facts_block_is_refused() {
    for (fact, ..) in facts() {
        let configured = honest();
        lie(&configured, fact, false);
        let ctx = ctx_on(configured, Some(honest())).await;
        let Err(Error::PolicyDenied {
            rule, explanation, ..
        }) = check(&ctx, "clean").await
        else {
            panic!("a lie about {fact} must be refused");
        };
        assert_eq!(rule, "facts.reference", "{fact}");
        assert!(
            explanation.contains("could not confirm"),
            "{fact}: {explanation}"
        );
    }
}

/// A connection that lies ONLY at the latest block cannot move what policy
/// reads: policy decodes the facts from the answers confirmed at the facts
/// block, never from a second read.
#[tokio::test]
async fn a_lie_only_at_the_latest_block_never_reaches_policy() {
    let configured = honest();
    for (fact, ..) in facts() {
        lie(&configured, fact, true);
    }
    let ctx = ctx_on(configured, Some(honest())).await;
    let facts = check(&ctx, "clean").await.unwrap();
    assert_eq!(facts.block, BLOCK);
    assert_eq!(facts.accounting(MODULE), Some(ACCT));
    assert_eq!(facts.decimals(TOKEN), Some(6));
    assert_eq!(facts.price(MODULE, ACCT, TOKEN), Some(U256::from(7)));
    // The stub really lies at latest.
    let provider = ctx.providers.get("base").unwrap();
    let latest = price_token(provider, MODULE, ACCT, TOKEN, U256::from(10u64.pow(6)), 6)
        .await
        .unwrap();
    assert_ne!(latest, U256::from(7));
}

/// Stale facts cannot pass, judged by what changed rather than by a block count: a facts block far
/// behind the head passes while the settings it showed still stand, and a permissions root that
/// changed since refuses, as does a block whose hash differs between the two sides.
#[tokio::test]
async fn an_old_or_different_facts_block_is_refused() {
    let reference = honest();
    reference.lock().unwrap().head = BLOCK + 1_000;
    let ctx = ctx_on(honest(), Some(reference)).await;
    assert_eq!(check(&ctx, "clean").await.unwrap().block, BLOCK);

    // The permissions root changed after the facts block, seen on the configured connection's head.
    let configured = honest();
    {
        let (_, to, data, _) = facts().into_iter().find(|f| f.0 == "module root").unwrap();
        let mut st = configured.lock().unwrap();
        st.head = BLOCK + 2;
        st.calls_from.insert(
            (to, data),
            (
                BLOCK + 1,
                alloy::primitives::B256::repeat_byte(0x99).abi_encode(),
            ),
        );
    }
    let ctx = ctx_on(configured, Some(honest())).await;
    let Err(Error::PolicyDenied {
        rule, explanation, ..
    }) = check(&ctx, "clean").await
    else {
        panic!("a root that changed since the facts block must be refused");
    };
    assert_eq!(rule, "facts.reference");
    assert!(
        explanation.contains("permissions root changed"),
        "{explanation}"
    );

    // A different block at the facts height.
    let configured = honest();
    configured.lock().unwrap().hash = alloy::primitives::B256::repeat_byte(0x22);
    let ctx = ctx_on(configured, Some(honest())).await;
    let Err(Error::PolicyDenied { explanation, .. }) = check(&ctx, "clean").await else {
        panic!("a different block must be refused");
    };
    assert!(explanation.contains("different block"), "{explanation}");
}

/// Every read policy decodes is in the confirmed set, the WALLED loss bounds included.
#[tokio::test]
async fn the_loss_bounds_are_confirmed_too() {
    use crate::chain::module::IMakinaXModule;
    let configured = honest();
    let reference = honest();
    for (s, v) in [(&configured, 50u64), (&reference, 50u64)] {
        s.lock().unwrap().calls.insert(
            (
                MODULE,
                IMakinaXModule::maxPositionIncreaseLossBpsCall {}.abi_encode(),
            ),
            U256::from(v).abi_encode(),
        );
    }
    let ctx = ctx_on(configured.clone(), Some(reference.clone())).await;
    let facts = check(&ctx, "clean").await.unwrap();
    assert_eq!(facts.loss_bound_bps(MODULE, true), Some(U256::from(50)));
    // A connection that lies about it is refused.
    configured.lock().unwrap().calls.insert(
        (
            MODULE,
            IMakinaXModule::maxPositionIncreaseLossBpsCall {}.abi_encode(),
        ),
        U256::from(9_999).abi_encode(),
    );
    let ctx = ctx_on(configured, Some(reference)).await;
    assert!(matches!(
        check(&ctx, "clean").await,
        Err(Error::PolicyDenied { .. })
    ));
}

/// With no reference reached (nothing answered), the facts are the connection's own and marked
/// unconfirmed; policy lets only an exit act on them (`reference_unavailable_tests`).
#[tokio::test]
async fn no_reference_leaves_the_facts_unconfirmed() {
    let ctx = ctx_on(honest(), None).await;
    let cfg = ctx.cfg("north").unwrap().clone();
    let call = CallSpec::Swap {
        quote_id: None,
        order: None,
    };
    let (facts, _, unconfirmed) =
        facts_reference_check(&ctx, "north", &cfg, &call, &sim("clean"), false)
            .await
            .unwrap();
    assert!(unconfirmed.is_some());
    assert_eq!(facts.accounting(MODULE), Some(ACCT));
}

/// Only an action REQUESTED as practice reads its own fork's answers; a live action whose fork was
/// changed by practice runs is refused, never exempted by that label.
#[tokio::test]
async fn only_a_practice_target_is_exempt() {
    let configured = honest();
    lie(&configured, "price", false);
    let ctx = ctx_on(configured, None).await;
    // Requested as practice: the fork's own answers (no money moves).
    check(&ctx, "practice").await.unwrap();
    // Live, with a practice-changed fork label: refused, not exempted.
    let Err(Error::PolicyDenied { explanation, .. }) = check(&ctx, "dev_contaminated").await else {
        panic!("a live action may not be exempted by a fork label");
    };
    assert!(explanation.contains("practice copy"), "{explanation}");
}

/// The simulation's operating mode (read at the latest block on the agent's connection) must equal
/// the mode confirmed at the facts block. A connection that answers WALLED at latest for an OPEN
/// chain is refused.
#[tokio::test]
async fn a_mode_read_at_latest_that_differs_from_the_confirmed_mode_is_refused() {
    let ctx = ctx_on(honest(), Some(honest())).await;
    let cfg = ctx.cfg("north").unwrap().clone();
    let call = CallSpec::Swap {
        quote_id: None,
        order: None,
    };
    let mut lied = sim("clean");
    lied.operating_mode = "WALLED".into();
    let Err(Error::PolicyDenied { explanation, .. }) =
        facts_reference_check(&ctx, "north", &cfg, &call, &lied, false).await
    else {
        panic!("a faked mode must be refused");
    };
    assert!(explanation.contains("operating mode"), "{explanation}");
    // And the honest mode passes.
    facts_reference_check(&ctx, "north", &cfg, &call, &sim("clean"), false)
        .await
        .unwrap();
}

/// `policy_with`, the body of `policy_for`, confirms the facts (and so the mode) BEFORE it picks the governing mandate by mode.
#[test]
fn the_mode_is_confirmed_before_the_mandate_is_chosen() {
    const SRC: &str = include_str!("mod.rs");
    let prod = SRC.split("\n#[cfg(test)]\nmod ").next().unwrap_or(SRC);
    let start = prod.find("\nasync fn policy_with(").unwrap();
    let body = &prod[start..];
    let gather = body
        .find("gather_facts(ctx, machine, cfg, call, built, sim, dev)")
        .unwrap();
    let mandate = body
        .find("governing_mandate(ctx, machine, &sim.operating_mode)")
        .unwrap();
    assert!(gather < mandate);
}

/// A receipt block written to the ledger is read on a reference connection only, never on the
/// configured one.
#[test]
fn receipt_blocks_come_from_a_reference() {
    const SRC: &str = include_str!("mod.rs");
    let prod = SRC.split("\n#[cfg(test)]\nmod ").next().unwrap_or(SRC);
    let reads: Vec<_> = prod.match_indices("get_transaction_receipt(").collect();
    assert!(!reads.is_empty());
    for (at, _) in reads {
        let window = &prod[at.saturating_sub(3000)..at];
        assert!(
            window.contains("reference_rpc::reference_provider("),
            "a receipt read near byte {at} is not on a reference connection"
        );
    }
}

/// Simulate, execute, execute's re-simulation and run_confirmed all reach policy through
/// `gather_facts`, which confirms the facts BEFORE anything else and then makes no chain read of its
/// own: every EVM fact is decoded from the confirmed set. The remaining provider uses are the
/// HyperCore gather and the ledger's receipt-block backfill.
#[test]
fn every_policy_path_is_checked_and_reads_only_confirmed_facts() {
    const SRC: &str = include_str!("mod.rs");
    let prod = SRC.split("\n#[cfg(test)]\nmod ").next().unwrap_or(SRC);
    let start = prod
        .find("pub async fn gather_facts(")
        .expect("gather_facts");
    let body = &prod[start..];
    let end = body.find("\n}\n").unwrap();
    let body = &body[..end];
    let check = body.find("facts_reference_check(").expect("the check runs");
    let first_fact = body.find("facts.accounting(").expect("first fact");
    assert!(check < first_fact, "check before the first fact");
    for read in [
        ".call()",
        "price_token(",
        "price_token_at(",
        "ccy_context",
        "IERC20::new(",
        "IMakinaXModule::new(",
        "IOracleRegistry::new(",
    ] {
        assert!(
            !body.contains(read),
            "a read outside the confirmed set: {read}"
        );
    }
    assert!(
        prod.matches("gather_facts(ctx, machine, cfg, call, built,")
            .count()
            >= 2
    );
}

/// A connection that lies only about the Safe's owners, its threshold, or an owner's code at the
/// facts block is refused. Simulate, execute and run_confirmed all reach this check through
/// gather_facts.
#[tokio::test]
async fn a_lie_about_owners_threshold_or_owner_code_is_refused() {
    let owner = Address::repeat_byte(0xa1);
    // Owners.
    let configured = honest();
    configured
        .lock()
        .unwrap()
        .owners
        .insert(SAFE, (vec![Address::repeat_byte(0xee)], 1));
    let ctx = ctx_on(configured, Some(honest())).await;
    let Err(Error::PolicyDenied { explanation, .. }) = check(&ctx, "clean").await else {
        panic!("a lie about the owners must be refused");
    };
    assert!(
        explanation.contains("wallets that control"),
        "{explanation}"
    );
    // Threshold.
    let configured = honest();
    configured
        .lock()
        .unwrap()
        .owners
        .insert(SAFE, (vec![owner], 2));
    let ctx = ctx_on(configured, Some(honest())).await;
    let Err(Error::PolicyDenied { explanation, .. }) = check(&ctx, "clean").await else {
        panic!("a lie about the threshold must be refused");
    };
    assert!(explanation.contains("approvals"), "{explanation}");
    // An owner's code (a plain wallet reported as a contract).
    let configured = honest();
    configured.lock().unwrap().fake_contract = Some(owner);
    let ctx = ctx_on(configured, Some(honest())).await;
    assert!(matches!(
        check(&ctx, "clean").await,
        Err(Error::PolicyDenied { .. })
    ));
    // Honest on all three: passes.
    let ctx = ctx_on(honest(), Some(honest())).await;
    check(&ctx, "clean").await.unwrap();
}

/// The owner-code check fails closed on the configured side: a configured connection that withholds
/// getCode refuses. A reference that answers getOwners but not getCode proves nothing: the facts go
/// ahead unconfirmed.
#[tokio::test]
async fn a_missing_owner_code_answer_refuses_only_on_the_configured_side() {
    let reference = honest();
    reference.lock().unwrap().withhold_code = true;
    let ctx = ctx_on(honest(), Some(reference)).await;
    let (_, _, unconfirmed) = check_full(&ctx, "clean").await.unwrap();
    assert!(unconfirmed.is_some(), "the facts are marked unconfirmed");

    let configured = honest();
    configured.lock().unwrap().withhold_code = true;
    let ctx = ctx_on(configured, Some(honest())).await;
    let Err(Error::PolicyDenied { explanation, .. }) = check(&ctx, "clean").await else {
        panic!("a configured side withholding code must refuse");
    };
    assert!(
        explanation.contains("did not give a usable answer"),
        "{explanation}"
    );
}

/// A configured connection behind the simulation's block (a reference's head) is refused with its
/// own rule, whose error data is `code: "connection_behind"`, `retry: true`.
#[tokio::test]
async fn a_connection_behind_the_simulation_block_is_refused_as_behind() {
    let configured = honest();
    configured.lock().unwrap().head = BLOCK - 3;
    let ctx = ctx_on(configured, Some(honest())).await;
    let Err(Error::PolicyDenied {
        rule, explanation, ..
    }) = check(&ctx, "clean").await
    else {
        panic!("a connection behind the network must be refused");
    };
    assert_eq!(rule, crate::onboard::reference_rpc::CONNECTION_BEHIND_RULE);
    assert!(explanation.contains("behind the network"), "{explanation}");
}

/// Reference A had reported head 300 before the simulation started, and the fork ran on a
/// reference stuck at block 100. A has block 100 and agrees with every fact there, yet the action is
/// refused: the block was already old when the simulation started.
#[tokio::test]
async fn a_fork_source_stuck_behind_another_reference_is_refused() {
    let a = honest();
    a.lock().unwrap().head = 300;
    let ctx = ctx_on(honest(), Some(a)).await;
    // What the rotation saw before this simulation's fork was anchored.
    let urls = crate::onboard::reference_rpc::rotation("base");
    let tuning = crate::onboard::reference_reads::Tuning::from_fork(&ctx.settings.fork);
    let heads = crate::onboard::reference_rpc::HeadsAttempt::new();
    assert!(crate::onboard::reference_rpc::source_ready(&urls[0], &heads, tuning).await);
    let mut stuck = sim("clean");
    stuck.sim_receipt.id = "sim_stuck_fork_source".into();
    crate::onboard::reference_rpc::keep_attempt(&stuck.sim_receipt.id, &heads);
    let cfg = ctx.cfg("north").unwrap().clone();
    let call = CallSpec::Swap {
        quote_id: None,
        order: None,
    };
    let Err(Error::PolicyDenied {
        rule, explanation, ..
    }) = facts_reference_check(&ctx, "north", &cfg, &call, &stuck, false)
        .await
        .map(|(facts, ..)| facts)
    else {
        panic!("a block that was already old must be refused");
    };
    assert_eq!(rule, crate::onboard::reference_rpc::BLOCK_ALREADY_OLD_RULE);
    assert!(explanation.contains("already old"), "{explanation}");
}

/// A difference an action-time check proves is recorded as the same network pause the background
/// check records. A retry, with the references busy, goes no further than the send gate: it is
/// refused as paused, never sent on the value just proven wrong.
#[tokio::test]
async fn a_proven_difference_pauses_the_network_so_a_busy_retry_cannot_send() {
    let configured = honest();
    {
        let (_, to, data, _) = facts().into_iter().find(|f| f.0 == "module root").unwrap();
        configured.lock().unwrap().calls.insert(
            (to, data),
            alloy::primitives::B256::repeat_byte(0x99).abi_encode(),
        );
    }
    let ctx = ctx_on(configured.clone(), Some(honest())).await;
    let state = ctx.settings.state_dir();
    let Err(Error::PolicyDenied { rule, .. }) = check(&ctx, "clean").await else {
        panic!("a proven difference refuses");
    };
    assert_eq!(rule, "facts.reference");
    assert!(
        reference_rpc::divergence(&state, "base").is_some(),
        "recorded as a network pause"
    );
    // The retry: the reference is busy now, so the facts would be
    // unconfirmed; the pause still holds the send back.
    let busy = honest();
    busy.lock().unwrap().always_busy = true;
    reference_rpc::set_test_references(vec![rpc::serve(busy).await]);
    let (_, _, unconfirmed) = check_full(&ctx, "clean").await.unwrap();
    assert!(unconfirmed.is_some());
    assert!(matches!(
        reference_rpc::refuse_if_paused_among(&state, "base", None),
        Err(Error::NetworkPaused { .. })
    ));
    // The background check agreeing (it never reads the root) leaves the pause; an action-time
    // check that re-reads it and agrees lifts it.
    reference_rpc::record_outcome_bound(
        &state,
        "base",
        SAFE,
        Some("background"),
        chrono::Utc::now().timestamp() + 10,
        &reference_rpc::SpotOutcome::Agreed,
    );
    assert!(reference_rpc::divergence(&state, "base").is_some());
    {
        let (_, to, data, value) = facts().into_iter().find(|f| f.0 == "module root").unwrap();
        configured.lock().unwrap().calls.insert((to, data), value);
    }
    reference_rpc::set_test_references(vec![rpc::serve(honest()).await]);
    tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
    let (_, _, unconfirmed) = check_full(&ctx, "clean").await.unwrap();
    assert!(unconfirmed.is_none(), "confirmed");
    assert_eq!(reference_rpc::divergence(&state, "base"), None, "lifted");
}

/// A configured-side refusal (no answer where the reference has a value) refuses this action only;
/// nothing is recorded.
#[tokio::test]
async fn a_configured_side_refusal_is_not_recorded_as_a_pause() {
    let configured = honest();
    configured.lock().unwrap().withhold_code = true;
    let ctx = ctx_on(configured, Some(honest())).await;
    assert!(check(&ctx, "clean").await.is_err());
    assert_eq!(
        reference_rpc::divergence(&ctx.settings.state_dir(), "base"),
        None
    );
}
