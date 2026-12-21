//! A Safe connected with `configure_safe` (or by an earlier version's connect) has no setup
//! receipts. The owner page's setup reads show it; every setup action still refuses it. The
//! portal snapshot reads it through `get_onboarding_status`, not through the page's setup reads,
//! so it has a readiness row and no receipt refusal. Both module cases: without Orbit's
//! module (zero) and with one.

use super::*;

const SAFE: &str = "0x5aFE00000000000000000000000000000000A001";
const MODULE: &str = "0x5AfE00000000000000000000000000000000b001";

async fn connected(dir: &std::path::Path, module: &str) -> crate::tools::Service {
    let toml = format!(
        r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"

[rpc_urls]
base = "http://127.0.0.1:1"

[packages]
dir = "{pkgs}"

[safes.demo]
chain = "base"
safe = "{SAFE}"
module = "{module}"
default_context = true
"#,
        db = dir.join("t.db").display(),
        audit = dir.join("audit.jsonl").display(),
        pkgs = dir.join("pkgs").display(),
    );
    let mut settings: crate::settings::Settings = toml::from_str(&toml).unwrap();
    settings.state_dir = Some(dir.to_path_buf());
    settings.owner.token_file = dir.join("owner-token");
    settings.config_path = Some(dir.join("config.toml"));
    crate::tools::Service::new(settings).await.unwrap()
}

fn app_state(svc: &crate::tools::Service) -> AppState {
    AppState {
        ctx: svc.pipeline_handle(),
        service: Some(svc.clone()),
        token: Arc::new("t".into()),
        guard: Arc::new(GuardConfig { hosts: vec![] }),
        read_bucket: Arc::new(RateBuckets::new(60, 60)),
        sig_failures: Arc::new(RateBuckets::new(60, 30)),
        owner_sign_begins: Arc::new(RateBuckets::new(60, 30)),
    }
}

fn scope_query() -> std::collections::BTreeMap<String, String> {
    let scope = serde_json::json!({
        "expected_destination_chain_id": 8453,
        "destination_safe": "demo",
        "expected_destination_safe": SAFE,
    });
    [
        ("chain".to_string(), "base".to_string()),
        ("setup_scope".to_string(), scope.to_string()),
    ]
    .into()
}

#[cfg(test)]
async fn rail_body(svc: &crate::tools::Service) -> (u16, String) {
    let mut h = HeaderMap::new();
    h.insert("authorization", "Bearer t".parse().unwrap());
    h.insert("host", "127.0.0.1:7777".parse().unwrap());
    let r = onboarding_rail(
        State(app_state(svc)),
        axum::extract::Query(scope_query()),
        h,
    )
    .await;
    let status = r.status().as_u16();
    let body = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
    (status, String::from_utf8_lossy(&body).into_owned())
}

const RECEIPT_REFUSAL: &str = "Chain-keyed setup receipts do not belong to this Safe";

#[tokio::test(flavor = "multi_thread")]
async fn a_connected_safe_without_receipts_loads_on_the_page_with_and_without_a_module() {
    for module in [format!("0x{}", "0".repeat(40)), MODULE.to_string()] {
        let dir = tempfile::tempdir().unwrap();
        let svc = connected(dir.path(), &module).await;
        let scope: crate::onboard::setup_scope::Scope =
            serde_json::from_str(&scope_query()["setup_scope"]).unwrap();
        let settings = svc.settings();

        // Before (and still for every setup action): the write-path check refuses it.
        let write = crate::onboard::setup_scope::validate(&settings, "base", Some(&scope));
        assert!(
            write.as_ref().is_err_and(|e| e.contains(RECEIPT_REFUSAL)),
            "module {module}: {write:?}"
        );
        // After: the page's read accepts it.
        assert!(
            crate::onboard::setup_scope::validate_for_read(&settings, "base", Some(&scope)).is_ok(),
            "module {module}"
        );

        // The page's rail read: not refused for receipts any more (the read itself may still say
        // the chain couldn't be read: this test's RPC is a closed port).
        let (status, body) = rail_body(&svc).await;
        eprintln!("module {module}: rail {status} {body}");
        assert!(
            !body.contains(RECEIPT_REFUSAL),
            "module {module}: rail {status} {body}"
        );

        // The portal snapshot for that Safe. Its readiness row is always there. Its protection
        // entry comes from `get_onboarding_status`, which adds one only once the execution path
        // is confirmed: a Safe connected without that has none, before this change and after
        // (this change touches only the owner page's setup reads). Whatever is there never
        // carries the receipt refusal.
        let (protection, readiness) = super::portal_routes::wallet_reads(&svc).await;
        let ready = readiness.iter().find(|e| e["safe"] == "demo").cloned();
        let entry = protection.iter().find(|e| e["safe"] == "demo").cloned();
        eprintln!("module {module}: readiness {ready:?} protection {entry:?}");
        assert!(
            ready.is_some(),
            "module {module}: no readiness row: {readiness:?}"
        );
        let snapshot = format!("{protection:?} {readiness:?}");
        assert!(
            !snapshot.contains(RECEIPT_REFUSAL),
            "module {module}: {snapshot}"
        );
    }
}
