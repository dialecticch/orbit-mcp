use super::*;
use crate::onboard::{
    linear::ProposerReadiness,
    quick_setup::{QuickSetupState, Receipt, Store},
};
use axum::{
    body::Bytes,
    extract::State,
    http::{Method, StatusCode, Uri},
    response::IntoResponse,
};

// The host override belongs to a child process, never this parallel test process.
#[tokio::test(flavor = "multi_thread")]
async fn native_chat_proposer_status_preserves_unknown_absent_registered_and_export() {
    for mode in [
        "export_missing_target",
        "export_zero_target",
        "export_missing_module",
        "export_adopted_other",
        "503",
        "429",
        "partial",
        "rpc_failure",
        "absent",
        "registered",
        "export",
        "export_unfinished",
        "export_unfinished_missing",
        "export_adopted",
        // The real Safe service answers keyless reads with 429 "Monthly quota exceeded"; the delegate read
        // degrades to the typed monthly_quota path. Owner export never asks the service.
        "quota",
    ] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                axum::Router::new()
                    .fallback(axum::routing::any(handler))
                    .with_state(mode),
            )
            .await
            .unwrap();
        });
        let output = tokio::task::spawn_blocking(move || {
            std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "tools::onboard_tools::proposer_tests::native_chat_proposer_probe",
                    "--ignored",
                    "--nocapture",
                ])
                .env("ORBIT_TX_SERVICE_URL", &origin)
                .env("ORBIT_TEST_PROPOSER_MODE", mode)
                .env_remove("ORBIT_SAFE_SERVICE_TOKEN_FILE")
                .env_remove("ORBIT_SAFE_SERVICE_ORIGIN")
                .output()
                .unwrap()
        })
        .await
        .unwrap();
        server.abort();
        assert!(
            output.status.success(),
            "{mode}: {} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

async fn handler(
    State(mode): State<&'static str>,
    method: Method,
    uri: Uri,
    bytes: Bytes,
) -> axum::response::Response {
    if method == Method::GET {
        if matches!(mode, "quota" | "export") {
            return (
                StatusCode::TOO_MANY_REQUESTS,
                "{\"detail\":\"Monthly quota exceeded\"}",
            )
                .into_response();
        }
        let code = match mode {
            "503" => StatusCode::SERVICE_UNAVAILABLE,
            "429" => StatusCode::TOO_MANY_REQUESTS,
            _ => StatusCode::OK,
        };
        let safe = Address::repeat_byte(1);
        let operator = Address::repeat_byte(2);
        let owner = Address::repeat_byte(3);
        let rows = if mode == "registered" {
            serde_json::json!([{"safe":safe,"delegate":operator,"delegator":owner,"label":"fixture"}])
        } else {
            serde_json::json!([])
        };
        let count = if mode == "partial" || mode == "registered" {
            1
        } else {
            0
        };
        return (
            code,
            axum::Json(
                serde_json::json!({"count":count,"next":null,"previous":null,"results":rows}),
            ),
        )
            .into_response();
    }
    let rpc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let name = rpc["method"].as_str().unwrap();
    assert!(
        !name.contains("send") && !name.contains("sign"),
        "unexpected mutation {name}"
    );
    let result = match name {
        "eth_chainId" => if uri.path().contains("base") { "0x2105".into() } else { "0x1".into() },
        "eth_getCode" => "0x01".into(),
        "eth_call" if mode == "rpc_failure" => return axum::Json(serde_json::json!({"jsonrpc":"2.0","id":rpc["id"],"error":{"code":-32000,"message":"fixture read failure"}})).into_response(),
        "eth_call" => {
            let input = rpc["params"][0]["input"].as_str().or_else(|| rpc["params"][0]["data"].as_str()).unwrap_or("");
            if input.starts_with("0xa0e67e2b") {
                format!("0x{:064x}{:064x}{:0>64}", 32, 1, alloy::hex::encode(Address::repeat_byte(3)))
            } else { format!("0x{:064x}", 0) }
        },
        _ => "0x0".into(),
    };
    axum::Json(serde_json::json!({"jsonrpc":"2.0","id":rpc["id"],"result":result})).into_response()
}

#[tokio::test]
#[ignore = "invoked in an isolated process by native_chat_proposer_status_preserves_unknown_absent_registered_and_export"]
async fn native_chat_proposer_probe() {
    let origin = std::env::var("ORBIT_TX_SERVICE_URL").unwrap();
    let mode = std::env::var("ORBIT_TEST_PROPOSER_MODE").unwrap();
    for add_chain in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let template = crate::tools::tests::offline_service(dir.path()).await;
        let mut settings = template.settings();
        let chain = if add_chain { "base" } else { "mainnet" };
        settings.rpc_urls.insert(
            "mainnet".into(),
            crate::settings::Endpoints::One(format!("{origin}/rpc/mainnet")),
        );
        settings.rpc_urls.insert(
            chain.into(),
            crate::settings::Endpoints::One(format!("{origin}/rpc/{chain}")),
        );
        settings.machines.get_mut("demo").unwrap().safe = Address::repeat_byte(1);
        let machine = if add_chain {
            let mut target = settings.machines["demo"].clone();
            target.chain = "base".into();
            target.safe = if mode.starts_with("export_") {
                Address::repeat_byte(1)
            } else {
                Address::ZERO
            };
            target.default_context = false;
            settings.machines.insert("base-safe".into(), target);
            "base-safe"
        } else {
            "demo"
        };
        if matches!(
            mode.as_str(),
            "export_adopted_other"
                | "export_missing_target"
                | "export_zero_target"
                | "export_missing_module"
        ) {
            let mut other = settings.machines[machine].clone();
            other.safe = Address::repeat_byte(4);
            other.default_context = false;
            settings.machines.insert("a-other-deployment".into(), other);
        }
        if mode == "export_zero_target" {
            settings.machines.get_mut(machine).unwrap().safe = Address::ZERO;
        }
        if mode == "export_missing_module" {
            settings.machines.get_mut(machine).unwrap().module = Address::ZERO;
        }
        let svc = Service::new(settings.clone()).await.unwrap();
        svc.inner.signer.write().unwrap().operator_address = Some(Address::repeat_byte(2));
        crate::onboard::surface::record(dir.path(), crate::onboard::surface::Surface::Chat)
            .unwrap();
        crate::onboard::setup_plan::record(
            dir.path(),
            chain,
            &crate::onboard::setup_plan::SetupPlan {
                package_ids: crate::onboard::setup_plan::required_package_ids(
                    crate::chain::chain_id_for(chain).unwrap(),
                ),
                proposal_transport: if mode.starts_with("export") {
                    crate::onboard::setup_plan::ProposalTransport::OwnerExport
                } else {
                    crate::onboard::setup_plan::ProposalTransport::SafeService
                },
            },
        )
        .unwrap();
        let store = Store::new(dir.path().join("quick-setup"));
        for state in [
            QuickSetupState::CollectInputs,
            QuickSetupState::SafeDeployed,
            QuickSetupState::ModuleDeployed,
            QuickSetupState::OwnershipTransferred,
        ] {
            if mode == "export_adopted"
                || ((mode.starts_with("export_unfinished") || mode == "export_adopted_other")
                    && state == QuickSetupState::OwnershipTransferred)
            {
                continue;
            }
            store
                .put(&Receipt {
                    state,
                    chain: chain.into(),
                    predicted: None,
                    actual: Some(Address::repeat_byte(if mode == "export_adopted_other" {
                        4
                    } else {
                        1
                    })),
                    detail: Default::default(),
                    expected_owners: None,
                    inputs: Some(crate::onboard::quick_setup::QuickSetupInputs::d3_only(
                        vec![Address::repeat_byte(3)],
                        1,
                    )),
                })
                .unwrap();
        }
        if add_chain {
            store
                .put(&Receipt {
                    state: QuickSetupState::CollectInputs,
                    chain: "mainnet".into(),
                    predicted: None,
                    actual: None,
                    detail: Default::default(),
                    expected_owners: None,
                    inputs: Some(crate::onboard::quick_setup::QuickSetupInputs::d3_only(
                        vec![Address::repeat_byte(3)],
                        1,
                    )),
                })
                .unwrap();
        }
        for id in crate::onboard::setup_plan::required_package_ids(
            crate::chain::chain_id_for(chain).unwrap(),
        ) {
            if mode == "export_unfinished_missing" {
                continue;
            }
            let mut raw = crate::packages::test_support::demo_manifest(&id, None);
            raw["chains"]["1"] = raw["chains"]["8453"].clone();
            // Registry fixture only; manifest signature verification is tested separately.
            raw["verification"]["manifest_sig"] = serde_json::json!("");
            let manifest: crate::packages::PackageManifest = serde_json::from_value(raw).unwrap();
            svc.inner
                .packages
                .install(
                    machine,
                    crate::packages::registry::InstalledPackage {
                        package_id: id,
                        version: manifest.version.clone(),
                        installed_at_unix: 1,
                        api_key: None,
                        content_hash: None,
                        signed_manifest: None,
                        manifest,
                    },
                )
                .unwrap();
        }
        assert_eq!(
            svc.onboarding_package_readiness(machine)
                .unwrap()
                .error
                .is_some(),
            mode == "export_unfinished_missing"
        );
        let facts = svc
            .linear_facts(
                &settings,
                &store,
                &serde_json::json!({}),
                Some(crate::onboard::surface::Surface::Chat),
                Some(chain),
                None,
            )
            .await
            .unwrap();
        if !matches!(
            mode.as_str(),
            "export_missing_target" | "export_zero_target" | "export_missing_module"
        ) {
            assert!(facts.module_deployed);
            assert_eq!(facts.ownership_transferred, !mode.starts_with("export_"));
        }
        assert_eq!(facts.collect_inputs, mode != "export_adopted");
        assert_eq!(
            facts.add_chain_from.is_some(),
            add_chain && !mode.starts_with("export_")
        );
        match mode.as_str() {
            "registered" => assert_eq!(facts.proposer, ProposerReadiness::Registered),
            "absent" => assert_eq!(facts.proposer, ProposerReadiness::Absent),
            "export"
            | "export_unfinished"
            | "export_unfinished_missing"
            | "export_adopted"
            | "export_adopted_other"
            | "export_missing_target"
            | "export_zero_target"
            | "export_missing_module" => {
                assert_eq!(facts.proposer, ProposerReadiness::OwnerExport)
            }
            "quota" => assert!(
                matches!(&facts.proposer, ProposerReadiness::Unknown(reason)
                    if crate::onboard::service_reads::service_fault_code(reason) == Some("monthly_quota")),
                "{:?}",
                facts.proposer
            ),
            _ => assert!(
                matches!(&facts.proposer, ProposerReadiness::Unknown(reason) if !reason.is_empty()),
                "{:?}",
                facts.proposer
            ),
        }
        // A remembered key stop never outranks the ownership state: for the unfinished handoff, every
        // configured Safe carries one, and the assertions below still hold.
        #[cfg(feature = "write")]
        if mode.starts_with("export_unfinished") {
            for (name, cfg) in svc.settings().machines.iter() {
                let refused = crate::tools::credential_tools::access_answer(
                    &crate::watchdog_settings::Identity {
                        safe: name.clone(),
                        expected_safe: cfg.safe,
                        expected_chain_id: crate::chain::chain_id_for(&cfg.chain).unwrap_or(8453),
                    },
                    &crate::install_mint::Report::from_unminted(
                        &crate::curator_mint::classify(403, &serde_json::json!({})),
                        "dialectic",
                        true,
                    ),
                    false,
                )
                .unwrap_err();
                svc.note_key_answer(cfg.safe, &refused);
            }
        }
        let response = svc
            .get_onboarding_status(Parameters(OnboardingStatusArgs {
                detail: None,
                machine: Some(if mode == "export_missing_target" {
                    "missing".into()
                } else if mode.starts_with("export_") {
                    machine.into()
                } else {
                    "demo".into()
                }),
                chain: Some(chain.into()),
            }))
            .await;
        if mode == "export_missing_target" {
            assert!(
                response.is_err(),
                "an explicitly missing Safe must not use another target"
            );
            continue;
        }
        let response = response.unwrap();
        let body: serde_json::Value =
            serde_json::from_str(&response.content[0].as_text().unwrap().text).unwrap();
        if matches!(
            mode.as_str(),
            "export_zero_target" | "export_missing_module"
        ) {
            assert!(
                body["batch_prerequisites"].is_null(),
                "zero-address selected Safe must not use another target: {body}"
            );
            continue;
        }
        if add_chain && mode == "export_adopted" {
            let response = svc
                .get_onboarding_status(Parameters(OnboardingStatusArgs {
                    detail: None,
                    machine: Some("demo".into()),
                    chain: Some("base".into()),
                }))
                .await
                .unwrap();
            let destination: serde_json::Value =
                serde_json::from_str(&response.content[0].as_text().unwrap().text).unwrap();
            assert_eq!(
                destination["batch_prerequisites"]["machine"], "base-safe",
                "different-chain source must still target the destination: {destination}"
            );
        }
        assert_ne!(body["recovery_backup"]["required"], true);
        assert_ne!(body["batch_prerequisites"]["execution_confirmed"], true);
        let next = body["next"].as_str().unwrap();
        if mode.starts_with("export_unfinished") {
            // The Safe this setup created exists (its receipt), so it is never rewound to "create your Safe";
            // an owner read that did not answer is a wait, not a task.
            assert_eq!(body["current"], "ownership_unverified", "{body}");
            assert!(body.get("credential_step").is_none(), "{body}");
            assert_eq!(body["current_stage_id"], "ownership_unverified");
            assert_ne!(body["summary"], "Next: create your Safe.");
            assert!(
                !next.contains("generate_onboarding_batch") && !next.contains("run_quick_setup"),
                "{body}"
            );
            assert_eq!(body["batch_prerequisites"]["can_generate"], false);
        }
        if mode.starts_with("export_adopted") {
            assert_eq!(
                body["batch_prerequisites"]["machine"], machine,
                "explicit target must survive same-chain ordering: {body}"
            );
            assert_ne!(body["current"], "deploy", "{body}");
            let credential = &body["batch_prerequisites"]["credential"];
            if credential["state"] == "missing"
                && credential["issuance_unavailable"].is_string()
                && !body["batch_prerequisites"]["missing_packages"]
                    .as_array()
                    .is_some_and(Vec::is_empty)
            {
                // An adopted Safe on a network without a credential rail is told so; it is never sent to
                // prepare packages it cannot access, and never shown a tool name.
                assert_eq!(body["current"], "credential_unavailable_on_chain", "{body}");
                assert!(
                    next.contains("issued on Base") && !next.contains("get_credential_quote"),
                    "{body}"
                );
            } else {
                // The chat rail owns owner export: an adopted Safe goes to its packages, limits and batch.
                assert!(
                    matches!(
                        body["current"].as_str(),
                        Some(
                            "install_corridor_packages"
                                | "limits"
                                | "compose_corridor"
                                | "propose_batch"
                                | "owner_execute"
                        )
                    ),
                    "{body}"
                );
                assert_eq!(body["current_stage_id"], body["current"], "{body}");
                assert!(!next.contains("run_quick_setup"), "{body}");
            }
        }

        match facts.proposer {
            // The proposer question is asked at the setup-batch stop, after composition; this fixture is
            // not composed yet, so the rail is still before it. The readiness read above is what this probe checks.
            ProposerReadiness::Unknown(_) | ProposerReadiness::Absent => {
                assert_ne!(body["current"], "proposer", "{body}");
                assert!(!next.contains("present_proposer_registration"), "{body}");
            }
            ProposerReadiness::Registered | ProposerReadiness::OwnerExport => assert!(
                !next.contains("present_proposer_registration")
                    && !next.contains("readiness is unknown"),
                "{body}"
            ),
        }
    }
}

#[test]
fn observed_handoff_contradiction_cannot_be_hidden_by_a_local_receipt() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    for state in [
        QuickSetupState::CollectInputs,
        QuickSetupState::OwnershipTransferred,
    ] {
        store
            .put(&Receipt {
                state,
                chain: "base".into(),
                predicted: None,
                actual: None,
                detail: Default::default(),
                expected_owners: None,
                inputs: None,
            })
            .unwrap();
    }
    for verdict in ["not_done", "contradicted", "unknown", "waiting"] {
        assert!(new_setup_handoff_pending(
            &store,
            "base",
            Address::repeat_byte(1),
            &serde_json::json!({"base":{"steps":[{"state":"ownership_transferred","verdict":verdict}]}})
        ));
    }
    assert!(!new_setup_handoff_pending(
        &store,
        "mainnet",
        Address::repeat_byte(1),
        &serde_json::json!({})
    ));
    assert!(!new_setup_handoff_pending(
        &store,
        "base",
        Address::repeat_byte(1),
        &serde_json::json!({"base":{"steps":[{"state":"ownership_transferred","verdict":"done"}]}})
    ));
}
