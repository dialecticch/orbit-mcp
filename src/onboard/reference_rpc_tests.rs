//! Adopting a new connection, and spot checks while running, are judged against Orbit's
//! compiled-in reference connections.
use super::*;

/// The send gate's answer, read the way it reads it: refused only while a pause stands.
fn paused_now(dir: &Path, chain: &str) -> crate::Result<()> {
    refuse_if_paused_among(dir, chain, None)
}
use crate::onboard::owner_pin::{OwnerPin, PinSource};
use crate::onboard::rpc_stub_tests_support::{self as rpc, Stub};

const SAFE: Address = Address::repeat_byte(0x5a);
const MODULE: Address = Address::repeat_byte(0x6b);
const TOKEN: Address = Address::repeat_byte(0x7c);
const ACCT: Address = Address::repeat_byte(0x8d);
const OWNER: Address = Address::repeat_byte(0xa1);
const ATTACKER: Address = Address::repeat_byte(0xee);

fn endpoint(hash: u8, owners: Vec<Address>) -> Stub {
    let s = rpc::state(100, hash);
    s.lock().unwrap().owners.insert(SAFE, (owners, 1));
    s
}

async fn references(stubs: &[Stub]) {
    let mut urls = Vec::new();
    for s in stubs {
        urls.push(rpc::serve(s.clone()).await);
    }
    set_test_references(urls);
}

fn recorded(owners: &[Address]) -> Vec<SafeOnChain> {
    vec![SafeOnChain {
        safe: SAFE,
        pin: Some(OwnerPin::new(8453, SAFE, owners, 1, PinSource::Reference).unwrap()),
    }]
}

#[tokio::test]
async fn a_matching_connection_is_adopted() {
    references(&[endpoint(0x11, vec![OWNER])]).await;
    let candidate = rpc::serve(endpoint(0x11, vec![OWNER])).await;
    assert_eq!(
        check_adoption(&[candidate], "base", &recorded(&[OWNER])).await,
        Ok(())
    );
}

fn unrecorded() -> Vec<SafeOnChain> {
    vec![SafeOnChain {
        safe: SAFE,
        pin: None,
    }]
}

/// A connection on another network (its chain id) is refused, whatever the references say.
#[tokio::test]
async fn a_connection_on_another_network_is_refused() {
    set_test_references(vec!["http://127.0.0.1:1".into()]);
    let other = endpoint(0x11, vec![OWNER]);
    other.lock().unwrap().chain_id = 1;
    let candidate = rpc::serve(other).await;
    assert_eq!(
        check_adoption(&[candidate], "base", &recorded(&[OWNER])).await,
        Err(AdoptionRefusal::DifferentChain)
    );
    assert!(
        AdoptionRefusal::DifferentChain
            .sentence()
            .contains("on another network")
    );
}

/// A Safe with no owner record still needs the references' block: a
/// different history is refused.
#[tokio::test]
async fn an_unrecorded_safe_still_compares_the_history_with_the_references() {
    references(&[endpoint(0x11, vec![OWNER])]).await;
    let candidate = rpc::serve(endpoint(0x22, vec![OWNER])).await;
    assert_eq!(
        check_adoption(&[candidate], "base", &unrecorded()).await,
        Err(AdoptionRefusal::DifferentChain)
    );
}

#[tokio::test]
async fn a_connection_reporting_different_owners_is_refused() {
    references(&[endpoint(0x11, vec![OWNER])]).await;
    let candidate = rpc::serve(endpoint(0x11, vec![ATTACKER])).await;
    // Against the record...
    assert_eq!(
        check_adoption(
            std::slice::from_ref(&candidate),
            "base",
            &recorded(&[OWNER])
        )
        .await,
        Err(AdoptionRefusal::DifferentOwners)
    );
    // ...and, with no record, against the reference itself.
    assert_eq!(
        check_adoption(&[candidate], "base", &unrecorded()).await,
        Err(AdoptionRefusal::DifferentOwners)
    );
}

#[tokio::test]
async fn every_entry_of_a_list_is_checked() {
    references(&[endpoint(0x11, vec![OWNER])]).await;
    let good = rpc::serve(endpoint(0x11, vec![OWNER])).await;
    let bad = rpc::serve(endpoint(0x11, vec![ATTACKER])).await;
    assert_eq!(
        check_adoption(&[good, bad], "base", &recorded(&[OWNER])).await,
        Err(AdoptionRefusal::DifferentOwners)
    );
}

/// A Safe with an owner record is checked against the record alone, so unreachable
/// references do not block the change; a Safe without one still refuses with no reference.
#[tokio::test]
async fn a_recorded_safe_needs_no_reference_and_an_unrecorded_one_does() {
    // Nothing listens on port 1.
    set_test_references(vec!["http://127.0.0.1:1".into()]);
    let candidate = rpc::serve(endpoint(0x11, vec![OWNER])).await;
    assert_eq!(
        check_adoption(
            std::slice::from_ref(&candidate),
            "base",
            &recorded(&[OWNER])
        )
        .await,
        Ok(())
    );
    assert_eq!(
        check_adoption(std::slice::from_ref(&candidate), "base", &unrecorded()).await,
        Err(AdoptionRefusal::NoReference)
    );
    set_test_references(vec![]);
    assert_eq!(
        check_adoption(&[candidate], "base", &unrecorded()).await,
        Err(AdoptionRefusal::NoReference)
    );
}

#[tokio::test]
async fn a_chain_with_no_configured_safe_needs_no_check() {
    set_test_references(vec![]);
    assert_eq!(
        check_adoption(&["http://x".into()], "base", &[]).await,
        Ok(())
    );
}

#[test]
fn refusals_are_plain_words() {
    for r in [
        AdoptionRefusal::CandidateUnreadable,
        AdoptionRefusal::NoReference,
        AdoptionRefusal::DifferentChain,
        AdoptionRefusal::DifferentOwners,
        AdoptionRefusal::CandidateRateLimited,
    ] {
        let s = r.sentence();
        assert!(!s.contains("RPC") && !s.contains("hash"), "{s}");
        assert!(!s.to_lowercase().contains("co-owner"), "{s}");
    }
}

// ── Spot checks ─────────────────────────────────────────────────────────

fn priced(stub: &Stub, balance: u64, price: u64) {
    use crate::chain::module::{IERC20, IMakinaXModule, IOracleRegistry};
    use alloy::sol_types::SolValue as _;
    let mut s = stub.lock().unwrap();
    s.calls.insert(
        (
            MODULE,
            IMakinaXModule::accountingCurrencyCall {}.abi_encode(),
        ),
        ACCT.abi_encode(),
    );
    s.calls.insert(
        (TOKEN, IERC20::balanceOfCall { account: SAFE }.abi_encode()),
        alloy::primitives::U256::from(balance).abi_encode(),
    );
    s.calls.insert(
        (
            MODULE,
            IOracleRegistry::getPriceCall {
                baseToken: TOKEN,
                quoteToken: ACCT,
            }
            .abi_encode(),
        ),
        alloy::primitives::U256::from(price).abi_encode(),
    );
}

fn probe() -> Vec<SafeProbe> {
    vec![SafeProbe {
        safe: SAFE,
        module: MODULE,
        tokens: vec![TOKEN],
        position_values: None,
    }]
}

async fn configured(stub: Stub) -> RootProvider {
    crate::chain::provider_from_endpoints(&[rpc::serve(stub).await], "configured").unwrap()
}

#[tokio::test]
async fn identical_values_agree() {
    let r = endpoint(0x11, vec![OWNER]);
    priced(&r, 5, 7);
    references(&[r]).await;
    let c = endpoint(0x11, vec![OWNER]);
    priced(&c, 5, 7);
    assert_eq!(
        spot_check(&configured(c).await, "base", &probe(), Default::default()).await,
        SpotOutcome::Agreed
    );
}

#[tokio::test]
async fn a_different_price_or_balance_diverges() {
    let r = endpoint(0x11, vec![OWNER]);
    priced(&r, 5, 7);
    references(&[r]).await;
    let c = endpoint(0x11, vec![OWNER]);
    priced(&c, 5, 70);
    let SpotOutcome::Diverged(what) =
        spot_check(&configured(c).await, "base", &probe(), Default::default()).await
    else {
        panic!("a price that differs at the same block must diverge");
    };
    assert!(what.contains("price"), "{what}");

    let c = endpoint(0x11, vec![OWNER]);
    priced(&c, 50, 7);
    assert!(matches!(
        spot_check(&configured(c).await, "base", &probe(), Default::default()).await,
        SpotOutcome::Diverged(_)
    ));
}

/// "Both sides fail" counts only when both say the call reverts. If the reference reverts and
/// the connection answers with another error (a pruned block), nothing was compared: the check
/// is unverifiable and records nothing. Both reverting still agrees.
#[tokio::test]
async fn both_sides_fail_counts_only_reverts() {
    use crate::chain::module::IOracleRegistry;
    let price = IOracleRegistry::getPriceCall {
        baseToken: TOKEN,
        quoteToken: ACCT,
    }
    .abi_encode();
    let without_price = || {
        let s = endpoint(0x11, vec![OWNER]);
        priced(&s, 5, 7);
        s.lock().unwrap().calls.remove(&(MODULE, price.clone()));
        s.lock().unwrap().no_multicall = true;
        s
    };
    references(&[without_price()]).await;
    // Both revert: the same answer.
    assert_eq!(
        spot_check(
            &configured(without_price()).await,
            "base",
            &probe(),
            Default::default()
        )
        .await,
        SpotOutcome::Agreed
    );
    // The connection answers "missing trie node": no answer, not agreement.
    let c = without_price();
    c.lock().unwrap().unknown_call_error = Some("missing trie node".into());
    assert_eq!(
        spot_check(&configured(c).await, "base", &probe(), Default::default()).await,
        SpotOutcome::Unverifiable
    );
    // The reference answers "missing trie node": the same.
    let r = without_price();
    r.lock().unwrap().unknown_call_error = Some("missing trie node".into());
    references(&[r]).await;
    assert_eq!(
        spot_check(
            &configured(without_price()).await,
            "base",
            &probe(),
            Default::default()
        )
        .await,
        SpotOutcome::Unverifiable
    );
}

/// The spot check's reference client takes the configured `[fork]` timing, passed in by the
/// poller and the send gate (source guard: the reference's busy answers come only after its
/// head and block reads, which a stub cannot time).
#[test]
fn the_spot_check_uses_the_owners_fork_timing() {
    let src = include_str!("reference_rpc.rs");
    let body = &src[src.find("async fn spot_check_at(").unwrap()..];
    let body = &body[..body.find("\n}\n").unwrap()];
    assert!(
        body.contains("RefClient::new(reference_url, tuning)"),
        "{body}"
    );
    assert!(!body.contains("Tuning::default()"));
    const POLLER: &str = include_str!("../portfolio/poller.rs");
    // Compared without whitespace, so rustfmt's line breaks don't matter.
    let poller: String = POLLER.split_whitespace().collect();
    assert!(poller.contains("Tuning::from_fork(&settings.fork,"));
    const EXECUTE: &str = include_str!("../writes/execute.rs");
    assert!(EXECUTE.contains("Tuning::from_fork(&settings.fork)"));
}

/// The connection says it is at the pinned block, then answers `null` for it (a lagging
/// backend behind the same URL won the block read). That proves nothing: unverifiable,
/// nothing recorded.
#[tokio::test]
async fn a_lagging_backend_answering_null_at_the_pin_is_no_proof() {
    let dir = tempfile::tempdir().unwrap();
    let r = endpoint(0x11, vec![OWNER]);
    priced(&r, 5, 7);
    references(&[r]).await;
    let c = endpoint(0x11, vec![OWNER]);
    priced(&c, 5, 7);
    {
        let mut st = c.lock().unwrap();
        st.head = 99;
        st.claims_head = Some(100);
    }
    let p = configured(c).await;
    assert_eq!(
        spot_check_safe(
            dir.path(),
            "base",
            &p,
            SAFE,
            MODULE,
            None,
            "b",
            Default::default()
        )
        .await,
        SpotOutcome::Unverifiable
    );
    assert_eq!(divergence(dir.path(), "base"), None, "nothing recorded");
}

/// A backup endpoint one block behind, listed with the connection, answers first. Whatever it
/// wins, it is never a pause.
#[tokio::test]
async fn a_lagging_backup_endpoint_never_pauses() {
    let dir = tempfile::tempdir().unwrap();
    let r = endpoint(0x11, vec![OWNER]);
    priced(&r, 5, 7);
    references(&[r]).await;
    let private = endpoint(0x11, vec![OWNER]);
    priced(&private, 5, 7);
    private.lock().unwrap().delay_ms = 300;
    let backup = endpoint(0x11, vec![OWNER]);
    priced(&backup, 5, 7);
    backup.lock().unwrap().head = 99;
    let p = crate::chain::provider_from_endpoints(
        &[rpc::serve(private).await, rpc::serve(backup).await],
        "configured",
    )
    .unwrap();
    let outcome = spot_check_safe(
        dir.path(),
        "base",
        &p,
        SAFE,
        MODULE,
        None,
        "b",
        Default::default(),
    )
    .await;
    assert_ne!(
        std::mem::discriminant(&outcome),
        std::mem::discriminant(&SpotOutcome::Diverged(String::new())),
        "{outcome:?}"
    );
    assert_eq!(divergence(dir.path(), "base"), None, "nothing recorded");
}

/// A node without the state at the pinned block (not an archive node, or the first reference
/// is stale and pins an old block) answers "missing trie node": no answer, never a difference.
#[tokio::test]
async fn a_node_without_the_state_at_the_pin_is_no_proof() {
    for reference_head in [100, 95] {
        let dir = tempfile::tempdir().unwrap();
        let r = endpoint(0x11, vec![OWNER]);
        priced(&r, 5, 7);
        r.lock().unwrap().head = reference_head;
        references(&[r]).await;
        let c = endpoint(0x11, vec![OWNER]);
        priced(&c, 5, 7);
        c.lock().unwrap().call_error = Some("missing trie node".into());
        let p = configured(c).await;
        assert_eq!(
            spot_check_safe(
                dir.path(),
                "base",
                &p,
                SAFE,
                MODULE,
                None,
                "b",
                Default::default()
            )
            .await,
            SpotOutcome::Unverifiable,
            "reference at {reference_head}"
        );
        assert_eq!(divergence(dir.path(), "base"), None);
    }
}

#[tokio::test]
async fn a_different_history_diverges_and_no_reference_is_unverifiable() {
    let r = endpoint(0x11, vec![OWNER]);
    references(&[r]).await;
    let c = endpoint(0x22, vec![OWNER]);
    assert!(matches!(
        spot_check(
            &configured(c.clone()).await,
            "base",
            &probe(),
            Default::default()
        )
        .await,
        SpotOutcome::Diverged(_)
    ));
    set_test_references(vec![]);
    assert_eq!(
        spot_check(&configured(c).await, "base", &probe(), Default::default()).await,
        SpotOutcome::Unverifiable
    );
}

/// The spot check compares at the reference's newest block, pinned by number and hash, once
/// the connection serves it: one a block behind that catches up within its budget agrees
/// there. No block count of Orbit's own.
#[tokio::test]
async fn a_connection_that_catches_up_to_the_pin_agrees() {
    let r = endpoint(0x11, vec![OWNER]);
    priced(&r, 5, 7);
    references(&[r]).await;
    let c = endpoint(0x11, vec![OWNER]);
    priced(&c, 5, 7);
    c.lock().unwrap().head = 99;
    let later = c.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(1_200)).await;
        later.lock().unwrap().head = 100;
    });
    assert_eq!(
        spot_check(&configured(c).await, "base", &probe(), Default::default()).await,
        SpotOutcome::Agreed
    );
}

/// A connection that stays behind the pin is not a difference: the check is unverifiable
/// (nothing recorded), never a pause.
#[tokio::test]
async fn a_configured_connection_that_stays_behind_is_unverifiable_not_paused() {
    let r = endpoint(0x11, vec![OWNER]);
    priced(&r, 5, 7);
    references(&[r]).await;
    let c = endpoint(0x11, vec![OWNER]);
    priced(&c, 5, 7);
    c.lock().unwrap().head = 50;
    assert_eq!(
        spot_check(&configured(c).await, "base", &probe(), Default::default()).await,
        SpotOutcome::Unverifiable
    );
}

#[tokio::test]
async fn a_configured_connection_that_fails_a_call_the_reference_answered_pauses() {
    let r = endpoint(0x11, vec![OWNER]);
    priced(&r, 5, 7);
    references(&[r]).await;
    // Answers everything except the price.
    let c = endpoint(0x11, vec![OWNER]);
    priced(&c, 5, 7);
    c.lock().unwrap().calls.retain(|(to, _), _| *to != MODULE);
    {
        use crate::chain::module::IMakinaXModule;
        use alloy::sol_types::SolValue as _;
        c.lock().unwrap().calls.insert(
            (
                MODULE,
                IMakinaXModule::accountingCurrencyCall {}.abi_encode(),
            ),
            ACCT.abi_encode(),
        );
    }
    let SpotOutcome::Diverged(what) =
        spot_check(&configured(c).await, "base", &probe(), Default::default()).await
    else {
        panic!("a call the reference answered and the connection refused must pause");
    };
    assert!(
        what.contains("did not give a usable answer") && what.contains("price"),
        "{what}"
    );
}

#[tokio::test]
async fn a_reference_that_is_down_keeps_the_earlier_state() {
    let dir = tempfile::tempdir().unwrap();
    set_test_references(vec!["http://127.0.0.1:1".into()]);
    let c = endpoint(0x22, vec![ATTACKER]);
    let provider = configured(c).await;
    // Nothing paused before: a reference outage does not start a pause...
    spot_check_safe(
        dir.path(),
        "base",
        &provider,
        SAFE,
        MODULE,
        None,
        "test-binding",
        Default::default(),
    )
    .await;
    assert_eq!(divergence(dir.path(), "base"), None);
    // ...and does not lift one either.
    record_outcome(dir.path(), "base", SAFE, &SpotOutcome::Diverged("x".into()));
    spot_check_safe(
        dir.path(),
        "base",
        &provider,
        SAFE,
        MODULE,
        None,
        "test-binding",
        Default::default(),
    )
    .await;
    assert!(divergence(dir.path(), "base").is_some());
}

#[test]
fn divergence_pauses_actions_until_a_check_agrees() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(divergence(dir.path(), "base"), None);
    record_outcome(
        dir.path(),
        "base",
        SAFE,
        &SpotOutcome::Diverged("the price of x differs".into()),
    );
    // Another Safe on the same network agreeing does not lift it.
    record_outcome(dir.path(), "base", OWNER, &SpotOutcome::Agreed);
    assert!(divergence(dir.path(), "base").is_some());
    let why = divergence(dir.path(), "base").expect("paused");
    assert!(
        why.contains("paused") && why.contains("the price of x differs"),
        "{why}"
    );
    assert!(refuse_if_diverged(dir.path(), "base").is_err());
    // Another network is not paused.
    assert_eq!(divergence(dir.path(), "mainnet"), None);
    // An unverifiable check keeps the pause; an agreeing one that started
    // after it lifts it.
    record_outcome(dir.path(), "base", SAFE, &SpotOutcome::Unverifiable);
    assert!(divergence(dir.path(), "base").is_some());
    record_outcome_bound(
        dir.path(),
        "base",
        SAFE,
        None,
        chrono::Utc::now().timestamp() + 1,
        &SpotOutcome::Agreed,
    );
    assert_eq!(divergence(dir.path(), "base"), None);
    assert!(refuse_if_diverged(dir.path(), "base").is_ok());
    // A record that cannot be read pauses (fail closed).
    std::fs::write(dir.path().join("rpc-divergence.json"), b"{broken").unwrap();
    assert!(divergence(dir.path(), "base").is_some());
}

/// The live send path consults the pause before it authorizes anything.
#[test]
fn the_send_path_checks_the_pause() {
    const EXECUTE: &str = include_str!("../writes/execute.rs");
    let prod = EXECUTE.split("\n#[cfg(test)]").next().unwrap_or(EXECUTE);
    let check = prod
        .find("reference_rpc::confirm_unless_checked_clearing(")
        .expect("execute checks for a divergence");
    // The live call site (not the fn definition): the authorization result
    // is folded into the mandate gate (`.and_then(|mandate_ok| …)`).
    let authorize = prod
        .find("authorize_mainnet(non_dev, mandate_ok, paused, machine)")
        .expect("authorize");
    let broadcast = prod.find("spawn_guarded_send(").unwrap_or(usize::MAX);
    // After the "not allowed at all" refusals, before anything is sent.
    assert!(authorize < check && check < broadcast);
}

/// Connection-check records an older build left world-readable are made private when read,
/// and still read the same.
#[cfg(unix)]
#[test]
fn an_older_loose_connection_check_record_is_made_private_when_read() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path();
    let divergence = divergence_path(state);
    let agreement = agreement_path(state);
    std::fs::write(&divergence, r#"{"8453:5a":{"what":"x","since":1}}"#).unwrap();
    std::fs::write(&agreement, r#"{"8453:5a":1}"#).unwrap();
    for p in [&divergence, &agreement] {
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o644)).unwrap();
    }
    assert_eq!(load_divergence(state).len(), 1);
    assert_eq!(load_agreement(state).len(), 1);
    assert_eq!(mode(&divergence), 0o600);
    assert_eq!(mode(&agreement), 0o600);
}

const FAILED_READ: &str = "server returned an error response: error code -32603: header not \
     found (https://rpc.example.org/v2/abcdefabcdefabcdef12345678)";

fn assert_no_url(text: &str) {
    assert!(
        !text.contains("://") && !text.contains("rpc.example.org") && !text.contains("abcdef"),
        "{text}"
    );
}

/// The reading that failed is kept in the pause record, without URLs, and travels in the
/// refusal's data; the owner sentence stays plain. A later disagreement replaces it.
#[test]
fn a_failed_reading_keeps_its_own_words_without_urls() {
    let dir = tempfile::tempdir().unwrap();
    record_reading_failure(dir.path(), "base", SAFE, &SpotOutcome::Agreed, FAILED_READ);
    let sentence = divergence(dir.path(), "base").expect("paused");
    assert!(
        sentence.contains("reading your Safe through it failed"),
        "{sentence}"
    );
    assert!(
        !sentence.contains("-32603"),
        "owner words stay plain: {sentence}"
    );
    let failed = paused_failed_read(dir.path(), "base", None).expect("kept");
    assert!(failed.contains("header not found"), "{failed}");
    assert_no_url(&failed);
    // Stored without the URL, not only shown without it.
    assert_no_url(&std::fs::read_to_string(dir.path().join("rpc-divergence.json")).unwrap());
    match paused_now(dir.path(), "base") {
        Err(crate::Error::NetworkPaused {
            sentence: s,
            failed_read: Some(failed_read),
        }) => {
            assert_eq!(s, sentence);
            assert!(failed_read.contains("header not found"), "{failed_read}");
            assert_no_url(&failed_read);
        }
        other => panic!("{other:?}"),
    }
    // Only for this network's configured Safes.
    assert_eq!(paused_failed_read(dir.path(), "base", Some(&[OWNER])), None);
    // A disagreement recorded later replaces it: no failed read, same type
    // of refusal as before.
    record_outcome(
        dir.path(),
        "base",
        SAFE,
        &SpotOutcome::Diverged("the price of x differs".into()),
    );
    assert_eq!(paused_failed_read(dir.path(), "base", None), None);
    assert!(matches!(
        paused_now(dir.path(), "base"),
        Err(crate::Error::NetworkPaused {
            failed_read: None,
            ..
        })
    ));
}

/// A pause written without the lock keeps the failed read too, and folding it into the
/// record keeps it.
#[test]
fn a_failed_reading_written_as_a_pause_file_keeps_its_words_when_folded() {
    let dir = tempfile::tempdir().unwrap();
    write_pause_marker_with(
        dir.path(),
        "base",
        SAFE,
        "reading failed",
        Some(FAILED_READ),
        SOURCE_BACKGROUND,
        &[],
    );
    let failed = paused_failed_read(dir.path(), "base", None).expect("kept");
    assert!(failed.contains("header not found"), "{failed}");
    assert_no_url(&failed);
    // Another Safe's agreement folds the pause file into the record.
    record_outcome(dir.path(), "base", OWNER, &SpotOutcome::Agreed);
    assert!(pause_markers(dir.path(), "base").is_empty());
    let failed = paused_failed_read(dir.path(), "base", None).expect("folded");
    assert!(failed.contains("header not found"), "{failed}");
    assert_no_url(&std::fs::read_to_string(dir.path().join("rpc-divergence.json")).unwrap());
}

/// A network-shaped failure still pauses nothing, and records nothing.
#[test]
fn a_network_failure_still_records_nothing() {
    let dir = tempfile::tempdir().unwrap();
    record_reading_failure(
        dir.path(),
        "base",
        SAFE,
        &SpotOutcome::Agreed,
        "HTTP error 429 (https://rpc.example.org/v2/abcdef)",
    );
    assert_eq!(divergence(dir.path(), "base"), None);
    assert_eq!(paused_failed_read(dir.path(), "base", None), None);
}

/// The HyperCore block is a reference's head, never the configured connection's own. One that
/// claims to be ahead does not move it; one far behind the reference is refused as behind, and
/// its older block is never used.
#[tokio::test]
async fn the_hypercore_block_is_pinned_to_the_reference_head() {
    let r = endpoint(0x11, vec![OWNER]);
    references(std::slice::from_ref(&r)).await;
    // Same head: pinned there.
    let pin = pin_to_reference(&configured(endpoint(0x11, vec![OWNER])).await, "base", None)
        .await
        .unwrap();
    assert_eq!(pin.block, 100);
    assert_eq!(pin.hash, alloy::primitives::B256::repeat_byte(0x11));
    // The header the connection returns must be the pinned block itself; another number is
    // behind, another hash differs.
    pin.check_header(100, pin.hash).unwrap();
    assert_eq!(
        pin.check_header(99, pin.hash).unwrap_err(),
        CONNECTION_BEHIND
    );
    assert!(
        pin.check_header(100, alloy::primitives::B256::repeat_byte(0x22))
            .unwrap_err()
            .contains("different block")
    );
    // A later read set at the pinned block: only at that hash.
    let same = configured(endpoint(0x11, vec![OWNER])).await;
    confirm_pinned(&same, "base", 100, pin.hash).await.unwrap();
    assert!(
        confirm_pinned(
            &same,
            "base",
            100,
            alloy::primitives::B256::repeat_byte(0x22)
        )
        .await
        .unwrap_err()
        .contains("different block")
    );
    // A configured connection claiming a later head: still the reference's.
    let ahead = endpoint(0x11, vec![OWNER]);
    ahead.lock().unwrap().head = 5_000;
    let pin = pin_to_reference(&configured(ahead).await, "base", None)
        .await
        .unwrap();
    assert_eq!(pin.block, 100);
    // Far ahead of a block the caller read: no block count refuses it.
    r.lock().unwrap().head = 10_000;
    let c = endpoint(0x11, vec![OWNER]);
    c.lock().unwrap().head = 10_000;
    confirm_block_hash(&configured(c).await, "base", 100)
        .await
        .unwrap();
    // A configured connection behind the reference head, within its budget
    // and after it: refused as behind.
    let behind = endpoint(0x11, vec![OWNER]);
    behind.lock().unwrap().head = 9_990;
    let why = pin_to_reference(&configured(behind).await, "base", None)
        .await
        .expect_err("behind must refuse");
    assert_eq!(why, CONNECTION_BEHIND);
    assert_eq!(facts_rule_for(&why), CONNECTION_BEHIND_RULE);
}

/// A setting confirmed at the pinned block must still answer the same at the reference's
/// head. A different answer is "changed"; no answer at all (a revert, a failed request) is
/// "could not confirm", never "unchanged" and never "changed". A head still at the block needs
/// no second read.
#[tokio::test]
async fn a_setting_is_checked_again_at_the_reference_head() {
    use crate::chain::module::IMakinaXModule;
    use alloy::sol_types::SolValue as _;
    let root = IMakinaXModule::allowedInstrRootCall {}.abi_encode();
    let at_h: Bytes = alloy::primitives::B256::repeat_byte(0x11)
        .abi_encode()
        .into();
    let settings = [(
        "the module's permissions root",
        MODULE,
        root.clone(),
        at_h.clone(),
    )];
    let r = endpoint(0x11, vec![OWNER]);
    r.lock()
        .unwrap()
        .calls
        .insert((MODULE, root.clone()), at_h.to_vec());
    r.lock().unwrap().head = 105;
    let p = configured(r.clone()).await;
    settings_unchanged_at_head(&p, 100, &settings)
        .await
        .unwrap();
    r.lock().unwrap().calls_from.insert(
        (MODULE, root.clone()),
        (101, alloy::primitives::B256::repeat_byte(0x22).abi_encode()),
    );
    let Err(SettingCheck::Changed(why)) = settings_unchanged_at_head(&p, 100, &settings).await
    else {
        panic!("a different answer is a change");
    };
    assert!(
        why.contains("permissions root changed while Orbit was checking"),
        "{why}"
    );
    // The head is still the block: nothing changed yet.
    r.lock().unwrap().head = 100;
    settings_unchanged_at_head(&p, 100, &settings)
        .await
        .unwrap();
    // No answer at the head (here a revert; a 429 or a timeout looks the
    // same): could not confirm, never "changed", never "unchanged".
    r.lock().unwrap().head = 105;
    let unanswered = [(
        "the module's lockdown mode",
        MODULE,
        IMakinaXModule::lockdownModeCall {}.abi_encode(),
        Bytes::from(false.abi_encode()),
    )];
    let Err(SettingCheck::Unconfirmed(why)) =
        settings_unchanged_at_head(&p, 100, &unanswered).await
    else {
        panic!("no answer must refuse as unconfirmed");
    };
    assert!(
        why.contains("did not give a usable answer for the module's lockdown mode"),
        "{why}"
    );
    // A connection that is busy for every request at the head: the same.
    r.lock().unwrap().always_busy = true;
    assert!(matches!(
        settings_unchanged_at_head(&p, 100, &settings).await,
        Err(SettingCheck::Unconfirmed(_))
    ));
}

/// A setting read at the head that fails once is asked once more after the short pause, a fresh
/// read at the same head, and passes when that one answers the same (#149). When the second
/// read fails too, the check refuses exactly as it did before: "could not confirm", nothing
/// taken from an earlier read.
#[tokio::test]
async fn a_setting_read_that_fails_once_is_asked_once_more_and_never_twice() {
    use crate::chain::module::IMakinaXModule;
    use alloy::sol_types::SolValue as _;
    let root = IMakinaXModule::allowedInstrRootCall {}.abi_encode();
    let at_h: Bytes = alloy::primitives::B256::repeat_byte(0x11)
        .abi_encode()
        .into();
    let settings = [(
        "the module's permissions root",
        MODULE,
        root.clone(),
        at_h.clone(),
    )];
    let r = endpoint(0x11, vec![OWNER]);
    r.lock()
        .unwrap()
        .calls
        .insert((MODULE, root.clone()), at_h.to_vec());
    r.lock().unwrap().head = 105;
    let p = configured(r.clone()).await;

    // One failed read, then the same answer: the order goes on.
    r.lock().unwrap().call_error_for = 1;
    settings_unchanged_at_head(&p, 100, &settings)
        .await
        .unwrap();
    assert_eq!(r.lock().unwrap().call_error_for, 0, "the retry was asked");

    // Two failed reads in a row: refused as before, with the same words.
    r.lock().unwrap().call_error_for = 2;
    let Err(SettingCheck::Unconfirmed(why)) = settings_unchanged_at_head(&p, 100, &settings).await
    else {
        panic!("a read that fails twice must refuse as unconfirmed");
    };
    assert!(
        why.contains("did not give a usable answer for the module's permissions root"),
        "{why}"
    );
    assert_eq!(r.lock().unwrap().call_error_for, 0, "both reads were asked");

    // Three failures queued: only two are asked (one retry, never more), and it still refuses.
    r.lock().unwrap().call_error_for = 3;
    assert!(matches!(
        settings_unchanged_at_head(&p, 100, &settings).await,
        Err(SettingCheck::Unconfirmed(_))
    ));
    assert_eq!(r.lock().unwrap().call_error_for, 1, "one retry only");
}

/// Reference B answers first but lags at block 100, while this order's simulation saw A at
/// 300. A confirms 300 (same hash), so the pin is anchored at 300, not at B's older block. A head
/// no reference confirms (another hash, or no such block) is dropped: the pin is B's head,
/// never refused for it.
#[tokio::test]
async fn a_hypercore_pin_is_anchored_at_a_confirmed_higher_head_only() {
    let b = endpoint(0x11, vec![OWNER]);
    let a = endpoint(0x11, vec![OWNER]);
    a.lock().unwrap().head = 300;
    let (ub, ua) = (rpc::serve(b).await, rpc::serve(a).await);
    let c = endpoint(0x11, vec![OWNER]);
    c.lock().unwrap().head = 300;
    let c = configured(c).await;
    set_test_references(vec![ub, ua]);
    let hash = alloy::primitives::B256::repeat_byte(0x11);
    let confirmed = Seen { block: 300, hash };
    assert_eq!(
        pin_to_reference(&c, "base", Some(confirmed))
            .await
            .unwrap()
            .block,
        300
    );
    let other_hash = Seen {
        block: 300,
        hash: alloy::primitives::B256::repeat_byte(0x99),
    };
    assert_eq!(
        pin_to_reference(&c, "base", Some(other_hash))
            .await
            .unwrap()
            .block,
        100
    );
}

/// Quick pacing for the rate-limit adoption tests; production uses the `[fork]` settings.
fn quick(budget_ms: u64) -> crate::onboard::reference_reads::Tuning {
    crate::onboard::reference_reads::Tuning {
        retries: 5,
        backoff: std::time::Duration::from_millis(20),
        budget: std::time::Duration::from_millis(budget_ms),
    }
}

/// A new connection that says "slow down" twice, then answers, is waited out and adopted.
#[tokio::test]
async fn a_connection_that_429s_twice_then_answers_is_adopted() {
    set_test_references(vec!["http://127.0.0.1:1".into()]);
    let busy = endpoint(0x11, vec![OWNER]);
    busy.lock().unwrap().busy_for = 2;
    let candidate = rpc::serve(busy.clone()).await;
    assert_eq!(
        check_adoption_tuned(&[candidate], "base", &recorded(&[OWNER]), quick(10_000)).await,
        Ok(())
    );
    assert!(
        busy.lock().unwrap().requests > 2,
        "asked again after waiting"
    );
}

/// One that keeps saying "slow down" past its budget is refused as rate limited (retry),
/// never as "did not answer".
#[tokio::test]
async fn a_connection_busy_past_its_budget_is_rate_limited_not_unreadable() {
    set_test_references(vec!["http://127.0.0.1:1".into()]);
    let busy = endpoint(0x11, vec![OWNER]);
    busy.lock().unwrap().always_busy = true;
    let candidate = rpc::serve(busy).await;
    let refused = check_adoption_tuned(&[candidate], "base", &recorded(&[OWNER]), quick(300)).await;
    assert_eq!(refused, Err(AdoptionRefusal::CandidateRateLimited));
    let r = refused.unwrap_err();
    assert_eq!(r.code(), "rpc_check_rate_limited");
    assert!(r.retry());
    assert_eq!(
        r.sentence(),
        "One of the new connections kept asking Orbit to slow down, so it couldn't be \
         checked; nothing was saved. Try again in a minute."
    );
}

/// A real failure (an HTTP error status) stays CandidateUnreadable.
#[tokio::test]
async fn a_connection_that_really_fails_is_still_unreadable() {
    set_test_references(vec!["http://127.0.0.1:1".into()]);
    let broken = endpoint(0x11, vec![OWNER]);
    broken.lock().unwrap().http_status = Some(500);
    let candidate = rpc::serve(broken).await;
    let refused =
        check_adoption_tuned(&[candidate], "base", &recorded(&[OWNER]), quick(10_000)).await;
    assert_eq!(refused, Err(AdoptionRefusal::CandidateUnreadable));
    assert!(!AdoptionRefusal::CandidateUnreadable.retry());
}

/// base.drpc.org-style answers (HTTP 200, code 15 "You reached Public endpoint rate limit")
/// twice, then real answers, with a recorded Safe and the references down: adopted.
#[tokio::test]
async fn a_drpc_style_rate_limit_twice_then_answers_is_adopted() {
    use axum::response::IntoResponse as _;
    set_test_references(vec!["http://127.0.0.1:1".into()]);
    let inner = rpc::serve(endpoint(0x11, vec![OWNER])).await;
    let left = std::sync::Arc::new(std::sync::Mutex::new(2usize));
    let app = axum::Router::new().route(
        "/",
        axum::routing::post(move |axum::Json(req): axum::Json<serde_json::Value>| {
            let left = left.clone();
            let inner = inner.clone();
            async move {
                let busy = {
                    let mut n = left.lock().unwrap();
                    let b = *n > 0;
                    *n = n.saturating_sub(1);
                    b
                };
                if busy {
                    return axum::Json(serde_json::json!({"jsonrpc":"2.0","id":req["id"],
                        "error":{"code":15,"message":"You reached Public endpoint rate limit for this method"}}))
                    .into_response();
                }
                let body: serde_json::Value = reqwest::Client::new()
                    .post(&inner)
                    .json(&req)
                    .send()
                    .await
                    .unwrap()
                    .json()
                    .await
                    .unwrap();
                axum::Json(body).into_response()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    assert_eq!(
        check_adoption_tuned(&[url], "base", &recorded(&[OWNER]), quick(10_000)).await,
        Ok(())
    );
}

/// Merging keeps a closed marker, and an entry lifts only once agreements have covered every
/// fact in it. Table-driven.
#[test]
fn the_pause_lift_rule() {
    let evm = |k: u8| evm_fact(MODULE, &[k]);
    let core = |k: u8| crate::reads::pinned_call::core_fact(MODULE, &[k]);
    let entry =
        |facts: &[String]| set_facts(serde_json::json!({"what": "x", "since": 1}), facts.to_vec());
    // Merge keeps the closed marker of a legacy, fact-less action entry.
    let legacy = serde_json::json!({"what": "x", "since": 1, "sources": [SOURCE_ACTION_FACTS]});
    let merged = with_sources(
        serde_json::json!({"what": "y", "since": 2}),
        Some(&legacy),
        SOURCE_ACTION_FACTS,
        &[evm(1)],
    );
    let facts = entry_facts_closed(&merged);
    assert!(facts.contains(&FULL_EVM_REREAD.to_string()), "{facts:?}");
    assert!(facts.contains(&evm(1)), "{facts:?}");
    // A background record merged into an action entry keeps both.
    let both = with_sources(serde_json::json!({}), Some(&merged), SOURCE_BACKGROUND, &[]);
    assert!(entry_facts_closed(&both).contains(&BACKGROUND_FACT.to_string()));
    assert!(entry_facts_closed(&both).contains(&FULL_EVM_REREAD.to_string()));
    // A fact-less record of an action kind adds its closed marker.
    let factless = with_sources(serde_json::json!({}), None, SOURCE_ACTION_CORE, &[]);
    assert_eq!(
        entry_facts_closed(&factless),
        vec![FULL_CORE_REREAD.to_string()]
    );

    let background = covered_by(SOURCE_BACKGROUND, &[]);
    let full_evm = vec![
        evm(1),
        FULL_EVM_REREAD.to_string(),
        BACKGROUND_FACT.to_string(),
    ];
    let cases: Vec<(&str, Vec<String>, Vec<String>, bool)> = vec![
        (
            "background lifts its own",
            vec![BACKGROUND_FACT.into()],
            background.clone(),
            true,
        ),
        (
            "background never lifts an action fact",
            vec![evm(1)],
            background.clone(),
            false,
        ),
        (
            "background never lifts a closed marker",
            vec![FULL_EVM_REREAD.into()],
            background.clone(),
            false,
        ),
        (
            "a different EVM fact does not lift",
            vec![evm(1)],
            vec![evm(2)],
            false,
        ),
        ("the same EVM fact lifts", vec![evm(1)], vec![evm(1)], true),
        (
            "a partial agreement does not lift",
            vec![evm(1), evm(2)],
            vec![evm(1)],
            false,
        ),
        (
            "another market's reads do not lift",
            vec![core(1)],
            vec![core(9)],
            false,
        ),
        (
            "a cancel (root only) does not lift a price fact",
            vec![core(1)],
            vec![core(2)],
            false,
        ),
        (
            "the same HyperCore read lifts",
            vec![core(1)],
            vec![core(1), core(2)],
            true,
        ),
        (
            "a closed marker needs the full re-read",
            vec![FULL_EVM_REREAD.into()],
            vec![evm(1)],
            false,
        ),
        (
            "a full EVM re-read covers its marker",
            vec![FULL_EVM_REREAD.into()],
            full_evm.clone(),
            true,
        ),
        (
            "a full EVM re-read covers the background part",
            vec![BACKGROUND_FACT.into(), evm(1)],
            full_evm.clone(),
            true,
        ),
        (
            "no HyperCore read covers core:*",
            vec![FULL_CORE_REREAD.into()],
            vec![core(1), core(2)],
            false,
        ),
    ];
    for (name, facts, covered, lifts) in cases {
        let after = after_agreement(&entry(&facts), &covered);
        assert_eq!(after.is_none(), lifts, "{name}: {after:?}");
    }
}

/// A failed read is asked once more after a short pause; a read that answered, or a call that
/// reverts, is never asked again; both tries share the one bound.
mod read_retry {
    use super::*;
    use alloy::rpc::json_rpc::{ErrorPayload, RpcError};
    use alloy::transports::{TransportErrorKind, TransportResult};
    use std::sync::atomic::{AtomicU32, Ordering};

    fn answer(code: i64, message: &str) -> TransportResult<u64> {
        Err(RpcError::<TransportErrorKind>::ErrorResp(ErrorPayload {
            code,
            message: message.to_string().into(),
            data: None,
        }))
    }

    #[tokio::test(start_paused = true)]
    async fn an_unanswered_read_is_asked_once_more() {
        let asked = AtomicU32::new(0);
        let got =
            bounded(|| async { (asked.fetch_add(1, Ordering::SeqCst) > 0).then_some(7u64) }).await;
        assert_eq!(got, Some(7));
        assert_eq!(asked.load(Ordering::SeqCst), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_read_unanswered_twice_stays_unanswered() {
        let asked = AtomicU32::new(0);
        let got: Option<u64> = bounded(|| async {
            asked.fetch_add(1, Ordering::SeqCst);
            None
        })
        .await;
        assert_eq!(got, None);
        assert_eq!(asked.load(Ordering::SeqCst), 2, "one retry only");
    }

    #[tokio::test(start_paused = true)]
    async fn an_answer_is_not_asked_again() {
        let asked = AtomicU32::new(0);
        let got = bounded_r(|| async {
            asked.fetch_add(1, Ordering::SeqCst);
            Ok(5u64)
        })
        .await;
        assert!(matches!(side(got), Side::Got(5)));
        assert_eq!(asked.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_revert_is_the_calls_own_answer_and_not_asked_again() {
        let asked = AtomicU32::new(0);
        let got = bounded_r(|| async {
            asked.fetch_add(1, Ordering::SeqCst);
            answer(3, "execution reverted")
        })
        .await;
        assert!(matches!(side(got), Side::Reverted));
        assert_eq!(asked.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_node_error_then_an_answer_goes_through() {
        let asked = AtomicU32::new(0);
        let got = bounded_r(|| async {
            if asked.fetch_add(1, Ordering::SeqCst) == 0 {
                answer(-32603, "header not found")
            } else {
                Ok(9u64)
            }
        })
        .await;
        assert!(matches!(side(got), Side::Got(9)));
        assert_eq!(asked.load(Ordering::SeqCst), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn both_tries_share_the_one_bound() {
        let start = tokio::time::Instant::now();
        let got: Option<u64> = bounded(|| async {
            tokio::time::sleep(std::time::Duration::from_secs(6)).await;
            None
        })
        .await;
        assert_eq!(got, None);
        assert_eq!(
            start.elapsed(),
            std::time::Duration::from_secs(REFERENCE_READ_TIMEOUT_S)
        );
    }
}

const DAYS_OLD: u64 = 147_600;

fn final_at(final_block: (u64, u64)) -> Stub {
    let s = endpoint(0x11, vec![OWNER]);
    s.lock().unwrap().final_block = Some(final_block);
    s
}

/// Asked up to three times: the first recent block counts, three old ones are no answer. An hour is
/// the limit.
#[tokio::test]
async fn an_old_settled_block_is_asked_again_twice() {
    let old = (50, DAYS_OLD);
    for (first, last, height, requests) in [
        (vec![old, old], (95, 1_500), Some(95), 3),
        (vec![old, old, old], (95, 1_500), None, 3),
        (vec![], (95, 59 * 60), Some(95), 1),
        (vec![], (95, 61 * 60), None, 3),
    ] {
        let s = final_at(last);
        s.lock().unwrap().final_first = first;
        let p = connect(&rpc::serve(s.clone()).await).unwrap();
        assert_eq!(settled_height(&p).await, height);
        assert_eq!(s.lock().unwrap().final_requests, requests);
    }
}

/// A slow reference with an old answer isn't asked again for longer than the callers' limits allow:
/// the other one still answers within the shortest of them.
#[tokio::test]
async fn a_slow_old_reference_leaves_time_for_the_recent_one() {
    let slow = final_at((50, DAYS_OLD));
    slow.lock().unwrap().delay_ms = 3_100;
    references(&[slow.clone(), final_at((95, 900))]).await;
    let started = std::time::Instant::now();
    let limit = super::super::copied_owners::READ_DEADLINE;
    assert_eq!(
        agreed_owner_set_quick("base", SAFE, 1, limit).await,
        Ok((vec![OWNER], 1))
    );
    assert!(started.elapsed() < limit / 2, "{:?}", started.elapsed());
    assert_eq!(slow.lock().unwrap().final_requests, 1, "not asked again");
}

/// Without the `finalized` tag, a recent newest block is used as before.
#[tokio::test]
async fn a_reference_without_the_final_tag_is_read_at_its_newest_block() {
    for (age, answers) in [(2, true), (DAYS_OLD, false)] {
        let s = endpoint(0x11, vec![OWNER]);
        s.lock().unwrap().no_final_tag = Some(age);
        references(&[s]).await;
        let read = agreed_owner_set("base", SAFE, 1).await;
        assert_eq!(read.is_ok(), answers);
    }
}

#[test]
fn a_settled_block_is_recent_for_an_hour() {
    let now = 1_800_000_000;
    assert!(is_recent(now, now) && is_recent(now + 5, now));
    assert!(is_recent(now - 3_600, now) && !is_recent(now - 3_601, now));
}

/// A reference whose settled block (90, 18 minutes old) is older than the Safe, made in block 95.
fn before_the_wallet(owners: Vec<Address>) -> Stub {
    let s = endpoint(0x11, owners);
    {
        let mut st = s.lock().unwrap();
        st.made_at = Some((SAFE, 95));
        st.final_block = Some((90, 1_080));
        st.timestamp = chrono::Utc::now().timestamp().unsigned_abs();
    }
    s
}

fn new_with(got: NewWallet) -> Option<(Vec<Address>, u64)> {
    match got {
        NewWallet::New { owners, .. } => owners,
        NewWallet::NotNew => panic!("the settled block has no contract there"),
    }
}

#[tokio::test]
async fn a_wallet_newer_than_the_settled_block_is_read_at_a_recent_one() {
    let (a, b) = (
        before_the_wallet(vec![OWNER]),
        before_the_wallet(vec![OWNER]),
    );
    b.lock().unwrap().head = 98;
    references(&[a, b]).await;
    // The settled-block rule itself is unchanged: it has no answer yet.
    assert!(agreed_owner_set("base", SAFE, 1).await.is_err());
    let NewWallet::New {
        owners,
        settled_age_s: Some(age),
    } = new_wallet_owners("base", SAFE).await
    else {
        panic!("a new wallet, and how old the settled block is");
    };
    assert_eq!(owners, Some((vec![OWNER], 1)));
    assert!((1_080..1_200).contains(&age), "{age}");
}

/// Both are read at the lower of their newest blocks, never each at its own.
#[tokio::test]
async fn the_recent_block_is_one_both_references_have() {
    let (a, b) = (
        before_the_wallet(vec![OWNER]),
        before_the_wallet(vec![OWNER]),
    );
    a.lock().unwrap().owners_from = Some((99, vec![ATTACKER]));
    b.lock().unwrap().head = 98;
    references(&[a, b]).await;
    assert_eq!(
        new_with(new_wallet_owners("base", SAFE).await),
        Some((vec![OWNER], 1))
    );
}

#[tokio::test]
async fn one_reference_alone_does_not_confirm_a_new_wallet() {
    references(&[before_the_wallet(vec![OWNER])]).await;
    assert_eq!(new_with(new_wallet_owners("base", SAFE).await), None);
    // Nor two, when one of them answers from an old newest block.
    let old = before_the_wallet(vec![OWNER]);
    old.lock().unwrap().timestamp -= NEWEST_BLOCK_MAX_AGE_S + 60;
    references(&[before_the_wallet(vec![OWNER]), old]).await;
    assert_eq!(new_with(new_wallet_owners("base", SAFE).await), None);
}

#[tokio::test]
async fn references_that_differ_do_not_confirm_a_new_wallet() {
    for other in [
        before_the_wallet(vec![ATTACKER]),
        before_the_wallet(vec![OWNER, ATTACKER]),
        {
            let s = before_the_wallet(vec![OWNER]);
            s.lock().unwrap().owners.insert(SAFE, (vec![OWNER], 2));
            s
        },
    ] {
        references(&[
            before_the_wallet(vec![OWNER]),
            before_the_wallet(vec![OWNER]),
            other,
        ])
        .await;
        assert_eq!(new_with(new_wallet_owners("base", SAFE).await), None);
    }
}

/// A read of the settled block that failed never counts as "no contract there".
#[tokio::test]
async fn a_failed_read_at_the_settled_block_is_not_a_new_wallet() {
    let refused = || {
        let s = before_the_wallet(vec![OWNER]);
        s.lock().unwrap().withhold_code = true;
        s
    };
    references(&[refused(), refused()]).await;
    assert_eq!(new_wallet_owners("base", SAFE).await, NewWallet::NotNew);
}

/// Once one reference has the wallet at the settled block, only that block counts.
#[tokio::test]
async fn a_wallet_at_the_settled_block_is_never_read_at_a_newer_one() {
    let has_it = before_the_wallet(vec![OWNER]);
    has_it.lock().unwrap().made_at = Some((SAFE, 80));
    references(&[before_the_wallet(vec![OWNER]), has_it]).await;
    assert_eq!(new_wallet_owners("base", SAFE).await, NewWallet::NotNew);
}
