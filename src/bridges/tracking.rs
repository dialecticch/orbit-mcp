//! The tracking block: one shape, rendered at initiation and repeated by every status surface.
//!
//! It should let someone who has never seen Orbit say where their money is and what happens
//! next. It is rendered from the persisted `PendingBridge` and nothing else, so the block relayed
//! at initiation and the one relayed later come from the same code and the same row.

use alloy::primitives::U256;

use crate::bridges::{BridgeKind, BridgeState, PendingBridge};

/// A raw amount rendered for a human, at a token's decimals.
///
/// Bridges move USDC (6dp) and WETH/WBTC (18/8dp), and "15000000" is not a number
/// a person can read. Decimals are not on the row, so the caller passes what it
/// knows; `None` renders the raw units and SAYS they are raw rather than implying
/// a unit it cannot confirm.
pub fn amount_for_humans(raw: &str, decimals: Option<u8>) -> String {
    let Some(dp) = decimals else {
        return format!("{raw} raw units");
    };
    let Ok(v) = raw.parse::<U256>() else {
        return format!("{raw} raw units");
    };
    let divisor = U256::from(10u64).pow(U256::from(dp));
    let whole = v / divisor;
    let frac = v % divisor;
    if frac.is_zero() {
        return whole.to_string();
    }
    let frac_str = format!("{:0>width$}", frac.to_string(), width = dp as usize);
    format!("{whole}.{}", frac_str.trim_end_matches('0'))
}

/// Which CCTP path this transfer took, from the amounts alone — the same rule the
/// encoder applies, so the block cannot claim a path the chain did not take.
fn cctp_path(p: &PendingBridge) -> &'static str {
    match (
        p.input_amount.parse::<U256>(),
        p.min_output_amount.parse::<U256>(),
    ) {
        (Ok(inp), Ok(min)) if inp == min => "self-claim (exactly 1:1; Orbit submits the claim)",
        (Ok(_), Ok(_)) => "forwarded (Circle delivers and takes the fee budget)",
        _ => "unknown (amounts unparseable)",
    }
}

/// What is true right now, and what happens next: the two sentences a human actually wants.
fn status_and_next(p: &PendingBridge, is_cctp: bool) -> (String, String) {
    match p.state {
        BridgeState::Sent if is_cctp => {
            let status = match p.attestation_status.as_deref() {
                Some("complete") => match &p.claim_tx {
                    Some(tx) => format!("attested by Circle; claim submitted (tx {tx})"),
                    None => "attested by Circle; the claim is ready to submit".to_string(),
                },
                Some("pending") => "burned on the source; Circle has not signed it yet".to_string(),
                _ => "burned on the source; Circle has not indexed it yet".to_string(),
            };
            // Circle's forwardState, translated. FAILED/INSUFFICIENT_FEE means the forwarder could
            // not be paid, which on a self-claim is the design working; the status says so rather
            // than relaying the raw word.
            let status = match p.forward_state.as_deref() {
                Some(f) if f.eq_ignore_ascii_case("FAILED") => format!(
                    "{status}. Circle's forwarder declined (forwardState: {f}) — EXPECTED on a \
                     self-claim: at maxFee 0 nobody can be paid to deliver it, which is what makes \
                     the transfer exactly 1:1. We deliver it ourselves"
                ),
                Some(f) => format!("{status}. Circle forwardState: {f}"),
                None => status,
            };
            let next = match (p.attestation_status.as_deref(), &p.claim_tx) {
                (Some("complete"), Some(_)) => {
                    "the destination mint confirms it — that, not the claim tx, is settlement"
                        .to_string()
                }
                (Some("complete"), None) => {
                    "Orbit submits the claim on its next poll; nothing is needed from you"
                        .to_string()
                }
                _ => "Circle signs it, then Orbit claims it. Nothing is needed from you \
                      right now. Please don't send it again."
                    .to_string(),
            };
            (status, next)
        }
        BridgeState::Sent => (
            "sent; waiting for a relayer to fill it on the destination".to_string(),
            "a relayer fills it, usually within minutes. Nothing is needed from you".to_string(),
        ),
        BridgeState::Received => (
            "the destination received the message".to_string(),
            "the mint confirms it".to_string(),
        ),
        BridgeState::Credited => (
            match (&p.received_amount, &p.received_tx) {
                (Some(a), Some(tx)) => format!(
                    "ARRIVED — {a} raw units credited, tx {tx}{}",
                    match p.settled_by.as_deref() {
                        // Named, because an exact match is a fact and the fallback
                        // is a heuristic; a reader deserves to know which one
                        // concluded that their money arrived.
                        Some("recipient") => " (matched on the recorded recipient)",
                        Some("sole_mint") =>
                            " (matched as the only mint in the claim tx — this row predates \
                             recipient recording, so the exact match was unavailable)",
                        _ => "",
                    }
                ),
                (Some(a), None) => format!("ARRIVED — {a} raw units credited"),
                _ => "ARRIVED at the destination".to_string(),
            },
            "nothing. This transfer is complete".to_string(),
        ),
        BridgeState::TimedOut if is_cctp => (
            "burned and NOT yet minted for longer than expected".to_string(),
            "not claimed yet. Do not send it again. health_check says what is holding it and, \
             where a claim is possible, how to send it"
                .to_string(),
        ),
        BridgeState::TimedOut => (
            "no relayer filled it by the deadline — usually means the transfer is too small to be \
             profitable"
                .to_string(),
            "still watched: a late fill or a refund on the source chain can still land".to_string(),
        ),
        BridgeState::Refunded => (
            "REFUNDED — the input tokens came back on the source chain".to_string(),
            "nothing, but check the amount: fees may have been consumed before the refund, so it \
             is not necessarily whole"
                .to_string(),
        ),
        BridgeState::Failed => (
            "the send transaction never confirmed — no funds left the Safe".to_string(),
            "nothing was transferred. Retry if you still want the transfer".to_string(),
        ),
    }
}

/// The block, ready to relay verbatim.
///
/// `input_decimals` is the source token's decimals when the caller knows them.
pub fn tracking_block(p: &PendingBridge, input_decimals: Option<u8>) -> String {
    let kind = BridgeKind::from_id(p.bridge_id);
    let is_cctp = matches!(kind, Some(BridgeKind::CctpV2));
    let protocol = kind.map(|k| k.protocol()).unwrap_or("unknown protocol");
    let path = if is_cctp {
        cctp_path(p)
    } else if matches!(kind, Some(BridgeKind::AcrossV4)) {
        "relayer fill (no claim step)"
    } else {
        "unknown"
    };
    // Timeline: measured where a measurement exists, and explicitly absent where one does not;
    // an invented ETA is worse than none.
    let timeline = if is_cctp {
        "source finality, then the claim (Circle's Standard attestation is minutes to tens of \
         minutes)"
    } else {
        "usually minutes, at a relayer's discretion"
    };
    let (status, next) = status_and_next(p, is_cctp);
    let amount = amount_for_humans(&p.input_amount, input_decimals);

    format!(
        "{protocol} · {} → {} · {amount} of {}\n\
         path: {path}\n\
         expected timeline: {timeline}\n\
         source tx: {}\n\
         status: {status}\n\
         next: {next}\n\
         check again: list_incomplete_operations (read the `disposition` field)",
        p.source_chain,
        p.dest_chain,
        p.input_token,
        p.source_tx.as_deref().unwrap_or("<pending>"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cctp(min_out: &str) -> PendingBridge {
        PendingBridge {
            bridge: BridgeKind::CctpV2.label().into(),
            bridge_id: 3,
            source_chain: "base".into(),
            dest_chain: "mainnet".into(),
            dest_chain_id: 1,
            input_token: "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913".into(),
            output_token: "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48".into(),
            input_amount: "15000000".into(),
            min_output_amount: min_out.into(),
            output_amount: min_out.into(),
            recipient: "0xe599729C2EF323B5758211ee4908CF384Eb18E44".into(),
            deposit_id: None,
            source_tx: Some("0x8d5af04d".into()),
            sent_block: Some(1),
            sent_unix: 1_800_000_000,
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

    /// The block must name the money, both ends, where it is, and what happens next, in units a
    /// person reads, not raw integers.
    #[test]
    fn a_stranger_can_tell_where_the_money_is() {
        let block = tracking_block(&cctp("15000000"), Some(6));
        // The money, in human units — not "15000000".
        assert!(block.contains("15 of 0x833589"), "{block}");
        // Both ends.
        assert!(block.contains("base → mainnet"), "{block}");
        // Which path, and that it costs nothing on the token.
        assert!(block.contains("1:1"), "{block}");
        // Where it is.
        assert!(block.contains("burned on the source"), "{block}");
        // What happens next, and that no action is needed.
        assert!(block.contains("next:"), "{block}");
        assert!(block.contains("Nothing is needed from you"), "{block}");
        // How to ask again.
        assert!(block.contains("list_incomplete_operations"), "{block}");
        assert!(block.contains("disposition"), "{block}");
    }

    /// The path is DERIVED from the amounts, so the block cannot advertise a
    /// self-claim on a transfer that funded a forwarder.
    #[test]
    fn the_path_follows_the_amounts_not_a_label() {
        assert!(tracking_block(&cctp("15000000"), Some(6)).contains("self-claim"));
        let forwarded = tracking_block(&cctp("14213000"), Some(6));
        assert!(forwarded.contains("forwarded"), "{forwarded}");
        assert!(
            !forwarded.contains("1:1"),
            "a forwarded transfer must not claim 1:1: {forwarded}"
        );
    }

    /// Arrival says the amount that ARRIVED, which is the number a user checks
    /// against their balance.
    #[test]
    fn arrival_reports_what_actually_landed() {
        let mut p = cctp("15000000");
        p.state = BridgeState::Credited;
        p.received_amount = Some("15000000".into());
        p.received_tx = Some("0xmint".into());
        let block = tracking_block(&p, Some(6));
        assert!(block.contains("ARRIVED"), "{block}");
        assert!(block.contains("0xmint"), "{block}");
        assert!(block.contains("complete"), "{block}");
    }

    /// A stuck CCTP burn says what is known and what to do, and promises nothing. It is the state
    /// most likely to be relayed to an anxious person.
    #[test]
    fn a_stuck_burn_says_not_to_send_again_and_where_the_remedy_is() {
        let mut p = cctp("15000000");
        p.state = BridgeState::TimedOut;
        let block = tracking_block(&p, Some(6));
        assert!(block.contains("not claimed yet"), "{block}");
        assert!(block.contains("Do not send it again"), "{block}");
        assert!(
            !block.contains("safe") && !block.contains("expire"),
            "{block}"
        );
        assert!(
            block.contains("health_check"),
            "the remedy's location: {block}"
        );
    }

    /// Across and CCTP tell different stories, because they have different next
    /// steps — a shared renderer must not flatten them into one.
    #[test]
    fn across_has_no_claim_step_and_says_so() {
        let mut p = cctp("15000000");
        p.bridge = BridgeKind::AcrossV4.label().into();
        p.bridge_id = 1;
        let block = tracking_block(&p, Some(6));
        assert!(block.contains("no claim step"), "{block}");
        assert!(block.contains("relayer"), "{block}");
        assert!(!block.contains("Circle"), "{block}");
    }

    /// Unknown decimals never invent a unit.
    #[test]
    fn unknown_decimals_say_raw_rather_than_guessing() {
        assert_eq!(amount_for_humans("15000000", None), "15000000 raw units");
        assert_eq!(amount_for_humans("15000000", Some(6)), "15");
        assert_eq!(amount_for_humans("15500000", Some(6)), "15.5");
        assert_eq!(amount_for_humans("1", Some(18)), "0.000000000000000001");
    }
    /// Circle's `forwardState: FAILED` must not read as a failed transfer.
    ///
    /// On a self-claim the forwarder cannot be paid (maxFee 0), so Circle reporting
    /// FAILED/INSUFFICIENT_FEE is the design working; it gets a sentence, not a passthrough.
    #[test]
    fn a_declined_forwarder_reads_as_the_self_claim_working() {
        let mut p = cctp("15000000");
        p.attestation_status = Some("complete".into());
        p.forward_state = Some("FAILED".into());
        let block = tracking_block(&p, Some(6));
        assert!(block.contains("declined"), "{block}");
        assert!(block.contains("EXPECTED"), "{block}");
        assert!(block.contains("1:1"), "why it is expected: {block}");
        assert!(block.contains("We deliver it ourselves"), "{block}");
    }

    /// An arrival says WHICH path matched the mint, because one is a fact and the
    /// other is a fallback.
    #[test]
    fn arrival_names_the_matching_path() {
        let mut p = cctp("15000000");
        p.state = BridgeState::Credited;
        p.received_amount = Some("15000000".into());
        p.received_tx = Some("0xmint".into());

        p.settled_by = Some("recipient".into());
        assert!(tracking_block(&p, Some(6)).contains("recorded recipient"));

        p.settled_by = Some("sole_mint".into());
        let fallback = tracking_block(&p, Some(6));
        assert!(fallback.contains("only mint in the claim tx"), "{fallback}");
        assert!(
            fallback.contains("predates recipient recording"),
            "the reader should know why the weaker path was used: {fallback}"
        );
    }
}
