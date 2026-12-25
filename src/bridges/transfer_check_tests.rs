use super::*;
use alloy::primitives::Address;

fn row(id: &str, status: &str, detail_json: String) -> OperationRow {
    OperationRow {
        id: id.into(),
        machine: "sender".into(),
        kind: "bridge".into(),
        status: status.into(),
        reason_code: None,
        reason: None,
        remediation: None,
        tx_hash: None,
        detail_json,
        created_unix: 1,
        updated_unix: 1,
    }
}

/// Two wallets of one person on Base and Ethereum, and a third nobody sends to.
fn settings() -> Settings {
    let mut s = crate::setup::requirements::tests_support::demo_settings(false);
    let any = s.machines.pop_first().unwrap().1;
    s.machines.clear();
    for (name, chain, b) in [
        ("sender", "base", 0x61),
        ("receiver", "mainnet", 0x61),
        ("other", "mainnet", 0x62),
    ] {
        let mut cfg = any.clone();
        cfg.chain = chain.into();
        cfg.safe = Address::repeat_byte(b);
        cfg.bridge_intents.clear();
        s.machines.insert(name.into(), cfg);
    }
    s
}

fn detail(recipient: Option<Address>, target: &str) -> String {
    let mut v: serde_json::Value =
        serde_json::from_str(&sent_without_an_answer("base", "mainnet")).unwrap();
    v["call"]["order"]["recipient"] = serde_json::json!(recipient);
    v["broadcast_probe"]["target"] = target.into();
    v.to_string()
}

fn said(rows: &[OperationRow]) -> Vec<(String, TransferCheck)> {
    let dir = tempfile::tempdir().unwrap();
    let store = IndexerStore::open(&dir.path().join("t.db")).unwrap();
    for r in rows {
        store.record_operation(r).unwrap();
    }
    transfer_checks(&store, &settings()).into_iter().collect()
}

#[test]
fn both_wallets_of_a_transfer_without_an_outcome_say_so() {
    use TransferCheck::{Checking, NotFound, Unknown};
    let to = Some(Address::repeat_byte(0x61));
    let both = |c| vec![("receiver".to_string(), c), ("sender".to_string(), c)];
    assert_eq!(said(&[]), []);
    for (status, check) in [
        ("pending", Checking),
        ("send_unconfirmed", Checking),
        ("manual_check_required", NotFound),
    ] {
        assert_eq!(
            said(&[row("a", status, detail(to, "mainnet"))]),
            both(check)
        );
    }
    // The one that couldn't be found wins over one still checked.
    let rows = [
        row("a", "manual_check_required", detail(to, "mainnet")),
        row("b", "pending", detail(to, "mainnet")),
    ];
    assert_eq!(said(&rows), both(NotFound));
    // To an address that isn't connected here: the sender alone.
    let away = detail(Some(Address::repeat_byte(0x99)), "mainnet");
    let sender = |c| vec![("sender".to_string(), c)];
    assert_eq!(said(&[row("a", "pending", away)]), sender(Checking));
    // A record that can't be read is said, not passed over.
    assert_eq!(said(&[row("a", "pending", "{".into())]), sender(Unknown));
}

#[test]
fn a_settled_known_or_rehearsed_transfer_says_nothing() {
    let to = Some(Address::repeat_byte(0x61));
    let settled = |status: &str| row("a", status, detail(to, "mainnet"));
    for status in ["executed", "executed_attested", "refunded", "dropped"] {
        assert_eq!(said(&[settled(status)]), [], "{status}");
    }
    let mut known = settled("pending");
    known.tx_hash = Some(format!("0x{}", "ab".repeat(32)));
    assert_eq!(said(&[known]), []);
    assert_eq!(said(&[row("a", "pending", detail(to, "dev"))]), []);
}
