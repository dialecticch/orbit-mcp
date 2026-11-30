//! execute_action states what each status means, and a send with an unknown outcome tells the agent never to resend it under a new key.
use super::*;

fn result(status: &str) -> ExecutionResult {
    ExecutionResult {
        timings: None,
        gas: None,
        idempotency_key: "k1".into(),
        duplicate: false,
        status: status.into(),
        tx_hash: None,
        gas_used: None,
        block: None,
        decoded_events: vec![],
        error: None,
        notes: None,
        core_order: None,
        core_transfer: None,
    }
}

#[test]
fn an_uncertain_send_says_retry_with_the_same_key() {
    for status in ["pending", "unknown_broadcast"] {
        // Through the outcome the tool serializes.
        let mut v =
            serde_json::to_value(crate::pipeline::ExecOutcome::Executed(result(status))).unwrap();
        assert_eq!(v["status"], status, "{v}");
        add_uncertain_next(&mut v);
        let next = v["next"].as_str().unwrap();
        assert!(next.contains("SAME idempotency_key") && next.contains("new idempotency_key"));
        assert!(next.contains("list_incomplete_operations"));
    }
    for status in ["success", "reverted", "dropped"] {
        let mut v = serde_json::to_value(result(status)).unwrap();
        add_uncertain_next(&mut v);
        assert!(v.get("next").is_none(), "{status}: {v}");
    }
}

#[test]
fn the_tool_says_what_every_status_means() {
    const SRC: &str = include_str!("../tools/write_tools.rs");
    let at = SRC.find("WRITE-PIPELINE step 2.").unwrap();
    let desc = &SRC[at..at + SRC[at..].find("\"\n    )]").unwrap()];
    for status in [
        "success",
        "reverted",
        "pending",
        "unknown_broadcast",
        "dropped",
    ] {
        assert!(desc.contains(&format!("{status} = ")), "{status}");
    }
    assert!(desc.contains("it may still land"));
    assert!(desc.contains("the chain was asked and doesn't have it"));
    assert!(SRC.contains("Reusing the same key is safe"));
    assert!(SRC.contains("crate::writes::execute::add_uncertain_next(&mut value);"));
}

/// A re-quote at execute is reported at the top level, with whether the floor changed; a swap that was not re-quoted says nothing.
#[test]
fn a_requoted_execute_says_so_and_whether_the_floor_changed() {
    let mut r = result("success");
    r.notes = Some(serde_json::json!({"requote": {
        "auto_requoted": true,
        "previous": {"adapter": "kyber", "min_out": "100", "expected_out": "101"},
        "fresh": {"adapter": "kyber", "min_out": "98", "expected_out": "99"},
    }}));
    let mut v = serde_json::to_value(crate::pipeline::ExecOutcome::Executed(r)).unwrap();
    flag_requote(&mut v);
    assert_eq!(v["requoted"], true, "{v}");
    assert_eq!(v["min_out_changed"], true);
    assert_eq!(v["notes"]["requote"]["fresh"]["min_out"], "98");

    let mut r = result("success");
    r.notes = Some(serde_json::json!({"requote": {
        "approval_requote": true,
        "approved_min_out": "100",
        "fresh_min_out": "120",
        "effective_min_out": "100",
    }}));
    let mut v = serde_json::to_value(r).unwrap();
    flag_requote(&mut v);
    assert_eq!(v["requoted"], true);
    assert_eq!(v["min_out_changed"], false);

    let mut v = serde_json::to_value(result("success")).unwrap();
    flag_requote(&mut v);
    assert!(v.get("requoted").is_none() && v.get("min_out_changed").is_none());

    const SRC: &str = include_str!("../tools/write_tools.rs");
    assert!(SRC.contains("crate::writes::execute::flag_requote(&mut value);"));
    let at = SRC.find("WRITE-PIPELINE step 2.").unwrap();
    let desc = &SRC[at..at + SRC[at..].find("\"\n    )]").unwrap()];
    assert!(desc.contains("`requoted: true`") && desc.contains("min_out_changed"));
    // It promises only what execute_action does: the execute-time re-quote.
    assert!(!desc.contains("approved_min_out") && !desc.contains("re-quote at approval"));
}
