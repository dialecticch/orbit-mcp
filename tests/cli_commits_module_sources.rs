//! A one-shot CLI command that loads settings commits its module sources the
//! same way the running Service does. Own binary, because committed sources are
//! process-wide.

use orbit_mcp::chain::module_factory::{ModuleSource, ORBIT_PROVIDER, module_source_for_chain};

#[tokio::test]
async fn a_one_shot_tool_run_commits_the_configs_module_sources() {
    let dir = tempfile::tempdir().unwrap();
    let cfg_dir = dir.path().join("orbit");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    std::fs::write(
        cfg_dir.join("config.toml"),
        format!(
            r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"

[owner]
port = 0
token_file = "{token}"

[rpc_urls]
base = "http://127.0.0.1:1"

[safes.demo]
chain = "base"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
default_context = true

[modules.networks.base]
source = "makina"
"#,
            db = dir.path().join("t.db").display(),
            audit = dir.path().join("audit.jsonl").display(),
            token = dir.path().join("owner-token").display(),
        ),
    )
    .unwrap();
    let state = dir.path().join("state");
    std::fs::create_dir_all(&state).unwrap();
    // SAFETY: this binary runs this one test; nothing else reads the
    // environment concurrently.
    unsafe {
        std::env::set_var("HOME", dir.path());
        std::env::set_var("XDG_CONFIG_HOME", dir.path());
        std::env::set_var("ORBIT_STATE_DIR", &state);
    }
    // NON-VACUITY: nothing committed yet, so base is on the default, Orbit's provider.
    assert_eq!(
        module_source_for_chain(8453),
        Some(ModuleSource::OrbitProvider {
            provider: ORBIT_PROVIDER,
            factory: orbit_mcp::chain::module_factory::MAKINA_FACTORY_V2,
        })
    );
    let code = orbit_mcp::cli::try_run(&["list_safes".to_string()]).await;
    assert_eq!(code, Some(0));
    assert_eq!(
        module_source_for_chain(8453),
        ModuleSource::makina_for_chain(8453)
    );
    // And the helper every one-shot entry point uses refuses a config whose
    // sources don't resolve, with exit code 2.
    let mut refused: orbit_mcp::settings::Settings = toml::from_str(
        "[rpc_urls]\nbase = \"http://127.0.0.1:1\"\n[modules.networks.optimism]\nsource = \"orbit_provider\"\n",
    )
    .unwrap();
    refused.mcp.dev_mode = false;
    assert_eq!(orbit_mcp::cli::commit_one_shot_sources(&refused), Err(2));
}
