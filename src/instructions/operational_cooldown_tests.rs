//! The rate-limited Gas Top Up leaf, as the pinned transpiler compiles the draft templates.
use super::*;
use crate::instructions::cooldown_fixture as fx;
use alloy::primitives::{Bytes, address, keccak256};

const STRANGER: Address = address!("00000000000000000000000000000000000000cc");

fn op_leaf() -> crate::instructions::Action {
    fx::leaf_to(fx::OPERATOR)
}
/// Replace one byte of one command.
fn with_byte(
    mut leaf: crate::instructions::Action,
    command: usize,
    byte: usize,
    value: u8,
) -> crate::instructions::Action {
    let mut c = leaf.instruction.commands[command].0;
    c[byte] = value;
    leaf.instruction.commands[command] = c.into();
    leaf
}
fn with_target(
    mut leaf: crate::instructions::Action,
    command: usize,
    target: Address,
) -> crate::instructions::Action {
    let mut c = leaf.instruction.commands[command].0;
    c[12..].copy_from_slice(target.as_slice());
    leaf.instruction.commands[command] = c.into();
    leaf
}
fn word(value: U256) -> Bytes {
    Bytes::from(value.to_be_bytes::<32>().to_vec())
}
/// The state slot holding the committed word equal to `value`.
fn slot_of(leaf: &crate::instructions::Action, value: &[u8]) -> usize {
    leaf.instruction
        .state
        .iter()
        .position(|w| w.as_ref() == value)
        .expect("committed word")
}

#[test]
fn the_key_constants_are_the_documented_hashes() {
    assert_eq!(
        COOLDOWN_KEY_OPERATOR,
        keccak256("dialectic.orbit.gas-top-up.last.v1:operator")
    );
    assert_eq!(
        COOLDOWN_KEY_GUARDIAN,
        keccak256("dialectic.orbit.gas-top-up.last.v1:guardian")
    );
    assert_eq!(
        cooldown_key_for(address!("00000000000000000000000000000000000000CC")),
        keccak256("dialectic.orbit.gas-top-up.last.v1:0x00000000000000000000000000000000000000cc")
    );
}

#[test]
fn the_compiled_leaf_decodes_with_everything_it_pins() {
    let lib = fx::compile_blocking(8453, fx::prototypes(8453));
    assert_eq!(lib.iter().count(), 2);
    for action in lib.iter() {
        assert_eq!(action.action, FIXED_COOLDOWN_ACTION);
        assert_eq!(action.instruction.commands.len(), 8);
        let t = decode_fixed(action).expect("the exact shape decodes");
        let operator = t.recipient == fx::OPERATOR;
        assert!(operator || t.recipient == fx::GUARDIAN);
        assert_eq!(
            t.amount,
            U256::from(if operator {
                500_000_000_000_000u64
            } else {
                250_000_000_000_000
            })
        );
        assert_eq!(
            t.wrapped_token,
            address!("4200000000000000000000000000000000000006")
        );
        assert_eq!(
            t.forwarder,
            address!("99a4a565979d6528ab31c9708e2aba92a69107cf")
        );
        let cooldown = t.cooldown.expect("eight calls carry an interval");
        assert_eq!(cooldown.interval, fx::INTERVAL);
        assert_eq!(
            cooldown.key,
            if operator {
                COOLDOWN_KEY_OPERATOR
            } else {
                COOLDOWN_KEY_GUARDIAN
            }
        );
        assert_eq!(Some(cooldown.contracts), cooldown_contracts(8453));
        assert!(cooldown.pinned_on(8453));
        assert!(!cooldown.pinned_on(1), "Ethereum has another revert helper");
        assert!(!cooldown.pinned_on(999), "HyperEVM has its own helpers");
        assert_eq!(measurement_tokens(action), vec![t.wrapped_token]);
    }
    // Ethereum's own set decodes too, and is Ethereum's only.
    let lib = fx::compile_blocking(1, fx::prototypes(1));
    for action in lib.iter() {
        let cooldown = decode_fixed(action).unwrap().cooldown.unwrap();
        assert!(cooldown.pinned_on(1) && !cooldown.pinned_on(8453));
    }
}

#[test]
fn a_custom_recipient_decodes_only_with_its_own_key() {
    let leaf = fx::leaf_to(STRANGER);
    let t = decode_fixed(&leaf).unwrap();
    assert_eq!(t.recipient, STRANGER);
    assert_eq!(t.cooldown.unwrap().key, cooldown_key_for(STRANGER));
    // Another recipient's derived key is not this recipient's.
    let mut wrong = leaf.clone();
    let slot = slot_of(&wrong, cooldown_key_for(STRANGER).as_slice());
    wrong.instruction.state[slot] = Bytes::from(cooldown_key_for(fx::SAFE).to_vec());
    assert!(decode_fixed(&wrong).is_err());
    // Any other word is no key either.
    wrong.instruction.state[slot] = word(U256::from(7));
    assert!(decode_fixed(&wrong).is_err());
    wrong.instruction.state[slot] = word(U256::ZERO);
    assert!(decode_fixed(&wrong).is_err());
}

#[test]
fn a_wrong_selector_call_type_or_layout_is_not_a_top_up() {
    let leaf = op_leaf();
    assert!(decode_fixed(&leaf).is_ok());
    for command in 0..8 {
        // Another function on the same target.
        let flipped = leaf.instruction.commands[command][3] ^ 1;
        assert!(
            decode_fixed(&with_byte(leaf.clone(), command, 3, flipped)).is_err(),
            "selector {command}"
        );
        // DELEGATECALL, STATICCALL, value call, extended command, tuple return.
        for flags in [0u8, 2, 3, 0x41, 0x81] {
            assert!(
                decode_fixed(&with_byte(leaf.clone(), command, 4, flags)).is_err(),
                "flags {command}"
            );
        }
        // A sixth-argument byte that is not padding.
        assert!(
            decode_fixed(&with_byte(leaf.clone(), command, 10, 1)).is_err(),
            "padding {command}"
        );
    }
    // The two selectors swapped between the math calls.
    let mut swapped = leaf.clone();
    swapped.instruction.commands.swap(2, 3);
    assert!(decode_fixed(&swapped).is_err());
    // The check moved after the send.
    let mut reordered = leaf.clone();
    let check = reordered.instruction.commands.remove(4);
    reordered.instruction.commands.push(check);
    assert!(decode_fixed(&reordered).is_err());
}

#[test]
fn wrong_wiring_is_not_a_top_up() {
    let leaf = op_leaf();
    let c = &leaf.instruction.commands;
    let (last, now) = (c[0][11], c[1][11]);
    assert_ne!(last, now);
    let interval = c[2][6];
    let key = c[0][5];
    let amount = c[6][6];
    let cases: Vec<(&str, crate::instructions::Action)> = vec![
        // add(now, interval): the sum no longer starts from the last send.
        ("add reads now", with_byte(leaf.clone(), 2, 5, now)),
        // add(last, last) / add(last, key): the interval is not the committed one.
        ("add adds last", with_byte(leaf.clone(), 2, 6, last)),
        ("add adds the key", with_byte(leaf.clone(), 2, 6, key)),
        // gt(now, next): the comparison is turned around.
        (
            "gt reversed",
            with_byte(with_byte(leaf.clone(), 3, 5, now), 3, 6, c[2][11]),
        ),
        // gt(next, next): never too early.
        (
            "gt compares next with itself",
            with_byte(leaf.clone(), 3, 6, c[2][11]),
        ),
        // The sum is returned into the slot holding now: gt then reads the sum twice.
        (
            "add overwrites now",
            with_byte(with_byte(leaf.clone(), 2, 11, now), 3, 5, now),
        ),
        // revertIfTrue reads a committed zero instead of the comparison.
        (
            "revert reads the interval",
            with_byte(leaf.clone(), 4, 5, interval),
        ),
        ("revert reads now", with_byte(leaf.clone(), 4, 5, now)),
        // The comparison is thrown away.
        ("gt returns nothing", with_byte(leaf.clone(), 3, 11, 255)),
        // set(key, interval): the stored time is not the block time.
        (
            "set stores the interval",
            with_byte(leaf.clone(), 5, 6, interval),
        ),
        // set writes another key than get read.
        (
            "set writes another key",
            with_byte(leaf.clone(), 5, 5, amount),
        ),
        // get returns into the amount slot: the amount is no longer the committed one.
        (
            "get overwrites the amount",
            with_byte(with_byte(leaf.clone(), 0, 11, amount), 2, 5, amount),
        ),
        // The clock returns into the recipient slot.
        (
            "now overwrites the recipient",
            with_byte(
                with_byte(with_byte(leaf.clone(), 1, 11, c[7][5]), 3, 6, c[7][5]),
                5,
                6,
                c[7][5],
            ),
        ),
        // approve and send disagree on the amount.
        (
            "send another amount",
            with_byte(leaf.clone(), 7, 6, interval),
        ),
    ];
    for (name, case) in cases {
        assert!(decode_fixed(&case).is_err(), "{name}");
    }
    // A committed argument the root does not commit is the operator's to choose.
    for slot in [key, interval, amount, c[6][5], c[7][5]] {
        let mut open = leaf.clone();
        open.instruction.bitmap &=
            !(alloy::primitives::U128::from(1u128 << 127) >> usize::from(slot));
        assert!(decode_fixed(&open).is_err(), "uncommitted slot {slot}");
    }
}

#[test]
fn a_ninth_call_a_missing_call_or_an_input_is_not_a_top_up() {
    let leaf = op_leaf();
    let mut nine = leaf.clone();
    nine.instruction.commands.push(leaf.instruction.commands[7]);
    assert!(decode_fixed(&nine).is_err());
    assert!(measurement_tokens(&nine).is_empty());
    let mut seven = leaf.clone();
    seven.instruction.commands.remove(4);
    assert!(decode_fixed(&seven).is_err());
    let mut management = leaf.clone();
    management.kind = crate::instructions::ActionKind::Management;
    assert!(decode_fixed(&management).is_err());
    let mut debt = leaf.clone();
    debt.instruction.is_debt = true;
    assert!(decode_fixed(&debt).is_err());
    let mut with_input = leaf.clone();
    with_input.params.push(crate::instructions::ActionParam {
        name: "amount".into(),
        kind: "uint".into(),
        state_index: 4,
        has_meta_type: false,
    });
    assert!(decode_fixed(&with_input).is_err());
}

#[test]
fn another_store_or_helper_than_the_accepted_ones_is_not_a_top_up() {
    let leaf = op_leaf();
    let other = address!("00000000000000000000000000000000000000ee");
    // Each of the six helper call targets, one at a time, and the store in both places.
    for command in 0..6 {
        assert!(
            decode_fixed(&with_target(leaf.clone(), command, other)).is_err(),
            "target {command}"
        );
        assert!(
            decode_fixed(&with_target(leaf.clone(), command, Address::ZERO)).is_err(),
            "zero {command}"
        );
    }
    let both = with_target(with_target(leaf.clone(), 0, other), 5, other);
    assert!(decode_fixed(&both).is_err(), "another store");
    let both = with_target(with_target(leaf.clone(), 2, other), 3, other);
    assert!(decode_fixed(&both).is_err(), "another math helper");
    // HyperEVM's math helper beside Base's other three is no accepted set.
    let hyper = cooldown_contracts(999).unwrap().math_helper;
    let mixed = with_target(with_target(leaf.clone(), 2, hyper), 3, hyper);
    assert!(decode_fixed(&mixed).is_err(), "mixed chains");
    // Ethereum's revert helper beside Base's other three is Ethereum's set: it decodes, and
    // is accepted on Ethereum only. Every chain-aware caller asks `pinned_on`.
    let ethereum = with_target(
        leaf.clone(),
        4,
        cooldown_contracts(1).unwrap().revert_helper,
    );
    let cooldown = decode_fixed(&ethereum).unwrap().cooldown.unwrap();
    assert!(cooldown.pinned_on(1) && !cooldown.pinned_on(8453));
}

#[test]
fn an_interval_of_zero_or_above_thirty_days_is_not_a_top_up() {
    let leaf = op_leaf();
    let slot = usize::from(leaf.instruction.commands[2][6]);
    for (seconds, ok) in [
        (U256::ZERO, false),
        (U256::from(1), true),
        (U256::from(COOLDOWN_MAX_INTERVAL), true),
        (U256::from(COOLDOWN_MAX_INTERVAL + 1), false),
        (U256::MAX, false),
        (U256::from(1u8) << 64, false),
    ] {
        let mut case = leaf.clone();
        case.instruction.state[slot] = word(seconds);
        assert_eq!(decode_fixed(&case).is_ok(), ok, "{seconds}");
    }
}

#[test]
fn the_money_words_are_checked_as_in_the_two_call_shape() {
    let leaf = op_leaf();
    let c = &leaf.instruction.commands;
    let (spender, amount, to) = (
        usize::from(c[6][5]),
        usize::from(c[6][6]),
        usize::from(c[7][5]),
    );
    let mut zero_amount = leaf.clone();
    zero_amount.instruction.state[amount] = word(U256::ZERO);
    assert!(decode_fixed(&zero_amount).is_err());
    let mut zero_recipient = leaf.clone();
    zero_recipient.instruction.state[to] = word(U256::ZERO);
    assert!(decode_fixed(&zero_recipient).is_err());
    let mut dirty = leaf.clone();
    let mut w = dirty.instruction.state[to].to_vec();
    w[0] = 1;
    dirty.instruction.state[to] = Bytes::from(w);
    assert!(decode_fixed(&dirty).is_err());
    // approve names another spender than the contract that sends.
    let mut other_spender = leaf.clone();
    other_spender.instruction.state[spender] = leaf.instruction.state[to].clone();
    assert!(decode_fixed(&other_spender).is_err());
    assert!(decode_fixed(&with_target(leaf.clone(), 7, STRANGER)).is_err());
}
