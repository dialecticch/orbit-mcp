//! The NAV every policy decision divides by (the concentration cap, the breaker's
//! loss threshold, and the HyperCore value it is added to) is recomputed at the
//! facts block from confirmed answers. A stored snapshot inflated through an
//! agent-chosen connection never reaches policy, and a connection that inflates a
//! NAV input at the facts block is refused.
use super::*;
use crate::onboard::{
    reference_rpc,
    rpc_stub_tests_support::{self as rpc, Stub},
};
use crate::portfolio::{Signed, confirmed_nav::NavInputs};
use alloy::sol_types::{SolCall as _, SolValue as _};

pub(super) const SAFE: Address = Address::repeat_byte(0x5a);
const MODULE: Address = Address::repeat_byte(0x6b);
pub(super) const USDC: Address =
    alloy::primitives::address!("833589fcd6edb6e08f4c7c32d4f71b54bda02913");
pub(super) const BLOCK: u64 = 100;
pub(super) const MACHINE: &str = "north";
const ACTION: &str = "morpho.deposit_vault.Gauntlet WETH Balanced";

fn usd(units: u64) -> U256 {
    U256::from(units) * U256::from(1_000_000u64)
}

/// The NAV the chain really holds: 1,000 USDC idle plus 3,000 in positions.
fn honest_nav() -> Signed {
    Signed::credit(usd(4_000))
}

fn base(s: &Stub) {
    use crate::chain::module::{IERC20, IMakinaXModule};
    let mut st = s.lock().unwrap();
    st.owners
        .insert(SAFE, (vec![Address::repeat_byte(0xa1)], 1));
    for (to, data, ret) in [
        (
            MODULE,
            IMakinaXModule::operatingModeCall {}.abi_encode(),
            U256::ZERO.abi_encode(),
        ),
        (
            MODULE,
            IMakinaXModule::accountingCurrencyCall {}.abi_encode(),
            USDC.abi_encode(),
        ),
        (
            USDC,
            IERC20::decimalsCall {}.abi_encode(),
            U256::from(6).abi_encode(),
        ),
    ] {
        st.calls.insert((to, data), ret);
    }
}

/// Every NAV input answered truthfully: 1,000 USDC idle, every other token
/// in the scan universe at zero, and the positions worth 3,000.
fn answer_nav(s: &Stub, inputs: &NavInputs) {
    use crate::chain::module::IERC20;
    let mut st = s.lock().unwrap();
    for &token in &inputs.idle {
        let balance = if token == USDC {
            usd(1_000)
        } else {
            U256::ZERO
        };
        st.calls.insert(
            (token, IERC20::balanceOfCall { account: SAFE }.abi_encode()),
            balance.abi_encode(),
        );
    }
    let batch = inputs
        .batch
        .as_ref()
        .expect("the fixture has accounting positions");
    let mut values = vec![U256::ZERO; inputs.accounting.len()];
    values[0] = usd(3_000);
    st.calls
        .insert((MODULE, batch.data.clone()), values.abi_encode());
}

pub(super) struct World {
    pub(super) ctx: PipelineCtx,
    pub(super) cfg: MachineConfig,
    pub(super) configured: Stub,
    pub(super) reference: Stub,
    inputs: NavInputs,
}

pub(super) async fn world() -> World {
    let configured = rpc::state(BLOCK, 0x11);
    let reference = rpc::state(BLOCK, 0x11);
    base(&configured);
    base(&reference);
    let url = rpc::serve(configured.clone()).await;
    reference_rpc::set_test_references(vec![rpc::serve(reference.clone()).await]);
    let root = env!("CARGO_MANIFEST_DIR");
    let toml = format!(
        r#"
[mcp]
[rpc_urls]
base = "{url}"
[safes.{MACHINE}]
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
    let mut ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&s).await;
    let lib = InstructionLibrary::load(&crate::settings::RootfileSource::Local(
        format!("{root}/tests/fixtures/base_rootfile.toml").into(),
    ))
    .await
    .unwrap();
    ctx.libraries = std::sync::Arc::new([(MACHINE.to_string(), lib)].into_iter().collect());
    let cfg = ctx.cfg(MACHINE).unwrap().clone();
    let inputs = NavInputs::gather(
        &ctx.indexer,
        MACHINE,
        &cfg,
        ctx.lib(MACHINE).unwrap(),
        cfg.read_operator(ctx.operator),
        &ctx.settings,
    );
    answer_nav(&configured, &inputs);
    answer_nav(&reference, &inputs);
    // The stored snapshot: read at latest through the agent's connection,
    // which inflated it 250 times.
    ctx.indexer
        .lock()
        .unwrap()
        .insert_snapshot(&crate::indexer::SnapshotRow {
            machine: MACHINE.into(),
            block: BLOCK - 1,
            ts_unix: chrono::Utc::now().timestamp(),
            nav: "1000000.00".into(),
            nav_currency: "USDC".into(),
            nav_decimals: Some(6),
            positions_json: "[]".into(),
            balances_json: "[]".into(),
            guardrails_json: "{}".into(),
            warnings_json: "[]".into(),
        })
        .unwrap();
    World {
        ctx,
        cfg,
        configured,
        reference,
        inputs,
    }
}

fn call() -> CallSpec {
    CallSpec::ManagePosition {
        mgmt_action: ACTION.into(),
        mgmt_params: Default::default(),
        acct_action: None,
        acct_params: Default::default(),
    }
}

pub(super) fn built() -> BuiltCall {
    BuiltCall {
        to: MODULE,
        data: Default::default(),
        value: U256::ZERO,
        label: "manage_position",
        summary_json: "{}".into(),
        affected_tokens: vec![],
        is_manage_position: true,
        has_real_accounting: false,
    }
}

pub(super) fn sim() -> SimulationResult {
    SimulationResult {
        core_writer: None,
        gas_budget: None,
        fork_state: Some("clean".into()),
        fork_state_note: None,
        sim_receipt: crate::writes::SimReceipt {
            id: "sim_nav".into(),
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
            token: format!("{USDC:?}"),
            before: None,
            after: None,
            delta: "-100000000".into(),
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

async fn gather(w: &World) -> Result<GatheredFacts> {
    gather_facts(&w.ctx, MACHINE, &w.cfg, &call(), &built(), &sim(), false).await
}

fn stored_nav(w: &World) -> Signed {
    let row = w
        .ctx
        .indexer
        .lock()
        .unwrap()
        .latest_snapshot(MACHINE)
        .unwrap()
        .unwrap();
    Signed::parse_humanized(&row.nav, 6).unwrap()
}

fn mandate() -> crate::policy::Mandate {
    crate::policy::mandate::parse_mandate(
        r#"
[mandate]
version = 7
machine = "north"
[caps]
per_tx = "500"
daily_deployment = "2000"
max_position_concentration_pct = 25
[cadence]
max_actions_per_hour = 4
max_actions_per_day = 12
[review]
mode = "explicit_approval"
above_per_tx = "250"
above_daily = "1000"
[scope]
allow_debt_positions = false
"#,
    )
    .unwrap()
}

/// The concentration verdict for a 1,200 position after the action, against
/// `nav`: 30% of the honest 4,000, 0.12% of the inflated 1,000,000.
fn concentration(gathered: &GatheredFacts, nav: Option<Signed>) -> Option<String> {
    verdict(&mandate(), &call(), gathered, nav)
}

/// The engine's refusal rule, if any, for `call` against `nav`.
fn verdict(
    m: &crate::policy::Mandate,
    call: &CallSpec,
    gathered: &GatheredFacts,
    nav: Option<Signed>,
) -> Option<String> {
    let (built, sim) = (built(), sim());
    let facts = ActionFacts {
        nav_unavailable_reason: None,
        core_order_direction: None,
        call,
        built: &built,
        sim: &sim,
        notional_raw: Some(usd(100)),
        is_debt_position: false,
        position_id: gathered.position_id.clone(),
        nav_raw: nav,
        position_value_after_raw: Some(usd(1_200)),
        ccy_decimals: 6,
        swap_into_accounting: false,
        matrix: None,
        feed: None,
        manifest_direction: None,
        harvest_refusal: None,
        leaf_recipient: None,
        fixed_recipient: None,
        unread_recipient: None,
        starts_exit: false,
        collect_record_open: None,
        core_open_position: None,
        core_close_unread: false,
        feed_age_s: None,
    };
    let counters = crate::policy::engine::Counters {
        spent_24h_raw: U256::ZERO,
        spent_24h_to_recipient: None,
        unmatched_until: None,
        spend_incomplete: None,
        actions_last_hour: 0,
        actions_last_day: 0,
        breaker: None,
        unmeasured: None,
    };
    match crate::policy::engine::evaluate(
        m,
        &facts,
        &counters,
        crate::policy::sources::StalenessTier::None,
        crate::policy::sources::Severity::Normal,
        "OPEN",
    )
    .verdict
    {
        crate::policy::engine::Verdict::Deny { rule, .. } => Some(rule),
        _ => None,
    }
}

/// An inflated stored snapshot does not loosen the concentration cap: policy
/// divides by the NAV confirmed at the facts block, and the increase that
/// the inflated figure would have let through is refused.
#[tokio::test]
async fn an_inflated_stored_nav_does_not_loosen_the_concentration_cap() {
    let w = world().await;
    let gathered = gather(&w).await.unwrap();
    assert_eq!(gathered.nav_raw, Some(honest_nav()));
    assert_eq!(
        concentration(&gathered, gathered.nav_raw).as_deref(),
        Some("caps.concentration"),
        "30% of the confirmed NAV is over the 25% cap"
    );
    // The figure the agent's connection stored would have passed.
    assert_ne!(
        concentration(&gathered, Some(stored_nav(&w))).as_deref(),
        Some("caps.concentration")
    );
}

/// An inflated stored snapshot does not raise the breaker's loss threshold
/// (bps of NAV): the threshold comes from the confirmed NAV, so losses the
/// inflated figure would have hidden trip the breaker.
#[tokio::test]
async fn an_inflated_stored_nav_does_not_raise_the_breaker_threshold() {
    let w = world().await;
    let gathered = gather(&w).await.unwrap();
    // 3 × 30 = 90 lost in the window, no single action bleeding: over 1.5%
    // of the confirmed 4,000 (60), far under 1.5% of 1,000,000 (15,000).
    let now = chrono::Utc::now().timestamp();
    for i in 0..3 {
        w.ctx
            .indexer
            .lock()
            .unwrap()
            .insert_bleed_observation(&crate::indexer::store::BleedObsRow {
                machine: MACHINE.into(),
                ts_unix: now - 30 + i,
                ref_id: format!("loss{i}"),
                kind: "swap".into(),
                realized_loss_raw: usd(30).to_string(),
                max_allowed_loss_raw: usd(100).to_string(),
                detail_json: "{}".into(),
            })
            .unwrap();
    }
    let m = mandate();
    let with_stored = breaker_for(&w.ctx, MACHINE, &m, Some(stored_nav(&w)), now)
        .unwrap()
        .unwrap();
    assert!(
        !with_stored.state.is_tripped(),
        "the inflated figure hides the losses"
    );
    let status = breaker_for(&w.ctx, MACHINE, &m, gathered.nav_raw, now)
        .unwrap()
        .unwrap();
    match &status.state {
        crate::policy::bleed::BleedState::Tripped { evidence } => {
            assert_eq!(evidence.trigger, "cumulative")
        }
        other => panic!("the confirmed NAV must trip the breaker, got {other:?}"),
    }
}

/// A connection that inflates a NAV input at the facts block itself (an idle
/// balance, or the position values) is refused before policy runs, with its retry
/// remedy.
#[tokio::test]
async fn a_connection_that_inflates_a_nav_input_is_refused() {
    use crate::chain::module::IERC20;
    for lie in ["idle balance", "position values"] {
        let w = world().await;
        let (to, data, wrong) = match lie {
            "idle balance" => (
                USDC,
                IERC20::balanceOfCall { account: SAFE }.abi_encode(),
                usd(1_000_000).abi_encode(),
            ),
            _ => {
                let mut values = vec![U256::ZERO; w.inputs.accounting.len()];
                values[0] = usd(3_000_000);
                (
                    MODULE,
                    w.inputs.batch.clone().unwrap().data,
                    values.abi_encode(),
                )
            }
        };
        w.configured.lock().unwrap().calls.insert((to, data), wrong);
        let Err(Error::PolicyDenied {
            rule,
            explanation,
            remediation,
        }) = gather(&w).await
        else {
            panic!("an inflated {lie} must be refused");
        };
        assert_eq!(rule, "facts.reference", "{lie}");
        assert!(
            explanation.contains("could not confirm"),
            "{lie}: {explanation}"
        );
        assert!(
            remediation
                .unwrap_or_default()
                .contains("Try again in a moment"),
            "{lie}"
        );
    }
}

/// A connection that lies only at the latest block (where the snapshot is
/// read) cannot move the policy NAV: it is read at the facts block.
#[tokio::test]
async fn a_lie_only_at_the_latest_block_never_reaches_the_policy_nav() {
    use crate::chain::module::IERC20;
    let w = world().await;
    let mut values = vec![U256::ZERO; w.inputs.accounting.len()];
    values[0] = usd(3_000_000);
    {
        let mut st = w.configured.lock().unwrap();
        st.latest_calls.insert(
            (USDC, IERC20::balanceOfCall { account: SAFE }.abi_encode()),
            usd(1_000_000).abi_encode(),
        );
        st.latest_calls.insert(
            (MODULE, w.inputs.batch.clone().unwrap().data),
            values.abi_encode(),
        );
    }
    assert_eq!(gather(&w).await.unwrap().nav_raw, Some(honest_nav()));
}

/// No reference reached (a network outage): the NAV is the connection's own, and
/// the facts are marked unconfirmed (`reference_unavailable_tests`).
#[tokio::test]
async fn no_reference_leaves_the_nav_unconfirmed() {
    let w = world().await;
    reference_rpc::set_test_references(vec!["http://127.0.0.1:1".into()]);
    let gathered = gather(&w).await.unwrap();
    assert!(
        gathered.facts_unconfirmed.as_deref().is_some_and(
            |why| why.contains("could be reached") || why.contains("could not be asked")
        ),
        "{:?}",
        gathered.facts_unconfirmed
    );
}

/// HyperCore: a perp increase counts the Hyperliquid account (read through the
/// confirming scope at the order's pinned block) into the EVM NAV, which is the
/// confirmed one at the facts block, never the stored snapshot. The settlement
/// rule compares with the facts block, the block the EVM figure was read at.
#[test]
fn the_hypercore_value_is_added_to_the_confirmed_nav_at_the_facts_block() {
    let exposure = core_perp::CoreExposure {
        account_value: usd(500),
        position_margin_after: usd(100),
        account_margin_after: usd(100),
        protocol: "hyperliquid".into(),
        block: BLOCK + 1,
        block_hash: None,
        dex_count: 1,
        declared_dexes: vec![(0, String::new())],
        conversion_price: U256::from(1_000_000u64),
        block_timestamp: 0,
        info: String::new(),
        spot: false,
    };
    // The EVM figure is the confirmed one; the stored snapshot (1,000,000)
    // is not an input at all.
    let counted = core_perp::count_into_safe(
        Some(Ok(exposure.clone())),
        || Ok::<_, ()>(Vec::new()),
        Some(BLOCK),
        Some(honest_nav()),
        None,
    );
    assert_eq!(counted.nav, Some(Signed::credit(usd(4_500))));
    // An EVM figure read after the pinned Core block cannot be added to it.
    let later = core_perp::count_into_safe(
        Some(Ok(exposure)),
        || Ok::<_, ()>(Vec::new()),
        Some(BLOCK + 2),
        Some(honest_nav()),
        None,
    );
    assert_eq!(later.nav, None);

    // The wiring: gather_facts feeds count_into_safe the confirmed NAV and
    // the facts block, and reads no stored NAV for policy.
    const SRC: &str = include_str!("mod.rs");
    let prod = SRC.split("\n#[cfg(test)]\nmod ").next().unwrap_or(SRC);
    let start = prod.find("pub async fn gather_facts(").unwrap();
    let body = &prod[start..];
    let body = &body[..body.find("\n}\n").unwrap()];
    assert!(body.contains("confirmed_nav::nav_at(&facts, cfg.module, cfg.safe, n)"));
    assert!(body.contains("let snapshot_block = Some(facts.block);"));
    let flat: String = body.split_whitespace().collect();
    assert!(flat.contains("snapshot_block,nav_raw,core.gross_after,"));
    assert!(
        !body.contains("latest_snapshot("),
        "no stored NAV reaches policy"
    );
}

/// The one NAV policy_with (the body of policy_for) has (the gathered, confirmed one) is what both the
/// concentration cap and the breaker read.
#[test]
fn policy_reads_only_the_gathered_nav() {
    const SRC: &str = include_str!("mod.rs");
    let prod = SRC.split("\n#[cfg(test)]\nmod ").next().unwrap_or(SRC);
    let start = prod.find("\nasync fn policy_with(").unwrap();
    let body = &prod[start..];
    let body = &body[..body.find("\n}\n").unwrap()];
    let flat: String = body.split_whitespace().collect();
    assert!(flat.contains(
        "breaker_with(ctx,machine,&mandate,gathered.nav_raw,gathered.breaker_cooldown_s,"
    ));
    assert!(body.contains("nav_raw: gathered.nav_raw,"));
    assert!(!body.contains("latest_snapshot("));
}

// ── Bridge and breaker cases ─────────────────────────────────────────────

const SEND: alloy::primitives::B256 = alloy::primitives::B256::repeat_byte(0x99);
/// The shipped Across spoke pool on Base: local configuration, the only
/// address a Base Across send's tokens may enter.
const SPOKE: Address = alloy::primitives::address!("09aea4b2242abC8bb4BB78D537A67a245A7bEC64");
const AGENT: Address = Address::repeat_byte(0xee);

/// A bridge send of 500 USDC in the ledger, recorded at block 90 from the
/// configured connection's receipt.
fn ledger_send(w: &World) {
    ledger_send_as(w, "op-send");
}

fn ledger_send_as(w: &World, id: &str) {
    let pending = crate::bridges::PendingBridge {
        bridge: "across_v4".into(),
        bridge_id: 1,
        source_chain: "base".into(),
        dest_chain: "arbitrum".into(),
        dest_chain_id: 42161,
        input_token: format!("{USDC:?}"),
        output_token: format!("{USDC:?}"),
        input_amount: usd(500).to_string(),
        min_output_amount: usd(499).to_string(),
        output_amount: usd(499).to_string(),
        recipient: format!("{SAFE:?}"),
        deposit_id: Some("42".into()),
        source_tx: Some(format!("{SEND:?}")),
        sent_block: Some(90),
        sent_unix: chrono::Utc::now().timestamp(),
        // The stubs' blocks carry timestamp 0: well before deadline + grace.
        fill_deadline_unix: Some(0),
        state: crate::bridges::BridgeState::Sent,
        received_tx: None,
        received_amount: None,
        shortfall: None,
        timeout_notified: false,
        dest_scan_from: None,
        dest_scan_window: None,
        refund_scan_from: None,
        dest_scanned_unix: None,
        tracking: None,
        claim_tx: None,
        claim_submitted_unix: None,
        attestation_status: None,
        escalation_notified: false,
        forward_state: None,
        cctp_route: None,
        settled_by: None,
    };
    let now = chrono::Utc::now().timestamp();
    w.ctx
        .indexer
        .lock()
        .unwrap()
        .record_operation(&crate::indexer::store::OperationRow {
            id: id.into(),
            machine: MACHINE.into(),
            kind: "bridge".into(),
            status: "pending".into(),
            reason_code: None,
            reason: None,
            remediation: None,
            tx_hash: Some(format!("{SEND:?}")),
            detail_json: serde_json::to_string(&pending).unwrap(),
            created_unix: now,
            updated_unix: now,
        })
        .unwrap();
}

fn send_receipt(s: &Stub) {
    receipt_moving(
        s,
        &[
            (USDC, SAFE, MODULE, usd(500)),
            (USDC, MODULE, SPOKE, usd(500)),
        ],
    );
}

fn receipt_moving(s: &Stub, transfers: &[(Address, Address, Address, U256)]) {
    let mut receipt = rpc::receipt(SEND, 90, true, &[]);
    for (token, from, to, value) in transfers {
        rpc::push_log(&mut receipt, *token, rpc::transfer_log(*from, *to, *value));
        if *to == SPOKE {
            // The spoke pool's deposit event, with the ledger's deadline (0).
            rpc::push_log(
                &mut receipt,
                SPOKE,
                rpc::across_deposit(*token, *value, SAFE, 0),
            );
        }
    }
    s.lock().unwrap().receipts.insert(SEND, receipt);
}

/// Two ledger rows pointing at one receipt that moved 500 once leave the NAV
/// credited once (4,500, never 5,000).
#[tokio::test]
async fn two_ledger_rows_sharing_one_receipt_are_credited_once() {
    let w = world().await;
    ledger_send_as(&w, "op-a");
    ledger_send_as(&w, "op-b");
    send_receipt(&w.configured);
    send_receipt(&w.reference);
    assert_eq!(
        gather(&w).await.unwrap().nav_raw,
        Some(Signed::credit(usd(4_500)))
    );
}

/// A transfer the search found later is left out of the confirmed NAV until the destination was
/// asked. The NAV stays known: limits don't loosen, and an exit still runs. (A pause only sets a
/// flag; it reads no NAV.)
#[tokio::test]
async fn a_transfer_found_later_is_left_out_and_the_nav_stays_known() {
    let w = world().await;
    ledger_send_as(&w, "cctp-discovered:0xabc:1");
    note_found_later(&w, "cctp-discovered:0xabc:1");
    send_receipt(&w.configured);
    send_receipt(&w.reference);
    let gathered = gather(&w).await.unwrap();
    assert_eq!(gathered.nav_raw, Some(honest_nav()));
    assert_eq!(
        concentration(&gathered, gathered.nav_raw).as_deref(),
        Some("caps.concentration"),
        "no more room than without the transfer"
    );
    let exit = CallSpec::ManagePosition {
        mgmt_action: "aavev3.withdraw_collateral.USDC".into(),
        mgmt_params: Default::default(),
        acct_action: None,
        acct_params: Default::default(),
    };
    let mut m = mandate();
    m.caps.max_position_concentration_pct = None;
    assert_eq!(verdict(&m, &exit, &gathered, gathered.nav_raw), None);
}

/// Without the note (an older version's row, or the destination said it has not arrived) it counts.
#[tokio::test]
async fn a_transfer_found_later_counts_in_the_confirmed_nav_without_the_note() {
    let w = world().await;
    ledger_send_as(&w, "cctp-discovered:0xabc:1");
    send_receipt(&w.configured);
    send_receipt(&w.reference);
    assert_eq!(
        gather(&w).await.unwrap().nav_raw,
        Some(Signed::credit(usd(4_500)))
    );
}

fn note_found_later(w: &World, id: &str) {
    let store = w.ctx.indexer.lock().unwrap();
    let mut row = store.get_operation(id).unwrap().unwrap();
    let mut detail: serde_json::Value = serde_json::from_str(&row.detail_json).unwrap();
    detail["settled_by"] = serde_json::json!(crate::bridges::FOUND_LATER_UNCHECKED);
    row.detail_json = detail.to_string();
    store.record_operation(&row).unwrap();
}

/// 500 USDC sent from the Safe to the agent (or through the module to the agent)
/// is not a bridge send, even on the reference.
#[tokio::test]
async fn a_transfer_to_a_non_bridge_address_is_not_credited() {
    for transfers in [
        vec![(USDC, SAFE, AGENT, usd(500))],
        vec![
            (USDC, SAFE, MODULE, usd(500)),
            (USDC, MODULE, AGENT, usd(500)),
        ],
    ] {
        let w = world().await;
        ledger_send(&w);
        receipt_moving(&w.configured, &transfers);
        receipt_moving(&w.reference, &transfers);
        assert_eq!(gather(&w).await.unwrap().nav_raw, Some(honest_nav()));
    }
}

/// A send whose receipt only the agent's connection has (it dropped the
/// send; the 500 USDC are still idle in the Safe) is not counted a second
/// time as in flight. The same send confirmed by the reference counts.
#[tokio::test]
async fn an_in_flight_send_only_the_agents_connection_reports_is_not_counted() {
    let w = world().await;
    ledger_send(&w);
    send_receipt(&w.configured);
    assert_eq!(gather(&w).await.unwrap().nav_raw, Some(honest_nav()));

    let w = world().await;
    ledger_send(&w);
    send_receipt(&w.configured);
    send_receipt(&w.reference);
    assert_eq!(
        gather(&w).await.unwrap().nav_raw,
        Some(Signed::credit(usd(4_500)))
    );
}

/// The breaker's loss window comes from the cooldown confirmed at the facts block.
/// A stored snapshot that says 1 s is ignored, and a connection that says 1 s at
/// the facts block is refused.
#[tokio::test]
async fn a_fake_one_second_cooldown_is_ignored_or_refused() {
    use crate::chain::module::IMakinaXModule;
    let cooldown = |s: &Stub, v: u64| {
        s.lock().unwrap().calls.insert(
            (
                MODULE,
                IMakinaXModule::instrCooldownDurationCall {}.abi_encode(),
            ),
            U256::from(v).abi_encode(),
        );
    };
    let w = world().await;
    cooldown(&w.configured, 600);
    cooldown(&w.reference, 600);
    // The stored snapshot, read through the agent's connection, says 1 s.
    let mut row = w
        .ctx
        .indexer
        .lock()
        .unwrap()
        .latest_snapshot(MACHINE)
        .unwrap()
        .unwrap();
    row.block = BLOCK;
    row.guardrails_json = r#"{"instr_cooldown_s":1}"#.into();
    w.ctx.indexer.lock().unwrap().insert_snapshot(&row).unwrap();

    let gathered = gather(&w).await.unwrap();
    assert_eq!(gathered.breaker_cooldown_s, Some(600));
    // 3 × 30 lost over the last five minutes: inside 20 × 600 s, outside 20 × 1 s.
    let now = chrono::Utc::now().timestamp();
    for i in 0..3 {
        w.ctx
            .indexer
            .lock()
            .unwrap()
            .insert_bleed_observation(&crate::indexer::store::BleedObsRow {
                machine: MACHINE.into(),
                ts_unix: now - 300 + i * 100,
                ref_id: format!("loss{i}"),
                kind: "swap".into(),
                realized_loss_raw: usd(30).to_string(),
                max_allowed_loss_raw: usd(100).to_string(),
                detail_json: "{}".into(),
            })
            .unwrap();
    }
    let m = mandate();
    let stored = breaker_for(&w.ctx, MACHINE, &m, gathered.nav_raw, now)
        .unwrap()
        .unwrap();
    assert!(
        !stored.state.is_tripped(),
        "the 1 s window hides the losses"
    );
    let confirmed = breaker_with(
        &w.ctx,
        MACHINE,
        &m,
        gathered.nav_raw,
        gathered.breaker_cooldown_s,
        now,
    )
    .unwrap()
    .unwrap();
    assert!(confirmed.state.is_tripped(), "{:?}", confirmed.state);

    // At the facts block itself: refused.
    let w = world().await;
    cooldown(&w.configured, 1);
    cooldown(&w.reference, 600);
    let Err(Error::PolicyDenied { rule, .. }) = gather(&w).await else {
        panic!("a faked cooldown at the facts block must be refused");
    };
    assert_eq!(rule, "facts.reference");
}

/// 4b: a feed-route log the agent's connection invented adds a token whose
/// balance cannot be read, so the NAV is unknown. With no concentration cap,
/// the breaker still refuses the increase; an exit goes through.
#[tokio::test]
async fn an_unknown_nav_refuses_increases_at_the_breaker_and_exits_still_run() {
    let w = world().await;
    let fake = Address::repeat_byte(0x13);
    w.ctx
        .indexer
        .lock()
        .unwrap()
        .insert_event(&crate::indexer::EventRow {
            machine: MACHINE.into(),
            block: BLOCK - 5,
            tx_hash: format!("{:?}", alloy::primitives::B256::repeat_byte(0x13)),
            log_index: 0,
            kind: "FeedRouteRegistered".into(),
            initiator: "external".into(),
            payload_json: serde_json::json!({ "token": format!("{fake:?}") }).to_string(),
            ts_unix: None,
        })
        .unwrap();
    let gathered = gather(&w).await.unwrap();
    assert_eq!(
        gathered.nav_raw, None,
        "the faked route makes the NAV unknown"
    );

    let mut m = mandate();
    m.caps.max_position_concentration_pct = None;
    assert_eq!(
        verdict(&m, &call(), &gathered, gathered.nav_raw).as_deref(),
        Some("circuit_breaker.nav_unknown.nav_unread_safe")
    );
    // A measured non-positive NAV is refused the same way.
    assert_eq!(
        verdict(&m, &call(), &gathered, Some(Signed::ZERO)).as_deref(),
        Some("circuit_breaker.nav_unknown")
    );
    let exit = CallSpec::ManagePosition {
        mgmt_action: "aavev3.withdraw_collateral.USDC".into(),
        mgmt_params: Default::default(),
        acct_action: None,
        acct_params: Default::default(),
    };
    assert_eq!(verdict(&m, &exit, &gathered, gathered.nav_raw), None);
}

/// An Across send whose deadline and grace have passed at the facts
/// block (time read on the reference) is not credited, even with a real
/// source receipt on the reference: a refund to the Safe would only show
/// through the agent's connection.
#[tokio::test]
async fn a_past_deadline_across_send_is_not_credited() {
    let w = world().await;
    ledger_send(&w);
    send_receipt(&w.configured);
    send_receipt(&w.reference);
    let past = u64::try_from(crate::bridges::resolve::TIMEOUT_GRACE_S + 1).unwrap();
    w.configured.lock().unwrap().timestamp = past;
    w.reference.lock().unwrap().timestamp = past;
    assert_eq!(gather(&w).await.unwrap().nav_raw, Some(honest_nav()));
}

/// An open, non-escalated cumulative trip, recorded `secs` ago.
fn record_cumulative_trip(w: &World, now: i64) {
    let evidence = crate::policy::bleed::TripEvidence {
        reason: "many small losses".into(),
        trigger: "cumulative".into(),
        window_s: 600,
        actions: vec![],
        total_window_loss_raw: usd(90).to_string(),
    };
    w.ctx
        .indexer
        .lock()
        .unwrap()
        .insert_breaker_trip(
            MACHINE,
            now - 10,
            "many small losses",
            &serde_json::to_string(&evidence).unwrap(),
            false,
        )
        .unwrap();
}

fn trip_is_open_and_never_reset(w: &World) {
    let g = w.ctx.indexer.lock().unwrap();
    let trip = g.latest_breaker_trip(MACHINE).unwrap().expect("the trip");
    assert_eq!(trip.cleared_unix, None, "the trip must stay open: {trip:?}");
    let resets = g
        .events_between(MACHINE, 0, i64::MAX as u64, 10_000)
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == "BreakerReset")
        .count();
    assert_eq!(resets, 0, "no BreakerReset may be written");
}

/// The portfolio's policy block whose currency read is cut off (the read tool's
/// deadline ran out) has no NAV. It must not evaluate the breaker without its
/// cumulative-loss limit, which would auto-clear a real trip in the ledger. It
/// says the breaker can't be checked and writes nothing.
#[tokio::test]
async fn a_cut_off_currency_read_leaves_a_cumulative_trip_open() {
    use crate::chain::ProvidersExt as _;
    let mut w = world().await;
    // A connection that never answers a contract read: the currency read
    // is cut off by its limit, never answered.
    let (url, server) =
        crate::tools::portfolio_deadline_tests::rpc_that_never_answers(&["eth_call"]).await;
    w.ctx
        .settings
        .rpc_urls
        .insert("base".into(), crate::settings::Endpoints::One(url));
    w.ctx.providers = crate::chain::Providers::from_settings(&w.ctx.settings)
        .await
        .unwrap();
    w.ctx.mandates.activate(MACHINE, &mandate()).unwrap();
    let now = chrono::Utc::now().timestamp();
    record_cumulative_trip(&w, now);
    let cfg = w.ctx.cfg(MACHINE).unwrap().clone();
    let block = portfolio_policy_block(
        &w.ctx,
        MACHINE,
        &cfg,
        "OPEN",
        Some(std::time::Duration::from_millis(50)),
    )
    .await;
    assert_eq!(block["active"], true, "{block}");
    let breaker = &block["derived"]["breaker"];
    assert_eq!(breaker["state"], "unverifiable", "{block}");
    // The open trip still says what it refuses.
    assert_eq!(breaker["open_trip"], true, "{block}");
    assert_eq!(breaker["reason"], BREAKER_UNVERIFIABLE_OPEN_TRIP, "{block}");
    trip_is_open_and_never_reset(&w);
    server.abort();
}

/// A NAV that couldn't be read is not "no limit". The breaker holds an open trip
/// instead of clearing it.
#[tokio::test]
async fn an_unknown_nav_never_auto_clears_a_trip() {
    let w = world().await;
    let now = chrono::Utc::now().timestamp();
    record_cumulative_trip(&w, now);
    let status = breaker_for(&w.ctx, MACHINE, &mandate(), None, now)
        .unwrap()
        .unwrap();
    assert!(status.state.is_tripped(), "{:?}", status.state);
    assert!(!status.owner_reset_required);
    trip_is_open_and_never_reset(&w);
}

/// A NAV that was read but is not positive is the deliberate no-threshold case:
/// the window evaluates without the cumulative arm and a clean window still
/// clears.
#[tokio::test]
async fn a_known_non_positive_nav_still_clears_a_clean_window() {
    let w = world().await;
    let now = chrono::Utc::now().timestamp();
    record_cumulative_trip(&w, now);
    let status = breaker_for(&w.ctx, MACHINE, &mandate(), Some(Signed::ZERO), now)
        .unwrap()
        .unwrap();
    assert!(!status.state.is_tripped(), "{:?}", status.state);
    let g = w.ctx.indexer.lock().unwrap();
    assert!(
        g.latest_breaker_trip(MACHINE)
            .unwrap()
            .unwrap()
            .cleared_unix
            .is_some()
    );
}
