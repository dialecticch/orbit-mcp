//! Readable evidence saved with the exact approved batch, never rebuilt on recovery.
use crate::{compose::CaliberPosition, owner_tx::OwnerCall};
use alloy::primitives::Address;

/// The packages the setup review names: every installed package this batch grants, plus
/// any package the chain requires, in install order. `required` marks the ones the chain
/// asks for.
pub fn review_packages(
    installed: &[crate::packages::registry::InstalledPackage],
    granted: &[crate::packages::registry::InstalledPackage],
    required: &[String],
) -> Vec<serde_json::Value> {
    installed
        .iter()
        .filter(|package| {
            required.contains(&package.package_id)
                || granted.iter().any(|g| g.package_id == package.package_id)
        })
        .map(|package| {
            serde_json::json!({
                "id": package.package_id,
                "name": package.manifest.metadata.name,
                "version": package.version,
                "required": required.contains(&package.package_id),
            })
        })
        .collect()
}

/// Why a setup batch was not test-run: a typed code, plain words for what to do, the
/// agent's next step, and `retry` (whether checking again can help). `None` when the
/// simulation ran. Only infrastructure reasons (via [`crate::fork_diagnosis::classify`])
/// say "check again".
pub fn sim_unverified(sim: &str) -> Option<serde_json::Value> {
    use crate::fork_diagnosis::{ForkCause, classify};
    if !sim.starts_with("NOT verified") {
        return None;
    }
    let (code, owner_words, next, retry) = if sim.contains("READ-ONLY build") {
        (
            "readonly_build",
            "This Orbit can't test-run transactions. You can still approve this setup.",
            "The read-only build has no simulator; checking again will not help. Install the read-write build to test-run setups.",
            false,
        )
    } else if sim.contains("postconditions are missing or unverified") {
        (
            "setup_checks_failed",
            "Orbit test-ran this setup, but the result didn't pass its own checks. Don't approve it; ask your agent to prepare it again.",
            "The exact calls executed but the setup's checks did not pass; do not ask the owner to approve this batch. Review the check results and prepare the setup again; retrying the same simulation will not help.",
            false,
        )
    } else if sim.contains("Safe nonce changed during simulation") {
        (
            "nonce_moved",
            "Something else was approved in your Safe while Orbit checked this. Look in your Safe app before approving.",
            "The Safe's nonce moved during the simulation: check exact execution with get_reviewed_batch_status and the Safe app; keep the original review. Retrying the simulation is not the next step.",
            false,
        )
    } else if sim.contains("dev execution") {
        (
            "fork_has_practice_state",
            "Orbit's test copy of this network holds practice changes. Restart Orbit, then check again.",
            "The warm fork took dev (practice) executions and is frozen; restart the MCP server for a clean fork, then retry simulate_reviewed_setup.",
            false,
        )
    } else if sim.contains("dev endpoint") {
        (
            "dev_connection",
            "This Orbit is connected to a test copy of this network, so it can't test-run the live transaction here.",
            "dev_rpc_urls is set for this chain, so live-chain simulations are refused. Remove it for live operation, then retry simulate_reviewed_setup.",
            false,
        )
    } else if sim.contains("did not answer") || sim.contains("did not give a usable answer") {
        (
            "network_unreachable",
            "Orbit couldn't reach this network just now. Check again in a few minutes.",
            "The chain's RPC did not answer. Check the RPC for this chain, then retry simulate_reviewed_setup.",
            true,
        )
    } else {
        let found = !(sim.contains("Base Anvil") || sim.contains("anvil not found"));
        match classify(sim, found) {
            ForkCause::SimulatorMissing => (
                "simulator_missing",
                "Orbit on this computer can't test-run transactions on this network yet. Update Orbit, then check again.",
                "This Orbit has no simulator for this chain (Base needs the bundled orbit-base-anvil; a source build lacks it). Install or update Orbit from a release, or set [fork] base_anvil_path, then retry simulate_reviewed_setup with simulation_retry.arguments. Retrying without that will not help.",
                false,
            ),
            ForkCause::RateLimited => (
                "rate_limited",
                "This network's connection is busy right now. Check again in a few minutes.",
                "The chain's RPC refused the simulator's reads with a rate limit. Retry simulate_reviewed_setup in a few minutes; a private or paid RPC for this chain avoids this.",
                true,
            ),
            ForkCause::TimedOut => (
                "simulation_slow",
                "The test run took too long, usually because the network connection is busy. Check again in a few minutes.",
                "The fork did not start or finish in time, usually a slow or rate-limited RPC. Retry simulate_reviewed_setup in a few minutes; a faster RPC for this chain helps.",
                true,
            ),
            ForkCause::EndpointRefused => (
                "network_unreachable",
                "Orbit couldn't reach this network just now. Check again in a few minutes.",
                "The chain's RPC did not serve the starting state. Check the RPC for this chain, then retry simulate_reviewed_setup.",
                true,
            ),
            ForkCause::Other => (
                "simulation_unavailable",
                "Check again in a few minutes.",
                "The simulation could not run; the reason is in sim. Retry simulate_reviewed_setup with simulation_retry.arguments.",
                true,
            ),
        }
    };
    Some(
        serde_json::json!({"code": code, "owner_words": owner_words, "next": next, "retry": retry}),
    )
}

pub fn effects(
    calls: &[OwnerCall],
    packages: Vec<serde_json::Value>,
    permissions: Option<Vec<CaliberPosition>>,
    operator: Option<Address>,
    guardian: Option<Address>,
    module: Address,
) -> serde_json::Value {
    let calls: Vec<_> = calls
        .iter()
        .map(|call| {
            let mut value =
                serde_json::to_value(call).expect("OwnerCall serialization is infallible");
            if call.sig == "setMaxBridgeLossBps(uint16,uint256)"
                && let Some(protocol) = call
                    .args
                    .first()
                    .and_then(|arg| arg.parse::<u16>().ok())
                    .and_then(crate::bridges::BridgeKind::from_id)
            {
                value["protocol"] = serde_json::json!(protocol.protocol());
            }
            value
        })
        .collect();
    serde_json::json!({"calls": calls, "packages": packages, "permissions": permissions,
        "operator": operator, "guardian": guardian, "module": module})
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A setup batch that could not be test-run says why, in a typed code, with plain words
    /// for what to do. On Base the usual cause is a missing Base simulator, which no retry fixes.
    #[test]
    fn an_untested_batch_says_what_to_do() {
        let base = "NOT verified (simulation unavailable: fork endpoint: fork backend error on base during binary-resolution: Base simulation requires Base Anvil with native B20 support. Install …) — the batch was not proven executable";
        let cases = [
            (base, "simulator_missing"),
            (
                "NOT verified (simulation unavailable: fork endpoint: the simulation for `base` did not start within 30 s, so nothing was simulated)",
                "simulation_slow",
            ),
            (
                "NOT verified (simulation infra failure: the simulation did not finish within 30 s)",
                "simulation_slow",
            ),
            (
                "NOT verified (simulation unavailable: fork endpoint: the network for `base` did not answer, so nothing was simulated)",
                "network_unreachable",
            ),
            (
                "NOT verified (simulation unavailable: Orbit can't confirm this action's facts: the connection Orbit uses for this network did not give a usable answer for the module's permissions root; try again shortly)",
                "network_unreachable",
            ),
            (
                "NOT verified (simulation unavailable: refusing to run a MAINNET-targeted simulation on chain `base`'s warm fork: it has taken 2 dev execution(s), so …)",
                "fork_has_practice_state",
            ),
            (
                "NOT verified (simulation unavailable: refusing to run a MAINNET-targeted simulation on chain `base`'s dev endpoint: …)",
                "dev_connection",
            ),
            (
                "NOT verified (simulation infra failure: eth_sendTransaction: boom)",
                "simulation_unavailable",
            ),
        ];
        for (sim, code) in cases {
            let v = sim_unverified(sim).unwrap_or_else(|| panic!("{sim}"));
            assert_eq!(v["code"], code, "{sim}");
            assert!(v["retry"].is_boolean(), "{v}");
            let words = v["owner_words"].as_str().unwrap();
            for banned in ["anvil", "fork", "RPC", "_", "simulat"] {
                assert!(!words.contains(banned), "{banned} in owner words: {words}");
            }
            assert!(v["next"].as_str().is_some_and(|n| !n.is_empty()));
        }
        assert!(sim_unverified("verified: 12 calls executed").is_none());
    }

    /// Only infrastructure reasons offer "check again"; failed checks, a moved nonce and the
    /// read-only build each have their own words and no retry.
    #[test]
    fn only_infrastructure_reasons_offer_check_again() {
        let no_retry = [
            (
                "NOT verified (The exact calls executed, but current setup postconditions are missing or unverified. Review the check results.)",
                "setup_checks_failed",
            ),
            (
                "NOT verified (Safe nonce changed during simulation. Check exact execution; keep the original review.)",
                "nonce_moved",
            ),
            (crate::owner_tx::NOT_SIMULATED_READONLY, "readonly_build"),
        ];
        for (sim, code) in no_retry {
            let v = sim_unverified(sim).unwrap();
            assert_eq!(v["code"], code, "{sim}");
            assert_eq!(v["retry"], false, "{sim}");
            let words = v["owner_words"].as_str().unwrap();
            assert!(!words.contains("Check again"), "{words}");
            assert!(!words.contains('_'), "{words}");
        }
        let v = sim_unverified("NOT verified (simulation unavailable: HTTP 429 Too Many Requests)")
            .unwrap();
        assert_eq!(v["code"], "rate_limited");
        assert_eq!(v["retry"], true);
        let v = sim_unverified(
            "NOT verified (Source block changed during simulation. Retry the original review.)",
        )
        .unwrap();
        assert_eq!(v["retry"], true, "{v}");
    }

    /// The setup review names every selected package the batch grants, not only the chain's
    /// required ones; `required` marks which the chain asks for.
    #[test]
    fn the_review_lists_every_selected_package_in_install_order() {
        use crate::packages::{test_support::*, verify_manifest};
        let one = |id: &str| {
            let mut v = demo_manifest(id, Some("http://127.0.0.1:1"));
            sign_manifest(&mut v, VECTORS_KEY);
            crate::packages::registry::InstalledPackage {
                package_id: id.into(),
                version: "1.0.0".into(),
                installed_at_unix: 0,
                api_key: None,
                manifest: verify_manifest(&v).unwrap(),
                content_hash: None,
                signed_manifest: None,
            }
        };
        let installed = vec![
            one("dialectic/starter-kit"),
            one("dialectic/gas-top-up"),
            one("dialectic/not-selected"),
            one("dialectic/basic-ops-subscribe"),
        ];
        let granted = vec![
            installed[0].clone(),
            installed[1].clone(),
            installed[3].clone(),
        ];
        let required = vec![
            "dialectic/starter-kit".to_string(),
            "dialectic/basic-ops-subscribe".to_string(),
        ];
        let listed = review_packages(&installed, &granted, &required);
        let ids: Vec<_> = listed.iter().map(|p| p["id"].as_str().unwrap()).collect();
        assert_eq!(
            ids,
            [
                "dialectic/starter-kit",
                "dialectic/gas-top-up",
                "dialectic/basic-ops-subscribe"
            ]
        );
        assert_eq!(listed[0]["required"], true);
        assert_eq!(listed[1]["required"], false);
        assert_eq!(listed[1]["version"], "1.0.0");
        assert!(listed[1]["name"].is_string());
    }

    #[test]
    fn actual_saved_review_effects_preserve_exact_calls_and_root_permissions() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../owner/web/src/console/fixtures/setup-review18.json"
        ))
        .unwrap();
        let calls: Vec<OwnerCall> =
            serde_json::from_value(fixture["source_calls"].clone()).unwrap();
        let permissions: Vec<CaliberPosition> =
            serde_json::from_value(fixture["source_permissions"].clone()).unwrap();
        let (batch, _) = crate::owner_tx::build_batch(
            "test",
            "test",
            8453,
            fixture["body"]["reviewed_batch"]["expected_safe"]
                .as_str()
                .unwrap()
                .parse()
                .unwrap(),
            0,
            &calls,
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(batch).unwrap()["transactions"],
            fixture["body"]["tx_builder_json"]["transactions"]
        );
        assert_eq!(calls.len(), 17);
        let result = effects(
            &calls,
            fixture["source_packages"].as_array().unwrap().clone(),
            Some(permissions),
            Some(calls[6].args[0].parse().unwrap()),
            Some(calls[7].args[0].parse().unwrap()),
            calls[0].args[0].parse().unwrap(),
        );
        // The page checks module calls against the module on record, so the saved review names it.
        assert_eq!(
            result["module"],
            serde_json::json!(calls[0].args[0].parse::<Address>().unwrap())
        );
        assert_eq!(result["permissions"], fixture["source_permissions"]);
        assert_eq!(result["packages"], fixture["source_packages"]);
        assert!(effects(&calls, vec![], None, None, None, Address::ZERO)["permissions"].is_null());
        if let Ok(path) = std::env::var("ORBIT_REVIEW_EFFECT_CAPTURE") {
            std::fs::write(path, serde_json::to_vec_pretty(&result).unwrap()).unwrap();
        }
    }
}
