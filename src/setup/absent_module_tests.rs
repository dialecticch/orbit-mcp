//! A setup round for a module the owner's approval has not created yet: the same checks as
//! asking the network gives, without asking it. A module that is there, or can't be read, is
//! asked and asked again as before.
use super::*;
use crate::{
    chain::{
        ProvidersExt as _,
        module::{IMakinaXModule, ISafe},
    },
    onboard::{
        quick_setup as qs,
        rpc_stub_tests_support::{self as rpc, Stub},
    },
    setup::{
        Check, CheckStatus,
        probe::{REREAD_PAUSE, run_checks, run_checks_rereading_unread},
        requirements::LossCapKind,
    },
};
use alloy::{
    primitives::{U256, address},
    sol_types::{SolCall as _, SolValue as _},
};
use std::time::{Duration, Instant};

const OPERATOR: Address = address!("0x00000000000000000000000000000000000000a1");
const TOKEN: Address = address!("0x833589fcd6edb6e08f4c7c32d4f71b54bda02913");
const ELSEWHERE: Address = address!("0x00000000000000000000000000000000000000e1");

struct Setup {
    settings: Settings,
    cfg: MachineConfig,
    providers: Providers,
    stub: Stub,
    _dir: tempfile::TempDir,
}

/// A Safe on a stand-in network; `recorded`: this install recorded that the approval creates the module.
async fn setup(recorded: bool) -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let stub = rpc::state(1_000, 0x11);
    let mut settings = crate::setup::requirements::tests_support::demo_settings(false);
    settings.state_dir = Some(dir.path().to_path_buf());
    settings.rpc_urls.insert(
        "base".into(),
        rpc::serve(stub.clone()).await.as_str().into(),
    );
    let cfg = settings.machines["demo"].clone();
    stub.lock().unwrap().no_code_at = Some(cfg.module);
    if recorded {
        let creation = crate::onboard::setup_batch::ModuleCreation::makina(8453).unwrap();
        qs::Store::new(settings.state_dir().join("quick-setup"))
            .put(&qs::module_in_owner_batch_receipt_for(
                "base", cfg.module, None, &creation,
            ))
            .unwrap();
    }
    let providers = Providers::from_settings(&settings).await.unwrap();
    let s = Setup {
        settings,
        cfg,
        providers,
        stub,
        _dir: dir,
    };
    s.forget_counts();
    s
}

fn declared(target: Option<Address>, description: &str) -> Requirement {
    Requirement::Declared {
        package_id: "dialectic/usd-yield".into(),
        index: 0,
        lane: None,
        suspect_vault_share: false,
        req: serde_json::from_value(serde_json::json!({
            "type": "custom", "who": "safe_owner",
            "check": { "target": target, "fn": "isReady()", "args": [], "expect": "true" },
            "description": description,
        }))
        .unwrap(),
    }
}

/// Every kind of check a first setup asks of the module, one on another contract, and the Safe's.
fn reqs() -> Vec<Requirement> {
    use crate::setup::cooldowns::CooldownKind;
    vec![
        Requirement::ModuleExists,
        Requirement::RootMatches,
        Requirement::FallbackHandlerSet,
        Requirement::OperatingMode { expected: None },
        Requirement::NotPaused,
        Requirement::NotSuspended,
        Requirement::AccountingCurrencySet,
        Requirement::OperatorAuthorized { operator: OPERATOR },
        Requirement::FeedRoute { token: TOKEN },
        Requirement::SwapperTargets {
            adapter: "kyber".into(),
            swapper_id: 1,
        },
        Requirement::SwapperMapping {
            swapper_id: 1,
            router: None,
        },
        Requirement::BridgeEncoder { bridge_id: 1 },
        Requirement::BridgeLossCap { bridge_id: 1 },
        Requirement::PositionLossCap {
            kind: LossCapKind::Swap,
        },
        Requirement::ModuleCooldown {
            kind: CooldownKind::Swap,
            chosen_seconds: Some(60),
        },
        declared(None, "asked of the module"),
        declared(Some(ELSEWHERE), "asked of another contract"),
    ]
}

impl Setup {
    fn forget_counts(&self) {
        let mut st = self.stub.lock().unwrap();
        st.requests = 0;
        st.call_log.clear();
    }

    async fn round(&self, reqs: &[Requirement]) -> (Vec<Check>, Duration) {
        let lib = crate::instructions::InstructionLibrary::empty("none");
        let started = Instant::now();
        let checks = run_checks_rereading_unread(
            &self.providers,
            &self.settings,
            "demo",
            &self.cfg,
            &lib,
            reqs,
        )
        .await;
        (checks, started.elapsed())
    }

    /// How often the network was asked whether the operator is authorized.
    fn operator_asked(&self) -> usize {
        let call = IMakinaXModule::isOperatorCall::SELECTOR;
        self.asked(|to, data| to == self.cfg.module && data.starts_with(&call))
    }

    fn asked(&self, wanted: impl Fn(Address, &[u8]) -> bool) -> usize {
        let st = self.stub.lock().unwrap();
        st.call_log.iter().filter(|(to, d)| wanted(*to, d)).count()
    }

    /// The module now has code and names the operator.
    fn create_module(&self) {
        create_module(&self.stub, self.cfg.module);
    }
}

fn create_module(stub: &Stub, module: Address) {
    let mut st = stub.lock().unwrap();
    st.no_code_at = None;
    st.code_from = Some((module, 0));
    let call = IMakinaXModule::isOperatorCall::new((OPERATOR,)).abi_encode();
    st.calls.insert((module, call), true.abi_encode());
}

fn operator() -> Vec<Requirement> {
    vec![Requirement::OperatorAuthorized { operator: OPERATOR }]
}

/// The checks are word for word what the network's own answers give.
#[tokio::test]
async fn a_module_not_created_yet_gives_the_same_checks_without_being_asked() {
    let s = setup(true).await;
    let lib = crate::instructions::InstructionLibrary::empty("none");
    let from_the_network =
        run_checks(&s.providers, &s.settings, "demo", &s.cfg, &lib, &reqs()).await;
    s.forget_counts();
    let (checks, _) = s.round(&reqs()).await;
    assert_eq!(
        serde_json::to_value(&checks).unwrap(),
        serde_json::to_value(&from_the_network).unwrap()
    );
    let selector = IMakinaXModule::getSwapperTargetsCall::SELECTOR;
    assert_eq!(s.operator_asked(), 0);
    assert_eq!(s.asked(|_, d| d.starts_with(&selector)), 0);
}

/// Checks that ask only the missing module end the round: no pause, nothing read again.
#[tokio::test]
async fn a_module_not_created_yet_is_not_asked_again() {
    let s = setup(true).await;
    let (checks, took) = s.round(&operator()).await;
    assert_eq!(checks[0].status, CheckStatus::Unverified, "{checks:?}");
    assert!(took < REREAD_PAUSE, "{took:?}");
    // The two looks at the module's code are all the network was asked.
    assert_eq!(s.stub.lock().unwrap().requests, 2);
}

/// Another contract's unread check is still read again.
#[tokio::test]
async fn a_failed_read_elsewhere_is_still_read_again() {
    let s = setup(true).await;
    let mut reqs = operator();
    reqs.push(declared(Some(ELSEWHERE), "asked of another contract"));
    let (checks, took) = s.round(&reqs).await;
    assert!(checks.iter().all(|c| c.status == CheckStatus::Unverified));
    assert!(took >= REREAD_PAUSE, "{took:?}");
    assert_eq!(s.asked(|to, _| to == ELSEWHERE), 2);
    assert_eq!(s.operator_asked(), 0);
}

/// A module that is there and doesn't answer is asked, and asked again.
#[tokio::test]
async fn a_module_that_does_not_answer_is_asked_again() {
    let s = setup(true).await;
    {
        let mut st = s.stub.lock().unwrap();
        st.no_code_at = None;
        st.code_from = Some((s.cfg.module, 0));
    }
    let (checks, took) = s.round(&operator()).await;
    assert_eq!(checks[0].status, CheckStatus::Unverified);
    assert!(took >= REREAD_PAUSE, "{took:?}");
    assert_eq!(s.operator_asked(), 2);
}

/// A failed read of the code never counts as "not there".
#[tokio::test]
async fn an_unreadable_module_is_never_taken_for_a_missing_one() {
    let s = setup(true).await;
    {
        let mut st = s.stub.lock().unwrap();
        st.no_code_at = None;
        st.withhold_code = true;
    }
    let (_, took) = s.round(&operator()).await;
    assert!(took >= REREAD_PAUSE, "{took:?}");
    assert_eq!(s.operator_asked(), 2);
}

/// Without the record that the approval creates the module, no code is no reason to skip it.
#[tokio::test]
async fn a_module_nobody_is_about_to_create_is_asked_as_before() {
    let s = setup(false).await;
    s.round(&operator()).await;
    assert_eq!(s.operator_asked(), 2);
}

#[tokio::test]
async fn a_module_created_between_two_rounds_is_seen_at_once() {
    let s = setup(true).await;
    let (before, _) = s.round(&operator()).await;
    assert_eq!(before[0].status, CheckStatus::Unverified);
    s.create_module();
    let (after, took) = s.round(&operator()).await;
    assert_eq!(after[0].status, CheckStatus::Ok, "{after:?}");
    assert!(took < REREAD_PAUSE, "{took:?}");
}

/// Created while the round runs: the second look at the code sees it, and the round reads it.
#[tokio::test]
async fn a_module_created_during_a_round_is_read_in_that_round() {
    let s = setup(true).await;
    s.stub.lock().unwrap().delay_ms = 200;
    let (stub, module) = (s.stub.clone(), s.cfg.module);
    tokio::spawn(async move {
        while stub.lock().unwrap().requests == 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        create_module(&stub, module);
    });
    let (checks, _) = s.round(&operator()).await;
    assert_eq!(checks[0].status, CheckStatus::Ok, "{checks:?}");
}

/// What one round costs the network, with the module answered here and as it was before.
#[tokio::test]
async fn a_round_without_the_module_costs_a_fraction_of_the_requests() {
    let requests = |s: &Setup| s.stub.lock().unwrap().requests;
    let after = setup(true).await;
    after.round(&reqs()).await;
    let before = setup(false).await;
    before.round(&reqs()).await;
    let (before, after) = (requests(&before), requests(&after));
    println!("requests in one round: {before} before, {after} after");
    assert!(after * 3 <= before, "{before} before, {after} after");
}

/// Only plain calls to that one address are answered here.
#[tokio::test]
async fn everything_else_still_goes_to_the_network() {
    let s = setup(true).await;
    let elsewhere = ISafe::getThresholdCall {}.abi_encode();
    s.stub
        .lock()
        .unwrap()
        .calls
        .insert((s.cfg.safe, elsewhere), U256::from(2).abi_encode());
    let without = providers_without_module(&s.providers, &s.settings, &s.cfg)
        .await
        .expect("recorded, and no code there");
    let provider = without.get("base").unwrap();
    let threshold = ISafe::new(s.cfg.safe, provider).getThreshold().call().await;
    assert_eq!(threshold.unwrap(), U256::from(2));
    s.create_module();
    let code = provider.get_code_at(s.cfg.module).await.unwrap();
    assert!(!code.is_empty(), "the code itself is always read");
}
