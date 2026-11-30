//! An agent wallet that cannot pay the gas is refused before anything is sent, and the node's "insufficient funds" answer is settled as not sent, never "outcome unknown".
use super::*;
use alloy::providers::{ProviderBuilder, mock::Asserter};

/// The exact answer a HyperEVM node gives for insufficient funds.
const STAGING: &str = "server returned an error response: error code -32003: insufficient funds for gas * price + value: have 158534740396757 want 238297358281131";

#[test]
fn the_nodes_insufficient_funds_answer_is_a_definite_not_sent() {
    assert_eq!(
        node_refused_for_funds(STAGING),
        Some(("158534740396757".into(), "238297358281131".into()))
    );
    // A JSON-RPC error with no numbers still counts; the amounts are empty.
    assert_eq!(
        node_refused_for_funds(
            "server returned an error response: error code -32000: insufficient funds"
        ),
        Some((String::new(), String::new()))
    );
}

#[test]
fn anything_but_the_nodes_own_funds_answer_stays_unknown() {
    for text in [
        // A transport failure is not the node's answer, whatever it says.
        "error sending request: connection reset (insufficient funds?)",
        "HTTP 502 — upstream timed out",
        "server returned an error response: error code -32000: nonce too low",
        "server returned an error response: error code -32000: already known",
    ] {
        assert_eq!(node_refused_for_funds(text), None, "{text}");
    }
}

#[tokio::test]
async fn a_wallet_short_of_limit_times_fee_is_refused_before_sending() {
    let operator = Address::repeat_byte(0x0a);
    // The send signs a legacy price: no fee read, only the balance.
    let tx = TransactionRequest::default().gas_price(200_000_000);
    let a = Asserter::new();
    a.push_success(&U256::from(158_534_740_396_757u64));
    let p = ProviderBuilder::new().connect_mocked_client(a);
    let (have, need) = operator_gas_short(&p, operator, &tx, 1_191_486)
        .await
        .expect("short");
    assert_eq!(have, U256::from(158_534_740_396_757u64));
    assert_eq!(need, U256::from(1_191_486u64 * 200_000_000));

    // Enough at the same fee: no refusal.
    let a = Asserter::new();
    a.push_success(&U256::from(1_191_486u64 * 200_000_000));
    let p = ProviderBuilder::new().connect_mocked_client(a);
    assert!(
        operator_gas_short(&p, operator, &tx, 1_191_486)
            .await
            .is_none()
    );

    // The value the call carries counts too.
    let tx = TransactionRequest::default()
        .max_fee_per_gas(1)
        .value(U256::from(10u64));
    let a = Asserter::new();
    a.push_success(&U256::from(105u64));
    let p = ProviderBuilder::new().connect_mocked_client(a);
    assert_eq!(
        operator_gas_short(&p, operator, &tx, 100).await,
        Some((U256::from(105u64), U256::from(110u64)))
    );
}

#[tokio::test]
async fn an_unreadable_balance_leaves_the_answer_to_the_node() {
    let tx = TransactionRequest::default().gas_price(1);
    let a = Asserter::new();
    a.push_failure_msg("unreachable");
    let p = ProviderBuilder::new().connect_mocked_client(a);
    assert!(
        operator_gas_short(&p, Address::ZERO, &tx, 21_000)
            .await
            .is_none()
    );
}

#[test]
fn a_short_wallet_reads_as_not_yet_in_plain_words() {
    let next = ExecuteBlocker::OperatorGasShort.next();
    let gate = crate::writes::in_words::gate(true, Some(false), Some(next));
    assert_eq!(gate, crate::writes::in_words::Gate::GasShort);
    let e = Error::OperatorGasShort {
        chain: "hyperevm".into(),
        have_wei: "1".into(),
        need_wei: "2".into(),
    };
    assert_eq!(
        e.to_string(),
        "Your agent's wallet doesn't have enough HYPE on HyperEVM to pay for this action, so \
         nothing was sent. Top it up, then try again."
    );
}

#[test]
fn a_send_refused_for_gas_is_recorded_not_alarmed() {
    use crate::reliability::{disposition_for, reason_code, status};
    assert_eq!(
        disposition_for(
            status::NEVER_BROADCAST,
            Some(reason_code::OPERATOR_GAS_SHORT),
            Some("top up the agent wallet's gas, then simulate again"),
        ),
        "inform"
    );
    // Any other never-broadcast row still asks for a human.
    assert_eq!(
        disposition_for(status::NEVER_BROADCAST, Some("nonce_probe"), None),
        "notify"
    );
}

/// The main send path signs for the Safe's configured network, whatever the connection is: the
/// chain id is on the request before the wallet sees it, and no node is asked for it.
#[tokio::test]
async fn the_send_is_signed_for_the_safes_own_network() {
    use alloy::network::TransactionBuilder as _;
    for (chain, id) in [
        ("base", 8453u64),
        ("mainnet", 1),
        ("ethereum", 1),
        ("hyperevm", 999),
    ] {
        let tx = pin_chain_id(TransactionRequest::default(), chain, ExecTarget::Mainnet);
        assert_eq!(tx.chain_id, Some(id), "{chain}");
        // A practice run goes to a test copy, whose id is its own.
        let practice = pin_chain_id(TransactionRequest::default(), chain, ExecTarget::Dev);
        assert_eq!(practice.chain_id, None, "{chain}");
    }
    // A network Orbit has no id for is left as it was.
    assert_eq!(
        pin_chain_id(
            TransactionRequest::default(),
            "not-a-network",
            ExecTarget::Mainnet
        )
        .chain_id,
        None
    );

    // A provider whose node answers nothing still fills the request for Base: an empty asserter
    // fails any request, so the id cannot have come from the connection.
    let provider = ProviderBuilder::new().connect_mocked_client(Asserter::new());
    let request = pin_chain_id(
        TransactionRequest::default()
            .with_from(Address::repeat_byte(0x11))
            .with_kind(TxKind::Call(Address::repeat_byte(0x22)))
            .with_nonce(7)
            .with_gas_limit(100_000)
            .with_max_fee_per_gas(2_000_000_000)
            .with_max_priority_fee_per_gas(1_000_000),
        "base",
        ExecTarget::Mainnet,
    );
    let filled = provider.fill(request).await.expect("filled without a node");
    assert_eq!(filled.as_builder().expect("unsigned").chain_id, Some(8453));
    // Non-vacuity: with no id on the request, the filler has to ask the node, and fails here.
    let unpinned = TransactionRequest::default()
        .with_from(Address::repeat_byte(0x11))
        .with_kind(TxKind::Call(Address::repeat_byte(0x22)))
        .with_nonce(7)
        .with_gas_limit(100_000)
        .with_max_fee_per_gas(2_000_000_000)
        .with_max_priority_fee_per_gas(1_000_000);
    assert!(provider.fill(unpinned).await.is_err());
}
