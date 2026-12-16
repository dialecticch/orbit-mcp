use alloy::primitives::{Address, address};
use serde_json::json;

use super::*;

const OP: Address = address!("00000000000000000000000000000000000000a1");
const GU: Address = address!("00000000000000000000000000000000000000b2");
const AGENT: Address = address!("00000000000000000000000000000000000000c3");

fn row(hyperliquid: bool) -> WaitingStop {
    WaitingStop {
        safe: "base-main".into(),
        chain: "base".into(),
        safe_tx_hash: "0x01".into(),
        tx_builder_json: json!({"transactions": []}),
        safe_app_url: None,
        prepared_unix: 1,
        removed: vec![
            Key {
                address: OP,
                role: Role::Operator,
                own: true,
            },
            Key {
                address: GU,
                role: Role::Guardian,
                own: true,
            },
        ],
        still_able: vec![],
        hyperliquid_names: if hyperliquid {
            vec!["orbit".into()]
        } else {
            vec![]
        },
    }
}

fn roles(ops: &[Address], gus: &[Address]) -> OnChainRoles {
    OnChainRoles {
        operators: ops.iter().copied().collect(),
        guardians: gus.iter().copied().collect(),
    }
}

fn hl_listed(names: &[&str]) -> HyperliquidSide {
    HyperliquidSide::Read(HyperliquidRead {
        listed: names
            .iter()
            .map(|n| Signer {
                address: AGENT,
                name: (*n).into(),
            })
            .collect(),
        own_agent: AGENT,
    })
}

// Condition 1: a module that couldn't be read back is never "removed".
#[test]
fn unread_module_is_unchecked_never_done() {
    let r = row(false);
    let (v, drop) = check_view(
        "Base",
        &r,
        None,
        &HyperliquidSide::NotHyperEvm,
        &OrdersRead::NotRead,
    );
    assert!(!drop);
    assert_eq!(v["module"]["state"], "unchecked");
    assert_ne!(v["state"], "done");
    assert!(!after(&r, None, &HyperliquidSide::NotHyperEvm).module_keys_gone);
}

#[test]
fn module_done_only_when_read_back_shows_keys_gone() {
    let r = row(false);
    let still = roles(&[OP], &[]);
    let (v, drop) = check_view(
        "Base",
        &r,
        Some(&still),
        &HyperliquidSide::NotHyperEvm,
        &OrdersRead::NotRead,
    );
    assert!(!drop);
    assert_eq!(v["module"]["state"], "waiting");
    let gone = roles(&[], &[]);
    let (v, drop) = check_view(
        "Base",
        &r,
        Some(&gone),
        &HyperliquidSide::NotHyperEvm,
        &OrdersRead::NotRead,
    );
    assert!(drop);
    assert_eq!(v["state"], "done");
    assert!(
        v["module"]["sentence"]
            .as_str()
            .unwrap()
            .contains("removed on Base")
    );
}

#[test]
fn keys_left_listed_when_done() {
    let mut r = row(false);
    r.still_able = vec![Key {
        address: AGENT,
        role: Role::Guardian,
        own: false,
    }];
    let (v, _) = check_view(
        "Base",
        &r,
        Some(&roles(&[], &[AGENT])),
        &HyperliquidSide::NotHyperEvm,
        &OrdersRead::NotRead,
    );
    let left = v["module"]["keys_left"].as_str().unwrap();
    assert!(left.starts_with("Still able to act in your wallet on Base:"));
    assert!(left.contains("can pause"));
}

// Condition 2: an orders read that failed never says "done" on Hyperliquid.
#[test]
fn unreadable_orders_refuse_done() {
    let r = row(true);
    let gone = roles(&[], &[]);
    let (v, drop) = check_view(
        "HyperEVM",
        &r,
        Some(&gone),
        &hl_listed(&[]),
        &OrdersRead::Unreadable,
    );
    assert!(!drop);
    assert_eq!(v["hyperliquid"]["state"], "orders_unreadable");
    assert_ne!(v["state"], "done");
}

#[test]
fn hyperliquid_unreadable_is_pending_not_removed() {
    let r = row(true);
    let (v, drop) = check_view(
        "HyperEVM",
        &r,
        Some(&roles(&[], &[])),
        &HyperliquidSide::Unreadable,
        &OrdersRead::NotRead,
    );
    assert!(!drop);
    assert_eq!(v["hyperliquid"]["state"], "pending");
    assert_eq!(v["hyperliquid"]["buttons"], json!(["Check again"]));
    assert!(
        v["hyperliquid"]["sentence"]
            .as_str()
            .unwrap()
            .ends_with("Press Check again to see if it's done.")
    );
}

#[test]
fn hyperliquid_still_listed_after_module_done() {
    let r = row(true);
    let (v, drop) = check_view(
        "HyperEVM",
        &r,
        Some(&roles(&[], &[])),
        &hl_listed(&["Orbit"]),
        &OrdersRead::NotRead,
    );
    assert!(!drop);
    assert_eq!(v["hyperliquid"]["state"], "still_listed");
    assert_eq!(
        v["hyperliquid"]["buttons"],
        json!(["Check again", "Prepare it again"])
    );
}

// N2: the done text lists the orders Orbit placed and can find; never claims an empty book.
#[test]
fn hyperliquid_done_lists_orders_and_never_claims_empty_book() {
    let r = row(true);
    let gone = roles(&[], &[]);
    let (v, drop) = check_view(
        "HyperEVM",
        &r,
        Some(&gone),
        &hl_listed(&[]),
        &OrdersRead::Resting(vec![7, 9]),
    );
    assert!(drop);
    let s = v["hyperliquid"]["sentence"].as_str().unwrap();
    assert!(s.contains("Orders Orbit placed and can find"));
    assert!(s.contains("order 7, order 9"));
    let (v, _) = check_view(
        "HyperEVM",
        &r,
        Some(&gone),
        &hl_listed(&[]),
        &OrdersRead::Resting(vec![]),
    );
    let s = v["hyperliquid"]["sentence"]
        .as_str()
        .unwrap()
        .to_lowercase();
    assert!(!s.contains("no open orders") && !s.contains("book is empty"));
    assert!(s.contains("can't find any order it placed"));
}

// N1: a NoStep passes through as its own state, not as a plan.
#[test]
fn no_step_passes_through() {
    let v = no_step_view("Base", &NoStep::HyperliquidUnreadable);
    assert_eq!(v["state"], "unreadable");
    let v = no_step_view(
        "Base",
        &NoStep::HyperliquidNameUnremovable {
            names: vec!["x y".into()],
            removed: vec![],
        },
    );
    assert_eq!(v["state"], "hyperliquid_name_unremovable");
    let v = no_step_view(
        "Base",
        &NoStep::NothingToRemove {
            still_able: vec![Key {
                address: OP,
                role: Role::Operator,
                own: false,
            }],
            hyperliquid_still_able: vec![],
        },
    );
    assert_eq!(v["state"], "nothing_to_remove");
    assert!(
        v["other_keys"]
            .as_str()
            .unwrap()
            .contains("still able to act")
    );
}

#[test]
fn close_first_is_one_line_never_blocking() {
    assert_eq!(close_first(&[]), None);
    assert_eq!(
        close_first(&["Savings".into()]).unwrap(),
        "If Savings still holds money, close it first. After this step Orbit can't move money out of it; you'd do it in the Safe app."
    );
    assert!(
        close_first(&["A".into(), "B".into()])
            .unwrap()
            .starts_with("If any of these packages")
    );
}

#[test]
fn raw_action_names_core_writer() {
    assert!(raw_action().contains(&hl::CORE_WRITER.to_string()));
    assert!(raw_action().contains("Remove Orbit's Hyperliquid key"));
}

#[test]
fn records_keep_one_row_per_safe_and_forget() {
    let dir = tempfile::tempdir().unwrap();
    remember(dir.path(), row(false)).unwrap();
    let mut second = row(true);
    second.safe_tx_hash = "0x02".into();
    remember(dir.path(), second).unwrap();
    let rows = waiting(dir.path());
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].safe_tx_hash, "0x02");
    let item = need_item(&rows[0]);
    assert_eq!(item.id, "stop-for-good:base-main");
    assert_eq!(item.kind, "signature");
    forget(dir.path(), "base-main").unwrap();
    assert!(waiting(dir.path()).is_empty());
}

#[test]
fn damaged_records_are_never_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("owner-page").join("stop-for-good.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"not json").unwrap();
    assert!(waiting(dir.path()).is_empty());
    assert!(remember(dir.path(), row(false)).is_err());
    assert!(forget(dir.path(), "base-main").is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"not json");
}

#[test]
fn body_rejects_unknown_fields() {
    assert!(serde_json::from_value::<Body>(json!({"action": "prepare", "safe": "a"})).is_ok());
    assert!(
        serde_json::from_value::<Body>(json!({"action": "prepare", "safe": "a", "calls": []}))
            .is_err()
    );
    assert!(serde_json::from_value::<Body>(json!({"action": "sign", "safe": "a"})).is_err());
}

// N3 and condition 2: a record or book that can't be read is never "no orders".
#[test]
fn orders_read_fails_closed() {
    let mut placed = std::collections::BTreeMap::new();
    placed.insert(
        0u32,
        std::collections::BTreeMap::from([(5u64, 1u64), (6, 1)]),
    );
    assert_eq!(
        orders_read(Err("corrupt"), Ok(&[5])),
        OrdersRead::Unreadable
    );
    assert_eq!(
        orders_read(Ok(&placed), Err("down")),
        OrdersRead::Unreadable
    );
    assert_eq!(
        orders_read(Ok(&placed), Ok(&[6, 8])),
        OrdersRead::Resting(vec![6])
    );
}

// One all-or-nothing box on the page, so the line asks for that box.
#[test]
fn other_keys_line_names_the_one_box() {
    let keys = [Key {
        address: OP,
        role: Role::Operator,
        own: false,
    }];
    let line = other_keys("Base", &keys, &[]).unwrap();
    assert!(line.ends_with("Tick the box to remove them too."));
    assert!(!line.contains("Tick any"));
    assert_eq!(other_keys("Base", &[], &[]), None);
}
