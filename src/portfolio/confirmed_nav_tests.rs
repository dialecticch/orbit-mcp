//! The policy NAV is valued from confirmed answers only, by
//! the snapshot's rules, and a connection that lies about any of its inputs
//! at the facts block is refused before a value exists.
use super::*;
use crate::onboard::{
    reference_rpc::{self, SafeProbe},
    rpc_stub_tests_support::{self as rpc, Stub},
};
use alloy::sol_types::SolValue as _;

const SAFE: Address = Address::repeat_byte(0x5a);
const MODULE: Address = Address::repeat_byte(0x6b);
const ACCT: Address = Address::repeat_byte(0x8d);
const IDLE: Address = Address::repeat_byte(0x7c);
const RECEIPT: Address = Address::repeat_byte(0x7d);
const BRIDGED: Address = Address::repeat_byte(0x7e);
const OPERATOR: Address = Address::repeat_byte(0x0b);
const BLOCK: u64 = 100;

fn usd(units: u64) -> U256 {
    U256::from(units) * U256::from(1_000_000u64)
}

fn eth(units: u64) -> U256 {
    U256::from(units) * U256::from(10u64).pow(U256::from(18u64))
}

/// The inputs of a Safe with one idle token, one tracked debt receipt token,
/// two accounting positions (one debt) and one bridge send in flight.
fn inputs() -> NavInputs {
    NavInputs {
        idle: vec![ACCT, IDLE],
        idle_complete: true,
        tracked: vec![Tracked {
            token: RECEIPT,
            is_debt: true,
        }],
        accounting: vec![false, true],
        batch: Some(PositionValuesRead {
            caller: Some(OPERATOR),
            data: vec![0xab, 0xcd, 0xef, 0x01, 0x02],
        }),
        in_flight: Some(vec![InFlightSend {
            token: BRIDGED,
            amount: eth(3),
            source_tx: None,
            sent_block: None,
            entry: None,
            fill_deadline_unix: None,
            confirmed: true,
        }]),
    }
}

fn batch_data() -> Vec<u8> {
    inputs().batch.unwrap().data
}

fn answer(s: &Stub, to: Address, data: Vec<u8>, ret: Vec<u8>) {
    s.lock().unwrap().calls.insert((to, data), ret);
}

/// An endpoint answering every NAV input truthfully:
/// - 1,000 accounting units idle, plus 2 IDLE (18 dp) at 50 each = 100;
/// - a tracked debt of 10 RECEIPT (6 dp) at 2 each = 20;
/// - positions: 3,000 credit and 500 debt;
/// - 3 BRIDGED (18 dp) in flight at 4 each = 12.
///
/// NAV = 1,000 + 100 − 20 + 3,000 − 500 + 12 = 3,592.
fn honest() -> Stub {
    use crate::chain::module::{IERC20, IMakinaXModule, IOracleRegistry};
    let s = rpc::state(BLOCK, 0x11);
    s.lock()
        .unwrap()
        .owners
        .insert(SAFE, (vec![Address::repeat_byte(0xa1)], 1));
    answer(
        &s,
        MODULE,
        IMakinaXModule::operatingModeCall {}.abi_encode(),
        U256::ZERO.abi_encode(),
    );
    answer(
        &s,
        MODULE,
        IMakinaXModule::accountingCurrencyCall {}.abi_encode(),
        ACCT.abi_encode(),
    );
    answer(
        &s,
        ACCT,
        IERC20::decimalsCall {}.abi_encode(),
        U256::from(6).abi_encode(),
    );
    for (token, balance, decimals, price) in [
        (ACCT, usd(1_000), 6u8, None),
        (IDLE, eth(2), 18, Some(usd(50))),
        (RECEIPT, usd(10), 6, Some(usd(2))),
        (BRIDGED, U256::ZERO, 18, Some(usd(4))),
    ] {
        answer(
            &s,
            token,
            IERC20::balanceOfCall { account: SAFE }.abi_encode(),
            balance.abi_encode(),
        );
        if token != ACCT {
            answer(
                &s,
                token,
                IERC20::decimalsCall {}.abi_encode(),
                U256::from(decimals).abi_encode(),
            );
        }
        if let Some(price) = price {
            answer(
                &s,
                MODULE,
                IOracleRegistry::getPriceCall {
                    baseToken: token,
                    quoteToken: ACCT,
                }
                .abi_encode(),
                price.abi_encode(),
            );
        }
    }
    answer(
        &s,
        MODULE,
        batch_data(),
        vec![usd(3_000), usd(500)].abi_encode(),
    );
    s
}

fn probe(inputs: &NavInputs) -> SafeProbe {
    SafeProbe {
        safe: SAFE,
        module: MODULE,
        tokens: inputs.tokens(),
        position_values: inputs.batch.clone(),
    }
}

async fn confirm(configured: Stub, reference: Stub) -> Result<VerifiedFacts, String> {
    reference_rpc::set_test_references(vec![rpc::serve(reference).await]);
    let provider =
        crate::chain::provider_from_endpoints(&[rpc::serve(configured).await], "configured")
            .unwrap();
    reference_rpc::action_check(
        &provider,
        "base",
        BLOCK,
        &probe(&inputs()),
        crate::onboard::reference_reads::Tuning::default(),
    )
    .await
    .map_err(|e| e.to_string())
}

#[tokio::test]
async fn nav_is_valued_from_confirmed_answers_by_the_snapshot_rules() {
    let facts = confirm(honest(), honest()).await.unwrap();
    assert_eq!(
        nav_at(&facts, MODULE, SAFE, &inputs()),
        Some(Signed::credit(usd(3_592)))
    );
}

/// Every NAV input is in the confirmed set: a connection that inflates any
/// one of them at the facts block is refused, so no NAV is produced from it.
#[tokio::test]
async fn a_connection_that_inflates_any_nav_input_is_refused() {
    use crate::chain::module::{IERC20, IOracleRegistry};
    let price = |token| {
        IOracleRegistry::getPriceCall {
            baseToken: token,
            quoteToken: ACCT,
        }
        .abi_encode()
    };
    let balance = IERC20::balanceOfCall { account: SAFE }.abi_encode();
    let lies: Vec<(&str, Address, Vec<u8>)> = vec![
        ("idle accounting balance", ACCT, balance.clone()),
        ("idle balance", IDLE, balance.clone()),
        ("idle price", MODULE, price(IDLE)),
        ("tracked receipt balance", RECEIPT, balance),
        ("tracked receipt price", MODULE, price(RECEIPT)),
        ("in-flight token price", MODULE, price(BRIDGED)),
        (
            "in-flight token decimals",
            BRIDGED,
            IERC20::decimalsCall {}.abi_encode(),
        ),
        ("position values", MODULE, batch_data()),
    ];
    for (what, to, data) in lies {
        let configured = honest();
        let inflated = if data == batch_data() {
            vec![usd(3_000_000), U256::ZERO].abi_encode()
        } else {
            usd(1_000_000).abi_encode()
        };
        answer(&configured, to, data, inflated);
        let why = confirm(configured, honest())
            .await
            .expect_err(&format!("an inflated {what} must be refused"));
        assert!(why.contains("could not confirm"), "{what}: {why}");
    }
}

/// A position-values read the configured side withholds while the reference
/// answers is refused (a one-sided answer), and so is one only the
/// configured side answers.
#[tokio::test]
async fn a_one_sided_position_value_read_is_refused() {
    let withheld = honest();
    withheld
        .lock()
        .unwrap()
        .calls
        .remove(&(MODULE, batch_data()));
    let why = confirm(withheld.clone(), honest()).await.unwrap_err();
    assert!(why.contains("did not give a usable answer"), "{why}");
    // A reference that answers "fails" where the connection has a value
    // is a difference, never an outage.
    let why = confirm(honest(), withheld).await.unwrap_err();
    assert!(why.contains("differs"), "{why}");
}

/// What the snapshot calls unverifiable stays unknown: an unpriceable
/// holding, an incomplete batch, an unreadable inventory or ledger. Both
/// sides agree here, so these are measured, never a connection's choice.
#[tokio::test]
async fn an_unvaluable_holding_leaves_the_nav_unknown() {
    use crate::chain::module::IOracleRegistry;
    let unpriced = || {
        let s = honest();
        s.lock().unwrap().calls.remove(&(
            MODULE,
            IOracleRegistry::getPriceCall {
                baseToken: IDLE,
                quoteToken: ACCT,
            }
            .abi_encode(),
        ));
        s
    };
    let facts = confirm(unpriced(), unpriced()).await.unwrap();
    assert_eq!(nav_at(&facts, MODULE, SAFE, &inputs()), None);

    let short = || {
        let s = honest();
        answer(&s, MODULE, batch_data(), vec![usd(3_000)].abi_encode());
        s
    };
    let facts = confirm(short(), short()).await.unwrap();
    assert_eq!(nav_at(&facts, MODULE, SAFE, &inputs()), None);

    let facts = confirm(honest(), honest()).await.unwrap();
    let mut incomplete = inputs();
    incomplete.idle_complete = false;
    assert_eq!(nav_at(&facts, MODULE, SAFE, &incomplete), None);
    let mut ledger = inputs();
    ledger.in_flight = None;
    assert_eq!(nav_at(&facts, MODULE, SAFE, &ledger), None);
    // A zero balance needs no price (the snapshot's rule): BRIDGED is held at
    // zero, so listing it idle adds nothing and the NAV stays known.
    let mut zero = inputs();
    zero.idle = vec![ACCT, IDLE, BRIDGED];
    assert_eq!(
        nav_at(&facts, MODULE, SAFE, &zero),
        Some(Signed::credit(usd(3_592)))
    );
}

/// The accounting batch is read from the operator, exactly as the snapshot
/// reads it (the call is operator-gated on-chain).
#[test]
fn the_position_values_are_read_from_the_operator() {
    const SRC: &str = include_str!("../onboard/reference_rpc.rs");
    let check = &SRC[SRC.find("async fn check_against(").unwrap()..];
    assert!(check.contains("caller_for(probe, to, &data)"));
    assert!(include_str!("confirmed_nav.rs").contains("caller: operator"));
}

// ── in-flight sends count only with a confirmed receipt ──

const SEND: alloy::primitives::B256 = alloy::primitives::B256::repeat_byte(0x99);
const SPOKE: Address = Address::repeat_byte(0x55);
const AGENT: Address = Address::repeat_byte(0xee);
const SENT_AT: u64 = 90;
/// The stub's blocks carry timestamp 0 unless a test sets one.
const DEADLINE: i64 = 0;

fn ledger_send() -> InFlightSend {
    InFlightSend {
        token: BRIDGED,
        amount: eth(3),
        source_tx: Some(format!("{SEND:?}")),
        sent_block: Some(SENT_AT),
        entry: Some(BridgeEntry::Spoke(SPOKE)),
        fill_deadline_unix: Some(DEADLINE),
        confirmed: false,
    }
}

/// A reference holding `SEND` with these `Transfer` logs (token, from, to, value).
fn holding(block: u64, status: bool, transfers: &[(Address, Address, Address, U256)]) -> Stub {
    holding_at(block, status, transfers, DEADLINE)
}

/// [`holding`], where every transfer into the spoke pool comes with the spoke
/// pool's own deposit event carrying `deadline`.
fn holding_at(
    block: u64,
    status: bool,
    transfers: &[(Address, Address, Address, U256)],
    deadline: i64,
) -> Stub {
    let s = honest();
    // As a spoke pool emits it: the deposit event right after the transfer in.
    let mut receipt = rpc::receipt(SEND, block, status, &[]);
    for (token, from, to, value) in transfers {
        rpc::push_log(&mut receipt, *token, rpc::transfer_log(*from, *to, *value));
        if *to == SPOKE {
            rpc::push_log(
                &mut receipt,
                SPOKE,
                rpc::across_deposit(*token, *value, SAFE, u32::try_from(deadline).unwrap()),
            );
        }
    }
    s.lock().unwrap().receipts.insert(SEND, receipt);
    s
}

/// The real path of a module bridge send: the Safe pays the module, the
/// module pays the spoke pool.
fn bridged(value: U256) -> Vec<(Address, Address, Address, U256)> {
    vec![
        (BRIDGED, SAFE, MODULE, value),
        (BRIDGED, MODULE, SPOKE, value),
    ]
}

async fn confirm_sends(reference: Stub, sends: Vec<InFlightSend>) -> Result<Vec<bool>, String> {
    let provider =
        crate::chain::provider_from_endpoints(&[rpc::serve(reference).await], "reference").unwrap();
    let mut inputs = inputs();
    inputs.in_flight = Some(sends);
    inputs
        .confirm_in_flight(&provider, SAFE, MODULE, BLOCK)
        .await?;
    Ok(inputs
        .in_flight
        .unwrap()
        .iter()
        .map(|s| s.confirmed)
        .collect())
}

/// A send the reference shows entering its bridge (successful, in the
/// recorded block, before the facts block, this amount out of the Safe and
/// into the route's spoke pool) counts.
#[tokio::test]
async fn a_send_whose_receipt_the_reference_confirms_counts() {
    assert_eq!(
        confirm_sends(
            holding(SENT_AT, true, &bridged(eth(3))),
            vec![ledger_send()]
        )
        .await,
        Ok(vec![true])
    );
    // Straight from the Safe to the spoke pool counts too.
    assert_eq!(
        confirm_sends(
            holding(SENT_AT, true, &[(BRIDGED, SAFE, SPOKE, eth(3))]),
            vec![ledger_send()]
        )
        .await,
        Ok(vec![true])
    );
    let facts = confirm(honest(), honest()).await.unwrap();
    let mut nav = inputs();
    nav.in_flight = Some(vec![InFlightSend {
        confirmed: true,
        ..ledger_send()
    }]);
    assert_eq!(
        nav_at(&facts, MODULE, SAFE, &nav),
        Some(Signed::credit(usd(3_592)))
    );
    // The same send unconfirmed is not credited: the NAV only shrinks.
    nav.in_flight = Some(vec![ledger_send()]);
    assert_eq!(
        nav_at(&facts, MODULE, SAFE, &nav),
        Some(Signed::credit(usd(3_580)))
    );
}

/// The agent's connection invented the send (the receipt exists only there),
/// or reported it with the wrong block, amount, sender, outcome or no block
/// at all: the reference does not confirm it, so it is never counted.
#[tokio::test]
async fn a_send_the_reference_does_not_confirm_never_counts() {
    let cases: Vec<(&str, Stub, InFlightSend)> = vec![
        ("no receipt on the reference", honest(), ledger_send()),
        (
            "failed",
            holding(SENT_AT, false, &bridged(eth(3))),
            ledger_send(),
        ),
        (
            "another block",
            holding(SENT_AT + 1, true, &bridged(eth(3))),
            ledger_send(),
        ),
        (
            "after the facts block",
            holding(BLOCK + 1, true, &bridged(eth(3))),
            InFlightSend {
                sent_block: Some(BLOCK + 1),
                ..ledger_send()
            },
        ),
        (
            "another amount",
            holding(SENT_AT, true, &bridged(eth(1))),
            ledger_send(),
        ),
        (
            "another sender",
            holding(
                SENT_AT,
                true,
                &[
                    (BRIDGED, OPERATOR, MODULE, eth(3)),
                    (BRIDGED, MODULE, SPOKE, eth(3)),
                ],
            ),
            ledger_send(),
        ),
        (
            "no recorded block",
            holding(SENT_AT, true, &bridged(eth(3))),
            InFlightSend {
                sent_block: None,
                ..ledger_send()
            },
        ),
        (
            "no bridge known locally",
            holding(SENT_AT, true, &bridged(eth(3))),
            InFlightSend {
                entry: None,
                ..ledger_send()
            },
        ),
    ];
    for (what, reference, send) in cases {
        assert_eq!(
            confirm_sends(reference, vec![send]).await,
            Ok(vec![false]),
            "{what}"
        );
    }
}

/// A transfer of the right amount out of the Safe to anyone but the module
/// or the route's bridge (here: to the agent) is not a bridge send, and
/// neither is money reaching the module that never enters the bridge.
#[tokio::test]
async fn a_transfer_to_a_non_bridge_address_never_counts() {
    for (what, transfers) in [
        ("to the agent", vec![(BRIDGED, SAFE, AGENT, eth(3))]),
        (
            "via the module to the agent",
            vec![
                (BRIDGED, SAFE, MODULE, eth(3)),
                (BRIDGED, MODULE, AGENT, eth(3)),
            ],
        ),
        ("to the module only", vec![(BRIDGED, SAFE, MODULE, eth(3))]),
    ] {
        assert_eq!(
            confirm_sends(holding(SENT_AT, true, &transfers), vec![ledger_send()]).await,
            Ok(vec![false]),
            "{what}"
        );
    }
}

/// Two ledger rows pointing at one receipt with one bridge transfer: the logs
/// confirm one send, the second row is not credited. Two transfers in the
/// receipt confirm both.
#[tokio::test]
async fn two_rows_sharing_one_receipt_are_credited_once() {
    assert_eq!(
        confirm_sends(
            holding(SENT_AT, true, &bridged(eth(3))),
            vec![ledger_send(), ledger_send()]
        )
        .await,
        Ok(vec![true, false])
    );
    let mut two = bridged(eth(3));
    two.extend(bridged(eth(3)));
    assert_eq!(
        confirm_sends(
            holding(SENT_AT, true, &two),
            vec![ledger_send(), ledger_send()]
        )
        .await,
        Ok(vec![true, true])
    );
}

/// CCTP, on a real source receipt (two identical 1 USDC burns in one
/// transaction, Safe → module → burn): each burn confirms one row through
/// the curator-signed token messenger's `DepositForBurn`; a third row
/// pointing at the same receipt is not credited.
#[tokio::test]
async fn cctp_burns_confirm_through_the_signed_token_messenger_once_each() {
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/cctp-identical-source-burns.json"
    ))
    .unwrap();
    let receipt = fixture["receipt"].clone();
    let hash: alloy::primitives::B256 = receipt["transactionHash"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let block = u64::from_str_radix(
        receipt["blockNumber"]
            .as_str()
            .unwrap()
            .trim_start_matches("0x"),
        16,
    )
    .unwrap();
    let usdc: Address = "0xb88339cb7199b77e23db6e890353e22632ba630f"
        .parse()
        .unwrap();
    let safe: Address = "0x9000000000000000000000000000000000000002"
        .parse()
        .unwrap();
    let module: Address = "0x9000000000000000000000000000000000000009"
        .parse()
        .unwrap();
    let messenger: Address = "0x28b5a0e9c621a5badaa536219b3a228c8168cf5d"
        .parse()
        .unwrap();
    let reference = rpc::state(block + 1, 0x11);
    reference.lock().unwrap().receipts.insert(hash, receipt);
    let provider =
        crate::chain::provider_from_endpoints(&[rpc::serve(reference).await], "reference").unwrap();
    let row = |entry| InFlightSend {
        token: usdc,
        amount: U256::from(1_000_000u64),
        source_tx: Some(format!("{hash:?}")),
        sent_block: Some(block),
        entry: Some(entry),
        fill_deadline_unix: None,
        confirmed: false,
    };
    let mut inputs = inputs();
    inputs.in_flight = Some(vec![
        row(BridgeEntry::CctpMessenger(messenger)),
        row(BridgeEntry::CctpMessenger(messenger)),
        row(BridgeEntry::CctpMessenger(messenger)),
    ]);
    inputs
        .confirm_in_flight(&provider, safe, module, block)
        .await
        .unwrap();
    let confirmed: Vec<bool> = inputs
        .in_flight
        .unwrap()
        .iter()
        .map(|s| s.confirmed)
        .collect();
    assert_eq!(confirmed, vec![true, true, false]);
    // A messenger that is not the signed one confirms nothing.
    let mut inputs = super::NavInputs {
        in_flight: Some(vec![row(BridgeEntry::CctpMessenger(AGENT))]),
        ..Default::default()
    };
    inputs
        .confirm_in_flight(&provider, safe, module, block)
        .await
        .unwrap();
    assert!(!inputs.in_flight.unwrap()[0].confirmed);
}

/// A reference that cannot be asked refuses (retryable), never counts.
#[tokio::test]
async fn an_unreachable_reference_refuses_the_in_flight_credit() {
    let provider =
        crate::chain::provider_from_endpoints(&["http://127.0.0.1:1".to_string()], "reference")
            .unwrap();
    let mut inputs = inputs();
    inputs.in_flight = Some(vec![ledger_send()]);
    let why = inputs
        .confirm_in_flight(&provider, SAFE, MODULE, BLOCK)
        .await
        .unwrap_err();
    assert!(why.contains("could not confirm"), "{why}");
}

/// An Across send past its fill deadline plus the resolver's grace,
/// measured at the facts block's time on the reference, is not credited even
/// with a valid source receipt (it may have been refunded to the Safe); one
/// before that is. An unknown deadline is never credited.
#[tokio::test]
async fn an_across_send_past_its_deadline_is_not_credited() {
    let grace = crate::bridges::resolve::TIMEOUT_GRACE_S;
    let deadline = 1_000_000i64;
    let at_time = |t: i64| {
        let s = holding_at(SENT_AT, true, &bridged(eth(3)), deadline);
        s.lock().unwrap().timestamp = u64::try_from(t).unwrap();
        s
    };
    let send = InFlightSend {
        fill_deadline_unix: Some(deadline),
        ..ledger_send()
    };
    assert_eq!(
        confirm_sends(at_time(deadline + grace), vec![send.clone()]).await,
        Ok(vec![true]),
        "within the grace"
    );
    assert_eq!(
        confirm_sends(at_time(deadline + grace + 1), vec![send.clone()]).await,
        Ok(vec![false]),
        "past the deadline and the grace"
    );
    assert_eq!(
        confirm_sends(
            at_time(0),
            vec![InFlightSend {
                fill_deadline_unix: None,
                ..ledger_send()
            }]
        )
        .await,
        Ok(vec![false]),
        "unknown deadline"
    );
}

/// The Across spoke pool the credit trusts is the shipped one, never a
/// config override.
#[test]
fn the_credit_uses_only_the_shipped_spoke_pool() {
    let src = include_str!("confirmed_nav.rs");
    let of = &src[src.find("fn of(").unwrap()..];
    let of = &of[..of.find("\n    }\n}").unwrap()];
    assert!(of.contains("across::SPOKE_POOLS"));
    assert!(!of.contains("across_spoke_pool("));
}

/// The fill deadline comes from the spoke pool's deposit event in the
/// reference's receipt, never from the ledger: a ledger row saying a far
/// future deadline does not keep a send credited whose deposit event says
/// the deadline has passed. A receipt without that event never counts.
#[tokio::test]
async fn the_fill_deadline_comes_from_the_reference_deposit_event() {
    let grace = crate::bridges::resolve::TIMEOUT_GRACE_S;
    let event_deadline = 1_000_000i64;
    let reference = holding_at(SENT_AT, true, &bridged(eth(3)), event_deadline);
    reference.lock().unwrap().timestamp = u64::try_from(event_deadline + grace + 1).unwrap();
    let far_future = InFlightSend {
        fill_deadline_unix: Some(i64::from(u32::MAX)),
        ..ledger_send()
    };
    assert_eq!(
        confirm_sends(reference, vec![far_future]).await,
        Ok(vec![false])
    );
    // No deposit event from the spoke pool: not credited.
    let bare = honest();
    bare.lock()
        .unwrap()
        .receipts
        .insert(SEND, rpc::receipt(SEND, SENT_AT, true, &bridged(eth(3))));
    assert_eq!(
        confirm_sends(bare, vec![ledger_send()]).await,
        Ok(vec![false])
    );
    // A deposit event emitted by another contract: not credited.
    let elsewhere = honest();
    let mut receipt = rpc::receipt(SEND, SENT_AT, true, &bridged(eth(3)));
    rpc::push_log(
        &mut receipt,
        AGENT,
        rpc::across_deposit(BRIDGED, eth(3), SAFE, u32::try_from(DEADLINE).unwrap()),
    );
    elsewhere.lock().unwrap().receipts.insert(SEND, receipt);
    assert_eq!(
        confirm_sends(elsewhere, vec![ledger_send()]).await,
        Ok(vec![false])
    );
}

/// The deadline is taken only from the deposit event bound to this send:
/// this token, this amount, deposited by the Safe or the module. A second
/// same-amount deposit in the receipt for another token or another depositor,
/// carrying a future deadline, never supplies it; two that both match and
/// neither next to the spoke pool's transfer leave the send uncredited.
#[tokio::test]
async fn the_deadline_comes_only_from_the_deposit_bound_to_this_send() {
    let grace = crate::bridges::resolve::TIMEOUT_GRACE_S;
    let past = 1_000_000i64;
    let future = i64::from(u32::MAX);
    let other_token = Address::repeat_byte(0x7f);
    for (what, decoy) in [
        (
            "another token",
            rpc::across_deposit(other_token, eth(3), SAFE, u32::try_from(future).unwrap()),
        ),
        (
            "another depositor",
            rpc::across_deposit(BRIDGED, eth(3), AGENT, u32::try_from(future).unwrap()),
        ),
    ] {
        // Transfers, then a decoy deposit with the future deadline the ledger
        // also claims, then (not adjacent) the real one with a past deadline.
        let reference = honest();
        let mut receipt = rpc::receipt(SEND, SENT_AT, true, &bridged(eth(3)));
        rpc::push_log(&mut receipt, SPOKE, decoy);
        rpc::push_log(
            &mut receipt,
            AGENT,
            alloy::primitives::LogData::new_unchecked(vec![], Default::default()),
        );
        rpc::push_log(
            &mut receipt,
            SPOKE,
            rpc::across_deposit(BRIDGED, eth(3), SAFE, u32::try_from(past).unwrap()),
        );
        reference.lock().unwrap().receipts.insert(SEND, receipt);
        reference.lock().unwrap().timestamp = u64::try_from(past + grace + 1).unwrap();
        let send = InFlightSend {
            fill_deadline_unix: Some(future),
            ..ledger_send()
        };
        assert_eq!(
            confirm_sends(reference, vec![send]).await,
            Ok(vec![false]),
            "{what}"
        );
    }
    // Two deposits that both match, neither next to the transfer: ambiguous.
    let reference = honest();
    let mut receipt = rpc::receipt(SEND, SENT_AT, true, &bridged(eth(3)));
    for _ in 0..2 {
        rpc::push_log(
            &mut receipt,
            AGENT,
            alloy::primitives::LogData::new_unchecked(vec![], Default::default()),
        );
        rpc::push_log(
            &mut receipt,
            SPOKE,
            rpc::across_deposit(BRIDGED, eth(3), SAFE, u32::try_from(DEADLINE).unwrap()),
        );
    }
    reference.lock().unwrap().receipts.insert(SEND, receipt);
    assert_eq!(
        confirm_sends(reference, vec![ledger_send()]).await,
        Ok(vec![false])
    );
    // The one next to the transfer wins over a matching one further away.
    let reference = honest();
    let mut receipt = rpc::receipt(SEND, SENT_AT, true, &bridged(eth(3)));
    rpc::push_log(
        &mut receipt,
        SPOKE,
        rpc::across_deposit(BRIDGED, eth(3), MODULE, u32::try_from(DEADLINE).unwrap()),
    );
    rpc::push_log(
        &mut receipt,
        AGENT,
        alloy::primitives::LogData::new_unchecked(vec![], Default::default()),
    );
    rpc::push_log(
        &mut receipt,
        SPOKE,
        rpc::across_deposit(BRIDGED, eth(3), SAFE, u32::try_from(future).unwrap()),
    );
    reference.lock().unwrap().receipts.insert(SEND, receipt);
    assert_eq!(
        confirm_sends(reference, vec![ledger_send()]).await,
        Ok(vec![true])
    );
}
