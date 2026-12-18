//! On a fork of Base: one owner signature for the spending plan and the first
//! limits before the Safe exists, answered on the owner page, then the Safe
//! created at exactly the signed address and covered with no second signature.
//!
//! Orbit reads a Safe not created yet on its compiled-in reference connection
//! (the public Base network, not this fork). The pinned factory and the empty
//! predicted address read the same on both; a contract deployed only on the fork
//! is invisible there, so the "contract already at the address" checks run
//! against the fork directly through `check_predicted` (the same function the
//! verifier calls).
//!
//! Run (on the pinned Base Anvil, never a floating anvil):
//!   ORBIT_E2E_BASE_ANVIL=/path/to/orbit-base-anvil \
//!   ORBIT_E2E_RPC_BASE=https://mainnet.base.org \
//!   cargo test --test e2e_quick_setup --features write -- --ignored \
//!     setup_approval --nocapture --test-threads=1

use alloy::network::EthereumWallet;
use alloy::primitives::{Address, U256, keccak256};
use alloy::providers::{Provider, ProviderBuilder};
use alloy::signers::{Signer as _, local::PrivateKeySigner};

use orbit_mcp::onboard::deploy::{self, SafeSeed};
use orbit_mcp::onboard::quick_setup::{
    QuickSetupInputs, QuickSetupState, Receipt, Store, proxy_creation_code,
};
use orbit_mcp::onboard::setup_approval as sa;

/// Anvil's vector #0: a test key, never a real wallet.
const OWNER_KEY: &str = "0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80";
/// Anvil's vector #1, pays for the fixture transactions.
const PAYER_KEY: &str = "0x59c6995e998f97a5a0044966f0945389dc9e86dae88c7a8412f4603b6b78690d";

// `setup` takes 8 parameters; that is Safe's ABI, not a choice.
#[allow(clippy::too_many_arguments)]
mod fork_abi {
    alloy::sol! {
    #[sol(rpc)]
    interface IForkSafe {
        function getOwners() external view returns (address[]);
        function getThreshold() external view returns (uint256);
        function swapOwner(address prevOwner, address oldOwner, address newOwner) external;
        function setup(
            address[] owners, uint256 threshold, address to, bytes data,
            address fallbackHandler, address paymentToken, uint256 payment,
            address paymentReceiver
        ) external;
    }
    }
}
use fork_abi::IForkSafe;

/// A Base fork on the pinned Base Anvil (`RC23_BASE_ANVIL` or
/// `ORBIT_E2E_BASE_ANVIL`), the same as `setup_approval_acc.rs`.
fn fork() -> alloy::node_bindings::AnvilInstance {
    crate::setup_approval_acc::pinned_fork("base")
}

fn inputs(store: &Store, chain: &str, signers: &[Address]) {
    store
        .put(&Receipt {
            state: QuickSetupState::CollectInputs,
            chain: chain.into(),
            predicted: None,
            actual: None,
            detail: Default::default(),
            expected_owners: None,
            inputs: Some(QuickSetupInputs {
                signers: signers.to_vec(),
                threshold: 1,
                tier: None,
                preset: Some("cautious".into()),
                balance_anchor: Some("10000".into()),
                allow_debt: Some(false),
            }),
        })
        .unwrap();
}

/// The pinned factory creates the Safe at exactly the predicted address with
/// the seed's owners; `setup` can't run again (GS200); once an owner is swapped
/// on chain the address no longer counts as the owner's; an older install's
/// seed is refused.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the pinned Anvil and a Base archive RPC"]
async fn setup_approval_predicted_safe_checks_on_a_base_fork() {
    let anvil = fork();
    let owner: PrivateKeySigner = OWNER_KEY.parse().unwrap();
    let payer: PrivateKeySigner = PAYER_KEY.parse().unwrap();
    let operator = PrivateKeySigner::random().address();
    let reader: orbit_mcp::chain::provider::RootProvider = ProviderBuilder::new()
        .connect_http(anvil.endpoint().parse().unwrap())
        .erased();
    let signed = ProviderBuilder::new()
        .with_simple_nonce_management()
        .wallet(EthereumWallet::from(payer))
        .connect_http(anvil.endpoint().parse().unwrap())
        .erased();
    let code = proxy_creation_code(&reader).await.expect("factory code");
    assert_eq!(
        keccak256(&code),
        deploy::PROXY_CREATION_CODE_HASH,
        "pinned factory"
    );
    // The factory is not a proxy: its EIP-1967 implementation slot is empty.
    let slot = U256::from_be_bytes(
        alloy::primitives::b256!(
            "360894a13ba1a3210667c828492db98dca3e2076cc3735a920a3ca505d382bbc"
        )
        .0,
    );
    assert_eq!(
        reader
            .get_storage_at(deploy::SAFE_PROXY_FACTORY, slot)
            .await
            .unwrap(),
        U256::ZERO
    );
    let seed = SafeSeed::new(vec![owner.address()], 1, operator).unwrap();
    let predicted = seed.predict_pinned(&code).unwrap();
    assert!(reader.get_code_at(predicted).await.unwrap().is_empty());
    assert_eq!(sa::check_predicted(&seed, &code, predicted, None), Ok(()));
    assert_eq!(
        sa::check_predicted(&seed, &code, Address::repeat_byte(0x42), None),
        Err(sa::ADDRESS_CHANGED)
    );
    // An older install's seed (its Safe was created owned by the agent).
    let earlier = seed
        .clone()
        .with_earlier_safes([deploy::legacy_operator_safe(&code, operator)]);
    assert_eq!(
        sa::check_predicted(&earlier, &code, earlier.predict(&code), None),
        Err(sa::EARLIER_INSTALL)
    );

    // Created through the pinned factory, unmodified: still the owner's.
    let receipt =
        orbit_mcp::onboard::executor::perform_safe_deployment(&signed, &reader, "base", &seed, &[])
            .await
            .expect("deployed");
    assert_eq!(
        receipt.actual,
        Some(predicted),
        "created at exactly the signed address"
    );
    let safe = IForkSafe::new(predicted, &reader);
    let owners = safe.getOwners().call().await.unwrap();
    let threshold = safe.getThreshold().call().await.unwrap();
    assert_eq!(
        sa::check_predicted(&seed, &code, predicted, Some((&owners, threshold))),
        Ok(())
    );
    // GS200: `setup` can't run again on the deployed proxy.
    let again = IForkSafe::new(predicted, &signed)
        .setup(
            vec![Address::repeat_byte(0x66)],
            U256::from(1),
            Address::ZERO,
            Default::default(),
            Address::ZERO,
            Address::ZERO,
            U256::ZERO,
            Address::ZERO,
        )
        .call()
        .await;
    assert!(again.is_err(), "setup runs once");

    // The owner swaps an owner on chain: the address is no longer theirs
    // as recorded.
    let _: () = reader
        .raw_request("anvil_impersonateAccount".into(), (predicted,))
        .await
        .unwrap();
    let _: () = reader
        .raw_request(
            "anvil_setBalance".into(),
            (predicted, U256::from(10u64).pow(U256::from(18u64))),
        )
        .await
        .unwrap();
    let swap = IForkSafe::new(predicted, &reader)
        .swapOwner(
            Address::with_last_byte(1),
            owner.address(),
            Address::repeat_byte(0x77),
        )
        .from(predicted)
        .send()
        .await
        .expect("swap sent")
        .get_receipt()
        .await
        .expect("swap mined");
    assert!(swap.status());
    let owners = safe.getOwners().call().await.unwrap();
    assert_eq!(
        sa::check_predicted(&seed, &code, predicted, Some((&owners, threshold))),
        Err(sa::OWNED_BY_OTHERS)
    );
}

/// First setup before Base exists. Chat can show the combined approval but not
/// answer it; the owner page does, with one owner signature: first limits
/// active, plan approved. The Safe is then created at exactly the signed
/// address, and once configured the fleet is Global, covered with no second
/// signature.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the pinned Anvil, a Base archive RPC and Base's public reference RPC"]
async fn setup_approval_first_setup_on_the_owner_page_on_a_base_fork() {
    let anvil = fork();
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().to_path_buf();
    let cfg = state.join("config.toml");
    let write_config = |safe: Option<Address>| {
        // Before the Safe exists, setup's placeholder (no address); after,
        // the Safe under its setup name, as setup writes it.
        let safes = match safe {
            Some(s) => format!(
                "\n[safes.base-safe]\nchain = \"base\"\nsafe = \"{s:?}\"\nmodule = \"0x00000000000000000000000000000000000000a1\"\ndefault_context = true\n"
            ),
            None => "\n[safes.my-safe]\nchain = \"base\"\nsafe = \"0x0000000000000000000000000000000000000000\"\nmodule = \"0x0000000000000000000000000000000000000000\"\ndefault_context = true\n".to_string(),
        };
        std::fs::write(
            &cfg,
            format!(
                "[mcp]\nposition_index_db = \"{db}\"\naudit_log = \"{audit}\"\n\n[owner]\nport = 0\ntoken_file = \"{token}\"\n\n[packages]\nprivate_beta = false\n\n[rpc_urls]\nbase = \"{url}\"\n{safes}",
                db = state.join("t.db").display(),
                audit = state.join("audit.jsonl").display(),
                token = state.join("owner-token").display(),
                url = anvil.endpoint(),
            ),
        )
        .unwrap();
    };
    write_config(None);
    let settings = || {
        let mut s = orbit_mcp::settings::Settings::load_from(&cfg).unwrap();
        // Fork harnesses skip the Terms like the access code.
        s.packages.terms_gate = false;
        s.state_dir = Some(state.clone());
        s.owner.token_file = state.join("owner-token");
        s.config_path = Some(cfg.clone());
        s
    };
    orbit_mcp::owner::load_or_create_token(&state.join("owner-token")).unwrap();
    let ks = orbit_mcp::cli::call_tool(
        settings(),
        "create_operator_keystore",
        serde_json::json!({}),
    )
    .await
    .expect("keystore");
    let operator: Address = ks["address"].as_str().unwrap().parse().unwrap();
    let owner: PrivateKeySigner = OWNER_KEY.parse().unwrap();
    let store = Store::new(state.join("quick-setup"));
    // The prepared setup plan, which fixes the new Safe's currency.
    orbit_mcp::onboard::setup_plan::record(
        &state,
        "base",
        &orbit_mcp::onboard::setup_plan::default_for_chain("base").unwrap(),
    )
    .unwrap();
    inputs(&store, "base", &[owner.address()]);
    let reader: orbit_mcp::chain::provider::RootProvider = ProviderBuilder::new()
        .connect_http(anvil.endpoint().parse().unwrap())
        .erased();
    let code = proxy_creation_code(&reader).await.unwrap();
    let seed = SafeSeed::new(vec![owner.address()], 1, operator).unwrap();
    let predicted = seed.predict_pinned(&code).unwrap();

    // The spending plan waiting for approval: the guardian's gas on Base,
    // for the Safe at its predicted address.
    let key = orbit_mcp::owner::funding_plan_approval_key(&settings()).unwrap();
    let now = chrono::Utc::now().timestamp();
    let line = orbit_mcp::onboard::funding_plan::Line {
        id: "guardian:base".into(),
        kind: orbit_mcp::onboard::funding_plan::Kind::Guardian,
        chain: "base".into(),
        chain_id: 8453,
        from_chain: "base".into(),
        recipient: Some(Address::repeat_byte(2)),
        endpoint: None,
        safe_address: Some(predicted),
        amount_cap: U256::from(300u64),
        deliver_cap: None,
        fee_cap: U256::from(20u64),
        reserve_kept: U256::from(200u64),
        gas_ceiling: Some(U256::from(10u64)),
        relay_fee_cap: None,
        top_up: None,
    };
    let record = orbit_mcp::onboard::funding_plan::Record::new(
        orbit_mcp::onboard::funding_plan::Terms::new(operator, vec![line], now),
    )
    .unwrap();
    orbit_mcp::onboard::funding_plan::replace(&state, &key, &record, |_| Ok(())).unwrap();

    // Chat shows it but the owner answers on the page.
    let asked = orbit_mcp::cli::call_tool(
        settings(),
        "present_setup_approval_for_signing",
        serde_json::json!({}),
    )
    .await
    .expect("presented");
    assert_eq!(asked["answer_on"], "owner_page", "{asked}");
    assert!(asked["mandate"].as_array().is_some_and(|r| !r.is_empty()));

    // The owner page asks and answers.
    let service = orbit_mcp::tools::Service::new_cli(settings())
        .await
        .unwrap();
    let port = orbit_mcp::owner::spawn(orbit_mcp::owner::Substrate::Orbit(service), 0)
        .await
        .unwrap();
    let token = std::fs::read_to_string(state.join("owner-token")).unwrap();
    let base = format!("http://127.0.0.1:{port}");
    let client = reqwest::Client::new();
    let post = |route: &str, body: serde_json::Value| {
        client
            .post(format!("{base}{route}"))
            .header("origin", &base)
            .bearer_auth(token.trim())
            .json(&body)
            .send()
    };
    let q: serde_json::Value = post(
        orbit_mcp::owner::SETUP_APPROVAL_QUESTION,
        serde_json::json!({}),
    )
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    let message = q["message_to_sign"]
        .as_str()
        .expect("the combined text")
        .to_string();
    println!("{message}");
    assert!(message.starts_with(sa::FIRST_LINE));
    assert!(message.contains("Base (8453, not created yet)"));
    assert!(
        message.contains("\nLimits v1: at most ")
            && message.contains(", counted in US dollars; your other first limits as shown to you")
    );
    assert!(q["mandate"].as_array().is_some_and(|r| !r.is_empty()));
    assert_eq!(
        q["check_code_parts"]["safes"][0]["owners"],
        serde_json::json!([owner.address().to_checksum(None)])
    );
    let sig = owner.sign_message(message.as_bytes()).await.unwrap();
    let r = post(
        orbit_mcp::owner::SETUP_APPROVAL_APPROVE,
        serde_json::json!({
            "confirm": q["confirm"],
            "signature": format!("0x{}", alloy::primitives::hex::encode(sig.as_bytes())),
        }),
    )
    .await
    .unwrap();
    let out: serde_json::Value = r.json().await.unwrap();
    assert_eq!(out["status"], "approved", "{out}");
    assert_eq!(out["plan"]["status"], "active", "{out}");

    // The setup step is covered by the approved address.
    let view = orbit_mcp::policy::MandateRegistry::new(&settings())
        .active_global()
        .expect("limits active");
    assert!(matches!(
        orbit_mcp::onboard::add_chain::may_skip_mandate_in(
            Some(&view),
            "base-safe",
            Some((&state, operator))
        ),
        orbit_mcp::onboard::add_chain::MandateSkip::Covered
    ));

    // Created at exactly the signed address, then configured: Global, and
    // the signed limits name it.
    let payer: PrivateKeySigner = PAYER_KEY.parse().unwrap();
    let signed = ProviderBuilder::new()
        .with_simple_nonce_management()
        .wallet(EthereumWallet::from(payer))
        .connect_http(anvil.endpoint().parse().unwrap())
        .erased();
    let receipt =
        orbit_mcp::onboard::executor::perform_safe_deployment(&signed, &reader, "base", &seed, &[])
            .await
            .expect("deployed");
    assert_eq!(receipt.actual, Some(predicted));
    write_config(Some(predicted));
    let registry = orbit_mcp::policy::MandateRegistry::new(&settings());
    let view = registry.active_global().unwrap();
    assert!(orbit_mcp::policy::g1_runtime::names_safe(
        &view,
        "base-safe"
    ));
    assert_eq!(
        registry.schema_state(),
        orbit_mcp::policy::g1_runtime::SchemaState::Global
    );
    orbit_mcp::policy::overlay_scope::validate_settings(&view, &settings()).unwrap();
}

/// On forks of Base and HyperEVM: one owner signature approves a plan and
/// first limits naming the Safe on both networks before either exists (a fresh
/// install: one address for both). Base is created first, so a Safe-deployed
/// receipt sits at exactly the address the HyperEVM Safe will get. HyperEVM
/// must still read as not created yet (set aside, counting nothing, the fleet
/// Global with no freeze), and once created there at exactly the signed
/// address it is covered with no second signature.
///
/// A true add-network can't run through the tools on any fork pair: the
/// combined approval reads the existing Safe's owners on Orbit's compiled-in
/// reference connections, where a fork-only Safe is absent.
///
/// Run:
///   ORBIT_E2E_BASE_ANVIL=/path/to/orbit-base-anvil \
///   ORBIT_E2E_RPC_BASE=https://mainnet.base.org \
///   ORBIT_E2E_RPC_HYPEREVM=https://rpc.hyperliquid.xyz/evm \
///   cargo test --test e2e_quick_setup --features write -- --ignored \
///     setup_approval_two_networks --nocapture --test-threads=1
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the pinned Anvil, Base and HyperEVM RPCs and their public reference RPCs"]
async fn setup_approval_two_networks_base_then_hyperevm_at_one_address() {
    tokio::time::timeout(
        std::time::Duration::from_secs(420),
        two_networks_base_then_hyperevm(),
    )
    .await
    .expect("the scenario finishes within its bound");
}

async fn two_networks_base_then_hyperevm() {
    // The pinned Anvil: Base mode on Base, plain on HyperEVM.
    let base_fork = crate::setup_approval_acc::pinned_fork("base");
    let hyper_fork = crate::setup_approval_acc::pinned_fork("hyperevm");
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().to_path_buf();
    let cfg = state.join("config.toml");
    let module = |b: u8| format!("0x00000000000000000000000000000000000000{b:02x}");
    let write_config = |safes: &[(&str, &str, Address, u8)]| {
        let mut blocks = String::new();
        if safes.is_empty() {
            blocks.push_str("\n[safes.my-safe]\nchain = \"base\"\nsafe = \"0x0000000000000000000000000000000000000000\"\nmodule = \"0x0000000000000000000000000000000000000000\"\ndefault_context = true\n");
        }
        for (i, (name, chain, safe, m)) in safes.iter().enumerate() {
            blocks.push_str(&format!(
                "\n[safes.{name}]\nchain = \"{chain}\"\nsafe = \"{safe:?}\"\nmodule = \"{}\"\n{}",
                module(*m),
                if i == 0 {
                    "default_context = true\n"
                } else {
                    ""
                }
            ));
        }
        std::fs::write(
            &cfg,
            format!(
                "[mcp]\nposition_index_db = \"{db}\"\naudit_log = \"{audit}\"\n\n[owner]\nport = 0\ntoken_file = \"{token}\"\n\n[packages]\nprivate_beta = false\n\n[rpc_urls]\nbase = \"{base}\"\nhyperevm = \"{hyper}\"\n{blocks}",
                db = state.join("t.db").display(),
                audit = state.join("audit.jsonl").display(),
                token = state.join("owner-token").display(),
                base = base_fork.endpoint(),
                hyper = hyper_fork.endpoint(),
            ),
        )
        .unwrap();
    };
    write_config(&[]);
    let settings = || {
        let mut s = orbit_mcp::settings::Settings::load_from(&cfg).unwrap();
        // Fork harnesses skip the Terms like the access code.
        s.packages.terms_gate = false;
        s.state_dir = Some(state.clone());
        s.owner.token_file = state.join("owner-token");
        s.config_path = Some(cfg.clone());
        s
    };
    orbit_mcp::owner::load_or_create_token(&state.join("owner-token")).unwrap();
    let ks = orbit_mcp::cli::call_tool(
        settings(),
        "create_operator_keystore",
        serde_json::json!({}),
    )
    .await
    .expect("keystore");
    let operator: Address = ks["address"].as_str().unwrap().parse().unwrap();
    let owner: PrivateKeySigner = OWNER_KEY.parse().unwrap();
    let store = Store::new(state.join("quick-setup"));
    // Each network's prepared setup plan fixes its new Safe's currency.
    for chain in ["base", "hyperevm"] {
        let mut ids = orbit_mcp::onboard::setup_plan::required_package_ids(
            orbit_mcp::chain::chain_id_for(chain).unwrap(),
        );
        if ids.is_empty() {
            ids = orbit_mcp::onboard::setup_plan::required_package_ids(8453);
        }
        orbit_mcp::onboard::setup_plan::record(
            &state,
            chain,
            &orbit_mcp::onboard::setup_plan::SetupPlan {
                package_ids: ids,
                proposal_transport: orbit_mcp::onboard::setup_plan::default_transport(chain),
            },
        )
        .unwrap();
        inputs(&store, chain, &[owner.address()]);
    }
    let base_reader: orbit_mcp::chain::provider::RootProvider = ProviderBuilder::new()
        .connect_http(base_fork.endpoint().parse().unwrap())
        .erased();
    let hyper_reader: orbit_mcp::chain::provider::RootProvider = ProviderBuilder::new()
        .connect_http(hyper_fork.endpoint().parse().unwrap())
        .erased();
    let code = proxy_creation_code(&base_reader).await.unwrap();
    assert_eq!(
        keccak256(proxy_creation_code(&hyper_reader).await.unwrap()),
        keccak256(&code),
        "the same pinned factory on both networks"
    );
    let seed = SafeSeed::new(vec![owner.address()], 1, operator).unwrap();
    let at = seed.predict_pinned(&code).unwrap();

    // The plan: the guardian's gas on both networks, for the Safe at its
    // one predicted address.
    let key = orbit_mcp::owner::funding_plan_approval_key(&settings()).unwrap();
    let now = chrono::Utc::now().timestamp();
    let line = |chain: &str, chain_id: u64| orbit_mcp::onboard::funding_plan::Line {
        id: format!("guardian:{chain}"),
        kind: orbit_mcp::onboard::funding_plan::Kind::Guardian,
        chain: chain.into(),
        chain_id,
        from_chain: chain.into(),
        recipient: Some(Address::repeat_byte(2)),
        endpoint: None,
        safe_address: Some(at),
        amount_cap: U256::from(300u64),
        deliver_cap: None,
        fee_cap: U256::from(20u64),
        reserve_kept: U256::from(200u64),
        gas_ceiling: Some(U256::from(10u64)),
        relay_fee_cap: None,
        top_up: None,
    };
    let record = orbit_mcp::onboard::funding_plan::Record::new(
        orbit_mcp::onboard::funding_plan::Terms::new(
            operator,
            vec![line("base", 8453), line("hyperevm", 999)],
            now,
        ),
    )
    .unwrap();
    orbit_mcp::onboard::funding_plan::replace(&state, &key, &record, |_| Ok(())).unwrap();

    // One signature, on the owner page.
    let service = orbit_mcp::tools::Service::new_cli(settings())
        .await
        .unwrap();
    let port = orbit_mcp::owner::spawn(orbit_mcp::owner::Substrate::Orbit(service), 0)
        .await
        .unwrap();
    let token = std::fs::read_to_string(state.join("owner-token")).unwrap();
    let origin = format!("http://127.0.0.1:{port}");
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(120))
        .build()
        .unwrap();
    let post = |route: &str, body: serde_json::Value| {
        client
            .post(format!("{origin}{route}"))
            .header("origin", &origin)
            .bearer_auth(token.trim())
            .json(&body)
            .send()
    };
    let q: serde_json::Value = post(
        orbit_mcp::owner::SETUP_APPROVAL_QUESTION,
        serde_json::json!({}),
    )
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    let message = q["message_to_sign"]
        .as_str()
        .unwrap_or_else(|| panic!("the combined text: {q}"))
        .to_string();
    println!("{message}");
    // A fresh install: one address line for both networks.
    assert!(message.contains(&at.to_checksum(None)), "{message}");
    assert!(
        message.contains("Base (8453, not created yet)"),
        "{message}"
    );
    assert!(
        message.contains("HyperEVM (999, not created yet)"),
        "{message}"
    );
    let sig = owner.sign_message(message.as_bytes()).await.unwrap();
    let out: serde_json::Value = post(
        orbit_mcp::owner::SETUP_APPROVAL_APPROVE,
        serde_json::json!({
            "confirm": q["confirm"],
            "signature": format!("0x{}", alloy::primitives::hex::encode(sig.as_bytes())),
        }),
    )
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(out["status"], "approved", "{out}");

    // Base is created first, at the one address, and its receipt kept as
    // setup keeps it.
    let payer: PrivateKeySigner = PAYER_KEY.parse().unwrap();
    let base_signer = ProviderBuilder::new()
        .with_simple_nonce_management()
        .wallet(EthereumWallet::from(payer.clone()))
        .connect_http(base_fork.endpoint().parse().unwrap())
        .erased();
    let receipt = orbit_mcp::onboard::executor::perform_safe_deployment(
        &base_signer,
        &base_reader,
        "base",
        &seed,
        &[],
    )
    .await
    .expect("Base Safe deployed");
    assert_eq!(receipt.actual, Some(at));
    store.put(&receipt).unwrap();
    write_config(&[("base-safe", "base", at, 0xa1)]);
    orbit_mcp::policy::registry::record_landed_at(
        &orbit_mcp::policy::registry::default_global_mandate_path_in(&state),
        &state,
        &settings(),
    );

    // The Base receipt at the same address is not the HyperEVM Safe. HyperEVM
    // is set aside (counts nothing, freezes nothing) and the fleet is Global.
    let registry = orbit_mcp::policy::MandateRegistry::new(&settings());
    let view = registry.active_global().expect("limits active");
    assert_eq!(view.mandate.safes, ["base-safe"], "{view:?}");
    let scope = view.overlay_scope.as_ref().unwrap();
    assert!(scope.pending.contains_key("hyperevm-safe"), "{scope:?}");
    let hyper_binding = scope.pending["hyperevm-safe"].clone();
    assert!(!orbit_mcp::policy::overlay_scope::predicted_ever_created(
        &state,
        &hyper_binding
    ));
    assert_eq!(
        registry.schema_state(),
        orbit_mcp::policy::g1_runtime::SchemaState::Global
    );
    orbit_mcp::policy::overlay_scope::validate_settings(&view, &settings()).unwrap();
    assert!(matches!(
        orbit_mcp::onboard::add_chain::may_skip_mandate_in(
            Some(&view),
            "hyperevm-safe",
            Some((&state, operator))
        ),
        orbit_mcp::onboard::add_chain::MandateSkip::Covered
    ));

    // HyperEVM created at exactly the signed address: covered, no second
    // signature.
    let hyper_signer = ProviderBuilder::new()
        .with_simple_nonce_management()
        .wallet(EthereumWallet::from(payer))
        .connect_http(hyper_fork.endpoint().parse().unwrap())
        .erased();
    let receipt = orbit_mcp::onboard::executor::perform_safe_deployment(
        &hyper_signer,
        &hyper_reader,
        "hyperevm",
        &seed,
        &[],
    )
    .await
    .expect("HyperEVM Safe deployed");
    assert_eq!(receipt.actual, Some(at));
    store.put(&receipt).unwrap();
    write_config(&[
        ("base-safe", "base", at, 0xa1),
        ("hyperevm-safe", "hyperevm", at, 0xa2),
    ]);
    let registry = orbit_mcp::policy::MandateRegistry::new(&settings());
    let view = registry.active_global().unwrap();
    assert!(orbit_mcp::policy::g1_runtime::names_safe(
        &view,
        "base-safe"
    ));
    assert!(orbit_mcp::policy::g1_runtime::names_safe(
        &view,
        "hyperevm-safe"
    ));
    assert!(view.overlay_scope.as_ref().unwrap().pending.is_empty());
    assert_eq!(
        registry.schema_state(),
        orbit_mcp::policy::g1_runtime::SchemaState::Global
    );
    orbit_mcp::policy::overlay_scope::validate_settings(&view, &settings()).unwrap();
    assert!(orbit_mcp::policy::overlay_scope::predicted_ever_created(
        &state,
        &hyper_binding
    ));
}
