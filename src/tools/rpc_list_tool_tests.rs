//! `record_rpc_profile` with an ordered `urls` list.
use crate::tools::{RecordRpcProfileArgs, Service};
use rmcp::handler::server::wrapper::Parameters;

async fn service(dir: &std::path::Path) -> Service {
    let mut settings: crate::settings::Settings = toml::from_str(&format!(
        "[mcp]\nposition_index_db = {:?}\naudit_log = {:?}\n[rpc_urls]\nbase = \"http://127.0.0.1:1\"\n",
        dir.join("t.db"),
        dir.join("audit.jsonl")
    ))
    .unwrap();
    settings.state_dir = Some(dir.to_path_buf());
    settings.owner.token_file = dir.join("owner-token");
    settings.config_path = Some(dir.join("config.toml"));
    Service::new(settings).await.unwrap()
}

/// A bad list is refused before anything is probed or saved, and the refusal
/// never repeats an address.
#[tokio::test]
async fn a_bad_list_refuses_before_any_probe_and_hides_the_address() {
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path()).await;
    let config_before = std::fs::read(dir.path().join("config.toml")).ok();
    for (url, urls, why) in [
        (
            Some("https://example.invalid/secret-test-key".to_string()),
            vec!["https://example.invalid/other-secret".to_string()],
            "not both",
        ),
        (
            None,
            vec![
                "https://example.invalid/secret-test-key".to_string(),
                "https://example.invalid/secret-test-key".to_string(),
            ],
            "entry 2 repeats",
        ),
        (
            None,
            vec!["wss://example.invalid/secret-test-key".to_string()],
            "entry 1 is not an http(s) endpoint",
        ),
        // Plain http to another machine is refused as on the owner page.
        (
            None,
            vec!["http://example.invalid:8545/secret-test-key".to_string()],
            "entry 1 uses plain http to another machine",
        ),
    ] {
        let e = svc
            .record_rpc_profile(Parameters(RecordRpcProfileArgs {
                replace_private: None,
                confirm: None,
                signature: None,
                signer_address: None,
                setup_scope: None,
                kind: "private".into(),
                url,
                urls,
                chain: Some("base".into()),
            }))
            .await
            .unwrap_err();
        assert!(e.message.contains(why), "{}", e.message);
        assert!(!e.message.contains("secret"), "{}", e.message);
        assert_eq!(
            std::fs::read(dir.path().join("config.toml")).ok(),
            config_before
        );
    }
}

/// The schema offers the list next to url.
#[test]
fn the_argument_schema_offers_an_ordered_list() {
    let schema = serde_json::to_value(schemars::schema_for!(RecordRpcProfileArgs)).unwrap();
    assert_eq!(schema["properties"]["urls"]["type"], "array", "{schema}");
}

/// A connection that answers `eth_chainId` as `chain_id`.
async fn endpoint(chain_id: u64) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let handler = move |axum::Json(v): axum::Json<serde_json::Value>| async move {
        axum::Json(
            serde_json::json!({"jsonrpc":"2.0","id":v["id"],"result":format!("0x{chain_id:x}")}),
        )
    };
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            axum::Router::new().route("/", axum::routing::post(handler)),
        )
        .await
        .unwrap();
    });
    (url, server)
}

/// A list for a network that is already set up is saved in its
/// order, and the answer names the first as `url` and the rest as
/// `fallbacks`. No public fallback is added.
#[tokio::test]
async fn an_ordered_list_is_saved_in_order() {
    crate::onboard::reference_rpc::skip_adoption_check_on_this_test_thread();
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    {
        let mut settings = svc.inner.settings.write().unwrap();
        settings.machines.get_mut("demo").unwrap().rootfile = None;
    }
    std::fs::write(
        svc.settings().config_path(),
        toml::to_string(&svc.settings()).unwrap(),
    )
    .unwrap();
    let (first, a) = endpoint(1).await;
    let (second, b) = endpoint(1).await;
    let result = svc
        .record_rpc_profile(Parameters(RecordRpcProfileArgs {
            replace_private: None,
            confirm: None,
            signature: None,
            signer_address: None,
            setup_scope: None,
            kind: "private".into(),
            url: None,
            urls: vec![first.clone(), format!("{second}/")],
            chain: Some("mainnet".into()),
        }))
        .await
        .unwrap();
    let text: String = result
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.clone()))
        .collect();
    let body: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["url"], first);
    assert_eq!(body["fallbacks"], serde_json::json!([format!("{second}/")]));
    assert_eq!(
        svc.settings().rpc_urls["mainnet"].list(),
        vec![first, format!("{second}/")]
    );
    a.abort();
    b.abort();
}

/// On HyperEVM each entry is asked the order path's pinned read
/// before the save; a connection that serves HyperCore reads only at
/// `latest` is named in `pinned_reads`, in plain words, and the save goes
/// ahead (a measurement, like the block probe).
#[tokio::test]
async fn a_hyperevm_list_names_a_connection_that_cant_serve_orders() {
    use crate::reads::pinned_call::tests::hl_rpc;
    crate::onboard::reference_rpc::skip_adoption_check_on_this_test_thread();
    let (reference, _, r) = hl_rpc(98, false).await;
    crate::onboard::reference_rpc::set_test_references(vec![reference]);
    let (good, _, a) = hl_rpc(100, false).await;
    let (latest_only, _, b) = hl_rpc(100, true).await;
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    {
        let mut settings = svc.inner.settings.write().unwrap();
        let demo = settings.machines.get_mut("demo").unwrap();
        demo.rootfile = None;
        demo.chain = "hyperevm".into();
        settings.rpc_urls.insert(
            "hyperevm".into(),
            crate::settings::Endpoints::from(good.as_str()),
        );
    }
    std::fs::write(
        svc.settings().config_path(),
        toml::to_string(&svc.settings()).unwrap(),
    )
    .unwrap();
    let result = svc
        .record_rpc_profile(Parameters(RecordRpcProfileArgs {
            replace_private: None,
            confirm: None,
            signature: None,
            signer_address: None,
            setup_scope: None,
            kind: "private".into(),
            url: None,
            urls: vec![good.clone(), latest_only.clone()],
            chain: Some("hyperevm".into()),
        }))
        .await
        .unwrap();
    let text: String = result
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.clone()))
        .collect();
    let body: serde_json::Value = serde_json::from_str(&text).unwrap();
    let check = &body["pinned_reads"];
    assert_eq!(check["block"], 98, "{body}");
    assert_eq!(check["not_served"], serde_json::json!([2]), "{body}");
    assert_eq!(check["endpoints"][0]["status"], "ok", "{body}");
    assert!(
        check["note"]
            .as_str()
            .unwrap()
            .starts_with("Connection 2 can't answer right now. Orbit uses your other connection"),
        "{body}"
    );
    assert_eq!(
        svc.settings().rpc_urls["hyperevm"].list(),
        vec![good, latest_only],
        "saved anyway"
    );
    crate::onboard::reference_rpc::set_test_references(vec![]);
    r.abort();
    a.abort();
    b.abort();
}

/// An Ethereum service whose network is already set up, so a single `url` reaches
/// the address checks and the probe.
async fn set_up_service(dir: &std::path::Path) -> Service {
    let svc = crate::tools::tests::offline_service(dir).await;
    {
        let mut settings = svc.inner.settings.write().unwrap();
        settings.machines.get_mut("demo").unwrap().rootfile = None;
    }
    std::fs::write(
        svc.settings().config_path(),
        toml::to_string(&svc.settings()).unwrap(),
    )
    .unwrap();
    svc
}

async fn refuse(svc: &Service, url: Option<String>, urls: Vec<String>) -> rmcp::ErrorData {
    svc.record_rpc_profile(Parameters(RecordRpcProfileArgs {
        replace_private: None,
        confirm: None,
        signature: None,
        signer_address: None,
        setup_scope: None,
        kind: "private".into(),
        url,
        urls,
        chain: Some("mainnet".into()),
    }))
    .await
    .unwrap_err()
}

/// An address refused by its form carries the owner's sentence and a stable code;
/// the agent's message is unchanged and the sentence never repeats the address.
#[tokio::test]
async fn an_address_refused_by_its_form_has_the_owners_words() {
    let dir = tempfile::tempdir().unwrap();
    let svc = set_up_service(dir.path()).await;
    for (url, urls, message) in [
        (
            Some("http://example.invalid:8545/secret-test-key".to_string()),
            vec![],
            "The supplied RPC URL uses plain http to another machine; use an https address \
             (plain http is only for a node on this device)",
        ),
        (
            Some("ftp://example.invalid/secret-test-key".to_string()),
            vec![],
            "The supplied RPC URL is not an http(s) endpoint",
        ),
        (
            None,
            vec!["wss://example.invalid/secret-test-key".to_string()],
            "urls entry 1 is not an http(s) endpoint; nothing was saved.",
        ),
    ] {
        let e = refuse(&svc, url, urls).await;
        assert_eq!(e.message, message);
        let data = e.data.expect("structured data");
        assert_eq!(data["code"], "connection_address_invalid", "{data}");
        assert_eq!(
            data["owner_words"],
            "Use an address that starts with https://. Only a node on this computer can use http://.",
            "{data}"
        );
    }
}

/// A connection that does not answer is refused with the network's name in the
/// owner's sentence, never the address.
#[tokio::test]
async fn an_unreachable_connection_has_the_owners_words() {
    let dir = tempfile::tempdir().unwrap();
    let svc = set_up_service(dir.path()).await;
    let e = refuse(
        &svc,
        Some("http://127.0.0.1:1/secret-test-key".into()),
        vec![],
    )
    .await;
    assert!(
        e.message.starts_with("RPC identity check failed: "),
        "{}",
        e.message
    );
    let data = e.data.expect("structured data");
    assert_eq!(data["code"], "connection_unreachable", "{data}");
    assert_eq!(
        data["owner_words"],
        "Orbit couldn't reach an Ethereum connection at this address. Check the address and try again.",
        "{data}"
    );
}

/// A connection that answers as another network gets the same sentence and its own code.
#[tokio::test]
async fn a_connection_on_another_network_has_the_owners_words() {
    let dir = tempfile::tempdir().unwrap();
    let svc = set_up_service(dir.path()).await;
    let (base, server) = endpoint(8453).await;
    let e = refuse(&svc, Some(base), vec![]).await;
    assert_eq!(
        e.message,
        "RPC answered chain 8453, expected 1; config was not changed"
    );
    let data = e.data.expect("structured data");
    assert_eq!(data["code"], "connection_wrong_network", "{data}");
    assert_eq!(
        data["owner_words"],
        "Orbit couldn't reach an Ethereum connection at this address. Check the address and try again.",
        "{data}"
    );
    server.abort();
}
