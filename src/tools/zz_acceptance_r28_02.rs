//! Cases for the proposer gate and the ownership fact under bad or
//! contradictory chain reads.
use super::onboard_tools::handoff_state;
use crate::onboard::last_run::BroadcastRecord;
use crate::onboard::proposer::{OwnerFacts, waiting_on_new_owner};

fn unconfirmed() -> BroadcastRecord {
    BroadcastRecord {
        step: "ownership_transferred".into(),
        state: "unconfirmed".into(),
        tx_hash: Some("0xabc".into()),
        detail: String::new(),
        at_unix: 1,
        nonce: None,
    }
}
const OPERATOR_STILL: OwnerFacts = OwnerFacts {
    operator_is_owner: true,
    human_owner_count: 2,
};
const HUMANS_3: OwnerFacts = OwnerFacts {
    operator_is_owner: false,
    human_owner_count: 3,
};
const NOBODY: OwnerFacts = OwnerFacts {
    operator_is_owner: false,
    human_owner_count: 0,
};

/// Live getOwners failed or timed out: the proposer gate never instructs.
#[test]
fn owner_read_failure_never_instructs_the_human() {
    assert!(!waiting_on_new_owner(true, None));
    assert!(!waiting_on_new_owner(false, None));
}

/// Owners unreadable with an unconfirmed record: keep waiting, never resend.
#[test]
fn unreadable_owners_keep_an_unconfirmed_broadcast_waiting() {
    assert_eq!(
        handoff_state(false, true, Some(&unconfirmed()), None),
        "broadcast_unconfirmed"
    );
}

/// Owners unreadable and no record at all: the honest state is unknown, not an
/// invitation to continue setup.
#[test]
fn finding_unreadable_owners_without_record_must_be_unknown_not_not_started() {
    assert_eq!(handoff_state(false, true, None, None), "unknown");
}

/// Operator still an owner while the indexer says the delegate is registered:
/// nothing for the human, even with humans present and a receipt on disk.
#[test]
fn operator_still_owner_never_instructs_even_with_receipt_and_humans() {
    assert!(!waiting_on_new_owner(true, Some(OPERATOR_STILL)));
    assert_eq!(handoff_state(false, true, None, Some(true)), "not_started");
}

/// Verified human owners with threshold above one: registration is a delegate
/// signature by any one owner, so the instruction is allowed; threshold is
/// not part of the gate and must not be claimed as satisfied.
#[test]
fn many_human_owners_permit_the_instruction_and_zero_humans_do_not() {
    assert!(waiting_on_new_owner(true, Some(HUMANS_3)));
    assert!(!waiting_on_new_owner(true, Some(NOBODY)));
}

/// Adopted Safe: no handoff receipt exists, so a receipt-keyed gate never
/// instructs; an adopted Safe needs its own verified-ownership route.
#[test]
fn adopted_safe_without_receipt_is_never_instructed_by_this_gate() {
    assert!(!waiting_on_new_owner(false, Some(HUMANS_3)));
    assert_eq!(
        handoff_state(false, false, None, Some(false)),
        "not_applicable"
    );
}

/// Operator gone from the owner set outranks a stale record; a reverted
/// record never becomes confirmed by the owner read alone.
#[test]
fn chain_outranks_sidecar_only_in_the_confirming_direction() {
    assert_eq!(
        handoff_state(false, true, Some(&unconfirmed()), Some(false)),
        "confirmed"
    );
    let mut reverted = unconfirmed();
    reverted.state = "reverted".into();
    assert_eq!(
        handoff_state(false, true, Some(&reverted), Some(false)),
        "reverted"
    );
}
