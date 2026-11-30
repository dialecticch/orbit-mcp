use orbit_mcp::{compose, packages, settings::Settings};

#[tokio::test]
async fn package_preview_refuses_missing_pinned_sources_without_hiding_manifest_positions() {
    let raw: serde_json::Value = serde_json::from_str(include_str!(
        "fixtures/rc18-real-packages/usd-yield-0.12.1.json"
    ))
    .unwrap();
    let manifest = packages::verify_manifest(&raw).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut settings: Settings = toml::from_str("[mcp]\n").unwrap();
    settings.state_dir = Some(dir.path().to_path_buf());
    let result = packages::action_preview::inspect(&settings, &manifest).await;
    for chain in manifest.chains.keys() {
        assert_eq!(result[chain]["status"], "unavailable");
    }
    assert!(!manifest.chains.values().all(|c| c.positions.is_empty()));
}

#[tokio::test]
#[ignore = "requires an explicit verified offline integrations Git checkout"]
async fn published_usd_actions_compile_from_verified_sources() {
    let source = std::env::var("ORBIT_DASHBOARD_PREVIEW_SOURCE").unwrap();
    let raw: serde_json::Value = serde_json::from_str(include_str!(
        "fixtures/rc18-real-packages/usd-yield-0.12.1.json"
    ))
    .unwrap();
    let manifest = packages::verify_manifest(&raw).unwrap();
    assert_eq!(
        format!("{:?}", manifest.curator.pubkey),
        packages::catalog::BUILTIN_CURATOR_PINS[0].1
    );
    let dir = tempfile::tempdir().unwrap();
    let mut settings: Settings = toml::from_str("[mcp]\n").unwrap();
    settings.state_dir = Some(dir.path().to_path_buf());
    settings.compose=Some(serde_json::from_value(serde_json::json!({"integrations_dir":source,"integrations_ref":compose::REVIEWED_INTEGRATIONS_REF})).unwrap());
    let result = packages::action_preview::inspect(&settings, &manifest).await;
    for (chain, section) in &manifest.chains {
        assert_eq!(
            result[chain]["status"], "complete",
            "chain {chain}: {}",
            result[chain]
        );
        let positions = result[chain]["positions"].as_array().unwrap();
        assert_eq!(positions.len(), section.positions.len());
        assert!(
            positions
                .iter()
                .all(|p| !p["actions"].as_array().unwrap().is_empty())
        );
    }
    if let Ok(output) = std::env::var("ORBIT_DASHBOARD_PREVIEW_OUTPUT") {
        std::fs::write(output,serde_json::to_vec_pretty(&serde_json::json!({"manifest":raw,"declared_actions":result,"installed_on":[],"verification":"Fixture signature verified against built-in curator pin; offline compiled preview at Orbit reviewed source revision."})).unwrap()).unwrap();
    }
}
