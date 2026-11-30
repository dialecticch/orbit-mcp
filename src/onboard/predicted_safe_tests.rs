//! The predicted Safe address, owned by the owner's wallets from creation.
use super::*;

fn seed2() -> super::super::deploy::SafeSeed {
    super::super::deploy::SafeSeed::new(
        vec![Address::repeat_byte(1), Address::repeat_byte(2)],
        2,
        Address::repeat_byte(9),
    )
    .unwrap()
}

/// The card names the wallets and the threshold it belongs to.
#[test]
fn the_block_carries_the_address_and_whose_it_is() {
    let a = Address::repeat_byte(0x42);
    let seed = seed2();
    let v = block("base", Ok((a, false)), Some(&seed), true);
    assert_eq!(v["address"], serde_json::json!(a));
    assert_eq!(v["deployed"], false);
    assert_eq!(v["owned_by"], OWNED_BY_YOUR_WALLETS);
    assert_eq!(v["owners"], serde_json::json!(seed.owners));
    assert_eq!(v["threshold"], 2);
    assert!(!OWNED_BY_YOUR_WALLETS.contains("co-owner"));
    let v = block(
        "base",
        Err("the Safe factory couldn't be read".into()),
        Some(&seed),
        true,
    );
    assert!(
        v.get("address").is_none(),
        "never an address it couldn't compute"
    );
    assert!(v["unavailable"].is_string());
}

/// No address for money until Orbit can create the Safe.
#[test]
fn no_address_until_orbit_can_create_the_safe() {
    let a = Address::repeat_byte(0x42);
    let v = block("base", Ok((a, false)), Some(&seed2()), false);
    assert!(v.get("address").is_none());
    assert_eq!(v["note"], AFTER_FEES);
    // A Safe already created is shown whatever the gate says.
    assert_eq!(
        block("base", Ok((a, true)), Some(&seed2()), false)["address"],
        serde_json::json!(a)
    );
    let funding = |balance: &str, fee: serde_json::Value| serde_json::json!({"balance_wei": balance, "components": [{"name": "next_safe_deployment_fee", "amount_wei": fee}]});
    assert!(can_deploy_now(
        &funding("100", serde_json::json!("60")),
        true
    ));
    assert!(
        !can_deploy_now(&funding("10", serde_json::json!("60")), true),
        "agent short of the fee"
    );
    assert!(
        !can_deploy_now(&funding("100", serde_json::Value::Null), true),
        "fee unpriced"
    );
    assert!(
        !can_deploy_now(&funding("100", serde_json::json!("60")), false),
        "free deployment off"
    );
}

/// Every address shown for money is remembered, once, with the wallets it belongs to; an unreadable
/// record is an error, never "none".
#[test]
fn shown_addresses_are_remembered_for_good() {
    let dir = tempfile::tempdir().unwrap();
    let (a1, a2) = (Address::repeat_byte(0x41), Address::repeat_byte(0x42));
    let seed = seed2();
    remember_shown(dir.path(), "base", a1, &seed, 1).unwrap();
    remember_shown(dir.path(), "base", a1, &seed, 2).unwrap();
    let other = super::super::deploy::SafeSeed::new(
        vec![Address::repeat_byte(3)],
        1,
        Address::repeat_byte(9),
    )
    .unwrap();
    remember_shown(dir.path(), "base", a2, &other, 3).unwrap();
    let all = shown(dir.path()).unwrap();
    assert_eq!(all.len(), 2);
    assert!(all[0].is_for(&seed) && !all[0].is_for(&other));
    assert_eq!(all[0].first_shown_unix, 1);
    std::fs::write(dir.path().join("predicted-safes.json"), b"broken").unwrap();
    assert!(shown(dir.path()).is_err());
}

#[test]
fn an_existing_safe_counts_only_when_owned_exactly_as_recorded() {
    let (a, b) = (Address::repeat_byte(1), Address::repeat_byte(2));
    let seed = super::super::deploy::SafeSeed::new(vec![a, b], 2, Address::repeat_byte(9)).unwrap();
    let two = alloy::primitives::U256::from(2u64);
    assert!(owners_match(&[b, a], two, &seed), "Safe's own order");
    assert!(!owners_match(&[a], two, &seed));
    assert!(!owners_match(
        &[a, b],
        alloy::primitives::U256::from(1u64),
        &seed
    ));
    assert!(!owners_match(&[a, b, Address::repeat_byte(9)], two, &seed));
}

/// One producer: the status, the chain check and the deploy all predict
/// through the seed and the pinned factory.
#[test]
fn the_prediction_is_the_deploy_steps_own() {
    const SRC: &str = include_str!("predicted_safe.rs");
    let prod = SRC.split("#[cfg(test)]").next().unwrap();
    assert!(prod.contains("seed.predict_pinned(&code)"));
    assert!(include_str!("quick_setup.rs").contains("seed.predict_pinned(&creation_code)"));
    let deploy = include_str!("executor.rs");
    assert!(deploy.contains("seed.predict_pinned(&creation_code)?"));
    assert!(deploy.contains("seed.creation(&creation_code)"));
    assert!(include_str!("funding.rs").contains("seed.creation(&code)"));
}

fn mocked(answers: &[&str]) -> impl alloy::providers::Provider {
    let a = alloy::providers::mock::Asserter::new();
    for answer in answers {
        a.push_success(answer);
    }
    alloy::providers::ProviderBuilder::new().connect_mocked_client(a)
}

/// The wallets lock as soon as money may be at the Safe's address: a
/// contract there, any ETH, or any USDC; an empty address doesn't lock.
#[tokio::test]
async fn money_at_the_address_locks_the_wallets() {
    let safe = Address::repeat_byte(0x42);
    let zero_word = format!("0x{:064x}", 0);
    let one_word = format!("0x{:064x}", 1);
    // Empty: no code, no ETH, no USDC.
    assert_eq!(
        money_may_be_there(&mocked(&["0x2105", "0x", "0x0", &zero_word]), 8453, safe).await,
        Ok(false)
    );
    // Some USDC.
    assert_eq!(
        money_may_be_there(&mocked(&["0x2105", "0x", "0x0", &one_word]), 8453, safe).await,
        Ok(true)
    );
    // Some ETH (USDC not even asked).
    assert_eq!(
        money_may_be_there(&mocked(&["0x2105", "0x", "0x1"]), 8453, safe).await,
        Ok(true)
    );
    // Another network answering is never read as empty.
    assert!(
        money_may_be_there(&mocked(&["0x1"]), 8453, safe)
            .await
            .is_err()
    );
    // A contract already there.
    assert_eq!(
        money_may_be_there(&mocked(&["0x2105", "0x6080"]), 8453, safe).await,
        Ok(true)
    );
}

/// Unreadable is never "empty": the caller refuses the change.
#[tokio::test]
async fn an_unreadable_address_is_never_empty() {
    let a = alloy::providers::mock::Asserter::new();
    a.push_failure_msg("down");
    let p = alloy::providers::ProviderBuilder::new().connect_mocked_client(a);
    assert!(
        money_may_be_there(&p, 8453, Address::repeat_byte(0x42))
            .await
            .is_err()
    );
    assert!(!WALLETS_LOCKED_BY_FUNDS.contains("co-owner"));
    assert!(WALLETS_LOCKED_BY_FUNDS.contains("Nothing was changed."));
}

/// The lock sits in the tool that records the wallets, after the existing
/// handover lock, and refuses when the check can't be made.
#[test]
fn the_lock_guards_recording_the_wallets() {
    const SRC: &str = include_str!("../tools/onboard_tools.rs");
    let at = SRC.find("money_may_be_there(").expect("the lock is wired");
    let pin = SRC
        .find("inputs_change_refusal(")
        .expect("the handover lock");
    assert!(pin < at);
    assert!(SRC[at..at + 2000].contains("WALLETS_UNCHECKED"));
}

/// The runner refuses when the recorded inputs (which decide the Safe's address) can't be read,
/// never proceeding on this run's own.
#[test]
fn the_runner_refuses_unreadable_recorded_inputs() {
    const SRC: &str = include_str!("runner.rs");
    let prod = SRC.split("#[cfg(test)]").next().unwrap();
    let at = prod
        .find("let differs = match &recorded_inputs {")
        .expect("the check");
    let arm = &prod[at..at + 300];
    assert!(arm.contains("Err(_) => true"), "{arm}");
    assert!(prod.contains("couldn't be read ({e}), and the Safe's"));
}

/// An address that couldn't be recorded is never shown; the "appears once fees have arrived" line
/// is shown instead.
#[test]
fn an_unrecorded_address_is_not_shown() {
    let seed = seed2();
    let address: Address = "0x00000000000000000000000000000000000000a1"
        .parse()
        .unwrap();
    let shown = block("base", Ok((address, false)), Some(&seed), true);
    let kept = keep_if_recorded("base", shown.clone(), true);
    assert_eq!(kept, shown);
    let withheld = keep_if_recorded("base", shown, false);
    assert!(withheld.get("address").is_none(), "{withheld}");
    assert_eq!(withheld["waiting_for_fees"], true);
    assert_eq!(withheld["note"], AFTER_FEES);
    // A block without an address passes through unchanged.
    let unavailable = block("base", Err("no".into()), Some(&seed), true);
    assert_eq!(
        keep_if_recorded("base", unavailable.clone(), false),
        unavailable
    );
}

/// The status read shows the address only through the recorded check.
#[test]
fn the_status_read_shows_only_recorded_addresses() {
    const SRC: &str = include_str!("../tools/onboard_tools.rs");
    let at = SRC.find("remember_shown(").expect("wired");
    let tail = &SRC[at..at + 900];
    assert!(tail.contains(".is_ok()"), "{tail}");
    assert!(tail.contains("keep_if_recorded("), "{tail}");
    assert!(!SRC.contains("let _ = crate::onboard::predicted_safe::remember_shown("));
}
