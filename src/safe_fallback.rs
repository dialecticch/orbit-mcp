//! The Safe's fallback handler: Safe-level health, not protocol code. A Safe whose FallbackManager
//! slot is empty cannot receive ERC-721/1155 transfers (`onERC721Received`), so it cannot receive
//! a receipt token minted to it. Orbit-created Safes set CompatibilityFallbackHandler 1.4.1
//! (`onboard::deploy::SAFE_FALLBACK_HANDLER`).
//!
//! Advisory only: a missing handler is reported with its fix but never counts against `ready`,
//! setup completeness or onboarding, and nothing is refused because of it. Any non-zero handler
//! counts as set; the exit request's own simulation stays the final check.

use alloy::primitives::{Address, B256, U256, b256};
use alloy::providers::Provider;

/// `keccak256("fallback_manager.handler.address")` — Safe's FallbackManager slot.
pub const FALLBACK_HANDLER_SLOT: B256 =
    b256!("6c9a6c4a39284e37ed1cf53d337577d14212a4870fb976a4366c693b939918d5");

/// The user-facing words when the slot is empty: no contract names, addresses or token standards.
pub const MISSING_FOR_THE_USER: &str = "This Safe can't receive the receipt that some \
     withdrawals hand back, so it couldn't ask for its money back from those positions. You \
     can fix this with one Safe update, which Orbit can prepare for you.";

/// The technical account of the same fact, for a `detail` field.
pub const MISSING_DETAIL: &str = "The Safe has no fallback handler (its FallbackManager slot \
     is empty), so it cannot accept ERC-721/1155 transfers (onERC721Received): an exit request \
     that mints a receipt token to the Safe reverts. Deposits are unaffected. Fix: the Safe calls \
     setFallbackHandler on itself with CompatibilityFallbackHandler 1.4.1.";

pub fn handler_from_word(word: U256) -> Address {
    Address::from_word(B256::from(word.to_be_bytes::<32>()))
}

/// The Safe's current fallback handler (`Address::ZERO` = none).
pub async fn fallback_handler<P: Provider>(provider: &P, safe: Address) -> Result<Address, String> {
    let word = provider
        .get_storage_at(safe, U256::from_be_bytes(FALLBACK_HANDLER_SLOT.0))
        .await
        .map_err(|e| e.to_string())?;
    Ok(handler_from_word(word))
}

/// The plain warning for a handler that was READ and is empty; `None` when a
/// handler is set or the slot could not be read (verify_setup reports that).
/// Whether the warning applies at all (a deposit into a declared position) is
/// the caller's decision: `pipeline::exit_receipt_warning`.
pub fn receipt_warning(handler: Option<Address>) -> Option<serde_json::Value> {
    (handler == Some(Address::ZERO)).then(|| {
        serde_json::json!({
            "fallback_handler_set": false,
            "warning": MISSING_FOR_THE_USER,
            "detail": MISSING_DETAIL,
        })
    })
}

/// `get_onboarding_status`'s `safe_health` block: [`receipt_warning`] plus
/// where the fix is. Only for a configured Safe, and silent when the handler
/// is set or the slot could not be read (`verify_setup`'s
/// `safe_fallback_handler` line carries that case).
pub async fn status_health<P: Provider>(provider: &P, safe: Address) -> Option<serde_json::Value> {
    if safe == Address::ZERO {
        return None;
    }
    let mut health = receipt_warning(fallback_handler(provider, safe).await.ok())?;
    health["next"] = serde_json::json!(
        "generate_onboarding_batch includes setFallbackHandler for you to sign \
         (verify_setup line `safe_fallback_handler`); advisory: it does not change readiness or \
         completion"
    );
    Some(health)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy::providers::{Provider, ProviderBuilder, mock::Asserter};

    #[test]
    fn the_slot_is_safes_fallback_manager_slot() {
        assert_eq!(
            FALLBACK_HANDLER_SLOT,
            alloy::primitives::keccak256("fallback_manager.handler.address")
        );
    }

    #[test]
    fn a_handler_word_decodes_to_its_address() {
        let h: Address = "0xfd0732Dc9E303f09fCEf3a7388Ad10A83459Ec99"
            .parse()
            .unwrap();
        assert_eq!(
            handler_from_word(U256::from_be_slice(h.into_word().as_slice())),
            h
        );
        assert_eq!(handler_from_word(U256::ZERO), Address::ZERO);
    }

    #[test]
    fn the_warning_is_plain_and_only_for_a_missing_handler_on_a_declared_exit() {
        // "Only on a declared exit" is the caller's gate, tested at
        // `pipeline::tests::a_deposit_into_a_declared_position_warns_…`.
        assert!(crate::onboard::owner_words::jargon(MISSING_FOR_THE_USER, &[]).is_empty());
        let w = receipt_warning(Some(Address::ZERO)).unwrap();
        assert_eq!(w["warning"], MISSING_FOR_THE_USER);
        assert!(
            receipt_warning(Some(Address::repeat_byte(1))).is_none(),
            "a handler is set"
        );
        assert!(
            receipt_warning(None).is_none(),
            "could not read: say nothing here; verify_setup reports it"
        );
    }

    /// The user-facing words carry no contract jargon; the technical account lives in `detail`.
    #[test]
    fn the_owner_words_carry_no_contract_jargon_and_the_detail_does() {
        for word in [
            "ERC",
            "721",
            "1155",
            "fallback",
            "handler",
            "0x",
            "setFallbackHandler",
        ] {
            assert!(
                !MISSING_FOR_THE_USER.contains(word),
                "`{word}` in the owner's words: {MISSING_FOR_THE_USER}"
            );
        }
        let w = receipt_warning(Some(Address::ZERO)).unwrap();
        assert_eq!(w["detail"], MISSING_DETAIL);
        assert!(MISSING_DETAIL.contains("fallback handler"));
    }

    fn word(a: Address) -> U256 {
        U256::from_be_slice(a.into_word().as_slice())
    }

    /// The `get_onboarding_status` `safe_health` block: present only when the slot was read and is empty.
    #[tokio::test]
    async fn status_health_speaks_only_for_a_read_empty_slot() {
        let safe = Address::repeat_byte(0x5a);

        let a = Asserter::new();
        a.push_success(&word(Address::ZERO));
        let p = ProviderBuilder::new().connect_mocked_client(a).erased();
        let h = status_health(&p, safe)
            .await
            .expect("an empty slot is reported");
        assert_eq!(h["fallback_handler_set"], false);
        assert_eq!(h["warning"], MISSING_FOR_THE_USER);
        assert_eq!(h["detail"], MISSING_DETAIL);
        assert!(
            h["next"]
                .as_str()
                .unwrap()
                .contains("safe_fallback_handler")
        );

        let a = Asserter::new();
        a.push_success(&word(crate::onboard::deploy::SAFE_FALLBACK_HANDLER));
        let p = ProviderBuilder::new().connect_mocked_client(a).erased();
        assert!(status_health(&p, safe).await.is_none(), "a handler is set");

        let a = Asserter::new();
        a.push_failure_msg("unreachable");
        let p = ProviderBuilder::new().connect_mocked_client(a).erased();
        assert!(
            status_health(&p, safe).await.is_none(),
            "unreadable: silent here; verify_setup reports it"
        );

        // A placeholder Safe has no slot to read: no RPC is made, and zero is never read as "missing".
        let p = ProviderBuilder::new()
            .connect_mocked_client(Asserter::new())
            .erased();
        assert!(status_health(&p, Address::ZERO).await.is_none());
    }
}
