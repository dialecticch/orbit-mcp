use orbit_mcp::{credentials, settings::Settings};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::load()?;
    let temp = std::env::temp_dir().canonicalize()?;
    if !settings.state_dir().canonicalize()?.starts_with(&temp)
        || !settings
            .credentials_dir()
            .parent()
            .ok_or("missing parent")?
            .canonicalize()?
            .starts_with(&temp)
    {
        return Err("only disposable system-temp state is permitted".into());
    }
    let endpoint = orbit_mcp::packages::catalog::local_test_catalog_endpoint(
        Some(&std::env::var("ORBIT_TEST_CURATOR_URL")?),
        &settings
            .rpc_urls
            .values()
            .flat_map(|e| e.list())
            .collect::<Vec<_>>(),
    )?;
    let key = "local-entitlement-test-only";
    let target = credentials::ValidationTarget {
        package_id: "local-entitlement-fixture".into(),
        endpoint: endpoint.clone(),
    };
    if !matches!(
        credentials::validate(&target, key).await,
        credentials::Validation::Accepted
    ) {
        return Err("local fixture did not accept the test credential".into());
    }
    let store = credentials::CredentialStore::new(settings.credentials_dir());
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs() as i64;
    for machine in settings.machines.values() {
        store.store("dialectic", key, &endpoint, now, Some(machine.safe))?;
    }
    println!(
        "Stored locally validated simulated entitlement for {} disposable Safe(s); no production key or payment",
        settings.machines.len()
    );
    Ok(())
}
