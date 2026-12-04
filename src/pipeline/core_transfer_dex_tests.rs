//! The dex-margin move (HIP3-DESIGN §6): CoreWriter action 13 `sendAsset` of
//! USDC between the Safe's own perp dexes, to the Safe itself, amount in USDC
//! token wei (8 decimals, proven live 2 Dec: 500000000 moved exactly 5 USDC).
use super::*;
use alloy::primitives::Bytes;
use alloy::sol_types::SolValue;

const SAFE: Address = Address::repeat_byte(0x5a);

/// `hlSendAsset(destination, subAccount, sourceDex, destinationDex, token, amount)` as CoreWriter
/// receives it: header 0x0100000d, then the six words.
fn send_asset(
    destination: Address,
    sub: Address,
    from: u32,
    to: u32,
    token: u64,
    amount: u64,
) -> Bytes {
    let mut out = vec![1, 0, 0, 13];
    out.extend((destination, sub, from, to, token, amount).abi_encode_params());
    out.into()
}
fn intent(bytes: Bytes) -> Result<Option<TransferKind>> {
    transfer_intent(
        Some(&CoreWriterEvidence {
            dropped_ours: false,
            account: SAFE,
            actions: vec![bytes],
            complete: true,
        }),
        SAFE,
    )
}
fn block() -> crate::packages::HyperliquidBlock {
    crate::packages::hip3_block_tests::sample()
        .chain_section(999)
        .unwrap()
        .hyperliquid
        .clone()
        .unwrap()
}

#[test]
fn a_move_to_the_safe_between_dex_0_and_a_hip3_dex_decodes_in_8_decimals() {
    let to_xyz = intent(send_asset(SAFE, Address::ZERO, 0, 1, 0, 500_000_000)).unwrap();
    assert_eq!(
        to_xyz,
        Some(TransferKind::DexMove {
            amount_8dp: 500_000_000,
            source_dex: 0,
            destination_dex: 1
        })
    );
    let back = intent(send_asset(SAFE, Address::ZERO, 1, 0, 0, 500_000_000)).unwrap();
    assert!(matches!(
        back,
        Some(TransferKind::DexMove {
            source_dex: 1,
            destination_dex: 0,
            ..
        })
    ));
    // 500000000 token wei is exactly 5 USDC: the plan says 5, not 500.
    let plan = preflight(to_xyz.unwrap(), None, None, &Valuation::Verified).unwrap();
    assert_eq!(plan.amount_usdc, "5");
    // A move is internal, so neutral; a withdraw is not.
    let ev = |b: Bytes| CoreWriterEvidence {
        dropped_ours: false,
        account: SAFE,
        actions: vec![b],
        complete: true,
    };
    assert!(is_internal_transfer(
        Some(&ev(send_asset(SAFE, Address::ZERO, 0, 1, 0, 1))),
        SAFE
    ));
    let withdraw = send_asset(USDC_SYSTEM, Address::ZERO, u32::MAX, u32::MAX, 0, 1);
    assert!(!is_internal_transfer(Some(&ev(withdraw.clone())), SAFE));
    assert_eq!(
        intent(withdraw).unwrap(),
        Some(TransferKind::WithdrawToEvm { amount_8dp: 1 }),
        "the withdraw path is unchanged"
    );
}

#[test]
fn a_non_safe_destination_or_a_malformed_move_is_always_refused() {
    // Another destination (not the Safe, not the USDC system address).
    assert!(
        intent(send_asset(
            Address::repeat_byte(9),
            Address::ZERO,
            0,
            1,
            0,
            1
        ))
        .is_err()
    );
    // A sub-account.
    assert!(intent(send_asset(SAFE, Address::repeat_byte(1), 0, 1, 0, 1)).is_err());
    // Another token.
    assert!(intent(send_asset(SAFE, Address::ZERO, 0, 1, 7, 1)).is_err());
    // Between two HIP-3 dexes, to the same dex, or to/from spot.
    assert!(intent(send_asset(SAFE, Address::ZERO, 1, 2, 0, 1)).is_err());
    assert!(intent(send_asset(SAFE, Address::ZERO, 0, 0, 0, 1)).is_err());
    assert!(intent(send_asset(SAFE, Address::ZERO, u32::MAX, 0, 0, 1)).is_err());
    // A zero amount moves nothing.
    let zero = intent(send_asset(SAFE, Address::ZERO, 0, 1, 0, 0))
        .unwrap()
        .unwrap();
    assert!(preflight(zero, None, None, &Valuation::Verified).is_err());
}

#[test]
fn only_a_dex_the_signed_block_declares_may_be_moved_to_or_from() {
    let b = block();
    dex_move_declared(0, 1, Some(&b)).unwrap();
    dex_move_declared(1, 0, Some(&b)).unwrap();
    // The owner-approved sentence (2 Dec).
    assert_eq!(
        DEX_MOVE_UNSUPPORTED,
        "This would move USDC to a Hyperliquid venue your installed package doesn't include, so Orbit won't send it. Nothing was sent."
    );
    for (from, to, declared) in [
        (0, 2, Some(&b)),
        (2, 0, Some(&b)),
        (0, 1, None),
        (1, 2, Some(&b)),
    ] {
        let e = dex_move_declared(from, to, declared).unwrap_err();
        assert!(
            matches!(&e, Error::CoreTransferRefused { reason_code, .. } if reason_code == "core_transfer_unverified"),
            "{from}->{to}: {e:?}"
        );
    }
}

fn leaving(withdrawable: u64, equity: u64, gross: u64, open: bool) -> LeavingDex {
    let usdc = |n: u64| U256::from(n) * U256::from(100_000_000u64);
    LeavingDex {
        withdrawable_8dp: usdc(withdrawable),
        equity_8dp: usdc(equity),
        gross_8dp: usdc(gross),
        open,
    }
}
fn code(r: Result<()>) -> String {
    match r {
        Ok(()) => "ok".into(),
        Err(Error::CoreTransferRefused { reason_code, .. }) => reason_code,
        Err(e) => panic!("{e}"),
    }
}
const FIVE: u64 = 500_000_000;
const THREE_X: MoveLimit =
    MoveLimit::Limit(U256::from_limbs([300, 0, 0, 0]), "your perp leverage limit");

#[test]
fn an_empty_dex_may_always_be_left() {
    // No position and no resting order: allowed whatever the limit.
    for limit in [
        MoveLimit::NotLimited,
        THREE_X,
        MoveLimit::Disallowed,
        MoveLimit::Unreadable,
    ] {
        assert_eq!(
            code(dex_move_check(
                FIVE,
                Some(&leaving(10, 10, 0, false)),
                &limit
            )),
            "ok"
        );
    }
}

#[test]
fn a_dex_with_exposure_may_be_left_only_within_the_cap() {
    // 20 equity, 40 gross: after moving 5, 40 / 15 = 2.67× ≤ 3×.
    assert_eq!(
        code(dex_move_check(
            FIVE,
            Some(&leaving(10, 20, 40, true)),
            &THREE_X
        )),
        "ok"
    );
    // 20 equity, 50 gross: after moving 5, 50 / 15 = 3.33× > 3×.
    let over = dex_move_check(FIVE, Some(&leaving(10, 20, 50, true)), &THREE_X);
    match &over {
        Err(Error::CoreTransferRefused {
            reason_code,
            message,
            ..
        }) => {
            assert_eq!(reason_code, DEX_MOVE_OVER_LEVERAGE);
            assert!(message.contains("Moving 5 USDC"), "{message}");
            assert!(
                message.contains("3.33×") && message.contains("3.00×"),
                "{message}"
            );
        }
        other => panic!("{other:?}"),
    }
    // Exactly at the cap: 45 / 15 = 3.00×.
    assert_eq!(
        code(dex_move_check(
            FIVE,
            Some(&leaving(10, 20, 45, true)),
            &THREE_X
        )),
        "ok"
    );
    // Taking all the equity leaves nothing to measure against.
    assert_eq!(
        code(dex_move_check(
            FIVE,
            Some(&leaving(10, 5, 1, true)),
            &THREE_X
        )),
        DEX_MOVE_OVER_LEVERAGE
    );
    // No limit: Hyperliquid's own withdrawable figure is the only bound.
    assert_eq!(
        code(dex_move_check(
            FIVE,
            Some(&leaving(10, 20, 500, true)),
            &MoveLimit::NotLimited
        )),
        "ok"
    );
    // A limit that allows no perps, or can't be read, refuses when the dex is open.
    for limit in [MoveLimit::Disallowed, MoveLimit::Unreadable] {
        assert_eq!(
            code(dex_move_check(
                FIVE,
                Some(&leaving(10, 20, 1, true)),
                &limit
            )),
            DEX_MOVE_OVER_LEVERAGE
        );
    }
}

#[test]
fn hyperliquid_s_withdrawable_and_an_unreadable_dex_refuse() {
    assert_eq!(
        code(dex_move_check(
            FIVE,
            Some(&leaving(4, 20, 0, false)),
            &THREE_X
        )),
        "perp_withdrawable_insufficient"
    );
    assert_eq!(
        code(dex_move_check(FIVE, None, &THREE_X)),
        "core_balance_unverified"
    );
}

#[test]
fn the_leaving_dex_is_read_in_8_decimals() {
    let state = serde_json::json!({
        "withdrawable": "12.5",
        "marginSummary": {"accountValue": "20.25", "totalNtlPos": "40"},
        "assetPositions": [{"type":"oneWay","position":{"coin":"xyz:NVDA","szi":"0.2"}}]
    });
    let orders = serde_json::json!([
        {"coin":"xyz:NVDA","children":[],"isTrigger":false,"limitPx":"100","sz":"0.1","side":"B"}
    ]);
    let l = crate::pipeline::core_perp::dex::leaving_from(&state, &orders).unwrap();
    assert_eq!(l.withdrawable_8dp, U256::from(1_250_000_000u64));
    assert_eq!(l.equity_8dp, U256::from(2_025_000_000u64));
    // 40 USDC of positions plus a 10 USDC resting order.
    assert_eq!(l.gross_8dp, U256::from(5_000_000_000u64));
    assert!(l.open);
    let empty = serde_json::json!({
        "withdrawable": "3",
        "marginSummary": {"accountValue": "3", "totalNtlPos": "0"},
        "assetPositions": []
    });
    assert!(
        !crate::pipeline::core_perp::dex::leaving_from(&empty, &serde_json::json!([]))
            .unwrap()
            .open
    );
    // A resting order alone makes the dex open.
    assert!(
        crate::pipeline::core_perp::dex::leaving_from(&empty, &orders)
            .unwrap()
            .open
    );
    // A negative or missing figure is unreadable.
    let mut bad = empty.clone();
    bad["marginSummary"]["accountValue"] = serde_json::json!("-1");
    assert!(crate::pipeline::core_perp::dex::leaving_from(&bad, &serde_json::json!([])).is_none());
}

#[test]
fn the_move_verbs_list_the_8_decimal_unit() {
    for verb in [
        crate::packages::MOVE_TO_DEX_VERB,
        crate::packages::MOVE_FROM_DEX_VERB,
    ] {
        assert_eq!(
            crate::tools::listed_amount_unit(verb),
            Some(crate::tools::WITHDRAW_AMOUNT_UNIT)
        );
    }
}

#[test]
fn the_sent_block_never_judges_a_move_from_spot() {
    let plan = preflight(
        TransferKind::DexMove {
            amount_8dp: FIVE,
            source_dex: 0,
            destination_dex: 1,
        },
        None,
        None,
        &Valuation::Verified,
    )
    .unwrap();
    let sent = sent_block(&plan);
    assert_eq!(sent["kind"], "dex_move");
    assert_eq!(sent["amount_usdc"], "5");
    let later = core_outcome(
        &sent,
        Some(&CoreSpot {
            usdc: "0".into(),
            hype: "0".into(),
            observed_at_ms: 1,
        }),
        0,
        100_000,
    );
    assert_eq!(later["execution"], "evm_confirmed_core_pending");
}
