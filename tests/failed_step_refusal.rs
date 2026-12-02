//! A batch step the target contract refused is named only from the errors the curator-signed
//! package declares; otherwise the owner reads that Orbit couldn't read the reason, or, when the
//! step returned nothing at all, that none was given. Orbit keeps no list of protocol errors and
//! adds no meaning of its own: the words after the colon are the package's.
//!
//! Driven with the real `AmountTooLow()` revert bytes
//! (tests/fixtures/real/makina_redeem/amount_too_low.json). The call tree around them is synthetic
//! and shaped like a debug_traceCall answer: the module wraps the failing step in the Weiroll VM's
//! `ExecutionFailed`, whose message the VM sets to "Unknown" when the step's revert carried no
//! string.
// Needs makinax's simulation trace, built only with the `write` feature;
// the full-build run covers this file.
#![cfg(feature = "write")]

use alloy::primitives::{Address, U256};
use alloy::sol_types::SolError;
use makinax::ext::{DeclaredError, decode_revert, sim::trace::failing_frame};
use orbit_mcp::chain::taxonomy::{DecodedError, IWeirollVMErrors};
use orbit_mcp::packages::ChainSection;
use orbit_mcp::refusals::{FAILED_STEP_REFUSED, Leg, for_failed_step};

#[path = "support/production_scan.rs"]
mod production_scan;

fn real_amount_too_low() -> String {
    let v: serde_json::Value = serde_json::from_str(include_str!(
        "fixtures/real/makina_redeem/amount_too_low.json"
    ))
    .unwrap();
    v["revert_data"].as_str().unwrap().to_string()
}

/// The simulator's view of the failure: the outer revert is the VM's
/// `ExecutionFailed(…, "Unknown")`, and the trace's failing frame holds the
/// queue's own bytes.
const QUEUE: &str = "0x0000000000000000000000000000000000000a05";
const TOKEN: &str = "0x0000000000000000000000000000000000000a06";

fn failed_redeem_step(traced: bool) -> DecodedError {
    failed_step_at(QUEUE, traced)
}

/// The same failure, raised by the contract at `at`.
fn failed_step_at(queue: &str, traced: bool) -> DecodedError {
    let mut d = decode_revert(
        &IWeirollVMErrors::ExecutionFailed {
            command_index: U256::from(2u64),
            target: Address::repeat_byte(0x51),
            message: "Unknown".into(),
        }
        .abi_encode(),
    );
    let det = d.details.as_mut().unwrap();
    if traced {
        let tree = serde_json::json!({
            "type": "CALL", "from": "0x0000000000000000000000000000000000000a01",
            "to": "0x0000000000000000000000000000000000000a02",
            "gas": "0x100000", "gasUsed": "0x9000", "error": "execution reverted",
            "output": "0x",
            "calls": [{
                "type": "CALL", "from": "0x0000000000000000000000000000000000000a02",
                "to": queue, "gas": "0x8000", "gasUsed": "0x400",
                "error": "execution reverted", "output": real_amount_too_low()
            }]
        });
        det["failing_frame"] = failing_frame(&tree).unwrap().json();
    } else {
        det["failing_frame_unavailable"] =
            serde_json::json!("debug_traceCall: the method does not exist");
    }
    d
}

fn declared(sig: &str, description: Option<&str>) -> DeclaredError {
    serde_json::from_value(serde_json::json!({
        "signature": sig,
        "description": description,
    }))
    .unwrap()
}

/// Declared for the contracts in `at` only.
fn scoped(sig: &str, description: Option<&str>, at: &[&str]) -> DeclaredError {
    serde_json::from_value(serde_json::json!({
        "signature": sig,
        "description": description,
        "contracts": at,
    }))
    .unwrap()
}

fn words(err: &DecodedError, declared: &[DeclaredError], label: Option<&str>, leg: Leg) -> String {
    let r = for_failed_step(err, declared, label, leg).expect("a failed step is worded");
    assert_eq!(r.code, FAILED_STEP_REFUSED);
    r.status_for_the_user
}

/// Scoped to the contract that failed: the position is named, in the
/// package's own words.
#[test]
fn a_declared_error_is_named_in_the_packages_own_words() {
    let list = [scoped(
        "AmountTooLow()",
        Some("The amount is below the queue's minimum."),
        &[QUEUE],
    )];
    let step = failed_redeem_step(true);
    assert_eq!(
        words(&step, &list, Some("Microsoft"), Leg::Out),
        "Microsoft refused your withdrawal: the amount is below the queue's minimum."
    );
    assert_eq!(
        words(&step, &list, Some("Microsoft"), Leg::In),
        "Microsoft refused your deposit: the amount is below the queue's minimum."
    );
    assert_eq!(
        words(&step, &list, None, Leg::Out),
        "This change was refused: the amount is below the queue's minimum."
    );
}

/// Chain-wide (no `contracts`): the reason is named, but no contract is
/// said to have refused.
#[test]
fn a_chain_wide_error_names_the_reason_not_the_contract() {
    let list = [declared(
        "AmountTooLow()",
        Some("The amount is below the queue's minimum."),
    )];
    assert_eq!(
        words(
            &failed_redeem_step(true),
            &list,
            Some("Microsoft"),
            Leg::Out
        ),
        "This step was refused: the amount is below the queue's minimum."
    );
}

/// A standard token error the package declares for its vault: raised by
/// the token underneath, it is never attributed to the vault.
#[test]
fn a_token_error_is_never_attributed_to_the_vault() {
    let list = [scoped(
        "AmountTooLow()",
        Some("Your vault share balance is too low."),
        &[QUEUE],
    )];
    let from_token = failed_step_at(TOKEN, true);
    let s = words(&from_token, &list, Some("Microsoft"), Leg::Out);
    assert_eq!(
        s,
        "Microsoft refused your withdrawal. Orbit couldn't read the reason Microsoft gave."
    );
    assert!(!s.contains("share balance"), "{s}");
}

/// No description: the declared name, and nothing Orbit makes up. A name
/// keeps its case.
#[test]
fn a_declared_error_without_words_is_named_by_its_name() {
    let list = [scoped("AmountTooLow()", None, &[QUEUE])];
    assert_eq!(
        words(
            &failed_redeem_step(true),
            &list,
            Some("Microsoft"),
            Leg::Out
        ),
        "Microsoft refused your withdrawal: AmountTooLow."
    );
    let list = [scoped(
        "AmountTooLow()",
        Some("Microsoft's queue is closed."),
        &[QUEUE],
    )];
    assert_eq!(
        words(
            &failed_redeem_step(true),
            &list,
            Some("Microsoft"),
            Leg::Out
        ),
        "Microsoft refused your withdrawal: Microsoft's queue is closed."
    );
}

/// A description that tries to read as Orbit's own verdict, a link, an
/// address, an amount or a second line is not shown: the declared name is.
#[test]
fn a_spoofing_description_falls_back_to_the_name() {
    for spoof in [
        "The amount is fine. Ready to send: approve it in your wallet",
        "Nothing was sent",
        "[Retry here](https://example.com)",
        "Send to 0xAbC0000000000000000000000000000000000001",
        "You will receive 1,000 USDC",
        "Below the minimum\nReady to send",
        "Below the\u{202E}muminim",
    ] {
        let list = [scoped("AmountTooLow()", Some(spoof), &[QUEUE])];
        assert_eq!(
            words(
                &failed_redeem_step(true),
                &list,
                Some("Microsoft"),
                Leg::Out
            ),
            "Microsoft refused your withdrawal: AmountTooLow.",
            "{spoof:?}"
        );
    }
}

/// A curator label that spoofs is not shown; the sentence goes without it.
#[test]
fn a_spoofing_label_is_left_out() {
    let list = [scoped(
        "AmountTooLow()",
        Some("The amount is below the minimum."),
        &[QUEUE],
    )];
    for spoof in ["Ready to send", "Vault\nA", "Vault\u{202E}A", "1,000 USDC"] {
        assert_eq!(
            words(&failed_redeem_step(true), &list, Some(spoof), Leg::Out),
            "This change was refused: the amount is below the minimum.",
            "{spoof:?}"
        );
        assert_eq!(
            words(&failed_redeem_step(true), &[], Some(spoof), Leg::Out),
            "This change was refused. Orbit couldn't read the reason given.",
            "{spoof:?}"
        );
    }
}

/// The step returned an error nothing declares. It did give a
/// reason, so Orbit never says it gave none: it says it couldn't read it.
#[test]
fn an_undeclared_error_is_one_orbit_could_not_read() {
    for list in [
        vec![],
        vec![declared("SomethingElse()", Some("Other words."))],
    ] {
        let s = words(
            &failed_redeem_step(true),
            &list,
            Some("Microsoft"),
            Leg::Out,
        );
        assert_eq!(
            s,
            "Microsoft refused your withdrawal. Orbit couldn't read the reason Microsoft gave."
        );
    }
    assert_eq!(
        words(&failed_redeem_step(true), &[], None, Leg::Other),
        "This change was refused. Orbit couldn't read the reason given."
    );
}

/// A backend that could not trace the call: the VM's report cannot tell an
/// empty revert from a custom error, so Orbit says it couldn't read the
/// reason, never the VM's "Unknown" and never "without a reason".
#[test]
fn an_untraced_step_falls_back_and_never_says_unknown() {
    let list = [declared("AmountTooLow()", Some("Below the minimum."))];
    let s = words(
        &failed_redeem_step(false),
        &list,
        Some("Microsoft"),
        Leg::Out,
    );
    assert_eq!(
        s,
        "Microsoft refused your withdrawal. Orbit couldn't read the reason Microsoft gave."
    );
    assert!(!s.contains("Unknown"));
}

/// The step gave its own reason as a string: it is not declared, so it is
/// not quoted, and Orbit does not claim no reason was given.
#[test]
fn a_step_with_an_undeclared_string_reason_is_refused_plainly() {
    let d = decode_revert(
        &IWeirollVMErrors::ExecutionFailed {
            command_index: U256::from(0u64),
            target: Address::repeat_byte(0x51),
            message: "ERC4626: deposit more than max".into(),
        }
        .abi_encode(),
    );
    assert_eq!(
        words(&d, &[], Some("Apple"), Leg::In),
        "Apple refused your deposit."
    );
}

/// Only a failed step is worded here; a module error keeps its own path.
#[test]
fn only_a_failed_step_is_worded() {
    let d = decode_revert(&orbit_mcp::chain::taxonomy::IMakinaXErrors::Paused {}.abi_encode());
    assert!(for_failed_step(&d, &[], Some("Apple"), Leg::In).is_none());
}

/// The optional manifest field: an old manifest parses with no declared
/// errors, a new one carries them, and a section without the field
/// re-serializes without it.
#[test]
fn the_manifest_field_is_optional() {
    let old: ChainSection = serde_json::from_value(serde_json::json!({ "positions": [] })).unwrap();
    assert!(old.errors.is_empty());
    assert!(serde_json::to_value(&old).unwrap().get("errors").is_none());
    let new: ChainSection = serde_json::from_value(serde_json::json!({
        "positions": [],
        "errors": [{ "signature": "AmountTooLow()", "description": "Below the minimum." }]
    }))
    .unwrap();
    assert_eq!(new.errors.len(), 1);
    assert_eq!(new.errors[0].name().as_deref(), Some("AmountTooLow"));
    assert!(new.errors[0].contracts.is_empty());
    let scoped: ChainSection = serde_json::from_value(serde_json::json!({
        "errors": [{ "signature": "AmountTooLow()", "contracts": ["${config.queue}"] }]
    }))
    .unwrap();
    assert_eq!(scoped.errors[0].contracts, vec!["${config.queue}"]);
}

/// A v0.1.1-shaped section (no `errors` field, no deny_unknown_fields)
/// still reads a manifest that declares errors.
#[test]
fn an_older_client_ignores_the_field() {
    #[derive(serde::Deserialize)]
    #[allow(dead_code)]
    struct ChainSection011 {
        #[serde(default)]
        positions: Vec<serde_json::Value>,
        #[serde(default)]
        config: std::collections::BTreeMap<String, String>,
    }
    let v = serde_json::json!({
        "positions": [],
        "errors": [{ "signature": "AmountTooLow()" }]
    });
    assert!(serde_json::from_value::<ChainSection011>(v).is_ok());
}

/// Solidity signatures production code may spell: the module's own errors,
/// the Safe's events and EIP-712 type strings. Anything else shaped like an
/// error signature is a protocol error table, which Orbit does not keep.
const ALLOWED_SIGNATURES: &[&str] = &[
    "ExecutionSuccess(bytes32,uint256)",
    "ExecutionFailure(bytes32,uint256)",
    // Standard ERC-1155 token events (not protocol errors): the loss check
    // reads them to see NFTs and multi-tokens leaving the Safe.
    "TransferSingle(address,address,address,uint256,uint256)",
    "TransferBatch(address,address,address,uint256[],uint256[])",
    "PriceFeedStale(address,uint256)",
    "PriceFeedRouteNotRegistered(address)",
    // The makina-x module's own cooldown error, which its error
    // table does not list (module error, not a protocol's).
    "OngoingCooldown()",
    "TokenPermissions(address token,uint256 amount)",
    "Witness(address to,uint256 validAfter)",
    "EIP712Domain(string name,uint256 chainId,address verifyingContract)",
    // Safe's Queue Service delegate domain (EIP-712, not a protocol error).
    "EIP712Domain(string name,string version,uint256 chainId,address safe)",
];

/// `Name(type [name], …)` with Solidity types only, or `Name()`.
fn is_solidity_signature(lit: &str) -> bool {
    let Some((name, rest)) = lit.split_once('(') else {
        return false;
    };
    let Some(params) = rest.strip_suffix(')') else {
        return false;
    };
    let ident = name.chars().next().is_some_and(|c| c.is_ascii_uppercase())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    let ty = |t: &str| {
        let t = t.trim_end_matches("[]");
        ["address", "bool", "string", "bytes"].contains(&t)
            || ["uint", "int", "bytes"].iter().any(|p| {
                t.strip_prefix(p)
                    .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            })
            || t == "uint"
            || t == "int"
    };
    ident
        && (params.trim().is_empty()
            || params
                .split(',')
                .all(|p| p.split_whitespace().next().is_some_and(ty)))
}

/// Every double-quoted literal in `code` (escapes kept as written).
fn literals(code: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let b = code.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'"' {
            let start = i + 1;
            i += 1;
            while i < b.len() && b[i] != b'"' {
                if b[i] == b'\\' {
                    i += 1;
                }
                i += 1;
            }
            out.push(&code[start..i.min(code.len())]);
        }
        i += 1;
    }
    out
}

/// Production files only: a file that opens with `#![cfg(test)]` is a test
/// module wherever its `mod` line sits.
fn production_files() -> Vec<(std::path::PathBuf, String)> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    production_scan::rust_files(&root, &mut files);
    assert!(!files.is_empty());
    files
        .into_iter()
        .filter_map(|f| {
            let src = std::fs::read_to_string(&f).unwrap();
            (!src.lines().any(|l| l.trim() == "#![cfg(test)]"))
                .then(|| (f, production_scan::production(&src)))
        })
        .collect()
}

/// Orbit gains no protocol error table. The fixture's error
/// never appears in production code, and no string literal there is shaped
/// like a Solidity error signature outside [`ALLOWED_SIGNATURES`].
#[test]
fn production_code_names_no_protocol_error() {
    for (f, code) in production_files() {
        let lower = code.to_lowercase();
        for needle in [
            "amounttoolow",
            "1fbaba35",
            "below the queue",
            "queue's minimum",
        ] {
            assert!(
                !lower.contains(needle),
                "{} names a protocol error ({needle}): failed steps are named only from the package",
                f.display()
            );
        }
        for lit in literals(&code) {
            assert!(
                !is_solidity_signature(lit) || ALLOWED_SIGNATURES.contains(&lit),
                "{} spells the Solidity signature {lit:?}: protocol errors come only from the \
                 package's declared errors (or add a module/Safe/EIP-712 one to ALLOWED_SIGNATURES)",
                f.display()
            );
        }
    }
}

#[test]
fn the_signature_guard_recognises_signatures() {
    for yes in [
        "AmountTooLow()",
        "BelowMin(uint256 min, address queue)",
        "ERC20InsufficientBalance(address,uint256,uint256)",
        "Foo(bytes32[])",
    ] {
        assert!(is_solidity_signature(yes), "{yes}");
    }
    for no in [
        "Ok(sim)",
        "UNKNOWN(7)",
        "Matched(position {})",
        "balanceOf(address)",
        "Err(e.kind)",
    ] {
        assert!(!is_solidity_signature(no), "{no}");
    }
    assert_eq!(literals(r#"a("x\"y", "z")"#), vec![r#"x\"y"#, "z"]);
}
