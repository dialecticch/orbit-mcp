//! The add-a-chain caveat reaches the user on both surfaces: the tool and
//! `orbit-mcp quick-setup`. Every assertion runs the binary and reads what came
//! out.
//!
//! The surfaces are separate paths: `quick-setup` proceeds with no
//! `collect_inputs` receipt and never calls `record_quick_setup_inputs`.

use std::path::Path;
use std::process::{Command, Output, Stdio};

/// A Safe configured on base only; the user then acts on mainnet (add-a-chain).
const CONFIG: &str = r#"
[rpc_urls]
mainnet = "http://127.0.0.1:1"
base = "http://127.0.0.1:1"

[safes.base-safe]
chain = "base"
safe = "0xe599729C1Ac4c6B6B34c6693Ad0Cc9Bc1a9d8E44"
module = "0x6d4131Ca2c0417D29760D2e860dE62D432C3F5eB"
default_context = true
"#;

fn home_with_config() -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let cfg = home.path().join("xdg").join("orbit");
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::write(cfg.join("config.toml"), CONFIG).unwrap();
    home
}

fn command(args: &[&str], home: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_orbit-mcp"));
    cmd.args(args)
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join("xdg"))
        .env("ORBIT_STATE_DIR", home.join("state"));
    cmd
}

fn run(args: &[&str], home: &Path) -> Output {
    command(args, home)
        .stdin(Stdio::null())
        .output()
        .expect("binary spawns")
}

// `quick-setup` runs only with a person at the terminal (DIA-3420); surface 1
// below is that person.
#[cfg(feature = "write")]
#[path = "support/pty.rs"]
mod pty;

/// Reach the input response through its real scoped setup contract. The
/// destination fixture below represents an existing Orbit deployment receipt;
/// it is not evidence of execution on a live chain.
fn record_inputs(chain: &str, home: &Path) -> Output {
    let settings: orbit_mcp::settings::Settings = toml::from_str(CONFIG).unwrap();
    let safe = settings.machines["base-safe"].safe;
    let safe_text = safe.to_string();
    // The one identity shape; older forms are refused.
    let identity: Vec<String> = if chain == "mainnet" {
        let context = run(
            &[
                "get_add_chain_context",
                "--source_safe",
                "base-safe",
                "--expected_source_safe",
                &safe_text,
                "--expected_source_chain_id",
                "8453",
                "--chain",
                "mainnet",
                "--return_to",
                "manage_networks",
            ],
            home,
        );
        assert!(
            context.status.success(),
            "context: {}",
            String::from_utf8_lossy(&context.stderr)
        );
        let context: serde_json::Value = serde_json::from_slice(&context.stdout).unwrap();
        let revision = context["revision"].as_str().expect("a revision").to_owned();
        [
            "--expected_chain_id",
            "1",
            "--source_safe",
            "base-safe",
            "--expected_source_safe",
            &safe_text,
            "--expected_source_chain_id",
            "8453",
            "--context_revision",
            &revision,
            "--return_to",
            "manage_networks",
        ]
        .map(str::to_owned)
        .to_vec()
    } else {
        use orbit_mcp::onboard::quick_setup::{QuickSetupState, Receipt, Store};
        Store::new(home.join("state/quick-setup"))
            .put(&Receipt {
                state: QuickSetupState::SafeDeployed,
                chain: "base".into(),
                predicted: Some(safe),
                actual: Some(safe),
                detail: Default::default(),
                expected_owners: None,
                inputs: None,
            })
            .unwrap();
        [
            "--safe",
            "base-safe",
            "--expected_safe",
            &safe_text,
            "--expected_chain_id",
            "8453",
        ]
        .map(str::to_owned)
        .to_vec()
    };
    let mut call = vec![
        "record_quick_setup_inputs",
        "--chain",
        chain,
        "--signers",
        r#"["0x0000000000000000000000000000000000000001"]"#,
        "--threshold",
        "1",
    ];
    call.extend(identity.iter().map(String::as_str));
    let out = run(&call, home);
    assert!(
        out.status.success(),
        "inputs: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

/// The consequence, stated in the reader's terms.
fn assert_says_the_consequence(text: &str, surface: &str) {
    // Asks for the meaning, and forbids the config-file syntax and the internal
    // phrasing that could stand in for it.
    assert!(
        text.contains("SECOND, separate Safe") && text.contains("different address"),
        "{surface}: must say a second Safe with its own address is coming:\n{text}"
    );
    assert!(
        text.contains("nothing about the Safe you already have changes"),
        "{surface}: must say the existing Safe is untouched:\n{text}"
    );
    assert!(
        !text.contains("provenance") && !text.contains("[safes."),
        "{surface}: jargon or config syntax is back:\n{text}"
    );
    assert!(
        text.contains("base-safe"),
        "{surface}: must name the Safe it is talking about:\n{text}"
    );
    assert!(
        !text.contains('?'),
        "{surface}: facts, not a challenge — adding a chain may be intended:\n{text}"
    );
}

/// SURFACE 1 — the human. `orbit-mcp quick-setup` never touches
/// `record_quick_setup_inputs`, so this is not covered by the tool's copy.
#[cfg(feature = "write")]
#[test]
fn the_cli_warns_before_it_deploys_a_second_safe_on_another_chain() {
    let home = home_with_config();
    let out = pty::output_at_terminal(command(
        &[
            "quick-setup",
            "--chain",
            "mainnet",
            "--signers",
            "0x0000000000000000000000000000000000000001",
        ],
        home.path(),
    ));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_says_the_consequence(&stderr, "cli");
    // It still stops for its own reasons (no RPC, no signer); the caveat comes
    // before whatever gate ends the run.
    assert_ne!(
        out.status.code(),
        Some(0),
        "this cannot succeed here:\n{stderr}"
    );
}

/// SURFACE 2 — the agent/console, via the tool.
#[test]
fn the_tool_reports_the_caveat_for_a_chain_that_has_no_safe_yet() {
    let home = home_with_config();
    let out = record_inputs("mainnet", home.path());
    let stdout = String::from_utf8_lossy(&out.stdout);
    let v: serde_json::Value = serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("stdout is the wire and must be JSON ({e}):\n{stdout}"));
    let line = v["adding_a_chain"]
        .as_str()
        .unwrap_or_else(|| panic!("no add-a-chain caveat in the response:\n{stdout}"));
    assert_says_the_consequence(line, "tool");
    // The existing-Safe line must not also fire: mainnet has no Safe.
    assert!(
        v["deploys_a_new_safe"].is_null(),
        "the two caveats cover disjoint cases:\n{stdout}"
    );
}

/// Acting on the chain that has the Safe is not add-a-chain and gets no caveat.
#[test]
fn acting_on_the_chain_that_already_has_the_safe_gets_the_other_line_instead() {
    let home = home_with_config();
    let out = record_inputs("base", home.path());
    let stdout = String::from_utf8_lossy(&out.stdout);
    let v: serde_json::Value = serde_json::from_str(&stdout).expect("json");
    assert!(
        v["adding_a_chain"].is_null(),
        "base is not another chain:\n{stdout}"
    );
    assert!(
        v["deploys_a_new_safe"].is_string(),
        "but the existing-Safe line must fire:\n{stdout}"
    );
}
