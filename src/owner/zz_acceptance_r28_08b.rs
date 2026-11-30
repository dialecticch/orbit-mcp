//! Adversarial cases for the Safe-direct Core HYPE top-up as an owner batch and the native-value signing seam.
use super::core_hype_top_up::{
    Artifact, Funding, load_all, preimage_from_batch, preimage_matches_batch, route_calls, save,
    verify_route,
};
use crate::onboard::{
    batch_show::{ShownCall, digest, fold},
    transfer as tr,
};
use crate::owner_tx::{ValueCall, build_value_batch};
use crate::reads::hypercore::{EscrowScope, forwarder_escrow};
use alloy::primitives::{Address, U256};
use serde_json::json;

const SAFE: Address = Address::repeat_byte(0x11);
const DEPOSIT: Address = crate::gas_top_up::CORE_DEPOSIT_ADDRESS;
const HYPE: u128 = 1_000_000_000_000_000_000;
fn amount() -> U256 {
    U256::from(3 * HYPE / 100)
} // 0.03 HYPE
fn word(v: U256) -> Vec<u8> {
    v.to_be_bytes::<32>().to_vec()
}
fn count(hay: &[u8], needle: &[u8]) -> usize {
    hay.windows(needle.len()).filter(|w| *w == needle).count()
}

/// Value appears exactly once in the packed MultiSend, exactly once in the
/// batch JSON, on exactly one preimage call, and the SafeTx value is zero for
/// the two-call batch (it rides inside the packing).
#[test]
fn value_is_counted_exactly_once_in_packing_json_and_preimage() {
    // Partial native funding so the unwrap amount (0.02) differs from the send amount
    // (0.03): the send's value word must then appear exactly once anywhere.
    let calls = route_calls(
        "hyperevm",
        amount(),
        Funding {
            native: U256::from(HYPE / 100),
            wrapped: U256::from(HYPE),
        },
    )
    .unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(
        count(&calls[0].data, &word(U256::from(2 * HYPE / 100))),
        1,
        "the unwrap carries the shortfall, not the amount"
    );
    let inner: Vec<tr::InnerCall> = calls
        .iter()
        .map(|c| tr::InnerCall {
            to: c.to,
            data: c.data.clone(),
            value: c.value,
        })
        .collect();
    let packed = tr::encode_multisend(&inner);
    assert_eq!(
        count(&packed, &word(amount())),
        1,
        "amount word once in the packing"
    );
    // Structural read of the packing (operation 1 byte, to 20, value 32, dataLength 32, data):
    // exactly two calls, values [0, amount], the send with empty data.
    let mut i = 0;
    let mut values = Vec::new();
    let mut lens = Vec::new();
    while i < packed.len() {
        let value = U256::from_be_slice(&packed[i + 21..i + 53]);
        let len = usize::try_from(U256::from_be_slice(&packed[i + 53..i + 85])).unwrap();
        values.push(value);
        lens.push(len);
        i += 85 + len;
    }
    assert_eq!(values, vec![U256::ZERO, amount()]);
    assert_eq!(lens[1], 0, "the native send carries no calldata");
    let (batch, _) = build_value_batch("t", "d", 999, SAFE, 1, &calls).unwrap();
    let json = serde_json::to_string(&batch).unwrap();
    assert_eq!(
        json.matches(&format!("\"value\":\"{}\"", amount())).count(),
        1,
        "{json}"
    );
    assert_eq!(json.matches("\"value\":\"0\"").count(), 1);
    let preimage = preimage_from_batch(SAFE, 999, 7, &batch).unwrap();
    assert_eq!(
        preimage.calls.iter().filter(|c| !c.value.is_zero()).count(),
        1
    );
    let (to, safe_tx_value, data, op) =
        crate::onboard::batch_show::fold_with(&preimage.calls, true).unwrap();
    assert_eq!(op, 1, "MultiSend is a delegatecall");
    assert!(
        safe_tx_value.is_zero(),
        "the SafeTx sends nothing itself; MultiSend carries the value"
    );
    assert_ne!(to, DEPOSIT);
    assert_eq!(
        count(&data, &word(amount())),
        1,
        "the folded SafeTx data carries the amount once"
    );
    // Moving the value onto the unwrap call changes the digest: value is not silently ignored.
    let mut moved = preimage.clone();
    moved.calls[0].value = amount();
    moved.calls[1].value = U256::ZERO;
    assert_ne!(digest(&moved).unwrap(), digest(&preimage).unwrap());
}

/// Forged route-shaped inputs from outside the module are refused.
#[test]
fn forged_route_shapes_are_refused() {
    let wrapper = super::core_hype_top_up::wrapped_native_for("hyperevm").unwrap();
    let send = |to: Address, value: U256| ValueCall {
        to,
        value,
        data: Vec::new(),
        summary: String::new(),
    };
    let withdraw_calldata = |wad: U256| {
        // withdraw(uint256): selector then the amount word, as the wrapper reads it.
        let mut data = alloy::primitives::keccak256("withdraw(uint256)")[..4].to_vec();
        data.extend_from_slice(&wad.to_be_bytes::<32>());
        data
    };
    let withdraw = |to: Address| ValueCall {
        to,
        value: U256::ZERO,
        data: withdraw_calldata(U256::from(1)),
        summary: String::new(),
    };
    let mut near = DEPOSIT.into_array();
    near[19] = 0x23;
    assert!(
        verify_route(&[send(Address::from(near), amount())]).is_err(),
        "near-miss deposit address"
    );
    assert!(
        verify_route(&[send(Address::repeat_byte(0x33), amount())]).is_err(),
        "another system address"
    );
    let mut near_wrapper = wrapper.into_array();
    near_wrapper[19] ^= 1;
    assert!(
        verify_route(&[
            withdraw(Address::from(near_wrapper)),
            send(DEPOSIT, amount())
        ])
        .is_err(),
        "near-miss wrapper"
    );
    let mut approve = withdraw(wrapper);
    approve.data[..4].copy_from_slice(&[0x09, 0x5e, 0xa7, 0xb3]);
    assert!(
        verify_route(&[approve, send(DEPOSIT, amount())]).is_err(),
        "approve is not withdraw"
    );
    assert!(
        verify_route(&[send(DEPOSIT, amount()), withdraw(wrapper)]).is_err(),
        "send must be last"
    );
    assert!(
        verify_route(&[
            withdraw(wrapper),
            withdraw(wrapper),
            send(DEPOSIT, amount())
        ])
        .is_err(),
        "three calls"
    );
    assert!(
        verify_route(&[send(DEPOSIT, U256::ZERO)]).is_err(),
        "zero-value send"
    );
    assert!(verify_route(&[]).is_err());
    // The genuine shapes pass.
    assert!(verify_route(&[withdraw(wrapper), send(DEPOSIT, amount())]).is_ok());
    assert!(verify_route(&[send(DEPOSIT, amount())]).is_ok());
}

/// A tampered artifact is never persisted and a hand-written mismatch is never loaded.
#[test]
fn tampered_batch_is_refused_at_save_and_skipped_at_load() {
    let dir = tempfile::tempdir().unwrap();
    let calls = route_calls(
        "hyperevm",
        amount(),
        Funding {
            native: U256::ZERO,
            wrapped: U256::from(HYPE),
        },
    )
    .unwrap();
    let (batch, _) = build_value_batch("t", "d", 999, SAFE, 1, &calls).unwrap();
    let preimage = preimage_from_batch(SAFE, 999, 7, &batch).unwrap();
    let mut tampered: serde_json::Value = serde_json::to_value(&batch).unwrap();
    // Move the value from the send onto the unwrap call after the preimage was taken.
    tampered["transactions"][0]["value"] = json!(amount().to_string());
    tampered["transactions"][1]["value"] = json!("0");
    let artifact = Artifact {
        machine: "m".into(),
        chain: "hyperevm".into(),
        chain_id: 999,
        safe: SAFE,
        amount_base_units: amount(),
        unwrap_base_units: amount(),
        before_core_hype_units: None,
        preimage: preimage.clone(),
        safe_tx_hash: digest(&preimage).unwrap(),
        tx_builder_json: tampered.to_string(),
        from_block: 1,
        created_at_ms: 1,
        simulation: "fork".into(),
    };
    assert!(save(dir.path(), &artifact).is_err(), "mismatch never saved");
    assert!(load_all(dir.path(), "m").is_empty());
    // Written straight to disk, bypassing save: skipped by load_all (preimage and digest re-verified).
    let dir2 = super::core_hype_top_up::artifact_dir(dir.path(), "m");
    std::fs::create_dir_all(&dir2).unwrap();
    std::fs::write(
        dir2.join("deadbeef.json"),
        serde_json::to_vec(&artifact).unwrap(),
    )
    .unwrap();
    assert!(
        load_all(dir.path(), "m").is_empty(),
        "a mismatched artifact on disk is not a prepared top-up"
    );
    let mut wrong_hash = artifact.clone();
    wrong_hash.tx_builder_json = serde_json::to_string(&batch).unwrap();
    wrong_hash.safe_tx_hash = alloy::primitives::B256::repeat_byte(0xee);
    std::fs::write(
        dir2.join("wronghash.json"),
        serde_json::to_vec(&wrong_hash).unwrap(),
    )
    .unwrap();
    assert!(
        load_all(dir.path(), "m").is_empty(),
        "a digest that does not name the preimage is skipped"
    );
    // The genuine artifact saves once and only once.
    let genuine = Artifact {
        tx_builder_json: serde_json::to_string(&batch).unwrap(),
        ..artifact
    };
    assert!(save(dir.path(), &genuine).is_ok());
    assert!(
        save(dir.path(), &genuine)
            .unwrap_err()
            .contains("already recorded"),
        "exact-once by hash"
    );
    assert_eq!(load_all(dir.path(), "m").len(), 1);
    assert!(preimage_matches_batch(&preimage, &batch).is_ok());
}

/// The shared fold refuses native value unless the preimage was built by the Core HYPE route; a generic calldata call carrying
/// value has no digest at all.
#[test]
fn generic_fold_accepts_value_on_a_calldata_call_outside_the_route() {
    let calls = vec![ShownCall {
        to: Address::repeat_byte(0xaa),
        data: "0x095ea7b3".into(),
        value: U256::from(5),
    }];
    let refused = fold(&calls).unwrap_err();
    assert!(refused.contains("native value"), "{refused}");
    let folded = crate::onboard::batch_show::fold_with(&calls, true);
    assert_eq!(
        folded.unwrap().1,
        U256::from(5),
        "only a route-built preimage folds it"
    );
    assert!(
        verify_route(&[ValueCall {
            to: Address::repeat_byte(0xaa),
            value: U256::from(5),
            data: vec![0x09, 0x5e, 0xa7, 0xb3],
            summary: String::new()
        }])
        .is_err(),
        "the route module refuses the same shape"
    );
}

/// The live forwarder answer shows the stranded amount.
#[test]
fn live_forwarder_shape_shows_the_stranded_escrow_from_evm_escrows() {
    let live =
        json!({"balances": [], "evmEscrows": [{"coin": "HYPE", "token": 150, "total": "0.007"}]});
    let scope = EscrowScope {
        forwarders: vec![Address::repeat_byte(0xc8)],
        attributed_base_units: U256::from(7_000_000_000_000_000u128),
        harvest_count: 14,
    };
    let seen = forwarder_escrow(&scope, &[Some((&live, 1))]);
    assert_eq!(seen.forwarder_core_hype_units.as_deref(), Some("0.007"));
    assert_eq!(seen.forwarder_balance_source, Some("evmEscrows"));
    assert_eq!(seen.status, "observed");
    // Both fields present: evmEscrows wins and says so; an unread forwarder stays unavailable.
    let both = json!({"balances": [{"coin": "HYPE", "token": 150, "total": "0.1"}], "evmEscrows": [{"coin": "HYPE", "token": 150, "total": "0.007"}]});
    let two = EscrowScope {
        forwarders: vec![Address::repeat_byte(0xc8), Address::repeat_byte(0xc9)],
        attributed_base_units: U256::ZERO,
        harvest_count: 0,
    };
    let seen = forwarder_escrow(&two, &[Some((&both, 1)), None]);
    assert_eq!(seen.forwarder_core_hype_units.as_deref(), Some("0.007"));
    assert_eq!(seen.forwarder_balance_source, Some("evmEscrows"));
    assert!(seen.forwarders[1].core_hype_units.is_none());
    let scientific =
        json!({"balances": [], "evmEscrows": [{"coin": "HYPE", "token": 150, "total": "7e-3"}]});
    assert_eq!(
        forwarder_escrow(&scope, &[Some((&scientific, 1))]).status,
        "forwarder_balance_unavailable"
    );
}
