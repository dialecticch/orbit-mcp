//! The agent's first action on a live network waits for protection.
use super::*;
use alloy::primitives::Address;

const GUARDIAN: Address = Address::repeat_byte(0x99);

/// The rule against an empty ledger and a network that never answers.
async fn chk(
    s: &Settings,
    machine: &str,
    cfg: &MachineConfig,
    now: i64,
) -> Result<(), &'static str> {
    let store = std::sync::Mutex::new(
        crate::indexer::IndexerStore::open(&s.state_dir().join("ledger.db")).unwrap(),
    );
    check(s, &store, &dead_provider(), machine, cfg, now).await
}

fn dead_provider() -> impl alloy::providers::Provider {
    alloy::providers::ProviderBuilder::new().connect_http("http://127.0.0.1:1".parse().unwrap())
}

fn settings(dir: &Path, guardian: bool) -> (Settings, MachineConfig) {
    let toml = format!(
        r#"
[rpc_urls]
mainnet = "http://127.0.0.1:1"

[safes.demo]
chain = "mainnet"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
{guardian}
"#,
        guardian = if guardian {
            format!("guardian_address = \"{GUARDIAN}\"")
        } else {
            String::new()
        }
    );
    let mut s: Settings = toml::from_str(&toml).unwrap();
    s.state_dir = Some(dir.to_path_buf());
    let cfg = s.machines["demo"].clone();
    (s, cfg)
}

fn scope(cfg: &MachineConfig) -> crate::watchdog_runtime::Scope {
    crate::watchdog_runtime::Scope {
        chain_id: 1,
        safe: cfg.safe,
        module: cfg.module,
        guardian: GUARDIAN,
    }
}

/// The watchdog's cycle, healthy for `healthy` scopes only.
fn cycle(dir: &Path, cfg: &MachineConfig, healthy: bool) {
    let s = scope(cfg);
    crate::watchdog_runtime::record_scoped(
        dir,
        "d",
        vec![s.clone()],
        (!healthy).then(|| "guardian has no gas for a pause".to_string()),
        Some(if healthy { vec![s] } else { vec![] }),
    )
    .unwrap();
}

#[tokio::test]
async fn no_protection_holds_the_first_action() {
    let dir = tempfile::tempdir().unwrap();
    // No guardian at all.
    let (s, cfg) = settings(dir.path(), false);
    assert_eq!(
        chk(&s, "demo", &cfg, chrono::Utc::now().timestamp()).await,
        Err(PROTECTION_FIRST)
    );
    // A guardian, but the watchdog isn't watching (or found it without gas).
    let (s, cfg) = settings(dir.path(), true);
    assert_eq!(
        chk(&s, "demo", &cfg, chrono::Utc::now().timestamp()).await,
        Err(PROTECTION_FIRST)
    );
    cycle(dir.path(), &cfg, false);
    assert_eq!(
        chk(&s, "demo", &cfg, chrono::Utc::now().timestamp()).await,
        Err(PROTECTION_FIRST)
    );
    assert!(!established(dir.path(), "demo", &cfg));
    assert!(!PROTECTION_FIRST.contains("owners"));
}

#[tokio::test]
async fn live_protection_lets_it_through_and_is_remembered() {
    let dir = tempfile::tempdir().unwrap();
    let (s, cfg) = settings(dir.path(), true);
    cycle(dir.path(), &cfg, true);
    assert_eq!(
        chk(&s, "demo", &cfg, chrono::Utc::now().timestamp()).await,
        Ok(())
    );
    assert!(established(dir.path(), "demo", &cfg));
    // A watchdog that lags later doesn't hold the next action.
    cycle(dir.path(), &cfg, false);
    assert_eq!(
        chk(&s, "demo", &cfg, chrono::Utc::now().timestamp()).await,
        Ok(())
    );
    // Another Safe is not covered by this one's marker.
    assert!(!established(dir.path(), "other", &cfg));
}

#[test]
fn protections_own_steps_payments_and_exits_are_never_held() {
    let swap = r#"{"kind":"swap"}"#;
    assert!(!exempt("swap", swap, "k1", false, false), "a swap waits");
    assert!(!exempt(
        "manage_position",
        r#"{"kind":"manage_position","mgmt_action":"morpho.deposit.USDC"}"#,
        "k1",
        false,
        false
    ));
    // Funding the guardian is a corridor transfer.
    assert!(exempt(
        "manage_position",
        r#"{"kind":"manage_position","mgmt_action":"ops.transfer_to_address.ETH"}"#,
        "k1",
        false,
        false
    ));
    assert!(exempt(
        "swap",
        swap,
        &format!("{}op-1", crate::writes::protection_budget::PREFIX),
        false,
        false
    ));
    assert!(exempt("swap", swap, "k1", true, false), "a plan payment");
    assert!(exempt("swap", swap, "k1", false, true), "an evidenced exit");
}

/// The gate sits in the one send path, after the target gate (whose
/// refusals answer first) and before anything is signed.
#[test]
fn every_live_send_passes_the_gate() {
    const SRC: &str = include_str!("execute.rs");
    let prod = SRC.split("\n#[cfg(test)]").next().unwrap_or(SRC);
    let gate = prod
        .find("crate::writes::protection_first::check(")
        .expect("gate");
    let target = prod.find("// 2. Target gate").expect("target gate");
    let plain = prod
        .find("let plain = ProviderBuilder::new()")
        .expect("provider");
    let key = prod.find("let key = call_key(").expect("call key");
    assert!(target < plain && plain < gate && gate < key);
}

/// The same name pointed at another Safe,
/// module, network or guardian is not established until protection is live
/// for that new scope.
#[tokio::test]
async fn a_reused_name_needs_protection_again() {
    let dir = tempfile::tempdir().unwrap();
    let (s, cfg) = settings(dir.path(), true);
    cycle(dir.path(), &cfg, true);
    assert_eq!(
        chk(&s, "demo", &cfg, chrono::Utc::now().timestamp()).await,
        Ok(())
    );
    assert!(established(dir.path(), "demo", &cfg), "the matching scope");
    let mut changed = Vec::new();
    let mut other = cfg.clone();
    other.safe = Address::repeat_byte(0x11);
    changed.push(other);
    let mut other = cfg.clone();
    other.module = Address::repeat_byte(0x12);
    changed.push(other);
    let mut other = cfg.clone();
    other.chain = "base".into();
    changed.push(other);
    let mut other = cfg.clone();
    other.guardian_address = Some(Address::repeat_byte(0x13));
    changed.push(other);
    // The watchdog no longer reports anything healthy.
    cycle(dir.path(), &cfg, false);
    for other in changed {
        assert!(!established(dir.path(), "demo", &other), "{other:?}");
        assert_eq!(
            chk(&s, "demo", &other, chrono::Utc::now().timestamp()).await,
            Err(PROTECTION_FIRST)
        );
    }
    // Live for the new scope: established for it, and no longer the old.
    let mut moved = cfg.clone();
    moved.safe = Address::repeat_byte(0x11);
    let new_scope = crate::watchdog_runtime::Scope {
        safe: moved.safe,
        ..scope(&cfg)
    };
    crate::watchdog_runtime::record_scoped(
        dir.path(),
        "d",
        vec![new_scope.clone()],
        None,
        Some(vec![new_scope]),
    )
    .unwrap();
    assert_eq!(
        chk(&s, "demo", &moved, chrono::Utc::now().timestamp()).await,
        Ok(())
    );
    assert!(established(dir.path(), "demo", &moved));
    assert!(
        !established(dir.path(), "demo", &cfg),
        "the old scope no longer"
    );
}

/// A marker in the first format (no network or guardian), or one that is
/// unreadable or unparsable, never counts.
#[test]
fn an_old_or_broken_marker_is_not_established() {
    let dir = tempfile::tempdir().unwrap();
    let (_s, cfg) = settings(dir.path(), true);
    let path = marker_path(dir.path(), "demo");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        &path,
        serde_json::json!({"safe": cfg.safe, "module": cfg.module, "seen_live_unix": 1})
            .to_string(),
    )
    .unwrap();
    assert!(!established(dir.path(), "demo", &cfg), "today's format");
    std::fs::write(&path, b"not json").unwrap();
    assert!(!established(dir.path(), "demo", &cfg));
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir_all(&path).unwrap();
    assert!(!established(dir.path(), "demo", &cfg), "unreadable");
}

/// An executed-row in the ledger, as the outcome writer records it.
fn executed(
    id: &str,
    chain: &str,
    safe: Address,
    module: Option<Address>,
    summary: serde_json::Value,
) -> crate::indexer::store::OperationRow {
    let mut prov =
        serde_json::json!({"version": 1, "chain": chain, "safe_address": safe, "summary": summary});
    if let Some(m) = module {
        prov["module"] = serde_json::json!(m);
    }
    crate::indexer::store::OperationRow {
        id: id.into(),
        machine: "demo".into(),
        kind: "swap".into(),
        status: crate::reliability::status::EXECUTED.into(),
        reason_code: None,
        reason: None,
        remediation: None,
        tx_hash: Some(format!("{:?}", alloy::primitives::B256::repeat_byte(7))),
        detail_json: serde_json::json!({"activity_provenance": prov}).to_string(),
        created_unix: 1,
        updated_unix: 1,
    }
}

/// A Safe that already had an agent action
/// executed on chain is not held, even with no watchdog,
/// and gets the scoped marker.
#[tokio::test]
async fn an_existing_safe_with_an_executed_action_is_not_held() {
    let dir = tempfile::tempdir().unwrap();
    let (s, cfg) = settings(dir.path(), true);
    let store = std::sync::Mutex::new(
        crate::indexer::IndexerStore::open(&dir.path().join("ledger.db")).unwrap(),
    );
    store
        .lock()
        .unwrap()
        .record_operation(&executed(
            "op-1",
            "mainnet",
            cfg.safe,
            Some(cfg.module),
            serde_json::json!({"kind": "swap"}),
        ))
        .unwrap();
    assert_eq!(
        check(
            &s,
            &store,
            &dead_provider(),
            "demo",
            &cfg,
            chrono::Utc::now().timestamp()
        )
        .await,
        Ok(())
    );
    assert!(established(dir.path(), "demo", &cfg));
}

/// A fresh Safe, and one whose only rows are status, payments, protection,
/// corridor ops, exits or not executed, is still held.
#[tokio::test]
async fn a_fresh_safe_is_still_held() {
    let dir = tempfile::tempdir().unwrap();
    let (s, cfg) = settings(dir.path(), true);
    let store = std::sync::Mutex::new(
        crate::indexer::IndexerStore::open(&dir.path().join("ledger.db")).unwrap(),
    );
    assert_eq!(
        check(
            &s,
            &store,
            &dead_provider(),
            "demo",
            &cfg,
            chrono::Utc::now().timestamp()
        )
        .await,
        Err(PROTECTION_FIRST)
    );
    let m = Some(cfg.module);
    let mut rows = vec![
        executed(
            "a",
            "mainnet",
            cfg.safe,
            m,
            serde_json::json!({"kind": "manage_position", "mgmt_action": "ops.transfer_to_address.ETH"}),
        ),
        executed(
            "b",
            "mainnet",
            cfg.safe,
            m,
            serde_json::json!({"kind": "manage_position", "mgmt_action": "ops.approve_spender.USDC"}),
        ),
        executed(
            "c",
            "mainnet",
            cfg.safe,
            m,
            serde_json::json!({"kind": "manage_position", "mgmt_action": "morpho.withdraw.USDC"}),
        ),
        executed(
            "d",
            "mainnet",
            cfg.safe,
            m,
            serde_json::json!({"kind": "gas_top_up"}),
        ),
        executed(
            &format!("{}op", crate::writes::protection_budget::PREFIX),
            "mainnet",
            cfg.safe,
            m,
            serde_json::json!({"kind": "swap"}),
        ),
    ];
    let mut failed = executed(
        "e",
        "mainnet",
        cfg.safe,
        m,
        serde_json::json!({"kind": "swap"}),
    );
    failed.status = crate::reliability::status::REVERTED.into();
    rows.push(failed);
    for row in &rows {
        assert_eq!(ledger_counts(row, &cfg), LedgerRow::No, "{}", row.id);
        store.lock().unwrap().record_operation(row).unwrap();
    }
    assert_eq!(
        check(
            &s,
            &store,
            &dead_provider(),
            "demo",
            &cfg,
            chrono::Utc::now().timestamp()
        )
        .await,
        Err(PROTECTION_FIRST)
    );
    // A deposit is an agent action.
    let deposit = executed(
        "f",
        "mainnet",
        cfg.safe,
        m,
        serde_json::json!({"kind": "manage_position", "mgmt_action": "morpho.deposit.USDC"}),
    );
    assert_eq!(ledger_counts(&deposit, &cfg), LedgerRow::Counts);
}

/// An executed action recorded for another Safe, module or network doesn't
/// count; a row from before the module was recorded counts only once its
/// transaction is read on chain (an unreachable network: no).
#[tokio::test]
async fn another_safes_action_does_not_count() {
    let dir = tempfile::tempdir().unwrap();
    let (s, cfg) = settings(dir.path(), true);
    let swap = serde_json::json!({"kind": "swap"});
    let other_safe = executed(
        "a",
        "mainnet",
        Address::repeat_byte(0x44),
        Some(cfg.module),
        swap.clone(),
    );
    let other_module = executed(
        "b",
        "mainnet",
        cfg.safe,
        Some(Address::repeat_byte(0x45)),
        swap.clone(),
    );
    let other_chain = executed("c", "base", cfg.safe, Some(cfg.module), swap.clone());
    let unrecorded = executed("d", "mainnet", cfg.safe, None, swap.clone());
    for row in [&other_safe, &other_module, &other_chain] {
        assert_eq!(ledger_counts(row, &cfg), LedgerRow::No, "{}", row.id);
    }
    assert!(matches!(
        ledger_counts(&unrecorded, &cfg),
        LedgerRow::ModuleUnrecorded(_)
    ));
    let store = std::sync::Mutex::new(
        crate::indexer::IndexerStore::open(&dir.path().join("ledger.db")).unwrap(),
    );
    for row in [&other_safe, &other_module, &other_chain, &unrecorded] {
        store.lock().unwrap().record_operation(row).unwrap();
    }
    assert_eq!(
        check(
            &s,
            &store,
            &dead_provider(),
            "demo",
            &cfg,
            chrono::Utc::now().timestamp()
        )
        .await,
        Err(PROTECTION_FIRST)
    );
    assert!(!established(dir.path(), "demo", &cfg));
}

/// The outcome writer records the module beside the Safe.
#[test]
fn the_ledger_records_the_module() {
    const SRC: &str = include_str!("../pipeline/mod.rs");
    assert!(
        SRC.contains(r#"detail["activity_provenance"]["module"] = serde_json::json!(cfg.module);"#)
    );
}
