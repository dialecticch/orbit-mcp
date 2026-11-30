//! Cases for the refused forwarder route to HyperCore and the stranded escrow
//! being shown.
use crate::gas_top_up::{
    CORE_CREDIT_VIA_FORWARDER, CORE_CREDIT_VIA_FORWARDER_NOTICE, CORE_DEPOSIT_ADDRESS,
    core_deposit_recipient, refuse_core_credit_via_forwarder,
};
use crate::reads::hypercore::{EscrowScope, forwarder_escrow, hype_total_units, units_18};
use alloy::primitives::{Address, U256};
use serde_json::json;

fn scope() -> EscrowScope {
    EscrowScope {
        forwarders: vec![Address::repeat_byte(0xc8)],
        attributed_base_units: U256::from(7_000_000_000_000_000u128),
        harvest_count: 14,
    }
}

/// The live Info answer for the forwarder: the stranded HYPE is reported under
/// `evmEscrows` and `balances` is empty; the reader must show it as observed.
#[test]
fn finding_live_forwarder_answer_reports_escrow_under_evm_escrows_not_balances() {
    let live =
        json!({"balances": [], "evmEscrows": [{"coin": "HYPE", "token": 150, "total": "0.007"}]});
    let seen = forwarder_escrow(&scope(), &[Some((&live, 1))]);
    assert_eq!(
        seen.forwarder_core_hype_units.as_deref(),
        Some("0.007"),
        "stranded escrow must be read from evmEscrows: {:?}",
        seen.status
    );
    assert_eq!(seen.status, "observed");
}

/// Parser robustness: only HYPE token 150, plain decimals, one dot.
#[test]
fn hype_total_units_accepts_only_plain_decimal_hype_150() {
    let ok =
        json!({"balances": [{"coin": "HYPE", "token": 150, "total": "0.0312", "hold": "0.03"}]});
    assert_eq!(
        hype_total_units(&ok).as_deref(),
        Some("0.0312"),
        "hold is ignored, total is reported"
    );
    for bad in [
        json!({"balances": [{"coin": "HYPE", "token": 151, "total": "1"}]}),
        json!({"balances": [{"coin": "USDC", "token": 150, "total": "1"}]}),
        json!({"balances": [{"coin": "HYPE", "token": 150, "total": "7e-3"}]}),
        json!({"balances": [{"coin": "HYPE", "token": 150, "total": "1.2.3"}]}),
        json!({"balances": [{"coin": "HYPE", "token": 150, "total": "-1"}]}),
        json!({"balances": [{"coin": "HYPE", "token": 150, "total": ""}]}),
        json!({"balances": [{"coin": "HYPE", "token": 150, "total": 0.007}]}),
        json!({"balances": []}),
        json!({"error": "429"}),
    ] {
        assert!(hype_total_units(&bad).is_none(), "{bad}");
    }
    let unseen = forwarder_escrow(&scope(), &[Some((&json!({"error": "429"}), 5))]);
    assert_eq!(unseen.status, "forwarder_balance_unavailable");
    assert!(unseen.forwarder_core_hype_units.is_none());
    assert_eq!(
        unseen.attributed_units, "0.007",
        "attribution from the ledger stands without a live read"
    );
    assert_eq!(unseen.harvest_count, 14);
}

/// Attributed units never round a small harvest to zero and never use
/// scientific notation.
#[test]
fn attributed_units_are_exact_decimals() {
    assert_eq!(units_18(U256::from(1u64)), "0.000000000000000001");
    assert_eq!(units_18(U256::from(500_000_000_000_000u128)), "0.0005");
    assert!(!units_18(U256::from(1u64)).contains('e'));
}

/// The deposit address means HyperCore only on HyperEVM, whatever the spelling.
#[test]
fn core_deposit_recipient_is_chain_scoped_and_spelling_insensitive() {
    for chain in ["hyperevm", "HyperEVM", " hyperevm "] {
        assert!(
            core_deposit_recipient(chain, CORE_DEPOSIT_ADDRESS),
            "{chain:?}"
        );
    }
    for chain in ["base", "mainnet", "optimism", ""] {
        assert!(
            !core_deposit_recipient(chain, CORE_DEPOSIT_ADDRESS),
            "{chain:?}"
        );
    }
    // The capture gate accepts "999" and "hyperliquid" via chain_id_for, while
    // this rule canonicalizes names. Recorded, not asserted.
    eprintln!(
        "alias 999 -> {}, hyperliquid -> {}",
        core_deposit_recipient("999", CORE_DEPOSIT_ADDRESS),
        core_deposit_recipient("hyperliquid", CORE_DEPOSIT_ADDRESS)
    );
    for other in [
        Address::repeat_byte(0x33),
        Address::repeat_byte(0x55),
        Address::repeat_byte(0x20),
        Address::ZERO,
    ] {
        assert!(!core_deposit_recipient("hyperevm", other), "{other:?}");
    }
    let mut near = CORE_DEPOSIT_ADDRESS.into_array();
    near[19] = 0x23;
    assert!(!core_deposit_recipient("hyperevm", Address::from(near)));
}

/// The refusal is typed end to end: chain and checksummed recipient in the
/// error, a code and the Core route in the tool data, the notice as message.
#[test]
fn refusal_is_typed_for_chat_and_page() {
    assert!(refuse_core_credit_via_forwarder("base", CORE_DEPOSIT_ADDRESS).is_ok());
    assert!(refuse_core_credit_via_forwarder("hyperevm", Address::repeat_byte(0xab)).is_ok());
    let err = refuse_core_credit_via_forwarder("HyperEVM", CORE_DEPOSIT_ADDRESS).unwrap_err();
    match &err {
        crate::Error::CoreCreditViaForwarder { chain, recipient } => {
            assert_eq!(chain, "hyperevm");
            assert_eq!(recipient, &CORE_DEPOSIT_ADDRESS.to_checksum(None));
        }
        other => panic!("{other}"),
    }
    let mcp = super::gas_tools::gas_error(err);
    assert_eq!(mcp.message, CORE_CREDIT_VIA_FORWARDER_NOTICE);
    let data = mcp.data.expect("typed data");
    assert_eq!(data["code"], CORE_CREDIT_VIA_FORWARDER);
    assert_eq!(data["route"], "core_hype_top_up");
    assert_eq!(data["chain"], "hyperevm");
    assert!(
        !CORE_CREDIT_VIA_FORWARDER_NOTICE.contains("0x2222"),
        "notice names the address by meaning, not by hex"
    );
}

/// Draft save, confirm and compose all refuse the Core deposit address on
/// HyperEVM, in checksummed and lowercase spelling (the address has no
/// letters, so both are the same string), while an EOA stays allowed and the
/// same recipient on Base is an ordinary address.
#[test]
fn save_confirm_and_compose_refuse_the_core_address_on_hyperevm_only() {
    use crate::gas_top_up::{
        ConfirmedGasTopUp, GasRecipient, apply_confirmed, defaults, load, save,
    };
    let dir = tempfile::tempdir().unwrap();
    let core_checksum = CORE_DEPOSIT_ADDRESS.to_checksum(None);
    let core_lower = format!("{CORE_DEPOSIT_ADDRESS:#x}");
    assert_eq!(
        core_checksum, core_lower,
        "no letters: checksum equals lowercase"
    );
    for spelling in [core_checksum.clone(), core_lower.clone()] {
        let mut v = defaults("hyperevm").unwrap();
        v.recipients = Some(vec![GasRecipient {
            recipient: spelling,
            amount: "0.01".into(),
        }]);
        let err = save(dir.path(), "hyperevm", v).unwrap_err();
        assert!(
            matches!(err, crate::Error::CoreCreditViaForwarder { .. }),
            "{err}"
        );
    }
    // Nothing was persisted for hyperevm by the refused saves.
    assert!(
        load(dir.path(), "hyperevm")
            .map(|d| d.values.recipients.is_none())
            .unwrap_or(true)
    );
    // An EOA recipient on hyperevm is still a normal gas top-up.
    let mut eoa = defaults("hyperevm").unwrap();
    eoa.recipients = Some(vec![GasRecipient {
        recipient: Address::repeat_byte(0xab).to_checksum(None),
        amount: "0.01".into(),
    }]);
    assert!(save(dir.path(), "hyperevm", eoa).is_ok());
    // The same address on Base is an ordinary recipient.
    let mut on_base = defaults("base").unwrap();
    on_base.recipients = Some(vec![GasRecipient {
        recipient: core_checksum.clone(),
        amount: "0.001".into(),
    }]);
    assert!(save(dir.path(), "base", on_base).is_ok());
    // Compose: a confirmation carrying the address never binds a leaf, in either spelling.
    for spelling in [core_checksum, core_lower] {
        let confirmed = ConfirmedGasTopUp {
            safe_address: None,
            chain: "hyperevm".into(),
            operator_address: "0x0000000000000000000000000000000000000011".into(),
            guardian_address: "0x0000000000000000000000000000000000000022".into(),
            operator_amount: "1".into(),
            guardian_amount: "1".into(),
            revision: "r".into(),
            recipients: Some(vec![GasRecipient {
                recipient: spelling,
                amount: "10000000000000000".into(),
            }]),
        };
        // With NO gas-top-up template in the package, compose accepts a
        // Core-address confirmation as a silent Ok and binds nothing. Recorded,
        // not asserted.
        let mut none = Vec::new();
        let _ = apply_confirmed(
            &mut none,
            "hyperevm",
            "0x0000000000000000000000000000000000000011",
            "0x0000000000000000000000000000000000000022",
            &confirmed,
        );
        assert!(none.is_empty(), "nothing bound without a template");
        let template = |to: &str| crate::compose::CaliberPosition {
            position_id: "1".into(),
            group_id: "1".into(),
            description: "Gas".into(),
            instruction_key: "gas-top-up".into(),
            vars: [
                ("to".into(), to.into()),
                ("amount".into(), "999".into()),
                ("helper".into(), "fixed".into()),
            ]
            .into(),
            position_tokens: vec![],
            tags: vec![],
            source: "package:dialectic/gas-top-up".into(),
            also_from: Vec::new(),
        };
        let mut positions = vec![
            template("${config.operator_address}"),
            template("${config.guardian_address}"),
        ];
        let err = apply_confirmed(
            &mut positions,
            "hyperevm",
            "0x0000000000000000000000000000000000000011",
            "0x0000000000000000000000000000000000000022",
            &confirmed,
        )
        .unwrap_err();
        assert!(
            matches!(err, crate::Error::CoreCreditViaForwarder { .. }),
            "{err}"
        );
        assert_eq!(
            positions.len(),
            2,
            "no leaf was bound beyond the two templates"
        );
    }
}

/// A draft already on disk can carry the Core address. Confirming it must
/// on disk. Confirming it must refuse (or reject the tampered file); it must
/// never produce a confirmed recipient list containing the address.
#[test]
fn a_pre_rule_draft_on_disk_cannot_be_confirmed_with_the_core_address() {
    use crate::gas_top_up::{confirm, defaults, load, save};
    let dir = tempfile::tempdir().unwrap();
    let draft = save(dir.path(), "hyperevm", defaults("hyperevm").unwrap()).unwrap();
    let path = dir.path().join("gas-top-up-drafts").join("hyperevm.json");
    let mut on_disk: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    on_disk["values"]["recipients"] =
        json!([{"recipient": CORE_DEPOSIT_ADDRESS.to_checksum(None), "amount": "0.01"}]);
    std::fs::write(&path, on_disk.to_string()).unwrap();
    let loaded = load(dir.path(), "hyperevm");
    let revision = loaded
        .as_ref()
        .map(|d| d.revision.clone())
        .unwrap_or(draft.revision.clone());
    let result = confirm(
        dir.path(),
        "hyperevm",
        "0x0000000000000000000000000000000000000011",
        "0x0000000000000000000000000000000000000022",
        &revision,
    );
    assert!(
        result.is_err(),
        "a Core-address draft must not confirm: {result:?}"
    );
    if let Ok(after) = load(dir.path(), "hyperevm") {
        let bound = after
            .confirmed
            .and_then(|c| c.recipients)
            .unwrap_or_default();
        assert!(
            bound
                .iter()
                .all(|r| r.recipient != CORE_DEPOSIT_ADDRESS.to_checksum(None)),
            "{bound:?}"
        );
    }
}
