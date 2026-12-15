use super::gas_wallets::{GasRole, GasWallet, gas_wallet_row, gas_wallets_of, native_amount};
use crate::settings::MachineConfig;
use alloy::primitives::{Address, U256};

fn cfg(chain: &str) -> MachineConfig {
    toml::from_str(&format!(
        "chain = \"{chain}\"\nsafe = \"{}\"\nmodule = \"{}\"\n",
        Address::repeat_byte(0x33),
        Address::repeat_byte(0x44)
    ))
    .unwrap()
}

#[test]
fn amount_trims_trailing_zeros() {
    assert_eq!(
        native_amount(U256::from(12_000_000_000_000_000u64)),
        "0.012"
    );
    assert_eq!(native_amount(U256::from(10u64).pow(U256::from(18u8))), "1");
    assert_eq!(native_amount(U256::ZERO), "0");
    assert_eq!(native_amount(U256::from(1u8)), "0.000000000000000001");
}

#[test]
fn one_row_per_network_address_and_role() {
    let agent = Address::repeat_byte(0x11);
    let guard = Address::repeat_byte(0x22);
    let (a, b, c) = (cfg("base"), cfg("base"), cfg("mainnet"));
    let rows = gas_wallets_of([
        (&a, Some(agent), Some(guard)),
        (&b, Some(agent), Some(guard)),
        (&c, Some(agent), None),
    ]);
    let got: Vec<_> = rows
        .iter()
        .map(|w| (w.chain.as_str(), w.address, w.role))
        .collect();
    assert_eq!(
        got,
        vec![
            ("base", agent, GasRole::Agent),
            ("base", guard, GasRole::Protection),
            ("mainnet", agent, GasRole::Agent),
        ]
    );
}

#[test]
fn missing_or_zero_keys_have_no_row() {
    let a = cfg("base");
    assert!(gas_wallets_of([(&a, None, Some(Address::ZERO))]).is_empty());
}

#[test]
fn row_shape() {
    let wallet = GasWallet {
        chain: "base".into(),
        address: Address::repeat_byte(0x11),
        role: GasRole::Protection,
    };
    let row = gas_wallet_row(&wallet, U256::from(12_000_000_000_000_000u64), None);
    assert_eq!(row["role"], "protection");
    assert_eq!(row["chain"], "base");
    assert_eq!(row["native"]["symbol"], "ETH");
    assert_eq!(row["native"]["amount"], "0.012");
    assert!(row["value"].is_null());
    let priced = gas_wallet_row(&wallet, U256::from(1u8), Some("41.30".into()));
    assert_eq!(priced["value"], "41.30");
}
