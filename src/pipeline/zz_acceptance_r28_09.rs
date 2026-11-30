//! Adversarial cases for CoreWriter capture eligibility and attribution.
use crate::pipeline::core_perp::intent_of;
use crate::writes::corewriter::{CORE_WRITER, RawAction};
use crate::writes::simulate::{core_writer_evidence, service_chain_id};
use alloy::primitives::{Address, Bytes};
use alloy::rpc::types::Log;
use alloy::sol_types::SolEvent;

fn log_at(address: Address, user: Address, data: Vec<u8>) -> Log {
    Log {
        inner: alloy::primitives::Log {
            address,
            data: RawAction {
                user,
                data: Bytes::from(data),
            }
            .encode_log_data(),
        },
        ..Default::default()
    }
}
fn order(user: Address) -> Log {
    log_at(CORE_WRITER, user, vec![1, 0, 0, 1])
}
fn code(err: crate::Error) -> (String, String, Option<String>) {
    match err {
        crate::Error::CoreOrderUnverified {
            reason_code,
            message,
            workaround,
            ..
        } => (reason_code, message, workaround),
        other => panic!("expected a typed Core refusal, got {other}"),
    }
}

/// Chain-name spelling never decides eligibility: Orbit table canonicalizes.
#[test]
fn chain_name_casing_and_whitespace_do_not_change_capture() {
    let safe = Address::repeat_byte(1);
    let logs = vec![order(safe)];
    for name in ["hyperevm", "HyperEVM", " hyperevm ", "HYPEREVM"] {
        assert!(
            core_writer_evidence(name, true, &logs, safe).is_some(),
            "{name:?}"
        );
    }
    // The canonical table also accepts the bare numeric id "999" and the name
    // "hyperliquid" (alloy-chains); both are the same chain, and neither widens
    // capture beyond 999. Names that resolve to nothing never capture.
    for alias in ["999", "hyperliquid"] {
        assert!(
            core_writer_evidence(alias, true, &logs, safe).is_some(),
            "{alias:?}"
        );
    }
    for name in ["hyper", "", "1", "base", "mainnet", "optimism"] {
        assert!(
            core_writer_evidence(name, true, &logs, safe).is_none(),
            "{name:?}"
        );
    }
    assert!(
        service_chain_id("hyperevm").is_none(),
        "the service table stays silent on HyperEVM"
    );
}

/// An impostor contract emitting the RawAction topic is not CoreWriter.
#[test]
fn raw_action_from_another_address_is_not_an_order() {
    let safe = Address::repeat_byte(1);
    let logs = vec![log_at(Address::repeat_byte(0x99), safe, vec![1, 0, 0, 1])];
    let evidence = core_writer_evidence("hyperevm", true, &logs, safe).unwrap();
    assert!(evidence.complete && evidence.actions.is_empty());
    let (code_, message, workaround) = code(intent_of(Some(&evidence), safe).unwrap_err());
    assert_eq!(code_, "core_intent_not_captured");
    assert!(message.contains("Nothing was sent"), "{message}");
    assert!(
        workaround.is_some(),
        "owner batch is offered when no order was observed"
    );
}

/// A removed (reorged) log or an oversized payload makes the evidence
/// incomplete, and incomplete evidence is never attributed.
#[test]
fn removed_or_oversized_raw_action_is_refused_as_unattributable() {
    let safe = Address::repeat_byte(1);
    let mut removed = order(safe);
    removed.removed = true;
    let evidence = core_writer_evidence("hyperevm", true, &[removed], safe).unwrap();
    assert!(!evidence.complete);
    let (code_, _, workaround) = code(intent_of(Some(&evidence), safe).unwrap_err());
    assert_eq!(code_, "core_intent_ambiguous");
    assert!(
        workaround.is_none(),
        "no owner-batch shortcut when attribution is in doubt"
    );
    let big = log_at(CORE_WRITER, safe, vec![1; 4097]);
    let evidence = core_writer_evidence("hyperevm", true, &[big], safe).unwrap();
    assert!(!evidence.complete);
    assert_eq!(
        code(intent_of(Some(&evidence), safe).unwrap_err()).0,
        "core_intent_ambiguous"
    );
}

/// This Safe's order beside a foreign one: the foreign log poisons
/// attribution rather than being ignored.
#[test]
fn a_foreign_raw_action_beside_the_safes_order_refuses_rather_than_ignores() {
    let safe = Address::repeat_byte(1);
    let logs = vec![order(safe), order(Address::repeat_byte(7))];
    let evidence = core_writer_evidence("hyperevm", true, &logs, safe).unwrap();
    assert!(!evidence.complete);
    assert_eq!(evidence.actions.len(), 1, "the Safe's own action was kept");
    assert_eq!(
        code(intent_of(Some(&evidence), safe).unwrap_err()).0,
        "core_intent_ambiguous"
    );
}

/// The person-facing sentence never blames the fork backend the user cannot
/// fix, and the successful path returns exactly the Safe's bytes.
#[test]
fn refusal_wording_never_blames_the_fork_and_success_returns_the_bytes() {
    let safe = Address::repeat_byte(1);
    for evidence in [
        None,
        Some(core_writer_evidence("hyperevm", true, &[], safe).unwrap()),
    ] {
        let (_, message, _) = code(intent_of(evidence.as_ref(), safe).unwrap_err());
        assert!(
            !message.contains("retry with a working fork backend"),
            "{message}"
        );
        assert!(
            !message.contains("fork backend") || message.contains("Nothing was sent"),
            "{message}"
        );
    }
    let evidence = core_writer_evidence("hyperevm", true, &[order(safe)], safe).unwrap();
    assert_eq!(
        intent_of(Some(&evidence), safe).unwrap().as_ref(),
        &[1, 0, 0, 1]
    );
}
