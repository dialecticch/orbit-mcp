//! The CCTP claim decision, as a pure function of facts.
//!
//! A CCTP transfer burns on the source and mints only when someone submits
//! `receiveMessage` on the destination, so "burned but unminted" is a state
//! that must be reconciled: submitting wrongly wastes gas or races our own
//! claim, and not submitting strands funds silently.
//!
//! Every decision is a chain fact, separated from the acting so it can be
//! tested without a chain:
//!
//!   * SETTLED is decided by the destination `MintAndWithdraw` event only.
//!   * ALREADY CLAIMED is decided by `usedNonces` on the destination
//!     transmitter. The claim is permissionless, so a claim by Circle's
//!     forwarder or a stranger is a normal outcome.
//!   * Iris is consulted only for the bytes. It never decides.
//!
//! A failed read is never permission to act: if `usedNonces` is unreadable we
//! wait, and the escalation clock makes a persistent wait loud.

use alloy::primitives::{B256, Bytes, U256};

use crate::bridges::{
    PendingBridge,
    cctp::{self, nonce_from_message},
    iris::{self, Attestation},
};

/// How long a submitted claim is presumed in flight before we consider
/// re-submitting. A claim is one plain tx; if it has not produced a mint within
/// this window it either reverted or was dropped, and `usedNonces` will say which
/// (a landed claim marks the nonce, so a re-submit cannot double-mint).
pub const CLAIM_INFLIGHT_S: i64 = 600;

/// When a burned-but-unminted transfer becomes LOUD: 4x the measured
/// attestation time ([`iris::EXPECTED_ATTESTATION_S`]), about 92 minutes.
///
/// The multiple keeps the threshold clear of transfers that are merely slower
/// than one sample. Change the constant it is built from, not the multiplier.
pub const ESCALATE_AFTER_S: i64 = iris::EXPECTED_ATTESTATION_S * 4;

/// What the destination mint said, when it has happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MintInfo {
    pub tx_hash: Option<String>,
    /// Raw USDC units actually minted to the recipient.
    pub amount: U256,
    /// What Circle's forwarder took, if anything. `0` on a 1:1 self-claim.
    pub fee_collected: U256,
}

/// The facts a claim decision is made from. Every `Option` that means "could not
/// read" is spelled out as such, because conflating it with a negative answer is
/// how a probe starts inventing permission.
#[derive(Debug, Clone)]
pub struct ClaimFacts {
    /// What Iris says — advisory, and only ever a source of bytes.
    pub attestation: Attestation,
    /// `usedNonces(nonce) != 0` on the DESTINATION transmitter. `None` = the read
    /// failed, which is not the same as `Some(false)`.
    pub nonce_used: Option<bool>,
    /// The destination `MintAndWithdraw`, if observed. The only settlement fact.
    pub mint: Option<MintInfo>,
    /// When we last submitted a claim, if we have.
    pub claim_submitted_unix: Option<i64>,
    /// The burn names the only address that may claim it.
    pub named_claimer: bool,
    /// The destination no longer accepts this attestation.
    pub expired: bool,
    pub now: i64,
}

/// What to do about one pending CCTP burn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaimAction {
    /// The destination mint was observed. Terminal, and the amount is what
    /// actually arrived — not what we hoped would.
    Settled(MintInfo),
    /// Submit `receiveMessage(message, attestation)` on the destination
    /// transmitter from the operator EOA.
    Submit {
        message: Bytes,
        attestation: Bytes,
        nonce: B256,
    },
    /// The nonce is spent, so the message HAS been received — by us, by Circle's
    /// forwarder, or by a stranger; permissionless means we cannot tell and do not
    /// need to. Do not submit. The mint is what confirms it, and it is either
    /// already in the same block or moments away.
    AlreadyClaimed { nonce: B256 },
    /// Nothing to do this pass, with the reason — which is what the escalation
    /// message and the operator both read.
    Wait { why: String },
}

/// Decide, from facts alone.
pub fn decide(facts: &ClaimFacts) -> ClaimAction {
    // 1. The destination event outranks everything, including our own record of
    //    what we submitted. If the USDC minted, the transfer is done, whoever
    //    made that happen.
    if let Some(mint) = &facts.mint {
        return ClaimAction::Settled(mint.clone());
    }

    // 2. No bytes, nothing to submit. This is the normal state for the first
    //    minutes of every burn.
    let (message, attestation) = match &facts.attestation {
        Attestation::Complete {
            message,
            attestation,
            ..
        } => (message, attestation),
        Attestation::NotObserved => {
            return ClaimAction::Wait {
                why:
                    "Circle has not yet indexed the burn transaction (attestation service returns \
                      not-found) — normal for the first minutes after a burn"
                        .into(),
            };
        }
        Attestation::Pending => {
            return ClaimAction::Wait {
                why: "Circle has indexed the burn but not yet attested it — no claim bytes exist \
                      yet"
                .into(),
            };
        }
    };

    // 3. The nonce comes from the MESSAGE, not from Iris's decoded view of it, so
    //    that the replay check does not depend on the attestation service being
    //    right about anything.
    let Some(nonce) = nonce_from_message(message) else {
        return ClaimAction::Wait {
            why: format!(
                "attestation received but its message is too short to carry a nonce ({} bytes) — \
                 refusing to submit a claim whose replay protection cannot be checked",
                message.len()
            ),
        };
    };

    // 4. Already spent → never submit. Two claims for one message is not a
    //    correctness problem on-chain (the second reverts) but it IS a real cost
    //    and a misleading ledger, and it can only ever be someone else's mint
    //    that we then fail to attribute.
    match facts.nonce_used {
        Some(true) => return ClaimAction::AlreadyClaimed { nonce },
        // A failed read is not permission. Waiting here is what makes the
        // escalation clock — not a blind submit — the answer to a broken RPC.
        None if facts.named_claimer => {
            return ClaimAction::Wait {
                why: super::claim_pass::NAMED_CLAIMER_UNREAD.into(),
            };
        }
        None => {
            return ClaimAction::Wait {
                why: "could not read usedNonces on the destination transmitter, so whether this \
                      message was already claimed is UNKNOWN — not submitting a claim on an \
                      unverified replay check"
                    .into(),
            };
        }
        Some(false) if facts.named_claimer => {
            return ClaimAction::Wait {
                why: super::claim_pass::NAMED_CLAIMER.into(),
            };
        }
        Some(false) => {}
    }

    // 5. Our own claim may already be in flight. Re-submitting inside the window
    //    would just race ourselves. An unspent Circle nonce does NOT prove the
    //    operator transaction is absent: the submitter reuses its journaled
    //    signed bytes/nonce after this window, never a replacement transaction.
    if let Some(at) = facts.claim_submitted_unix
        && facts.now - at < CLAIM_INFLIGHT_S
    {
        return ClaimAction::Wait {
            why: format!(
                "a claim was submitted {}s ago and the nonce is still unspent — presumed in \
                 flight; will recover the same attempt after {CLAIM_INFLIGHT_S}s if it never lands",
                facts.now - at
            ),
        };
    }

    // 6. A claim the destination would only refuse.
    if facts.expired {
        return ClaimAction::Wait {
            why: super::claim_pass::EXPIRED_ATTESTATION.into(),
        };
    }

    ClaimAction::Submit {
        message: message.clone(),
        attestation: attestation.clone(),
        nonce,
    }
}

/// A burned-but-unminted transfer that has been that way too long.
///
/// Two genuinely different stuck states, because they have different remedies and
/// telling an operator the wrong one wastes the only thing they have (time):
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Escalation {
    /// Attested, claimable by ANYONE, and still not minted. The remedy is a
    /// transaction, and the calldata for it is in the message.
    Claimable {
        message: String,
        /// `to` for the remedy tx.
        transmitter: String,
        /// Full `receiveMessage` calldata, hex — submittable by any funded
        /// address, because `destinationCaller` is `bytes32(0)`.
        calldata: String,
    },
    /// Not attested. There is nothing to submit yet, so telling anyone to submit
    /// calldata would be telling them to do something impossible.
    Unattested { message: String },
}

impl Escalation {
    pub fn message(&self) -> &str {
        match self {
            Self::Claimable { message, .. } | Self::Unattested { message } => message,
        }
    }
}

/// Should this pending burn be loud, and with which remedy?
///
/// Reads only the persisted row plus the current attestation, so it works
/// identically at boot, in the poller, and from `health_check` — a stuck transfer
/// must not be visible only to whichever surface happens to run first.
pub fn escalation(p: &PendingBridge, attestation: &Attestation, now: i64) -> Option<Escalation> {
    escalation_unless(p, attestation, None, now)
}

/// The same; `no_claim` says why nobody can use the attestation in hand, so none is offered.
pub(crate) fn escalation_unless(
    p: &PendingBridge,
    attestation: &Attestation,
    no_claim: Option<&str>,
    now: i64,
) -> Option<Escalation> {
    if p.state.is_terminal() || p.bridge != crate::bridges::BridgeKind::CctpV2.label() {
        return None;
    }
    let elapsed = now - p.sent_unix;
    if elapsed < ESCALATE_AFTER_S {
        return None;
    }
    let mins = elapsed / 60;
    let head = format!(
        "CCTP burn unreconciled locally for {mins} minutes: {} raw units of {} left the Safe on {} (tx {}) \
         and destination settlement is not recorded locally on {}",
        p.input_amount,
        p.input_token,
        p.source_chain,
        p.source_tx.as_deref().unwrap_or("<unknown>"),
        p.dest_chain,
    );
    if let Some(why) = no_claim {
        return Some(Escalation::Unattested {
            message: format!("{head}. {why}."),
        });
    }
    if let Attestation::Complete { message, .. } = attestation
        && !message.is_empty()
        && let Err(reason) = super::metadata::verify_pending_message(p, message)
    {
        return Some(Escalation::Unattested {
            message: format!(
                "{head}. Claim verification is incomplete: {reason}. No claim calldata is offered until the recorded deployment and message agree."
            ),
        });
    }
    match attestation {
        // An attested burn whose BYTES we hold: the remedy is a transaction, and the
        // calldata goes in the message.
        //
        // `is_empty` is the case `stuck_burns` produces — it knows an attestation
        // exists (the row says so) but does not hold the bytes, because it makes no
        // network call. Rendering `receiveMessage()` with empty arguments would hand
        // an operator calldata that reverts, which is worse than telling them
        // Orbit has the claim in hand.
        Attestation::Complete {
            message,
            attestation: att,
            ..
        } if !att.is_empty() && super::metadata::verify_pending_message(p, message).is_ok() => {
            let route = p.cctp_route.as_ref().expect("checked above");
            let calldata = cctp::claim_calldata(message, att);
            Some(Escalation::Claimable {
                message: format!(
                    "{head}. Circle HAS attested it, so the claim is available to anyone: \
                     `receiveMessage` on the destination is PERMISSIONLESS (destinationCaller is \
                     bytes32(0)) and the recipient is fixed in the signed message, so submitting it \
                     from ANY funded address delivers the funds to the Safe and to nobody else. \
                     Remedy: send the calldata below to {} on {}. Orbit will keep trying; this is \
                     the manual path if it cannot.",
                    route.destination.message_transmitter, p.dest_chain
                ),
                transmitter: route.destination.message_transmitter.to_string(),
                calldata: format!("0x{}", alloy::primitives::hex::encode(&calldata)),
            })
        }
        // Attested but the bytes are not in hand here (see above), so name the state
        // without inventing a remedy for it.
        Attestation::Complete { .. } => Some(Escalation::Unattested {
            message: format!(
                "{head}. An attestation was recorded, but verified claim bytes are unavailable here. \
                 The next poll checks the deployment, message and replay state before any claim. \
                 Review the operation's recovery reason if it remains pending."
            ),
        }),
        _ => Some(Escalation::Unattested {
            message: format!(
                "{head}. Circle has NOT attested it yet ({}), so there is no claim to submit — \
                 calldata does not exist for an unattested message. Check Circle's status, \
                 and don't send it again. Escalated because {mins} minutes \
                 is past {}× the expected attestation time.",
                attestation.label(),
                ESCALATE_AFTER_S / iris::EXPECTED_ATTESTATION_S,
            ),
        }),
    }
}

/// Every pending CCTP burn that is past its escalation threshold, rendered for an
/// operator surface.
///
/// ONE reader, called by `health_check`, `verify_setup` and the watchdog, because
/// three surfaces computing "is anything stuck" three ways is how they come to
/// disagree — and the one that disagrees quietly is the one somebody trusts.
///
/// Reads the LEDGER only: no chain calls or Iris call. This identifies overdue
/// local reconciliation, not proof that destination settlement has not happened.
/// The saved attestation state is advisory and may be stale; live claim decisions
/// still require the resolver's message, deployment and replay checks.
pub fn stuck_burns(rows: &[PendingBridge], now: i64) -> Vec<Escalation> {
    rows.iter()
        .filter_map(|p| {
            // The row's own last-seen attestation state, so the remedy matches
            // reality without this function performing a network call.
            let attestation = match p.attestation_status.as_deref() {
                Some("complete") => Attestation::Complete {
                    forward_state: None,
                    // The bytes are not on the row; the escalation only needs to
                    // know that an attestation EXISTS to name the right remedy, and
                    // the poller's own escalation (which has the bytes) is what
                    // carries the calldata.
                    message: Bytes::new(),
                    attestation: Bytes::new(),
                    nonce: None,
                },
                Some("not_observed") => Attestation::NotObserved,
                _ => Attestation::Pending,
            };
            escalation(p, &attestation, now)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridges::{BridgeKind, BridgeState};

    /// A well-formed 248-byte v2 message: version | srcDomain | dstDomain | nonce…
    fn message_with_nonce(byte: u8) -> Bytes {
        let mut m = vec![0u8; 248];
        m[3] = 1; // version 1
        m[11] = 6; // destinationDomain 6 (Base) — header layout as observed
        for b in m.iter_mut().skip(12).take(32) {
            *b = byte;
        }
        Bytes::from(m)
    }

    fn complete(byte: u8) -> Attestation {
        Attestation::Complete {
            message: message_with_nonce(byte),
            attestation: Bytes::from(vec![0xaa, 0xbb]),
            // The self-claim signature Circle reports: the forwarder could not be
            // paid, which is the 1:1 path working.
            forward_state: Some("FAILED".into()),
            nonce: Some("42".into()),
        }
    }

    fn facts(attestation: Attestation, nonce_used: Option<bool>) -> ClaimFacts {
        ClaimFacts {
            attestation,
            nonce_used,
            mint: None,
            claim_submitted_unix: None,
            named_claimer: false,
            expired: false,
            now: 1_800_000_000,
        }
    }

    fn mint() -> MintInfo {
        MintInfo {
            tx_hash: Some("0xmint".into()),
            amount: U256::from(15_000_000u64),
            fee_collected: U256::ZERO,
        }
    }

    #[test]
    fn an_attested_unspent_message_is_submitted() {
        match decide(&facts(complete(0x11), Some(false))) {
            ClaimAction::Submit { nonce, .. } => {
                assert_eq!(nonce.0[0], 0x11, "nonce read from the message body");
            }
            other => panic!("expected Submit, got {other:?}"),
        }
    }

    /// The claim is permissionless, so a stranger claiming it is NORMAL. We must
    /// not submit, and we must not treat it as an error either.
    #[test]
    fn a_spent_nonce_is_never_resubmitted() {
        assert!(matches!(
            decide(&facts(complete(0x22), Some(true))),
            ClaimAction::AlreadyClaimed { .. }
        ));
    }

    /// THE settlement rule: the destination event outranks everything, including
    /// a nonce we could not read and an attestation we never got.
    #[test]
    fn the_destination_mint_decides_regardless_of_anything_else() {
        let mut f = facts(Attestation::NotObserved, None);
        f.mint = Some(mint());
        match decide(&f) {
            ClaimAction::Settled(m) => assert_eq!(m.amount, U256::from(15_000_000u64)),
            other => panic!("expected Settled, got {other:?}"),
        }
    }

    /// A failed replay-protection read must not become permission to submit.
    #[test]
    fn an_unreadable_nonce_check_waits_rather_than_submitting_blind() {
        match decide(&facts(complete(0x33), None)) {
            ClaimAction::Wait { why } => {
                assert!(why.contains("UNKNOWN"), "{why}");
                assert!(why.contains("not submitting"), "{why}");
            }
            other => panic!("a failed read is not permission: {other:?}"),
        }
    }

    /// No bytes, no claim — and the two no-bytes states are distinguishable,
    /// because "Circle has not seen it" and "Circle has not signed it" call for
    /// different follow-up.
    #[test]
    fn missing_bytes_never_produce_a_submission() {
        for (att, needle) in [
            (Attestation::NotObserved, "not yet indexed"),
            (Attestation::Pending, "not yet attested"),
        ] {
            match decide(&facts(att, Some(false))) {
                ClaimAction::Wait { why } => assert!(why.contains(needle), "{why}"),
                other => panic!("expected Wait, got {other:?}"),
            }
        }
    }

    /// A message too short to carry a nonce cannot have its replay protection
    /// checked, so it is not submitted — a truncated message is exactly when
    /// "just try it" is most dangerous.
    #[test]
    fn a_message_without_a_readable_nonce_is_refused() {
        let att = Attestation::Complete {
            message: Bytes::from(vec![0u8; 20]),
            attestation: Bytes::from(vec![0xaa]),
            forward_state: None,
            nonce: None,
        };
        match decide(&facts(att, Some(false))) {
            ClaimAction::Wait { why } => assert!(why.contains("too short"), "{why}"),
            other => panic!("expected Wait, got {other:?}"),
        }
    }

    #[test]
    fn an_inflight_claim_is_not_resubmitted_until_the_window_passes() {
        let mut f = facts(complete(0x44), Some(false));
        f.claim_submitted_unix = Some(f.now - 60);
        assert!(matches!(decide(&f), ClaimAction::Wait { .. }));
        // Past the window and the nonce STILL unspent → the earlier attempt did
        // not land, so try again. usedNonces is what makes this safe.
        f.claim_submitted_unix = Some(f.now - CLAIM_INFLIGHT_S - 1);
        assert!(matches!(decide(&f), ClaimAction::Submit { .. }));
    }

    fn pending_cctp(sent_unix: i64) -> PendingBridge {
        PendingBridge {
            bridge: BridgeKind::CctpV2.label().to_string(),
            bridge_id: 3,
            source_chain: "base".into(),
            dest_chain: "mainnet".into(),
            dest_chain_id: 1,
            input_token: "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913".into(),
            output_token: "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48".into(),
            input_amount: "15000000".into(),
            min_output_amount: "15000000".into(),
            output_amount: "15000000".into(),
            recipient: "0xe599729C2EF323B5758211ee4908CF384Eb18E44".into(),
            deposit_id: None,
            source_tx: Some("0x8d5af04d".into()),
            sent_block: Some(1),
            sent_unix,
            fill_deadline_unix: None,
            state: BridgeState::Sent,
            received_tx: None,
            received_amount: None,
            shortfall: None,
            timeout_notified: false,
            dest_scan_from: None,
            dest_scan_window: None,
            refund_scan_from: None,
            dest_scanned_unix: None,
            tracking: None,
            claim_tx: None,
            claim_submitted_unix: None,
            attestation_status: None,
            escalation_notified: false,
            forward_state: None,
            cctp_route: None,
            settled_by: None,
        }
    }

    /// An old row without deployment/message binding cannot offer spendable calldata.
    #[test]
    fn attestation_alone_never_offers_unverified_claim_calldata() {
        let now = 1_800_000_000;
        let p = pending_cctp(now - ESCALATE_AFTER_S - 1);
        match escalation(&p, &complete(0x55), now) {
            Some(Escalation::Unattested { message }) => {
                assert!(message.contains("Claim verification is incomplete"));
                assert!(message.contains("No claim calldata"));
            }
            other => panic!("expected unverified recovery, got {other:?}"),
        }
    }

    /// An UNattested stuck burn must not hand over calldata that does not exist.
    #[test]
    fn an_unattested_stuck_burn_says_there_is_nothing_to_submit() {
        let now = 1_800_000_000;
        let p = pending_cctp(now - ESCALATE_AFTER_S - 1);
        match escalation(&p, &Attestation::Pending, now) {
            Some(Escalation::Unattested { message }) => {
                assert!(message.contains("no claim to submit"), "{message}");
                assert!(
                    message.contains("Check Circle's status, and don't send it again."),
                    "{message}"
                );
                assert!(!message.contains("re-attest"), "{message}");
            }
            other => panic!("expected Unattested, got {other:?}"),
        }
    }

    /// Quiet while it is merely young, and quiet forever once terminal — an alarm
    /// that fires on healthy transfers is an alarm nobody reads.
    #[test]
    fn escalation_is_silent_when_it_should_be() {
        let now = 1_800_000_000;
        assert!(
            escalation(&pending_cctp(now - 60), &complete(1), now).is_none(),
            "a one-minute-old burn is not stuck"
        );
        let mut done = pending_cctp(now - ESCALATE_AFTER_S - 1);
        done.state = BridgeState::Credited;
        assert!(
            escalation(&done, &complete(1), now).is_none(),
            "a credited burn is not stuck"
        );
        let mut across = pending_cctp(now - ESCALATE_AFTER_S - 1);
        across.bridge = BridgeKind::AcrossV4.label().to_string();
        assert!(
            escalation(&across, &complete(1), now).is_none(),
            "Across fills itself — it has no claim to be stuck on"
        );
    }

    /// The threshold is a multiple of a measured expectation, not a magic number.
    #[test]
    fn the_escalation_threshold_is_derived_from_the_expected_attestation_time() {
        assert_eq!(ESCALATE_AFTER_S, iris::EXPECTED_ATTESTATION_S * 4);
        assert_eq!(
            iris::EXPECTED_ATTESTATION_S,
            1_378,
            "the MEASURED figure, not an assumption"
        );
        // Compile-time, since both sides are constants: escalating at or before the
        // observed attestation time would fire on transfers that are merely slower
        // than one sample.
        const {
            assert!(ESCALATE_AFTER_S > iris::EXPECTED_ATTESTATION_S);
        }
    }
}
