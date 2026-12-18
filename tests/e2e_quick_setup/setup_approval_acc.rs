//! Fork acceptance scenarios, on the pinned Base Anvil (`RC23_BASE_ANVIL` or
//! `ORBIT_E2E_BASE_ANVIL`), the pinned factory and SafeL2 1.4.1.
//!
//! Harness boundaries, the same as `setup_approval.rs`:
//! - Orbit reads a Safe not created yet, and a contract signer, on its
//!   compiled-in reference connection (the public network), not the fork. A
//!   Safe created only on a fork is invisible there, so every scenario starts
//!   from a first setup (no Safe yet), which reads the same on both.
//! - The EIP-1271 signer is a real Safe on Base (1-of-1, owned by Anvil's
//!   public test key #0, Safe 1.3.0 with the compatibility fallback handler):
//!   the only kind of contract wallet both connections see.
//! - Time and crashes are made by the harness, never by product hooks: the
//!   plan's lifetime is set short in its signed terms, the configured
//!   connection is slowed by a relay in front of the fork, and a crash is the
//!   state a stopped process leaves, followed by a new process on that state.
//!
//! Run (all six):
//!   ORBIT_E2E_BASE_ANVIL=/path/to/orbit-base-anvil \
//!   ORBIT_E2E_RPC_BASE=https://mainnet.base.org \
//!   ORBIT_E2E_RPC_HYPEREVM=https://rpc.hyperliquid.xyz/evm \
//!   ORBIT_E2E_DOWNGRADE_BINARY=/path/to/older/orbit-mcp \
//!   cargo test --test e2e_quick_setup --features write -- --ignored \
//!     setup_approval_acc --nocapture --test-threads=1

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use alloy::network::EthereumWallet;
use alloy::primitives::{Address, B256, U256, address};
use alloy::providers::{Provider, ProviderBuilder};
use alloy::signers::{Signer as _, local::PrivateKeySigner};
use serde_json::{Value, json};

use orbit_mcp::onboard::deploy::SafeSeed;
use orbit_mcp::onboard::funding_plan as fp;
use orbit_mcp::onboard::quick_setup::{
    QuickSetupInputs, QuickSetupState, Receipt, Store, proxy_creation_code,
};

/// Anvil's vector #0: a public test key, never a real wallet.
const OWNER_KEY: &str = "0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80";
/// Anvil's vector #1, pays for the fixture transactions.
const PAYER_KEY: &str = "0x59c6995e998f97a5a0044966f0945389dc9e86dae88c7a8412f4603b6b78690d";
/// Anvil's vector #2: a wallet the owner never recorded.
const STRANGER_KEY: &str = "0x5de4111afa1a4b94908f83103eb1f1706367c2e68ca870fc3fb9a804cdab365a";
/// Anvil's vector #3: a wallet Orbit keeps on this computer (a keystore in
/// the state directory) that the owner also recorded as an owner wallet.
const KEPT_KEY: &str = "0x7c852118294e51e653712a81e05800f419141751be58f605c371e15141b007a6";
/// Anvil's vector #5: this install's agent wallet (the operator).
const OPERATOR_KEY: &str = "0x8b3a350cf5c34c9194ca85829a2df0ec3153be0318b5e2d3348e872092edffba";

/// A real Safe on Base (1.3.0, compatibility fallback handler), 1-of-1,
/// owned by Anvil's test key #0: an EIP-1271 wallet that exists on Base
/// itself, so Orbit's reference connection and the fork both see it.
const CONTRACT_WALLET: Address = address!("ef3a2ee7416bF4dcA14f1EEc9Db1f2D0EF88cE9B");

alloy::sol! {
    #[sol(rpc)]
    interface ICompatSafe {
        function getOwners() external view returns (address[]);
        function getThreshold() external view returns (uint256);
        function getMessageHashForSafe(address safe, bytes message) external view returns (bytes32);
        function isValidSignature(bytes32 hash, bytes signature) external view returns (bytes4);
    }
}

// ---------------------------------------------------------------- forks --

/// The pinned Anvil's path; without one the scenario refuses to run.
fn pinned_anvil() -> String {
    ["RC23_BASE_ANVIL", "ORBIT_E2E_BASE_ANVIL"]
        .into_iter()
        .find_map(|v| std::env::var(v).ok().filter(|p| !p.is_empty()))
        .expect(
            "a pinned Base Anvil (RC23_BASE_ANVIL or ORBIT_E2E_BASE_ANVIL); \
             these scenarios never run on a floating anvil",
        )
}

/// A fork of `chain` on the pinned Anvil (Base mode on Base only). Also the
/// fork of the scenario 1, 2 and 4 tests in `setup_approval.rs`.
pub(crate) fn pinned_fork(chain: &str) -> alloy::node_bindings::AnvilInstance {
    let (var, default) = match chain {
        "base" => ("ORBIT_E2E_RPC_BASE", "https://mainnet.base.org"),
        _ => ("ORBIT_E2E_RPC_HYPEREVM", "https://rpc.hyperliquid.xyz/evm"),
    };
    let upstream = std::env::var(var)
        .ok()
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| default.into());
    let mut anvil = alloy::node_bindings::Anvil::at(pinned_anvil());
    if chain == "base" {
        anvil = anvil.arg("--base");
    }
    anvil
        .fork(upstream)
        .timeout(120_000)
        .try_spawn()
        .unwrap_or_else(|e| panic!("a pinned Anvil fork of {chain}: {e}"))
}

fn reader_of(url: &str) -> orbit_mcp::chain::provider::RootProvider {
    ProviderBuilder::new()
        .connect_http(url.parse().unwrap())
        .erased()
}

fn payer_on(url: &str) -> orbit_mcp::chain::provider::RootProvider {
    let payer: PrivateKeySigner = PAYER_KEY.parse().unwrap();
    ProviderBuilder::new()
        .with_simple_nonce_management()
        .wallet(EthereumWallet::from(payer))
        .connect_http(url.parse().unwrap())
        .erased()
}

fn key(k: &str) -> PrivateKeySigner {
    k.parse().unwrap()
}

fn hex_sig(sig: &[u8]) -> String {
    format!("0x{}", alloy::primitives::hex::encode(sig))
}

async fn sign(k: &PrivateKeySigner, message: &str) -> String {
    hex_sig(&k.sign_message(message.as_bytes()).await.unwrap().as_bytes())
}

/// A JSON-RPC relay in front of a fork. While `delay_ms` is set, every
/// request waits that long first: the harness's way to hold Orbit inside a
/// step without touching product code.
struct SlowRelay {
    url: String,
    delay_ms: Arc<AtomicU64>,
    delayed: Arc<AtomicU64>,
}

#[derive(Clone)]
struct RelayState {
    upstream: String,
    client: reqwest::Client,
    delay_ms: Arc<AtomicU64>,
    delayed: Arc<AtomicU64>,
}

async fn relay(
    axum::extract::State(s): axum::extract::State<RelayState>,
    body: axum::body::Bytes,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let d = s.delay_ms.load(Ordering::SeqCst);
    if d > 0 {
        s.delayed.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(std::time::Duration::from_millis(d)).await;
    }
    match s
        .client
        .post(&s.upstream)
        .header("content-type", "application/json")
        .body(body.to_vec())
        .send()
        .await
    {
        Ok(r) => (
            [(axum::http::header::CONTENT_TYPE, "application/json")],
            r.bytes().await.unwrap_or_default().to_vec(),
        )
            .into_response(),
        Err(_) => axum::http::StatusCode::BAD_GATEWAY.into_response(),
    }
}

async fn slow_relay(upstream: &str) -> SlowRelay {
    let delay_ms = Arc::new(AtomicU64::new(0));
    let delayed = Arc::new(AtomicU64::new(0));
    let state = RelayState {
        upstream: upstream.to_string(),
        client: reqwest::Client::new(),
        delay_ms: delay_ms.clone(),
        delayed: delayed.clone(),
    };
    let app = axum::Router::new()
        .route("/", axum::routing::post(relay))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    SlowRelay {
        url,
        delay_ms,
        delayed,
    }
}

// -------------------------------------------------------------- install --

/// A fresh install on a temporary state directory: config with the setup
/// placeholder, the owner page's token, and the connections given.
struct Install {
    _dir: tempfile::TempDir,
    state: PathBuf,
    cfg: PathBuf,
    rpc: Vec<(String, String)>,
    signer: Option<(PathBuf, PathBuf)>,
}

/// One configured Safe: (name, chain, Safe, module).
type SafeRow<'a> = (&'a str, &'a str, Address, Address);

impl Install {
    fn new(rpc: &[(&str, &str)]) -> Self {
        let dir = tempfile::Builder::new()
            .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
            .unwrap();
        let state = dir.path().join("state");
        std::fs::create_dir_all(&state).unwrap();
        let me = Self {
            cfg: state.join("config.toml"),
            state,
            _dir: dir,
            rpc: rpc
                .iter()
                .map(|(c, u)| (c.to_string(), u.to_string()))
                .collect(),
            signer: None,
        };
        me.write_config(&[]);
        orbit_mcp::owner::load_or_create_token(&me.state.join("owner-token")).unwrap();
        me
    }

    fn config_text(&self, safes: &[SafeRow]) -> String {
        let mut blocks = String::new();
        if safes.is_empty() {
            blocks.push_str("\n[safes.my-safe]\nchain = \"base\"\nsafe = \"0x0000000000000000000000000000000000000000\"\nmodule = \"0x0000000000000000000000000000000000000000\"\ndefault_context = true\n");
        }
        for (i, (name, chain, safe, module)) in safes.iter().enumerate() {
            blocks.push_str(&format!(
                "\n[safes.{name}]\nchain = \"{chain}\"\nsafe = \"{safe:?}\"\nmodule = \"{module:?}\"\n{}",
                if i == 0 { "default_context = true\n" } else { "" }
            ));
        }
        let rpc: String = self
            .rpc
            .iter()
            .map(|(c, u)| format!("{c} = \"{u}\"\n"))
            .collect();
        let signer = match &self.signer {
            Some((path, pass)) => format!(
                "\n[signer]\ntype = \"keystore\"\npath = \"{}\"\npassphrase_file = \"{}\"\n",
                path.display(),
                pass.display()
            ),
            None => String::new(),
        };
        format!(
            "[mcp]\nposition_index_db = \"{db}\"\naudit_log = \"{audit}\"\n\n[owner]\nport = 0\ntoken_file = \"{token}\"\n\n[packages]\nprivate_beta = false\n\n[rpc_urls]\n{rpc}{signer}{blocks}",
            db = self.state.join("t.db").display(),
            audit = self.state.join("audit.jsonl").display(),
            token = self.state.join("owner-token").display(),
        )
    }

    fn write_config(&self, safes: &[SafeRow]) {
        std::fs::write(&self.cfg, self.config_text(safes)).unwrap();
    }

    fn settings(&self) -> orbit_mcp::settings::Settings {
        let mut s = orbit_mcp::settings::Settings::load_from(&self.cfg).unwrap();
        // Fork harnesses skip the Terms like the access code.
        s.packages.terms_gate = false;
        s.state_dir = Some(self.state.clone());
        s.owner.token_file = self.state.join("owner-token");
        s.config_path = Some(self.cfg.clone());
        s
    }

    /// The agent wallet, made by Orbit's own tool.
    async fn new_operator(&self) -> Address {
        let ks = orbit_mcp::cli::call_tool(self.settings(), "create_operator_keystore", json!({}))
            .await
            .expect("keystore");
        ks["address"].as_str().unwrap().parse().unwrap()
    }

    /// The agent wallet from a known key (so the harness can sign as it),
    /// kept in the state directory like any keystore Orbit holds.
    fn known_operator(&mut self, k: &PrivateKeySigner) -> Address {
        let path = self.keep_key(k, "operator");
        self.signer = Some((path, self.state.join("keystore").join("operator.pass")));
        self.write_config(&[]);
        k.address()
    }

    /// A keystore for `k` in the state directory: a wallet Orbit keeps.
    fn keep_key(&self, k: &PrivateKeySigner, name: &str) -> PathBuf {
        let dir = self.state.join("keystore");
        std::fs::create_dir_all(&dir).unwrap();
        let file = format!("{name}.json");
        alloy::signers::local::LocalSigner::encrypt_keystore(
            &dir,
            &mut rand::thread_rng(),
            k.to_bytes(),
            b"fixture-passphrase",
            Some(&file),
        )
        .unwrap();
        // Keystores Orbit writes carry their public address, as geth's do.
        let path = dir.join(&file);
        let mut doc: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        doc["address"] = json!(alloy::primitives::hex::encode(k.address()));
        orbit_mcp::perms::write_private(&path, &serde_json::to_vec(&doc).unwrap()).unwrap();
        orbit_mcp::perms::write_private(&dir.join(format!("{name}.pass")), b"fixture-passphrase")
            .unwrap();
        path
    }

    fn store(&self) -> Store {
        Store::new(self.state.join("quick-setup"))
    }

    /// The owner's recorded setup answers on `chain`.
    fn record_inputs(&self, chain: &str, signers: &[Address]) {
        self.store()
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

    /// The prepared setup plan for `chain`, which fixes the new Safe's
    /// currency before the Safe exists.
    fn record_setup_plan(&self, chain: &str) {
        let mut ids = orbit_mcp::onboard::setup_plan::required_package_ids(
            orbit_mcp::chain::chain_id_for(chain).unwrap(),
        );
        if ids.is_empty() {
            ids = orbit_mcp::onboard::setup_plan::required_package_ids(8453);
        }
        orbit_mcp::onboard::setup_plan::record(
            &self.state,
            chain,
            &orbit_mcp::onboard::setup_plan::SetupPlan {
                package_ids: ids,
                proposal_transport: orbit_mcp::onboard::setup_plan::default_transport(chain),
            },
        )
        .unwrap();
    }

    fn plan_key(&self) -> [u8; 32] {
        orbit_mcp::owner::funding_plan_approval_key(&self.settings()).unwrap()
    }

    /// The spending plan waiting for approval: the guardian's gas on each
    /// network, for the Safe at its predicted address. `lifetime` shortens
    /// the plan's signed lifetime (its terms allow anything up to a day).
    fn save_plan(
        &self,
        operator: Address,
        lines: &[(&str, u64, Address)],
        lifetime: Option<i64>,
    ) -> fp::Record {
        let now = chrono::Utc::now().timestamp();
        let mut terms = fp::Terms::new(
            operator,
            lines
                .iter()
                .map(|(chain, chain_id, at)| fp::Line {
                    id: format!("guardian:{chain}"),
                    kind: fp::Kind::Guardian,
                    chain: chain.to_string(),
                    chain_id: *chain_id,
                    from_chain: chain.to_string(),
                    recipient: Some(Address::repeat_byte(2)),
                    endpoint: None,
                    safe_address: Some(*at),
                    amount_cap: U256::from(300u64),
                    deliver_cap: None,
                    fee_cap: U256::from(20u64),
                    reserve_kept: U256::from(200u64),
                    gas_ceiling: Some(U256::from(10u64)),
                    relay_fee_cap: None,
                    top_up: None,
                })
                .collect(),
            now,
        );
        if let Some(l) = lifetime {
            terms.expires_at = now + l;
        }
        let record = fp::Record::new(terms).unwrap();
        fp::replace(&self.state, &self.plan_key(), &record, |_| Ok(())).unwrap();
        record
    }

    fn plan_status(&self) -> fp::Status {
        fp::load(&self.state, &self.plan_key())
            .unwrap()
            .unwrap()
            .status(chrono::Utc::now().timestamp())
    }

    fn registry(&self) -> orbit_mcp::policy::MandateRegistry {
        orbit_mcp::policy::MandateRegistry::new(&self.settings())
    }

    fn global_path(&self) -> PathBuf {
        orbit_mcp::policy::registry::default_global_mandate_path_in(&self.state)
    }

    fn indexer(&self) -> orbit_mcp::indexer::IndexerStore {
        orbit_mcp::indexer::IndexerStore::open(&self.state.join("t.db")).unwrap()
    }

    /// The owner page, on its own Service (a new process's worth of state:
    /// everything it knows is read from disk).
    async fn page(&self) -> Page {
        let service = orbit_mcp::tools::Service::new_cli(self.settings())
            .await
            .unwrap();
        let port = orbit_mcp::owner::spawn(orbit_mcp::owner::Substrate::Orbit(service), 0)
            .await
            .unwrap();
        Page {
            origin: format!("http://127.0.0.1:{port}"),
            token: std::fs::read_to_string(self.state.join("owner-token"))
                .unwrap()
                .trim()
                .to_string(),
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(180))
                .build()
                .unwrap(),
        }
    }

    /// A chat tool call, as the agent makes it (its own process).
    async fn tool(&self, tool: &str, args: Value) -> Result<Value, String> {
        orbit_mcp::cli::call_tool(self.settings(), tool, args).await
    }
}

struct Page {
    origin: String,
    token: String,
    client: reqwest::Client,
}

impl Page {
    async fn post(&self, route: &str, body: Value) -> (u16, Value) {
        let r = self
            .client
            .post(format!("{}{route}", self.origin))
            .header("origin", &self.origin)
            .bearer_auth(&self.token)
            .json(&body)
            .send()
            .await
            .unwrap();
        let status = r.status().as_u16();
        (status, r.json().await.unwrap_or(Value::Null))
    }

    /// The combined question: the text to sign and its reference.
    async fn question(&self) -> Value {
        let (status, q) = self
            .post(orbit_mcp::owner::SETUP_APPROVAL_QUESTION, json!({}))
            .await;
        assert_eq!(status, 200, "the combined question: {q}");
        assert!(q["message_to_sign"].is_string(), "{q}");
        q
    }

    async fn answer(&self, q: &Value, signature: &str, signer: Option<Address>) -> (u16, Value) {
        let mut body = json!({"confirm": q["confirm"], "signature": signature});
        if let Some(s) = signer {
            body["signer_address"] = json!(s.to_checksum(None));
        }
        self.post(orbit_mcp::owner::SETUP_APPROVAL_APPROVE, body)
            .await
    }
}

fn text(q: &Value) -> String {
    q["message_to_sign"].as_str().unwrap().to_string()
}

/// A first setup on a Base fork: the agent wallet, the recorded wallets
/// (`owners`), Base's setup plan and a spending plan for the Safe at its
/// predicted address. Returns the install, the seed and its address.
async fn first_setup_on_base(
    base_url: &str,
    owners: &[Address],
    operator: Option<&PrivateKeySigner>,
    lifetime: Option<i64>,
) -> (Install, SafeSeed, Address) {
    let mut install = Install::new(&[("base", base_url)]);
    let operator = match operator {
        Some(k) => install.known_operator(k),
        None => install.new_operator().await,
    };
    install.record_setup_plan("base");
    install.record_inputs("base", owners);
    let code = proxy_creation_code(&reader_of(base_url)).await.unwrap();
    let seed = SafeSeed::new(owners.to_vec(), 1, operator).unwrap();
    let at = seed.predict_pinned(&code).unwrap();
    install.save_plan(operator, &[("base", 8453, at)], lifetime);
    (install, seed, at)
}

/// Bounds a scenario so a hang fails it.
async fn bounded<F: std::future::Future<Output = ()>>(secs: u64, f: F) {
    tokio::time::timeout(std::time::Duration::from_secs(secs), f)
        .await
        .expect("the scenario finishes within its bound");
}

// ---------------------------------------------------------- scenario 3 --

/// Scenario 3, on forks of Base and HyperEVM: after one signature approved a
/// plan and limits naming the Safe on both networks before either exists, the
/// HyperEVM setup answers are recorded again with another owner. The setup step
/// must not skip the limits for it. If that Safe is created anyway (with the
/// new wallets), it is at another address, and increases are refused
/// fleet-wide (the signed identity no longer matches config) while exits are
/// untouched.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the pinned Anvil, Base and HyperEVM RPCs and their public reference RPCs"]
async fn setup_approval_acc_created_elsewhere_is_never_covered() {
    bounded(480, created_elsewhere()).await;
}

async fn created_elsewhere() {
    let base_fork = pinned_fork("base");
    let hyper_fork = pinned_fork("hyperevm");
    let (base_url, hyper_url) = (base_fork.endpoint(), hyper_fork.endpoint());
    let install = Install::new(&[("base", &base_url), ("hyperevm", &hyper_url)]);
    let operator = install.new_operator().await;
    let owner = key(OWNER_KEY);
    let stranger = key(STRANGER_KEY);
    for chain in ["base", "hyperevm"] {
        install.record_setup_plan(chain);
        install.record_inputs(chain, &[owner.address()]);
    }
    let base_reader = reader_of(&base_url);
    let hyper_reader = reader_of(&hyper_url);
    let code = proxy_creation_code(&base_reader).await.unwrap();
    let seed = SafeSeed::new(vec![owner.address()], 1, operator).unwrap();
    let at = seed.predict_pinned(&code).unwrap();
    install.save_plan(operator, &[("base", 8453, at), ("hyperevm", 999, at)], None);

    // One signature, on the owner page.
    let page = install.page().await;
    let q = page.question().await;
    let message = text(&q);
    assert!(
        message.contains("HyperEVM (999, not created yet)"),
        "{message}"
    );
    let (status, out) = page.answer(&q, &sign(&owner, &message).await, None).await;
    assert_eq!((status, &out["status"]), (200, &json!("approved")), "{out}");

    // Base is created at the signed address and configured, as setup does.
    let receipt = orbit_mcp::onboard::executor::perform_safe_deployment(
        &payer_on(&base_url),
        &base_reader,
        "base",
        &seed,
        &[],
    )
    .await
    .expect("Base Safe deployed");
    assert_eq!(receipt.actual, Some(at));
    install.store().put(&receipt).unwrap();
    let base_row = ("base-safe", "base", at, Address::with_last_byte(0xa1));
    install.write_config(&[base_row]);
    orbit_mcp::policy::registry::record_landed_at(
        &install.global_path(),
        &install.state,
        &install.settings(),
    );
    let view = install.registry().active_global().expect("limits active");
    let hyper_binding = view.overlay_scope.as_ref().unwrap().pending["hyperevm-safe"].clone();
    assert!(matches!(
        orbit_mcp::onboard::add_chain::may_skip_mandate_in(
            Some(&view),
            "hyperevm-safe",
            Some((install.state.as_path(), operator))
        ),
        orbit_mcp::onboard::add_chain::MandateSkip::Covered
    ));

    // The HyperEVM answers are recorded again with another owner: the
    // approved address is no longer what these wallets create, so setup asks
    // for limits again.
    install.record_inputs("hyperevm", &[owner.address(), stranger.address()]);
    let skip = orbit_mcp::onboard::add_chain::may_skip_mandate_in(
        Some(&view),
        "hyperevm-safe",
        Some((install.state.as_path(), operator)),
    );
    assert!(
        matches!(
            skip,
            orbit_mcp::onboard::add_chain::MandateSkip::Required(_)
        ),
        "a Safe other wallets create is never covered by the approval: {skip:?}"
    );

    // Created anyway, with the new wallets: another address.
    let elsewhere = SafeSeed::new(vec![owner.address(), stranger.address()], 1, operator).unwrap();
    let receipt = orbit_mcp::onboard::executor::perform_safe_deployment(
        &payer_on(&hyper_url),
        &hyper_reader,
        "hyperevm",
        &elsewhere,
        &[],
    )
    .await
    .expect("HyperEVM Safe deployed with the new wallets");
    let other = receipt.actual.unwrap();
    assert_ne!(other, at, "other wallets make another address");
    install.store().put(&receipt).unwrap();
    install.write_config(&[
        base_row,
        (
            "hyperevm-safe",
            "hyperevm",
            other,
            Address::with_last_byte(0xa2),
        ),
    ]);
    orbit_mcp::policy::registry::record_landed_at(
        &install.global_path(),
        &install.state,
        &install.settings(),
    );
    // The signed entry is never moved to the new address, and never read as
    // created: the identity check refuses it, which is the check the
    // pipeline runs before every INCREASE (`global_gate`, `is_increase`)
    // and never before an exit.
    let view = install
        .registry()
        .active_global()
        .expect("limits still in force");
    let scope = view.overlay_scope.as_ref().unwrap();
    assert_eq!(scope.safes["hyperevm-safe"].safe, at, "{scope:?}");
    assert!(!orbit_mcp::policy::overlay_scope::predicted_ever_created(
        &install.state,
        &hyper_binding
    ));
    let refused = orbit_mcp::policy::overlay_scope::validate_settings(&view, &install.settings())
        .expect_err("a Safe at another identity than the signed one refuses increases");
    println!("increase refusal: {refused}");
    assert!(refused.contains("G1 overlay scope unresolved"), "{refused}");
    // The same refusal for every Safe of the fleet: Base's own entry is
    // fine, yet the fleet document is what fails.
    let base_only = {
        let mut s = install.settings();
        s.machines.remove("hyperevm-safe");
        s
    };
    assert!(orbit_mcp::policy::overlay_scope::validate_settings(&view, &base_only).is_ok());
}

// ---------------------------------------------------------- scenario 6 --

/// Scenario 6, on a Base fork, first setup on the owner page:
/// - a wallet the owner never recorded: `no_common_owner`;
/// - the agent's own key: refused (`no_common_owner`: setup never records
///   the agent key as an owner wallet);
/// - a wallet Orbit keeps here that the owner did record: `operator_signature`;
/// - a contract-wallet owner (EIP-1271), checked on the fork and on Orbit's
///   reference connection: approved.
///
/// A new Safe's recorded wallets must be exactly the configured Safe's
/// (`predicted_safe_owners_differ`), and a configured Safe can't be read on a
/// fork (see the module doc).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the pinned Anvil, a Base RPC and Base's public reference RPC"]
async fn setup_approval_acc_wrong_signers_and_a_contract_wallet() {
    bounded(420, wrong_signers()).await;
}

async fn wrong_signers() {
    let fork = pinned_fork("base");
    let url = fork.endpoint();
    let reader = reader_of(&url);
    // The contract wallet is what the harness says it is, on the fork.
    let wallet = ICompatSafe::new(CONTRACT_WALLET, &reader);
    let owner = key(OWNER_KEY);
    assert_eq!(
        (
            wallet.getOwners().call().await.unwrap(),
            wallet.getThreshold().call().await.unwrap()
        ),
        (vec![owner.address()], U256::from(1)),
        "the EIP-1271 fixture Safe on Base changed owners; pick another"
    );
    let operator = key(OPERATOR_KEY);
    let kept = key(KEPT_KEY);
    let (install, _, at) = first_setup_on_base(
        &url,
        &[CONTRACT_WALLET, kept.address()],
        Some(&operator),
        None,
    )
    .await;
    install.keep_key(&kept, "guardian");
    let page = install.page().await;
    let q = page.question().await;
    let message = text(&q);
    println!("{message}");
    assert!(message.contains(&at.to_checksum(None)), "{message}");

    let refused = |out: &Value, code: &str| {
        assert_eq!(out["code"], code, "{out}");
        let limits = install.registry().active_global();
        assert!(limits.is_none(), "nothing written");
        assert_eq!(install.plan_status(), fp::Status::AwaitingApproval);
    };
    // Not a recorded wallet.
    // (The page answers 409 for it: only a signature that isn't the owner's
    // at all, or one from a wallet kept here, is 403.)
    let (status, out) = page
        .answer(&q, &sign(&key(STRANGER_KEY), &message).await, None)
        .await;
    assert_eq!(status, 409, "{out}");
    refused(&out, "no_common_owner");
    // The agent's own key.
    let (status, out) = page
        .answer(&q, &sign(&operator, &message).await, None)
        .await;
    assert_eq!(status, 409, "{out}");
    refused(&out, "no_common_owner");
    // A recorded wallet Orbit keeps here.
    let (status, out) = page.answer(&q, &sign(&kept, &message).await, None).await;
    assert_eq!(status, 403, "{out}");
    refused(&out, "operator_signature");
    // The same wallet named as a contract signer is still refused.
    let (_, out) = page
        .answer(&q, &sign(&kept, &message).await, Some(kept.address()))
        .await;
    refused(&out, "operator_signature");

    // The contract wallet: Safe's EIP-1271 over the EIP-191 digest Orbit
    // checks, signed by the wallet's own owner.
    let digest = alloy::primitives::eip191_hash_message(message.as_bytes());
    let safe_hash: B256 = wallet
        .getMessageHashForSafe(CONTRACT_WALLET, digest.to_vec().into())
        .call()
        .await
        .unwrap();
    let sig = owner.sign_hash(&safe_hash).await.unwrap().as_bytes();
    assert_eq!(
        wallet
            .isValidSignature(digest, sig.to_vec().into())
            .call()
            .await
            .unwrap()
            .0,
        [0x16, 0x26, 0xba, 0x7e],
        "the fork accepts the contract signature"
    );
    // Without naming the contract it's an ordinary recovery, which finds no
    // recorded wallet.
    let (_, out) = page.answer(&q, &hex_sig(&sig), None).await;
    refused(&out, "no_common_owner");
    let (status, out) = page.answer(&q, &hex_sig(&sig), Some(CONTRACT_WALLET)).await;
    assert_eq!((status, &out["status"]), (200, &json!("approved")), "{out}");
    assert_eq!(
        out["signed_by"],
        json!(CONTRACT_WALLET),
        "the contract wallet signed"
    );
    assert_eq!(install.plan_status(), fp::Status::Active);
    let g = install.registry().active_global().expect("limits active");
    assert_eq!(g.mandate.activated_by, Some(format!("{CONTRACT_WALLET:?}")));
}

// ---------------------------------------------------------- scenario 7 --

/// Scenario 7, on a Base fork: the spending plan lapses between the two halves.
/// Its signed lifetime ends a few seconds after the owner answers, and the
/// configured connection is slowed so the limits half outlasts it. Expected:
/// the limits active, `limits_active_plan_not_approved`, and the plan then
/// approvable alone.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the pinned Anvil, a Base RPC and Base's public reference RPC"]
async fn setup_approval_acc_plan_lapses_between_the_halves() {
    bounded(420, plan_lapses()).await;
}

async fn plan_lapses() {
    let fork = pinned_fork("base");
    let slow = slow_relay(&fork.endpoint()).await;
    let owner = key(OWNER_KEY);
    // Long enough to ask the question; it ends while the answer runs.
    const LIFETIME_S: i64 = 45;
    let (install, seed, at) =
        first_setup_on_base(&slow.url, &[owner.address()], None, Some(LIFETIME_S)).await;
    let expires_at = fp::load(&install.state, &install.plan_key())
        .unwrap()
        .unwrap()
        .terms
        .expires_at;
    let page = install.page().await;
    let q = page.question().await;
    let message = text(&q);
    let sig = sign(&owner, &message).await;
    // Answer 3 s before the plan ends, with each read on the configured
    // connection taking 6 s: the plan check at the start passes, the plan
    // half after the limits half finds it ended.
    let now = chrono::Utc::now().timestamp();
    assert!(
        expires_at - now > 4,
        "the question took too long for this harness ({}s left)",
        expires_at - now
    );
    tokio::time::sleep(std::time::Duration::from_secs(
        (expires_at - now - 3) as u64,
    ))
    .await;
    slow.delay_ms.store(6_000, Ordering::SeqCst);
    let (status, out) = page.answer(&q, &sig, None).await;
    slow.delay_ms.store(0, Ordering::SeqCst);
    println!(
        "answer after {} delayed reads: {out}",
        slow.delayed.load(Ordering::SeqCst)
    );
    assert!(
        slow.delayed.load(Ordering::SeqCst) >= 1,
        "the configured connection was read"
    );
    assert!(chrono::Utc::now().timestamp() > expires_at);
    assert_eq!(status, 200, "{out}");
    assert_eq!(out["status"], "limits_active_plan_not_approved", "{out}");
    assert_eq!(out["limits"]["approved"], true, "{out}");
    // First setup: the plan's own signed step refuses from chat before the
    // Safe exists, so the next step is the owner page.
    assert_eq!(out["next"]["tool"], "open_owner_wizard", "{out}");
    let said = out["owner_sentence"].as_str().unwrap();
    assert!(said.starts_with("Your limits are active."), "{said}");
    assert!(said.contains("on your owner page"), "{said}");
    assert!(!said.contains('_'), "no tool named: {said}");
    assert!(
        install.registry().active_global().is_some(),
        "limits active"
    );
    assert_eq!(install.plan_status(), fp::Status::Expired);

    // The plan alone: the agent makes it again, and the owner approves it
    // on its own; the combined question isn't offered any more.
    let operator = seed.operator;
    let fresh = install.save_plan(operator, &[("base", 8453, at)], None);
    let (status, again) = page
        .post(orbit_mcp::owner::SETUP_APPROVAL_QUESTION, json!({}))
        .await;
    assert_eq!(status, 409, "{again}");
    assert_eq!(again["code"], "combined_not_available", "{again}");
    let (status, approved) = page
        .post(
            orbit_mcp::owner::FUNDING_PLAN_APPROVE,
            json!({"digest": format!("{:#x}", fresh.digest)}),
        )
        .await;
    assert_eq!(status, 200, "{approved}");
    assert_eq!(install.plan_status(), fp::Status::Active);
    assert!(
        install.registry().active_global().is_some(),
        "limits still active"
    );
}

// ---------------------------------------------------------- scenario 8 --

/// Copy every file under `from` into `to` (created), keeping the layout.
fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let ty = e.file_type().unwrap();
        let dst = to.join(e.file_name());
        if ty.is_dir() {
            copy_tree(&e.path(), &dst);
        } else if ty.is_file() {
            std::fs::copy(e.path(), &dst).unwrap();
        }
    }
}

/// Make `state` exactly `snapshot` again (a process's files as it left them).
fn restore(state: &Path, snapshot: &Path) {
    std::fs::remove_dir_all(state).unwrap();
    copy_tree(snapshot, state);
}

/// The staged combined question, as the answer's redeem leaves it: used up
/// (`chat_confirm::redeem` renames it away).
fn use_up_question(state: &Path) {
    let staged: Vec<PathBuf> = std::fs::read_dir(state.join("chat-confirm"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            let n = p.file_name().unwrap().to_string_lossy().to_string();
            n.starts_with("setup-approval") && n.ends_with(".json")
        })
        .collect();
    assert_eq!(staged.len(), 1, "one staged combined question: {staged:?}");
    std::fs::remove_file(&staged[0]).unwrap();
}

/// What a crash between the halves needs: a first setup on a Base fork,
/// the combined question asked and signed, the files just before the
/// answer (`before`), and the files a full answer leaves (`after`, whose
/// stamped limits are the bytes the journal's `begin` records).
struct Crash {
    _fork: alloy::node_bindings::AnvilInstance,
    install: Install,
    owner: PrivateKeySigner,
    proposal_id: String,
    before: PathBuf,
    after: PathBuf,
    stamped: String,
}

async fn crash_fixture() -> Crash {
    let fork = pinned_fork("base");
    let owner = key(OWNER_KEY);
    let (install, _, _) =
        first_setup_on_base(&fork.endpoint(), &[owner.address()], None, None).await;
    let snapshots = install._dir.path().join("snapshots");
    let page = install.page().await;
    let q = page.question().await;
    let sig = sign(&owner, &text(&q)).await;
    let proposal_id = q["proposal_id"].as_str().unwrap().to_string();
    let (before, after) = (snapshots.join("before"), snapshots.join("after"));
    copy_tree(&install.state, &before);
    let (status, out) = page.answer(&q, &sig, None).await;
    assert_eq!((status, &out["status"]), (200, &json!("approved")), "{out}");
    copy_tree(&install.state, &after);
    let stamped = std::fs::read_to_string(install.global_path()).unwrap();
    Crash {
        _fork: fork,
        install,
        owner,
        proposal_id,
        before,
        after,
        stamped,
    }
}

impl Crash {
    /// `proposal_records::begin`, exactly as the answer calls it: the
    /// proposal `activating`, the journal holding the stamped limits.
    fn begin(&self) {
        let store = self.install.indexer();
        let p = store.get_proposal(&self.proposal_id).unwrap().unwrap();
        assert_eq!(p.status, "pending");
        store
            .begin_proposal_activation(
                &p,
                None,
                &self.stamped,
                "activated",
                chrono::Utc::now().timestamp(),
                &self.install.global_path().to_string_lossy(),
            )
            .unwrap();
    }

    fn status(&self) -> String {
        self.install
            .indexer()
            .get_proposal(&self.proposal_id)
            .unwrap()
            .unwrap()
            .status
    }

    /// The limits' own approve route, retried: it recovers the journal
    /// first (the explicit retry `proposal_records::recover` waits for).
    async fn retry(&self, page: &Page) -> (u16, Value) {
        let r = page
            .client
            .post(format!(
                "{}/api/proposals/{}/approve",
                page.origin, self.proposal_id
            ))
            .header("origin", &page.origin)
            .json(&json!({}))
            .send()
            .await
            .unwrap();
        (
            r.status().as_u16(),
            r.json::<Value>().await.unwrap_or(Value::Null),
        )
    }
}

fn floor_of(state: &Path) -> PathBuf {
    state.join("mandates").join("global-floor.toml")
}

/// Scenario 8 (a), on a Base fork: Orbit stops right after
/// `proposal_records::begin`: the question used up, the approved address
/// recorded, the journal begun, no limits written. A new process (Service and
/// owner page) on those files: the limits aren't in force, the plan still
/// waits, the explicit retry returns the draft to pending, and the owner can
/// then approve with one signature again.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the pinned Anvil, a Base RPC and Base's public reference RPC"]
async fn setup_approval_acc_crash_right_after_begin_recovers() {
    bounded(420, crash_right_after_begin()).await;
}

async fn crash_right_after_begin() {
    let c = crash_fixture().await;
    let install = &c.install;
    restore(&install.state, &c.before);
    let approved = Path::new("mandates").join("predicted-approved.json");
    // Recorded while the signature was checked, before `begin`.
    std::fs::create_dir_all(install.state.join("mandates")).unwrap();
    std::fs::copy(c.after.join(&approved), install.state.join(&approved)).unwrap();
    use_up_question(&install.state);
    c.begin();
    assert!(
        !floor_of(&install.state).exists(),
        "no version floor before the restart: no limits ever governed"
    );
    let page = install.page().await;
    assert!(
        install.registry().active_global().is_none(),
        "no limits written"
    );
    assert_eq!(c.status(), "activating");
    assert_eq!(install.plan_status(), fp::Status::AwaitingApproval);
    let (status, recovered) = c.retry(&page).await;
    println!("retry: {status} {recovered}");
    assert_eq!(c.status(), "pending", "the journal recovered: {recovered}");
    assert!(install.registry().active_global().is_none());
    let floor = std::fs::read_to_string(floor_of(&install.state)).ok();
    println!("version floor after the restart: {floor:?}");
    // One signature works again, for the same draft.
    let (status, q) = page
        .post(orbit_mcp::owner::SETUP_APPROVAL_QUESTION, json!({}))
        .await;
    assert_eq!(
        status, 200,
        "after the recovery no limits ever governed, yet the combined question \
         refuses (version floor written at boot from the uncommitted journal: \
         {floor:?}): {q}"
    );
    assert_eq!(q["proposal_id"], json!(c.proposal_id), "the same draft");
    let (status, out) = page
        .answer(&q, &sign(&c.owner, &text(&q)).await, None)
        .await;
    assert_eq!((status, &out["status"]), (200, &json!("approved")), "{out}");
    assert_eq!(install.plan_status(), fp::Status::Active);
}

/// Scenario 8 (b), on a Base fork: Orbit stops after the limits were written,
/// before `proposal_records::finish` and before the plan half. A new process on
/// the files the full answer left, with the database and the spending plan as
/// they were before it and the journal begun: the limits are in force, the
/// combined question isn't offered, the explicit retry finishes the journal
/// (`activated`), and the plan waits for its own approval, which works.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the pinned Anvil, a Base RPC and Base's public reference RPC"]
async fn setup_approval_acc_crash_after_the_limits_write_recovers() {
    bounded(420, crash_after_the_limits_write()).await;
}

async fn crash_after_the_limits_write() {
    let c = crash_fixture().await;
    let install = &c.install;
    restore(&install.state, &c.after);
    for e in std::fs::read_dir(&c.before).unwrap() {
        let p = e.unwrap().path();
        if p.file_name().unwrap().to_string_lossy().starts_with("t.db") {
            std::fs::copy(&p, install.state.join(p.file_name().unwrap())).unwrap();
        }
    }
    // The plan file (`funding_plan::DIR`/current.json) as it was before.
    let plan_file = Path::new(fp::DIR).join("current.json");
    std::fs::copy(c.before.join(&plan_file), install.state.join(&plan_file)).unwrap();
    c.begin();
    let page = install.page().await;
    assert!(
        install.registry().active_global().is_some(),
        "limits in force"
    );
    assert_eq!(c.status(), "activating");
    assert_eq!(install.plan_status(), fp::Status::AwaitingApproval);
    let (status, asked) = page
        .post(orbit_mcp::owner::SETUP_APPROVAL_QUESTION, json!({}))
        .await;
    assert_eq!(status, 409, "{asked}");
    assert_eq!(asked["code"], "combined_not_available", "{asked}");
    let (status, recovered) = c.retry(&page).await;
    println!("retry: {status} {recovered}");
    assert_eq!(c.status(), "activated", "the journal finished: {recovered}");
    assert!(install.registry().active_global().is_some());
    let plan = fp::load(&install.state, &install.plan_key())
        .unwrap()
        .unwrap();
    let (status, approved) = page
        .post(
            orbit_mcp::owner::FUNDING_PLAN_APPROVE,
            json!({"digest": format!("{:#x}", plan.digest)}),
        )
        .await;
    assert_eq!(status, 200, "{approved}");
    assert_eq!(install.plan_status(), fp::Status::Active);
}

// ---------------------------------------------------------- scenario 9 --

/// Scenario 9, on a Base fork: the limits signed before the Safe existed (a
/// scope version 2 document) are active, the Safe is created and configured;
/// then an older binary (`ORBIT_E2E_DOWNGRADE_BINARY`) runs on that state. It
/// can't load the document, so it fails closed.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the pinned Anvil, a Base RPC, Base's public reference RPC and the 0.1.8-rc.4 binary"]
async fn setup_approval_acc_downgrade_to_rc4_fails_closed() {
    bounded(420, downgrade()).await;
}

async fn downgrade() {
    let older = std::env::var("ORBIT_E2E_DOWNGRADE_BINARY")
        .expect("ORBIT_E2E_DOWNGRADE_BINARY: the 0.1.8-rc.4 orbit-mcp binary");
    let version = std::process::Command::new(&older)
        .arg("--version")
        .output()
        .unwrap();
    let version = String::from_utf8_lossy(&version.stdout).to_string();
    assert!(version.contains("0.1.8-rc.4"), "{version}");
    let fork = pinned_fork("base");
    let url = fork.endpoint();
    let owner = key(OWNER_KEY);
    let (install, seed, at) = first_setup_on_base(&url, &[owner.address()], None, None).await;
    let page = install.page().await;
    let q = page.question().await;
    let (status, out) = page.answer(&q, &sign(&owner, &text(&q)).await, None).await;
    assert_eq!((status, &out["status"]), (200, &json!("approved")), "{out}");
    let reader = reader_of(&url);
    let receipt = orbit_mcp::onboard::executor::perform_safe_deployment(
        &payer_on(&url),
        &reader,
        "base",
        &seed,
        &[],
    )
    .await
    .expect("Base Safe deployed");
    assert_eq!(receipt.actual, Some(at));
    install.store().put(&receipt).unwrap();
    install.write_config(&[("base-safe", "base", at, Address::with_last_byte(0xa1))]);
    let doc = std::fs::read_to_string(install.global_path()).unwrap();
    assert!(doc.contains("predicted = true"), "{doc}");
    // This build: Global, the Safe named, no identity refusal.
    let registry = install.registry();
    assert_eq!(
        registry.schema_state(),
        orbit_mcp::policy::g1_runtime::SchemaState::Global
    );
    orbit_mcp::policy::overlay_scope::validate_settings(
        &registry.active_global().unwrap(),
        &install.settings(),
    )
    .unwrap();

    // The older binary on the same state and config.
    let home = install._dir.path().join("home");
    let xdg = install._dir.path().join("xdg");
    std::fs::create_dir_all(xdg.join("orbit")).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::copy(&install.cfg, xdg.join("orbit").join("config.toml")).unwrap();
    let run = |args: &[&str]| {
        let o = std::process::Command::new(&older)
            .args(args)
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", &xdg)
            .env("ORBIT_STATE_DIR", &install.state)
            .env("ORBIT_TX_SERVICE_URL", "http://127.0.0.1:9")
            .env("RUST_LOG", "warn")
            .output()
            .unwrap();
        (
            o.status.success(),
            String::from_utf8_lossy(&o.stdout).to_string(),
            String::from_utf8_lossy(&o.stderr).to_string(),
        )
    };
    let (ok, stdout, stderr) = run(&["get_onboarding_status"]);
    assert!(ok, "rc.4 get_onboarding_status: {stderr}");
    let status: Value = serde_json::from_str(&stdout).unwrap();
    let signed = status["stages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "mandate_signed")
        .unwrap_or_else(|| panic!("rc.4 reports the limits stage: {stdout}"))
        .clone();
    println!("rc.4 on the version 2 document: {signed}");
    // Fail closed: the older build doesn't know `predicted` and refuses the
    // document, so nothing governs this Safe there (`policy::ever_governed`: a
    // limits file that is present but doesn't load closes the no-limits
    // corridor with `mandate.unavailable`) and every action is refused until
    // the owner upgrades again or signs again.
    assert_eq!(signed["state"], "blocked", "{signed}");
    let why = signed["blocking_reason"].as_str().unwrap();
    assert!(why.contains("REFUSED"), "{why}");
    assert!(why.contains("unknown field `predicted`"), "{why}");
    // The older build changed nothing on disk: this build loads the signed
    // document again as it was.
    assert_eq!(std::fs::read_to_string(install.global_path()).unwrap(), doc);
    let registry = install.registry();
    assert_eq!(
        registry.schema_state(),
        orbit_mcp::policy::g1_runtime::SchemaState::Global
    );
}

// --------------------------------------------------------- scenario 10 --

/// Scenario 10, on a Base fork, through the tools, in a first setup: no
/// signature crosses between the combined step and the single steps, in either
/// direction.
/// - The combined signature on the plan's own step and on the limits' own step
///   (chat tools): refused, nothing written.
/// - The combined signature on the combined step from chat: refused (before
///   the first Safe, only the owner page answers it).
/// - The limits' own text, signed, on the combined step: refused.
///
/// The plan's own signed step reads the paying Safe's owners on Orbit's
/// reference connection, so before that Safe exists it refuses to ask; that
/// direction stays with the service test
/// `no_signature_crosses_between_the_combined_and_the_single_steps`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the pinned Anvil, a Base RPC and Base's public reference RPC"]
async fn setup_approval_acc_no_signature_crosses_domains() {
    bounded(420, cross_domain()).await;
}

async fn cross_domain() {
    let fork = pinned_fork("base");
    let owner = key(OWNER_KEY);
    let (install, _, _) =
        first_setup_on_base(&fork.endpoint(), &[owner.address()], None, None).await;
    let page = install.page().await;
    let q = page.question().await;
    let combined = text(&q);
    let combined_sig = sign(&owner, &combined).await;
    let proposal_id = q["proposal_id"].as_str().unwrap().to_string();
    let nothing_written = |install: &Install| {
        assert!(install.registry().active_global().is_none(), "no limits");
        assert_eq!(install.plan_status(), fp::Status::AwaitingApproval);
    };

    // The plan's own signed step doesn't ask before the Safe exists.
    let plan_asked = install
        .tool("present_funding_plan_for_signing", json!({}))
        .await
        .expect_err("the plan's own signed step waits for the Safe");
    assert!(plan_asked.contains("owner page"), "{plan_asked}");
    // Its answer, with the combined signature and the combined reference.
    let crossed = install
        .tool(
            "submit_funding_plan_signature",
            json!({"confirm": q["confirm"], "signature": combined_sig}),
        )
        .await;
    println!("combined signature on the plan's own step: {crossed:?}");
    assert!(crossed.is_err(), "{crossed:?}");
    nothing_written(&install);

    // The combined step from chat, with the right signature: owner page only.
    let chat = install
        .tool(
            "submit_setup_approval_signature",
            json!({"confirm": q["confirm"], "signature": combined_sig}),
        )
        .await;
    println!("combined signature from chat: {chat:?}");
    let chat = chat.expect_err("first setup is answered on the owner page");
    assert!(chat.contains("owner page"), "{chat}");
    nothing_written(&install);

    // The limits' own step for the same draft.
    let shown = install
        .tool(
            "present_mandate_for_signing",
            json!({"proposal_id": proposal_id}),
        )
        .await;
    println!("limits' own question: {shown:?}");
    let shown = shown.expect("the limits' own step shows the draft");
    let limits_text = shown["message_to_sign"]
        .as_str()
        .expect("the limits' own text")
        .to_string();
    assert_ne!(limits_text, combined);
    let id = shown["presentation_id"].as_str().expect("a presentation");
    let crossed = install
        .tool(
            "submit_mandate_signature",
            json!({"presentation_id": id, "signature": combined_sig}),
        )
        .await;
    println!("combined signature on the limits' own step: {crossed:?}");
    assert!(crossed.is_err(), "{crossed:?}");
    nothing_written(&install);
    // The owner's own signature on the limits' own text doesn't activate
    // them either before the Safe exists (the owners can't be read).
    let own = install
        .tool(
            "submit_mandate_signature",
            json!({"presentation_id": id, "signature": sign(&owner, &limits_text).await}),
        )
        .await;
    println!("the limits' own signature on their own step: {own:?}");
    assert!(own.is_err(), "{own:?}");
    nothing_written(&install);

    // The reverse: the limits' own signature on the combined step.
    let (status, out) = page
        .answer(&q, &sign(&owner, &limits_text).await, None)
        .await;
    assert_eq!(status, 409, "{out}");
    assert_eq!(out["code"], "no_common_owner", "{out}");
    nothing_written(&install);
    // The combined signature still answers its own question, on the page.
    let (status, out) = page.answer(&q, &combined_sig, None).await;
    assert_eq!((status, &out["status"]), (200, &json!("approved")), "{out}");
}
