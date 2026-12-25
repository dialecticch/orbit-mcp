use super::*;

fn row(id: &str, status: &str, at: i64, earlier: Option<&str>, closes: bool) -> OperationRow {
    let mut detail = json!({"kind": "swap"});
    if let Some(earlier) = earlier {
        detail["broadcast_probe"] = json!({
            "from": "0x1111111111111111111111111111111111111111", "chain": "base", "nonce": 4,
            "target": "mainnet", "instead_of": [format!("0x{}", "07".repeat(32))],
            "earlier_transfer": earlier, "closes": closes,
            "earlier_transfer_final": status != st::PENDING});
    }
    OperationRow {
        id: id.into(),
        machine: "demo".into(),
        kind: "execute".into(),
        status: status.into(),
        reason_code: None,
        reason: None,
        remediation: None,
        tx_hash: None,
        detail_json: detail.to_string(),
        created_unix: at,
        updated_unix: at,
    }
}

fn titles(rows: &[OperationRow]) -> Vec<String> {
    items(rows, |_| Some("base".into()))
        .into_iter()
        .map(|i| i.title)
        .collect()
}

#[test]
fn an_action_that_was_not_carried_out_needs_the_person() {
    for (status, says) in [(st::PENDING, "final yet"), (st::NEVER_BROADCAST, "instead")] {
        let rows = [row("a", status, 10, Some("succeeded"), true)];
        let item = items(&rows, |_| None).remove(0);
        assert_eq!((item.kind, item.title.as_str()), ("notice", CLOSE_TITLE));
        assert!(item.detail.unwrap().contains(says), "{status}");
    }
    let failed = [row("a", st::NEVER_BROADCAST, 10, Some("failed"), false)];
    assert_eq!(titles(&failed), [TITLE]);
}

#[test]
fn it_goes_once_it_is_settled() {
    let lost = row("a", st::NEVER_BROADCAST, 10, Some("succeeded"), true);
    // Cleared by the person, or settled by age.
    let cleared = OperationRow {
        status: st::SETTLED.into(),
        ..lost.clone()
    };
    assert!(titles(&[cleared]).is_empty());
    // Asked for again: the row is the new attempt's.
    assert!(titles(&[row("a", st::PENDING, 20, None, true)]).is_empty());
    // The same action went through later under another key. An earlier one doesn't count.
    let done = |at| row("b", st::EXECUTED, at, None, true);
    assert!(titles(&[lost.clone(), done(20)]).is_empty());
    assert_eq!(titles(&[lost, done(5)]), [CLOSE_TITLE]);
}
