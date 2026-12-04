//! `get_perp_market_data` against a stubbed Hyperliquid Info endpoint.
use super::*;
use crate::reads::perp_market_data as data;
use std::sync::{Arc, Mutex};

const HOUR: u64 = 3_600_000;

fn meta() -> Value {
    json!([
        {"universe": [
            {"name": "BTC", "szDecimals": 5, "maxLeverage": 40},
            {"name": "ETH", "szDecimals": 4, "maxLeverage": 25},
            {"name": "OLD", "szDecimals": 2, "maxLeverage": 3, "isDelisted": true}
        ]},
        [
            {"funding": "0.0000125", "openInterest": "100.5", "prevDayPx": "59000.0",
             "dayNtlVlm": "1000000.0", "premium": "0.0001", "oraclePx": "60000.0",
             "markPx": "60006.0", "midPx": "60005.5"},
            {"funding": "-0.00001", "openInterest": "2000", "prevDayPx": "3100.0",
             "dayNtlVlm": "500000.0", "premium": "-0.0002", "oraclePx": "3000.0",
             "markPx": "2997.0", "midPx": "2997.5"},
            {"funding": "0", "openInterest": "0", "markPx": "1.0", "oraclePx": "1.0"}
        ]
    ])
}

fn predicted() -> Value {
    json!([
        ["ETH", [
            ["BinPerp", {"fundingRate": "0.0001", "nextFundingTime": 1}],
            ["HlPerp", {"fundingRate": "0.00002", "nextFundingTime": 1_761_235_200_000u64, "fundingIntervalHours": 1}]
        ]],
        ["BTC", [["HlPerp", null]]]
    ])
}

/// An Info endpoint that answers each request type, or fails the types in
/// `fail` with their status, and records every request.
struct Stub {
    url: String,
    requests: Arc<Mutex<Vec<Value>>>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Stub {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Stub {
    fn of(&self, kind: &str) -> Vec<Value> {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r["type"] == kind)
            .cloned()
            .collect()
    }
}

async fn stub(fail: Vec<(&'static str, u16)>) -> Stub {
    stub_with(fail, false).await
}

/// `huge_candles`: `candleSnapshot` answers with a real-sized body over the
/// 512 KiB bound every Info read has (5000 candles at about 138 bytes each).
async fn stub_with(fail: Vec<(&'static str, u16)>, huge_candles: bool) -> Stub {
    let requests = Arc::new(Mutex::new(Vec::<Value>::new()));
    let seen = requests.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let handler = move |axum::Json(req): axum::Json<Value>| {
        let seen = seen.clone();
        let fail = fail.clone();
        async move {
            seen.lock().unwrap().push(req.clone());
            let kind = req["type"].as_str().unwrap_or_default().to_owned();
            if let Some((_, status)) = fail.iter().find(|(k, _)| *k == kind) {
                return (
                    axum::http::StatusCode::from_u16(*status).unwrap(),
                    axum::Json(json!("refused")),
                );
            }
            let body = match kind.as_str() {
                "metaAndAssetCtxs" => meta(),
                "predictedFundings" => predicted(),
                "fundingHistory" => {
                    let coin = req["coin"].as_str().unwrap_or_default();
                    let start = req["startTime"].as_u64().unwrap();
                    json!([
                        {"coin": coin, "fundingRate": "0.00001", "premium": "0.0001", "time": start + HOUR},
                        {"coin": coin, "fundingRate": "0.00003", "premium": "0.0003", "time": start + 2 * HOUR},
                        {"coin": "OTHER", "fundingRate": "9", "premium": "9", "time": start + 3 * HOUR}
                    ])
                }
                "candleSnapshot" if huge_candles => {
                    let start = req["req"]["startTime"].as_u64().unwrap();
                    Value::Array(
                        (0..5000u64)
                            .map(|i| {
                                json!({"t": start + i * 60_000, "T": start + i * 60_000 + 59_999,
                                    "s": "BTC", "i": "1m", "o": "107123.0", "c": "107130.0",
                                    "h": "107150.0", "l": "107100.0", "v": "12.34567", "n": 123})
                            })
                            .collect(),
                    )
                }
                "candleSnapshot" => {
                    let start = req["req"]["startTime"].as_u64().unwrap();
                    json!([
                        {"t": start, "T": start + HOUR - 1, "s": req["req"]["coin"], "i": req["req"]["interval"],
                         "o": "3000.0", "h": "3010.0", "l": "2990.0", "c": "3005.0", "v": "12.5", "n": 40}
                    ])
                }
                _ => json!(null),
            };
            (axum::http::StatusCode::OK, axum::Json(body))
        }
    };
    let app = axum::Router::new().route("/", axum::routing::post(handler));
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    Stub {
        url,
        requests,
        server,
    }
}

fn args(v: Value) -> PerpMarketDataArgs {
    serde_json::from_value(v).unwrap()
}

/// The answer's JSON and whether it is a tool error.
fn answer(r: CallToolResult) -> (Value, bool) {
    let text = r.content[0].as_text().unwrap().text.clone();
    let error = r.is_error == Some(true);
    if error {
        return (Value::String(text), true);
    }
    assert!(!text.contains('\n'), "#163: the answer is compact JSON");
    (serde_json::from_str(&text).unwrap(), false)
}

async fn call(v: Value, stub: &Stub) -> (Value, bool) {
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    answer(svc.perp_market_data_at(args(v), &stub.url).await.unwrap())
}

#[tokio::test]
async fn symbols_and_exact_refs_resolve_and_misses_say_why_in_plain_words() {
    let s = stub(vec![]).await;
    let (out, error) = call(
        json!({"markets": [
            "eth",
            {"environment": "mainnet", "dex": "", "asset_id": 0, "name": "BTC"},
            {"environment": "mainnet", "dex": "", "asset_id": 5, "name": "BTC"},
            {"environment": "mainnet", "dex": "xyz", "asset_id": 110000, "name": "XYZ"},
            "DOGE"
        ]}),
        &s,
    )
    .await;
    assert!(!error, "{out}");
    let rows = out["markets"].as_array().unwrap();
    assert_eq!(rows.len(), 5);
    assert_eq!(rows[0]["asked"], "eth");
    assert_eq!(
        rows[0]["market"],
        json!({"environment": "mainnet", "dex": "", "asset_id": 1, "name": "ETH"})
    );
    assert_eq!(rows[1]["market"]["name"], "BTC");
    assert_eq!(rows[1]["market"]["asset_id"], 0);
    assert!(
        rows[2]["error"]
            .as_str()
            .unwrap()
            .contains("search_perp_markets")
    );
    // A HIP-3 market is looked up on its own dex (HIP-3, 0.1.15); this stub lists no dexes,
    // so the market isn't found.
    assert!(
        rows[3]["error"]
            .as_str()
            .unwrap()
            .contains("isn't in Hyperliquid's current list"),
        "{}",
        rows[3]
    );
    assert_eq!(s.of("perpDexs").len(), 1);
    assert!(rows[4]["error"].as_str().unwrap().contains("\"DOGE\""));
    for r in &rows[2..] {
        assert!(r.get("current").is_none());
    }
    // One read of the market list and one of predicted funding; no history.
    assert_eq!(s.of("metaAndAssetCtxs").len(), 1);
    assert_eq!(s.of("predictedFundings").len(), 1);
    assert!(s.of("fundingHistory").is_empty());
}

#[tokio::test]
async fn current_figures_carry_funding_basis_open_interest_and_provenance() {
    let s = stub(vec![]).await;
    let (out, _) = call(json!({"markets": ["ETH", "OLD"]}), &s).await;
    let eth = &out["markets"][0]["current"];
    assert_eq!(eth["mark_price"], "2997.0");
    assert_eq!(eth["oracle_price"], "3000.0");
    assert_eq!(eth["mid_price"], "2997.5");
    assert_eq!(eth["premium"], "-0.0002");
    assert_eq!(eth["basis_pct"], json!(-0.1));
    assert_eq!(eth["funding"]["hourly"], "-0.00001");
    assert_eq!(eth["funding"]["annualised_pct"], json!(-8.76));
    assert_eq!(eth["funding"]["predicted_hourly"], "0.00002");
    assert_eq!(eth["funding"]["predicted_annualised_pct"], json!(17.52));
    // The fixture's funding time has passed, so the answer is the next hourly
    // payment after now, never a past time.
    let next =
        chrono::DateTime::parse_from_rfc3339(eth["funding"]["next_payment_at"].as_str().unwrap())
            .unwrap();
    assert!(next > chrono::Utc::now(), "{next}");
    assert_eq!(next.timestamp() % 3600, 0, "{next}");
    assert_eq!(eth["open_interest"], "2000");
    assert_eq!(eth["open_interest_usd"], json!(5_994_000.0));
    assert_eq!(eth["volume_24h_usd"], "500000.0");
    assert_eq!(eth["previous_day_price"], "3100.0");
    assert_eq!(eth["max_leverage"], 25);
    assert!(eth.get("delisted").is_none());
    assert_eq!(out["markets"][1]["current"]["delisted"], true);
    assert!(
        out["markets"][0].get("granted").is_none(),
        "no Safe named, no granted"
    );
    let p = &out["provenance"];
    assert_eq!(p["source"], data::SOURCE);
    assert_eq!(p["endpoint"], s.url.as_str());
    assert_eq!(p["status"], "indicative");
    assert!(p["fetched_at"].as_str().unwrap().ends_with('Z'));
    assert!(p["note"].as_str().unwrap().contains("never use it"));
    assert!(out.get("safe").is_none());
}

#[tokio::test]
async fn a_rate_limit_is_a_plain_tool_error_asked_once_never_a_panic() {
    let s = stub(vec![("metaAndAssetCtxs", 429)]).await;
    let (out, error) = call(json!({"markets": ["ETH"]}), &s).await;
    assert!(error);
    assert_eq!(
        out,
        data::refusal_words(data::InfoFailure::Refused(Some(429)))
    );
    assert!(out.as_str().unwrap().contains("busy"));
    assert_eq!(s.of("metaAndAssetCtxs").len(), 1, "a 429 is not repeated");
}

#[tokio::test]
async fn a_server_error_is_retried_then_said_plainly() {
    let s = stub(vec![("metaAndAssetCtxs", 502)]).await;
    let (out, error) = call(json!({"markets": ["ETH"]}), &s).await;
    assert!(error);
    assert_eq!(
        out,
        data::refusal_words(data::InfoFailure::Refused(Some(502)))
    );
    assert!(!out.as_str().unwrap().contains("502"));
    assert_eq!(s.of("metaAndAssetCtxs").len(), 3);
}

#[tokio::test]
async fn predicted_funding_is_optional() {
    let s = stub(vec![("predictedFundings", 429)]).await;
    let (out, error) = call(json!({"markets": ["ETH"]}), &s).await;
    assert!(!error);
    let f = &out["markets"][0]["current"]["funding"];
    assert_eq!(f["hourly"], "-0.00001");
    assert!(f.get("predicted_hourly").is_none());
    // Only the reads that answered, and the gap said.
    assert_eq!(out["provenance"]["reads"], json!(["metaAndAssetCtxs"]));
    assert!(
        out["provenance"]["predicted_funding"]
            .as_str()
            .unwrap()
            .contains("left out")
    );
}

/// A dense candle window is over the size bound every time. The answer says
/// what to ask instead, never "try again", and funding still answers.
#[tokio::test]
async fn a_candle_window_too_large_to_read_says_what_to_ask_instead() {
    let s = stub_with(vec![], true).await;
    let (out, error) = call(
        json!({"markets": ["BTC"], "history_hours": 720, "candle_interval": "1m"}),
        &s,
    )
    .await;
    assert!(!error, "{out}");
    assert_eq!(
        s.of("candleSnapshot").len(),
        1,
        "an oversize body is not asked again"
    );
    let h = &out["markets"][0]["history"];
    let words = h["candles"]["error"].as_str().unwrap();
    assert!(words.contains("too many candles for one read"), "{words}");
    assert!(words.contains("fewer hours") && words.contains("candle_interval"));
    assert!(!words.to_lowercase().contains("try again"), "{words}");
    assert_eq!(h["funding"]["rows"].as_array().unwrap().len(), 2);
    assert!(h["funding"]["fetched_at"].is_string());
    assert_eq!(
        out["provenance"]["reads"],
        json!(["metaAndAssetCtxs", "predictedFundings", "fundingHistory"])
    );
}

#[tokio::test]
async fn history_reads_the_window_asked_with_a_funding_summary() {
    let s = stub(vec![]).await;
    let before = crate::reads::hypercore::now();
    let (out, error) = call(json!({"markets": ["ETH"], "history_hours": 168}), &s).await;
    assert!(!error, "{out}");
    let f = &s.of("fundingHistory")[0];
    assert_eq!(f["coin"], "ETH");
    let (start, end) = (
        f["startTime"].as_u64().unwrap(),
        f["endTime"].as_u64().unwrap(),
    );
    assert!(end >= before);
    assert_eq!(end - start, 168 * HOUR);
    let c = &s.of("candleSnapshot")[0]["req"];
    assert_eq!(c["interval"], data::DEFAULT_INTERVAL);
    assert_eq!(c["coin"], "ETH");
    let h = &out["markets"][0]["history"];
    assert_eq!(h["hours"], 168);
    let funding = &h["funding"];
    assert_eq!(
        funding["rows"].as_array().unwrap().len(),
        2,
        "other coins left out"
    );
    assert_eq!(funding["rows"][0][1], "0.00001");
    assert_eq!(funding["summary"]["payments"], 2);
    assert_eq!(funding["summary"]["average_hourly"], json!(0.00002));
    assert_eq!(funding["summary"]["average_annualised_pct"], json!(17.52));
    assert!(funding.get("shortened").is_none());
    let candles = &h["candles"];
    assert_eq!(candles["interval"], "1h");
    assert_eq!(
        candles["rows"][0],
        json!([start, "3000.0", "3010.0", "2990.0", "3005.0", "12.5", 40])
    );
    assert!(candles.get("shortened").is_none());
    // Each series carries its own fetch time; reads list what answered.
    assert!(funding["fetched_at"].as_str().unwrap().ends_with('Z'));
    assert!(candles["fetched_at"].as_str().unwrap().ends_with('Z'));
    assert_eq!(
        out["provenance"]["reads"],
        json!([
            "metaAndAssetCtxs",
            "predictedFundings",
            "fundingHistory",
            "candleSnapshot"
        ])
    );
}

#[tokio::test]
async fn a_window_longer_than_one_read_returns_is_shortened_and_says_so() {
    let s = stub(vec![]).await;
    let (out, _) = call(
        json!({"markets": ["BTC"], "history_hours": 720, "candle_interval": "1m"}),
        &s,
    )
    .await;
    let f = &s.of("fundingHistory")[0];
    let span = f["endTime"].as_u64().unwrap() - f["startTime"].as_u64().unwrap();
    assert_eq!(span, data::FUNDING_ROWS_PER_READ * HOUR);
    let c = &s.of("candleSnapshot")[0]["req"];
    let span = c["endTime"].as_u64().unwrap() - c["startTime"].as_u64().unwrap();
    assert_eq!(span, data::CANDLES_AVAILABLE * 60_000);
    let h = &out["markets"][0]["history"];
    assert!(h["funding"]["shortened"].as_str().unwrap().contains("500"));
    assert!(h["candles"]["shortened"].as_str().unwrap().contains("5000"));
}

#[tokio::test]
async fn a_rate_limited_history_read_stops_the_later_ones() {
    let s = stub(vec![("fundingHistory", 429)]).await;
    let (out, error) = call(json!({"markets": ["BTC", "ETH"], "history_hours": 24}), &s).await;
    assert!(!error, "current figures still answer");
    assert_eq!(s.of("fundingHistory").len(), 1, "no read after a 429");
    assert!(s.of("candleSnapshot").is_empty());
    for row in out["markets"].as_array().unwrap() {
        assert!(row["current"]["mark_price"].is_string());
        let h = &row["history"];
        let words = h["funding"]["error"]
            .as_str()
            .or_else(|| h["error"].as_str())
            .unwrap();
        assert!(words.contains("busy"), "{row}");
    }
}

#[tokio::test]
async fn bad_input_is_refused_plainly_before_any_read() {
    let s = stub(vec![]).await;
    let many: Vec<_> = (0..65).map(|i| json!(format!("M{i}"))).collect();
    for (input, words) in [
        (json!({"markets": []}), "at least one market"),
        (json!({"markets": many}), "At most 64"),
        (json!({"markets": [" "]}), "empty"),
        (
            json!({"markets": ["ETH"], "history_hours": 24, "candle_interval": "7m"}),
            "doesn't offer",
        ),
        (
            json!({"markets": ["ETH"], "candle_interval": "1h"}),
            "needs history_hours",
        ),
        (
            json!({"markets": ["ETH"], "history_hours": 0}),
            "at least 1",
        ),
        (json!({"markets": ["ETH"], "safe": "nope"}), "nope"),
    ] {
        let (out, error) = call(input.clone(), &s).await;
        assert!(error, "{input}");
        assert!(out.as_str().unwrap().contains(words), "{input}: {out}");
    }
    assert!(s.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_safe_off_hyperevm_says_granted_is_unknown_and_why() {
    let s = stub(vec![]).await;
    let (out, error) = call(json!({"markets": ["ETH"], "safe": "demo"}), &s).await;
    assert!(!error, "{out}");
    assert_eq!(out["safe"]["name"], "demo");
    assert_eq!(out["safe"]["granted"], "unknown");
    assert_eq!(out["safe"]["note"], NOT_HYPEREVM);
    assert!(out["markets"][0].get("granted").is_none());
}

#[test]
fn granted_markets_are_the_package_s_market_positions_only() {
    let position = |source: &str, key: &str, asset: &str| crate::compose::CaliberPosition {
        position_id: "1".into(),
        group_id: "g".into(),
        description: "d".into(),
        instruction_key: key.into(),
        vars: [("asset".to_string(), asset.to_string())].into(),
        position_tokens: vec![],
        tags: vec![],
        source: source.into(),
        also_from: vec![],
    };
    let set = granted_assets(&[
        position(crate::perp_markets::SOURCE, "hyperliquid-perp", "1"),
        position(crate::perp_markets::SOURCE, "hyperliquid-perp", "7"),
        position(crate::perp_markets::SOURCE, "hyperliquid-cash", "3"),
        position("package:someone/else", "hyperliquid-perp", "4"),
        position(crate::perp_markets::SOURCE, "hyperliquid-perp", "x"),
    ]);
    assert_eq!(set, BTreeSet::from([1, 7]));
}

#[test]
fn window_and_parsing_helpers() {
    let end = 1_000 * HOUR;
    assert_eq!(
        data::window_start(end, 24, HOUR, 500),
        (end - 24 * HOUR, false)
    );
    assert_eq!(
        data::window_start(end, 600, HOUR, 500),
        (end - 500 * HOUR, true)
    );
    assert_eq!(data::window_start(10, u32::MAX, HOUR, 500), (0, false));
    assert_eq!(data::interval_ms("1M"), Some(720 * HOUR));
    assert_eq!(data::interval_ms("1h"), Some(HOUR));
    assert_eq!(data::interval_ms("2d"), None);
    // Arrays that disagree in length are unreadable, never joined.
    let mut m = meta();
    m[1].as_array_mut().unwrap().pop();
    assert!(data::parse_markets(&m).is_err());
    assert!(data::parse_markets(&json!({"universe": []})).is_err());
    let p = data::parse_predicted(&predicted());
    assert_eq!(p["ETH"].0, "0.00002");
    assert!(!p.contains_key("BTC"));
    // Non-numeric source values are left out rather than passed on.
    let mut m = meta();
    m[1][1]["markPx"] = json!("1e9");
    let markets = data::parse_markets(&m).unwrap();
    let c = data::current(&markets[1], None);
    assert!(c["mark_price"].is_null());
    assert!(c["basis_pct"].is_null());
}

/// `next_payment_at` is never in the past: a predicted time already paid moves
/// on to the next hourly payment.
#[test]
fn the_next_funding_payment_is_never_in_the_past() {
    const H: u64 = 3_600_000;
    let at_2200 = 1_795_039_200_000; // a whole hour
    assert_eq!(data::next_payment_after(at_2200, at_2200 - 1), at_2200);
    // Read at 22:33 with 22:00 predicted: 23:00.
    assert_eq!(
        data::next_payment_after(at_2200, at_2200 + 33 * 60_000),
        at_2200 + H
    );
    assert_eq!(data::next_payment_after(at_2200, at_2200), at_2200 + H);
    assert_eq!(
        data::next_payment_after(at_2200, at_2200 + 2 * H + 1),
        at_2200 + 3 * H
    );
    let markets = data::parse_markets(&meta()).unwrap();
    let c = data::current_at(
        &markets[1],
        Some(&("0.00002".to_string(), Some(at_2200))),
        at_2200 + 33 * 60_000,
    );
    assert_eq!(c["funding"]["next_payment_at"], data::iso(at_2200 + H));
}

/// The source guard: market data never reaches a policy decision. No file on
/// the policy path names this module or the reads it makes, and only the
/// tool, its wiring and its tests name the module at all.
#[test]
fn policy_never_reads_perp_market_data() {
    fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let p = entry.path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().is_some_and(|e| e == "rs") {
                out.push(p);
            }
        }
    }
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    walk(&src, &mut files);
    assert!(files.len() > 50, "the walk found the source tree");
    const POLICY_PATH: &[&str] = &[
        "policy",
        "pipeline",
        "simulation",
        "safety",
        "writes",
        "quotes",
        "refusals.rs",
        "truth.rs",
        // The perp order and exchange paths.
        "tools/perp_order.rs",
        "hl_exchange.rs",
        "hl_agent.rs",
    ];
    const NAMES: &[&str] = &[
        "perp_market_data",
        "predictedFundings",
        "fundingHistory",
        "candleSnapshot",
    ];
    // Wiring and the module itself; nothing else may name the module. The
    // tool's name in a surface list is not a use of its data.
    const ALLOWED: &[&str] = &[
        "reads/mod.rs",
        "reads/perp_market_data.rs",
        "tools/mod.rs",
        "tools/perp_market_data.rs",
        "tools/perp_market_data_tests.rs",
    ];
    for file in &files {
        let rel = file
            .strip_prefix(&src)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let text = std::fs::read_to_string(file).unwrap();
        let named: Vec<_> = NAMES.iter().filter(|n| text.contains(**n)).collect();
        if POLICY_PATH.iter().any(|p| rel.starts_with(p)) {
            assert!(
                named.is_empty(),
                "{rel} is on the policy path and names {named:?}: market data must never feed policy"
            );
        }
        if text
            .replace("get_perp_market_data", "")
            .contains("perp_market_data")
        {
            assert!(
                ALLOWED.contains(&rel.as_str()),
                "{rel} names perp_market_data; only the tool and its wiring may"
            );
        }
    }
}
