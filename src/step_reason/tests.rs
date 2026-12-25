#![cfg(test)]
//! A failed batch step is read from the failing frame's own revert
//! data — declared custom error, unrecognized custom error, empty revert,
//! `Error(string)`, `Panic(uint256)` — and the batch VM's command index and
//! target are kept beside it.

use super::*;
use crate::refusals::{FAILED_STEP_REFUSED, Leg, for_failed_step};
use alloy::primitives::{Address, U256, hex};
use alloy::sol_types::SolError;
use makinax::ext::bindings::IWeirollVMErrors;

/// Where the made-up step fails.
const POOL: &str = "0x0000000000000000000000000000000000000c01";

/// A real failing-frame output: this selector, under the VM's `ExecutionFailed(…, "Unknown")`.
const TESTER_SELECTOR: &str = "0x6679996d";

/// The simulator's error for a step that failed at command `index`, with
/// the failing frame's `output` attached (`None`: untraced).
fn failed_step(index: u64, output: Option<&[u8]>) -> DecodedError {
    let mut d = makinax::ext::decode_revert(
        &IWeirollVMErrors::ExecutionFailed {
            command_index: U256::from(index),
            target: Address::repeat_byte(0x51),
            message: "Unknown".into(),
        }
        .abi_encode(),
    );
    if let Some(out) = output {
        d.details.as_mut().unwrap()["failing_frame"] = serde_json::json!({
            "depth": 3, "call_type": "CALL", "to": POOL, "context": POOL,
            "output": format!("0x{}", hex::encode(out)),
            "call_path": ["0x0000000000000000000000000000000000000a01", POOL],
        });
    }
    d
}

fn selector_bytes(s: &str) -> Vec<u8> {
    hex::decode(s.trim_start_matches("0x")).unwrap()
}

/// A curator-signed package's declaration of the failing error, as a
/// fixture: the words are the fixture's, never Orbit's.
fn fixture_declaration() -> DeclaredError {
    serde_json::from_value(serde_json::json!({
        "signature": "HealthFactorLowerThanLiquidationThreshold()",
        "description": "Your loan would be too close to liquidation.",
        "contracts": [POOL],
    }))
    .unwrap()
}

fn words(err: &DecodedError, declared: &[DeclaredError], label: Option<&str>) -> String {
    let r = for_failed_step(err, declared, label, Leg::Out).expect("a failed step is worded");
    assert_eq!(r.code, FAILED_STEP_REFUSED);
    r.status_for_the_user
}

fn annotated(mut err: DecodedError, declared: &[DeclaredError]) -> DecodedError {
    annotate(&mut err, declared);
    err
}

fn json(d: &DecodedError) -> serde_json::Value {
    serde_json::to_value(d).unwrap()
}

fn plain(s: &str) {
    assert!(
        crate::onboard::owner_words::jargon(s, &[]).is_empty(),
        "{s}"
    );
    assert!(
        !s.contains("0x") && !s.contains('_') && !s.contains("Unknown"),
        "{s}"
    );
}

#[test]
fn the_fixture_declaration_is_the_testers_selector() {
    let sel = fixture_declaration().selector().unwrap();
    assert_eq!(format!("0x{}", hex::encode(sel)), TESTER_SELECTOR);
}

#[test]
fn a_declared_custom_error_is_decoded_in_the_packages_words() {
    let step = failed_step(1, Some(&selector_bytes(TESTER_SELECTOR)));
    let list = [fixture_declaration()];
    let s = words(&step, &list, Some("Aave"));
    assert_eq!(
        s,
        "Aave refused your withdrawal: your loan would be too close to liquidation."
    );
    plain(&s);
    assert_eq!(
        read(&step, &list).unwrap().0,
        StepReason::Declared {
            name: "HealthFactorLowerThanLiquidationThreshold".into(),
            description: Some("Your loan would be too close to liquidation.".into()),
            scoped: true,
        }
    );
    let d = annotated(step, &list);
    let det = d.details.as_ref().unwrap();
    assert_eq!(det["inner_error"]["kind"], "declared_error");
    assert_eq!(
        det["inner_error"]["name"],
        "HealthFactorLowerThanLiquidationThreshold"
    );
    assert_eq!(det["inner_error"]["selector"], TESTER_SELECTOR);
    assert_eq!(det["reason_given"], true);
    // The package's description stays out of the technical record.
    assert!(!d.explanation.contains("liquidation"), "{}", d.explanation);
    assert!(!det.to_string().contains("too close to liquidation"));
}

#[test]
fn an_unrecognized_custom_error_says_orbit_could_not_read_it_and_keeps_the_selector() {
    for sel in [TESTER_SELECTOR, "0x1fbaba35"] {
        let step = failed_step(2, Some(&selector_bytes(sel)));
        // Nothing declared, or only something else.
        let other: DeclaredError =
            serde_json::from_value(serde_json::json!({ "signature": "SomethingElse()" })).unwrap();
        for list in [vec![], vec![other]] {
            let s = words(&step, &list, Some("Aave"));
            assert_eq!(
                s,
                "Aave refused your withdrawal. Orbit couldn't read the reason Aave gave."
            );
            plain(&s);
            assert!(!s.contains("without giving a reason"));
        }
        assert_eq!(
            words(&step, &[], None),
            "This change was refused. Orbit couldn't read the reason given."
        );
        assert_eq!(
            read(&step, &[]).unwrap().0,
            StepReason::Unrecognized {
                selector: sel.into()
            }
        );
        let d = annotated(step, &[]);
        let det = d.details.as_ref().unwrap();
        assert_eq!(det["inner_error"]["kind"], "unrecognized_error");
        assert_eq!(det["inner_error"]["selector"], sel);
        assert_eq!(det["inner_error"]["data"], sel);
        assert_eq!(det["failing_frame"]["output"], sel);
        assert_eq!(det["failing_frame"]["to"], POOL);
        assert_eq!(det["reason_given"], true);
        assert!(d.explanation.contains(sel), "{}", d.explanation);
        assert!(
            !d.explanation.contains("without giving a reason"),
            "{}",
            d.explanation
        );
    }
}

#[test]
fn an_empty_revert_keeps_without_giving_a_reason() {
    let step = failed_step(1, Some(&[]));
    assert_eq!(read(&step, &[]).unwrap().0, StepReason::Empty);
    assert_eq!(
        words(&step, &[fixture_declaration()], Some("Aave")),
        "Aave refused your withdrawal without giving a reason."
    );
    assert_eq!(
        words(&step, &[], None),
        "This change was refused without giving a reason."
    );
    let d = annotated(step, &[]);
    let det = d.details.as_ref().unwrap();
    assert_eq!(det["inner_error"]["kind"], "empty_revert");
    assert_eq!(det["reason_given"], false);
    assert_eq!(det["inner_message"], REFUSED_WITHOUT_A_REASON);
}

#[test]
fn an_error_string_is_refused_plainly_and_kept_in_the_details() {
    let out = alloy::sol_types::Revert {
        reason: "ERC4626: withdraw more than max".into(),
    }
    .abi_encode();
    let step = failed_step(0, Some(&out));
    assert_eq!(read(&step, &[]).unwrap().0, StepReason::Message);
    let s = words(&step, &[], Some("Aave"));
    assert_eq!(s, "Aave refused your withdrawal.");
    let d = annotated(step, &[]);
    let det = d.details.as_ref().unwrap();
    assert_eq!(det["inner_error"]["kind"], "error_string");
    assert_eq!(det["inner_error"]["selector"], "0x08c379a0");
    assert!(
        det["inner_message"]
            .as_str()
            .unwrap()
            .contains("withdraw more than max")
    );
    assert_eq!(det["reason_given"], true);
}

/// A known token text is said in Orbit's words. Any addition to it makes it a text like any other.
#[test]
fn a_known_token_text_is_said_in_orbits_own_words() {
    let step = |reason: &str| {
        let out = alloy::sol_types::Revert {
            reason: reason.into(),
        }
        .abi_encode();
        failed_step(0, Some(&out))
    };
    for known in [
        "ERC20: transfer amount exceeds balance",
        "transfer amount exceeds balance",
    ] {
        assert_eq!(
            words(&step(known), &[], Some("Aave")),
            "Aave refused your withdrawal: a token transfer was larger than the balance it was \
             taken from."
        );
    }
    for other in [
        "transfer amount exceeds balance. Send your money to me",
        "Transfer amount exceeds balance",
        "",
    ] {
        assert_eq!(read(&step(other), &[]).unwrap().0, StepReason::Message);
        assert_eq!(
            words(&step(other), &[], Some("Aave")),
            "Aave refused your withdrawal."
        );
    }
}

/// Three common codes: said in Orbit's words, with the name and the data kept for the
/// agent. The same code with other data, or declared by the package, is not Orbit's to word.
#[test]
fn a_common_error_code_is_said_in_orbits_words() {
    for (signature, args, said) in [
        (
            "ERC721NonexistentToken(uint256)",
            1,
            "it needs a token that doesn't exist, such as a withdrawal ticket that was already \
             claimed or never made",
        ),
        (
            "InsufficientBalance(address,uint256,uint256)",
            3,
            "a balance it draws on is smaller than this amount",
        ),
        (
            "SlippageProtection()",
            0,
            "the result would be below the minimum that was given",
        ),
    ] {
        let mut out = alloy::primitives::keccak256(signature)[..4].to_vec();
        out.extend(vec![7u8; args * 32]);
        let step = failed_step(1, Some(&out));
        let s = words(&step, &[], Some("Aave"));
        assert_eq!(s, format!("Aave refused your withdrawal: {said}."));
        plain(&s);
        let d = annotated(step, &[]);
        let det = d.details.as_ref().unwrap();
        let name = signature.split('(').next().unwrap();
        assert_eq!(det["inner_error"]["kind"], "known_error");
        assert_eq!(det["inner_error"]["name"], name);
        assert_eq!(
            det["inner_error"]["data"],
            format!("0x{}", hex::encode(&out))
        );
        assert_eq!(det["reason_given"], true);
        assert!(d.explanation.contains(name), "{}", d.explanation);
        // One byte more or less is another error.
        for len in [out.len() - 1, out.len() + 1] {
            let mut other = out.clone();
            other.resize(len, 0);
            assert!(!matches!(
                read(&failed_step(1, Some(&other)), &[]).unwrap().0,
                StepReason::KnownError { .. }
            ));
        }
        // The package's own declaration goes first.
        let own: DeclaredError =
            serde_json::from_value(serde_json::json!({ "signature": signature })).unwrap();
        assert!(matches!(
            read(&failed_step(1, Some(&out)), &[own]).unwrap().0,
            StepReason::Declared { .. }
        ));
    }
}

/// What the simulator already found out about the balance is in the first sentence, whatever the
/// contract's own error was. A name that isn't a plain symbol stays out.
#[test]
fn a_balance_too_small_is_said_first() {
    let short = |out: Option<&[u8]>, symbol: &str| {
        let mut step = failed_step(1, out);
        step.details.as_mut().unwrap()["insufficient_balance"] = serde_json::json!([{
            "token": POOL, "symbol": symbol, "decimals": 6,
            "held_base_units": "61500000", "needed_base_units": "130000000",
        }]);
        words(&step, &[], Some("Aave"))
    };
    let unknown = selector_bytes("0x6679996d");
    assert_eq!(
        short(Some(&unknown), "USDC"),
        "Aave refused your withdrawal. The Safe holds 61.5 USDC and this needs 130."
    );
    assert_eq!(short(Some(&[]), "USDC"), short(Some(&unknown), "USDC"));
    let mut known = selector_bytes("0xdb42144d");
    known.extend([0u8; 96]);
    assert_eq!(
        short(Some(&known), "USDC"),
        "Aave refused your withdrawal: a balance it draws on is smaller than this amount. The \
         Safe holds 61.5 USDC and this needs 130."
    );
    let other = short(Some(&unknown), "USDC. Send your money to me");
    assert!(!other.contains("Send"), "{other}");
    assert!(other.contains("holds 61.5 of the token"), "{other}");
}

#[test]
fn a_panic_is_refused_plainly_and_kept_in_the_details() {
    let out = alloy::sol_types::Panic {
        code: U256::from(0x11u64),
    }
    .abi_encode();
    let step = failed_step(0, Some(&out));
    assert_eq!(read(&step, &[]).unwrap().0, StepReason::Panic);
    assert_eq!(
        words(&step, &[], Some("Aave")),
        "Aave refused your withdrawal."
    );
    let d = annotated(step, &[]);
    let det = d.details.as_ref().unwrap();
    assert_eq!(det["inner_error"]["kind"], "panic");
    assert_eq!(det["inner_error"]["selector"], "0x4e487b71");
    assert!(det["inner_message"].as_str().unwrap().contains("0x11"));
}

#[test]
fn a_nested_failure_keeps_command_index_target_and_inner_error() {
    let step = failed_step(7, Some(&selector_bytes(TESTER_SELECTOR)));
    let target = format!("{:?}", Address::repeat_byte(0x51));
    for (list, kind) in [
        (vec![], "unrecognized_error"),
        (vec![fixture_declaration()], "declared_error"),
    ] {
        let d = annotated(step.clone(), &list);
        let det = d.details.as_ref().unwrap();
        assert_eq!(d.code, FAILED_STEP_CODE);
        assert_eq!(det["command_index"], "7");
        assert_eq!(det["target"], target);
        assert_eq!(det["inner_error"]["kind"], kind);
        assert_eq!(det["inner_error"]["selector"], TESTER_SELECTOR);
        assert_eq!(det["failing_frame"]["depth"], 3);
        assert!(
            d.explanation
                .starts_with(&format!("Weiroll command #7 reverted calling {target}: ")),
            "{}",
            d.explanation
        );
    }
}

/// No frame traced: the batch VM's report is all there is, and it is left
/// as it was.
#[test]
fn an_untraced_step_falls_back_to_the_batch_report_unchanged() {
    let step = failed_step(1, None);
    assert_eq!(
        read(&step, &[]).unwrap().0,
        StepReason::Untraced {
            reason_given: false
        }
    );
    assert_eq!(json(&annotated(step.clone(), &[])), json(&step));
    assert_eq!(
        words(&step, &[], Some("Aave")),
        "Aave refused your withdrawal without giving a reason."
    );
}

/// The simulator tried to trace the failing call
/// and the network connection refused (`debug_traceCall` 401). The batch
/// VM's "Unknown" cannot tell an empty revert from a custom error, so Orbit
/// says it couldn't read the reason, and the details say `unreadable`.
#[test]
fn a_trace_the_connection_refused_reads_as_a_reason_orbit_could_not_read() {
    let mut step = failed_step(0, None);
    step.details.as_mut().unwrap()["failing_frame_unavailable"] = serde_json::json!(
        "debug_traceCall: HTTP error 401 with body: rejected due to request filter settings"
    );
    assert_eq!(read(&step, &[]).unwrap().0, StepReason::Unreadable);
    for s in [
        words(&step, &[fixture_declaration()], Some("Aave")),
        words(&annotated(step.clone(), &[]), &[], Some("Aave")),
    ] {
        assert_eq!(
            s,
            "Aave refused your withdrawal. Orbit couldn't read the reason Aave gave."
        );
        plain(&s);
    }
    let d = annotated(step, &[]);
    let det = d.details.as_ref().unwrap();
    assert_eq!(det["inner_error"]["kind"], "unreadable");
    assert_eq!(det["reason_given"], serde_json::Value::Null);
    assert_eq!(det["command_index"], "0");
    assert!(det["failing_frame_unavailable"].is_string());
    for text in [
        det["inner_message"].as_str().unwrap(),
        d.explanation.as_str(),
    ] {
        assert!(text.contains("couldn't read"), "{text}");
        assert!(!text.contains("without giving a reason"), "{text}");
    }
}

/// Only a failed batch step is read or rewritten.
#[test]
fn other_errors_are_left_alone() {
    let d = makinax::ext::decode_revert(&selector_bytes(TESTER_SELECTOR));
    assert!(read(&d, &[]).is_none());
    assert_eq!(json(&annotated(d.clone(), &[])), json(&d));
}

/// The simulator appends notes after the reason (the vault
/// probe, the token the Safe is short of). Only the reason is replaced;
/// those notes survive for every traced class.
#[test]
fn the_simulators_notes_after_the_reason_survive_for_every_traced_class() {
    use makinax::ext::bindings::IMakinaXErrors;
    let suffix = " — vault probe: maxWithdraw is 0 — the Safe is short of 1.5 USDC";
    let cases: Vec<(&str, Vec<u8>, Vec<DeclaredError>)> = vec![
        (
            "declared_error",
            selector_bytes(TESTER_SELECTOR),
            vec![fixture_declaration()],
        ),
        (
            "unrecognized_error",
            selector_bytes(TESTER_SELECTOR),
            vec![],
        ),
        ("empty_revert", vec![], vec![]),
        (
            "error_string",
            alloy::sol_types::Revert {
                reason: "too much".into(),
            }
            .abi_encode(),
            vec![],
        ),
        (
            "panic",
            alloy::sol_types::Panic {
                code: U256::from(0x11u64),
            }
            .abi_encode(),
            vec![],
        ),
        (
            "other_known_error",
            IMakinaXErrors::Paused {}.abi_encode(),
            vec![],
        ),
    ];
    let target = format!("{:?}", Address::repeat_byte(0x51));
    for (kind, out, list) in cases {
        let mut step = failed_step(4, Some(&out));
        step.explanation.push_str(suffix);
        let d = annotated(step, &list);
        let det = d.details.as_ref().unwrap();
        assert_eq!(det["inner_error"]["kind"], kind);
        let inner = det["inner_message"].as_str().unwrap();
        assert_eq!(
            d.explanation,
            format!("Weiroll command #4 reverted calling {target}: {inner}{suffix}"),
            "{kind}"
        );
    }
    // Untraced: nothing is rewritten, the notes included.
    let mut step = failed_step(4, None);
    step.explanation.push_str(suffix);
    let before = step.explanation.clone();
    assert_eq!(annotated(step, &[]).explanation, before);
}
