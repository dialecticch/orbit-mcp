use super::*;

#[test]
fn a_waiting_plan_asks_after_one_two_and_then_every_five_minutes() {
    let d = B256::repeat_byte(0xa1);
    assert_eq!(
        held(d, 1_000, 0),
        None,
        "nothing is held before a first answer"
    );
    assert_eq!(relay_above(d, "gas_route:hyperevm", 1_000), 1_060);
    assert_eq!(held(d, 1_059, 0), Some(1_060));
    assert_eq!(held(d, 1_060, 0), None);
    assert_eq!(relay_above(d, "gas_route:mainnet", 1_060), 1_180);
    assert_eq!(relay_above(d, "gas_route:hyperevm", 1_180), 1_480);
    assert_eq!(relay_above(d, "gas_route:mainnet", 1_480), 1_780);
    relay_fits(d);
    assert_eq!(held(d, 1_481, 0), None);
    assert_eq!(relay_above(d, "gas_route:hyperevm", 2_000), 2_060);
}

#[test]
fn relays_own_longer_wait_applies_and_a_clock_set_back_does_not_lengthen_it() {
    let d = B256::repeat_byte(0xa2);
    assert_eq!(held(d, 1_000, 90), None, "only a waiting plan is held");
    relay_above(d, "gas_route:hyperevm", 1_000);
    assert_eq!(held(d, 1_010, 20), Some(1_060));
    assert_eq!(held(d, 1_010, 90), Some(1_100));
    assert_eq!(held(d, 0, 0), Some(300));
}

/// Only the gas routes change places: protection and every other line stay where they were.
#[test]
fn the_route_relay_priced_above_the_plan_goes_last_among_the_routes() {
    let d = B256::repeat_byte(0xa3);
    let line = |kind: Kind, id: &str| Line {
        id: id.into(),
        kind,
        chain: "hyperevm".into(),
        chain_id: 999,
        from_chain: "base".into(),
        recipient: None,
        endpoint: None,
        safe_address: None,
        amount_cap: alloy::primitives::U256::ZERO,
        deliver_cap: None,
        fee_cap: alloy::primitives::U256::ZERO,
        reserve_kept: alloy::primitives::U256::ZERO,
        gas_ceiling: None,
        relay_fee_cap: None,
        top_up: None,
    };
    let lines = [
        line(Kind::Guardian, "guard:a"),
        line(Kind::GasRoute, "gas:a"),
        line(Kind::Guardian, "guard:b"),
        line(Kind::GasRoute, "gas:b"),
        line(Kind::GasRoute, "gas:c"),
        line(Kind::Guardian, "guard:c"),
    ];
    let usual = ["guard:a", "gas:a", "guard:b", "gas:b", "gas:c", "guard:c"];
    assert_eq!(order(d, &lines), usual);
    relay_above(d, "gas:a", 0);
    assert_eq!(
        order(d, &lines),
        ["guard:a", "gas:b", "guard:b", "gas:c", "gas:a", "guard:c"]
    );
    relay_above(d, "gas:c", 0);
    assert_eq!(order(d, &lines), usual, "already last");
    relay_fits(d);
    assert_eq!(order(d, &lines), usual);
}

/// Every network that waits is named, and which of them was seen above the plan.
#[test]
fn a_run_remembers_who_waits_and_whose_cost_is_above() {
    let d = B256::repeat_byte(0xa4);
    let of = |v: &[(&str, bool)]| {
        v.iter()
            .map(|(c, a)| ((*c).to_owned(), *a))
            .collect::<Vec<_>>()
    };
    note_run(d, of(&[("hyperevm", true), ("mainnet", false)]));
    note_run(d, of(&[("hyperevm", false), ("mainnet", false)]));
    {
        let all = waits();
        assert_eq!(all[&d].chains, ["hyperevm", "mainnet"]);
        assert_eq!(all[&d].above, ["hyperevm"]);
    }
    note_run(d, of(&[("mainnet", false)]));
    assert!(waits()[&d].above.is_empty(), "HyperEVM no longer waits");
    note_run(d, vec![]);
    assert!(!waiting(d));
}

/// A new plan made while fees are unusually high recommends waiting beside its amounts, and can
/// be approved all the same. An expired or stopped plan says nothing of a wait.
#[test]
fn a_new_plan_recommends_waiting_and_only_an_approved_one_waits() {
    use crate::onboard::funding_plan as fp;
    let me = alloy::primitives::Address::repeat_byte(7);
    let line = fp::Line {
        id: "gas_route:hyperevm".into(),
        kind: Kind::GasRoute,
        chain: "hyperevm".into(),
        chain_id: 999,
        from_chain: "base".into(),
        recipient: Some(me),
        endpoint: None,
        safe_address: Some(me),
        amount_cap: alloy::primitives::U256::from(5u8),
        deliver_cap: Some(alloy::primitives::U256::from(5u8)),
        fee_cap: alloy::primitives::U256::from(5u8),
        reserve_kept: alloy::primitives::U256::ZERO,
        gas_ceiling: None,
        relay_fee_cap: None,
        top_up: None,
    };
    let at = 1_800_000_000;
    let mut r = Record::new(fp::Terms::new(me, vec![line], at)).unwrap();
    let shown = |r: &Record, now| {
        let mut out = fp::public(r, now);
        describe(&mut out, r, now);
        out
    };
    note_advice(
        r.digest,
        vec![crate::tools::operator_funding::high_fees_advice(
            "hyperevm", false,
        )],
    );
    let new = shown(&r, at);
    assert!(
        new["note"].as_str().unwrap().contains("recommends waiting"),
        "{new}"
    );
    assert!(!new["note"].as_str().unwrap().contains("gwei"), "{new}");
    assert_eq!(
        new["status"], "awaiting_approval",
        "approving goes on: {new}"
    );

    r.approve(r.digest, at, &[1; 32]).unwrap();
    assert!(shown(&r, at)["waiting_for_lower_fees"].is_null());
    note_run(r.digest, vec![("hyperevm".into(), true)]);
    let waits = shown(&r, at);
    let sentence = waits["waiting_for_lower_fees"]["sentence"]
        .as_str()
        .unwrap();
    assert!(sentence.contains(&time(r.terms.expires_at)), "{sentence}");
    // Nothing in Orbit runs the plan by itself, so the person hears what keeps it going.
    assert!(
        sentence.contains("Keep Home open on your Orbit page, or ask your agent to check again later. It goes on once costs are lower."),
        "{sentence}"
    );
    let late = shown(&r, r.terms.expires_at);
    assert_eq!(late["status"], "expired");
    assert!(late["waiting_for_lower_fees"].is_null(), "{late}");
}
