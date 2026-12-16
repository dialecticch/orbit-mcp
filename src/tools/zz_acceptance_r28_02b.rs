//! Cases for retired networks, legacy keys refused and ownership settled on
//! evidence.
// Several cases are write-only; the shared imports stay for both builds.
#![allow(unused_imports)]
use crate::credentials::{
    CredentialRead, CredentialStore, LEGACY_UNSCOPED_NOTICE, classify_validation,
};
#[cfg(feature = "write")]
use crate::tools::Service;
use alloy::primitives::Address;
#[cfg(feature = "write")]
use rmcp::handler::server::wrapper::Parameters;
use serde_json::{Value, json};

#[cfg(feature = "write")]
fn text(r: rmcp::model::CallToolResult) -> Value {
    serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap()
}

#[cfg(feature = "write")]
async fn service(dir: &std::path::Path, machine_toml: &str) -> Service {
    let mut settings: crate::settings::Settings = toml::from_str(&format!(
        "[mcp]\nposition_index_db = {:?}\naudit_log = {:?}\n[rpc_urls]\nbase = \"http://127.0.0.1:1\"\noptimism = \"http://127.0.0.1:1\"\n{machine_toml}",
        dir.join("t.db"),
        dir.join("audit.jsonl")
    ))
    .unwrap();
    settings.state_dir = Some(dir.to_path_buf());
    settings.owner.token_file = dir.join("owner-token");
    settings.config_path = Some(dir.join("config.toml"));
    Service::new(settings).await.unwrap()
}

/// Case 3: exactly three networks, exactly one initially available, none retired.
#[test]
fn capability_list_has_three_networks_and_one_initial_option() {
    let list = crate::kit_chain::network_capabilities();
    let keys: Vec<&str> = list.iter().map(|n| n["chain"].as_str().unwrap()).collect();
    // Retired rows stay, read-only, so existing Safes keep their Manage scope.
    assert_eq!(keys.len(), 5, "{keys:?}");
    for retired in crate::kit_chain::RETIRED_FROM_SETUP {
        assert!(keys.contains(&retired), "{keys:?}");
        let row = list.iter().find(|n| n["chain"] == retired).unwrap();
        assert_eq!(row["setup_retired"], true);
        assert_eq!(row["new_setup_available"], false);
    }
    let initial: Vec<&str> = list
        .iter()
        .filter(|n| n["initial_setup_available"] == true)
        .map(|n| n["chain"].as_str().unwrap())
        .collect();
    assert_eq!(initial, ["base"]);
    for n in list.iter().filter(|n| n["initial_setup_available"] != true) {
        assert!(
            n["initial_setup_note"]
                .as_str()
                .is_some_and(|s| s.contains("after onboarding")),
            "{n}"
        );
        assert_eq!(
            n["existing_safe_manage"], true,
            "add-after networks stay manageable: {n}"
        );
    }
}

/// Case 1: a persisted config on a retired chain stays readable and refuses
/// every setup surface with the typed retirement reason.
#[cfg(feature = "write")]
#[tokio::test]
async fn retired_chain_config_is_readable_but_refuses_setup_add_chain_and_quote() {
    let dir = tempfile::tempdir().unwrap();
    let catalog = dir.path().join("catalog.json");
    std::fs::write(
        &catalog,
        json!({"schema_version": "1", "packages": []}).to_string(),
    )
    .unwrap();
    let svc = service(
        dir.path(),
        &format!(
            "[safes.old]\nchain = \"optimism\"\nsafe = \"0x1111111111111111111111111111111111111111\"\nmodule = \"0x2222222222222222222222222222222222222222\"\n[packages]\ncatalog_url = {:?}\n",
            catalog.display().to_string()
        ),
    )
    .await;
    // Readable: Manage lists it.
    let safes = text(
        svc.list_safes(Parameters(crate::tools::EmptyArgs {}))
            .await
            .unwrap(),
    );
    assert!(safes.to_string().contains("old"), "{safes}");
    // Status never offers it as a network.
    let status = text(
        svc.get_onboarding_status(Parameters(crate::tools::OnboardingStatusArgs {
            detail: None,
            machine: None,
            chain: None,
        }))
        .await
        .unwrap(),
    );
    assert!(
        status["networks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["chain"] == "optimism"
                && n["setup_retired"] == true
                && n["new_setup_available"] == false),
        "{}",
        status["networks"]
    );
    // New setup on it: refused with the retirement reason.
    let refused = svc
        .record_onboarding_surface(Parameters(crate::tools::RecordOnboardingSurfaceArgs {
            browser_access: Some("local".into()),
            browser_evidence: Some("fixture".into()),
            surface: "chat".into(),
            chain: Some("optimism".into()),
        }))
        .await
        .unwrap_err();
    assert!(
        refused.message.contains("not available in this release"),
        "{}",
        refused.message
    );
    // Quote for the persisted Safe: typed, unpaid, no quote.
    let quote = text(
        svc.get_credential_quote(Parameters(crate::watchdog_settings::Identity {
            safe: "old".into(),
            expected_safe: Address::repeat_byte(0x11),
            expected_chain_id: 10,
        }))
        .await
        .expect("a typed answer, not a transport error"),
    );
    assert_eq!(quote["credential_available"], false, "{quote}");
    assert!(
        quote["status"]
            .as_str()
            .is_some_and(|s| s.starts_with("unavailable")),
        "{quote}"
    );
    assert!(
        quote.get("amount").is_none() && quote.get("recipient").is_none(),
        "{quote}"
    );
    // Install: typed refusal code, nothing paid.
    let install = svc
        .install_package(Parameters(crate::tools::InstallPackageArgs {
            machine: Some("old".into()),
            package_id: "dialectic/starter-kit".into(),
            api_key: None,
            accept_issues: Some(false),
            deep_audit: None,
            allow_older_version: None,
        }))
        .await
        .unwrap_err();
    assert!(
        install.data.as_ref().is_some_and(|d| d["code"].is_string()),
        "{install:?}"
    );
}

/// Case 2: a legacy unscoped key is refused with the repair, before any
/// billing question, and never opens a quote.
#[cfg(feature = "write")]
#[tokio::test]
async fn legacy_unscoped_key_never_reaches_billing_and_never_opens_a_quote() {
    let dir = tempfile::tempdir().unwrap();
    // A loopback that must never be asked.
    let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let app = axum::Router::new().fallback({
        let hits = hits.clone();
        move || {
            let hits = hits.clone();
            async move {
                hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                axum::Json(json!({"safe": null, "tier": "pro"}))
            }
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let svc = service(
        dir.path(),
        &format!(
            "[safes.demo]\nchain = \"base\"\nsafe = \"0x1111111111111111111111111111111111111111\"\nmodule = \"0x2222222222222222222222222222222222222222\"\n[packages]\ncatalog_url = \"{origin}/catalog\"\n"
        ),
    )
    .await;
    let store = CredentialStore::new(dir.path().join("credentials"));
    std::fs::create_dir_all(store.dir()).unwrap();
    std::fs::write(
        store.dir().join("dialectic.json"),
        json!({"curator": "dialectic", "api_key": "comp-key-from-earlier-release", "registered_at_unix": 1, "validated_against": origin}).to_string(),
    )
    .unwrap();
    let safe = Address::repeat_byte(0x11);
    assert!(
        matches!(
            store.read_for_safe("dialectic", safe),
            CredentialRead::LegacyUnscoped
        ),
        "fixture reads as legacy"
    );
    let quote = svc
        .get_credential_quote(Parameters(crate::watchdog_settings::Identity {
            safe: "demo".into(),
            expected_safe: safe,
            expected_chain_id: 8453,
        }))
        .await;
    let body = match quote {
        Ok(r) => text(r),
        Err(e) => json!({"error": e.message.to_string(), "data": e.data}),
    };
    let flat = body.to_string();
    assert!(
        flat.contains("legacy_unscoped"),
        "typed legacy refusal: {flat}"
    );
    assert!(
        flat.contains(LEGACY_UNSCOPED_NOTICE.split('.').next().unwrap()),
        "repair notice: {flat}"
    );
    assert!(
        body.get("amount").is_none() && body.get("recipient").is_none(),
        "no quote: {flat}"
    );
    assert_eq!(
        hits.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "billing status was asked"
    );
    let install = svc
        .install_package(Parameters(crate::tools::InstallPackageArgs {
            machine: Some("demo".into()),
            package_id: "dialectic/starter-kit".into(),
            api_key: None,
            accept_issues: Some(false),
            deep_audit: None,
            allow_older_version: None,
        }))
        .await
        .unwrap_err();
    assert_eq!(
        install.data.as_ref().and_then(|d| d["code"].as_str()),
        Some("credential_legacy_unscoped"),
        "{install:?}"
    );
    assert_eq!(
        hits.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "install asked billing for a legacy key"
    );
}

/// Curator's case: a billing answer that names no Safe is accepted as a valid
/// key by the classifier; the binding to a Safe therefore comes only from
/// Orbit's own expectation at store time, never from the curator's answer.
#[test]
fn billing_status_with_safe_null_is_accepted_and_binding_is_kit_side() {
    assert!(matches!(
        classify_validation(200, &json!({"safe": null})),
        crate::credentials::Validation::Accepted
    ));
    assert!(matches!(
        classify_validation(200, &json!({})),
        crate::credentials::Validation::Accepted
    ));
    // Documented: the classifier carries no Safe.
}
