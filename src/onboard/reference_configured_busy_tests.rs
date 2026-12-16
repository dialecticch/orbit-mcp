//! The configured connection answering 429 (a free public list on a busy day) is
//! not a disagreement: it never pauses the network, while a configured side that
//! answers something different still does.
use super::*;
use crate::onboard::reference_reads::Tuning;
use crate::onboard::rpc_stub_tests_support::{self as rpc, Stub};
use alloy::primitives::U256;
use alloy::sol_types::SolValue as _;

const SAFE: Address = Address::repeat_byte(0x5a);
const MODULE: Address = Address::repeat_byte(0x6b);
const TOKEN: Address = Address::repeat_byte(0x7c);
const ACCT: Address = Address::repeat_byte(0x8d);
const OWNER: Address = Address::repeat_byte(0xa1);

fn endpoint() -> Stub {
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
            U256::from(5).abi_encode(),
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

async fn configured(stub: Stub) -> RootProvider {
    crate::chain::provider_from_endpoints(&[rpc::serve(stub).await], "configured").unwrap()
}

#[tokio::test]
async fn a_busy_configured_connection_never_pauses_the_network() {
    rpc::warm().await;
    let dir = tempfile::tempdir().unwrap();
    set_test_references(vec![rpc::serve(endpoint()).await]);
    let busy = endpoint();
    busy.lock().unwrap().always_busy = true;
    let provider = configured(busy.clone()).await;
    let outcome = spot_check_safe(
        dir.path(),
        "base",
        &provider,
        SAFE,
        MODULE,
        Some(&balances()),
        "test-binding",
        Default::default(),
    )
    .await;
    assert_eq!(outcome, SpotOutcome::Unverifiable);
    assert_eq!(divergence(dir.path(), "base"), None);
    // The poller's reading through it failed with the same 429: no pause.
    record_reading_failure(
        dir.path(),
        "base",
        SAFE,
        &SpotOutcome::Agreed,
        "Portfolio token inventory could not be synchronized: get_logs [1, 2] after 5 \
         retries: HTTP error 429 with body: {\"code\":-32011,\"message\":\"request limit reached\"}",
    );
    record_reading_failure(
        dir.path(),
        "base",
        SAFE,
        &SpotOutcome::Agreed,
        "the live read took longer than 45s",
    );
    assert_eq!(divergence(dir.path(), "base"), None);
    // Once it answers again, the check agrees and an action confirms.
    busy.lock().unwrap().always_busy = false;
    assert_eq!(
        spot_check_safe(
            dir.path(),
            "base",
            &provider,
            SAFE,
            MODULE,
            Some(&balances()),
            "test-binding",
            Default::default()
        )
        .await,
        SpotOutcome::Agreed
    );
    let probe = SafeProbe {
        safe: SAFE,
        module: MODULE,
        tokens: vec![TOKEN],
        position_values: None,
    };
    action_check(&provider, "base", 100, &probe, Tuning::default())
        .await
        .unwrap();
}

#[tokio::test]
async fn a_configured_connection_answering_differently_still_pauses() {
    rpc::warm().await;
    let dir = tempfile::tempdir().unwrap();
    set_test_references(vec![rpc::serve(endpoint()).await]);
    let liar = endpoint();
    liar.lock().unwrap().calls.insert(
        (
            MODULE,
            crate::chain::module::IOracleRegistry::getPriceCall {
                baseToken: TOKEN,
                quoteToken: ACCT,
            }
            .abi_encode(),
        ),
        U256::from(999).abi_encode(),
    );
    let provider = configured(liar).await;
    let SpotOutcome::Diverged(_) = spot_check_safe(
        dir.path(),
        "base",
        &provider,
        SAFE,
        MODULE,
        Some(&balances()),
        "test-binding",
        Default::default(),
    )
    .await
    else {
        panic!("a different value must pause");
    };
    assert!(divergence(dir.path(), "base").is_some());
    // A reading that failed by answering wrong (not a network failure) still pauses.
    let dir = tempfile::tempdir().unwrap();
    record_reading_failure(
        dir.path(),
        "base",
        SAFE,
        &SpotOutcome::Agreed,
        "Portfolio RPC belongs to another chain",
    );
    assert!(divergence(dir.path(), "base").is_some());
}

#[test]
fn network_failures_are_told_apart_from_answers() {
    for why in [
        "HTTP error 429 with body: {}",
        "error sending request for url (http://x)",
        "operation timed out",
        "dns error: failed to lookup address information",
        "connection refused",
    ] {
        assert!(reading_failure_is_network(why), "{why}");
    }
    for why in [
        "Portfolio RPC belongs to another chain",
        "decimals() returned an unreadable answer",
    ] {
        assert!(!reading_failure_is_network(why), "{why}");
    }
}

/// An error on the configured connection that is not a revert (a node without the
/// state at that block) is no answer, never "this call fails": against a reference
/// whose position read reverts, the action is refused as unanswered.
#[tokio::test]
async fn a_non_revert_error_on_the_position_read_is_no_answer() {
    rpc::warm().await;
    set_test_references(vec![rpc::serve(endpoint()).await]);
    let pruned = endpoint();
    pruned.lock().unwrap().unknown_call_error = Some("missing trie node abc".into());
    let provider = configured(pruned).await;
    let probe = SafeProbe {
        safe: SAFE,
        module: MODULE,
        tokens: vec![TOKEN],
        position_values: Some(PositionValuesRead {
            caller: Some(OWNER),
            data: vec![0xab, 0xcd],
        }),
    };
    let checked = action_check(&provider, "base", 100, &probe, Tuning::default()).await;
    assert!(checked.is_err(), "a non-answer never agrees with a revert");
    // Both sides reverting is still the same answer (an older module).
    let provider = configured(endpoint()).await;
    action_check(&provider, "base", 100, &probe, Tuning::default())
        .await
        .unwrap();
}

/// Only a revert is a revert; a node without the state, or a rate limit, is not.
#[test]
fn only_a_revert_answer_is_a_revert() {
    use alloy::rpc::json_rpc::{ErrorPayload, RpcError};
    let resp = |code: i64, message: &'static str| -> alloy::transports::TransportError {
        RpcError::ErrorResp(ErrorPayload {
            code,
            message: message.into(),
            data: None,
        })
    };
    assert!(is_revert_error(&resp(3, "execution reverted")));
    assert!(is_revert_error(&resp(-32000, "Execution Reverted: x")));
    assert!(!is_revert_error(&resp(-32000, "missing trie node")));
    assert!(!is_revert_error(&resp(-32005, "limit exceeded")));
    assert!(!is_revert_error(
        &alloy::transports::TransportErrorKind::custom_str("operation timed out")
    ));
    assert!(is_call_revert(&alloy::contract::Error::TransportError(
        resp(3, "execution reverted")
    )));
}

/// How long the background check has been unable to compare is kept per Safe, from
/// the first unverifiable check, and cleared by the next one that compared. It
/// pauses nothing.
#[tokio::test]
async fn the_background_check_counts_how_long_it_has_been_unverifiable() {
    rpc::warm().await;
    let dir = tempfile::tempdir().unwrap();
    set_test_references(vec![rpc::serve(endpoint()).await]);
    let busy = endpoint();
    busy.lock().unwrap().always_busy = true;
    let provider = configured(busy.clone()).await;
    let held = balances();
    let check = || {
        spot_check_safe(
            dir.path(),
            "base",
            &provider,
            SAFE,
            MODULE,
            Some(&held),
            "test-binding",
            Default::default(),
        )
    };
    assert_eq!(unverifiable_since(dir.path(), "base", SAFE), None);
    let before = chrono::Utc::now().timestamp();
    assert_eq!(check().await, SpotOutcome::Unverifiable);
    let since = unverifiable_since(dir.path(), "base", SAFE).expect("counted");
    assert!(since >= before, "{since} {before}");
    // A second unverifiable check keeps the first time.
    tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
    assert_eq!(check().await, SpotOutcome::Unverifiable);
    assert_eq!(unverifiable_since(dir.path(), "base", SAFE), Some(since));
    assert_eq!(unverifiable_since(dir.path(), "hyperevm", SAFE), None);
    assert_eq!(divergence(dir.path(), "base"), None, "it pauses nothing");
    // A check that compared clears it.
    busy.lock().unwrap().always_busy = false;
    assert_eq!(check().await, SpotOutcome::Agreed);
    assert_eq!(unverifiable_since(dir.path(), "base", SAFE), None);
}

/// Both sides reverting is "couldn't compare", never an agreement: the position
/// fact is not agreed, so an action-time pause about it is not lifted. A read both
/// answered with the same value is agreed.
#[tokio::test]
async fn both_sides_reverting_lifts_no_action_time_pause() {
    rpc::warm().await;
    let dir = tempfile::tempdir().unwrap();
    set_test_references(vec![rpc::serve(endpoint()).await]);
    let provider = configured(endpoint()).await;
    let probe = SafeProbe {
        safe: SAFE,
        module: MODULE,
        tokens: vec![TOKEN],
        position_values: Some(PositionValuesRead {
            caller: Some(OWNER),
            data: vec![0xab, 0xcd],
        }),
    };
    let facts = action_check(&provider, "base", 100, &probe, Tuning::default())
        .await
        .unwrap();
    let position = evm_fact(MODULE, &[0xab, 0xcd]);
    assert!(
        !facts.agreed_facts.contains(&position),
        "{:?}",
        facts.agreed_facts
    );
    let balance = evm_fact(
        TOKEN,
        &crate::chain::module::IERC20::balanceOfCall { account: SAFE }.abi_encode(),
    );
    assert!(
        facts.agreed_facts.contains(&balance),
        "{:?}",
        facts.agreed_facts
    );
    // A pause about the position read stays after that action's agreement.
    let b = binding(&["http://configured".to_string()], MODULE);
    let now = chrono::Utc::now().timestamp();
    record_contradiction(
        dir.path(),
        "base",
        SAFE,
        &b,
        now,
        "the value of the Safe's positions differs",
        SOURCE_ACTION_FACTS,
        &position,
    )
    .await;
    record_action_agreement(
        dir.path(),
        "base",
        SAFE,
        &b,
        now + 1,
        SOURCE_ACTION_FACTS,
        &facts.agreed_facts,
    )
    .await;
    assert!(
        pause_facts(dir.path(), "base", SAFE).contains(&position),
        "both reverting lifts nothing"
    );
}
