//! HIP-3 venues in the portfolio's Core read: each venue the installed packages declare is read
//! from its own `clearinghouseState{dex}`, shown in the shape of `native_perps` and added to the
//! total only when the account mode leaves no doubt. Mocked Info answers only.
use super::*;
use std::sync::{Arc, Mutex};

/// What the mock answers: the account mode, the default dex's and the venue's account value, and
/// whether the venue read is refused (429).
#[derive(Clone)]
struct Mock {
    mode: &'static str,
    native_value: &'static str,
    venue_value: &'static str,
    venue_refused: bool,
    venue_position: bool,
    /// What `frontendOpenOrders` answers for the venue; `None`: it is refused (429).
    venue_orders: Option<Value>,
}

impl Default for Mock {
    fn default() -> Self {
        Mock {
            mode: "default",
            native_value: "7.93",
            venue_value: "12.0",
            venue_refused: false,
            venue_position: true,
            venue_orders: Some(json!([])),
        }
    }
}

/// An Info mock for one Safe with no subaccounts. Every request body is recorded.
async fn info(
    mock: Arc<Mutex<Mock>>,
) -> (String, Arc<Mutex<Vec<Value>>>, tokio::task::JoinHandle<()>) {
    let seen: Arc<Mutex<Vec<Value>>> = Arc::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let log = seen.clone();
    let handler = move |axum::Json(request): axum::Json<Value>| {
        let mock = mock.lock().unwrap().clone();
        log.lock().unwrap().push(request.clone());
        async move {
            let ok = |v: Value| (axum::http::StatusCode::OK, axum::Json(v));
            match request["type"].as_str().unwrap() {
                "spotMetaAndAssetCtxs" => ok(super::super::hypercore_prices::test_market()),
                "metaAndAssetCtxs" => ok(json!([{"universe": []}, []])),
                "perpDexs" => ok(json!([null, {"name": "xyz"}, {"name": "abc"}])),
                "userAbstraction" => ok(json!(mock.mode)),
                "spotClearinghouseState" => ok(json!({"balances": []})),
                "clearinghouseState" if request["dex"] == json!("xyz") => {
                    if mock.venue_refused {
                        return (
                            axum::http::StatusCode::TOO_MANY_REQUESTS,
                            axum::Json(json!(null)),
                        );
                    }
                    let positions = if mock.venue_position {
                        json!([{"type": "oneWay", "position": {"coin": "xyz:NVDA", "szi": "0.05",
                            "positionValue": "9.1", "entryPx": "180.0", "unrealizedPnl": "0.1",
                            "leverage": {"type": "cross", "value": 5}, "marginUsed": "1.82",
                            "cumFunding": {"allTime": "0.01"}, "returnOnEquity": "0.05"}}])
                    } else {
                        json!([])
                    };
                    ok(
                        json!({"time": now(), "marginSummary": {"accountValue": mock.venue_value,
                        "totalNtlPos": "9.1", "totalMarginUsed": "1.82"}, "withdrawable": "10.18",
                        "assetPositions": positions}),
                    )
                }
                "clearinghouseState" => {
                    assert!(
                        request.get("dex").is_none(),
                        "the default dex read names no dex"
                    );
                    ok(
                        json!({"time": now(), "marginSummary": {"accountValue": mock.native_value,
                        "totalNtlPos": "0"}, "withdrawable": mock.native_value, "assetPositions": []}),
                    )
                }
                "userNonFundingLedgerUpdates" => ok(json!([])),
                "subAccounts" => ok(Value::Null),
                "frontendOpenOrders" if request["dex"] == json!("xyz") => match mock.venue_orders {
                    Some(orders) => ok(orders),
                    None => (
                        axum::http::StatusCode::TOO_MANY_REQUESTS,
                        axum::Json(json!(null)),
                    ),
                },
                "frontendOpenOrders" => ok(json!([])),
                other => panic!("unexpected method {other}"),
            }
        }
    };
    let app = axum::Router::new().route("/", axum::routing::post(handler));
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (endpoint, seen, server)
}

fn count(seen: &Arc<Mutex<Vec<Value>>>, kind: &str, dex: Option<&str>) -> usize {
    seen.lock()
        .unwrap()
        .iter()
        .filter(|r| r["type"] == json!(kind))
        .filter(|r| match dex {
            Some(d) => r["dex"] == json!(d),
            None => r.get("dex").is_none(),
        })
        .count()
}

const SAFE: Address = Address::repeat_byte(2);

#[tokio::test]
async fn venue_money_and_position_are_in_the_total() {
    let (endpoint, seen, server) = info(Arc::new(Mutex::new(Mock::default()))).await;
    let result = read_at_in("hyper", SAFE, &endpoint, None, Ok(vec![1])).await;
    server.abort();
    let master = &result.accounts[0];
    assert_eq!(master.venues.len(), 1);
    let venue = &master.venues[0];
    assert_eq!((venue.venue.as_str(), venue.dex), ("xyz", 1));
    assert!(venue.perps.counts_toward_nav);
    assert_eq!(venue.perps.positions.source, "fresh");
    assert_eq!(venue.perps.reported_equity_usd.as_deref(), Some("12.0"));
    assert_eq!(venue.perps.withdrawable_usd.as_deref(), Some("10.18"));
    assert_eq!(venue.perps.positions.rows[0].coin, "xyz:NVDA");
    // The default dex is unchanged: the venue's value is never folded into it.
    assert_eq!(
        master.native_perps.reported_equity_usd.as_deref(),
        Some("7.93")
    );

    let sleeves = core_sleeves(std::slice::from_ref(&result), now());
    assert_eq!(sleeves.perps_equity_usd, "19.93");
    assert!(!sleeves.partial, "{:?}", sleeves.notes);

    // Shown in the same shape as native perps, labelled by venue.
    let encoded = serde_json::to_value(master).unwrap();
    assert_eq!(encoded["venues"][0]["venue"], json!("xyz"));
    assert_eq!(encoded["venues"][0]["reported_equity_usd"], json!("12.0"));
    assert_eq!(
        encoded["venues"][0]["positions"]["rows"][0]["coin"],
        json!("xyz:NVDA")
    );
    let (known, _) = known_positions(std::slice::from_ref(&result));
    assert!(
        known
            .iter()
            .any(|p| p["coin"] == json!("xyz:NVDA") && p["perp_venue"] == json!("xyz")),
        "{known:?}"
    );
    let s = crate::portfolio::sleeves::sleeves(&[], std::slice::from_ref(&result), now());
    let line = &crate::portfolio::sleeves::summary(&s, std::slice::from_ref(&result))[0];
    assert!(line.contains("xyz:NVDA long 0.05"), "{line}");

    // One Info read per declared venue; the default dex is read once, without `dex`.
    assert_eq!(count(&seen, "clearinghouseState", Some("xyz")), 1);
    assert_eq!(count(&seen, "clearinghouseState", None), 1);
    assert_eq!(count(&seen, "perpDexs", None), 1);
}

/// A stop on the venue's long NVDA (0.05), as Hyperliquid lists it.
fn nvda_stop(size: &str, whole: bool) -> Value {
    json!({"coin": "xyz:NVDA", "side": "A", "limitPx": "150", "sz": size, "oid": 7,
        "isTrigger": true, "triggerPx": "160", "triggerCondition": "Price below 160",
        "orderType": "Stop Market", "isPositionTpsl": whole, "reduceOnly": true, "children": []})
}

/// A position on a venue is judged by the orders on that venue: covered, partly, not at all, and
/// "can't tell" when they can't be read. A stop on another market never counts.
#[tokio::test]
async fn a_venue_position_has_the_stop_its_own_orders_show() {
    let mut other = nvda_stop("0.0", true);
    other["coin"] = json!("xyz:AAPL");
    let mut main_dex = nvda_stop("0.0", true);
    main_dex["coin"] = json!("NVDA");
    let mut take_profit = nvda_stop("0.05", false);
    take_profit["triggerCondition"] = json!("Price above 200");
    take_profit["triggerPx"] = json!("200");
    take_profit["orderType"] = json!("Take Profit Market");
    for (orders, state) in [
        (Some(json!([nvda_stop("0.0", true)])), "protected"),
        (
            Some(json!([take_profit.clone(), nvda_stop("0.05", false)])),
            "protected",
        ),
        (Some(json!([nvda_stop("0.02", false)])), "partly_protected"),
        (Some(json!([])), "no_stop"),
        (Some(json!([take_profit])), "no_stop"),
        (Some(json!([other])), "no_stop"),
        (Some(json!([main_dex])), "cant_tell"),
        (Some(json!({"error": "busy"})), "cant_tell"),
        (None, "cant_tell"),
    ] {
        let mock = Mock {
            venue_orders: orders.clone(),
            ..Mock::default()
        };
        let (endpoint, seen, server) = info(Arc::new(Mutex::new(mock))).await;
        let result = read_at_in("hyper", SAFE, &endpoint, None, Ok(vec![1])).await;
        server.abort();
        let stops = perp_stops(std::slice::from_ref(&result));
        assert_eq!(stops.len(), 1);
        assert_eq!(stops[0]["coin"], "xyz:NVDA");
        assert_eq!(stops[0]["stop"], state, "{orders:?}");
        assert_eq!(count(&seen, "frontendOpenOrders", Some("xyz")), 1);
        // The money is read before the orders and doesn't depend on them.
        assert!(!core_sleeves(std::slice::from_ref(&result), now()).partial);
    }
}

/// Its orders are listed with the others, in words without a currency; a venue without a position
/// costs no request.
#[tokio::test]
async fn a_venues_orders_are_listed_and_read_only_while_it_is_used() {
    let mock = Arc::new(Mutex::new(Mock {
        venue_orders: Some(json!([nvda_stop("0.05", false)])),
        ..Mock::default()
    }));
    let (endpoint, seen, server) = info(mock.clone()).await;
    let result = read_at_in("hyper", SAFE, &endpoint, None, Ok(vec![1])).await;
    let scopes = std::slice::from_ref(&result);
    assert_eq!(
        result.accounts[0].venues[0].open_orders.rows[0].words,
        "Sell 0.05 xyz:NVDA at 150, only reduces, triggers when the price falls to 160"
    );
    assert_eq!(
        open_orders_line(scopes).as_deref(),
        Some("1 open order on Hyperliquid (1 stop).")
    );
    let list = open_orders_list(scopes, &|_, _| "yes");
    assert_eq!(
        (&list[0]["coin"], &list[0]["oid"]),
        (&json!("xyz:NVDA"), &json!(7))
    );
    mock.lock().unwrap().venue_position = false;
    read_at_in("hyper", SAFE, &endpoint, None, Ok(vec![1])).await;
    server.abort();
    assert_eq!(count(&seen, "frontendOpenOrders", Some("xyz")), 1);
}

/// A used venue whose orders weren't read is named, beside the count and without one.
#[tokio::test]
async fn unread_orders_of_a_venue_are_said() {
    let mock = Mock {
        venue_orders: None,
        ..Mock::default()
    };
    let (endpoint, _seen, server) = info(Arc::new(Mutex::new(mock))).await;
    let result = read_at_in("hyper", SAFE, &endpoint, None, Ok(vec![1])).await;
    server.abort();
    let scopes = std::slice::from_ref(&result);
    let venue = venue_label(&result.accounts[0].venues[0]);
    assert_eq!(orders_unread(scopes), std::slice::from_ref(&venue));
    assert_eq!(
        open_orders_line(scopes),
        Some(format!(
            "Orbit couldn't read the open orders on {venue} just now."
        ))
    );
}

#[tokio::test]
async fn venue_names_are_held_between_reads() {
    let (endpoint, seen, server) = info(Arc::new(Mutex::new(Mock::default()))).await;
    read_at_in("hyper", SAFE, &endpoint, None, Ok(vec![1])).await;
    read_at_in("hyper", SAFE, &endpoint, None, Ok(vec![1])).await;
    server.abort();
    assert_eq!(count(&seen, "perpDexs", None), 1, "names come from memory");
    assert_eq!(count(&seen, "clearinghouseState", Some("xyz")), 2);
}

#[tokio::test]
async fn a_venue_that_cannot_be_read_makes_the_total_partial_and_is_named() {
    let mock = Arc::new(Mutex::new(Mock {
        venue_refused: true,
        ..Mock::default()
    }));
    let (endpoint, _seen, server) = info(mock).await;
    let result = read_at_in("hyper", SAFE, &endpoint, None, Ok(vec![1])).await;
    server.abort();
    let venue = &result.accounts[0].venues[0];
    assert_eq!(venue.perps.positions.source, "unavailable");
    let sleeves = core_sleeves(std::slice::from_ref(&result), now());
    assert!(sleeves.partial);
    assert_eq!(sleeves.perps_equity_usd, "7.93");
    assert!(
        sleeves
            .notes
            .iter()
            .any(|n| n.contains("the xyz venue") && n.contains("leaves out")),
        "{:?}",
        sleeves.notes
    );
}

#[tokio::test]
async fn a_failed_venue_read_shows_the_last_good_one_as_cached_and_partial() {
    let mock = Arc::new(Mutex::new(Mock::default()));
    let (endpoint, _seen, server) = info(mock.clone()).await;
    let mut cache = BTreeMap::new();
    let mut first = read_at_in("hyper", SAFE, &endpoint, None, Ok(vec![1])).await;
    reconcile(&mut first, &mut cache, "k");
    mock.lock().unwrap().venue_refused = true;
    let mut second = read_at_in("hyper", SAFE, &endpoint, None, Ok(vec![1])).await;
    reconcile(&mut second, &mut cache, "k");
    server.abort();
    let venue = &second.accounts[0].venues[0];
    assert_eq!(venue.perps.positions.source, "cached");
    assert_eq!(venue.perps.positions.rows[0].coin, "xyz:NVDA");
    let sleeves = core_sleeves(std::slice::from_ref(&second), now());
    assert!(sleeves.partial && sleeves.cached);
    assert_eq!(sleeves.perps_equity_usd, "19.93");
    assert!(
        sleeves.notes.iter().any(|n| n.contains("the xyz venue")),
        "{:?}",
        sleeves.notes
    );
}

#[tokio::test]
async fn unified_mode_shows_the_venue_and_counts_it_only_in_the_spot_balance() {
    let mock = Arc::new(Mutex::new(Mock {
        mode: "unifiedAccount",
        ..Mock::default()
    }));
    let (endpoint, _seen, server) = info(mock).await;
    let result = read_at_in("hyper", SAFE, &endpoint, None, Ok(vec![1])).await;
    server.abort();
    let account = &result.accounts[0];
    for perps in [&account.native_perps, &account.venues[0].perps] {
        assert!(!perps.counts_toward_nav);
        assert!(perps.overlap_reason.is_some());
    }
    assert_eq!(account.venues[0].perps.positions.rows[0].coin, "xyz:NVDA");
    // The spot balance is the whole account in this mode, so nothing is in doubt.
    let sleeves = core_sleeves(std::slice::from_ref(&result), now());
    assert_eq!(
        sleeves.perps_equity_usd,
        crate::portfolio::Signed::ZERO.humanize(18)
    );
    assert!(!sleeves.partial, "{:?}", sleeves.notes);
}

#[tokio::test]
async fn an_unknown_mode_shows_the_venue_and_makes_the_total_partial() {
    let mock = Arc::new(Mutex::new(Mock {
        mode: "aModeOrbitDoesNotKnow",
        ..Mock::default()
    }));
    let (endpoint, _seen, server) = info(mock.clone()).await;
    let result = read_at_in("hyper", SAFE, &endpoint, None, Ok(vec![1])).await;
    assert!(!result.accounts[0].venues[0].perps.counts_toward_nav);
    let sleeves = core_sleeves(std::slice::from_ref(&result), now());
    assert_eq!(sleeves.perps_equity_usd, "7.93", "the venue is not added");
    assert!(sleeves.partial);
    assert!(
        sleeves
            .notes
            .iter()
            .any(|n| n.contains("account mode") && n.contains("the xyz venue")),
        "{:?}",
        sleeves.notes
    );

    // An empty venue in the same mode leaves nothing in doubt.
    {
        let mut m = mock.lock().unwrap();
        m.venue_value = "0.0";
        m.venue_position = false;
    }
    let empty = read_at_in("hyper", SAFE, &endpoint, None, Ok(vec![1])).await;
    server.abort();
    let sleeves = core_sleeves(std::slice::from_ref(&empty), now());
    assert_eq!(sleeves.perps_equity_usd, "7.93");
    assert!(!sleeves.partial, "{:?}", sleeves.notes);
}

#[tokio::test]
async fn no_venue_declared_reads_and_shows_what_it_did_before() {
    let (endpoint, seen, server) = info(Arc::new(Mutex::new(Mock::default()))).await;
    let result = read_at_in("hyper", SAFE, &endpoint, None, Ok(vec![])).await;
    server.abort();
    assert!(result.accounts[0].venues.is_empty());
    assert!(result.issues.is_empty(), "{:?}", result.issues);
    let encoded = serde_json::to_value(&result.accounts[0]).unwrap();
    assert!(encoded.get("venues").is_none());
    assert_eq!(count(&seen, "perpDexs", None), 0);
    assert_eq!(count(&seen, "clearinghouseState", Some("xyz")), 0);
    let sleeves = core_sleeves(std::slice::from_ref(&result), now());
    assert_eq!(sleeves.perps_equity_usd, "7.93");
    assert!(!sleeves.partial, "{:?}", sleeves.notes);
}

#[tokio::test]
async fn unreadable_packages_make_the_total_partial_with_a_plain_note() {
    let (endpoint, _seen, server) = info(Arc::new(Mutex::new(Mock::default()))).await;
    let result = read_at_in(
        "hyper",
        SAFE,
        &endpoint,
        None,
        Err("hyperliquid_packages_unreadable"),
    )
    .await;
    server.abort();
    assert_eq!(result.issues, vec![VENUES_UNREADABLE]);
    let sleeves = core_sleeves(std::slice::from_ref(&result), now());
    assert!(sleeves.partial);
    assert!(
        sleeves.notes.iter().any(|n| n.contains("venues")),
        "{:?}",
        sleeves.notes
    );
}

#[test]
fn declared_venues_leave_out_the_default_dex() {
    use crate::packages::{HyperliquidBlock, HyperliquidDex};
    let dex = |dex: u32| HyperliquidDex {
        dex,
        name: String::new(),
        collateral_token: 0,
        margin_position: None,
    };
    let block = HyperliquidBlock {
        dexes: vec![dex(0), dex(1)],
        markets: vec![],
    };
    assert_eq!(declared_venues(Ok(Some(block))), Ok(vec![1]));
    assert_eq!(declared_venues(Ok(None)), Ok(vec![]));
    assert_eq!(declared_venues(Err("x")), Err("x"));
}

#[test]
fn a_venue_list_drops_bad_names_and_needs_the_default_dex_first() {
    let list = venue_name_list(&json!([null, {"name": "xyz"}, {"name": "bad name"}])).unwrap();
    assert_eq!(list, vec![None, Some("xyz".into()), None]);
    assert!(venue_name_list(&json!([{"name": "xyz"}])).is_none());
    assert!(venue_name_list(&json!({})).is_none());
}
