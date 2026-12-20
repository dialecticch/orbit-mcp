//! health_check's short default: each cut applies only when its part says "fine"; a part that is
//! wrong, partial, stale or unreadable is never cut; field order and names stay.

use super::health_short::{Ordered, short_answer, shorten};
use serde_json::{Value, json};

fn answer(machine: Value, heartbeats: Value, compose: Value) -> Ordered {
    Ordered(vec![
        ("version".into(), json!("0.1.19+abc")),
        ("build".into(), json!("read-write")),
        ("compose".into(), compose),
        (
            "reliability".into(),
            json!({"heartbeats": heartbeats, "loss_check": {"ok": true}}),
        ),
        ("machines".into(), json!([machine])),
    ])
}
fn fine_machine() -> Value {
    json!({"name": "base", "root_matches": true, "onchain_root": "0x01", "library_root": "0x01",
        "root_state_note": "matches", "gas_status": {"ready": true, "status": "healthy",
        "operator": {"balance": "1"}, "guardian": {"balance": "1"}}})
}
fn fine_compose() -> Value {
    json!({"in_process_transpiler": true, "assets_present": true, "detail": "ready"})
}
fn ok_beat(svc: &str) -> Value {
    json!({"service": svc, "status": "ok", "stale": false})
}
fn get<'a>(a: &'a Ordered, k: &str) -> &'a Value {
    &a.0.iter().find(|(x, _)| x == k).unwrap().1
}

#[test]
fn a_fine_answer_is_cut_and_says_what_was_cut() {
    let mut a = answer(
        fine_machine(),
        json!([ok_beat("mcp"), ok_beat("watchdog")]),
        fine_compose(),
    );
    let cut = shorten(&mut a);
    assert_eq!(
        cut,
        vec![
            "compose.detail",
            "reliability.heartbeats",
            "machines.gas_status",
            "machines.roots"
        ]
    );
    let m = &get(&a, "machines")[0];
    assert_eq!(m["gas_status"], json!({"ready": true, "status": "healthy"}));
    assert!(m.get("onchain_root").is_none() && m["root_matches"] == true);
    assert_eq!(get(&a, "reliability")["heartbeats"], json!([]));
    assert!(get(&a, "compose").get("detail").is_none());
}

#[test]
fn gas_that_isnt_ready_is_never_cut() {
    let mut m = fine_machine();
    m["gas_status"]["ready"] = json!(false);
    m["gas_status"]["status"] = json!("low");
    let mut a = answer(m.clone(), json!([]), fine_compose());
    shorten(&mut a);
    assert_eq!(get(&a, "machines")[0]["gas_status"], m["gas_status"]);
}

#[test]
fn roots_that_dont_match_are_never_cut() {
    let mut m = fine_machine();
    m["root_matches"] = json!(false);
    m["onchain_root"] = json!("0x02");
    let mut a = answer(m, json!([]), fine_compose());
    let cut = shorten(&mut a);
    assert!(!cut.contains(&"machines.roots"));
    let kept = &get(&a, "machines")[0];
    assert_eq!(kept["onchain_root"], "0x02");
    assert_eq!(kept["library_root"], "0x01");
    assert_eq!(kept["root_state_note"], "matches");
}

#[test]
fn a_heartbeat_that_isnt_ok_is_never_cut() {
    for status in ["stale", "failing", "never_beat", "starting"] {
        let bad = json!({"service": "watchdog", "status": status, "stale": true});
        let mut a = answer(
            fine_machine(),
            json!([ok_beat("mcp"), bad.clone()]),
            fine_compose(),
        );
        shorten(&mut a);
        assert_eq!(
            get(&a, "reliability")["heartbeats"],
            json!([bad]),
            "{status}"
        );
    }
}

#[test]
fn compose_that_isnt_fully_available_keeps_its_explanation() {
    for (t, assets) in [(false, true), (true, false)] {
        let c = json!({"in_process_transpiler": t, "assets_present": assets, "detail": "why"});
        let mut a = answer(fine_machine(), json!([]), c.clone());
        let cut = shorten(&mut a);
        assert!(!cut.contains(&"compose.detail"));
        assert_eq!(get(&a, "compose"), &c);
    }
}

/// Same fields in the same order (version and build first), `left_out` last; nothing cut, no
/// `left_out`.
#[test]
fn the_short_answer_keeps_every_field_in_order() {
    let a = answer(fine_machine(), json!([ok_beat("mcp")]), fine_compose());
    let short: Ordered = serde_json::from_str(&short_answer(&a)).unwrap();
    let keys: Vec<&str> = short.0.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(
        keys,
        [
            "version",
            "build",
            "compose",
            "reliability",
            "machines",
            "left_out"
        ]
    );
    let mut m = fine_machine();
    m["gas_status"]["ready"] = json!(false);
    m["root_matches"] = json!(false);
    let c = json!({"in_process_transpiler": false, "assets_present": true, "detail": "why"});
    let nothing = answer(m, json!([]), c);
    let short: Ordered = serde_json::from_str(&short_answer(&nothing)).unwrap();
    assert!(short.0.iter().all(|(k, _)| k != "left_out"));
}
