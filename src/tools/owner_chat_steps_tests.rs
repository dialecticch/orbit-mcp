//! Owner-page steps that also work from chat. Each test runs on a temporary
//! state directory against a local RPC stand-in.

use super::write_tools::{PresentMandateForSigningArgs, SetExecutionPausedArgs};
use crate::onboard::owner_pin::{self, OwnerPin, PinSource};
use crate::onboard::rpc_stub_tests_support as rpc;
use alloy::primitives::Address;
use alloy::signers::{Signer as _, local::PrivateKeySigner};
use rmcp::handler::server::wrapper::Parameters;

pub(crate) const NORTH: Address = Address::repeat_byte(0xa1);

/// The canonical Anvil #0 / #1 vector keys — never real wallets.
pub(crate) fn owner() -> PrivateKeySigner {
    "0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80"
        .parse()
        .unwrap()
}
pub(crate) fn stranger() -> PrivateKeySigner {
    "0x59c6995e998f97a5a0044966f0945389dc9e86dae88c7a8412f4603b6b78690d"
        .parse()
        .unwrap()
}

pub(crate) async fn sign(key: &PrivateKeySigner, message: &str) -> String {
    let sig = key.sign_message(message.as_bytes()).await.unwrap();
    format!("0x{}", hex::encode(sig.as_bytes()))
}

pub(crate) fn body(r: &rmcp::model::CallToolResult) -> serde_json::Value {
    serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap()
}

pub(crate) fn code(e: &rmcp::ErrorData) -> String {
    e.data.as_ref().unwrap()["code"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// A Service with one Base Safe, `north`, whose owner (recorded and live)
/// is [`owner`].
pub(crate) async fn signed_service(dir: &std::path::Path) -> super::Service {
    signed_service_with(dir, &[("north", NORTH, vec![owner().address()])]).await
}

/// A Service with the given Base Safes, each with its recorded and live
/// owners.
pub(crate) async fn signed_service_with(
    dir: &std::path::Path,
    safes: &[(&str, Address, Vec<Address>)],
) -> super::Service {
    signed_service_stub(dir, safes).await.0
}

/// [`signed_service_with`], plus the chain stand-in (the configured
/// connection and Orbit's two reference connections all answer from it).
pub(crate) async fn signed_service_stub(
    dir: &std::path::Path,
    safes: &[(&str, Address, Vec<Address>)],
) -> (super::Service, rpc::Stub) {
    signed_service_stub_and(dir, safes, &[]).await
}

/// [`signed_service_stub`] with `fallbacks` configured after the stand-in on Base.
pub(crate) async fn signed_service_stub_and(
    dir: &std::path::Path,
    safes: &[(&str, Address, Vec<Address>)],
    fallbacks: &[&str],
) -> (super::Service, rpc::Stub) {
    let stub = rpc::state(16, 0x11);
    for (_, safe, owners) in safes {
        stub.lock()
            .unwrap()
            .owners
            .insert(*safe, (owners.clone(), 1));
    }
    let url = rpc::serve(stub.clone()).await;
    crate::onboard::reference_rpc::set_test_references(vec![url.clone(), url.clone()]);
    let mut toml = format!(
        r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"

[rpc_urls]
base = {list}
"#,
        list = if fallbacks.is_empty() {
            format!("\"{url}\"")
        } else {
            let all: Vec<String> = std::iter::once(url.as_str())
                .chain(fallbacks.iter().copied())
                .map(|u| format!("\"{u}\""))
                .collect();
            format!("[{}]", all.join(", "))
        },
        db = dir.join("t.db").display(),
        audit = dir.join("audit.jsonl").display(),
    );
    for (i, (name, safe, owners)) in safes.iter().enumerate() {
        toml.push_str(&format!(
            r#"
[safes.{name}]
chain = "base"
safe = "{safe:?}"
module = "0x00000000000000000000000000000000000000a{i}"
rootfile = "local:{root}/tests/fixtures/base_rootfile.toml"
{default}
"#,
            root = env!("CARGO_MANIFEST_DIR"),
            default = if i == 0 { "default_context = true" } else { "" },
        ));
        if owner_pin::load(dir, 8453, *safe).unwrap().is_none() {
            let pin = OwnerPin::new(8453, *safe, owners, 1, PinSource::Reference).unwrap();
            owner_pin::save_first(dir, "base", &pin).unwrap();
        }
    }
    let mut settings: crate::settings::Settings = toml::from_str(&toml).unwrap();
    settings.state_dir = Some(dir.to_path_buf());
    settings.owner.token_file = dir.join("owner-token");
    settings.config_path = Some(dir.join("config.toml"));
    if !fallbacks.is_empty() {
        // The owner page's connection editor reads and saves this file, and the approved record
        // is written as a load writes it.
        std::fs::write(dir.join("config.toml"), &toml).unwrap();
        crate::connections_approved::enforce(&mut settings, None);
    }
    (super::Service::new(settings).await.unwrap(), stub)
}

/// The binding the tools stage for the `north`-only Safe list, for staging
/// an old question.
pub(crate) fn north_binding(facts: serde_json::Value) -> serde_json::Value {
    let safes = serde_json::json!([{
        "safe": "north",
        "safe_address": NORTH.to_checksum(None),
        "chain": "base",
        "chain_id": 8453,
    }]);
    let canonical = serde_jcs::to_vec(&safes).unwrap();
    serde_json::json!({
        "safes": safes,
        "safes_digest": format!(
            "{:x}",
            alloy::primitives::keccak256([b"orbit-owner-safes/1\n".as_slice(), &canonical].concat())
        ),
        "facts": facts,
    })
}

fn reset(confirm: Option<&str>, signature: Option<&str>) -> Parameters<SetExecutionPausedArgs> {
    Parameters(SetExecutionPausedArgs {
        paused: None,
        reset_loss_breaker: Some("north".into()),
        confirm: confirm.map(str::to_owned),
        signature: signature.map(str::to_owned),
        signer_address: None,
    })
}

fn audit(dir: &std::path::Path, tool: &str) -> Vec<(String, String, Option<String>)> {
    std::fs::read_to_string(dir.join("audit.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .filter(|r| r["tool"] == tool)
        .map(|r| {
            let p: serde_json::Value =
                serde_json::from_str(r["params_json"].as_str().unwrap()).unwrap();
            (
                p["by"].as_str().unwrap().to_owned(),
                r["outcome"].as_str().unwrap().to_owned(),
                r["error"].as_str().map(str::to_owned),
            )
        })
        .collect()
}

fn trip_open(svc: &super::Service) -> bool {
    svc.pipeline()
        .indexer
        .lock()
        .unwrap()
        .latest_breaker_trip("north")
        .unwrap()
        .is_some_and(|t| t.cleared_unix.is_none())
}

/// `POST /api/breaker/{machine}/reset` from chat is class A: it clears only
/// on a signature from a wallet that controls the Safe, over the message
/// Orbit staged; a reference alone, or a stranger's signature, is refused.
#[tokio::test]
async fn the_loss_breaker_clears_from_chat_only_on_an_owner_signature() {
    let dir = tempfile::tempdir().unwrap();
    let svc = signed_service(dir.path()).await;

    // Nothing to clear: said plainly, no signing link.
    let e = svc
        .set_execution_paused(reset(None, None))
        .await
        .unwrap_err();
    assert_eq!(code(&e), "nothing_to_reset");

    svc.pipeline()
        .indexer
        .lock()
        .unwrap()
        .insert_breaker_trip("north", 100, "loss", "{}", true)
        .unwrap();
    let asked = body(&svc.set_execution_paused(reset(None, None)).await.unwrap());
    assert_eq!(asked["status"], "needs_owner_signature");
    assert_eq!(asked["changed"], false);
    let message = asked["message_to_sign"].as_str().unwrap().to_owned();
    let link = asked["signing_link"].as_str().unwrap();
    assert!(
        link.starts_with(crate::signing_page::SIGNING_PAGE_URL),
        "{link}"
    );
    let fragment = link.split_once('#').unwrap().1;
    assert_eq!(
        crate::signing_page::parse_message_fragment(fragment).unwrap(),
        message,
        "the link carries exactly the message"
    );
    for part in [
        "Step: loss-breaker-reset",
        "Safe: north",
        "on base (8453)",
        "Safes digest: ",
        "Nonce: ",
        "Valid until: ",
    ] {
        assert!(message.contains(part), "{part} in {message}");
    }
    let reference = asked["confirm"].as_str().unwrap().to_owned();

    // The reference alone never redeems.
    let e = svc
        .set_execution_paused(reset(Some(&reference), None))
        .await
        .unwrap_err();
    assert_eq!(code(&e), "owner_signature_required");
    assert!(trip_open(&svc));

    // A wallet that doesn't control the Safe: refused, question stands.
    let theirs = sign(&stranger(), &message).await;
    let e = svc
        .set_execution_paused(reset(Some(&reference), Some(&theirs)))
        .await
        .unwrap_err();
    assert_eq!(code(&e), "owner_signature_invalid");
    assert!(trip_open(&svc));

    // The owner's signature over a different text: refused.
    let wrong_text = sign(&owner(), "Orbit owner approval").await;
    let e = svc
        .set_execution_paused(reset(Some(&reference), Some(&wrong_text)))
        .await
        .unwrap_err();
    assert_eq!(code(&e), "owner_signature_invalid");

    // The owner's signature over the staged message: cleared.
    let signed = sign(&owner(), &message).await;
    let done = body(
        &svc.set_execution_paused(reset(Some(&reference), Some(&signed)))
            .await
            .unwrap(),
    );
    assert_eq!(done["status"], "reset");
    assert!(!trip_open(&svc));

    let rows = audit(dir.path(), "loss_breaker_reset");
    assert_eq!(
        rows.last().unwrap(),
        &("owner_signature".into(), "policy_evaluated".into(), None)
    );
    let refusals: Vec<Option<&str>> = rows[..rows.len() - 1]
        .iter()
        .map(|r| r.2.as_deref())
        .collect();
    assert_eq!(
        refusals,
        [
            Some("nothing_to_reset"),
            Some("needs_owner_signature"),
            Some("owner_signature_required"),
            Some("owner_signature_invalid"),
            Some("owner_signature_invalid"),
        ]
    );
}

/// A signature already used, or for a question past its hour, is refused.
#[tokio::test]
async fn a_replayed_or_expired_owner_signature_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let svc = signed_service(dir.path()).await;
    let trip = |at: i64| {
        svc.pipeline()
            .indexer
            .lock()
            .unwrap()
            .insert_breaker_trip("north", at, "loss", "{}", true)
            .unwrap()
    };
    let first = trip(100);
    let asked = body(&svc.set_execution_paused(reset(None, None)).await.unwrap());
    let reference = asked["confirm"].as_str().unwrap().to_owned();
    let signed = sign(&owner(), asked["message_to_sign"].as_str().unwrap()).await;
    svc.set_execution_paused(reset(Some(&reference), Some(&signed)))
        .await
        .unwrap();

    // Replay: a new trip with the same stop facts shape, the old answer.
    let second = trip(200);
    assert_ne!(first, second);
    let e = svc
        .set_execution_paused(reset(Some(&reference), Some(&signed)))
        .await
        .unwrap_err();
    assert_eq!(code(&e), "confirmation_unknown");
    assert!(trip_open(&svc));

    // Expired: a question staged over an hour ago, signed by the owner.
    let staged = crate::chat_confirm::stage(
        dir.path(),
        crate::chat_confirm::Step::LossBreakerReset,
        north_binding(
            crate::pipeline::breaker::ResetFacts {
                trip: Some(second),
                holds: vec![],
            }
            .signed(),
        ),
        chrono::Utc::now().timestamp() - crate::chat_confirm::TTL_S - 1,
    )
    .unwrap();
    let e = svc
        .set_execution_paused(reset(Some(&staged.reference), Some(&signed)))
        .await
        .unwrap_err();
    assert_eq!(code(&e), "confirmation_expired");
    assert!(trip_open(&svc));
}

#[tokio::test]
async fn pausing_and_clearing_the_breaker_are_separate_requests() {
    let dir = tempfile::tempdir().unwrap();
    let svc = super::tests::offline_service(dir.path()).await;
    for (paused, safe) in [(None, None), (Some(true), Some("demo".to_string()))] {
        let e = svc
            .set_execution_paused(Parameters(SetExecutionPausedArgs {
                paused,
                reset_loss_breaker: safe,
                confirm: None,
                signature: None,
                signer_address: None,
            }))
            .await
            .unwrap_err();
        assert_eq!(code(&e), "conflicting_request");
    }
    let paused = svc
        .set_execution_paused(Parameters(SetExecutionPausedArgs {
            paused: Some(true),
            reset_loss_breaker: None,
            confirm: None,
            signature: None,
            signer_address: None,
        }))
        .await
        .unwrap();
    assert_eq!(body(&paused)["execution_paused"], true);
}

/// `POST /api/proposals/{id}/reject` from chat is class B: declining frees
/// nothing, so it runs on the owner's word, audited as such.
#[tokio::test]
async fn a_mandate_proposal_the_owner_declines_in_chat_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let svc = super::tests::offline_service(dir.path()).await;
    let ctx = svc.pipeline();
    let now = chrono::Utc::now().timestamp();
    ctx.indexer
        .lock()
        .unwrap()
        .insert_proposal(&crate::indexer::MandateProposal {
            id: "gp_test".into(),
            machine: crate::policy::g1_runtime::GLOBAL_PROPOSAL_KEY.into(),
            mandate_toml: String::new(),
            diff_json: "{}".into(),
            created_unix: now,
            expires_unix: now + 3600,
            status: "pending".into(),
        })
        .unwrap();
    let decline = || {
        Parameters(PresentMandateForSigningArgs {
            proposal_id: Some("gp_test".into()),
            decline: Some(true),
        })
    };
    let answer = body(&svc.present_mandate_for_signing(decline()).await.unwrap());
    assert_eq!(answer["declined"], true);
    let stored = ctx.indexer.lock().unwrap().get_proposal("gp_test").unwrap();
    assert_eq!(stored.unwrap().status, "rejected");
    // No longer pending: nothing to decline or present.
    assert!(svc.present_mandate_for_signing(decline()).await.is_err());
    assert_eq!(
        audit(dir.path(), "mandate_proposal_decline"),
        [(
            "agent_on_owner_word".to_string(),
            "policy_evaluated".to_string(),
            None
        )]
    );
}

fn hold(ref_id: &str, position: &str, block: u64) -> crate::indexer::store::BleedObsRow {
    crate::indexer::store::BleedObsRow {
        machine: "north".into(),
        ts_unix: 100,
        ref_id: ref_id.into(),
        kind: crate::pipeline::breaker::UNMEASURED.into(),
        realized_loss_raw: "0".into(),
        max_allowed_loss_raw: "0".into(),
        detail_json: serde_json::json!({"position_id": position, "tx_block": block, "owner_reset_only": true})
            .to_string(),
    }
}

/// The signature covers the trip and the identity of every hold: a hold added
/// between the question and the answer refuses, and nothing is cleared.
#[tokio::test]
async fn a_hold_added_after_the_question_refuses_and_clears_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let svc = signed_service(dir.path()).await;
    let ctx = svc.pipeline();
    ctx.indexer
        .lock()
        .unwrap()
        .insert_breaker_trip("north", 100, "loss", "{}", true)
        .unwrap();
    ctx.indexer
        .lock()
        .unwrap()
        .insert_bleed_observation(&hold("a1", "p1", 10))
        .unwrap();
    let asked = body(&svc.set_execution_paused(reset(None, None)).await.unwrap());
    let message = asked["message_to_sign"].as_str().unwrap().to_owned();
    assert!(message.contains("\"ref_id\":\"a1\""), "{message}");
    let reference = asked["confirm"].as_str().unwrap().to_owned();
    ctx.indexer
        .lock()
        .unwrap()
        .insert_bleed_observation(&hold("a2", "p2", 11))
        .unwrap();
    let signed = sign(&owner(), &message).await;
    let e = svc
        .set_execution_paused(reset(Some(&reference), Some(&signed)))
        .await
        .unwrap_err();
    assert_eq!(code(&e), "confirmation_changed");
    assert!(trip_open(&svc));
    let left = crate::pipeline::breaker::reset_facts(&ctx.indexer, "north").unwrap();
    assert_eq!(left.holds.len(), 2, "nothing was cleared");
}

/// The compare-and-clear itself: stale facts change nothing; exact facts
/// clear exactly the trip and the holds.
#[tokio::test]
async fn the_clear_compares_and_clears_in_one_step() {
    let dir = tempfile::tempdir().unwrap();
    let svc = signed_service(dir.path()).await;
    let ctx = svc.pipeline();
    ctx.indexer
        .lock()
        .unwrap()
        .insert_breaker_trip("north", 100, "loss", "{}", true)
        .unwrap();
    ctx.indexer
        .lock()
        .unwrap()
        .insert_bleed_observation(&hold("a1", "p1", 10))
        .unwrap();
    let seen = crate::pipeline::breaker::reset_facts(&ctx.indexer, "north").unwrap();
    ctx.indexer
        .lock()
        .unwrap()
        .insert_bleed_observation(&hold("a2", "p2", 11))
        .unwrap();
    let now = chrono::Utc::now().timestamp();
    assert!(
        !crate::pipeline::breaker::owner_reset_exact(&ctx.indexer, "north", &seen, now).unwrap()
    );
    assert!(trip_open(&svc));
    let fresh = crate::pipeline::breaker::reset_facts(&ctx.indexer, "north").unwrap();
    assert_eq!(fresh.holds.len(), 2);
    assert!(
        crate::pipeline::breaker::owner_reset_exact(&ctx.indexer, "north", &fresh, now).unwrap()
    );
    assert!(!trip_open(&svc));
    assert!(
        crate::pipeline::breaker::reset_facts(&ctx.indexer, "north")
            .unwrap()
            .is_empty()
    );
}

/// M1: the page's reset clears exactly what the owner signed. A hold that lands after the
/// signature refuses the reset and stays; the signed set clears once signed again.
#[tokio::test]
async fn the_page_reset_clears_only_what_was_signed() {
    let dir = tempfile::tempdir().unwrap();
    let svc = signed_service(dir.path()).await;
    let ctx = svc.pipeline();
    ctx.indexer
        .lock()
        .unwrap()
        .insert_breaker_trip("north", 100, "loss", "{}", true)
        .unwrap();
    ctx.indexer
        .lock()
        .unwrap()
        .insert_bleed_observation(&hold("a1", "p1", 10))
        .unwrap();
    let shown = crate::pipeline::breaker::reset_facts(&ctx.indexer, "north").unwrap();
    let signed = crate::tools::owner_chat_steps::breaker_reset_ask("north", &shown).facts;
    ctx.indexer
        .lock()
        .unwrap()
        .insert_bleed_observation(&hold("a2", "p2", 11))
        .unwrap();
    let now = chrono::Utc::now().timestamp();
    assert_eq!(
        crate::pipeline::breaker::owner_reset_as_signed(&ctx.indexer, "north", &signed, now)
            .unwrap(),
        None,
        "changed since signed"
    );
    assert!(trip_open(&svc));
    let left = crate::pipeline::breaker::reset_facts(&ctx.indexer, "north").unwrap();
    assert_eq!(left.holds.len(), 2, "the later hold stays, nothing cleared");
    let mut signed_again = crate::tools::owner_chat_steps::breaker_reset_ask("north", &left).facts;
    // As the page's gate hands it over: with its own request digest.
    signed_again["request"] = serde_json::json!("r-1");
    assert_eq!(
        crate::pipeline::breaker::owner_reset_as_signed(&ctx.indexer, "north", &signed_again, now)
            .unwrap(),
        Some(true)
    );
    assert!(!trip_open(&svc));
    assert_eq!(
        crate::pipeline::breaker::owner_reset_as_signed(&ctx.indexer, "north", &signed_again, now)
            .unwrap(),
        Some(false),
        "nothing open: nothing to reset"
    );
    assert!(
        crate::pipeline::breaker::reset_facts(&ctx.indexer, "north")
            .unwrap()
            .is_empty()
    );
}

/// The agent's own wallet never counts, even where it is an owner of the
/// Safe.
#[tokio::test]
async fn the_agents_own_wallet_never_counts_as_the_owner() {
    let dir = tempfile::tempdir().unwrap();
    let svc = signed_service(dir.path()).await;
    // The fixture's operator key is the Safe's owner key.
    svc.set_test_operator(Some(owner().address()));
    svc.pipeline()
        .indexer
        .lock()
        .unwrap()
        .insert_breaker_trip("north", 100, "loss", "{}", true)
        .unwrap();
    let asked = body(&svc.set_execution_paused(reset(None, None)).await.unwrap());
    let reference = asked["confirm"].as_str().unwrap().to_owned();
    let signed = sign(&owner(), asked["message_to_sign"].as_str().unwrap()).await;
    let e = svc
        .set_execution_paused(reset(Some(&reference), Some(&signed)))
        .await
        .unwrap_err();
    assert_eq!(code(&e), "operator_signature");
    assert!(trip_open(&svc));
}

/// `record_rpc_profile`'s owner rule, as a pure decision: on a Safe's network
/// only an unchanged list is plain; any change, an appended fallback
/// included, needs the owner.
#[test]
fn any_change_to_a_safes_connections_needs_the_owner() {
    use super::owner_chat_steps::connection_change_needs_owner as needs;
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    assert!(!needs(&s(&["a"]), &s(&["a"])));
    assert!(needs(&s(&["a"]), &s(&["a", "b"])));
    assert!(needs(&s(&[]), &s(&["a"])));
    assert!(needs(&s(&["a"]), &s(&["b"])));
    assert!(needs(&s(&["a", "b"]), &s(&["b", "a"])));
    assert!(needs(&s(&["a", "b"]), &s(&["a"])));
}

/// The owner reads the new list (place, host, and whether each entry is new); a path, query,
/// fragment, port or user info, where keys live, never shows, and a private host (it can be the
/// key) reads as a private address at its provider's domain.
#[test]
fn the_signed_connection_list_is_readable_and_never_shows_a_key() {
    use super::owner_chat_steps::readable_connections as show;
    let list = vec![
        "https://base-mainnet.g.alchemy.com/v2/SECRETKEY".to_string(),
        "https://user:pw@rpc.example.org:8443/?apikey=SECRET2#x".to_string(),
        "https://mainnet.base.org".to_string(),
        "https://base.drpc.org".to_string(),
        "http://10.0.0.5:8545".to_string(),
        "not a url SECRET3".to_string(),
    ];
    let before = vec!["https://mainnet.base.org".to_string()];
    let shown = show(&list, &before);
    assert_eq!(
        shown,
        vec![
            "primary a private address at alchemy.com (new)",
            "fallback 1 rpc.example.org/… (new)",
            "fallback 2 mainnet.base.org (unchanged)",
            "fallback 3 base.drpc.org (new)",
            "fallback 4 a private address (new, not encrypted)",
            "fallback 5 an address Orbit could not read (new)",
        ]
    );
    let all = shown.join(" ");
    for secret in ["SECRET", "user", "pw", "8443", "base-mainnet", "10.0.0.5"] {
        assert!(!all.contains(secret), "{all}");
    }
}

/// The signed list never quotes a configured address: no entry equals or contains any input URL,
/// and none carries a scheme, path or query, so the owner page's scrub never has a reason to
/// touch the text the owner signs.
#[test]
fn the_signed_connection_list_never_quotes_a_configured_address() {
    use super::owner_chat_steps::readable_connections as show;
    let list: Vec<String> = [
        "https://base.drpc.org",
        "https://base.drpc.org/",
        "https://mainnet.base.org",
        "http://127.0.0.1:8545",
        "http://localhost:8545/",
        "wss://rpc.example.org",
        "https://rpc.example.org:8443",
        "https://base-rpc.publicnode.com/?x=1",
        "https://my-own-node.example.com",
        "https://[::1]:8545",
        "https://rpc.example.org#frag",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let shown = show(&list, &list[..3]);
    for entry in &shown {
        for url in &list {
            assert_ne!(entry, url);
            assert!(!entry.contains(url.as_str()), "{entry} quotes {url}");
            assert!(
                !entry.contains(url.trim_end_matches('/')),
                "{entry} quotes {url}"
            );
        }
        assert!(!entry.contains("://"), "{entry}");
        assert!(!entry.contains('?') && !entry.contains('#'), "{entry}");
        assert!(!entry.replace("/…", "").contains('/'), "no path: {entry}");
    }
}

/// Round 1: a move from an encrypted connection to plain http to another computer shows in the
/// signed text.
#[test]
fn a_switch_to_plain_http_reads_differently_and_is_marked() {
    use super::owner_chat_steps::readable_connections as show;
    let https = vec!["https://rpc.example".to_string()];
    let http = vec!["http://rpc.example".to_string()];
    let before = vec!["https://rpc.example".to_string()];
    assert_eq!(show(&https, &before), ["primary rpc.example (unchanged)"]);
    assert_eq!(
        show(&http, &before),
        ["primary rpc.example (new, not encrypted)"]
    );
    // This computer is not another one: no warning.
    let local = vec!["http://127.0.0.1:8545".to_string()];
    assert_eq!(show(&local, &local), ["primary 127.0.0.1/… (unchanged)"]);
}

/// Round 1 (security): hidden hosts at different providers read differently, by the provider's
/// domain only; an entry swapped for another (even at the same provider, or another key on the
/// same host) reads "new"; no subdomain label (where a key can live) ever shows.
#[test]
fn private_connections_are_told_apart_and_a_substitute_reads_new() {
    use super::owner_chat_steps::readable_connections as show;
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    let quick = "https://k3y5ecr3t-abc.base-mainnet.quiknode.pro/tok3n/";
    let alchemy = "https://base-mainnet.g.alchemy.com/v2/alch3mykey";
    let approved = s(&[quick, alchemy]);
    let a = show(&approved, &approved);
    assert_eq!(
        a,
        [
            "primary a private address at quiknode.pro (unchanged)",
            "fallback 1 a private address at alchemy.com (unchanged)",
        ]
    );
    // The agent's own node in place of the owner's, same provider.
    let swapped = s(&[
        "https://ag3ntnode-xyz.base-mainnet.quiknode.pro/other/",
        alchemy,
    ]);
    let b = show(&swapped, &approved);
    assert_eq!(b[0], "primary a private address at quiknode.pro (new)");
    assert_eq!(b[1], a[1]);
    // Another key on the same host is another entry too.
    let rekeyed = s(&[quick, "https://base-mainnet.g.alchemy.com/v2/n3wkey"]);
    assert_eq!(
        show(&rekeyed, &approved)[1],
        "fallback 1 a private address at alchemy.com (new)"
    );
    // A two-part public suffix keeps the provider's own name; a bare two-label host is itself
    // the name, so it stays hidden.
    let more = s(&[
        "https://rpc.my-company-nodes.co.uk/k",
        "https://my-private-node-host.io/k",
        "https://10.1.2.3:8545",
    ]);
    assert_eq!(
        show(&more, &[]),
        [
            "primary a private address at my-company-nodes.co.uk (new)",
            "fallback 1 a private address (new)",
            "fallback 2 a private address (new)",
        ]
    );
    let all = [a, b, show(&more, &[])].concat().join(" ");
    for label in [
        "k3y5ecr3t",
        "ag3ntnode",
        "base-mainnet",
        "tok3n",
        "alch3my",
        "my-private-node-host",
        "10.1.2.3",
        "rpc.my-company",
    ] {
        assert!(!all.contains(label), "{label}: {all}");
    }
}

/// The watchdog's owner rule: protecting less needs the owner, tightening
/// does not.
#[test]
fn only_a_watchdog_loosening_needs_the_owner() {
    use crate::watchdog_settings::{LocalSettings, loosenings};
    let base = LocalSettings {
        poll_interval_s: 15,
        bleed_threshold: 0.5,
        window_cooldown_multiple: 4,
        max_bleeding_actions: 3,
        max_window_loss: Some("150".into()),
    };
    let with = |f: fn(&mut LocalSettings)| {
        let mut s = base.clone();
        f(&mut s);
        loosenings(&base, &s)
    };
    assert!(with(|_| {}).is_empty());
    assert!(with(|s| s.max_window_loss = Some("100".into())).is_empty());
    // Exact, not f64: a raise past f64's precision is still a raise.
    assert!(
        with(|s| s.max_window_loss = Some("150.0000000000000000000001".into()))
            .contains(&"loss limit raised")
    );
    assert!(with(|s| s.max_window_loss = Some("150.000".into())).is_empty());
    assert!(with(|s| s.poll_interval_s = 10).is_empty());
    assert!(with(|s| s.max_bleeding_actions = 2).is_empty());
    assert!(with(|s| s.window_cooldown_multiple = 5).is_empty());
    assert_eq!(
        with(|s| s.max_window_loss = Some("200".into())),
        ["loss limit raised"]
    );
    assert_eq!(
        with(|s| s.max_window_loss = None),
        ["loss limit turned off"]
    );
    assert_eq!(with(|s| s.poll_interval_s = 30), ["checks less often"]);
    // The sentence the owner signs carries the new and the old figure of each change.
    use crate::watchdog_settings::loosenings_with_figures;
    let mut all = base.clone();
    all.max_window_loss = Some("200".into());
    all.poll_interval_s = 30;
    all.bleed_threshold = 0.9;
    all.max_bleeding_actions = 9;
    all.window_cooldown_multiple = 2;
    assert_eq!(
        loosenings_with_figures(&base, &all),
        [
            "loss limit raised (200, was 150)",
            "checks less often (every 30 seconds, was 15)",
            "counts fewer losing actions (threshold 0.9, was 0.5)",
            "allows more losing actions before stopping (9, was 3)",
            "looks at a shorter stretch of time (2 windows, was 4)",
        ]
    );
    let mut off = base.clone();
    off.max_window_loss = None;
    assert_eq!(
        loosenings_with_figures(&base, &off),
        ["loss limit turned off (was 150)"]
    );
    // A loss limit that isn't a plain number never puts its text into the signed sentence.
    let mut odd = base.clone();
    odd.max_window_loss = Some("200. Signing this also turns limits off".into());
    assert_eq!(
        loosenings_with_figures(&base, &odd),
        ["loss limit raised (an unreadable value, was 150)"]
    );
    assert_eq!(
        loosenings_with_figures(&base, &all).len(),
        loosenings(&base, &all).len()
    );
    assert_eq!(
        with(|s| s.bleed_threshold = 0.9),
        ["counts fewer losing actions"]
    );
    assert_eq!(
        with(|s| s.max_bleeding_actions = 9),
        ["allows more losing actions before stopping"]
    );
    assert_eq!(
        with(|s| s.window_cooldown_multiple = 2),
        ["looks at a shorter stretch of time"]
    );
}

/// `POST /api/confirmations/{id}/approve` above the signed limits, from
/// chat: refused without a signature, asks for one bound to the review.
#[tokio::test]
async fn an_over_limit_review_from_chat_asks_for_the_owners_signature() {
    use super::owner_chat_steps::OwnerSignedStepArgs;
    let dir = tempfile::tempdir().unwrap();
    let svc = signed_service(dir.path()).await;
    let args = |confirm: Option<&str>| {
        Parameters(OwnerSignedStepArgs {
            step: "approve_review".into(),
            safe: None,
            pending_id: Some("pc_missing".into()),
            confirm: confirm.map(str::to_owned),
            signature: None,
            signer_address: None,
        })
    };
    let e = svc.owner_signed_step(args(None)).await.unwrap_err();
    assert_eq!(code(&e), "review_not_pending");
    let e = svc
        .owner_signed_step(Parameters(OwnerSignedStepArgs {
            step: "nope".into(),
            safe: None,
            pending_id: None,
            confirm: None,
            signature: None,
            signer_address: None,
        }))
        .await
        .unwrap_err();
    assert_eq!(code(&e), "unknown_step");
}

/// Approving a review above the limits from chat: the owner reads the decoded
/// action; after a verified signature the review goes to run_confirmed under
/// `owner_signature` and passes its authority check (the offline stand-in
/// can't simulate, so nothing is sent). A call changed after the owner was
/// asked is refused.
#[tokio::test]
async fn an_over_limit_review_runs_from_chat_on_the_owners_signature_over_the_decoded_action() {
    use super::owner_chat_steps::OwnerSignedStepArgs;
    let dir = tempfile::tempdir().unwrap();
    let svc = signed_service(dir.path()).await;
    let now = chrono::Utc::now().timestamp();
    let pending = crate::indexer::PendingConfirmation {
        id: "pc_over".into(),
        machine: "north".into(),
        call_spec_json: r#"{"kind":"manage_position","mgmt_action":"aavev3.supply.USDC","mgmt_params":{"amount":"400000000"},"acct_action":null}"#.into(),
        summary_json: "{}".into(),
        sim_json: "{}".into(),
        reason: "notional 400 exceeds the review threshold 250 (explicit approval)".into(),
        initiator: "agent".into(),
        created_unix: now,
        expires_unix: now + 3_600,
        status: "pending".into(),
        result_json: None,
        mode: "explicit_approval".into(),
        resolve_after: None,
        target: "mainnet".into(),
    };
    svc.pipeline()
        .indexer
        .lock()
        .unwrap()
        .insert_pending(&pending)
        .unwrap();
    let args = |confirm: Option<&str>, signature: Option<&str>| {
        Parameters(OwnerSignedStepArgs {
            step: "approve_review".into(),
            safe: None,
            pending_id: Some("pc_over".into()),
            confirm: confirm.map(str::to_owned),
            signature: signature.map(str::to_owned),
            signer_address: None,
        })
    };
    let asked = body(&svc.owner_signed_step(args(None, None)).await.unwrap());
    let message = asked["message_to_sign"].as_str().unwrap().to_string();
    for words in [
        "Protocol: aavev3",
        "Action: supply USDC",
        "amount: 400000000 (raw value)",
        "your review line is $250 per action; this is $400, $150 above it",
    ] {
        assert!(message.contains(words), "{words}: {message}");
    }
    let confirm = asked["confirm"].as_str().unwrap().to_string();
    let signed = sign(&owner(), &message).await;
    // A call changed after the owner was asked: refused, nothing runs.
    let original = pending.call_spec_json.clone();
    svc.pipeline()
        .indexer
        .lock()
        .unwrap()
        .replace_pending_call_for_tests("pc_over", &original.replace("400000000", "900000000"))
        .unwrap();
    let e = svc
        .owner_signed_step(args(Some(&confirm), Some(&signed)))
        .await
        .unwrap_err();
    assert_eq!(code(&e), "confirmation_changed", "{e:?}");
    svc.pipeline()
        .indexer
        .lock()
        .unwrap()
        .replace_pending_call_for_tests("pc_over", &original)
        .unwrap();
    // The exact action, signed: the authority check passes and the review
    // goes to run_confirmed (the offline stand-in can't simulate, so nothing
    // is sent).
    let asked = body(&svc.owner_signed_step(args(None, None)).await.unwrap());
    let confirm = asked["confirm"].as_str().unwrap().to_string();
    let signed = sign(&owner(), asked["message_to_sign"].as_str().unwrap()).await;
    let e = svc
        .owner_signed_step(args(Some(&confirm), Some(&signed)))
        .await
        .unwrap_err();
    assert!(
        !e.message.contains("cannot be approved from") && !e.message.contains("changed"),
        "{e:?}"
    );
}

/// DIA-3422: the owner's yes relayed by the agent is a request, never
/// authority. The review stays pending and the answer carries the signing link;
/// a stranger's signature is refused; the owner's signature over the review
/// passes the authority check; an objection still cancels at once.
#[tokio::test]
async fn a_yes_relayed_from_chat_waits_for_the_owners_signature() {
    use super::owner_chat_steps::OwnerSignedStepArgs;
    use super::write_tools::RecordReviewOutcomeArgs;
    let dir = tempfile::tempdir().unwrap();
    let svc = signed_service(dir.path()).await;
    let now = chrono::Utc::now().timestamp();
    let review = |id: &str| {
        crate::indexer::PendingConfirmation {
        id: id.into(),
        machine: "north".into(),
        call_spec_json: r#"{"kind":"manage_position","mgmt_action":"aavev3.supply.USDC","mgmt_params":{"amount":"100000000"},"acct_action":null}"#.into(),
        summary_json: "{}".into(),
        sim_json: "{}".into(),
        reason: "notional 100 needs your approval (explicit approval)".into(),
        initiator: "agent".into(),
        created_unix: now,
        expires_unix: now + 3_600,
        status: "pending".into(),
        result_json: None,
        mode: "explicit_approval".into(),
        resolve_after: None,
        target: "mainnet".into(),
    }
    };
    for id in ["pc_yes", "pc_no"] {
        svc.pipeline()
            .indexer
            .lock()
            .unwrap()
            .insert_pending(&review(id))
            .unwrap();
    }
    let relay = |id: &str, outcome: &str| {
        Parameters(RecordReviewOutcomeArgs {
            pending_id: id.into(),
            outcome: outcome.into(),
            user_message_quote: "yes, go ahead".into(),
            channel: "telegram:@owner".into(),
            timestamp: "2026-12-11T10:00:00Z".into(),
        })
    };
    let status = |id: &str| {
        svc.pipeline()
            .indexer
            .lock()
            .unwrap()
            .get_pending(id)
            .unwrap()
            .unwrap()
            .status
    };
    let answered = body(
        &svc.record_review_outcome(relay("pc_yes", "approved"))
            .await
            .unwrap(),
    );
    assert_eq!(
        answered["status"], "awaiting_owner_confirmation",
        "{answered}"
    );
    assert_eq!(answered["changed"], false);
    assert!(
        answered["signing_link"]
            .as_str()
            .unwrap()
            .contains("/sign#"),
        "{answered}"
    );
    assert_eq!(status("pc_yes"), "pending", "the agent's word ran nothing");
    assert!(
        crate::pipeline::agent_approval::requested_for(dir.path(), &review("pc_yes")).is_some(),
        "Needs you says the agent relayed a yes"
    );
    let confirm = answered["confirm"].as_str().unwrap().to_string();
    let message = answered["message_to_sign"].as_str().unwrap().to_string();
    let args = |signature: String| {
        Parameters(OwnerSignedStepArgs {
            step: "approve_review".into(),
            safe: None,
            pending_id: Some("pc_yes".into()),
            confirm: Some(confirm.clone()),
            signature: Some(signature),
            signer_address: None,
        })
    };
    // Not a wallet that controls the Safe: refused, nothing runs.
    let e = svc
        .owner_signed_step(args(sign(&stranger(), &message).await))
        .await
        .unwrap_err();
    assert_eq!(code(&e), "owner_signature_invalid", "{e:?}");
    assert_eq!(status("pc_yes"), "pending");
    // The owner's signature over this review: authority (the offline stand-in
    // can't simulate, so nothing is sent).
    let asked = body(
        &svc.owner_signed_step(Parameters(OwnerSignedStepArgs {
            step: "approve_review".into(),
            safe: None,
            pending_id: Some("pc_yes".into()),
            confirm: None,
            signature: None,
            signer_address: None,
        }))
        .await
        .unwrap(),
    );
    let e = svc
        .owner_signed_step(Parameters(OwnerSignedStepArgs {
            step: "approve_review".into(),
            safe: None,
            pending_id: Some("pc_yes".into()),
            confirm: Some(asked["confirm"].as_str().unwrap().to_string()),
            signature: Some(sign(&owner(), asked["message_to_sign"].as_str().unwrap()).await),
            signer_address: None,
        }))
        .await
        .unwrap_err();
    assert!(
        !e.message.contains("cannot be approved from") && !e.message.contains("changed"),
        "{e:?}"
    );
    // An objection still cancels at once.
    let objected = body(
        &svc.record_review_outcome(relay("pc_no", "objected"))
            .await
            .unwrap(),
    );
    assert_eq!(objected["status"], "cancelled", "{objected}");
    assert_eq!(status("pc_no"), "objected");
}

/// `set_aside_wallets` from chat: the signing link first; a reference alone
/// never runs it.
#[tokio::test]
async fn setting_aside_wallets_from_chat_needs_the_owners_signature() {
    use super::owner_chat_steps::OwnerSignedStepArgs;
    let dir = tempfile::tempdir().unwrap();
    let svc = signed_service(dir.path()).await;
    let args = |confirm: Option<&str>| {
        Parameters(OwnerSignedStepArgs {
            step: "set_aside_wallets".into(),
            safe: None,
            pending_id: None,
            confirm: confirm.map(str::to_owned),
            signature: None,
            signer_address: None,
        })
    };
    let asked = body(&svc.owner_signed_step(args(None)).await.unwrap());
    assert_eq!(asked["status"], "needs_owner_signature");
    let reference = asked["confirm"].as_str().unwrap().to_owned();
    let e = svc
        .owner_signed_step(args(Some(&reference)))
        .await
        .unwrap_err();
    assert_eq!(code(&e), "owner_signature_required");
}

/// The Safe service key from chat: a key for the service in use is set on the
/// owner's word (class B); removing it once a Safe is set up asks for the
/// owner's signature first (review F2) and removes nothing.
#[tokio::test]
async fn a_saved_safe_api_key_can_be_removed_from_chat() {
    use super::write_tools::SetSafeApiKeyArgs;
    let dir = tempfile::tempdir().unwrap();
    let svc = super::tests::offline_service(dir.path()).await;
    let set = |api_key: &str, remove: Option<bool>| {
        Parameters(SetSafeApiKeyArgs {
            api_key: api_key.into(),
            origin: None,
            remove,
            confirm: None,
            signature: None,
            signer_address: None,
        })
    };
    assert_eq!(
        body(&svc.set_safe_api_key(set("k-1", None)).await.unwrap())["configured"],
        true
    );
    let e = svc
        .set_safe_api_key(set("k-2", Some(true)))
        .await
        .unwrap_err();
    assert_eq!(code(&e), "conflicting_request");
    // This offline stand-in can't read the Safe's owners, so it can't even ask;
    // either way nothing is removed.
    match svc.set_safe_api_key(set("", Some(true))).await {
        Ok(asked) => assert_eq!(body(&asked)["status"], "needs_owner_signature"),
        Err(e) => assert_eq!(code(&e), "owners_unreadable", "{e:?}"),
    }
    assert!(
        crate::onboard::service_credentials::overview(dir.path())
            .unwrap()
            .configured
    );
    // The class-B rows say they were on the owner's word; the owner step's own
    // row says who asked.
    let rows = audit(dir.path(), "set_safe_api_key");
    assert!(
        rows[..2].iter().all(|r| r.0 == "agent_on_owner_word"),
        "{rows:?}"
    );
}

/// F2: once a Safe is set up, removing the Safe service key or pointing Orbit
/// at another Safe service is the owner's step (the owner page's
/// SafeServiceChange). A key for the service in use stays on the owner's word.
#[tokio::test]
async fn removing_the_safe_service_key_or_changing_its_origin_needs_the_owners_signature() {
    use super::write_tools::SetSafeApiKeyArgs;
    let dir = tempfile::tempdir().unwrap();
    let svc = signed_service(dir.path()).await;
    let call = |api_key: &str,
                origin: Option<&str>,
                remove: Option<bool>,
                answer: Option<(String, String)>| {
        let (confirm, signature) = answer.unzip();
        Parameters(SetSafeApiKeyArgs {
            api_key: api_key.into(),
            origin: origin.map(str::to_owned),
            remove,
            confirm,
            signature,
            signer_address: None,
        })
    };
    let configured = || {
        crate::onboard::service_credentials::overview(dir.path())
            .unwrap()
            .configured
    };
    // A key for the default service: no signature.
    let set = body(
        &svc.set_safe_api_key(call("k-1", None, None, None))
            .await
            .unwrap(),
    );
    assert_eq!(set["configured"], true, "{set}");
    // Removal: the signing link first; nothing removed.
    let asked = body(
        &svc.set_safe_api_key(call("", None, Some(true), None))
            .await
            .unwrap(),
    );
    assert_eq!(asked["status"], "needs_owner_signature", "{asked}");
    assert!(configured());
    // A stranger's signature: refused, nothing removed.
    let stranger_answer = Some((
        asked["confirm"].as_str().unwrap().to_owned(),
        sign(&stranger(), asked["message_to_sign"].as_str().unwrap()).await,
    ));
    let e = svc
        .set_safe_api_key(call("", None, Some(true), stranger_answer))
        .await
        .unwrap_err();
    assert_eq!(code(&e), "owner_signature_invalid", "{e:?}");
    assert!(configured());
    // The owner's signature removes it.
    let asked = body(
        &svc.set_safe_api_key(call("", None, Some(true), None))
            .await
            .unwrap(),
    );
    let owner_answer = Some((
        asked["confirm"].as_str().unwrap().to_owned(),
        sign(&owner(), asked["message_to_sign"].as_str().unwrap()).await,
    ));
    let removed = body(
        &svc.set_safe_api_key(call("", None, Some(true), owner_answer))
            .await
            .unwrap(),
    );
    assert_eq!(removed["configured"], false, "{removed}");
    // Another service: the owner's step too; nothing saved without the signature.
    let asked = body(
        &svc.set_safe_api_key(call("k-2", Some("https://safe.example.org"), None, None))
            .await
            .unwrap(),
    );
    assert_eq!(asked["status"], "needs_owner_signature", "{asked}");
    // M2: the signed text names the new service's address (a host this long by its provider's
    // domain only) and that it is new, never the key.
    let message = asked["message_to_sign"].as_str().unwrap();
    assert!(
        message.contains("this Safe service: a private address at example.org (new)."),
        "{message}"
    );
    assert!(!message.contains("k-2"), "{message}");
    assert!(!configured());
}

fn step_args(
    step: &str,
    safe: Option<&str>,
    signature: Option<&str>,
) -> Parameters<super::owner_chat_steps::OwnerSignedStepArgs> {
    Parameters(super::owner_chat_steps::OwnerSignedStepArgs {
        step: step.into(),
        safe: safe.map(str::to_owned),
        pending_id: None,
        confirm: None,
        signature: signature.map(str::to_owned),
        signer_address: None,
    })
}

/// `POST /api/settings/safe/{machine}/wallets/confirm` from chat: after the
/// owner changed the Safe's wallets in the Safe app, a wallet on record signs
/// the new record through the signing link; a stranger's signature is
/// refused.
#[tokio::test]
async fn new_safe_wallets_are_confirmed_from_chat_by_a_recorded_wallet() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, stub) =
        signed_service_stub(dir.path(), &[("north", NORTH, vec![owner().address()])]).await;
    let call = |signature: Option<String>| {
        let svc = svc.clone();
        async move {
            svc.owner_signed_step(step_args(
                "confirm_safe_wallets",
                Some("north"),
                signature.as_deref(),
            ))
            .await
        }
    };
    // Unchanged: nothing to sign.
    assert_eq!(body(&call(None).await.unwrap())["unchanged"], true);
    // The owner adds a wallet in the Safe app.
    stub.lock()
        .unwrap()
        .owners
        .insert(NORTH, (vec![owner().address(), stranger().address()], 1));
    let asked = body(&call(None).await.unwrap());
    assert_eq!(asked["status"], "needs_owner_signature");
    let message = asked["message_to_sign"].as_str().unwrap().to_owned();
    let link = asked["signing_link"].as_str().unwrap();
    assert_eq!(
        crate::signing_page::parse_message_fragment(link.split_once('#').unwrap().1).unwrap(),
        message
    );
    assert!(
        call(Some(sign(&stranger(), "unrelated").await))
            .await
            .is_err()
    );
    let done = body(&call(Some(sign(&owner(), &message).await)).await.unwrap());
    assert_eq!(done["confirmed"], true, "{done}");
    let recorded = owner_pin::load(dir.path(), 8453, NORTH).unwrap().unwrap();
    assert_eq!(recorded.owners.len(), 2);
}

/// `POST /api/global-mandate/deactivate` from chat runs the route's own
/// core: with no global limits there is nothing to end.
#[tokio::test]
async fn ending_global_limits_from_chat_uses_the_routes_own_check() {
    let dir = tempfile::tempdir().unwrap();
    let svc = signed_service(dir.path()).await;
    let e = svc
        .owner_signed_step(step_args("end_global_limits", None, None))
        .await
        .unwrap_err();
    assert_eq!(code(&e), "no_global_mandate");
}

/// A guardian key held here never counts as the owner's, even when it is an
/// owner of the Safe and isn't loaded.
#[tokio::test]
async fn a_guardian_key_held_here_never_counts_as_the_owner() {
    let dir = tempfile::tempdir().unwrap();
    let svc = signed_service(dir.path()).await;
    {
        let mut s = svc.inner.settings.write().unwrap();
        s.machines.get_mut("north").unwrap().guardian_address = Some(owner().address());
    }
    assert!(svc.held_here().unwrap().contains(owner().address()));
    let step = super::owner_chat_steps::OwnerSignedStep {
        step: crate::chat_confirm::Step::PlanMove,
        safes: vec!["north".into()],
        facts: serde_json::json!({"move": "upgrade", "package_ids": ["a"]}),
        sentence: "Move.".into(),
        call_again: "again",
        no_common_owner: super::owner_chat_steps::NOT_ITS_OWNER,
        via_reference: false,
    };
    let none = super::owner_chat_steps::OwnerAnswer {
        confirm: None,
        signature: None,
        signer_address: None,
    };
    let asked = match svc.owner_signed_gate_by("t", &step, &none).await.unwrap() {
        Err(a) => body(&a),
        Ok(_) => panic!("asking never approves"),
    };
    let signed = sign(&owner(), asked["message_to_sign"].as_str().unwrap()).await;
    let answer = super::owner_chat_steps::OwnerAnswer {
        confirm: asked["confirm"].as_str(),
        signature: Some(&signed),
        signer_address: None,
    };
    let e = svc
        .owner_signed_gate_by("t", &step, &answer)
        .await
        .unwrap_err();
    assert_eq!(code(&e), "operator_signature");
}

/// One list, `HeldAddresses::collect`: a proposal key is refused as a signer,
/// and an unreadable list refuses.
#[tokio::test]
async fn a_proposal_key_held_here_is_refused_and_an_unreadable_list_fails_closed() {
    let dir = tempfile::tempdir().unwrap();
    let svc = signed_service(dir.path()).await;
    let keys = dir.path().join("proposer-keys");
    std::fs::create_dir_all(&keys).unwrap();
    std::fs::write(
        keys.join("base-north.json"),
        serde_json::json!({"address": owner().address()}).to_string(),
    )
    .unwrap();
    let step = super::owner_chat_steps::OwnerSignedStep {
        step: crate::chat_confirm::Step::PlanMove,
        safes: vec!["north".into()],
        facts: serde_json::json!({"move": "upgrade", "package_ids": ["a"]}),
        sentence: "Move.".into(),
        call_again: "again",
        no_common_owner: super::owner_chat_steps::NOT_ITS_OWNER,
        via_reference: false,
    };
    let none = super::owner_chat_steps::OwnerAnswer {
        confirm: None,
        signature: None,
        signer_address: None,
    };
    let ask = || async {
        match svc.owner_signed_gate_by("t", &step, &none).await.unwrap() {
            Err(a) => body(&a),
            Ok(_) => panic!("asking never approves"),
        }
    };
    let asked = ask().await;
    let signed = sign(&owner(), asked["message_to_sign"].as_str().unwrap()).await;
    let answer = super::owner_chat_steps::OwnerAnswer {
        confirm: asked["confirm"].as_str(),
        signature: Some(&signed),
        signer_address: None,
    };
    let e = svc
        .owner_signed_gate_by("t", &step, &answer)
        .await
        .unwrap_err();
    assert_eq!(code(&e), "operator_signature");
    // An unreadable list: refused, fail closed.
    std::fs::write(keys.join("base-north.json"), b"not json").unwrap();
    let asked = ask().await;
    let signed = sign(&owner(), asked["message_to_sign"].as_str().unwrap()).await;
    let answer = super::owner_chat_steps::OwnerAnswer {
        confirm: asked["confirm"].as_str(),
        signature: Some(&signed),
        signer_address: None,
    };
    let e = svc
        .owner_signed_gate_by("t", &step, &answer)
        .await
        .unwrap_err();
    assert_eq!(code(&e), "held_unreadable");
}

/// Naming a Safe works from chat on the owner's word; clearing a failed
/// attempt (class A) needs the owner's signature over exactly that attempt,
/// the agent's own wallet never counts, and the cleared attempt stays in
/// Activity as cleared by the owner.
#[tokio::test]
async fn a_safe_is_named_and_a_failed_attempt_cleared_from_chat() {
    use super::owner_chat_steps::{ClearFailedOperationArgs, SetSafeNameArgs};
    let dir = tempfile::tempdir().unwrap();
    let svc = signed_service(dir.path()).await;
    let named = body(
        &svc.set_safe_name(Parameters(SetSafeNameArgs {
            safe: "north".into(),
            display_name: "Savings".into(),
        }))
        .await
        .unwrap(),
    );
    assert_eq!(named["display_name"], "Savings");
    let row = |id: &str, status: &str| crate::indexer::store::OperationRow {
        id: id.into(),
        machine: "north".into(),
        kind: "execute".into(),
        status: status.into(),
        reason_code: None,
        reason: Some("notional exceeds the cap".into()),
        remediation: None,
        tx_hash: None,
        detail_json: "{}".into(),
        created_unix: 1,
        updated_unix: 1,
    };
    {
        let ctx = svc.pipeline();
        let s = ctx.indexer.lock().unwrap();
        s.record_operation(&row("failed", crate::reliability::status::POLICY_DENIED))
            .unwrap();
        s.record_operation(&row("flight", crate::reliability::status::PENDING))
            .unwrap();
    }
    let clear = |id: &str, confirm: Option<&str>, signature: Option<&str>| {
        svc.clear_failed_operation(Parameters(ClearFailedOperationArgs {
            operation_id: id.into(),
            confirm: confirm.map(str::to_owned),
            signature: signature.map(str::to_owned),
            signer_address: None,
        }))
    };
    // Nothing clears without a signature: the first call asks.
    let asked = body(&clear("failed", None, None).await.unwrap());
    assert_eq!(asked["status"], "needs_owner_signature");
    let message = asked["message_to_sign"].as_str().unwrap().to_string();
    assert!(message.contains("notional exceeds the cap"), "{message}");
    let confirm = asked["confirm"].as_str().unwrap().to_string();
    assert_eq!(
        code(&clear("failed", Some(&confirm), None).await.unwrap_err()),
        "owner_signature_required"
    );
    // The agent's own wallet never counts.
    {
        let mut s = svc.inner.settings.write().unwrap();
        s.machines.get_mut("north").unwrap().guardian_address = Some(owner().address());
    }
    let signed = sign(&owner(), &message).await;
    assert_eq!(
        code(
            &clear("failed", Some(&confirm), Some(&signed))
                .await
                .unwrap_err()
        ),
        "operator_signature"
    );
    {
        let mut s = svc.inner.settings.write().unwrap();
        s.machines.get_mut("north").unwrap().guardian_address = None;
    }
    // The owner's signature clears it, and it stays in view as cleared.
    let asked = body(&clear("failed", None, None).await.unwrap());
    let confirm = asked["confirm"].as_str().unwrap().to_string();
    let signed = sign(&owner(), asked["message_to_sign"].as_str().unwrap()).await;
    assert_eq!(
        body(
            &clear("failed", Some(&confirm), Some(&signed))
                .await
                .unwrap()
        )["cleared"],
        true
    );
    let cleared = svc
        .pipeline()
        .indexer
        .lock()
        .unwrap()
        .get_operation("failed")
        .unwrap()
        .unwrap();
    assert_eq!(cleared.status, crate::reliability::status::SETTLED);
    assert_eq!(
        cleared.remediation.as_deref(),
        Some(crate::reliability::settle::CLEARED_BY_OWNER)
    );
    // In flight: never offered.
    assert_eq!(
        code(&clear("flight", None, None).await.unwrap_err()),
        "not_clearable"
    );
    let audit = std::fs::read_to_string(dir.path().join("audit.jsonl")).unwrap();
    assert!(audit.contains("agent_on_owner_word"), "{audit}");
    assert!(
        audit
            .lines()
            .any(|l| l.contains("operation_cleared") && l.contains("owner_signature")),
        "{audit}"
    );
}

/// A review queued for a practice target lives in the practice ledger; it
/// is found there and approved from chat on the owner's signature, and runs
/// under the practice target's own store (the offline stand-in can't
/// simulate, so nothing is sent).
#[tokio::test]
async fn a_practice_review_is_approved_from_chat_on_the_owners_signature() {
    use super::owner_chat_steps::OwnerSignedStepArgs;
    let dir = tempfile::tempdir().unwrap();
    let svc = signed_service(dir.path()).await;
    let now = chrono::Utc::now().timestamp();
    let practice = svc
        .pipeline()
        .for_run(crate::writes::RunOn::Fork)
        .expect("the practice ledger opens");
    practice
        .indexer
        .lock()
        .unwrap()
        .insert_pending(&crate::indexer::PendingConfirmation {
            id: "pc_practice".into(),
            machine: "north".into(),
            call_spec_json: r#"{"kind":"manage_position","mgmt_action":"aavev3.supply.USDC","mgmt_params":{"amount":"400000000"},"acct_action":null}"#.into(),
            summary_json: "{}".into(),
            sim_json: "{}".into(),
            reason: "notional 400 exceeds the review threshold 250 (explicit approval)".into(),
            initiator: "agent".into(),
            created_unix: now,
            expires_unix: now + 3_600,
            status: "pending".into(),
            result_json: None,
            mode: "explicit_approval".into(),
            resolve_after: None,
            target: "dev".into(),
        })
        .unwrap();
    // Not in the live store.
    assert!(
        svc.pipeline()
            .indexer
            .lock()
            .unwrap()
            .get_pending("pc_practice")
            .unwrap()
            .is_none()
    );
    let args = |confirm: Option<&str>, signature: Option<&str>| {
        Parameters(OwnerSignedStepArgs {
            step: "approve_review".into(),
            safe: None,
            pending_id: Some("pc_practice".into()),
            confirm: confirm.map(str::to_owned),
            signature: signature.map(str::to_owned),
            signer_address: None,
        })
    };
    let asked = body(&svc.owner_signed_step(args(None, None)).await.unwrap());
    assert_eq!(asked["status"], "needs_owner_signature", "{asked}");
    let signed = sign(&owner(), asked["message_to_sign"].as_str().unwrap()).await;
    let e = svc
        .owner_signed_step(args(asked["confirm"].as_str(), Some(&signed)))
        .await
        .unwrap_err();
    // Past the signature and the authority check, into the practice run.
    for refused in ["review_not_pending", "cannot be approved from", "changed"] {
        assert!(!format!("{e:?}").contains(refused), "{e:?}");
    }
    // It ran against the practice ledger, where the review is (an unknown
    // id would mean the live store was asked).
    assert!(!format!("{e:?}").contains("unknown pending id"), "{e:?}");
    // The practice target's own rules apply (here: developer mode only).
    assert!(e.message.contains("Practice runs"), "{e:?}");
}

/// The spending plan is signed as a short text: the Safe, one line per
/// network, the expiry, and one line with the plan's digest and the nonce. A
/// signature over any other text is refused.
#[tokio::test]
async fn the_spending_plan_is_signed_as_a_short_text_bound_by_its_digest() {
    let dir = tempfile::tempdir().unwrap();
    let svc = signed_service(dir.path()).await;
    let digest = format!("{:#x}", alloy::primitives::B256::repeat_byte(0xd1));
    let step = super::owner_chat_steps::OwnerSignedStep {
        step: crate::chat_confirm::Step::FundingPlanApproval,
        safes: vec!["north".into()],
        facts: serde_json::json!({"plan_digest": digest, "lines": ["full words"], "plan_expires_at": 1}),
        sentence: "Base: guardian up to 0.0003 ETH, fees up to 0.00002 ETH\nHyperEVM: gas moved up to 0.0000717 ETH, fees up to 0.00000031 ETH".into(),
        call_again: "submit_funding_plan_signature",
        no_common_owner: super::owner_chat_steps::NOT_ITS_OWNER,
        via_reference: false,
    };
    let none = super::owner_chat_steps::OwnerAnswer {
        confirm: None,
        signature: None,
        signer_address: None,
    };
    let asked = match svc.owner_signed_gate_by("t", &step, &none).await.unwrap() {
        Err(a) => body(&a),
        Ok(_) => panic!("asking never approves"),
    };
    let message = asked["message_to_sign"].as_str().unwrap().to_string();
    let lines: Vec<&str> = message.lines().collect();
    assert!(lines.len() <= 6, "{message}");
    assert!(
        lines[0].starts_with("Orbit spending plan for Safe "),
        "{message}"
    );
    assert!(lines[0].contains(&NORTH.to_checksum(None)), "{message}");
    assert!(lines[1].starts_with("Base: ") && lines[2].starts_with("HyperEVM: "));
    // Readable UTC expiry, no internal Safe name, one check code.
    assert!(
        lines[3].starts_with("Valid until ") && lines[3].ends_with(" UTC"),
        "{message}"
    );
    assert!(
        lines[4].starts_with(&format!("Check code: {digest}/")),
        "{message}"
    );
    assert!(!lines[0].contains('('), "no internal Safe name: {message}");
    assert!(!message.contains("Details") && !message.contains("full words"));
    assert!(message.len() < 400, "{} bytes", message.len());
    // A signature over other text (another digest) is refused; the exact
    // text is accepted once.
    let forged = sign(
        &owner(),
        &message.replace(
            &digest,
            &format!("{:#x}", alloy::primitives::B256::repeat_byte(0xd2)),
        ),
    )
    .await;
    let answer = super::owner_chat_steps::OwnerAnswer {
        confirm: asked["confirm"].as_str(),
        signature: Some(&forged),
        signer_address: None,
    };
    let e = svc
        .owner_signed_gate_by("t", &step, &answer)
        .await
        .unwrap_err();
    assert_eq!(code(&e), "owner_signature_invalid");
    let signed = sign(&owner(), &message).await;
    let answer = super::owner_chat_steps::OwnerAnswer {
        confirm: asked["confirm"].as_str(),
        signature: Some(&signed),
        signer_address: None,
    };
    let ok = svc.owner_signed_gate_by("t", &step, &answer).await.unwrap();
    assert!(ok.is_ok(), "the exact short text approves");
}

/// F3 (chat parity): connections no owner signature has shown yet wait for the owner's wallet.
/// `record_rpc_profile` with the same list asks for the signature (as the page's Save does); an
/// unchanged list on a network that isn't waiting stays plain.
#[cfg(feature = "write")]
#[tokio::test]
async fn connections_waiting_for_the_owner_are_asked_even_unchanged_from_chat() {
    let dir = tempfile::tempdir().unwrap();
    let svc = signed_service(dir.path()).await;
    let settings = svc.settings();
    let urls = settings.rpc_urls["base"].list();
    let args = super::RecordRpcProfileArgs {
        replace_private: None,
        confirm: None,
        signature: None,
        signer_address: None,
        setup_scope: None,
        kind: "private".into(),
        url: None,
        urls: urls.clone(),
        chain: Some("base".into()),
    };
    assert!(
        svc.rpc_change_owner_gate(&settings, "base", &urls, &args)
            .await
            .unwrap()
            .is_none(),
        "unchanged and not waiting: plain"
    );
    crate::connections_approved::mark_awaiting_owner(&settings, "base").unwrap();
    let asked = svc
        .rpc_change_owner_gate(&settings, "base", &urls, &args)
        .await
        .unwrap()
        .expect("the owner is asked");
    let v = serde_json::to_value(&asked).unwrap().to_string();
    assert!(v.contains("needs_owner_signature"), "{v}");
}

/// Round 2 (re-review): while a network waits for the owner's first approval, the list in effect
/// is the file's, which the owner never approved, so nothing in it reads "unchanged". Saving the
/// file list as it is, from chat or the page, marks every entry new.
#[cfg(feature = "write")]
#[tokio::test]
async fn connections_waiting_for_the_owner_all_read_new() {
    let dir = tempfile::tempdir().unwrap();
    let (svc, _stub) = signed_service_stub_and(
        dir.path(),
        &[("north", NORTH, vec![owner().address()])],
        &[
            "https://quiet.invalid",
            "https://k3y-node.base-mainnet.quiknode.pro/t/",
        ],
    )
    .await;
    let settings = svc.settings();
    crate::connections_approved::mark_awaiting_owner(&settings, "base").unwrap();
    let urls = settings.rpc_urls["base"].list();
    assert_eq!(urls.len(), 3);
    let assert_all_new = |text: &str| {
        assert!(!text.contains("unchanged"), "{text}");
        for entry in [
            "primary 127.0.0.1/… (new)",
            "fallback 1 quiet.invalid (new)",
            "fallback 2 a private address at quiknode.pro (new)",
        ] {
            assert!(text.contains(entry), "{entry}: {text}");
        }
    };
    // Chat: record_rpc_profile with the same list.
    let args = super::RecordRpcProfileArgs {
        replace_private: None,
        confirm: None,
        signature: None,
        signer_address: None,
        setup_scope: None,
        kind: "private".into(),
        url: None,
        urls: urls.clone(),
        chain: Some("base".into()),
    };
    let asked = svc
        .rpc_change_owner_gate(&settings, "base", &urls, &args)
        .await
        .unwrap()
        .expect("the owner is asked");
    assert_all_new(body(&asked)["message_to_sign"].as_str().unwrap());
    // Page: Save with every entry kept as it is.
    let overview = crate::owner::rpc_settings::overview(&settings, &|_| None).unwrap();
    let revision = serde_json::to_value(&overview).unwrap()["revision"].clone();
    let request = serde_json::json!({
        "chain": "base",
        "endpoints": [{"retain_index": 0}, {"retain_index": 1}, {"retain_index": 2}],
        "revision": revision,
    });
    let ask = svc
        .page_owner_step("/api/settings/rpcs", &request, "digest")
        .await
        .unwrap_or_else(|r| panic!("{}", r.message))
        .expect("the owner is asked");
    assert_all_new(&ask.sentence);
}

/// Staging, 0.1.16-rc.1: a connection configured without a path (`https://base.drpc.org`) was
/// quoted whole in the text the owner signs, so the owner page's answer scrub rewrote it there
/// while the signing link kept the real text, and the owner's signature never verified. Through
/// the real page router: the text the page signs is the text the link carries and Orbit verifies,
/// it quotes no configured address, and the owner's signature over it passes the gate.
#[tokio::test]
async fn a_path_less_connection_keeps_the_page_signed_text_intact() {
    use base64::Engine as _;
    let dir = tempfile::tempdir().unwrap();
    let plain = "https://quiet.invalid";
    let other = "https://other-quiet.invalid";
    let (svc, _stub) = signed_service_stub_and(
        dir.path(),
        &[("north", NORTH, vec![owner().address()])],
        &[plain, other],
    )
    .await;
    // Registered at start, as on staging: the whole path-less address is a known secret.
    assert_eq!(crate::redact::known_secrets(plain), "[endpoint]");
    let port = crate::owner::spawn(crate::owner::Substrate::Orbit(svc.clone()), 0)
        .await
        .unwrap();
    let token = std::fs::read_to_string(dir.path().join("owner-token")).unwrap();
    let client = reqwest::Client::new();
    let origin = format!("http://127.0.0.1:{port}");
    let url = format!("{origin}/api/settings/rpcs");
    let overview: serde_json::Value = client
        .get(&url)
        .bearer_auth(token.trim())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    // The staging change: the third connection removed, the path-less one kept.
    let request = serde_json::json!({
        "chain": "base",
        "endpoints": [{"retain_index": 0}, {"retain_index": 1}],
        "revision": overview["revision"],
    })
    .to_string();
    let q: serde_json::Value = client
        .post(format!(
            "{origin}{}",
            crate::owner::owner_signed::BEGIN_ROUTE
        ))
        .bearer_auth(token.trim())
        .json(&serde_json::json!({"path": "/api/settings/rpcs", "body": request}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let message = q["message_to_sign"]
        .as_str()
        .unwrap_or_else(|| panic!("{q}"));
    let link = q["signing_link"].as_str().expect("a signing link");
    let encoded = link.split("text=").nth(1).expect("the text in the link");
    let linked = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(encoded)
        .unwrap();
    assert_eq!(
        message,
        String::from_utf8(linked).unwrap(),
        "the page signs what the link carries"
    );
    assert!(
        message.contains("fallback 1 quiet.invalid (unchanged)"),
        "{message}"
    );
    assert!(!message.contains("[endpoint]"), "{message}");
    for configured in [plain, other] {
        assert!(
            !message.contains(configured),
            "{message} quotes {configured}"
        );
    }
    // The owner's signature over that text passes the gate: what answers is the save itself,
    // whose own check can't reach the made-up address here, never a signature refusal.
    let sig = owner().sign_message(message.as_bytes()).await.unwrap();
    let proof = serde_json::json!({
        "confirm": q["confirm"],
        "signature": format!("0x{}", hex::encode(sig.as_bytes())),
    });
    let header = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(serde_json::to_vec(&proof).unwrap());
    let saved = client
        .post(&url)
        .bearer_auth(token.trim())
        .header("origin", &origin)
        .header("content-type", "application/json")
        .header("x-orbit-owner-signature", header)
        .body(request)
        .send()
        .await
        .unwrap();
    let status = saved.status();
    let answer: serde_json::Value = saved.json().await.unwrap_or_default();
    assert_ne!(answer["code"], "owner_signature_invalid", "{answer}");
    assert_eq!(status, 422, "the gate let the save run: {answer}");
    assert!(
        answer["error"]
            .as_str()
            .unwrap_or_default()
            .contains("RPC connection failed"),
        "{answer}"
    );
}
