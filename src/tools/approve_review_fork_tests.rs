//! Fork e2e: a review above the signed limits, approved
//! from chat with a Safe owner's signature over the decoded action, actually
//! EXECUTES on an anvil mainnet fork; a call changed after the ask is
//! refused. `#[ignore]`d: run with `--ignored` (spawns anvil).
//!
//! Run:
//!   ORBIT_E2E_RPC_MAINNET=<archive url> cargo test --lib --features write \
//!     approve_review_fork -- --ignored --nocapture
//!
//! Env: ORBIT_E2E_SAFE, ORBIT_E2E_MAINNET_LEGACY_MODULE  the machine's Safe and module
//!      (required; the tests skip without them)

use super::owner_chat_steps::OwnerSignedStepArgs;
use crate::chain::module::{IERC20, IMakinaXModule};
use crate::instructions::builder::ParamValue;
use crate::onboard::owner_pin::{self, OwnerPin, PinSource};
use crate::pipeline::{self, ExecOutcome};
use crate::writes::{CallSpec, ExecTarget, ExecuteArgsCore, SimBackend};
use alloy::network::TransactionBuilder;
use alloy::node_bindings::Anvil;
use alloy::primitives::{Address, TxKind, U256};
use alloy::providers::Provider;
use alloy::signers::{Signer as _, local::PrivateKeySigner};
use alloy::sol_types::SolCall;
use rmcp::handler::server::wrapper::Parameters;

#[path = "../../tests/support/e2e_accounts.rs"]
mod e2e_accounts;
use e2e_accounts::E2eAccount;

static SAFE: E2eAccount = E2eAccount::new("ORBIT_E2E_SAFE");
static MODULE: E2eAccount = E2eAccount::new("ORBIT_E2E_MAINNET_LEGACY_MODULE");
const USDC: &str = "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48";
/// A USDC holder on mainnet used as the funding source.
const USDC_WHALE: &str = "0x55FE002aefF02F77364de339a1292923A15844B8";
/// Anvil #0: Orbit's operator here (never counts as the owner).
const OPERATOR_KEY: &str = "0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80";
/// Anvil #2: made an owner of the fork Safe; signs as the owner.
/// Anvil #3's address: the Safe's guardian here (protection established).
const GUARDIAN: &str = "0x90F79bf6EB2c4f870365E785982E1f101E93b906";
const OWNER_KEY: &str = "0x5de4111afa1a4b94908f83103eb1f1706367c2e68ca870fc3fb9a804cdab365a";

alloy::sol! {
    #[sol(rpc)]
    interface ISafeOwners {
        function addOwnerWithThreshold(address owner, uint256 threshold) external;
        function getOwners() external view returns (address[] memory);
        function getThreshold() external view returns (uint256);
    }
}

async fn impersonated_send<P: Provider<alloy::network::Ethereum>>(
    provider: &P,
    from: Address,
    to: Address,
    data: Vec<u8>,
) {
    let _: serde_json::Value = provider
        .raw_request("anvil_impersonateAccount".into(), (from,))
        .await
        .expect("impersonate");
    let _: serde_json::Value = provider
        .raw_request(
            "anvil_setBalance".into(),
            (from, U256::from(10u64).pow(U256::from(19u64))),
        )
        .await
        .expect("setBalance");
    let tx = alloy::rpc::types::TransactionRequest::default()
        .with_from(from)
        .with_kind(TxKind::Call(to))
        .with_input(data);
    let hash: alloy::primitives::B256 = provider
        .raw_request("eth_sendTransaction".into(), (tx,))
        .await
        .expect("impersonated send");
    for _ in 0..50 {
        if let Ok(Some(r)) = provider.get_transaction_receipt(hash).await {
            assert!(r.status(), "setup tx reverted");
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("no receipt for setup tx");
}

fn supply_call(amount: &str) -> CallSpec {
    CallSpec::ManagePosition {
        mgmt_action: "aavev3.add_collateral.USDC".into(),
        mgmt_params: [(
            "amount_to_deposit".to_string(),
            ParamValue::Str(amount.into()),
        )]
        .into_iter()
        .collect(),
        acct_action: None,
        acct_params: Default::default(),
    }
}

fn body(r: &rmcp::model::CallToolResult) -> serde_json::Value {
    serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap()
}

fn code(e: &rmcp::ErrorData) -> String {
    e.data
        .as_ref()
        .and_then(|d| d["code"].as_str())
        .unwrap_or_default()
        .to_string()
}

/// The fork every test here starts from: an anvil mainnet fork where the
/// test key owns the Safe, Orbit's operator is added, 1000 USDC is in the
/// Safe, and Orbit runs with a $500 per-action cap and a $250 review line.
struct Fork {
    _anvil: alloy::node_bindings::AnvilInstance,
    dir: tempfile::TempDir,
    svc: super::Service,
    ctx: crate::pipeline::PipelineCtx,
    chain: alloy::providers::DynProvider,
    owner: PrivateKeySigner,
    operator: Address,
    safe: Address,
    usdc: Address,
}

async fn fork_setup() -> Fork {
    fork_setup_with("mode = \"explicit_approval\"").await
}

async fn fork_setup_with(review: &str) -> Fork {
    let fork_rpc = std::env::var("ORBIT_E2E_RPC_MAINNET")
        .unwrap_or_else(|_| "https://ethereum-rpc.publicnode.com".to_string());
    let anvil = Anvil::new()
        .fork(&fork_rpc)
        .arg("--hardfork")
        .arg("osaka")
        .try_spawn()
        .expect("anvil");
    let url = anvil.endpoint();
    let dir = tempfile::tempdir().unwrap();
    let owner: PrivateKeySigner = OWNER_KEY.parse().unwrap();
    let operator: Address = OPERATOR_KEY.parse::<PrivateKeySigner>().unwrap().address();
    let safe: Address = SAFE.parse().unwrap();
    let module: Address = MODULE.parse().unwrap();
    let usdc: Address = USDC.parse().unwrap();

    // On chain: the test key becomes an owner (threshold 1), Orbit's operator
    // is added, a USDC feed route registered, 1000 USDC in the Safe.
    let chain = alloy::providers::ProviderBuilder::new()
        .connect_http(url.parse().unwrap())
        .erased();
    impersonated_send(
        &chain,
        safe,
        safe,
        ISafeOwners::addOwnerWithThresholdCall {
            owner: owner.address(),
            threshold: U256::from(1u64),
        }
        .abi_encode(),
    )
    .await;
    impersonated_send(
        &chain,
        safe,
        module,
        IMakinaXModule::addOperatorCall {
            newOperator: operator,
        }
        .abi_encode(),
    )
    .await;
    impersonated_send(
        &chain,
        safe,
        module,
        crate::chain::module::IOracleRegistry::setFeedRouteCall {
            token: usdc,
            feed1: "0x8fFfFfd4AfB6115b954Bd326cbe7B4BA576818f6"
                .parse()
                .unwrap(),
            stalenessThreshold1: U256::from(259_200u64),
            feed2: Address::ZERO,
            stalenessThreshold2: U256::ZERO,
        }
        .abi_encode(),
    )
    .await;
    impersonated_send(
        &chain,
        USDC_WHALE.parse().unwrap(),
        usdc,
        IERC20::transferCall {
            to: safe,
            amount: U256::from(1_000_000_000u64),
        }
        .abi_encode(),
    )
    .await;
    let owners = ISafeOwners::new(safe, &chain)
        .getOwners()
        .call()
        .await
        .unwrap();
    let threshold: u64 = ISafeOwners::new(safe, &chain)
        .getThreshold()
        .call()
        .await
        .unwrap()
        .to();
    assert!(owners.contains(&owner.address()));

    // Orbit: dev mode on the fork, a per-chain mandate whose review line is
    // $250 per action, the owners recorded.
    let mandate = dir.path().join("mandate.toml");
    std::fs::write(
        &mandate,
        r#"
[mandate]
version = 1
machine = "uniswap-x-filler"

[caps]
per_tx = "500"
daily_deployment = "2000"

[cadence]
max_actions_per_hour = 20
max_actions_per_day = 40

[review]
mode = "explicit_approval"
above_per_tx = "250"
above_daily = "1000"

[scope]
allow_debt_positions = false
"#
        .replace("mode = \"explicit_approval\"", review),
    )
    .unwrap();
    // A live target needs a keystore signer: Orbit's operator key, encrypted.
    let keys = dir.path().join("keys");
    std::fs::create_dir_all(&keys).unwrap();
    let op_bytes = alloy::hex::decode(OPERATOR_KEY.trim_start_matches("0x")).unwrap();
    PrivateKeySigner::encrypt_keystore(
        &keys,
        &mut rand::thread_rng(),
        op_bytes,
        b"fork-pass",
        Some("operator.json"),
    )
    .unwrap();
    let keystore = keys.join("operator.json");
    // Orbit's own keystores record their public address (the wizard does).
    let mut doc: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&keystore).unwrap()).unwrap();
    doc["address"] = serde_json::json!(alloy::hex::encode(operator));
    std::fs::write(&keystore, serde_json::to_vec(&doc).unwrap()).unwrap();
    let passphrase = dir.path().join("passphrase");
    std::fs::write(&passphrase, "fork-pass").unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&passphrase, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::set_permissions(&keystore, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let rootfile = e2e_accounts::legacy_rootfile_for(&SAFE, dir.path());
    let rootfile = rootfile.display();
    let toml_cfg = format!(
        r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"
dev_mode = true
staleness_file = "{staleness}"

[owner]
port = 0
token_file = "{token}"

[signer]
type = "keystore"
path = "{keystore}"
passphrase_file = "{passphrase}"

[rpc_urls]
mainnet = "{url}"

[safes.uniswap-x-filler]
chain = "mainnet"
safe = "{SAFE}"
module = "{MODULE}"
rootfile = "local:{rootfile}"
default_context = true
mandate_path = "{mandate}"
guardian_address = "{GUARDIAN}"
"#,
        db = dir.path().join("e2e.db").display(),
        audit = dir.path().join("audit.jsonl").display(),
        staleness = dir.path().join("staleness.json").display(),
        token = dir.path().join("owner-token").display(),
        mandate = mandate.display(),
        keystore = keystore.display(),
        passphrase = passphrase.display(),
    );
    let mut settings: crate::settings::Settings = toml::from_str(&toml_cfg).unwrap();
    settings.state_dir = Some(dir.path().to_path_buf());
    settings.config_path = Some(dir.path().join("config.toml"));
    // Protection comes before the first action: here it was seen live for
    // this Safe, module and guardian (the marker the watchdog's check writes).
    let marker_dir = dir.path().join("protection-established");
    std::fs::create_dir_all(&marker_dir).unwrap();
    std::fs::write(
        marker_dir.join(format!("{}.json", alloy::hex::encode("uniswap-x-filler"))),
        serde_json::json!({
            "chain_id": 1, "safe": safe, "module": module,
            "guardian": GUARDIAN.parse::<Address>().unwrap(),
            "seen_live_unix": chrono::Utc::now().timestamp(),
        })
        .to_string(),
    )
    .unwrap();
    let pin = OwnerPin::new(1, safe, &owners, threshold, PinSource::Reference).unwrap();
    owner_pin::save_first(dir.path(), "mainnet", &pin).unwrap();
    // The fork plays mainnet: Orbit's reference connections are pointed at
    // it, so the live-send gate's spot check agrees with the configured one.
    crate::onboard::reference_rpc::set_test_references(vec![url.clone(), url.clone()]);
    let svc = super::Service::new(settings).await.unwrap();
    let ctx = svc.pipeline();
    let machine = "uniswap-x-filler";
    let cfg = ctx.settings.machines[machine].clone();
    let provider = ctx.providers.get("mainnet").unwrap();
    let _ = crate::portfolio::refresh_snapshot(
        machine,
        &cfg,
        ctx.lib(machine).unwrap(),
        provider,
        None,
        &ctx.indexer,
        60,
    )
    .await
    .unwrap();

    // The live Safe also holds tokens no feed prices (tokenized stocks), which
    // make its value unverifiable and the breaker refuse increases. On the
    // fork they leave the Safe, and the reading is taken again.
    let first = ctx
        .indexer
        .lock()
        .unwrap()
        .latest_snapshot(machine)
        .unwrap()
        .unwrap();
    let balances: serde_json::Value = serde_json::from_str(&first.balances_json).unwrap();
    for b in balances.as_array().into_iter().flatten() {
        let unpriced = !b["pricing_issue"].is_null();
        let token = b["address"].as_str().or_else(|| b["token"].as_str());
        if let (true, Some(token)) = (unpriced, token) {
            let token: Address = token.parse().unwrap();
            // Share-based tokens can leave dust after one transfer.
            for _ in 0..4 {
                let held = IERC20::new(token, &chain)
                    .balanceOf(safe)
                    .call()
                    .await
                    .unwrap();
                if held == U256::ZERO {
                    break;
                }
                println!("moving unpriced {token} ({held}) out of the fork Safe");
                impersonated_send(
                    &chain,
                    safe,
                    token,
                    IERC20::transferCall {
                        to: Address::repeat_byte(0xde),
                        amount: held,
                    }
                    .abi_encode(),
                )
                .await;
            }
            // Share rounding can leave 1 unit that never transfers: on this
            // fork only, the token answers zero to everything.
            let left = IERC20::new(token, &chain)
                .balanceOf(safe)
                .call()
                .await
                .unwrap();
            if left > U256::ZERO {
                println!("token {token} keeps {left}: zeroed on the fork");
                let _: serde_json::Value = chain
                    .raw_request("anvil_setCode".into(), (token, "0x60206000f3"))
                    .await
                    .expect("setCode");
            }
        }
    }
    let _ = crate::portfolio::refresh_snapshot(
        machine,
        &cfg,
        ctx.lib(machine).unwrap(),
        provider,
        None,
        &ctx.indexer,
        60,
    )
    .await
    .unwrap();
    let snap = ctx
        .indexer
        .lock()
        .unwrap()
        .latest_snapshot(machine)
        .unwrap();
    println!(
        "snapshot: nav={:?} block={:?} warnings={:?}",
        snap.as_ref().map(|r| r.nav.clone()),
        snap.as_ref().map(|r| r.block),
        snap.as_ref().map(|r| r.warnings_json.clone())
    );
    let _ = machine;
    Fork {
        _anvil: anvil,
        dir,
        svc,
        ctx,
        chain,
        owner,
        operator,
        safe,
        usdc,
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "spawns an anvil mainnet fork; run with --ignored"]
async fn approve_review_fork_signed_from_chat_executes() {
    if !e2e_accounts::configured(&[&SAFE, &MODULE]) {
        return;
    }
    let Fork {
        _anvil,
        dir,
        svc,
        ctx,
        chain,
        owner,
        operator,
        safe,
        usdc,
    } = fork_setup().await;
    let machine = "uniswap-x-filler";
    // A 300 USDC supply: above the $250 review line, inside the caps.
    let sim = pipeline::simulate_with_policy(
        &ctx,
        machine,
        &supply_call("300000000"),
        Some(SimBackend::Fork),
        operator,
        ExecTarget::Mainnet,
        &crate::writes::timings::StallMarker::new(),
    )
    .await
    .unwrap();
    assert_eq!(
        sim.policy.as_ref().unwrap()["verdict"],
        "needs_review",
        "{}",
        sim.policy.as_ref().unwrap()
    );
    let out = pipeline::execute_with_policy(
        &ctx,
        machine,
        &supply_call("300000000"),
        ExecuteArgsCore {
            sim_receipt: sim.sim_receipt.id.clone(),
            idempotency_key: "arf-1".into(),
            initiator: "agent".into(),
            target: ExecTarget::Mainnet,
        },
        &crate::writes::timings::StallMarker::new(),
    )
    .await
    .unwrap();
    let ExecOutcome::PendingConfirmation { pending_id, .. } = out else {
        panic!("expected a review")
    };
    let args = |confirm: Option<&str>, signature: Option<&str>| {
        Parameters(OwnerSignedStepArgs {
            step: "approve_review".into(),
            safe: None,
            pending_id: Some(pending_id.clone()),
            confirm: confirm.map(str::to_owned),
            signature: signature.map(str::to_owned),
            signer_address: None,
        })
    };
    let sign = |message: String| {
        let owner = owner.clone();
        async move {
            let sig = owner.sign_message(message.as_bytes()).await.unwrap();
            format!("0x{}", alloy::hex::encode(sig.as_bytes()))
        }
    };

    // 1. The owner reads the decoded action.
    let asked = body(&svc.owner_signed_step(args(None, None)).await.unwrap());
    let message = asked["message_to_sign"].as_str().unwrap().to_string();
    println!("signed message:\n{message}");
    for words in [
        "Protocol: aavev3",
        "amount to deposit: ",
        "Limit: your review line is $250",
        "amount to deposit: 300.00 USDC",
    ] {
        assert!(message.contains(words), "{words}: {message}");
    }
    // 2. A call changed after the ask: refused, nothing runs.
    let confirm = asked["confirm"].as_str().unwrap().to_string();
    let signed = sign(message.clone()).await;
    let original = ctx
        .indexer
        .lock()
        .unwrap()
        .get_pending(&pending_id)
        .unwrap()
        .unwrap()
        .call_spec_json;
    ctx.indexer
        .lock()
        .unwrap()
        .replace_pending_call_for_tests(&pending_id, &original.replace("300000000", "400000000"))
        .unwrap();
    let e = svc
        .owner_signed_step(args(Some(&confirm), Some(&signed)))
        .await
        .unwrap_err();
    assert_eq!(code(&e), "confirmation_changed", "{e:?}");
    ctx.indexer
        .lock()
        .unwrap()
        .replace_pending_call_for_tests(&pending_id, &original)
        .unwrap();
    // 3. The operator's own key never counts.
    let asked = body(&svc.owner_signed_step(args(None, None)).await.unwrap());
    let confirm = asked["confirm"].as_str().unwrap().to_string();
    let message = asked["message_to_sign"].as_str().unwrap().to_string();
    let op_sig = {
        let k: PrivateKeySigner = OPERATOR_KEY.parse().unwrap();
        let sig = k.sign_message(message.as_bytes()).await.unwrap();
        format!("0x{}", alloy::hex::encode(sig.as_bytes()))
    };
    let e = svc
        .owner_signed_step(args(Some(&confirm), Some(&op_sig)))
        .await
        .unwrap_err();
    assert!(
        matches!(
            code(&e).as_str(),
            "operator_signature" | "owner_signature_invalid"
        ),
        "{e:?}"
    );
    // 4. The owner's signature over the exact action: it executes.
    let before = IERC20::new(usdc, &chain)
        .balanceOf(safe)
        .call()
        .await
        .unwrap();
    let asked = body(&svc.owner_signed_step(args(None, None)).await.unwrap());
    let confirm = asked["confirm"].as_str().unwrap().to_string();
    let signed = sign(asked["message_to_sign"].as_str().unwrap().to_string()).await;
    let ran = body(
        &svc.owner_signed_step(args(Some(&confirm), Some(&signed)))
            .await
            .unwrap(),
    );
    println!("approve_review result: {ran}");
    assert_eq!(ran["approved"], true, "{ran}");
    assert_eq!(ran["result"]["status"], "success", "{ran}");
    let row = ctx
        .indexer
        .lock()
        .unwrap()
        .get_pending(&pending_id)
        .unwrap()
        .unwrap();
    assert_eq!(row.status, "executed");
    let exec = ctx
        .indexer
        .lock()
        .unwrap()
        .get_execution(&pending_id)
        .unwrap()
        .unwrap();
    assert_eq!(exec.status, "success");
    // The on-chain effect: 300 USDC left the Safe for Aave.
    let after = IERC20::new(usdc, &chain)
        .balanceOf(safe)
        .call()
        .await
        .unwrap();
    assert_eq!(
        before - after,
        U256::from(300_000_000u64),
        "{before} -> {after}"
    );
    // The audit names the owner's signature.
    let audit = std::fs::read_to_string(dir.path().join("audit.jsonl")).unwrap();
    assert!(audit.contains("owner_signature"), "{audit}");
}

fn withdraw_call(amount: &str) -> CallSpec {
    CallSpec::ManagePosition {
        mgmt_action: "aavev3.withdraw_collateral.USDC".into(),
        mgmt_params: [(
            "amount_collateral_to_withdraw".to_string(),
            ParamValue::Str(amount.into()),
        )]
        .into_iter()
        .collect(),
        acct_action: None,
        acct_params: Default::default(),
    }
}

/// Does an Aave v3 full exit with `amount_collateral_to_withdraw
/// = 2^256 − 1` (Aave's "everything") pass Orbit's pipeline and policy, and
/// leave no aToken behind? Only if this passes may a guide recommend it.
///
/// Run:
///   ORBIT_E2E_RPC_MAINNET=<archive url> cargo test --lib --features write \
///     aave_max_withdraw_fork -- --ignored --nocapture
#[tokio::test(flavor = "multi_thread")]
#[ignore = "spawns an anvil mainnet fork; run with --ignored"]
async fn aave_max_withdraw_fork_exits_in_full() {
    if !e2e_accounts::configured(&[&SAFE, &MODULE]) {
        return;
    }
    let Fork {
        _anvil,
        dir: _dir,
        svc: _svc,
        ctx,
        chain,
        operator,
        safe,
        usdc,
        ..
    } = fork_setup().await;
    let machine = "uniswap-x-filler";
    // Aave v3 Ethereum aUSDC.
    let a_usdc: Address = "0x98C23E9d8f34FEFb1B7BD6a91B7FF122F4e16F5c"
        .parse()
        .unwrap();
    let bal = |token: Address| {
        let chain = chain.clone();
        async move {
            IERC20::new(token, &chain)
                .balanceOf(safe)
                .call()
                .await
                .unwrap()
        }
    };
    let run = |call: CallSpec, key: &'static str| {
        let ctx = ctx.clone();
        async move {
            let sim = pipeline::simulate_with_policy(
                &ctx,
                machine,
                &call,
                Some(SimBackend::Fork),
                operator,
                ExecTarget::Mainnet,
                &crate::writes::timings::StallMarker::new(),
            )
            .await
            .unwrap_or_else(|e| panic!("{key}: simulation refused: {e:?}"));
            println!("{key} policy: {}", sim.policy.as_ref().unwrap());
            let out = pipeline::execute_with_policy(
                &ctx,
                machine,
                &call,
                ExecuteArgsCore {
                    sim_receipt: sim.sim_receipt.id.clone(),
                    idempotency_key: key.into(),
                    initiator: "agent".into(),
                    target: ExecTarget::Mainnet,
                },
                &crate::writes::timings::StallMarker::new(),
            )
            .await
            .unwrap_or_else(|e| panic!("{key}: execution refused: {e:?}"));
            let ExecOutcome::Executed(r) = out else {
                panic!("{key}: held for review")
            };
            println!("{key} result: {r:?}");
        }
    };
    // 100 USDC in (under the review line), then everything out.
    run(supply_call("100000000"), "aave-max-in").await;
    let supplied = bal(a_usdc).await;
    assert!(supplied >= U256::from(100_000_000u64), "aUSDC {supplied}");
    let usdc_before = bal(usdc).await;
    run(withdraw_call(&U256::MAX.to_string()), "aave-max-out").await;
    let left = bal(a_usdc).await;
    let usdc_after = bal(usdc).await;
    println!("aUSDC {supplied} -> {left}; USDC {usdc_before} -> {usdc_after}");
    assert_eq!(left, U256::ZERO, "a max withdrawal leaves no aToken");
    assert!(usdc_after - usdc_before >= supplied - U256::from(1u64));
}
