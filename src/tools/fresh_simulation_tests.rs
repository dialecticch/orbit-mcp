use super::*;

fn answer(words: &str, out: &str) -> Value {
    json!({
        "in_words": words, "restatement_verdict": "Ready to send.", "ready_to_execute": true,
        "sim_receipt": {"id": "sim_new", "valid_for_s": 40},
        "expected": {"value": out}, "gas_estimate": 210_000,
        "gas_budget": {"estimate": 210_000, "limit": 252_000},
        "policy": {"verdict": "allow", "warnings": ["a"]}, "block": 7, "timings": {"total": 3},
    })
}

/// Both values of every part that differs, and nothing about parts that always differ.
#[test]
fn it_names_what_changed() {
    remember("sim_named", &answer("Swap 5 for 4.9.", "490"), 1_000);
    let before = recall("sim_named").unwrap();
    let mut now = answer("Swap 5 for 4.7.", "470");
    now["policy"]["warnings"] = json!(["a", "b"]);
    now["block"] = 9.into();
    let v = shown(Some(&before), now);
    assert_eq!(
        v["changed"],
        json!([
            {"what": "in_words", "before": "Swap 5 for 4.9.", "now": "Swap 5 for 4.7."},
            {"what": "expected", "before": {"value": "490"}, "now": {"value": "470"}},
            {"what": "warnings", "before": ["a"], "now": ["a", "b"]},
        ])
    );
    assert_eq!(v["what_to_do"], READY);
    assert_eq!(v["sim_receipt"]["id"], "sim_new");
}

/// "Nothing changed" is only said when both results are known.
#[test]
fn an_unknown_earlier_result_is_not_called_unchanged() {
    let now = answer("Swap 5 for 4.9.", "490");
    remember("sim_same", &now, 1_000);
    let same = shown(recall("sim_same").as_ref(), now.clone());
    assert_eq!(same["changed_note"], NOTHING_CHANGED);
    let unknown = shown(recall("sim_never_seen").as_ref(), now);
    assert_eq!(unknown["changed_note"], UNKNOWN);
    assert!(unknown.get("changed").is_none());
}

/// The fee, the policy's verdict with its reason, and an error are compared like the rest, also when
/// only one of the two simulations has them.
#[test]
fn a_changed_fee_verdict_or_error_is_never_called_unchanged() {
    let then = answer("Swap 5 for 4.9.", "490");
    remember("sim_parts", &then, 1_000);
    let before = recall("sim_parts").unwrap();
    let differs = |now: Value| {
        let v = shown(Some(&before), now);
        assert!(v.get("changed_note").is_none(), "{v}");
        let parts = v["changed"].as_array().unwrap();
        parts
            .iter()
            .map(|c| c["what"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let with = |change: fn(&mut Value)| {
        let mut now = then.clone();
        change(&mut now);
        differs(now)
    };
    assert_eq!(
        with(|n| n["gas_estimate"] = 400_000.into()),
        ["gas_estimate"]
    );
    assert_eq!(
        with(|n| n["gas_budget"]["limit"] = 480_000.into()),
        ["gas_budget"]
    );
    assert_eq!(
        with(|n| n["error"] = json!({"code": "reverted"})),
        ["error"]
    );
    assert_eq!(
        with(|n| {
            n["policy"]["verdict"] = "deny".into();
            n["policy"]["rule"] = "caps.per_tx".into();
        }),
        ["policy_verdict"]
    );
    // Only the older one has a fee.
    assert_eq!(
        with(|n| {
            n.as_object_mut().unwrap().remove("gas_estimate");
        }),
        ["gas_estimate"]
    );
}

/// Without a fee in either, Orbit doesn't say that nothing changed.
#[test]
fn a_fee_nobody_knows_is_said() {
    let mut no_fee = answer("Swap 5 for 4.9.", "490");
    no_fee.as_object_mut().unwrap().remove("gas_estimate");
    remember("sim_no_fee", &no_fee, 1_000);
    let v = shown(recall("sim_no_fee").as_ref(), no_fee);
    assert_eq!(v["changed_note"], FEE_UNKNOWN);
}

/// A loan: the simulation's own result, whose `expected` value is the debt after the call.
#[test]
fn a_changed_debt_is_named() {
    use crate::writes::simulate::from_neutral;
    let simulated = |debt: &str| {
        let result = from_neutral(
            "base",
            alloy::primitives::Address::ZERO,
            makinax::ext::SimulationResult {
                sim_receipt: crate::writes::receipts::SimReceipt {
                    id: "sim_loan".into(),
                    issued_block: 1,
                    expires_block: 2,
                },
                success: true,
                operating_mode: "WALLED".into(),
                block: 1,
                backend: "fork".into(),
                gas_estimate: Some(300_000),
                gas_budget: None,
                expected: Some(makinax::ext::ExpectedChange {
                    value: debt.into(),
                    change: "500000000".into(),
                }),
                balance_diffs: vec![],
                error: None,
                fork_state: None,
                fork_state_note: None,
                sim_backend_fallback_from: None,
                fidelity_note: None,
                call: makinax::ext::CallEcho {
                    from: "0x01".into(),
                    to: "0x02".into(),
                    data: "0x".into(),
                    value: "0".into(),
                },
                logs: vec![],
            },
        );
        serde_json::to_value(&result).unwrap()
    };
    remember("sim_loan", &simulated("1500000000"), 1_000);
    let v = shown(recall("sim_loan").as_ref(), simulated("1500200000"));
    let parts = v["changed"].as_array().unwrap();
    assert_eq!(parts.len(), 1, "{v}");
    assert_eq!(parts[0]["what"], "expected");
    assert_eq!(parts[0]["before"]["value"], "1500000000");
    assert_eq!(parts[0]["now"]["value"], "1500200000");
}

#[test]
fn a_new_simulation_that_wouldnt_go_through_says_so() {
    let mut now = answer("Won't go through.", "0");
    for ready in [json!(false), Value::Null] {
        now["ready_to_execute"] = ready;
        assert_eq!(shown(None, now.clone())["what_to_do"], NOT_READY);
    }
}

/// The refusal keeps its message, code, age and window. Its next step points to what was added, so
/// nobody simulates twice.
#[test]
fn the_refusal_stays_and_says_first_that_nothing_was_sent() {
    let refusal = || {
        crate::tools::write_tools::map_exec_error_payload(crate::Error::SimulationExpired {
            age_s: 95,
            window_s: 40,
        })
    };
    let (alone, mut with) = (refusal(), refusal());
    add_to(&mut with, None);
    assert_eq!(with, alone);
    add_to(&mut with, Some(("fresh_simulation", json!({"x": 1}))));
    assert_eq!((with.code, &with.message), (alone.code, &alone.message));
    assert!(
        with.message.starts_with("Nothing was sent."),
        "{}",
        with.message
    );
    let mut data = with.data.unwrap();
    assert_eq!(data["fresh_simulation"], json!({"x": 1}));
    assert_eq!(data["next"], NEXT);
    data.as_object_mut().unwrap().remove("fresh_simulation");
    data["next"] = alone.data.as_ref().unwrap()["next"].clone();
    assert_eq!(Some(data), alone.data);
    let mut quote = refusal();
    add_to(&mut quote, Some(("new_quote_needed", NEW_QUOTE.into())));
    assert_eq!(quote.data.unwrap()["next"], NEXT_QUOTE);
    assert_eq!(crate::writes::receipt_window::WINDOW_S, 40);
}

/// It simulates and never sends: the only way out is another execute_action.
#[test]
fn it_never_sends_or_approves() {
    let src = include_str!("fresh_simulation.rs");
    let body = &src[src.find("async fn fresh_simulation(").unwrap()..];
    assert!(body.contains(".simulate_action("));
    for sends in [
        "execute_with_policy",
        ".execute_action(",
        "idempotency",
        "verify_and_consume",
        "broadcast",
        "approve",
    ] {
        assert!(!body.contains(sends), "{sends}");
    }
    // Only an expired simulation brings one.
    let tool = include_str!("write_tools.rs");
    let at = tool.find("self.fresh_simulation(").unwrap();
    assert!(tool[at - 200..at].contains("Err(crate::Error::SimulationExpired { .. }) =>"));
    assert_eq!(tool.matches("self.fresh_simulation(").count(), 1);
}
