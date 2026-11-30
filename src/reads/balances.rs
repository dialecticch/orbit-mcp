//! `balanceOf(safe)` for the registered base tokens of a machine.
//!
//! The root-derived scan universe includes declared affected tokens and the
//! exact operational command decoders' measurement tokens. An empty signed
//! HARVEST affected-token list does not mean its transfer token has no balance.
//! This selects read observations only; it does not grant a route or permission.
//!
//! The reads live in `makinax::ext::reads`; this module adds the
//! product's scan universe (its operational decoders) on top.

pub use makinax::ext::reads::*;
pub use makinax::ext::{TokenBalance, read_balances};

use alloy::primitives::Address;

use crate::instructions::library::InstructionLibrary;

/// The rootfile's declared affected tokens plus the operational decoders'
/// measurement tokens (`crate::instructions::feed_required_tokens`).
pub fn registered_tokens(lib: &InstructionLibrary) -> Vec<Address> {
    crate::instructions::feed_required_tokens(lib.iter())
        .into_iter()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    // Real parser/library/decoder path; no fabricated TokenBalance/NAV. The
    // declared list is intentionally empty, as in the signed transfer package.
    const TRANSFER_ROOT: &str = r#"
[instructions.ops.transfer_to_address.USDC]
position_id = "1200"
description = "Balance discovery regression"
is_debt = false
group_id = "0"
instruction_type = 2
affected_tokens = []
position_tokens = []
commands = ["0xa9059cbb010001ff000000ffb88339cb7199b77e23db6e890353e22632ba630f"]
state = ["0x0000000000000000000000000000000000000000000000000000000000000033", "0x0000000000000000000000000000000000000000000000000000000000000000"]
bitmap = "170141183460469231731687303715884105728"
[[instructions.ops.transfer_to_address.USDC.inputs_slots]]
index = 1
name = "amount"
type = "Uint"
"#;

    #[tokio::test]
    async fn operational_root_token_is_scanned_without_mutating_signed_affected_tokens() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ops.rootfile.toml");
        std::fs::write(&path, TRANSFER_ROOT).unwrap();
        let lib = InstructionLibrary::load(&crate::settings::RootfileSource::Local(path))
            .await
            .unwrap();
        let root_before = lib.root();
        let token: Address = "0xb88339cb7199b77e23db6e890353e22632ba630f"
            .parse()
            .unwrap();
        assert_eq!(registered_tokens(&lib), vec![token]);
        assert!(lib.iter().all(|a| a.instruction.affected_tokens.is_empty()));
        assert_eq!(lib.root(), root_before);
    }

    #[tokio::test]
    async fn unrecognized_operational_shape_does_not_invent_a_balance_token() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("other.rootfile.toml");
        // Different selector: do not treat every arbitrary command target as
        // an ERC20. Shared strict decoder must refuse this shape.
        std::fs::write(&path, TRANSFER_ROOT.replace("a9059cbb", "deadbeef")).unwrap();
        let lib = InstructionLibrary::load(&crate::settings::RootfileSource::Local(path))
            .await
            .unwrap();
        assert!(registered_tokens(&lib).is_empty());
    }
}
