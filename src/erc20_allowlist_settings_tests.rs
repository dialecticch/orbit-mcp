//! Token Transfers destinations bound into the batch.
use super::*;
use crate::settings_consent::{
    AdoptContext, AdoptOutcome, Approval, Entry, How, Kind, RowStatus, RowsContext, read_ledger,
};
use alloy::primitives::B256;

fn safe() -> Address {
    Address::repeat_byte(0x5a)
}
fn pair(token: &str, recipient: u8) -> Erc20AllowlistEntry {
    Erc20AllowlistEntry {
        token_address: token.parse::<Address>().unwrap().to_checksum(None),
        recipient: Address::from([recipient; 20]).to_checksum(None),
    }
}
const USDC: &str = "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913";
const OTHER: &str = "0x1111111111111111111111111111111111111111";
fn entry(bound: &ConfirmedErc20Allowlist) -> Entry {
    Entry {
        kind: Kind::TokenTransfers,
        chain: "base".into(),
        chain_id: 8453,
        safe: safe(),
        revision: bound.revision.clone(),
        approval: Approval::WithThisBatch,
        values: serde_json::to_value(bound).unwrap(),
        position_ids: vec![],
        removed_position_ids: vec![],
        leaf_digest: B256::ZERO,
    }
}
fn ctx() -> AdoptContext {
    AdoptContext {
        how: How::SignedBatch,
        safe_tx_hash: None,
        root: B256::repeat_byte(2),
        at: 1,
    }
}

#[test]
fn the_bound_list_equals_what_a_chat_confirmation_records() {
    let dir = tempfile::tempdir().unwrap();
    let draft = save_scoped(dir.path(), "base", vec![pair(USDC, 2)], Some(safe())).unwrap();
    let (bound, approval) = bind_for_batch(&draft, "base").unwrap();
    assert_eq!(approval, Approval::WithThisBatch);
    let confirmed = confirm_scoped(dir.path(), "base", &draft.revision, Some(safe())).unwrap();
    assert_eq!(confirmed.confirmed.as_ref(), Some(&bound));
    assert_eq!(
        bind_for_batch(&confirmed, "base").unwrap().1,
        Approval::ConfirmedEarlier
    );
    assert!(bind_for_batch(&draft, "eth").is_err());
    let skipped = skip_scoped(dir.path(), "base", Some(safe())).unwrap();
    assert!(bind_for_batch(&skipped, "base").is_err());
}

#[test]
fn adoption_is_idempotent_and_never_overwrites_a_newer_list() {
    let dir = tempfile::tempdir().unwrap();
    let draft = save_scoped(dir.path(), "base", vec![pair(USDC, 2)], Some(safe())).unwrap();
    let (bound, _) = bind_for_batch(&draft, "base").unwrap();
    assert_eq!(
        adopt_scoped(dir.path(), &entry(&bound), &ctx()).unwrap(),
        AdoptOutcome::Adopted
    );
    require_confirmed(
        &load_scoped(dir.path(), "base", Some(safe())).unwrap(),
        "base",
    )
    .unwrap();
    assert_eq!(
        adopt_scoped(dir.path(), &entry(&bound), &ctx()).unwrap(),
        AdoptOutcome::AlreadyAdopted
    );
    let newer = save_scoped(dir.path(), "base", vec![pair(USDC, 3)], Some(safe())).unwrap();
    assert_eq!(
        adopt_scoped(dir.path(), &entry(&bound), &ctx()).unwrap(),
        AdoptOutcome::DraftChanged
    );
    assert_eq!(
        load_scoped(dir.path(), "base", Some(safe())).unwrap(),
        newer
    );
    let row = read_ledger(dir.path(), safe(), Kind::TokenTransfers, "base")
        .unwrap()
        .unwrap();
    assert!(row.draft_moved_on && row.revision == bound.revision);
}

#[test]
fn rows_name_known_tokens_and_say_the_amount_is_the_agents_choice() {
    let position = |token: &str, to: u8| CaliberPosition {
        position_id: format!("{token}{to}"),
        group_id: "0".into(),
        description: String::new(),
        instruction_key: "transfer".into(),
        vars: [
            ("asset_address".into(), token.into()),
            ("to".into(), Address::from([to; 20]).to_checksum(None)),
        ]
        .into(),
        position_tokens: vec![],
        tags: vec![],
        source: SOURCE.into(),
        also_from: Vec::new(),
    };
    let ctx = RowsContext {
        chain: "base".into(),
        chain_id: 8453,
        ..Default::default()
    };
    let to = |n: u8| Address::from([n; 20]).to_checksum(None);
    let other = OTHER.parse::<Address>().unwrap().to_checksum(None);
    let section = rows(
        &[position(USDC, 2), position(OTHER, 4)],
        &[position(USDC, 2), position(OTHER, 3)],
        &ctx,
    );
    assert_eq!(section.title, "Token transfers on Base");
    let got: Vec<_> = section
        .rows
        .iter()
        .map(|r| (r.text.clone(), r.status))
        .collect();
    assert_eq!(
        got,
        vec![
            (
                format!(
                    "Your agent can send USDC ({USDC}) to {}, any amount each time.",
                    to(2)
                ),
                RowStatus::Kept
            ),
            (
                format!(
                    "Your agent can send the token {other} to {}, any amount each time.",
                    to(3)
                ),
                RowStatus::Added
            ),
            (
                format!(
                    "Your agent can no longer send the token {other} to {}.",
                    to(4)
                ),
                RowStatus::Removed
            ),
        ]
    );
    assert_eq!(
        section.note.as_deref(),
        Some("Your agent chooses each amount. This setting has no total limit.")
    );
    let gone = rows(&[position(USDC, 2)], &[], &ctx);
    // An empty list says so, then names what goes.
    assert_eq!(
        gone.rows[0].text,
        "None. Your agent can't send tokens from your Safe with this setting."
    );
    assert_eq!(
        gone.rows[1].text,
        format!("Your agent can no longer send USDC to {}.", to(2))
    );
}
