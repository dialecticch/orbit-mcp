//! Canonical WETH addresses.

use alloy::primitives::Address;

const WETH: &[(u64, &str)] = &[
    (1, "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2"),
    (8453, "0x4200000000000000000000000000000000000006"),
];

/// Canonical WETH on `chain_id`, or `None` — never a guessed address.
pub fn weth_for(chain_id: u64) -> Option<Address> {
    WETH.iter()
        .find(|(c, _)| *c == chain_id)
        .and_then(|(_, a)| a.parse().ok())
}
