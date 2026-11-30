//! MultiSend packing for owner batches, and the owner-set checks.
//!
//! The handover batch is kept for one case only: an install upgraded from an earlier release
//! adding a network, whose Safe is created the earlier way so its address is the same on every
//! network (`SafeSeed::continues_earlier_release`). A new install's Safe is created owned by the
//! owner's wallets, with no handover. The batch adds the owner's wallets and removes the agent's
//! key in one transaction or not at all; `addOwnerWithThreshold` prepends, so
//! `prevOwner(operator)` is computed from the planned list, not a chain read. Atomicity is the
//! DELEGATECALL (`operation = 1`).

use alloy::primitives::Address;
use alloy::sol_types::SolCall;

/// `MultiSendCallOnly` 1.4.1 — same address, byte-identical, Ethereum and Base.
///
/// The `CallOnly` variant refuses `delegatecall` in the INNER calls, which is
/// the property we want: the batch's own atomicity comes from the outer
/// operation (see module docs), and no inner call needs delegatecall powers.
pub const MULTISEND_CALL_ONLY: Address =
    alloy::primitives::address!("9641d764fc13c8B624c04430C7356C1C7C8102e2");

/// The head of Safe's owner linked list. `owners[SENTINEL]` is the first owner.
pub const SENTINEL_OWNERS: Address =
    alloy::primitives::address!("0000000000000000000000000000000000000001");

alloy::sol! {
    #[allow(missing_docs)]
    function addOwnerWithThreshold(address owner, uint256 _threshold);
    #[allow(missing_docs)]
    function removeOwner(address prevOwner, address owner, uint256 _threshold);
    #[allow(missing_docs)]
    function multiSend(bytes transactions);
}

/// Safe's `operation` byte, named so the two values cannot be swapped silently.
///
/// Measured: with `Call`, the transfer batch is a no-op — the inner calls come
/// from the multisend contract rather than the Safe, and the Safe rejects them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    /// A plain call. Correct for every INNER call in a `MultiSendCallOnly`
    /// batch, and wrong for the outer one.
    Call = 0,
    /// The Safe executes the target's code in its OWN storage. Required for the
    /// outer `multiSend` call, and refused for inner calls by `CallOnly`.
    DelegateCall = 1,
}

/// The operation the Safe must use to execute a `multiSend` owner batch.
///
/// A named constant rather than a literal at the call site, because `1` is the
/// difference between the batch working and doing nothing at all.
pub const BATCH_OPERATION: Operation = Operation::DelegateCall;

/// `prevOwner` for the operator, as the list will be **after** the adds.
///
/// Derived from the planned batch, never from a chain read — see module docs
/// for the measurement, and why the honest-looking chain read is wrong here.
///
/// `signers` is in the order the batch adds them; since each add prepends, the
/// first one added ends up immediately before the operator.
pub fn prev_owner_for_operator(signers: &[Address]) -> Result<Address, String> {
    signers.first().copied().ok_or_else(|| {
        "no signers: the batch would remove the operator without adding anyone, leaving a Safe \
         with no owner wallet"
            .to_string()
    })
}

/// Reject a transfer that cannot land on exactly `{signers}` at `threshold`.
///
/// Checked before anything is encoded, because every one of these produces a
/// batch that either reverts on chain (a wasted deploy and a confusing error)
/// or succeeds into a Safe the user did not ask for.
pub fn check_transfer_target(
    operator: Address,
    signers: &[Address],
    threshold: u64,
) -> Result<(), String> {
    if signers.is_empty() {
        return Err("no signers were given, so there is nobody to hand the Safe to".to_string());
    }
    if signers.contains(&operator) {
        return Err(format!(
            "{operator} is the operator and is also listed as a signer — the batch removes the \
             operator, so it would land one owner short of what was asked for"
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    for s in signers {
        if !seen.insert(*s) {
            return Err(format!(
                "{s} is listed twice — Safe rejects a duplicate owner, so the whole batch would \
                 revert"
            ));
        }
    }
    if threshold == 0 {
        return Err("threshold 0 would leave a Safe that cannot authorise anything".to_string());
    }
    if threshold > signers.len() as u64 {
        return Err(format!(
            "threshold {threshold} is above the {} signer(s) that will own the Safe, which Safe \
             refuses — the batch would revert",
            signers.len()
        ));
    }
    Ok(())
}

/// One entry in a multisend batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InnerCall {
    pub to: Address,
    pub data: Vec<u8>,
    /// Native value the Safe pays from its own balance inside MultiSend
    /// (delegatecall). Zero for every configuration call.
    pub value: alloy::primitives::U256,
}

/// Pack inner calls the way `MultiSend` reads them:
/// `operation(1) ++ to(20) ++ value(32) ++ dataLength(32) ++ data`.
///
/// Every entry is written with `operation = 0`. `MultiSendCallOnly` reverts on
/// a non-zero inner operation, so this is not a default that could drift into
/// something else — it is the only value the target accepts.
pub fn encode_multisend(calls: &[InnerCall]) -> Vec<u8> {
    let mut packed = Vec::new();
    for call in calls {
        packed.push(Operation::Call as u8);
        packed.extend_from_slice(call.to.as_slice());
        packed.extend_from_slice(&call.value.to_be_bytes::<32>());
        let mut len = [0u8; 32];
        len[24..].copy_from_slice(&(call.data.len() as u64).to_be_bytes());
        packed.extend_from_slice(&len);
        packed.extend_from_slice(&call.data);
    }
    packed
}

/// The inner calls of the transfer batch, in the order they must run.
///
/// Order is load-bearing twice over: the adds must precede the removal (a Safe
/// cannot remove its only owner), and the removal's `prevOwner` is a function
/// of the add order.
pub fn transfer_calls(
    safe: Address,
    operator: Address,
    signers: &[Address],
    threshold: u64,
) -> Result<Vec<InnerCall>, String> {
    check_transfer_target(operator, signers, threshold)?;

    let mut calls: Vec<InnerCall> = signers
        .iter()
        .map(|s| InnerCall {
            value: alloy::primitives::U256::ZERO,
            to: safe,
            // Threshold stays at 1 through the adds: it is raised to its final
            // value by the removal, which is the last call. Setting it early
            // would make an intermediate add revert whenever the final
            // threshold is above the owner count reached so far.
            data: addOwnerWithThresholdCall {
                owner: *s,
                _threshold: alloy::primitives::U256::from(1),
            }
            .abi_encode(),
        })
        .collect();

    calls.push(InnerCall {
        value: alloy::primitives::U256::ZERO,
        to: safe,
        data: removeOwnerCall {
            prevOwner: prev_owner_for_operator(signers)?,
            owner: operator,
            _threshold: alloy::primitives::U256::from(threshold),
        }
        .abi_encode(),
    });

    Ok(calls)
}

/// The full `multiSend(bytes)` calldata to send to [`MULTISEND_CALL_ONLY`],
/// which the Safe must execute with [`BATCH_OPERATION`].
pub fn owner_transfer_batch(
    safe: Address,
    operator: Address,
    signers: &[Address],
    threshold: u64,
) -> Result<Vec<u8>, String> {
    let calls = transfer_calls(safe, operator, signers, threshold)?;
    Ok(multiSendCall {
        transactions: encode_multisend(&calls).into(),
    }
    .abi_encode())
}

/// Whether the Safe now belongs to exactly the people the user named.
///
/// Called with `getOwners`/`getThreshold` read back from the chain AFTER
/// the batch, and the state machine may not advance without it. Set equality,
/// not containment: an extra owner is as wrong as a missing one, and a batch
/// that reverted leaves the operator in place, which this rejects by name.
/// How the live owner set differs from the one Orbit recorded at handoff.
///
/// **A reported state and nothing else.** [`final_owner_set_is_exact`] remains the only
/// predicate any authority gate evaluates: no caller may read this to skip a refusal, shorten
/// a path, mark a step reached or turn a blocked control into an available one. It lets a
/// surface say *what* is different and *what to do* when an extra owner was added.
///
/// The gate is not relaxed: a superset passes for an attacker who adds themselves, and an
/// owner-set comparison cannot see what else changed in modules or the guard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerSetDrift {
    /// Owners on chain that Orbit never recorded.
    pub added: Vec<Address>,
    /// Recorded owners that are no longer on chain. Any of these is corruption.
    pub missing: Vec<Address>,
    /// The operator still owns the Safe: the handoff did not land.
    pub operator_still_owner: bool,
    pub threshold_on_chain: u64,
    pub threshold_recorded: u64,
    /// The recorded owners can still reach the live threshold without the
    /// added parties: nothing Orbit knows about has lost its say.
    pub recorded_owners_still_govern: bool,
}

impl OwnerSetDrift {
    /// Only owners were ADDED: every recorded owner is present, the operator
    /// is gone, the threshold did not fall, and the recorded owners still
    /// reach it by themselves.
    pub fn only_added_owners(&self) -> bool {
        !self.added.is_empty()
            && self.missing.is_empty()
            && !self.operator_still_owner
            && self.recorded_owners_still_govern
    }
    /// One sentence naming the difference and the next action, or `None` when
    /// the live set is exactly the recorded one.
    pub fn sentence(&self) -> Option<String> {
        let list = |a: &[Address]| {
            a.iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        };
        if self.operator_still_owner {
            return Some(
                "The agent wallet is still an owner of this Safe, so the handoff did not land. Run the setup again to hand the Safe to your wallets."
                    .into(),
            );
        }
        if !self.missing.is_empty() {
            return Some(format!(
                "An owner Orbit recorded is no longer on the Safe ({}). Check the Safe's owner history in your Safe app before continuing; Orbit will not act on an owner set it cannot account for.",
                list(&self.missing)
            ));
        }
        if !self.added.is_empty() {
            return Some(format!(
                "This Safe has an owner Orbit did not record ({}). If you added it yourself, setup can't go on until the wallets that control the Safe are the ones chosen at the start; you can add it again once setup is done. If you did not add it, check the Safe's owner history in your Safe app first.",
                list(&self.added)
            ));
        }
        (self.threshold_on_chain != self.threshold_recorded).then(|| format!(
            "This Safe now needs {} approvals, where setup recorded {}. If you changed that yourself, setup can't go on until it needs the number chosen at the start; you can change it again once setup is done. If you did not change it, check the Safe's settings in your Safe app first.",
            self.threshold_on_chain, self.threshold_recorded
        ))
    }
}

/// Read the drift. Owners and threshold must come from ONE observation of the
/// chain — two reads can straddle an owner change and describe a set that
/// never existed — which is why both are taken as arguments here rather than
/// fetched.
pub fn owner_set_drift(
    owners_on_chain: &[Address],
    threshold_on_chain: u64,
    operator: Address,
    signers: &[Address],
    threshold: u64,
) -> OwnerSetDrift {
    let got: std::collections::BTreeSet<_> = owners_on_chain.iter().copied().collect();
    let want: std::collections::BTreeSet<_> = signers.iter().copied().collect();
    let added: Vec<Address> = got.difference(&want).copied().collect();
    let missing: Vec<Address> = want.difference(&got).copied().collect();
    OwnerSetDrift {
        operator_still_owner: got.contains(&operator),
        // The recorded owners still govern when they are all present and enough
        // of them exist to meet the live threshold on their own.
        recorded_owners_still_govern: missing.is_empty()
            && threshold_on_chain >= threshold
            && threshold_on_chain <= want.len() as u64,
        added,
        missing,
        threshold_on_chain,
        threshold_recorded: threshold,
    }
}

pub fn final_owner_set_is_exact(
    owners_on_chain: &[Address],
    threshold_on_chain: u64,
    operator: Address,
    signers: &[Address],
    threshold: u64,
) -> Result<(), String> {
    if owners_on_chain.contains(&operator) {
        return Err(format!(
            "the operator {operator} is still an owner — the transfer batch did not land, and \
             the Safe is still operator-controlled"
        ));
    }
    let got: std::collections::BTreeSet<_> = owners_on_chain.iter().collect();
    let want: std::collections::BTreeSet<_> = signers.iter().collect();
    if got != want {
        let extra: Vec<_> = got.difference(&want).map(|a| a.to_string()).collect();
        let missing: Vec<_> = want.difference(&got).map(|a| a.to_string()).collect();
        return Err(format!(
            "the Safe's owner wallets are not the ones that were asked for — unexpected: [{}], missing: \
             [{}]",
            extra.join(", "),
            missing.join(", ")
        ));
    }
    if threshold_on_chain != threshold {
        return Err(format!(
            "the Safe's threshold is {threshold_on_chain}, but {threshold} was asked for"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod drift_tests {
    use super::*;
    use alloy::primitives::address;

    const OP: Address = address!("f39Fd6e51aad88F6F4ce6aB8827279cffFb92266");
    const A: Address = address!("70997970C51812dc3A010C7d01b50e0d17dc79C8");
    const B: Address = address!("3C44CdDdB6a900fa2b585dd299e03d12FA4293BC");
    const C: Address = address!("90F79bf6EB2c4f870365E785982E1f101E93b906");

    fn drift(live: &[Address], live_threshold: u64) -> OwnerSetDrift {
        owner_set_drift(live, live_threshold, OP, &[A], 1)
    }

    /// The recorded handoff is `{A} @ 1`. The drift REPORT names what changed and what to do;
    /// the authority predicate still refuses every one of these, asserted in the same test so
    /// the two can never quietly diverge.
    #[test]
    fn an_added_owner_is_named_as_added_and_still_does_not_pass_the_strict_predicate() {
        let added = drift(&[A, B], 1);
        assert!(added.only_added_owners(), "{added:?}");
        assert_eq!(added.added, vec![B]);
        assert!(added.missing.is_empty());
        assert!(added.recorded_owners_still_govern);
        let sentence = added.sentence().expect("a sentence");
        assert!(sentence.contains("did not record"), "{sentence}");
        assert!(sentence.contains("If you added it yourself"), "{sentence}");
        // The gate is unchanged: an owner set that is not the recorded one
        // still refuses, and nothing in this module lets a caller skip it.
        assert!(final_owner_set_is_exact(&[A, B], 1, OP, &[A], 1).is_err());
    }

    #[test]
    fn a_missing_recorded_owner_is_never_excused_by_an_added_one() {
        let gone = drift(&[B], 1);
        assert!(!gone.only_added_owners());
        assert_eq!(gone.missing, vec![A]);
        assert!(!gone.recorded_owners_still_govern);
        assert!(gone.sentence().unwrap().contains("no longer on the Safe"));
        let both = drift(&[B, C], 1);
        assert!(!both.only_added_owners(), "{both:?}");
        assert_eq!(both.missing, vec![A]);
        // A present extra never excuses a missing recorded owner: the sentence
        // is the missing one, because that is the fact that matters.
        assert!(both.sentence().unwrap().contains("no longer on the Safe"));
        for live in [vec![B], vec![B, C]] {
            assert!(final_owner_set_is_exact(&live, 1, OP, &[A], 1).is_err());
        }
    }

    /// The operator still owning the Safe is the handoff that did not land,
    /// and it outranks every other difference.
    #[test]
    fn the_operator_still_owning_the_safe_is_reported_first() {
        let stuck = drift(&[OP, A], 1);
        assert!(stuck.operator_still_owner);
        assert!(!stuck.only_added_owners());
        assert!(stuck.sentence().unwrap().contains("still an owner"));
    }

    /// A raised threshold with the recorded owner present: reported, and
    /// `recorded_owners_still_govern` is false once the recorded owners can no
    /// longer meet it by themselves — which is the invariant that keeps the
    /// added-owner state from meaning "nothing changed".
    #[test]
    fn a_threshold_the_recorded_owners_cannot_meet_is_not_an_ordinary_addition() {
        let raised = drift(&[A], 2);
        assert!(!raised.recorded_owners_still_govern, "{raised:?}");
        assert!(raised.sentence().unwrap().contains("needs 2"));
        // Two owners, threshold 2, one recorded: the recorded owner alone can
        // no longer approve, so this is NOT reported as a plain addition.
        let two_of_two = drift(&[A, B], 2);
        assert!(!two_of_two.recorded_owners_still_govern, "{two_of_two:?}");
        assert!(!two_of_two.only_added_owners(), "{two_of_two:?}");
        // …while the same addition at the recorded threshold is.
        assert!(drift(&[A, B], 1).only_added_owners());
    }

    /// A changed threshold halts setup, so its sentence never
    /// says "nothing is wrong"; it says setup can't go on and what to check.
    #[test]
    fn a_changed_threshold_never_says_nothing_is_wrong_on_a_halt() {
        let s = drift(&[A], 2).sentence().unwrap();
        assert!(!s.contains("nothing is wrong"), "{s}");
        assert!(s.contains("can't go on"), "{s}");
        assert!(s.contains("Safe app"), "{s}");
    }

    #[test]
    fn an_unchanged_owner_set_has_nothing_to_say() {
        let same = drift(&[A], 1);
        assert_eq!(same.sentence(), None);
        assert!(!same.only_added_owners());
        assert!(final_owner_set_is_exact(&[A], 1, OP, &[A], 1).is_ok());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy::primitives::address;

    const OP: Address = address!("f39Fd6e51aad88F6F4ce6aB8827279cffFb92266");
    const S1: Address = address!("70997970C51812dc3A010C7d01b50e0d17dc79C8");
    const S2: Address = address!("3C44CdDdB6a900fa2b585dd299e03d12FA4293BC");
    const S3: Address = address!("90F79bf6EB2c4f870365E785982E1f101E93b906");

    #[test]
    fn every_inner_call_is_packed_as_a_plain_call() {
        // MultiSendCallOnly reverts on a non-zero inner operation, so a `1` here
        // is a batch that cannot execute at all.
        let calls = vec![InnerCall {
            value: alloy::primitives::U256::ZERO,
            to: S1,
            data: vec![0xaa, 0xbb],
        }];
        let packed = encode_multisend(&calls);
        assert_eq!(packed[0], 0, "inner operation byte must be CALL");
        assert_eq!(&packed[1..21], S1.as_slice());
        assert_eq!(&packed[21..53], &[0u8; 32], "these calls never send ETH");
        assert_eq!(packed[84], 2, "the low byte of the 32-byte length");
        assert_eq!(&packed[85..], &[0xaa, 0xbb]);
        assert_eq!(packed.len(), 85 + 2);
    }

    #[test]
    fn the_batch_operation_is_delegatecall() {
        // Measured: the identical batch with operation = 0 changes nothing. The
        // Safe has to run multisend in its own storage for `msg.sender == self`.
        assert_eq!(BATCH_OPERATION, Operation::DelegateCall);
        assert_eq!(BATCH_OPERATION as u8, 1);
        assert_eq!(Operation::Call as u8, 0);
    }

    #[test]
    fn a_safe_that_still_has_the_operator_is_not_transferred() {
        let err = final_owner_set_is_exact(&[OP], 1, OP, &[S1, S2, S3], 2).unwrap_err();
        assert!(err.contains("still an owner"), "{err}");
        assert!(
            err.contains("did not land"),
            "the message must say the batch reverted, which is the recoverable case: {err}"
        );
    }

    #[test]
    fn an_extra_owner_fails_the_final_check_just_as_a_missing_one_does() {
        // Containment would pass this. Set equality is the point.
        let err = final_owner_set_is_exact(&[S1, S2, S3], 2, OP, &[S1, S2], 2).unwrap_err();
        assert!(err.contains("unexpected"), "{err}");
        let err = final_owner_set_is_exact(&[S1], 1, OP, &[S1, S2], 1).unwrap_err();
        assert!(err.contains("missing"), "{err}");
    }

    #[test]
    fn the_threshold_is_checked_as_well_as_the_owner_set() {
        let err = final_owner_set_is_exact(&[S1, S2, S3], 1, OP, &[S1, S2, S3], 2).unwrap_err();
        assert!(err.contains("threshold"), "{err}");
    }

    #[test]
    fn the_measured_success_case_passes_the_final_check() {
        // The chain's own answer from case 1: [S3, S2, S1] @ 2, operator gone.
        // Note the order differs from the add order — the check is a set.
        final_owner_set_is_exact(&[S3, S2, S1], 2, OP, &[S1, S2, S3], 2).unwrap();
    }
}

#[cfg(test)]
#[path = "transfer_handover_tests.rs"]
mod handover_tests;
