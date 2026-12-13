//! Unused-wallet tools through the Service: the chain is a local JSON-RPC stub whose answers
//! the test changes between the page's read and the click. The move is the
//! owner-only `set_aside_unused_wallets_for_owner`, never a tool.

use super::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Chain {
    balances: BTreeMap<Address, U256>,
    nonces: BTreeMap<Address, u64>,
    /// USDC/WETH held, answered for any token contract.
    tokens: BTreeMap<Address, U256>,
    token_reads: usize,
}

async fn rpc(
    axum::extract::State(chain): axum::extract::State<Arc<Mutex<Chain>>>,
    axum::Json(request): axum::Json<Value>,
) -> axum::Json<Value> {
    let mut chain = chain.lock().unwrap();
    let who = || -> Address { request["params"][0].as_str().unwrap().parse().unwrap() };
    let result = match request["method"].as_str().unwrap() {
        "eth_chainId" => json!("0x1"),
        "eth_blockNumber" => json!("0x10"),
        "eth_getBalance" => json!(format!(
            "0x{:x}",
            chain.balances.get(&who()).copied().unwrap_or_default()
        )),
        "eth_getTransactionCount" => json!(format!(
            "0x{:x}",
            chain.nonces.get(&who()).copied().unwrap_or_default()
        )),
        "eth_call" => {
            // balanceOf(address): selector, then the holder in the last 20 bytes.
            let call = &request["params"][0];
            let input = call["input"]
                .as_str()
                .or_else(|| call["data"].as_str())
                .unwrap();
            assert!(
                input.starts_with("0x70a08231"),
                "unexpected eth_call {input}"
            );
            let holder: Address = format!("0x{}", &input[input.len() - 40..]).parse().unwrap();
            chain.token_reads += 1;
            json!(format!(
                "0x{:064x}",
                chain.tokens.get(&holder).copied().unwrap_or_default()
            ))
        }
        _ => Value::Null,
    };
    axum::Json(json!({"jsonrpc":"2.0","id":request["id"],"result":result}))
}

struct Fixture {
    dir: tempfile::TempDir,
    svc: Service,
    chain: Arc<Mutex<Chain>>,
    server: tokio::task::JoinHandle<()>,
    operator: Address,
    guardian: Address,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

/// A state dir with a real saved agent wallet with no password file and a
/// real guardian with its password file.
fn save_locked_wallets(dir: &std::path::Path) -> (Address, Address) {
    let ks = dir.join("keystore");
    let role = |r| crate::keystore_wizard::parse_role(Some(r)).unwrap();
    let (_, operator) =
        crate::keystore_wizard::create(&ks, role("operator"), "operator-pass").unwrap();
    let (_, guardian) =
        crate::keystore_wizard::create(&ks, role("guardian"), "guardian-pass").unwrap();
    std::fs::write(ks.join("guardian.pass"), "guardian-pass").unwrap();
    (operator, guardian)
}

/// A fresh VM: no Safe set up yet, one network answered by the stub.
async fn fixture_with(edit: impl FnOnce(&mut crate::settings::Settings)) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let chain = Arc::new(Mutex::new(Chain::default()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let router = axum::Router::new()
        .route("/", axum::routing::post(rpc))
        .with_state(chain.clone());
    let server = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    let svc = crate::tools::tests::offline_service_with(dir.path(), |s| {
        s.machines.clear();
        s.rpc_urls
            .insert("mainnet".into(), crate::settings::Endpoints::One(url));
        edit(s);
    })
    .await;
    let (operator, guardian) = save_locked_wallets(dir.path());
    Fixture {
        dir,
        svc,
        chain,
        server,
        operator,
        guardian,
    }
}

async fn fixture() -> Fixture {
    fixture_with(|_| {}).await
}

async fn check(svc: &Service) -> Value {
    let r = svc
        .check_unused_wallets(Parameters(UnusedWalletsArgs::default()))
        .await
        .unwrap();
    serde_json::from_str(&crate::tools::tests::tool_text(&r)).unwrap()
}

#[test]
fn the_move_is_not_a_tool() {
    let names = Service::tool_names();
    assert!(names.iter().any(|n| n == "check_unused_wallets"));
    assert!(
        !names.iter().any(|n| n.contains("set_aside_unused")),
        "{names:?}"
    );
}

#[tokio::test]
async fn offered_for_never_used_wallets_then_moved_audited_and_setup_starts_fresh() {
    let f = fixture().await;
    assert_eq!(f.svc.operator_signer_state(), "locked");
    let answer = check(&f.svc).await;
    assert_eq!(answer["offer"], true, "{answer}");
    assert_eq!(answer["verdict"], "never_used");
    assert_eq!(answer["networks"], json!(["mainnet"]));
    assert_eq!(answer["wallets"].as_array().unwrap().len(), 2);
    assert_eq!(answer["message"], uw::OFFER);
    // USDC and WETH were read for both wallets.
    assert!(f.chain.lock().unwrap().token_reads >= 2);

    let done = f.svc.set_aside_unused_wallets_for_owner().await.unwrap();
    let folder = std::path::PathBuf::from(done["folder"].as_str().unwrap());
    assert!(folder.starts_with(f.dir.path().join("set-aside")), "{done}");
    assert_eq!(done["deleted"], false);
    // Plain words on screen; the exact path only in `folder`.
    assert_eq!(done["message"], uw::DONE);
    let ks = f.dir.path().join("keystore");
    for name in ["operator.json", "guardian.json", "guardian.pass"] {
        assert!(!ks.join(name).exists(), "{name} still in the keystore dir");
        assert!(folder.join(name).is_file(), "{name} was not kept");
    }
    let audit = std::fs::read_to_string(f.dir.path().join("audit.jsonl")).unwrap();
    let line = audit
        .lines()
        .find(|l| l.contains("set_aside_unused_wallets"))
        .expect("the move is in the audit log");
    assert!(
        line.contains("wallets_set_aside") && line.contains("owner"),
        "{line}"
    );
    // A refused attempt is on record too, with its code.
    let again = f
        .svc
        .set_aside_unused_wallets_for_owner()
        .await
        .unwrap_err();
    assert_eq!(again.code, "wallet_not_locked");
    let audit = std::fs::read_to_string(f.dir.path().join("audit.jsonl")).unwrap();
    let refused: Vec<&str> = audit
        .lines()
        .filter(|l| l.contains("set_aside_unused_wallets") && l.contains("wallet_not_locked"))
        .collect();
    assert_eq!(refused.len(), 1, "{audit}");
    assert!(
        refused[0].contains("owner") && refused[0].to_lowercase().contains("refused"),
        "{}",
        refused[0]
    );

    // The wizard continues as on a fresh state dir.
    assert_eq!(f.svc.operator_signer_state(), "absent");
    assert_eq!(crate::recovery::status(f.dir.path())["keys"], json!([]));
    f.svc
        .provision_keystore(crate::tools::write_tools::CreateKeystoreArgs { role: None })
        .await
        .expect("a fresh wallet is created");
    let fresh = crate::settings::keystore_recorded_address(&ks.join("operator.json")).unwrap();
    assert_ne!(fresh, f.operator);
    assert_eq!(
        crate::settings::keystore_recorded_address(&folder.join("operator.json")).unwrap(),
        f.operator
    );
}

#[tokio::test]
async fn the_click_rechecks_the_chain_and_refuses_a_used_wallet() {
    let f = fixture().await;
    assert_eq!(check(&f.svc).await["offer"], true);
    // Between the page's read and the click, the guardian sends a transaction.
    f.chain.lock().unwrap().nonces.insert(f.guardian, 1);
    let refused = f
        .svc
        .set_aside_unused_wallets_for_owner()
        .await
        .unwrap_err();
    assert_eq!(refused.code, "wallets_used");
    assert_eq!(refused.message, uw::USED);
    let audit = std::fs::read_to_string(f.dir.path().join("audit.jsonl")).unwrap();
    assert!(
        audit
            .lines()
            .any(|l| l.contains("set_aside_unused_wallets") && l.contains("wallets_used")),
        "{audit}"
    );
    let ks = f.dir.path().join("keystore");
    assert!(ks.join("operator.json").exists() && ks.join("guardian.pass").exists());
    assert!(!f.dir.path().join("set-aside").exists());
}

#[tokio::test]
async fn usdc_alone_is_a_use() {
    let f = fixture().await;
    // Gasless USDC payments leave native balance and nonce at zero.
    f.chain
        .lock()
        .unwrap()
        .tokens
        .insert(f.operator, U256::from(5_000_000u64));
    let answer = check(&f.svc).await;
    assert_eq!(answer["offer"], false);
    assert_eq!(answer["verdict"], "used");
    assert!(f.svc.set_aside_unused_wallets_for_owner().await.is_err());
}

#[tokio::test]
async fn a_wallet_a_configured_safe_names_is_never_offered() {
    let f = fixture_with(|_| {}).await;
    let guardian = f.guardian;
    let mut settings = f.svc.settings();
    let other = tempfile::tempdir().unwrap();
    let base = crate::tools::tests::offline_service(other.path())
        .await
        .settings();
    let mut cfg = base.machines["demo"].clone();
    cfg.guardian_address = Some(guardian);
    settings.machines.insert("demo".into(), cfg);
    *f.svc.inner.settings.write().unwrap() = settings;
    // Mark the demo Safe's setup as in progress, so only the name binds.
    f.svc
        .inner
        .unrooted
        .write()
        .unwrap()
        .insert("demo".into(), "in progress".into());
    let answer = check(&f.svc).await;
    assert_eq!(answer["verdict"], "used", "{answer}");
    let refused = f
        .svc
        .set_aside_unused_wallets_for_owner()
        .await
        .unwrap_err();
    assert_eq!(refused.code, "wallets_used");
}

#[tokio::test]
async fn any_finished_safe_means_no_offer() {
    // The offline fixture's demo Safe finished its first setup.
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    save_locked_wallets(dir.path());
    let cfg = svc.settings().machines["demo"].clone();
    assert!(svc.first_setup_complete("demo", &cfg));
    let answer = check(&svc).await;
    assert_eq!(answer["offer"], false);
    assert_eq!(answer["verdict"], "used");
}

#[tokio::test]
async fn a_failed_read_means_no_offer_and_no_move() {
    let dir = tempfile::tempdir().unwrap();
    // The fixture's mainnet endpoint refuses every connection.
    let svc = crate::tools::tests::offline_service_with(dir.path(), |s| s.machines.clear()).await;
    save_locked_wallets(dir.path());
    let answer = check(&svc).await;
    assert_eq!(answer["offer"], false, "{answer}");
    assert_eq!(answer["verdict"], "unconfirmed");
    assert_eq!(answer["message"], uw::UNCONFIRMED);
    let refused = svc.set_aside_unused_wallets_for_owner().await.unwrap_err();
    assert_eq!(refused.code, "wallets_unconfirmed");
    assert!(dir.path().join("keystore/operator.json").exists());
}

#[tokio::test]
async fn dev_networks_are_configured_networks_too() {
    let f = fixture_with(|s| {
        s.dev_rpc_urls
            .insert("base".into(), "http://127.0.0.1:1".into());
    })
    .await;
    assert_eq!(f.svc.configured_networks(), ["base", "mainnet"]);
    // The dev network can't be read, so nothing is offered.
    assert_eq!(check(&f.svc).await["verdict"], "unconfirmed");
}

#[tokio::test]
async fn nothing_is_offered_unless_the_saved_wallet_is_locked() {
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service_with(dir.path(), |s| s.machines.clear()).await;
    let answer = check(&svc).await;
    assert_eq!(answer["offer"], false);
    assert_eq!(answer["operator_signer"], "absent");
    let refused = svc.set_aside_unused_wallets_for_owner().await.unwrap_err();
    assert_eq!(refused.code, "wallet_not_locked");

    // A saved wallet with its password file is not locked.
    save_locked_wallets(dir.path());
    std::fs::write(dir.path().join("keystore/operator.pass"), "operator-pass").unwrap();
    assert_eq!(check(&svc).await["operator_signer"], "not_loaded");
    assert!(svc.set_aside_unused_wallets_for_owner().await.is_err());
    assert!(dir.path().join("keystore/operator.json").exists());
}

/// Review LOW 3: the set-aside runs only while the wallets saved here are the ones the owner
/// signed for. A different list refuses `confirmation_changed` and nothing moves.
#[tokio::test]
async fn set_aside_moves_only_the_wallets_the_owner_signed_for() {
    let f = fixture().await;
    let listed = crate::tools::owner_chat_steps::set_aside_wallet_list(f.dir.path());
    assert_eq!(listed.len(), 2, "{listed:?}");
    let other = json!({"wallets": [listed[0].clone()]});
    let refused = f
        .svc
        .set_aside_unused_wallets_as_signed(Some(&other))
        .await
        .unwrap_err();
    assert_eq!(refused.code, "confirmation_changed");
    assert!(f.dir.path().join("keystore/operator.json").is_file());
    let signed = json!({"wallets": listed, "request": "r-1"});
    let done = f
        .svc
        .set_aside_unused_wallets_as_signed(Some(&signed))
        .await
        .unwrap();
    assert_eq!(done["set_aside"], true, "{done}");
}
