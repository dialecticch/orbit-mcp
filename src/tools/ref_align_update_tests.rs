//! CURRENT BEHAVIOUR, recorded: updating packages that share an
//! integrations source on a Safe whose root is in force.
//!
//! The case is the integrations-ref alignment republish:
//! basic-ops-subscribe 0.2.7 → 0.2.8 and erc20-transfers 0.1.2 → 0.1.3, which
//! move `MakinaHQ/makina-test-integrations` from 3fccfefa to e0fd2f47 and
//! change nothing else (`tests/ref_align_root.rs` proves the root is
//! byte-identical). The manifests are the published, curator-signed bytes
//! (`tests/fixtures/ref-align/SOURCE.md`), installed through the real
//! `install_package` from a local catalog, under the SHIPPED curator pin.
//!
//! What the tests pin down:
//! - `install_package` never compares integrations refs: updating ONE package
//!   is accepted and leaves the Safe with a mixed pair.
//! - The agent's `compose_root` then refuses with REF MISMATCH (the shared
//!   preflight, `packages::composition_sources`), whichever packages it names.
//! - Installing BOTH before composing passes that preflight: the agent's
//!   compose goes on to stage the sources (it stops later here only because the
//!   test stages an empty tree to stay offline).
//! - The owner page's update (install, then a Pending changes item with
//!   `update: true`, composed by `prepare_checkout`) is refused for one
//!   package AND for both together: checkout keeps the live root's recorded
//!   source pins (`compose_tools::composition_sources`, `retained_ref`) and
//!   refuses any move of a retained source ("review an explicit source
//!   migration"). No owner-page flow can take this republish today.
//!
//! The Safe, module and network answers are placeholders: the live root the
//! fake RPC reports is the loaded fixture rootfile's, and the stored
//! composition record says that root was composed at 3fccfefa.

use super::*;
use crate::owner::checkout_drafts::Scope;
use crate::tools::checkout_tools::{Change, PrepareArgs, UpdateArgs};
use rmcp::handler::server::wrapper::Parameters;

const BASIC_OPS: &str = "dialectic/basic-ops-subscribe";
const TRANSFERS: &str = "dialectic/erc20-transfers";
const TEST_SOURCE: &str = "MakinaHQ/makina-test-integrations";
const OLD_SHA: &str = "3fccfefa7c8ea5fd028917536837c19777ecf874";
const NEW_SHA: &str = "e0fd2f4721e13a22c2a393c6767d4ecec3c46549";

const BASIC_OPS_OLD: &str =
    include_str!("../../tests/fixtures/ref-align/basic-ops-subscribe-0.2.7.manifest.json");
const BASIC_OPS_NEW: &str =
    include_str!("../../tests/fixtures/ref-align/basic-ops-subscribe-0.2.8.manifest.json");
const TRANSFERS_OLD: &str =
    include_str!("../../tests/fixtures/ref-align/erc20-transfers-0.1.2.manifest.json");
const TRANSFERS_NEW: &str =
    include_str!("../../tests/fixtures/ref-align/erc20-transfers-0.1.3.manifest.json");

/// Repo placeholders (the same as the other Base package fixtures).
const SAFE: &str = "0x5aFE00000000000000000000000000000000A001";
const MODULE: &str = "0x5AfE00000000000000000000000000000000b001";

fn rootfile() -> String {
    concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/base_rootfile.toml"
    )
    .to_string()
}

/// Serve exactly these signed manifests as the catalog.
fn publish(dir: &std::path::Path, manifests: &[&str]) {
    let packages: Vec<serde_json::Value> = manifests
        .iter()
        .map(|raw| serde_json::from_str(raw).unwrap())
        .collect();
    std::fs::write(
        dir.join("catalog.json"),
        serde_json::to_string(&serde_json::json!({"schema_version": "1", "packages": packages}))
            .unwrap(),
    )
    .unwrap();
}

/// A placeholder Base endpoint: the chain id is Base's, the module's
/// `allowedInstrRoot()` is `live_root`, the module is a factory module, every
/// account has code, and every other read answers zero. Same shape as
/// `tests::package_tools::live_root_rpc`, which answers no chain id.
async fn base_rpc(live_root: &'static str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            let body_at = loop {
                let n = stream.read(&mut chunk).await.unwrap_or(0);
                if n == 0 {
                    break None;
                }
                buf.extend_from_slice(&chunk[..n]);
                if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break Some(at + 4);
                }
            };
            let Some(body_at) = body_at else { continue };
            let headers = String::from_utf8_lossy(&buf[..body_at]).to_ascii_lowercase();
            let len = headers
                .lines()
                .find_map(|l| l.strip_prefix("content-length:"))
                .and_then(|v| v.trim().parse::<usize>().ok())
                .unwrap_or(0);
            while buf.len() < body_at + len {
                let n = stream.read(&mut chunk).await.unwrap_or(0);
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            let req: serde_json::Value =
                serde_json::from_slice(&buf[body_at..body_at + len]).unwrap_or_default();
            let input = req["params"][0]
                .get("input")
                .or_else(|| req["params"][0].get("data"))
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            let word = |last: &str| format!("0x{last:0>64}");
            let result = match req["method"].as_str().unwrap_or_default() {
                "eth_chainId" => "0x2105".to_string(),
                "eth_blockNumber" => "0x1".to_string(),
                "eth_call" if input == "0x27f99dfe" => live_root.to_string(),
                "eth_call" if input.starts_with("0x22507674") => word("1"),
                _ => word("0"),
            };
            let body = serde_json::json!({"jsonrpc": "2.0", "id": req["id"], "result": result})
                .to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes()).await;
        }
    });
    url
}

/// A Base Safe whose network reports the loaded rootfile's root as live, with
/// the owner's module wait already chosen. No `[packages.trusted_curators]`:
/// the published manifests verify against the shipped pin.
async fn fixture(dir: &std::path::Path) -> Service {
    let root = crate::instructions::InstructionLibrary::load(
        &crate::settings::RootfileSource::Local(rootfile().into()),
    )
    .await
    .unwrap()
    .root();
    let root: &'static str = Box::leak(format!("{root:?}").into_boxed_str());
    let rpc = base_rpc(root).await;
    publish(dir, &[BASIC_OPS_OLD, TRANSFERS_OLD]);
    let toml = format!(
        r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"

[rpc_urls]
base = "{rpc}"

[packages]
catalog_url = "{cat}"
dir = "{pkgs}"

[compose]
integrations_dir = "{integrations}"
integrations_ref = "{reviewed}"

[safes.demo]
chain = "base"
safe = "{SAFE}"
module = "{MODULE}"
rootfile = "local:{rootfile}"
default_context = true
"#,
        db = dir.join("t.db").display(),
        audit = dir.join("audit.jsonl").display(),
        cat = dir.join("catalog.json").display(),
        pkgs = dir.join("pkgs").display(),
        integrations = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/compose-integrations"
        ),
        reviewed = crate::compose::REVIEWED_INTEGRATIONS_REF,
        rootfile = rootfile(),
    );
    let mut settings: crate::settings::Settings = toml::from_str(&toml).unwrap();
    settings.state_dir = Some(dir.to_path_buf());
    settings.owner.token_file = dir.join("owner-token");
    settings.config_path = Some(dir.join("config.toml"));
    super::cooldown_tools::record_choice(dir, "base", Some(600)).unwrap();
    Service::new(settings).await.unwrap()
}

async fn install(svc: &Service, id: &str) -> Result<CallToolResult, McpError> {
    svc.install_package(Parameters(InstallPackageArgs {
        machine: Some("demo".into()),
        package_id: id.into(),
        api_key: Some("k-1".into()),
        accept_issues: None,
        deep_audit: None,
        allow_older_version: None,
    }))
    .await
}

fn installed(svc: &Service) -> Vec<(String, String, String)> {
    let mut rows: Vec<_> = svc
        .inner
        .packages
        .list("demo")
        .unwrap()
        .into_iter()
        .map(|p| {
            (
                p.package_id,
                p.version,
                p.manifest.metadata.integrations_ref.unwrap_or_default(),
            )
        })
        .collect();
    rows.sort();
    rows
}

/// The old pair installed through `install_package`, and the loaded (live)
/// root recorded as composed from it at 3fccfefa.
async fn old_pair_in_force(dir: &std::path::Path) -> Service {
    let svc = fixture(dir).await;
    install(&svc, BASIC_OPS).await.unwrap();
    install(&svc, TRANSFERS).await.unwrap();
    let basic_ops = svc
        .inner
        .packages
        .list("demo")
        .unwrap()
        .into_iter()
        .find(|p| p.package_id == BASIC_OPS)
        .unwrap();
    let section = basic_ops.manifest.chain_section(8453).unwrap();
    crate::compose::store_caliber(
        &svc.settings().state_dir(),
        "demo",
        &crate::compose::StoredCaliber {
            produced_root: format!("{:?}", svc.libraries()["demo"].root()),
            integrations_ref: format!(
                "{}@{}+{TEST_SOURCE}@{OLD_SHA}",
                crate::compose::default_source(),
                crate::compose::REVIEWED_INTEGRATIONS_REF
            ),
            doc: crate::compose::CaliberDoc {
                chain_id: 8453,
                caliber_address: SAFE.into(),
                positions: section
                    .positions
                    .iter()
                    .map(|p| crate::compose::package_leaf(BASIC_OPS, p))
                    .collect(),
                package_config: Default::default(),
            },
        },
    )
    .unwrap();
    svc.rebuild_provenance();
    svc
}

/// Republish: the catalog now serves the new versions of `ids` beside the old
/// version of the other package.
fn republish(dir: &std::path::Path, ids: &[&str]) {
    let basic = if ids.contains(&BASIC_OPS) {
        BASIC_OPS_NEW
    } else {
        BASIC_OPS_OLD
    };
    let transfers = if ids.contains(&TRANSFERS) {
        TRANSFERS_NEW
    } else {
        TRANSFERS_OLD
    };
    publish(dir, &[basic, transfers]);
}

async fn agent_compose(svc: &Service, add: Option<&[&str]>) -> Result<CallToolResult, McpError> {
    let mut args = serde_json::json!({"safe": "demo", "keep_existing": true});
    if let Some(ids) = add {
        args["add_packages"] = ids
            .iter()
            .map(|id| serde_json::json!({"package_id": id}))
            .collect();
    }
    svc.compose_root(Parameters(serde_json::from_value(args).unwrap()))
        .await
}

fn scope() -> Scope {
    Scope {
        safe: "demo".into(),
        expected_safe: SAFE.parse().unwrap(),
        expected_chain_id: 8453,
        module: MODULE.parse().unwrap(),
    }
}

/// The owner page's Update: the newer version is installed first, then a
/// Pending changes item with `update: true` names it. A second Update merges
/// into the same item (the tray's `stageCheckoutIntent`).
async fn stage_update(svc: &Service, ids: &[&str]) -> serde_json::Value {
    let intent = serde_json::from_value(serde_json::json!({"kind": "permission_root",
        "gas_top_up_revision": null, "erc20_allowlist_revision": null,
        "package_ids": ids, "update": true}))
    .unwrap();
    let r = svc
        .update_checkout_draft(Parameters(UpdateArgs {
            scope: scope(),
            expected_revision: 0,
            change: Change::Add { intent },
        }))
        .await
        .unwrap();
    serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap()
}

async fn prepare(svc: &Service, draft: &serde_json::Value) -> Result<CallToolResult, McpError> {
    svc.prepare_checkout(Parameters(PrepareArgs {
        scope: scope(),
        revision: draft["revision"].as_u64().unwrap(),
        digest: draft["digest"].as_str().unwrap().into(),
    }))
    .await
}

fn is_ref_mismatch(e: &McpError) -> bool {
    e.message.contains("REF MISMATCH")
        && e.message.contains("conflicts with")
        && e.message.contains(OLD_SHA)
        && e.message.contains(NEW_SHA)
}

fn is_retained_source_refusal(e: &McpError) -> bool {
    e.message.contains(&format!(
        "Retained root source `{TEST_SOURCE}` at {OLD_SHA} conflicts with selected source at {NEW_SHA}"
    )) && e.message.contains("review an explicit source migration")
}

/// (a1) Agent, ONE package updated: install accepts it, compose refuses.
#[tokio::test]
async fn ref_align_one_package_update_installs_then_compose_refuses_ref_mismatch() {
    let dir = tempfile::tempdir().unwrap();
    let svc = old_pair_in_force(dir.path()).await;

    republish(dir.path(), &[BASIC_OPS]);
    install(&svc, BASIC_OPS)
        .await
        .expect("CURRENT: install_package never compares integrations refs");
    assert_eq!(
        installed(&svc),
        [
            (
                BASIC_OPS.into(),
                "0.2.8".into(),
                format!("{TEST_SOURCE}@{NEW_SHA}")
            ),
            (
                TRANSFERS.into(),
                "0.1.2".into(),
                format!("{TEST_SOURCE}@{OLD_SHA}")
            ),
        ],
        "the Safe now holds a mixed pair"
    );

    // Every installed package feeds the preflight outside checkout, so naming
    // only the updated package does not help.
    for add in [
        None,
        Some(&[BASIC_OPS][..]),
        Some(&[BASIC_OPS, TRANSFERS][..]),
    ] {
        let e = agent_compose(&svc, add).await.unwrap_err();
        println!("agent compose {add:?}: {}", e.message);
        assert!(is_ref_mismatch(&e), "{add:?}: {}", e.message);
    }
}

/// (a2) Agent, BOTH packages installed before composing: the source preflight
/// passes. The test stages an empty e0fd2f47 tree to stay offline, so compose
/// stops afterwards, at template resolution, never at the source preflight.
#[tokio::test]
async fn ref_align_both_installed_before_compose_pass_the_source_preflight() {
    let dir = tempfile::tempdir().unwrap();
    let svc = old_pair_in_force(dir.path()).await;
    std::fs::create_dir_all(
        dir.path()
            .join("integrations/_snapshots")
            .join(TEST_SOURCE)
            .join(NEW_SHA),
    )
    .unwrap();

    republish(dir.path(), &[BASIC_OPS, TRANSFERS]);
    install(&svc, BASIC_OPS).await.unwrap();
    install(&svc, TRANSFERS).await.unwrap();
    assert!(
        installed(&svc)
            .iter()
            .all(|(_, _, r)| r == &format!("{TEST_SOURCE}@{NEW_SHA}"))
    );

    let e = agent_compose(&svc, None).await.unwrap_err();
    println!("both installed, agent compose stops at: {}", e.message);
    assert!(!is_ref_mismatch(&e), "{}", e.message);
    assert!(!is_retained_source_refusal(&e), "{}", e.message);
    assert!(
        e.message.contains("approve"),
        "past the preflight, at the (empty) staged tree: {}",
        e.message
    );
}

/// (a3) Owner page, ONE package updated: install, stage, then Prepare refuses
/// because checkout keeps the live root's 3fccfefa pin.
#[tokio::test]
async fn ref_align_owner_update_of_one_package_is_refused_at_prepare() {
    let dir = tempfile::tempdir().unwrap();
    let svc = old_pair_in_force(dir.path()).await;

    republish(dir.path(), &[BASIC_OPS]);
    install(&svc, BASIC_OPS).await.unwrap();
    let draft = stage_update(&svc, &[BASIC_OPS]).await;
    let e = prepare(&svc, &draft).await.unwrap_err();
    println!("prepare_checkout: {}", e.message);
    assert!(is_retained_source_refusal(&e), "{}", e.message);
}

/// (a4) Owner page, BOTH packages updated together in one Pending changes
/// item: CURRENT behaviour is the same refusal. Checkout never lets a source
/// the live root retains move, even when every package on it moves together.
#[tokio::test]
async fn ref_align_owner_update_of_both_packages_together_is_refused_at_prepare() {
    let dir = tempfile::tempdir().unwrap();
    let svc = old_pair_in_force(dir.path()).await;

    republish(dir.path(), &[BASIC_OPS, TRANSFERS]);
    install(&svc, BASIC_OPS).await.unwrap();
    install(&svc, TRANSFERS).await.unwrap();
    let draft = stage_update(&svc, &[BASIC_OPS, TRANSFERS]).await;
    let e = prepare(&svc, &draft).await.unwrap_err();
    println!("prepare_checkout: {}", e.message);
    assert!(is_retained_source_refusal(&e), "{}", e.message);
}

/// A catalog that offers an older version than the one installed is refused,
/// and nothing changes; asking for it on purpose installs it.
#[tokio::test]
async fn install_of_an_older_catalog_version_is_refused_unless_asked() {
    let dir = tempfile::tempdir().unwrap();
    let svc = fixture(dir.path()).await;
    republish(dir.path(), &[BASIC_OPS]);
    install(&svc, BASIC_OPS).await.unwrap();

    // The catalog goes back to 0.2.7.
    republish(dir.path(), &[]);
    let e = install(&svc, BASIC_OPS).await.unwrap_err();
    let data = e.data.clone().unwrap();
    assert_eq!(data["code"], "older_than_installed", "{}", e.message);
    assert_eq!(data["installed_version"], "0.2.8");
    assert_eq!(data["offered_version"], "0.2.7");
    assert!(e.message.contains("Nothing was changed"), "{}", e.message);
    assert!(
        e.message.contains("allow_older_version=true"),
        "{}",
        e.message
    );
    let version = |svc: &Service| {
        installed(svc)
            .into_iter()
            .find(|r| r.0 == BASIC_OPS)
            .map(|r| r.1)
    };
    assert_eq!(version(&svc).as_deref(), Some("0.2.8"));

    svc.install_package(Parameters(InstallPackageArgs {
        machine: Some("demo".into()),
        package_id: BASIC_OPS.into(),
        api_key: Some("k-1".into()),
        accept_issues: None,
        deep_audit: None,
        allow_older_version: Some(true),
    }))
    .await
    .expect("an older version asked for on purpose installs");
    assert_eq!(version(&svc).as_deref(), Some("0.2.7"));
}
