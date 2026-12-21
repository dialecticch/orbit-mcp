use super::*;
#[cfg(feature = "write")]
use crate::policy::bleed::{self, BleedState, CircuitBreaker};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

fn e8(s: &str) -> U256 {
    parse_e8(s).unwrap().1
}

fn fill(tid: u64, time: u64, coin: &str, dir: &str, pnl: &str, fee: &str) -> Value {
    json!({"coin":coin,"px":"100","sz":"1","side":"A","time":time,"dir":dir,
        "closedPnl":pnl,"fee":fee,"tid":tid,"oid":tid,"hash":"0x00","crossed":true,"feeToken":"USDC"})
}

fn funding(time: u64, coin: &str, usdc: &str) -> Value {
    json!({"time":time,"hash":"0x00","delta":{"type":"funding","coin":coin,"usdc":usdc,"szi":"1","fundingRate":"0.0001","nSamples":null}})
}

#[test]
fn decimals_parse_exactly_and_round_losses_up() {
    assert_eq!(
        parse_e8("-12.5"),
        Some((true, U256::from(1_250_000_000u64)))
    );
    assert_eq!(parse_e8("0.00000001"), Some((false, U256::from(1u8))));
    assert_eq!(parse_e8("0.000000011"), Some((false, U256::from(2u8))));
    assert_eq!(parse_e8("-0.0"), Some((false, U256::ZERO)));
    for bad in ["", "-", "1e5", "abc", "1.2.3", "NaN"] {
        assert_eq!(parse_e8(bad), None, "{bad}");
    }
    assert_eq!(e8_text(e8("12.5")), "12.5");
    assert_eq!(e8_text(e8("3")), "3");
}

#[test]
fn realized_losses_and_fees_count_and_profits_never_offset() {
    let rows = vec![
        // A closing loss: closedPnl - fee = -10.5.
        fill(1, 1_000, "ETH", "Close Long", "-10.0", "0.5"),
        // A closing profit: skipped, never netted against the loss.
        fill(2, 1_001, "ETH", "Close Short", "50.0", "0.5"),
        // An opening fill: its fee is realized, a loss of 0.7.
        fill(3, 1_002, "BTC", "Open Long", "0.0", "0.7"),
        // A maker rebate (negative fee) on an opening fill is no loss.
        fill(6, 1_002, "BTC", "Open Long", "0.0", "-0.01"),
        // A small profit eaten by its fee is a loss of 0.2.
        fill(4, 1_003, "BTC", "Close Long", "0.3", "0.5"),
        // Spot is not a perp position.
        fill(5, 1_004, "@107", "Sell", "0.0", "0.1"),
    ];
    let (losses, unknown) = fills_losses(&rows, 0, &[], &BTreeMap::new()).unwrap();
    assert!(unknown.is_empty());
    assert_eq!(losses.len(), 3, "{losses:?}");
    assert_eq!(losses[0].amount_e8, e8("10.5"));
    assert_eq!(losses[0].kind, "hl_fill");
    assert!(losses[0].in_usdc);
    assert_eq!(losses[1].amount_e8, e8("0.7"));
    assert_eq!(losses[2].amount_e8, e8("0.2"));
}

#[test]
fn a_liquidation_is_its_own_kind() {
    let mut row = fill(7, 1_000, "ETH", "Close Long", "-80", "1");
    row["liquidation"] = json!({"liquidatedUser":"0x01","markPx":"90","method":"market"});
    let (losses, _) = fills_losses(&[row], 0, &[], &BTreeMap::new()).unwrap();
    assert_eq!(losses[0].kind, "hl_liquidation");
    assert_eq!(losses[0].amount_e8, e8("81"));
}

#[test]
fn hip3_fills_need_their_dex_margin_token_and_count_only_in_usdc() {
    let rows = vec![
        fill(1, 1_000, "xyz:TSLA", "Close Long", "-5", "0"),
        fill(2, 1_000, "flx:GOLD", "Close Long", "-7", "0"),
    ];
    let (losses, unknown) = fills_losses(&rows, 0, &[], &BTreeMap::new()).unwrap();
    assert!(losses.is_empty());
    assert_eq!(
        unknown,
        BTreeSet::from(["flx".to_owned(), "xyz".to_owned()])
    );
    let usdc = BTreeMap::from([("xyz".to_owned(), true), ("flx".to_owned(), false)]);
    let (losses, unknown) = fills_losses(&rows, 0, &[], &usdc).unwrap();
    assert!(unknown.is_empty());
    assert!(losses[0].in_usdc, "xyz is margined in USDC");
    assert!(!losses[1].in_usdc, "flx is not: reported, never counted");
}

#[test]
fn the_cursor_and_its_seen_set_never_take_a_row_twice() {
    let rows = vec![
        fill(1, 999, "ETH", "Close Long", "-1", "0"),
        fill(2, 1_000, "ETH", "Close Long", "-2", "0"),
        fill(3, 1_000, "ETH", "Close Long", "-3", "0"),
    ];
    let seen = vec!["hl:tid:2".to_owned()];
    let (losses, _) = fills_losses(&rows, 1_000, &seen, &BTreeMap::new()).unwrap();
    assert_eq!(losses.len(), 1);
    assert_eq!(losses[0].ref_id, "hl:tid:3");
}

#[test]
fn an_unreadable_row_fails_the_page_never_reads_as_clean() {
    let mut row = fill(1, 1_000, "ETH", "Close Long", "-1", "0");
    row["closedPnl"] = json!("lots");
    assert!(fills_losses(&[row], 0, &[], &BTreeMap::new()).is_err());
    let mut row = funding(1_000, "ETH", "-1");
    row["delta"]["usdc"] = json!(null);
    assert!(funding_losses(&[row], 0, &[], &BTreeMap::new()).is_err());
}

#[test]
fn only_negative_funding_is_a_loss() {
    let rows = vec![
        funding(1_000, "ETH", "-0.25"),
        funding(1_000, "BTC", "0.40"),
    ];
    let (losses, _) = funding_losses(&rows, 0, &[], &BTreeMap::new()).unwrap();
    assert_eq!(losses.len(), 1);
    assert_eq!(losses[0].kind, "hl_funding");
    assert_eq!(losses[0].amount_e8, e8("0.25"));
}

fn watch_with(losses: &[(i64, &str, bool)]) -> Watch {
    Watch {
        last_try_unix: Some(1_000),
        last_read_unix: Some(1_000),
        losses: losses
            .iter()
            .enumerate()
            .map(|(i, (ts, amount, in_usdc))| Loss {
                ts_unix: *ts,
                ref_id: format!("hl:tid:{i}"),
                kind: "hl_fill".into(),
                coin: "ETH".into(),
                amount_e8: e8(amount),
                in_usdc: *in_usdc,
            })
            .collect(),
        ..Watch::default()
    }
}

#[cfg(feature = "write")]
#[test]
fn realized_losses_add_up_to_a_cumulative_trip_and_never_a_strike() {
    let w = watch_with(&[
        (990, "4", true),
        (991, "4", true),
        (992, "4", true),
        (993, "4", true),
        (994, "99", false),
    ]);
    let obs = breaker_observations(&w, HYPEREVM_USDC);
    assert_eq!(obs.len(), 4, "a loss not in USDC is never counted");
    assert!(obs.iter().all(|o| o.max_allowed_loss_raw.is_zero()));
    assert_eq!(obs[0].realized_loss_raw, U256::from(4_000_000u64));
    let rules = CircuitBreaker::default();
    // No window limit: four losses are no strikes.
    assert!(matches!(
        bleed::evaluate(&obs, 1_000, 60, &rules, None),
        BleedState::Ok
    ));
    // A 15 USDC window limit: 16 trips it, cumulatively.
    match bleed::evaluate(&obs, 1_000, 60, &rules, Some(U256::from(15_000_000u64))) {
        BleedState::Tripped { evidence } => assert_eq!(evidence.trigger, "cumulative"),
        other => panic!("{other:?}"),
    }
    // Another accounting currency: alert only.
    assert!(breaker_observations(&w, Address::repeat_byte(1)).is_empty());
}

#[cfg(feature = "write")]
#[test]
fn usdc_conversion_rounds_a_loss_up() {
    let w = watch_with(&[(990, "0.00000001", true)]);
    let obs = breaker_observations(&w, HYPEREVM_USDC);
    assert_eq!(obs[0].realized_loss_raw, U256::from(1u8));
}

#[test]
fn status_words_say_what_is_counted_and_what_is_only_shown() {
    let mut w = watch_with(&[(990, "12.5", true)]);
    w.unrealized_loss_e8 = e8("3");
    let s = status(&w, HYPEREVM_USDC, 1_000, 600);
    assert_eq!(s.realized_loss_usdc.as_deref(), Some("12.5"));
    assert!(s.counted);
    assert!(s.note.contains("lost 12.5 USDC"), "{}", s.note);
    assert!(
        s.note
            .contains("They count toward your loss limit, like losses on your Safe."),
        "{}",
        s.note
    );
    assert!(s.note.contains("down 3 USDC"), "{}", s.note);
    assert!(
        s.note.contains("This is shown only and never counted."),
        "{}",
        s.note
    );

    let s = status(&w, Address::repeat_byte(1), 1_000, 600);
    assert!(!s.counted);
    assert!(s.note.contains("another currency"), "{}", s.note);
    assert!(
        s.note.contains("not counted toward your loss limit"),
        "{}",
        s.note
    );

    // Out of the window: nothing to report.
    let s = status(&watch_with(&[(100, "5", true)]), HYPEREVM_USDC, 1_000, 600);
    assert_eq!(s.note, "No Hyperliquid losses in the current loss window.");

    let w = Watch {
        last_try_unix: Some(1_000),
        unreadable: true,
        ..Watch::default()
    };
    let s = status(&w, HYPEREVM_USDC, 1_000, 600);
    assert!(!s.readable);
    assert_eq!(s.note, CANT_CHECK);
    assert_eq!(s.realized_loss_usdc, None, "a failed read is never a zero");
    for words in [CANT_CHECK, SOURCES_DISAGREE] {
        assert!(!words.contains("0x") && !words.contains('_'));
    }
}

#[test]
fn cadence() {
    assert!(due(None, 100, READ_EVERY_S));
    assert!(!due(Some(100), 159, READ_EVERY_S));
    assert!(due(Some(100), 160, READ_EVERY_S));
    // A clock that went back reads again rather than waiting.
    assert!(due(Some(100), 50, ACCOUNT_EVERY_S));
}

/// A loopback Info API: fills and funding at fixed times, an xyz HIP-3 dex
/// margined in USDC holding a losing position, and a switch that fails every
/// read.
async fn serve(fail: Arc<AtomicBool>) -> String {
    let app = axum::Router::new().route(
        "/info",
        axum::routing::post(move |axum::Json(req): axum::Json<Value>| {
            let fail = fail.clone();
            async move {
                if fail.load(Ordering::SeqCst) {
                    return (axum::http::StatusCode::BAD_GATEWAY, axum::Json(json!({})));
                }
                let from = req["startTime"].as_u64().unwrap_or(0);
                let body = match req["type"].as_str().unwrap() {
                    "userFillsByTime" => json!(
                        [
                            fill(1, 5_000, "ETH", "Close Long", "-10", "0"),
                            fill(2, 6_000, "xyz:TSLA", "Close Short", "-2", "0.5"),
                        ]
                        .into_iter()
                        .filter(|r| r["time"].as_u64().unwrap() >= from)
                        .collect::<Vec<_>>()
                    ),
                    "userFunding" => json!(
                        [funding(5_500, "ETH", "-0.5"), funding(5_600, "BTC", "1")]
                            .into_iter()
                            .filter(|r| r["time"].as_u64().unwrap() >= from)
                            .collect::<Vec<_>>()
                    ),
                    "meta" => {
                        assert_eq!(req["dex"], "xyz");
                        json!({"universe":[{"name":"xyz:TSLA","szDecimals":2}],"collateralToken":0})
                    }
                    // flx is listed, and this account never traded there.
                    "perpDexs" => json!([null, {"name":"xyz"}, {"name":"flx"}]),
                    "userFills" => json!([fill(9, 1_000, "xyz:TSLA", "Open Short", "0", "0.1")]),
                    "clearinghouseState" => match req["dex"].as_str() {
                        None | Some("") => json!({"marginSummary":{"accountValue":"100"},"assetPositions":[]}),
                        Some("xyz") => json!({"marginSummary":{"accountValue":"50"},"assetPositions":[
                            {"type":"oneWay","position":{"coin":"xyz:TSLA","szi":"-3","unrealizedPnl":"-4.25"}}]}),
                        other => panic!("unexpected dex {other:?}"),
                    },
                    "frontendOpenOrders" => json!([
                        {"coin":"xyz:TSLA","isTrigger":true,"orderType":"Stop Market","triggerPx":"300"},
                        {"coin":"xyz:TSLA","isTrigger":false,"orderType":"Limit","triggerPx":"0"}]),
                    other => panic!("unexpected read {other}"),
                };
                (axum::http::StatusCode::OK, axum::Json(body))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/info", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    url
}

/// A first check that fails keeps its start: the losses made before the first
/// check that works still count, also when Orbit's watchdog restarted between.
#[tokio::test]
async fn losses_before_the_first_check_that_works_still_count() {
    let fail = Arc::new(AtomicBool::new(true));
    let url = serve(fail.clone()).await;
    let safe = Address::repeat_byte(0x0f);
    let mut w = Watch::default();
    assert!(
        read_losses(&mut w, safe, &url, 4_000)
            .await
            .became_unreadable
    );
    let mut w: Watch = serde_json::from_value(serde_json::to_value(&w).unwrap()).unwrap();
    fail.store(false, Ordering::SeqCst);
    let found = read_losses(&mut w, safe, &url, 7_000).await;
    let mut ids: Vec<_> = found.new_losses.iter().map(|l| l.ref_id.clone()).collect();
    ids.sort();
    assert_eq!(ids, ["hl:funding:5500:ETH", "hl:tid:1", "hl:tid:2"]);
}

#[tokio::test]
async fn reads_every_dex_keeps_cursors_across_restarts_and_says_cant_check() {
    let fail = Arc::new(AtomicBool::new(false));
    let url = serve(fail.clone()).await;
    let safe = Address::repeat_byte(0x0f);
    let mut w = Watch {
        fills_from_ms: Some(4_000),
        funding_from_ms: Some(4_000),
        ..Watch::default()
    };
    let found = read_losses(&mut w, safe, &url, 7_000).await;
    assert!(!found.became_unreadable);
    let mut ids: Vec<_> = found.new_losses.iter().map(|l| l.ref_id.clone()).collect();
    ids.sort();
    assert_eq!(ids, ["hl:funding:5500:ETH", "hl:tid:1", "hl:tid:2"]);
    let hip3 = found
        .new_losses
        .iter()
        .find(|l| l.coin == "xyz:TSLA")
        .unwrap();
    assert!(hip3.in_usdc, "xyz is margined in USDC");
    assert_eq!(hip3.amount_e8, e8("2.5"));
    assert_eq!(w.fills_from_ms, Some(6_000));
    assert_eq!(w.funding_from_ms, Some(5_600));

    // A restart reloads the saved watch: nothing is taken twice.
    let mut w: Watch = serde_json::from_value(serde_json::to_value(&w).unwrap()).unwrap();
    let found = read_losses(&mut w, safe, &url, 8_000).await;
    assert!(found.new_losses.is_empty(), "{:?}", found.new_losses);
    assert_eq!(w.losses.len(), 3);
    // Counted once toward the loss limit: 10 + 2.5 + 0.5 USDC.
    #[cfg(feature = "write")]
    {
        let obs = breaker_observations(&w, HYPEREVM_USDC);
        assert_eq!(obs.len(), 3);
        let total = obs.iter().fold(U256::ZERO, |a, o| a + o.realized_loss_raw);
        assert_eq!(total, U256::from(13_000_000u64));
    }

    // Positions on the HIP-3 dex are read; the precompile says the default
    // dex holds nothing, as Info does: no disagreement.
    assert!(!read_account(&mut w, safe, &url, 8, Some(false)).await);
    assert_eq!(w.positions.len(), 1);
    assert_eq!(w.positions[0].dex, "xyz");
    // The cap: flx is listed but never traded here, so it is not read (the
    // mock refuses it) and is said as not checked.
    assert!(w.dexes_seeded);
    assert_eq!(w.dexes_not_checked, 1);
    let s = status(&w, HYPEREVM_USDC, 10, 3_600);
    assert_eq!(s.dexes_not_checked, 1);
    assert!(s.note.contains(&not_checked_words(1)), "{}", s.note);
    assert_eq!(w.unrealized_loss_e8, e8("4.25"));
    // The precompile says the default dex holds positions: flagged once.
    assert!(read_account(&mut w, safe, &url, 9, Some(true)).await);
    assert!(w.sources_disagree);
    assert!(!read_account(&mut w, safe, &url, 10, Some(true)).await);
    // A failed precompile call is no disagreement.
    assert!(!read_account(&mut w, safe, &url, 11, None).await);
    assert!(!w.sources_disagree);

    let stops = armed_stops(safe, &url, &w.positions).await.unwrap();
    assert_eq!(stops.len(), 1);
    assert_eq!(stops[0].trigger_px, "300");

    // A failed read: cursors and losses stay, said once as "can't check".
    fail.store(true, Ordering::SeqCst);
    let before = w.clone();
    let found = read_losses(&mut w, safe, &url, 9_000).await;
    assert!(found.became_unreadable);
    assert!(w.unreadable);
    assert_eq!(
        (w.fills_from_ms, w.funding_from_ms, &w.losses),
        (before.fills_from_ms, before.funding_from_ms, &before.losses)
    );
    assert!(
        !read_losses(&mut w, safe, &url, 10_000)
            .await
            .became_unreadable
    );
    assert!(!read_account(&mut w, safe, &url, 12, Some(false)).await);
    assert!(w.account_unreadable);
    assert_eq!(w.positions, before.positions, "the last snapshot is kept");
    assert!(armed_stops(safe, &url, &w.positions).await.is_none());
    let s = status(&w, HYPEREVM_USDC, 10, 3_600);
    assert!(s.note.starts_with(CANT_CHECK), "{}", s.note);
}

#[test]
fn only_dexes_the_account_uses_are_read_and_the_rest_are_counted() {
    let used = BTreeSet::from(["xyz".to_owned(), "gone".to_owned()]);
    let (names, skipped) = select_dexes(&["xyz", "flx", "km", "xyz"], &used);
    assert_eq!(names, ["", "xyz"], "the default dex is always read");
    assert_eq!(skipped, 2);
    let (names, skipped) = select_dexes(&[], &used);
    assert_eq!((names.len(), skipped), (1, 0));
    assert_eq!(
        not_checked_words(1),
        "Orbit didn't check positions on 1 other Hyperliquid perp market, where this account hasn't traded."
    );
}

#[test]
fn running_out_of_time_is_cant_check_never_a_loss_or_clean() {
    let mut w = watch_with(&[(990, "4", true)]);
    w.positions = vec![Position {
        dex: String::new(),
        coin: "ETH".into(),
        size: "1".into(),
        unrealized_pnl: "-1".into(),
    }];
    let before = w.clone();
    assert!(timed_out(&mut w, 2_000, true, true));
    assert!(w.unreadable && w.account_unreadable);
    assert_eq!(w.last_try_unix, Some(2_000), "the pace holds");
    assert_eq!(w.losses, before.losses, "nothing added, nothing dropped");
    assert_eq!(w.positions, before.positions);
    assert_eq!(
        w.last_read_unix, before.last_read_unix,
        "never read as fresh"
    );
    assert!(!timed_out(&mut w, 2_060, true, false), "said once");
    let s = status(&w, HYPEREVM_USDC, 2_060, 3_600);
    assert!(s.note.starts_with(CANT_CHECK), "{}", s.note);
    assert!(!s.readable);
}

#[cfg(feature = "write")]
#[test]
fn a_timed_out_read_adds_nothing_to_the_breaker() {
    let mut w = watch_with(&[(990, "4", true)]);
    let before = breaker_observations(&w, HYPEREVM_USDC);
    assert!(timed_out(&mut w, 2_000, true, true));
    let after = breaker_observations(&w, HYPEREVM_USDC);
    assert_eq!(after.len(), before.len());
    assert_eq!(after[0].realized_loss_raw, before[0].realized_loss_raw);
}

/// Owner decision Q10: a Safe Orbit set up keeps its accounts in the oracle's US-dollar reference
/// (address(0), 18 decimals). Its USDC-quoted Hyperliquid losses count one to one as dollars,
/// scaled to the reference's decimals, and trip the same window limit.
#[cfg(feature = "write")]
#[test]
fn losses_count_for_a_safe_in_the_us_dollar_reference() {
    let w = watch_with(&[(990, "4", true), (991, "12.5", true), (992, "99", false)]);
    let obs = breaker_observations(&w, Address::ZERO);
    assert_eq!(obs.len(), 2, "a loss not in USDC is never counted");
    let dollar = U256::from(10u64).pow(U256::from(18u8));
    assert_eq!(obs[0].realized_loss_raw, U256::from(4u8) * dollar);
    assert_eq!(
        obs[1].realized_loss_raw,
        U256::from(125u8) * dollar / U256::from(10u8)
    );
    // The smallest Hyperliquid amount scales exactly (no rounding needed at 18 decimals).
    let tiny = breaker_observations(&watch_with(&[(990, "0.00000001", true)]), Address::ZERO);
    assert_eq!(
        tiny[0].realized_loss_raw,
        U256::from(10u64).pow(U256::from(10u8))
    );
    // A 15 dollar window limit at 18 decimals: 16.5 trips it.
    let rules = CircuitBreaker::default();
    match bleed::evaluate(&obs, 1_000, 60, &rules, Some(U256::from(15u8) * dollar)) {
        BleedState::Tripped { evidence } => assert_eq!(evidence.trigger, "cumulative"),
        other => panic!("{other:?}"),
    }
    assert_eq!(counted_decimals(Address::ZERO), Some(18));
    assert_eq!(counted_decimals(Address::repeat_byte(1)), None);
}

#[test]
fn status_says_counted_for_a_safe_in_the_us_dollar_reference() {
    let s = status(
        &watch_with(&[(990, "12.5", true)]),
        Address::ZERO,
        1_000,
        600,
    );
    assert!(s.counted);
    assert!(
        s.note
            .contains("They count toward your loss limit, like losses on your Safe."),
        "{}",
        s.note
    );
}
