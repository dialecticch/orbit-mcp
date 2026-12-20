//! The Hyperliquid route with the package step.
use super::*;
use crate::activation::store::Status;

const OP: Address = alloy::primitives::address!("1111111111111111111111111111111111111111");
const OWNER: Address = alloy::primitives::address!("0101010101010101010101010101010101010101");

fn listed(addresses: &[(Address, &str)]) -> Vec<route::Signer> {
    addresses
        .iter()
        .map(|(a, n)| route::Signer {
            address: *a,
            name: (*n).into(),
        })
        .collect()
}

fn standing() -> Standing {
    Standing {
        lapsed: vec![],
        operator: Some(OP),
        stopped: false,
        everyone: false,
        step_approved: false,
    }
}

fn step(status: Status, sent_at_ms: Option<u64>, ignored: bool) -> StepFacts {
    StepFacts {
        status,
        sent_at_ms,
        ignored_for_no_account: ignored,
    }
}

fn status(
    list: Option<&[route::Signer]>,
    facts: Option<&StepFacts>,
    now_ms: u64,
) -> (String, Vec<Value>, String) {
    let decided = decide_with(list, &[OWNER], None, now_ms, false, &standing());
    with_step(decided, facts, Some(OP), list, now_ms)
}

#[test]
fn a_sent_step_reads_like_an_executed_batch_until_hyperliquid_lists_it() {
    let none = listed(&[]);
    let sent = step(Status::Sent, Some(1_000), false);
    let (state, rows, summary) = status(Some(&none), Some(&sent), 2_000);
    assert_eq!(state, "approved_waiting");
    assert_eq!(summary, route::STEP_SENT);
    assert_eq!(rows[0]["address"], json!(OP));
    assert_eq!(rows[0]["name"], route::OPERATOR_NAME);
    assert_eq!(rows[0]["state"], "approved_waiting");
    // Not listed after the long wait: the plain sentence, nothing resent.
    let (state, _, summary) = status(Some(&none), Some(&sent), 1_000 + WAITING_LONG_MS + 1);
    assert_eq!(state, "approved_waiting");
    assert_eq!(summary, route::STEP_NOT_CONFIRMED);
    // Listed: the only source of "registered".
    let on = listed(&[(OP, route::OPERATOR_NAME)]);
    let (state, _, summary) = status(Some(&on), Some(&sent), 2_000);
    assert_eq!(state, "registered");
    assert_eq!(summary, route::STEP_ACTIVE);
    // A failed read never upgrades a sent step.
    let (state, _, _) = status(None, Some(&sent), 2_000);
    assert_eq!(state, "read_failed");
}

#[test]
fn a_waiting_or_dropped_step_says_it_waits_for_the_deposit() {
    let none = listed(&[]);
    let waiting = step(Status::WaitingForPrecondition, None, false);
    let (state, _, summary) = status(Some(&none), Some(&waiting), 0);
    assert_eq!(state, "approved_waiting");
    assert_eq!(summary, route::STEP_WAITING_DEPOSIT);
    // Sent while the account did not exist: dropped, waits again.
    let dropped = step(Status::Sent, Some(1_000), true);
    let (_, _, summary) = status(Some(&none), Some(&dropped), 2_000);
    assert_eq!(summary, route::STEP_WAITING_DEPOSIT);
    // A failed or gas-short step keeps the default answer.
    for s in [Status::Failed, Status::WaitingForGas] {
        let (state, _, _) = status(Some(&none), Some(&step(s, None, false)), 0);
        assert_eq!(state, "not_registered");
    }
    // No step: unchanged.
    let (state, _, summary) = status(Some(&none), None, 0);
    assert_eq!(state, "not_registered");
    assert!(summary.starts_with("No signer yet."));
}

#[test]
fn an_owner_wallet_listed_beside_orbit_keeps_its_own_summary() {
    let both = listed(&[(OP, route::OPERATOR_NAME), (OWNER, "dialectic-safe")]);
    let (state, _, summary) = status(Some(&both), Some(&step(Status::Sent, Some(1), false)), 2);
    assert_eq!(state, "registered");
    assert!(summary.starts_with("Registered:"), "{summary}");
}

#[test]
fn the_account_is_read_at_the_block_before_the_send_landed() {
    assert_eq!(account_check_block(101), 100);
    assert_eq!(account_check_block(0), 0);
}

#[test]
fn the_operator_name_is_reserved_and_fits_hypercore() {
    assert!(route::valid_name(route::OPERATOR_NAME));
    assert_eq!(route::OPERATOR_NAME.len(), 13);
    assert!(route::is_reserved("Safe-Operator"));
    assert!(!route::is_reserved(route::DEFAULT_NAME));
    for name in route::signer_names(route::DEFAULT_NAME, 9) {
        assert!(!route::is_reserved(&name), "{name}");
    }
}

fn names(n: &[&str]) -> Vec<String> {
    n.iter().map(|s| s.to_string()).collect()
}

/// The (agent, name) pairs a batch of CoreWriter calls approves. Not
/// `verify_route`: that refuses the zero address, which is no registration.
fn decoded(calls: &[crate::owner_tx::ValueCall]) -> Vec<route::Signer> {
    use alloy::sol_types::{SolCall, SolValue};
    calls
        .iter()
        .map(|c| {
            assert_eq!(c.to, route::CORE_WRITER);
            assert!(c.value.is_zero());
            let raw = route::sendRawActionCall::abi_decode(&c.data).unwrap().data;
            assert_eq!(&raw[..4], &route::ACTION_PREFIX);
            let (address, name) = <(Address, String)>::abi_decode_params(&raw[4..]).unwrap();
            route::Signer { address, name }
        })
        .collect()
}

/// A Safe that registered Orbit's wallet as `dialectic-safe`: the removal removes exactly
/// that name, and never touches `safe-operator`.
#[test]
fn a_0_1_2_registration_is_removed_under_its_own_name() {
    let listed = listed(&[(OP, "dialectic-safe"), (OWNER, "dialectic-safe-2")]);
    let ours = route::listed_names(&listed, OP);
    assert_eq!(ours, names(&["dialectic-safe"]));
    let calls = route::removal_calls(&ours).unwrap();
    assert_eq!(
        decoded(&calls),
        vec![route::Signer {
            address: route::REMOVED_AGENT,
            name: "dialectic-safe".into()
        }]
    );
    assert!(
        !decoded(&calls)
            .iter()
            .any(|s| s.name == route::OPERATOR_NAME),
        "a name that isn't listed is never touched"
    );
    route::verify_removal(&calls, &ours).unwrap();
    // The removal for another name set is refused.
    assert!(route::verify_removal(&calls, &names(&[route::OPERATOR_NAME])).is_err());
}

/// An operator listed under two names gets both removed, in order.
#[test]
fn every_name_listed_for_the_operator_is_removed() {
    let listed = listed(&[(OP, "dialectic-safe-2"), (OP, route::OPERATOR_NAME)]);
    let ours = route::listed_names(&listed, OP);
    let calls = route::removal_calls(&ours).unwrap();
    assert_eq!(
        decoded(&calls)
            .into_iter()
            .map(|s| (s.address, s.name))
            .collect::<Vec<_>>(),
        vec![
            (route::REMOVED_AGENT, "dialectic-safe-2".to_string()),
            (route::REMOVED_AGENT, route::OPERATOR_NAME.to_string()),
        ]
    );
    route::verify_removal(&calls, &ours).unwrap();
    // One call short, an extra call, any value, a reordering: refused.
    assert!(route::verify_removal(&calls[..1], &ours).is_err());
    let mut extra = calls.clone();
    extra.push(calls[0].clone());
    assert!(route::verify_removal(&extra, &ours).is_err());
    let mut valued = calls.clone();
    valued[1].value = U256::from(1);
    assert!(route::verify_removal(&valued, &ours).is_err());
    let reordered = vec![calls[1].clone(), calls[0].clone()];
    assert!(route::verify_removal(&reordered, &ours).is_err());
    // The owner-batch form encodes the same bytes, in the same order.
    let owner = route::removal_owner_calls(&ours).unwrap();
    for (o, c) in owner.iter().zip(&calls) {
        assert_eq!(o.to, route::CORE_WRITER);
        assert_eq!(
            crate::setup::dyn_call::encode_call(&o.sig, &o.args).unwrap(),
            c.data
        );
    }
    // The update batch must start with exactly these calls.
    let batch = json!({"transactions": calls.iter().map(|c| json!({"to": format!("{:#x}", c.to), "value": "0", "data": format!("0x{}", alloy::hex::encode(&c.data))})).chain(std::iter::once(json!({"to": "0x0000000000000000000000000000000000000001", "value": "0", "data": "0x"}))).collect::<Vec<_>>()});
    assert!(batch_starts_with_removal(&batch, &ours));
    assert!(!batch_starts_with_removal(
        &batch,
        &names(&["dialectic-safe"])
    ));
    let mut tampered = batch.clone();
    tampered["transactions"][0]["value"] = json!("1");
    assert!(!batch_starts_with_removal(&tampered, &ours));
}

#[test]
fn a_removal_never_names_nothing_or_a_name_hypercore_refuses() {
    assert!(route::removal_calls(&[]).is_err());
    assert!(
        route::removal_calls(&names(&[""])).is_err(),
        "the main agent"
    );
    assert!(route::removal_calls(&names(&["dialectic-safe", "Dialectic-Safe"])).is_err());
    assert!(route::listed_names(&listed(&[(OWNER, "dialectic-safe")]), OP).is_empty());
}

/// "Removed" only once Hyperliquid's list no longer shows Orbit's wallet; still listed after
/// execution says so plainly.
#[test]
fn removed_is_said_only_once_hyperliquid_no_longer_lists_the_operator() {
    assert_eq!(
        removal_summary("awaiting_owner_execution", true, true, false),
        None
    );
    assert_eq!(
        removal_summary("executed", true, true, true),
        Some(route::REMOVAL_STILL_LISTED)
    );
    assert_eq!(
        removal_summary("executed", true, true, false),
        Some(route::REMOVED)
    );
    assert_eq!(
        removal_summary("executed", true, false, false),
        None,
        "unread list"
    );
    assert_eq!(
        removal_summary("executed", false, true, false),
        None,
        "nothing was listed"
    );
    // Still listed after execution: the status reads stopped, not registered.
    let on = listed(&[(OP, "dialectic-safe")]);
    let stopped = Standing {
        stopped: true,
        ..standing()
    };
    let (state, _, _) = decide_with(Some(&on), &[OWNER], None, 0, false, &stopped);
    assert_eq!(state, "stopped");
    // And the prepare answer never claims "removed" before execution.
    assert!(!route::REMOVAL_PREPARED.starts_with("Orbit's signer is removed"));
    assert!(route::REMOVAL_PREPARED.starts_with("Once you approve"));
}

#[test]
fn a_removed_operator_is_never_offered_again() {
    let dir = tempfile::tempdir().unwrap();
    let on = listed(&[(OP, route::OPERATOR_NAME)]);
    route::record_seen(dir.path(), "hyper", &on, 1).unwrap();
    assert!(route::deregistered(&route::load_seen(dir.path(), "hyper"), &on).is_empty());
    route::record_removed(dir.path(), "hyper", OP, 2).unwrap();
    route::record_removed(dir.path(), "hyper", OP, 3).unwrap();
    route::record_removed(dir.path(), "hyper", OP, 1).unwrap();
    let seen = route::load_seen(dir.path(), "hyper");
    assert_eq!(seen.removed[&OP], 3, "the newest execution is kept");
    // Deregistered even while Hyperliquid still lists it.
    assert_eq!(route::deregistered(&seen, &on), vec![OP]);
}

#[test]
fn a_removal_record_round_trips_and_is_never_read_as_a_registration() {
    let dir = tempfile::tempdir().unwrap();
    let removal = route::Removal {
        machine: "hyper".into(),
        safe: Address::repeat_byte(9),
        operator: OP,
        names: vec!["dialectic-safe".into()],
        root: Some(alloy::primitives::B256::repeat_byte(3)),
        batch: None,
        created_at_ms: 1,
        agent: Some(route::REMOVED_AGENT),
    };
    route::save_removal(dir.path(), &removal).unwrap();
    assert_eq!(route::load_removal(dir.path(), "hyper"), Some(removal));
    assert_eq!(route::load_removal(dir.path(), "other"), None);
    assert!(route::load_all(dir.path(), "hyper").is_empty());
}

/// Removal is permanent for that wallet, and the words say so.
#[test]
fn the_removed_sentence_promises_no_way_back() {
    assert!(!route::REMOVED.contains("until you add it again"));
    assert!(route::REMOVED.ends_with("anymore."));
}

#[test]
fn the_owner_sentences_are_plain() {
    for s in [
        route::OPTION_B_SENTENCE,
        route::STEP_WAITING_DEPOSIT,
        route::STEP_SENT,
        route::STEP_ACTIVE,
        route::STEP_NOT_CONFIRMED,
        route::REMOVED,
        route::REMOVAL_PREPARED,
        route::REMOVAL_PREPARED_STEP_ONLY,
        route::REMOVAL_STILL_LISTED,
        route::REMOVAL_STALE,
        route::REMOVAL_REDO,
        route::DECLINED,
        route::DECLINE_NOT_APPROVED,
        route::REMOVAL_PENDING,
        route::REMOVAL_DISCARDED,
        route::REMOVAL_SET_ASIDE,
        route::REMOVAL_UNREADABLE,
        crate::perp_markets::WITH_SIGNER_CHOICE,
        crate::perp_markets::WITHOUT_SIGNER_CHOICE,
    ] {
        let lower = s.to_lowercase();
        for banned in ["co-owner", "0x", "api wallet", "corewriter"] {
            assert!(!lower.contains(banned), "{banned} in {s}");
        }
    }
}

/// A step was sent and a stale read of Hyperliquid's list shows nothing yet: a decline that only
/// dropped the step would leave the registration that lands later, so the compose is refused.
#[test]
fn a_decline_after_the_step_was_sent_waits_for_hyperliquid_to_list_it() {
    let now = 50 * WAITING_LONG_MS;
    let sent = Some(Some(now - 1_000));
    assert_eq!(
        decline_plan(vec![], sent, now),
        Err(route::STILL_BEING_ADDED)
    );
    // A send whose time isn't recorded waits too.
    assert_eq!(
        decline_plan(vec![], Some(None), now),
        Err(route::STILL_BEING_ADDED)
    );
    // Listed: the same batch removes the names.
    assert_eq!(
        decline_plan(names(&[route::OPERATOR_NAME]), sent, now),
        Ok(Some(names(&[route::OPERATOR_NAME])))
    );
    // Never sent and not listed: dropping the step is the whole change.
    assert_eq!(decline_plan(vec![], None, now), Ok(None));
}

/// Hyperliquid can drop a sent step silently. The decline waits only as long as the status calls
/// the step unconfirmed, then goes ahead; a registration that lands after all is caught by the
/// safety net (stopped, removal offered).
#[test]
fn a_decline_waits_for_a_dropped_step_only_for_a_bounded_time() {
    let now = 50 * WAITING_LONG_MS;
    assert_eq!(
        decline_plan(vec![], Some(Some(now - WAITING_LONG_MS)), now),
        Err(route::STILL_BEING_ADDED),
        "at the bound it still waits"
    );
    assert_eq!(
        decline_plan(vec![], Some(Some(now - WAITING_LONG_MS - 1)), now),
        Ok(None),
        "past it, dropping the step goes ahead"
    );
    // Listed late, after the step left the permissions: the safety net.
    assert!(declined_still_listed(true, true, false));
    // A send recorded in the future (clock skew) waits; never panics.
    assert_eq!(
        decline_plan(vec![], Some(Some(now + 5)), now),
        Err(route::STILL_BEING_ADDED)
    );
}

/// A prepared removal that never executed can be discarded, which releases the signer step it
/// held; nothing else is touched.
#[test]
fn a_prepared_removal_can_be_discarded_and_then_holds_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let removal = route::Removal {
        machine: "hyper".into(),
        safe: Address::repeat_byte(9),
        operator: OP,
        names: names(&[route::OPERATOR_NAME]),
        root: Some(alloy::primitives::B256::repeat_byte(3)),
        batch: None,
        created_at_ms: 1,
        agent: Some(route::REMOVED_AGENT),
    };
    route::save_removal(dir.path(), &removal).unwrap();
    assert!(signer_step_held(
        false,
        false,
        route::load_removal(dir.path(), "hyper").is_some()
    ));
    route::discard_removal(dir.path(), "hyper").unwrap();
    assert_eq!(route::load_removal(dir.path(), "hyper"), None);
    assert!(!signer_step_held(
        false,
        false,
        route::load_removal(dir.path(), "hyper").is_some()
    ));
    // Discarding what isn't there is fine; another Safe's record stays.
    route::discard_removal(dir.path(), "hyper").unwrap();
    let mut other = removal.clone();
    other.machine = "other".into();
    route::save_removal(dir.path(), &other).unwrap();
    route::discard_removal(dir.path(), "hyper").unwrap();
    assert_eq!(route::load_removal(dir.path(), "other"), Some(other));
}

/// The new flag is an opt-in that defaults off.
#[test]
fn discarding_a_removal_is_never_the_default() {
    let args: PrepareHyperliquidSignerArgs = serde_json::from_value(json!({
        "safe": "hyper",
        "expected_safe": format!("{:#x}", Address::repeat_byte(9)),
        "expected_chain_id": 999,
        "wallets": [format!("{OP:#x}")],
    }))
    .unwrap();
    assert!(!args.discard_prepared_removal);
}

/// The owner declines before the first deposit; while that update waits for execution the step
/// stays in the live root, but the runner, `activation_next` and the status never take it.
#[test]
fn a_decline_before_the_first_deposit_holds_the_step_while_the_update_waits() {
    assert!(signer_step_held(false, true, false), "declined");
    assert!(signer_step_held(false, false, true), "removal prepared");
    assert!(signer_step_held(true, false, false), "owner's stop");
    assert!(!signer_step_held(false, false, false));
    // After the update ran, a registration that slipped through is
    // stopped and offered for removal; with the step still live it isn't.
    assert!(declined_still_listed(true, true, false));
    assert!(!declined_still_listed(true, true, true));
    assert!(!declined_still_listed(true, false, false));
    assert!(!declined_still_listed(false, true, false));
    assert!(route::DECLINED_STILL_LISTED.contains("still lists"));
}

/// An execution recorded for an earlier removal never marks a later one as executed.
#[test]
fn a_second_removal_is_not_executed_before_it_runs() {
    let dir = tempfile::tempdir().unwrap();
    let removal = |at| route::Removal {
        machine: "hyper".into(),
        safe: Address::repeat_byte(9),
        operator: OP,
        names: names(&[route::OPERATOR_NAME]),
        root: None,
        batch: None,
        created_at_ms: at,
        agent: Some(route::REMOVED_AGENT),
    };
    route::record_removed(dir.path(), "hyper", OP, 100).unwrap();
    assert!(removal_seen_executed(dir.path(), "hyper", &removal(50)));
    assert!(!removal_seen_executed(dir.path(), "hyper", &removal(200)));
    route::record_removed(dir.path(), "hyper", OP, 250).unwrap();
    assert!(removal_seen_executed(dir.path(), "hyper", &removal(200)));
}

/// Hyperliquid removes a named API wallet when the zero address is approved under that name;
/// 0x…dEaD is an existing Hyperliquid user and is refused by HyperCore.
#[test]
fn a_removal_approves_the_zero_address_under_each_listed_name() {
    assert_eq!(route::REMOVED_AGENT, Address::ZERO);
    let ours = names(&[route::OPERATOR_NAME]);
    let calls = route::removal_calls(&ours).unwrap();
    assert_eq!(calls.len(), 1, "one call per listed name");
    // sendRawAction(bytes) over 0x01000009 ‖ abi.encode(address(0),
    // "safe-operator"): selector, offset, length 0x84, then the raw action.
    let raw = "01000009\
               0000000000000000000000000000000000000000000000000000000000000000\
               0000000000000000000000000000000000000000000000000000000000000040\
               000000000000000000000000000000000000000000000000000000000000000d\
               736166652d6f70657261746f7200000000000000000000000000000000000000";
    assert_eq!(
        alloy::hex::encode(&calls[0].data),
        format!(
            "17938e13\
             0000000000000000000000000000000000000000000000000000000000000020\
             0000000000000000000000000000000000000000000000000000000000000084\
             {raw}{}",
            "0".repeat(56)
        )
    );
    // Three listed names: three calls, each the zero address under its name.
    let three = names(&["dialectic-safe", "dialectic-safe-2", route::OPERATOR_NAME]);
    let calls = route::removal_calls(&three).unwrap();
    assert_eq!(
        decoded(&calls)
            .into_iter()
            .map(|s| (s.address, s.name))
            .collect::<Vec<_>>(),
        three
            .iter()
            .map(|n| (Address::ZERO, n.clone()))
            .collect::<Vec<_>>()
    );
    // The owner-batch form (the permissions update path) carries the same zero-address bytes.
    for (o, c) in route::removal_owner_calls(&three)
        .unwrap()
        .iter()
        .zip(&calls)
    {
        assert_eq!(
            crate::setup::dyn_call::encode_call(&o.sig, &o.args).unwrap(),
            c.data
        );
    }
}

#[test]
fn verify_removal_accepts_the_zero_address_and_refuses_dead() {
    let ours = names(&[route::OPERATOR_NAME]);
    let calls = route::removal_calls(&ours).unwrap();
    route::verify_removal(&calls, &ours).unwrap();
    // A batch approving 0x…dEaD: refused.
    use alloy::sol_types::SolCall;
    let dead = alloy::primitives::address!("000000000000000000000000000000000000dEaD");
    let rc1 = vec![crate::owner_tx::ValueCall {
        to: route::CORE_WRITER,
        value: U256::ZERO,
        data: route::sendRawActionCall {
            data: route::action_bytes(&route::Signer {
                address: dead,
                name: route::OPERATOR_NAME.into(),
            })
            .into(),
        }
        .abi_encode(),
        summary: String::new(),
    }];
    assert!(route::verify_removal(&rc1, &ours).is_err());
    // And a permissions update starting with it is not a removal.
    let batch = |calls: &[crate::owner_tx::ValueCall]| json!({"transactions": calls.iter().map(|c| json!({"to": format!("{:#x}", c.to), "value": "0", "data": format!("0x{}", alloy::hex::encode(&c.data))})).chain(std::iter::once(json!({"to": "0x0000000000000000000000000000000000000001", "value": "0", "data": "0x"}))).collect::<Vec<_>>()});
    assert!(batch_starts_with_removal(&batch(&calls), &ours));
    assert!(!batch_starts_with_removal(&batch(&rc1), &ours));
}

/// Approving the zero address is never a registration: the signer route refuses it, and it is
/// never listed or remembered as a signer.
#[test]
fn the_zero_address_is_never_a_signer() {
    let calls = route::removal_calls(&names(&[route::OPERATOR_NAME])).unwrap();
    assert!(route::verify_route(&calls).is_err());
    assert!(
        route::route_calls(&[route::Signer {
            address: Address::ZERO,
            name: "dialectic-safe".into(),
        }])
        .is_err()
    );
    let dir = tempfile::tempdir().unwrap();
    let with_zero = listed(&[
        (OP, route::OPERATOR_NAME),
        (Address::ZERO, "dialectic-safe"),
    ]);
    route::record_seen(dir.path(), "hyper", &with_zero, 1).unwrap();
    let seen = route::load_seen(dir.path(), "hyper");
    assert!(!seen.agents.contains_key(&Address::ZERO));
    let gone = route::record_seen(dir.path(), "hyper", &[], 2).unwrap();
    assert_eq!(gone, vec![OP]);
    assert!(route::record_removed(dir.path(), "hyper", Address::ZERO, 3).is_err());
    let seen = route::load_seen(dir.path(), "hyper");
    assert!(!seen.removed.contains_key(&Address::ZERO));
    assert_eq!(route::deregistered(&seen, &[]), vec![OP]);
}

/// After an executed removal that Hyperliquid no longer lists, the state agrees with the
/// "removed" summary rather than staying at `approved_waiting`.
#[test]
fn the_status_after_a_removal_is_no_longer_listed_and_stopped() {
    let registration = route::Artifact {
        machine: "hyper".into(),
        chain: "hyperevm".into(),
        chain_id: 999,
        safe: Address::repeat_byte(9),
        signers: listed(&[(OP, route::OPERATOR_NAME)]),
        preimage: crate::onboard::batch_show::BatchPreimage {
            safe: Address::repeat_byte(9),
            chain_id: 999,
            nonce: 4,
            calls: vec![],
            value_route: false,
        },
        safe_tx_hash: Default::default(),
        tx_builder_json: "{}".into(),
        from_block: 0,
        created_at_ms: 0,
        simulation: String::new(),
        replaces: None,
        after_decline: false,
        resumes_line: false,
    };
    let none = listed(&[]);
    let stopped = Standing {
        stopped: true,
        ..standing()
    };
    let decided = decide_with(
        Some(&none),
        &[OWNER],
        Some((&registration, "executed", Some(1))),
        2,
        false,
        &stopped,
    );
    assert_eq!(decided.0, "approved_waiting", "the defect");
    let sentence = removal_summary("executed", true, true, false).unwrap();
    let (state, rows, summary) = with_removal(decided, sentence, OP);
    assert_eq!(state, "stopped");
    assert_eq!(summary, route::REMOVED);
    assert!(
        rows.is_empty(),
        "Orbit's signer is not shown as waiting: {rows:?}"
    );
    // Through the package step (no registration batch): not_registered
    // becomes stopped too.
    let (state, _, summary) = with_removal(
        decide_with(Some(&none), &[OWNER], None, 2, false, &stopped),
        sentence,
        OP,
    );
    assert_eq!(
        (state.as_str(), summary.as_str()),
        ("stopped", route::REMOVED)
    );
    // An owner wallet still listed keeps `registered`.
    let owner_on = listed(&[(OWNER, "dialectic-safe")]);
    let (state, rows, _) = with_removal(
        decide_with(Some(&owner_on), &[OWNER], None, 2, false, &stopped),
        sentence,
        OP,
    );
    assert_eq!(state, "registered");
    assert_eq!(rows.len(), 1);
    // Still listed after execution: the sentence says so, the state is
    // left as decided (stopped).
    let on = listed(&[(OP, route::OPERATOR_NAME)]);
    let still = removal_summary("executed", true, true, true).unwrap();
    let (state, rows, summary) = with_removal(
        decide_with(Some(&on), &[OWNER], None, 2, false, &stopped),
        still,
        OP,
    );
    assert_eq!(state, "stopped");
    assert_eq!(summary, route::REMOVAL_STILL_LISTED);
    assert_eq!(rows.len(), 1);
}

/// A plain removal record whose batch carries `calls`, as prepare saves it.
fn plain_removal(
    names_: &[&str],
    calls: &[crate::owner_tx::ValueCall],
    agent: Option<Address>,
) -> route::Removal {
    let (batch, _) = crate::owner_tx::build_value_batch(
        "makina-hyperliquid-signer-removal",
        "Remove Orbit's signer from the Safe's Hyperliquid account",
        999,
        Address::repeat_byte(9),
        1,
        calls,
    )
    .unwrap();
    route::Removal {
        machine: "hyper".into(),
        safe: Address::repeat_byte(9),
        operator: OP,
        names: names(names_),
        root: None,
        batch: Some(route::Artifact {
            machine: "hyper".into(),
            chain: "hyperevm".into(),
            chain_id: 999,
            safe: Address::repeat_byte(9),
            signers: vec![],
            preimage: crate::onboard::batch_show::BatchPreimage {
                safe: Address::repeat_byte(9),
                chain_id: 999,
                nonce: 4,
                calls: vec![],
                value_route: false,
            },
            safe_tx_hash: Default::default(),
            tx_builder_json: serde_json::to_string(&batch).unwrap(),
            from_block: 1,
            created_at_ms: 1,
            simulation: String::new(),
            after_decline: false,
            resumes_line: false,
            replaces: None,
        }),
        created_at_ms: 1,
        agent,
    }
}

fn dead_calls(names_: &[&str]) -> Vec<crate::owner_tx::ValueCall> {
    use alloy::sol_types::SolCall;
    let dead = alloy::primitives::address!("000000000000000000000000000000000000dEaD");
    names_
        .iter()
        .map(|n| crate::owner_tx::ValueCall {
            to: route::CORE_WRITER,
            value: U256::ZERO,
            data: route::sendRawActionCall {
                data: route::action_bytes(&route::Signer {
                    address: dead,
                    name: (*n).into(),
                })
                .into(),
            }
            .abi_encode(),
            summary: String::new(),
        })
        .collect()
}

/// A removal record carrying 0x…dEaD is stale. Only the zero-address removal is current.
#[test]
fn only_a_zero_address_removal_record_is_current() {
    let op = [route::OPERATOR_NAME];
    let zero = route::removal_calls(&names(&op)).unwrap();
    // Plain batch: decided by its bytes, whatever the record says.
    assert!(route::removal_is_current(&plain_removal(&op, &zero, None)));
    assert!(!route::removal_is_current(&plain_removal(
        &op,
        &dead_calls(&op),
        Some(route::REMOVED_AGENT)
    )));
    // Calls for other names, or one call short: not this removal.
    let two = ["dialectic-safe", route::OPERATOR_NAME];
    assert!(!route::removal_is_current(&plain_removal(
        &two, &zero, None
    )));
    // Permissions update: decided by the agent recorded with it; an older record has none.
    let update = |agent| route::Removal {
        machine: "hyper".into(),
        safe: Address::repeat_byte(9),
        operator: OP,
        names: names(&op),
        root: Some(alloy::primitives::B256::repeat_byte(3)),
        batch: None,
        created_at_ms: 1,
        agent,
    };
    assert!(route::removal_is_current(&update(Some(Address::ZERO))));
    assert!(!route::removal_is_current(&update(None)));
    // Dropping only the step is never stale.
    let step_only = route::Removal {
        names: vec![],
        ..update(None)
    };
    assert!(route::removal_is_current(&step_only));
    // A removal.json without `agent` still loads, as stale.
    let dir = tempfile::tempdir().unwrap();
    let mut rc1 = serde_json::to_value(update(None)).unwrap();
    rc1.as_object_mut().unwrap().remove("agent");
    std::fs::create_dir_all(route::removal_path(dir.path(), "hyper").parent().unwrap()).unwrap();
    std::fs::write(
        route::removal_path(dir.path(), "hyper"),
        serde_json::to_vec(&rc1).unwrap(),
    )
    .unwrap();
    let loaded = route::load_removal(dir.path(), "hyper").unwrap();
    assert_eq!(loaded.agent, None);
    assert!(!route::removal_is_current(&loaded));
}

/// A stale removal not yet approved is never handed on: the owner is told not to approve it,
/// and the agent to prepare it again.
#[test]
fn a_stale_removal_is_prepared_again_not_approved() {
    assert_eq!(
        removal_summary("stale", true, true, true),
        Some(route::REMOVAL_STALE)
    );
    assert_eq!(
        removal_summary("stale", true, false, false),
        Some(route::REMOVAL_STALE),
        "whatever Hyperliquid answers"
    );
    let message = removal_redo("stale", false, true, true).unwrap();
    assert!(message.contains("prepare_hyperliquid_signer_removal"));
    assert!(message.contains("Don't give it to the owner"));
    assert!(route::REMOVAL_STALE.contains("don't approve it"));
    // The sentence adds no "removed" claim, and the state is left alone.
    let none = listed(&[]);
    let decided = decide_with(Some(&none), &[OWNER], None, 2, false, &standing());
    let (state, _, summary) = with_removal(decided, route::REMOVAL_STALE, OP);
    assert_eq!(state, "not_registered");
    assert_eq!(summary, route::REMOVAL_STALE);
}

/// A stale removal that ran while Hyperliquid still lists the signer keeps the honest "still
/// lists" status and points to a fresh removal. A current removal still listed sends nothing twice.
#[test]
fn an_executed_rc1_removal_still_listed_points_to_a_fresh_one() {
    assert_eq!(
        removal_summary("executed", true, true, true),
        Some(route::REMOVAL_STILL_LISTED)
    );
    let message = removal_redo("executed", false, true, true).unwrap();
    assert!(message.contains("prepare_hyperliquid_signer_removal"));
    assert!(route::REMOVAL_REDO.contains("still lists"));
    assert!(!route::REMOVAL_REDO.contains("nothing needs to be sent twice"));
    // Current removal, still listed: no redo.
    assert_eq!(removal_redo("executed", true, true, true), None);
    // Not listed any more, or the list unread: no redo.
    assert_eq!(removal_redo("executed", false, true, false), None);
    assert_eq!(removal_redo("executed", false, false, true), None);
    // Waiting for the owner on a current batch: nothing to redo.
    assert_eq!(
        removal_redo("awaiting_owner_execution", true, true, true),
        None
    );
}

/// Only a registration prepared while the decline was saved, for this Safe, naming one of
/// Orbit's wallets, can clear the decline.
/// What the Safe executed decides, read from the batch's own calls: labels saved beside them
/// can't make an unrelated transaction clear a decline.
#[test]
fn only_orbits_own_registration_after_a_decline_can_clear_it() {
    let orbit = Address::repeat_byte(0x0b);
    let theirs = Address::repeat_byte(0x0c);
    let safe = Address::repeat_byte(0x0d);
    let shown = |signers: &[route::Signer]| -> Vec<crate::onboard::batch_show::ShownCall> {
        route::route_calls(signers)
            .unwrap()
            .into_iter()
            .map(|c| crate::onboard::batch_show::ShownCall {
                to: c.to,
                data: format!("0x{}", alloy::hex::encode(&c.data)),
                value: c.value,
            })
            .collect()
    };
    let named = |address| route::Signer {
        address,
        name: "orbit".into(),
    };
    let mut a = route::Artifact {
        machine: "hyper".into(),
        chain: "hyperevm".into(),
        chain_id: 999,
        safe,
        signers: vec![named(orbit)],
        preimage: crate::onboard::batch_show::BatchPreimage {
            safe,
            chain_id: 999,
            nonce: 4,
            calls: shown(&[named(orbit)]),
            value_route: false,
        },
        safe_tx_hash: Default::default(),
        tx_builder_json: "{}".into(),
        from_block: 0,
        created_at_ms: 0,
        simulation: String::new(),
        replaces: None,
        after_decline: true,
        resumes_line: false,
    };
    assert!(registration_lifts_decline(&a, safe, &[orbit]));
    assert!(
        !registration_lifts_decline(&a, Address::repeat_byte(0x0e), &[orbit]),
        "another Safe"
    );
    // The calls register someone else's wallet, whatever the labels say.
    a.preimage.calls = shown(&[named(theirs)]);
    assert!(
        !registration_lifts_decline(&a, safe, &[orbit]),
        "the calls don't register Orbit's key"
    );
    // Any other executed transaction (a setup, a top-up) never counts.
    a.preimage.calls = vec![crate::onboard::batch_show::ShownCall {
        to: Address::repeat_byte(0x22),
        data: "0x".into(),
        value: Default::default(),
    }];
    assert!(
        !registration_lifts_decline(&a, safe, &[orbit]),
        "not a registration"
    );
    a.preimage.calls = shown(&[named(orbit)]);
    a.after_decline = false;
    assert!(
        !registration_lifts_decline(&a, safe, &[orbit]),
        "prepared without a decline"
    );
}

/// Issue 199 (prototype): one test per condition for the re-add lifting a removal's stop, and the
/// manual-stop case.
mod readd_lifts_stop_tests {
    use super::*;

    const ORBIT: Address = Address::repeat_byte(0x0b);
    const THEIRS: Address = Address::repeat_byte(0x0c);
    const SAFE: Address = Address::repeat_byte(0x0d);
    const REMOVED_AT: u64 = 1_000;

    fn shown(signers: &[route::Signer]) -> Vec<crate::onboard::batch_show::ShownCall> {
        route::route_calls(signers)
            .unwrap()
            .into_iter()
            .map(|c| crate::onboard::batch_show::ShownCall {
                to: c.to,
                data: format!("0x{}", alloy::hex::encode(&c.data)),
                value: c.value,
            })
            .collect()
    }

    fn named(address: Address) -> route::Signer {
        route::Signer {
            address,
            name: "orbit".into(),
        }
    }

    fn batch(nonce: u64, created_at_ms: u64, wallet: Address) -> route::Artifact {
        route::Artifact {
            machine: "hyper".into(),
            chain: "hyperevm".into(),
            chain_id: 999,
            safe: SAFE,
            signers: vec![named(wallet)],
            preimage: crate::onboard::batch_show::BatchPreimage {
                safe: SAFE,
                chain_id: 999,
                nonce,
                calls: shown(&[named(wallet)]),
                value_route: false,
            },
            safe_tx_hash: Default::default(),
            tx_builder_json: "{}".into(),
            from_block: 0,
            created_at_ms,
            simulation: String::new(),
            replaces: None,
            after_decline: false,
            resumes_line: false,
        }
    }

    /// A removal that rode a plain owner batch at Safe nonce 5.
    fn removal() -> route::Removal {
        route::Removal {
            machine: "hyper".into(),
            safe: SAFE,
            operator: ORBIT,
            names: vec!["orbit".into()],
            root: None,
            // Only its nonce matters here.
            batch: Some(batch(5, REMOVED_AT, THEIRS)),
            created_at_ms: REMOVED_AT,
            agent: None,
        }
    }

    /// A re-add whose signed description said it also lets Orbit use its key again.
    fn readd() -> route::Artifact {
        route::Artifact {
            resumes_line: true,
            ..batch(6, REMOVED_AT + 1, ORBIT)
        }
    }

    fn cause() -> String {
        crate::hl_agent::removal_cause(REMOVED_AT)
    }

    fn lifts(cause: Option<&str>, removal: &route::Removal, readd: &route::Artifact) -> bool {
        readd_lifts_stop(cause, removal, readd, SAFE, &[ORBIT], false, true, NOW)
    }

    const NOW: u64 = REMOVED_AT + 2;

    #[test]
    fn a_readd_lifts_only_within_the_max_age_of_the_removal() {
        let edge = REMOVED_AT + READD_LIFT_MAX_AGE_MS;
        let at = |now| {
            readd_lifts_stop(
                Some(&cause()),
                &removal(),
                &readd(),
                SAFE,
                &[ORBIT],
                false,
                true,
                now,
            )
        };
        assert!(at(edge));
        assert!(
            !at(edge + 1),
            "past the max age only the owner's resume lifts the stop"
        );
    }

    #[test]
    fn all_conditions_hold_the_readd_lifts_the_removals_stop() {
        assert!(lifts(Some(&cause()), &removal(), &readd()));
    }

    #[test]
    fn a_manual_stop_is_never_lifted_by_a_readd() {
        // The plain cause every other stop writes, including a person's stop on top of the removal's.
        assert!(!lifts(Some("stopped"), &removal(), &readd()));
        // An unreadable stop file reads as no cause: it stays on.
        assert!(!lifts(None, &removal(), &readd()));
        // Another removal's stop.
        let other = crate::hl_agent::removal_cause(REMOVED_AT - 1);
        assert!(!lifts(Some(&other), &removal(), &readd()));
    }

    #[test]
    fn the_readd_must_come_after_the_removal() {
        // Same nonce as the removal's batch, or lower: not a later approval.
        assert!(!lifts(
            Some(&cause()),
            &removal(),
            &batch(5, REMOVED_AT + 1, ORBIT)
        ));
        assert!(!lifts(
            Some(&cause()),
            &removal(),
            &batch(4, REMOVED_AT + 1, ORBIT)
        ));
        // Prepared before (or with) the removal, whatever its nonce.
        assert!(!lifts(
            Some(&cause()),
            &removal(),
            &batch(6, REMOVED_AT, ORBIT)
        ));
        // A removal that rode the permissions root has no nonce to order by: a re-add prepared
        // later can still execute first, so nothing lifts it (only the owner's resume does).
        let mut on_root = removal();
        on_root.batch = None;
        on_root.root = Some(Default::default());
        assert!(!lifts(Some(&cause()), &on_root, &readd()));
    }

    #[test]
    fn the_readd_must_register_one_of_orbits_wallets_for_this_safe() {
        // Someone else's wallet, whatever the labels say.
        let mut theirs = readd();
        theirs.preimage.calls = shown(&[named(THEIRS)]);
        assert!(!lifts(Some(&cause()), &removal(), &theirs));
        // Not a registration at all.
        let mut other = readd();
        other.preimage.calls = vec![crate::onboard::batch_show::ShownCall {
            to: Address::repeat_byte(0x22),
            data: "0x".into(),
            value: Default::default(),
        }];
        assert!(!lifts(Some(&cause()), &removal(), &other));
        // Another Safe: the artifact, its preimage, or the removal.
        let mut a = readd();
        a.safe = THEIRS;
        assert!(!lifts(Some(&cause()), &removal(), &a));
        let mut a = readd();
        a.preimage.safe = THEIRS;
        assert!(!lifts(Some(&cause()), &removal(), &a));
        let mut r = removal();
        r.safe = THEIRS;
        assert!(!lifts(Some(&cause()), &r, &readd()));
    }

    #[test]
    fn an_open_orders_alert_keeps_the_stop() {
        assert!(!readd_lifts_stop(
            Some(&cause()),
            &removal(),
            &readd(),
            SAFE,
            &[ORBIT],
            true,
            true,
            NOW
        ));
    }

    #[test]
    fn an_unreadable_orders_record_keeps_the_stop() {
        assert!(!readd_lifts_stop(
            Some(&cause()),
            &removal(),
            &readd(),
            SAFE,
            &[ORBIT],
            false,
            false,
            NOW
        ));
    }

    /// A state where the stop on `SAFE` carries an executed removal's cause.
    fn removal_stopped(dir: &std::path::Path) {
        crate::hl_agent::LocalStop::for_safe(dir, SAFE)
            .engage_for_removal(REMOVED_AT)
            .unwrap();
        route::save_removal(dir, &saved_removal()).unwrap();
        route::record_removed(dir, "hyper", ORBIT, REMOVED_AT + 1).unwrap();
    }

    /// A batch whose file and preimage agree, as a saved one must.
    fn real_batch(nonce: u64, created_at_ms: u64, wallet: Address) -> route::Artifact {
        let calls = route::route_calls(&[named(wallet)]).unwrap();
        let (b, _) =
            crate::owner_tx::build_value_batch("id", "d", 999, SAFE, created_at_ms, &calls)
                .unwrap();
        let mut a = batch(nonce, created_at_ms, wallet);
        a.preimage =
            crate::owner::core_hype_top_up::preimage_from_batch(SAFE, 999, nonce, &b).unwrap();
        a.safe_tx_hash = crate::onboard::batch_show::digest(&a.preimage).unwrap();
        a.tx_builder_json = serde_json::to_string(&b).unwrap();
        a
    }

    /// [`removal`] with a batch that can be saved.
    fn saved_removal() -> route::Removal {
        route::Removal {
            batch: Some(real_batch(5, REMOVED_AT, THEIRS)),
            ..removal()
        }
    }

    fn items(view: &Value) -> Vec<String> {
        serde_json::from_value(view["items"].clone()).unwrap()
    }

    /// Y1: the re-add says it also lets Orbit use its key again exactly when executing it lifts
    /// the removal's stop, from the same check as the lift; never for a person's own stop, or
    /// with no stop at all.
    #[test]
    fn the_readd_says_it_resumes_the_key_only_when_it_lifts_the_stop() {
        assert_eq!(
            READD_RESUMES_LINE,
            "Approving this also lets Orbit use its Hyperliquid key for this wallet again."
        );
        let dir = tempfile::tempdir().unwrap();
        let lift = |d: &std::path::Path| {
            readd_would_lift(d, "hyper", SAFE, &readd(), &[ORBIT], NOW).is_some()
        };
        // No stop: no line.
        assert!(!lift(dir.path()));
        assert!(
            !items(&batch_view(&readd(), lift(dir.path())))
                .contains(&READD_RESUMES_LINE.to_string())
        );
        // The executed removal's stop: the line, last, after the registration.
        removal_stopped(dir.path());
        assert!(lift(dir.path()));
        let shown = items(&batch_view(&readd(), lift(dir.path())));
        assert_eq!(shown.last().map(String::as_str), Some(READD_RESUMES_LINE));
        assert_eq!(shown.len(), 2);
        // A person's own stop on top of it (plain cause): no line, no lift.
        let other = tempfile::tempdir().unwrap();
        crate::hl_agent::LocalStop::for_safe(other.path(), SAFE)
            .engage()
            .unwrap();
        route::save_removal(other.path(), &saved_removal()).unwrap();
        route::record_removed(other.path(), "hyper", ORBIT, REMOVED_AT + 1).unwrap();
        assert!(!lift(other.path()));
        // A batch registering someone else's wallet: no line either.
        assert!(
            readd_would_lift(
                dir.path(),
                "hyper",
                SAFE,
                &batch(6, REMOVED_AT + 1, THEIRS),
                &[ORBIT],
                NOW
            )
            .is_none()
        );
    }

    /// Y1 in the batch description: the file is rebuilt with the line, and the transaction the
    /// owners sign stays the same; a batch that would sign something else is refused.
    #[test]
    fn the_described_batch_signs_the_same_transaction() {
        let calls = route::route_calls(&[named(ORBIT)]).unwrap();
        let (b, _) =
            crate::owner_tx::build_value_batch("id", "Register", 999, SAFE, NOW, &calls).unwrap();
        let preimage =
            crate::owner::core_hype_top_up::preimage_from_batch(SAFE, 999, 6, &b).unwrap();
        let mut a = readd();
        a.created_at_ms = NOW;
        a.safe_tx_hash = crate::onboard::batch_show::digest(&preimage).unwrap();
        a.preimage = preimage;
        let json =
            described_again(&a, &calls, "id", &format!("Register. {READD_RESUMES_LINE}")).unwrap();
        assert!(json.contains(READD_RESUMES_LINE), "{json}");
        a.safe_tx_hash = Default::default();
        assert!(described_again(&a, &calls, "id", "x").is_err());
    }

    /// Y4: a lift is recorded and shows in Activity with the owner's line, and only the newest 50
    /// are kept.
    #[test]
    fn a_lift_shows_in_activity() {
        assert_eq!(
            crate::hl_agent::READD_LIFT_ACTIVITY,
            "Your wallet added Orbit's Hyperliquid key back, so Orbit uses it again."
        );
        let dir = tempfile::tempdir().unwrap();
        crate::hl_agent::record_readd_lift(dir.path(), SAFE, "hyperevm", 1_700_000_000_000)
            .unwrap();
        let entries =
            crate::owner::activity_feed::readd_lifts(&crate::hl_agent::readd_lifts(dir.path()));
        let [e] = entries.as_slice() else {
            panic!("one lift, one line: {entries:?}");
        };
        assert_eq!(e.title, crate::hl_agent::READD_LIFT_ACTIVITY);
        assert_eq!(e.time, 1_700_000_000);
        assert_eq!(e.category, "info");
        assert_eq!(e.network.as_deref(), Some("hyperevm"));
        for n in 0..60 {
            crate::hl_agent::record_readd_lift(dir.path(), SAFE, "hyperevm", 1_700_000_000_000 + n)
                .unwrap();
        }
        assert_eq!(crate::hl_agent::readd_lifts(dir.path()).len(), 50);
    }

    /// The gate (issue 199): off, nothing lifts and no line shows, even where everything else
    /// holds; on (as shipped in this draft), the same case lifts and shows the line.
    #[test]
    fn the_gate_turns_the_lift_and_its_line_off_together() {
        let dir = tempfile::tempdir().unwrap();
        removal_stopped(dir.path());
        let would = |gate| {
            readd_would_lift_gated(gate, dir.path(), "hyper", SAFE, &readd(), &[ORBIT], NOW)
                .is_some()
        };
        assert!(!would(false));
        assert!(!readd_lifts_stop_gated(
            false,
            Some(&cause()),
            &removal(),
            &readd(),
            SAFE,
            &[ORBIT],
            false,
            true,
            NOW
        ));
        assert!(
            !items(&batch_view(&readd(), would(false))).contains(&READD_RESUMES_LINE.to_string())
        );
        // The draft ships with the gate on, as 0.1.18 lifts: the plain check lifts here too.
        assert!(would(true));
        assert!(readd_would_lift(dir.path(), "hyper", SAFE, &readd(), &[ORBIT], NOW).is_some());
    }

    /// With the gate on, every lift records its Activity line: the record is written in the same
    /// block that released the stop, and nothing else releases a stop for a re-add.
    #[test]
    fn every_lift_records_its_activity_line() {
        const SRC: &str = include_str!("hyperliquid_signer_tools.rs");
        let at = SRC.find("async fn lift_stop_after_readd(").unwrap();
        let body = &SRC[at..];
        let body = &body[..body.find("\n    }\n").unwrap()];
        let released = body.find("stop.release_if_cause(&cause)").unwrap();
        let recorded = body.find("crate::hl_agent::record_readd_lift(").unwrap();
        assert!(recorded > released, "recorded after the release");
        assert_eq!(
            SRC.matches(".release_if_cause(").count(),
            1,
            "one release path"
        );
    }

    /// F1 (Security): a re-add whose signed batch didn't say it also lets Orbit use its key again
    /// never lifts, even when every other condition holds at execution; this covers one prepared
    /// before the removal settled, and one prepared by 0.1.18.
    #[test]
    fn a_readd_that_did_not_say_so_never_lifts() {
        let silent = batch(6, REMOVED_AT + 1, ORBIT);
        assert!(!silent.resumes_line);
        assert!(!lifts(Some(&cause()), &removal(), &silent));
        let dir = tempfile::tempdir().unwrap();
        removal_stopped(dir.path());
        assert!(readd_would_lift(dir.path(), "hyper", SAFE, &silent, &[ORBIT], NOW).is_none());
        assert!(
            !items(&batch_view(&silent, true)).contains(&READD_RESUMES_LINE.to_string()),
            "never the line without the flag"
        );
        // A 0.1.18 batch file has no such field: it reads as not said.
        let mut old = serde_json::to_value(readd()).unwrap();
        old.as_object_mut().unwrap().remove("resumes_line");
        let old: route::Artifact = serde_json::from_value(old).unwrap();
        assert!(!old.resumes_line);
    }

    /// When the stop stays on, the owner is asked for the resume that already exists, not left
    /// with nothing to do.
    #[test]
    fn a_stop_left_on_is_offered_the_owners_resume() {
        let dir = tempfile::tempdir().unwrap();
        removal_stopped(dir.path());
        let facts = crate::tools::hl_owner_steps::ResumeFacts::read(dir.path(), SAFE);
        let ask = crate::tools::hl_owner_steps::resume_ask("hyper", &facts)
            .expect("a stopped key asks for the owner's resume");
        assert_eq!(ask.step, crate::chat_confirm::Step::HyperliquidResume);
        assert_eq!(
            ask.sentence,
            "Let Orbit use its Hyperliquid key for hyper again."
        );
    }
}
