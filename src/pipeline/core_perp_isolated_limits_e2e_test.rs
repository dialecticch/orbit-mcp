//! #158 end to end: an isolated HIP-3 position, read from the exchange's
//! `clearinghouseState` row, counted by the margin posted to it, and measured
//! by the mandate's limits. The posted margin is what tips the position
//! concentration limit; the same row read as cross margin stays under it, and
//! the perp leverage limit measures the isolated account instead of freezing it.
use super::*;
use crate::policy::global_eval::{
    Denial, GlobalFacts, GlobalScaled, NavBasis, PerpFacts, evaluate_global, position_concentration,
};
use crate::portfolio::Signed;
use crate::reads::hypercore_margin::MarginAmounts;
use serde_json::{Value, json};

const MANDATE: &str = "[mandate]\nschema = \"g1\"\nversion = 1\nsafes = [\"a\", \"b\"]\n\
    [global.cadence]\nmax_actions_per_hour = 4\nmax_actions_per_day = 20\n\
    [global.caps]\nper_tx = \"1000\"\ndaily_deployment = \"5000\"\n\
    max_position_concentration_pct = {PCT}\nmax_perp_leverage = \"3.00\"\n\
    [global.review]\nmode = \"explicit_approval\"\nabove_per_tx = \"50\"\nabove_daily = \"200\"\n";

/// Total value across the Safes: $500.
const NAV_USD: u64 = 500;
/// The order adds $10 of notional to the position.
const ORDER_USD: u64 = 10_000_000;

fn mandate(pct: u8) -> crate::policy::global::GlobalMandate {
    crate::policy::global::parse_global(&MANDATE.replace("{PCT}", &pct.to_string()))
        .expect("parses")
}

/// One isolated position as the exchange lists it.
fn state(coin: &str, szi: &str, leverage: u32, raw_usd: &str) -> Value {
    json!({"assetPositions":[{"type":"oneWay","position":{
        "coin": coin,
        "szi": szi,
        "leverage": {"type":"isolated","value":leverage,"rawUsd":raw_usd}
    }}]})
}

/// The position's margin after the order, from the exchange row to the
/// figure the limits read: read the row, value the position at the mark,
/// count its margin. `as_cross` drops the isolated margin, as a cross
/// position would be counted.
fn position_margin(
    row: &Value,
    coin: &str,
    sz_decimals: u8,
    mark_6dp: u64,
    as_cross: bool,
) -> U256 {
    let position = dex::dex_position(row, coin, sz_decimals).expect("row reads");
    assert!(position.isIsolated);
    let position_now = U256::from(position.szi.unsigned_abs()) * U256::from(mark_6dp)
        / U256::from(10u64).pow(U256::from(sz_decimals));
    let after = position_now + U256::from(ORDER_USD);
    let amounts = MarginAmounts {
        account_value: 1_000_000_000,
        margin_used: 60_000_000,
        gross_position_notional: 0,
        raw_usd: 0,
    };
    let isolated = (position.isIsolated && !as_cross).then_some(position.isolatedRawUsd);
    let (_, margin, _) = exposure_from(
        &amounts,
        position_now,
        after,
        U256::ZERO,
        position.leverage,
        position.szi,
        isolated,
    )
    .expect("counts");
    margin
}

/// The limits' verdict on an increase whose position margin is `margin`
/// (6-decimal USDC), with an isolated position on the account.
fn verdict(pct: u8, margin: U256) -> (Option<Denial>, Option<Denial>) {
    let nav = U256::from(NAV_USD) * U256::from(10u64).pow(U256::from(18u64));
    let f = GlobalFacts {
        global_nav: Some(Signed::credit(nav)),
        basis: NavBasis::Conservative,
        deployments: &[],
        chain: "hyperevm",
        chain_nav: None,
        protocol: Some("hyperliquid"),
        position_id: Some("1110"),
        is_debt_position: false,
        position_after: GlobalScaled::from_units(margin, 6),
        is_increase: true,
        is_core_order: true,
        core_spot: false,
        perp: Some(Ok(PerpFacts {
            gross_after: U256::from(110_000_000u64),
            equity: 1_000_000_000,
            block: 7,
            isolated: true,
            isolation_requested_at: 0,
            per_dex: Vec::new(),
        })),
    };
    let m = mandate(pct);
    (
        position_concentration(&m, None, &f),
        evaluate_global(&m, &f).0,
    )
}

/// Long xyz:TSLA, 0.5 at $200 ($100 held), 5x, $60 posted: rawUsd is the
/// posted margin minus the notional bought, -$40.
fn long() -> Value {
    state("xyz:TSLA", "0.5", 5, "-40")
}

/// Short xyz:NVDA, 1.25 at $80 ($100 held), 5x, $60 posted: rawUsd is the
/// posted margin plus the notional sold, $160.
fn short() -> Value {
    state("xyz:NVDA", "-1.25", 5, "160")
}

#[test]
fn an_isolated_hip3_row_counts_its_posted_margin_into_the_limits() {
    // Leverage figure alone: $110 / 5 = $22. Isolated: $60 posted + $10 / 5 = $62.
    for (row, coin, mark) in [
        (long(), "xyz:TSLA", 200_000_000),
        (short(), "xyz:NVDA", 80_000_000),
    ] {
        assert_eq!(
            position_margin(&row, coin, 3, mark, true),
            U256::from(22_000_000u64)
        );
        assert_eq!(
            position_margin(&row, coin, 3, mark, false),
            U256::from(62_000_000u64)
        );
    }
}

#[test]
fn the_posted_margin_of_an_isolated_hip3_position_tips_the_concentration_limit() {
    // 10% of $500 is $50: the $62 posted margin is over it, the $22 leverage
    // figure is not.
    for (row, coin, mark) in [
        (long(), "xyz:TSLA", 200_000_000),
        (short(), "xyz:NVDA", 80_000_000),
    ] {
        let isolated = position_margin(&row, coin, 3, mark, false);
        let (alone, all) = verdict(10, isolated);
        let d = alone.expect("over the limit by its posted margin");
        assert_eq!(d.rule, "global.caps.concentration", "{coin}");
        assert_eq!(all.expect("evaluate_global refuses too").rule, d.rule);

        let as_cross = position_margin(&row, coin, 3, mark, true);
        assert_eq!(verdict(10, as_cross), (None, None), "{coin}");
    }
}

#[test]
fn an_isolated_hip3_position_under_the_limits_is_allowed() {
    // 15% of $500 is $75, above the $62 posted margin; the account is at
    // 0.11x, under the 3x perp leverage limit. Isolation alone refuses nothing.
    for (row, coin, mark) in [
        (long(), "xyz:TSLA", 200_000_000),
        (short(), "xyz:NVDA", 80_000_000),
    ] {
        let isolated = position_margin(&row, coin, 3, mark, false);
        assert_eq!(verdict(15, isolated), (None, None), "{coin}");
    }
}
