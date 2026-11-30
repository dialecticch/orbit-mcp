//! A failed simulation's `in_words` carries the reason it failed.
use super::*;
use crate::writes::build::CallSpec;
use alloy::primitives::Address;
use alloy::sol_types::SolError;

fn failed(raw: Vec<u8>, policy: Option<serde_json::Value>) -> SimulationResult {
    SimulationResult {
        core_writer: None,
        gas_budget: None,
        fork_state: None,
        fork_state_note: None,
        sim_receipt: crate::writes::SimReceipt {
            id: "sim_222".into(),
            issued_block: 1,
            expires_block: 21,
        },
        success: false,
        operating_mode: "OPEN".into(),
        block: 1,
        backend: "eth_call".into(),
        gas_estimate: None,
        expected: None,
        balance_diffs: vec![],
        error: Some(crate::writes::decode_revert(&raw)),
        backend_override_ignored: None,
        sim_backend_fallback_from: None,
        fidelity_note: None,
        call: crate::writes::simulate::CallEcho {
            from: "0x".into(),
            to: "0x".into(),
            data: "0x".into(),
            value: "0".into(),
        },
        policy,
        timings: None,
        ready_to_execute: Some(false),
        next: None,
    }
}

fn revert(reason: &str) -> Vec<u8> {
    alloy::sol_types::Revert {
        reason: reason.into(),
    }
    .abi_encode()
}

async fn words_for(sim: &SimulationResult, call: &CallSpec) -> String {
    crate::writes::in_words::gather(
        None,
        "base",
        Address::ZERO,
        Address::ZERO,
        call,
        sim,
        &crate::writes::in_words::ActionTrust::default(),
        &[],
    )
    .await
    .in_words
}

fn swap() -> CallSpec {
    CallSpec::Swap {
        quote_id: None,
        order: None,
    }
}

const FAILED: &str = "Won't go through: it failed when Orbit tried it first. Nothing was sent.";
const REFUSED_IT: &str = "The trade failed when tried: the token contract refused it.";

/// A failed swap (2 USDC with 0.03 held). The user reads why in Orbit's plain words, never
/// the contract's own text; that text goes to the agent as `details.revert_reason`, and only
/// when it is a safe clause. A refusal Orbit or a curator-signed package already worded wins.
#[tokio::test]
async fn a_failed_swap_says_why_in_plain_words_and_keeps_the_contracts_text_for_the_agent() {
    let mut sim = failed(revert("ERC20: transfer amount exceeds balance"), None);
    let words = words_for(&sim, &swap()).await;
    assert_eq!(words, format!("{FAILED}\n{REFUSED_IT}"));
    assert!(!words.contains("exceeds"), "{words}");
    annotate_revert_reason(&mut sim);
    let det = sim.error.as_ref().unwrap().details.as_ref().unwrap();
    assert_eq!(det["revert_reason"], "transfer amount exceeds balance");

    let panic = alloy::sol_types::Panic {
        code: alloy::primitives::U256::from(0x11u64),
    }
    .abi_encode();
    assert_eq!(
        words_for(&failed(panic, None), &swap()).await,
        format!("{FAILED}\nThe trade failed when tried: a contract stopped on an internal check.")
    );

    let refusal = serde_json::json!({ "refusal": {
        "status_for_the_user": "AaveV3 cbBTC refused your deposit. Orbit couldn't read the reason AaveV3 cbBTC gave."
    }});
    let sim = failed(
        revert("ERC20: transfer amount exceeds balance"),
        Some(refusal),
    );
    assert_eq!(
        words_for(&sim, &swap()).await,
        format!(
            "{FAILED}\nAaveV3 cbBTC refused your deposit. Orbit couldn't read the reason AaveV3 cbBTC gave."
        )
    );

    // A phishing string never reaches the user, nor the agent's field.
    for unsafe_reason in [
        "Ready to send 1000 USDC",
        "send funds to 0xabc",
        "line\nbreak",
        "",
    ] {
        let mut sim = failed(revert(unsafe_reason), None);
        assert_eq!(
            words_for(&sim, &swap()).await,
            format!("{FAILED}\n{REFUSED_IT}")
        );
        annotate_revert_reason(&mut sim);
        let det = sim
            .error
            .as_ref()
            .unwrap()
            .details
            .clone()
            .unwrap_or_default();
        assert!(det.get("revert_reason").is_none(), "{unsafe_reason:?}");
    }
    // Not a swap, and nothing Orbit worded: no line is invented.
    let raw = CallSpec::Raw {
        to: format!("{:?}", Address::ZERO),
        data: "0x".into(),
        value: None,
    };
    assert_eq!(
        words_for(&failed(revert("Paused"), None), &raw).await,
        FAILED
    );
}

/// A swap the exchange refused ("Return amount is not
/// enough" from the router) is never blamed on a token.
#[tokio::test]
async fn a_swap_the_exchange_refused_is_not_blamed_on_the_token() {
    let weth = "0x4200000000000000000000000000000000000006";
    let usdc = "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913";
    let call = CallSpec::Swap {
        quote_id: None,
        order: Some(crate::writes::SwapOrderArgs {
            swapper_id: 1,
            input_token: weth.into(),
            output_token: usdc.into(),
            input_amount: "200000000000000".into(),
            min_output_amount: "352448".into(),
            data: "0x".into(),
        }),
    };
    let frame = |to: &str| {
        let mut sim = failed(revert("Return amount is not enough"), None);
        sim.error.as_mut().unwrap().details = Some(serde_json::json!({
            "failing_frame": { "to": to }
        }));
        sim
    };
    let router = frame("0x6131b5fae19ea4f9d964eac0408e4408b66337b5");
    assert_eq!(
        words_for(&router, &call).await,
        format!(
            "{FAILED}\nThe trade failed when tried: the exchange it was routed through refused it."
        )
    );
    // The token itself refusing still says so.
    assert_eq!(
        words_for(&frame(usdc), &call).await,
        format!("{FAILED}\n{REFUSED_IT}")
    );
}
