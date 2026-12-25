//! The action-time facts check asks Orbit's references in turn. Only a reference
//! that contradicts the configured connection at the same block refuses; one that
//! is busy, behind, unreachable or answers unusably leaves the facts "unavailable"
//! (the connection's own, marked unconfirmed, for any action). Anything wrong on
//! the configured side refuses.
use super::*;
use crate::onboard::reference_reads::Tuning;
use crate::onboard::rpc_stub_tests_support::{self as rpc, Stub};
use alloy::primitives::{B256, U256};
use alloy::sol_types::SolValue as _;
use std::time::Duration;

const SAFE: Address = Address::repeat_byte(0x5a);
const MODULE: Address = Address::repeat_byte(0x6b);
const TOKEN: Address = Address::repeat_byte(0x7c);
const ACCT: Address = Address::repeat_byte(0x8d);
const BLOCK: u64 = 100;

fn quick() -> Tuning {
    Tuning {
        retries: 5,
        backoff: Duration::from_millis(10),
        budget: Duration::from_secs(2),
    }
}

fn price_call() -> Vec<u8> {
    crate::chain::module::IOracleRegistry::getPriceCall {
        baseToken: TOKEN,
        quoteToken: ACCT,
    }
    .abi_encode()
}

/// An endpoint at head `BLOCK` that answers every fact truthfully.
fn honest() -> Stub {
    use crate::chain::module::{IERC20, IMakinaXModule};
    let s = rpc::state(BLOCK, 0x11);
    {
        let mut st = s.lock().unwrap();
        st.owners
            .insert(SAFE, (vec![Address::repeat_byte(0xa1)], 1));
        for (to, data, ret) in [
            (
                MODULE,
                IMakinaXModule::operatingModeCall {}.abi_encode(),
                U256::from(0).abi_encode(),
            ),
            (
                MODULE,
                IMakinaXModule::accountingCurrencyCall {}.abi_encode(),
                ACCT.abi_encode(),
            ),
            (
                TOKEN,
                IERC20::balanceOfCall { account: SAFE }.abi_encode(),
                U256::from(5).abi_encode(),
            ),
            (MODULE, price_call(), U256::from(7).abi_encode()),
            (
                TOKEN,
                IERC20::decimalsCall {}.abi_encode(),
                U256::from(6).abi_encode(),
            ),
            (
                ACCT,
                IERC20::decimalsCall {}.abi_encode(),
                U256::from(6).abi_encode(),
            ),
        ] {
            st.calls.insert((to, data), ret);
        }
    }
    s
}

fn busy() -> Stub {
    let s = honest();
    s.lock().unwrap().always_busy = true;
    s
}

fn lying() -> Stub {
    let s = honest();
    s.lock()
        .unwrap()
        .calls
        .insert((MODULE, price_call()), U256::from(999_999).abi_encode());
    s
}

fn probe() -> SafeProbe {
    SafeProbe {
        safe: SAFE,
        module: MODULE,
        tokens: vec![TOKEN],
        position_values: None,
    }
}

async fn check(
    configured: Stub,
    references: Vec<Stub>,
) -> std::result::Result<VerifiedFacts, FactsRefusal> {
    let mut urls = Vec::new();
    for r in references {
        urls.push(rpc::serve(r).await);
    }
    set_test_references(urls);
    let provider =
        crate::chain::provider_from_endpoints(&[rpc::serve(configured).await], "configured")
            .unwrap();
    action_check(&provider, "base", BLOCK, &probe(), quick()).await
}

#[tokio::test]
async fn a_reference_that_429s_then_answers_confirms() {
    let reference = honest();
    reference.lock().unwrap().busy_for = 3;
    let facts = check(honest(), vec![reference.clone()]).await.unwrap();
    assert_eq!(facts.price(MODULE, ACCT, TOKEN), Some(U256::from(7)));
    // One action costs a handful of requests, not dozens.
    let requests = reference.lock().unwrap().requests;
    assert!(requests <= 3 + 8, "{requests} requests");
}

#[tokio::test]
async fn one_busy_reference_hands_over_to_the_next() {
    let facts = check(honest(), vec![busy(), honest()]).await.unwrap();
    assert_eq!(facts.decimals(TOKEN), Some(6));
}

#[tokio::test]
async fn every_reference_busy_is_unavailable_with_the_connections_own_facts() {
    let Err(FactsRefusal::Unavailable { why, configured }) =
        check(honest(), vec![busy(), busy()]).await
    else {
        panic!("every reference busy is an outage");
    };
    assert!(why.contains("could not be asked"), "{why}");
    assert_eq!(configured.price(MODULE, ACCT, TOKEN), Some(U256::from(7)));
    // Nothing listening is the same outage.
    let Err(refusal) = check(honest(), vec![]).await else {
        panic!("no reference")
    };
    assert!(refusal.is_unavailable());
}

#[tokio::test]
async fn a_disagreeing_reference_refuses_even_while_the_others_are_busy() {
    for refs in [vec![lying(), busy()], vec![busy(), lying()]] {
        // A proven difference, with the fact to record.
        let Err(FactsRefusal::Contradicted { why, what, fact }) = check(honest(), refs).await
        else {
            panic!("a difference must refuse");
        };
        assert!(why.contains("differs"), "{why}");
        assert!(
            what.contains("price") && what.contains("at block 100"),
            "{what}"
        );
        // The read that diverged, by its key.
        assert_eq!(fact, evm_fact(MODULE, &price_call()));
    }
    // The configured side lying, one honest reference behind a busy one.
    let Err(FactsRefusal::Contradicted { .. }) = check(lying(), vec![busy(), honest()]).await
    else {
        panic!("a lying connection must be refused");
    };
}

#[tokio::test]
async fn a_one_sided_answer_refuses_never_unavailable() {
    // The reference answers that this read reverts at the same block where
    // the connection has a value: a contradiction.
    let reference = honest();
    reference
        .lock()
        .unwrap()
        .calls
        .remove(&(MODULE, price_call()));
    let Err(FactsRefusal::Refused(_)) = check(honest(), vec![reference, busy()]).await else {
        panic!("a one-sided answer must refuse");
    };
    // A reference that answers an error instead of the configured code proves
    // nothing: unconfirmed, never refused.
    let reference = honest();
    reference.lock().unwrap().withhold_code = true;
    let checked = check(honest(), vec![reference]).await;
    assert!(
        matches!(checked, Err(FactsRefusal::Unavailable { .. })),
        "{checked:?}"
    );
}

/// A facts block far behind the reference's head is not refused for its age (no
/// block count of Orbit's own): with nothing changed since, the facts at the
/// simulation's block stand.
#[tokio::test]
async fn a_facts_block_far_behind_the_head_passes_when_nothing_changed() {
    for behind in [1, 13, 10_000] {
        let reference = honest();
        reference.lock().unwrap().head = BLOCK + behind;
        let facts = check(honest(), vec![reference]).await.unwrap();
        assert_eq!(facts.block, BLOCK, "{behind}");
        assert_eq!(facts.accounting(MODULE), Some(ACCT), "{behind}");
    }
}

/// A setting the facts block showed that no longer stands at the configured
/// connection's head refuses at once, whatever the distance (one block included),
/// even when no reference answers. A reference that alone shows a change at its
/// own head proves nothing.
#[tokio::test]
async fn a_setting_that_changed_after_the_facts_block_refuses() {
    use crate::chain::module::{IERC20, IMakinaXModule};
    let settings: Vec<(&str, Address, Vec<u8>, Vec<u8>)> = vec![
        (
            "operating mode",
            MODULE,
            IMakinaXModule::operatingModeCall {}.abi_encode(),
            U256::from(1).abi_encode(),
        ),
        (
            "accounting currency",
            MODULE,
            IMakinaXModule::accountingCurrencyCall {}.abi_encode(),
            TOKEN.abi_encode(),
        ),
        (
            "decimals",
            TOKEN,
            IERC20::decimalsCall {}.abi_encode(),
            U256::from(18).abi_encode(),
        ),
    ];
    for (name, to, data, later) in settings {
        let changed = || {
            let s = honest();
            {
                let mut st = s.lock().unwrap();
                st.head = BLOCK + 1;
                st.calls_from
                    .insert((to, data.clone()), (BLOCK + 1, later.clone()));
            }
            s
        };
        for references in [vec![honest()], vec![busy()]] {
            let Err(FactsRefusal::Refused(why)) = check(changed(), references).await else {
                panic!("{name}: a setting that changed must refuse");
            };
            assert!(
                why.contains("changed while Orbit was checking"),
                "{name}: {why}"
            );
        }
        // Only the reference shows it, at a block the connection did not
        // answer for: no proof.
        check(honest(), vec![changed()]).await.unwrap();
    }
}

/// Balances and prices move from block to block (interest included), so they are
/// compared at the simulation's block only: a later value neither refuses nor
/// replaces the one the simulation used.
#[tokio::test]
async fn a_balance_or_price_that_moved_after_the_facts_block_passes() {
    use crate::chain::module::IERC20;
    let reference = honest();
    {
        let mut st = reference.lock().unwrap();
        st.head = BLOCK + 3;
        st.calls_from.insert(
            (TOKEN, IERC20::balanceOfCall { account: SAFE }.abi_encode()),
            (BLOCK + 1, U256::from(6).abi_encode()),
        );
        st.calls_from.insert(
            (MODULE, price_call()),
            (BLOCK + 2, U256::from(8).abi_encode()),
        );
    }
    let facts = check(honest(), vec![reference]).await.unwrap();
    assert_eq!(facts.balance(TOKEN, SAFE), Some(U256::from(5)));
    assert_eq!(facts.price(MODULE, ACCT, TOKEN), Some(U256::from(7)));
}

#[tokio::test]
async fn a_reference_behind_the_facts_block_never_refuses() {
    // A stale reference proves nothing; unconfirmed.
    let reference = honest();
    reference.lock().unwrap().head = BLOCK - 1;
    let checked = check(honest(), vec![reference, busy()]).await;
    assert!(
        matches!(checked, Err(FactsRefusal::Unavailable { .. })),
        "{checked:?}"
    );
}

#[tokio::test]
async fn a_different_block_refuses() {
    let configured = honest();
    configured.lock().unwrap().hash = alloy::primitives::B256::repeat_byte(0x22);
    let Err(FactsRefusal::Contradicted { why, what, fact }) =
        check(configured, vec![busy(), honest()]).await
    else {
        panic!("a different block must refuse");
    };
    assert!(why.contains("different block"), "{why}");
    assert!(what.contains("different block at height 100"), "{what}");
    assert_eq!(fact, "evm:block");
}

/// The configured connection can never produce "unavailable": too slow is a
/// refusal, even when every reference is busy.
#[tokio::test]
async fn a_slow_configured_connection_refuses() {
    let configured = honest();
    configured.lock().unwrap().delay_ms = (REFERENCE_READ_TIMEOUT_S + 1) * 1000;
    let Err(FactsRefusal::Refused(why)) = check(configured, vec![busy()]).await else {
        panic!("a slow connection must be refused");
    };
    assert!(why.contains("your network connection"), "{why}");
}

/// A configured connection that never reaches the facts block is refused.
#[tokio::test]
async fn a_lagging_configured_connection_refuses() {
    let configured = honest();
    configured.lock().unwrap().head = BLOCK - 1;
    let Err(FactsRefusal::Refused(_)) = check(configured, vec![busy()]).await else {
        panic!("a lagging connection must be refused");
    };
}

/// Fact reads where Multicall3 has no code still work, one by one.
#[tokio::test]
async fn reads_fall_back_to_one_by_one_without_multicall() {
    let configured = honest();
    configured.lock().unwrap().no_multicall = true;
    let reference = honest();
    reference.lock().unwrap().no_multicall = true;
    let facts = check(configured, vec![reference]).await.unwrap();
    assert_eq!(facts.balance(TOKEN, SAFE), Some(U256::from(5)));
}

fn status(code: u16) -> Stub {
    let s = honest();
    s.lock().unwrap().http_status = Some(code);
    s
}

#[cfg(feature = "write")]
fn rate_limited() -> Stub {
    let s = honest();
    s.lock().unwrap().rpc_rate_limited = true;
    s
}

/// A reference answering 5xx hands over to the next one, which confirms.
#[tokio::test]
async fn a_5xx_reference_hands_over_to_the_next() {
    let facts = check(honest(), vec![status(502), honest()]).await.unwrap();
    assert_eq!(facts.decimals(TOKEN), Some(6));
    let facts = check(honest(), vec![status(403), busy(), honest()])
        .await
        .unwrap();
    assert_eq!(facts.decimals(TOKEN), Some(6));
}

/// Rate-limit errors on HTTP 200 everywhere are an outage: unavailable, and
/// a declared exit goes ahead on the connection's own facts, marked.
#[cfg(feature = "write")]
#[tokio::test]
async fn rate_limit_errors_everywhere_are_unavailable_and_an_exit_goes_ahead() {
    use crate::pipeline::reference_unavailable as ru;
    use crate::policy::engine::{PolicyDraft, Verdict};
    let checked = check(honest(), vec![rate_limited(), rate_limited(), busy()]).await;
    assert!(matches!(checked, Err(FactsRefusal::Unavailable { .. })));
    let (facts, why) = ru::confirmed_or_unconfirmed(checked).unwrap();
    assert_eq!(facts.price(MODULE, ACCT, TOKEN), Some(U256::from(7)));
    let mut d = PolicyDraft {
        spend_notional_raw: None,
        spend_recipient: None,
        core_order_notional_raw: None,
        verdict: Verdict::Allow,
        rules_evaluated: vec![],
        mandate_version: 1,
        remaining_daily_budget: None,
        staleness_tier: crate::policy::sources::StalenessTier::None,
        severity: crate::policy::sources::Severity::Normal,
        policy_is_primary: true,
        matrix: None,
        classification: "exit",
        declared_exit_evidenced: false,
        warnings: vec![],
        facts_unconfirmed: None,
        limit_in_words: None,
    };
    ru::apply(&mut d, why.as_deref());
    assert!(matches!(d.verdict, Verdict::Allow));
    assert!(d.facts_unconfirmed.is_some());
}

/// A token whose read reverts "rate limit exceeded" on the reference (read one by
/// one) is the chain's answer: refused, never an outage, so no exit goes ahead on
/// the connection's facts.
#[tokio::test]
async fn a_revert_saying_rate_limit_refuses_not_unavailable() {
    let configured = honest();
    configured.lock().unwrap().no_multicall = true;
    let reference = honest();
    {
        let mut st = reference.lock().unwrap();
        st.no_multicall = true;
        st.calls.remove(&(MODULE, price_call()));
        st.revert_message = Some("rate limit exceeded".into());
    }
    let checked = check(configured, vec![reference, busy()]).await;
    let Err(FactsRefusal::Refused(_)) = checked else {
        panic!("a revert must never read as busy: {checked:?}");
    };
}

/// 5xx everywhere proves nothing: unconfirmed, never refused, alone or mixed with
/// outages.
#[tokio::test]
async fn a_5xx_everywhere_is_unconfirmed_never_refused() {
    for refs in [vec![status(502), status(503)], vec![busy(), status(500)]] {
        let checked = check(honest(), refs).await;
        assert!(
            matches!(checked, Err(FactsRefusal::Unavailable { .. })),
            "{checked:?}"
        );
    }
}

/// An error that is not a revert (a pruned block, a block the node does not have)
/// is no answer, so it can never contradict the connection.
#[tokio::test]
async fn a_non_revert_error_is_no_answer_never_a_difference() {
    let configured = honest();
    configured.lock().unwrap().no_multicall = true;
    let reference = honest();
    {
        let mut st = reference.lock().unwrap();
        st.no_multicall = true;
        st.calls.remove(&(MODULE, price_call()));
    }
    // Plain "not served" style answers on every call the stub lacks.
    reference.lock().unwrap().unknown_call_error = Some("missing trie node".into());
    let checked = check(configured, vec![reference]).await;
    assert!(
        matches!(checked, Err(FactsRefusal::Unavailable { .. })),
        "{checked:?}"
    );
}

/// The references share one read bound; past it the facts are the connection's
/// own, unconfirmed, and the action does not wait longer.
#[tokio::test]
async fn slow_references_share_one_bound_then_go_unconfirmed() {
    let slow = || {
        let s = honest();
        s.lock().unwrap().delay_ms = (REFERENCE_READ_TIMEOUT_S - 4) * 1000;
        s
    };
    let patient = Tuning {
        budget: Duration::from_secs(REFERENCE_READ_TIMEOUT_S),
        ..quick()
    };
    let mut urls = Vec::new();
    for r in [slow(), slow(), slow()] {
        urls.push(rpc::serve(r).await);
    }
    set_test_references(urls);
    let provider =
        crate::chain::provider_from_endpoints(&[rpc::serve(honest()).await], "configured").unwrap();
    let started = std::time::Instant::now();
    let checked = action_check(&provider, "base", BLOCK, &probe(), patient).await;
    assert!(
        matches!(checked, Err(FactsRefusal::Unavailable { .. })),
        "{checked:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(REFERENCE_READ_TIMEOUT_S + 3),
        "{:?}",
        started.elapsed()
    );
}

/// The reference order leads with the endpoint that takes bursts, and it comes
/// only from the compiled-in list.
#[test]
fn the_rotation_is_compiled_in() {
    let src = include_str!("reference_rpc.rs");
    let body = &src[src.find("pub fn rotation(").unwrap()..];
    let body = &body[..body.find("\n}\n").unwrap()];
    assert!(body.contains("crate::kit_chain::reference_rpcs_for(chain)"));
    assert!(!body.contains("settings") && !body.contains("rpc_urls"));
}

// ── In-flight receipts across references ────────────────────────────────

const SEND: B256 = B256::repeat_byte(0x99);

fn with_receipt(block: u64, status: bool) -> Stub {
    let s = honest();
    s.lock()
        .unwrap()
        .receipts
        .insert(SEND, rpc::receipt(SEND, block, status, &[]));
    s
}

async fn receipts_on(references: Vec<Stub>) -> std::result::Result<RootProvider, String> {
    let mut urls = Vec::new();
    for r in references {
        urls.push(rpc::serve(r).await);
    }
    set_test_references(urls);
    let configured =
        crate::chain::provider_from_endpoints(&[rpc::serve(honest()).await], "configured").unwrap();
    // No reference at all is `Ok(None)`; the tests here name it.
    match receipt_reference(&configured, "base", &[SEND], quick()).await {
        Ok(Some(p)) => Ok(p),
        Ok(None) => Err("no reference answered".into()),
        Err(e) => Err(e),
    }
}

#[tokio::test]
async fn conflicting_receipts_on_two_references_refuse() {
    let Err(why) = receipts_on(vec![with_receipt(90, true), with_receipt(91, true)]).await else {
        panic!("a different block must refuse");
    };
    assert!(why.contains("disagree"), "{why}");
    let Err(_) = receipts_on(vec![with_receipt(90, true), with_receipt(90, false)]).await else {
        panic!("a different status must refuse");
    };
}

#[tokio::test]
async fn a_receipt_not_on_its_own_block_refuses() {
    let s = honest();
    let mut r = rpc::receipt(SEND, 90, true, &[]);
    r["blockHash"] = serde_json::json!(format!("{:?}", B256::repeat_byte(0x77)));
    s.lock().unwrap().receipts.insert(SEND, r);
    assert!(receipts_on(vec![s]).await.is_err());
}

/// A reference that has not seen the receipt yet (lagging) is no conflict:
/// the one that returned it is used.
#[tokio::test]
async fn a_receipt_absent_on_a_lagging_reference_is_no_conflict() {
    use alloy::providers::Provider as _;
    let lagging = honest();
    let p = receipts_on(vec![lagging, with_receipt(90, true)])
        .await
        .unwrap();
    assert!(p.get_transaction_receipt(SEND).await.unwrap().is_some());
    // No reference reachable at all is no conflict: `None`, and the caller reads the
    // receipts on the connection, unconfirmed.
    set_test_references(vec!["http://127.0.0.1:1".into()]);
    let configured =
        crate::chain::provider_from_endpoints(&[rpc::serve(honest()).await], "configured").unwrap();
    assert!(
        receipt_reference(&configured, "base", &[SEND], quick())
            .await
            .unwrap()
            .is_none()
    );
}

/// The facts block is a reference's head. A configured connection whose head stays
/// below it is refused as behind (within its budget), never read at an older
/// block of its own choosing.
#[tokio::test]
async fn a_configured_connection_behind_the_facts_block_is_refused_as_behind() {
    let configured = honest();
    configured.lock().unwrap().head = BLOCK - 5;
    let Err(FactsRefusal::Refused(why)) = check(configured, vec![honest()]).await else {
        panic!("a connection behind the facts block must refuse");
    };
    assert_eq!(why, CONNECTION_BEHIND);
}

/// One that catches up within its budget is read at the facts block itself.
#[tokio::test]
async fn a_configured_connection_that_catches_up_is_read_at_the_facts_block() {
    let configured = honest();
    configured.lock().unwrap().head = BLOCK - 1;
    let later = configured.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(1_500)).await;
        later.lock().unwrap().head = BLOCK;
    });
    let facts = check(configured, vec![honest()]).await.unwrap();
    assert_eq!(facts.block, BLOCK);
}

/// A setting the connection did not answer for at `h` but answers at its head is
/// never called a change: the connection did not answer for it, refused (the
/// configured side cannot be "unavailable").
#[tokio::test]
async fn a_setting_answered_on_one_side_only_is_could_not_confirm() {
    use crate::chain::module::IMakinaXModule;
    let configured = honest();
    {
        let mut st = configured.lock().unwrap();
        st.head = BLOCK + 1;
        // Not answered at the facts block; answered at the head.
        st.calls_from.insert(
            (MODULE, IMakinaXModule::allowedInstrRootCall {}.abi_encode()),
            (BLOCK + 1, B256::repeat_byte(0x33).abi_encode()),
        );
    }
    let Err(FactsRefusal::Refused(why)) = check(configured, vec![honest()]).await else {
        panic!("a one-sided answer must refuse");
    };
    assert!(why.contains("did not give a usable answer"), "{why}");
    assert!(!why.contains("changed"), "{why}");
}

/// The wallets that control the Safe, or what one of them is, changed after the
/// facts block: refused as a change.
#[tokio::test]
async fn an_owner_or_owner_code_that_changed_after_the_facts_block_refuses() {
    // Seen on the configured connection's head.
    let owner = Address::repeat_byte(0xa1);
    let configured = honest();
    {
        let mut st = configured.lock().unwrap();
        st.head = BLOCK + 1;
        st.owners_from = Some((BLOCK + 1, vec![Address::repeat_byte(0xee)]));
    }
    let Err(FactsRefusal::Refused(why)) = check(configured, vec![honest()]).await else {
        panic!("an owner change must refuse");
    };
    assert!(
        why.contains("the wallets that control the Safe changed"),
        "{why}"
    );
    let configured = honest();
    {
        let mut st = configured.lock().unwrap();
        st.head = BLOCK + 1;
        st.code_from = Some((owner, BLOCK + 1));
    }
    let Err(FactsRefusal::Refused(why)) = check(configured, vec![honest()]).await else {
        panic!("an owner-code change must refuse");
    };
    assert!(
        why.contains("what the wallets that control the Safe are changed"),
        "{why}"
    );
}

/// A source 2 blocks behind the highest head a source asked earlier in this same
/// attempt reported is waited for; once it catches up (within its budget) it is
/// the source, at that head or later, and the facts check does not refuse.
#[tokio::test]
async fn a_fork_source_that_catches_up_is_used_at_the_highest_head() {
    let a = honest();
    a.lock().unwrap().head = BLOCK + 2;
    let b = honest();
    let (ua, ub) = (rpc::serve(a).await, rpc::serve(b.clone()).await);
    set_test_references(vec![ua.clone(), ub.clone()]);
    let heads = HeadsAttempt::new();
    assert!(source_ready(&ua, &heads, quick()).await);
    assert_eq!(heads.highest().map(|s| s.block), Some(BLOCK + 2));
    let later = b.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(1_200)).await;
        later.lock().unwrap().head = BLOCK + 2;
    });
    let patient = Tuning {
        budget: Duration::from_secs(10),
        ..quick()
    };
    let started = std::time::Instant::now();
    assert!(source_ready(&ub, &heads, patient).await);
    assert!(
        started.elapsed() >= Duration::from_millis(1_000),
        "it waited"
    );
    assert_eq!(b.lock().unwrap().head, BLOCK + 2);
    keep_attempt("sim-caught-up", &heads);
    let _g = kept_guard("sim-caught-up");
    assert_eq!(
        already_old_for("base", "sim-caught-up", BLOCK + 2).await,
        Ok(())
    );
}

/// A reports a higher head, then its fork reset fails; the fork falls to B, stuck.
/// Nothing was recorded beforehand (a fresh start): the attempt recorded A's head
/// itself, A confirms it, so B's block is refused, never accepted at the old block.
#[cfg(feature = "write")]
#[tokio::test]
async fn a_stuck_fallback_after_a_failed_fork_is_refused() {
    let a = honest();
    a.lock().unwrap().head = 300;
    let b = honest();
    let (ua, ub) = (rpc::serve(a).await, rpc::serve(b.clone()).await);
    let urls = vec![ua.clone(), ub.clone()];
    set_test_references(urls.clone());
    let heads = HeadsAttempt::new();
    let out = crate::writes::simulate::rotate_sources(
        &urls,
        |url| {
            let heads = heads.clone();
            async move {
                if source_ready(&url, &heads, quick()).await {
                    crate::onboard::reference_reads::Probe::Answers
                } else {
                    crate::onboard::reference_reads::Probe::Silent
                }
            }
        },
        |url| {
            let (ua, b) = (ua.clone(), b.clone());
            // A's fork reset fails; B forks at its own head.
            async move {
                if url == ua {
                    Err(())
                } else {
                    Ok(b.lock().unwrap().head)
                }
            }
        },
        // A failed fork reset hands the run over, as a timeout does.
        |out: &Result<u64, ()>| {
            if out.is_err() {
                crate::writes::simulate::Kind::Transient
            } else {
                crate::writes::simulate::Kind::Stands
            }
        },
    )
    .await;
    let out = match out {
        crate::writes::simulate::Rotation::Stood(v) => Some(v),
        _ => None,
    };
    assert_eq!(
        out,
        Some(Ok(BLOCK)),
        "the fork fell to B, still at its old block"
    );
    keep_attempt("sim-stuck-fallback", &heads);
    let _g = kept_guard("sim-stuck-fallback");
    assert_eq!(
        already_old_for("base", "sim-stuck-fallback", BLOCK).await,
        Err(BLOCK_ALREADY_OLD.to_string())
    );
    assert_eq!(facts_rule_for(BLOCK_ALREADY_OLD), BLOCK_ALREADY_OLD_RULE);
}

/// One reference once reports a bogus higher head (a block no reference has). It
/// never refuses: the record is unconfirmed and dropped. And nothing outlives the
/// attempt: the next one starts empty.
#[tokio::test]
async fn a_bogus_higher_head_never_refuses_and_does_not_persist() {
    let a = honest();
    a.lock().unwrap().head = 1_000_000_000;
    let ua = rpc::serve(a.clone()).await;
    let ub = rpc::serve(honest()).await;
    set_test_references(vec![ua.clone(), ub.clone()]);
    let heads = HeadsAttempt::new();
    assert!(source_ready(&ua, &heads, quick()).await);
    // A answers truthfully from now on: nobody has that block.
    a.lock().unwrap().head = BLOCK;
    assert!(source_ready(&ub, &heads, quick()).await);
    keep_attempt("sim-bogus", &heads);
    {
        let _g = kept_guard("sim-bogus");
        assert_eq!(already_old_for("base", "sim-bogus", BLOCK).await, Ok(()));
    }
    // The step ended: the record is gone, and a new attempt is empty.
    assert_eq!(kept("sim-bogus"), None);
    assert_eq!(HeadsAttempt::new().highest(), None);
    // A higher head confirmed by its hash still refuses a stuck block.
    let real = honest();
    real.lock().unwrap().head = 300;
    let ur = rpc::serve(real).await;
    set_test_references(vec![ur.clone()]);
    let heads = HeadsAttempt::new();
    assert!(source_ready(&ur, &heads, quick()).await);
    keep_attempt("sim-real", &heads);
    let _g = kept_guard("sim-real");
    assert_eq!(
        already_old_for("base", "sim-real", BLOCK).await,
        Err(BLOCK_ALREADY_OLD.to_string())
    );
}

/// The single-reference case. The fork source is the only one the rotation asks
/// (here A, stuck at 100); another built-in reference B is at 300. Asking every
/// reference's newest block first records B's head, so A's block is measured
/// against it: refused as already old once B confirms 300. A reference that
/// answers busy is left out, not waited for.
#[tokio::test]
async fn a_lone_stuck_fork_source_is_measured_against_every_reference() {
    let a = honest();
    let b = honest();
    b.lock().unwrap().head = 300;
    let (ua, ub, uc) = (
        rpc::serve(a).await,
        rpc::serve(b).await,
        rpc::serve(busy()).await,
    );
    set_test_references(vec![ua.clone(), ub, uc]);
    let heads = HeadsAttempt::new();
    let started = std::time::Instant::now();
    note_reference_heads("base", &heads, quick()).await;
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "a busy reference is not waited for: {:?}",
        started.elapsed()
    );
    assert_eq!(heads.highest().map(|s| s.block), Some(300));
    // A is the source and stays at 100: used as it is once its budget is
    // spent, then refused as already old.
    assert!(source_ready(&ua, &heads, quick()).await);
    keep_attempt("sim-lone-stuck", &heads);
    let _g = kept_guard("sim-lone-stuck");
    assert_eq!(
        already_old_for("base", "sim-lone-stuck", BLOCK).await,
        Err(BLOCK_ALREADY_OLD.to_string())
    );
    // Every reference at the same head: nothing to refuse.
    set_test_references(vec![rpc::serve(honest()).await, rpc::serve(honest()).await]);
    let heads = HeadsAttempt::new();
    note_reference_heads("base", &heads, quick()).await;
    assert_eq!(heads.highest().map(|s| s.block), Some(BLOCK));
}

/// A first reference that fails or stays busy is no confirmation: the second is asked, and its
/// agreement counts.
#[tokio::test]
async fn a_second_reference_confirms_when_the_first_cannot_be_used() {
    for unusable in [status(502), busy()] {
        let second = honest();
        let facts = check(honest(), vec![unusable.clone(), second.clone()])
            .await
            .unwrap();
        assert_eq!(facts.price(MODULE, ACCT, TOKEN), Some(U256::from(7)));
        assert!(unusable.lock().unwrap().requests > 0, "asked first");
        assert!(second.lock().unwrap().requests > 0, "then the second");
    }
}

/// The first reference answers unusably, the second proves a difference, all
/// within the one shared bound: refused as a contradiction.
#[tokio::test]
async fn a_second_reference_proves_a_difference_after_the_first_answers_unusably() {
    let Err(FactsRefusal::Contradicted { .. }) = check(honest(), vec![status(502), lying()]).await
    else {
        panic!("the second reference's proof must refuse");
    };
}
