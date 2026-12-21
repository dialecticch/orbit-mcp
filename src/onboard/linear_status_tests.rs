//! The chat rail's step and Safe links follow the Safe the status is about and that Safe's own
//! stages, never the first sitting's chain or the quick-setup receipts alone.

use super::*;
use alloy::primitives::Address;

const SAFE: &str = "0x1111111111111111111111111111111111111111";

fn safe() -> Address {
    SAFE.parse().unwrap()
}

/// A Safe whose setup is finished on `chain`, as a configured Safe not deployed by this computer's
/// quick setup looks: no receipts for the steps before the owner batch, the batch executed.
fn finished(chain: &str) -> LinearFacts {
    let mut f = LinearFacts::blank_chat();
    f.operator_keystore = true;
    f.batch_executed = true;
    f.guardian_funded = true;
    f.watchdog_prepared = true;
    f.safe_funded = true;
    f.chain = chain.into();
    f.safe = Some(safe());
    f
}

/// The same Safe one step earlier: the owner batch is proposed, not executed.
fn awaiting_owner(chain: &str) -> LinearFacts {
    let mut f = LinearFacts::blank_chat();
    for done in [
        &mut f.operator_keystore,
        &mut f.rpc_profile,
        &mut f.collect_inputs,
        &mut f.module_deployed,
        &mut f.ownership_transferred,
        &mut f.corridor_packages_installed,
        &mut f.corridor_composed,
        &mut f.batch_proposed,
    ] {
        *done = true;
    }
    f.proposer = ProposerReadiness::Registered;
    f.chain = chain.into();
    f.safe = Some(safe());
    f
}

const WORKSPACE: [(&str, &str, &str); 3] = [
    ("base-safe", "base", "base"),
    ("mainnet-safe", "mainnet", "eth"),
    ("hyperevm-safe", "hyperevm", "hyper-evm"),
];

#[test]
fn a_finished_safe_on_every_chain_has_no_owner_step() {
    for (name, chain, _) in WORKSPACE {
        let n = chat_next(&finished(chain));
        assert_eq!(n.step, RailStep::FreeComplete, "{name}");
        assert_ne!(owner_line(n.step), owner_line(RailStep::OwnerExecute));
        assert!(!n.next.contains("app.safe.global"), "{name}: {}", n.next);

        let mut body = serde_json::json!({});
        assert!(apply_chat_rail(&mut body, &finished(chain)));
        assert_eq!(body["current_stage_id"], "free_complete", "{name}");
        assert_eq!(body["current"], "free_complete", "{name}");
        assert_ne!(body["summary"], "Next: you approve the setup.", "{name}");
    }
}

#[test]
fn an_executed_batch_skips_steps_this_computer_has_no_receipt_for() {
    // A Safe whose quick-setup receipts stop at the handover (the queue service could not be read)
    // but whose permissions are live is not sent back to "you approve the setup".
    let mut f = awaiting_owner("base");
    f.batch_executed = true;
    f.rpc_profile = false;
    f.collect_inputs = false;
    f.corridor_composed = false;
    f.batch_proposed = false;
    f.proposer = ProposerReadiness::Unknown("the queue service did not answer".into());
    let n = chat_next(&f);
    assert_eq!(n.step, RailStep::FundGuardian, "{}", n.next);
    f.guardian_funded = true;
    f.watchdog_prepared = true;
    assert_eq!(chat_next(&f).step, RailStep::AhaDeposit);
}

#[test]
fn an_executed_add_chain_batch_ends_on_that_chain() {
    let mut f = finished("hyperevm");
    f.add_chain_from = Some("base".into());
    f.rpc_profile = false;
    let n = chat_next(&f);
    assert_eq!(n.step, RailStep::FreeComplete);
    assert_eq!(n.next, add_chain_done_next("hyperevm"));
}

#[test]
fn the_owner_step_links_each_safe_on_its_own_chain() {
    for (name, chain, prefix) in WORKSPACE {
        let n = chat_next(&awaiting_owner(chain));
        assert_eq!(n.step, RailStep::OwnerExecute, "{name}");
        let target = format!("safe={prefix}:{SAFE}");
        // One link: the route in use.
        assert_eq!(n.next.matches(&target).count(), 1, "{name}: {}", n.next);
        for other in WORKSPACE.iter().filter(|(_, c, _)| *c != chain) {
            assert!(
                !n.next.contains(&format!("safe={}:", other.2)),
                "{name} links another chain: {}",
                n.next
            );
        }
    }
}

#[test]
fn the_rail_follows_the_safe_the_status_names() {
    // No chain asked for: the named Safe's chain, never the first sitting's.
    assert_eq!(
        rail_focus(None, None, Some(("mainnet-safe", "mainnet"))),
        (Some("mainnet".into()), Some("mainnet-safe".into()))
    );
    assert_eq!(
        rail_focus(
            None,
            Some("hyperevm-safe"),
            Some(("hyperevm-safe", "hyperevm"))
        ),
        (Some("hyperevm".into()), Some("hyperevm-safe".into()))
    );
    // An explicit chain is add-a-chain and is kept as asked.
    assert_eq!(
        rail_focus(
            Some("hyperevm"),
            Some("base-safe"),
            Some(("base-safe", "base"))
        ),
        (Some("hyperevm".into()), Some("base-safe".into()))
    );
    // Before any Safe exists nothing changes.
    assert_eq!(rail_focus(None, None, None), (None, None));
}

#[test]
fn only_a_done_batch_stage_counts_as_executed() {
    let stage = |state: &str| {
        serde_json::json!({"stages": [
            {"stage": "feed_live", "state": "active"},
            {"stage": "batch_executed", "state": state},
        ]})
    };
    assert!(stages_report_batch_executed(&stage("done")));
    for state in ["pending", "active", "unknown", "blocked"] {
        assert!(!stages_report_batch_executed(&stage(state)), "{state}");
    }
    assert!(!stages_report_batch_executed(&serde_json::json!({})));
}

/// A finished Safe whose protection isn't confirmed is sent to the agent's
/// step, and nothing in it asks the owner to approve anything.
#[test]
fn turning_on_protection_never_asks_the_owner_to_approve() {
    let mut f = finished("mainnet");
    f.watchdog_prepared = false;
    let n = chat_next(&f);
    assert_eq!(n.step, RailStep::PrepareWatchdog);
    for text in [owner_line(n.step), n.next.as_str()] {
        let lower = text.to_ascii_lowercase();
        assert!(!lower.contains("approv"), "{text}");
        assert!(!lower.contains("owner"), "{text}");
        assert!(!lower.contains("sign"), "{text}");
    }
}
