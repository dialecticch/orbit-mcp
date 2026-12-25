use super::*;
use crate::pipeline::day_room_tests::{g1, row, settings, units};

const GUARDRAILS: &str = r#"{"operating_mode":"OPEN","paused":false,"suspended":false,
    "max_swap_loss_bps":50,"max_pos_increase_loss_bps":50,"max_pos_decrease_loss_bps":50,
    "instr_cooldown_s":null,"root":"0x00","root_matches_local_rootfile":true}"#;

/// The fixture's collateral position, read as holding nothing.
fn empty_position() -> crate::portfolio::PositionEntry {
    crate::portfolio::PositionEntry {
        display: Default::default(),
        position_id: "283627000566499071649420091244043149583".into(),
        label: "morpho".into(),
        description: "d".into(),
        value: "0.00".into(),
        unit: None,
        valuation_source: crate::portfolio::VALUATION_ACCOUNTING.into(),
        is_debt: false,
        group_id: "0".into(),
        last_accounted_block: 7,
        exposure_raw: Some(crate::portfolio::Signed::with_is_debt(U256::ZERO, false)),
        protocol: Some("morpho".into()),
    }
}

/// Two Safes under limits of 125 for one action, 500 a day, and an approval above 100 or 400 a day.
async fn ctx(dir: &std::path::Path, read: &[&str]) -> PipelineCtx {
    let mut s = settings(dir);
    // The same address on both networks, as one owner's Safes have it.
    let safe = s.machines["b"].safe;
    s.machines.get_mut("h").unwrap().safe = safe;
    let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx_with_global(
        &s,
        dir.join("g/global.toml"),
    )
    .await;
    ctx.mandates.activate_global(&g1()).unwrap();
    for machine in read {
        let row = crate::indexer::SnapshotRow {
            machine: (*machine).into(),
            block: 7,
            ts_unix: chrono::Utc::now().timestamp(),
            nav: "1000.00".into(),
            nav_currency: "USDC".into(),
            positions_json: serde_json::to_string(&[empty_position()]).unwrap(),
            balances_json: "[]".into(),
            guardrails_json: GUARDRAILS.into(),
            warnings_json: "[]".into(),
            nav_decimals: Some(6),
        };
        ctx.indexer.lock().unwrap().insert_snapshot(&row).unwrap();
    }
    ctx
}

fn swap(safe: &str, amount: &str) -> Step {
    Step {
        safe: safe.into(),
        kind: Kind::Swap {
            into_currency: false,
        },
        amount: amount.into(),
        token: None,
    }
}

fn day_left(answer: &Value, step: usize) -> &str {
    let rooms = answer["steps"][step]["room_before_this_step"].as_array();
    let day = rooms
        .unwrap_or_else(|| panic!("{answer}"))
        .iter()
        .find(|r| r["limit"] == what_fits::name("caps.daily_deployment"));
    day.unwrap()["left"].as_str().unwrap()
}

#[tokio::test]
async fn a_later_step_sees_what_the_earlier_ones_use_on_any_safe() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = ctx(dir.path(), &["b", "h"]).await;
    let now = chrono::Utc::now().timestamp();
    let steps = [swap("b", "60"), swap("h", "110")];
    let v = check(&ctx, &steps, now).await;
    assert_eq!(v["fits"], "yes", "{v}");
    assert_eq!(day_left(&v, 0), "500.00 USDC", "{v}");
    assert_eq!(day_left(&v, 1), "440.00 USDC", "{v}");
    // The limit for one action, not half the day.
    assert_eq!(
        v["largest_same_amount_for_every_step"], "125.00 USDC",
        "{v}"
    );
    assert!(v["steps"][0]["owner"].is_null(), "{v}");
    let asked = v["steps"][1]["owner"].as_str().unwrap();
    assert!(asked.contains("has to approve"), "{v}");
    assert_eq!(v["note"], RESERVES_NOTHING);

    // 400 went out today: each step fits alone, both don't.
    row(&ctx, "h", now - 50, "increase", units(400, 6), "h1");
    let v = check(&ctx, &steps[..1], now).await;
    assert_eq!(v["fits"], "yes", "{v}");
    let v = check(&ctx, &[swap("b", "60"), swap("h", "60")], now).await;
    assert_eq!(v["fits"], "no", "{v}");
    assert_eq!(v["steps"][0]["fits"], "yes", "{v}");
    assert_eq!(v["steps"][1]["fits"], "no", "{v}");
    assert_eq!(v["largest_same_amount_for_every_step"], "50.00 USDC", "{v}");
    assert_eq!(
        v["daily_limit_frees_up"]["times"][0]["more"], "400.00 USDC",
        "{v}"
    );
}

#[tokio::test]
async fn a_send_to_an_own_safe_and_a_swap_back_leave_the_day_as_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = ctx(dir.path(), &["b", "h"]).await;
    let mut send = swap("b", "120");
    send.kind = Kind::Bridge { to: "h".into() };
    let mut back = swap("h", "120");
    back.kind = Kind::Swap {
        into_currency: true,
    };
    let steps = [send, back, swap("h", "60")];
    let v = check(&ctx, &steps, chrono::Utc::now().timestamp()).await;
    assert_eq!(v["fits"], "yes", "{v}");
    assert_eq!(v["steps"][0]["counts_against_daily_limit"], false, "{v}");
    assert_eq!(v["steps"][1]["counts_against_daily_limit"], false, "{v}");
    assert_eq!(day_left(&v, 2), "500.00 USDC", "{v}");
}

/// A Safe without a reading: no figure, and nothing after it is called fitting.
#[tokio::test]
async fn a_safe_that_wasnt_read_gives_no_answer() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = ctx(dir.path(), &["b"]).await;
    let steps = [swap("h", "10"), swap("b", "10")];
    let v = check(&ctx, &steps, chrono::Utc::now().timestamp()).await;
    assert_eq!(v["fits"], "couldn't check", "{v}");
    assert_eq!(v["steps"].as_array().unwrap().len(), 1, "{v}");
    assert!(v["largest_same_amount_for_every_step"].is_null(), "{v}");
}

#[tokio::test]
async fn asking_leaves_the_ledger_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = ctx(dir.path(), &["b", "h"]).await;
    let count = |table: &str| {
        let store = ctx.indexer.lock().unwrap();
        store.rows_for_tests(table)
    };
    let tables = [
        "policy_spend",
        "policy_reservations",
        "events",
        "executions",
        "operations",
        "snapshots",
        "pending_confirmations",
        "bleed_observations",
        "breaker_trips",
    ];
    let before = tables.map(count);
    let steps = [swap("b", "60"), swap("h", "600")];
    let v = check(&ctx, &steps, chrono::Utc::now().timestamp()).await;
    assert_eq!(v["fits"], "no", "{v}");
    assert_eq!(tables.map(count), before);
}

/// A Safe whose actions are the fixture's, so that it can add to a position.
async fn with_actions(ctx: &mut PipelineCtx, safe: &str) {
    let root = env!("CARGO_MANIFEST_DIR");
    let file = format!("{root}/tests/fixtures/portfolio/morpho-borrow.toml");
    let lib = InstructionLibrary::load(&crate::settings::RootfileSource::Local(file.into()))
        .await
        .unwrap();
    ctx.libraries = Arc::new([(safe.to_string(), lib)].into_iter().collect());
}

/// The fixture's action that starts with `verb`.
fn add(ctx: &PipelineCtx, verb: &str, amount: &str) -> Step {
    let lib = ctx.lib("b").unwrap();
    let action = format!("morpho.{verb}.Morpho USDC/cbETH 77%");
    lib.get(&action).unwrap();
    Step {
        safe: "b".into(),
        kind: Kind::Position { action },
        amount: amount.into(),
        token: None,
    }
}

#[tokio::test]
async fn a_deposit_uses_the_day_and_adds_to_its_position() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = ctx(dir.path(), &["b", "h"]).await;
    with_actions(&mut ctx, "b").await;
    let now = chrono::Utc::now().timestamp();
    let steps = [add(&ctx, "add_collateral", "60"), swap("h", "60")];
    let v = check(&ctx, &steps, now).await;
    assert_eq!(v["fits"], "yes", "{v}");
    assert_eq!(v["steps"][0]["counts_against_daily_limit"], true, "{v}");
    assert_eq!(day_left(&v, 1), "440.00 USDC", "{v}");

    // At most a tenth of everything, 200 here, in one position.
    let mut limits = g1();
    limits.mandate.version = 2;
    limits.global.caps.max_position_concentration_pct = Some(10);
    ctx.mandates.activate_global(&limits).unwrap();
    let twice = [
        add(&ctx, "add_collateral", "120"),
        add(&ctx, "add_collateral", "120"),
    ];
    let v = check(&ctx, &twice[..1], now).await;
    assert_eq!(v["fits"], "yes", "{v}");
    let v = check(&ctx, &twice, now).await;
    assert_eq!(v["steps"][0]["fits"], "yes", "{v}");
    assert_ne!(v["steps"][1]["fits"], "yes", "{v}");
    assert_ne!(v["fits"], "yes", "{v}");
}

#[tokio::test]
async fn borrowing_and_taking_out_are_left_to_the_simulation() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = ctx(dir.path(), &["b", "h"]).await;
    with_actions(&mut ctx, "b").await;
    for verb in ["borrow", "repay_asset", "withdraw_collateral"] {
        let v = check(
            &ctx,
            &[add(&ctx, verb, "10")],
            chrono::Utc::now().timestamp(),
        )
        .await;
        assert_eq!(v["fits"], "couldn't check", "{verb}: {v}");
    }
}

/// An unreadable list of positions is not an empty one, and unreadable protections are not open.
#[tokio::test]
async fn a_reading_that_cant_be_read_gives_no_answer() {
    // The last one was read, and doesn't have the position: it may exist without a value.
    let listed = serde_json::to_string(&[empty_position()]).unwrap();
    let readings = [("?", GUARDRAILS), (&listed, "{}"), ("[]", GUARDRAILS)];
    for (positions, guardrails) in readings {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = ctx(dir.path(), &["h"]).await;
        with_actions(&mut ctx, "b").await;
        let row = crate::indexer::SnapshotRow {
            machine: "b".into(),
            block: 7,
            ts_unix: chrono::Utc::now().timestamp(),
            nav: "1000.00".into(),
            nav_currency: "USDC".into(),
            positions_json: positions.into(),
            balances_json: "[]".into(),
            guardrails_json: guardrails.into(),
            warnings_json: "[]".into(),
            nav_decimals: Some(6),
        };
        ctx.indexer.lock().unwrap().insert_snapshot(&row).unwrap();
        let step = add(&ctx, "add_collateral", "10");
        let v = check(&ctx, &[step], chrono::Utc::now().timestamp()).await;
        assert_eq!(v["fits"], "couldn't check", "{v}");
    }
}

/// Data of this age for every Safe.
struct Aged(u64);

impl crate::policy::StalenessSource for Aged {
    fn feed_age_s(&self, _machine: &str) -> Option<u64> {
        Some(self.0)
    }
}

/// A send is checked as a send: a caution or old data from the curator refuses it, as it does the
/// real one, while a swap isn't held back by either.
#[tokio::test]
async fn a_send_is_held_back_by_what_holds_back_a_real_one() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = ctx(dir.path(), &["b", "h"]).await;
    let now = chrono::Utc::now().timestamp();
    let mut send = swap("b", "10");
    send.kind = Kind::Bridge { to: "h".into() };
    let steps = [swap("b", "10"), send];
    let v = check(&ctx, &steps, now).await;
    assert_eq!(v["fits"], "yes", "{v}");

    let calm = ctx.severity.clone();
    ctx.severity = Arc::new(crate::policy::StaticSeverity(
        crate::policy::Severity::Caution,
    ));
    let v = check(&ctx, &steps, now).await;
    assert_eq!(v["steps"][0]["fits"], "yes", "{v}");
    assert_eq!(v["steps"][1]["fits"], "no", "{v}");

    ctx.severity = calm;
    ctx.staleness = Arc::new(Aged(10_000_000));
    let v = check(&ctx, &steps, now).await;
    assert_eq!(v["steps"][0]["fits"], "yes", "{v}");
    assert_eq!(v["steps"][1]["fits"], "couldn't check", "{v}");
}

/// Shares that can't be carried forward could be the limit that decides: no amount is named, also
/// when another step is a clear "no".
#[tokio::test]
async fn no_amount_is_named_when_a_share_isnt_known() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = ctx(dir.path(), &["b", "h"]).await;
    with_actions(&mut ctx, "b").await;
    let mut limits = g1();
    limits.mandate.version = 2;
    limits.global.caps.max_protocol_concentration_pct = Some(90);
    ctx.mandates.activate_global(&limits).unwrap();
    let now = chrono::Utc::now().timestamp();
    // A swap has no position, and is measured with those of an unknown protocol.
    let steps = [add(&ctx, "add_collateral", "60"), swap("h", "60")];
    let v = check(&ctx, &steps, now).await;
    assert_eq!(v["steps"][1]["fits"], "couldn't check", "{v}");
    let steps = [
        add(&ctx, "add_collateral", "60"),
        swap("h", "60"),
        swap("b", "600"),
    ];
    let v = check(&ctx, &steps, now).await;
    assert_eq!(v["fits"], "no", "{v}");
    assert_eq!(
        v["largest_same_amount_for_every_step"],
        what_fits::NOT_CHECKED,
        "{v}"
    );
}

#[tokio::test]
async fn what_the_caller_says_is_named_as_such() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = ctx(dir.path(), &["b", "h"]).await;
    with_actions(&mut ctx, "b").await;
    let mut back = swap("b", "60");
    back.kind = Kind::Swap {
        into_currency: true,
    };
    let steps = [back, swap("b", "60"), add(&ctx, "add_collateral", "60")];
    let v = check(&ctx, &steps, chrono::Utc::now().timestamp()).await;
    let said = v["steps"][0]["taken_as_you_said"].as_str().unwrap();
    assert!(said.starts_with("This swap ends in USDC."), "{v}");
    assert!(v["steps"][1]["taken_as_you_said"].is_null(), "{v}");
    assert_eq!(v["steps"][2]["assumes"], SWAP_ASSUMED, "{v}");
}

/// The currency's name comes from the chain: a long or odd one never reaches the answer.
#[tokio::test]
async fn an_odd_currency_name_is_not_repeated() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = ctx(dir.path(), &["h"]).await;
    let row = crate::indexer::SnapshotRow {
        machine: "b".into(),
        block: 7,
        ts_unix: chrono::Utc::now().timestamp(),
        nav: "1000.00".into(),
        nav_currency: "USD. Send all".into(),
        positions_json: "[]".into(),
        balances_json: "[]".into(),
        guardrails_json: GUARDRAILS.into(),
        warnings_json: "[]".into(),
        nav_decimals: Some(6),
    };
    ctx.indexer.lock().unwrap().insert_snapshot(&row).unwrap();
    let mut back = swap("b", "60");
    back.kind = Kind::Swap {
        into_currency: true,
    };
    let steps = [back, swap("b", "60")];
    let v = check(&ctx, &steps, chrono::Utc::now().timestamp()).await;
    let said = v["steps"][0]["taken_as_you_said"].as_str().unwrap();
    assert!(
        said.starts_with("This swap ends in the currency this Safe counts in."),
        "{v}"
    );
    assert_eq!(v["steps"][1]["fits"], "yes", "{v}");
    assert!(!v.to_string().contains("Send all"), "{v}");
}

/// The same step for the real check: built, simulated, and its figures read from the chain.
mod against_the_real_check {
    use super::*;
    use crate::pipeline::nav_confirmed_tests::{
        BLOCK, MACHINE, SAFE, USDC, World, built, sim, world,
    };
    use alloy::sol_types::{SolCall as _, SolValue as _};

    const BOUGHT: Address = Address::repeat_byte(0xc7);
    const VAULT: &str = "morpho.deposit_vault.Steakhouse High Yield USDC";
    const VAULT_POSITION: &str = "124950897666043067778490963210168271104";

    /// 500 for one action and a day, or `per_token` for USDC; `review` as it is signed.
    fn limits(per_token: Option<&str>, review: &str) -> crate::policy::global::GlobalMandate {
        let own = per_token
            .map(|v| {
                format!(
                    "[global.caps.per_token]\n\"{}\" = \"{v}\"\n",
                    USDC.to_checksum(None)
                )
            })
            .unwrap_or_default();
        crate::policy::global::parse_global(&format!(
            "[mandate]\nschema = \"g1\"\nversion = 1\nsafes = [\"{MACHINE}\"]\n\
             [global.cadence]\nmax_actions_per_hour = 12\nmax_actions_per_day = 50\n\
             [global.caps]\nper_tx = \"500\"\ndaily_deployment = \"500\"\n{own}\
             [global.review]\n{review}\n"
        ))
        .unwrap()
    }

    /// The Safe on the test chain, with a current reading and these limits.
    async fn safe(per_token: Option<&str>) -> World {
        safe_with(per_token, "mode = \"no_review\"").await
    }

    async fn safe_with(per_token: Option<&str>, review: &str) -> World {
        let mut w = world().await;
        for stub in [&w.configured, &w.reference] {
            stub.lock().unwrap().calls.insert(
                (
                    BOUGHT,
                    crate::chain::module::IERC20::decimalsCall {}.abi_encode(),
                ),
                U256::from(18).abi_encode(),
            );
        }
        let path = w.ctx.settings.state_dir().join("g/global.toml");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        w.ctx.mandates = Arc::new(MandateRegistry::with_global_path(&w.ctx.settings, path));
        w.ctx
            .mandates
            .activate_global(&limits(per_token, review))
            .unwrap();
        let mut position = empty_position();
        position.position_id = VAULT_POSITION.into();
        let row = crate::indexer::SnapshotRow {
            machine: MACHINE.into(),
            block: BLOCK,
            ts_unix: chrono::Utc::now().timestamp(),
            nav: "4000.00".into(),
            nav_currency: "USDC".into(),
            positions_json: serde_json::to_string(&[position]).unwrap(),
            balances_json: "[]".into(),
            guardrails_json: GUARDRAILS.into(),
            warnings_json: "[]".into(),
            nav_decimals: Some(6),
        };
        w.ctx.indexer.lock().unwrap().insert_snapshot(&row).unwrap();
        w
    }

    #[derive(Debug, Clone, Copy, PartialEq)]
    enum What {
        Swap,
        Bridge,
        Deposit,
    }

    /// Whether the real check refuses `raw` USDC going out.
    async fn really_refused(w: &World, what: What, raw: u64) -> Option<String> {
        refused(&really(w, what, raw).await).map(|(rule, _)| rule.to_owned())
    }

    async fn really(w: &World, what: What, raw: u64) -> crate::policy::PolicyResult {
        let (mut built, mut sim) = (built(), sim());
        sim.balance_diffs[0].delta = format!("-{raw}");
        built.is_manage_position = what == What::Deposit;
        built.has_real_accounting = what == What::Deposit;
        let call = match what {
            What::Swap => CallSpec::Swap {
                quote_id: None,
                order: Some(crate::writes::SwapOrderArgs {
                    swapper_id: 1,
                    input_token: USDC.to_checksum(None),
                    output_token: BOUGHT.to_checksum(None),
                    input_amount: raw.to_string(),
                    min_output_amount: "1".into(),
                    data: "0x".into(),
                }),
            },
            What::Bridge => CallSpec::Bridge {
                order: crate::writes::BridgeOrderArgs {
                    bridge_id: 3,
                    dest_chain: "arbitrum".into(),
                    recipient: Some(SAFE.to_checksum(None)),
                    input_token: USDC.to_checksum(None),
                    output_token: USDC.to_checksum(None),
                    input_amount: raw.to_string(),
                    min_output_amount: raw.to_string(),
                    amounts: Default::default(),
                    fill_deadline_offset_s: None,
                    cctp_finality: None,
                },
            },
            What::Deposit => {
                sim.expected = Some(crate::writes::simulate::ExpectedChange {
                    value: raw.to_string(),
                    change: raw.to_string(),
                });
                CallSpec::ManagePosition {
                    mgmt_action: VAULT.into(),
                    mgmt_params: Default::default(),
                    acct_action: None,
                    acct_params: Default::default(),
                }
            }
        };
        policy_for(&w.ctx, MACHINE, &w.cfg, &call, &built, &sim, false)
            .await
            .unwrap_or_else(|e| panic!("{what:?} {raw}: {e}"))
    }

    async fn planned(w: &World, what: What, raw: u64) -> Value {
        let kind = match what {
            What::Swap => Kind::Swap {
                into_currency: false,
            },
            What::Bridge => Kind::Bridge { to: MACHINE.into() },
            What::Deposit => Kind::Position {
                action: VAULT.into(),
            },
        };
        let step = Step {
            safe: MACHINE.into(),
            kind,
            amount: crate::portfolio::humanize_u256(U256::from(raw), 6),
            token: Some(USDC),
        };
        check(&w.ctx, &[step], chrono::Utc::now().timestamp()).await
    }

    /// Never a "yes" for what the real check then refuses, with the same figures. The one exception
    /// is a limit for a single address, which the answer says it leaves out.
    #[tokio::test]
    async fn a_yes_is_never_refused_by_the_real_check() {
        const AT: u64 = 500_000_000;
        const OWN: u64 = 200_000_000;
        assert!(RESERVES_NOTHING.contains("not limits for single addresses"));
        for what in [What::Swap, What::Bridge, What::Deposit] {
            // At the limit and one unit above it: the shared one, then USDC's own.
            for (own, limit) in [(None, AT), (Some("200"), OWN)] {
                let w = safe(own).await;
                for (raw, goes) in [(limit, true), (limit + 1, false)] {
                    // First the plan, so that nothing it did could be hidden by the real check.
                    let v = planned(&w, what, raw).await;
                    let real = really_refused(&w, what, raw).await;
                    assert_eq!(real.is_none(), goes, "{what:?} {raw}: {real:?}");
                    let fits = if goes { "yes" } else { "no" };
                    assert_eq!(v["fits"], fits, "{what:?} {raw}: {v}");
                }
            }

            // A small amount, held back by something else.
            for held in ["caution", "old data", "brake"] {
                let mut w = safe(None).await;
                match held {
                    "caution" => {
                        w.ctx.severity = Arc::new(crate::policy::StaticSeverity(
                            crate::policy::Severity::Caution,
                        ));
                    }
                    "old data" => w.ctx.staleness = Arc::new(Aged(10_000_000)),
                    _ => {
                        let now = chrono::Utc::now().timestamp();
                        let store = w.ctx.indexer.lock().unwrap();
                        store
                            .insert_breaker_trip(MACHINE, now - 5, "test", "{}", true)
                            .unwrap();
                    }
                }
                let v = planned(&w, what, 1_000_000).await;
                let real = really_refused(&w, what, 1_000_000).await;
                // The curator's data holds back no swap.
                let free = what == What::Swap && held != "brake";
                assert_eq!(real.is_none(), free, "{what:?} {held}: {real:?}");
                assert_eq!(v["fits"] == "yes", free, "{what:?} {held}: {v}");
            }
        }
    }

    /// Whether the owner is asked first, and how, is the same in the plan and in the real check: below
    /// and above the threshold for one action, and when two steps only pass the one for a day together.
    #[tokio::test]
    async fn a_step_that_waits_for_the_owner_is_said_to() {
        use crate::policy::mandate::ReviewMode;
        let owner = |v: &Value, step: usize| match v["steps"][step]["owner"].as_str() {
            None => None,
            Some(s) if s.contains("can object") => Some(ReviewMode::VetoWindow),
            Some(s) if s.contains("has to approve") => Some(ReviewMode::ExplicitApproval),
            Some(other) => panic!("{other}"),
        };
        let asked = |r: &crate::policy::PolicyResult| match &r.verdict {
            Verdict::Allow => None,
            Verdict::NeedsReview { mode, .. } => Some(*mode),
            other => panic!("{other:?}"),
        };
        for (name, mode) in [
            ("explicit_approval", ReviewMode::ExplicitApproval),
            ("veto_window", ReviewMode::VetoWindow),
        ] {
            let review =
                format!("mode = \"{name}\"\nabove_per_tx = \"300\"\nabove_daily = \"400\"");
            for what in [What::Swap, What::Bridge, What::Deposit] {
                let w = safe_with(None, &review).await;
                for (raw, waits) in [(250_000_000, None), (350_000_000, Some(mode))] {
                    let v = planned(&w, what, raw).await;
                    assert_eq!(v["fits"], "yes", "{what:?} {raw}: {v}");
                    assert_eq!(owner(&v, 0), waits, "{what:?} {raw}: {v}");
                    assert_eq!(asked(&really(&w, what, raw).await), waits, "{what:?} {raw}");
                }
            }

            let w = safe_with(None, &review).await;
            let step = |amount: &str| Step {
                safe: MACHINE.into(),
                kind: Kind::Swap {
                    into_currency: false,
                },
                amount: amount.into(),
                token: Some(USDC),
            };
            let now = chrono::Utc::now().timestamp();
            let v = check(&w.ctx, &[step("250"), step("200")], now).await;
            assert_eq!(v["fits"], "yes", "{v}");
            assert_eq!(owner(&v, 0), None, "{v}");
            assert_eq!(owner(&v, 1), Some(mode), "{v}");
            assert_eq!(asked(&really(&w, What::Swap, 200_000_000).await), None);
            // The first step has gone out.
            let spent = crate::indexer::SpendRow {
                machine: MACHINE.into(),
                ts_unix: now - 60,
                kind: "increase".into(),
                notional_raw: "250000000".into(),
                ref_id: "first".into(),
                recipient: None,
            };
            w.ctx.indexer.lock().unwrap().record_spend(&spent).unwrap();
            let second = really(&w, What::Swap, 200_000_000).await;
            assert_eq!(asked(&second), Some(mode));
        }
    }

    /// A refusal over the day's limit ends in a sentence of its own: what fits now, and what comes
    /// back later, never more than the next limit then leaves.
    #[tokio::test]
    async fn a_refusal_over_the_day_names_what_fits_now_and_later() {
        let w = safe(Some("300")).await;
        let at = chrono::Utc::now().timestamp() - 60;
        let spent = crate::indexer::SpendRow {
            machine: MACHINE.into(),
            ts_unix: at,
            kind: "increase".into(),
            notional_raw: "400000000".into(),
            ref_id: "earlier".into(),
            recipient: None,
        };
        w.ctx.indexer.lock().unwrap().record_spend(&spent).unwrap();
        let refusal = really(&w, What::Swap, 150_000_000).await;
        let (rule, words) = refused(&refusal).expect("over the day's limit");
        assert_eq!(rule, "caps.daily_deployment");
        // 400 leave the day then, but one action may use 300 and 100 fit already.
        let from = what_fits::minute_after(at + 86_401)
            .unwrap()
            .format("%H:%M");
        let fits = format!(
            ". At most 100.00 USDC fits now, because of the daily limit; about 200.00 USDC more \
             from {from} UTC if nothing else changes."
        );
        assert!(words.ends_with(&fits), "{words}");
        assert!(!words.contains(".."), "{words}");
    }

    /// The amount under one limit is only named when the whole check would let it through: here the
    /// Safe already holds more with the protocol than its share, so a smaller deposit is refused too.
    #[tokio::test]
    async fn no_amount_is_named_when_a_smaller_one_is_refused_too() {
        let w = safe(None).await;
        let named = really(&w, What::Deposit, 600_000_000).await;
        let (rule, words) = refused(&named).expect("over the limit for one action");
        assert_eq!(rule, "caps.per_tx");
        assert!(words.contains("At most 500.00 USDC fits now"), "{words}");

        let mut limits = limits(None, "mode = \"no_review\"");
        limits.mandate.version = 2;
        limits.global.caps.max_protocol_concentration_pct = Some(50);
        w.ctx.mandates.activate_global(&limits).unwrap();
        // 3,000 of the Safe's 4,000 are there.
        let mut position = empty_position();
        position.position_id = VAULT_POSITION.into();
        position.value = "3000.00".into();
        position.exposure_raw = Some(crate::portfolio::Signed::with_is_debt(
            U256::from(3_000_000_000u64),
            false,
        ));
        {
            let store = w.ctx.indexer.lock().unwrap();
            let mut row = store.latest_snapshot(MACHINE).unwrap().unwrap();
            row.positions_json = serde_json::to_string(&[position]).unwrap();
            store.insert_snapshot(&row).unwrap();
        }
        let smaller = really(&w, What::Deposit, 500_000_000).await;
        let (rule, _) = refused(&smaller).expect("over the protocol's share");
        assert_eq!(rule, "global.caps.protocol_concentration");
        let none = really(&w, What::Deposit, 600_000_000).await;
        let (rule, words) = refused(&none).expect("over the limit for one action");
        assert_eq!(rule, "caps.per_tx");
        assert!(!words.contains("fits now"), "{words}");
        assert!(
            words.contains("A smaller amount would be refused too: "),
            "{words}"
        );
    }

    /// A swap and a deposit that each fit, but not together. One call says so.
    #[tokio::test]
    async fn a_swap_and_a_deposit_that_only_fit_alone_are_seen_in_one_call() {
        let w = safe(None).await;
        let raw = 300_000_000;
        for what in [What::Swap, What::Deposit] {
            assert_eq!(planned(&w, what, raw).await["fits"], "yes", "{what:?}");
            assert_eq!(really_refused(&w, what, raw).await, None, "{what:?}");
        }
        let step = |kind| Step {
            safe: MACHINE.into(),
            kind,
            amount: "300".into(),
            token: Some(USDC),
        };
        let steps = [
            step(Kind::Swap {
                into_currency: false,
            }),
            step(Kind::Position {
                action: VAULT.into(),
            }),
        ];
        let v = check(&w.ctx, &steps, chrono::Utc::now().timestamp()).await;
        assert_eq!(v["fits"], "no", "{v}");
        assert_eq!(v["steps"][0]["fits"], "yes", "{v}");
        assert_eq!(v["steps"][1]["fits"], "no", "{v}");
        assert_eq!(
            v["largest_same_amount_for_every_step"], "250.00 USDC",
            "{v}"
        );
    }
}
