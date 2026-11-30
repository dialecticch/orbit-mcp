//! A Safe owned by the owner's wallets from creation: one producer for the
//! initializer, the salt and the address.
use super::*;
use alloy::primitives::{U256, address};

const O1: Address = address!("1111111111111111111111111111111111111111");
const O2: Address = address!("2222222222222222222222222222222222222222");
const OP: Address = address!("5555555555555555555555555555555555555555");

fn creation_code() -> Vec<u8> {
    let hex = include_str!("../../tests/fixtures/safe_proxy_creation_code_1_4_1.hex");
    alloy::hex::decode(hex.trim()).unwrap()
}

/// Known answer: the live Base factory, asked with `eth_call` (`createProxyWithNonce`),
/// puts this Safe here. The same creation code is on Ethereum and HyperEVM.
#[test]
fn the_prediction_is_the_factorys_own_answer() {
    let seed = SafeSeed::new(vec![O1, O2], 2, OP).unwrap();
    assert_eq!(
        seed.salt_nonce(),
        U256::from_be_bytes(
            alloy::primitives::b256!(
                "0df7836701ecab87190ca96f52defa7a8a27268c697e39175a9f405abcad07d6"
            )
            .0
        )
    );
    assert_eq!(
        seed.predict_pinned(&creation_code()).unwrap(),
        address!("52AEbEa9230332c0D301bBdC4C9D81d466ea0527")
    );
}

#[test]
fn owners_threshold_and_operator_all_move_the_address() {
    let code = creation_code();
    let base = SafeSeed::new(vec![O1, O2], 2, OP).unwrap().predict(&code);
    for other in [
        SafeSeed::new(vec![O2, O1], 2, OP).unwrap(),
        SafeSeed::new(vec![O1, O2], 1, OP).unwrap(),
        SafeSeed::new(vec![O1, O2], 2, Address::repeat_byte(6)).unwrap(),
        SafeSeed::new(vec![O1], 1, OP).unwrap(),
    ] {
        assert_ne!(other.predict(&code), base, "{other:?}");
    }
}

#[test]
fn the_agent_key_is_never_an_owner_and_bad_sets_are_refused() {
    assert!(
        SafeSeed::new(vec![O1, OP], 1, OP).is_err(),
        "agent key as owner"
    );
    assert!(SafeSeed::new(vec![], 1, OP).is_err());
    assert!(SafeSeed::new(vec![O1, O1], 1, OP).is_err());
    assert!(SafeSeed::new(vec![O1, Address::ZERO], 1, OP).is_err());
    assert!(SafeSeed::new(vec![O1, O2], 0, OP).is_err());
    assert!(SafeSeed::new(vec![O1, O2], 3, OP).is_err());
    let init = SafeSeed::new(vec![O1, O2], 2, OP).unwrap().initializer();
    assert!(
        !alloy::hex::encode(&init).contains(&alloy::hex::encode(OP)),
        "the agent key is not in setup()"
    );
}

#[test]
fn a_factory_with_other_creation_code_shows_no_address() {
    let seed = SafeSeed::new(vec![O1], 1, OP).unwrap();
    let mut code = creation_code();
    code[10] ^= 1;
    assert!(seed.predict_pinned(&code).is_err());
}

#[test]
fn the_full_width_salt_agrees_with_the_old_predictor() {
    let code = creation_code();
    let init = SafeSeed::new(vec![O1], 1, OP).unwrap().initializer();
    assert_eq!(
        predict_safe_address(&code, SAFE_L2_SINGLETON, &init, 7),
        predict_safe_address_u256(&code, SAFE_L2_SINGLETON, &init, U256::from(7u64))
    );
}
