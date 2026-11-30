//! Replays captured ERC-4626 deposit/withdraw receipts (sDAI) through ABI decoding: the share
//! `Transfer` amount equals the `shares` value of the same receipt's `Deposit`/`Withdraw` event.
//!
//! Decodes with `log_decode::<Event>()` as production code does. Fixtures:
//! tests/fixtures/real/vault/, see tests/fixtures/real/README.md.

use alloy::{
    primitives::{LogData, U256},
    rpc::types::Log,
    sol,
};
use orbit_mcp::chain::module::IERC20;
use serde_json::Value;

const VAULT: &str = "0x83f20f44975d03b1b09e64809b757c47f942beea";

// Standard EIP-4626 events; `chain::module::IERC4626` declares only view functions.
sol! {
    event Deposit(address indexed sender, address indexed owner, uint256 assets, uint256 shares);
    event Withdraw(address indexed sender, address indexed receiver, address indexed owner, uint256 assets, uint256 shares);
}

/// The vault's own logs from a real captured receipt, as the same
/// `alloy::rpc::types::Log` shape `log.log_decode::<Event>()` expects.
fn vault_logs(receipt_json: &str) -> Vec<Log> {
    // Fixtures store the receipt object itself, not the outer JSON-RPC envelope.
    let result: Value = serde_json::from_str(receipt_json).expect("fixture is valid JSON");
    assert_eq!(result["status"], "0x1", "the captured receipt is a success");
    result["logs"]
        .as_array()
        .expect("receipt has logs")
        .iter()
        .filter(|l| l["address"].as_str().unwrap().eq_ignore_ascii_case(VAULT))
        .map(|l| {
            let topics = l["topics"]
                .as_array()
                .unwrap()
                .iter()
                .map(|t| t.as_str().unwrap().parse().unwrap())
                .collect();
            let data = hex::decode(l["data"].as_str().unwrap().trim_start_matches("0x")).unwrap();
            Log {
                inner: alloy::primitives::Log {
                    address: VAULT.parse().unwrap(),
                    data: LogData::new(topics, data.into()).expect("topic count matches"),
                },
                ..Default::default()
            }
        })
        .collect()
}

/// A deposit's `Deposit` event and share `Transfer` report the same `shares`/`value`.
#[test]
fn a_real_deposit_receipts_share_transfer_matches_its_own_deposit_event() {
    let logs = vault_logs(include_str!("fixtures/real/vault/deposit_receipt.json"));

    let deposit = logs
        .iter()
        .find_map(|l| l.log_decode::<Deposit>().ok())
        .expect("the receipt carries a real Deposit event")
        .inner
        .data;
    assert_ne!(deposit.assets, U256::ZERO);
    assert_ne!(deposit.shares, U256::ZERO);
    assert_ne!(
        deposit.assets, deposit.shares,
        "a real exchange rate, not a 1:1 toy fixture"
    );

    let transfer = logs
        .iter()
        .find_map(|l| l.log_decode::<IERC20::Transfer>().ok())
        .expect("the receipt carries a real share Transfer, decoded with Orbit's own IERC20 ABI")
        .inner
        .data;

    assert_eq!(
        transfer.value, deposit.shares,
        "the vault's own share Transfer must move exactly the shares its \
         Deposit event reports minted — the #98 invariant a mock vault never \
         had to honour"
    );
}

/// On the withdraw leg every share `Transfer` moves the amount the `Withdraw` event reports burned.
#[test]
fn a_real_withdrawal_receipts_share_transfers_match_its_own_withdraw_event() {
    let logs = vault_logs(include_str!("fixtures/real/vault/withdraw_receipt.json"));

    let withdraw = logs
        .iter()
        .find_map(|l| l.log_decode::<Withdraw>().ok())
        .expect("the receipt carries a real Withdraw event")
        .inner
        .data;
    assert_ne!(withdraw.shares, U256::ZERO);

    let transfers: Vec<_> = logs
        .iter()
        .filter_map(|l| l.log_decode::<IERC20::Transfer>().ok())
        .collect();
    assert!(
        !transfers.is_empty(),
        "the receipt carries at least one real share Transfer"
    );
    for t in &transfers {
        assert_eq!(
            t.inner.data.value, withdraw.shares,
            "every share Transfer in a real withdrawal receipt must move \
             exactly the shares the Withdraw event reports burned"
        );
    }
}
