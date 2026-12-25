//! A live send is refused only while a pause stands on its network. It never waits
//! for, or runs, a reference check of its own, except to lift a pause that only a
//! failed reading caused. The records behind pauses keep their rules.
use super::*;

/// The send gate's answer, read the way it reads it: refused only while a pause stands.
fn paused_now(dir: &Path, chain: &str) -> crate::Result<()> {
    refuse_if_paused_among(dir, chain, None)
}
use crate::onboard::rpc_stub_tests_support::{self as rpc, Stub};
use alloy::primitives::U256;
use alloy::sol_types::SolValue as _;

const SAFE: Address = Address::repeat_byte(0x5a);
const MODULE: Address = Address::repeat_byte(0x6b);
const TOKEN: Address = Address::repeat_byte(0x7c);
const ACCT: Address = Address::repeat_byte(0x8d);
const OWNER: Address = Address::repeat_byte(0xa1);

fn endpoint(balance: u64) -> Stub {
    use crate::chain::module::{IERC20, IMakinaXModule, IOracleRegistry};
    let s = rpc::state(100, 0x11);
    {
        let mut st = s.lock().unwrap();
        st.owners.insert(SAFE, (vec![OWNER], 1));
        st.calls.insert(
            (
                MODULE,
                IMakinaXModule::accountingCurrencyCall {}.abi_encode(),
            ),
            ACCT.abi_encode(),
        );
        st.calls.insert(
            (TOKEN, IERC20::balanceOfCall { account: SAFE }.abi_encode()),
            U256::from(balance).abi_encode(),
        );
        st.calls.insert(
            (
                MODULE,
                IOracleRegistry::getPriceCall {
                    baseToken: TOKEN,
                    quoteToken: ACCT,
                }
                .abi_encode(),
            ),
            U256::from(7).abi_encode(),
        );
    }
    s
}

fn balances() -> String {
    serde_json::json!([{"address": format!("{TOKEN:?}")}]).to_string()
}

const ENDPOINTS: &[String] = &[];

async fn gate(dir: &Path, configured: Option<&RootProvider>) -> crate::Result<()> {
    confirm_unless_checked_clearing(
        dir,
        "base",
        configured.map(|p| (p, ENDPOINTS)),
        SAFE,
        MODULE,
        Some(&balances()),
        &[SAFE],
        Default::default(),
        true,
        false,
    )
    .await
    .map(|_| ())
}

/// A fresh binding (never an agreement) gets ONE bounded check at its first send.
/// Agreeing, it is recorded and the send goes on; the next send does not check again.
#[tokio::test]
async fn a_fresh_binding_is_checked_once_and_agreement_is_recorded() {
    let dir = tempfile::tempdir().unwrap();
    let reference = endpoint(5);
    set_test_references(vec![rpc::serve(reference.clone()).await]);
    let configured =
        crate::chain::provider_from_endpoints(&[rpc::serve(endpoint(5)).await], "configured")
            .unwrap();
    gate(dir.path(), Some(&configured)).await.unwrap();
    let (_, bound) = last_agreement(dir.path(), "base", SAFE).expect("recorded");
    assert_eq!(bound.as_deref(), Some(binding(ENDPOINTS, MODULE).as_str()));
    let asked = reference.lock().unwrap().requests;
    gate(dir.path(), Some(&configured)).await.unwrap();
    assert_eq!(reference.lock().unwrap().requests, asked, "not repeated");
    // No connection at all: nothing to check, so it goes ahead too.
    gate(dir.path(), None).await.unwrap();
}

/// A fresh binding whose first check finds a difference at the same block is
/// refused as a disagreement, and the network pauses.
#[tokio::test]
async fn a_fresh_binding_with_a_contradicting_reference_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    set_test_references(vec![rpc::serve(endpoint(5)).await]);
    let wrong =
        crate::chain::provider_from_endpoints(&[rpc::serve(endpoint(9)).await], "configured")
            .unwrap();
    let e = gate(dir.path(), Some(&wrong)).await.unwrap_err();
    assert!(
        matches!(
            &e,
            crate::Error::NetworkPaused {
                failed_read: None,
                ..
            }
        ),
        "{e:?}"
    );
    assert!(
        divergence(dir.path(), "base").is_some(),
        "recorded as a pause"
    );
    assert!(
        gate(dir.path(), Some(&wrong)).await.is_err(),
        "still paused"
    );
}

/// A fresh binding whose references are unavailable goes ahead, and is not
/// checked again on the next send.
#[tokio::test]
async fn a_fresh_binding_with_an_unavailable_reference_proceeds() {
    let dir = tempfile::tempdir().unwrap();
    set_test_references(vec!["http://127.0.0.1:1".into()]);
    let configured =
        crate::chain::provider_from_endpoints(&[rpc::serve(endpoint(9)).await], "configured")
            .unwrap();
    gate(dir.path(), Some(&configured)).await.unwrap();
    assert_eq!(last_agreement(dir.path(), "base", SAFE), None);
    assert!(divergence(dir.path(), "base").is_none());
    gate(dir.path(), Some(&configured)).await.unwrap();
}

/// References that never answer in time never hold a send back.
#[tokio::test]
async fn slow_references_never_hold_a_send_back() {
    let dir = tempfile::tempdir().unwrap();
    let slow = endpoint(5);
    slow.lock().unwrap().delay_ms = (REFERENCE_READ_TIMEOUT_S + 5) * 1000;
    set_test_references(vec![rpc::serve(slow.clone()).await, rpc::serve(slow).await]);
    let configured =
        crate::chain::provider_from_endpoints(&[rpc::serve(endpoint(5)).await], "configured")
            .unwrap();
    // An agreement already on record for this binding: no check runs, so
    // the send does not wait for the slow references at all.
    record_outcome_bound(
        dir.path(),
        "base",
        SAFE,
        Some(&binding(ENDPOINTS, MODULE)),
        chrono::Utc::now().timestamp(),
        &SpotOutcome::Agreed,
    );
    let started = std::time::Instant::now();
    gate(dir.path(), Some(&configured)).await.unwrap();
    assert!(
        started.elapsed() < std::time::Duration::from_secs(1),
        "{:?}",
        started.elapsed()
    );
    // A fresh binding's one check is bounded, then the send goes ahead.
    let fresh = tempfile::tempdir().unwrap();
    let started = std::time::Instant::now();
    gate(fresh.path(), Some(&configured)).await.unwrap();
    assert!(
        started.elapsed() < ON_DEMAND_DEADLINE + std::time::Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
}

/// A disagreement found by a check refuses every send on the network until
/// a later check agrees.
#[tokio::test]
async fn a_recorded_disagreement_still_refuses() {
    let dir = tempfile::tempdir().unwrap();
    set_test_references(vec![rpc::serve(endpoint(5)).await]);
    let wrong =
        crate::chain::provider_from_endpoints(&[rpc::serve(endpoint(9)).await], "configured")
            .unwrap();
    // The background check finds it.
    let SpotOutcome::Diverged(_) = spot_check_safe(
        dir.path(),
        "base",
        &wrong,
        SAFE,
        MODULE,
        Some(&balances()),
        &binding(ENDPOINTS, MODULE),
        Default::default(),
    )
    .await
    else {
        panic!("a different balance at the same block diverges");
    };
    let e = gate(dir.path(), Some(&wrong)).await.unwrap_err();
    assert!(
        matches!(
            &e,
            crate::Error::NetworkPaused {
                failed_read: None,
                ..
            }
        ),
        "{e:?}"
    );
    assert!(e.to_string().contains("paused"), "{e}");
}

#[test]
fn simulate_and_execute_both_use_the_on_demand_gate_and_execute_audits_it() {
    const EXECUTE: &str = include_str!("../writes/execute.rs");
    let at = EXECUTE
        .find("reference_rpc::confirm_unless_checked_clearing(")
        .expect("execute gate");
    let tail = &EXECUTE[at..at + 2400];
    assert!(tail.contains("AuditOutcome::Refused"), "{tail}");
    // A cleared failed-reading pause is audited too.
    assert!(tail.contains("AuditOutcome::NetworkPauseCleared"), "{tail}");
    assert!(!EXECUTE.contains("reference_rpc::refuse_unless_checked("));
    const PIPELINE: &str = include_str!("../pipeline/mod.rs");
    assert!(PIPELINE.contains("reference_rpc::confirm_unless_checked_clearing("));
    assert!(PIPELINE.contains("\"send_gate\".into()"));
    assert!(PIPELINE.contains(".or(gate.map(|(b, ..)| b))"));
}

#[test]
fn an_older_check_that_agrees_after_a_newer_divergence_changes_nothing() {
    // The older check started before the divergence was recorded and lands
    // afterwards; the divergence stays, sends refuse.
    let dir = tempfile::tempdir().unwrap();
    let b = binding(ENDPOINTS, MODULE);
    let older_started = chrono::Utc::now().timestamp() - 5;
    record_outcome_bound(
        dir.path(),
        "base",
        SAFE,
        Some(&b),
        chrono::Utc::now().timestamp(),
        &SpotOutcome::Diverged("the balance differs".into()),
    );
    record_outcome_bound(
        dir.path(),
        "base",
        SAFE,
        Some(&b),
        older_started,
        &SpotOutcome::Agreed,
    );
    assert!(
        divergence(dir.path(), "base").is_some(),
        "the divergence stays"
    );
    let now = chrono::Utc::now().timestamp();
    assert!(paused_now(dir.path(), "base").is_err());
    // Another Safe's older check on the same network is ignored too.
    record_outcome_bound(
        dir.path(),
        "base",
        Address::repeat_byte(0x5b),
        Some(&b),
        older_started,
        &SpotOutcome::Agreed,
    );
    assert!(paused_now(dir.path(), "base").is_err());
    // A check that started after it can clear it.
    record_outcome_bound(
        dir.path(),
        "base",
        SAFE,
        Some(&b),
        now + 1,
        &SpotOutcome::Agreed,
    );
    assert!(divergence(dir.path(), "base").is_none());
}

#[test]
fn a_divergence_is_never_lost_while_the_records_are_busy() {
    // The lock is held by someone else; the divergence can't wait forever, so it is
    // written as a pause the send gate honours.
    use std::os::unix::fs::OpenOptionsExt;
    let dir = tempfile::tempdir().unwrap();
    let b = binding(ENDPOINTS, MODULE);
    let now = chrono::Utc::now().timestamp();
    record_outcome_bound(
        dir.path(),
        "base",
        SAFE,
        Some(&b),
        now,
        &SpotOutcome::Agreed,
    );
    let held = crate::file_lock::ExclusiveFileLock::try_lock(
        std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(dir.path().join("rpc-records.lock"))
            .unwrap(),
    )
    .unwrap()
    .unwrap();
    record_outcome_waiting(
        dir.path(),
        "base",
        SAFE,
        Some(&b),
        now,
        &SpotOutcome::Diverged("the balance differs".into()),
        std::time::Duration::from_millis(100),
        std::time::Duration::from_millis(100),
    );
    assert!(
        divergence(dir.path(), "base")
            .unwrap()
            .contains("the balance differs")
    );
    assert!(
        paused_now(dir.path(), "base").is_err(),
        "the send is refused"
    );
    drop(held);
    // An older agreement doesn't lift it; one from a check started after does.
    record_outcome_bound(
        dir.path(),
        "base",
        SAFE,
        Some(&b),
        now - 5,
        &SpotOutcome::Agreed,
    );
    assert!(divergence(dir.path(), "base").is_some());
    record_outcome_bound(
        dir.path(),
        "base",
        SAFE,
        Some(&b),
        now + 5,
        &SpotOutcome::Agreed,
    );
    assert!(divergence(dir.path(), "base").is_none());
}

fn write_marker(dir: &Path, safe: Address, since: i64) {
    crate::perms::write_private(
        &pause_marker_path(dir, "base", safe),
        &serde_json::to_vec(&serde_json::json!({
            "key": record_key("base", safe),
            "what": "the balance differs",
            "since": since,
        }))
        .unwrap(),
    )
    .unwrap();
}

#[test]
fn a_pause_survives_another_safes_agreement_until_its_own_newer_check() {
    // Folded as Safe B's divergence; Safe A agreeing doesn't lift it, and sends on
    // the network stay refused.
    let dir = tempfile::tempdir().unwrap();
    let b = binding(ENDPOINTS, MODULE);
    let other = Address::repeat_byte(0x5b);
    let now = chrono::Utc::now().timestamp();
    write_marker(dir.path(), other, now);
    record_outcome_bound(
        dir.path(),
        "base",
        SAFE,
        Some(&b),
        now + 1,
        &SpotOutcome::Agreed,
    );
    assert!(
        pause_markers(dir.path(), "base").is_empty(),
        "folded into the record"
    );
    assert!(
        divergence(dir.path(), "base")
            .unwrap()
            .contains("the balance differs")
    );
    assert!(paused_now(dir.path(), "base").is_err());
    // Only that Safe's own check, started after the pause, lifts it.
    record_outcome_bound(
        dir.path(),
        "base",
        other,
        Some(&b),
        now,
        &SpotOutcome::Agreed,
    );
    assert!(
        divergence(dir.path(), "base").is_some(),
        "not started after it"
    );
    record_outcome_bound(
        dir.path(),
        "base",
        other,
        Some(&b),
        now + 2,
        &SpotOutcome::Agreed,
    );
    assert!(divergence(dir.path(), "base").is_none());
}

#[test]
fn a_newer_pause_written_mid_fold_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let now = chrono::Utc::now().timestamp();
    write_marker(dir.path(), SAFE, now - 10);
    let mut all = Default::default();
    let mut agreed = Default::default();
    let taken = fold_pause_markers(dir.path(), "base", &mut all, &mut agreed);
    assert_eq!(taken.len(), 1);
    // Another process writes a newer pause while the fold is under way.
    write_marker(dir.path(), SAFE, now);
    for t in taken {
        std::fs::remove_file(t).unwrap();
    }
    assert_eq!(
        pause_markers(dir.path(), "base").len(),
        1,
        "the newer pause stays"
    );
    assert!(divergence(dir.path(), "base").is_some());
    // A copy left by a fold that never finished still pauses.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join(format!(
            "{}{SAFE:#x}.json.folding-1-2",
            pause_marker_prefix("base")
        )),
        b"{broken",
    )
    .unwrap();
    assert!(divergence(dir.path(), "base").is_some());
}

#[test]
fn an_unreadable_divergence_record_is_never_written_over() {
    // A writer that can't read the record would drop pauses it can't see. An
    // agreement isn't saved; a divergence becomes a pause file.
    let dir = tempfile::tempdir().unwrap();
    let b = binding(ENDPOINTS, MODULE);
    let now = chrono::Utc::now().timestamp();
    std::fs::write(dir.path().join("rpc-divergence.json"), b"{broken").unwrap();
    record_outcome_bound(
        dir.path(),
        "base",
        SAFE,
        Some(&b),
        now + 1,
        &SpotOutcome::Agreed,
    );
    assert_eq!(
        std::fs::read(dir.path().join("rpc-divergence.json")).unwrap(),
        b"{broken"
    );
    assert!(divergence(dir.path(), "base").is_some());
    assert!(paused_now(dir.path(), "base").is_err());
    record_outcome_bound(
        dir.path(),
        "base",
        SAFE,
        Some(&b),
        now,
        &SpotOutcome::Diverged("x".into()),
    );
    assert_eq!(pause_markers(dir.path(), "base").len(), 1);
}

#[test]
fn an_unreadable_pause_file_is_still_its_safes_and_its_own_newer_check_lifts_it() {
    let dir = tempfile::tempdir().unwrap();
    let b = binding(ENDPOINTS, MODULE);
    std::fs::write(pause_marker_path(dir.path(), "base", SAFE), b"{broken").unwrap();
    let later = chrono::Utc::now().timestamp() + 5;
    // Another Safe agreeing folds it (as SAFE's) and doesn't lift it.
    record_outcome_bound(
        dir.path(),
        "base",
        Address::repeat_byte(0x5b),
        Some(&b),
        later,
        &SpotOutcome::Agreed,
    );
    assert!(divergence(dir.path(), "base").is_some());
    record_outcome_bound(
        dir.path(),
        "base",
        SAFE,
        Some(&b),
        later,
        &SpotOutcome::Agreed,
    );
    assert!(divergence(dir.path(), "base").is_none());
}

#[test]
fn pause_files_stay_with_their_own_network_and_junk_is_ignored() {
    // Chain ids 1 and 10 share a prefix; a stray file is not a Safe.
    let dir = tempfile::tempdir().unwrap();
    let on = |chain: &str, safe: Address| {
        crate::perms::write_private(
            &pause_marker_path(dir.path(), chain, safe),
            br#"{"what":"differs","since":1}"#,
        )
        .unwrap();
    };
    on("mainnet", SAFE); // chain 1
    let junk = [
        "rpc-pause-1@0x5a5a.json",
        "rpc-pause-1@notasafe.json",
        "rpc-pause-1@0x5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a.json.folding-x-1",
        "rpc-pause-1-0x5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a.json",
        "rpc-pause-10@0x5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a.jsonx",
    ];
    for j in junk {
        std::fs::write(dir.path().join(j), b"{}").unwrap();
    }
    assert_eq!(chain_key("mainnet"), "1");
    assert_eq!(pause_markers(dir.path(), "mainnet").len(), 1);
    assert!(divergence(dir.path(), "mainnet").is_some());
    // Chain 10 (Optimism) shares the "1" prefix and has no pause of its own.
    assert_eq!(chain_key("optimism"), "10");
    assert!(pause_markers(dir.path(), "optimism").is_empty());
    assert!(divergence(dir.path(), "optimism").is_none());
    // Folding on 10 touches nothing; folding on 1 takes only its own file
    // and leaves every junk file in place.
    let (mut all, mut agreed) = (Default::default(), Default::default());
    assert!(fold_pause_markers(dir.path(), "optimism", &mut all, &mut agreed).is_empty());
    let b = binding(ENDPOINTS, MODULE);
    record_outcome_bound(
        dir.path(),
        "mainnet",
        Address::repeat_byte(0x5b),
        Some(&b),
        chrono::Utc::now().timestamp() + 1,
        &SpotOutcome::Agreed,
    );
    for j in junk {
        assert!(dir.path().join(j).exists(), "{j} was touched");
    }
    let record = load_divergence(dir.path());
    assert!(
        record.contains_key(&record_key("mainnet", SAFE)),
        "{record:?}"
    );
    assert!(!record.keys().any(|k| k.starts_with("10:")));
    // A strictly named fold copy counts; parse names are exact.
    assert_eq!(
        parse_pause_name(
            &format!("rpc-pause-1@{SAFE:#x}.json.folding-12-34"),
            "mainnet"
        ),
        Some((SAFE, true))
    );
    assert_eq!(
        parse_pause_name(&format!("rpc-pause-10@{SAFE:#x}.json"), "mainnet"),
        None
    );
}

#[tokio::test]
async fn fifteen_tokens_on_slow_references_pass_within_the_deadline() {
    // Each request is slow enough that one-by-one reads of 15 tokens would run past
    // the deadline; batched, the check agrees within it.
    use crate::chain::module::IERC20;
    use alloy::sol_types::SolValue as _;
    rpc::warm().await;
    let dir = tempfile::tempdir().unwrap();
    let tokens: Vec<Address> = (1..=15u8).map(|i| Address::repeat_byte(0x20 + i)).collect();
    let with_tokens = |s: Stub| {
        {
            let mut st = s.lock().unwrap();
            for t in &tokens {
                st.calls.insert(
                    (*t, IERC20::balanceOfCall { account: SAFE }.abi_encode()),
                    U256::from(3).abi_encode(),
                );
            }
            st.delay_ms = 300;
        }
        s
    };
    set_test_references(vec![rpc::serve(with_tokens(endpoint(5))).await]);
    let configured = crate::chain::provider_from_endpoints(
        &[rpc::serve(with_tokens(endpoint(5))).await],
        "configured",
    )
    .unwrap();
    let balances = serde_json::json!(
        tokens
            .iter()
            .map(|t| serde_json::json!({"address": format!("{t:?}")}))
            .collect::<Vec<_>>()
    )
    .to_string();
    let started = std::time::Instant::now();
    // The background check, which is what compares.
    assert_eq!(
        spot_check_safe(
            dir.path(),
            "base",
            &configured,
            SAFE,
            MODULE,
            Some(&balances),
            &binding(ENDPOINTS, MODULE),
            Default::default(),
        )
        .await,
        SpotOutcome::Agreed
    );
    assert!(
        started.elapsed() < ON_DEMAND_DEADLINE,
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn an_unreadable_record_says_it_doesnt_clear_by_itself_and_what_fixes_it() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("rpc-divergence.json"), b"{broken").unwrap();
    let words = divergence(dir.path(), "base").unwrap();
    assert_eq!(words, UNREADABLE_RECORD);
    // Plain words, no file name; the agent's next step is the recheck, which repairs it.
    assert!(!words.contains(".json"), "{words}");
    assert!(words.contains("until Orbit checks again"), "{words}");
    let next = network_paused_next(&words, false);
    assert!(next.contains("recheck_network_pause"), "{next}");
    assert!(!next.contains("remov"), "{next}");
}

#[test]
fn an_agreement_that_cant_be_saved_never_lifts_a_divergence() {
    // For an agreement, the agreement record is written first; when that fails, the
    // divergence stays.
    let dir = tempfile::tempdir().unwrap();
    let b = binding(ENDPOINTS, MODULE);
    let now = chrono::Utc::now().timestamp();
    record_outcome_bound(
        dir.path(),
        "base",
        SAFE,
        Some(&b),
        now,
        &SpotOutcome::Diverged("x".into()),
    );
    std::fs::remove_file(dir.path().join("rpc-agreement.json")).ok();
    std::fs::create_dir(dir.path().join("rpc-agreement.json")).unwrap();
    record_outcome_bound(
        dir.path(),
        "base",
        SAFE,
        Some(&b),
        now + 5,
        &SpotOutcome::Agreed,
    );
    assert!(
        divergence(dir.path(), "base").is_some(),
        "the divergence stays"
    );
}

#[test]
fn an_unreadable_agreement_record_withdraws_this_network() {
    // Rewriting it never drops this network's withdrawal time.
    let dir = tempfile::tempdir().unwrap();
    let b = binding(ENDPOINTS, MODULE);
    std::fs::write(dir.path().join("rpc-agreement.json"), b"{broken").unwrap();
    let before = chrono::Utc::now().timestamp();
    // An older check's agreement is not applied...
    record_outcome_bound(
        dir.path(),
        "base",
        SAFE,
        Some(&b),
        before - 5,
        &SpotOutcome::Agreed,
    );
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.path().join("rpc-agreement.json")).unwrap())
            .unwrap();
    assert!(saved[withdrawn_key("base")]["at"].as_i64().unwrap() >= before);
    assert!(saved.get(record_key("base", SAFE)).is_none());
    // Agreements no longer gate a send, so this pauses nothing.
    assert!(paused_now(dir.path(), "base").is_ok());
}

#[test]
fn two_pause_writers_never_share_a_temporary_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = pause_marker_path(dir.path(), "base", SAFE);
    std::thread::scope(|s| {
        for i in 0..8 {
            let path = &path;
            s.spawn(move || {
                write_unique(
                    path,
                    serde_json::to_vec(&serde_json::json!({"what": i.to_string(), "since": 1}))
                        .unwrap()
                        .as_slice(),
                )
                .unwrap()
            });
        }
    });
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert!(v["what"].is_string());
    let left: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(left.len(), 1, "{left:?}");
    assert_eq!(pause_markers(dir.path(), "base").len(), 1);
}

/// A divergence or pause left by a Safe that is no longer configured pauses
/// nothing, and the poller's cleanup drops it.
#[test]
fn a_removed_safes_divergence_pauses_nothing_and_is_cleaned_up() {
    let dir = tempfile::tempdir().unwrap();
    let gone = Address::repeat_byte(0x77);
    write_pause_marker(dir.path(), "base", gone, "the balance");
    let mut all = std::collections::BTreeMap::new();
    all.insert(
        record_key("base", gone),
        serde_json::json!({"what": "the root", "since": 1}),
    );
    crate::perms::write_private(
        &divergence_path(dir.path()),
        &serde_json::to_vec(&all).unwrap(),
    )
    .unwrap();
    // Counted for nobody in particular, it pauses; among the configured
    // Safes (not `gone`), it doesn't.
    assert!(divergence(dir.path(), "base").is_some());
    assert!(divergence_among(dir.path(), "base", Some(&[SAFE])).is_none());
    // A configured Safe's own divergence still pauses.
    assert!(divergence_among(dir.path(), "base", Some(&[SAFE, gone])).is_some());
    forget_unconfigured(dir.path(), "base", &[SAFE]);
    assert!(divergence(dir.path(), "base").is_none(), "cleaned up");
}

/// "Configured" is judged per network: the same address set up only on another
/// network doesn't keep this network's record.
#[test]
fn a_safe_counts_as_configured_only_on_its_own_network() {
    let settings: crate::settings::Settings = toml::from_str(&format!(
        r#"
[safes.main]
chain = "mainnet"
safe = "{SAFE:?}"
module = "0x0000000000000000000000000000000000000002"
"#
    ))
    .unwrap();
    assert!(configured_safe_addresses(&settings, "base").is_empty());
    assert_eq!(configured_safe_addresses(&settings, "mainnet"), vec![SAFE]);
}

/// The gate as a send runs it, saying whether it cleared a failed-reading pause.
async fn send(
    dir: &Path,
    configured: &RootProvider,
    record: bool,
) -> crate::Result<Option<String>> {
    confirm_unless_checked_clearing(
        dir,
        "base",
        Some((configured, ENDPOINTS)),
        SAFE,
        MODULE,
        Some(&balances()),
        &[SAFE],
        Default::default(),
        record,
        false,
    )
    .await
}

/// A pause from a reading that failed, recorded a moment before the send
/// (records keep whole seconds: a check started in the same second as the
/// pause never lifts it).
async fn failed_reading_pause(dir: &Path) {
    record_reading_failure(
        dir,
        "base",
        SAFE,
        &SpotOutcome::Agreed,
        "server returned an error response: error code -32603: header not found",
    );
    assert!(divergence(dir, "base").is_some());
    tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
}

/// A failed-reading pause and a fresh check that agrees: the send goes on, the
/// pause is cleared (health_check's entry goes with it), and the gate says what
/// it cleared, for the audit trail.
#[tokio::test]
async fn a_failed_reading_pause_is_cleared_by_an_agreeing_fresh_check() {
    let dir = tempfile::tempdir().unwrap();
    set_test_references(vec![rpc::serve(endpoint(5)).await]);
    let configured =
        crate::chain::provider_from_endpoints(&[rpc::serve(endpoint(5)).await], "configured")
            .unwrap();
    failed_reading_pause(dir.path()).await;
    // A simulation only asks: it would clear, and records nothing.
    let would = send(dir.path(), &configured, false).await.unwrap();
    assert!(would.is_some_and(|f| f.contains("header not found")));
    assert!(
        divergence(dir.path(), "base").is_some(),
        "a simulation clears nothing"
    );
    // The send clears it.
    let cleared = send(dir.path(), &configured, true).await.unwrap();
    assert!(cleared.is_some_and(|f| f.contains("header not found")));
    assert_eq!(divergence(dir.path(), "base"), None);
    assert_eq!(paused_failed_read(dir.path(), "base", None), None);
    // The next send passes on the agreement just saved.
    assert_eq!(send(dir.path(), &configured, true).await.unwrap(), None);
}

/// A failed-reading pause and a fresh check that fails again: the pause stands,
/// refused as network_paused with a failed read (retry).
#[tokio::test]
async fn a_failed_reading_pause_stands_when_the_fresh_check_fails() {
    let dir = tempfile::tempdir().unwrap();
    set_test_references(vec!["http://127.0.0.1:1".into()]);
    let configured =
        crate::chain::provider_from_endpoints(&[rpc::serve(endpoint(5)).await], "configured")
            .unwrap();
    failed_reading_pause(dir.path()).await;
    match send(dir.path(), &configured, true).await {
        Err(crate::Error::NetworkPaused {
            failed_read: Some(f),
            ..
        }) => assert!(f.contains("header not found"), "{f}"),
        other => panic!("the pause must stand: {other:?}"),
    }
    assert!(divergence(dir.path(), "base").is_some());
}

/// A pause from a real disagreement is never cleared this way, even when a fresh
/// check would agree now.
#[tokio::test]
async fn a_disagreement_pause_is_never_cleared_by_a_fresh_check() {
    let dir = tempfile::tempdir().unwrap();
    set_test_references(vec![rpc::serve(endpoint(5)).await]);
    let configured =
        crate::chain::provider_from_endpoints(&[rpc::serve(endpoint(5)).await], "configured")
            .unwrap();
    record_outcome(
        dir.path(),
        "base",
        SAFE,
        &SpotOutcome::Diverged("the price of x differs".into()),
    );
    tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
    match send(dir.path(), &configured, true).await {
        Err(crate::Error::NetworkPaused {
            failed_read: None, ..
        }) => {}
        other => panic!("a disagreement must still refuse: {other:?}"),
    }
    assert!(divergence(dir.path(), "base").is_some());
    // A disagreement and a failed reading together: not "only" failed
    // readings, so nothing is cleared.
    record_reading_failure(
        dir.path(),
        "base",
        OWNER,
        &SpotOutcome::Agreed,
        "error code -32603",
    );
    assert!(!paused_only_by_failed_reads(dir.path(), "base", None));
}

/// The lift is checked at the newest-block pin, the reference's head. A connection
/// that agrees there but not at an older height (where the poller's settled check
/// would look) is lifted; it is judged at the pinned block itself.
#[tokio::test]
async fn the_lift_is_checked_at_the_reference_head() {
    use crate::chain::module::IOracleRegistry;
    let dir = tempfile::tempdir().unwrap();
    set_test_references(vec![rpc::serve(endpoint(5)).await]);
    let price = IOracleRegistry::getPriceCall {
        baseToken: TOKEN,
        quoteToken: ACCT,
    }
    .abi_encode();
    let c = endpoint(5);
    {
        let mut st = c.lock().unwrap();
        // Wrong below the head, right from block 100 on.
        st.calls
            .insert((MODULE, price.clone()), U256::from(999).abi_encode());
        st.calls_from
            .insert((MODULE, price), (100, U256::from(7).abi_encode()));
    }
    let configured =
        crate::chain::provider_from_endpoints(&[rpc::serve(c).await], "configured").unwrap();
    failed_reading_pause(dir.path()).await;
    assert!(send(dir.path(), &configured, true).await.unwrap().is_some());
    assert_eq!(divergence(dir.path(), "base"), None);
}

/// A connection that has not reached the pinned block within its budget is
/// refused as behind (retry), and nothing is lifted.
#[tokio::test]
async fn a_lagging_connection_never_lifts_a_pause() {
    let dir = tempfile::tempdir().unwrap();
    set_test_references(vec![rpc::serve(endpoint(5)).await]);
    let c = endpoint(5);
    c.lock().unwrap().head = 95;
    let configured =
        crate::chain::provider_from_endpoints(&[rpc::serve(c).await], "configured").unwrap();
    failed_reading_pause(dir.path()).await;
    let e = send(dir.path(), &configured, true)
        .await
        .expect_err("a lagging connection must not lift");
    assert_eq!(e.to_string(), CONNECTION_BEHIND, "{e}");
    assert!(divergence(dir.path(), "base").is_some(), "the pause stands");
    assert!(paused_failed_read(dir.path(), "base", None).is_some());
}

/// A reference that serves the pinned block, then rate-limits every read. Nothing
/// was compared, so nothing agreed: no lift (network_paused, retry), no agreement
/// saved, and the poller's own spot check is unverifiable too.
#[tokio::test]
async fn a_check_that_compared_nothing_never_lifts_a_pause() {
    let dir = tempfile::tempdir().unwrap();
    let r = endpoint(5);
    r.lock().unwrap().reads_busy = true;
    set_test_references(vec![rpc::serve(r).await]);
    let configured =
        crate::chain::provider_from_endpoints(&[rpc::serve(endpoint(5)).await], "configured")
            .unwrap();
    failed_reading_pause(dir.path()).await;
    match send(dir.path(), &configured, true).await {
        Err(crate::Error::NetworkPaused {
            failed_read: Some(_),
            ..
        }) => {}
        other => panic!("a check that compared nothing must not lift: {other:?}"),
    }
    assert!(divergence(dir.path(), "base").is_some(), "the pause stands");
    assert!(
        paused_now(dir.path(), "base").is_err(),
        "no agreement was saved"
    );
    let probe = SafeProbe {
        safe: SAFE,
        module: MODULE,
        tokens: vec![TOKEN],
        position_values: None,
    };
    assert_eq!(
        spot_check(&configured, "base", &[probe], Default::default()).await,
        SpotOutcome::Unverifiable
    );
}

/// What 0.1.18 saved for a Safe that was never set up (no module address): it holds the working
/// Safe until the background check of that Safe agrees, and a difference saved under the same entry
/// is never dropped without that agreement.
#[tokio::test]
async fn an_older_pause_of_a_safe_without_a_module_lifts_at_an_agreeing_check() {
    const NEVER_SET_UP: Address = Address::repeat_byte(0x3c);
    let with_owner = |owner: Address| {
        let s = endpoint(5);
        let mut st = s.lock().unwrap();
        st.owners.insert(NEVER_SET_UP, (vec![owner], 1));
        // A call to an address without code answers nothing, and doesn't revert.
        st.calls.insert(
            (
                Address::ZERO,
                crate::chain::module::IMakinaXModule::accountingCurrencyCall {}.abi_encode(),
            ),
            vec![],
        );
        drop(st);
        s
    };
    let held =
        |dir: &Path| refuse_if_paused_among(dir, "base", Some(&[SAFE, NEVER_SET_UP])).is_err();
    for (disagreed_before, owner_there, lifts) in [
        (false, OWNER, true),
        (true, OWNER, true),
        (true, ACCT, false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        if disagreed_before {
            record_outcome(
                dir.path(),
                "base",
                NEVER_SET_UP,
                &SpotOutcome::Diverged("the owners differ".into()),
            );
        }
        record_reading_failure(
            dir.path(),
            "base",
            NEVER_SET_UP,
            &SpotOutcome::Agreed,
            "no code at 0x0000000000000000000000000000000000000000 at head block 100",
        );
        assert!(held(dir.path()), "held as 0.1.18 left it");
        tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
        set_test_references(vec![rpc::serve(with_owner(OWNER)).await]);
        let configured = crate::chain::provider_from_endpoints(
            &[rpc::serve(with_owner(owner_there)).await],
            "configured",
        )
        .unwrap();
        let outcome = spot_check_safe(
            dir.path(),
            "base",
            &configured,
            NEVER_SET_UP,
            Address::ZERO,
            None,
            "b",
            Default::default(),
        )
        .await;
        assert_eq!(outcome == SpotOutcome::Agreed, lifts, "{outcome:?}");
        assert_eq!(held(dir.path()), !lifts, "{outcome:?}");
    }
}

/// Another Safe's failed-reading pause on the same network still refuses this
/// Safe's send, so a simulation does not say "ready" for it.
#[tokio::test]
async fn simulate_is_not_ready_while_another_safes_pause_stands() {
    let dir = tempfile::tempdir().unwrap();
    set_test_references(vec![rpc::serve(endpoint(5)).await]);
    let configured =
        crate::chain::provider_from_endpoints(&[rpc::serve(endpoint(5)).await], "configured")
            .unwrap();
    record_reading_failure(
        dir.path(),
        "base",
        OWNER,
        &SpotOutcome::Agreed,
        "error code -32603: header not found",
    );
    failed_reading_pause(dir.path()).await;
    let predicted = confirm_unless_checked_clearing(
        dir.path(),
        "base",
        Some((&configured, ENDPOINTS)),
        SAFE,
        MODULE,
        Some(&balances()),
        &[SAFE, OWNER],
        Default::default(),
        false,
        false,
    )
    .await;
    assert!(
        matches!(
            predicted,
            Err(crate::Error::NetworkPaused {
                failed_read: Some(_),
                ..
            })
        ),
        "{predicted:?}"
    );
}

/// Under the records' lock, a lift removes this Safe's entry only while it still
/// is a failed-reading pause; a disagreement written meanwhile stays.
#[test]
fn a_lift_never_removes_a_disagreement_written_meanwhile() {
    let dir = tempfile::tempdir().unwrap();
    record_outcome(
        dir.path(),
        "base",
        SAFE,
        &SpotOutcome::Diverged("the price of x differs".into()),
    );
    let later = chrono::Utc::now().timestamp() + 5;
    record_outcome_detailed(
        dir.path(),
        "base",
        SAFE,
        Some("b"),
        later,
        &SpotOutcome::Agreed,
        None,
        true,
        SOURCE_BACKGROUND,
        &[],
        ON_DEMAND_DEADLINE,
        AGREEMENT_LOCK_WAIT,
    );
    assert!(
        divergence(dir.path(), "base").is_some(),
        "the disagreement stays"
    );
    // The same lift on a failed-reading pause removes it.
    let dir = tempfile::tempdir().unwrap();
    record_reading_failure(
        dir.path(),
        "base",
        SAFE,
        &SpotOutcome::Agreed,
        "error code -32603",
    );
    record_outcome_detailed(
        dir.path(),
        "base",
        SAFE,
        Some("b"),
        later,
        &SpotOutcome::Agreed,
        None,
        true,
        SOURCE_BACKGROUND,
        &[],
        ON_DEMAND_DEADLINE,
        AGREEMENT_LOCK_WAIT,
    );
    assert_eq!(divergence(dir.path(), "base"), None);
}

/// The keys tests use for the facts that diverge.
fn position_fact() -> String {
    evm_fact(MODULE, &[0xab, 0xcd])
}

fn core_price_fact() -> String {
    crate::reads::pinned_call::core_fact(MODULE, &[0x01])
}

fn core_root_fact() -> String {
    crate::reads::pinned_call::core_fact(MODULE, &[0x02])
}

/// A pause an action-time check recorded is not lifted by the background check's
/// agreement (it never reads that fact), nor by an action-time check that did not
/// re-read it; one that re-reads the same fact and agrees lifts it.
#[tokio::test]
async fn an_action_time_pause_lifts_only_when_the_same_fact_is_reread_and_agrees() {
    let dir = tempfile::tempdir().unwrap();
    let b = binding(ENDPOINTS, MODULE);
    let now = chrono::Utc::now().timestamp();
    record_contradiction(
        dir.path(),
        "base",
        SAFE,
        &b,
        now,
        "the value of the Safe's positions differs from Orbit's reference connection at block 100",
        SOURCE_ACTION_FACTS,
        &position_fact(),
    )
    .await;
    assert!(paused_now(dir.path(), "base").is_err());
    // The background check agrees, started after the pause: still paused.
    record_outcome_bound(
        dir.path(),
        "base",
        SAFE,
        Some(&b),
        now + 10,
        &SpotOutcome::Agreed,
    );
    assert!(
        paused_now(dir.path(), "base").is_err(),
        "a background agreement never lifts it"
    );
    // An action-time check that agreed but never read the positions (this
    // Safe's next action has none): still paused.
    record_action_agreement(
        dir.path(),
        "base",
        SAFE,
        &b,
        now + 20,
        SOURCE_ACTION_FACTS,
        &[evm_fact(MODULE, &[0x01]), "evm:block".into()],
    )
    .await;
    assert!(
        paused_now(dir.path(), "base").is_err(),
        "a different fact never lifts it"
    );
    // One that re-reads the same fact and agrees: lifted.
    record_action_agreement(
        dir.path(),
        "base",
        SAFE,
        &b,
        now + 30,
        SOURCE_ACTION_FACTS,
        &[position_fact()],
    )
    .await;
    assert!(paused_now(dir.path(), "base").is_ok());
}

/// A HyperCore pause about a price read. A cancel's gather re-reads only the
/// permissions root, and a gather of another market reads other precompiles:
/// neither lifts it. A gather that re-reads that price and agrees does. A
/// background pause on the same Safe lifts with an EVM facts agreement, not with
/// the HyperCore one.
#[tokio::test]
async fn a_hypercore_pause_lifts_only_by_a_gather_that_rereads_its_fact() {
    let dir = tempfile::tempdir().unwrap();
    let b = binding(ENDPOINTS, MODULE);
    let now = chrono::Utc::now().timestamp();
    record_contradiction(
        dir.path(),
        "base",
        SAFE,
        &b,
        now,
        "the conversion price differs",
        SOURCE_ACTION_CORE,
        &core_price_fact(),
    )
    .await;
    record_outcome_bound(
        dir.path(),
        "base",
        SAFE,
        Some(&b),
        now,
        &SpotOutcome::Diverged("the balance differs".into()),
    );
    // A cancel path: only the root re-read.
    record_action_agreement(
        dir.path(),
        "base",
        SAFE,
        &b,
        now + 10,
        SOURCE_ACTION_CORE,
        &[core_root_fact()],
    )
    .await;
    assert!(has_pause_from(dir.path(), "base", SAFE, SOURCE_ACTION_CORE));
    // Another market's precompile reads.
    record_action_agreement(
        dir.path(),
        "base",
        SAFE,
        &b,
        now + 11,
        SOURCE_ACTION_CORE,
        &[crate::reads::pinned_call::core_fact(MODULE, &[0x09])],
    )
    .await;
    assert!(has_pause_from(dir.path(), "base", SAFE, SOURCE_ACTION_CORE));
    // A full EVM facts agreement (it covers what the background check
    // compares) lifts the background part, not the HyperCore one.
    record_action_agreement(
        dir.path(),
        "base",
        SAFE,
        &b,
        now + 12,
        SOURCE_ACTION_FACTS,
        &[
            "evm:block".into(),
            BACKGROUND_FACT.into(),
            FULL_EVM_REREAD.into(),
        ],
    )
    .await;
    assert!(!has_pause_from(dir.path(), "base", SAFE, SOURCE_BACKGROUND));
    assert!(paused_now(dir.path(), "base").is_err());
    // The same price re-read and agreed: lifted.
    record_action_agreement(
        dir.path(),
        "base",
        SAFE,
        &b,
        now + 20,
        SOURCE_ACTION_CORE,
        &[core_root_fact(), core_price_fact()],
    )
    .await;
    assert!(paused_now(dir.path(), "base").is_ok());
}

/// Written as a pause file while the records are busy, an action-time pause keeps
/// its kind and its fact when folded.
#[test]
fn an_action_time_pause_file_keeps_its_kind_when_folded() {
    let dir = tempfile::tempdir().unwrap();
    let b = binding(ENDPOINTS, MODULE);
    write_pause_marker_with(
        dir.path(),
        "base",
        SAFE,
        "the root differs",
        None,
        SOURCE_ACTION_FACTS,
        &[position_fact()],
    );
    let later = chrono::Utc::now().timestamp() + 5;
    // A background agreement folds the file into the record, but does not lift it.
    record_outcome_bound(
        dir.path(),
        "base",
        SAFE,
        Some(&b),
        later,
        &SpotOutcome::Agreed,
    );
    assert!(pause_markers(dir.path(), "base").is_empty(), "folded");
    assert!(paused_now(dir.path(), "base").is_err());
    assert!(has_pause_from(
        dir.path(),
        "base",
        SAFE,
        SOURCE_ACTION_FACTS
    ));
}

/// A simulation of a fresh binding runs the first-use check but does not use it
/// up: the send runs it again and saves the agreement.
#[tokio::test]
async fn a_simulation_does_not_use_up_the_first_use_check() {
    let dir = tempfile::tempdir().unwrap();
    set_test_references(vec![rpc::serve(endpoint(5)).await]);
    let configured =
        crate::chain::provider_from_endpoints(&[rpc::serve(endpoint(5)).await], "configured")
            .unwrap();
    confirm_unless_checked_clearing(
        dir.path(),
        "base",
        Some((&configured, ENDPOINTS)),
        SAFE,
        MODULE,
        Some(&balances()),
        &[SAFE],
        Default::default(),
        false,
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        last_agreement(dir.path(), "base", SAFE),
        None,
        "simulate saves nothing"
    );
    gate(dir.path(), Some(&configured)).await.unwrap();
    assert!(
        last_agreement(dir.path(), "base", SAFE).is_some(),
        "the send saves it"
    );
}

/// With the records' lock busy, an action-time pause is written as a pause file
/// WITH its fact, so after it is folded only a re-read of that fact lifts it.
#[tokio::test]
async fn a_lock_busy_action_pause_keeps_its_fact() {
    use std::os::unix::fs::OpenOptionsExt;
    let dir = tempfile::tempdir().unwrap();
    let b = binding(ENDPOINTS, MODULE);
    let now = chrono::Utc::now().timestamp();
    let held = crate::file_lock::ExclusiveFileLock::try_lock(
        std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(dir.path().join("rpc-records.lock"))
            .unwrap(),
    )
    .unwrap()
    .unwrap();
    record_outcome_detailed(
        dir.path(),
        "base",
        SAFE,
        Some(&b),
        now,
        &SpotOutcome::Diverged("the value of the Safe's positions differs".into()),
        None,
        false,
        SOURCE_ACTION_FACTS,
        &[position_fact()],
        std::time::Duration::from_millis(100),
        std::time::Duration::from_millis(100),
    );
    drop(held);
    assert_eq!(
        pause_markers(dir.path(), "base").len(),
        1,
        "written as a pause file"
    );
    // A background agreement folds it but does not lift it, and the fact is kept.
    record_outcome_bound(
        dir.path(),
        "base",
        SAFE,
        Some(&b),
        now + 10,
        &SpotOutcome::Agreed,
    );
    assert!(paused_now(dir.path(), "base").is_err());
    // Another fact agreeing does not lift it; its own fact does.
    record_action_agreement(
        dir.path(),
        "base",
        SAFE,
        &b,
        now + 20,
        SOURCE_ACTION_FACTS,
        &[evm_fact(MODULE, &[0x01])],
    )
    .await;
    assert!(paused_now(dir.path(), "base").is_err());
    record_action_agreement(
        dir.path(),
        "base",
        SAFE,
        &b,
        now + 30,
        SOURCE_ACTION_FACTS,
        &[position_fact()],
    )
    .await;
    assert!(paused_now(dir.path(), "base").is_ok());
}

/// An action-time pause with no fact (a legacy entry) survives a background
/// agreement, an agreement of the other kind, and a same-kind agreement on some
/// other fact; only a same-kind full re-read lifts it.
#[tokio::test]
async fn a_factless_action_pause_lifts_only_by_a_full_same_kind_reread() {
    for (kind, other, full) in [
        (SOURCE_ACTION_FACTS, SOURCE_ACTION_CORE, FULL_EVM_REREAD),
        (SOURCE_ACTION_CORE, SOURCE_ACTION_FACTS, FULL_CORE_REREAD),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let b = binding(ENDPOINTS, MODULE);
        let now = chrono::Utc::now().timestamp();
        let legacy = serde_json::json!({
            record_key("base", SAFE): {"what": "a legacy difference", "since": now, "sources": [kind]},
        });
        std::fs::write(
            dir.path().join("rpc-divergence.json"),
            serde_json::to_vec(&legacy).unwrap(),
        )
        .unwrap();
        assert!(paused_now(dir.path(), "base").is_err());
        record_outcome_bound(
            dir.path(),
            "base",
            SAFE,
            Some(&b),
            now + 10,
            &SpotOutcome::Agreed,
        );
        assert!(
            paused_now(dir.path(), "base").is_err(),
            "{kind}: background"
        );
        let other_full = if other == SOURCE_ACTION_CORE {
            FULL_CORE_REREAD
        } else {
            FULL_EVM_REREAD
        };
        record_action_agreement(
            dir.path(),
            "base",
            SAFE,
            &b,
            now + 20,
            other,
            &[other_full.to_string()],
        )
        .await;
        assert!(
            paused_now(dir.path(), "base").is_err(),
            "{kind}: other kind"
        );
        record_action_agreement(
            dir.path(),
            "base",
            SAFE,
            &b,
            now + 30,
            kind,
            &[
                evm_fact(MODULE, &[0x01]),
                crate::reads::pinned_call::core_fact(MODULE, &[0x01]),
            ],
        )
        .await;
        assert!(
            paused_now(dir.path(), "base").is_err(),
            "{kind}: some other fact"
        );
        record_action_agreement(
            dir.path(),
            "base",
            SAFE,
            &b,
            now + 40,
            kind,
            &[full.to_string()],
        )
        .await;
        assert!(
            paused_now(dir.path(), "base").is_ok(),
            "{kind}: full re-read"
        );
    }
}

/// The on-demand re-check of a pause, with `core_full` answering `full`.
async fn recheck(dir: &Path, configured: &RootProvider, full: bool) -> Recheck {
    recheck_as(dir, configured, full, None).await
}

const OPERATOR: Address = Address::repeat_byte(0x0b);

/// [`recheck`] with the operator the module reads are sent from.
async fn recheck_as(
    dir: &Path,
    configured: &RootProvider,
    full: bool,
    operator: Option<Address>,
) -> Recheck {
    recheck_with(dir, configured, full, operator, Some(None)).await
}

/// [`recheck_as`] with what the Safe holds (`positions`).
async fn recheck_with(
    dir: &Path,
    configured: &RootProvider,
    full: bool,
    operator: Option<Address>,
    positions: Option<Option<PositionValuesRead>>,
) -> Recheck {
    // A check counts only if it started after the pause was recorded (the
    // records keep whole seconds).
    tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
    recheck_pause(
        dir,
        "base",
        configured,
        ENDPOINTS,
        SAFE,
        MODULE,
        operator,
        Some(&balances()),
        positions,
        Default::default(),
        move |_, _| async move { full },
    )
    .await
}

/// A position-value pause, recorded a moment ago.
async fn position_pause(dir: &Path) {
    record_contradiction(
        dir,
        "base",
        SAFE,
        &binding(ENDPOINTS, MODULE),
        chrono::Utc::now().timestamp() - 5,
        "the value of the Safe's positions differs",
        SOURCE_ACTION_FACTS,
        &position_fact(),
    )
    .await;
}

/// An endpoint answering the position read with `answer` (`None`: the stub
/// reverts it).
async fn answering_positions(answer: Option<Vec<u8>>) -> String {
    let s = endpoint(5);
    if let Some(a) = answer {
        s.lock()
            .unwrap()
            .calls
            .insert((MODULE, vec![0xab, 0xcd]), a);
    }
    rpc::serve(s).await
}

/// The position was closed: asked from the operator, both sides answer
/// successfully that nothing is there (a well-formed "no positions"
/// answer). That agreed absence clears the fact and the pause lifts.
#[tokio::test]
async fn a_stale_position_fact_clears_by_agreed_absence() {
    let dir = tempfile::tempdir().unwrap();
    let none_held = Vec::<U256>::new().abi_encode();
    set_test_references(vec![answering_positions(Some(none_held.clone())).await]);
    let configured = crate::chain::provider_from_endpoints(
        &[answering_positions(Some(none_held)).await],
        "configured",
    )
    .unwrap();
    position_pause(dir.path()).await;
    assert!(paused_now(dir.path(), "base").is_err());
    let report = recheck_as(dir.path(), &configured, false, Some(OPERATOR)).await;
    assert_eq!(report.unavailable, None, "{report:?}");
    assert!(report.lifted, "{report:?}");
    assert!(paused_now(dir.path(), "base").is_ok());
}

/// A revert is no answer, never an agreed absence: both sides reverting (as an
/// operator-gated read asked without its operator does) leaves the fact, with the
/// operator unknown or known.
#[tokio::test]
async fn both_sides_reverting_never_clears_a_fact() {
    for operator in [None, Some(OPERATOR)] {
        let dir = tempfile::tempdir().unwrap();
        set_test_references(vec![answering_positions(None).await]);
        let configured =
            crate::chain::provider_from_endpoints(&[answering_positions(None).await], "configured")
                .unwrap();
        position_pause(dir.path()).await;
        let report = recheck_as(dir.path(), &configured, false, operator).await;
        assert!(!report.lifted, "{operator:?}: {report:?}");
        assert!(paused_now(dir.path(), "base").is_err());
    }
}

/// Gone on one side only is a contradiction: the fact stays (the configured side
/// answers a value, the reference reverts, operator set).
#[tokio::test]
async fn a_one_sided_absence_stays() {
    let dir = tempfile::tempdir().unwrap();
    set_test_references(vec![answering_positions(None).await]);
    let configured = crate::chain::provider_from_endpoints(
        &[answering_positions(Some(U256::from(9).abi_encode())).await],
        "configured",
    )
    .unwrap();
    position_pause(dir.path()).await;
    let report = recheck_as(dir.path(), &configured, true, Some(OPERATOR)).await;
    assert!(!report.lifted, "{report:?}");
    assert_eq!(report.left, 1);
    assert!(paused_now(dir.path(), "base").is_err());
}

/// Two empty `0x` answers to a HyperCore read (neither node serves that
/// precompile at the block) are no answer, never agreement.
#[tokio::test]
async fn two_empty_answers_never_clear_a_hypercore_fact() {
    let dir = tempfile::tempdir().unwrap();
    let precompile = alloy::primitives::address!("000000000000000000000000000000000000080f");
    let input = vec![0x01, 0x02];
    let empty = || {
        let s = endpoint(5);
        s.lock()
            .unwrap()
            .calls
            .insert((precompile, input.clone()), vec![]);
        s
    };
    set_test_references(vec![rpc::serve(empty()).await]);
    let configured =
        crate::chain::provider_from_endpoints(&[rpc::serve(empty()).await], "configured").unwrap();
    record_contradiction(
        dir.path(),
        "base",
        SAFE,
        &binding(ENDPOINTS, MODULE),
        chrono::Utc::now().timestamp() - 5,
        "a HyperCore read differs",
        SOURCE_ACTION_CORE,
        &crate::reads::pinned_call::core_fact(precompile, &input),
    )
    .await;
    let report = recheck_as(dir.path(), &configured, false, Some(OPERATOR)).await;
    assert!(!report.lifted, "{report:?}");
    assert!(paused_now(dir.path(), "base").is_err());
}

/// A pause recorded because a HyperCore price moved between two reads lifts at the next re-check,
/// though the price keeps moving.
#[tokio::test]
async fn a_pause_over_a_moved_price_lifts_at_the_recheck() {
    let dir = tempfile::tempdir().unwrap();
    let spot = alloy::primitives::address!("0000000000000000000000000000000000000808");
    let input = 107u32.abi_encode();
    let priced = |price: u64| {
        let s = endpoint(5);
        s.lock()
            .unwrap()
            .calls
            .insert((spot, input.clone()), price.abi_encode());
        s
    };
    set_test_references(vec![rpc::serve(priced(65_135_000)).await]);
    let configured = crate::chain::provider_from_endpoints(
        &[rpc::serve(priced(65_101_000)).await],
        "configured",
    )
    .unwrap();
    record_contradiction(
        dir.path(),
        "base",
        SAFE,
        &binding(ENDPOINTS, MODULE),
        chrono::Utc::now().timestamp() - 5,
        "a HyperCore read differs",
        SOURCE_ACTION_CORE,
        &crate::reads::pinned_call::core_fact(spot, &input),
    )
    .await;
    let report = recheck_as(dir.path(), &configured, false, Some(OPERATOR)).await;
    assert!(report.lifted, "{report:?}");
    // With one more recorded difference, the pause stays, whichever check runs.
    let since = chrono::Utc::now().timestamp() - 5;
    let other = crate::reads::pinned_call::core_fact(
        alloy::primitives::address!("0000000000000000000000000000000000000813"),
        &[0x01, 0x02],
    );
    let price = crate::reads::pinned_call::core_fact(spot, &input);
    let pause = async |facts: &[&String]| {
        for fact in facts {
            record_contradiction(
                dir.path(),
                "base",
                SAFE,
                &binding(ENDPOINTS, MODULE),
                since,
                "a HyperCore read differs",
                SOURCE_ACTION_CORE,
                fact,
            )
            .await;
        }
    };
    pause(&[&price, &other]).await;
    let report = recheck_as(dir.path(), &configured, false, Some(OPERATOR)).await;
    assert!(!report.lifted, "{report:?}");
    assert_eq!(pause_facts(dir.path(), "base", SAFE), vec![other.clone()]);
    // The background check lifts a pause that is only about prices, and nothing else.
    let background = async || {
        tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
        record_outcome_bound(
            dir.path(),
            "base",
            SAFE,
            Some(&binding(ENDPOINTS, MODULE)),
            chrono::Utc::now().timestamp(),
            &SpotOutcome::Agreed,
        );
    };
    pause(&[&price]).await;
    background().await;
    assert_eq!(pause_facts(dir.path(), "base", SAFE), vec![other]);
    std::fs::remove_file(dir.path().join("rpc-divergence.json")).unwrap();
    pause(&[&price]).await;
    assert!(paused_now(dir.path(), "base").is_err());
    background().await;
    assert!(paused_now(dir.path(), "base").is_ok());
}

/// The HyperCore closed marker clears only by the full HyperCore re-read,
/// never by anything else the re-check does.
#[tokio::test]
async fn the_core_closed_marker_clears_only_by_the_full_core_reread() {
    let dir = tempfile::tempdir().unwrap();
    set_test_references(vec![rpc::serve(endpoint(5)).await]);
    let configured =
        crate::chain::provider_from_endpoints(&[rpc::serve(endpoint(5)).await], "configured")
            .unwrap();
    let since = chrono::Utc::now().timestamp() - 5;
    let legacy = serde_json::json!({
        record_key("base", SAFE): {"what": "a HyperCore read differs", "since": since,
            "sources": [SOURCE_ACTION_CORE]},
    });
    std::fs::write(
        dir.path().join("rpc-divergence.json"),
        serde_json::to_vec(&legacy).unwrap(),
    )
    .unwrap();
    assert_eq!(
        pause_facts(dir.path(), "base", SAFE),
        vec![FULL_CORE_REREAD.to_string()]
    );
    let report = recheck(dir.path(), &configured, false).await;
    assert!(!report.lifted, "{report:?}");
    assert!(paused_now(dir.path(), "base").is_err());
    let report = recheck(dir.path(), &configured, true).await;
    assert!(report.lifted, "{report:?}");
    assert!(paused_now(dir.path(), "base").is_ok());
}

/// The re-check of a background pause re-runs the background comparison:
/// agreeing, it lifts; no reference, it changes nothing.
#[tokio::test]
async fn a_background_pause_rechecks_and_lifts_when_it_agrees() {
    let dir = tempfile::tempdir().unwrap();
    let b = binding(ENDPOINTS, MODULE);
    record_outcome_bound(
        dir.path(),
        "base",
        SAFE,
        Some(&b),
        chrono::Utc::now().timestamp() - 5,
        &SpotOutcome::Diverged("the balance differs".into()),
    );
    let configured =
        crate::chain::provider_from_endpoints(&[rpc::serve(endpoint(5)).await], "configured")
            .unwrap();
    set_test_references(vec!["http://127.0.0.1:1".into()]);
    let report = recheck(dir.path(), &configured, false).await;
    assert!(report.unavailable.is_some() && !report.lifted, "{report:?}");
    set_test_references(vec![rpc::serve(endpoint(5)).await]);
    let report = recheck(dir.path(), &configured, false).await;
    assert!(report.lifted, "{report:?}");
}

/// The paused-network refusal names the re-check as the next step.
#[test]
fn the_paused_network_refusal_names_the_recheck() {
    let next = network_paused_next("Actions on this network are paused: x.", false);
    assert!(next.contains("recheck_network_pause"), "{next}");
    const WRITE_TOOLS: &str = include_str!("../tools/write_tools.rs");
    assert!(WRITE_TOOLS.contains(r#""use_instead": {"tool": "recheck_network_pause"}"#));
    const PIPELINE: &str = include_str!("../pipeline/mod.rs");
    assert!(PIPELINE.contains(r#"serde_json::json!({"tool": "recheck_network_pause"})"#));
}

/// A failed reading recorded on top of an action-time pause is still that action
/// pause. Simulate's gate (which records nothing) must say "not ready" (paused,
/// so its send_gate names the recheck), never "ready" for a send that would then
/// be refused.
#[tokio::test]
async fn a_failed_read_merged_onto_an_action_pause_is_never_ready() {
    let dir = tempfile::tempdir().unwrap();
    set_test_references(vec![rpc::serve(endpoint(5)).await]);
    let configured =
        crate::chain::provider_from_endpoints(&[rpc::serve(endpoint(5)).await], "configured")
            .unwrap();
    position_pause(dir.path()).await;
    failed_reading_pause(dir.path()).await;
    let simulate = send(dir.path(), &configured, false).await;
    assert!(
        matches!(simulate, Err(crate::Error::NetworkPaused { .. })),
        "{simulate:?}"
    );
    let sent = send(dir.path(), &configured, true).await;
    assert!(
        matches!(sent, Err(crate::Error::NetworkPaused { .. })),
        "{sent:?}"
    );
    // Only the action-time fact's own re-check can clear it.
    assert!(pause_facts(dir.path(), "base", SAFE).contains(&position_fact()));
}

/// An unreadable record is set aside (kept for support), replaced by one that
/// pauses the network with closed markers, and the full re-check that follows
/// lifts it once everything agrees.
#[tokio::test]
async fn an_unreadable_record_is_set_aside_and_a_full_agreement_lifts_it() {
    let dir = tempfile::tempdir().unwrap();
    set_test_references(vec![rpc::serve(endpoint(5)).await]);
    let configured =
        crate::chain::provider_from_endpoints(&[rpc::serve(endpoint(5)).await], "configured")
            .unwrap();
    std::fs::write(dir.path().join("rpc-divergence.json"), b"{broken").unwrap();
    let aside = reset_unreadable_record(dir.path(), &[("base".to_string(), SAFE)])
        .unwrap()
        .expect("set aside");
    assert_eq!(
        std::fs::read(&aside).unwrap(),
        b"{broken",
        "kept for support"
    );
    assert!(aside.starts_with(dir.path()));
    assert_eq!(
        pause_facts(dir.path(), "base", SAFE),
        vec![FULL_EVM_REREAD.to_string()]
    );
    assert!(
        paused_now(dir.path(), "base").is_err(),
        "the reset itself lifts nothing"
    );
    // A Safe holding no accounting position needs no operator for the full EVM
    // re-read (nothing operator-gated is read), so a read-only build with no
    // operator clears the reset's marker from chat.
    let report = recheck(dir.path(), &configured, false).await;
    assert!(report.lifted, "{report:?}");
    assert!(paused_now(dir.path(), "base").is_ok());
    // A readable record is left alone.
    assert_eq!(
        reset_unreadable_record(dir.path(), &[("base".to_string(), SAFE)]),
        Ok(None)
    );
}

/// A partial agreement after the reset leaves the network paused: on HyperEVM the
/// HyperCore marker needs the full HyperCore re-read too.
#[tokio::test]
async fn after_a_reset_a_partial_agreement_leaves_the_network_paused() {
    let dir = tempfile::tempdir().unwrap();
    set_test_references(vec![rpc::serve(endpoint(5)).await]);
    let configured =
        crate::chain::provider_from_endpoints(&[rpc::serve(endpoint(5)).await], "configured")
            .unwrap();
    std::fs::write(dir.path().join("rpc-divergence.json"), b"{broken").unwrap();
    reset_unreadable_record(dir.path(), &[("hyperevm".to_string(), SAFE)])
        .unwrap()
        .expect("set aside");
    assert!(pause_facts(dir.path(), "hyperevm", SAFE).contains(&FULL_CORE_REREAD.to_string()));
    tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
    let report = recheck_pause(
        dir.path(),
        "hyperevm",
        &configured,
        ENDPOINTS,
        SAFE,
        MODULE,
        Some(OPERATOR),
        Some(&balances()),
        Some(None),
        Default::default(),
        |_, _| async { false },
    )
    .await;
    assert!(!report.lifted, "{report:?}");
    assert_eq!(
        pause_facts(dir.path(), "hyperevm", SAFE),
        vec![FULL_CORE_REREAD.to_string()]
    );
    assert!(paused_now(dir.path(), "hyperevm").is_err());
}

/// A record that is a link is refused, never followed or moved.
#[test]
fn a_linked_record_is_refused_not_followed() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("elsewhere.json");
    std::fs::write(&target, b"{broken").unwrap();
    std::os::unix::fs::symlink(&target, dir.path().join("rpc-divergence.json")).unwrap();
    assert_eq!(
        reset_unreadable_record(dir.path(), &[("base".to_string(), SAFE)]),
        Err(RESET_REFUSED_LINK.to_string())
    );
    assert!(
        std::fs::symlink_metadata(dir.path().join("rpc-divergence.json"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        std::fs::read(&target).unwrap(),
        b"{broken",
        "the target is untouched"
    );
    assert!(paused_now(dir.path(), "base").is_err(), "still paused");
}

/// A failed step never leaves the path empty. When the fresh record can't be
/// written, or the aside copy can't be made, the unreadable record stays in place
/// and the network stays paused.
#[test]
fn a_failed_reset_step_leaves_the_unreadable_record_in_place() {
    for step in ["write", "aside"] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rpc-divergence.json");
        std::fs::write(&path, b"{broken").unwrap();
        fail_reset_at(Some(step));
        let reset = reset_unreadable_record(dir.path(), &[("base".to_string(), SAFE)]);
        fail_reset_at(None);
        assert!(reset.is_err(), "{step}: {reset:?}");
        assert_eq!(
            std::fs::read(&path).unwrap(),
            b"{broken",
            "{step}: left in place"
        );
        assert_eq!(
            divergence(dir.path(), "base").as_deref(),
            Some(UNREADABLE_RECORD)
        );
        assert!(
            paused_now(dir.path(), "base").is_err(),
            "{step}: still paused"
        );
        // No stray temporary or aside file is left behind.
        let left: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .filter(|n| n.contains("reset-tmp") || n.contains("unreadable-"))
            .collect();
        assert!(left.is_empty(), "{step}: {left:?}");
    }
}

/// After a reset, a recheck whose position read fails (it reverts on both sides)
/// is not a full EVM re-read: the network stays paused. So does one where what
/// the Safe holds is not known.
#[tokio::test]
async fn after_a_reset_a_failed_position_read_leaves_the_network_paused() {
    let dir = tempfile::tempdir().unwrap();
    set_test_references(vec![answering_positions(None).await]);
    let configured =
        crate::chain::provider_from_endpoints(&[answering_positions(None).await], "configured")
            .unwrap();
    std::fs::write(dir.path().join("rpc-divergence.json"), b"{broken").unwrap();
    reset_unreadable_record(dir.path(), &[("base".to_string(), SAFE)])
        .unwrap()
        .expect("set aside");
    let held = || {
        Some(Some(PositionValuesRead {
            caller: None,
            data: vec![0xab, 0xcd],
        }))
    };
    let report = recheck_with(dir.path(), &configured, false, Some(OPERATOR), held()).await;
    assert!(!report.lifted, "{report:?}");
    let report = recheck_with(dir.path(), &configured, false, Some(OPERATOR), None).await;
    assert!(!report.lifted, "unknown holdings: {report:?}");
    assert_eq!(
        pause_facts(dir.path(), "base", SAFE),
        vec![FULL_EVM_REREAD.to_string()]
    );
    assert!(paused_now(dir.path(), "base").is_err());
    // The position read answered on both sides: the full re-read lifts it.
    let none_held = Vec::<U256>::new().abi_encode();
    set_test_references(vec![answering_positions(Some(none_held.clone())).await]);
    let configured = crate::chain::provider_from_endpoints(
        &[answering_positions(Some(none_held)).await],
        "configured",
    )
    .unwrap();
    let report = recheck_with(dir.path(), &configured, false, Some(OPERATOR), held()).await;
    assert!(report.lifted, "{report:?}");
}

/// The operator is still required when the Safe holds positions: without it the
/// position values can't be read, so the reset's marker stays even though both
/// sides would answer.
#[tokio::test]
async fn after_a_reset_held_positions_without_an_operator_stay_paused() {
    let dir = tempfile::tempdir().unwrap();
    let none_held = Vec::<U256>::new().abi_encode();
    set_test_references(vec![answering_positions(Some(none_held.clone())).await]);
    let configured = crate::chain::provider_from_endpoints(
        &[answering_positions(Some(none_held)).await],
        "configured",
    )
    .unwrap();
    std::fs::write(dir.path().join("rpc-divergence.json"), b"{broken").unwrap();
    reset_unreadable_record(dir.path(), &[("base".to_string(), SAFE)])
        .unwrap()
        .expect("set aside");
    let held = Some(Some(PositionValuesRead {
        caller: None,
        data: vec![0xab, 0xcd],
    }));
    let report = recheck_with(dir.path(), &configured, false, None, held).await;
    assert!(!report.lifted, "{report:?}");
    assert_eq!(
        pause_facts(dir.path(), "base", SAFE),
        vec![FULL_EVM_REREAD.to_string()]
    );
    // Holdings unknown, no operator: stays too.
    let report = recheck_with(dir.path(), &configured, false, None, None).await;
    assert!(!report.lifted, "{report:?}");
    assert!(paused_now(dir.path(), "base").is_err());
}

/// A temporary record a crash left behind is swept by the next repair.
#[test]
fn a_crash_leftover_is_swept_by_the_next_repair() {
    let dir = tempfile::tempdir().unwrap();
    let stale = dir.path().join("rpc-divergence.json.reset-tmp-1-2");
    std::fs::write(&stale, b"{}").unwrap();
    std::fs::write(dir.path().join("rpc-divergence.json"), b"{broken").unwrap();
    reset_unreadable_record(dir.path(), &[("base".to_string(), SAFE)])
        .unwrap()
        .expect("set aside");
    assert!(!stale.exists(), "swept");
}

/// Two repairs in the same second keep both unreadable copies.
#[test]
fn two_repairs_in_the_same_second_keep_both_copies() {
    let dir = tempfile::tempdir().unwrap();
    let mut asides = Vec::new();
    for content in [b"{one".as_slice(), b"{two".as_slice()] {
        std::fs::write(dir.path().join("rpc-divergence.json"), content).unwrap();
        asides.push(
            reset_unreadable_record(dir.path(), &[("base".to_string(), SAFE)])
                .unwrap()
                .expect("set aside"),
        );
    }
    assert_ne!(asides[0], asides[1]);
    assert_eq!(std::fs::read(&asides[0]).unwrap(), b"{one");
    assert_eq!(std::fs::read(&asides[1]).unwrap(), b"{two");
}
