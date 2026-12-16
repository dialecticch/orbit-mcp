//! A connection list changed in the file outside the approved routes is not adopted;
//! the approved list stays in effect and the agent is told, by network name only.
use super::config_watch::Tick;
use super::{EmptyArgs, Service};
use crate::connections_approved as approved;
use crate::onboard::rpc_stub_tests_support as rpc;
use rmcp::handler::server::wrapper::Parameters;

fn mainnet_stub(head: u64) -> rpc::Stub {
    let s = rpc::state(head, 0x11);
    s.lock().unwrap().chain_id = 1;
    s
}

fn write_config(svc: &Service, edit: impl FnOnce(&mut crate::settings::Settings)) {
    let mut s = svc.settings();
    edit(&mut s);
    std::fs::write(s.config_path(), toml::to_string(&s).unwrap()).unwrap();
}

fn set_mainnet(svc: &Service, url: &str) {
    write_config(svc, |s| {
        s.rpc_urls = toml::from_str(&format!("mainnet = \"{url}\"")).unwrap();
        s.fork.probe = "off".into();
        let demo = s.machines.get_mut("demo").unwrap();
        demo.rootfile = None;
        demo.swappers.clear();
    });
}

async fn tick(svc: &Service) -> Tick {
    loop {
        match svc.config_watch_tick().await {
            Tick::Busy => {
                drop(crate::onboard::setup_scope::MUTATION.lock().await);
                tokio::task::yield_now().await;
            }
            other => return other,
        }
    }
}

async fn head(svc: &Service) -> u64 {
    use alloy::providers::Provider as _;
    svc.providers()
        .get("mainnet")
        .unwrap()
        .get_block_number()
        .await
        .unwrap()
}

fn approved_mainnet(dir: &std::path::Path) -> Vec<String> {
    match approved::load(dir) {
        approved::Loaded::Found(m) => m[&approved::key("mainnet")].list(),
        _ => panic!("no approved record"),
    }
}

/// A Service running on `url`, approved through a supported route.
async fn service_on(dir: &std::path::Path, url: &str) -> Service {
    let svc = super::tests::offline_service(dir).await;
    approved::record(&svc.settings(), "mainnet", &[url.to_string()]).unwrap();
    set_mainnet(&svc, url);
    let loaded = svc.apply_refresh().await;
    assert_eq!(loaded["config"], "reloaded", "{loaded}");
    assert!(loaded.get("connections_not_used").is_none(), "{loaded}");
    svc
}

#[tokio::test]
async fn the_first_load_records_the_current_list_as_approved() {
    let dir = tempfile::tempdir().unwrap();
    let svc = super::tests::offline_service(dir.path()).await;
    assert!(!approved::path(dir.path()).exists());
    let ok = rpc::serve(mainnet_stub(100)).await;
    // An upgraded install: a file with no approved record yet.
    set_mainnet(&svc, &ok);
    let report = svc.apply_refresh().await;
    assert!(report.get("connections_not_used").is_none(), "{report}");
    assert_eq!(head(&svc).await, 100);
    assert_eq!(approved_mainnet(dir.path()), vec![ok.clone()]);
    // And a start from that file adopts nothing new.
    let restarted = Service::new(svc.settings()).await.unwrap();
    assert!(restarted.connections_not_used().is_none());
    assert_eq!(approved_mainnet(dir.path()), vec![ok]);
}

#[tokio::test]
async fn a_hand_edit_is_not_adopted_and_the_approved_list_keeps_being_used() {
    let dir = tempfile::tempdir().unwrap();
    let ok = rpc::serve(mainnet_stub(100)).await;
    let other = format!("{}/?apikey=SECRETKEY", rpc::serve(mainnet_stub(200)).await);
    let svc = service_on(dir.path(), &ok).await;
    assert_eq!(head(&svc).await, 100);

    // The watcher path.
    set_mainnet(&svc, &other);
    let report = match tick(&svc).await {
        Tick::Reloaded(v) => v,
        t => panic!("expected a reload, got {t:?}"),
    };
    assert_ne!(report["config"], "invalid_kept_previous", "{report}");
    assert_eq!(
        head(&svc).await,
        100,
        "the approved connection stays in use"
    );
    assert_eq!(svc.settings().rpc_urls["mainnet"].list(), vec![ok.clone()]);
    assert_eq!(approved_mainnet(dir.path()), vec![ok.clone()]);
    let warn = &report["connections_not_used"];
    assert_eq!(warn["chains"], serde_json::json!(["mainnet"]), "{report}");
    assert!(
        warn["message"].as_str().unwrap().contains("Ethereum"),
        "{warn}"
    );
    assert_eq!(warn["next_action"], approved::NEXT_ACTION);
    // The watcher does not retry the same content.
    assert_eq!(tick(&svc).await, Tick::InSync);

    // The refresh_state tool says the same.
    let res = svc.refresh_state(Parameters(EmptyArgs {})).await.unwrap();
    let text = res.content[0].as_text().unwrap().text.clone();
    let r: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        r["connections_not_used"]["chains"],
        serde_json::json!(["mainnet"]),
        "{r}"
    );
    assert_eq!(head(&svc).await, 100);
    for url in [&ok, &other] {
        assert!(!text.contains(url.as_str()), "{text}");
    }
    assert!(
        !text.contains("SECRETKEY") && !text.contains("127.0.0.1"),
        "{text}"
    );

    // health_check carries it too.
    let res = svc
        .health_check(Parameters(crate::tools::HealthCheckArgs::default()))
        .await
        .unwrap();
    let text = res.content[0].as_text().unwrap().text.clone();
    let h: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        h["connections_not_used"]["chains"],
        serde_json::json!(["mainnet"]),
        "{h}"
    );
    assert_eq!(
        h["connections_not_used"]["next_action"],
        approved::NEXT_ACTION
    );
    assert!(!text.contains("SECRETKEY"), "{text}");

    // Putting the file back clears it.
    set_mainnet(&svc, &ok);
    let report = svc.apply_refresh().await;
    assert!(report.get("connections_not_used").is_none(), "{report}");
    assert!(svc.connections_not_used().is_none());
}

#[tokio::test]
async fn a_restart_on_a_hand_edited_file_still_uses_the_approved_list() {
    let dir = tempfile::tempdir().unwrap();
    let ok = rpc::serve(mainnet_stub(100)).await;
    let other = rpc::serve(mainnet_stub(200)).await;
    let svc = service_on(dir.path(), &ok).await;
    let mut settings = svc.settings();
    drop(svc);
    settings.rpc_urls = toml::from_str(&format!("mainnet = \"{other}\"")).unwrap();
    let restarted = Service::new(settings).await.unwrap();
    assert_eq!(head(&restarted).await, 100);
    assert_eq!(
        restarted.connections_not_used().unwrap()["chains"],
        serde_json::json!(["mainnet"])
    );
}

#[tokio::test]
async fn an_approved_change_is_adopted() {
    let dir = tempfile::tempdir().unwrap();
    let ok = rpc::serve(mainnet_stub(100)).await;
    let next = rpc::serve(mainnet_stub(200)).await;
    let svc = service_on(dir.path(), &ok).await;
    approved::record(&svc.settings(), "mainnet", std::slice::from_ref(&next)).unwrap();
    set_mainnet(&svc, &next);
    let report = svc.apply_refresh().await;
    assert!(report.get("connections_not_used").is_none(), "{report}");
    assert_eq!(head(&svc).await, 200);
}

/// The owner-signed `record_rpc_profile` route records the new list as
/// approved, so its own reload adopts it.
#[cfg(feature = "write")]
#[tokio::test]
async fn a_signed_record_rpc_profile_updates_the_approved_list() {
    use crate::onboard::reference_rpc;
    use alloy::primitives::Address;
    use alloy::signers::Signer as _;
    const DEMO_SAFE: Address = Address::with_last_byte(1);
    let key: alloy::signers::local::PrivateKeySigner =
        "0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80"
            .parse()
            .unwrap();
    let stub = |head: u64| {
        let s = rpc::state(head, 0x11);
        {
            let mut st = s.lock().unwrap();
            st.chain_id = 1;
            st.owners.insert(DEMO_SAFE, (vec![key.address()], 1));
        }
        s
    };
    let r1 = rpc::serve(stub(100)).await;
    let r2 = rpc::serve(stub(100)).await;
    reference_rpc::set_test_references(vec![r1, r2]);
    let dir = tempfile::tempdir().unwrap();
    let ok = rpc::serve(stub(100)).await;
    let next = rpc::serve(stub(100)).await;
    let svc = service_on(dir.path(), &ok).await;
    let change = |url: &str| {
        Parameters(super::RecordRpcProfileArgs {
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
    };
    let asked = svc.record_rpc_profile(change(&next)).await.unwrap();
    let asked: serde_json::Value =
        serde_json::from_str(&asked.content[0].as_text().unwrap().text).unwrap();
    assert_eq!(asked["status"], "needs_owner_signature", "{asked}");
    // Not signed yet: nothing approved changes.
    assert_eq!(approved_mainnet(dir.path()), vec![ok.clone()]);
    let sig = key
        .sign_message(asked["message_to_sign"].as_str().unwrap().as_bytes())
        .await
        .unwrap();
    let mut signed = change(&next);
    signed.0.confirm = asked["confirm"].as_str().map(str::to_owned);
    signed.0.signature = Some(format!("0x{}", hex::encode(sig.as_bytes())));
    svc.record_rpc_profile(signed).await.unwrap();
    reference_rpc::set_test_references(vec![]);
    assert_eq!(approved_mainnet(dir.path()), vec![next.clone()]);
    assert_eq!(svc.settings().rpc_urls["mainnet"].list(), vec![next]);
    assert!(svc.connections_not_used().is_none());
}

/// Deleting the approved record while Orbit runs neither resets what is approved
/// nor goes unsaid.
#[tokio::test]
async fn deleting_the_record_while_running_is_said_and_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let ok = rpc::serve(mainnet_stub(100)).await;
    let other = rpc::serve(mainnet_stub(200)).await;
    let svc = service_on(dir.path(), &ok).await;
    for f in [approved::FILE, approved::BACKUP] {
        let _ = std::fs::remove_file(dir.path().join(f));
    }
    set_mainnet(&svc, &other);
    let report = svc.apply_refresh().await;
    let warn = &report["connections_not_used"];
    assert_eq!(warn["record_changed"], true, "{report}");
    assert_eq!(warn["chains"], serde_json::json!(["mainnet"]), "{report}");
    assert_eq!(head(&svc).await, 100);
    assert_eq!(approved_mainnet(dir.path()), vec![ok.clone()]);
    let res = svc
        .health_check(Parameters(crate::tools::HealthCheckArgs::default()))
        .await
        .unwrap();
    let h: serde_json::Value =
        serde_json::from_str(&res.content[0].as_text().unwrap().text).unwrap();
    assert_eq!(h["connections_not_used"]["record_changed"], true, "{h}");
}
