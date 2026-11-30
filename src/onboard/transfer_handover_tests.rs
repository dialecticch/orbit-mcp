//! The earlier-release handover batch (upgraded install adding a network).
use super::*;
use alloy::primitives::address;

const OP: Address = address!("f39Fd6e51aad88F6F4ce6aB8827279cffFb92266");
const S1: Address = address!("70997970C51812dc3A010C7d01b50e0d17dc79C8");
const S2: Address = address!("3C44CdDdB6a900fa2b585dd299e03d12FA4293BC");
const S3: Address = address!("90F79bf6EB2c4f870365E785982E1f101E93b906");

/// The measurement, pinned. Base fork @ 50099048: the batch with
/// `prevOwner = S1` landed `[S3, S2, S1] @ 2` with the operator gone, while
/// `SENTINEL` and `S3` both reverted whole.
#[test]
fn prev_owner_is_the_first_signer_added_not_the_sentinel() {
    let prev = prev_owner_for_operator(&[S1, S2, S3]).unwrap();
    assert_eq!(
        prev, S1,
        "measured on a Base fork: the first add ends up next to the operator"
    );
    assert_ne!(
        prev, SENTINEL_OWNERS,
        "SENTINEL is what a chain read at BUILD time returns, and it reverts on chain"
    );
    assert_ne!(
        prev, S3,
        "the last signer added is at the HEAD, not next to the operator"
    );
}

#[test]
fn a_transfer_with_no_signers_is_refused_before_it_can_orphan_the_safe() {
    let err = prev_owner_for_operator(&[]).unwrap_err();
    assert!(err.contains("no signers"), "{err}");
    assert!(check_transfer_target(OP, &[], 1).is_err());
}

#[test]
fn the_operator_may_not_also_be_a_signer() {
    // Otherwise the batch removes the operator and lands one owner short of
    // what the user asked for — a success that is wrong.
    let err = check_transfer_target(OP, &[S1, OP], 1).unwrap_err();
    assert!(err.contains("operator"), "{err}");
}

#[test]
fn a_duplicate_signer_is_caught_here_rather_than_by_a_revert() {
    let err = check_transfer_target(OP, &[S1, S2, S1], 2).unwrap_err();
    assert!(err.contains("twice"), "{err}");
}

#[test]
fn a_threshold_the_owner_set_cannot_meet_is_refused() {
    assert!(check_transfer_target(OP, &[S1, S2], 3).is_err());
    assert!(check_transfer_target(OP, &[S1, S2], 0).is_err());
    assert!(check_transfer_target(OP, &[S1, S2], 2).is_ok());
}

#[test]
fn the_adds_come_first_and_the_removal_is_last() {
    let safe = address!("03c7FcC12684F805bF6ed3116aF5Dbb10d154658");
    let calls = transfer_calls(safe, OP, &[S1, S2, S3], 2).unwrap();
    assert_eq!(calls.len(), 4, "three adds and one removal");
    for c in &calls {
        assert_eq!(c.to, safe, "every inner call is to the Safe itself");
    }
    let add = addOwnerWithThresholdCall::SELECTOR;
    let remove = removeOwnerCall::SELECTOR;
    assert_eq!(&calls[0].data[..4], &add);
    assert_eq!(&calls[1].data[..4], &add);
    assert_eq!(&calls[2].data[..4], &add);
    assert_eq!(
        &calls[3].data[..4],
        &remove,
        "the removal must be last: a Safe cannot remove its only owner"
    );
}

#[test]
fn the_adds_hold_the_threshold_at_one_and_the_removal_sets_the_final_value() {
    let safe = address!("03c7FcC12684F805bF6ed3116aF5Dbb10d154658");
    let calls = transfer_calls(safe, OP, &[S1, S2, S3], 3).unwrap();
    for (i, c) in calls[..3].iter().enumerate() {
        let decoded = addOwnerWithThresholdCall::abi_decode(&c.data).unwrap();
        assert_eq!(
            decoded._threshold,
            alloy::primitives::U256::from(1),
            "add {i} must not raise the threshold above the owner count reached so far"
        );
    }
    let decoded = removeOwnerCall::abi_decode(&calls[3].data).unwrap();
    assert_eq!(decoded._threshold, alloy::primitives::U256::from(3));
    assert_eq!(decoded.prevOwner, S1);
    assert_eq!(decoded.owner, OP);
}
