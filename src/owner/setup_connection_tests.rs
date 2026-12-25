//! The setup page saves its own connection on a network whose wallet was taken out of Orbit: the
//! page may, the agent's route may not, and the network stays guarded throughout.
use super::*;
use crate::onboard::{
    reference_rpc::{self, AdoptionRefusal},
    rpc_stub_tests_support as rpc,
};
use crate::tools::Service;

const PAGE: Option<&str> = Some("http://127.0.0.1:7777");

async fn connection(chain_id: u64, hash: u8) -> String {
    let s = rpc::state(100, hash);
    s.lock().unwrap().chain_id = chain_id;
    rpc::serve(s).await
}

fn write_config(svc: &Service) {
    std::fs::write(
        svc.settings().config_path(),
        toml::to_string(&svc.settings()).unwrap(),
    )
    .unwrap();
}

/// Base had a Safe, its connections were approved, and the Safe left the settings.
async fn taken_out(dir: &std::path::Path) -> (Service, crate::settings::MachineConfig) {
    let first = connection(8453, 0x11).await;
    let svc = crate::tools::tests::offline_service_with(dir, |s| {
        let m = s.machines.get_mut("demo").unwrap();
        m.chain = "base".into();
        m.rootfile = None;
        m.swappers.clear();
        s.rpc_urls = toml::from_str(&format!("base = \"{first}\"")).unwrap();
    })
    .await;
    crate::connections_approved::record(&svc.settings(), "base", std::slice::from_ref(&first))
        .unwrap();
    let machine = svc.settings().machines["demo"].clone();
    let svc = crate::tools::tests::offline_service_with(dir, |s| {
        *s = svc.settings();
        s.machines.clear();
    })
    .await;
    write_config(&svc);
    assert!(guarded(&svc));
    reference_rpc::set_test_references(vec![
        connection(8453, 0x11).await,
        connection(8453, 0x11).await,
    ]);
    (svc, machine)
}

fn guarded(svc: &Service) -> bool {
    crate::connections_approved::guarded_without_safe(&svc.settings(), "base")
}

fn saved(svc: &Service) -> Option<String> {
    svc.settings().rpc_urls["base"]
        .primary()
        .map(str::to_string)
}

/// `POST /api/console/record_rpc_profile`, as the setup page sends it.
#[cfg(test)]
async fn save(svc: &Service, origin: Option<&str>, url: &str) -> (u16, serde_json::Value) {
    let state = AppState {
        ctx: Arc::new(std::sync::RwLock::new(svc.pipeline_snapshot())),
        service: Some(svc.clone()),
        token: Arc::new("t".into()),
        guard: Arc::new(GuardConfig { hosts: vec![] }),
        read_bucket: Arc::new(RateBuckets::new(60, 60)),
        sig_failures: Arc::new(RateBuckets::new(60, 30)),
        owner_sign_begins: Arc::new(RateBuckets::new(60, 30)),
    };
    let mut headers = HeaderMap::new();
    headers.insert("authorization", "Bearer t".parse().unwrap());
    headers.insert("host", "127.0.0.1:7777".parse().unwrap());
    if let Some(o) = origin {
        headers.insert("origin", o.parse().unwrap());
    }
    let body = serde_json::json!({"kind": "private", "chain": "base", "url": url});
    let r = console_call(
        State(state),
        Path("record_rpc_profile".into()),
        headers,
        Some(Json(body)),
    )
    .await;
    let status = r.status().as_u16();
    let bytes = axum::body::to_bytes(r.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}

async fn from_chat(svc: &Service, url: &str) -> rmcp::ErrorData {
    let args = serde_json::json!({"kind": "private", "chain": "base", "url": url});
    svc.record_rpc_profile(rmcp::handler::server::wrapper::Parameters(
        serde_json::from_value(args).unwrap(),
    ))
    .await
    .unwrap_err()
}

#[tokio::test]
async fn the_page_saves_and_chat_stays_refused_before_and_after() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, machine) = taken_out(dir.path()).await;
    let before = saved(&svc);
    let own = connection(8453, 0x11).await;

    let refused = from_chat(&svc, &own).await;
    assert_eq!(refused.data.unwrap()["code"], "connection_owner_page_only");
    // The token without the page's origin, or with another site's, is the agent's route too.
    for origin in [None, Some("https://elsewhere.example")] {
        let (status, v) = save(&svc, origin, &own).await;
        assert_eq!(status, 400, "{v}");
        assert_eq!(v["data"]["code"], "connection_owner_page_only", "{v}");
    }
    assert_eq!(saved(&svc), before);

    let (status, v) = save(&svc, PAGE, &own).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(saved(&svc), Some(own.clone()));
    assert!(guarded(&svc), "the page's save must not lift the guard");

    let other = connection(8453, 0x11).await;
    let refused = from_chat(&svc, &other).await;
    assert_eq!(refused.data.unwrap()["code"], "connection_owner_page_only");
    assert_eq!(saved(&svc), Some(own));

    // The new wallet's network is guarded from the start.
    let mut with_safe = svc.settings();
    with_safe.machines.insert("base-safe".into(), machine);
    assert!(crate::connections_approved::is_guarded(&with_safe, "base"));
}

#[tokio::test]
async fn the_page_saves_nothing_orbits_reference_does_not_confirm() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, _) = taken_out(dir.path()).await;
    let before = saved(&svc);

    let (status, v) = save(&svc, PAGE, &connection(8453, 0x22).await).await;
    assert_eq!(status, 400, "{v}");
    assert_eq!(v["data"]["code"], AdoptionRefusal::DifferentChain.code());
    assert_eq!(
        v["data"]["owner_words"],
        AdoptionRefusal::DifferentChain.sentence()
    );

    reference_rpc::set_test_references(vec!["http://127.0.0.1:1".into()]);
    let (status, v) = save(&svc, PAGE, &connection(8453, 0x11).await).await;
    assert_eq!(status, 400, "{v}");
    assert_eq!(v["data"]["code"], AdoptionRefusal::NoReference.code());

    assert_eq!(saved(&svc), before);
    assert!(guarded(&svc));
}
