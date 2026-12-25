//! Bridge support (Across-first). The codecs, bridge-id registry and pending-bridge record live
//! in `makinax::ext::bridges` and are re-exported here. This product keeps the pending-bridge
//! state machine persisted into `operations.detail_json` (kind = "bridge") with its resolvers,
//! signed deployment metadata (`metadata`), the CCTP claim path, the tracking block, and the
//! wording for tracking gaps.
//!
//! Settlement is decided by destination-chain on-chain events only. Explorer APIs, if ever added,
//! are advisory and must never gate a valuation or an action.

pub use makinax::ext::bridges::across;
pub mod absence;
pub mod cctp;
pub mod cctp_claim;
pub mod cctp_discover;
pub mod cctp_resolve;
#[cfg(feature = "write")]
pub mod cctp_submit;
pub mod claim_pass;
pub mod iris;
mod log_scan;
pub mod metadata;
pub mod metadata_rpc;
pub mod recovery;
pub mod resolve;
pub mod selection;
pub mod tracking;
pub(crate) mod transfer_check;

pub use makinax::ext::BridgeKind;
pub use makinax::ext::bridges::{
    BridgeState, TrackedScan, TrackingCause, TrackingGap, in_flight_raw_by_token,
};

/// This product's pending-bridge record: makinax's, carrying the signed deployment
/// [`metadata::Route`] captured before broadcast (never retargeted on package update).
pub type PendingBridge = makinax::ext::bridges::PendingBridge<metadata::Route>;

/// `settled_by` of a CCTP transfer whose message was received on the destination while its
/// mint is not matched. The row stays pending until the mint is read.
pub(crate) const RECEIVED_MINT_UNREAD: &str = "received_mint_unread";
/// The same, with the search for the mint started again from the send, which happens once.
pub(crate) const RECEIVED_MINT_SEARCHED_AGAIN: &str = "received_mint_searched_again";

/// The same as [`RECEIVED_MINT_SEARCHED_AGAIN`], and the connection refuses the blocks to search.
pub(crate) const RECEIVED_MINT_REFUSED: &str = "received_mint_refused";
/// Refused as well, before the search was started again from the send.
pub(crate) const RECEIVED_MINT_FIRST_REFUSED: &str = "received_mint_first_refused";

/// Whether the message was received on the destination while the row still waits for its mint.
pub(crate) fn arrived_mint_unread(p: &PendingBridge) -> bool {
    arrival_mark(p).is_some()
}

/// The mark of a received message ([`RECEIVED_MINT_UNREAD`] and those after it)
/// and, written behind an `@`, the destination block at which it was seen as received.
pub(crate) fn arrival_mark(p: &PendingBridge) -> Option<(&'static str, Option<u64>)> {
    let noted = p.settled_by.as_deref()?;
    let (mark, block) = match noted.split_once('@') {
        Some((mark, block)) => (mark, block.parse().ok()),
        None => (noted, None),
    };
    [
        RECEIVED_MINT_UNREAD,
        RECEIVED_MINT_SEARCHED_AGAIN,
        RECEIVED_MINT_REFUSED,
        RECEIVED_MINT_FIRST_REFUSED,
    ]
    .into_iter()
    .find(|m| *m == mark)
    .map(|m| (m, block))
}

/// A transfer saved before its destination was connected can carry another name for that network
/// ("hyperliquid" for HyperEVM). Connections are looked up by the configured name, so it takes that
/// one. Only for the same network: a name that stands for a different one stays as it is.
pub(crate) fn use_connected_name(p: &mut PendingBridge, settings: &crate::settings::Settings) {
    let id = p.dest_chain_id;
    if settings.rpc_urls.contains_key(&p.dest_chain)
        || crate::chain::chain_id_for(&p.dest_chain) != Some(id)
    {
        return;
    }
    if let Some(name) = settings
        .rpc_urls
        .keys()
        .find(|name| crate::chain::chain_id_for(name) == Some(id))
    {
        p.dest_chain = name.clone();
    }
}

/// The connection refused the blocks this search needs next.
pub(crate) fn note_search_refused(p: &mut PendingBridge) {
    match arrival_mark(p) {
        Some((RECEIVED_MINT_SEARCHED_AGAIN, _)) => note_arrival(p, RECEIVED_MINT_REFUSED, None),
        Some((RECEIVED_MINT_UNREAD, _)) => note_arrival(p, RECEIVED_MINT_FIRST_REFUSED, None),
        _ => {}
    }
}

/// It answered again: the search goes on as before, and still starts again from the send if it
/// hasn't yet.
pub(crate) fn note_search_answered(p: &mut PendingBridge) {
    match arrival_mark(p) {
        Some((RECEIVED_MINT_REFUSED, _)) => note_arrival(p, RECEIVED_MINT_SEARCHED_AGAIN, None),
        Some((RECEIVED_MINT_FIRST_REFUSED, _)) => note_arrival(p, RECEIVED_MINT_UNREAD, None),
        _ => {}
    }
}

pub(crate) fn arrival_search_refused(p: &PendingBridge) -> bool {
    matches!(
        arrival_mark(p),
        Some((RECEIVED_MINT_REFUSED | RECEIVED_MINT_FIRST_REFUSED, _))
    )
}

/// Writes that mark. A block already noted stays: it is the first one that showed the arrival.
pub(crate) fn note_arrival(p: &mut PendingBridge, mark: &str, seen_at: Option<u64>) {
    let block = arrival_mark(p).and_then(|(_, block)| block).or(seen_at);
    p.settled_by = Some(match block {
        Some(block) => format!("{mark}@{block}"),
        None => mark.into(),
    });
}

/// A destination block whose state holds the money of a CCTP transfer for certain. `None` while
/// nobody has seen it arrive, or the block isn't known.
pub(crate) fn arrived_by_block(p: &PendingBridge) -> Option<u64> {
    if p.state == BridgeState::Credited {
        // The search stopped at the mint, so everything before its next block includes it.
        return (p.bridge == BridgeKind::CctpV2.label())
            .then_some(p.dest_scan_from?)
            .and_then(|next| next.checked_sub(1));
    }
    arrival_mark(p)?.1
}

/// `settled_by` of a transfer the search found later, from the moment its row is written until the
/// destination says whether it received the message. Rows of an older version don't have it.
pub(crate) const FOUND_LATER_UNCHECKED: &str = "found_later_unchecked";

/// A transfer the search found later that may be in a balance already: nobody has asked the
/// destination yet, or it said it received the message. It counts in no total.
pub(crate) fn found_later_may_have_arrived(op_id: &str, p: &PendingBridge) -> bool {
    p.settled_by.as_deref() == Some(FOUND_LATER_UNCHECKED)
        || (cctp_discover::is_discovered(op_id) && arrived_mint_unread(p))
}

/// Resolve a configured lane's default recipient. An explicit order recipient
/// is handled by the caller before this fallback. Setup and execution share
/// the same protocol/token/destination identity and destination-Safe rule.
pub fn configured_recipient(
    settings: &crate::settings::Settings,
    cfg: &crate::settings::MachineConfig,
    bridge_id: u16,
    input_token: Option<alloy::primitives::Address>,
    dest_chain_id: u64,
) -> alloy::primitives::Address {
    cfg.bridge_intents
        .iter()
        .find(|intent| {
            intent.bridge_id == bridge_id
                && Some(intent.input_token) == input_token
                && crate::chain::chain_id_for(&intent.dest_chain) == Some(dest_chain_id)
        })
        .and_then(|intent| intent.recipient)
        .or_else(|| {
            settings
                .machines
                .values()
                .find(|machine| {
                    crate::chain::chain_id_for(&machine.chain) == Some(dest_chain_id)
                        && !machine.safe.is_zero()
                })
                .map(|machine| machine.safe)
        })
        .unwrap_or(cfg.safe)
}

/// The claim signer, as the poller hands it to the resolver.
///
/// In the read-only build this is `Option<&Infallible>`, whose only value is `None`, so that
/// build cannot sign a CCTP claim by construction. `cctp_submit` is absent from it entirely.
#[cfg(feature = "write")]
pub type ClaimSigner<'a> = Option<&'a alloy::network::EthereumWallet>;
#[cfg(not(feature = "write"))]
pub type ClaimSigner<'a> = Option<&'a std::convert::Infallible>;

/// This product's wording for a [`TrackingGap`]: what is not being watched, and what a human
/// can do about it. makinax's `TrackingGap` carries the facts only.
pub trait TrackingGapText {
    fn reason(&self) -> String;
    fn remediation(&self) -> String;
}

impl TrackingGapText for TrackingGap {
    /// The row's `reason`: what is not being watched, and why.
    fn reason(&self) -> String {
        let where_ = self.chain.as_deref().unwrap_or("the chain");
        let scan = self.scan.label();
        match self.cause {
            TrackingCause::NoSpokePool => format!(
                "the {scan} scan has NOT run: no Across SpokePool is known for {where_}, so no \
                 chain request was ever made. Settlement is unobserved — this is not evidence \
                 that the transfer did not arrive"
            ),
            TrackingCause::NoRpc => format!(
                "the {scan} scan has NOT run: no reachable RPC is configured for {where_}, so no \
                 chain request was ever made. Settlement is unobserved"
            ),
            TrackingCause::UnknownChain => format!(
                "the {scan} scan has NOT run: \"{where_}\" does not resolve to a chain id, so the \
                 scan cannot be addressed at all"
            ),
            TrackingCause::AwaitingDepositId => format!(
                "the {scan} scan is waiting for the send's correlation id (depositId) to be \
                 recovered from the source receipt"
            ),
            TrackingCause::RpcError => format!(
                "the {scan} scan did not complete: a chain read against {where_} failed partway \
                 through. Retried every pass"
            ),
            TrackingCause::MissingPrecondition => format!(
                "the {scan} scan cannot be built: something it needs is missing from config or \
                 from this row (the sending machine, or a token address that does not parse)"
            ),
        }
    }

    /// What a human can actually do about it. Attached to the row, because a
    /// disclosure with no remedy just relocates the problem.
    fn remediation(&self) -> String {
        let where_ = self.chain.as_deref().unwrap_or("the destination chain");
        match self.cause {
            TrackingCause::NoSpokePool => format!(
                "add the SpokePool for {where_} under `[bridges.across_v4.spoke_pools]` in \
                 Orbit config (it overrides the shipped table), then the next poll reconciles this \
                 row by itself. Until then nothing is watching this transfer: check the \
                 destination Safe's balance directly before assuming anything about it"
            ),
            TrackingCause::NoRpc => format!(
                "add an `[rpc_urls]` entry for {where_}; the next poll then reconciles this row \
                 by itself. Until then settlement cannot be observed"
            ),
            TrackingCause::UnknownChain => format!(
                "\"{where_}\" is not a chain this build can address. The transfer may be fine — \
                 verify the destination balance by hand; Orbit cannot"
            ),
            TrackingCause::AwaitingDepositId => {
                "nothing — the resolver backfills this from the source receipt. If it persists \
                 past the send's confirmation, the send itself is the thing to check"
                    .to_string()
            }
            TrackingCause::RpcError => format!(
                "usually nothing — the scan retries every pass. If it persists, the RPC for \
                 {where_} is the thing to check"
            ),
            TrackingCause::MissingPrecondition => {
                "check that the sending machine is still present in `[safes.*]` and that the \
                 row's token addresses parse. Nothing is watching this transfer meanwhile"
                    .to_string()
            }
        }
    }
}

/// Resolve the Across SpokePool for a chain: an explicit config override wins,
/// then the shipped [`across::SPOKE_POOLS`] table (see
/// `makinax::ext::bridges::across_spoke_pool`).
pub fn across_spoke_pool(
    settings: &crate::settings::Settings,
    chain: &str,
) -> std::result::Result<alloy::primitives::Address, TrackingCause> {
    makinax::ext::bridges::across_spoke_pool(&settings.bridges, chain)
}

#[cfg(test)]
mod cctp_generic_row_recovery_test;

#[cfg(test)]
mod tests {
    /// Guards that `Received` is never assigned: it is non-terminal, so assigning it would
    /// silently join the in-flight NAV credit, and `portfolio::exposure::roll_up` would need review.
    #[test]
    fn received_is_not_reachable() {
        // Both crates: the state enum lives in makinax now, and an assignment
        // there would reach this product's roll-up just the same.
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let root = manifest.join("src");
        let mut assigns: Vec<String> = Vec::new();
        let mut stack = vec![root, crate::dep_sources::makinax_src()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).expect("readable src dir") {
                let p = entry.expect("dir entry").path();
                if p.is_dir() {
                    stack.push(p);
                    continue;
                }
                if p.extension().and_then(|e| e.to_str()) != Some("rs") {
                    continue;
                }
                let Ok(body) = std::fs::read_to_string(&p) else {
                    continue;
                };
                for (i, line) in body.lines().enumerate() {
                    let t = line.trim();
                    // An ASSIGNMENT or a struct-literal field — not a match
                    // arm, not the enum declaration, not a doc comment.
                    if t.starts_with("//") {
                        continue;
                    }
                    let produces = ["state = ", "state: "]
                        .iter()
                        .any(|k| t.contains(k) && t.contains("BridgeState::Received"));
                    if produces {
                        assigns.push(format!("{}:{}: {t}", p.display(), i + 1));
                    }
                }
            }
        }
        assert!(
            assigns.is_empty(),
            "BridgeState::Received became reachable:\n  {}\n\nIt is NON-TERMINAL, so an op in \
             this state keeps contributing in-flight NAV credit to the sending safe. Revisit \
             portfolio::exposure::roll_up's double-count bound (and this comment) before \
             shipping it.",
            assigns.join("\n  ")
        );
    }
}

#[cfg(test)]
mod persisted_shape_tests {
    use super::*;

    /// A full `PendingBridge` row (every optional field set, a CCTP route recorded) must still
    /// parse and re-serialize to the same bytes: this is persisted state.
    const ROW_AT_854EA19: &str = r#"{"cctp_route":{"from_chain":8453,"to_chain":1,"source":{"domain":6,"usdc":"0x833589fcd6edb6e08f4c7c32d4f71b54bda02913","token_messenger":"0x28b5a0e9c621a5badaa536219b3a228c8168cf5d","message_transmitter":"0x81d40f21f12a8f0e3252bccb954d722d4c464b64","registry":"0xd91567af9d2792cb5760a73a7fc526c7c634876a","encoder":"0x97430094da8c0e37830834cf77e5d29babb2347f","bridge_id":3,"capabilities":{"standard":true,"fast":true}},"destination":{"domain":0,"usdc":"0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48","token_messenger":"0x28b5a0e9c621a5badaa536219b3a228c8168cf5d","message_transmitter":"0x81d40f21f12a8f0e3252bccb954d722d4c464b64","registry":"0xd91567af9d2792cb5760a73a7fc526c7c634876a","encoder":"0x97430094da8c0e37830834cf77e5d29babb2347f","bridge_id":3,"capabilities":{"standard":true,"fast":true}},"finality":"standard","message_sender":"0x4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d"},"bridge":"cctp_v2","bridge_id":3,"source_chain":"base","dest_chain":"mainnet","dest_chain_id":1,"input_token":"0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913","output_token":"0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48","input_amount":"1000000","min_output_amount":"1000000","output_amount":"1000000","recipient":"0x2222222222222222222222222222222222222222","deposit_id":"7","source_tx":"0xabc","sent_block":100,"sent_unix":1800000000,"fill_deadline_unix":1800003600,"state":"timed_out","received_tx":"0xdef","received_amount":"999999","shortfall":"1","timeout_notified":true,"dest_scan_from":200,"dest_scan_window":500,"dest_scanned_unix":1800000100,"tracking":{"scan":"destination_fill","cause":"rpc_error","chain":"mainnet","since_unix":1800000050},"refund_scan_from":150,"claim_tx":"0x123","claim_submitted_unix":1800000200,"attestation_status":"complete","escalation_notified":true,"forward_state":"FAILED","settled_by":"recipient"}"#;

    #[test]
    fn a_row_recorded_before_the_split_round_trips_byte_for_byte() {
        let row: PendingBridge = serde_json::from_str(ROW_AT_854EA19).unwrap();
        assert!(row.cctp_route.is_some(), "the signed route survives");
        assert_eq!(serde_json::to_string(&row).unwrap(), ROW_AT_854EA19);
    }

    fn gap(cause: TrackingCause, chain: Option<&str>) -> TrackingGap {
        TrackingGap {
            scan: TrackedScan::DestinationFill,
            cause,
            chain: chain.map(Into::into),
            since_unix: 0,
        }
    }

    /// This product's tracking-gap wording, for every cause, with and without a chain.
    #[test]
    fn tracking_gap_text_is_byte_for_byte_the_pre_split_wording() {
        use TrackingCause::*;
        for (chain, reason_where, remedy_where) in [
            (Some("base"), "base", "base"),
            (None, "the chain", "the destination chain"),
        ] {
            let w = reason_where;
            let reasons = [
                (NoSpokePool, format!("the destination fill scan has NOT run: no Across SpokePool is known for {w}, so no chain request was ever made. Settlement is unobserved — this is not evidence that the transfer did not arrive")),
                (NoRpc, format!("the destination fill scan has NOT run: no reachable RPC is configured for {w}, so no chain request was ever made. Settlement is unobserved")),
                (UnknownChain, format!("the destination fill scan has NOT run: \"{w}\" does not resolve to a chain id, so the scan cannot be addressed at all")),
                (AwaitingDepositId, "the destination fill scan is waiting for the send's correlation id (depositId) to be recovered from the source receipt".to_string()),
                (RpcError, format!("the destination fill scan did not complete: a chain read against {w} failed partway through. Retried every pass")),
                (MissingPrecondition, "the destination fill scan cannot be built: something it needs is missing from config or from this row (the sending machine, or a token address that does not parse)".to_string()),
            ];
            for (cause, want) in reasons {
                assert_eq!(gap(cause, chain).reason(), want, "{cause:?} {chain:?}");
            }
            let w = remedy_where;
            let remedies = [
                (NoSpokePool, format!("add the SpokePool for {w} under `[bridges.across_v4.spoke_pools]` in Orbit config (it overrides the shipped table), then the next poll reconciles this row by itself. Until then nothing is watching this transfer: check the destination Safe's balance directly before assuming anything about it")),
                (NoRpc, format!("add an `[rpc_urls]` entry for {w}; the next poll then reconciles this row by itself. Until then settlement cannot be observed")),
                (UnknownChain, format!("\"{w}\" is not a chain this build can address. The transfer may be fine — verify the destination balance by hand; Orbit cannot")),
                (AwaitingDepositId, "nothing — the resolver backfills this from the source receipt. If it persists past the send's confirmation, the send itself is the thing to check".to_string()),
                (RpcError, format!("usually nothing — the scan retries every pass. If it persists, the RPC for {w} is the thing to check")),
                (MissingPrecondition, "check that the sending machine is still present in `[safes.*]` and that the row's token addresses parse. Nothing is watching this transfer meanwhile".to_string()),
            ];
            for (cause, want) in remedies {
                assert_eq!(gap(cause, chain).remediation(), want, "{cause:?} {chain:?}");
            }
        }
        // The scan label rides into the reason.
        let refund = TrackingGap {
            scan: TrackedScan::SourceRefund,
            ..gap(TrackingCause::AwaitingDepositId, None)
        };
        assert!(
            refund
                .reason()
                .starts_with("the source refund scan is waiting")
        );
    }
}
