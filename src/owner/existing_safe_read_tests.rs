//! A Safe connected with `configure_safe` (or by an earlier version's connect) has no setup
//! receipts. The owner page's setup reads show it; every setup action still refuses it. The
//! portal snapshot reads it through `get_onboarding_status`, not through the page's setup reads,
//! so it has a readiness row and no receipt refusal. Both module cases: without Orbit's
//! module (zero) and with one.

use super::*;
use alloy::primitives::Address;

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
        let super::overview::WalletReads {
            protection,
            readiness,
            ..
        } = super::portal_routes::wallet_reads(&svc).await;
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

fn only_the_network() -> crate::onboard::setup_scope::Scope {
    serde_json::from_value(serde_json::json!({"expected_destination_chain_id": 8453})).unwrap()
}

fn with_wallet(
    settings: &mut crate::settings::Settings,
    name: &str,
    safe: Address,
    module: Address,
) {
    let mut m = settings.machines["demo"].clone();
    (m.safe, m.module, m.default_context) = (safe, module, false);
    settings.machines.insert(name.into(), m);
}

/// The normal owner link names no Safe. The page opens the wallet that is set up there: the only
/// one, or of several the one this installation's setup made. When neither says, it asks.
#[tokio::test(flavor = "multi_thread")]
async fn a_link_that_names_no_safe_opens_the_one_that_was_set_up() {
    use crate::onboard::setup_scope::{for_read, validate, validate_for_read};
    let dir = tempfile::tempdir().unwrap();
    let svc = connected(dir.path(), MODULE).await;
    let mut settings = svc.settings();
    let safe: Address = SAFE.parse().unwrap();
    for given in [None, Some(only_the_network())] {
        let scope = for_read(&settings, "base", given);
        let shown = validate_for_read(&settings, "base", scope.as_ref()).unwrap();
        assert_eq!(shown.address, Some(safe));
        // An action still needs the Safe named.
        assert!(validate(&settings, "base", None).is_err());
    }

    // A wallet that was never set up beside it changes nothing.
    with_wallet(
        &mut settings,
        "never",
        Address::repeat_byte(0x3c),
        Address::ZERO,
    );
    let scope = for_read(&settings, "base", None).unwrap();
    assert_eq!(scope.destination_safe.as_deref(), Some("demo"));

    // Two set-up wallets: the one the setup records name, and without them the page asks.
    let other = Address::repeat_byte(0x4d);
    with_wallet(&mut settings, "other", other, Address::repeat_byte(0x4e));
    assert!(for_read(&settings, "base", None).is_none());
    setup_made(dir.path(), other);
    let scope = for_read(&settings, "base", None).unwrap();
    assert_eq!(scope.destination_safe.as_deref(), Some("other"));

    // A link that names one is never changed.
    let named: crate::onboard::setup_scope::Scope =
        serde_json::from_str(&scope_query()["setup_scope"]).unwrap();
    let kept = for_read(&settings, "base", Some(named.clone())).unwrap();
    assert_eq!(
        serde_json::to_value(&kept).unwrap(),
        serde_json::to_value(&named).unwrap()
    );
}

fn setup_made(dir: &std::path::Path, safe: Address) {
    crate::onboard::quick_setup::Store::new(dir.join("quick-setup"))
        .put(&crate::onboard::quick_setup::Receipt {
            state: crate::onboard::quick_setup::QuickSetupState::SafeDeployed,
            chain: "base".into(),
            predicted: Some(safe),
            actual: Some(safe),
            detail: Default::default(),
            expected_owners: None,
            inputs: None,
        })
        .unwrap();
}

/// A wallet that was never set up doesn't stand in the way of setting up a new one, on its own
/// network or another. One from an open setup here, one with a module, and one whose records can't
/// be read still have to be named.
#[tokio::test(flavor = "multi_thread")]
async fn a_wallet_never_set_up_does_not_block_a_new_setup() {
    use crate::onboard::setup_scope::{SetupIdentity, from_canonical, validate};
    let zero = format!("0x{}", "0".repeat(40));
    let starts = |settings: &crate::settings::Settings, chain: &str| {
        let direct = validate(settings, chain, None).is_ok();
        let named = from_canonical(settings, chain, &SetupIdentity::default()).is_ok();
        assert_eq!(direct, named, "{chain}: the two ways in agree");
        direct
    };
    let dir = tempfile::tempdir().unwrap();
    let svc = connected(dir.path(), &zero).await;
    assert!(starts(&svc.settings(), "base"));
    assert!(starts(&svc.settings(), "mainnet"));
    // Holding the name setup gives its own Safe, it is refused before anything is created.
    let mut taken = svc.settings();
    let demo = taken.machines.remove("demo").unwrap();
    taken.machines.insert("base-safe".into(), demo);
    let e = crate::onboard::setup_scope::validate_detailed(&taken, "base", None).unwrap_err();
    assert_eq!(e.data.unwrap()["code"], "setup_name_taken");
    assert!(e.message.contains("created nothing"), "{}", e.message);
    // It names the step that frees the name, never the settings file.
    assert!(
        e.message.contains("safe=\"base-safe\" and disconnect=true")
            && !e.message.contains("settings"),
        "{}",
        e.message
    );
    assert!(validate(&taken, "mainnet", None).is_ok());
    // Its own setup actions are still refused by name.
    let named: crate::onboard::setup_scope::Scope =
        serde_json::from_str(&scope_query()["setup_scope"]).unwrap();
    assert!(validate(&svc.settings(), "base", Some(&named)).is_err());

    // Made by a setup here that is still open.
    setup_made(dir.path(), SAFE.parse().unwrap());
    assert!(!starts(&svc.settings(), "base"));

    let dir = tempfile::tempdir().unwrap();
    let svc = connected(dir.path(), MODULE).await;
    assert!(!starts(&svc.settings(), "base"));
    assert!(!starts(&svc.settings(), "mainnet"));
    // The same wallet once Orbit can't confirm it as the user's: the new wallet it offers can be
    // made, also when connecting recorded the module's block.
    let mut settings = svc.settings();
    settings.machines.get_mut("demo").unwrap().deploy_block = Some(7);
    let safe: Address = SAFE.parse().unwrap();
    let stranger = Address::repeat_byte(0xee);
    crate::onboard::connected_safe::mark(dir.path(), 8453, safe, &[stranger]).unwrap();
    assert!(starts(&settings, "base"));
    assert!(starts(&settings, "mainnet"));
    // Known to be the user's own: it has to be named, as without a mark.
    {
        use crate::onboard::owner_pin::{OwnerPin, PinSource, path};
        let pin = OwnerPin::new(8453, safe, &[stranger], 1, PinSource::OwnerPage).unwrap();
        let at = path(dir.path(), 8453, safe);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(&at, serde_json::to_vec(&pin).unwrap()).unwrap();
        assert!(!starts(&settings, "base"));
        std::fs::remove_file(&at).unwrap();
        assert!(starts(&settings, "base"));
    }
    // A mark that can't be read, or a setup made here: it has to be named again.
    let mark = std::fs::read_dir(dir.path().join("connected-safes"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let saved = std::fs::read(&mark).unwrap();
    std::fs::write(&mark, "{").unwrap();
    assert!(!starts(&settings, "base"));
    std::fs::write(&mark, saved).unwrap();
    setup_made(dir.path(), safe);
    assert!(!starts(&settings, "base"));

    let dir = tempfile::tempdir().unwrap();
    let svc = connected(dir.path(), &zero).await;
    let records = dir.path().join("quick-setup").join("optimism");
    std::fs::create_dir_all(&records).unwrap();
    std::fs::write(records.join("safe_deployed.json"), "{").unwrap();
    assert!(!starts(&svc.settings(), "base"));
}

/// A first setup in chat waits for the owner's start, also beside a connected Safe that was never
/// set up, on this network or another. Adding a network to a finished Safe doesn't wait, and neither
/// does a setup whose Safe exists.
#[cfg(feature = "write")]
#[tokio::test]
async fn a_safe_never_set_up_does_not_stand_for_the_owners_start() {
    use crate::onboard::{context, quick_setup};
    let zero = format!("0x{}", "0".repeat(40));
    let waits = |settings: &crate::settings::Settings, chain: &str| {
        let store = quick_setup::Store::new(settings.state_dir().join("quick-setup"));
        crate::tools::write_tools::owner_start_needed_on_host(settings, &store, chain, false)
    };
    let source = crate::onboard::add_chain_context::source_name;
    let dir = tempfile::tempdir().unwrap();
    let svc = connected(dir.path(), &zero).await;
    let s = svc.settings();
    assert!(waits(&s, "mainnet"), "unused Safe on another network");
    assert!(waits(&s, "base"), "unused Safe on the same network");
    assert_eq!(source(&s, "mainnet", None), Ok(None));
    assert!(context::set_up_elsewhere(&s, "mainnet").is_empty());
    let mut funding = serde_json::json!({});
    quick_setup::mark_added_network(&mut funding, &s, "mainnet");
    assert!(funding["added_network"].is_null());

    // Its Safe was created by the setup here: that setup goes on.
    setup_made(dir.path(), SAFE.parse().unwrap());
    assert!(!waits(&svc.settings(), "base"));

    let dir = tempfile::tempdir().unwrap();
    let svc = connected(dir.path(), MODULE).await;
    let s = svc.settings();
    assert!(!waits(&s, "mainnet"), "adding a network");
    assert!(source(&s, "mainnet", None).unwrap().is_some());
    assert_eq!(context::set_up_elsewhere(&s, "mainnet").len(), 1);
}

/// It is not listed as a wallet whose protection or setup is open.
#[tokio::test]
async fn a_safe_never_set_up_leaves_the_protection_reading_alone() {
    let zero = format!("0x{}", "0".repeat(40));
    let dir = tempfile::tempdir().unwrap();
    let svc = connected(dir.path(), &zero).await;
    let reads = super::portal_routes::read_wallets(&svc).await;
    assert!(reads.wallets.is_empty() && reads.protection.is_empty());
    assert!(reads.none_set_up);
    // The page still gets its readiness row, which asks for nothing.
    assert_eq!(reads.readiness[0]["never_set_up"], true);
    let mut row = reads.readiness[0].clone();
    row["readiness"] = serde_json::json!({"ready": false, "items": [{"key": "k", "words": "w"}]});
    assert!(super::needs_sources::readiness(&[row.clone()], 1).is_none());
    row["never_set_up"] = false.into();
    assert!(super::needs_sources::readiness(&[row], 1).is_some());
}
