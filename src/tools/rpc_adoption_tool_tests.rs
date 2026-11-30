//! The agent may change a set-up network's connection from MCP,
//! and Orbit adopts it only when its reference connections agree.
use crate::onboard::{
    reference_rpc,
    rpc_stub_tests_support::{self as rpc, Stub},
};
use crate::tools::{RecordRpcProfileArgs, Service};
use alloy::primitives::Address;
use rmcp::handler::server::wrapper::Parameters;

/// `offline_service`'s demo Safe on mainnet.
const DEMO_SAFE: Address = Address::with_last_byte(1);
/// The canonical Anvil #0 key's address (never a real wallet): it signs the
/// connection change.
const OWNER: Address = alloy::primitives::address!("f39Fd6e51aad88F6F4ce6aB8827279cffFb92266");

fn owner_key() -> alloy::signers::local::PrivateKeySigner {
    "0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80"
        .parse()
        .unwrap()
}
const ATTACKER: Address = Address::repeat_byte(0xee);

fn mainnet(hash: u8, owners: Vec<Address>) -> Stub {
    let s = rpc::state(100, hash);
    {
        let mut st = s.lock().unwrap();
        st.chain_id = 1;
        st.owners.insert(DEMO_SAFE, (owners, 1));
    }
    s
}

async fn service(dir: &std::path::Path) -> Service {
    let svc = crate::tools::tests::offline_service(dir).await;
    {
        let mut settings = svc.inner.settings.write().unwrap();
        settings.machines.get_mut("demo").unwrap().rootfile = None;
        settings.machines.get_mut("demo").unwrap().swappers.clear();
    }
    std::fs::write(
        svc.settings().config_path(),
        toml::to_string(&svc.settings()).unwrap(),
    )
    .unwrap();
    svc
}

fn change(url: &str) -> Parameters<RecordRpcProfileArgs> {
    Parameters(RecordRpcProfileArgs {
        replace_private: None,
        confirm: None,
        signature: None,
        signer_address: None,
        setup_scope: None,
        kind: "private".into(),
        url: None,
        urls: vec![url.to_string()],
        chain: Some("mainnet".into()),
    })
}

async fn with_reference(owners: Vec<Address>) {
    let first = rpc::serve(mainnet(0x11, owners.clone())).await;
    let second = rpc::serve(mainnet(0x11, owners)).await;
    reference_rpc::set_test_references(vec![first, second]);
}

fn saved(svc: &Service) -> Option<String> {
    svc.settings().rpc_urls["mainnet"]
        .primary()
        .map(str::to_string)
}

#[tokio::test]
async fn a_matching_connection_is_adopted_from_mcp() {
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path()).await;
    with_reference(vec![OWNER]).await;
    // A key in the query, as a provider's would be: never shown.
    let url = format!(
        "{}/?apikey=TESTKEY",
        rpc::serve(mainnet(0x11, vec![OWNER])).await
    );
    // The read-only build sends nothing, so it has no owner-signed steps:
    // the matching connection is adopted directly.
    #[cfg(not(feature = "write"))]
    {
        let _ = owner_key;
        svc.record_rpc_profile(change(&url)).await.unwrap();
        assert_eq!(saved(&svc), Some(url));
    }
    #[cfg(feature = "write")]
    {
        let before = saved(&svc);
        // Replacing a set-up network's connection needs the owner's
        // signature; the first call changes nothing.
        let asked = svc.record_rpc_profile(change(&url)).await.unwrap();
        let asked: serde_json::Value =
            serde_json::from_str(&asked.content[0].as_text().unwrap().text).unwrap();
        assert_eq!(asked["status"], "needs_owner_signature");
        // The owner reads the new list, place and scheme://host only;
        // the digests bind it exactly; the key never shows.
        assert!(!asked.to_string().contains("TESTKEY"), "{asked}");
        let message = asked["message_to_sign"].as_str().unwrap();
        assert!(message.contains("primary http://127.0.0.1/…"), "{message}");
        assert!(
            asked["owner_sentence"]
                .as_str()
                .unwrap()
                .contains("The new list: primary http://127.0.0.1/…")
        );
        assert_eq!(saved(&svc), before);
        use alloy::signers::Signer as _;
        let sig = owner_key()
            .sign_message(asked["message_to_sign"].as_str().unwrap().as_bytes())
            .await
            .unwrap();
        let mut signed = change(&url);
        signed.0.confirm = asked["confirm"].as_str().map(str::to_owned);
        signed.0.signature = Some(format!("0x{}", hex::encode(sig.as_bytes())));
        svc.record_rpc_profile(signed).await.unwrap();
        assert_eq!(saved(&svc), Some(url));
    }
}

/// An appended fallback can still answer hedged
/// or first reads, so on a Safe's network it needs the owner's signature
/// too (write build). The read-only build sends nothing and adopts it.
#[tokio::test]
async fn adding_a_fallback_needs_the_owners_signature_too() {
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path()).await;
    with_reference(vec![OWNER]).await;
    let current = rpc::serve(mainnet(0x11, vec![OWNER])).await;
    {
        let mut settings = svc.inner.settings.write().unwrap();
        settings.rpc_urls = toml::from_str(&format!("mainnet = \"{current}\"")).unwrap();
    }
    // The starting list, set through an approved route.
    crate::connections_approved::record(&svc.settings(), "mainnet", std::slice::from_ref(&current))
        .unwrap();
    std::fs::write(
        svc.settings().config_path(),
        toml::to_string(&svc.settings()).unwrap(),
    )
    .unwrap();
    let _ = svc.apply_refresh().await;
    let fallback = rpc::serve(mainnet(0x11, vec![OWNER])).await;
    let mut add = change(&current);
    add.0.urls = vec![current.clone(), fallback.clone()];
    #[cfg(feature = "write")]
    {
        let asked = svc.record_rpc_profile(add).await.unwrap();
        let asked: serde_json::Value =
            serde_json::from_str(&asked.content[0].as_text().unwrap().text).unwrap();
        assert_eq!(asked["status"], "needs_owner_signature", "{asked}");
        assert!(
            asked["message_to_sign"]
                .as_str()
                .unwrap()
                .contains("fallback 1 http://127.0.0.1/…")
        );
        assert_eq!(
            svc.settings().rpc_urls["mainnet"].list(),
            vec![current.clone()]
        );
        use alloy::signers::Signer as _;
        let sig = owner_key()
            .sign_message(asked["message_to_sign"].as_str().unwrap().as_bytes())
            .await
            .unwrap();
        let mut signed = change(&current);
        signed.0.urls = vec![current.clone(), fallback.clone()];
        signed.0.confirm = asked["confirm"].as_str().map(str::to_owned);
        signed.0.signature = Some(format!("0x{}", hex::encode(sig.as_bytes())));
        svc.record_rpc_profile(signed).await.unwrap();
    }
    #[cfg(not(feature = "write"))]
    svc.record_rpc_profile(add).await.unwrap();
    assert_eq!(
        svc.settings().rpc_urls["mainnet"].list(),
        vec![current, fallback]
    );
}

#[tokio::test]
async fn a_connection_with_a_different_history_is_refused_and_nothing_saved() {
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path()).await;
    let before = saved(&svc);
    with_reference(vec![OWNER]).await;
    let url = rpc::serve(mainnet(0x22, vec![OWNER])).await;
    let err = svc.record_rpc_profile(change(&url)).await.unwrap_err();
    assert_eq!(
        err.data.unwrap()["code"],
        reference_rpc::AdoptionRefusal::DifferentChain.code()
    );
    assert_eq!(saved(&svc), before);
}

#[tokio::test]
async fn a_connection_reporting_different_owners_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path()).await;
    let before = saved(&svc);
    with_reference(vec![OWNER]).await;
    let url = rpc::serve(mainnet(0x11, vec![ATTACKER])).await;
    let err = svc.record_rpc_profile(change(&url)).await.unwrap_err();
    assert_eq!(
        err.data.unwrap()["code"],
        reference_rpc::AdoptionRefusal::DifferentOwners.code()
    );
    assert_eq!(saved(&svc), before);
}

#[tokio::test]
async fn an_unreachable_reference_refuses_rather_than_adopting_unchecked() {
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path()).await;
    let before = saved(&svc);
    reference_rpc::set_test_references(vec!["http://127.0.0.1:1".into()]);
    let url = rpc::serve(mainnet(0x11, vec![OWNER])).await;
    let err = svc.record_rpc_profile(change(&url)).await.unwrap_err();
    assert_eq!(
        err.data.unwrap()["code"],
        reference_rpc::AdoptionRefusal::NoReference.code()
    );
    assert!(err.message.contains("not saved"), "{}", err.message);
    assert_eq!(saved(&svc), before);
}

/// Orbit's own config write reloads once, in the call; the config
/// watcher then finds the file already loaded and does not reload again.
/// From a one-shot (no role) the answer says how a running Orbit gets it.
#[tokio::test]
async fn an_in_process_change_is_not_reloaded_again_by_the_watcher() {
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path()).await;
    with_reference(vec![OWNER]).await;
    let url = rpc::serve(mainnet(0x11, vec![OWNER])).await;
    let res = svc.record_rpc_profile(change(&url)).await.unwrap();
    #[cfg(feature = "write")]
    let res = {
        let asked: serde_json::Value =
            serde_json::from_str(&res.content[0].as_text().unwrap().text).unwrap();
        use alloy::signers::Signer as _;
        let sig = owner_key()
            .sign_message(asked["message_to_sign"].as_str().unwrap().as_bytes())
            .await
            .unwrap();
        let mut signed = change(&url);
        signed.0.confirm = asked["confirm"].as_str().map(str::to_owned);
        signed.0.signature = Some(format!("0x{}", hex::encode(sig.as_bytes())));
        svc.record_rpc_profile(signed).await.unwrap()
    };
    #[cfg(not(feature = "write"))]
    let _ = owner_key;
    let body: serde_json::Value =
        serde_json::from_str(&res.content[0].as_text().unwrap().text).unwrap();
    assert_eq!(saved(&svc), Some(url));
    assert_eq!(body["refresh"]["config"], "reloaded", "{body}");
    assert!(
        body["running_orbit"]
            .as_str()
            .is_some_and(|s| s.contains("by itself within about 60 seconds")),
        "{body}"
    );
    assert_eq!(
        svc.config_watch_tick().await,
        crate::tools::config_watch::Tick::InSync
    );
}
