//! The reviewed hypercore-integrations fix (d5da29b) is accepted beside
//! the sources installed packages already use, and Orbit reads the withdraw
//! to HyperEVM in HyperCore's 8-decimal USDC units whatever the slot is
//! called.
use super::*;

const FIX: &str = "Meph1587/hypercore-integrations@d5da29b5ae72ed621e64cf6ec7f2cf6c4a39df68";

#[test]
fn the_fixed_source_is_reviewed_and_the_old_ones_still_are() {
    assert_eq!(REVIEWED_SOURCES.len(), 3);
    assert!(is_reviewed_source(FIX));
    assert!(is_reviewed_source(
        "Meph1587/hypercore-integrations@46beab229b6a1ddc991702fc9b0f396fdf7027eb"
    ));
    assert!(is_reviewed_source(REVIEWED_SOURCE));
    assert!(!is_reviewed_source(
        "Meph1587/hypercore-integrations@d5da29b5ae72ed621e64cf6ec7f2cf6c4a39df69"
    ));
}

#[test]
fn a_package_built_on_the_fix_passes_the_template_check() {
    let mut v: serde_json::Value = serde_json::from_str(include_str!(
        "../tests/fixtures/hyperliquid-markets/prototype.json"
    ))
    .unwrap();
    v["metadata"]["integrations_ref"] = FIX.into();
    v["metadata"]["permission_template"] =
        serde_json::json!({"kind": "hyperliquid_native_perps_v1"});
    let m: crate::packages::PackageManifest = serde_json::from_value(v).unwrap();
    crate::packages::validate_permission_template(&m).unwrap();
}

#[test]
fn orbit_never_keys_off_the_withdraw_slot_name_and_reads_eight_decimals() {
    // The slot's value goes to the CoreWriter payload as given; Orbit reads
    // the simulated action 13 amount as 8-decimal USDC (core_transfer), so
    // 1e8 is one USDC under either slot name, never 1/100 of it.
    for (file, src) in [
        ("perp_markets", include_str!("perp_markets.rs")),
        ("core_transfer", include_str!("pipeline/core_transfer.rs")),
        ("build", include_str!("writes/build.rs")),
        ("perp_tools", include_str!("tools/perp_tools.rs")),
    ] {
        let prod = src.split("#[cfg(test)]").next().unwrap();
        assert!(!prod.contains("withdraw_amount_wei"), "{file}");
        assert!(!prod.contains("withdraw_amount_core_usdc"), "{file}");
    }
    assert!(
        include_str!("pipeline/core_transfer.rs").contains("WithdrawToEvm { amount_8dp: u64 }")
    );
}
