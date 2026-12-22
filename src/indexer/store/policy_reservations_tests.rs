use super::*;
fn reservation(machine: &str, id: &str, value: &str) -> SpendRow {
    SpendRow {
        machine: machine.into(),
        ref_id: id.into(),
        notional_raw: value.into(),
        ts_unix: 100,
        kind: "increase".into(),
        recipient: Some("recipient".into()),
    }
}
fn store() -> IndexerStore {
    IndexerStore::open(Path::new(":memory:")).unwrap()
}

#[test]
fn a_reservation_counts_in_daily_recipient_and_fleet_cadence_before_broadcast() {
    let s = store();
    s.reserve_policy(&reservation("a", "one", "70")).unwrap();
    s.reserve_policy(&reservation("b", "two", "20")).unwrap();
    assert_eq!(s.spends_since("a", 0).unwrap()[0].notional_raw, "70");
    assert_eq!(
        s.spends_since("a", 0).unwrap()[0].recipient.as_deref(),
        Some("recipient")
    );
    assert_eq!(s.charge_ts("a", "one").unwrap(), Some(100));
    assert_eq!(s.executions_since_all(0).unwrap(), 2);
    assert_eq!(s.executions_since("a", 0).unwrap(), 1);
    assert!(s.reserve_policy(&reservation("a", "one", "70")).is_err());
}
#[test]
fn a_zero_deployment_charge_still_reserves_cadence() {
    let s = store();
    let mut row = reservation("a", "exit", "0");
    row.kind = "decrease".into();
    s.reserve_policy(&row).unwrap();
    assert_eq!(s.spends_since("a", 0).unwrap()[0].notional_raw, "0");
    assert_eq!(s.executions_since("a", 0).unwrap(), 1);
    assert_eq!(s.executions_since_all(0).unwrap(), 1);
}
#[test]
fn committing_does_not_double_charge_or_double_count_cadence() {
    let s = store();
    s.reserve_policy(&reservation("a", "one", "70")).unwrap();
    s.conn.execute("INSERT INTO executions(idempotency_key,machine,initiator,sim_receipt_id,status,decoded_events_json,result_json,ts_unix) VALUES('one','a','agent','sim','success','[]','{}',100)",[]).unwrap();
    assert_eq!(s.executions_since_all(0).unwrap(), 1);
    s.commit_policy_reservation("a", "one").unwrap();
    s.commit_policy_reservation("a", "one").unwrap();
    assert_eq!(s.spends_since("a", 0).unwrap().len(), 1);
    assert_eq!(s.executions_since_all(0).unwrap(), 1);
    assert_eq!(
        s.release_spend("a", "one", 101).unwrap().as_deref(),
        Some("70")
    );
}
#[test]
fn failed_commit_keeps_the_exact_authorized_amount_reserved() {
    let s = store();
    s.reserve_policy(&reservation("a", "one", "70")).unwrap();
    s.conn.execute_batch("CREATE TRIGGER fail_spend BEFORE INSERT ON policy_spend BEGIN SELECT RAISE(ABORT, 'disk write refused'); END;").unwrap();
    assert!(s.commit_policy_reservation("a", "one").is_err());
    assert_eq!(s.spends_since("a", 0).unwrap()[0].notional_raw, "70");
    assert_eq!(s.executions_since_all(0).unwrap(), 1);
}
#[test]
fn proven_non_execution_releases_a_reservation_and_allows_same_id_retry() {
    let s = store();
    s.reserve_policy(&reservation("a", "one", "70")).unwrap();
    assert_eq!(
        s.release_spend("a", "one", 101).unwrap().as_deref(),
        Some("70")
    );
    assert!(s.spends_since("a", 0).unwrap().is_empty());
    assert_eq!(s.executions_since_all(0).unwrap(), 0);
    s.reserve_policy(&reservation("a", "one", "70")).unwrap();
}
#[test]
fn recovery_clears_only_unstarted_holds_not_unknown_sends() {
    let d = tempfile::tempdir().unwrap();
    let db = d.path().join("state.sqlite");
    let s = IndexerStore::open(&db).unwrap();
    s.reserve_policy(&reservation("a", "unstarted", "10"))
        .unwrap();
    s.reserve_policy(&reservation("a", "unknown", "70"))
        .unwrap();
    s.conn.execute("INSERT INTO operations(id,machine,kind,status,detail_json,created_unix,updated_unix) VALUES('unknown','a','manage','send_unconfirmed','{}',100,100)",[]).unwrap();
    drop(s);
    let s = IndexerStore::open(&db).unwrap();
    s.clear_unstarted_policy_reservations().unwrap();
    let rows = s.spends_since("a", 0).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].ref_id, "unknown");
}

#[cfg(feature = "write")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn independent_clients_cannot_both_spend_the_same_headroom() {
    let d = tempfile::tempdir().unwrap();
    let db = d.path().join("state.sqlite");
    let a = IndexerStore::open(&db).unwrap();
    let b = IndexerStore::open(&db).unwrap();
    let gate_path = d.path().join("policy.lock");
    let mut tasks = Vec::new();
    for (s, id) in [(a, "one"), (b, "two")] {
        let gate = crate::writes::send_gate::SendGate::at(gate_path.clone());
        tasks.push(tokio::spawn(async move {
            let _guard = gate.lock().await.unwrap();
            let spent: u64 = s
                .spends_since("a", 0)
                .unwrap()
                .iter()
                .map(|r| r.notional_raw.parse::<u64>().unwrap())
                .sum();
            if spent + 70 > 100 || s.executions_since_all(0).unwrap() >= 1 {
                return false;
            }
            tokio::task::yield_now().await;
            s.reserve_policy(&reservation("a", id, "70")).unwrap();
            true
        }));
    }
    let mut accepted = 0;
    for t in tasks {
        accepted += usize::from(t.await.unwrap());
    }
    assert_eq!(accepted, 1);
}
#[test]
fn identical_intent_reuses_its_hold_and_different_intent_is_refused() {
    let s = store();
    assert_eq!(
        s.reserve_or_reuse_policy(&reservation("a", "k", "70"))
            .unwrap(),
        Hold::Created
    );
    assert_eq!(
        s.reserve_or_reuse_policy(&reservation("a", "k", "70"))
            .unwrap(),
        Hold::Reused
    );
    let err = s
        .reserve_or_reuse_policy(&reservation("a", "k", "71"))
        .unwrap_err()
        .to_string();
    assert!(err.contains("different"), "{err}");
    assert!(err.contains("nothing was sent"), "{err}");
    assert_eq!(
        s.spends_since("a", 0).unwrap().len(),
        1,
        "one hold, never two"
    );
}

/// A transfer held before Orbit noted the recipient, and tried again after the update.
#[test]
fn a_hold_without_a_recipient_is_reused_and_takes_the_retrys() {
    let s = store();
    let to = |to: &str| SpendRow {
        recipient: Some(to.into()),
        ..reservation("a", "k", "70")
    };
    let unnamed = SpendRow {
        recipient: None,
        ..reservation("a", "k", "70")
    };
    s.reserve_policy(&unnamed).unwrap();
    assert_eq!(s.spends_since("a", 0).unwrap()[0].recipient, None);
    // Another amount is still another action.
    let mut other = to("0xaa");
    other.notional_raw = "71".into();
    assert!(s.reserve_or_reuse_policy(&other).is_err());
    assert_eq!(
        s.reserve_or_reuse_policy(&to("0xaa")).unwrap(),
        Hold::Reused
    );
    let rows = s.spends_since("a", 0).unwrap();
    assert_eq!(rows.len(), 1, "one hold, never two");
    assert_eq!(rows[0].recipient.as_deref(), Some("0xaa"));
    // From here on it is a transfer to that address only.
    for different in [to("0xbb"), unnamed] {
        let err = s.reserve_or_reuse_policy(&different).unwrap_err();
        assert!(err.to_string().contains("nothing was sent"), "{err}");
    }
    assert_eq!(
        s.reserve_or_reuse_policy(&to("0xaa")).unwrap(),
        Hold::Reused
    );
    s.commit_policy_reservation("a", "k").unwrap();
    let rows = s.spends_since("a", 0).unwrap();
    assert_eq!(rows[0].recipient.as_deref(), Some("0xaa"), "{rows:?}");
}

/// A retry reusing a hold refreshes its time, and a send made under it is
/// charged even if reconcile released the hold meanwhile.
#[test]
fn a_send_under_a_reused_hold_is_charged_even_if_the_hold_was_released_meanwhile() {
    let s = store();
    s.reserve_policy(&reservation("a", "one", "70")).unwrap();
    let mut retry = reservation("a", "one", "70");
    retry.ts_unix = 200;
    assert_eq!(s.reserve_or_reuse_policy(&retry).unwrap(), Hold::Reused);
    assert_eq!(
        s.charge_ts("a", "one").unwrap(),
        Some(200),
        "counted now, not then"
    );
    s.discard_policy_reservation("a", "one").unwrap();
    s.commit_attempt_spend(&retry).unwrap();
    s.commit_attempt_spend(&retry).unwrap();
    let rows = s.spends_since("a", 0).unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(
        (rows[0].kind.as_str(), rows[0].notional_raw.as_str()),
        ("increase", "70")
    );
    // With the hold still present, the commit moves it (no second row).
    s.reserve_policy(&reservation("a", "two", "30")).unwrap();
    s.commit_attempt_spend(&reservation("a", "two", "30"))
        .unwrap();
    assert_eq!(s.spends_since("a", 0).unwrap().len(), 2);
}

/// Charges and releases are netted per operation: a send after an earlier
/// released charge is charged again, and can be released again.
#[test]
fn a_send_after_a_released_charge_is_charged_again() {
    let s = store();
    let net = |s: &IndexerStore| -> i64 {
        s.spends_since("a", 0)
            .unwrap()
            .iter()
            .map(|r| if r.kind == "release" { -1 } else { 1 })
            .sum()
    };
    s.reserve_policy(&reservation("a", "one", "70")).unwrap();
    s.commit_policy_reservation("a", "one").unwrap();
    assert_eq!(
        s.release_spend("a", "one", 101).unwrap().as_deref(),
        Some("70")
    );
    assert_eq!(net(&s), 0);

    // A retry under the same ID, sent through the pipeline's commit.
    let mut retry = reservation("a", "one", "70");
    retry.ts_unix = 200;
    assert_eq!(s.reserve_or_reuse_policy(&retry).unwrap(), Hold::Created);
    s.commit_attempt_spend(&retry).unwrap();
    s.commit_attempt_spend(&retry).unwrap();
    assert_eq!(net(&s), 1, "the second send counts, once");

    assert_eq!(
        s.release_spend("a", "one", 300).unwrap().as_deref(),
        Some("70")
    );
    assert_eq!(net(&s), 0);
    assert_eq!(
        s.release_spend("a", "one", 301).unwrap(),
        None,
        "never twice"
    );

    // And through reconcile's commit of a settled hold.
    s.reserve_policy(&reservation("a", "one", "70")).unwrap();
    s.commit_policy_reservation("a", "one").unwrap();
    s.commit_policy_reservation("a", "one").unwrap();
    assert_eq!(net(&s), 1);
}
