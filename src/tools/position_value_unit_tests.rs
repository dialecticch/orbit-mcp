//! get_position_value answers in one unit on both paths: the human figure in the accounting currency, with its decimals.
use super::*;

#[test]
fn both_paths_answer_in_the_same_unit() {
    let p: crate::portfolio::PositionEntry = serde_json::from_value(serde_json::json!({
        "position_id": "7", "label": "aave.account.USDC", "description": "",
        "value": crate::portfolio::humanize_u256(alloy::primitives::U256::from(1_000_000u64), 6), "is_debt": false, "group_id": "g", "last_accounted_block": 100,
    }))
    .unwrap();
    let row = crate::indexer::SnapshotRow {
        machine: "demo".into(),
        block: 100,
        ts_unix: 0,
        nav: "1.000000".into(),
        nav_currency: "USDC".into(),
        positions_json: "[]".into(),
        balances_json: "[]".into(),
        guardrails_json: "{}".into(),
        warnings_json: "[]".into(),
        nav_decimals: Some(6),
    };
    let saved = snapshot_position_value("demo", "explicit", "aave.account.USDC", &p, &row, 5);
    let live = live_position_value(
        "demo",
        "explicit",
        "aave.account.USDC",
        "7",
        alloy::primitives::U256::from(1_000_000u64),
        "USDC",
        6,
    );
    for key in ["value", "currency", "decimals"] {
        assert_eq!(saved[key], live[key], "{key}: {saved} vs {live}");
    }
    assert_eq!(live["value"], "1.00");
    assert_eq!(live["value_raw"], "1000000");
    assert_eq!(
        (saved["source"].as_str(), live["source"].as_str()),
        (Some("snapshot"), Some("live"))
    );
    // A value counted in a token (unpriced) names that token, with no
    // accounting decimals claimed.
    let mut unpriced = p.clone();
    unpriced.unit = Some("aEthUSDC".into());
    let v = snapshot_position_value("demo", "explicit", "a", &unpriced, &row, 5);
    assert_eq!(v["currency"], "aEthUSDC");
    assert!(v["decimals"].is_null());
    // The schema says so.
    const SRC: &str = include_str!("read_tools.rs");
    assert!(SRC.contains("`value` is always the human figure in `currency`"));
}
