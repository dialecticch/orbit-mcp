//! Activation checks the owner signature against the owners
//! recorded for the Safe, never against what the connection answers; and the
//! record itself is never written from that connection.
use super::*;
use crate::onboard::rpc_stub_tests_support::{self as rpc, Stub};
use crate::owner::{AppState, G1ActivationRefusal, GuardConfig, RateBuckets};
use alloy::signers::{Signer as _, local::PrivateKeySigner};
use std::sync::Arc;

const NORTH: Address = Address::repeat_byte(0xa1);

/// The canonical Anvil #0 / #1 / #2 vector keys — never real wallets.
fn owner() -> PrivateKeySigner {
    "0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80"
        .parse()
        .unwrap()
}
fn attacker() -> PrivateKeySigner {
    "0x59c6995e998f97a5a0044966f0945389dc9e86dae88c7a8412f4603b6b78690d"
        .parse()
        .unwrap()
}
fn second_owner() -> PrivateKeySigner {
    "0x5de4111afa1a4b94908f83103eb1f1706367c2e68ca870fc3fb9a804cdab365a"
        .parse()
        .unwrap()
}

fn with_owners(stub: &Stub, owners: Vec<Address>) {
    stub.lock().unwrap().owners.insert(NORTH, (owners, 1));
}

struct Fixture {
    ctx: PipelineCtx,
    /// The configured connection — the one the agent can change.
    configured: Stub,
    /// Orbit's reference connections (compiled in; stubbed for tests).
    references: Vec<Stub>,
}

/// `n_refs` reference stubs, all honest about `real` owners.
async fn fixture(configured_owners: Vec<Address>, real: Vec<Address>, n_refs: usize) -> Fixture {
    let configured = rpc::state(16, 0x11);
    with_owners(&configured, configured_owners);
    let url = rpc::serve(configured.clone()).await;
    let mut references = Vec::new();
    let mut urls = Vec::new();
    for _ in 0..n_refs {
        let r = rpc::state(16, 0x11);
        with_owners(&r, real.clone());
        urls.push(rpc::serve(r.clone()).await);
        references.push(r);
    }
    reference_rpc::set_test_references(urls);
    let root = env!("CARGO_MANIFEST_DIR");
    let toml = format!(
        r#"
[mcp]
[rpc_urls]
base = "{url}"
[safes.north]
chain = "base"
safe = "{NORTH:?}"
module = "0x00000000000000000000000000000000000000a2"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
"#
    );
    let mut s: crate::settings::Settings = ::config::Config::builder()
        .add_source(::config::File::from_str(&toml, ::config::FileFormat::Toml))
        .build()
        .unwrap()
        .try_deserialize()
        .unwrap();
    let dir = tempfile::tempdir().unwrap().keep();
    s.state_dir = Some(dir.clone());
    let ctx = crate::setup::requirements::tests_support::offline_pipeline_ctx_with_global(
        &s,
        dir.join("global-mandate.toml"),
    )
    .await;
    Fixture {
        ctx,
        configured,
        references,
    }
}

fn record(ctx: &PipelineCtx, owners: &[Address]) {
    let pin = OwnerPin::new(8453, NORTH, owners, 1, PinSource::Reference).unwrap();
    owner_pin::save_first(&ctx.settings.state_dir(), "base", &pin).unwrap();
}

fn recorded(ctx: &PipelineCtx) -> Option<Vec<Address>> {
    owner_pin::load(&ctx.settings.state_dir(), 8453, NORTH)
        .unwrap()
        .map(|p| p.owners)
}

const DOC: &str = r#"
[mandate]
schema = "g1"
version = 1
safes = ["north"]

[global.cadence]
max_actions_per_hour = 4
max_actions_per_day = 20

[global.caps]
per_tx = "100"
daily_deployment = "500"

[global.review]
mode = "explicit_approval"
above_per_tx = "50"
above_daily = "200"
"#;

fn seed(ctx: &PipelineCtx) -> crate::indexer::MandateProposal {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let now = chrono::Utc::now().timestamp();
    let p = crate::indexer::MandateProposal {
        id: format!("gp_owner_pin_{n}"),
        machine: crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY.into(),
        mandate_toml: DOC.into(),
        diff_json: "{}".into(),
        created_unix: now,
        expires_unix: now + 3600,
        status: "pending".into(),
    };
    ctx.indexer.lock().unwrap().insert_proposal(&p).unwrap();
    p
}

#[cfg(test)]
async fn signed(by: &PrivateKeySigner, msg: &str) -> Vec<u8> {
    by.sign_message(msg.as_bytes())
        .await
        .unwrap()
        .as_bytes()
        .to_vec()
}

async fn activate(
    ctx: &PipelineCtx,
    by: &PrivateKeySigner,
    hint: Option<Address>,
) -> Result<serde_json::Value, serde_json::Value> {
    let p = seed(ctx);
    let msg = crate::owner::message_for_proposal(&p).unwrap();
    let sig = signed(by, &msg).await;
    match crate::owner::activate_g1_with_signature(ctx, &p, &msg, &sig, hint).await {
        Ok(v) => Ok(v),
        Err(G1ActivationRefusal::Forbidden(v)) | Err(G1ActivationRefusal::Unprocessable(v)) => {
            Err(v)
        }
    }
}

/// The attack: the connection lists a wallet the agent holds as the owner,
/// and the agent signs with it. Refused, and nothing is activated.
#[tokio::test]
async fn a_connection_listing_the_attacker_as_owner_is_refused() {
    let f = fixture(vec![attacker().address()], vec![owner().address()], 2).await;
    record(&f.ctx, &[owner().address()]);
    let v = activate(&f.ctx, &attacker(), None).await.unwrap_err();
    assert_eq!(v["error"], "owners_changed_since_setup", "{v}");
    assert!(f.ctx.mandates.active_global().is_none());

    // Adding the attacker beside the real owner is refused just the same.
    with_owners(&f.configured, vec![owner().address(), attacker().address()]);
    let v = activate(&f.ctx, &attacker(), Some(attacker().address()))
        .await
        .unwrap_err();
    assert_eq!(v["error"], "owners_changed_since_setup", "{v}");
    assert!(f.ctx.mandates.active_global().is_none());
}

/// A signer_address the agent supplies is checked against the record: even
/// when the live chain matches it, a hint outside it fails.
#[tokio::test]
async fn an_agent_supplied_signer_outside_the_record_is_refused() {
    let f = fixture(vec![owner().address()], vec![owner().address()], 2).await;
    record(&f.ctx, &[owner().address()]);
    let v = activate(&f.ctx, &attacker(), Some(attacker().address()))
        .await
        .unwrap_err();
    assert_eq!(v["error"], "owner_signature_invalid", "{v}");
    assert!(f.ctx.mandates.active_global().is_none());
}

/// Below the gate: verification never consults the connection for the owner
/// set and refuses a hint outside the record before any call (the mock has
/// no answers queued).
#[tokio::test]
async fn verification_uses_only_the_recorded_set() {
    use alloy::providers::{Provider as _, ProviderBuilder};
    let msg = "makinaX GLOBAL mandate activation\nsafes: north\nmandate_keccak: 0x00";
    let sig = signed(&attacker(), msg).await;
    let provider = ProviderBuilder::new()
        .connect_mocked_client(alloy::transports::mock::Asserter::new())
        .erased();
    let pinned = [owner().address()];
    let err = crate::owner::activation::verify_signature_over(
        &provider,
        Some(&provider),
        &pinned,
        msg,
        &sig,
        Some(attacker().address()),
        "a test",
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("not a Safe owner"), "{err}");
    let err = crate::owner::activation::verify_signature_over(
        &provider, None, &pinned, msg, &sig, None, "a test",
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("NOT a Safe owner"), "{err}");
}

/// The recorded owners activate, with no extra step.
#[tokio::test]
async fn a_matching_owner_set_activates() {
    let f = fixture(vec![owner().address()], vec![owner().address()], 2).await;
    record(&f.ctx, &[owner().address()]);
    let v = activate(&f.ctx, &owner(), None).await.unwrap();
    assert_eq!(v["approved"], true, "{v}");
    assert!(f.ctx.mandates.active_global().is_some());
}

/// No record yet: two agreeing reference connections record it on the spot,
/// with no owner step, and activation goes ahead.
#[tokio::test]
async fn a_first_record_comes_from_agreeing_references_without_a_click() {
    let f = fixture(vec![owner().address()], vec![owner().address()], 2).await;
    let v = activate(&f.ctx, &owner(), None).await.unwrap();
    assert_eq!(v["approved"], true, "{v}");
    assert_eq!(recorded(&f.ctx), Some(vec![owner().address()]));
}

/// A first record needs references to AGREE: one that disagrees, or only
/// one that answers, records nothing and refuses before reading the
/// configured connection.
#[tokio::test]
async fn a_first_record_needs_the_references_to_agree() {
    let f = fixture(vec![owner().address()], vec![owner().address()], 2).await;
    with_owners(&f.references[1], vec![attacker().address()]);
    let v = activate(&f.ctx, &owner(), None).await.unwrap_err();
    assert_eq!(v["error"], "owners_not_confirmed", "{v}");
    assert_eq!(recorded(&f.ctx), None);
    assert_eq!(f.configured.lock().unwrap().owner_reads, 0);

    let f = fixture(vec![owner().address()], vec![owner().address()], 1).await;
    let v = activate(&f.ctx, &owner(), None).await.unwrap_err();
    assert_eq!(v["error"], "owners_not_confirmed", "{v}");
    let words = v["explanation"].as_str().unwrap();
    assert!(words.contains("Confirm these approval keys"), "{words}");
    assert!(
        words.contains("a Safe smart wallet that you control"),
        "{words}"
    );
    assert_eq!(recorded(&f.ctx), None);
}

/// Only a wallet Orbit can't confirm as the user's gets the way out: for the user's own, that step
/// would refuse.
#[tokio::test]
async fn only_an_unconfirmed_wallet_is_told_how_to_leave_orbit() {
    let f = fixture(vec![attacker().address()], vec![], 0).await;
    let way_out = "take it out of Orbit on this device";
    let v = activate(&f.ctx, &attacker(), None).await.unwrap_err();
    assert_eq!(v["error"], "owners_not_confirmed", "{v}");
    assert!(!v["explanation"].as_str().unwrap().contains(way_out), "{v}");

    let cfg = f.ctx.settings.machines.values().next().unwrap();
    crate::onboard::connected_safe::mark(
        &f.ctx.settings.state_dir(),
        crate::chain::chain_id_for(&cfg.chain).unwrap(),
        cfg.safe,
        &[attacker().address()],
    )
    .unwrap();
    let v = activate(&f.ctx, &attacker(), None).await.unwrap_err();
    assert_eq!(v["error"], "owners_not_confirmed", "{v}");
    assert_eq!(v["retryable"], true, "{v}");
    let words = v["explanation"].as_str().unwrap();
    assert!(words.contains("If this wallet isn't yours"), "{words}");
    assert!(words.contains(way_out), "{words}");

    // Limits existed: that step would refuse, so nothing points to it.
    let global = f.ctx.mandates.global_mandate_path();
    let marker = crate::policy::ever_governed::marker_beside(global);
    std::fs::write(marker, "first_recorded_unix = 1\n").unwrap();
    let refused = crate::owner::owner_pin_gate::pinned_owners(
        &f.ctx,
        "north",
        std::time::Duration::from_secs(2),
    )
    .await
    .unwrap_err();
    let v = refused.fields("north");
    assert_eq!(v["error"], "owners_not_confirmed", "{v}");
    assert!(!v["explanation"].as_str().unwrap().contains(way_out), "{v}");
}

/// The configured connection is never the source of a record: even when it
/// is the only thing that answers, nothing is recorded from it.
#[tokio::test]
async fn the_configured_connection_never_writes_a_record() {
    let f = fixture(vec![attacker().address()], vec![], 0).await;
    let v = activate(&f.ctx, &attacker(), None).await.unwrap_err();
    assert_eq!(v["error"], "owners_not_confirmed", "{v}");
    assert_eq!(recorded(&f.ctx), None);
}

/// Quick-setup receipts are a record: a Safe Orbit set up activates with no
/// confirmation step and no reference read.
#[tokio::test]
async fn quick_setup_receipts_are_enough() {
    use crate::onboard::quick_setup::{ExpectedOwners, QuickSetupState, Receipt, Store};
    let f = fixture(vec![owner().address()], vec![], 0).await;
    let store = Store::new(f.ctx.settings.state_dir().join("quick-setup"));
    let base = |state| Receipt {
        state,
        chain: "base".into(),
        predicted: Some(NORTH),
        actual: Some(NORTH),
        detail: Default::default(),
        expected_owners: None,
        inputs: None,
    };
    store.put(&base(QuickSetupState::SafeDeployed)).unwrap();
    let mut r = base(QuickSetupState::OwnershipTransferred);
    r.predicted = None;
    r.actual = None;
    r.expected_owners = Some(ExpectedOwners {
        signers: vec![owner().address()],
        threshold: 1,
        operator: Address::repeat_byte(0x0f),
    });
    store.put(&r).unwrap();
    let v = activate(&f.ctx, &owner(), None).await.unwrap();
    assert_eq!(v["approved"], true, "{v}");
}

#[cfg(test)]
fn app_state(ctx: &PipelineCtx) -> AppState {
    AppState {
        ctx: Arc::new(std::sync::RwLock::new(ctx.clone())),
        service: None,
        token: Arc::new("t".into()),
        guard: Arc::new(GuardConfig { hosts: vec![] }),
        read_bucket: Arc::new(RateBuckets::new(60, 60)),
        sig_failures: Arc::new(RateBuckets::new(60, 30)),
        owner_sign_begins: Arc::new(RateBuckets::new(60, 30)),
    }
}

#[cfg(test)]
async fn confirm(
    ctx: &PipelineCtx,
    origin: Option<&str>,
    body: serde_json::Value,
) -> (u16, serde_json::Value) {
    let mut headers = axum::http::HeaderMap::new();
    headers.insert("authorization", "Bearer t".parse().unwrap());
    headers.insert("host", "127.0.0.1:7777".parse().unwrap());
    if let Some(o) = origin {
        headers.insert("origin", o.parse().unwrap());
    }
    let r = crate::owner::safe_owners_confirm(
        axum::extract::State(app_state(ctx)),
        headers,
        axum::extract::Path("north".to_string()),
        axum::body::Bytes::from(body.to_string()),
    )
    .await;
    let status = r.status().as_u16();
    let bytes = axum::body::to_bytes(r.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}

const PAGE: Option<&str> = Some("http://127.0.0.1:7777");

/// A hostile configured connection cannot overwrite a record: the set must
/// be what the references show, and even a real change needs a signature
/// from a wallet already on record.
#[tokio::test]
async fn a_hostile_connection_cannot_overwrite_a_record() {
    let f = fixture(vec![attacker().address()], vec![owner().address()], 2).await;
    record(&f.ctx, &[owner().address()]);
    // The page (driven by anyone) submits the hostile set: the references
    // disagree with it, so nothing changes.
    let hostile = serde_json::json!({"owners":[attacker().address()],"threshold":1});
    let (status, v) = confirm(&f.ctx, PAGE, hostile.clone()).await;
    assert_eq!(status, 422, "{v}");
    assert_eq!(recorded(&f.ctx), Some(vec![owner().address()]));

    // Even if the references agreed with the new set, it takes a signature
    // from the recorded wallet: the attacker's own signature is refused.
    for r in &f.references {
        with_owners(r, vec![attacker().address()]);
    }
    let (status, v) = confirm(&f.ctx, PAGE, hostile).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["signature_required"], true, "{v}");
    let msg = v["message_to_sign"].as_str().unwrap().to_string();
    let sig = signed(&attacker(), &msg).await;
    let (status, v) = confirm(
        &f.ctx,
        PAGE,
        serde_json::json!({"owners":[attacker().address()],"threshold":1,
            "signature": format!("0x{}", alloy::hex::encode(sig))}),
    )
    .await;
    assert_eq!(status, 422, "{v}");
    assert_eq!(recorded(&f.ctx), Some(vec![owner().address()]));
}

/// After the owner adds a wallet to their Safe, a wallet already on record
/// signs once and the new set is recorded; activation then works.
#[tokio::test]
async fn a_signed_replacement_by_a_recorded_owner_works() {
    let both = {
        let mut v = vec![owner().address(), second_owner().address()];
        v.sort();
        v
    };
    let f = fixture(both.clone(), both.clone(), 2).await;
    record(&f.ctx, &[owner().address()]);
    let body = serde_json::json!({"owners": both, "threshold": 1});
    let (status, v) = confirm(&f.ctx, PAGE, body).await;
    assert_eq!(status, 200, "{v}");
    let msg = v["message_to_sign"].as_str().unwrap().to_string();
    let sig = signed(&owner(), &msg).await;
    let (status, v) = confirm(
        &f.ctx,
        PAGE,
        serde_json::json!({"owners": both, "threshold": 1,
            "signature": format!("0x{}", alloy::hex::encode(sig))}),
    )
    .await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["confirmed"], true, "{v}");
    assert_eq!(recorded(&f.ctx), Some(both));
    let v = activate(&f.ctx, &second_owner(), None).await.unwrap();
    assert_eq!(v["approved"], true, "{v}");
}

/// The confirmation is an owner-page action: other origins are refused.
#[tokio::test]
async fn the_confirmation_is_an_owner_page_action() {
    let f = fixture(vec![owner().address()], vec![owner().address()], 2).await;
    let body = serde_json::json!({"owners":[owner().address()],"threshold":1});
    assert_eq!(confirm(&f.ctx, None, body.clone()).await.0, 403);
    assert_eq!(
        confirm(&f.ctx, Some("http://evil.example"), body.clone())
            .await
            .0,
        403
    );
    let (status, v) = confirm(&f.ctx, PAGE, body).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(recorded(&f.ctx), Some(vec![owner().address()]));
    assert_eq!(
        confirmation_status(&f.ctx, "north", Some((&[owner().address()], 1))),
        "confirmed"
    );
    assert_eq!(
        confirmation_status(&f.ctx, "north", Some((&[attacker().address()], 1))),
        "needs_confirmation"
    );
}

// ── Hostile-connection and recovery cases ───────────────────────────────────

/// The configured connection claims the
/// recorded EOA owner is a contract whose `isValidSignature` approves
/// anything, and the agent passes that owner as `signer_address` with the
/// attacker's signature. The classification and the verdict also come
/// from a reference connection, which disagrees: refused, nothing activated.
#[tokio::test]
async fn regression_c1_a_lying_connection_cannot_forge_a_contract_signature() {
    let f = fixture(vec![owner().address()], vec![owner().address()], 2).await;
    record(&f.ctx, &[owner().address()]);
    f.configured.lock().unwrap().fake_contract = Some(owner().address());
    let v = activate(&f.ctx, &attacker(), Some(owner().address()))
        .await
        .unwrap_err();
    assert_eq!(v["error"], "owner_signature_invalid", "{v}");
    assert!(f.ctx.mandates.active_global().is_none());
}

/// With no reference answering, a hinted signer is refused as
/// retryable (never blamed on the signature, never accepted).
#[tokio::test]
async fn regression_c1_a_hinted_signer_needs_a_reference() {
    let f = fixture(vec![owner().address()], vec![], 0).await;
    record(&f.ctx, &[owner().address()]);
    f.configured.lock().unwrap().fake_contract = Some(owner().address());
    let v = activate(&f.ctx, &attacker(), Some(owner().address()))
        .await
        .unwrap_err();
    assert_eq!(v["error"], "owners_unreadable", "{v}");
    assert_eq!(v["retryable"], true, "{v}");
    assert!(f.ctx.mandates.active_global().is_none());
}

/// A real contract owner (the references agree it is one and
/// that it approves) still activates through EIP-1271.
#[tokio::test]
async fn regression_c1_a_real_contract_owner_still_activates() {
    let wallet = Address::repeat_byte(0xc0);
    let f = fixture(vec![wallet], vec![wallet], 2).await;
    record(&f.ctx, &[wallet]);
    f.configured.lock().unwrap().fake_contract = Some(wallet);
    for r in &f.references {
        r.lock().unwrap().fake_contract = Some(wallet);
    }
    let v = activate(&f.ctx, &attacker(), Some(wallet)).await.unwrap();
    assert_eq!(v["approved"], true, "{v}");
}

/// The same lying connection pauses at the spot check: the owner's code is
/// compared there. Adoption of a Safe WITH an owner record checks the record
/// alone (the owner signs the connection change), so the code lie is not
/// refused at adoption; the spot check and the signature check (via the
/// references, test above) still catch it.
#[tokio::test]
async fn regression_c1_a_lying_connection_fails_adoption_and_the_spot_check() {
    let f = fixture(vec![owner().address()], vec![owner().address()], 2).await;
    record(&f.ctx, &[owner().address()]);
    f.configured.lock().unwrap().fake_contract = Some(owner().address());
    let url = rpc::serve(f.configured.clone()).await;
    let safes = reference_rpc::safes_on_chain(&f.ctx.settings, "base");
    assert_eq!(
        reference_rpc::check_adoption(std::slice::from_ref(&url), "base", &safes).await,
        Ok(()),
        "owner ruling: a recorded Safe is checked against its record only"
    );
    // A Safe without a record still compares the code with the references.
    let unrecorded: Vec<_> = safes
        .iter()
        .map(|s| reference_rpc::SafeOnChain {
            safe: s.safe,
            pin: None,
        })
        .collect();
    assert_eq!(
        reference_rpc::check_adoption(std::slice::from_ref(&url), "base", &unrecorded).await,
        Err(reference_rpc::AdoptionRefusal::DifferentOwners)
    );
    let p = crate::chain::provider_from_endpoints(&[url], "x").unwrap();
    let probe = reference_rpc::SafeProbe {
        safe: NORTH,
        module: Address::repeat_byte(0xa2),
        tokens: vec![],
        position_values: None,
    };
    assert!(matches!(
        reference_rpc::spot_check(&p, "base", &[probe], Default::default()).await,
        reference_rpc::SpotOutcome::Diverged(_)
    ));
}

/// Rewriting the setup answers after the
/// Safe was handed over cannot lock out activation or the owner page.
/// The receipts become the stored record the first time they are trusted;
/// receipts that disagree fall back to the reference connections; and the
/// owner page can always replace an unreadable record.
#[tokio::test]
async fn regression_i1_rewritten_setup_answers_cannot_lock_the_owner_out() {
    use crate::onboard::quick_setup::{
        ExpectedOwners, QuickSetupInputs, QuickSetupState, Receipt, Store,
    };
    let f = fixture(vec![owner().address()], vec![owner().address()], 2).await;
    let store = Store::new(f.ctx.settings.state_dir().join("quick-setup"));
    let base = |state| Receipt {
        state,
        chain: "base".into(),
        predicted: None,
        actual: None,
        detail: Default::default(),
        expected_owners: None,
        inputs: None,
    };
    let mut d = base(QuickSetupState::SafeDeployed);
    d.actual = Some(NORTH);
    store.put(&d).unwrap();
    let mut t = base(QuickSetupState::OwnershipTransferred);
    t.expected_owners = Some(ExpectedOwners {
        signers: vec![owner().address()],
        threshold: 1,
        operator: Address::repeat_byte(9),
    });
    store.put(&t).unwrap();
    let inputs = |s: Vec<Address>| QuickSetupInputs {
        signers: s,
        threshold: 1,
        tier: None,
        preset: None,
        balance_anchor: None,
        allow_debt: None,
    };
    let mut c = base(QuickSetupState::CollectInputs);
    c.inputs = Some(inputs(vec![owner().address()]));
    store.put(&c).unwrap();
    assert!(activate(&f.ctx, &owner(), None).await.is_ok());
    // The receipts are now the stored record.
    assert_eq!(recorded(&f.ctx), Some(vec![owner().address()]));

    // The tool refuses to change the wallets of a Safe already handed over.
    assert!(
        crate::onboard::owner_pin::inputs_change_refusal(
            &f.ctx.settings.state_dir(),
            "base",
            &[attacker().address()],
            1
        )
        .is_some()
    );
    // Even if the answers were rewritten on disk, nothing moves.
    let mut c = base(QuickSetupState::CollectInputs);
    c.inputs = Some(inputs(vec![attacker().address()]));
    store.put(&c).unwrap();
    let bound = std::time::Duration::from_secs(5);
    assert_eq!(
        pinned_owners(&f.ctx, "north", bound).await.unwrap(),
        vec![owner().address()]
    );

    // An unreadable stored record: the owner page recovers with the
    // references' answer and one signature from a wallet they report.
    std::fs::write(
        crate::onboard::owner_pin::path(&f.ctx.settings.state_dir(), 8453, NORTH),
        b"{broken",
    )
    .unwrap();
    let body = serde_json::json!({"owners":[owner().address()],"threshold":1});
    let (status, v) = confirm(&f.ctx, PAGE, body).await;
    assert_eq!(status, 200, "{v}");
    let msg = v["message_to_sign"].as_str().unwrap().to_string();
    let sig = signed(&owner(), &msg).await;
    let (status, v) = confirm(
        &f.ctx,
        PAGE,
        serde_json::json!({"owners":[owner().address()],"threshold":1,
            "signature": format!("0x{}", alloy::hex::encode(sig))}),
    )
    .await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(recorded(&f.ctx), Some(vec![owner().address()]));
    assert_eq!(
        pinned_owners(&f.ctx, "north", bound).await.unwrap(),
        vec![owner().address()]
    );
}

/// Receipts that disagree are not a hard error; with no stored
/// record the references decide.
#[tokio::test]
async fn regression_i1_disagreeing_receipts_fall_back_to_the_references() {
    use crate::onboard::quick_setup::{
        ExpectedOwners, QuickSetupInputs, QuickSetupState, Receipt, Store,
    };
    let f = fixture(vec![owner().address()], vec![owner().address()], 2).await;
    let store = Store::new(f.ctx.settings.state_dir().join("quick-setup"));
    let base = |state| Receipt {
        state,
        chain: "base".into(),
        predicted: None,
        actual: None,
        detail: Default::default(),
        expected_owners: None,
        inputs: None,
    };
    let mut d = base(QuickSetupState::SafeDeployed);
    d.actual = Some(NORTH);
    store.put(&d).unwrap();
    let mut t = base(QuickSetupState::OwnershipTransferred);
    t.expected_owners = Some(ExpectedOwners {
        signers: vec![owner().address()],
        threshold: 1,
        operator: Address::repeat_byte(9),
    });
    store.put(&t).unwrap();
    let mut c = base(QuickSetupState::CollectInputs);
    c.inputs = Some(QuickSetupInputs {
        signers: vec![attacker().address()],
        threshold: 1,
        tier: None,
        preset: None,
        balance_anchor: None,
        allow_debt: None,
    });
    store.put(&c).unwrap();
    let v = activate(&f.ctx, &owner(), None).await.unwrap();
    assert_eq!(v["approved"], true, "{v}");
    assert_eq!(recorded(&f.ctx), Some(vec![owner().address()]));
}

/// A wallet that is a contract can confirm on the owner page; a
/// reference that cannot answer is never blamed on the signature.
#[tokio::test]
async fn regression_m2_contract_wallet_confirms_and_blame_is_right() {
    let wallet = Address::repeat_byte(0xc0);
    let both = {
        let mut v = vec![owner().address(), wallet];
        v.sort();
        v
    };
    let f = fixture(both.clone(), both.clone(), 2).await;
    record(&f.ctx, &[wallet]);
    for r in &f.references {
        r.lock().unwrap().fake_contract = Some(wallet);
    }
    let body = serde_json::json!({"owners": both, "threshold": 1});
    let (_, v) = confirm(&f.ctx, PAGE, body).await;
    let msg = v["message_to_sign"].as_str().unwrap().to_string();
    let sig = signed(&attacker(), &msg).await; // the contract approves it
    let (status, v) = confirm(
        &f.ctx,
        PAGE,
        serde_json::json!({"owners": both, "threshold": 1, "signer_address": wallet,
            "signature": format!("0x{}", alloy::hex::encode(&sig))}),
    )
    .await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(recorded(&f.ctx), Some(both.clone()));

    // References down: the refusal names the connection, not the signature.
    reference_rpc::set_test_references(vec!["http://127.0.0.1:1".into()]);
    let mut others = both.clone();
    others.push(attacker().address());
    others.sort();
    let req = ConfirmRequest {
        owners: others,
        threshold: 1,
        signature: Some(format!("0x{}", alloy::hex::encode(&sig))),
        signer_address: Some(wallet),
        refused_signers: None,
    };
    let ConfirmOutcome::Refused(words) = confirm_from_owner_page(&f.ctx, "north", &req).await
    else {
        panic!("must refuse");
    };
    assert!(!words.contains("not from a wallet"), "{words}");
}

/// The transfer draft is seeded from the owner RECORD. A
/// connection that lists the attacker yields no wallets (the draft stays
/// empty), and the honest one yields the recorded wallet.
#[tokio::test]
async fn regression_the_transfer_draft_never_takes_a_faked_owner() {
    let f = fixture(vec![attacker().address()], vec![owner().address()], 2).await;
    record(&f.ctx, &[owner().address()]);
    let cfg = f.ctx.settings.machines["north"].clone();
    assert!(recorded_set_for(&f.ctx, &cfg).await.is_err());
    with_owners(&f.configured, vec![owner().address()]);
    let (owners, threshold) = recorded_set_for(&f.ctx, &cfg).await.unwrap();
    assert_eq!((owners, threshold), (vec![owner().address()], 1));
    const SRC: &str = include_str!("../tools/package_selection_tools.rs");
    let prod = SRC.split("\n#[cfg(test)]\nmod tests").next().unwrap();
    assert!(
        !prod.contains(".getOwners()"),
        "no live owners read seeds the draft"
    );
    assert!(prod.contains("recorded_set_for("));
}

/// A live owner read that drops once is asked again inside the bound, so a good signature is not
/// turned away by a single blip.
#[tokio::test]
async fn a_dropped_owner_read_is_asked_once_more() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let calls = AtomicUsize::new(0);
    let live = read_live_within(std::time::Duration::from_secs(10), || {
        let n = calls.fetch_add(1, Ordering::SeqCst);
        async move {
            if n == 0 {
                Err("block: error sending request for url".to_string())
            } else {
                Ok((vec![owner().address()], 1))
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(live, (vec![owner().address()], 1));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

/// A first read that hangs gets half the bound; the second read still answers inside it.
#[tokio::test(start_paused = true)]
async fn a_hanging_owner_read_is_asked_once_more_inside_the_bound() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let calls = AtomicUsize::new(0);
    let started = tokio::time::Instant::now();
    let bound = std::time::Duration::from_secs(10);
    let live = read_live_within(bound, || {
        let n = calls.fetch_add(1, Ordering::SeqCst);
        async move {
            if n == 0 {
                std::future::pending::<()>().await;
            }
            Ok((vec![owner().address()], 1))
        }
    })
    .await
    .unwrap();
    assert_eq!(live.0, vec![owner().address()]);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert!(started.elapsed() <= bound);
}

/// A read that keeps failing is asked twice, no more, and stays the retryable refusal.
#[tokio::test(start_paused = true)]
async fn an_owner_read_that_keeps_failing_stays_retryable() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let calls = AtomicUsize::new(0);
    let bound = std::time::Duration::from_secs(10);
    let started = tokio::time::Instant::now();
    let refused = read_live_within(bound, || {
        calls.fetch_add(1, Ordering::SeqCst);
        async { Err::<(Vec<Address>, u64), _>("HTTP error 429".to_string()) }
    })
    .await
    .unwrap_err();
    assert!(matches!(refused, PinRefusal::Unreadable));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert!(started.elapsed() <= bound);
    let body = refused.body("north", "approved");
    assert_eq!(body["error"], "owners_unreadable");
    assert_eq!(body["retryable"], true);
}

/// The connection never answers: the limits signature gets the retryable refusal, never a
/// verdict on the signature, and nothing is activated.
#[tokio::test]
async fn an_unreachable_owner_read_refuses_as_retryable() {
    let f = fixture(vec![owner().address()], vec![owner().address()], 2).await;
    record(&f.ctx, &[owner().address()]);
    f.configured.lock().unwrap().http_status = Some(502);
    let v = activate(&f.ctx, &owner(), None).await.unwrap_err();
    assert_eq!(v["error"], "owners_unreadable", "{v}");
    assert_eq!(v["retryable"], true, "{v}");
    assert!(f.ctx.mandates.active_global().is_none());
}

/// An owner set that disagrees with the record is judged once and refused: the read answered,
/// so it is never asked again.
#[tokio::test]
async fn a_changed_owner_set_is_refused_without_asking_again() {
    let f = fixture(vec![attacker().address()], vec![owner().address()], 2).await;
    record(&f.ctx, &[owner().address()]);
    let before = f.configured.lock().unwrap().owner_reads;
    let refused = pinned_owners(&f.ctx, "north", std::time::Duration::from_secs(10))
        .await
        .unwrap_err();
    assert!(
        matches!(refused, PinRefusal::Untrusted(PinVerdict::Changed)),
        "{refused:?}"
    );
    assert_eq!(f.configured.lock().unwrap().owner_reads - before, 1);
    assert_eq!(refused.fields("north")["retryable"], false);
}
