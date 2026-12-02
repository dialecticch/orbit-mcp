//! The operator key is not used until the chain says it may be.
//!
//! `PROPOSER_SET` is the first step where the operator key signs something that
//! is not a transaction: an off-chain EIP-712 message registering the Safe's
//! propose-only key as its delegate on Safe's Queue Service, with the operator
//! as the delegator (the service refuses a key delegating to itself).
//!
//! Boundary: the key is used only from a position the chain has confirmed. For
//! a proposal that position is "the operator is a registered delegate"; for the
//! registration itself the equivalent gate is the service's precondition: the
//! delegator must be an owner of this Safe.
//!
//! The tests assert on a signer that records whether it was asked, not on an
//! error string: a refusal message alone would not prove the key was never
//! touched.
//!
//! It never reaches the network: a fork-only Safe is never indexed by the
//! tx-service, so the POST and the read-back are covered by classification
//! tests over recorded responses. The positive control stops at "the key was
//! asked".

use alloy::network::EthereumWallet;
use alloy::primitives::{Address, B256, ChainId, U256};
use alloy::providers::{Provider, ProviderBuilder};
use alloy::signers::local::PrivateKeySigner;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use orbit_mcp::onboard::executor::perform_proposer_registration;

/// A signer that records whether it was asked, and refuses.
///
/// Refusing means the positive control cannot reach the network; the negatives
/// assert `was_asked == false`.
#[derive(Clone)]
struct RecordingSigner {
    address: Address,
    was_asked: Arc<AtomicBool>,
}

impl RecordingSigner {
    fn new(address: Address) -> Self {
        Self {
            address,
            was_asked: Arc::new(AtomicBool::new(false)),
        }
    }
    fn was_asked(&self) -> bool {
        self.was_asked.load(Ordering::SeqCst)
    }
}

#[async_trait::async_trait]
impl alloy::signers::Signer for RecordingSigner {
    async fn sign_hash(
        &self,
        _hash: &B256,
    ) -> alloy::signers::Result<alloy::primitives::Signature> {
        self.was_asked.store(true, Ordering::SeqCst);
        Err(alloy::signers::Error::other(
            "RecordingSigner never produces a signature",
        ))
    }
    fn address(&self) -> Address {
        self.address
    }
    fn chain_id(&self) -> Option<ChainId> {
        None
    }
    fn set_chain_id(&mut self, _chain_id: Option<ChainId>) {}
}

struct Fork {
    _anvil: alloy::node_bindings::AnvilInstance,
    signed: alloy::providers::DynProvider,
    reader: orbit_mcp::chain::provider::RootProvider,
    operator: Address,
}

/// A funded operator on a Base fork, with both providers wired.
async fn fork_with_funded_operator() -> Fork {
    let anvil = alloy::node_bindings::Anvil::new()
        .fork(
            std::env::var("ORBIT_E2E_RPC_BASE")
                .unwrap_or_else(|_| "https://base.gateway.tenderly.co".into()),
        )
        .try_spawn()
        .expect("anvil spawn (foundry installed?)");

    // A random key, never an anvil default: accounts 0 and 1 carry EIP-7702
    // delegation designators on the forked state, which is code where this
    // flow expects none.
    let key = PrivateKeySigner::random();
    let operator = key.address();

    let reader: orbit_mcp::chain::provider::RootProvider = ProviderBuilder::new()
        .connect_http(anvil.endpoint().parse().expect("endpoint"))
        .erased();
    let signed = ProviderBuilder::new()
        .with_simple_nonce_management()
        .wallet(EthereumWallet::from(key))
        .connect_http(anvil.endpoint().parse().expect("endpoint"))
        .erased();
    signed
        .raw_request::<_, ()>(
            "anvil_setBalance".into(),
            (operator, U256::from(10u64).pow(U256::from(20u64))),
        )
        .await
        .expect("fund");

    Fork {
        _anvil: anvil,
        signed,
        reader,
        operator,
    }
}

/// A timestamp, so the TOTP is a real one rather than a fixture.
fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs()
}

/// THE BOUNDARY. The Safe belongs to the user's signers from its creation, the
/// operator is not an owner, the service would refuse a registration from it,
/// and the key must not be used to find that out.
#[tokio::test]
#[ignore = "spawns an anvil fork of Base"]
async fn the_key_is_never_asked_when_the_operator_is_not_an_owner_of_the_safe() {
    let f = fork_with_funded_operator().await;
    let signers: Vec<Address> = vec![PrivateKeySigner::random().address()];

    // The Safe is owned by the owner's wallets from creation.
    let dir = tempfile::tempdir().expect("tempdir");
    let store = orbit_mcp::onboard::quick_setup::Store::new(dir.path());
    let (safe, _module) = crate::owned_safe(
        &f.signed, &f.reader, &store, "base", f.operator, &signers, 1,
    )
    .await;

    let signer = RecordingSigner::new(f.operator);
    let http = reqwest::Client::new();
    let keys = tempfile::tempdir().expect("tempdir");
    let err = perform_proposer_registration(
        &f.signed,
        &http,
        keys.path(),
        "base",
        8453,
        f.operator,
        safe,
        &signer,
        now(),
    )
    .await
    .expect_err("a non-owner was allowed to register a delegate for the Safe")
    .message;

    assert!(
        err.contains("NOT an owner"),
        "refused for the wrong reason: {err}"
    );
    assert!(
        !signer.was_asked(),
        "the operator key WAS asked to sign for a Safe it does not own — the refusal message is \
         correct and the gate is not where it claims to be"
    );
}

/// The same gate before any Safe exists: the address has no code behind it.
#[tokio::test]
#[ignore = "spawns an anvil fork of Base"]
async fn the_key_is_never_asked_when_there_is_no_safe_at_the_address() {
    let f = fork_with_funded_operator().await;
    let nowhere = PrivateKeySigner::random().address();

    let signer = RecordingSigner::new(f.operator);
    let http = reqwest::Client::new();
    let keys = tempfile::tempdir().expect("tempdir");
    let err = perform_proposer_registration(
        &f.signed,
        &http,
        keys.path(),
        "base",
        8453,
        f.operator,
        nowhere,
        &signer,
        now(),
    )
    .await
    .expect_err("a delegate was registered for an address that holds no Safe")
    .message;

    // The owner read fails rather than returning an empty list: "could not
    // read" is not "you are not an owner".
    assert!(
        err.contains("could not read the owner") && err.contains("NOT 'it may not'"),
        "refused for the wrong reason: {err}"
    );
    assert!(
        !signer.was_asked(),
        "the operator key was asked to sign a registration for a Safe that does not exist"
    );
}

/// A configuration where the hash signer and the broadcasting wallet are
/// different keys, caught before the chain is read.
#[tokio::test]
#[ignore = "spawns an anvil fork of Base"]
async fn a_signer_that_is_not_the_operator_is_refused_and_never_asked() {
    let f = fork_with_funded_operator().await;
    let safe = crate::agent_owned_safe_fixture(&f.signed, &f.reader, f.operator).await;

    let stranger = PrivateKeySigner::random().address();
    let signer = RecordingSigner::new(stranger);
    let http = reqwest::Client::new();
    let keys = tempfile::tempdir().expect("tempdir");
    let err = perform_proposer_registration(
        &f.signed,
        &http,
        keys.path(),
        "base",
        8453,
        f.operator,
        safe,
        &signer,
        now(),
    )
    .await
    .expect_err("a key that is not the operator was allowed to sign the registration")
    .message;

    assert!(
        err.contains(&stranger.to_string()) && err.contains(&f.operator.to_string()),
        "the refusal must name BOTH addresses, or the reader cannot tell which is wrong: {err}"
    );
    assert!(!signer.was_asked(), "the wrong key was asked to sign");
}

/// Positive control: the operator is sole owner of a fixture Safe and the key
/// is asked. It stops there: this signer refuses, so nothing is sent to the
/// tx-service.
#[tokio::test]
#[ignore = "spawns an anvil fork of Base"]
async fn the_key_is_asked_while_the_operator_is_still_sole_owner() {
    let f = fork_with_funded_operator().await;
    // FIXTURE: an agent-owned Safe, to pin the gate's positive side.
    let safe = crate::agent_owned_safe_fixture(&f.signed, &f.reader, f.operator).await;

    let signer = RecordingSigner::new(f.operator);
    let http = reqwest::Client::new();
    let keys = tempfile::tempdir().expect("tempdir");
    let err = perform_proposer_registration(
        &f.signed,
        &http,
        keys.path(),
        "base",
        8453,
        f.operator,
        safe,
        &signer,
        now(),
    )
    .await
    .expect_err("this signer cannot produce a signature")
    .message;

    assert!(
        signer.was_asked(),
        "the operator was sole owner of the Safe it had just deployed and the key was NOT asked — \
         the gate refuses the case it is supposed to allow, so the negatives above prove nothing"
    );
    assert!(
        err.contains("could not sign the delegate registration"),
        "it got past the gate but stopped somewhere else: {err}"
    );
    // No receipt: a step that did not happen never writes one.
    assert!(
        !err.contains("registered"),
        "the failure was reported as a registration: {err}"
    );
}
