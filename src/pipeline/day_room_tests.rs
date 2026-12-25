//! What is left of a daily limit is shown as the check of an action counts it: across every Safe the
//! signed limits name, and with the times at which room comes back.
use super::*;

pub(super) fn settings(dir: &std::path::Path) -> Settings {
    let mut s: Settings = toml::from_str(
        r#"
[rpc_urls]
base = "http://127.0.0.1:1"
hyperevm = "http://127.0.0.1:1"

[safes.b]
chain = "base"
safe = "0x00000000000000000000000000000000000000b1"
module = "0x0000000000000000000000000000000000000002"
rootfile = "local:/tmp/x.toml"

[safes.h]
chain = "hyperevm"
safe = "0x00000000000000000000000000000000000000e1"
module = "0x0000000000000000000000000000000000000003"
rootfile = "local:/tmp/x.toml"
"#,
    )
    .unwrap();
    s.state_dir = Some(dir.to_path_buf());
    s
}

pub(super) fn g1() -> crate::policy::global::GlobalMandate {
    crate::policy::global::parse_global(
        r#"
[mandate]
schema = "g1"
version = 1
safes = ["b", "h"]

[global.cadence]
max_actions_per_hour = 12
max_actions_per_day = 50

[global.caps]
per_tx = "125"
daily_deployment = "500"

[global.review]
mode = "explicit_approval"
above_per_tx = "100"
above_daily = "400"
"#,
    )
    .unwrap()
}

/// `whole` units of a currency with `decimals`.
pub(super) fn units(whole: u64, decimals: u8) -> U256 {
    U256::from(whole) * U256::from(10u64).pow(U256::from(decimals))
}

pub(super) fn row(ctx: &PipelineCtx, machine: &str, ts: i64, kind: &str, amount: U256, id: &str) {
    let row = crate::indexer::SpendRow {
        machine: machine.into(),
        ts_unix: ts,
        kind: kind.into(),
        notional_raw: amount.to_string(),
        ref_id: id.into(),
        recipient: None,
    };
    ctx.indexer.lock().unwrap().record_spend(&row).unwrap();
}
