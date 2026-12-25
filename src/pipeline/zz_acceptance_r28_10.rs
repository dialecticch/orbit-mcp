//! Cases for the withdraw preflight and post-send Core outcome, against the
//! core_transfer interface. Child of pipeline.
use super::core_transfer::{
    CORE_HYPE_MISSING, CorePerp, CoreSpot, TransferKind, Valuation, WHOLE_BALANCE_NOTE,
    core_outcome, preflight, transfer_intent, units_8,
};
use crate::writes::corewriter::CoreWriterEvidence;
use alloy::primitives::{Address, Bytes};
use serde_json::json;

/// Real bytes from the deployed encoder (perp/withdraw-action13-encoded.txt): 1.0 USDC in 8 dp.
const ACTION13_1_USDC: &str = "0x0100000d0000000000000000000000002000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000ffffffff00000000000000000000000000000000000000000000000000000000ffffffff00000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000005f5e100";
const SAFE: Address = Address::repeat_byte(0x11);
fn evidence(actions: Vec<Vec<u8>>) -> CoreWriterEvidence {
    CoreWriterEvidence {
        dropped_ours: false,
        account: SAFE,
        actions: actions.into_iter().map(Bytes::from).collect(),
        complete: true,
    }
}
fn bytes() -> Vec<u8> {
    alloy::hex::decode(ACTION13_1_USDC).unwrap()
}
fn spot(usdc: &str, hype: &str) -> CoreSpot {
    CoreSpot {
        usdc: usdc.into(),
        hype: hype.into(),
        observed_at_ms: 1,
    }
}
fn code(e: crate::Error) -> String {
    let s = format!("{e:?}");
    s
}

/// Case D and E: the real payload decodes to a 1.0 USDC withdraw to self; anything
/// else in the destination or token words is refused, never rescaled or re-targeted.
#[test]
fn real_action13_bytes_decode_and_forged_destination_or_token_are_refused() {
    let kind = transfer_intent(Some(&evidence(vec![bytes()])), SAFE)
        .unwrap()
        .expect("a transfer");
    assert_eq!(
        kind,
        TransferKind::WithdrawToEvm {
            amount_8dp: 100_000_000
        }
    );
    assert_eq!(units_8(100_000_000), "1");
    let mut other_dest = bytes();
    other_dest[4 + 31] = 0x01; // destination word low byte
    assert!(
        transfer_intent(Some(&evidence(vec![other_dest])), SAFE).is_err(),
        "destination must be the USDC system address"
    );
    let mut other_token = bytes();
    other_token[4 + 32 * 4 + 31] = 0x01;
    assert!(
        transfer_intent(Some(&evidence(vec![other_token])), SAFE).is_err(),
        "token must be 0"
    );
    let mut huge = bytes();
    for b in &mut huge[4 + 32 * 5..4 + 32 * 5 + 24] {
        *b = 0xff;
    }
    assert!(
        transfer_intent(Some(&evidence(vec![huge])), SAFE).is_err(),
        "an 18-decimal-sized amount is out of range, not rescaled"
    );
    assert!(
        transfer_intent(Some(&evidence(vec![bytes(), bytes()])), SAFE).is_err(),
        "two transfers cannot be attributed"
    );
    assert!(
        transfer_intent(Some(&evidence(vec![bytes()[..40].to_vec()])), SAFE).is_err(),
        "short payload"
    );
    assert!(transfer_intent(None, SAFE).unwrap().is_none());
    assert!(
        transfer_intent(Some(&evidence(vec![vec![1, 0, 0, 1, 0]])), SAFE)
            .unwrap()
            .is_none(),
        "an order is not a transfer"
    );
}

/// No Orbit figure refuses a withdraw; zero Core HYPE does (Hyperliquid's own rule).
/// Unreadable still refuses, more than the balance still refuses (Hyperliquid's
/// own number), and a likely shortfall is a note.
#[test]
fn preflight_reports_likely_shortfalls_and_refuses_only_on_hyperliquid_facts() {
    let w = |usdc: u64| TransferKind::WithdrawToEvm { amount_8dp: usdc };
    assert!(
        code(preflight(w(100_000_000), None, None, &Valuation::Verified).unwrap_err())
            .contains("core_balance_unverified")
    );
    let six = spot("6.0", "0.0134");
    assert!(
        code(preflight(w(600_000_001), Some(&six), None, &Valuation::Verified).unwrap_err())
            .contains("spot_balance_insufficient")
    );
    // The whole balance is allowed, with a note.
    let plan = preflight(w(600_000_000), Some(&six), None, &Valuation::Verified).unwrap();
    assert_eq!(plan.expected_usdc_after, "0");
    assert_eq!(plan.notes, vec![WHOLE_BALANCE_NOTE.to_owned()]);
    // Low HYPE is not a refusal.
    let plan = preflight(
        w(100_000_000),
        Some(&spot("6.0", "0.0005")),
        None,
        &Valuation::Verified,
    )
    .unwrap();
    assert!(plan.notes.is_empty());
    // Zero Core spot HYPE is a refusal, not a note.
    assert!(
        code(
            preflight(
                w(100_000_000),
                Some(&spot("6.0", "0")),
                None,
                &Valuation::Verified,
            )
            .unwrap_err()
        )
        .contains(CORE_HYPE_MISSING)
    );
    let plan = preflight(
        w(100_000_000),
        Some(&spot("6.0", "0.0005")),
        None,
        &Valuation::Verified,
    )
    .unwrap();
    assert_eq!(plan.amount_usdc, "1");
    assert_eq!(plan.expected_usdc_after, "5");
    assert!(
        code(
            preflight(
                w(100_000_000),
                Some(&spot("six", "0.0134")),
                None,
                &Valuation::Verified
            )
            .unwrap_err()
        )
        .contains("core_balance_unverified"),
        "unparsable balances refuse"
    );
    assert!(
        code(
            preflight(
                TransferKind::ClassTransfer {
                    amount_6dp: 1_000_000,
                    to_perp: true
                },
                Some(&six),
                Some(&CorePerp {
                    withdrawable_usdc: "3.0".into(),
                    equity_usdc: "4.5".into(),
                    observed_at_ms: 1
                }),
                &Valuation::Unverified("disagree")
            )
            .unwrap_err()
        )
        .contains("core_valuation_unverified")
    );
}

/// Case A: after the EVM receipt, the Core result comes only from Core.
#[test]
fn core_outcome_never_reads_withdrawn_from_the_evm_receipt() {
    let sent = json!({"amount_usdc": "1", "before": {"usdc": "6.0", "hype": "0.0134"}});
    let pending = core_outcome(&sent, Some(&spot("6.0", "0.0134")), 1_000, 1_100);
    assert_eq!(pending["execution"], "evm_confirmed_core_pending");
    assert!(
        !pending["status_line"]
            .as_str()
            .unwrap()
            .contains("Withdrawn")
    );
    let unreadable = core_outcome(&sent, None, 1_000, 1_100);
    assert_eq!(unreadable["execution"], "evm_confirmed_core_pending");
    let done = core_outcome(&sent, Some(&spot("5.0", "0.00074998")), 1_000, 1_100);
    assert_eq!(done["execution"], "core_executed");
    assert!(
        done["status_line"]
            .as_str()
            .unwrap()
            .contains("Withdrawn: 1 USDC")
    );
    assert!(
        !done["status_line"]
            .as_str()
            .unwrap()
            .contains("no HYPE left"),
        "some HYPE remains, so nothing to warn about"
    );
    let empty = core_outcome(&sent, Some(&spot("5.0", "0")), 1_000, 1_100);
    assert!(
        empty["status_line"]
            .as_str()
            .unwrap()
            .contains("no HYPE left for the next withdraw")
    );
    let stuck = core_outcome(&sent, Some(&spot("6.0", "0.0134")), 1_000, 1_000 + 601);
    // A balance alone never says "send again".
    assert_eq!(stuck["execution"], "evm_confirmed_core_pending");
    assert_eq!(
        stuck["status_line"],
        super::core_transfer::NOT_CONFIRMED_YET_LINE
    );
    // A partial move (less than the amount) is not "executed".
    let partial = core_outcome(&sent, Some(&spot("5.5", "0.0134")), 1_000, 1_100);
    assert_eq!(partial["execution"], "evm_confirmed_core_pending");
}
