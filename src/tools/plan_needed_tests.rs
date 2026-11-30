//! `get_billing_status` against a loopback curator that reports the free plan while an installed package needs pro.
use super::*;
use crate::packages::test_support::{VECTORS_KEY, demo_manifest, sign_manifest};
use rmcp::handler::server::wrapper::Parameters;
use serde_json::{Value, json};

async fn status(svc: &Service) -> Value {
    let r = svc
        .get_billing_status(Parameters(BillingStatusArgs {
            machine: Some("demo".into()),
            refresh_index: Some(false),
        }))
        .await
        .expect("billing answer");
    serde_json::from_str(&r.content[0].as_text().expect("text").text).expect("json answer")
}

/// A curator that answers one billing read with `body`.
async fn curator_once(body: String) -> u16 {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut sock, _) = l.accept().await.unwrap();
        let mut buf = vec![0u8; 8192];
        let _ = sock.read(&mut buf).await.unwrap();
        let resp = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        sock.write_all(resp.as_bytes()).await.unwrap();
    });
    port
}

/// A free plan with an installed package that needs pro never reads "nothing to pay"; it names the plan and the quote call.
#[tokio::test]
async fn a_package_that_needs_a_higher_plan_is_never_nothing_to_pay() {
    let dir = tempfile::tempdir().unwrap();
    let svc = crate::tools::tests::offline_service(dir.path()).await;
    let safe = svc.machine_cfg("demo").unwrap().safe;
    let free = json!({"safe": safe, "layers": []});
    let port = curator_once(free.to_string()).await;
    let mut v = demo_manifest(
        "dialectic/usd-yield",
        Some(&format!("http://127.0.0.1:{port}")),
    );
    let chain = v["chains"]["8453"].take();
    v["chains"] = json!({ "1": chain });
    v["metadata"]["chains"] = json!([1]);
    v["access"] = json!({"min_tier": "pro"});
    sign_manifest(&mut v, VECTORS_KEY);
    let manifest: crate::packages::PackageManifest = serde_json::from_value(v).unwrap();
    assert_eq!(
        crate::packages::declared_min_tier(&manifest).as_deref(),
        Some("pro")
    );
    svc.inner
        .packages
        .install(
            "demo",
            crate::packages::registry::InstalledPackage {
                package_id: manifest.package_id.clone(),
                version: manifest.version.clone(),
                installed_at_unix: 0,
                api_key: Some("dlk_lane_b_fixture".into()),
                manifest,
                content_hash: None,
                signed_manifest: None,
            },
        )
        .unwrap();
    let v = status(&svc).await;
    let line = v["status_line"].as_str().unwrap();
    assert!(!line.contains("nothing to pay"), "{line}");
    assert!(line.contains("pro plan"), "{line}");
    assert_eq!(v["plan_needed"]["tier"], "pro", "{v}");
    assert_eq!(
        v["plan_needed"]["next"]["tool"],
        "present_subscription_quote"
    );
    assert_eq!(v["plan_needed"]["next"]["args"]["tier"], "pro");
}
