use super::*;
use crate::chain::module_factory::{MAKINA_FACTORY_V2, ORBIT_PROVIDER};
use crate::onboard::quick_setup::{ChainSays, module_in_owner_batch_receipt_for};
use crate::onboard::setup_batch::ModuleCreation;
use alloy::primitives::B256;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const SAFE: Address = Address::repeat_byte(0x5a);
const MODULE: Address = Address::repeat_byte(0x0b);

fn orbit() -> ModuleSource {
    ModuleSource::OrbitProvider {
        provider: ORBIT_PROVIDER,
        factory: MAKINA_FACTORY_V2,
    }
}

/// A loopback curator counting `/v1/billing_status` calls. `hang` never
/// answers; `fail` answers 500.
async fn curator(hang: bool, fail: bool) -> (String, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let app = axum::Router::new().route(
        "/v1/billing_status",
        axum::routing::get(move || {
            let seen = seen.clone();
            async move {
                seen.fetch_add(1, Ordering::SeqCst);
                if hang {
                    tokio::time::sleep(Duration::from_secs(60)).await;
                }
                if fail {
                    (axum::http::StatusCode::INTERNAL_SERVER_ERROR, "{}").into_response()
                } else {
                    axum::Json(serde_json::json!({"safe": format!("{SAFE:?}")})).into_response()
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), calls)
}
use axum::response::IntoResponse as _;

/// A state directory with this Safe's curator key accepted at `endpoint`.
fn state_with_key(dir: &Path, endpoint: Option<&str>) -> PathBuf {
    let state = dir.join("state");
    let creds = dir.join("credentials");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::create_dir_all(&creds).unwrap();
    if let Some(endpoint) = endpoint {
        crate::credentials::CredentialStore::new(creds.clone())
            .store("acme", "k-123456789", endpoint, 0, Some(SAFE))
            .unwrap();
    }
    install_credentials_dir(&state, creds);
    state
}

async fn settle(calls: &AtomicUsize, want: usize) {
    for _ in 0..100 {
        if calls.load(Ordering::SeqCst) >= want {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // Room for a wrong second call to show up.
    tokio::time::sleep(Duration::from_millis(150)).await;
}

#[tokio::test]
async fn called_once_after_landing_on_the_orbit_provider_source() {
    let dir = tempfile::tempdir().unwrap();
    let (endpoint, calls) = curator(false, false).await;
    let state = state_with_key(dir.path(), Some(&endpoint));
    assert_eq!(
        after_landing(&state, 8453, SAFE, &orbit()),
        Ping::Spawned(1)
    );
    assert_eq!(
        after_landing(&state, 8453, SAFE, &orbit()),
        Ping::AlreadySent
    );
    settle(&calls, 1).await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    // Add-network: the same Safe's module on another network is its own
    // landing, sent once too.
    assert_eq!(after_landing(&state, 1, SAFE, &orbit()), Ping::Spawned(1));
    assert_eq!(after_landing(&state, 1, SAFE, &orbit()), Ping::AlreadySent);
    settle(&calls, 2).await;
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn never_for_the_makina_source() {
    let dir = tempfile::tempdir().unwrap();
    let (endpoint, calls) = curator(false, false).await;
    let state = state_with_key(dir.path(), Some(&endpoint));
    let makina = ModuleSource::makina_for_chain(8453).unwrap();
    assert_eq!(
        after_landing(&state, 8453, SAFE, &makina),
        Ping::NotOrbitProvider
    );
    settle(&calls, 1).await;
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(!marker(&state, 8453, SAFE).exists());
}

#[tokio::test]
async fn skipped_without_a_key_bound_to_this_safe() {
    let dir = tempfile::tempdir().unwrap();
    let (endpoint, calls) = curator(false, false).await;
    let state = state_with_key(dir.path(), None);
    assert_eq!(after_landing(&state, 8453, SAFE, &orbit()), Ping::NoKey);
    assert!(!marker(&state, 8453, SAFE).exists(), "nothing marked");
    // Another Safe's key is not this Safe's.
    crate::credentials::CredentialStore::new(dir.path().join("credentials"))
        .store(
            "acme",
            "k-other-safe",
            &endpoint,
            0,
            Some(Address::repeat_byte(9)),
        )
        .unwrap();
    assert_eq!(after_landing(&state, 8453, SAFE, &orbit()), Ping::NoKey);
    // A Safe whose state directory was never committed has no key either.
    assert_eq!(
        after_landing(&dir.path().join("elsewhere"), 8453, SAFE, &orbit()),
        Ping::NoKey
    );
    settle(&calls, 1).await;
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

/// The landing check itself: a landed OrbitProvider module (code, genuine,
/// enabled) is the ordinary verdict and sends the ping once. A curator that
/// hangs or fails changes nothing and delays nothing.
#[tokio::test]
async fn the_landing_check_pings_and_a_failing_curator_changes_nothing() {
    use crate::onboard::rpc_stub_tests_support as rpc;
    use alloy::sol_types::{SolCall as _, SolValue as _};
    let creation = ModuleCreation {
        source: orbit(),
        salt: B256::ZERO,
    };
    let receipt = module_in_owner_batch_receipt_for("base", MODULE, None, &creation);
    let chain = || async {
        let stub = rpc::state(100, 0x11);
        {
            let mut st = stub.lock().unwrap();
            st.chain_id = 8453;
            st.calls.insert(
                (
                    SAFE,
                    crate::chain::module::ISafe::isModuleEnabledCall::new((MODULE,)).abi_encode(),
                ),
                true.abi_encode(),
            );
            st.calls.insert(
                (
                    ORBIT_PROVIDER,
                    crate::chain::module_factory::IOrbitProvider::isOrbitModuleCall::new((MODULE,))
                        .abi_encode(),
                ),
                true.abi_encode(),
            );
            st.calls.insert(
                (
                    MODULE,
                    crate::chain::module::IMakinaXModule::safeCall::new(()).abi_encode(),
                ),
                SAFE.abi_encode(),
            );
        }
        crate::chain::provider_from_endpoints(&[rpc::serve(stub).await], "configured").unwrap()
    };
    for (hang, fail) in [(false, false), (true, false), (false, true)] {
        let dir = tempfile::tempdir().unwrap();
        let (endpoint, calls) = curator(hang, fail).await;
        let state = state_with_key(dir.path(), Some(&endpoint));
        let p = chain().await;
        for _ in 0..2 {
            let started = std::time::Instant::now();
            let verdict = crate::onboard::evidence::module_landing(
                &p,
                &state,
                &receipt,
                SAFE,
                &ChainSays::Present(MODULE),
            )
            .await;
            assert_eq!(verdict, None, "landed is the ordinary verdict");
            assert!(
                started.elapsed() < Duration::from_secs(3),
                "the landing check never waits on the curator"
            );
        }
        settle(&calls, 1).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1, "hang={hang} fail={fail}");
        // Not landed yet (nothing created, not enabled): no ping.
        let dir = tempfile::tempdir().unwrap();
        let (endpoint, calls) = curator(false, false).await;
        let state = state_with_key(dir.path(), Some(&endpoint));
        let stub = rpc::state(100, 0x11);
        {
            let mut st = stub.lock().unwrap();
            st.chain_id = 8453;
            st.calls.insert(
                (
                    SAFE,
                    crate::chain::module::ISafe::isModuleEnabledCall::new((MODULE,)).abi_encode(),
                ),
                false.abi_encode(),
            );
        }
        let p =
            crate::chain::provider_from_endpoints(&[rpc::serve(stub).await], "configured").unwrap();
        let verdict = crate::onboard::evidence::module_landing(
            &p,
            &state,
            &receipt,
            SAFE,
            &ChainSays::Absent,
        )
        .await;
        assert_eq!(verdict, None);
        settle(&calls, 1).await;
        assert_eq!(calls.load(Ordering::SeqCst), 0, "no ping before landing");
    }
}
