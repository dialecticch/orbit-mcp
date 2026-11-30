//! Presence of a directly held receipt token, proven by the accounting program.
//! Extra steps (including queued-claim accounting) refuse this narrow decoder.
use super::{HoldingEvidence, PositionEntry, humanize_u256};
use crate::{
    chain::{RootProvider, module::IERC20},
    instructions::{Action, ActionKind, InstructionLibrary},
};
use alloy::primitives::{Address, U128, U256, keccak256};
use futures::{StreamExt, stream};

#[derive(Clone)]
enum Slot {
    Unknown,
    Word(Vec<u8>),
    Balance,
    Assets,
}
fn decode(action: &Action, subject: Address) -> Option<Address> {
    let i = &action.instruction;
    if action.kind != ActionKind::Accounting
        || i.instruction_type != transpiler::types::InstructionType::Accounting
        || !action.params.is_empty()
        || !i.inputs_slots.is_empty()
        || !(1..=2).contains(&i.commands.len())
    {
        return None;
    }
    let mut slots: Vec<_> = i
        .state
        .iter()
        .enumerate()
        .map(|(n, v)| {
            if n < 128 && !(i.bitmap & (U128::from(1u128 << 127) >> n)).is_zero() {
                Slot::Word(v.to_vec())
            } else {
                Slot::Unknown
            }
        })
        .collect();
    let mut token = None;
    for (step, cmd) in i.commands.iter().enumerate() {
        let c = cmd.as_slice();
        if c[4] != 1 || c[6] != 255 || c[7..11] != [0; 4] || c[5] >= 128 || c[11] >= 128 {
            return None;
        }
        let target = Address::from_slice(&c[12..]);
        if target.is_zero() {
            return None;
        }
        let result = if step == 0 {
            if c[..4] != keccak256("balanceOf(address)")[..4] {
                return None;
            }
            let Slot::Word(word) = slots.get(c[5] as usize)? else {
                return None;
            };
            if word.len() != 32
                || word[..12] != [0; 12]
                || Address::from_slice(&word[12..]) != subject
            {
                return None;
            }
            token = Some(target);
            Slot::Balance
        } else {
            if Some(target) != token
                || !matches!(slots.get(c[5] as usize)?, Slot::Balance)
                || !(c[..4] == keccak256("previewRedeem(uint256)")[..4]
                    || c[..4] == keccak256("convertToAssets(uint256)")[..4])
            {
                return None;
            }
            Slot::Assets
        };
        *slots.get_mut(c[11] as usize)? = result;
    }
    if !matches!(slots.first()?, Slot::Balance | Slot::Assets) {
        return None;
    }
    let Slot::Word(max) = slots.get(1)? else {
        return None;
    };
    if max.len() != 32 || U256::from_be_slice(max) != U256::MAX {
        return None;
    }
    token
}

pub(super) async fn annotate(
    entries: &mut [PositionEntry],
    lib: &InstructionLibrary,
    provider: &RootProvider,
    subject: Address,
    block: u64,
    root_matches: bool,
    warnings: &mut Vec<String>,
) {
    if !root_matches {
        return;
    }
    let candidates: Vec<_> = entries
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| {
            if entry.last_accounted_block != block
                || !matches!(
                    entry.valuation_source.as_str(),
                    "accounting_instruction" | "unavailable"
                )
            {
                return None;
            }
            let mut actions = lib.iter().filter(|a| {
                a.kind == ActionKind::Accounting
                    && a.instruction.position_id.to_string() == entry.position_id
            });
            let action = actions.next()?;
            if actions.next().is_some() {
                return None;
            }
            decode(action, subject).map(|token| (index, token))
        })
        .collect();
    let reads: Vec<_> = stream::iter(candidates.into_iter().map(|(index, token)| async move {
        let contract = IERC20::new(token, provider);
        let balance_call = contract.balanceOf(subject).block(block.into());
        let decimals_call = contract.decimals().block(block.into());
        let symbol_call = contract.symbol().block(block.into());
        let (balance, decimals, symbol) = tokio::join!(
            balance_call.call(),
            decimals_call.call(),
            symbol_call.call()
        );
        (index, token, balance.ok(), decimals.ok(), symbol.ok())
    }))
    .buffer_unordered(8)
    .collect()
    .await;
    for (index, token, balance, decimals, symbol) in reads {
        let entry = &mut entries[index];
        if let Some(balance) = balance {
            entry.display.holding_evidence = Some(HoldingEvidence::observed(
                !balance.is_zero(),
                "accounting_receipt_balance",
                block,
            ));
            if let Some(decimals) = decimals {
                entry.display.quantity = Some(humanize_u256(balance, decimals));
                entry.display.quantity_unit = Some(symbol.unwrap_or_else(|| format!("{token:?}")));
            }
        } else {
            warnings.push(format!(
                "Holding balance unavailable for position {} at block {block}",
                entry.position_id
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn receipt_presence_requires_exact_subject_and_complete_accounting_flow() {
        let lib = InstructionLibrary::load(&crate::settings::RootfileSource::Local(
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/mainnet-aave-20260708.toml"),
        ))
        .await
        .unwrap();
        let action = lib.get("aavev3.account.USDC").unwrap();
        let subject = "0xe599729C2EF323B5758211ee4908CF384Eb18E44"
            .parse()
            .unwrap();
        let token = decode(action, subject).unwrap();
        assert!(decode(action, Address::repeat_byte(1)).is_none());
        let mut vault = action.clone();
        vault
            .instruction
            .state
            .push(alloy::primitives::Bytes::new());
        vault.instruction.commands[0][11] = 3;
        let mut second = vault.instruction.commands[0];
        second[..4].copy_from_slice(&keccak256("previewRedeem(uint256)")[..4]);
        second[5] = 3;
        second[11] = 0;
        vault.instruction.commands.push(second);
        assert_eq!(decode(&vault, subject), Some(token));
        vault.instruction.commands.push(second);
        assert!(
            decode(&vault, subject).is_none(),
            "Additional claim/queue accounting must not collapse to receipt balance"
        );
        let mut changed = action.clone();
        changed.instruction.bitmap = U128::ZERO;
        assert!(decode(&changed, subject).is_none());
        let mut changed = action.clone();
        changed.instruction.commands[0][11] = 1;
        assert!(decode(&changed, subject).is_none());
    }
}
