//! CoreWriter events from the exact successful fork transaction are order intent,
//! never proof of Core execution or settlement. ABI: official CoreWriter.sol linked
//! at https://hyperliquid.gitbook.io/hyperliquid-docs/for-developers/hyperevm/interacting-with-hypercore
use alloy::{
    primitives::{Address, Bytes},
    rpc::types::Log,
    sol,
    sol_types::SolEvent,
};
use serde::Serialize;

pub const CORE_WRITER: Address = Address::repeat_byte(0x33);
sol! { event RawAction(address indexed user, bytes data); }
#[derive(Clone, Debug, Serialize)]
pub struct CoreWriterEvidence {
    pub account: Address,
    pub actions: Vec<Bytes>,
    pub complete: bool,
    /// True when a dropped log may belong to this account.
    ///
    /// Unlike `complete`, traffic emitted for a different user (e.g. a funding deposit made under the deposit wallet) does not count; an unattributable drop counts as ours.
    pub dropped_ours: bool,
}
pub fn capture(logs: &[Log], account: Address) -> CoreWriterEvidence {
    let mut evidence = CoreWriterEvidence {
        account,
        actions: Vec::new(),
        complete: true,
        dropped_ours: false,
    };
    for log in logs.iter().filter(|l| l.address() == CORE_WRITER) {
        let Ok(event) = RawAction::decode_log(&log.inner) else {
            evidence.complete = false;
            // Undecodable: the user could not be read, so it counts as ours.
            evidence.dropped_ours = true;
            continue;
        };
        let event = event.data;
        if log.removed
            || event.user != account
            || event.data.len() > 4096
            || evidence.actions.len() >= 16
        {
            evidence.complete = false;
            // Only a drop of OUR OWN emission can hide an order this Safe sent.
            evidence.dropped_ours |= event.user == account;
            continue;
        }
        evidence.actions.push(event.data.clone());
    }
    evidence
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_exact_safe_emissions_supply_complete_intent() {
        let safe = Address::repeat_byte(1);
        let event = RawAction {
            user: safe,
            data: Bytes::from(vec![1, 0, 0, 1]),
        };
        let log = Log {
            inner: alloy::primitives::Log {
                address: CORE_WRITER,
                data: event.encode_log_data(),
            },
            ..Default::default()
        };
        let result = capture(std::slice::from_ref(&log), safe);
        assert!(result.complete);
        assert_eq!(result.actions.len(), 1);
        assert!(!capture(std::slice::from_ref(&log), Address::repeat_byte(2)).complete);
        let mut removed = log.clone();
        removed.removed = true;
        assert!(!capture(&[removed], safe).complete);
        let mut wrong = log;
        wrong.inner.address = Address::repeat_byte(9);
        assert!(capture(&[wrong], safe).actions.is_empty());
    }
}

#[cfg(test)]
mod attribution_tests {
    use super::*;
    use alloy::primitives::{Bytes, LogData};

    fn log_for(user: Address, data: Vec<u8>) -> Log {
        let event = RawAction {
            user,
            data: Bytes::from(data),
        };
        Log {
            inner: alloy::primitives::Log {
                address: CORE_WRITER,
                data: LogData::from(&event),
            },
            ..Default::default()
        }
    }

    /// `complete` says whether everything was read; `dropped_ours` says whether something of this account could be hidden.
    #[test]
    fn someone_elses_traffic_is_incomplete_but_hides_nothing_of_ours() {
        let safe = Address::repeat_byte(1);
        let someone_else = Address::repeat_byte(2);

        let e = capture(&[log_for(someone_else, vec![1, 0, 0, 1])], safe);
        assert!(e.actions.is_empty(), "not ours, so not captured");
        assert!(!e.complete, "and the capture is honestly incomplete");
        assert!(
            !e.dropped_ours,
            "but nothing of OURS was dropped, so no order of ours can be hidden"
        );
    }

    #[test]
    fn our_own_dropped_emission_still_counts_against_us() {
        let safe = Address::repeat_byte(1);
        // Oversized payload: ours, and dropped.
        let e = capture(&[log_for(safe, vec![7; 5000])], safe);
        assert!(e.actions.is_empty());
        assert!(!e.complete);
        assert!(
            e.dropped_ours,
            "a drop of our own emission could hide an order and must refuse"
        );
    }

    #[test]
    fn a_clean_capture_of_our_own_action_is_complete_and_drops_nothing() {
        let safe = Address::repeat_byte(1);
        let e = capture(&[log_for(safe, vec![1, 0, 0, 1])], safe);
        assert_eq!(e.actions.len(), 1);
        assert!(e.complete);
        assert!(!e.dropped_ours);
    }

    #[test]
    fn no_corewriter_traffic_at_all_is_complete_and_empty() {
        // The ordinary deposit: nothing at the CoreWriter address.
        let e = capture(&[], Address::repeat_byte(1));
        assert!(e.actions.is_empty() && e.complete && !e.dropped_ours);
    }
}
