//! The signed borrowing limit (`max_group_leverage`) judges a borrow by the leverage after it.
use super::*;
use crate::portfolio::{PositionEntry, Signed, VALUATION_ACCOUNTING};

const SAFE_NAME: &str = "usdc_safe";
/// The Morpho market of the fixture rootfile.
const COLLATERAL: &str = "283627000566499071649420091244043149583";
const DEBT: &str = "324760669989022156100234378630396307331";

fn usd(units: u64) -> U256 {
    U256::from(units) * U256::from(1_000_000u64)
}

fn position(id: &str, units: u64, is_debt: bool) -> PositionEntry {
    PositionEntry {
        display: Default::default(),
        position_id: id.into(),
        label: "morpho".into(),
        description: "d".into(),
        value: format!("{units}.00"),
        unit: None,
        valuation_source: VALUATION_ACCOUNTING.into(),
        is_debt,
        group_id: "0".into(),
        last_accounted_block: 1,
        exposure_raw: Some(Signed::with_is_debt(usd(units), is_debt)),
        protocol: Some("morpho".into()),
    }
}

async fn ctx() -> PipelineCtx {
    let root = env!("CARGO_MANIFEST_DIR");
    let file = format!("{root}/tests/fixtures/portfolio/morpho-borrow.toml");
    let toml = format!(
        "[mcp]\n[rpc_urls]\nbase = \"http://127.0.0.1:1\"\n[safes.{SAFE_NAME}]\nchain = \"base\"\n\
         safe = \"0x5aFE00000000000000000000000000000000A001\"\n\
         module = \"0x5AfE00000000000000000000000000000000b001\"\nrootfile = \"local:{file}\"\n"
    );
    let mut settings: crate::settings::Settings = ::config::Config::builder()
        .add_source(::config::File::from_str(&toml, ::config::FileFormat::Toml))
        .build()
        .unwrap()
        .try_deserialize()
        .unwrap();
    settings.state_dir = Some(tempfile::tempdir().unwrap().keep());
    let mut ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx(&settings).await;
    let lib = InstructionLibrary::load(&crate::settings::RootfileSource::Local(file.into()))
        .await
        .unwrap();
    ctx.libraries = std::sync::Arc::new([(SAFE_NAME.to_string(), lib)].into_iter().collect());
    ctx
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// The Safe's saved reading: these positions, and 10,000 USDC in all.
fn save(ctx: &PipelineCtx, positions: &[PositionEntry]) {
    save_at(ctx, positions, 1, now());
}

fn save_at(ctx: &PipelineCtx, positions: &[PositionEntry], block: u64, ts_unix: i64) {
    let row = crate::indexer::SnapshotRow {
        machine: SAFE_NAME.into(),
        block,
        ts_unix,
        nav: "10000.00".into(),
        nav_currency: "USDC".into(),
        positions_json: serde_json::to_string(positions).unwrap(),
        balances_json: "[]".into(),
        guardrails_json: "{}".into(),
        warnings_json: "[]".into(),
        nav_decimals: Some(6),
    };
    ctx.indexer.lock().unwrap().insert_snapshot(&row).unwrap();
}

fn limits(borrowing: &str) -> crate::policy::global::GlobalMandate {
    crate::policy::global::parse_global(&format!(
        "[mandate]\nschema = \"g1\"\nversion = 1\nsafes = [\"{SAFE_NAME}\"]\n\
         [global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\
         [global.caps]\nper_tx = \"100000\"\ndaily_deployment = \"1000000\"\n{borrowing}\n\
         [global.review]\nmode = \"veto_window\"\nabove_per_tx = \"1\"\nabove_daily = \"1\"\n"
    ))
    .unwrap()
}

/// What the pipeline gathers for an action on `id` that leaves it at `after`.
fn action(id: &str, is_debt: bool, after: Option<U256>) -> GatheredFacts {
    GatheredFacts {
        accounting_measured: true,
        facts_unconfirmed: None,
        breaker_cooldown_s: None,
        notional_raw: Some(usd(100)),
        swap_into_accounting: false,
        is_debt_position: is_debt,
        position_id: Some(id.into()),
        nav_raw: None,
        position_value_after_raw: after,
        nav_unavailable_reason: None,
        core_exposure: None,
        core_order_direction: None,
        core_open_position: None,
        core_close_unread: false,
        ccy_decimals: 6,
        acct_ccy: Address::ZERO,
        matrix: None,
        is_core_order: false,
        perp: None,
    }
}

async fn refusal(
    ctx: &PipelineCtx,
    g1: &crate::policy::global::GlobalMandate,
    facts: &GatheredFacts,
    is_increase: bool,
) -> Option<crate::policy::global_eval::Denial> {
    let cfg = ctx.cfg(SAFE_NAME).unwrap().clone();
    global_gate(ctx, SAFE_NAME, &cfg, g1, facts, is_increase, false)
        .await
        .0
}

/// 10,000 put in and 2,000 borrowed is 1.25×; borrowing 3,000 more makes it 2.00×.
#[tokio::test]
async fn a_borrow_over_the_signed_limit_is_refused() {
    let ctx = ctx().await;
    save(
        &ctx,
        &[
            position(COLLATERAL, 10_000, false),
            position(DEBT, 2_000, true),
        ],
    );
    let g1 = limits("max_group_leverage = \"1.40\"");
    let borrow = action(DEBT, true, Some(usd(5_000)));
    let denial = refusal(&ctx, &g1, &borrow, true).await;
    assert_eq!(
        denial.map(|d| d.rule).as_deref(),
        Some("global.caps.max_group_leverage"),
        "limit 1.40, 2.00 after the borrow"
    );
}

#[tokio::test]
async fn a_borrow_up_to_the_limit_goes_through() {
    let ctx = ctx().await;
    save(
        &ctx,
        &[
            position(COLLATERAL, 10_000, false),
            position(DEBT, 2_000, true),
        ],
    );
    // 10,000 ÷ (10,000 − 5,000) is 2.00: exactly at the limit, and one dollar more is over it.
    let g1 = limits("max_group_leverage = \"2\"");
    for (after, over) in [(2_500, false), (5_000, false), (5_001, true)] {
        let denial = refusal(&ctx, &g1, &action(DEBT, true, Some(usd(after))), true).await;
        assert_eq!(denial.is_some(), over, "{after}: {denial:?}");
    }
    // Without the limit nothing of this applies.
    let free = limits("");
    let borrow = action(DEBT, true, Some(usd(9_000)));
    assert_eq!(refusal(&ctx, &free, &borrow, true).await, None);
}

/// The debt has no saved row yet; the signed action names the provider it belongs to.
#[tokio::test]
async fn the_first_borrow_is_judged_too() {
    let ctx = ctx().await;
    save(&ctx, &[position(COLLATERAL, 10_000, false)]);
    let g1 = limits("max_group_leverage = \"1.40\"");
    let small = action(DEBT, true, Some(usd(2_000)));
    assert_eq!(refusal(&ctx, &g1, &small, true).await, None);
    let large = action(DEBT, true, Some(usd(5_000)));
    let denial = refusal(&ctx, &g1, &large, true)
        .await
        .expect("2.00 over 1.40");
    // The answer names the row on the Rules page and offers to open it.
    let place = crate::owner::plain_words::rule_place(&denial.rule).unwrap();
    assert_eq!(place.key, "caps.max_group_leverage");
    assert!(denial.explanation.contains(place.label));
    assert_eq!(denial.rule, "global.caps.max_group_leverage");
    assert!(
        denial.explanation.contains("2.00×") && denial.explanation.contains("1.40×"),
        "{}",
        denial.explanation
    );
}

/// 1× means no borrowing, as the owner page says.
#[tokio::test]
async fn one_times_means_no_borrowing() {
    let ctx = ctx().await;
    save(&ctx, &[position(COLLATERAL, 10_000, false)]);
    let g1 = limits("max_group_leverage = \"1\"");
    let borrow = action(DEBT, true, Some(usd(1)));
    let denial = refusal(&ctx, &g1, &borrow, true).await.expect("refused");
    assert!(
        denial
            .explanation
            .contains("Your limits allow no borrowing"),
        "{}",
        denial.explanation
    );
}

/// Already over the limit: collateral and a repay stay possible.
#[tokio::test]
async fn collateral_and_repaying_are_never_refused_by_it() {
    let ctx = ctx().await;
    save(
        &ctx,
        &[
            position(COLLATERAL, 10_000, false),
            position(DEBT, 8_000, true),
        ],
    );
    let g1 = limits("max_group_leverage = \"1.40\"");
    let collateral = action(COLLATERAL, false, Some(usd(11_000)));
    assert_eq!(refusal(&ctx, &g1, &collateral, true).await, None);
    let repay = action(DEBT, true, Some(usd(7_000)));
    assert_eq!(refusal(&ctx, &g1, &repay, false).await, None);
    // Taking collateral back is an exit, and no limit stands in an exit's way.
    let out = action(COLLATERAL, false, Some(usd(9_000)));
    assert_eq!(refusal(&ctx, &g1, &out, false).await, None);
    // One more borrow is what it refuses.
    let more = action(DEBT, true, Some(usd(8_001)));
    assert!(refusal(&ctx, &g1, &more, true).await.is_some());
}

#[tokio::test]
async fn a_borrow_that_cant_be_measured_is_refused() {
    let g1 = limits("max_group_leverage = \"3\"");
    let rule = "global.caps.max_group_leverage.unverifiable";
    let borrow = action(DEBT, true, Some(usd(100)));
    // Nothing saved at all.
    let ctx = ctx().await;
    let denial = refusal(&ctx, &g1, &borrow, true).await;
    assert_eq!(denial.map(|d| d.rule).as_deref(), Some(rule));
    // The debt after the action is unknown.
    save(&ctx, &[position(COLLATERAL, 10_000, false)]);
    let denial = refusal(&ctx, &g1, &action(DEBT, true, None), true).await;
    assert_eq!(denial.map(|d| d.rule).as_deref(), Some(rule));
    // The collateral has no value.
    let mut unvalued = position(COLLATERAL, 10_000, false);
    unvalued.exposure_raw = None;
    save(&ctx, &[unvalued]);
    let denial = refusal(&ctx, &g1, &borrow, true).await;
    assert_eq!(denial.map(|d| d.rule).as_deref(), Some(rule));
    // Owing as much as was put in is over any limit.
    save(&ctx, &[position(COLLATERAL, 10_000, false)]);
    let all = action(DEBT, true, Some(usd(10_000)));
    let denial = refusal(&ctx, &g1, &all, true).await;
    assert_eq!(
        denial.map(|d| d.rule).as_deref(),
        Some("global.caps.max_group_leverage")
    );
}

/// A send of this Safe, as Orbit records it.
fn sent(ctx: &PipelineCtx, status: &str, block: Option<u64>) {
    let row = crate::indexer::ExecutionRow {
        idempotency_key: format!("{status}-{block:?}"),
        machine: SAFE_NAME.into(),
        initiator: "agent".into(),
        sim_receipt_id: "sim".into(),
        tx_hash: Some("0xab".into()),
        status: status.into(),
        gas_used: None,
        block,
        decoded_events_json: "[]".into(),
        result_json: "{}".into(),
        ts_unix: now(),
        policy_json: None,
    };
    ctx.indexer.lock().unwrap().insert_execution(&row).unwrap();
}

const UNREAD: &str = "global.caps.max_group_leverage.unverifiable";

/// Two borrows a minute apart, 2,500 each on two debts of one provider: 1.33x, then 2.00x. The
/// second is judged on a reading that has the first.
#[tokio::test]
async fn a_second_borrow_is_judged_with_the_first() {
    let ctx = ctx().await;
    let g1 = limits("max_group_leverage = \"1.40\"");
    save(&ctx, &[position(COLLATERAL, 10_000, false)]);
    let borrow = action(DEBT, true, Some(usd(2_500)));
    assert_eq!(refusal(&ctx, &g1, &borrow, true).await, None, "1.33x");

    sent(&ctx, "success", Some(5));
    let reads = std::cell::Cell::new(0);
    borrow_limit::bring_up_to_date(&ctx, SAFE_NAME, || {
        reads.set(reads.get() + 1);
        // The first answer is a reading that was already running when the first borrow went out.
        let block = if reads.get() == 1 { 4 } else { 5 };
        let first = position("77", 2_500, true);
        let ctx = &ctx;
        async move {
            let rows = [position(COLLATERAL, 10_000, false), first];
            save_at(ctx, &rows[..if block == 5 { 2 } else { 1 }], block, now());
        }
    })
    .await;
    assert_eq!(reads.get(), 2);
    let denial = refusal(&ctx, &g1, &borrow, true).await.expect("2.00x");
    assert_eq!(denial.rule, "global.caps.max_group_leverage");
    assert!(
        denial.explanation.contains("2.00×"),
        "{}",
        denial.explanation
    );
}

/// The new reading fails (nothing answers here), so the old one stays: refused, not judged on it.
/// The same for an approved borrow, which is judged by the same call.
#[tokio::test]
async fn a_borrow_is_refused_while_the_reading_misses_an_earlier_send() {
    let g1 = limits("max_group_leverage = \"1.40\"");
    let borrow = action(DEBT, true, Some(usd(2_500)));
    let rows = [position(COLLATERAL, 10_000, false)];
    for (status, block, refused) in [
        ("success", Some(5), true),
        ("success", None, true),
        ("pending", None, true),
        ("unknown_broadcast", None, true),
        ("success", Some(1), false),
        ("reverted", Some(5), false),
        ("lost", None, false),
    ] {
        let ctx = ctx().await;
        save(&ctx, &rows);
        sent(&ctx, status, block);
        let denial = refusal(&ctx, &g1, &borrow, true).await;
        let rule = denial.as_ref().map(|d| d.rule.as_str());
        assert_eq!(rule, refused.then_some(UNREAD), "{status} {block:?}");
        // Nothing else is read again or refused for it.
        let ctx = self::ctx().await;
        save(&ctx, &rows);
        sent(&ctx, status, block);
        let collateral = action(COLLATERAL, false, Some(usd(11_000)));
        assert_eq!(refusal(&ctx, &g1, &collateral, true).await, None);
        let repay = action(DEBT, true, Some(usd(1)));
        assert_eq!(refusal(&ctx, &g1, &repay, false).await, None);
        assert_eq!(refusal(&ctx, &limits(""), &borrow, true).await, None);
        assert!(!crate::owner::first_reading::in_flight(&ctx, SAFE_NAME));
    }
    // Too old, with no send at all.
    let ctx = ctx().await;
    let old = ctx.settings.mcp.poll_interval_s as i64 * 3 + 5;
    save_at(&ctx, &rows, 1, now() - old);
    let denial = refusal(&ctx, &g1, &borrow, true).await;
    assert_eq!(denial.map(|d| d.rule).as_deref(), Some(UNREAD));
    assert!(
        reading_rule(UNREAD),
        "an approved borrow can be approved again"
    );
}

/// A send that has only its pre-send row counts until it is settled.
#[tokio::test]
async fn a_send_without_a_result_counts_as_sent() {
    let ctx = ctx().await;
    let store = ctx.indexer.lock().unwrap();
    let probe = |target: &str| {
        serde_json::json!({"broadcast_probe": {
            "from": Address::ZERO, "chain": "base", "nonce": 1, "target": target,
        }})
    };
    for (status, detail, since, missed) in [
        ("send_unconfirmed", probe("mainnet"), 100, true),
        ("pending", probe("mainnet"), 100, true),
        ("pending", probe("dev"), 100, false),
        ("pending", serde_json::json!({}), 100, false),
        ("manual_check_required", probe("mainnet"), 40, true),
        ("executed_attested", probe("mainnet"), 40, true),
        ("executed_attested", probe("mainnet"), 100, false),
        ("not_executed_attested", probe("mainnet"), 40, false),
    ] {
        let row = crate::indexer::store::OperationRow {
            id: "op".into(),
            machine: SAFE_NAME.into(),
            kind: "execute".into(),
            status: status.into(),
            reason_code: None,
            reason: None,
            remediation: None,
            tx_hash: None,
            detail_json: detail.to_string(),
            created_unix: 50,
            updated_unix: 50,
        };
        store.record_operation(&row).unwrap();
        let got = store.sent_since_reading(SAFE_NAME, 1, since).unwrap();
        assert_eq!(got, missed, "{status} {detail} {since}");
    }
}

/// A reading that never answers holds the borrow, and every send behind it, for 30 s in all.
#[tokio::test(start_paused = true)]
async fn a_reading_that_never_answers_ends_in_a_refusal() {
    let ctx = ctx().await;
    save(&ctx, &[position(COLLATERAL, 10_000, false)]);
    sent(&ctx, "success", Some(5));
    let start = tokio::time::Instant::now();
    borrow_limit::bring_up_to_date(&ctx, SAFE_NAME, std::future::pending::<()>).await;
    let waited = start.elapsed().as_secs();
    assert!((30..32).contains(&waited), "{waited}");
    let g1 = limits("max_group_leverage = \"1.40\"");
    let borrow = action(DEBT, true, Some(usd(2_500)));
    let denial = refusal(&ctx, &g1, &borrow, true).await;
    assert_eq!(denial.map(|d| d.rule).as_deref(), Some(UNREAD));
}

/// Without a real accounting step the module answers 0 for the debt: unknown, not nothing owed.
#[tokio::test]
async fn a_borrow_without_an_accounting_step_is_refused() {
    let ctx = ctx().await;
    save(&ctx, &[position(COLLATERAL, 10_000, false)]);
    let g1 = limits("max_group_leverage = \"1.40\"");
    let mut borrow = action(DEBT, true, Some(U256::ZERO));
    borrow.accounting_measured = false;
    let denial = refusal(&ctx, &g1, &borrow, true).await;
    assert_eq!(denial.map(|d| d.rule).as_deref(), Some(UNREAD));
    // The same borrow, measured.
    let borrow = action(DEBT, true, Some(usd(2_500)));
    assert_eq!(refusal(&ctx, &g1, &borrow, true).await, None);
}

/// A reading saved before the update carries its end, so a send up to one read's time budget
/// before that may be missing from it. A newer one carries its beginning.
#[tokio::test]
async fn a_reading_from_before_the_update_is_never_taken_as_fresher() {
    for (guardrails, current) in [
        ("{}", false),
        ("not json", false),
        (r#"{"in_flight_in_balances":[]}"#, true),
    ] {
        let ctx = ctx().await;
        sent(&ctx, "success", None);
        let read = now() + 5;
        save_at(&ctx, &[position(COLLATERAL, 10_000, false)], 1, read);
        {
            let store = ctx.indexer.lock().unwrap();
            let mut row = store.latest_snapshot(SAFE_NAME).unwrap().unwrap();
            row.guardrails_json = guardrails.into();
            row.block = 2;
            store.insert_snapshot(&row).unwrap();
        }
        let got = borrow_limit::is_current(&ctx, SAFE_NAME, 2, read);
        assert_eq!(got, current, "{guardrails}");
        // Not the saved reading: judged as before.
        assert!(!borrow_limit::is_current(&ctx, SAFE_NAME, 3, read));
    }
}

/// One Safe under two names, its network spelled in two ways: a send under one outdates the
/// other's reading. A network nobody knows is never current; another network doesn't matter.
#[tokio::test]
async fn a_send_under_the_safes_other_name_counts() {
    for (spelling, current) in [
        ("8453", false),
        ("mainnet", true),
        ("no-such-network", false),
    ] {
        let mut ctx = ctx().await;
        let mut other = ctx.settings.machines[SAFE_NAME].clone();
        other.chain = spelling.into();
        ctx.settings.machines.insert("other_name".into(), other);
        save(&ctx, &[position(COLLATERAL, 10_000, false)]);
        let read = now();
        if spelling != "no-such-network" {
            assert!(
                borrow_limit::is_current(&ctx, SAFE_NAME, 1, read),
                "{spelling}: no send yet"
            );
            sent(&ctx, "success", Some(5));
            let store = ctx.indexer.lock().unwrap();
            let mut row = store.executions(Some(SAFE_NAME), 0, 1).unwrap().remove(0);
            row.idempotency_key = "under-the-other-name".into();
            row.machine = "other_name".into();
            store.insert_execution(&row).unwrap();
            store
                .set_execution_status("success-Some(5)", "reverted")
                .unwrap();
        }
        let got = borrow_limit::is_current(&ctx, SAFE_NAME, 1, read);
        assert_eq!(got, current, "{spelling}");
    }
}
