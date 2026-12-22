//! VM-01: user browser access and recovery delivery are independent capabilities.
#![cfg(feature = "write")]
use std::{
    path::Path,
    process::{Command, Output},
};

const MANAGED: &str = r#"{"owner_browser":"unavailable","reason":"Managed VM has no supported path to the user's browser","secure_file_download":true}"#;
const NO_DELIVERY: &str = r#"{"owner_browser":"unavailable","reason":"Managed VM has no human browser or private download","secure_file_download":false}"#;

fn fixture(root: &Path) {
    std::fs::create_dir_all(root.join("config/orbit")).unwrap();
    std::fs::create_dir_all(root.join("state")).unwrap();
    std::fs::write(
        root.join("config/orbit/config.toml"),
        r#"
[rpc_urls]
base = "http://127.0.0.1:1"
[safes.my-safe]
chain = "base"
safe = "0x0000000000000000000000000000000000000000"
module = "0x0000000000000000000000000000000000000000"
default_context = true
[fork]
probe = "off"
"#,
    )
    .unwrap();
}

/// A HyperEVM setup that began before the Base-only boundary: its chain choice
/// and inputs receipt already exist, so it resumes rather than starts.
fn seed_started_hyperevm(root: &Path) {
    orbit_mcp::onboard::surface::record_chain(&root.join("state"), "hyperevm").unwrap();
    orbit_mcp::onboard::setup_plan::record(
        &root.join("state"),
        "hyperevm",
        &orbit_mcp::onboard::setup_plan::SetupPlan {
            package_ids: vec!["dialectic/starter-kit".into()],
            proposal_transport: orbit_mcp::onboard::setup_plan::ProposalTransport::OwnerExport,
        },
    )
    .unwrap();
    orbit_mcp::onboard::quick_setup::Store::new(root.join("state/quick-setup"))
        .put(&orbit_mcp::onboard::quick_setup::Receipt {
            state: orbit_mcp::onboard::quick_setup::QuickSetupState::CollectInputs,
            chain: "hyperevm".into(),
            predicted: None,
            actual: None,
            detail: Default::default(),
            expected_owners: None,
            inputs: None,
        })
        .unwrap();
}

/// These walks cover the steps after the private-beta access code and the
/// Terms, so the install already has both recorded.
fn seed_access_and_terms(root: &Path) {
    let code = root.join("state/access-code.json");
    if !code.exists() {
        std::fs::create_dir_all(root.join("state")).unwrap();
        std::fs::write(
            &code,
            r#"{"code": "ORB-TEST-0000", "asked_by_curator": false, "recorded_unix": 0}"#,
        )
        .unwrap();
    }
    // Orbit's Terms are already accepted.
    let terms = orbit_mcp::terms::path(&root.join("state"));
    if !terms.exists() {
        std::fs::copy(
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/scripts/smoke-terms-acceptance.json"
            ),
            &terms,
        )
        .unwrap();
    }
}

fn run(root: &Path, capabilities: Option<&str>, args: &[&str]) -> Output {
    seed_access_and_terms(root);
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_orbit-mcp"));
    cmd.args(args)
        .env("HOME", root.join("home"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("ORBIT_STATE_DIR", root.join("state"))
        .env_remove("ORBIT_ONBOARDING_CAPABILITIES");
    if let Some(capabilities) = capabilities {
        cmd.env("ORBIT_ONBOARDING_CAPABILITIES", capabilities);
    }
    cmd.output().unwrap()
}

/// One tool call over MCP stdio against the built binary, the way an MCP host
/// makes it: start the server, initialize, call, stop. Returns the tool's JSON.
fn mcp_call(
    root: &Path,
    capabilities: Option<&str>,
    tool: &str,
    arguments: serde_json::Value,
) -> serde_json::Value {
    use std::io::{BufRead as _, Write as _};
    use std::process::Stdio;
    seed_access_and_terms(root);
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_orbit-mcp"));
    cmd.env("HOME", root.join("home"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("ORBIT_STATE_DIR", root.join("state"))
        .env_remove("ORBIT_ONBOARDING_CAPABILITIES")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(capabilities) = capabilities {
        cmd.env("ORBIT_ONBOARDING_CAPABILITIES", capabilities);
    }
    let mut child = cmd.spawn().expect("orbit-mcp starts as an MCP server");
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel::<serde_json::Value>();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(stdout).lines() {
            let Ok(line) = line else { return };
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&line)
                && tx.send(v).is_err()
            {
                return;
            }
        }
    });
    for frame in [
        serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2024-11-05", "capabilities": {},
            "clientInfo": {"name": "onboarding-vm", "version": "0"}}}),
        serde_json::json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": {"name": tool, "arguments": arguments}}),
    ] {
        writeln!(stdin, "{frame}").unwrap();
    }
    stdin.flush().unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
    let answer = loop {
        let v = rx
            .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
            .unwrap_or_else(|_| panic!("{tool}: no MCP answer within 120 s"));
        if v["id"] == 2 {
            break v;
        }
    };
    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
    assert!(answer.get("error").is_none(), "{tool}: {answer}");
    assert_ne!(answer["result"]["isError"], true, "{tool}: {answer}");
    let text = answer["result"]["content"][0]["text"].as_str().unwrap();
    serde_json::from_str(text).unwrap_or_else(|_| panic!("{tool}: not JSON: {text}"))
}

fn json(out: Output) -> serde_json::Value {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn every_host_offers_one_choice_and_chat_fallback_preserves_progress() {
    for capabilities in [None, Some(MANAGED), Some(NO_DELIVERY)] {
        let root = tempfile::tempdir().unwrap();
        fixture(root.path());
        let status = json(run(root.path(), capabilities, &["get_onboarding_status"]));
        assert_eq!(
            status["ask_first"]["choices"],
            serde_json::json!(["wizard", "chat"])
        );
        assert_eq!(status["onboarding_access"]["wizard_available"], true);
        let chosen = json(run(
            root.path(),
            capabilities,
            &[
                "record_onboarding_surface",
                "--surface",
                "wizard",
                "--chain",
                "base",
            ],
        ));
        assert_eq!(chosen["surface"], "wizard");
        // The hand-over is open_owner_wizard, never a terminal command.
        assert!(
            chosen["next"]
                .as_str()
                .unwrap()
                .contains("open_owner_wizard")
        );
        // A dead endpoint remains a real failure, independent of host labels.
        let missing = run(root.path(), capabilities, &["owner-url", "--wait=0"]);
        assert!(!missing.status.success());
        assert!(missing.stdout.is_empty());
        let chain_before = std::fs::read(root.path().join("state/onboarding-chain.json")).unwrap();
        std::fs::write(
            root.path().join("state/progress-sentinel"),
            "pending-owner-review",
        )
        .unwrap();
        for surface in ["chat", "wizard"] {
            json(run(
                root.path(),
                capabilities,
                &["record_onboarding_surface", "--surface", surface],
            ));
            let status = json(run(root.path(), capabilities, &["get_onboarding_status"]));
            assert_eq!(status["onboarding_surface"], surface);
            assert_eq!(status["initial_chain"], "base");
            assert_eq!(
                std::fs::read(root.path().join("state/onboarding-chain.json")).unwrap(),
                chain_before
            );
            assert_eq!(
                std::fs::read_to_string(root.path().join("state/progress-sentinel")).unwrap(),
                "pending-owner-review"
            );
        }
    }
}

#[test]
fn chat_hyper_network_choice_offers_new_safe_and_refuses_paused_chain() {
    let root = tempfile::tempdir().unwrap();
    fixture(root.path());
    seed_started_hyperevm(root.path());
    let recorded = json(run(
        root.path(),
        Some(MANAGED),
        &[
            "record_onboarding_surface",
            "--surface",
            "chat",
            "--chain",
            "hyperevm",
        ],
    ));
    let next = recorded["next"].as_str().unwrap();
    assert!(
        next.contains("keystore") && !next.contains("New-Safe deployment is unavailable"),
        "{next}"
    );
    let out = run(
        root.path(),
        Some(MANAGED),
        &[
            "record_onboarding_surface",
            "--surface",
            "chat",
            "--chain",
            "optimism",
        ],
    );
    assert!(!out.status.success());
    let status = json(run(root.path(), Some(MANAGED), &["get_onboarding_status"]));
    assert_eq!(status["initial_chain"], "hyperevm");
    assert!(!status["next"].as_str().unwrap().contains("configure_safe"));
    let hyper = status["networks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["chain"] == "hyperevm")
        .unwrap();
    assert_eq!(hyper["quick_setup"], true);
    assert_eq!(hyper["requires_setup_plan"], true);
}

/// DIA-3420: `keystore-create` makes a key like `create_operator_keystore`, so
/// a shell with no person at the terminal gets nothing: exit 2, the MCP tool
/// named, no keystore. A passphrase piped in does not change that.
#[test]
fn keystore_create_from_an_unattended_shell_makes_no_key() {
    let root = tempfile::tempdir().unwrap();
    fixture(root.path());
    let state = root.path().join("state");
    for passphrase in [None, Some("a piped passphrase")] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_orbit-mcp"));
        cmd.args(["keystore-create", "--role", "operator"])
            .env("HOME", root.path().join("home"))
            .env("XDG_CONFIG_HOME", root.path().join("config"))
            .env("ORBIT_STATE_DIR", &state)
            .env_remove("ORBIT_KEYSTORE_PASSPHRASE")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        {
            use std::io::Write as _;
            let mut stdin = child.stdin.take().unwrap();
            if let Some(p) = passphrase {
                let _ = writeln!(stdin, "{p}");
            }
        }
        let out = child.wait_with_output().unwrap();
        let why = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{why}");
        assert!(
            why.contains("Call create_operator_keystore through your MCP connection"),
            "{why}"
        );
        assert!(why.contains("Nothing was done"), "{why}");
        assert!(!state.join("keystore").exists(), "no key was made");
        let config = std::fs::read_to_string(root.path().join("config/orbit/config.toml")).unwrap();
        assert!(!config.contains("[signer]"), "no signer was wired");
    }
}

#[test]
fn managed_chat_backup_allows_private_terminal_and_requires_real_acknowledgement() {
    let root = tempfile::tempdir().unwrap();
    fixture(root.path());
    // The MCP call below starts a real server; with the owner page on, it would bind the
    // default port and write `owner-token` wherever that port is free (CI) but not where it
    // is taken (a machine running Orbit). The page is off here so the last assertion means
    // the same on every machine: nothing in the backup flow mints an owner token.
    let config = root.path().join("config/orbit/config.toml");
    let mut toml = std::fs::read_to_string(&config).unwrap();
    toml.push_str("[owner]\nenabled = false\n");
    std::fs::write(&config, toml).unwrap();
    let state = root.path().join("state");
    // DIA-3420: a shell with no person at the terminal (the agent's) cannot
    // make keys: it exits 2 and nothing is written.
    let refused = run(root.path(), Some(MANAGED), &["create_operator_keystore"]);
    assert_eq!(refused.status.code(), Some(2));
    let why = String::from_utf8_lossy(&refused.stderr);
    assert!(why.contains("MCP connection"), "{why}");
    assert!(why.contains("Nothing was done"), "{why}");
    assert!(!state.join("keystore").exists(), "no key was made");
    // The same tool over MCP stdio, as the agent's host calls it, runs: the
    // gate is shell-only.
    let created = mcp_call(
        root.path(),
        Some(MANAGED),
        "create_operator_keystore",
        serde_json::json!({}),
    );
    assert!(state.join("keystore").exists(), "the MCP call made the key");
    assert_eq!(
        created["recovery_backup"]["delivery"],
        "private_browser_or_terminal"
    );
    // Setup does not wait for the backup; how to save it is in
    // `recovery_backup.next`, asked once setup is done.
    assert!(
        created["next"]
            .as_str()
            .unwrap()
            .contains("Setup does not wait for the recovery backup")
    );
    assert!(
        created["recovery_backup"]["next"]
            .as_str()
            .unwrap()
            .contains("recovery-export")
    );
    let user_identity = age::x25519::Identity::generate();
    let recipient = user_identity.to_public().to_string();
    let output = root.path().join("recovery.age");
    let args = [
        "recovery-export",
        "--recipient",
        recipient.as_str(),
        "--output",
        output.to_str().unwrap(),
    ];
    // A shell without a person at a terminal (the agent's) gets nothing: no prompt answered, no
    // file written.
    let refused = run(root.path(), Some(NO_DELIVERY), &args);
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("type the confirmation yourself"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
    assert!(!output.exists(), "nothing is written without the owner");
    // The owner, at their terminal, gets the same bundle the command builds.
    let exported =
        orbit_mcp::recovery::export_private(&state, Some(recipient.as_str()), &output).unwrap();
    assert_eq!(exported["saved_by_user"], false);
    let ciphertext = std::fs::read(&output).unwrap();
    assert!(age::decrypt(&age::x25519::Identity::generate(), &ciphertext).is_err());
    let plaintext = age::decrypt(&user_identity, &ciphertext).unwrap();
    let bundle: serde_json::Value = serde_json::from_slice(&plaintext).unwrap();
    let code = bundle["acknowledgement_code"].as_str().unwrap();
    assert!(!exported.to_string().contains(code));
    assert!(
        !std::fs::read_to_string(state.join("recovery-delivery.json"))
            .unwrap()
            .contains(code)
    );
    assert_eq!(bundle["keys"].as_array().unwrap().len(), 2);
    let restore = tempfile::tempdir().unwrap();
    for key in bundle["keys"].as_array().unwrap() {
        let pass = key["passphrase"].as_str().unwrap();
        assert!(!exported.to_string().contains(pass));
        let file = restore
            .path()
            .join(format!("{}.json", key["role"].as_str().unwrap()));
        std::fs::write(&file, serde_json::to_vec(&key["keystore"]).unwrap()).unwrap();
        let signer = alloy::signers::local::PrivateKeySigner::decrypt_keystore(file, pass).unwrap();
        assert_eq!(
            serde_json::to_value(signer.address()).unwrap(),
            key["address"]
        );
    }
    assert_eq!(orbit_mcp::recovery::status(&state)["saved_by_user"], false);
    let out = run(
        root.path(),
        Some(MANAGED),
        &[
            "acknowledge_recovery_backup",
            "--acknowledgement_code",
            "a-path-is-not-a-receipt",
            "--saved_by_user",
            "true",
        ],
    );
    assert!(!out.status.success());
    let out = run(
        root.path(),
        Some(MANAGED),
        &[
            "acknowledge_recovery_backup",
            "--acknowledgement_code",
            code,
            "--saved_by_user",
            "false",
        ],
    );
    assert!(!out.status.success());
    let acknowledged = json(run(
        root.path(),
        Some(MANAGED),
        &[
            "acknowledge_recovery_backup",
            "--acknowledgement_code",
            code,
            "--saved_by_user",
            "true",
        ],
    ));
    assert_eq!(acknowledged["saved_by_user"], true);
    assert!(!state.join("owner-token").exists());
}

/// A fresh Orbit may not start on HyperEVM: the choice, the RPC and the inputs
/// are refused with the same note before any file or chain step exists.
#[test]
fn fresh_hyperevm_start_is_refused_before_any_input_or_deployment() {
    let root = tempfile::tempdir().unwrap();
    fixture(root.path());
    let config = root.path().join("config/orbit/config.toml");
    let text = std::fs::read_to_string(&config).unwrap().replace(
        "[rpc_urls]\n",
        "[rpc_urls]\nhyperevm = \"http://127.0.0.1:1\"\n",
    );
    std::fs::write(config, text).unwrap();
    let refused = run(
        root.path(),
        Some(MANAGED),
        &[
            "record_onboarding_surface",
            "--surface",
            "chat",
            "--chain",
            "hyperevm",
        ],
    );
    assert!(!refused.status.success());
    let message = String::from_utf8_lossy(&refused.stderr);
    assert!(
        message.contains("HyperEVM can be added after onboarding")
            && message.contains("Initial setup runs on Base"),
        "{message}"
    );
    assert!(!root.path().join("state/onboarding-chain.json").exists());
    let refused = run(
        root.path(),
        Some(MANAGED),
        &[
            "record_quick_setup_inputs",
            "--chain",
            "hyperevm",
            "--signers",
            r#"["0x1111111111111111111111111111111111111111"]"#,
            "--threshold",
            "1",
            "--setup_plan",
            r#"{"package_ids":["dialectic/starter-kit"],"proposal_transport":"owner_export"}"#,
        ],
    );
    assert!(!refused.status.success());
    let message = String::from_utf8_lossy(&refused.stderr);
    assert!(
        message.contains("can be added after onboarding"),
        "{message}"
    );
    assert!(!root.path().join("state/setup-plans/hyperevm.json").exists());
    assert!(!root.path().join("state/quick-setup").exists());
}

/// A resumed HyperEVM setup with recorded inputs but no saved plan still needs
/// the explicit plan named before anything else is written.
#[test]
fn resumed_hyperevm_inputs_without_a_saved_plan_are_refused_naming_the_plan() {
    let root = tempfile::tempdir().unwrap();
    fixture(root.path());
    let config = root.path().join("config/orbit/config.toml");
    let text = std::fs::read_to_string(&config).unwrap().replace(
        "[rpc_urls]\n",
        "[rpc_urls]\nhyperevm = \"http://127.0.0.1:1\"\n",
    );
    std::fs::write(config, text).unwrap();
    orbit_mcp::onboard::surface::record_chain(&root.path().join("state"), "hyperevm").unwrap();
    orbit_mcp::onboard::quick_setup::Store::new(root.path().join("state/quick-setup"))
        .put(&orbit_mcp::onboard::quick_setup::Receipt {
            state: orbit_mcp::onboard::quick_setup::QuickSetupState::CollectInputs,
            chain: "hyperevm".into(),
            predicted: None,
            actual: None,
            detail: Default::default(),
            expected_owners: None,
            inputs: None,
        })
        .unwrap();
    let refused = run(
        root.path(),
        Some(MANAGED),
        &[
            "record_quick_setup_inputs",
            "--chain",
            "hyperevm",
            "--signers",
            r#"["0x1111111111111111111111111111111111111111"]"#,
            "--threshold",
            "1",
        ],
    );
    assert!(!refused.status.success());
    let message = String::from_utf8_lossy(&refused.stderr);
    assert!(
        message.contains("setup_plan") && message.contains("owner_export"),
        "{message}"
    );
    assert!(!root.path().join("state/setup-plans/hyperevm.json").exists());
}

/// A HyperEVM setup with recorded inputs is a resume, not a fresh start: the
/// explicit-plan and owner-export rules still apply and the chain stays locked.
#[test]
fn hyper_inputs_require_explicit_plan_and_lock_initial_chain_without_deployment() {
    let root = tempfile::tempdir().unwrap();
    fixture(root.path());
    let config = root.path().join("config/orbit/config.toml");
    let text = std::fs::read_to_string(&config).unwrap().replace(
        "[rpc_urls]\n",
        "[rpc_urls]\nhyperevm = \"http://127.0.0.1:1\"\n",
    );
    std::fs::write(config, text).unwrap();
    seed_started_hyperevm(root.path());
    json(run(
        root.path(),
        Some(MANAGED),
        &[
            "record_onboarding_surface",
            "--surface",
            "chat",
            "--chain",
            "hyperevm",
        ],
    ));
    let args = [
        "record_quick_setup_inputs",
        "--chain",
        "hyperevm",
        "--signers",
        r#"["0x1111111111111111111111111111111111111111"]"#,
        "--threshold",
        "1",
    ];
    // The saved explicit plan is the plan of record; inputs without one resume it.
    json(run(root.path(), Some(MANAGED), &args));
    // safe_service is accepted on HyperEVM: its Safe Transaction Service (slug
    // `hyper`) is verified.
    let mut with_service = args.to_vec();
    with_service.extend([
        "--setup_plan",
        r#"{"package_ids":["dialectic/starter-kit"],"proposal_transport":"safe_service"}"#,
    ]);
    let answer = run(root.path(), Some(MANAGED), &with_service);
    let said = String::from_utf8_lossy(&answer.stderr).to_string();
    assert!(
        !said.contains("no verified Safe Transaction Service"),
        "HyperEVM's service is verified; safe_service must not be refused for lacking one: {said}"
    );
    // Before the Safe exists and before any setup approval, a different explicit
    // plan replaces the recorded one.
    assert!(
        answer.status.success(),
        "a different plan before deployment replaces the recorded one: {said}"
    );
    let saved = std::fs::read(root.path().join("state/setup-plans/hyperevm.json")).unwrap();
    let plan: serde_json::Value = serde_json::from_slice(&saved).unwrap();
    assert_eq!(plan["proposal_transport"], "safe_service");
    let mut explicit = args.to_vec();
    explicit.extend([
        "--setup_plan",
        r#"{"package_ids":["dialectic/starter-kit"],"proposal_transport":"owner_export"}"#,
    ]);
    json(run(root.path(), Some(MANAGED), &explicit));
    let saved = std::fs::read(root.path().join("state/setup-plans/hyperevm.json")).unwrap();
    let plan: serde_json::Value = serde_json::from_slice(&saved).unwrap();
    assert_eq!(plan["proposal_transport"], "owner_export");
    assert_eq!(
        plan["package_ids"],
        serde_json::json!(["dialectic/starter-kit"])
    );
    let switched = run(
        root.path(),
        Some(MANAGED),
        &[
            "record_onboarding_surface",
            "--surface",
            "chat",
            "--chain",
            "base",
        ],
    );
    assert!(!switched.status.success());
    assert!(String::from_utf8_lossy(&switched.stderr).contains("already recorded"));
    assert!(
        !root
            .path()
            .join("state/quick-setup/hyperevm/safe_deployed.json")
            .exists()
    );
}

#[test]
fn initial_chat_next_offers_only_supported_setup_networks_without_hiding_diagnostics() {
    let root = tempfile::tempdir().unwrap();
    fixture(root.path());
    let recorded = json(run(
        root.path(),
        Some(MANAGED),
        &["record_onboarding_surface", "--surface", "chat"],
    ));
    let status = json(run(root.path(), Some(MANAGED), &["get_onboarding_status"]));
    // Chat with one starting network records it; the status goes on with setup and asks nothing.
    assert_eq!(status["initial_chain"], "base");
    assert!(status["next"].as_str().unwrap().contains("keystore"));
    {
        let next = recorded["next"].as_str().unwrap();
        for supported in ["Ethereum (mainnet)", "Base", "HyperEVM"] {
            assert!(next.contains(supported), "{next}");
        }
        for excluded in ["optimism", "robinhood", "existing Safe only", "coming soon"] {
            assert!(
                !next.to_lowercase().contains(&excluded.to_lowercase()),
                "{next}"
            );
        }
    }
    assert!(status["stages"].is_array());
    // Retired networks keep a read-only row (existing Safes resolve their
    // Manage scope through it), are offered nowhere and refused as a start.
    for retired in ["robinhood", "optimism"] {
        let row = status["networks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["chain"] == retired)
            .unwrap_or_else(|| panic!("{retired} row must stay for existing Safes"));
        assert_eq!(row["setup_retired"], true, "{retired}");
        assert_eq!(row["existing_safe_manage"], true, "{retired}");
        for offered in [
            "new_setup_available",
            "initial_setup_available",
            "quick_setup",
        ] {
            assert_eq!(row[offered], false, "{retired} {offered}");
        }
        assert!(
            row["note"]
                .as_str()
                .unwrap()
                .contains("not available in this release"),
            "{retired}"
        );
        let refused = run(
            root.path(),
            Some(MANAGED),
            &[
                "record_onboarding_surface",
                "--surface",
                "chat",
                "--chain",
                retired,
            ],
        );
        assert!(!refused.status.success());
        assert!(
            String::from_utf8_lossy(&refused.stderr).contains("not available in this release"),
            "{}",
            String::from_utf8_lossy(&refused.stderr)
        );
    }
}
