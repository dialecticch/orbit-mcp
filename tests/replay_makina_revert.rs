//! Replays captured downstream-protocol revert bytes through `chain::taxonomy::decode_revert`.
//!
//! Orbit names a revert reason only from a package-declared error; undeclared selectors fall
//! through to the unnamed path. Fixtures: tests/fixtures/real/makina_redeem/, see
//! tests/fixtures/real/README.md.

use alloy::sol_types::SolError;
use orbit_mcp::chain::taxonomy::{IMakinaXErrors, decode_revert};
use serde_json::Value;

fn revert_bytes_from(fixture_json: &str) -> (Vec<u8>, String) {
    let v: Value = serde_json::from_str(fixture_json).expect("fixture is valid JSON");
    let hex = v["revert_data"]
        .as_str()
        .expect("fixture has revert_data")
        .trim_start_matches("0x");
    let bytes = hex::decode(hex).expect("revert_data is valid hex");
    let name = v["revert_name_from_cast"]
        .as_str()
        .or_else(|| v["revert_name_from_4byte_db"].as_str())
        .expect("fixture names the selector for humans")
        .to_string();
    (bytes, name)
}

/// `AmountTooLow()` from a public Makina redeem queue is not a module error and must not be named.
#[test]
fn amount_too_low_is_not_named_by_orbits_decoder() {
    let fixture = include_str!("fixtures/real/makina_redeem/amount_too_low.json");
    let (bytes, human_name) = revert_bytes_from(fixture);
    assert_eq!(human_name, "AmountTooLow()");

    let decoded = decode_revert(&bytes);
    assert!(
        !decoded.known,
        "AmountTooLow() is a downstream protocol error, not a module error: \
         decode_revert must not mark it known: {decoded:?}"
    );
    assert_ne!(
        decoded.code.to_lowercase(),
        "amount_too_low",
        "Orbit must not guess the protocol's own error name from the 4-byte \
         selector or a hand-written table: {decoded:?}"
    );
    assert_eq!(
        decoded.selector, "0x1fbaba35",
        "the real selector is still reported, even though it is unnamed"
    );
}

/// `UnauthorizedCaller()` from an unrelated Machine proxy shares its 4-byte selector with an
/// `IMakinaXErrors` error, so it decodes as the known module error.
#[test]
fn a_second_live_captured_revert_coincidentally_collides_with_a_declared_module_selector() {
    let fixture = include_str!("fixtures/real/makina_redeem/makina_unauthorized_caller.json");
    let (bytes, human_name) = revert_bytes_from(fixture);
    assert_eq!(human_name, "UnauthorizedCaller()");

    let decoded = decode_revert(&bytes);
    assert_eq!(decoded.selector, "0x5c427cd9");
    assert!(
        decoded.known,
        "this selector collides with IMakinaXErrors::UnauthorizedCaller, a \
         REAL declared module error — decode_revert correctly names it, \
         even though it was captured from a different contract: {decoded:?}"
    );
    assert_eq!(decoded.code, "unauthorized_caller");
}

/// Control: a declared module error (`AccountingMandatory`) is still named and marked known.
#[test]
fn a_real_declared_module_error_is_still_named_known_by_contrast() {
    let data = IMakinaXErrors::AccountingMandatory {}.abi_encode();
    let decoded = decode_revert(&data);
    assert!(
        decoded.known,
        "a real, package-declared module error must be marked known: {decoded:?}"
    );
    assert_eq!(decoded.code, "accounting_mandatory");
}
