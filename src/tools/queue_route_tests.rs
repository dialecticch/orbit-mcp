//! Safe app queue by default, the file as the fallback.
use super::*;
use crate::onboard::setup_plan::{
    ProposalTransport, SetupPlanInput, default_for_chain, default_transport,
};
use alloy::primitives::address;

const SAFE: Address = address!("9000000000000000000000000000000000000012");

// --- (1) default selection -------------------------------------------------

#[test]
fn the_queue_is_the_default_wherever_the_service_is_verified() {
    for chain in ["base", "mainnet", "hyperevm"] {
        assert!(
            crate::kit_chain::network_by_key(chain)
                .unwrap()
                .tx_service_slug
                .is_some()
        );
        assert_eq!(
            default_transport(chain),
            ProposalTransport::SafeService,
            "{chain}"
        );
    }
    assert_eq!(
        default_transport("no-such-chain"),
        ProposalTransport::OwnerExport
    );
    // Every network Orbit knows follows its verified service, both ways.
    for capability in crate::kit_chain::network_capabilities() {
        let key = capability["chain"].as_str().unwrap();
        let verified = crate::kit_chain::network_by_key(key)
            .unwrap()
            .tx_service_slug
            .is_some();
        assert_eq!(
            default_transport(key) == ProposalTransport::SafeService,
            verified,
            "{key}"
        );
    }
}

#[test]
fn the_working_kit_default_plan_uses_the_queue() {
    for chain in ["base", "mainnet"] {
        assert_eq!(
            default_for_chain(chain).unwrap().proposal_transport,
            ProposalTransport::SafeService
        );
    }
    assert!(
        default_for_chain("hyperevm").is_none(),
        "packages stay explicit"
    );
}

#[test]
fn an_omitted_route_takes_the_chains_default_and_an_explicit_one_is_kept() {
    let omitted: SetupPlanInput =
        serde_json::from_str(r#"{"package_ids":["dialectic/starter-kit"]}"#).unwrap();
    assert_eq!(
        omitted.for_chain("hyperevm").proposal_transport,
        ProposalTransport::SafeService
    );
    let explicit: SetupPlanInput = serde_json::from_str(
        r#"{"package_ids":["dialectic/starter-kit"],"proposal_transport":"owner_export"}"#,
    )
    .unwrap();
    assert_eq!(
        explicit.for_chain("hyperevm").proposal_transport,
        ProposalTransport::OwnerExport
    );
    assert!(
        serde_json::from_str::<SetupPlanInput>(r#"{"package_ids":[],"extra":1}"#).is_err(),
        "unknown fields are still refused"
    );
}

// --- (4) the queue link ----------------------------------------------------

#[test]
fn after_proposing_next_names_the_exact_queue_link_per_chain() {
    let checksummed = SAFE.to_checksum(None);
    for (chain, prefix) in [("hyperevm", "hyper-evm"), ("base", "base")] {
        let queue = crate::kit_chain::safe_queue_url(chain, SAFE).unwrap();
        assert_eq!(
            queue,
            format!("https://app.safe.global/transactions/queue?safe={prefix}:{checksummed}")
        );
        let next = queue_next(Some(&queue));
        assert!(next.contains(&queue), "{next}");
        assert!(next.contains("Safe app queue"), "{next}");
        assert_eq!(queue_action(Some(&queue))["url"], queue.as_str());
    }
    let none = queue_next(None);
    assert!(none.contains("app.safe.global"), "{none}");
}

#[test]
fn the_file_fallback_opens_the_transaction_builder_with_todays_prefix() {
    let action = export_action(Some("hyperevm"), SAFE);
    let url = action["url"].as_str().unwrap();
    assert!(url.contains("safe=hyper-evm:"), "{url}");
    assert!(url.contains("tx-builder"), "{url}");
    assert!(export_action(Some("no-such-chain"), SAFE)["url"].is_null());
}

// --- (2) registration folded into the setup-batch stop ----------------------

#[test]
fn a_missing_proposer_at_the_batch_stop_shows_the_approval_instead_of_a_new_stop() {
    let corridor = json!({"batch": {"ok": true, "result": {"reason_code": "proposer_missing",
        "outcome": "refused"}}});
    assert!(needs_proposer_approval(&corridor));
    assert!(!needs_proposer_approval(&json!({"batch": null})));
    let approval = json!({"signing_link": "https://example.invalid/sign#v=1&kind=delegate",
        "presentation_id": "p1"});
    let next = approval_next(&approval).unwrap();
    assert!(next.contains("submit_proposer_signature"), "{next}");
    assert!(next.contains("proposer_approval.tell_the_user"), "{next}");
    assert!(next.contains("Safe app queue"), "{next}");
    assert!(
        approval_next(&json!({"error": "x"})).is_none(),
        "no link: the run keeps its own next, which hands over the file"
    );
}

/// A direct `propose_onboarding_batch` that answers
/// `proposer_missing` carries the owner's one proposal-key approval (its
/// signing link) and a `next` that names it, as the run does; the file stays
/// in the answer but is no longer the next step. Other answers are untouched.
#[test]
fn a_direct_proposal_missing_its_proposer_carries_the_signing_link() {
    let approval = json!({"signing_link": "https://example.invalid/sign#v=1&kind=delegate",
        "presentation_id": "p1", "tell_the_user": "Open this link"});
    let refused = json!({"outcome": "refused", "reason_code": "proposer_missing",
        "export_allowed": true, "tx_builder_json": {"x": 1},
        "settings": {"heading": "Settings you approve"}, "next": EXPORT_NEXT});
    let v = with_proposer_approval(refused, approval.clone());
    assert_eq!(v["proposer_approval"], approval);
    let next = v["next"].as_str().unwrap();
    assert!(next.starts_with(SETTINGS_FIRST), "settings first: {next}");
    assert!(next.contains("proposer_approval.tell_the_user"), "{next}");
    assert!(next.contains("submit_proposer_signature"), "{next}");
    assert!(!next.contains("cast") && !next.contains("digest"), "{next}");
    // Anything else, or no link to show: the answer as it was.
    let proposed = json!({"outcome": "proposed", "reason_code": "proposed", "next": "q"});
    assert_eq!(with_proposer_approval(proposed.clone(), approval), proposed);
    let missing = json!({"reason_code": "proposer_missing", "next": EXPORT_NEXT});
    assert_eq!(
        with_proposer_approval(missing.clone(), json!({"error": "x"})),
        missing
    );
}

#[test]
fn a_proposed_run_hands_over_the_queue_link() {
    let queue = crate::kit_chain::safe_queue_url("base", SAFE).unwrap();
    let corridor = json!({"batch": {"ok": true, "result": {"outcome": "proposed",
        "primary_action": queue_action(Some(&queue)), "next": queue_next(Some(&queue))}}});
    let (action, next) = proposed_handoff(&corridor).unwrap();
    assert_eq!(action["url"], queue.as_str());
    assert!(next.contains(&queue));
    assert!(proposed_handoff(&json!({"batch": {"result": {"outcome": "wait"}}})).is_none());
}

// --- (3) fallback wording ---------------------------------------------------

#[test]
fn every_fallback_is_plain_and_hands_over_the_file() {
    for refused in [true, false] {
        let s = fallback_summary(refused);
        assert!(s.contains("file"), "{s}");
        assert!(s.contains("Nothing was queued"), "{s}");
        for word in [
            "0x",
            "delegate",
            "nonce",
            "hash",
            "tx-service",
            "co-owner",
            "_",
        ] {
            assert!(!s.contains(word), "{word}: {s}");
        }
    }
    assert!(EXPORT_NEXT.contains("primary_action (its url)"));
    assert!(EXPORT_NEXT.contains("tx_builder_json"));
}

#[test]
fn the_owner_wait_sentence_says_propose_only() {
    let s = crate::onboard::proposer::OWNER_ADDS_PROPOSER_ON;
    assert!(s.contains("can never sign, approve or execute"), "{s}");
    assert!(!s.contains('_'), "{s}");
}

// --- the swap-fee line ------------------------------------------------------

/// The answer that first hands over a setup approval carries the line and tells the agent to
/// say it; later answers for the same Safe don't, and another Safe gets its own.
#[test]
fn the_swap_fee_line_is_handed_over_once_per_safe() {
    let dir = tempfile::tempdir().unwrap();
    let first = swap_fee_line_once(dir.path(), 8453, SAFE);
    assert_eq!(first, json!(SWAP_FEE_LINE));
    assert_eq!(
        SWAP_FEE_LINE,
        "Swaps may pay a fee, depending on your Orbit plan. I show you the fee before each swap."
    );
    assert!(!SWAP_FEE_LINE.chars().any(|c| c.is_ascii_digit()));
    assert!(!SWAP_FEE_FIRST.chars().any(|c| c.is_ascii_digit()));
    let next = with_swap_fee("Paste the link.".into(), &first);
    assert!(next.starts_with(SWAP_FEE_FIRST) && next.ends_with("Paste the link."));
    assert!(next.contains("swap_fee_line"));

    let again = swap_fee_line_once(dir.path(), 8453, SAFE);
    assert!(again.is_null());
    assert_eq!(
        with_swap_fee("Paste the link.".into(), &again),
        "Paste the link."
    );
    // The same wallet address on another network, and another wallet, are new setups.
    assert_eq!(
        swap_fee_line_once(dir.path(), 999, SAFE),
        json!(SWAP_FEE_LINE)
    );
    let other = address!("9000000000000000000000000000000000000013");
    assert_eq!(
        swap_fee_line_once(dir.path(), 8453, other),
        json!(SWAP_FEE_LINE)
    );

    // run_quick_setup carries it beside the settings, at the stop that hands over the approval.
    let src = include_str!("write_tools.rs");
    assert!(src.contains("\"swap_fee_line\": swap_fee_line,"));
    assert!(src.contains("super::queue_route::with_swap_fee(next, &swap_fee_line)"));
    assert!(src.contains("super::queue_route::swap_fee_line_once("));
}
