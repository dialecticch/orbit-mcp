//! A bridge recipient may not be one of Orbit's own wallets; removing one always may.
use super::*;
use crate::setup::requirements::tests_support::{demo_settings, offline_pipeline_ctx};

fn edit(recipient: Address, allowed: bool) -> Edit {
    Edit::SetBridgeRecipient {
        destination_chain_id: "8453".into(),
        recipient,
        allowed,
    }
}

#[tokio::test]
async fn an_own_wallet_is_refused_as_a_bridge_recipient() {
    let dir = tempfile::tempdir().unwrap();
    let mut settings = demo_settings(false);
    settings.state_dir = Some(dir.path().to_path_buf());
    let guardian = settings.machines["demo"].guardian_address.unwrap();
    let mut ctx = offline_pipeline_ctx(&settings).await;
    ctx.settings = settings;
    let operator = Address::repeat_byte(0x44);
    ctx.operator = Some(operator);
    for (own, why) in [
        (guardian, crate::held_addresses::REFUSED_ROLE),
        (operator, crate::held_addresses::REFUSED),
    ] {
        assert_eq!(
            refuse_held_bridge_recipient(&ctx, &edit(own, true)),
            Err(why.into())
        );
        // Removing one from the allow-list is always allowed.
        assert_eq!(
            refuse_held_bridge_recipient(&ctx, &edit(own, false)),
            Ok(())
        );
    }
    assert_eq!(
        refuse_held_bridge_recipient(&ctx, &edit(Address::repeat_byte(0x55), true)),
        Ok(())
    );
    // An unreadable wallet list refuses (fail closed).
    std::fs::create_dir_all(dir.path().join("keystore")).unwrap();
    std::fs::write(dir.path().join("keystore").join("operator.json"), "{}").unwrap();
    assert_eq!(
        refuse_held_bridge_recipient(&ctx, &edit(Address::repeat_byte(0x55), true)),
        Err(crate::held_addresses::UNREADABLE.into())
    );
}
