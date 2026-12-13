//! No Safe service, local state or existing user module participates in this test.
use alloy::{
    network::EthereumWallet,
    primitives::{Address, B256, U256},
    providers::{Provider, ProviderBuilder},
    signers::local::PrivateKeySigner,
    sol_types::SolCall,
};
use orbit_mcp::{
    chain::{
        module::{IMakinaXModule, ISafe},
        module_factory as mf,
    },
    onboard::{
        deploy,
        evidence::gather,
        quick_setup::{QuickSetupState, StepVerdict, Store},
    },
};
alloy::sol! { interface WalledAdmin { function setAllowedInstrRoot(bytes32 root) external; } }

/// One tool call over MCP stdio against the built binary, the way the agent's
/// host makes it (DIA-3420: a shell call to a signing tool needs a person at
/// the terminal). The tool's JSON, or its refusal.
fn mcp_call(
    envs: &[(&str, &std::ffi::OsStr)],
    tool: &str,
    arguments: serde_json::Value,
) -> Result<serde_json::Value, String> {
    use std::io::{BufRead as _, Write as _};
    use std::process::Stdio;
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_orbit-mcp"));
    for (key, value) in envs {
        cmd.env(key, value);
    }
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| e.to_string())?;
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
            "clientInfo": {"name": "walled", "version": "0"}}}),
        serde_json::json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": {"name": tool, "arguments": arguments}}),
    ] {
        writeln!(stdin, "{frame}").map_err(|e| e.to_string())?;
    }
    stdin.flush().map_err(|e| e.to_string())?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(300);
    let answer = loop {
        match rx.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now())) {
            Ok(v) if v["id"] == 2 => break Ok(v),
            Ok(_) => continue,
            Err(_) => break Err(format!("{tool}: no MCP answer within 300 s")),
        }
    };
    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
    let answer = answer?;
    if let Some(error) = answer.get("error") {
        return Err(error.to_string());
    }
    let text = answer["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let value = serde_json::from_str(&text).unwrap_or(serde_json::Value::String(text));
    if answer["result"]["isError"] == true {
        return Err(value.to_string());
    }
    Ok(value)
}

fn fresh_fork(chain: &str, upstream: String) -> alloy::node_bindings::AnvilInstance {
    let anvil = if chain == "base" {
        // Match the product's Base backend: native B20 tokens expose a 0xef
        // marker that generic Ethereum Anvil cannot execute.
        let path = std::env::var("RC23_BASE_ANVIL").expect("bundled raw Base Anvil required");
        alloy::node_bindings::Anvil::at(path).arg("--base")
    } else {
        alloy::node_bindings::Anvil::new()
    };
    anvil
        .fork(upstream)
        .try_spawn()
        .expect("chain-compatible Anvil")
}

#[tokio::test]
#[ignore = "fresh isolated Base and Ethereum forks; requires explicit test RPCs"]
async fn future_modules_start_walled_and_owner_setup_never_opens_them() {
    for (chain, chain_id, key) in [
        ("base", 8453, "ORBIT_E2E_RPC_BASE"),
        ("mainnet", 1, "ORBIT_E2E_RPC_ETHEREUM"),
        ("hyperevm", 999, "ORBIT_E2E_RPC_HYPEREVM"),
    ] {
        let upstream = std::env::var(key).expect("Set the explicit test RPC");
        let fork = fresh_fork(chain, upstream);
        let key = PrivateKeySigner::random();
        let operator = key.address();
        let reader: orbit_mcp::chain::provider::RootProvider = ProviderBuilder::new()
            .connect_http(fork.endpoint().parse().unwrap())
            .erased();
        assert_eq!(reader.get_chain_id().await.unwrap(), chain_id);
        let signer = ProviderBuilder::new()
            .with_simple_nonce_management()
            .wallet(EthereumWallet::from(key))
            .connect_http(fork.endpoint().parse().unwrap());
        reader
            .raw_request::<_, ()>(
                "anvil_setBalance".into(),
                (operator, U256::from(10u64).pow(U256::from(20))),
            )
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        // FIXTURE: the module is created with production's walled init and
        // salt, through a Safe the test key drives.
        let (safe, module) =
            crate::agent_owned_safe_and_module_fixture(&signer, &reader, &store, chain, operator)
                .await;
        let contract = IMakinaXModule::new(module, &reader);
        assert_eq!(contract.operatingMode().call().await.unwrap(), 2);
        assert_eq!(
            contract.allowedInstrRoot().call().await.unwrap(),
            B256::ZERO
        );
        // Safe-only setup remains possible in WALLED with an empty root. The
        // factory initializes this mode atomically; no later mode call is sent.
        let root = B256::from([0x42; 32]);
        for (to, data) in [
            (safe, ISafe::enableModuleCall { module }.abi_encode()),
            (
                module,
                IMakinaXModule::addOperatorCall {
                    newOperator: operator,
                }
                .abi_encode(),
            ),
            (
                module,
                WalledAdmin::setAllowedInstrRootCall { root }.abi_encode(),
            ),
        ] {
            let receipt = ISafe::new(safe, &signer)
                .execTransaction(
                    to,
                    U256::ZERO,
                    data.into(),
                    0,
                    U256::ZERO,
                    U256::ZERO,
                    U256::ZERO,
                    Address::ZERO,
                    Address::ZERO,
                    deploy::prevalidated_signature(operator).into(),
                )
                .send()
                .await
                .unwrap()
                .get_receipt()
                .await
                .unwrap();
            assert!(receipt.status());
            assert_eq!(contract.operatingMode().call().await.unwrap(), 2);
        }
        assert_eq!(contract.allowedInstrRoot().call().await.unwrap(), root);
        assert!(contract.isOperator(operator).call().await.unwrap());
        assert!(
            ISafe::new(safe, &reader)
                .isModuleEnabled(module)
                .call()
                .await
                .unwrap()
        );
        if chain == "base" {
            // Exercise the installed CLI and separate watchdog binary, using
            // only an ephemeral guardian and this test's newly deployed Safe.
            let runtime = tempfile::tempdir().unwrap();
            let state = runtime.path().join("state");
            let guardian_path = orbit_mcp::settings::guardian_keystore_path(&state);
            std::fs::create_dir_all(guardian_path.parent().unwrap()).unwrap();
            let (guardian, _) = PrivateKeySigner::new_keystore(
                guardian_path.parent().unwrap(),
                &mut rand::thread_rng(),
                b"isolated-watchdog-fixture",
                Some("guardian.json"),
            )
            .unwrap();
            orbit_mcp::perms::write_private(
                &guardian_path.with_extension("pass"),
                b"isolated-watchdog-fixture",
            )
            .unwrap();
            let receipt = ISafe::new(safe, &signer)
                .execTransaction(
                    module,
                    U256::ZERO,
                    IMakinaXModule::addGuardianCall {
                        newGuardian: guardian.address(),
                    }
                    .abi_encode()
                    .into(),
                    0,
                    U256::ZERO,
                    U256::ZERO,
                    U256::ZERO,
                    Address::ZERO,
                    Address::ZERO,
                    deploy::prevalidated_signature(operator).into(),
                )
                .send()
                .await
                .unwrap()
                .get_receipt()
                .await
                .unwrap();
            assert!(receipt.status());
            reader
                .raw_request::<_, ()>(
                    "anvil_setBalance".into(),
                    (guardian.address(), U256::from(10u64).pow(U256::from(18))),
                )
                .await
                .unwrap();
            let config_dir = runtime.path().join("config/orbit");
            std::fs::create_dir_all(&config_dir).unwrap();
            let config = format!(
                r#"
[rpc_urls]
base = "{}"
[safes.fixture]
chain = "base"
safe = "{safe}"
module = "{module}"
guardian_address = "{}"
default_context = true
[fork]
probe = "off"
"#,
                fork.endpoint(),
                guardian.address()
            );
            orbit_mcp::perms::write_private(&config_dir.join("config.toml"), config.as_bytes())
                .unwrap();
            let prepare = || {
                std::process::Command::new(env!("CARGO_BIN_EXE_orbit-mcp"))
                    .args(["prepare_watchdog", "--safe", "fixture"])
                    .env("HOME", runtime.path().join("home"))
                    .env("XDG_CONFIG_HOME", runtime.path().join("config"))
                    .env("ORBIT_STATE_DIR", &state)
                    .output()
                    .unwrap()
            };
            let first = prepare();
            // Own only the exact fixture child, including failure cleanup.
            let guard = FixtureWatchdog {
                state: state.clone(),
            };
            assert!(
                first.status.success(),
                "{}",
                String::from_utf8_lossy(&first.stderr)
            );
            let result: serde_json::Value = serde_json::from_slice(&first.stdout).unwrap();
            assert_eq!(result["status"], "healthy", "{result}");
            assert_eq!(result["restart_on_host_reboot"], false);
            let cycle = orbit_mcp::watchdog_runtime::load(&state).unwrap();
            assert!(cycle.matches(
                &orbit_mcp::watchdog_runtime::Scope {
                    chain_id,
                    safe,
                    module,
                    guardian: guardian.address(),
                },
                chrono::Utc::now().timestamp()
            ));
            let second = prepare();
            assert!(
                second.status.success(),
                "{}",
                String::from_utf8_lossy(&second.stderr)
            );
            let reused: serde_json::Value = serde_json::from_slice(&second.stdout).unwrap();
            assert_eq!(reused["already_running"], true);
            assert_eq!(reused["cycle"]["pid"], cycle.pid);
            // Current balance is authoritative even with a recent healthy cycle.
            reader
                .raw_request::<_, ()>("anvil_setBalance".into(), (guardian.address(), U256::ZERO))
                .await
                .unwrap();
            let unfunded = prepare();
            assert!(!unfunded.status.success());
            assert!(String::from_utf8_lossy(&unfunded.stderr).contains("native funding"));
            assert_eq!(
                orbit_mcp::watchdog_runtime::load(&state).unwrap().pid,
                cycle.pid
            );
            drop(guard);
            eprintln!(
                "base: CLI auto-start verified healthy scoped watchdog; repeated invocation reused PID; unfunded invocation refused"
            );
        }
        // Resume re-reads the mode of a new deployment even with a disk receipt.
        // Skip the service steps explicitly: this fixture never calls api.safe.global.
        let skip = orbit_mcp::onboard::quick_setup::SkipDecision::Decided(vec![(
            QuickSetupState::ProposerSet,
            "isolated fixture; no service call".into(),
        )]);
        let evidence = gather(
            &reader,
            &reqwest::Client::new(),
            &store,
            chain_id,
            chain,
            operator,
            Some(safe),
            &skip,
        )
        .await;
        assert!(
            evidence
                .iter()
                .any(|(s, v)| *s == QuickSetupState::ModuleDeployed && *v == StepVerdict::Done)
        );
        // An unknown post-deployment mode must not reuse the successful receipt.
        reader
            .raw_request::<_, ()>("anvil_setCode".into(), (module, "0x60006000fd"))
            .await
            .unwrap();
        let evidence = gather(
            &reader,
            &reqwest::Client::new(),
            &store,
            chain_id,
            chain,
            operator,
            Some(safe),
            &skip,
        )
        .await;
        assert!(
            evidence
                .iter()
                .any(|(s, v)| *s == QuickSetupState::ModuleDeployed
                    && matches!(v, StepVerdict::Unknown { .. }))
        );
        eprintln!(
            "{chain}: fresh deployment WALLED; owner setup stayed WALLED; unknown-mode resume refused"
        );
    }
}

struct FixtureWatchdog {
    state: std::path::PathBuf,
}
impl Drop for FixtureWatchdog {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(cycle) = orbit_mcp::watchdog_runtime::load(&self.state)
            && cycle.live()
        {
            // The cycle is read only from this fresh TempDir and verifies the
            // process start identity before terminating our fixture child.
            unsafe {
                libc::kill(cycle.pid as i32, libc::SIGTERM);
            }
        }
    }
}

#[tokio::test]
#[ignore = "explicit approved RPCs, signed manifest snapshots and pinned integrations required"]
async fn initial_walled_root_executes_confirmed_native_and_erc20_permissions() {
    use orbit_mcp::chain::module::IERC20;
    use orbit_mcp::{
        compose::{self, CaliberDoc, CaliberPosition, SubscriberIdentity},
        erc20_allowlist as erc20, gas_top_up as gas,
    };
    use serde_json::json;
    use std::{collections::BTreeMap, path::PathBuf};
    let assets = std::env::var("RC23_INTEGRATIONS").expect("pinned integrations required");
    let manifests =
        PathBuf::from(std::env::var("RC23_MANIFEST_DIR").expect("signed snapshots required"));
    for (chain, chain_id, rpc_key) in [
        ("base", 8453, "ORBIT_E2E_RPC_BASE"),
        ("mainnet", 1, "ORBIT_E2E_RPC_ETHEREUM"),
        ("hyperevm", 999, "ORBIT_E2E_RPC_HYPEREVM"),
    ] {
        let fork = fresh_fork(chain, std::env::var(rpc_key).unwrap());
        let reader: orbit_mcp::chain::provider::RootProvider = ProviderBuilder::new()
            .connect_http(fork.endpoint().parse().unwrap())
            .erased();
        assert_eq!(reader.get_chain_id().await.unwrap(), chain_id);
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let keys = state.join("keystore");
        std::fs::create_dir_all(&keys).unwrap();
        let (operator_key, _) = PrivateKeySigner::new_keystore(
            &keys,
            &mut rand::thread_rng(),
            b"isolated-fixture",
            Some("operator.json"),
        )
        .unwrap();
        let (guardian_key, _) = PrivateKeySigner::new_keystore(
            &keys,
            &mut rand::thread_rng(),
            b"isolated-fixture",
            Some("guardian.json"),
        )
        .unwrap();
        for name in ["operator.pass", "guardian.pass"] {
            orbit_mcp::perms::write_private(&keys.join(name), b"isolated-fixture").unwrap();
        }
        let operator = operator_key.address();
        let guardian = guardian_key.address();
        let signer = ProviderBuilder::new()
            .with_simple_nonce_management()
            .wallet(EthereumWallet::from(operator_key))
            .connect_http(fork.endpoint().parse().unwrap());
        reader
            .raw_request::<_, ()>(
                "anvil_setBalance".into(),
                (operator, U256::from(10).pow(U256::from(20))),
            )
            .await
            .unwrap();
        // FIXTURE: production creates the module in the owner's batch.
        let fixture_dir = tempfile::tempdir().unwrap();
        let (safe, module) = crate::agent_owned_safe_and_module_fixture(
            &signer,
            &reader,
            &Store::new(fixture_dir.path()),
            chain,
            operator,
        )
        .await;
        let manifest: serde_json::Value = serde_json::from_slice(
            &std::fs::read(manifests.join("gas-top-up/0.1.2/manifest.json")).unwrap(),
        )
        .unwrap();
        let gas_manifest =
            orbit_mcp::packages::verify_manifest(&manifest).expect("actual signed gas manifest");
        let erc_manifest: serde_json::Value = serde_json::from_slice(
            &std::fs::read(manifests.join("erc20-transfers/0.1.0/manifest.json")).unwrap(),
        )
        .unwrap();
        orbit_mcp::packages::verify_manifest(&erc_manifest)
            .expect("actual signed ERC20 template manifest");
        let section = gas_manifest.chain_section(chain_id).unwrap();
        let mut positions: Vec<_> = section
            .positions
            .iter()
            .map(|p| CaliberPosition {
                position_id: p.position_id.clone(),
                group_id: p.group_id.clone().unwrap_or_else(|| "0".into()),
                description: p.position_id.clone(),
                instruction_key: p.instruction_key.clone(),
                vars: p
                    .vars
                    .iter()
                    .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned()))
                    .collect(),
                position_tokens: p.position_tokens.clone(),
                tags: p.tags.clone(),
                source: "package:dialectic/gas-top-up".into(),
                also_from: Vec::new(),
            })
            .collect();
        let wrapped: Address = positions[0].vars["wrapped_native_address"].parse().unwrap();
        let recipient = Address::with_last_byte(0x33);
        let mut values = gas::defaults(chain).unwrap();
        // Anvil's default priority fee is higher than Base's native network.
        // This explicit fixture consent covers a complete reserve at that fee.
        values.guardian_amount = "0.0025".into();
        let gd = gas::save(&state, chain, values).unwrap();
        let gd = gas::confirm(
            &state,
            chain,
            &operator.to_checksum(None),
            &guardian.to_checksum(None),
            &gd.revision,
        )
        .unwrap();
        gas::apply_confirmed(
            &mut positions,
            chain,
            &operator.to_checksum(None),
            &guardian.to_checksum(None),
            gd.confirmed.as_ref().unwrap(),
        )
        .unwrap();
        let ed = erc20::save(
            &state,
            chain,
            vec![erc20::Erc20AllowlistEntry {
                token_address: wrapped.to_checksum(None),
                recipient: recipient.to_checksum(None),
            }],
        )
        .unwrap();
        let ed = erc20::confirm(&state, chain, &ed.revision).unwrap();
        positions.extend(
            erc20::compose_positions(
                &ed,
                chain,
                "fixture",
                safe,
                module,
                &assets,
                &Default::default(),
            )
            .unwrap(),
        );
        let doc = CaliberDoc {
            chain_id,
            caliber_address: safe.to_checksum(None),
            positions,
            package_config: section.config.clone(),
        };
        let plan = orbit_mcp::onboard::setup_plan::SetupPlan {
            package_ids: vec![
                "dialectic/gas-top-up".into(),
                "dialectic/erc20-transfers".into(),
            ],
            proposal_transport: orbit_mcp::onboard::setup_plan::ProposalTransport::OwnerExport,
        };
        orbit_mcp::onboard::initial_permissions::validate(
            &state,
            chain,
            &plan,
            &doc,
            safe,
            Some(operator),
            Some(guardian),
        )
        .unwrap();
        let yaml = compose::render_caliber_yaml(
            &doc,
            &assets,
            &SubscriberIdentity {
                operator_address: Some(operator.to_checksum(None)),
                guardian_address: Some(guardian.to_checksum(None)),
                hyperliquid_signer_address: None,
            },
        )
        .unwrap();
        let (library, rootfile) =
            compose::transpile::transpile(&assets, &yaml, &state.join("compiled"))
                .await
                .unwrap();
        let root = library.root();
        assert_eq!(
            IMakinaXModule::new(module, &reader)
                .allowedInstrRoot()
                .call()
                .await
                .unwrap(),
            B256::ZERO
        );
        for (to, data) in [
            (safe, ISafe::enableModuleCall { module }.abi_encode()),
            (
                module,
                IMakinaXModule::addOperatorCall {
                    newOperator: operator,
                }
                .abi_encode(),
            ),
            (
                module,
                IMakinaXModule::addGuardianCall {
                    newGuardian: guardian,
                }
                .abi_encode(),
            ),
            (
                module,
                WalledAdmin::setAllowedInstrRootCall { root }.abi_encode(),
            ),
        ] {
            let r = ISafe::new(safe, &signer)
                .execTransaction(
                    to,
                    U256::ZERO,
                    data.into(),
                    0,
                    U256::ZERO,
                    U256::ZERO,
                    U256::ZERO,
                    Address::ZERO,
                    Address::ZERO,
                    deploy::prevalidated_signature(operator).into(),
                )
                .send()
                .await
                .unwrap()
                .get_receipt()
                .await
                .unwrap();
            assert!(r.status());
            mf::verify_walled(&reader, module).await.unwrap();
        }
        // Deposit native currency into WETH, then transfer the wrapped asset to
        // the test Safe. The first approved root remains unchanged throughout.
        let deposit = alloy::rpc::types::TransactionRequest::default()
            .to(wrapped)
            .value(U256::from(10).pow(U256::from(18)))
            .input(alloy::primitives::Bytes::from_static(&[0xd0, 0xe3, 0x0d, 0xb0]).into());
        assert!(
            signer
                .send_transaction(deposit)
                .await
                .unwrap()
                .get_receipt()
                .await
                .unwrap()
                .status()
        );
        let starting = U256::from(10).pow(U256::from(17));
        assert!(
            IERC20::new(wrapped, &signer)
                .transfer(safe, starting)
                .send()
                .await
                .unwrap()
                .get_receipt()
                .await
                .unwrap()
                .status()
        );
        let transfer = library
            .iter()
            .find(|a| {
                a.instruction.position_id.to_string() == doc.positions.last().unwrap().position_id
            })
            .unwrap();
        let params = transfer
            .params
            .iter()
            .map(|k| {
                (
                    k.name.clone(),
                    orbit_mcp::instructions::builder::ParamValue::Str("100000000000000".into()),
                )
            })
            .collect::<BTreeMap<_, _>>();
        assert_eq!(
            params.len(),
            1,
            "Only the transfer amount is runtime-configurable"
        );
        let instruction =
            orbit_mcp::instructions::builder::build_instruction(transfer, &params).unwrap();
        let before = IERC20::new(wrapped, &reader)
            .balanceOf(recipient)
            .call()
            .await
            .unwrap();
        assert!(
            IMakinaXModule::new(module, &signer)
                .harvest(instruction, vec![])
                .send()
                .await
                .unwrap()
                .get_receipt()
                .await
                .unwrap()
                .status()
        );
        assert_eq!(
            IERC20::new(wrapped, &reader)
                .balanceOf(recipient)
                .call()
                .await
                .unwrap()
                - before,
            U256::from(100_000_000_000_000u64)
        );
        let config_dir = temp.path().join("config/orbit");
        std::fs::create_dir_all(&config_dir).unwrap();
        let config = format!(
            r#"
[rpc_urls]
{chain} = "{}"
[safes.fixture]
chain = "{chain}"
safe = "{safe}"
module = "{module}"
guardian_address = "{guardian}"
rootfile = "local:{}"
default_context = true
[signer]
type = "keystore"
path = "{}"
passphrase_file = "{}"
[fork]
probe = "off"
"#,
            fork.endpoint(),
            rootfile.display(),
            keys.join("operator.json").display(),
            keys.join("operator.pass").display()
        );
        orbit_mcp::perms::write_private(&config_dir.join("config.toml"), config.as_bytes())
            .unwrap();
        // Over MCP stdio, as the agent's host calls it: a shell call to a
        // signing tool needs a person at the terminal (DIA-3420).
        let (home, xdg) = (temp.path().join("home"), temp.path().join("config"));
        let run = |tool: &str| {
            mcp_call(
                &[
                    ("HOME", home.as_os_str()),
                    ("XDG_CONFIG_HOME", xdg.as_os_str()),
                    ("ORBIT_STATE_DIR", state.as_os_str()),
                    ("ORBIT_TX_SERVICE_URL", "http://127.0.0.1:1".as_ref()),
                ],
                tool,
                json!({"safe": "fixture"}),
            )
        };
        assert_eq!(reader.get_balance(guardian).await.unwrap(), U256::ZERO);
        let funded = run("fund_guardian");
        let guard = FixtureWatchdog {
            state: state.clone(),
        };
        eprintln!(
            "native funding diagnostic: {}",
            json!({"chain":chain,"guardian_balance":reader.get_balance(guardian).await.unwrap().to_string(),"guardian_wrapped":IERC20::new(wrapped,&reader).balanceOf(guardian).call().await.unwrap().to_string(),"safe_wrapped":IERC20::new(wrapped,&reader).balanceOf(safe).call().await.unwrap().to_string(),"gas_price":reader.get_gas_price().await.unwrap(),"floor":orbit_mcp::setup::gas_floor_wei(orbit_mcp::setup::GasRole::Guardian,reader.get_gas_price().await.unwrap()).to_string()})
        );
        let result = funded.unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(result["token"], "native", "{result}");
        assert_eq!(result["watchdog"]["status"], "healthy", "{result}");
        assert_eq!(
            IERC20::new(wrapped, &reader)
                .balanceOf(guardian)
                .call()
                .await
                .unwrap(),
            U256::ZERO
        );
        let native = reader.get_balance(guardian).await.unwrap();
        assert!(native > U256::ZERO);
        let again = run("fund_guardian");
        if let Err(e) = again {
            panic!("{e}");
        }
        assert_eq!(reader.get_balance(guardian).await.unwrap(), native);
        assert_eq!(
            IMakinaXModule::new(module, &reader)
                .allowedInstrRoot()
                .call()
                .await
                .unwrap(),
            root
        );
        mf::verify_walled(&reader, module).await.unwrap();
        drop(guard);
        eprintln!(
            "{}",
            json!({"chain":chain,"initial_root":root,"erc20_first_root":true,"guardian_native_only":true,"watchdog_healthy":true,"repeat_no_payment":true,"mode":2})
        );
    }
}

#[tokio::test]
#[ignore = "approved live read-only quote requests and fresh local forks"]
async fn walled_swaps_use_signed_starter_routes_base() {
    qualify_signed_swaps("base", false).await;
}

#[tokio::test]
#[ignore = "approved live read-only quote requests and fresh local forks"]
async fn walled_swaps_use_signed_stock_routes_base() {
    qualify_signed_swaps("base", true).await;
}

#[tokio::test]
#[ignore = "approved live read-only quote requests and fresh local forks"]
async fn walled_swaps_use_signed_starter_routes_mainnet() {
    qualify_signed_swaps("mainnet", false).await;
}

#[tokio::test]
#[ignore = "approved live read-only quote requests and fresh local forks"]
async fn walled_swaps_use_signed_stock_routes_mainnet() {
    qualify_signed_swaps("mainnet", true).await;
}

async fn qualify_signed_swaps(selected_chain: &str, include_stocks: bool) {
    use orbit_mcp::{
        chain::module::{IERC20, IOracleRegistry},
        quotes::{CLIENT_NAME, QuoteAdapter, QuoteRequest, kyber::Kyber},
    };
    use std::path::PathBuf;
    let manifests =
        PathBuf::from(std::env::var("RC23_MANIFEST_DIR").expect("signed snapshots required"));
    for (chain, chain_id, rpc_key, wrapped, usdc) in [
        (
            "base",
            8453,
            "ORBIT_E2E_RPC_BASE",
            "0x4200000000000000000000000000000000000006",
            "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913",
        ),
        (
            "mainnet",
            1,
            "ORBIT_E2E_RPC_ETHEREUM",
            "0xC02aaA39b223FE8D0A0e5C4F27eAD9083C756Cc2",
            "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48",
        ),
    ] {
        if chain != selected_chain {
            continue;
        }
        let fork = fresh_fork(chain, std::env::var(rpc_key).unwrap());
        let reader: orbit_mcp::chain::provider::RootProvider = ProviderBuilder::new()
            .connect_http(fork.endpoint().parse().unwrap())
            .erased();
        assert_eq!(reader.get_chain_id().await.unwrap(), chain_id);
        let key = PrivateKeySigner::random();
        let operator = key.address();
        let signer = ProviderBuilder::new()
            .with_simple_nonce_management()
            .wallet(EthereumWallet::from(key))
            .connect_http(fork.endpoint().parse().unwrap());
        reader
            .raw_request::<_, ()>(
                "anvil_setBalance".into(),
                (operator, U256::from(10).pow(U256::from(20))),
            )
            .await
            .unwrap();
        // FIXTURE: production creates the module in the owner's batch.
        let fixture_dir = tempfile::tempdir().unwrap();
        let (safe, module) = crate::agent_owned_safe_and_module_fixture(
            &signer,
            &reader,
            &Store::new(fixture_dir.path()),
            chain,
            operator,
        )
        .await;
        reader
            .raw_request::<_, ()>(
                "anvil_setBalance".into(),
                (safe, U256::from(10).pow(U256::from(18))),
            )
            .await
            .unwrap();
        for (to, data) in [
            (safe, ISafe::enableModuleCall { module }.abi_encode()),
            (
                module,
                IMakinaXModule::addOperatorCall {
                    newOperator: operator,
                }
                .abi_encode(),
            ),
        ] {
            test_owner_call(&signer, operator, safe, to, data).await;
        }
        let mut stocks = Vec::new();
        let mut registered = None;
        for (path, is_stock) in [
            ("starter-kit/0.9.3/manifest.json", false),
            ("tokenized-stocks/0.1.1/manifest.json", true),
        ] {
            if is_stock && !include_stocks {
                continue;
            }
            let v = serde_json::from_slice(&std::fs::read(manifests.join(path)).unwrap()).unwrap();
            let manifest = orbit_mcp::packages::verify_manifest(&v).unwrap();
            for req in &manifest
                .chain_section(chain_id)
                .unwrap()
                .runtime_requirements
            {
                let call = req.set.as_ref().unwrap();
                let data = match call.fn_sig.as_str() {
                    "setFeedRoute(address,address,uint256,address,uint256)" => {
                        let token: Address = call.args[0].parse().unwrap();
                        if is_stock {
                            stocks.push(token);
                        }
                        IOracleRegistry::setFeedRouteCall {
                            token,
                            feed1: call.args[1].parse().unwrap(),
                            stalenessThreshold1: call.args[2].parse().unwrap(),
                            feed2: call.args[3].parse().unwrap(),
                            stalenessThreshold2: call.args[4].parse().unwrap(),
                        }
                        .abi_encode()
                    }
                    "setSwapperTargets(uint16,address,address)" => {
                        let id = call.args[0].parse::<u16>().unwrap();
                        let approval = call.args[1].parse::<Address>().unwrap();
                        let execution = call.args[2].parse::<Address>().unwrap();
                        registered = Some((id, approval, execution));
                        IMakinaXModule::setSwapperTargetsCall {
                            swapperId: id,
                            approvalTarget: approval,
                            executionTarget: execution,
                        }
                        .abi_encode()
                    }
                    other => panic!("Unreviewed signed runtime requirement {other}"),
                };
                eprintln!("{chain} signed requirement {} {:?}", call.fn_sig, call.args);
                test_owner_call(&signer, operator, safe, module, data).await;
                mf::verify_walled(&reader, module).await.unwrap();
            }
        }
        // The 50 bps default emitted by the onboarding planner.
        alloy::sol! { interface LossCapSetter { function setMaxSwapLossBps(uint256 bps) external; } }
        test_owner_call(
            &signer,
            operator,
            safe,
            module,
            LossCapSetter::setMaxSwapLossBpsCall {
                bps: U256::from(orbit_mcp::setup::requirements::LossCapKind::DEFAULT_BPS),
            }
            .abi_encode(),
        )
        .await;
        let wrapped: Address = wrapped.parse().unwrap();
        let usdc: Address = usdc.parse().unwrap();
        let deposit = alloy::rpc::types::TransactionRequest::default()
            .to(wrapped)
            .value(U256::from(10).pow(U256::from(18)))
            .input(alloy::primitives::Bytes::from_static(&[0xd0, 0xe3, 0x0d, 0xb0]).into());
        assert!(
            signer
                .send_transaction(deposit)
                .await
                .unwrap()
                .get_receipt()
                .await
                .unwrap()
                .status()
        );
        assert!(
            IERC20::new(wrapped, &signer)
                .transfer(safe, U256::from(10).pow(U256::from(18)))
                .send()
                .await
                .unwrap()
                .get_receipt()
                .await
                .unwrap()
                .status()
        );
        let (swapper_id, approval, execution) = registered.unwrap();
        // Require an executable signed stock route per chain; record protected
        // refusals individually because liquidity can exceed the fixed cap.
        let routes = if include_stocks {
            if chain == "mainnet" {
                stocks.iter().map(|token| ("stock", *token)).collect()
            } else {
                vec![("stock", stocks[0])]
            }
        } else {
            vec![("starter", usdc)]
        };
        let mut executed = 0;
        for (label, token) in routes {
            let req = QuoteRequest {
                chain,
                input_token: wrapped,
                output_token: token,
                input_amount: U256::from(10).pow(U256::from(16)),
                slippage_bps: 10,
                module,
            };
            let quote = match tokio::time::timeout(
                std::time::Duration::from_secs(20),
                Kyber::new(CLIENT_NAME).quote(&req),
            )
            .await
            {
                Ok(Ok(quote)) => quote,
                result if include_stocks => {
                    eprintln!(
                        "{chain} stock token={token} QUOTE_UNAVAILABLE {result:?}; no transaction sent"
                    );
                    continue;
                }
                result => panic!("{chain} starter quote unavailable: {result:?}"),
            };
            assert_eq!(
                (quote.approval_target, quote.execution_target),
                (approval, execution),
                "Quote must use the signed swapper"
            );
            let oracle_out = IOracleRegistry::new(module, &reader)
                .getPrice(wrapped, token)
                .call()
                .await
                .unwrap()
                * req.input_amount
                / U256::from(10).pow(U256::from(18));
            eprintln!(
                "{chain} {label} token={token} oracle_output={oracle_out} minimum_output={} slippage_bps={}",
                quote.min_out, req.slippage_bps
            );
            let before = IERC20::new(token, &reader)
                .balanceOf(safe)
                .call()
                .await
                .unwrap();
            let order = IMakinaXModule::SwapOrder {
                swapperId: swapper_id,
                data: quote.data,
                inputToken: wrapped,
                outputToken: token,
                inputAmount: req.input_amount,
                minOutputAmount: quote.min_out,
            };
            let contract = IMakinaXModule::new(module, &signer);
            let call = contract.swap(order);
            // Use the product's shared margin over the exact fresh estimate.
            // Raw filler estimates can starve nested Safe/router/B20 calls.
            let estimate = match call.estimate_gas().await {
                Ok(gas) => gas,
                Err(error) if include_stocks && error.to_string().contains("0x13b1ca13") => {
                    assert_eq!(
                        IERC20::new(token, &reader)
                            .balanceOf(safe)
                            .call()
                            .await
                            .unwrap(),
                        before
                    );
                    eprintln!(
                        "{chain} {label} token={token} PROTECTED_REFUSAL MaxValueLossExceeded; no transaction sent"
                    );
                    continue;
                }
                Err(error) => panic!("{chain} {label} token={token}: {error}"),
            };
            let budget =
                orbit_mcp::writes::gas::GasBudget::from_estimate(estimate, "fork_preflight");
            let call = call.gas(budget.limit);
            call.call()
                .await
                .unwrap_or_else(|e| panic!("{chain} {label} protected simulation: {e}"));
            let receipt = call.send().await.unwrap().get_receipt().await.unwrap();
            if !receipt.status() {
                let trace: serde_json::Value = reader
                    .raw_request(
                        "debug_traceTransaction".into(),
                        (
                            receipt.transaction_hash,
                            serde_json::json!({"tracer":"callTracer"}),
                        ),
                    )
                    .await
                    .unwrap();
                panic!("{chain} {label} receipt={receipt:?} trace={trace}");
            }
            let after = IERC20::new(token, &reader)
                .balanceOf(safe)
                .call()
                .await
                .unwrap();
            assert!(after > before);
            executed += 1;
            mf::verify_walled(&reader, module).await.unwrap();
            eprintln!(
                "{chain} {label} protected swap receipt={} received={}",
                receipt.transaction_hash,
                after - before
            );
        }
        assert!(
            executed > 0,
            "{chain}: no signed route qualified under the unchanged value-loss cap"
        );
    }
}

async fn test_owner_call<P: Provider>(
    provider: &P,
    owner: Address,
    safe: Address,
    to: Address,
    data: Vec<u8>,
) {
    let preview: Result<serde_json::Value,_>=provider.raw_request("eth_call".into(),serde_json::json!([{"from":safe,"to":to,"gasPrice":"0x0","data":alloy::hex::encode_prefixed(&data)},"latest"])).await;
    if let Err(error) = preview {
        panic!(
            "Owner call selector={} target={to} failed: {error}",
            alloy::hex::encode(&data[..4])
        );
    }
    let r = ISafe::new(safe, provider)
        .execTransaction(
            to,
            U256::ZERO,
            data.into(),
            0,
            U256::ZERO,
            U256::ZERO,
            U256::ZERO,
            Address::ZERO,
            Address::ZERO,
            deploy::prevalidated_signature(owner).into(),
        )
        .send()
        .await
        .unwrap()
        .get_receipt()
        .await
        .unwrap();
    assert!(r.status());
}

#[tokio::test]
#[ignore = "signed Borrow manifest, pinned integrations and approved Base fork required"]
async fn walled_signed_cbeth_morpho_borrow_and_repay() {
    use orbit_mcp::{
        chain::module::{IERC20, IOracleRegistry},
        compose::{self, CaliberDoc, CaliberPosition, SubscriberIdentity},
        instructions::builder::{ParamValue, build_instruction},
    };
    use std::collections::BTreeMap;
    let assets = std::env::var("RC23_INTEGRATIONS").unwrap();
    let bytes = std::fs::read(std::env::var("RC23_BORROW_MANIFEST").unwrap()).unwrap();
    let manifest = orbit_mcp::packages::verify_manifest(&serde_json::from_slice(&bytes).unwrap())
        .expect("Borrow signature must verify");
    assert_eq!(manifest.package_id, "dialectic/borrow");
    assert_eq!(manifest.version, "0.11.0");
    let section = manifest.chain_section(8453).unwrap();
    let collateral_id = "283627000566499071649420091244043149583";
    let debt_id = "324760669989022156100234378630396307331";
    let fork = fresh_fork("base", std::env::var("ORBIT_E2E_RPC_BASE").unwrap());
    let reader: orbit_mcp::chain::provider::RootProvider = ProviderBuilder::new()
        .connect_http(fork.endpoint().parse().unwrap())
        .erased();
    let key = PrivateKeySigner::random();
    let operator = key.address();
    let signer = ProviderBuilder::new()
        .with_simple_nonce_management()
        .wallet(EthereumWallet::from(key))
        .connect_http(fork.endpoint().parse().unwrap());
    reader
        .raw_request::<_, ()>(
            "anvil_setBalance".into(),
            (operator, U256::from(10).pow(U256::from(20))),
        )
        .await
        .unwrap();
    // FIXTURE: production creates the module in the owner's batch.
    let fixture_dir = tempfile::tempdir().unwrap();
    let (safe, module) = crate::agent_owned_safe_and_module_fixture(
        &signer,
        &reader,
        &Store::new(fixture_dir.path()),
        "base",
        operator,
    )
    .await;
    reader
        .raw_request::<_, ()>(
            "anvil_setBalance".into(),
            (safe, U256::from(10).pow(U256::from(18))),
        )
        .await
        .unwrap();
    let positions: Vec<_> = section
        .positions
        .iter()
        .filter(|p| [collateral_id, debt_id].contains(&p.position_id.as_str()))
        .map(|p| CaliberPosition {
            position_id: p.position_id.clone(),
            group_id: p.group_id.clone().unwrap_or_else(|| "0".into()),
            description: p.position_id.clone(),
            instruction_key: p.instruction_key.clone(),
            vars: p
                .vars
                .iter()
                .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned()))
                .collect(),
            position_tokens: p.position_tokens.clone(),
            tags: p.tags.clone(),
            source: "package:dialectic/borrow".into(),
            also_from: Vec::new(),
        })
        .collect();
    assert_eq!(positions.len(), 2);
    let doc = CaliberDoc {
        chain_id: 8453,
        caliber_address: safe.to_checksum(None),
        positions,
        package_config: section.config.clone(),
    };
    let dir = tempfile::tempdir().unwrap();
    let yaml = compose::render_caliber_yaml(
        &doc,
        &assets,
        &SubscriberIdentity {
            operator_address: Some(operator.to_checksum(None)),
            guardian_address: None,
            hyperliquid_signer_address: None,
        },
    )
    .unwrap();
    let (library, _) = compose::transpile::transpile(&assets, &yaml, dir.path())
        .await
        .unwrap();
    let root = library.root();
    for (to, data) in [
        (safe, ISafe::enableModuleCall { module }.abi_encode()),
        (
            module,
            IMakinaXModule::addOperatorCall {
                newOperator: operator,
            }
            .abi_encode(),
        ),
        (
            module,
            WalledAdmin::setAllowedInstrRootCall { root }.abi_encode(),
        ),
    ] {
        test_owner_call(&signer, operator, safe, to, data).await;
        mf::verify_walled(&reader, module).await.unwrap();
    }
    let cbeth: Address = "0x2ae3f1ec7f1f5012cfeab0185bfc7aa3cf0dec22"
        .parse()
        .unwrap();
    let usdc: Address = "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913"
        .parse()
        .unwrap();
    let morpho: Address = "0xbbbbbbbbbb9cc5e90e3b3af64bdaf62c37eeffcb"
        .parse()
        .unwrap();
    for req in &section.runtime_requirements {
        let set = req.set.as_ref().unwrap();
        if set.fn_sig != "setFeedRoute(address,address,uint256,address,uint256)" {
            continue;
        }
        let token: Address = set.args[0].parse().unwrap();
        if ![cbeth, usdc].contains(&token) {
            continue;
        }
        test_owner_call(
            &signer,
            operator,
            safe,
            module,
            IOracleRegistry::setFeedRouteCall {
                token,
                feed1: set.args[1].parse().unwrap(),
                stalenessThreshold1: set.args[2].parse().unwrap(),
                feed2: set.args[3].parse().unwrap(),
                stalenessThreshold2: set.args[4].parse().unwrap(),
            }
            .abi_encode(),
        )
        .await;
    }
    alloy::sol! {
        interface BorrowAdmin {
            function setMaxPositionIncreaseLossBps(uint256 bps) external;
            function setMaxPositionDecreaseLossBps(uint256 bps) external;
        }
        #[sol(rpc)]
        interface MorphoPosition {
            function position(bytes32 id,address user) external view returns (uint256 supplyShares,uint128 borrowShares,uint128 collateral);
        }
    }
    for data in [
        BorrowAdmin::setMaxPositionIncreaseLossBpsCall {
            bps: U256::from(50),
        }
        .abi_encode(),
        BorrowAdmin::setMaxPositionDecreaseLossBpsCall {
            bps: U256::from(50),
        }
        .abi_encode(),
    ] {
        test_owner_call(&signer, operator, safe, module, data).await;
    }
    // Synthetic funding only on this disposable fork: impersonate the token
    // holder, transfer a tiny fixture balance, then stop impersonation.
    let collateral = U256::from(10).pow(U256::from(16));
    reader
        .raw_request::<_, ()>(
            "anvil_setBalance".into(),
            (morpho, U256::from(10).pow(U256::from(18))),
        )
        .await
        .unwrap();
    reader
        .raw_request::<_, ()>("anvil_impersonateAccount".into(), (morpho,))
        .await
        .unwrap();
    for (token, amount) in [(cbeth, collateral), (usdc, U256::from(1_000_000))] {
        let hash:B256=reader.raw_request("eth_sendTransaction".into(),(serde_json::json!({"from":morpho,"to":token,"data":alloy::hex::encode_prefixed(IERC20::transferCall{to:safe,amount}.abi_encode()),"gas":"0x7a120"}),)).await.unwrap();
        let receipt = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                if let Some(receipt) = reader.get_transaction_receipt(hash).await.unwrap() {
                    break receipt;
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("fixture funding receipt");
        assert!(receipt.status());
    }
    reader
        .raw_request::<_, ()>("anvil_stopImpersonatingAccount".into(), (morpho,))
        .await
        .unwrap();
    let market: B256 = "0x0ca10126f6c94cbd9cf0a48cc9516ae5e3dec5aa68303e6d988ee37c5149bf0d"
        .parse()
        .unwrap();
    let mut prior_debt = 0;
    for (position_id, action, amount) in [
        (collateral_id, "add_collateral", collateral),
        (debt_id, "borrow", U256::from(1_000_000)),
        (debt_id, "repay_asset", U256::from(500_000)),
    ] {
        let a = library
            .iter()
            .find(|a| a.instruction.position_id.to_string() == position_id && a.action == action)
            .unwrap_or_else(|| {
                panic!(
                    "missing {action}: {:?}",
                    library
                        .iter()
                        .map(|a| (&a.action, &a.params))
                        .collect::<Vec<_>>()
                )
            });
        assert_eq!(a.params.len(), 1);
        let params: BTreeMap<_, _> = a
            .params
            .iter()
            .map(|p| (p.name.clone(), ParamValue::Str(amount.to_string())))
            .collect();
        let acct = library.paired_accounting(position_id).unwrap();
        assert!(acct.params.is_empty());
        let contract = IMakinaXModule::new(module, &signer);
        let call = contract.managePosition(
            build_instruction(a, &params).unwrap(),
            build_instruction(acct, &BTreeMap::new()).unwrap(),
        );
        let gas = orbit_mcp::writes::gas::GasBudget::from_estimate(
            call.estimate_gas()
                .await
                .unwrap_or_else(|e| panic!("{action}: {e}")),
            "fork_preflight",
        );
        let call = call.gas(gas.limit);
        call.call().await.unwrap();
        let receipt = call.send().await.unwrap().get_receipt().await.unwrap();
        assert!(receipt.status());
        let position = MorphoPosition::new(morpho, &reader)
            .position(market, safe)
            .call()
            .await
            .unwrap();
        if action == "add_collateral" {
            assert_eq!(U256::from(position.collateral), collateral);
        }
        if action == "borrow" {
            assert!(position.borrowShares > 0);
            prior_debt = position.borrowShares;
        }
        if action == "repay_asset" {
            assert!(position.borrowShares < prior_debt && position.borrowShares > 0);
        }
        mf::verify_walled(&reader, module).await.unwrap();
        eprintln!(
            "WALLED Morpho cbETH/USDC77% {action} receipt={} collateral={} borrow_shares={}",
            receipt.transaction_hash, position.collateral, position.borrowShares
        );
    }
    assert_eq!(
        IMakinaXModule::new(module, &reader)
            .allowedInstrRoot()
            .call()
            .await
            .unwrap(),
        root
    );
}
