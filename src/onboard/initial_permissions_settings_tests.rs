//! Saved drafts reach the first root without a chat confirmation, and the exact-set checks still
//! refuse missing, changed and duplicate leaves.
use super::*;
use crate::{compose::CaliberPosition, erc20_allowlist as erc20, gas_top_up as gas};

fn position(source: &str, key: &str, vars: &[(&str, &str)]) -> CaliberPosition {
    CaliberPosition {
        source: format!("package:{source}"),
        also_from: Vec::new(),
        instruction_key: key.into(),
        vars: vars
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        position_id: "1".into(),
        group_id: "1".into(),
        description: String::new(),
        position_tokens: vec![],
        tags: vec![],
    }
}

#[test]
fn saved_unconfirmed_drafts_validate_and_exact_sets_still_refuse() {
    let state = tempfile::tempdir().unwrap();
    let safe = Address::repeat_byte(1);
    let op = Address::repeat_byte(2);
    let guardian = Address::repeat_byte(3);
    let token = Address::repeat_byte(4).to_checksum(None);
    let recipient = Address::repeat_byte(5).to_checksum(None);
    erc20::save_scoped(
        state.path(),
        "base",
        vec![erc20::Erc20AllowlistEntry {
            token_address: token.clone(),
            recipient: recipient.clone(),
        }],
        Some(safe),
    )
    .unwrap();
    gas::save_scoped(
        state.path(),
        "base",
        gas::defaults("base").unwrap(),
        Some(safe),
    )
    .unwrap();
    let plan = SetupPlan {
        package_ids: vec![ERC20.into(), GAS.into()],
        proposal_transport: super::super::setup_plan::ProposalTransport::OwnerExport,
    };
    let doc = CaliberDoc {
        chain_id: 8453,
        caliber_address: safe.to_checksum(None),
        positions: vec![
            position(
                ERC20,
                "transfer",
                &[("asset_address", &token), ("to", &recipient)],
            ),
            position(
                GAS,
                "gas-top-up",
                &[
                    ("to", "${config.operator_address}"),
                    ("amount", "500000000000000"),
                ],
            ),
            position(
                GAS,
                "gas-top-up",
                &[
                    ("to", "${config.guardian_address}"),
                    ("amount", "250000000000000"),
                ],
            ),
        ],
        package_config: Default::default(),
    };
    let check = |doc: &CaliberDoc| {
        validate(
            state.path(),
            "base",
            &plan,
            doc,
            safe,
            Some(op),
            Some(guardian),
        )
    };
    check(&doc).unwrap();
    let mut missing = doc.clone();
    missing.positions.pop();
    assert!(check(&missing).is_err());
    let mut changed = doc.clone();
    changed.positions[1]
        .vars
        .insert("amount".into(), "1".into());
    assert!(check(&changed).unwrap_err().contains("saved Gas Top Up"));
    let mut duplicate = doc.clone();
    duplicate.positions.push(doc.positions[0].clone());
    assert!(
        check(&duplicate)
            .unwrap_err()
            .contains("saved Token Transfers")
    );
    gas::skip_scoped(state.path(), "base", Some(safe)).unwrap();
    assert!(
        check(&doc).is_err(),
        "a skipped selected package never rides"
    );
}
