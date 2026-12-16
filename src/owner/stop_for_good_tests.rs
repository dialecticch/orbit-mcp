use super::*;
use alloy::{
    primitives::{Bytes, address},
    sol_types::SolValue,
};

const SAFE: Address = address!("00000000000000000000000000000000000005af");
const MODULE: Address = address!("000000000000000000000000000000000000d0d0");
const OWN_OP: Address = address!("0000000000000000000000000000000000000001");
const OWN_GUARD: Address = address!("0000000000000000000000000000000000000002");
const OTHER_OP: Address = address!("0000000000000000000000000000000000000003");
const OTHER_GUARD: Address = address!("0000000000000000000000000000000000000004");

fn inputs() -> Inputs {
    Inputs {
        safe: SAFE,
        module: MODULE,
        own_operator: Some(OWN_OP),
        own_guardian: Some(OWN_GUARD),
        roles: OnChainRoles {
            operators: [OWN_OP, OTHER_OP].into(),
            guardians: [SAFE, OWN_GUARD, OTHER_GUARD].into(),
        },
        include_others: false,
        hyperliquid: HyperliquidSide::NotHyperEvm,
        packages_with_money: vec![],
    }
}

fn hyperliquid(names: &[&str]) -> HyperliquidRead {
    let mut listed: Vec<Signer> = names
        .iter()
        .map(|n| Signer {
            address: OWN_OP,
            name: n.to_string(),
        })
        .collect();
    // Another wallet's signer is never Orbit's to remove.
    listed.push(Signer {
        address: OTHER_OP,
        name: "theirs".into(),
    });
    HyperliquidRead {
        listed,
        own_agent: OWN_OP,
    }
}

fn removed_set(plan: &Plan) -> Vec<(Address, Role)> {
    plan.removed.iter().map(|k| (k.address, k.role)).collect()
}

#[test]
fn removes_this_computers_keys_and_lists_the_rest() {
    let plan = plan(&inputs()).unwrap();
    assert_eq!(
        removed_set(&plan),
        vec![(OWN_OP, Role::Operator), (OWN_GUARD, Role::Guardian)]
    );
    assert!(plan.removed.iter().all(|k| k.own));
    let kept: Vec<_> = plan.still_able.iter().map(|k| k.address).collect();
    assert_eq!(kept, vec![OTHER_OP, OTHER_GUARD]);
    assert_eq!(plan.calls.len(), 2);
    assert!(
        plan.calls
            .iter()
            .all(|c| c.to == MODULE && c.value.is_zero())
    );
    assert_eq!(
        plan.calls[0].data,
        IMakinaXModule::removeOperatorCall { operator: OWN_OP }.abi_encode()
    );
    assert_eq!(
        plan.calls[1].data,
        IMakinaXModule::removeGuardianCall {
            guardian: OWN_GUARD
        }
        .abi_encode()
    );
}

#[test]
fn the_safe_is_never_in_the_step_even_with_others_included() {
    let mut i = inputs();
    i.include_others = true;
    let plan = plan(&i).unwrap();
    assert_eq!(plan.removed.len(), 4);
    assert!(plan.still_able.is_empty());
    assert!(plan.removed.iter().all(|k| k.address != SAFE));
    let safe_removal = IMakinaXModule::removeGuardianCall { guardian: SAFE }.abi_encode();
    assert!(plan.calls.iter().all(|c| c.data != safe_removal));
    assert!(plan.removed.iter().filter(|k| !k.own).count() == 2);
}

#[test]
fn another_installs_operator_is_listed_but_not_removed_by_default() {
    let plan = plan(&inputs()).unwrap();
    let other = plan
        .still_able
        .iter()
        .find(|k| k.address == OTHER_OP)
        .unwrap();
    assert_eq!(other.role, Role::Operator);
    assert!(!other.own);
    assert!(plan.removed.iter().all(|k| k.address != OTHER_OP));
}

#[test]
fn nothing_of_this_computers_left_prepares_nothing() {
    let mut i = inputs();
    i.roles.operators.remove(&OWN_OP);
    i.roles.guardians.remove(&OWN_GUARD);
    let NoStep::NothingToRemove { still_able, .. } = plan(&i).unwrap_err() else {
        panic!("expected nothing to remove")
    };
    assert_eq!(still_able.len(), 2);
    // Only the Safe left: nothing to remove, nothing still able to act.
    i.roles.operators.clear();
    i.roles.guardians = [SAFE].into();
    let NoStep::NothingToRemove { still_able, .. } = plan(&i).unwrap_err() else {
        panic!("expected nothing to remove")
    };
    assert!(still_able.is_empty());
}

#[test]
fn hyperevm_removes_every_listed_name_first() {
    let mut i = inputs();
    i.hyperliquid = HyperliquidSide::Read(hyperliquid(&["safe-operator", "orbit-2"]));
    let plan = plan(&i).unwrap();
    assert_eq!(plan.hyperliquid_names.len(), 2);
    assert!(!plan.hyperliquid_names.iter().any(|n| n == "theirs"));
    let hl_calls: Vec<_> = plan
        .calls
        .iter()
        .take_while(|c| c.to == hl::CORE_WRITER)
        .cloned()
        .collect();
    assert_eq!(hl_calls.len(), 2);
    hl::verify_removal(&hl_calls, &plan.hyperliquid_names).unwrap();
    assert!(plan.calls[2..].iter().all(|c| c.to == MODULE));
    verify(&plan.calls, &i).unwrap();
}

#[test]
fn hyperliquid_alone_still_makes_a_step() {
    let mut i = inputs();
    i.roles.operators.remove(&OWN_OP);
    i.roles.guardians.remove(&OWN_GUARD);
    i.hyperliquid = HyperliquidSide::Read(hyperliquid(&["safe-operator"]));
    let plan = plan(&i).unwrap();
    assert!(plan.removed.is_empty());
    assert_eq!(plan.calls.len(), 1);
    assert_eq!(plan.calls[0].to, hl::CORE_WRITER);
}

#[test]
fn packages_with_money_say_close_first_but_never_block() {
    let mut i = inputs();
    i.packages_with_money = vec!["lending".into()];
    let plan = plan(&i).unwrap();
    assert_eq!(plan.close_first, vec!["lending".to_string()]);
    assert_eq!(plan.calls.len(), 2);
}

#[test]
fn verify_accepts_the_plan_it_would_build() {
    let i = inputs();
    let plan = plan(&i).unwrap();
    verify(&plan.calls, &i).unwrap();
}

#[test]
fn verify_refuses_value() {
    let i = inputs();
    let mut calls = plan(&i).unwrap().calls;
    calls[0].value = U256::from(1);
    assert!(verify(&calls, &i).is_err());
}

#[test]
fn verify_refuses_an_extra_or_foreign_call() {
    let i = inputs();
    let mut calls = plan(&i).unwrap().calls;
    calls.push(ValueCall {
        to: MODULE,
        value: U256::ZERO,
        data: IMakinaXModule::removeGuardianCall { guardian: SAFE }.abi_encode(),
        summary: String::new(),
    });
    assert!(verify(&calls, &i).is_err());
    let mut calls = plan(&i).unwrap().calls;
    calls[1].to = OTHER_OP;
    assert!(verify(&calls, &i).is_err());
}

#[test]
fn removing_the_safe_is_refused_by_the_decode() {
    let i = inputs();
    let data = IMakinaXModule::removeGuardianCall { guardian: SAFE }.abi_encode();
    assert!(check_module_call(&data, &i).is_err());
    let data = IMakinaXModule::removeOperatorCall { operator: OWN_OP }.abi_encode();
    check_module_call(&data, &i).unwrap();
    assert!(check_module_call(&[0xde, 0xad, 0xbe, 0xef], &i).is_err());
}

#[test]
fn verify_refuses_a_step_that_went_stale() {
    let i = inputs();
    let calls = plan(&i).unwrap().calls;
    let mut fresh = i.clone();
    fresh.roles.guardians.remove(&OWN_GUARD);
    assert!(verify(&calls, &fresh).is_err());
}

fn core_writer_call(data: Vec<u8>) -> ValueCall {
    ValueCall {
        to: hl::CORE_WRITER,
        value: U256::ZERO,
        data,
        summary: String::new(),
    }
}

fn raw_action(action: [u8; 4], agent: Address, name: &str) -> Vec<u8> {
    let mut raw = action.to_vec();
    raw.extend((agent, name.to_string()).abi_encode_params());
    hl::sendRawActionCall {
        data: Bytes::from(raw),
    }
    .abi_encode()
}

#[test]
fn core_writer_calls_other_than_the_listed_removal_are_refused() {
    let mut i = inputs();
    i.hyperliquid = HyperliquidSide::Read(hyperliquid(&["safe-operator"]));
    let good = plan(&i).unwrap().calls;
    verify(&good, &i).unwrap();

    for bad in [
        // Another action id (10 instead of 9).
        raw_action([1, 0, 0, 10], Address::ZERO, "safe-operator"),
        // A non-zero address: that would add a signer, not remove one.
        raw_action([1, 0, 0, 9], OTHER_OP, "safe-operator"),
        // A name Hyperliquid doesn't list for this install.
        raw_action([1, 0, 0, 9], Address::ZERO, "theirs"),
    ] {
        let mut calls = good.clone();
        calls[0] = core_writer_call(bad);
        assert!(verify(&calls, &i).is_err());
        assert!(hl::verify_removal(&calls[..1], &["safe-operator".to_string()]).is_err());
    }
}

#[test]
fn a_name_still_listed_after_the_step_is_not_reported_removed() {
    let mut i = inputs();
    i.hyperliquid = HyperliquidSide::Read(hyperliquid(&["safe-operator"]));
    let plan = plan(&i).unwrap();
    // The Safe transaction went through (module keys gone) but CoreWriter failed later.
    let roles = OnChainRoles {
        operators: [OTHER_OP].into(),
        guardians: [SAFE, OTHER_GUARD].into(),
    };
    let after = after_step(&plan, &roles, &i.hyperliquid);
    assert!(after.module_keys_gone);
    assert_eq!(
        after.hyperliquid_still_listed,
        vec!["safe-operator".to_string()]
    );
    // Once Hyperliquid no longer lists it, it counts as removed.
    let gone = HyperliquidSide::Read(hyperliquid(&[]));
    let after = after_step(&plan, &roles, &gone);
    assert!(after.hyperliquid_still_listed.is_empty());
    // A module key that is still listed is not gone.
    let after = after_step(&plan, &inputs().roles, &gone);
    assert!(!after.module_keys_gone);
}

#[test]
fn a_name_one_step_cannot_remove_refuses_instead_of_saying_nothing_is_left() {
    let mut i = inputs();
    // Hyperliquid accepts a name the CoreWriter action can't carry.
    i.hyperliquid = HyperliquidSide::Read(hyperliquid(&["orbit_signer"]));
    let Err(NoStep::HyperliquidNameUnremovable { names, removed }) = plan(&i) else {
        panic!("expected an unremovable name")
    };
    assert_eq!(names, vec!["orbit_signer".to_string()]);
    assert_eq!(removed.len(), 2);
    // More than eight names can't go in one step either.
    let many: Vec<String> = (1..=9).map(|n| format!("orbit-{n}")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    i.hyperliquid = HyperliquidSide::Read(hyperliquid(&many));
    assert!(matches!(
        plan(&i),
        Err(NoStep::HyperliquidNameUnremovable { .. })
    ));
}

#[test]
fn an_unreadable_hyperliquid_list_prepares_nothing() {
    let mut i = inputs();
    i.hyperliquid = HyperliquidSide::Unreadable;
    assert_eq!(plan(&i).unwrap_err(), NoStep::HyperliquidUnreadable);
    // A batch can't be verified against an unreadable list either.
    i.hyperliquid = HyperliquidSide::Read(hyperliquid(&["safe-operator"]));
    let p = plan(&i).unwrap();
    i.hyperliquid = HyperliquidSide::Unreadable;
    assert_eq!(
        verify(&p.calls, &i).unwrap_err(),
        VerifyError::NoStep(NoStep::HyperliquidUnreadable)
    );
}

#[test]
fn an_unreadable_list_after_the_step_is_not_reported_removed() {
    let mut i = inputs();
    i.hyperliquid = HyperliquidSide::Read(hyperliquid(&["safe-operator"]));
    let p = plan(&i).unwrap();
    let roles = OnChainRoles {
        operators: [OTHER_OP].into(),
        guardians: [SAFE, OTHER_GUARD].into(),
    };
    let after = after_step(&p, &roles, &HyperliquidSide::Unreadable);
    assert!(after.hyperliquid_unchecked);
    // Off HyperEVM there is nothing to check.
    let p = plan(&inputs()).unwrap();
    let after = after_step(&p, &roles, &HyperliquidSide::NotHyperEvm);
    assert!(!after.hyperliquid_unchecked);
    assert!(after.hyperliquid_still_listed.is_empty());
}

#[test]
fn other_hyperliquid_signers_are_listed_and_removed_only_when_asked() {
    let mut i = inputs();
    i.hyperliquid = HyperliquidSide::Read(hyperliquid(&["safe-operator"]));
    let p = plan(&i).unwrap();
    assert_eq!(p.hyperliquid_names, vec!["safe-operator".to_string()]);
    assert_eq!(
        p.hyperliquid_still_able,
        vec![Signer {
            address: OTHER_OP,
            name: "theirs".into()
        }]
    );
    // Only other signers listed: nothing to remove, but they are shown as still able.
    let mut only_others = inputs();
    only_others.own_operator = None;
    only_others.own_guardian = None;
    only_others.hyperliquid = HyperliquidSide::Read(hyperliquid(&[]));
    let Err(NoStep::NothingToRemove {
        hyperliquid_still_able,
        ..
    }) = plan(&only_others)
    else {
        panic!("expected nothing to remove")
    };
    assert_eq!(hyperliquid_still_able.len(), 1);
    // Asked to: they are removed with the same CoreWriter shape, and verify accepts it.
    i.include_others = true;
    let p = plan(&i).unwrap();
    assert_eq!(
        p.hyperliquid_names,
        vec!["safe-operator".to_string(), "theirs".to_string()]
    );
    assert!(p.hyperliquid_still_able.is_empty());
    verify(&p.calls, &i).unwrap();
}

#[test]
fn orbit_orders_left_on_the_book_are_listed_for_every_generation() {
    use std::collections::BTreeMap;
    // Market 3: a first-generation stop (11) and a later generation (12) whose tracking
    // already ended; market 7: an order that has since filled (21).
    let placed = BTreeMap::from([
        (3u32, BTreeMap::from([(11u64, 1_000u64), (12, 2_000)])),
        (7, BTreeMap::from([(21, 3_000)])),
    ]);
    // 99 is the person's own order: never listed.
    let resting = [12u64, 99, 11, 12];
    assert_eq!(orbit_orders_resting(&placed, &resting), vec![11, 12]);
    assert!(orbit_orders_resting(&placed, &[99]).is_empty());
    assert!(orbit_orders_resting(&BTreeMap::new(), &resting).is_empty());
}
